//! Isolated Windows native folder and background image pickers.
//!
//! Inspired by Arke's `picker.rs`: because `IFileOpenDialog` loads third-party Windows shell
//! extensions into the host process, Vigil spawns a short-lived child (`Vigil.exe --pick-folder`)
//! without `ProcessSignaturePolicy` so the native folder explorer opens cleanly without polluting
//! the UI process or triggering DLL signature blocks.

use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize,
};
use windows::Win32::UI::Shell::{Common::COMDLG_FILTERSPEC, FOS_FILEMUSTEXIST};
use windows::Win32::UI::Shell::{
    FOS_DONTADDTORECENT, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, FileOpenDialog,
    IFileOpenDialog, IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
};
use windows::core::{PCWSTR, w};

pub const PICK_WALLPAPER_ARG: &str = "--pick-wallpaper";

pub const PICK_FOLDER_ARG: &str = "--pick-folder";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Spawn an isolated `Vigil.exe --pick-folder` child and return the chosen folder path (or `None` if canceled).
/// Run this on a background thread so the GPUI UI thread never blocks while the user browses.
pub fn pick_folder_blocking(title: &str, initial_dir: &str) -> Option<String> {
    pick_blocking(PICK_FOLDER_ARG, title, initial_dir)
}

pub fn pick_wallpaper_blocking() -> Option<String> {
    pick_blocking(PICK_WALLPAPER_ARG, "", "")
}

fn pick_blocking(arg: &str, title: &str, initial_dir: &str) -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let mut cmd = Command::new(exe);
    cmd.arg(arg)
        .arg(title)
        .arg(initial_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);

    let output = cmd.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let chosen = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if chosen.is_empty() {
        None
    } else {
        Some(chosen)
    }
}

/// Child entry point for either picker. Cancellation writes nothing.
pub fn run_picker_child(title: &str, initial_dir: &str, wallpaper: bool) {
    if let Some(path) = show_dialog(title, initial_dir, wallpaper) {
        let mut out = std::io::stdout();
        let _ = writeln!(out, "{path}");
        let _ = out.flush();
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn show_dialog(title: &str, initial_dir: &str, wallpaper: bool) -> Option<String> {
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let res = (|| -> Option<String> {
        let dialog: IFileOpenDialog =
            unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) }.ok()?;

        let w_title = to_wide(title);
        let _ = unsafe { dialog.SetTitle(PCWSTR(w_title.as_ptr())) };

        let opts = unsafe { dialog.GetOptions() }.ok()?;
        let mode = if wallpaper {
            let filter = COMDLG_FILTERSPEC {
                pszName: w!("图片 (PNG, JPEG, WebP)"),
                pszSpec: w!("*.png;*.jpg;*.jpeg;*.webp"),
            };
            unsafe { dialog.SetFileTypes(&[filter]) }.ok()?;
            FOS_FILEMUSTEXIST
        } else {
            FOS_PICKFOLDERS
        };
        unsafe {
            dialog.SetOptions(
                opts | mode | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_DONTADDTORECENT,
            )
        }
        .ok()?;

        let trimmed = initial_dir.trim();
        if !trimmed.is_empty() && Path::new(trimmed).exists() {
            let w_dir = to_wide(trimmed);
            if let Ok(item) = unsafe {
                SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(w_dir.as_ptr()), None)
            } {
                let _ = unsafe { dialog.SetFolder(&item) };
            }
        }

        if unsafe { dialog.Show(Some(HWND::default())) }.is_err() {
            return None;
        }
        let item = unsafe { dialog.GetResult() }.ok()?;
        let pwstr = unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }.ok()?;
        let chosen = unsafe { pwstr.to_string() }.ok();
        unsafe { CoTaskMemFree(Some(pwstr.0.cast())) };
        chosen
    })();
    unsafe { CoUninitialize() };
    res
}
