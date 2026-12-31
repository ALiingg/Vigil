pub mod audio;
pub mod encoder;
pub mod wgc;

use std::collections::{HashMap, HashSet, VecDeque};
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
    // Bound jitter absorption to half a frame; never borrow time from the next tick.
    let grace_step = Duration::from_micros(500);
    let max_grace = (frame_interval / 2).min(Duration::from_millis(8));

    let mut last_tex: Option<Arc<PooledTexture>> = None;
    let mut next_tick = Instant::now();
    let mut last_ts_hns: i64 = -1;

    while !stop_flag.load(Ordering::Relaxed) {
        let grab_deadline = next_tick + max_grace;
        loop {
            match capturer.grab_for_tick(frame_interval) {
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
                let mut ts_hns = (next_tick.saturating_duration_since(started_at).as_nanos() / 100) as i64;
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

const AUDIO_CHUNK_FRAMES: usize = (AUDIO_SAMPLE_RATE / 50) as usize; // 20ms = 960 frames
const AUDIO_JITTER_BUFFER_FRAMES: usize = AUDIO_CHUNK_FRAMES * 2; // 40ms jitter cushion
const AUDIO_HIGH_WATER_FRAMES: usize = AUDIO_CHUNK_FRAMES * 4; // 80ms: begin gentle 1-frame drift trim
const AUDIO_MAX_FIFO_FRAMES: usize = AUDIO_CHUNK_FRAMES * 10; // 200ms: hard cap after sleep/hiccup
const AUDIO_FADE_FRAMES: usize = 64; // ~1.33ms click-free fade at underrun/resume edges

/// Independent per-source interleaved stereo FIFO with gentle clock-drift trimming
/// and click-free fade-out/fade-in on genuine silence/underrun edges.
struct AudioStreamFifo {
    samples: VecDeque<i16>, // interleaved stereo: len = frames * AUDIO_CHANNELS
    was_active: bool,
    needs_fade_in: bool,
}

impl AudioStreamFifo {
    fn new() -> Self {
        Self {
            samples: VecDeque::with_capacity(AUDIO_MAX_FIFO_FRAMES * (AUDIO_CHANNELS as usize)),
            was_active: false,
            needs_fade_in: false,
        }
    }

    fn push_interleaved(&mut self, pcm: &[i16]) {
        if pcm.is_empty() {
            return;
        }
        let ch = AUDIO_CHANNELS as usize;
        let usable = (pcm.len() / ch) * ch;
        self.samples.extend(&pcm[..usable]);

        // Hard safety cap (e.g. after system sleep/wake or extreme stall)
        let max_samples = AUDIO_MAX_FIFO_FRAMES * ch;
        if self.samples.len() > max_samples {
            let target_samples = AUDIO_JITTER_BUFFER_FRAMES * ch;
            let drop_count = ((self.samples.len() - target_samples) / ch) * ch;
            self.samples.drain(..drop_count);
            self.needs_fade_in = true;
        }
    }

    fn available_frames(&self) -> usize {
        self.samples.len() / (AUDIO_CHANNELS as usize)
    }

    /// Pop up to `target_frames` stereo frames into `out` (which is resized to `target_frames * 2`
    /// and zero-filled for any trailing silence). Applies smooth clock-drift trim above high-water
    /// and short ~1.3ms edge fades whenever transitioning to/from underrun silence.
    fn pop_frames_into(&mut self, target_frames: usize, out: &mut Vec<i16>) {
        let ch = AUDIO_CHANNELS as usize;
        let target_samples = target_frames * ch;
        out.clear();
        out.resize(target_samples, 0);

        let avail_frames = self.available_frames();
        if avail_frames == 0 {
            if self.was_active {
                self.was_active = false;
                self.needs_fade_in = true;
            }
            return;
        }

        // Gentle 1-frame (~0.1%) drift compensation if this hardware clock runs faster than master clock.
        if avail_frames > AUDIO_HIGH_WATER_FRAMES {
            for _ in 0..ch {
                let _ = self.samples.pop_front();
            }
        }

        let take_frames = self.available_frames().min(target_frames);
        let take_samples = take_frames * ch;
        for dst in out.iter_mut().take(take_samples) {
            *dst = self.samples.pop_front().unwrap_or(0);
        }

        if self.needs_fade_in && take_frames > 0 {
            let fade = take_frames.min(AUDIO_FADE_FRAMES);
            for f in 0..fade {
                let gain = (f as f32) / (fade as f32);
                for c in 0..ch {
                    let idx = f * ch + c;
                    out[idx] = ((out[idx] as f32) * gain).round() as i16;
                }
            }
            self.needs_fade_in = false;
        }

        if take_frames < target_frames {
            // Smoothly ramp to zero at the tail of an underrun/silence edge to avoid digital pops.
            let fade = take_frames.min(AUDIO_FADE_FRAMES);
            let start = take_frames - fade;
            for f in 0..fade {
                let gain = ((fade - f) as f32) / (fade as f32);
                for c in 0..ch {
                    let idx = (start + f) * ch + c;
                    out[idx] = ((out[idx] as f32) * gain).round() as i16;
                }
            }
            self.was_active = false;
            self.needs_fade_in = true;
        } else {
            self.was_active = true;
        }
    }
}

/// Gentle soft-knee limiter above ~92% full scale so loud game + loud mic never hard-clip.
#[inline]
fn mix_and_limit_sample(sum: f32) -> i16 {
    const KNEE: f32 = 30_000.0;
    const LIMIT: f32 = 32_767.0;
    const HEADROOM: f32 = LIMIT - KNEE;
    let abs = sum.abs();
    let shaped = if abs <= KNEE {
        sum
    } else {
        let excess = abs - KNEE;
        let compressed = KNEE + HEADROOM * (excess / (excess + HEADROOM));
        compressed.copysign(sum)
    };
    shaped.round().clamp(i16::MIN as f32, i16::MAX as f32) as i16
}

/// Mix a fixed-size chunk from independent system/app and microphone FIFOs into interleaved s16le bytes.
fn mix_fixed_chunk_bytes(
    sys_fifo: &mut AudioStreamFifo,
    app_fifos: &mut HashMap<u32, AudioStreamFifo>,
    per_app: bool,
    sys_vol: f32,
    mic_fifo: &mut AudioStreamFifo,
    mic_vol: f32,
    chunk_frames: usize,
    sys_scratch: &mut Vec<i16>,
    mic_scratch: &mut Vec<i16>,
    app_mix_scratch: &mut Vec<f32>,
) -> Vec<u8> {
    let total_samples = chunk_frames * (AUDIO_CHANNELS as usize);
    mic_fifo.pop_frames_into(chunk_frames, mic_scratch);

    if per_app {
        app_mix_scratch.clear();
        app_mix_scratch.resize(total_samples, 0.0);
        for fifo in app_fifos.values_mut() {
            fifo.pop_frames_into(chunk_frames, sys_scratch);
            for (acc, &v) in app_mix_scratch.iter_mut().zip(sys_scratch.iter()) {
                *acc += v as f32;
            }
        }
    } else {
        sys_fifo.pop_frames_into(chunk_frames, sys_scratch);
    }

    let mut bytes = Vec::with_capacity(total_samples * 2);
    for i in 0..total_samples {
        let s_raw = if per_app {
            app_mix_scratch[i]
        } else {
            sys_scratch[i] as f32
        };
        let m_raw = mic_scratch[i] as f32;
        let mixed = mix_and_limit_sample(s_raw * sys_vol + m_raw * mic_vol);
        bytes.extend_from_slice(&mixed.to_le_bytes());
    }
    bytes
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
    let mut app_fifos: HashMap<u32, AudioStreamFifo> = HashMap::new();
    if per_app {
        for pid in find_root_pids_for_exes(&audio_app_exes) {
            if let Ok(c) = WasapiCapture::open_process_loopback(pid) {
                app_caps.insert(pid, c);
                app_fifos.insert(pid, AudioStreamFifo::new());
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

    let mut sys_fifo = AudioStreamFifo::new();
    let mut mic_fifo = AudioStreamFifo::new();
    let mut drain_buf: Vec<i16> = Vec::with_capacity(4096);
    let mut sys_scratch: Vec<i16> = Vec::with_capacity(AUDIO_CHUNK_FRAMES * 2);
    let mut mic_scratch: Vec<i16> = Vec::with_capacity(AUDIO_CHUNK_FRAMES * 2);
    let mut app_mix_scratch: Vec<f32> = Vec::with_capacity(AUDIO_CHUNK_FRAMES * 2);

    // Master 48kHz presentation clock driven strictly by wall time minus a 40ms jitter cushion.
    // Every emitted chunk is an exact 20ms (960-frame) slice so dual-clock WASAPI packet boundaries
    // never inject zero-padded gaps or stretch the audio track relative to video.
    let mut next_audio_frame: i64 = 0;
    let mut last_reconnect_try = Instant::now();

    while !stop_flag.load(Ordering::Relaxed) {
        thread::sleep(Duration::from_millis(10));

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
                app_fifos.retain(|pid, _| live_pids.contains(pid));
                for pid in live_pids {
                    if !app_caps.contains_key(&pid) {
                        if let Ok(c) = WasapiCapture::open_process_loopback(pid) {
                            app_caps.insert(pid, c);
                            app_fifos.entry(pid).or_insert_with(AudioStreamFifo::new);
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

        // Drain each WASAPI endpoint independently into its own FIFO
        if per_app {
            let mut dead_pids = Vec::new();
            for (&pid, cap) in &app_caps {
                drain_buf.clear();
                match cap.read_samples(&mut drain_buf) {
                    Ok(()) => {
                        if let Some(fifo) = app_fifos.get_mut(&pid) {
                            fifo.push_interleaved(&drain_buf);
                        }
                    }
                    Err(_) => {
                        dead_pids.push(pid);
                    }
                }
            }
            for pid in dead_pids {
                app_caps.remove(&pid);
                app_fifos.remove(&pid);
            }
        } else if let Some(ref sys) = sys_cap {
            drain_buf.clear();
            match sys.read_samples(&mut drain_buf) {
                Ok(()) => sys_fifo.push_interleaved(&drain_buf),
                Err(hr) => {
                    counters.set_error(format!(
                        "系统音频设备切换/断开 (0x{:08X})，正在自动重连",
                        hr as u32
                    ));
                    sys_cap = None;
                    last_reconnect_try = Instant::now();
                }
            }
        }

        if let Some(ref mic) = mic_cap {
            drain_buf.clear();
            match mic.read_samples(&mut drain_buf) {
                Ok(()) => mic_fifo.push_interleaved(&drain_buf),
                Err(hr) => {
                    counters.set_error(format!(
                        "麦克风设备切换/断开 (0x{:08X})，正在自动重连",
                        hr as u32
                    ));
                    mic_cap = None;
                    last_reconnect_try = Instant::now();
                }
            }
        }

        // Target master sample position lags wall clock by 40ms jitter buffer so both
        // system playback and USB mic have arrived before we mix each 20ms slice.
        let wall_frames = ((started_at.elapsed().as_nanos() * (AUDIO_SAMPLE_RATE as u128))
            / 1_000_000_000u128) as i64;
        let target_frames = wall_frames - (AUDIO_JITTER_BUFFER_FRAMES as i64);
        if target_frames <= 0 {
            continue;
        }

        // If the thread stalled >250ms behind wall clock, resync forward cleanly.
        let max_lag_frames = (AUDIO_SAMPLE_RATE / 4) as i64; // 250ms
        if target_frames - next_audio_frame > max_lag_frames {
            next_audio_frame = target_frames - (AUDIO_CHUNK_FRAMES as i64);
        }

        let mut emitted = 0usize;
        while target_frames - next_audio_frame >= (AUDIO_CHUNK_FRAMES as i64) && emitted < 4 {
            let pcm_bytes = mix_fixed_chunk_bytes(
                &mut sys_fifo,
                &mut app_fifos,
                per_app,
                sys_vol,
                &mut mic_fifo,
                mic_vol,
                AUDIO_CHUNK_FRAMES,
                &mut sys_scratch,
                &mut mic_scratch,
                &mut app_mix_scratch,
            );
            let frames = AUDIO_CHUNK_FRAMES as i64;
            let ts_hns = (next_audio_frame * 10_000_000) / (AUDIO_SAMPLE_RATE as i64);
            let duration_hns = (frames * 10_000_000) / (AUDIO_SAMPLE_RATE as i64);
            next_audio_frame += frames;
            emitted += 1;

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
                    break;
                }
                Err(TrySendError::Disconnected(_)) => return,
            }
        }
    }
}

#[cfg(test)]
mod audio_mixer_tests {
    use super::*;

    #[test]
    fn staggered_dual_streams_have_zero_dropouts_and_exact_length() {
        let mut sys_fifo = AudioStreamFifo::new();
        let mut mic_fifo = AudioStreamFifo::new();
        let mut app_fifos = HashMap::new();
        let mut sys_scratch = Vec::new();
        let mut mic_scratch = Vec::new();
        let mut app_mix_scratch = Vec::new();

        // Pre-fill 40ms jitter cushion with a continuous 440Hz sine wave on sys and 0 on mic
        let mut sys_phase: usize = 0;
        let gen_sine = |phase: &mut usize, frames: usize, amp: f32| -> Vec<i16> {
            let mut v = Vec::with_capacity(frames * 2);
            for _ in 0..frames {
                let s = (((*phase as f32) * 2.0 * std::f32::consts::PI * 440.0 / 48_000.0).sin()
                    * amp)
                    .round() as i16;
                v.push(s);
                v.push(s);
                *phase += 1;
            }
            v
        };

        sys_fifo.push_interleaved(&gen_sine(&mut sys_phase, AUDIO_JITTER_BUFFER_FRAMES, 10_000.0));
        mic_fifo.push_interleaved(&vec![0i16; AUDIO_JITTER_BUFFER_FRAMES * 2]);

        // Simulate 100 chunks (2 seconds) where WASAPI packet lengths alternate 480 / 1440 frames on sys
        // while mic delivers steady 960 frames (the exact condition that previously injected 10ms zero gaps).
        let mut out_samples: Vec<i16> = Vec::new();
        for tick in 0..100usize {
            let sys_in_frames = if tick % 2 == 0 { 480 } else { 1440 };
            sys_fifo.push_interleaved(&gen_sine(&mut sys_phase, sys_in_frames, 10_000.0));
            mic_fifo.push_interleaved(&vec![0i16; AUDIO_CHUNK_FRAMES * 2]);

            let bytes = mix_fixed_chunk_bytes(
                &mut sys_fifo,
                &mut app_fifos,
                false,
                1.0,
                &mut mic_fifo,
                1.0,
                AUDIO_CHUNK_FRAMES,
                &mut sys_scratch,
                &mut mic_scratch,
                &mut app_mix_scratch,
            );
            for pair in bytes.chunks_exact(2) {
                out_samples.push(i16::from_le_bytes([pair[0], pair[1]]));
            }
        }

        // Exact frame count: 100 * 960 = 96,000 stereo frames (zero timeline inflation)
        assert_eq!(out_samples.len(), 100 * AUDIO_CHUNK_FRAMES * 2);

        // Verify continuous sine wave has ZERO sudden dropouts (every 5ms window must stay loud)
        let left: Vec<i16> = out_samples.iter().step_by(2).copied().collect();
        for win in left.chunks_exact(240) {
            let rms = ((win.iter().map(|&x| (x as f64) * (x as f64)).sum::<f64>()) / 240.0).sqrt();
            assert!(
                rms > 6500.0,
                "detected mid-audio dropout: 5ms RMS dropped to {rms:.1}"
            );
        }
    }

    #[test]
    fn underrun_fades_smoothly_without_hard_cliff() {
        let mut fifo = AudioStreamFifo::new();
        // Push 200 frames of constant high amplitude (10000), then ask for 960 frames
        fifo.push_interleaved(&vec![10_000i16; 200 * 2]);
        let mut out = Vec::new();
        fifo.pop_frames_into(AUDIO_CHUNK_FRAMES, &mut out);

        // Last sample before silence should have faded down near 0 (not jump 10000 -> 0)
        let last_active = out[(200 - 1) * 2];
        let first_silent = out[200 * 2];
        assert_eq!(first_silent, 0);
        assert!(
            (last_active as i32 - first_silent as i32).abs() < 400,
            "hard cliff at underrun edge: {last_active} -> {first_silent}"
        );
    }
}
