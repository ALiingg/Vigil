use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chrono::Local;
use serde::{Deserialize, Serialize};

use crate::capture::wgc::CaptureTarget;
use crate::capture::{RecordingSession, StartParams};
use crate::config::{AppConfig, AutoCloudUploadMode, CaptureMode, ShareProvider};
use crate::match_detector::{self, SmartMatchDetector, SupportedGameInfo};
use crate::storage::{self, RecordingItem, StorageInfo};
use crate::watcher::{self, WindowProcess};

static AUTO_CLOUD_SYNC_BUSY: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct EngineSnapshot {
    pub recording: bool,
    pub manual_mode: bool,
    pub active_game: String,
    pub active_file: String,
    pub active_encoder: String,
    #[serde(default)]
    pub active_capture_mode: String,
    #[serde(default)]
    pub capture_warning: String,
    #[serde(default)]
    pub border_warning: String,
    pub match_state: String,
    pub elapsed_sec: f64,
    pub total_frames: u64,
    pub dropped_frames: u64,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bookmark_count: u32,
    pub last_error: String,
    pub storage: StorageInfo,
    pub config: AppConfig,
}

struct EngineInner {
    config: AppConfig,
    session: Option<RecordingSession>,
    manual_mode: bool,
    auto_suppressed_until_lobby: bool,
    detector_reset_pending: bool,
    active_game: String,
    match_state: String,
    last_game_seen: Option<Instant>,
    bookmark_count: u32,
    last_error: String,
    cached_processes: Vec<WindowProcess>,
    cached_recordings: Vec<RecordingItem>,
    cached_storage: StorageInfo,
    cached_supported: Vec<SupportedGameInfo>,
}

#[derive(Clone)]
pub struct RecorderEngine {
    inner: Arc<Mutex<EngineInner>>,
}

impl RecorderEngine {
    pub fn new() -> Self {
        let config = AppConfig::load();
        let _ = storage::ensure_output_dir(&config.output_dir);
        let (recordings, storage_info) =
            storage::scan_recordings(&config.output_dir, config.max_storage_gb);
        let processes = watcher::list_window_processes();
        let supported = match_detector::scan_supported_games(
            &config.tarkov_log_dir,
            &config.r6_dir,
            &config.custom_game_paths,
        );

        let inner = Arc::new(Mutex::new(EngineInner {
            config,
            session: None,
            manual_mode: false,
            auto_suppressed_until_lobby: false,
            detector_reset_pending: false,
            active_game: String::new(),
            match_state: "等待游戏启动".to_string(),
            last_game_seen: None,
            bookmark_count: 0,
            last_error: String::new(),
            cached_processes: processes,
            cached_recordings: recordings,
            cached_storage: storage_info,
            cached_supported: supported,
        }));

        let engine = Self { inner };
        engine.spawn_watcher_thread();
        engine
    }

    fn spawn_watcher_thread(&self) {
        let eng = self.clone();
        let _ = thread::Builder::new()
            .name("cliplite-watcher".into())
            .spawn(move || {
                crate::cs2_gsi::start_gsi_listener();
                let mut tick: u64 = 0;
                let mut detector = SmartMatchDetector::new();
                let mut game_active_prev = false;
                let mut last_start_fail: Option<Instant> = None;

                loop {
                    // Faster 1s tick when a game is running (accurate smart match detection),
                    // relaxed 3s tick when idle.
                    let sleep_secs = if game_active_prev { 1 } else { 3 };
                    thread::sleep(Duration::from_secs(sleep_secs));
                    tick += 1;

                    // Snapshot config under a brief lock so disk/network I/O never stalls IPC `snapshot()`.
                    let (cfg_snap, manual_mode, reset_detector) = {
                        let Ok(mut st) = eng.inner.lock() else {
                            continue;
                        };
                        let reset = st.detector_reset_pending;
                        if reset {
                            st.detector_reset_pending = false;
                        }
                        (st.config.clone(), st.manual_mode, reset)
                    };

                    if reset_detector {
                        detector.reset();
                    }

                    let auto_enabled = cfg_snap.auto_record && !manual_mode;
                    let procs = if auto_enabled {
                        Some(watcher::list_window_processes())
                    } else {
                        None
                    };
                    let scanned_recs = if tick % 8 == 0 {
                        Some(storage::scan_recordings(
                            &cfg_snap.output_dir,
                            cfg_snap.max_storage_gb,
                        ))
                    } else {
                        None
                    };

                    // Evaluate smart match detector completely lock-free (avoids blocking UI IPC on
                    // Tarkov/R6 directory scans or LoL Live Port TLS probes).
                    let matched_eval = if let Some(ref p) = procs {
                        if let Some(game) = watcher::find_matching_game(
                            p,
                            &cfg_snap.game_watchlist,
                            cfg_snap.auto_detect_fullscreen,
                        ) {
                            let eval_opt = if cfg_snap.smart_match_only {
                                Some(detector.evaluate(
                                    &game.exe_name,
                                    game.pid,
                                    game.hwnd,
                                    &cfg_snap.tarkov_log_dir,
                                    &cfg_snap.r6_dir,
                                    cfg_snap.match_start_delay_sec,
                                    cfg_snap.lobby_grace_sec,
                                ))
                            } else {
                                None
                            };
                            Some(Some((game, eval_opt)))
                        } else {
                            detector.reset();
                            Some(None)
                        }
                    } else {
                        None
                    };

                    let mut start_req: Option<(String, Option<(isize, u32)>)> = None;
                    let mut should_stop = false;

                    {
                        let Ok(mut st) = eng.inner.lock() else {
                            continue;
                        };
                        if let Some(ref p) = procs {
                            st.cached_processes = p.clone();
                        }
                        if let Some((recs, info)) = scanned_recs {
                            st.cached_recordings = recs;
                            st.cached_storage = info;
                        }

                        if let Some(match_res) = matched_eval {
                            if st.config.auto_record && !st.manual_mode {
                                if let Some((game, eval_opt)) = match_res {
                                    game_active_prev = true;
                                    st.last_game_seen = Some(Instant::now());

                                    let should_record_now = if let Some(eval) = eval_opt {
                                        st.match_state = eval.status_label;
                                        eval.in_match
                                    } else {
                                        st.match_state = format!("全程录制 ({})", game.exe_name);
                                        true
                                    };

                                    if should_record_now {
                                        if let Some(ref sess) = st.session {
                                            if sess.is_aborted() {
                                                // Writer aborted due to GPU driver TDR/reset: finalize & release immediately.
                                                should_stop = true;
                                            }
                                        } else if st.auto_suppressed_until_lobby {
                                            st.match_state = if st.config.smart_match_only {
                                                "已手动停止本局（回大厅后自动恢复监控）".to_string()
                                            } else {
                                                "已手动停止（退出游戏或手动开始后恢复）".to_string()
                                            };
                                        } else {
                                            let target_win = match st.config.capture_mode {
                                                CaptureMode::GameWindow => Some((game.hwnd, game.pid)),
                                                CaptureMode::Monitor => None,
                                            };
                                            start_req = Some((game.exe_name, target_win));
                                        }
                                    } else {
                                        st.auto_suppressed_until_lobby = false;
                                        if st.session.is_some() {
                                            should_stop = true;
                                        }
                                    }
                                } else {
                                    game_active_prev = false;
                                    st.auto_suppressed_until_lobby = false;
                                    st.match_state = "等待游戏启动".to_string();
                                    if st.session.is_some() {
                                        let grace =
                                            Duration::from_secs(st.config.stop_grace_sec as u64);
                                        if let Some(seen) = st.last_game_seen {
                                            if seen.elapsed() >= grace {
                                                should_stop = true;
                                            }
                                        } else {
                                            should_stop = true;
                                        }
                                    }
                                }
                            }
                        }
                    }

                    if let Some((game_exe, hwnd)) = start_req {
                        // Back off 15s after a failed start so we never spam 0-byte stub files every second.
                        let in_cooldown = last_start_fail
                            .map(|t| t.elapsed() < Duration::from_secs(15))
                            .unwrap_or(false);
                        if !in_cooldown {
                            if eng.start_recording_internal(game_exe, hwnd, false).is_err() {
                                last_start_fail = Some(Instant::now());
                            } else {
                                last_start_fail = None;
                            }
                        }
                    } else if should_stop {
                        eng.stop_recording_internal(false);
                    }

                    // Drain real-time CS2 GSI kill/death highlight events while recording CS2
                    let cs2_events = crate::cs2_gsi::take_pending_events();
                    if !cs2_events.is_empty() {
                        if let Ok(st) = eng.inner.lock() {
                            if let Some(sess) = st.session.as_ref() {
                                if sess.output_path.to_ascii_lowercase().contains("cs2") {
                                    let elapsed_sec = sess.started_at.elapsed().as_secs_f64();
                                    for ev in cs2_events {
                                        let kind = if ev.is_kill { "kill" } else { "death" };
                                        let label = if ev.is_kill {
                                            let hs = if ev.headshot { " 爆头" } else { "" };
                                            let mk = if ev.multi_kill >= 2 {
                                                format!(" {}杀", ev.multi_kill)
                                            } else {
                                                String::new()
                                            };
                                            format!("R{} 击杀{}{}", ev.round, hs, mk)
                                        } else {
                                            format!("R{} 阵亡", ev.round)
                                        };
                                        let _ = crate::r6_rec::append_game_mark(
                                            &sess.output_path,
                                            elapsed_sec,
                                            kind,
                                            ev.round,
                                            label,
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            });
    }

    pub fn start_manual(&self, target_label: Option<String>, hwnd: Option<isize>) -> Result<(), String> {
        let label = target_label.unwrap_or_else(|| "Manual".to_string());
        let target_win = hwnd.and_then(|h| {
            if h != 0 {
                Some((h, watcher::pid_for_hwnd(h)))
            } else {
                None
            }
        });
        self.start_recording_internal(label, target_win, true)
    }

    fn start_recording_internal(
        &self,
        game_label: String,
        target_window: Option<(isize, u32)>,
        manual: bool,
    ) -> Result<(), String> {
        let (cfg, already_recording) = {
            let st = self.inner.lock().map_err(|_| "引擎锁异常".to_string())?;
            (st.config.clone(), st.session.is_some())
        };
        if already_recording {
            return Ok(());
        }

        let out_dir = storage::ensure_output_dir(&cfg.output_dir)?;
        let safe_name: String = game_label
            .trim_end_matches(".exe")
            .trim_end_matches(".EXE")
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' })
            .collect();
        let safe_name = if safe_name.is_empty() {
            "Clip".to_string()
        } else {
            safe_name
        };

        let ts = Local::now().format("%Y%m%d_%H%M%S");
        let codec_tag = cfg.codec.short_name().to_ascii_lowercase().replace('.', "");
        let filename = format!("{ts}_{safe_name}_{codec_tag}.mp4");
        let out_path = out_dir.join(filename).to_string_lossy().to_string();

        // Enforce storage quota before starting a new recording
        storage::prune_if_needed(&cfg.output_dir, cfg.max_storage_gb, Some(&out_path));

        let target = match target_window {
            Some((h, pid)) if h != 0 || pid != 0 => CaptureTarget::Window { hwnd: h, pid },
            _ => CaptureTarget::PrimaryMonitor,
        };

        let mut audio_app_exes = cfg.audio_app_whitelist.clone();
        if cfg.audio_include_active_game && !game_label.is_empty() && game_label != "Manual" {
            let exe_name = if game_label.to_ascii_lowercase().ends_with(".exe") {
                game_label.clone()
            } else {
                format!("{game_label}.exe")
            };
            if !audio_app_exes
                .iter()
                .any(|e| e.eq_ignore_ascii_case(&exe_name))
            {
                audio_app_exes.push(exe_name);
            }
        }

        let out_path_for_cleanup = out_path.clone();
        let params = StartParams {
            output_path: out_path,
            target,
            fps: cfg.fps,
            bitrate_kbps: cfg.bitrate_kbps,
            codec: cfg.codec.clone(),
            capture_system_audio: cfg.capture_system_audio,
            audio_mode: cfg.audio_mode.clone(),
            audio_app_exes,
            sys_audio_volume: cfg.sys_audio_volume,
            capture_mic_audio: cfg.capture_mic_audio,
            mic_device_id: cfg.mic_device_id.clone(),
            mic_audio_volume: cfg.mic_audio_volume,
        };

        match RecordingSession::start(params) {
            Ok(session) => {
                if let Ok(mut st) = self.inner.lock() {
                    st.session = Some(session);
                    st.manual_mode = manual;
                    st.auto_suppressed_until_lobby = false;
                    st.active_game = game_label;
                    st.last_game_seen = Some(Instant::now());
                    st.bookmark_count = 0;
                    st.last_error.clear();
                }
                Ok(())
            }
            Err(e) => {
                // Clean up any 0-byte orphan MP4 file created before BeginWriting failed.
                if let Ok(meta) = std::fs::metadata(&out_path_for_cleanup) {
                    if meta.len() == 0 {
                        let _ = std::fs::remove_file(&out_path_for_cleanup);
                    }
                }
                if let Ok(mut st) = self.inner.lock() {
                    st.last_error = e.clone();
                }
                Err(e)
            }
        }
    }

    pub fn stop_recording(&self) {
        self.stop_recording_internal(true);
    }

    fn stop_recording_internal(&self, user_initiated: bool) {
        let (session, dir, max_gb, r6_dir) = {
            let Ok(mut st) = self.inner.lock() else {
                return;
            };
            if user_initiated && st.session.is_some() && st.config.auto_record {
                // Prevent the 1s auto-record watcher from immediately restarting this same match.
                st.auto_suppressed_until_lobby = true;
                st.detector_reset_pending = true;
            }
            st.manual_mode = false;
            st.active_game.clear();
            st.last_game_seen = None;
            st.bookmark_count = 0;
            (
                st.session.take(),
                st.config.output_dir.clone(),
                st.config.max_storage_gb,
                st.config.r6_dir.clone(),
            )
        };

        if let Some(sess) = session {
            let finished_path = sess.output_path.clone();
            let dur_sec = sess.started_at.elapsed().as_secs_f64();
            sess.stop();
            // Enforce storage quota immediately after finishing a recording (never deleting the just-finished file).
            storage::prune_if_needed(&dir, max_gb, Some(&finished_path));
            // Background-extract R6 `.rec` kill/death highlights into `<mp4>.marks.json` so Clips tab opens instantly.
            if finished_path.to_ascii_lowercase().contains("rainbowsix") {
                let marks_path = finished_path.clone();
                let mode=crate::studio::Options::read().mode;
                let studio_eng=self.clone();
                std::thread::spawn(move || {
                    if mode>0 {std::thread::sleep(std::time::Duration::from_secs(3));}
                    let marks=crate::r6_rec::load_or_extract_marks(&marks_path, dur_sec, &r6_dir);
                    if mode>0 && !marks.is_empty(){
                        if let Err(e)=crate::studio::export(&marks_path,dur_sec,mode,&marks){
                            if let Ok(mut st)=studio_eng.inner.lock(){st.last_error=format!("彩六集锦：{e}");}
                        }
                        studio_eng.refresh_recordings();
                    }
                });
            }
            self.refresh_recordings();
            self.spawn_auto_cloud_sync(Some(finished_path));
        } else {
            self.refresh_recordings();
        }
    }

    /// Background single-flight auto cloud uploader:
    /// - `Immediate`: upload the just-finished recording immediately after finalization.
    /// - `WhenOverThreshold`: when local storage exceeds `auto_cloud_threshold_gb`, upload the
    ///   oldest recordings first (optionally deleting non-favorite local copies after confirmed upload).
    pub fn spawn_auto_cloud_sync(&self, just_finished_path: Option<String>) {
        let cfg = {
            let Ok(st) = self.inner.lock() else {
                return;
            };
            st.config.clone()
        };

        if cfg.auto_cloud_upload == AutoCloudUploadMode::Manual {
            return;
        }
        // Check cloud backend readiness before spawning
        let ready = match cfg.share_provider {
            ShareProvider::GoogleDrive => crate::gdrive::is_connected(),
            ShareProvider::CustomServer => {
                !cfg.share_server_url.trim().is_empty() && !cfg.share_server_token.trim().is_empty()
            }
        };
        if !ready {
            return;
        }
        if AUTO_CLOUD_SYNC_BUSY
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }

        let eng = self.clone();
        thread::spawn(move || {
            struct BusyGuard;
            impl Drop for BusyGuard {
                fn drop(&mut self) {
                    AUTO_CLOUD_SYNC_BUSY.store(false, Ordering::Release);
                }
            }
            let _guard = BusyGuard;

            let upload_one = |file_path: &str, cfg: &AppConfig| -> Result<(), String> {
                match cfg.share_provider {
                    ShareProvider::GoogleDrive => {
                        let favs = storage::load_favorites();
                        crate::gdrive::upload_video_and_share(
                            &cfg.gdrive_client_id,
                            &cfg.gdrive_client_secret,
                            &cfg.gdrive_folder_name,
                            cfg.gdrive_max_storage_gb,
                            file_path,
                            &favs,
                        )
                        .map(|_| ())
                    }
                    ShareProvider::CustomServer => crate::uploader::upload_clip_to_server(
                        &cfg.share_server_url,
                        &cfg.share_server_token,
                        file_path,
                    )
                    .map(|_| ()),
                }
            };

            let maybe_delete_local = |file_path: &str, is_favorite: bool, cfg: &AppConfig| {
                if !cfg.auto_cloud_delete_local || is_favorite {
                    return;
                }
                let _ = std::fs::remove_file(file_path);
                let _ = std::fs::remove_file(format!("{file_path}.marks.json"));
                let _ = std::fs::remove_file(format!("{file_path}.wave.json"));
                let _ = std::fs::remove_file(format!("{file_path}.wave2.json"));
                let _ = std::fs::remove_file(format!("{file_path}.wave3.bin"));
            };

            let mut changed = false;
            match cfg.auto_cloud_upload {
                AutoCloudUploadMode::Manual => {}
                AutoCloudUploadMode::Immediate => {
                    if let Some(path) = just_finished_path {
                        let meta_len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                        let fname = std::path::Path::new(&path)
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("")
                            .to_string();
                        if meta_len >= 1_048_576 && !fname.is_empty() {
                            let favs = storage::load_favorites();
                            let is_fav = favs.contains(&fname.to_ascii_lowercase());
                            if upload_one(&path, &cfg).is_ok() {
                                storage::mark_uploaded(&fname);
                                maybe_delete_local(&path, is_fav, &cfg);
                                changed = true;
                            }
                        }
                    }
                }
                AutoCloudUploadMode::WhenOverThreshold => {
                    let threshold_bytes =
                        (cfg.auto_cloud_threshold_gb.max(1.0) * 1024.0 * 1024.0 * 1024.0) as u64;
                    let (mut recs, info) =
                        storage::scan_recordings(&cfg.output_dir, cfg.max_storage_gb);
                    if info.total_bytes > threshold_bytes {
                        let mut remaining_over = info.total_bytes - threshold_bytes;
                        let uploaded = storage::load_uploaded_set();
                        // Sort oldest -> newest so oldest recordings offload first
                        recs.sort_by_key(|r| r.modified_unix);

                        for rec in recs {
                            if remaining_over == 0 {
                                break;
                            }
                            // Never touch currently recording file
                            let snap = eng.snapshot();
                            if snap.recording && snap.active_file.eq_ignore_ascii_case(&rec.path) {
                                continue;
                            }
                            if rec.size_bytes < 1_048_576 {
                                continue;
                            }
                            let key = rec.filename.to_ascii_lowercase();
                            if uploaded.contains(&key) {
                                // Already backed up previously: if delete_local is enabled and not favorite, free it
                                if cfg.auto_cloud_delete_local && !rec.is_favorite {
                                    maybe_delete_local(&rec.path, rec.is_favorite, &cfg);
                                    remaining_over = remaining_over.saturating_sub(rec.size_bytes);
                                    changed = true;
                                }
                                continue;
                            }
                            match upload_one(&rec.path, &cfg) {
                                Ok(()) => {
                                    storage::mark_uploaded(&rec.filename);
                                    maybe_delete_local(&rec.path, rec.is_favorite, &cfg);
                                    remaining_over = remaining_over.saturating_sub(rec.size_bytes);
                                    changed = true;
                                }
                                Err(_) => {
                                    // Stop batch on network/auth error to avoid hammering server
                                    break;
                                }
                            }
                        }
                    }
                }
            }

            if changed {
                eng.refresh_recordings();
            }
        });
    }

    pub fn refresh_recordings(&self) {
        let (dir, max_gb) = {
            let Ok(st) = self.inner.lock() else {
                return;
            };
            (st.config.output_dir.clone(), st.config.max_storage_gb)
        };
        let (recs, info) = storage::scan_recordings(&dir, max_gb);
        if let Ok(mut st) = self.inner.lock() {
            st.cached_recordings = recs;
            st.cached_storage = info;
        }
    }

    pub fn refresh_processes(&self) {
        let procs = watcher::list_window_processes();
        if let Ok(mut st) = self.inner.lock() {
            st.cached_processes = procs;
        }
    }

    pub fn update_config(&self, mut new_cfg: AppConfig) -> Result<(), String> {
        new_cfg.sanitize();
        new_cfg.save()?;
        let _ = storage::ensure_output_dir(&new_cfg.output_dir);
        let (recs, info) = storage::scan_recordings(&new_cfg.output_dir, new_cfg.max_storage_gb);
        let supported = match_detector::scan_supported_games(
            &new_cfg.tarkov_log_dir,
            &new_cfg.r6_dir,
            &new_cfg.custom_game_paths,
        );
        let trigger_threshold = new_cfg.auto_cloud_upload == AutoCloudUploadMode::WhenOverThreshold;
        if let Ok(mut st) = self.inner.lock() {
            st.auto_suppressed_until_lobby = false;
            st.config = new_cfg;
            st.cached_recordings = recs;
            st.cached_storage = info;
            st.cached_supported = supported;
        }
        if trigger_threshold {
            self.spawn_auto_cloud_sync(None);
        }
        Ok(())
    }

    pub fn add_watchlist_game(&self, exe_name: String) -> Result<(), String> {
        let trimmed = exe_name.trim().to_string();
        if trimmed.is_empty() {
            return Ok(());
        }
        let mut cfg = self.snapshot().config;
        if !cfg
            .game_watchlist
            .iter()
            .any(|g| g.eq_ignore_ascii_case(&trimmed))
        {
            cfg.game_watchlist.push(trimmed);
            self.update_config(cfg)?;
        }
        Ok(())
    }

    pub fn remove_watchlist_game(&self, exe_name: &str) -> Result<(), String> {
        let mut cfg = self.snapshot().config;
        cfg.game_watchlist
            .retain(|g| !g.eq_ignore_ascii_case(exe_name));
        self.update_config(cfg)
    }

    pub fn add_down(&self)->Option<()>{
        let st=self.inner.lock().ok()?;
        let sess=st.session.as_ref()?;
        if !sess.output_path.to_lowercase().contains("rainbowsix"){return None}
        crate::r6_rec::append_game_mark(&sess.output_path,sess.started_at.elapsed().as_secs_f64(),"down",0,"击倒".into()).ok()
    }
    /// Record a manual highlight bookmark at the current recording timestamp (global hotkey).
    /// Returns `Some((bookmark_index, video_sec))` when actively recording, or `None` when idle.
    pub fn add_bookmark(&self) -> Option<(usize, f64)> {
        let (path, sec, play_sound) = {
            let Ok(st) = self.inner.lock() else {
                return None;
            };
            let sess = st.session.as_ref()?;
            (
                sess.output_path.clone(),
                sess.started_at.elapsed().as_secs_f64(),
                st.config.bookmark_sound,
            )
        };
        let count = crate::r6_rec::append_manual_mark(&path, sec).ok()?;
        if let Ok(mut st) = self.inner.lock() {
            st.bookmark_count = count as u32;
        }
        if play_sound {
            thread::spawn(|| {
                use windows::Win32::System::Diagnostics::Debug::Beep;
                unsafe {
                    let _ = Beep(1046, 45);
                    let _ = Beep(1318, 55);
                }
            });
        }
        Some((count, sec))
    }

    pub fn snapshot(&self) -> EngineSnapshot {
        let Ok(st) = self.inner.lock() else {
            return EngineSnapshot {
                recording: false,
                manual_mode: false,
                active_game: String::new(),
                active_file: String::new(),
                active_encoder: String::new(),
                active_capture_mode: String::new(),
                capture_warning: String::new(),
                border_warning: String::new(),
                match_state: String::new(),
                elapsed_sec: 0.0,
                total_frames: 0,
                dropped_frames: 0,
                width: 0,
                height: 0,
                fps: 60,
                bookmark_count: 0,
                last_error: "内部锁异常".to_string(),
                storage: StorageInfo::default(),
                config: AppConfig::default(),
            };
        };

        if let Some(ref sess) = st.session {
            let sess_err = sess
                .counters
                .last_error
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            let active_capture_mode = sess
                .counters
                .capture_mode_label
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            let capture_warning = sess
                .counters
                .capture_warning
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            let border_warning = sess
                .counters
                .border_warning
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            EngineSnapshot {
                recording: true,
                manual_mode: st.manual_mode,
                active_game: st.active_game.clone(),
                active_file: sess.output_path.clone(),
                active_encoder: sess.active_encoder.clone(),
                active_capture_mode,
                capture_warning,
                border_warning,
                match_state: st.match_state.clone(),
                elapsed_sec: sess.started_at.elapsed().as_secs_f64(),
                total_frames: sess.counters.total_frames.load(Ordering::Relaxed),
                dropped_frames: sess.counters.dropped_frames.load(Ordering::Relaxed),
                width: sess.width,
                height: sess.height,
                fps: sess.fps,
                bookmark_count: st.bookmark_count,
                last_error: if sess_err.is_empty() {
                    st.last_error.clone()
                } else {
                    sess_err
                },
                storage: st.cached_storage.clone(),
                config: st.config.clone(),
            }
        } else {
            EngineSnapshot {
                recording: false,
                manual_mode: false,
                active_game: String::new(),
                active_file: String::new(),
                active_encoder: format!("MF {} 硬件编码 (待命)", st.config.codec.short_name()),
                active_capture_mode: match st.config.capture_mode {
                    CaptureMode::GameWindow => "仅游戏窗口".to_string(),
                    CaptureMode::Monitor => "主显示器".to_string(),
                },
                capture_warning: String::new(),
                border_warning: String::new(),
                match_state: st.match_state.clone(),
                elapsed_sec: 0.0,
                total_frames: 0,
                dropped_frames: 0,
                width: 0,
                height: 0,
                fps: st.config.fps,
                bookmark_count: 0,
                last_error: st.last_error.clone(),
                storage: st.cached_storage.clone(),
                config: st.config.clone(),
            }
        }
    }

    pub fn recordings(&self) -> Vec<RecordingItem> {
        self.inner
            .lock()
            .map(|st| st.cached_recordings.clone())
            .unwrap_or_default()
    }

    pub fn processes(&self) -> Vec<WindowProcess> {
        self.inner
            .lock()
            .map(|st| st.cached_processes.clone())
            .unwrap_or_default()
    }

    pub fn supported_games(&self) -> Vec<SupportedGameInfo> {
        self.inner
            .lock()
            .map(|st| st.cached_supported.clone())
            .unwrap_or_default()
    }

    pub fn rescan_supported_games(&self) -> Vec<SupportedGameInfo> {
        let (log_dir, r6_dir, custom_paths) = self
            .inner
            .lock()
            .map(|st| {
                (
                    st.config.tarkov_log_dir.clone(),
                    st.config.r6_dir.clone(),
                    st.config.custom_game_paths.clone(),
                )
            })
            .unwrap_or_default();
        let scanned = match_detector::scan_supported_games(&log_dir, &r6_dir, &custom_paths);
        if let Ok(mut st) = self.inner.lock() {
            st.cached_supported = scanned.clone();
        }
        scanned
    }

    /// Immediately probe running processes & match state right after configuring a game path
    /// or saving settings. If a monitored game is already in-match (or full-session auto-record
    /// is enabled), start recording immediately without waiting for the background poll interval.
    pub fn detect_and_start_if_in_game(&self) -> Option<String> {
        let procs = watcher::list_window_processes();
        let (start_req, status_msg) = {
            let Ok(mut st) = self.inner.lock() else {
                return None;
            };
            st.cached_processes = procs.clone();
            if st.session.is_some() {
                return Some(format!("当前已在录制中：{}", st.active_game));
            }
            if !st.config.auto_record {
                return None;
            }
            st.auto_suppressed_until_lobby = false;
            let matched = watcher::find_matching_game(
                &procs,
                &st.config.game_watchlist,
                st.config.auto_detect_fullscreen,
            );
            let Some(game) = matched else {
                return None;
            };
            st.last_game_seen = Some(Instant::now());

            let (should_record_now, label) = if st.config.smart_match_only {
                let mut detector = SmartMatchDetector::new();
                let eval = detector.evaluate(
                    &game.exe_name,
                    game.pid,
                    game.hwnd,
                    &st.config.tarkov_log_dir,
                    &st.config.r6_dir,
                    0, // immediate probe: no artificial start delay when user explicitly configured mid-game
                    st.config.lobby_grace_sec,
                );
                st.match_state = eval.status_label.clone();
                (eval.in_match, eval.status_label)
            } else {
                let lbl = format!("全程录制 ({})", game.exe_name);
                st.match_state = lbl.clone();
                (true, lbl)
            };

            if should_record_now {
                let target_win = match st.config.capture_mode {
                    CaptureMode::GameWindow => Some((game.hwnd, game.pid)),
                    CaptureMode::Monitor => None,
                };
                (
                    Some((game.exe_name.clone(), target_win)),
                    format!("检测到 {} 正在游戏中（{}），已立即开始录制！", game.exe_name, label),
                )
            } else {
                (
                    None,
                    format!("检测到 {} 正在运行（{}），进入对局后将立即开录", game.exe_name, label),
                )
            }
        };

        if let Some((exe, hwnd)) = start_req {
            match self.start_recording_internal(exe.clone(), hwnd, false) {
                Ok(_) => Some(status_msg),
                Err(e) => Some(format!("检测到 {exe} 正在游戏中，但启动录制失败：{e}")),
            }
        } else {
            Some(status_msg)
        }
    }
}
