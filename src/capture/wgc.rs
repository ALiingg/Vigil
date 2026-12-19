use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureAccess, GraphicsCaptureAccessKind,
    GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Security::Authorization::AppCapabilityAccess::AppCapabilityAccessStatus;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BOX,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11RenderTargetView,
    ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{HMONITOR, MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
use windows::core::Interface;

use super::LiveCounters;
use crate::watcher;

#[derive(Clone, Copy, Debug)]
pub enum CaptureTarget {
    PrimaryMonitor,
    Window { hwnd: isize, pid: u32 },
}

const GPU_POOL_LEN: usize = 10;
const WGC_FRAME_POOL_BUFFERS: i32 = 3;
/// If WGC produces zero new frames for this long, proactively rebuild the capture session
/// (recovers from exclusive-fullscreen / DWM / MPO transitions without interrupting encoding).
const STALL_REBUILD_THRESHOLD: Duration = Duration::from_secs(5);
/// How often to retry upgrading a temporary monitor fallback back to `CreateForWindow`.
const WINDOW_RETRY_INTERVAL: Duration = Duration::from_secs(3);
const HRESULT_E_ACCESSDENIED: u32 = 0x8007_0005;
const HRESULT_E_NOINTERFACE: u32 = 0x8000_4002;
const HRESULT_REGDB_E_CLASSNOTREG: u32 = 0x8004_0154;
const BORDERLESS_ACCESS_TIMEOUT: Duration = Duration::from_millis(800);

/// GPU texture slot owned by `WgcCapturer`'s pool.
/// Automatically returns its underlying `ID3D11Texture2D` to the free pool once all `Arc` clones
/// (both `last_tex` and any in-flight encoder packet) are dropped — preventing concurrent overwrite races.
pub struct PooledTexture {
    pub texture: ID3D11Texture2D,
    rtv: Option<ID3D11RenderTargetView>,
    return_tx: Sender<(ID3D11Texture2D, Option<ID3D11RenderTargetView>)>,
}

impl Drop for PooledTexture {
    fn drop(&mut self) {
        let _ = self.return_tx.send((self.texture.clone(), self.rtv.clone()));
    }
}

pub enum GrabOutcome {
    Frame(PooledTexture),
    NoNewFrame,
    PoolExhausted,
}

struct CaptureItemResult {
    item: GraphicsCaptureItem,
    using_window: bool,
    active_hwnd: isize,
    fallback_warning: Option<String>,
    access_denied: bool,
}

pub struct WgcCapturer {
    pub d3d_device: ID3D11Device,
    d3d_context: ID3D11DeviceContext,
    winrt_device: IDirect3DDevice,
    target: CaptureTarget,
    counters: Arc<LiveCounters>,
    item: GraphicsCaptureItem,
    frame_pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    session_closed: Arc<AtomicBool>,
    using_window: bool,
    fallback_access_denied: bool,
    last_window_retry_at: Instant,
    free_rx: Receiver<(ID3D11Texture2D, Option<ID3D11RenderTargetView>)>,
    free_tx: Sender<(ID3D11Texture2D, Option<ID3D11RenderTargetView>)>,
    last_content_size: SizeInt32,
    last_frame_at: Instant,
    last_rebuild_at: Instant,
    pub width: u32,
    pub height: u32,
}

impl WgcCapturer {
    pub fn new(target: CaptureTarget, counters: Arc<LiveCounters>) -> Result<Self, String> {
        let mut d3d_device: Option<ID3D11Device> = None;
        let mut d3d_context: Option<ID3D11DeviceContext> = None;
        let feature_levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];

        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                windows::Win32::Foundation::HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&feature_levels),
                D3D11_SDK_VERSION,
                Some(&mut d3d_device),
                None,
                Some(&mut d3d_context),
            )
        }
        .map_err(|e| format!("创建 D3D11 设备失败: {e}"))?;

        let d3d_device = d3d_device.ok_or_else(|| "D3D11 设备为空".to_string())?;
        let d3d_context = d3d_context.ok_or_else(|| "D3D11 上下文为空".to_string())?;

        // Enable D3D11 multithread protection so WGC and Media Foundation can safely share the device.
        if let Ok(mt) = d3d_device.cast::<ID3D11Multithread>() {
            unsafe {
                let _ = mt.SetMultithreadProtected(true);
            }
        }

        let dxgi_device: IDXGIDevice = d3d_device
            .cast()
            .map_err(|e| format!("获取 DXGI 设备失败: {e}"))?;
        // Elevate GPU scheduling priority (like OBS) so 99%-100% GPU game load doesn't starve capture/color-conversion.
        unsafe {
            let _ = dxgi_device.SetGPUThreadPriority(5);
        }
        let inspectable = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device) }
            .map_err(|e| format!("创建 WinRT Direct3D 设备失败: {e}"))?;
        let winrt_device: IDirect3DDevice = inspectable
            .cast()
            .map_err(|e| format!("转换 IDirect3DDevice 失败: {e}"))?;

        let res = create_capture_item(target)?;
        publish_capture_status(&counters, target, &res);

        let raw_size = res
            .item
            .Size()
            .map_err(|e| format!("获取捕获目标尺寸失败: {e}"))?;

        // Protect encoder resolution if a game window is currently minimized (iconic 160x28 bar):
        // use its restored placement dimensions (or primary screen size) so restoring the game
        // later fills the full-resolution recording instead of staying locked at tiny dimensions.
        let (enc_w_raw, enc_h_raw) =
            if res.using_window && (raw_size.Width < 320 || raw_size.Height < 240) {
                watcher::window_normal_size(res.active_hwnd)
                    .unwrap_or_else(primary_screen_size)
            } else {
                (raw_size.Width.max(2) as u32, raw_size.Height.max(2) as u32)
            };

        // H.264 / HEVC hardware encoders require even width and height.
        let width = (enc_w_raw.max(2)) & !1;
        let height = (enc_h_raw.max(2)) & !1;
        let pool_size = SizeInt32 {
            Width: raw_size.Width.max(2),
            Height: raw_size.Height.max(2),
        };

        // Pre-allocate a small ring of GPU-only BGRA textures (zero system RAM copies).
        let tex_desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let (free_tx, free_rx) = mpsc::channel();
        for _ in 0..GPU_POOL_LEN {
            let mut tex: Option<ID3D11Texture2D> = None;
            unsafe { d3d_device.CreateTexture2D(&tex_desc, None, Some(&mut tex)) }
                .map_err(|e| format!("创建 GPU 缓冲纹理失败: {e}"))?;
            let tex = tex.ok_or_else(|| "GPU 纹理为空".to_string())?;
            let mut rtv: Option<ID3D11RenderTargetView> = None;
            let _ = unsafe { d3d_device.CreateRenderTargetView(&tex, None, Some(&mut rtv)) };
            let _ = free_tx.send((tex, rtv));
        }

        let (frame_pool, session, session_closed, border_warning) =
            start_capture_session(&winrt_device, &res.item, pool_size)?;
        counters.set_border_warning(border_warning.unwrap_or_default());
        let now = Instant::now();

        Ok(Self {
            d3d_device,
            d3d_context,
            winrt_device,
            target,
            counters,
            item: res.item,
            frame_pool,
            session,
            session_closed,
            using_window: res.using_window,
            fallback_access_denied: res.access_denied,
            last_window_retry_at: now,
            free_rx,
            free_tx,
            last_content_size: pool_size,
            last_frame_at: now,
            last_rebuild_at: now,
            width,
            height,
        })
    }

    /// Rebuild the WGC item + frame pool + session in-place (reusing the same D3D11 device & texture pool)
    /// to recover from exclusive-fullscreen transitions, DWM resets, or closed window handles.
    fn rebuild_session(&mut self) -> Result<(), String> {
        self.last_rebuild_at = Instant::now();
        let _ = self.session.Close();
        let _ = self.frame_pool.Close();

        let res = create_capture_item(self.target)?;
        publish_capture_status(&self.counters, self.target, &res);

        let raw_size = res.item.Size().unwrap_or(self.last_content_size);
        let pool_size = SizeInt32 {
            Width: raw_size.Width.max(2),
            Height: raw_size.Height.max(2),
        };
        let (frame_pool, session, session_closed, border_warning) =
            start_capture_session(&self.winrt_device, &res.item, pool_size)?;
        self.counters
            .set_border_warning(border_warning.unwrap_or_default());

        self.item = res.item;
        self.frame_pool = frame_pool;
        self.session = session;
        self.session_closed = session_closed;
        self.using_window = res.using_window;
        self.fallback_access_denied = res.access_denied;
        self.last_content_size = pool_size;
        Ok(())
    }

    /// If the user requested `CaptureTarget::Window` and we temporarily fell back to `PrimaryMonitor`
    /// (e.g. game was minimized or still creating its window), periodically attempt to switch back
    /// to the game window once it becomes visible and capturable.
    fn try_upgrade_to_window_capture(&mut self) {
        let CaptureTarget::Window { hwnd, pid } = self.target else {
            return;
        };
        if self.using_window || self.fallback_access_denied {
            return;
        }
        if self.last_window_retry_at.elapsed() < WINDOW_RETRY_INTERVAL {
            return;
        }
        self.last_window_retry_at = Instant::now();

        let cand_hwnd = resolve_target_hwnd(hwnd, pid);
        if cand_hwnd == 0 || watcher::is_window_minimized(cand_hwnd) {
            return;
        }

        let Ok(interop) =
            windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
        else {
            return;
        };
        match unsafe {
            interop.CreateForWindow::<GraphicsCaptureItem>(HWND(cand_hwnd as *mut core::ffi::c_void))
        } {
            Ok(new_item) => {
                let raw_size = new_item.Size().unwrap_or(self.last_content_size);
                if raw_size.Width < 200 || raw_size.Height < 150 {
                    return;
                }
                if let Ok((frame_pool, session, session_closed, border_warning)) =
                    start_capture_session(&self.winrt_device, &new_item, raw_size)
                {
                    self.counters
                        .set_border_warning(border_warning.unwrap_or_default());
                    let _ = self.session.Close();
                    let _ = self.frame_pool.Close();
                    self.item = new_item;
                    self.frame_pool = frame_pool;
                    self.session = session;
                    self.session_closed = session_closed;
                    self.using_window = true;
                    self.last_content_size = raw_size;
                    self.last_rebuild_at = Instant::now();
                    self.counters.set_capture_status("仅游戏窗口".to_string(), String::new());
                }
            }
            Err(e) => {
                if (e.code().0 as u32) == HRESULT_E_ACCESSDENIED {
                    self.fallback_access_denied = true;
                    self.counters.set_capture_status(
                        "已回退主显示器".to_string(),
                        "目标游戏为管理员权限，普通权限 Vigil 无法捕获其窗口（请以管理员身份运行 Vigil）"
                            .to_string(),
                    );
                }
            }
        }
    }

    /// Copy the latest WGC frame GPU-to-GPU into a free texture from our pool (zero CPU copies,
    /// zero concurrent overwrite races). Automatically recovers if WGC stalls or closes.
    pub fn try_grab_gpu_texture(&mut self) -> Result<GrabOutcome, String> {
        self.try_upgrade_to_window_capture();

        let mut need_rebuild = self.session_closed.load(Ordering::Acquire);
        let mut latest = None;

        if !need_rebuild {
            loop {
                match self.frame_pool.TryGetNextFrame() {
                    Ok(frame) => {
                        if let Some(prev) = latest.replace(frame) {
                            let _ = prev.Close();
                        }
                    }
                    Err(e) => {
                        // Normal "no frame available" returns HRESULT(0) (S_OK + null surface).
                        // Any non-zero HRESULT means the pool/session/device errored out.
                        if e.code().0 != 0 {
                            need_rebuild = true;
                        }
                        break;
                    }
                }
            }
        }

        if latest.is_none() {
            let stalled = self.last_frame_at.elapsed() >= STALL_REBUILD_THRESHOLD
                && self.last_rebuild_at.elapsed() >= STALL_REBUILD_THRESHOLD;
            if need_rebuild || stalled {
                let _ = self.rebuild_session();
            }
            return Ok(GrabOutcome::NoNewFrame);
        }

        let frame = latest.unwrap();
        self.last_frame_at = Instant::now();

        // Check if content size changed, but defer `frame_pool.Recreate` until AFTER `frame.Close()`.
        // Calling `Recreate` while holding an open frame can permanently stall FreeThreaded pools!
        let mut recreate_size: Option<SizeInt32> = None;
        if let Ok(content_size) = frame.ContentSize() {
            if content_size.Width > 0
                && content_size.Height > 0
                && (content_size.Width != self.last_content_size.Width
                    || content_size.Height != self.last_content_size.Height)
            {
                recreate_size = Some(content_size);
            }
        }

        let Ok((dst_tex, dst_rtv)) = self.free_rx.try_recv() else {
            let _ = frame.Close();
            return Ok(GrabOutcome::PoolExhausted);
        };
        let pooled = PooledTexture {
            texture: dst_tex,
            rtv: dst_rtv,
            return_tx: self.free_tx.clone(),
        };

        let copy_res = (|| -> Result<(), String> {
            let surface = frame
                .Surface()
                .map_err(|e| format!("读取 WGC Surface 失败: {e}"))?;
            let access: IDirect3DDxgiInterfaceAccess = surface
                .cast()
                .map_err(|e| format!("获取 Surface DXGI 接口失败: {e}"))?;
            let src_tex: ID3D11Texture2D = unsafe { access.GetInterface() }
                .map_err(|e| format!("提取 D3D11 纹理失败: {e}"))?;

            let mut src_desc = D3D11_TEXTURE2D_DESC::default();
            unsafe { src_tex.GetDesc(&mut src_desc) };

            let copy_w = self.width.min(src_desc.Width);
            let copy_h = self.height.min(src_desc.Height);
            let src_box = D3D11_BOX {
                left: 0,
                top: 0,
                front: 0,
                right: copy_w,
                bottom: copy_h,
                back: 1,
            };

            unsafe {
                // Clear borders to black if captured window shrunk below encoder dimensions.
                if copy_w < self.width || copy_h < self.height {
                    if let Some(ref rtv) = pooled.rtv {
                        self.d3d_context
                            .ClearRenderTargetView(rtv, &[0.0, 0.0, 0.0, 1.0]);
                    }
                }
                self.d3d_context.CopySubresourceRegion(
                    &pooled.texture,
                    0,
                    0,
                    0,
                    0,
                    &src_tex,
                    0,
                    Some(&src_box),
                );
                self.d3d_context.Flush();
            }
            Ok(())
        })();

        let _ = frame.Close();

        if let Some(new_size) = recreate_size {
            if self
                .frame_pool
                .Recreate(
                    &self.winrt_device,
                    DirectXPixelFormat::B8G8R8A8UIntNormalized,
                    WGC_FRAME_POOL_BUFFERS,
                    new_size,
                )
                .is_ok()
            {
                self.last_content_size = new_size;
            } else {
                let _ = self.rebuild_session();
            }
        }

        copy_res?;
        Ok(GrabOutcome::Frame(pooled))
    }
}

fn publish_capture_status(
    counters: &LiveCounters,
    requested: CaptureTarget,
    res: &CaptureItemResult,
) {
    match requested {
        CaptureTarget::PrimaryMonitor => {
            counters.set_capture_status("主显示器".to_string(), String::new());
        }
        CaptureTarget::Window { .. } => {
            if res.using_window {
                counters.set_capture_status("仅游戏窗口".to_string(), String::new());
            } else {
                counters.set_capture_status(
                    "已回退主显示器".to_string(),
                    res.fallback_warning.clone().unwrap_or_default(),
                );
            }
        }
    }
}

fn resolve_target_hwnd(raw_hwnd: isize, pid: u32) -> isize {
    if watcher::is_window_valid(raw_hwnd) {
        return raw_hwnd;
    }
    watcher::find_main_window_for_pid(pid).unwrap_or(0)
}

fn request_borderless_access() -> Result<AppCapabilityAccessStatus, u32> {
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("vigil-wgc-borderless".into())
        .spawn(move || {
            let co = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let res = GraphicsCaptureAccess::RequestAccessAsync(
                GraphicsCaptureAccessKind::Borderless,
            )
            .and_then(|op| op.get())
            .map_err(|e| e.code().0 as u32);
            if co.is_ok() {
                unsafe { CoUninitialize() };
            }
            let _ = tx.send(res);
        });
    if spawned.is_err() {
        return Err(0);
    }
    rx.recv_timeout(BORDERLESS_ACCESS_TIMEOUT).unwrap_or(Err(0))
}

fn classify_border_failure(
    access: Result<AppCapabilityAccessStatus, u32>,
    set_hr: Option<u32>,
    still_required: Option<bool>,
) -> Option<String> {
    if set_hr.is_none() && still_required != Some(true) {
        return None;
    }

    if matches!(
        access,
        Ok(AppCapabilityAccessStatus::DeniedByUser | AppCapabilityAccessStatus::DeniedBySystem)
    ) {
        return Some(
            "Windows 隐私设置禁止隐藏录屏黄框（请在「系统设置 → 隐私和安全性 → 屏幕截图边框」开启「允许桌面应用关闭屏幕截图边框」）"
                .to_string(),
        );
    }

    let unsupported_hr = |hr: u32| hr == HRESULT_E_NOINTERFACE || hr == HRESULT_REGDB_E_CLASSNOTREG;
    if set_hr.is_some_and(unsupported_hr) || matches!(access, Err(hr) if unsupported_hr(hr)) {
        return Some(
            "当前 Windows 版本不支持关闭 WGC 录屏黄框（Windows 10 系统强制显示，升级至 Windows 11 后可自动隐藏）"
                .to_string(),
        );
    }

    Some(
        "未能关闭 WGC 录屏黄框（请检查「系统设置 → 隐私和安全性 → 屏幕截图边框」是否允许桌面应用关闭边框）"
            .to_string(),
    )
}

fn disable_capture_border(session: &GraphicsCaptureSession) -> Option<String> {
    let access = request_borderless_access();
    let set_hr = session.SetIsBorderRequired(false).err().map(|e| e.code().0 as u32);
    let still_required = session.IsBorderRequired().ok();
    classify_border_failure(access, set_hr, still_required)
}

/// Open Windows 11 Privacy → Screenshot borders settings page directly.
pub fn open_border_privacy_settings() -> Result<(), String> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{HSTRING, w};

    let uri = HSTRING::from("ms-settings:privacy-graphicscapturewithoutborder");
    let hinst = unsafe { ShellExecuteW(None, w!("open"), &uri, None, None, SW_SHOWNORMAL) };
    if (hinst.0 as isize) <= 32 {
        return Err(format!("打开系统设置失败 (ShellExecuteW={})", hinst.0 as isize));
    }
    Ok(())
}

fn start_capture_session(
    winrt_device: &IDirect3DDevice,
    item: &GraphicsCaptureItem,
    size: SizeInt32,
) -> Result<
    (
        Direct3D11CaptureFramePool,
        GraphicsCaptureSession,
        Arc<AtomicBool>,
        Option<String>,
    ),
    String,
> {
    let closed_flag = Arc::new(AtomicBool::new(false));
    let closed_cb = closed_flag.clone();
    let _ = item.Closed(&TypedEventHandler::new(move |_, _| {
        closed_cb.store(true, Ordering::Release);
        Ok(())
    }));

    let frame_pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        winrt_device,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        WGC_FRAME_POOL_BUFFERS,
        size,
    )
    .map_err(|e| format!("创建 WGC FramePool 失败: {e}"))?;

    let session = frame_pool
        .CreateCaptureSession(item)
        .map_err(|e| format!("创建 WGC CaptureSession 失败: {e}"))?;

    let border_warning = disable_capture_border(&session);
    let _ = session.SetIsCursorCaptureEnabled(true);

    session
        .StartCapture()
        .map_err(|e| format!("启动 WGC 捕获失败: {e}"))?;

    Ok((frame_pool, session, closed_flag, border_warning))
}

impl Drop for WgcCapturer {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.frame_pool.Close();
    }
}

fn create_capture_item(target: CaptureTarget) -> Result<CaptureItemResult, String> {
    let interop: IGraphicsCaptureItemInterop =
        windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .map_err(|e| format!("获取 IGraphicsCaptureItemInterop 失败: {e}"))?;

    match target {
        CaptureTarget::Window { hwnd, pid } => {
            let eff_hwnd = resolve_target_hwnd(hwnd, pid);
            let mut access_denied = false;
            let warning: Option<String>;

            if eff_hwnd != 0 {
                let win_hwnd = HWND(eff_hwnd as *mut core::ffi::c_void);
                match unsafe { interop.CreateForWindow::<GraphicsCaptureItem>(win_hwnd) } {
                    Ok(item) => {
                        return Ok(CaptureItemResult {
                            item,
                            using_window: true,
                            active_hwnd: eff_hwnd,
                            fallback_warning: None,
                            access_denied: false,
                        });
                    }
                    Err(e) => {
                        if (e.code().0 as u32) == HRESULT_E_ACCESSDENIED {
                            access_denied = true;
                            warning = Some(
                                "目标游戏为管理员权限，普通权限 Vigil 无法捕获其窗口（已暂回退主显示器，请以管理员身份运行 Vigil）"
                                    .to_string(),
                            );
                        } else {
                            warning = Some(format!(
                                "游戏窗口捕获暂不可用 ({})，已暂回退主显示器并将在窗口恢复后自动切回",
                                e.code()
                            ));
                        }
                    }
                }
            } else {
                warning = Some(
                    "开录时未找到游戏可见窗口（可能最小化或加载中），已暂回退主显示器并将在切回游戏后自动切回窗口捕获"
                        .to_string(),
                );
            }

            let hmon = primary_monitor();
            let item = unsafe { interop.CreateForMonitor(hmon) }
                .map_err(|e| format!("创建显示器 WGC 捕获项失败: {e}"))?;
            Ok(CaptureItemResult {
                item,
                using_window: false,
                active_hwnd: 0,
                fallback_warning: warning,
                access_denied,
            })
        }
        CaptureTarget::PrimaryMonitor => {
            let hmon = primary_monitor();
            let item = unsafe { interop.CreateForMonitor(hmon) }
                .map_err(|e| format!("创建显示器 WGC 捕获项失败: {e}"))?;
            Ok(CaptureItemResult {
                item,
                using_window: false,
                active_hwnd: 0,
                fallback_warning: None,
                access_denied: false,
            })
        }
    }
}

fn primary_monitor() -> HMONITOR {
    unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) }
}

fn primary_screen_size() -> (u32, u32) {
    let w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    if w >= 320 && h >= 240 {
        (w as u32, h as u32)
    } else {
        (1920, 1080)
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn border_failure_classification_distinguishes_privacy_and_win10() {
        assert_eq!(
            classify_border_failure(Ok(AppCapabilityAccessStatus::Allowed), None, Some(false)),
            None
        );
        let denied = classify_border_failure(
            Ok(AppCapabilityAccessStatus::DeniedByUser),
            Some(HRESULT_E_ACCESSDENIED),
            Some(true),
        )
        .unwrap();
        assert!(denied.contains("隐私设置"));

        let win10 = classify_border_failure(
            Err(HRESULT_REGDB_E_CLASSNOTREG),
            Some(HRESULT_E_NOINTERFACE),
            None,
        )
        .unwrap();
        assert!(win10.contains("Windows 10"));

        let still_on = classify_border_failure(
            Ok(AppCapabilityAccessStatus::Allowed),
            None,
            Some(true),
        )
        .unwrap();
        assert!(still_on.contains("屏幕截图边框"));
    }

    #[test]
    fn live_borderless_access_completes_quickly() {
        let t0 = Instant::now();
        let res = request_borderless_access();
        let elapsed = t0.elapsed();
        println!("request_borderless_access => {res:?} in {elapsed:?}");
        assert!(elapsed < BORDERLESS_ACCESS_TIMEOUT);
    }
}
