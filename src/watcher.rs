use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible,
};
use windows::core::BOOL;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WindowProcess {
    pub exe_name: String,
    pub window_title: String,
    pub pid: u32,
    pub hwnd: isize,
    pub is_fullscreen: bool,
    pub is_foreground: bool,
}

const SYSTEM_EXCLUDES: &[&str] = &[
    "explorer.exe",
    "applicationframehost.exe",
    "shellexperiencehost.exe",
    "searchhost.exe",
    "startmenuexperiencehost.exe",
    "textinputhost.exe",
    "dwm.exe",
    "cliplite.exe",
    "vigil.exe",
    "vigilrecorder.exe",
    "argus.exe",
    "antigravity.exe",
    "code.exe",
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "windowsterminal.exe",
    "powershell.exe",
    "cmd.exe",
    "taskmgr.exe",
];

/// Enumerate all PID -> exe_name pairs via `CreateToolhelp32Snapshot`.
/// Never calls `OpenProcess`, so kernel anti-cheats (BattlEye, Vanguard, ACE, EAC) cannot block it!
fn snapshot_pid_exe_map() -> HashMap<u32, String> {
    let mut map = HashMap::new();
    let Ok(snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return map;
    };

    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };

    if unsafe { Process32FirstW(snap, &mut entry) }.is_ok() {
        loop {
            let end = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let exe = String::from_utf16_lossy(&entry.szExeFile[..end]);
            if !exe.is_empty() {
                map.insert(entry.th32ProcessID, exe);
            }
            if unsafe { Process32NextW(snap, &mut entry) }.is_err() {
                break;
            }
        }
    }

    let _ = unsafe { CloseHandle(snap) };
    map
}

struct EnumCtx<'a> {
    pid_map: &'a HashMap<u32, String>,
    fg_hwnd: HWND,
    /// Map pid -> (index in `items`, score) so we always pick the main/largest/foreground game window.
    best_by_pid: HashMap<u32, (usize, (bool, bool, i64))>,
    items: Vec<WindowProcess>,
}

unsafe extern "system" fn enum_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = unsafe { &mut *(lparam.0 as *mut EnumCtx) };

    if !unsafe { IsWindowVisible(hwnd) }.as_bool() || unsafe { IsIconic(hwnd) }.as_bool() {
        return BOOL(1);
    }

    let title_len = unsafe { GetWindowTextLengthW(hwnd) };
    if title_len <= 0 {
        return BOOL(1);
    }

    let mut pid: u32 = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 {
        return BOOL(1);
    }

    let Some(exe_name) = ctx.pid_map.get(&pid).cloned() else {
        return BOOL(1);
    };

    let mut title_buf = vec![0u16; (title_len + 1) as usize];
    let copied = unsafe { GetWindowTextW(hwnd, &mut title_buf) };
    let title = String::from_utf16_lossy(&title_buf[..copied as usize])
        .trim()
        .to_string();
    if title.is_empty() {
        return BOOL(1);
    }

    let mut rect = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
        return BOOL(1);
    }
    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    if w < 240 || h < 180 {
        return BOOL(1);
    }

    let is_fullscreen = is_rect_fullscreen(hwnd, &rect);
    let is_foreground = hwnd == ctx.fg_hwnd;
    let area = (w as i64).saturating_mul(h as i64);
    let score = (is_foreground, is_fullscreen, area);

    let item = WindowProcess {
        exe_name,
        window_title: title,
        pid,
        hwnd: hwnd.0 as isize,
        is_fullscreen,
        is_foreground,
    };

    if let Some(&(idx, prev_score)) = ctx.best_by_pid.get(&pid) {
        if score > prev_score {
            ctx.items[idx] = item;
            ctx.best_by_pid.insert(pid, (idx, score));
        }
    } else {
        let idx = ctx.items.len();
        ctx.items.push(item);
        ctx.best_by_pid.insert(pid, (idx, score));
    }

    BOOL(1)
}

fn is_rect_fullscreen(hwnd: HWND, rect: &RECT) -> bool {
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY) };
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !unsafe { GetMonitorInfoW(monitor, &mut mi) }.as_bool() {
        return false;
    }
    let mw = mi.rcMonitor.right - mi.rcMonitor.left;
    let mh = mi.rcMonitor.bottom - mi.rcMonitor.top;
    let rw = rect.right - rect.left;
    let rh = rect.bottom - rect.top;
    rw >= mw - 4 && rh >= mh - 4
}

pub fn list_window_processes() -> Vec<WindowProcess> {
    let pid_map = snapshot_pid_exe_map();
    let fg_hwnd = unsafe { GetForegroundWindow() };
    let mut ctx = EnumCtx {
        pid_map: &pid_map,
        fg_hwnd,
        best_by_pid: HashMap::new(),
        items: Vec::new(),
    };
    let _ = unsafe { EnumWindows(Some(enum_window_proc), LPARAM(&mut ctx as *mut _ as isize)) };

    ctx.items.sort_by(|a, b| {
        b.is_fullscreen
            .cmp(&a.is_fullscreen)
            .then_with(|| b.is_foreground.cmp(&a.is_foreground))
            .then_with(|| a.exe_name.to_lowercase().cmp(&b.exe_name.to_lowercase()))
    });
    ctx.items
}

pub fn find_matching_game(
    processes: &[WindowProcess],
    watchlist: &[String],
    auto_detect_fullscreen: bool,
) -> Option<WindowProcess> {
    // 1. Watchlist match from visible windows (has exact HWND & foreground state)
    for proc in processes {
        if watchlist
            .iter()
            .any(|w| w.eq_ignore_ascii_case(&proc.exe_name))
        {
            return Some(proc.clone());
        }
    }

    // 2. Fallback: match watchlist directly against Toolhelp32 process snapshot
    //    (catches games minimized/Alt-Tabbed or with hidden/exclusive windows)
    let pid_map = snapshot_pid_exe_map();
    for (pid, exe) in pid_map {
        if watchlist.iter().any(|w| w.eq_ignore_ascii_case(&exe)) {
            return Some(WindowProcess {
                exe_name: exe.clone(),
                window_title: exe,
                pid,
                hwnd: 0,
                is_fullscreen: false,
                is_foreground: false,
            });
        }
    }

    // 3. Optional fullscreen heuristic (excludes browsers/editors/system apps)
    if auto_detect_fullscreen {
        for proc in processes {
            if proc.is_fullscreen && proc.is_foreground {
                let lower = proc.exe_name.to_ascii_lowercase();
                if !SYSTEM_EXCLUDES.iter().any(|ex| *ex == lower) {
                    return Some(proc.clone());
                }
            }
        }
    }

    None
}
