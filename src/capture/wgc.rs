use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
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
use windows::core::Interface;

#[derive(Clone, Copy, Debug)]
pub enum CaptureTarget {
    PrimaryMonitor,
    Window(isize),
}

const GPU_POOL_LEN: usize = 10;
const WGC_FRAME_POOL_BUFFERS: i32 = 3;
/// If WGC produces zero new frames for this long, proactively rebuild the capture session
/// (recovers from exclusive-fullscreen / DWM / MPO transitions without interrupting encoding).
const STALL_REBUILD_THRESHOLD: Duration = Duration::from_secs(5);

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

pub struct WgcCapturer {
    pub d3d_device: ID3D11Device,
    d3d_context: ID3D11DeviceContext,
    winrt_device: IDirect3DDevice,
    target: CaptureTarget,
    item: GraphicsCaptureItem,
    frame_pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    session_closed: Arc<AtomicBool>,
    free_rx: Receiver<(ID3D11Texture2D, Option<ID3D11RenderTargetView>)>,
    free_tx: Sender<(ID3D11Texture2D, Option<ID3D11RenderTargetView>)>,
    last_content_size: SizeInt32,
    last_frame_at: Instant,
    last_rebuild_at: Instant,
    pub width: u32,
    pub height: u32,
}

impl WgcCapturer {
    pub fn new(target: CaptureTarget) -> Result<Self, String> {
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

        let item = create_capture_item(target)?;
        let raw_size = item
            .Size()
            .map_err(|e| format!("获取捕获目标尺寸失败: {e}"))?;

        // H.264 / HEVC hardware encoders require even width and height.
        let width = ((raw_size.Width.max(2)) as u32) & !1;
        let height = ((raw_size.Height.max(2)) as u32) & !1;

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

        let (frame_pool, session, session_closed) =
            start_capture_session(&winrt_device, &item, raw_size)?;
        let now = Instant::now();

        Ok(Self {
            d3d_device,
            d3d_context,
            winrt_device,
            target,
            item,
            frame_pool,
            session,
            session_closed,
            free_rx,
            free_tx,
            last_content_size: raw_size,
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

        let item = create_capture_item(self.target)?;
        let raw_size = item
            .Size()
            .unwrap_or(self.last_content_size);
        let (frame_pool, session, session_closed) =
            start_capture_session(&self.winrt_device, &item, raw_size)?;

        self.item = item;
        self.frame_pool = frame_pool;
        self.session = session;
        self.session_closed = session_closed;
        self.last_content_size = raw_size;
        Ok(())
    }

    /// Copy the latest WGC frame GPU-to-GPU into a free texture from our pool (zero CPU copies,
    /// zero concurrent overwrite races). Automatically recovers if WGC stalls or closes.
    pub fn try_grab_gpu_texture(&mut self) -> Result<GrabOutcome, String> {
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

fn start_capture_session(
    winrt_device: &IDirect3DDevice,
    item: &GraphicsCaptureItem,
    size: SizeInt32,
) -> Result<(Direct3D11CaptureFramePool, GraphicsCaptureSession, Arc<AtomicBool>), String> {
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

    let _ = session.SetIsBorderRequired(false);
    let _ = session.SetIsCursorCaptureEnabled(true);

    session
        .StartCapture()
        .map_err(|e| format!("启动 WGC 捕获失败: {e}"))?;

    Ok((frame_pool, session, closed_flag))
}

impl Drop for WgcCapturer {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.frame_pool.Close();
    }
}

fn create_capture_item(target: CaptureTarget) -> Result<GraphicsCaptureItem, String> {
    let interop: IGraphicsCaptureItemInterop =
        windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .map_err(|e| format!("获取 IGraphicsCaptureItemInterop 失败: {e}"))?;

    match target {
        CaptureTarget::Window(raw_hwnd) if raw_hwnd != 0 => {
            let hwnd = HWND(raw_hwnd as *mut core::ffi::c_void);
            if let Ok(item) = unsafe { interop.CreateForWindow::<GraphicsCaptureItem>(hwnd) } {
                return Ok(item);
            }
            let hmon = primary_monitor();
            unsafe { interop.CreateForMonitor(hmon) }
                .map_err(|e| format!("创建显示器 WGC 捕获项失败: {e}"))
        }
        _ => {
            let hmon = primary_monitor();
            unsafe { interop.CreateForMonitor(hmon) }
                .map_err(|e| format!("创建显示器 WGC 捕获项失败: {e}"))
        }
    }
}

fn primary_monitor() -> HMONITOR {
    unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) }
}
