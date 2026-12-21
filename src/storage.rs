use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct StorageInfo {
    pub total_bytes: u64,
    pub file_count: u64,
    pub max_bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecordingItem {
    pub filename: String,
    pub path: String,
    pub size_bytes: u64,
    pub modified_unix: i64,
    pub game_name: String,
    pub codec: String,
    #[serde(default)]
    pub is_clip: bool,
    #[serde(default)]
    pub parent_filename: Option<String>,
    #[serde(default)]
    pub clip_range_label: Option<String>,
    #[serde(default)]
    pub is_favorite: bool,
}

fn favorites_path() -> PathBuf {
    let base = std::env::var("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    base.join("Vigil").join("favorites.json")
}

/// Load the lowercase set of favorited recording filenames (permanently protected from auto-pruning).
pub fn load_favorites() -> HashSet<String> {
    let Ok(text) = fs::read_to_string(favorites_path()) else {
        return HashSet::new();
    };
    let Ok(list) = serde_json::from_str::<Vec<String>>(&text) else {
        return HashSet::new();
    };
    list.into_iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn save_favorites(favs: &HashSet<String>) {
    let path = favorites_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut list: Vec<String> = favs.iter().cloned().collect();
    list.sort();
    if let Ok(json) = serde_json::to_string_pretty(&list) {
        let _ = fs::write(path, json);
    }
}

/// Toggle permanent favorite status for a filename; returns the new `is_favorite` state.
pub fn toggle_favorite(filename: &str) -> bool {
    let key = filename.trim().to_ascii_lowercase();
    if key.is_empty() {
        return false;
    }
    let mut favs = load_favorites();
    let now_fav = if favs.contains(&key) {
        favs.remove(&key);
        false
    } else {
        favs.insert(key);
        true
    };
    save_favorites(&favs);
    now_fav
}

fn uploaded_path() -> PathBuf {
    let base = std::env::var("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    base.join("Vigil").join("uploaded.json")
}

/// Load lowercase filenames that have already been uploaded to cloud (prevents duplicate auto-uploads).
pub fn load_uploaded_set() -> HashSet<String> {
    let Ok(text) = fs::read_to_string(uploaded_path()) else {
        return HashSet::new();
    };
    let Ok(list) = serde_json::from_str::<Vec<String>>(&text) else {
        return HashSet::new();
    };
    list.into_iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn mark_uploaded(filename: &str) {
    let key = filename.trim().to_ascii_lowercase();
    if key.is_empty() {
        return;
    }
    let mut set = load_uploaded_set();
    if set.insert(key) {
        let path = uploaded_path();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let mut list: Vec<String> = set.into_iter().collect();
        list.sort();
        if let Ok(json) = serde_json::to_string_pretty(&list) {
            let _ = fs::write(path, json);
        }
    }
}

pub fn ensure_output_dir(dir: &str) -> Result<PathBuf, String> {
    let p = PathBuf::from(dir);
    fs::create_dir_all(&p).map_err(|e| format!("无法创建输出目录 {dir}: {e}"))?;
    Ok(p)
}

pub fn scan_recordings(dir: &str, max_storage_gb: f64) -> (Vec<RecordingItem>, StorageInfo) {
    let mut items = Vec::new();
    let mut total_bytes: u64 = 0;
    let favorites = load_favorites();

    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let ext = path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if ext != "mp4" && ext != "mkv" {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let size = meta.len();
            total_bytes = total_bytes.saturating_add(size);

            let modified_unix = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);

            let filename = entry.file_name().to_string_lossy().to_string();
            let (game_name, codec, is_clip, parent_filename, clip_range_label) =
                parse_filename_meta(&filename);
            let is_favorite = favorites.contains(&filename.to_ascii_lowercase());

            items.push(RecordingItem {
                filename,
                path: path.to_string_lossy().to_string(),
                size_bytes: size,
                modified_unix,
                game_name,
                codec,
                is_clip,
                parent_filename,
                clip_range_label,
                is_favorite,
            });
        }
    }

    // Newest first
    items.sort_by(|a, b| b.modified_unix.cmp(&a.modified_unix));

    let info = StorageInfo {
        total_bytes,
        file_count: items.len() as u64,
        max_bytes: (max_storage_gb.max(1.0) * 1024.0 * 1024.0 * 1024.0) as u64,
    };

    (items, info)
}

/// Filename conventions:
/// - Raw recording: `20261210_213000_cs2_h264.mp4`
/// - Trimmed clip:  `clip_010.0s-025.0s_20261210_213000_cs2_h264.mp4` (or `..._2.mp4`)
pub fn parse_filename_meta(
    filename: &str,
) -> (String, String, bool, Option<String>, Option<String>) {
    let ext = if filename.ends_with(".mkv") {
        ".mkv"
    } else {
        ".mp4"
    };
    let mut stem = filename
        .strip_suffix(".mp4")
        .or_else(|| filename.strip_suffix(".mkv"))
        .unwrap_or(filename);

    let mut is_clip = false;
    let mut clip_range_label: Option<String> = None;
    let mut parent_filename: Option<String> = None;

    if let Some(rest) = stem.strip_prefix("clip_") {
        // Strip `<start>s-<end>s_` prefix from trimmed clip filenames
        if let Some((range_part, after_range)) = rest.split_once('_') {
            is_clip = true;
            clip_range_label = Some(range_part.to_string());
            stem = after_range;
        }
    }

    let mut parts: Vec<&str> = stem.split('_').collect();
    // Strip optional duplicate counter suffix like `_2` on trimmed clips
    if is_clip
        && parts.len() >= 5
        && parts
            .last()
            .map(|p| p.chars().all(|c| c.is_ascii_digit()))
            .unwrap_or(false)
    {
        parts.pop();
    }

    if is_clip && !parts.is_empty() {
        parent_filename = Some(format!("{}{}", parts.join("_"), ext));
    }

    if parts.len() >= 4 {
        let codec = parts.last().unwrap_or(&"H264").to_ascii_uppercase();
        let game = parts[2..parts.len() - 1].join("_");
        return (game, codec, is_clip, parent_filename, clip_range_label);
    }
    let fallback = if is_clip { "剪辑片段" } else { "Manual" };
    (
        fallback.to_string(),
        "MP4".to_string(),
        is_clip,
        parent_filename,
        clip_range_label,
    )
}

/// Delete oldest recordings until total usage is <= max_storage_gb.
/// Never deletes `active_file` or any favorited recording (permanent retention).
pub fn prune_if_needed(dir: &str, max_storage_gb: f64, active_file: Option<&str>) -> u64 {
    let (mut items, info) = scan_recordings(dir, max_storage_gb);
    if info.total_bytes <= info.max_bytes {
        return 0;
    }

    // Sort oldest first
    items.sort_by(|a, b| a.modified_unix.cmp(&b.modified_unix));

    let mut current = info.total_bytes;
    let mut deleted = 0u64;

    for item in items {
        if current <= info.max_bytes {
            break;
        }
        if item.is_favorite {
            continue;
        }
        if let Some(active) = active_file {
            if active.eq_ignore_ascii_case(&item.path) {
                continue;
            }
        }
        if fs::remove_file(&item.path).is_ok() {
            crate::r6_rec::delete_marks_sidecar(&item.path);
            let _ = fs::remove_file(format!("{}.wave.json", item.path));
            let _ = fs::remove_file(format!("{}.wave2.json", item.path));
            let _ = fs::remove_file(format!("{}.wave3.bin", item.path));
            current = current.saturating_sub(item.size_bytes);
            deleted += 1;
        }
    }

    deleted
}

pub fn delete_recording(path: &str) -> Result<(), String> {
    crate::r6_rec::delete_marks_sidecar(path);
    let _ = fs::remove_file(format!("{path}.wave.json"));
    let _ = fs::remove_file(format!("{path}.wave2.json"));
    let _ = fs::remove_file(format!("{path}.wave3.bin"));
    let mut last_err = None;
    for attempt in 0..8 {
        match fs::remove_file(path) {
            Ok(()) => return Ok(()),
            Err(e) if attempt < 7 => {
                last_err = Some(e);
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(e) => return Err(format!("删除文件失败: {e}")),
        }
    }
    Err(format!(
        "删除文件失败: {}",
        last_err.map(|e| e.to_string()).unwrap_or_default()
    ))
}

pub fn open_with_default_player(path: &str) -> Result<(), String> {
    Command::new("cmd")
        .args(["/C", "start", "", path])
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("打开视频失败: {e}"))
}

pub fn reveal_in_explorer(path: &str) -> Result<(), String> {
    let p = Path::new(path);
    if p.is_file() {
        Command::new("explorer.exe")
            .arg(format!("/select,{}", path))
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("打开资源管理器失败: {e}"))
    } else {
        Command::new("explorer.exe")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("打开目录失败: {e}"))
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}
