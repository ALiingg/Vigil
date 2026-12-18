//! Windows per-user auto-start via `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
//! Launches `VigilRecorder.exe --tray` silently in the system tray (~2.8 MB RAM, zero UAC required).

use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW,
    RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::core::{PCWSTR, w};

const RUN_KEY_PATH: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const VALUE_NAME: PCWSTR = w!("Vigil");

fn read_run_value() -> Option<String> {
    let mut hkey = HKEY::default();
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY_PATH, Some(0), KEY_QUERY_VALUE, &mut hkey) }
        .is_err()
    {
        return None;
    }

    let mut byte_len: u32 = 0;
    let query_ok =
        unsafe { RegQueryValueExW(hkey, VALUE_NAME, None, None, None, Some(&mut byte_len)) }.is_ok();
    if !query_ok || byte_len <= 2 {
        let _ = unsafe { RegCloseKey(hkey) };
        return None;
    }

    let mut buf = vec![0u8; byte_len as usize];
    let read_ok = unsafe {
        RegQueryValueExW(
            hkey,
            VALUE_NAME,
            None,
            None,
            Some(buf.as_mut_ptr()),
            Some(&mut byte_len),
        )
    }
    .is_ok();
    let _ = unsafe { RegCloseKey(hkey) };
    if !read_ok {
        return None;
    }

    let utf16: Vec<u16> = buf[..byte_len as usize]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&w| w != 0)
        .collect();
    if utf16.is_empty() {
        None
    } else {
        Some(String::from_utf16_lossy(&utf16))
    }
}

/// Extract the executable path from a Run command line such as `"C:\...\Vigil.exe" --tray`.
fn extract_exe_path(cmd: &str) -> &str {
    let trimmed = cmd.trim();
    if let Some(rest) = trimmed.strip_prefix('"') {
        rest.split('"').next().unwrap_or("")
    } else {
        trimmed.split_whitespace().next().unwrap_or("")
    }
}

pub fn is_enabled() -> bool {
    read_run_value().is_some()
}

/// Migrate a stale Run entry (e.g. after upgrading from legacy `Vigil.exe` to `VigilRecorder.exe`)
/// to the currently running executable, without hijacking a valid separate installation.
pub fn sync_path_if_enabled() {
    let Some(existing_cmd) = read_run_value() else {
        return;
    };
    let Ok(current_exe) = std::env::current_exe() else {
        return;
    };
    let existing_exe = extract_exe_path(&existing_cmd);
    let desired_cmd = format!("\"{}\" --tray", current_exe.to_string_lossy());
    if existing_cmd.eq_ignore_ascii_case(&desired_cmd) {
        return;
    }

    let existing_path = Path::new(existing_exe);
    let points_to_legacy_vigil = existing_path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("Vigil.exe"));
    if points_to_legacy_vigil || existing_exe.is_empty() || !existing_path.exists() {
        let _ = set_enabled(true);
    }
}

pub fn set_enabled(enable: bool) -> Result<(), String> {
    let mut hkey = HKEY::default();
    unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY_PATH, Some(0), KEY_SET_VALUE, &mut hkey) }
        .ok()
        .map_err(|e| format!("打开注册表 Run 键失败: {e}"))?;

    let res = if enable {
        let exe = std::env::current_exe()
            .map_err(|e| format!("获取 VigilRecorder.exe 路径失败: {e}"))?
            .to_string_lossy()
            .to_string();
        let cmd = format!("\"{exe}\" --tray");
        let wide: Vec<u16> = std::ffi::OsStr::new(&cmd)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let bytes = unsafe {
            std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * 2)
        };
        unsafe { RegSetValueExW(hkey, VALUE_NAME, Some(0), REG_SZ, Some(bytes)) }
            .ok()
            .map_err(|e| format!("写入开机自启失败: {e}"))
    } else {
        // Ignore ERROR_FILE_NOT_FOUND when already disabled
        let _ = unsafe { RegDeleteValueW(hkey, VALUE_NAME) };
        Ok(())
    };

    let _ = unsafe { RegCloseKey(hkey) };
    res
}