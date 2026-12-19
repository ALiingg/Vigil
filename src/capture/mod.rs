pub mod audio;
pub mod encoder;
pub mod wgc;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Threading::{
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, GetCurrentThread,
    INFINITE, SetThreadPriority, SetWaitableTimer, THREAD_PRIORITY_ABOVE_NORMAL,
    TIMER_ALL_ACCESS, WaitForSingleObject,
};
use windows_core::PCWSTR;

use crate::capture::audio::{
    AUDIO_CHANNELS, AUDIO_SAMPLE_RATE, WasapiCapture, find_root_pids_for_exes,
};
use crate::capture::encoder::MfMp4Encoder;
use crate::capture::wgc::{CaptureTarget, GrabOutcome, PooledTexture, WgcCapturer};
use crate::config::{AudioCaptureMode, VideoCodec};

const MAX_VIDEO_IN_FLIGHT: usize = 6;

enum Packet {
    VideoGpu {
        texture: Arc<PooledTexture>,
        timestamp_hns: i64,
        duration_hns: i64,
    },
    Audio {
        pcm_bytes: Vec<u8>,
        timestamp_hns: i64,
        duration_hns: i64,
    },
}

pub struct LiveCounters {
    pub total_frames: AtomicU64,
    pub dropped_frames: AtomicU64,
    pub audio_samples: AtomicU64,
    pub last_error: std::sync::Mutex<String>,
    pub capture_mode_label: std::sync::Mutex<String>,
    pub capture_warning: std::sync::Mutex<String>,
    pub border_warning: std::sync::Mutex<String>,
}

impl LiveCounters {
    pub fn new() -> Self {
        Self {
            total_frames: AtomicU64::new(0),
            dropped_frames: AtomicU64::new(0),
            audio_samples: AtomicU64::new(0),
            last_error: std::sync::Mutex::new(String::new()),
            capture_mode_label: std::sync::Mutex::new(String::new()),
            capture_warning: std::sync::Mutex::new(String::new()),
            border_warning: std::sync::Mutex::new(String::new()),
        }
    }

    pub fn set_error(&self, msg: String) {
        if let Ok(mut guard) = self.last_error.lock() {
            *guard = msg;
        }
    }

    pub fn set_capture_status(&self, mode_label: String, warning: String) {
        if let Ok(mut guard) = self.capture_mode_label.lock() {
            *guard = mode_label;
        }
        if let Ok(mut guard) = self.capture_warning.lock() {
            *guard = warning;
        }
    }

    pub fn set_border_warning(&self, warning: String) {
        if let Ok(mut guard) = self.border_warning.lock() {
            *guard = warning;
        }
    }
}

pub struct RecordingSession {
    stop_flag: Arc<AtomicBool>,
    video_handle: Option<JoinHandle<()>>,
    audio_handle: Option<JoinHandle<()>>,
    writer_handle: Option<JoinHandle<()>>,
    pub counters: Arc<LiveCounters>,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub active_encoder: String,
    pub output_path: String,
    pub started_at: Instant,
}

#[derive(Clone)]
pub struct StartParams {
    pub output_path: String,
    pub target: CaptureTarget,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub codec: VideoCodec,
    pub capture_system_audio: bool,
    pub audio_mode: AudioCaptureMode,
    /// Target executable names when `audio_mode == AudioCaptureMode::PerApp` (e.g. active game + Discord.exe).
    pub audio_app_exes: Vec<String>,
    pub sys_audio_volume: f32,
    pub capture_mic_audio: bool,
    pub mic_device_id: String,
    pub mic_audio_volume: f32,
}

impl RecordingSession {
    pub fn start(params: StartParams) -> Result<Self, String> {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let counters = Arc::new(LiveCounters::new());
        let started_at = Instant::now();

        let (init_tx, init_rx) = mpsc::channel::<Result<(u32, u32, String), String>>();
        // Generous 64-slot channel so audio is never starved; video in-flight count is separately
        // bounded to MAX_VIDEO_IN_FLIGHT and backed by RAII PooledTexture slots.
        let (pkt_tx, pkt_rx) = mpsc::sync_channel::<Packet>(64);
        let video_in_flight = Arc::new(AtomicUsize::new(0));

        let enable_audio = params.capture_system_audio || params.capture_mic_audio;

        // 1. Spawn WGC video capture thread (creates D3D11 device + shares it with MF)
        let stop_v = stop_flag.clone();
        let counters_v = counters.clone();
        let tx_v = pkt_tx.clone();
        let vif_v = video_in_flight.clone();
        let target = params.target;
        let fps = params.fps.clamp(15, 120);

        let (dim_tx, dim_rx) = mpsc::channel::<Result<(u32, u32, ID3D11Device), String>>();
        let video_handle = thread::Builder::new()
            .name("cliplite-wgc".into())
            .spawn(move || {
                unsafe {
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
                }
                let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                let capturer = match WgcCapturer::new(target, counters_v.clone()) {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = dim_tx.send(Err(e));
                        unsafe { CoUninitialize() };
                        return;
                    }
                };
                let w = capturer.width;
                let h = capturer.height;
                let dev = capturer.d3d_device.clone();
                let _ = dim_tx.send(Ok((w, h, dev)));

                run_video_loop(capturer, fps, started_at, stop_v, counters_v, tx_v, vif_v);
                unsafe { CoUninitialize() };
            })
            .map_err(|e| format!("启动视频捕获线程失败: {e}"))?;

        let (width, height, d3d_device) = dim_rx
            .recv()
            .map_err(|_| "视频捕获线程异常退出".to_string())??;

        // 2. Spawn Media Foundation GPU zero-copy writer thread
        let counters_w = counters.clone();
        let vif_w = video_in_flight.clone();
        let stop_w = stop_flag.clone();
        let out_path_w = params.output_path.clone();
        let codec_w = params.codec.clone();
        let bitrate_w = params.bitrate_kbps;

        let writer_handle = thread::Builder::new()
            .name("cliplite-mf-writer".into())
            .spawn(move || {
                unsafe {
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
                }
                let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                let mut encoder = match MfMp4Encoder::new(
                    &out_path_w,
                    &d3d_device,
                    width,
                    height,
                    fps,
                    bitrate_w,
                    &codec_w,
                    enable_audio,
                ) {
                    Ok(enc) => {
                        let _ =
                            init_tx.send(Ok((width, height, enc.active_encoder_label.clone())));
                        enc
                    }
                    Err(e) => {
                        let _ = init_tx.send(Err(e));
                        unsafe { CoUninitialize() };
                        return;
                    }
                };

                let mut consecutive_video_errs = 0u32;
                let mut aborted_on_gpu_err = false;
                while let Ok(pkt) = pkt_rx.recv() {
                    match pkt {
                        Packet::VideoGpu {
                            texture,
                            timestamp_hns,
                            duration_hns,
                        } => {
                            let res = encoder.write_video_texture(
                                &texture.texture,
                                timestamp_hns,
                                duration_hns,
                            );
                            // Drop `texture` before decrementing in-flight so its slot is returned cleanly.
                            drop(texture);
                            vif_w.fetch_sub(1, Ordering::AcqRel);
                            if let Err(e) = res {
                                consecutive_video_errs += 1;
                                counters_w.set_error(e);
                                if consecutive_video_errs >= 15 {
                                    // GPU driver TDR / device lost: abort loop immediately and
                                    // skip SinkWriter::Finalize() because AMD/NVIDIA MFT drivers
                                    // (e.g. amdh265enc64.dll) can access-violate (0xc0000005)
                                    // when finalizing after D3D11 device removal.
                                    aborted_on_gpu_err = true;
                                    stop_w.store(true, Ordering::Relaxed);
                                    break;
                                }
                            } else {
                                consecutive_video_errs = 0;
                                counters_w.total_frames.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                        Packet::Audio {
                            pcm_bytes,
                            timestamp_hns,
                            duration_hns,
                        } => {
                            if let Err(e) =
                                encoder.write_audio_pcm(&pcm_bytes, timestamp_hns, duration_hns)
                            {
                                counters_w.set_error(e);
                            }
                        }
                    }
                }

                if aborted_on_gpu_err {
                    counters_w.set_error(
                        "GPU 驱动异常/设备丢失，已安全中止录制（跳过 Finalize 防驱动崩溃）".to_string(),
                    );
                } else if let Err(e) = encoder.finalize() {
                    counters_w.set_error(e);
                }
                unsafe { CoUninitialize() };
            })
            .map_err(|e| format!("启动编码线程失败: {e}"))?;

        let (w, h, active_encoder) = match init_rx.recv() {
            Ok(Ok(info)) => info,
            Ok(Err(e)) => {
                stop_flag.store(true, Ordering::Relaxed);
                let _ = video_handle.join();
                let _ = writer_handle.join();
                return Err(e);
            }
            Err(_) => {
                stop_flag.store(true, Ordering::Relaxed);
                let _ = video_handle.join();
                let _ = writer_handle.join();
                return Err("编码线程初始化异常退出".to_string());
            }
        };

        // 3. Spawn optional WASAPI audio capture thread
        let audio_handle = if enable_audio {
            let stop_a = stop_flag.clone();
            let counters_a = counters.clone();
            let tx_a = pkt_tx;
            let cap_sys = params.capture_system_audio;
            let audio_mode = params.audio_mode.clone();
            let audio_app_exes = params.audio_app_exes.clone();
            let sys_vol = params.sys_audio_volume.clamp(0.0, 2.5);
            let cap_mic = params.capture_mic_audio;
            let mic_device_id = params.mic_device_id.clone();
            let mic_vol = params.mic_audio_volume.clamp(0.0, 2.5);

            Some(
                thread::Builder::new()
                    .name("cliplite-wasapi".into())
                    .spawn(move || {
                        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                        run_audio_loop(
                            cap_sys,
                            audio_mode,
                            audio_app_exes,
                            sys_vol,
                            cap_mic,
                            mic_device_id,
                            mic_vol,
                            started_at,
                            stop_a,
                            counters_a,
                            tx_a,
                        );
                        unsafe { CoUninitialize() };
                    })
                    .map_err(|e| format!("启动音频线程失败: {e}"))?,
            )
        } else {
            drop(pkt_tx);
            None
        };

        Ok(Self {
            stop_flag,
            video_handle: Some(video_handle),
            audio_handle,
            writer_handle: Some(writer_handle),
            counters,
            width: w,
            height: h,
            fps,
            active_encoder,
            output_path: params.output_path,
            started_at,
        })
    }

    pub fn is_aborted(&self) -> bool {
        self.stop_flag.load(Ordering::Relaxed)
    }

    pub fn stop(mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(h) = self.video_handle.take() {
            let _ = h.join();
        }
        if let Some(h) = self.audio_handle.take() {
            let _ = h.join();
        }
        if let Some(h) = self.writer_handle.take() {
            let _ = h.join();
        }
    }
}

/// Sub-millisecond Windows waitable timer (~0.5ms resolution, 0% CPU while sleeping).
/// Avoids Windows' default 15.6ms `thread::sleep` granularity that causes periodic duplicate frames.
struct HighResTimer {
    handle: Option<HANDLE>,
}

impl HighResTimer {
    fn new() -> Self {
        let handle = unsafe {
            CreateWaitableTimerExW(
                None,
                PCWSTR::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
            .ok()
        };
        Self { handle }
    }

    fn sleep_for(&self, dur: Duration) {
        if dur.is_zero() {
            return;
        }
        if let Some(h) = self.handle {
            // Negative value = relative interval in 100ns ticks
            let hns = -((dur.as_nanos() / 100).max(1) as i64);
            let ok = unsafe { SetWaitableTimer(h, &hns, 0, None, None, false).is_ok() };
            if ok {
                unsafe {
                    let _ = WaitForSingleObject(h, INFINITE);
                }
                return;
            }
        }
        thread::sleep(dur);
    }
}

impl Drop for HighResTimer {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            unsafe {
                let _ = CloseHandle(h);
            }
        }
    }
}

fn run_video_loop(
    mut capturer: WgcCapturer,
    fps: u32,
    started_at: Instant,
    stop_flag: Arc<AtomicBool>,
    counters: Arc<LiveCounters>,
    tx: SyncSender<Packet>,
    video_in_flight: Arc<AtomicUsize>,
) {
    let frame_interval = Duration::from_nanos(1_000_000_000 / (fps as u64));
    let duration_hns = (10_000_000i64 / (fps as i64)).max(1);
    let timer = HighResTimer::new();
    // Allow up to ~2.5ms grace wait for an imminent DWM/WGC frame before repeating last_tex
    let grace_step = Duration::from_micros(500);
    let max_grace = Duration::from_micros(2_500);

    let mut last_tex: Option<Arc<PooledTexture>> = None;
    let mut next_tick = Instant::now();
    let mut last_ts_hns: i64 = -1;

    while !stop_flag.load(Ordering::Relaxed) {
        let grab_deadline = Instant::now() + max_grace;
        loop {
            match capturer.try_grab_gpu_texture() {
                Ok(GrabOutcome::Frame(tex)) => {
                    last_tex = Some(Arc::new(tex));
                    break;
                }
                Ok(GrabOutcome::NoNewFrame) => {
                    if last_tex.is_none() || stop_flag.load(Ordering::Relaxed) {
                        break;
                    }
                    let now = Instant::now();
                    if now >= grab_deadline {
                        break;
                    }
                    timer.sleep_for(grace_step.min(grab_deadline - now));
                }
                Ok(GrabOutcome::PoolExhausted) => {
                    counters.dropped_frames.fetch_add(1, Ordering::Relaxed);
                    break;
                }
                Err(e) => {
                    counters.set_error(e);
                    break;
                }
            }
        }

        if let Some(ref tex) = last_tex {
            if video_in_flight.load(Ordering::Acquire) >= MAX_VIDEO_IN_FLIGHT {
                counters.dropped_frames.fetch_add(1, Ordering::Relaxed);
            } else {
                let mut ts_hns = (started_at.elapsed().as_nanos() / 100) as i64;
                if ts_hns <= last_ts_hns {
                    ts_hns = last_ts_hns + 1;
                }
                last_ts_hns = ts_hns;

                video_in_flight.fetch_add(1, Ordering::AcqRel);
                let pkt = Packet::VideoGpu {
                    texture: Arc::clone(tex),
                    timestamp_hns: ts_hns,
                    duration_hns,
                };
                match tx.try_send(pkt) {
                    Ok(()) => {}
                    Err(TrySendError::Full(_)) => {
                        video_in_flight.fetch_sub(1, Ordering::AcqRel);
                        counters.dropped_frames.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(TrySendError::Disconnected(_)) => {
                        video_in_flight.fetch_sub(1, Ordering::AcqRel);
                        break;
                    }
                }
            }
        }

        next_tick += frame_interval;
        let now = Instant::now();
        if next_tick > now {
            timer.sleep_for(next_tick - now);
        } else if now.duration_since(next_tick) > frame_interval * 2 {
            next_tick = now;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_audio_loop(
    cap_sys: bool,
    audio_mode: AudioCaptureMode,
    audio_app_exes: Vec<String>,
    sys_vol: f32,
    cap_mic: bool,
    mic_device_id: String,
    mic_vol: f32,
    started_at: Instant,
    stop_flag: Arc<AtomicBool>,
    counters: Arc<LiveCounters>,
    tx: SyncSender<Packet>,
) {
    let per_app = cap_sys && audio_mode == AudioCaptureMode::PerApp;

    let mut sys_cap = if cap_sys && !per_app {
        match WasapiCapture::open_system_loopback() {
            Ok(c) => Some(c),
            Err(e) => {
                counters.set_error(format!("系统内录初始化失败(将尝试重连): {e}"));
                None
            }
        }
    } else {
        None
    };

    // Per-app process loopback streams keyed by root PID (e.g. active game + Discord.exe)
    let mut app_caps: HashMap<u32, WasapiCapture> = HashMap::new();
    if per_app {
        for pid in find_root_pids_for_exes(&audio_app_exes) {
            if let Ok(c) = WasapiCapture::open_process_loopback(pid) {
                app_caps.insert(pid, c);
            }
        }
    }

    let mut mic_cap = if cap_mic {
        match WasapiCapture::open_microphone(&mic_device_id) {
            Ok(c) => Some(c),
            Err(e) => {
                counters.set_error(format!("麦克风初始化失败(将尝试重连): {e}"));
                None
            }
        }
    } else {
        None
    };

    let mut sys_buf: Vec<i16> = Vec::with_capacity(4096);
    let mut app_mix: Vec<i32> = Vec::with_capacity(4096);
    let mut tmp_app_buf: Vec<i16> = Vec::with_capacity(4096);
    let mut mic_buf: Vec<i16> = Vec::with_capacity(4096);
    // Sample-accurate presentation clock (in audio frames at 48kHz) so consecutive AAC packets
    // are gapless and drift-free; re-synced only if wall-clock diverges >250ms (e.g. device switch).
    let mut next_audio_frame: i64 = 0;
    let mut last_reconnect_try = Instant::now();

    while !stop_flag.load(Ordering::Relaxed) {
        thread::sleep(Duration::from_millis(20));
        sys_buf.clear();
        app_mix.clear();
        mic_buf.clear();

        // Auto-reconnect invalidated endpoints & hot-attach newly started per-app processes (e.g. Discord)
        if last_reconnect_try.elapsed() >= Duration::from_secs(1) {
            last_reconnect_try = Instant::now();
            if cap_sys && !per_app && sys_cap.is_none() {
                if let Ok(c) = WasapiCapture::open_system_loopback() {
                    sys_cap = Some(c);
                }
            }
            if per_app {
                let live_pids: HashSet<u32> =
                    find_root_pids_for_exes(&audio_app_exes).into_iter().collect();
                app_caps.retain(|pid, _| live_pids.contains(pid));
                for pid in live_pids {
                    if !app_caps.contains_key(&pid) {
                        if let Ok(c) = WasapiCapture::open_process_loopback(pid) {
                            app_caps.insert(pid, c);
                        }
                    }
                }
            }
            if cap_mic && mic_cap.is_none() {
                if let Ok(c) = WasapiCapture::open_microphone(&mic_device_id) {
                    mic_cap = Some(c);
                }
            }
        }

        if per_app {
            let mut dead_pids = Vec::new();
            for (&pid, cap) in &app_caps {
                tmp_app_buf.clear();
                match cap.read_samples(&mut tmp_app_buf) {
                    Ok(()) => {
                        if tmp_app_buf.len() > app_mix.len() {
                            app_mix.resize(tmp_app_buf.len(), 0);
                        }
                        for (i, &v) in tmp_app_buf.iter().enumerate() {
                            app_mix[i] += v as i32;
                        }
                    }
                    Err(_) => {
                        dead_pids.push(pid);
                    }
                }
            }
            for pid in dead_pids {
                app_caps.remove(&pid);
            }
        } else if let Some(ref sys) = sys_cap {
            if let Err(hr) = sys.read_samples(&mut sys_buf) {
                counters.set_error(format!(
                    "系统音频设备切换/断开 (0x{:08X})，正在自动重连",
                    hr as u32
                ));
                sys_cap = None;
                last_reconnect_try = Instant::now();
            }
        }

        if let Some(ref mic) = mic_cap {
            if let Err(hr) = mic.read_samples(&mut mic_buf) {
                counters.set_error(format!(
                    "麦克风设备切换/断开 (0x{:08X})，正在自动重连",
                    hr as u32
                ));
                mic_cap = None;
                last_reconnect_try = Instant::now();
            }
        }

        let sys_len = if per_app { app_mix.len() } else { sys_buf.len() };
        let total_samples = sys_len.max(mic_buf.len());
        let (pcm_bytes, frames) = if total_samples == 0 {
            // Keep 48kHz audio stream continuous during silent desktop/loading/reconnect intervals
            // so the MP4 muxer never stalls waiting for audio samples.
            let silent_frames = (AUDIO_SAMPLE_RATE / 50) as usize; // 20ms = 960 frames
            let silent_bytes = vec![0u8; silent_frames * (AUDIO_CHANNELS as usize) * 2];
            (silent_bytes, silent_frames as i64)
        } else {
            let mut bytes = Vec::with_capacity(total_samples * 2);
            for i in 0..total_samples {
                let s_raw = if per_app {
                    *app_mix.get(i).unwrap_or(&0) as f32
                } else {
                    *sys_buf.get(i).unwrap_or(&0) as f32
                };
                let m_raw = *mic_buf.get(i).unwrap_or(&0) as f32;
                let mixed = (s_raw * sys_vol + m_raw * mic_vol)
                    .round()
                    .clamp(i16::MIN as f32, i16::MAX as f32) as i16;
                bytes.extend_from_slice(&mixed.to_le_bytes());
            }
            (bytes, (total_samples / (AUDIO_CHANNELS as usize)) as i64)
        };

        let duration_hns = (frames * 10_000_000) / (AUDIO_SAMPLE_RATE as i64);
        let wall_hns = (started_at.elapsed().as_nanos() / 100) as i64;
        let expected_start_hns = (wall_hns - duration_hns).max(0);
        let mut ts_hns = (next_audio_frame * 10_000_000) / (AUDIO_SAMPLE_RATE as i64);

        // Resync forward if audio clock drifted >250ms behind wall clock (never jump backwards).
        if expected_start_hns - ts_hns > 2_500_000 {
            ts_hns = expected_start_hns;
            next_audio_frame = (ts_hns * (AUDIO_SAMPLE_RATE as i64)) / 10_000_000;
        }
        next_audio_frame += frames;

        counters
            .audio_samples
            .fetch_add(frames as u64, Ordering::Relaxed);

        let pkt = Packet::Audio {
            pcm_bytes,
            timestamp_hns: ts_hns,
            duration_hns: duration_hns.max(1),
        };
        match tx.try_send(pkt) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                // Writer severely stalled; resync will happen naturally on next tick.
            }
            Err(TrySendError::Disconnected(_)) => break,
        }
    }
}
