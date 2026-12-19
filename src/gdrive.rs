//! Pure-Rust Google Drive v3 OAuth2 client & resumable video uploader with cloud storage quota pruning.
//!
//! Uses minimal scope `https://www.googleapis.com/auth/drive.file` so Vigil can only touch files
//! and folders it created itself — never reading or deleting unrelated user Drive files.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

const DRIVE_SCOPE: &str = "https://www.googleapis.com/auth/drive.file";
const OAUTH_AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const OAUTH_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const DRIVE_FILES_URL: &str = "https://www.googleapis.com/drive/v3/files";
const DRIVE_UPLOAD_URL: &str = "https://www.googleapis.com/upload/drive/v3/files";
/// 4 MB resumable upload chunks (must be a multiple of 256 KiB per Google Drive API spec).
const CHUNK_SIZE: usize = 4 * 1024 * 1024;
/// Optional compile-time embedded desktop OAuth client credentials so distributed Vigil builds
/// can let users click "Connect Google Account" directly without manual Cloud Console setup.
const BUILTIN_CLIENT_ID: Option<&str> = option_env!("VIGIL_GDRIVE_CLIENT_ID");
const BUILTIN_CLIENT_SECRET: Option<&str> = option_env!("VIGIL_GDRIVE_CLIENT_SECRET");

pub fn has_builtin_credentials() -> bool {
    BUILTIN_CLIENT_ID.is_some_and(|s| !s.trim().is_empty())
        && BUILTIN_CLIENT_SECRET.is_some_and(|s| !s.trim().is_empty())
}

pub fn resolve_credentials(user_id: &str, user_secret: &str) -> Result<(String, String), String> {
    let uid = user_id.trim();
    let usec = user_secret.trim();
    if !uid.is_empty() && !usec.is_empty() {
        return Ok((uid.to_string(), usec.to_string()));
    }
    if let (Some(bid), Some(bsec)) = (BUILTIN_CLIENT_ID, BUILTIN_CLIENT_SECRET) {
        let bid = bid.trim();
        let bsec = bsec.trim();
        if !bid.is_empty() && !bsec.is_empty() {
            return Ok((bid.to_string(), bsec.to_string()));
        }
    }
    Err("请先填写 Google OAuth Client ID 和 Client Secret（或在编译时设置 VIGIL_GDRIVE_CLIENT_ID / VIGIL_GDRIVE_CLIENT_SECRET 内置默认凭据）".into())
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GdriveTokens {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at_unix: u64,
    pub folder_id: String,
    pub folder_name: String,
    pub account_hint: String,
}

#[derive(Clone, Debug)]
pub struct GdriveUploadResult {
    pub share_url: String,
    pub pruned_count: usize,
}

#[derive(Clone, Debug)]
pub struct CloudVideoItem {
    pub id: String,
    pub name: String,
    pub size_bytes: u64,
    pub created_time: String,
    pub share_url: String,
    pub raw_url: String,
    pub is_favorite: bool,
}

pub fn tokens_path() -> PathBuf {
    let base = std::env::var("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    base.join("Vigil").join("gdrive_tokens.json")
}

pub fn load_tokens() -> Option<GdriveTokens> {
    let text = fs::read_to_string(tokens_path()).ok()?;
    let tok: GdriveTokens = serde_json::from_str(&text).ok()?;
    if tok.refresh_token.is_empty() && tok.access_token.is_empty() {
        None
    } else {
        Some(tok)
    }
}

pub fn save_tokens(tok: &GdriveTokens) -> Result<(), String> {
    let path = tokens_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let json = serde_json::to_string_pretty(tok).map_err(|e| format!("序列化 Token 失败: {e}"))?;
    fs::write(&path, json).map_err(|e| format!("保存 Google Drive 授权失败: {e}"))
}

pub fn disconnect() {
    let p = tokens_path();
    if p.exists() {
        let _ = fs::remove_file(p);
    }
}

pub fn is_connected() -> bool {
    load_tokens().is_some()
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(val) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(val);
                i += 3;
                continue;
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

/// Interactive desktop OAuth2 login: binds a loopback port, opens the system browser,
/// waits up to 120s for the redirect callback, and exchanges the code for persistent tokens.
pub fn start_oauth_login(
    client_id: &str,
    client_secret: &str,
    folder_name: &str,
) -> Result<GdriveTokens, String> {
    let (cid_owned, csec_owned) = resolve_credentials(client_id, client_secret)?;
    let cid = cid_owned.as_str();
    let csec = csec_owned.as_str();

    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("无法绑定本地 OAuth 回调端口: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("获取回调端口失败: {e}"))?
        .port();
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");

    let auth_url = format!(
        "{OAUTH_AUTH_URL}?client_id={}&redirect_uri={}&response_type=code&scope={}&access_type=offline&prompt=select_account%20consent",
        percent_encode(cid),
        percent_encode(&redirect_uri),
        percent_encode(DRIVE_SCOPE),
    );

    // Open system default browser directly via Win32 ShellExecuteW (avoids cmd.exe truncating '&' in URLs!)
    {
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        use windows::core::{HSTRING, w};
        let url_h = HSTRING::from(&auth_url);
        let hinst = unsafe { ShellExecuteW(None, w!("open"), &url_h, None, None, SW_SHOWNORMAL) };
        if (hinst.0 as isize) <= 32 {
            return Err(format!(
                "打开浏览器进行 Google 授权失败 (ShellExecuteW={})",
                hinst.0 as isize
            ));
        }
    }

    // Wait up to 120 seconds for callback
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("设置非阻塞监听失败: {e}"))?;
    let deadline = SystemTime::now() + Duration::from_secs(120);
    let mut stream = loop {
        match listener.accept() {
            Ok((s, _)) => break s,
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if SystemTime::now() >= deadline {
                    return Err("等待 Google 浏览器授权超时（120秒），请重试".into());
                }
                std::thread::sleep(Duration::from_millis(120));
            }
            Err(e) => return Err(format!("接收授权回调失败: {e}")),
        }
    };

    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let mut reader = BufReader::new(&stream);
    let mut req_line = String::new();
    let _ = reader.read_line(&mut req_line);

    let mut code = String::new();
    let mut err_msg = String::new();
    if let Some(path_part) = req_line.split_whitespace().nth(1) {
        if let Some((_, query)) = path_part.split_once('?') {
            for pair in query.split('&') {
                if let Some((k, v)) = pair.split_once('=') {
                    if k == "code" {
                        code = percent_decode(v);
                    } else if k == "error" {
                        err_msg = percent_decode(v);
                    }
                }
            }
        }
    }

    let html = if !code.is_empty() {
        "<html><meta charset='utf-8'><body style='font-family:Segoe UI,sans-serif;text-align:center;padding:60px;background:#f3f3f3;color:#1b1c22'><h2>✅ Google Drive 授权成功</h2><p>可以关闭此页面并返回 Vigil。</p></body></html>"
    } else {
        "<html><meta charset='utf-8'><body style='font-family:Segoe UI,sans-serif;text-align:center;padding:60px;background:#f3f3f3;color:#c42b1c'><h2>授权未完成</h2><p>请返回 Vigil 重试。</p></body></html>"
    };
    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        html.len(),
        html
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();

    if !err_msg.is_empty() {
        return Err(format!("Google 拒绝了授权: {err_msg}"));
    }
    if code.is_empty() {
        return Err("未收到 Google OAuth 授权码".into());
    }

    // Exchange authorization code for access_token + refresh_token
    let form_body = format!(
        "code={}&client_id={}&client_secret={}&redirect_uri={}&grant_type=authorization_code",
        percent_encode(&code),
        percent_encode(cid),
        percent_encode(csec),
        percent_encode(&redirect_uri),
    );
    let token_resp = ureq::post(OAUTH_TOKEN_URL)
        .set("Content-Type", "application/x-www-form-urlencoded")
        .timeout(Duration::from_secs(30))
        .send_string(&form_body)
        .map_err(|e| format!("换取 Google Token 失败: {e}"))?;

    let val: serde_json::Value = token_resp
        .into_json()
        .map_err(|e| format!("解析 Token JSON 失败: {e}"))?;
    let access_token = val
        .get("access_token")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let refresh_token = val
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let expires_in = val
        .get("expires_in")
        .and_then(|v| v.as_u64())
        .unwrap_or(3500);

    if access_token.is_empty() {
        return Err("Google 未返回有效的 access_token".into());
    }

    let fname = if folder_name.trim().is_empty() {
        "Vigil Clips"
    } else {
        folder_name.trim()
    };
    let folder_id = ensure_drive_folder(&access_token, fname).unwrap_or_default();

    let tokens = GdriveTokens {
        access_token,
        refresh_token,
        expires_at_unix: now_unix() + expires_in.saturating_sub(60),
        folder_id,
        folder_name: fname.to_string(),
        account_hint: "已授权 Google Drive".to_string(),
    };
    save_tokens(&tokens)?;
    Ok(tokens)
}

fn ensure_valid_token(client_id: &str, client_secret: &str) -> Result<GdriveTokens, String> {
    let mut tok = load_tokens().ok_or_else(|| {
        "尚未授权 Google Drive，请先在「设置 → 在线分享」中连接 Google 账号".to_string()
    })?;

    if !tok.access_token.is_empty() && now_unix() < tok.expires_at_unix {
        return Ok(tok);
    }

    if tok.refresh_token.is_empty() {
        return Err("Google Drive 登录已过期，请重新连接 Google 账号".into());
    }
    let (cid_owned, csec_owned) = resolve_credentials(client_id, client_secret)?;
    let cid = cid_owned.as_str();
    let csec = csec_owned.as_str();

    let form_body = format!(
        "refresh_token={}&client_id={}&client_secret={}&grant_type=refresh_token",
        percent_encode(&tok.refresh_token),
        percent_encode(cid),
        percent_encode(csec),
    );
    let resp = ureq::post(OAUTH_TOKEN_URL)
        .set("Content-Type", "application/x-www-form-urlencoded")
        .timeout(Duration::from_secs(30))
        .send_string(&form_body)
        .map_err(|e| format!("刷新 Google Token 失败（请检查网络或重新授权）: {e}"))?;

    let val: serde_json::Value = resp
        .into_json()
        .map_err(|e| format!("解析刷新 Token 失败: {e}"))?;
    let new_access = val
        .get("access_token")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let expires_in = val
        .get("expires_in")
        .and_then(|v| v.as_u64())
        .unwrap_or(3500);
    if new_access.is_empty() {
        return Err("刷新 Google Token 未返回 access_token".into());
    }

    tok.access_token = new_access;
    tok.expires_at_unix = now_unix() + expires_in.saturating_sub(60);
    let _ = save_tokens(&tok);
    Ok(tok)
}

fn ensure_drive_folder(access_token: &str, folder_name: &str) -> Result<String, String> {
    let escaped = folder_name.replace('\'', "\\'");
    let q = format!(
        "name = '{escaped}' and mimeType = 'application/vnd.google-apps.folder' and trashed = false"
    );
    let url = format!(
        "{DRIVE_FILES_URL}?q={}&fields=files(id,name)&pageSize=5",
        percent_encode(&q)
    );
    let resp = ureq::get(&url)
        .set("Authorization", &format!("Bearer {access_token}"))
        .timeout(Duration::from_secs(20))
        .call()
        .map_err(|e| format!("查询 Google Drive 文件夹失败: {e}"))?;
    let val: serde_json::Value = resp
        .into_json()
        .map_err(|e| format!("解析文件夹列表失败: {e}"))?;
    if let Some(id) = val
        .get("files")
        .and_then(|f| f.as_array())
        .and_then(|arr| arr.first())
        .and_then(|obj| obj.get("id"))
        .and_then(|id| id.as_str())
    {
        return Ok(id.to_string());
    }

    // Create the folder
    let meta = serde_json::json!({
        "name": folder_name,
        "mimeType": "application/vnd.google-apps.folder",
    });
    let create_resp = ureq::post(&format!("{DRIVE_FILES_URL}?fields=id"))
        .set("Authorization", &format!("Bearer {access_token}"))
        .set("Content-Type", "application/json")
        .timeout(Duration::from_secs(20))
        .send_json(meta)
        .map_err(|e| format!("创建 Google Drive 文件夹失败: {e}"))?;
    let created: serde_json::Value = create_resp
        .into_json()
        .map_err(|e| format!("解析创建文件夹结果失败: {e}"))?;
    created
        .get("id")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| "创建 Google Drive 文件夹未返回 ID".to_string())
}

/// Enforce the user-configured Google Drive storage cap inside Vigil's folder.
/// Never deletes files whose names are in `favorites` (permanent preservation).
fn prune_cloud_if_needed(
    access_token: &str,
    folder_id: &str,
    max_gb: f64,
    incoming_bytes: u64,
    favorites: &HashSet<String>,
) -> usize {
    if max_gb <= 0.0 || folder_id.is_empty() {
        return 0;
    }
    let max_bytes = (max_gb * 1024.0 * 1024.0 * 1024.0) as u64;
    let q = format!("'{folder_id}' in parents and trashed = false");
    let url = format!(
        "{DRIVE_FILES_URL}?q={}&orderBy=createdTime%20asc&fields=files(id,name,size)&pageSize=200",
        percent_encode(&q)
    );
    let Ok(resp) = ureq::get(&url)
        .set("Authorization", &format!("Bearer {access_token}"))
        .timeout(Duration::from_secs(25))
        .call()
    else {
        return 0;
    };
    let Ok(val) = resp.into_json::<serde_json::Value>() else {
        return 0;
    };
    let Some(files) = val.get("files").and_then(|v| v.as_array()) else {
        return 0;
    };

    let mut items: Vec<(String, String, u64)> = Vec::new();
    let mut total: u64 = 0;
    for f in files {
        let id = f.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let name = f
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let size = f
            .get("size")
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        if !id.is_empty() {
            total = total.saturating_add(size);
            items.push((id, name, size));
        }
    }

    let mut pruned = 0usize;
    let mut projected = total.saturating_add(incoming_bytes);
    for (id, name, size) in items {
        if projected <= max_bytes {
            break;
        }
        // Protect favorited videos in Google Drive too!
        if favorites.contains(&name.to_ascii_lowercase()) {
            continue;
        }
        // Move to Google Drive Trash (recoverable for 30 days) instead of permanent DELETE!
        let del_url = format!("{DRIVE_FILES_URL}/{id}");
        if ureq::request("PATCH", &del_url)
            .set("Authorization", &format!("Bearer {access_token}"))
            .timeout(Duration::from_secs(20))
            .send_json(serde_json::json!({ "trashed": true }))
            .is_ok()
        {
            projected = projected.saturating_sub(size);
            pruned += 1;
        }
    }
    pruned
}

/// Upload an MP4 file to Google Drive via resumable 4 MB chunks, enforce cloud quota (protecting favorites),
/// enable "anyone with link can view", and return the shareable online playback URL.
pub fn upload_video_and_share(
    client_id: &str,
    client_secret: &str,
    folder_name: &str,
    max_storage_gb: f64,
    file_path: &str,
    favorites: &HashSet<String>,
) -> Result<GdriveUploadResult, String> {
    upload_video_and_share_with_progress(
        client_id,
        client_secret,
        folder_name,
        max_storage_gb,
        file_path,
        favorites,
        None,
    )
}

pub fn upload_video_and_share_with_progress(
    client_id: &str,
    client_secret: &str,
    folder_name: &str,
    max_storage_gb: f64,
    file_path: &str,
    favorites: &HashSet<String>,
    sent_counter: Option<Arc<AtomicU64>>,
) -> Result<GdriveUploadResult, String> {
    let path = Path::new(file_path);
    if !path.is_file() {
        return Err(format!("文件不存在: {file_path}"));
    }
    let meta_fs = fs::metadata(path).map_err(|e| format!("读取文件大小失败: {e}"))?;
    let total_bytes = meta_fs.len();
    if total_bytes == 0 {
        return Err("空视频文件无法上传".into());
    }
    let filename = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("clip.mp4")
        .to_string();

    let mut tok = ensure_valid_token(client_id, client_secret)?;
    let target_folder_name = if folder_name.trim().is_empty() {
        "Vigil Clips"
    } else {
        folder_name.trim()
    };
    if tok.folder_id.is_empty() || tok.folder_name != target_folder_name {
        tok.folder_id = ensure_drive_folder(&tok.access_token, target_folder_name)?;
        tok.folder_name = target_folder_name.to_string();
        let _ = save_tokens(&tok);
    }

    // 1. Prune oldest non-favorited cloud clips if exceeding cloud storage quota
    let pruned_count = prune_cloud_if_needed(
        &tok.access_token,
        &tok.folder_id,
        max_storage_gb,
        total_bytes,
        favorites,
    );

    // 2. Initiate Resumable Upload session
    let file_meta = serde_json::json!({
        "name": filename,
        "parents": [tok.folder_id],
    });
    let init_resp = ureq::post(&format!("{DRIVE_UPLOAD_URL}?uploadType=resumable&fields=id"))
        .set("Authorization", &format!("Bearer {}", tok.access_token))
        .set("Content-Type", "application/json; charset=UTF-8")
        .set("X-Upload-Content-Type", "video/mp4")
        .set("X-Upload-Content-Length", &total_bytes.to_string())
        .timeout(Duration::from_secs(30))
        .send_json(file_meta)
        .map_err(|e| format!("初始化 Google Drive 上传失败: {e}"))?;

    let upload_uri = init_resp
        .header("Location")
        .ok_or_else(|| "Google Drive 未返回上传会话 Location".to_string())?
        .to_string();

    // 3. Stream file in 4 MB chunks (constant low memory footprint)
    // IMPORTANT: Disable automatic redirect following so ureq returns HTTP 308 Resume Incomplete
    // directly as `Ok(resp)` with status 308 instead of treating 308 as a redirect.
    let upload_agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(Duration::from_secs(15))
        .timeout_write(Duration::from_secs(120))
        .timeout_read(Duration::from_secs(120))
        .build();
    let mut file = File::open(path).map_err(|e| format!("打开视频文件失败: {e}"))?;
    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut offset: u64 = 0;
    let mut uploaded_file_id = String::new();

    while offset < total_bytes {
        let mut filled = 0usize;
        while filled < CHUNK_SIZE && offset + (filled as u64) < total_bytes {
            let n = file
                .read(&mut buf[filled..])
                .map_err(|e| format!("读取视频分片失败: {e}"))?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        if filled == 0 {
            break;
        }
        let end_byte = offset + (filled as u64) - 1;
        let range_hdr = format!("bytes {offset}-{end_byte}/{total_bytes}");

        let chunk_res = upload_agent
            .put(&upload_uri)
            .set("Content-Type", "video/mp4")
            .set("Content-Length", &filled.to_string())
            .set("Content-Range", &range_hdr)
            .send_bytes(&buf[..filled]);

        match chunk_res {
            Ok(resp) => {
                if resp.status() == 308 {
                    // HTTP 308 Resume Incomplete = chunk accepted, continue to next chunk!
                    offset += filled as u64;
                    if let Some(ref c) = sent_counter {
                        c.store(offset, Ordering::Relaxed);
                    }
                    continue;
                }
                // HTTP 200 / 201 = upload finished
                if let Some(ref c) = sent_counter {
                    c.store(total_bytes, Ordering::Relaxed);
                }
                let body: serde_json::Value = resp
                    .into_json()
                    .map_err(|e| format!("解析上传完成响应失败: {e}"))?;
                uploaded_file_id = body
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                break;
            }
            Err(ureq::Error::Status(308, _)) => {
                offset += filled as u64;
                if let Some(ref c) = sent_counter {
                    c.store(offset, Ordering::Relaxed);
                }
            }
            Err(e) => {
                return Err(format!("上传分片失败 ({range_hdr}): {e}"));
            }
        }
    }

    if uploaded_file_id.is_empty() {
        return Err("Google Drive 上传完成但未返回文件 ID".into());
    }

    // 4. Make file publicly readable via link so friends can watch directly in browser
    let perm_url = format!("{DRIVE_FILES_URL}/{uploaded_file_id}/permissions");
    let _ = ureq::post(&perm_url)
        .set("Authorization", &format!("Bearer {}", tok.access_token))
        .set("Content-Type", "application/json")
        .timeout(Duration::from_secs(20))
        .send_json(serde_json::json!({
            "role": "reader",
            "type": "anyone",
        }));

    let share_url = format!("https://drive.google.com/file/d/{uploaded_file_id}/view?usp=sharing");
    Ok(GdriveUploadResult {
        share_url,
        pruned_count,
    })
}

/// List all videos inside Vigil's Google Drive folder (newest first).
pub fn list_cloud_videos(
    client_id: &str,
    client_secret: &str,
    folder_name: &str,
    favorites: &HashSet<String>,
) -> Result<Vec<CloudVideoItem>, String> {
    let mut tok = ensure_valid_token(client_id, client_secret)?;
    let target_folder = if folder_name.trim().is_empty() {
        "Vigil Clips"
    } else {
        folder_name.trim()
    };
    if tok.folder_id.is_empty() || tok.folder_name != target_folder {
        tok.folder_id = ensure_drive_folder(&tok.access_token, target_folder)?;
        tok.folder_name = target_folder.to_string();
        let _ = save_tokens(&tok);
    }

    let q = format!("'{}' in parents and trashed = false", tok.folder_id);
    let url = format!(
        "{DRIVE_FILES_URL}?q={}&orderBy=createdTime%20desc&fields=files(id,name,size,createdTime)&pageSize=200",
        percent_encode(&q)
    );
    let resp = ureq::get(&url)
        .set("Authorization", &format!("Bearer {}", tok.access_token))
        .timeout(Duration::from_secs(25))
        .call()
        .map_err(|e| format!("拉取 Google Drive 视频列表失败: {e}"))?;
    let val: serde_json::Value = resp
        .into_json()
        .map_err(|e| format!("解析 Google Drive 列表 JSON 失败: {e}"))?;

    let mut items = Vec::new();
    if let Some(files) = val.get("files").and_then(|v| v.as_array()) {
        for f in files {
            let id = f.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let name = f
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if id.is_empty() || name.is_empty() {
                continue;
            }
            let size_bytes = f
                .get("size")
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            let created_raw = f
                .get("createdTime")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            // Compact ISO timestamp `2026-12-13T03:10:00.000Z` -> `2026-12-13 03:10`
            let created_time = if created_raw.len() >= 16 {
                created_raw[..16].replace('T', " ")
            } else {
                created_raw.to_string()
            };
            let is_favorite = favorites.contains(&name.to_ascii_lowercase());
            let share_url = format!("https://drive.google.com/file/d/{id}/view?usp=sharing");
            items.push(CloudVideoItem {
                id,
                name,
                size_bytes,
                created_time,
                share_url,
                raw_url: String::new(),
                is_favorite,
            });
        }
    }
    Ok(items)
}

/// Stream-download a Google Drive video into `%TEMP%\vigil_cloud_cache\<filename>` so it can be
/// opened directly in Vigil's local hardware-accelerated trimmer & lossless clipper.
/// Supports smooth bandwidth throttling via `max_mb_per_sec` (`0.0` = unlimited).
pub fn download_cloud_video(
    client_id: &str,
    client_secret: &str,
    file_id: &str,
    filename: &str,
    expected_size: u64,
    max_mb_per_sec: f64,
) -> Result<String, String> {
    let cache_dir = std::env::temp_dir().join("vigil_cloud_cache");
    fs::create_dir_all(&cache_dir).map_err(|e| format!("创建云盘临时缓存目录失败: {e}"))?;
    let safe_name: String = filename
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let dst = cache_dir.join(if safe_name.is_empty() {
        format!("{file_id}.mp4")
    } else {
        safe_name
    });

    // Reuse cached file immediately if already downloaded with matching size
    if let Ok(meta) = fs::metadata(&dst) {
        if meta.len() > 0 && (expected_size == 0 || meta.len() == expected_size) {
            return Ok(dst.to_string_lossy().to_string());
        }
    }

    let tok = ensure_valid_token(client_id, client_secret)?;
    let url = format!("{DRIVE_FILES_URL}/{file_id}?alt=media");
    let resp = ureq::get(&url)
        .set("Authorization", &format!("Bearer {}", tok.access_token))
        .timeout(Duration::from_secs(600))
        .call()
        .map_err(|e| format!("下载 Google Drive 视频失败: {e}"))?;

    let tmp_dst = cache_dir.join(format!("{file_id}.part"));
    let mut reader = resp.into_reader();
    let mut out_file =
        File::create(&tmp_dst).map_err(|e| format!("创建临时视频文件失败: {e}"))?;

    let bytes_per_sec = if max_mb_per_sec > 0.05 {
        Some(max_mb_per_sec * 1024.0 * 1024.0)
    } else {
        None
    };

    let mut buf = vec![0u8; 64 * 1024];
    let started = Instant::now();
    let mut downloaded: u64 = 0;

    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) => {
                drop(out_file);
                let _ = fs::remove_file(&tmp_dst);
                return Err(format!("读取云盘视频流失败: {e}"));
            }
        };
        if let Err(e) = out_file.write_all(&buf[..n]) {
            drop(out_file);
            let _ = fs::remove_file(&tmp_dst);
            return Err(format!("写入缓存视频失败: {e}"));
        }
        downloaded += n as u64;

        // Smooth token-bucket pacing so downloading never spikes game ping
        if let Some(rate) = bytes_per_sec {
            let expected_sec = downloaded as f64 / rate;
            let actual_sec = started.elapsed().as_secs_f64();
            if expected_sec > actual_sec + 0.005 {
                let wait_ms = ((expected_sec - actual_sec) * 1000.0).min(500.0) as u64;
                if wait_ms > 0 {
                    std::thread::sleep(Duration::from_millis(wait_ms));
                }
            }
        }
    }

    let _ = out_file.flush();
    drop(out_file);
    let _ = fs::remove_file(&dst);
    fs::rename(&tmp_dst, &dst).map_err(|e| format!("落盘缓存视频失败: {e}"))?;
    Ok(dst.to_string_lossy().to_string())
}

/// Delete a file from Vigil's Google Drive folder.
pub fn delete_cloud_video(
    client_id: &str,
    client_secret: &str,
    file_id: &str,
) -> Result<(), String> {
    let tok = ensure_valid_token(client_id, client_secret)?;
    let url = format!("{DRIVE_FILES_URL}/{file_id}");
    ureq::request("PATCH", &url)
        .set("Authorization", &format!("Bearer {}", tok.access_token))
        .timeout(Duration::from_secs(25))
        .send_json(serde_json::json!({ "trashed": true }))
        .map_err(|e| format!("移入云盘回收站失败: {e}"))?;
    Ok(())
}
