use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::Deserialize;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalUnlock,
};

use crate::gdrive::CloudVideoItem;

const CF_UNICODETEXT: u32 = 13;

#[derive(Debug, Deserialize)]
pub struct UploadResult {
    pub id: String,
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub code_url: String,
    pub url: String,
    pub raw_url: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct ShareAccountInfo {
    pub username: String,
    pub role: String,
    pub used_bytes: u64,
    pub quota_bytes: u64,
}

#[derive(Debug, Deserialize)]
struct MeResponse {
    user: MeUser,
    #[serde(default)]
    public_base_url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MeUser {
    username: String,
    role: String,
    used_bytes: u64,
    quota_bytes: u64,
}

#[derive(Debug, Deserialize)]
struct ShareItemDto {
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    filename: String,
    #[serde(default)]
    ext: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    size_bytes: u64,
    #[serde(default)]
    created_unix: i64,
    #[serde(default)]
    is_favorite: bool,
}

#[derive(Debug, Deserialize)]
struct FavoriteResp {
    is_favorite: bool,
}

/// Percent-encode non-ASCII or unsafe header bytes so `X-Clip-Title` is always valid HTTP/1.1 ASCII
/// (matched by `decode_percent_header` on the Vigil Share server).
fn encode_percent_header(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b' ') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

struct ProgressReader {
    inner: File,
    sent: Option<Arc<AtomicU64>>,
}

impl Read for ProgressReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n > 0 {
            if let Some(ref c) = self.sent {
                c.fetch_add(n as u64, Ordering::Relaxed);
            }
        }
        Ok(n)
    }
}

/// Stream an MP4 file directly to a `cliplite-server` instance (`POST /api/upload`).
pub fn upload_clip_to_server(
    server_url: &str,
    token: &str,
    file_path: &str,
) -> Result<UploadResult, String> {
    upload_clip_to_server_with_progress(server_url, token, file_path, None)
}

pub fn upload_clip_to_server_with_progress(
    server_url: &str,
    token: &str,
    file_path: &str,
    sent_counter: Option<Arc<AtomicU64>>,
) -> Result<UploadResult, String> {
    let base = server_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err("请先在「设置」里填写分享服务器地址（例如 http://127.0.0.1:8787）".to_string());
    }

    let path = Path::new(file_path);
    let file = File::open(path).map_err(|e| format!("打开视频文件失败: {e}"))?;
    let title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("ClipLite");
    let encoded_title = encode_percent_header(title);

    let filename = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("clip.mp4");
    let encoded_filename = encode_percent_header(filename);

    let endpoint = format!("{base}/api/upload");
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_write(Duration::from_secs(300))
        .timeout_read(Duration::from_secs(60))
        .build();

    let mut req = agent
        .post(&endpoint)
        .set("Content-Type", "video/mp4")
        .set("X-Clip-Title", &encoded_title)
        .set("X-Filename", &encoded_filename);

    let tok = token.trim();
    if !tok.is_empty() {
        req = req.set("Authorization", &format!("Bearer {tok}"));
    }

    let reader = ProgressReader {
        inner: file,
        sent: sent_counter,
    };
    let resp = req.send(reader).map_err(|e| match e {
        ureq::Error::Status(code, r) => {
            let body = r.into_string().unwrap_or_default();
            format!("服务器返回 HTTP {code}: {body}")
        }
        ureq::Error::Transport(t) => format!("连接分享服务器失败: {t}"),
    })?;

    resp.into_json::<UploadResult>()
        .map_err(|e| format!("解析服务器返回失败: {e}"))
}

fn share_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(60))
        .build()
}

fn normalize_base(server_url: &str) -> Result<String, String> {
    let base = server_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err("请先在「设置 → 在线分享」填写 Vigil Share 服务器地址".to_string());
    }
    Ok(base.to_string())
}

fn format_unix_ts(unix: i64) -> String {
    if unix <= 0 {
        return "-".to_string();
    }
    // Simple UTC+0 YYYY-MM-DD HH:MM fallback using chrono
    chrono::DateTime::from_timestamp(unix, 0)
        .map(|dt| {
            dt.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "-".to_string())
}

/// Verify Vigil Share server reachability & personal API token via `GET /api/me`.
pub fn test_share_connection(server_url: &str, token: &str) -> Result<ShareAccountInfo, String> {
    let base = normalize_base(server_url)?;
    let tok = token.trim();
    if tok.is_empty() {
        return Err("请填写个人 API Token（在 Vigil Share 网页「个人设置」中生成）".to_string());
    }
    let resp = share_agent()
        .get(&format!("{base}/api/me"))
        .set("Authorization", &format!("Bearer {tok}"))
        .call()
        .map_err(|e| match e {
            ureq::Error::Status(401, _) => "API Token 无效或已被吊销 (HTTP 401)".to_string(),
            ureq::Error::Status(403, _) => "账号已被停用或无权限 (HTTP 403)".to_string(),
            ureq::Error::Status(code, r) => {
                format!("服务器返回 HTTP {code}: {}", r.into_string().unwrap_or_default())
            }
            ureq::Error::Transport(t) => format!("连接服务器失败: {t}"),
        })?;
    let me: MeResponse = resp
        .into_json()
        .map_err(|e| format!("解析 /api/me 失败（请确认服务端已升级到 v2）: {e}"))?;
    Ok(ShareAccountInfo {
        username: me.user.username,
        role: me.user.role,
        used_bytes: me.user.used_bytes,
        quota_bytes: me.user.quota_bytes,
    })
}

/// List video items stored in Vigil Share (`GET /api/items`), returning items + user quota bytes.
pub fn list_share_videos(
    server_url: &str,
    token: &str,
) -> Result<(Vec<CloudVideoItem>, Option<u64>), String> {
    let base = normalize_base(server_url)?;
    let tok = token.trim();
    if tok.is_empty() {
        return Err("请先在「设置 → 在线分享」填写个人 API Token".to_string());
    }
    let agent = share_agent();

    let me_opt = agent
        .get(&format!("{base}/api/me"))
        .set("Authorization", &format!("Bearer {tok}"))
        .call()
        .ok()
        .and_then(|r| r.into_json::<MeResponse>().ok());
    let quota_bytes = me_opt.as_ref().map(|m| m.user.quota_bytes);
    let share_base = me_opt
        .and_then(|m| m.public_base_url)
        .map(|s| s.trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| base.clone());

    let resp = agent
        .get(&format!("{base}/api/items"))
        .set("Authorization", &format!("Bearer {tok}"))
        .call()
        .map_err(|e| match e {
            ureq::Error::Status(401, _) => "API Token 无效或已过期 (HTTP 401)".to_string(),
            ureq::Error::Status(code, r) => {
                format!("拉取列表失败 HTTP {code}: {}", r.into_string().unwrap_or_default())
            }
            ureq::Error::Transport(t) => format!("连接 Vigil Share 失败: {t}"),
        })?;

    let dtos: Vec<ShareItemDto> = resp
        .into_json()
        .map_err(|e| format!("解析云端视频列表失败: {e}"))?;

    let mut out = Vec::new();
    for dto in dtos {
        let ext_low = dto.ext.to_ascii_lowercase();
        let is_video = dto.kind == "video"
            || matches!(ext_low.as_str(), "mp4" | "mkv" | "webm" | "mov");
        if !is_video {
            continue;
        }
        let name = if !dto.filename.is_empty() {
            dto.filename
        } else if !dto.title.is_empty() {
            format!("{}.{}", dto.title, if dto.ext.is_empty() { "mp4" } else { &dto.ext })
        } else {
            format!("{}.mp4", dto.id)
        };
        let ext = if dto.ext.is_empty() { "mp4".to_string() } else { dto.ext };
        let share_url = format!("{share_base}/v/{}", dto.id);
        let raw_url = format!("{base}/raw/{}.{ext}", dto.id);
        out.push(CloudVideoItem {
            id: dto.id,
            name,
            size_bytes: dto.size_bytes,
            created_time: format_unix_ts(dto.created_unix),
            share_url,
            raw_url,
            is_favorite: dto.is_favorite,
        });
    }
    Ok((out, quota_bytes))
}

/// Toggle favorite/permanent-keep flag on a Vigil Share item (`POST /api/items/{id}/favorite`).
pub fn toggle_share_favorite(server_url: &str, token: &str, item_id: &str) -> Result<bool, String> {
    let base = normalize_base(server_url)?;
    let resp = share_agent()
        .post(&format!("{base}/api/items/{item_id}/favorite"))
        .set("Authorization", &format!("Bearer {}", token.trim()))
        .call()
        .map_err(|e| match e {
            ureq::Error::Status(code, r) => {
                format!("收藏操作失败 HTTP {code}: {}", r.into_string().unwrap_or_default())
            }
            ureq::Error::Transport(t) => format!("连接服务器失败: {t}"),
        })?;
    let fav: FavoriteResp = resp
        .into_json()
        .map_err(|e| format!("解析收藏结果失败: {e}"))?;
    Ok(fav.is_favorite)
}

/// Delete a non-favorite item from Vigil Share (`DELETE /api/items/{id}`).
pub fn delete_share_item(server_url: &str, token: &str, item_id: &str) -> Result<(), String> {
    let base = normalize_base(server_url)?;
    share_agent()
        .delete(&format!("{base}/api/items/{item_id}"))
        .set("Authorization", &format!("Bearer {}", token.trim()))
        .call()
        .map_err(|e| match e {
            ureq::Error::Status(409, _) => "该文件已收藏受永久保护，请先取消收藏再删除".to_string(),
            ureq::Error::Status(code, r) => {
                format!("删除失败 HTTP {code}: {}", r.into_string().unwrap_or_default())
            }
            ureq::Error::Transport(t) => format!("连接服务器失败: {t}"),
        })?;
    Ok(())
}

/// Stream-download a Vigil Share video into `%TEMP%\vigil_cloud_cache\vs_<id>_<filename>`
/// with smooth 64 KiB token-bucket bandwidth throttling (`max_mb_per_sec <= 0.05` = unlimited).
pub fn download_share_video(
    raw_url: &str,
    token: &str,
    item_id: &str,
    filename: &str,
    expected_size: u64,
    max_mb_per_sec: f64,
) -> Result<String, String> {
    if raw_url.trim().is_empty() {
        return Err("缺少云端视频下载地址".to_string());
    }
    let cache_dir = std::env::temp_dir().join("vigil_cloud_cache");
    let _ = fs::create_dir_all(&cache_dir);
    let safe_name: String = filename
        .chars()
        .map(|c| {
            if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let final_path: PathBuf = cache_dir.join(format!("vs_{item_id}_{safe_name}"));

    if expected_size > 0 {
        if let Ok(meta) = fs::metadata(&final_path) {
            if meta.len() == expected_size {
                return Ok(final_path.to_string_lossy().to_string());
            }
        }
    }

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(120))
        .build();
    let mut req = agent.get(raw_url);
    let tok = token.trim();
    if !tok.is_empty() {
        req = req.set("Authorization", &format!("Bearer {tok}"));
    }
    let resp = req.call().map_err(|e| match e {
        ureq::Error::Status(code, r) => {
            format!("下载云端视频失败 HTTP {code}: {}", r.into_string().unwrap_or_default())
        }
        ureq::Error::Transport(t) => format!("下载连接中断: {t}"),
    })?;

    let part_path = cache_dir.join(format!("vs_{item_id}_{safe_name}.part"));
    let mut out = File::create(&part_path).map_err(|e| format!("创建临时缓存文件失败: {e}"))?;
    let mut reader = resp.into_reader();
    let mut buf = vec![0u8; 64 * 1024];
    let bytes_per_sec: f64 = if max_mb_per_sec > 0.05 {
        max_mb_per_sec * 1024.0 * 1024.0
    } else {
        0.0
    };
    let start = Instant::now();
    let mut total_written: u64 = 0;

    loop {
        let n = reader.read(&mut buf).map_err(|e| {
            let _ = fs::remove_file(&part_path);
            format!("读取云端视频流失败: {e}")
        })?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).map_err(|e| {
            let _ = fs::remove_file(&part_path);
            format!("写入缓存文件失败: {e}")
        })?;
        total_written += n as u64;

        if bytes_per_sec > 0.0 {
            let expected_secs = (total_written as f64) / bytes_per_sec;
            let elapsed = start.elapsed().as_secs_f64();
            if expected_secs > elapsed + 0.005 {
                let sleep_ms = ((expected_secs - elapsed) * 1000.0).min(1500.0) as u64;
                if sleep_ms > 0 {
                    std::thread::sleep(Duration::from_millis(sleep_ms));
                }
            }
        }
    }
    drop(out);
    if final_path.exists() {
        let _ = fs::remove_file(&final_path);
    }
    fs::rename(&part_path, &final_path).map_err(|e| {
        let _ = fs::remove_file(&part_path);
        format!("保存缓存文件失败: {e}")
    })?;
    Ok(final_path.to_string_lossy().to_string())
}

/// Put a UTF-16 string (share URL) onto the Windows clipboard.
pub fn copy_text_to_clipboard(text: &str) -> Result<(), String> {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let total_bytes = wide.len() * 2;

    unsafe {
        OpenClipboard(None).map_err(|e| format!("打开剪贴板失败: {e}"))?;
        let _ = EmptyClipboard();

        let hglobal = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, total_bytes).map_err(|e| {
            let _ = CloseClipboard();
            format!("分配剪贴板内存失败: {e}")
        })?;

        let ptr = GlobalLock(hglobal) as *mut u16;
        if ptr.is_null() {
            let _ = CloseClipboard();
            return Err("锁定剪贴板内存失败".to_string());
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        let _ = GlobalUnlock(hglobal);

        let res = SetClipboardData(CF_UNICODETEXT, Some(HANDLE(hglobal.0)));
        let _ = CloseClipboard();
        res.map_err(|e| format!("写入链接到剪贴板失败: {e}"))?;
    }
    Ok(())
}
