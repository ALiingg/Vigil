use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const DEFAULT_GITHUB_REPO: &str = "ALiingg/Vigil";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const CHECK_COOLDOWN_SECS: i64 = 1800;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReleaseInfo {
    #[serde(default)]
    pub repo: String,
    pub tag_name: String,
    pub version: String,
    pub name: String,
    pub body: String,
    pub html_url: String,
    pub published_at: String,
    pub asset_name: Option<String>,
    pub download_url: Option<String>,
    #[serde(default)]
    pub asset_api_url: Option<String>,
    pub asset_size: u64,
    pub asset_sha256: Option<String>,
    pub sha256sums_url: Option<String>,
    #[serde(default)]
    pub sha256sums_api_url: Option<String>,
}

#[derive(Clone, Debug)]
pub enum UpdateCheckResult {
    UpToDate {
        checked_at: i64,
    },
    Available {
        checked_at: i64,
        release: ReleaseInfo,
    },
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct UpdateCache {
    #[serde(default)]
    repo: String,
    checked_at: i64,
    etag: Option<String>,
    latest: Option<ReleaseInfo>,
}

#[derive(Deserialize)]
struct GhReleaseDto {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GhAssetDto>,
}

#[derive(Deserialize)]
struct GhAssetDto {
    #[serde(default)]
    url: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    browser_download_url: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn normalize_repo(raw: &str) -> Result<String, String> {
    let trimmed = raw
        .trim()
        .trim_start_matches("https://github.com/")
        .trim_start_matches("http://github.com/")
        .trim_end_matches(".git")
        .trim_matches('/');
    let effective = if trimmed.is_empty() {
        DEFAULT_GITHUB_REPO
    } else {
        trimmed
    };
    let mut parts = effective.split('/');
    let owner = parts.next().unwrap_or("");
    let repo = parts.next().unwrap_or("");
    let valid_part = |s: &str| {
        !s.is_empty()
            && s.len() <= 100
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    if parts.next().is_some() || !valid_part(owner) || !valid_part(repo) {
        return Err(format!("无效的 GitHub 仓库格式：{raw}（应为 owner/repo）"));
    }
    Ok(format!("{owner}/{repo}"))
}

pub fn releases_page_url(repo: &str) -> String {
    let norm = normalize_repo(repo).unwrap_or_else(|_| DEFAULT_GITHUB_REPO.to_string());
    format!("https://github.com/{norm}/releases")
}

fn cache_path() -> PathBuf {
    let base = std::env::var("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    base.join("Vigil").join("update_cache.json")
}

fn load_cache() -> UpdateCache {
    fs::read_to_string(cache_path())
        .ok()
        .and_then(|t| serde_json::from_str::<UpdateCache>(t.trim_start_matches('\u{feff}')).ok())
        .unwrap_or_default()
}

fn save_cache(cache: &UpdateCache) {
    let path = cache_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(cache) {
        let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
        if fs::write(&tmp, json).is_ok() {
            let _ = fs::remove_file(&path);
            if fs::rename(&tmp, &path).is_err() {
                let _ = fs::remove_file(&tmp);
            }
        }
    }
}

/// Parse a `major.minor.patch` version string (optional leading `v`/`V`, optional `+build`).
/// Returns `None` for prerelease tags (containing `-`) so preview builds never trigger auto-updates.
pub fn parse_stable_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let without_build = trimmed.split('+').next().unwrap_or(trimmed);
    if without_build.contains('-') {
        return None;
    }
    let mut parts = without_build.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

pub fn normalize_version(tag: &str) -> String {
    tag.trim().trim_start_matches(['v', 'V']).to_string()
}

pub fn is_newer_version(current: &str, remote: &str) -> bool {
    let Some(cur) = parse_stable_semver(current) else {
        return false;
    };
    let Some(rem) = parse_stable_semver(remote) else {
        return false;
    };
    rem > cur
}

pub fn is_allowed_release_url(repo: &str, url: &str) -> bool {
    let Ok(norm) = normalize_repo(repo) else {
        return false;
    };
    let repo_lower = norm.to_ascii_lowercase();
    let lower = url.trim().to_ascii_lowercase();
    let web_prefix = format!("https://github.com/{repo_lower}/releases/download/");
    let api_prefix = format!("https://api.github.com/repos/{repo_lower}/releases/assets/");
    lower.starts_with(&web_prefix) || lower.starts_with(&api_prefix)
}

fn extract_sha256_digest(digest: Option<&str>) -> Option<String> {
    let raw = digest?.trim();
    let hex = raw
        .strip_prefix("sha256:")
        .or_else(|| raw.strip_prefix("SHA256:"))?;
    let hex = hex.trim().to_ascii_lowercase();
    if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(hex)
    } else {
        None
    }
}

struct PickedAssets {
    asset_name: Option<String>,
    download_url: Option<String>,
    asset_api_url: Option<String>,
    asset_size: u64,
    asset_sha256: Option<String>,
    sha256sums_url: Option<String>,
    sha256sums_api_url: Option<String>,
}

fn pick_installer_asset(repo: &str, assets: &[GhAssetDto]) -> PickedAssets {
    let mut sha256sums_url: Option<String> = None;
    let mut sha256sums_api_url: Option<String> = None;
    let mut best: Option<(u8, &GhAssetDto)> = None;

    for asset in assets {
        let lower = asset.name.to_ascii_lowercase();
        if lower.starts_with("sha256sums") && lower.ends_with(".txt") {
            if is_allowed_release_url(repo, &asset.browser_download_url) {
                sha256sums_url = Some(asset.browser_download_url.clone());
            }
            if is_allowed_release_url(repo, &asset.url) {
                sha256sums_api_url = Some(asset.url.clone());
            }
            continue;
        }
        if !lower.ends_with(".exe") || !is_allowed_release_url(repo, &asset.browser_download_url) {
            continue;
        }
        // Prefer in-place Vigil-Update-*.exe > Vigil-Setup-*.exe > any other .exe
        let rank = if lower.starts_with("vigil-update") {
            3
        } else if lower.starts_with("vigil-setup") {
            2
        } else {
            1
        };
        if best.map(|(r, _)| rank > r).unwrap_or(true) {
            best = Some((rank, asset));
        }
    }

    if let Some((_, a)) = best {
        let api_url = if is_allowed_release_url(repo, &a.url) {
            Some(a.url.clone())
        } else {
            None
        };
        PickedAssets {
            asset_name: Some(a.name.clone()),
            download_url: Some(a.browser_download_url.clone()),
            asset_api_url: api_url,
            asset_size: a.size,
            asset_sha256: extract_sha256_digest(a.digest.as_deref()),
            sha256sums_url,
            sha256sums_api_url,
        }
    } else {
        PickedAssets {
            asset_name: None,
            download_url: None,
            asset_api_url: None,
            asset_size: 0,
            asset_sha256: None,
            sha256sums_url,
            sha256sums_api_url,
        }
    }
}

fn parse_sha256sums_for_file(text: &str, filename: &str) -> Option<String> {
    let target = filename.to_ascii_lowercase();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let hash = parts.next()?.to_ascii_lowercase();
        let name = parts.next()?.trim_start_matches('*');
        let base_name = name
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(name)
            .to_ascii_lowercase();
        if base_name == target
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(hash);
        }
    }
    None
}

/// Immediately read the last cached update check from disk (no network I/O).
/// Returns `(checked_at, Some(release))` if a newer version for `repo` is already cached.
pub fn load_cached_state(repo: &str) -> (i64, Option<ReleaseInfo>) {
    let norm = normalize_repo(repo).unwrap_or_else(|_| DEFAULT_GITHUB_REPO.to_string());
    let cache = load_cache();
    if !cache.repo.is_empty() && !cache.repo.eq_ignore_ascii_case(&norm) {
        return (0, None);
    }
    let available = cache
        .latest
        .filter(|rel| is_newer_version(CURRENT_VERSION, &rel.version));
    (cache.checked_at, available)
}

fn github_agent(read_timeout_secs: u64, max_redirects: u32) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(read_timeout_secs))
        .redirects(max_redirects)
        .user_agent(&format!("Vigil/{CURRENT_VERSION}"))
        .build()
}

/// Check GitHub Releases for a newer version of Vigil.
/// - When `force == false`, uses a 30-minute local cache cooldown to avoid redundant API hits.
/// - Always sends `If-None-Match` when an ETag is cached so `304 Not Modified` does not consume GitHub API quota.
/// - Supports both public repos (empty `token`) and private repos (read-only GitHub PAT in `token`).
pub fn check_for_updates(force: bool, repo: &str, token: &str) -> Result<UpdateCheckResult, String> {
    let norm_repo = normalize_repo(repo)?;
    let tok = token.trim();
    let mut cache = load_cache();
    let same_repo = cache.repo.eq_ignore_ascii_case(&norm_repo);
    let now = now_unix();

    if !force && same_repo && cache.checked_at > 0 && (now - cache.checked_at) < CHECK_COOLDOWN_SECS
    {
        if let Some(ref rel) = cache.latest {
            return Ok(build_result(cache.checked_at, rel.clone()));
        }
    }

    let api_url = format!("https://api.github.com/repos/{norm_repo}/releases/latest");
    let agent = github_agent(15, 5);
    let mut req = agent
        .get(&api_url)
        .set("Accept", "application/vnd.github+json")
        .set("X-GitHub-Api-Version", "2022-11-28");
    if !tok.is_empty() {
        req = req.set("Authorization", &format!("Bearer {tok}"));
    }
    if same_repo {
        if let Some(ref etag) = cache.etag {
            if !etag.trim().is_empty() {
                req = req.set("If-None-Match", etag);
            }
        }
    }

    let resp = match req.call() {
        Ok(r) => r,
        Err(ureq::Error::Status(401, _)) => {
            return Err("GitHub Token 无效或已过期 (HTTP 401)".to_string());
        }
        Err(ureq::Error::Status(404, _)) => {
            if tok.is_empty() {
                return Err(format!(
                    "未找到 {norm_repo} 的公开 Release (HTTP 404)：若为私有仓库，请将仓库设为公开、切换为公开 Release 仓库，或在下方填写只读 GitHub Token"
                ));
            }
            return Err(format!(
                "未找到 {norm_repo} 的 Release，或该 Token 无仓库读取权限 (HTTP 404)"
            ));
        }
        Err(ureq::Error::Status(403 | 429, _)) => {
            return Err("GitHub API 请求频率受限或无权限，请稍后再试".to_string());
        }
        Err(ureq::Error::Status(code, _)) => {
            return Err(format!("检查更新失败 (HTTP {code})"));
        }
        Err(ureq::Error::Transport(t)) => {
            return Err(format!("无法连接 GitHub 检查更新: {t}"));
        }
    };

    if resp.status() == 304 && same_repo {
        cache.checked_at = now;
        save_cache(&cache);
        if let Some(rel) = cache.latest {
            return Ok(build_result(now, rel));
        }
        return Ok(UpdateCheckResult::UpToDate { checked_at: now });
    }

    let new_etag = resp.header("etag").map(|s| s.to_string());
    let dto: GhReleaseDto = resp
        .into_json()
        .map_err(|e| format!("解析 Release 信息失败: {e}"))?;

    if dto.draft || dto.prerelease {
        cache.repo = norm_repo;
        cache.checked_at = now;
        save_cache(&cache);
        return Ok(UpdateCheckResult::UpToDate { checked_at: now });
    }

    let version = normalize_version(&dto.tag_name);
    let picked = pick_installer_asset(&norm_repo, &dto.assets);

    let html_url = if dto.html_url.starts_with("https://") {
        dto.html_url
    } else {
        releases_page_url(&norm_repo)
    };

    let release = ReleaseInfo {
        repo: norm_repo.clone(),
        tag_name: dto.tag_name,
        version,
        name: dto.name.unwrap_or_default(),
        body: dto.body.unwrap_or_default(),
        html_url,
        published_at: dto.published_at.unwrap_or_default(),
        asset_name: picked.asset_name,
        download_url: picked.download_url,
        asset_api_url: picked.asset_api_url,
        asset_size: picked.asset_size,
        asset_sha256: picked.asset_sha256,
        sha256sums_url: picked.sha256sums_url,
        sha256sums_api_url: picked.sha256sums_api_url,
    };

    cache.repo = norm_repo;
    cache.checked_at = now;
    cache.etag = new_etag;
    cache.latest = Some(release.clone());
    save_cache(&cache);

    Ok(build_result(now, release))
}

fn build_result(checked_at: i64, release: ReleaseInfo) -> UpdateCheckResult {
    if is_newer_version(CURRENT_VERSION, &release.version) {
        UpdateCheckResult::Available {
            checked_at,
            release,
        }
    } else {
        UpdateCheckResult::UpToDate { checked_at }
    }
}

fn sha256_file_hex(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| format!("读取安装包失败: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| format!("校验安装包失败: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_encode(&hasher.finalize()))
}

fn hex_encode(bytes: &[u8]) -> String {
    const LUT: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(LUT[(b >> 4) as usize] as char);
        out.push(LUT[(b & 0x0f) as usize] as char);
    }
    out
}

/// Fetch a GitHub Release asset stream. For private repos (`token` non-empty + `api_url` present),
/// requests the GitHub API asset endpoint with `redirects(0)` so we follow the presigned `Location`
/// redirect WITHOUT forwarding the GitHub `Authorization` header to S3/Azure storage.
fn open_asset_stream(
    repo: &str,
    browser_url: Option<&str>,
    api_url: Option<&str>,
    token: &str,
    read_timeout_secs: u64,
) -> Result<ureq::Response, String> {
    let tok = token.trim();
    if !tok.is_empty() {
        if let Some(aurl) = api_url {
            if !is_allowed_release_url(repo, aurl) {
                return Err("API 下载地址不在允许范围内".to_string());
            }
            let no_redir = github_agent(30, 0);
            let resp = no_redir
                .get(aurl)
                .set("Accept", "application/octet-stream")
                .set("Authorization", &format!("Bearer {tok}"))
                .set("X-GitHub-Api-Version", "2022-11-28")
                .call()
                .map_err(|e| match e {
                    ureq::Error::Status(code, _) => format!("请求私有安装包失败 (HTTP {code})"),
                    ureq::Error::Transport(t) => format!("连接 GitHub 失败: {t}"),
                })?;

            if matches!(resp.status(), 301 | 302 | 303 | 307 | 308) {
                let loc = resp
                    .header("location")
                    .ok_or_else(|| "GitHub 未返回安装包重定向地址".to_string())?;
                if !loc.starts_with("https://") {
                    return Err("安装包重定向地址非 HTTPS，已中止下载".to_string());
                }
                let dl_agent = github_agent(read_timeout_secs, 5);
                return dl_agent.get(loc).call().map_err(|e| match e {
                    ureq::Error::Status(code, _) => format!("下载安装包失败 (HTTP {code})"),
                    ureq::Error::Transport(t) => format!("下载连接中断: {t}"),
                });
            }
            return Ok(resp);
        }
    }

    let url = browser_url
        .ok_or_else(|| "该 Release 未附带 Windows 安装包，请打开网页手动下载".to_string())?;
    if !is_allowed_release_url(repo, url) {
        return Err("下载地址不在官方 GitHub Release 允许范围内，已中止下载".to_string());
    }
    let agent = github_agent(read_timeout_secs, 5);
    agent.get(url).call().map_err(|e| match e {
        ureq::Error::Status(code, _) => format!("下载安装包失败 (HTTP {code})"),
        ureq::Error::Transport(t) => format!("下载连接中断: {t}"),
    })
}

fn resolve_expected_sha256(release: &ReleaseInfo, asset_name: &str, token: &str) -> Option<String> {
    if let Some(ref h) = release.asset_sha256 {
        return Some(h.clone());
    }
    let repo = if release.repo.is_empty() {
        DEFAULT_GITHUB_REPO
    } else {
        release.repo.as_str()
    };
    let resp = open_asset_stream(
        repo,
        release.sha256sums_url.as_deref(),
        release.sha256sums_api_url.as_deref(),
        token,
        15,
    )
    .ok()?;
    let text = resp.into_string().ok()?;
    parse_sha256sums_for_file(&text, asset_name)
}

/// Download the Windows updater/installer EXE for `release` into `%TEMP%\vigil_updates\`,
/// reporting progress via `downloaded_bytes`/`total_bytes` and verifying SHA-256 integrity.
pub fn download_installer(
    release: &ReleaseInfo,
    token: &str,
    downloaded_bytes: &Arc<AtomicU64>,
    total_bytes: &Arc<AtomicU64>,
    cancel: &Arc<AtomicBool>,
) -> Result<PathBuf, String> {
    let repo = if release.repo.is_empty() {
        DEFAULT_GITHUB_REPO
    } else {
        release.repo.as_str()
    };
    if release.download_url.is_none() && release.asset_api_url.is_none() {
        return Err("该 Release 未附带 Windows 安装包，请打开网页手动下载".to_string());
    }

    let raw_name = release
        .asset_name
        .as_deref()
        .unwrap_or("Vigil-Update.exe");
    let safe_name: String = raw_name
        .chars()
        .map(|c| {
            if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect();

    let dir = std::env::temp_dir().join("vigil_updates");
    fs::create_dir_all(&dir).map_err(|e| format!("无法创建更新临时目录: {e}"))?;
    let final_path = dir.join(&safe_name);
    let part_path = dir.join(format!("{safe_name}.part"));

    let expected_sha = resolve_expected_sha256(release, raw_name, token);

    // Reuse already-downloaded installer if it matches the verified SHA-256 (or exact size when no hash exists)
    if let Ok(meta) = fs::metadata(&final_path) {
        let reusable = if let Some(ref exp) = expected_sha {
            sha256_file_hex(&final_path)
                .map(|actual| actual.eq_ignore_ascii_case(exp))
                .unwrap_or(false)
        } else {
            release.asset_size > 1_000_000 && meta.len() == release.asset_size
        };
        if reusable {
            total_bytes.store(meta.len(), Ordering::Relaxed);
            downloaded_bytes.store(meta.len(), Ordering::Relaxed);
            return Ok(final_path);
        }
    }

    total_bytes.store(release.asset_size, Ordering::Relaxed);
    downloaded_bytes.store(0, Ordering::Relaxed);

    let resp = open_asset_stream(
        repo,
        release.download_url.as_deref(),
        release.asset_api_url.as_deref(),
        token,
        120,
    )?;

    if let Some(cl) = resp
        .header("content-length")
        .and_then(|s| s.parse::<u64>().ok())
    {
        if cl > 0 {
            total_bytes.store(cl, Ordering::Relaxed);
        }
    }

    let mut out = File::create(&part_path).map_err(|e| format!("创建临时安装包失败: {e}"))?;
    let mut reader = resp.into_reader();
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut written: u64 = 0;

    loop {
        if cancel.load(Ordering::Acquire) {
            drop(out);
            let _ = fs::remove_file(&part_path);
            return Err("已取消下载".to_string());
        }
        let n = reader.read(&mut buf).map_err(|e| {
            let _ = fs::remove_file(&part_path);
            format!("读取安装包数据失败: {e}")
        })?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).map_err(|e| {
            let _ = fs::remove_file(&part_path);
            format!("写入安装包失败: {e}")
        })?;
        hasher.update(&buf[..n]);
        written += n as u64;
        downloaded_bytes.store(written, Ordering::Relaxed);
    }
    out.flush().map_err(|e| {
        let _ = fs::remove_file(&part_path);
        format!("刷新安装包缓冲失败: {e}")
    })?;
    drop(out);

    if written < 100_000 {
        let _ = fs::remove_file(&part_path);
        return Err("下载的安装包体积异常，请改用浏览器手动下载".to_string());
    }

    if let Some(ref exp) = expected_sha {
        let actual = hex_encode(&hasher.finalize());
        if !actual.eq_ignore_ascii_case(exp) {
            let _ = fs::remove_file(&part_path);
            return Err("安装包 SHA-256 校验失败，文件可能损坏或下载不完整，已删除临时文件".to_string());
        }
    }

    if final_path.exists() {
        let _ = fs::remove_file(&final_path);
    }
    fs::rename(&part_path, &final_path).map_err(|e| {
        let _ = fs::remove_file(&part_path);
        format!("保存安装包失败: {e}")
    })?;

    Ok(final_path)
}

/// Launch the downloaded Windows installer detached via `ShellExecuteW`.
/// For `Vigil-Update-*.exe`, Inno Setup automatically stops Vigil, replaces the binary in-place,
/// preserves all settings/recordings, and relaunches the new version.
pub fn launch_installer(installer_path: &Path) -> Result<(), String> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{HSTRING, w};

    if !installer_path.exists() {
        return Err("安装包文件不存在".to_string());
    }
    let path_h = HSTRING::from(installer_path.to_string_lossy().as_ref());
    let hinst = unsafe { ShellExecuteW(None, w!("open"), &path_h, None, None, SW_SHOWNORMAL) };
    if (hinst.0 as isize) <= 32 {
        return Err(format!("启动更新程序失败 (ShellExecuteW={})", hinst.0 as isize));
    }
    Ok(())
}

/// Open an HTTPS/HTTP URL in the user's default browser via `ShellExecuteW`.
pub fn open_url_in_browser(url: &str) -> Result<(), String> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{HSTRING, w};

    let trimmed = url.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return Err("无效的链接地址".to_string());
    }
    let url_h = HSTRING::from(trimmed);
    let hinst = unsafe { ShellExecuteW(None, w!("open"), &url_h, None, None, SW_SHOWNORMAL) };
    if (hinst.0 as isize) <= 32 {
        return Err(format!("打开浏览器失败 (ShellExecuteW={})", hinst.0 as isize));
    }
    Ok(())
}

/// Format Markdown release notes into compact plain lines for UI preview.
pub fn summarize_release_notes(body: &str, max_lines: usize) -> Vec<String> {
    let mut lines = Vec::new();
    for raw in body.lines() {
        let s = raw.trim();
        if s.is_empty() || s.starts_with("---") || s.starts_with("```") {
            continue;
        }
        let cleaned = s
            .trim_start_matches('#')
            .trim()
            .replace("**", "")
            .replace('`', "");
        if cleaned.is_empty() {
            continue;
        }
        lines.push(cleaned);
        if lines.len() >= max_lines {
            break;
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_handles_prefixes_and_multidigit() {
        assert_eq!(parse_stable_semver("v0.2.4"), Some((0, 2, 4)));
        assert_eq!(parse_stable_semver("0.10.2"), Some((0, 10, 2)));
        assert_eq!(parse_stable_semver("v1.0.0-beta.1"), None);

        assert!(is_newer_version("0.2.4", "v0.2.5"));
        assert!(is_newer_version("0.2.9", "v0.10.0"));
        assert!(is_newer_version("0.2.4", "1.0.0"));
        assert!(!is_newer_version("0.2.4", "v0.2.4"));
        assert!(!is_newer_version("0.2.4", "v0.2.3"));
        assert!(!is_newer_version("0.2.4", "v0.3.0-rc.1"));
    }

    #[test]
    fn repo_normalization_and_validation() {
        assert_eq!(normalize_repo("").unwrap(), "ALiingg/Vigil");
        assert_eq!(
            normalize_repo("https://github.com/ALiingg/Vigil.git").unwrap(),
            "ALiingg/Vigil"
        );
        assert!(normalize_repo("bad repo/name").is_err());
        assert!(normalize_repo("onlyowner").is_err());
    }

    #[test]
    fn asset_picker_prefers_updater_and_extracts_digest() {
        let assets = vec![
            GhAssetDto {
                url: "https://api.github.com/repos/ALiingg/Vigil/releases/assets/1".into(),
                name: "Vigil-0.2.5-Portable.zip".into(),
                browser_download_url: "https://github.com/ALiingg/Vigil/releases/download/v0.2.5/Vigil-0.2.5-Portable.zip".into(),
                size: 7_000_000,
                digest: None,
            },
            GhAssetDto {
                url: "https://api.github.com/repos/ALiingg/Vigil/releases/assets/2".into(),
                name: "Vigil-Setup-0.2.5.exe".into(),
                browser_download_url: "https://github.com/ALiingg/Vigil/releases/download/v0.2.5/Vigil-Setup-0.2.5.exe".into(),
                size: 6_600_000,
                digest: Some("sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into()),
            },
            GhAssetDto {
                url: "https://api.github.com/repos/ALiingg/Vigil/releases/assets/3".into(),
                name: "Vigil-Update-0.2.5.exe".into(),
                browser_download_url: "https://github.com/ALiingg/Vigil/releases/download/v0.2.5/Vigil-Update-0.2.5.exe".into(),
                size: 6_500_000,
                digest: Some("sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into()),
            },
            GhAssetDto {
                url: "https://api.github.com/repos/ALiingg/Vigil/releases/assets/4".into(),
                name: "SHA256SUMS-0.2.5.txt".into(),
                browser_download_url: "https://github.com/ALiingg/Vigil/releases/download/v0.2.5/SHA256SUMS-0.2.5.txt".into(),
                size: 271,
                digest: None,
            },
        ];

        let picked = pick_installer_asset("ALiingg/Vigil", &assets);
        assert_eq!(picked.asset_name.as_deref(), Some("Vigil-Update-0.2.5.exe"));
        assert!(picked.download_url.unwrap().ends_with("Vigil-Update-0.2.5.exe"));
        assert!(picked.asset_api_url.unwrap().ends_with("/assets/3"));
        assert_eq!(picked.asset_size, 6_500_000);
        assert_eq!(
            picked.asset_sha256.as_deref(),
            Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
        );
        assert!(picked.sha256sums_url.unwrap().ends_with("SHA256SUMS-0.2.5.txt"));
    }

    #[test]
    fn parse_sha256sums_matches_filename() {
        let txt = "\
4e04775124604090897b1dde2d1cdf3997de5f6e98fd74c8e04d83bd006a1b66  Vigil-Setup-0.2.3.exe
b929259de8f9e690904757c998385b87ced0205c36a196130dfda94fcbd910da *dist/Vigil-Update-0.2.3.exe
";
        assert_eq!(
            parse_sha256sums_for_file(txt, "Vigil-Update-0.2.3.exe").as_deref(),
            Some("b929259de8f9e690904757c998385b87ced0205c36a196130dfda94fcbd910da")
        );
        assert_eq!(parse_sha256sums_for_file(txt, "missing.exe"), None);
    }

    #[test]
    fn release_url_allowlist_rejects_untrusted_hosts() {
        assert!(is_allowed_release_url(
            "ALiingg/Vigil",
            "https://github.com/ALiingg/Vigil/releases/download/v0.2.5/Vigil-Update-0.2.5.exe"
        ));
        assert!(is_allowed_release_url(
            "ALiingg/Vigil",
            "https://api.github.com/repos/ALiingg/Vigil/releases/assets/12345"
        ));
        assert!(!is_allowed_release_url(
            "ALiingg/Vigil",
            "http://github.com/ALiingg/Vigil/releases/download/v0.2.5/Vigil-Update-0.2.5.exe"
        ));
        assert!(!is_allowed_release_url(
            "ALiingg/Vigil",
            "https://evil.example.com/Vigil-Update-0.2.5.exe"
        ));
    }

    #[test]
    #[ignore]
    fn live_github_release_check_and_etag_304() {
        let token = std::env::var("VIGIL_TEST_GH_TOKEN").unwrap_or_default();
        let r1 = check_for_updates(true, DEFAULT_GITHUB_REPO, &token)
            .expect("live GitHub latest release check failed");
        println!("First live check: {r1:?}");
        let r2 = check_for_updates(true, DEFAULT_GITHUB_REPO, &token)
            .expect("second live check with ETag failed");
        println!("Second live check (ETag): {r2:?}");
        let cache = load_cache();
        assert!(cache.latest.is_some(), "expected cached release info");
        let rel = cache.latest.unwrap();
        assert!(rel.download_url.is_some(), "expected Windows installer asset URL");
        assert!(rel.asset_sha256.is_some(), "expected SHA-256 digest on release asset");
    }
}