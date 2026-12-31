#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autostart;
mod capture;
mod clipper;
mod config;
mod cs2_gsi;
mod engine;
mod gdrive;
mod ipc;
mod match_detector;
mod mcp;
mod montage;
mod picker;
mod r6_rec;
mod storage;
mod studio;
mod ui;
mod updater;
mod uploader;
mod wallpaper;
mod watcher;

use std::process::{Child, Command};
use std::time::Duration;

use gpui_kit::component::TitleBar;
use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::*;
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM};
use windows::Win32::System::Threading::{
    CreateMutexW, ProcessSignaturePolicy, SetProcessMitigationPolicy,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, EnumWindows, GetWindowThreadProcessId, IsIconic, IsWindowVisible, MSG,
    PM_REMOVE, PeekMessageW, SW_RESTORE, SetForegroundWindow, ShowWindow, TranslateMessage,
};
use windows::core::{BOOL, w};

use engine::RecorderEngine;
use ipc::RemoteEngine;
use ui::ClipLiteApp;

/// Load the embedded monochrome 32x32 Vigil tray icon.
fn build_tray_icon() -> tray_icon::Icon {
    const TRAY_RGBA: &[u8] = include_bytes!("../assets/vigil_tray_32.rgba");
    tray_icon::Icon::from_rgba(TRAY_RGBA.to_vec(), 32, 32).expect("tray icon")
}

/// On-demand GPUI UI process (`ClipLite.exe --ui`):
/// Exits completely when the user closes the window, freeing 100% of GPUI + D3D11 + thread pool RAM.
fn run_ui_process() {
    // Use standard HWND D3D11 SwapChain (DXGI_ALPHA_MODE_IGNORE) instead of DirectComposition
    // premultiplied alpha, eliminating Windows DWM transparent-bleed glitches on the top header.
    unsafe {
        std::env::set_var("GPUI_DISABLE_DIRECT_COMPOSITION", "1");
    }
    let Some(remote) = RemoteEngine::from_env() else {
        return;
    };
    let dark = remote.snapshot().config.dark_mode;

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            Theme::change(
                if dark { ThemeMode::Dark } else { ThemeMode::Light },
                None,
                cx,
            );

            let default_size = if let Some(disp) = cx.primary_display() {
                let db = disp.bounds().size;
                let max_w = (f32::from(db.width) - 72.0).max(960.0);
                let max_h = (f32::from(db.height) - 88.0).max(640.0);
                let w = (f32::from(db.width) * 0.84)
                    .clamp(1280.0, 1680.0)
                    .min(max_w);
                let h = (f32::from(db.height) * 0.84)
                    .clamp(760.0, 1000.0)
                    .min(max_h);
                size(px(w.round()), px(h.round()))
            } else {
                size(px(1480.), px(900.))
            };

            let opts = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    default_size,
                    cx,
                ))),
                window_min_size: Some(size(px(960.), px(640.))),
                window_background: WindowBackgroundAppearance::Opaque,
                ..TitleBar::window_options()
            };
            let rem_win = remote.clone();
            gpui_kit::open_window(opts, cx, move |window, cx| {
                Theme::change(
                    if dark { ThemeMode::Dark } else { ThemeMode::Light },
                    Some(window),
                    cx,
                );
                cx.new(|cx| ClipLiteApp::new(rem_win, window, cx))
            })
            .detach_and_log_err(cx);

            // Quit UI process as soon as the window is closed -> 0 MB UI footprint in background!
            cx.spawn(async move |cx| loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let closed = cx.update(|cx| cx.windows().is_empty());
                if closed {
                    let _ = cx.update(|cx| cx.quit());
                    break;
                }
            })
            .detach();
        });
}

fn spawn_ui_child(port: u16, secret: &str, open_update_check: bool) -> Option<Child> {
    let exe = std::env::current_exe().ok()?;
    let mut cmd = Command::new(exe);
    cmd.arg("--ui")
        .env("CLIPLITE_IPC_PORT", port.to_string())
        .env("CLIPLITE_IPC_SECRET", secret);
    if open_update_check {
        cmd.env("VIGIL_CHECK_UPDATE", "1");
    }
    cmd.spawn().ok()
}

fn run_smoke_test(out_path: String) {
    use crate::capture::wgc::CaptureTarget;
    use crate::capture::{RecordingSession, StartParams};
    use crate::config::VideoCodec;
    use std::sync::atomic::Ordering;

    let params = StartParams {
        output_path: out_path.clone(),
        target: CaptureTarget::PrimaryMonitor,
        fps: 30,
        bitrate_kbps: 12_000,
        codec: VideoCodec::H264,
        capture_system_audio: true,
        audio_mode: crate::config::AudioCaptureMode::AllSystem,
        audio_app_exes: Vec::new(),
        sys_audio_volume: 1.0,
        capture_mic_audio: false,
        mic_device_id: String::new(),
        mic_audio_volume: 1.0,
    };

    match RecordingSession::start(params) {
        Ok(sess) => {
            let w = sess.width;
            let h = sess.height;
            let enc = sess.active_encoder.clone();
            let counters = sess.counters.clone();
            std::thread::sleep(Duration::from_secs(2));
            sess.stop();
            let frames = counters.total_frames.load(Ordering::Relaxed);
            let dropped = counters.dropped_frames.load(Ordering::Relaxed);
            let audio = counters.audio_samples.load(Ordering::Relaxed);
            let err = counters
                .last_error
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            let size = std::fs::metadata(&out_path).map(|m| m.len()).unwrap_or(0);
            let dur = clipper::get_mp4_duration_sec(&out_path).unwrap_or(0.0);
            let trim_info = match clipper::trim_mp4_lossless(&out_path, 0.2, (dur - 0.2).max(1.0)) {
                Ok(tp) => {
                    let tsize = std::fs::metadata(&tp).map(|m| m.len()).unwrap_or(0);
                    let tdur = clipper::get_mp4_duration_sec(&tp.to_string_lossy()).unwrap_or(0.0);
                    let _ = std::fs::remove_file(&tp);
                    format!("trim_ok=true trim_bytes={tsize} trim_dur={tdur:.2}s")
                }
                Err(te) => format!("trim_ok=false trim_err={te}"),
            };
            let summary = format!(
                "OK path={out_path} res={w}x{h} encoder={enc} frames={frames} dropped={dropped} audio_frames={audio} bytes={size} dur={dur:.2}s {trim_info} err={err}"
            );
            let _ = std::fs::write(format!("{out_path}.log"), &summary);
        }
        Err(e) => {
            let _ = std::fs::write(format!("{out_path}.log"), format!("ERR: {e}"));
        }
    }
}

struct SingleInstanceGuard(HANDLE);

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

fn acquire_single_instance() -> Option<SingleInstanceGuard> {
    let handle = unsafe { CreateMutexW(None, false, w!("Local\\VigilTrayHostMutex")) }.ok()?;
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        let _ = unsafe { CloseHandle(handle) };
        return None;
    }
    Some(SingleInstanceGuard(handle))
}

fn bring_pid_window_to_front(target_pid: u32) {
    struct Ctx {
        pid: u32,
        found: HWND,
    }
    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = unsafe { &mut *(lparam.0 as *mut Ctx) };
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return BOOL(1);
        }
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == ctx.pid {
            ctx.found = hwnd;
            return BOOL(0);
        }
        BOOL(1)
    }

    let mut ctx = Ctx {
        pid: target_pid,
        found: HWND::default(),
    };
    let _ = unsafe { EnumWindows(Some(cb), LPARAM(&mut ctx as *mut _ as isize)) };
    if !ctx.found.0.is_null() {
        unsafe {
            if IsIconic(ctx.found).as_bool() {
                let _ = ShowWindow(ctx.found, SW_RESTORE);
            }
            let _ = SetForegroundWindow(ctx.found);
        }
    }
}

/// Argus-style ultra-lightweight tray host process (NO GPUI initialized -> ~5-12 MB RAM, ~4 threads).
fn run_tray_host(open_ui_on_start: bool) {
    let Some(_instance_guard) = acquire_single_instance() else {
        // Another Vigil tray host is already running — avoid duplicate watchers/recordings.
        return;
    };

    autostart::sync_path_if_enabled();

    let engine = RecorderEngine::new();
    let (ipc_port, ipc_secret) = ipc::start_ipc_server(engine.clone()).expect("ipc");

    let menu = Menu::new();
    let item_open = MenuItem::new("打开 Vigil", true, None);
    let item_toggle = MenuItem::new("开始 / 停止录制", true, None);
    let item_folder = MenuItem::new("打开录像目录", true, None);
    let item_update = MenuItem::new("检查更新", true, None);
    let item_quit = MenuItem::new("彻底退出", true, None);
    let _ = menu.append_items(&[&item_open, &item_toggle, &item_folder, &item_update, &item_quit]);

    let id_open = item_open.id().clone();
    let id_toggle = item_toggle.id().clone();
    let id_folder = item_folder.id().clone();
    let id_update = item_update.id().clone();
    let id_quit = item_quit.id().clone();

    let tray: TrayIcon = TrayIconBuilder::new()
        .with_icon(build_tray_icon())
        .with_tooltip("Vigil · Pure Rust 原生游戏录制")
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()
        .expect("tray");

    // Apply any already-cached newer release to tray tooltip/menu immediately
    {
        let cfg = engine.snapshot().config;
        if cfg.auto_check_updates {
            if let (_, Some(rel)) = updater::load_cached_state(&cfg.update_repo) {
                if rel.version != cfg.ignored_update_version {
                    item_update.set_text(format!("发现新版本 v{}（点击更新）", rel.version));
                    let _ = tray.set_tooltip(Some(format!(
                        "Vigil · 发现新版本 v{}（点击打开更新）",
                        rel.version
                    )));
                }
            }
        }
    }

    // Lightweight background release watcher (runs once right after startup, then every 6h)
    let update_stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (update_tx, update_rx) = std::sync::mpsc::channel::<Option<updater::ReleaseInfo>>();
    {
        let eng_u = engine.clone();
        let stop_u = update_stop.clone();
        let startup_delay = if open_ui_on_start { 5 } else { 2 };
        let force_on_startup = !open_ui_on_start;
        std::thread::spawn(move || {
            let sleep_interruptible = |secs: u64, stop: &std::sync::atomic::AtomicBool| -> bool {
                for _ in 0..secs {
                    if stop.load(std::sync::atomic::Ordering::Acquire) {
                        return false;
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
                !stop.load(std::sync::atomic::Ordering::Acquire)
            };

            if !sleep_interruptible(startup_delay, &stop_u) {
                return;
            }
            let mut is_first_check = true;
            loop {
                let cfg = eng_u.snapshot().config;
                if is_first_check || cfg.auto_check_updates {
                    let force = is_first_check && force_on_startup;
                    if let Ok(res) =
                        updater::check_for_updates(force, &cfg.update_repo, &cfg.update_github_token)
                    {
                        match res {
                            updater::UpdateCheckResult::Available { release, .. }
                                if release.version != cfg.ignored_update_version =>
                            {
                                let _ = update_tx.send(Some(release));
                            }
                            _ => {
                                let _ = update_tx.send(None);
                            }
                        }
                    }
                }
                is_first_check = false;
                if !sleep_interruptible(6 * 3600, &stop_u) {
                    break;
                }
            }
        });
    }

    let mut ui_child: Option<Child> = if open_ui_on_start {
        spawn_ui_child(ipc_port, &ipc_secret, false)
    } else {
        None
    };

    // Trim unused startup pages immediately for minimal background footprint
    trim_working_set();

    const HOTKEY_BOOKMARK_ID: i32 = 1;
    let mut active_hotkey = String::new();
    let sync_hotkey = |desired: &str, current: &mut String| {
        if desired == current.as_str() {
            return;
        }
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey,
            UnregisterHotKey,
        };
        unsafe {
            let _ = UnregisterHotKey(None, HOTKEY_BOOKMARK_ID);
        }
        *current = desired.to_string();
        let binding: Option<(HOT_KEY_MODIFIERS, u32)> = match desired.trim() {
            "F8" => Some((MOD_NOREPEAT, 0x77)),
            "F9" => Some((MOD_NOREPEAT, 0x78)),
            "F10" => Some((MOD_NOREPEAT, 0x79)),
            "Ctrl+F8" => Some((MOD_CONTROL | MOD_NOREPEAT, 0x77)),
            "Alt+M" => Some((MOD_ALT | MOD_NOREPEAT, 0x4D)),
            _ => None,
        };
        if let Some((mods, vk)) = binding {
            unsafe {
                let _ = RegisterHotKey(None, HOTKEY_BOOKMARK_ID, mods, vk);
            }
        }
    };
    sync_hotkey(&engine.snapshot().config.bookmark_hotkey, &mut active_hotkey);

    let graceful_stop_flag = config::AppConfig::config_path().parent().map(|d| d.join(".graceful_stop")).unwrap_or_else(|| std::path::PathBuf::from(".graceful_stop"));
    let _ = std::fs::remove_file(&graceful_stop_flag);

    let mut msg = MSG::default();
    let mut hotkey_check_tick: u32 = 0;
    let mut down_registered=false;
    loop {
        hotkey_check_tick = hotkey_check_tick.wrapping_add(1);
        if hotkey_check_tick % 20 == 0 {
            use windows::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey,UnregisterHotKey,MOD_ALT,MOD_NOREPEAT};
            let snap=engine.snapshot();
            let want_down=snap.recording && snap.active_file.to_ascii_lowercase().contains("rainbowsix") && studio::Options::read().mode==3;
            if want_down && !down_registered {down_registered=unsafe{RegisterHotKey(None,2,MOD_ALT|MOD_NOREPEAT,0x77)}.is_ok();}
            if !want_down && down_registered {let _=unsafe{UnregisterHotKey(None,2)};down_registered=false;}
            let desired = snap.config.bookmark_hotkey;
            sync_hotkey(&desired, &mut active_hotkey);
        }

        let mut system_ending = false;
        // Pump Win32 messages for tray icon & global hotkey
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            // WM_HOTKEY (0x0312)
            if msg.message == 0x0312 && msg.wParam.0 as i32 == HOTKEY_BOOKMARK_ID {
                let _ = engine.add_bookmark();
            }
            if msg.message==0x0312 && msg.wParam.0==2 && down_registered { let _=engine.add_down(); }
            // WM_CLOSE (0x0010), WM_QUERYENDSESSION (0x0011), WM_QUIT (0x0012), WM_ENDSESSION (0x0016)
            if matches!(msg.message, 0x0010 | 0x0011 | 0x0012 | 0x0016) {
                system_ending = true;
            }
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        // Check graceful shutdown sentinel written by installer/updater before force-kill
        if !system_ending && hotkey_check_tick % 4 == 0 && graceful_stop_flag.exists() {
            let _ = std::fs::remove_file(&graceful_stop_flag);
            system_ending = true;
        }
        if system_ending {
            update_stop.store(true, std::sync::atomic::Ordering::Release);
            unsafe {
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::UnregisterHotKey(
                    None,
                    HOTKEY_BOOKMARK_ID,
                );
            }
            if let Some(ref mut child) = ui_child {
                let _ = child.kill();
            }
            engine.stop_recording();
            break;
        }

        // Reap exited UI child cleanly
        if let Some(ref mut child) = ui_child {
            if let Ok(Some(_)) = child.try_wait() {
                ui_child = None;
                trim_working_set();
            }
        }

        while let Ok(maybe_rel) = update_rx.try_recv() {
            if let Some(rel) = maybe_rel {
                item_update.set_text(format!("发现新版本 v{}（点击更新）", rel.version));
                let _ = tray.set_tooltip(Some(format!(
                    "Vigil · 发现新版本 v{}（点击打开更新）",
                    rel.version
                )));
            } else {
                item_update.set_text("检查更新");
                let _ = tray.set_tooltip(Some("Vigil · Pure Rust 原生游戏录制"));
            }
        }

        let mut want_open = false;
        let mut want_update_open = false;
        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = ev
            {
                want_open = true;
            }
        }

        let mut want_quit = false;
        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            if ev.id == id_open {
                want_open = true;
            } else if ev.id == id_toggle {
                let eng = engine.clone();
                std::thread::spawn(move || {
                    if eng.snapshot().recording {
                        eng.stop_recording();
                    } else {
                        let _ = eng.start_manual(Some("Manual".into()), None);
                    }
                });
            } else if ev.id == id_folder {
                let dir = engine.snapshot().config.output_dir;
                let _ = storage::reveal_in_explorer(&dir);
            } else if ev.id == id_update {
                want_open = true;
                want_update_open = true;
            } else if ev.id == id_quit {
                want_quit = true;
            }
        }

        if want_open {
            if let Some(ref child) = ui_child {
                bring_pid_window_to_front(child.id());
            } else {
                ui_child = spawn_ui_child(ipc_port, &ipc_secret, want_update_open);
            }
        }

        if want_quit {
            update_stop.store(true, std::sync::atomic::Ordering::Release);
            if let Some(ref mut child) = ui_child {
                let _ = child.kill();
            }
            engine.stop_recording();
            break;
        }

        std::thread::sleep(Duration::from_millis(50));
    }
}

fn trim_working_set() {
    use windows::Win32::System::ProcessStatus::K32EmptyWorkingSet;
    use windows::Win32::System::Threading::GetCurrentProcess;
    unsafe {
        let _ = K32EmptyWorkingSet(GetCurrentProcess());
    }
}

/// Block third-party game overlay DLL injection (e.g. GamePP GPP64.dll / shade64.dll, RTSS)
/// which hooks D3D11 Present and corrupts GPUI DirectComposition alpha (causing white/transparent header).
/// Allows Microsoft + Windows Store signed binaries (including WHQL GPU drivers & HEVC codec extensions).
fn block_third_party_overlay_dlls() {
    // PROCESS_MITIGATION_BINARY_SIGNATURE_POLICY: bit 0 = MicrosoftSignedOnly, bit 1 = StoreSignedOnly
    let policy_flags: u32 = 0x1 | 0x2;
    unsafe {
        let _ = SetProcessMitigationPolicy(
            ProcessSignaturePolicy,
            (&policy_flags as *const u32).cast(),
            std::mem::size_of::<u32>(),
        );
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--mcp") {
        mcp::run_stdio_server();
        return;
    }
    // Keep Windows shell dialogs and external links isolated from the recorder and UI.
    if args.get(1).is_some_and(|a| a == picker::OPEN_CREDIT_ARG) {
        let ok = args.len() == 3 && picker::run_credit_child(&args[2]);
        std::process::exit(if ok { 0 } else { 1 });
    }
    if args.get(1).is_some_and(|a| a == picker::PICK_WALLPAPER_ARG) {
        picker::run_picker_child("选择自定义背景", "", true);
        return;
    }
    if args.len() >= 2 && args[1] == picker::PICK_FOLDER_ARG {
        let title = args.get(2).map(|s| s.as_str()).unwrap_or("选择文件夹");
        let initial = args.get(3).map(|s| s.as_str()).unwrap_or("");
        picker::run_picker_child(title, initial, false);
        return;
    }

    block_third_party_overlay_dlls();
    if args.len() >= 3 && args[1] == "--smoke-test" {
        run_smoke_test(args[2].clone());
        return;
    }
    if args.iter().any(|a| a == "--ui") {
        run_ui_process();
        return;
    }
    let start_in_tray = args.iter().any(|a| a == "--tray");
    run_tray_host(!start_in_tray);
}
