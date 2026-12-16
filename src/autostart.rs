//! Windows per-user auto-start via `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
//! Launches `Vigil.exe --tray` silently in the system tray (~2.8 MB RAM, zero UAC required).

use std::os::windows::ffi::OsStrExt;

use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW,
    RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::core::{PCWSTR, w};

const RUN_KEY_PATH: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const VALUE_NAME: PCWSTR = w!("Vigil");

pub fn is_enabled() -> bool {
    let mut hkey = HKEY::default();
    let status = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY_PATH, Some(0), KEY_QUERY_VALUE, &mut hkey) };
    if status.is_err() {
        return false;
    }
    let mut size: u32 = 0;
    let exists = unsafe { RegQueryValueExW(hkey, VALUE_NAME, None, None, None, Some(&mut size)) }.is_ok()
        && size > 2;
    let _ = unsafe { RegCloseKey(hkey) };
    exists
}

pub fn set_enabled(enable: bool) -> Result<(), String> {
    let mut hkey = HKEY::default();
    unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY_PATH, Some(0), KEY_SET_VALUE, &mut hkey) }
        .ok()
        .map_err(|e| format!("打开注册表 Run 键失败: {e}"))?;

    let res = if enable {
        let exe = std::env::current_exe()
            .map_err(|e| format!("获取 Vigil.exe 路径失败: {e}"))?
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
