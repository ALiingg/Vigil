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
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
    DXGI_MODE_ROTATION_IDENTITY, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_INVALID_CALL, DXGI_ERROR_NOT_FOUND,
    DXGI_ERROR_SESSION_DISCONNECTED, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
    IDXGIAdapter, IDXGIDevice, IDXGIOutput1, IDXGIOutputDuplication, IDXGIResource,
};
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
/// Minimum backoff between DXGI Desktop Duplication recreation attempts (e.g. during UAC / alt-tab).
const DXGI_RECREATE_COOLDOWN: Duration = Duration::from_millis(250);
/// After this many consecutive DXGI recreation failures (~3s), seamlessly fall back to WGC.
const DXGI_MAX_RECREATE_FAILURES: u32 = 12;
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
    fallback_warning: Option<String>,
    access_denied: bool,
}

struct WgcBackend {
    _item: GraphicsCaptureItem,
    frame_pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    session_closed: Arc<AtomicBool>,
    last_content_size: SizeInt32,
}

impl Drop for WgcBackend {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.frame_pool.Close();
    }
}

struct FrameReleaseGuard<'a>(&'a IDXGIOutputDuplication);

impl Drop for FrameReleaseGuard<'_> {
    fn drop(&mut self) {
        let _ = unsafe { self.0.ReleaseFrame() };
    }
}

struct DxgiBackend {
    dupl: Option<IDXGIOutputDuplication>,
    width: u32,
    height: u32,
    got_first_frame: bool,
    empty_first_frames: u32,
    consecutive_recreate_failures: u32,
    last_recreate_attempt: Instant,
    fallback_warning: Option<String>,
}

impl DxgiBackend {
    fn create_duplication(
        d3d_device: &ID3D11Device,
    ) -> Result<(IDXGIOutputDuplication, u32, u32), String> {
        let dxgi_device: IDXGIDevice = d3d_device
            .cast()
            .map_err(|e| format!("获取 DXGI 设备失败: {e}"))?;
        let adapter: IDXGIAdapter = unsafe { dxgi_device.GetAdapter() }
            .map_err(|e| format!("获取 DXGI 适配器失败: {e}"))?;
        let primary_hmon = primary_monitor();

        let mut matched_output = None;
        let mut idx = 0u32;
        loop {
            match unsafe { adapter.EnumOutputs(idx) } {
                Ok(output) => {
                    if let Ok(desc) = unsafe { output.GetDesc() } {
                        if desc.AttachedToDesktop.as_bool() && desc.Monitor == primary_hmon {
                            if desc.Rotation != DXGI_MODE_ROTATION_IDENTITY {
                                return Err("主显示器存在屏幕旋转，回退 WGC".to_string());
                            }
                            matched_output = Some(output);
                            break;
                        }
                    }
                    idx += 1;
                }
                Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(e) => return Err(format!("枚举 DXGI 输出失败: {e}")),
            }
        }

        let output = matched_output
            .ok_or_else(|| "当前 GPU 适配器未连接主显示器，自动回退 WGC".to_string())?;
        let output1: IDXGIOutput1 = output
            .cast()
            .map_err(|e| format!("获取 IDXGIOutput1 失败: {e}"))?;
        let dupl = unsafe { output1.DuplicateOutput(d3d_device) }
            .map_err(|e| format!("创建 DXGI 桌面复制失败: {e}"))?;

        let dupl_desc = unsafe { dupl.GetDesc() };
        if dupl_desc.Rotation != DXGI_MODE_ROTATION_IDENTITY {
            return Err("DXGI 输出存在旋转，回退 WGC".to_string());
        }
        if !is_supported_dxgi_format(dupl_desc.ModeDesc.Format) {
            return Err(format!(
                "DXGI 表面格式不支持直接零拷贝 ({:?})，回退 WGC",
                dupl_desc.ModeDesc.Format
            ));
        }
        if dupl_desc.ModeDesc.Width < 320 || dupl_desc.ModeDesc.Height < 240 {
            return Err("DXGI 输出尺寸异常，回退 WGC".to_string());
        }

        Ok((dupl, dupl_desc.ModeDesc.Width, dupl_desc.ModeDesc.Height))
    }

    fn new(d3d_device: &ID3D11Device, fallback_warning: Option<String>) -> Result<Self, String> {
        let (dupl, width, height) = Self::create_duplication(d3d_device)?;
        Ok(Self {
            dupl: Some(dupl),
            width,
            height,
            got_first_frame: false,
            empty_first_frames: 0,
            consecutive_recreate_failures: 0,
            last_recreate_attempt: Instant::now() - DXGI_RECREATE_COOLDOWN,
            fallback_warning,
        })
    }
}

enum CaptureBackend {
    Dxgi(DxgiBackend),
    Wgc(WgcBackend),
}

pub struct WgcCapturer {
    // Declare `backend` before `d3d_device` so capture sessions / duplication release before the D3D device.
    backend: CaptureBackend,
    pub d3d_device: ID3D11Device,
    d3d_context: ID3D11DeviceContext,
    winrt_device: IDirect3DDevice,
    target: CaptureTarget,
    counters: Arc<LiveCounters>,
    using_window: bool,
    fallback_access_denied: bool,
    last_window_retry_at: Instant,
    free_rx: Receiver<(ID3D11Texture2D, Option<ID3D11RenderTargetView>)>,
    free_tx: Sender<(ID3D11Texture2D, Option<ID3D11RenderTargetView>)>,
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

        // Enable D3D11 multithread protection so capture and Media Foundation can safely share the device.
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

        let (backend, enc_w_raw, enc_h_raw, using_window, fallback_access_denied) = match target {
            CaptureTarget::PrimaryMonitor => {
                // Prefer DXGI Desktop Duplication for monitor capture: zero Windows yellow border
                // on both Windows 10 and Windows 11 regardless of privacy/policy settings.
                if let Ok(dxgi) = DxgiBackend::new(&d3d_device, None) {
                    let w = dxgi.width;
                    let h = dxgi.height;
                    counters.set_capture_status("主显示器 (无边框)".to_string(), String::new());
                    counters.set_border_warning(String::new());
                    (CaptureBackend::Dxgi(dxgi), w, h, false, false)
                } else {
                    let res = create_capture_item(target)?;
                    publish_capture_status(&counters, target, &res);
                    let raw_size = res
                        .item
                        .Size()
                        .map_err(|e| format!("获取捕获目标尺寸失败: {e}"))?;
                    let pool_size = SizeInt32 {
                        Width: raw_size.Width.max(2),
                        Height: raw_size.Height.max(2),
                    };
                    let (frame_pool, session, session_closed, border_warning) =
                        start_capture_session(&winrt_device, &res.item, pool_size)?;
                    counters.set_border_warning(border_warning.unwrap_or_default());
                    (
                        CaptureBackend::Wgc(WgcBackend {
                            _item: res.item,
                            frame_pool,
                            session,
                            session_closed,
                            last_content_size: pool_size,
                        }),
                        raw_size.Width.max(2) as u32,
                        raw_size.Height.max(2) as u32,
                        false,
                        false,
                    )
                }
            }
            CaptureTarget::Window { hwnd, pid } => {
                match try_create_window_item(hwnd, pid) {
                    Ok((item, active_hwnd)) => {
                        let raw_size = item
                            .Size()
                            .map_err(|e| format!("获取捕获目标尺寸失败: {e}"))?;
                        // Protect encoder resolution if a game window is currently minimized (iconic 160x28 bar):
                        // use its restored placement dimensions (or primary screen size) so restoring the game
                        // later fills the full-resolution recording instead of staying locked at tiny dimensions.
                        let (enc_w, enc_h) = if raw_size.Width < 320 || raw_size.Height < 240 {
                            watcher::window_normal_size(active_hwnd)
                                .unwrap_or_else(primary_screen_size)
                        } else {
                            (raw_size.Width.max(2) as u32, raw_size.Height.max(2) as u32)
                        };
                        let pool_size = SizeInt32 {
                            Width: raw_size.Width.max(2),
                            Height: raw_size.Height.max(2),
                        };
                        let (frame_pool, session, session_closed, border_warning) =
                            start_capture_session(&winrt_device, &item, pool_size)?;
                        counters.set_capture_status("仅游戏窗口".to_string(), String::new());
                        counters.set_border_warning(border_warning.unwrap_or_default());
                        (
                            CaptureBackend::Wgc(WgcBackend {
                                _item: item,
                                frame_pool,
                                session,
                                session_closed,
                                last_content_size: pool_size,
                            }),
                            enc_w,
                            enc_h,
                            true,
                            false,
                        )
                    }
                    Err((warning, access_denied)) => {
                        // Window unavailable at start: fall back to primary monitor (prefer borderless DXGI).
                        if let Ok(dxgi) = DxgiBackend::new(&d3d_device, Some(warning.clone())) {
                            let w = dxgi.width;
                            let h = dxgi.height;
                            counters.set_capture_status("已回退主显示器 (无边框)".to_string(), warning);
                            counters.set_border_warning(String::new());
                            (CaptureBackend::Dxgi(dxgi), w, h, false, access_denied)
                        } else {
                            let res = create_monitor_capture_item(Some(warning), access_denied)?;
                            publish_capture_status(&counters, target, &res);
                            let raw_size = res
                                .item
                                .Size()
                                .map_err(|e| format!("获取捕获目标尺寸失败: {e}"))?;
                            let pool_size = SizeInt32 {
                                Width: raw_size.Width.max(2),
                                Height: raw_size.Height.max(2),
                            };
                            let (frame_pool, session, session_closed, border_warning) =
                                start_capture_session(&winrt_device, &res.item, pool_size)?;
                            counters.set_border_warning(border_warning.unwrap_or_default());
                            (
                                CaptureBackend::Wgc(WgcBackend {
                                    _item: res.item,
                                    frame_pool,
                                    session,
                                    session_closed,
                                    last_content_size: pool_size,
                                }),
                                raw_size.Width.max(2) as u32,
                                raw_size.Height.max(2) as u32,
                                false,
                                access_denied,
                            )
                        }
                    }
                }
            }
        };

        // H.264 / HEVC hardware encoders require even width and height.
        let width = (enc_w_raw.max(2)) & !1;
        let height = (enc_h_raw.max(2)) & !1;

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

        let now = Instant::now();

        Ok(Self {
            backend,
            d3d_device,
            d3d_context,
            winrt_device,
            target,
            counters,
            using_window,
            fallback_access_denied,
            last_window_retry_at: now,
            free_rx,
            free_tx,
            last_frame_at: now,
            last_rebuild_at: now,
            width,
            height,
        })
    }

    #[cfg(test)]
    pub fn is_using_dxgi(&self) -> bool {
        matches!(self.backend, CaptureBackend::Dxgi(_))
    }

    /// Rebuild the WGC item + frame pool + session in-place (reusing the same D3D11 device & texture pool)
    /// to recover from exclusive-fullscreen transitions, DWM resets, or closed window handles.
    fn rebuild_wgc_session(&mut self) -> Result<(), String> {
        self.last_rebuild_at = Instant::now();
        let fallback_size = match &self.backend {
            CaptureBackend::Wgc(wgc) => wgc.last_content_size,
            CaptureBackend::Dxgi(_) => SizeInt32 {
                Width: self.width as i32,
                Height: self.height as i32,
            },
        };

        let res = create_capture_item(self.target)?;
        publish_capture_status(&self.counters, self.target, &res);

        let raw_size = res.item.Size().unwrap_or(fallback_size);
        let pool_size = SizeInt32 {
            Width: raw_size.Width.max(2),
            Height: raw_size.Height.max(2),
        };
        let (frame_pool, session, session_closed, border_warning) =
            start_capture_session(&self.winrt_device, &res.item, pool_size)?;
        self.counters
            .set_border_warning(border_warning.unwrap_or_default());

        self.backend = CaptureBackend::Wgc(WgcBackend {
            _item: res.item,
            frame_pool,
            session,
            session_closed,
            last_content_size: pool_size,
        });
        self.using_window = res.using_window;
        self.fallback_access_denied = res.access_denied;
        Ok(())
    }

    /// Seamless runtime fallback from DXGI Desktop Duplication to WGC monitor capture if DXGI
    /// stays unavailable (e.g. display switched to HDR/rotated or protected desktop permanently).
    fn fallback_dxgi_to_wgc(&mut self, fallback_warning: Option<String>) -> Result<(), String> {
        self.last_rebuild_at = Instant::now();
        let res = create_monitor_capture_item(fallback_warning, self.fallback_access_denied)?;
        publish_capture_status(&self.counters, self.target, &res);
        let raw_size = res.item.Size().unwrap_or(SizeInt32 {
            Width: self.width as i32,
            Height: self.height as i32,
        });
        let pool_size = SizeInt32 {
            Width: raw_size.Width.max(2),
            Height: raw_size.Height.max(2),
        };
        let (frame_pool, session, session_closed, border_warning) =
            start_capture_session(&self.winrt_device, &res.item, pool_size)?;
        self.counters
            .set_border_warning(border_warning.unwrap_or_default());
        self.backend = CaptureBackend::Wgc(WgcBackend {
            _item: res.item,
            frame_pool,
            session,
            session_closed,
            last_content_size: pool_size,
        });
        self.using_window = false;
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
                let fallback_size = SizeInt32 {
                    Width: self.width as i32,
                    Height: self.height as i32,
                };
                let raw_size = new_item.Size().unwrap_or(fallback_size);
                if raw_size.Width < 200 || raw_size.Height < 150 {
                    return;
                }
                if let Ok((frame_pool, session, session_closed, border_warning)) =
                    start_capture_session(&self.winrt_device, &new_item, raw_size)
                {
                    self.counters
                        .set_border_warning(border_warning.unwrap_or_default());
                    self.backend = CaptureBackend::Wgc(WgcBackend {
                        _item: new_item,
                        frame_pool,
                        session,
                        session_closed,
                        last_content_size: raw_size,
                    });
                    self.using_window = true;
                    self.last_rebuild_at = Instant::now();
                    self.counters
                        .set_capture_status("仅游戏窗口".to_string(), String::new());
                }
            }
            Err(e) => {
                if (e.code().0 as u32) == HRESULT_E_ACCESSDENIED {
                    self.fallback_access_denied = true;
                    self.counters.set_capture_status(
                        "已回退主显示器 (无边框)".to_string(),
                        "目标游戏为管理员权限，普通权限 Vigil 无法捕获其窗口（请以管理员身份运行 Vigil）"
                            .to_string(),
                    );
                }
            }
        }
    }

    /// Copy the latest captured frame GPU-to-GPU into a free texture from our pool (zero CPU copies,
    /// zero concurrent overwrite races). Automatically recovers if capture stalls or mode-switches.
    pub fn try_grab_gpu_texture(&mut self) -> Result<GrabOutcome, String> {
        self.grab_for_tick(Duration::ZERO)
    }

    pub fn grab_for_tick(&mut self, interval: Duration) -> Result<GrabOutcome, String> {
        self.try_upgrade_to_window_capture();

        match self.backend {
            CaptureBackend::Dxgi(_) => self.try_grab_dxgi_texture(),
            CaptureBackend::Wgc(_) => self.try_grab_wgc_texture(interval),
        }
    }

    fn try_grab_dxgi_texture(&mut self) -> Result<GrabOutcome, String> {
        let mut fallback_to_wgc: Option<Option<String>> = None;

        let outcome = 'dxgi_blk: {
            let CaptureBackend::Dxgi(dxgi) = &mut self.backend else {
                break 'dxgi_blk Ok(GrabOutcome::NoNewFrame);
            };

            if dxgi.dupl.is_none() {
                if dxgi.last_recreate_attempt.elapsed() < DXGI_RECREATE_COOLDOWN {
                    break 'dxgi_blk Ok(GrabOutcome::NoNewFrame);
                }
                dxgi.last_recreate_attempt = Instant::now();
                match DxgiBackend::create_duplication(&self.d3d_device) {
                    Ok((new_dupl, w, h)) => {
                        dxgi.dupl = Some(new_dupl);
                        dxgi.width = w;
                        dxgi.height = h;
                        dxgi.got_first_frame = false;
                        dxgi.empty_first_frames = 0;
                        dxgi.consecutive_recreate_failures = 0;
                    }
                    Err(_) => {
                        dxgi.consecutive_recreate_failures += 1;
                        if dxgi.consecutive_recreate_failures >= DXGI_MAX_RECREATE_FAILURES {
                            fallback_to_wgc = Some(dxgi.fallback_warning.clone());
                        }
                        break 'dxgi_blk Ok(GrabOutcome::NoNewFrame);
                    }
                }
            }

            let Some(dupl) = dxgi.dupl.as_ref() else {
                break 'dxgi_blk Ok(GrabOutcome::NoNewFrame);
            };

            let timeout_ms = if dxgi.got_first_frame { 0 } else { 50 };
            let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource: Option<IDXGIResource> = None;

            match unsafe { dupl.AcquireNextFrame(timeout_ms, &mut frame_info, &mut resource) } {
                Ok(()) => {
                    // Always release the DXGI duplication frame before returning or dropping `dupl`.
                    let _release_guard = FrameReleaseGuard(dupl);

                    // Skip pointer-only updates once we already have an initial desktop frame.
                    // On initial acquisition, tolerate up to 3 metadata-only frames before accepting
                    // the static desktop surface so we avoid capturing a transient blank first frame.
                    if frame_info.LastPresentTime == 0 && frame_info.AccumulatedFrames == 0 {
                        if dxgi.got_first_frame {
                            break 'dxgi_blk Ok(GrabOutcome::NoNewFrame);
                        }
                        if dxgi.empty_first_frames < 3 {
                            dxgi.empty_first_frames += 1;
                            break 'dxgi_blk Ok(GrabOutcome::NoNewFrame);
                        }
                    }

                    let Some(res) = resource else {
                        break 'dxgi_blk Ok(GrabOutcome::NoNewFrame);
                    };
                    let src_tex: ID3D11Texture2D = match res.cast() {
                        Ok(t) => t,
                        Err(_) => break 'dxgi_blk Ok(GrabOutcome::NoNewFrame),
                    };

                    let mut src_desc = D3D11_TEXTURE2D_DESC::default();
                    unsafe { src_tex.GetDesc(&mut src_desc) };
                    if !is_supported_dxgi_format(src_desc.Format) {
                        drop(_release_guard);
                        dxgi.dupl = None;
                        fallback_to_wgc = Some(dxgi.fallback_warning.clone());
                        break 'dxgi_blk Ok(GrabOutcome::NoNewFrame);
                    }

                    let Ok((dst_tex, dst_rtv)) = self.free_rx.try_recv() else {
                        break 'dxgi_blk Ok(GrabOutcome::PoolExhausted);
                    };
                    let pooled = PooledTexture {
                        texture: dst_tex,
                        rtv: dst_rtv,
                        return_tx: self.free_tx.clone(),
                    };

                    copy_src_to_pooled(
                        &self.d3d_context,
                        &src_tex,
                        &src_desc,
                        &pooled,
                        self.width,
                        self.height,
                    );
                    dxgi.got_first_frame = true;
                    dxgi.empty_first_frames = 0;
                    dxgi.consecutive_recreate_failures = 0;
                    self.last_frame_at = Instant::now();
                    Ok(GrabOutcome::Frame(pooled))
                }
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => Ok(GrabOutcome::NoNewFrame),
                Err(e) => {
                    // Release old duplication before recreating (handles UAC, exclusive fullscreen,
                    // resolution changes, RDP/session switches).
                    let recoverable = is_dxgi_recreate_hr(e.code());
                    dxgi.dupl = None;
                    dxgi.got_first_frame = false;
                    dxgi.empty_first_frames = 0;
                    if !recoverable {
                        dxgi.consecutive_recreate_failures += 1;
                        if dxgi.consecutive_recreate_failures >= DXGI_MAX_RECREATE_FAILURES {
                            fallback_to_wgc = Some(dxgi.fallback_warning.clone());
                        }
                    } else if dxgi.consecutive_recreate_failures == 0 {
                        // Allow immediate first recreation on mode switch without waiting 250ms.
                        dxgi.last_recreate_attempt = Instant::now() - DXGI_RECREATE_COOLDOWN;
                    }
                    Ok(GrabOutcome::NoNewFrame)
                }
            }
        };

        if let Some(warn) = fallback_to_wgc {
            let _ = self.fallback_dxgi_to_wgc(warn);
        }
        outcome
    }

    fn try_grab_wgc_texture(&mut self, interval: Duration) -> Result<GrabOutcome, String> {
        let mut need_rebuild = false;
        let mut latest = None;
        // WGC timestamps use the QPC epoch in 100ns units. Keep the first
        // frame within one tick; drain stale backlog on faster displays.
        let cutoff = capture_cutoff(interval);
        let mut recreate_size: Option<SizeInt32> = None;

        if let CaptureBackend::Wgc(wgc) = &mut self.backend {
            need_rebuild = wgc.session_closed.load(Ordering::Acquire);
            if !need_rebuild {
                loop {
                    match wgc.frame_pool.TryGetNextFrame() {
                        Ok(frame) => {
                            let recent = cutoff.zip(frame.SystemRelativeTime().ok())
                                .is_some_and(|(min, ts)| ts.Duration >= min);
                            if let Some(prev) = latest.replace(frame) {
                                let _ = prev.Close();
                            }
                            if recent { break; }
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
        }

        if latest.is_none() {
            let stalled = self.last_frame_at.elapsed() >= STALL_REBUILD_THRESHOLD
                && self.last_rebuild_at.elapsed() >= STALL_REBUILD_THRESHOLD;
            if need_rebuild || stalled {
                let _ = self.rebuild_wgc_session();
            }
            return Ok(GrabOutcome::NoNewFrame);
        }

        let frame = latest.unwrap();
        self.last_frame_at = Instant::now();

        // Check if content size changed, but defer `frame_pool.Recreate` until AFTER `frame.Close()`.
        // Calling `Recreate` while holding an open frame can permanently stall FreeThreaded pools!
        if let CaptureBackend::Wgc(wgc) = &self.backend {
            if let Ok(content_size) = frame.ContentSize() {
                if content_size.Width > 0
                    && content_size.Height > 0
                    && (content_size.Width != wgc.last_content_size.Width
                        || content_size.Height != wgc.last_content_size.Height)
                {
                    recreate_size = Some(content_size);
                }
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
            copy_src_to_pooled(
                &self.d3d_context,
                &src_tex,
                &src_desc,
                &pooled,
                self.width,
                self.height,
            );
            Ok(())
        })();

        let _ = frame.Close();

        if let Some(new_size) = recreate_size {
            let recreated = if let CaptureBackend::Wgc(wgc) = &mut self.backend {
                if wgc
                    .frame_pool
                    .Recreate(
                        &self.winrt_device,
                        DirectXPixelFormat::B8G8R8A8UIntNormalized,
                        WGC_FRAME_POOL_BUFFERS,
                        new_size,
                    )
                    .is_ok()
                {
                    wgc.last_content_size = new_size;
                    true
                } else {
                    false
                }
            } else {
                true
            };
            if !recreated {
                let _ = self.rebuild_wgc_session();
            }
        }

        copy_res?;
        Ok(GrabOutcome::Frame(pooled))
    }
}

fn copy_src_to_pooled(
    d3d_context: &ID3D11DeviceContext,
    src_tex: &ID3D11Texture2D,
    src_desc: &D3D11_TEXTURE2D_DESC,
    pooled: &PooledTexture,
    dst_w: u32,
    dst_h: u32,
) {
    let copy_w = dst_w.min(src_desc.Width);
    let copy_h = dst_h.min(src_desc.Height);
    let src_box = D3D11_BOX {
        left: 0,
        top: 0,
        front: 0,
        right: copy_w,
        bottom: copy_h,
        back: 1,
    };

    unsafe {
        // Clear borders to black if captured surface shrunk below encoder dimensions.
        if copy_w < dst_w || copy_h < dst_h {
            if let Some(ref rtv) = pooled.rtv {
                d3d_context.ClearRenderTargetView(rtv, &[0.0, 0.0, 0.0, 1.0]);
            }
        }
        d3d_context.CopySubresourceRegion(
            &pooled.texture,
            0,
            0,
            0,
            0,
            src_tex,
            0,
            Some(&src_box),
        );
        d3d_context.Flush();
    }
}

fn is_supported_dxgi_format(fmt: DXGI_FORMAT) -> bool {
    fmt == DXGI_FORMAT_B8G8R8A8_UNORM || fmt == DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
}

fn is_dxgi_recreate_hr(hr: windows::core::HRESULT) -> bool {
    hr == DXGI_ERROR_ACCESS_LOST
        || hr == DXGI_ERROR_INVALID_CALL
        || hr == DXGI_ERROR_SESSION_DISCONNECTED
        || (hr.0 as u32) == HRESULT_E_ACCESSDENIED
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

fn try_create_window_item(
    hwnd: isize,
    pid: u32,
) -> Result<(GraphicsCaptureItem, isize), (String, bool)> {
    let interop: IGraphicsCaptureItemInterop =
        windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .map_err(|e| (format!("获取 IGraphicsCaptureItemInterop 失败: {e}"), false))?;
    let eff_hwnd = resolve_target_hwnd(hwnd, pid);
    if eff_hwnd == 0 {
        return Err((
            "开录时未找到游戏可见窗口（可能最小化或加载中），已暂回退主显示器并将在切回游戏后自动切回窗口捕获"
                .to_string(),
            false,
        ));
    }
    let win_hwnd = HWND(eff_hwnd as *mut core::ffi::c_void);
    match unsafe { interop.CreateForWindow::<GraphicsCaptureItem>(win_hwnd) } {
        Ok(item) => Ok((item, eff_hwnd)),
        Err(e) => {
            if (e.code().0 as u32) == HRESULT_E_ACCESSDENIED {
                Err((
                    "目标游戏为管理员权限，普通权限 Vigil 无法捕获其窗口（已暂回退主显示器，请以管理员身份运行 Vigil）"
                        .to_string(),
                    true,
                ))
            } else {
                Err((
                    format!(
                        "游戏窗口捕获暂不可用 ({})，已暂回退主显示器并将在窗口恢复后自动切回",
                        e.code()
                    ),
                    false,
                ))
            }
        }
    }
}

fn create_monitor_capture_item(
    fallback_warning: Option<String>,
    access_denied: bool,
) -> Result<CaptureItemResult, String> {
    let interop: IGraphicsCaptureItemInterop =
        windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .map_err(|e| format!("获取 IGraphicsCaptureItemInterop 失败: {e}"))?;
    let hmon = primary_monitor();
    let item = unsafe { interop.CreateForMonitor(hmon) }
        .map_err(|e| format!("创建显示器 WGC 捕获项失败: {e}"))?;
    Ok(CaptureItemResult {
        item,
        using_window: false,
        fallback_warning,
        access_denied,
    })
}

fn create_capture_item(target: CaptureTarget) -> Result<CaptureItemResult, String> {
    match target {
        CaptureTarget::Window { hwnd, pid } => match try_create_window_item(hwnd, pid) {
            Ok((item, _)) => Ok(CaptureItemResult {
                item,
                using_window: true,
                fallback_warning: None,
                access_denied: false,
            }),
            Err((warning, access_denied)) => {
                create_monitor_capture_item(Some(warning), access_denied)
            }
        },
        CaptureTarget::PrimaryMonitor => create_monitor_capture_item(None, false),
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

    #[test]
    fn live_primary_monitor_prefers_borderless_dxgi_and_grabs_frame() {
        let co = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let counters = Arc::new(LiveCounters::new());
        let mut cap = WgcCapturer::new(CaptureTarget::PrimaryMonitor, counters.clone())
            .expect("PrimaryMonitor capturer should initialize");

        let using_dxgi = cap.is_using_dxgi();
        let mode_label = counters.capture_mode_label.lock().unwrap().clone();
        let border_warn = counters.border_warning.lock().unwrap().clone();
        println!(
            "PrimaryMonitor backend: dxgi={using_dxgi}, {}x{}, mode={mode_label:?}, border_warn={border_warn:?}",
            cap.width, cap.height
        );
        assert!(cap.width >= 320 && cap.height >= 240);
        if using_dxgi {
            assert!(
                border_warn.is_empty(),
                "DXGI capture must never emit a WGC yellow-border warning"
            );
        }

        let deadline = Instant::now() + Duration::from_millis(1200);
        let mut grabbed = None;
        while Instant::now() < deadline {
            match cap.try_grab_gpu_texture().expect("grab failed") {
                GrabOutcome::Frame(tex) => {
                    grabbed = Some(tex);
                    break;
                }
                GrabOutcome::NoNewFrame => std::thread::sleep(Duration::from_millis(10)),
                GrabOutcome::PoolExhausted => panic!("pool exhausted on first grab"),
            }
        }
        assert!(grabbed.is_some(), "should capture at least one GPU frame");
        drop(grabbed);
        drop(cap);
        if co.is_ok() {
            unsafe { CoUninitialize() };
        }
    }
}

fn capture_cutoff(interval: Duration) -> Option<i64> {
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    if interval.is_zero() { return None; }
    let mut hz = 0;
    let mut now = 0;
    unsafe {
        QueryPerformanceFrequency(&mut hz).ok()?;
        QueryPerformanceCounter(&mut now).ok()?;
    }
    if hz <= 0 { return None; }
    let ticks = i128::from(now) * 10_000_000 / i128::from(hz);
    Some(ticks as i64 - (interval.as_nanos() / 100) as i64)
}
