use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use axum::http::{HeaderMap, HeaderValue, header};
use rand::RngCore;
use sha2::{Digest, Sha256};

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Hash a password with Argon2id + 128-bit random salt.
pub fn hash_password(password: &str) -> Result<String, String> {
    let mut salt_bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut salt_bytes);
    let salt = SaltString::encode_b64(&salt_bytes).map_err(|e| e.to_string())?;
    let hash = Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| format!("Argon2id hash failed: {e}"))?;
    Ok(hash.to_string())
}

/// Constant-time Argon2id password verification.
pub fn verify_password(password: &str, phc_hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(phc_hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// Compute hex-encoded SHA-256 digest (used to store session IDs and API tokens safely at rest).
pub fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    hex::encode(hasher.finalize())
}

/// Generate a cryptographically random URL-safe hex secret (`bytes * 2` hex chars).
pub fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::rng().fill_bytes(&mut buf);
    hex::encode(buf)
}

/// Generate a clean 10-character alphanumeric share ID (alphanumeric only -> impossible to path-traverse).
pub fn generate_share_id() -> String {
    const ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
    let mut rng = rand::rng();
    let mut buf = [0u8; 10];
    rng.fill_bytes(&mut buf);
    buf.iter()
        .map(|&b| ALPHABET[(b as usize) % ALPHABET.len()] as char)
        .collect()
}

pub fn is_valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 24 && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Generate a crisp 6-letter uppercase share code (letters only, excluding I/O to prevent confusion).
pub fn generate_share_code() -> String {
    const LETTERS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ";
    let mut rng = rand::rng();
    let mut buf = [0u8; 6];
    rng.fill_bytes(&mut buf);
    buf.iter()
        .map(|&b| LETTERS[(b as usize) % LETTERS.len()] as char)
        .collect()
}

/// Normalize a user-typed share code (strip spaces/hyphens, uppercase ASCII letters only).
pub fn normalize_share_code(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if cleaned.len() >= 4
        && cleaned.len() <= 12
        && cleaned.bytes().all(|b| b.is_ascii_uppercase())
    {
        Some(cleaned)
    } else {
        None
    }
}

/// Extract client IP respecting Cloudflare Tunnel (`CF-Connecting-IP`) and reverse proxies (`X-Forwarded-For`).
pub fn extract_client_ip(headers: &HeaderMap) -> String {
    if let Some(ip) = headers
        .get("cf-connecting-ip")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return ip.to_string();
    }
    if let Some(ip) = headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(',').next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return ip.to_string();
    }
    if let Some(ip) = headers
        .get("x-real-ip")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return ip.to_string();
    }
    "local".to_string()
}

/// Sliding-window IP brute-force limiter: locks out an IP for 15 minutes after 5 failed attempts.
pub struct LoginRateLimiter {
    /// ip -> (failed_attempts, window_start_unix, locked_until_unix)
    entries: Mutex<HashMap<String, (u32, i64, i64)>>,
}

impl LoginRateLimiter {
    pub fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
        }
    }

    /// Returns `Err(remaining_lock_seconds)` if this IP is currently locked out.
    pub fn check(&self, ip: &str) -> Result<(), i64> {
        let now = now_unix();
        let Ok(mut map) = self.entries.lock() else {
            return Ok(());
        };
        if let Some(&(_, _, locked_until)) = map.get(ip) {
            if now < locked_until {
                return Err(locked_until - now);
            }
        }
        // Opportunistic prune to keep memory bounded
        if map.len() > 2048 {
            map.retain(|_, (_, win_start, locked_until)| {
                now < *locked_until || now - *win_start < 900
            });
        }
        Ok(())
    }

    pub fn record_failure(&self, ip: &str) {
        let now = now_unix();
        let Ok(mut map) = self.entries.lock() else {
            return;
        };
        let entry = map.entry(ip.to_string()).or_insert((0, now, 0));
        if now - entry.1 > 900 {
            *entry = (1, now, 0);
        } else {
            entry.0 += 1;
            if entry.0 >= 5 {
                entry.2 = now + 900; // 15-minute lockout
                entry.0 = 0;
            }
        }
    }

    pub fn record_success(&self, ip: &str) {
        if let Ok(mut map) = self.entries.lock() {
            map.remove(ip);
        }
    }
}

/// Sanitize user-supplied filenames for Content-Disposition & display (never used for disk paths).
pub fn sanitize_filename(raw: &str) -> String {
    let name = Path::new(raw)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file.bin");
    let clean: String = name
        .chars()
        .filter(|c| !matches!(c, '/' | '\\' | '\0' | '\r' | '\n' | '"' | ';' | '<' | '>'))
        .collect();
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        "file.bin".to_string()
    } else {
        trimmed.chars().take(180).collect()
    }
}

/// Classify extension, MIME type, kind, and whether inline browser rendering is XSS-safe.
/// CRITICAL SECURITY: HTML, SVG, XML, JS, and unknown binary types are NEVER allowed inline!
pub fn classify_file(filename: &str, content_type: Option<&str>) -> (String, String, String, bool) {
    let ext_from_name = Path::new(filename)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .filter(|s| s.len() <= 12 && s.bytes().all(|b| b.is_ascii_alphanumeric()));

    let ct_clean = content_type
        .map(|s| s.split(';').next().unwrap_or("").trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    let ext = ext_from_name.unwrap_or_else(|| match ct_clean.as_deref() {
        Some("video/mp4") => "mp4".into(),
        Some("video/webm") => "webm".into(),
        Some("video/quicktime") => "mov".into(),
        Some("image/png") => "png".into(),
        Some("image/jpeg") => "jpg".into(),
        Some("image/gif") => "gif".into(),
        Some("image/webp") => "webp".into(),
        Some("audio/mpeg") => "mp3".into(),
        Some("audio/wav") => "wav".into(),
        Some("application/pdf") => "pdf".into(),
        _ => "bin".into(),
    });

    // Returns (mime, kind, safe_inline)
    let (mime, kind, safe_inline) = match ext.as_str() {
        "mp4" | "m4v" => ("video/mp4", "video", true),
        "webm" => ("video/webm", "video", true),
        "mov" => ("video/quicktime", "video", true),
        "mkv" => ("video/x-matroska", "video", false),
        "png" => ("image/png", "image", true),
        "jpg" | "jpeg" => ("image/jpeg", "image", true),
        "gif" => ("image/gif", "image", true),
        "webp" => ("image/webp", "image", true),
        "bmp" => ("image/bmp", "image", true),
        // SVG can carry <script> XSS payloads -> NEVER serve inline!
        "svg" => ("application/octet-stream", "file", false),
        "mp3" => ("audio/mpeg", "audio", true),
        "wav" => ("audio/wav", "audio", true),
        "flac" => ("audio/flac", "audio", true),
        "ogg" => ("audio/ogg", "audio", true),
        "m4a" => ("audio/mp4", "audio", true),
        "pdf" => ("application/pdf", "pdf", false),
        // Code & text are previewed safely via escaped <pre> in /v/{id}, never executed raw
        "txt" | "md" | "log" | "csv" | "ini" | "toml" | "yaml" | "yml" | "json" | "rs" | "py"
        | "js" | "ts" | "tsx" | "jsx" | "go" | "c" | "cpp" | "h" | "hpp" | "java" | "sh"
        | "ps1" | "sql" | "css" | "conf" | "cfg" => ("text/plain; charset=utf-8", "text", false),
        "zip" => ("application/zip", "file", false),
        "7z" => ("application/x-7z-compressed", "file", false),
        "rar" => ("application/vnd.rar", "file", false),
        "gz" | "tgz" => ("application/gzip", "file", false),
        // Explicitly force download for html/htm/xml/xhtml/exe/etc.
        _ => ("application/octet-stream", "file", false),
    };

    (ext, mime.to_string(), kind.to_string(), safe_inline)
}

/// Apply hardened security headers to every HTML/API response.
pub fn attach_security_headers(headers: &mut HeaderMap, is_raw_media: bool) {
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::X_FRAME_OPTIONS,
        HeaderValue::from_static("DENY"),
    );
    if is_raw_media {
        headers.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(
                "default-src 'none'; media-src 'self'; img-src 'self'; style-src 'none'; script-src 'none'; sandbox",
            ),
        );
    }
}

pub fn build_cookie(name: &str, value: &str, max_age: i64, secure: bool) -> HeaderValue {
    let sec = if secure { "; Secure" } else { "" };
    HeaderValue::from_str(&format!(
        "{name}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}{sec}"
    ))
    .unwrap_or_else(|_| HeaderValue::from_static(""))
}

pub fn extract_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    let prefix = format!("{name}=");
    for val in headers.get_all(header::COOKIE) {
        if let Ok(s) = val.to_str() {
            for part in s.split(';') {
                let trimmed = part.trim();
                if let Some(v) = trimmed.strip_prefix(&prefix) {
                    if !v.is_empty() {
                        return Some(v.to_string());
                    }
                }
            }
        }
    }
    None
}

pub fn decode_percent(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex_str, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

pub fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

pub fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
