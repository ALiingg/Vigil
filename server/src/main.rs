mod db;
mod security;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tokio::fs::{self, File};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio_util::io::ReaderStream;

use crate::db::{ApiTokenInfo, AuditEntry, Database, Folder, ShareItem, User};
use crate::security::{
    LoginRateLimiter, attach_security_headers, build_cookie, classify_file, decode_percent,
    escape_html, extract_client_ip, extract_cookie, generate_share_id, hash_password, is_valid_id,
    normalize_share_code, now_unix, percent_encode, random_hex, sanitize_filename, sha256_hex,
    verify_password,
};

const SESSION_COOKIE: &str = "vigil_session";
const UNLOCK_COOKIE_PREFIX: &str = "vigil_unlock_";

struct AppState {
    db: Database,
    blobs_dir: PathBuf,
    public_url: Option<String>,
    max_global_bytes: i64,
    default_user_quota_bytes: i64,
    default_expire_days: u64,
    max_upload_bytes: u64,
    rate_limiter: LoginRateLimiter,
    /// Temporary signed unlock tokens for password-protected shares: sha256(token) -> (item_id, exp_unix)
    unlock_tokens: Mutex<HashMap<String, (String, i64)>>,
}

/// RAII drop guard that guarantees partially uploaded `.part` blobs are deleted on any error or client disconnect.
struct TempPartGuard {
    path: Option<PathBuf>,
}

impl TempPartGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }
    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TempPartGuard {
    fn drop(&mut self) {
        if let Some(p) = self.path.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

#[derive(Serialize)]
struct HealthResp {
    ok: bool,
    version: &'static str,
    items: i64,
    total_bytes: i64,
    max_storage_bytes: i64,
}

#[derive(Serialize)]
struct MeResp {
    authenticated: bool,
    user: Option<User>,
    max_upload_mb: u64,
    default_expire_days: u64,
    public_base_url: String,
}

#[derive(Deserialize)]
struct LoginReq {
    username: String,
    password: String,
}

#[derive(Deserialize)]
struct ChangePassReq {
    current_password: String,
    new_password: String,
}

#[derive(Deserialize)]
struct CreateTokenReq {
    name: String,
}

#[derive(Serialize)]
struct CreateTokenResp {
    token: ApiTokenInfo,
    secret: String,
}

#[derive(Deserialize)]
struct CreateUserReq {
    username: String,
    password: String,
    role: Option<String>,
    quota_gb: Option<f64>,
}

#[derive(Deserialize)]
struct UpdateUserReq {
    quota_gb: Option<f64>,
    disabled: Option<bool>,
    new_password: Option<String>,
}

#[derive(Serialize)]
struct UploadResp {
    id: String,
    code: String,
    code_url: String,
    url: String,
    raw_url: String,
    filename: String,
    kind: String,
    size_bytes: u64,
}

#[derive(Deserialize)]
struct ViewQuery {
    dl: Option<String>,
}

#[derive(Deserialize)]
struct UnlockForm {
    pw: String,
}

#[derive(Deserialize)]
struct ListQuery {
    all: Option<String>,
}

#[derive(Serialize)]
struct FavoriteResp {
    id: String,
    is_favorite: bool,
}

#[derive(Serialize)]
struct AdminOverviewResp {
    users: Vec<User>,
    total_bytes: i64,
    total_items: i64,
    max_global_bytes: i64,
    audit_logs: Vec<AuditEntry>,
}

#[tokio::main]
async fn main() {
    let bind = std::env::var("CLIPLITE_BIND")
        .or_else(|_| std::env::var("VIGIL_BIND"))
        .unwrap_or_else(|_| "0.0.0.0:8787".to_string());
    let data_dir = PathBuf::from(
        std::env::var("CLIPLITE_DATA_DIR")
            .or_else(|_| std::env::var("VIGIL_DATA_DIR"))
            .unwrap_or_else(|_| "./data".to_string()),
    );
    let blobs_dir = data_dir.join("blobs");
    if let Err(e) = fs::create_dir_all(&blobs_dir).await {
        eprintln!("Failed to create blobs dir {:?}: {e}", blobs_dir);
        std::process::exit(1);
    }

    let public_url = std::env::var("CLIPLITE_PUBLIC_URL")
        .or_else(|_| std::env::var("VIGIL_PUBLIC_URL"))
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty());

    let max_global_gb: u64 = std::env::var("CLIPLITE_MAX_STORAGE_GB")
        .or_else(|_| std::env::var("VIGIL_MAX_STORAGE_GB"))
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(50);
    let default_user_quota_gb: u64 = std::env::var("VIGIL_DEFAULT_USER_QUOTA_GB")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(15);
    let default_expire_days: u64 = std::env::var("CLIPLITE_EXPIRE_DAYS")
        .or_else(|_| std::env::var("VIGIL_EXPIRE_DAYS"))
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(30);
    let max_upload_mb: u64 = std::env::var("CLIPLITE_MAX_UPLOAD_MB")
        .or_else(|_| std::env::var("VIGIL_MAX_UPLOAD_MB"))
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);

    let admin_user = std::env::var("VIGIL_ADMIN_USER").unwrap_or_else(|_| "admin".to_string());
    let admin_pass = std::env::var("VIGIL_ADMIN_PASS")
        .ok()
        .filter(|s| !s.trim().is_empty());
    let legacy_token = std::env::var("CLIPLITE_TOKEN")
        .ok()
        .filter(|s| !s.trim().is_empty());

    let db_path = data_dir.join("vigil_share.db");
    let db = Database::open(&db_path).unwrap_or_else(|e| {
        eprintln!("Database init error: {e}");
        std::process::exit(1);
    });

    let admin_quota_bytes = (max_global_gb.max(default_user_quota_gb) as i64) * 1024 * 1024 * 1024;
    match db.bootstrap_admin(
        &admin_user,
        admin_pass.as_deref(),
        legacy_token.as_deref(),
        admin_quota_bytes,
    ) {
        Ok(Some(gen_pass)) => {
            println!("============================================================");
            println!(" [Vigil Share] Initial admin account created!");
            println!("   Username: {admin_user}");
            println!("   Password: {gen_pass}");
            println!(" Please sign in and change this password immediately.");
            println!("============================================================");
        }
        Ok(None) => {}
        Err(e) => {
            eprintln!("Admin bootstrap failed: {e}");
            std::process::exit(1);
        }
    }

    // Clean stale .part files left over from any previous hard crash
    if let Ok(mut rd) = fs::read_dir(&blobs_dir).await {
        while let Ok(Some(ent)) = rd.next_entry().await {
            if ent.path().extension().and_then(|s| s.to_str()) == Some("part") {
                let _ = fs::remove_file(ent.path()).await;
            }
        }
    }

    let state = Arc::new(AppState {
        db,
        blobs_dir,
        public_url,
        max_global_bytes: (max_global_gb as i64) * 1024 * 1024 * 1024,
        default_user_quota_bytes: (default_user_quota_gb as i64) * 1024 * 1024 * 1024,
        default_expire_days,
        max_upload_bytes: max_upload_mb.saturating_mul(1024 * 1024),
        rate_limiter: LoginRateLimiter::new(),
        unlock_tokens: Mutex::new(HashMap::new()),
    });

    // Periodic expired + quota cleanup (always skips favorited items!)
    let cleaner = state.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(600));
        loop {
            interval.tick().await;
            run_cleanup(&cleaner).await;
        }
    });

    let app = Router::new()
        .route("/", get(index_page))
        .route("/manifest.webmanifest", get(manifest_json))
        .route("/health", get(health))
        // Auth & Profile
        .route("/api/me", get(api_me))
        .route("/api/login", post(api_login))
        .route("/api/logout", post(api_logout))
        .route("/api/password", post(api_change_password))
        // Personal API Tokens (for Vigil.exe desktop app)
        .route("/api/tokens", get(api_list_tokens).post(api_create_token))
        .route("/api/tokens/{id}", delete(api_revoke_token))
        // Files & Sharing (compatible with Vigil.exe desktop uploader)
        .route(
            "/api/upload",
            post(api_upload).layer(DefaultBodyLimit::disable()),
        )
        .route("/api/items", get(api_list_items))
        .route("/api/items/batch", post(api_batch_items))
        .route(
            "/api/items/{id}",
            patch(api_update_item).delete(api_delete_item),
        )
        .route("/api/clips/{id}", delete(api_delete_item))
        .route("/api/items/{id}/favorite", post(api_toggle_favorite))
        .route(
            "/api/items/{id}/code",
            post(api_enable_share_code).delete(api_revoke_share_code),
        )
        // Synology-style Folders & Auto-Organize
        .route("/api/folders", get(api_list_folders).post(api_create_folder))
        .route("/api/folders/auto-organize", post(api_auto_organize_folders))
        .route(
            "/api/folders/{id}",
            patch(api_update_folder).delete(api_delete_folder),
        )
        // Admin Panel
        .route("/api/admin/overview", get(api_admin_overview))
        .route("/api/admin/users", post(api_admin_create_user))
        .route(
            "/api/admin/users/{id}",
            patch(api_admin_update_user).delete(api_admin_delete_user),
        )
        // Public Share Pages & Sandboxed Raw Media Streaming
        .route("/v/{id}", get(view_item_page))
        .route("/v/{id}/unlock", post(unlock_item_post))
        .route("/c/{code}", get(resolve_code_redirect))
        .route("/api/code/{code}", get(api_resolve_code))
        .route("/raw/{file}", get(stream_raw_item))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(&bind)
        .await
        .unwrap_or_else(|e| {
            eprintln!("Failed to bind {bind}: {e}");
            std::process::exit(1);
        });

    println!("Vigil Share v2.0 (Hardened Multi-User Cloud) listening on http://{bind}");
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .expect("server error");
}

fn is_https_request(state: &AppState, headers: &HeaderMap) -> bool {
    if state
        .public_url
        .as_deref()
        .map(|u| u.starts_with("https://"))
        .unwrap_or(false)
    {
        return true;
    }
    headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .map(|v| v.eq_ignore_ascii_case("https"))
        .unwrap_or(false)
}

fn infer_base_url(state: &AppState, headers: &HeaderMap) -> String {
    if let Some(ref pub_url) = state.public_url {
        return pub_url.clone();
    }
    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("http");
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("localhost:8787");
    format!("{proto}://{host}")
}

fn blob_path(blobs_dir: &Path, id: &str) -> PathBuf {
    blobs_dir.join(format!("{id}.bin"))
}

async fn run_cleanup(state: &AppState) {
    let ids = state.db.collect_prunable_ids(state.max_global_bytes);
    for id in ids {
        let _ = fs::remove_file(blob_path(&state.blobs_dir, &id)).await;
    }
    // Prune expired unlock tokens
    if let Ok(mut map) = state.unlock_tokens.lock() {
        let now = now_unix();
        map.retain(|_, (_, exp)| *exp > now);
    }
}

fn authenticate(state: &AppState, headers: &HeaderMap) -> Result<User, (StatusCode, String)> {
    // 1. Bearer Personal API Token (used by Vigil.exe desktop app & scripts)
    if let Some(bearer) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some(user) = state.db.get_user_by_api_token(bearer) {
            return Ok(user);
        }
    }
    // 2. HttpOnly Session Cookie (used by Web / PWA client)
    if let Some(cookie_tok) = extract_cookie(headers, SESSION_COOKIE) {
        if let Some(user) = state.db.get_user_by_session(&cookie_tok) {
            return Ok(user);
        }
    }
    Err((StatusCode::UNAUTHORIZED, "请先登录账号".into()))
}

fn require_admin(state: &AppState, headers: &HeaderMap) -> Result<User, (StatusCode, String)> {
    let user = authenticate(state, headers)?;
    if user.role != "admin" {
        return Err((StatusCode::FORBIDDEN, "需要管理员权限".into()));
    }
    Ok(user)
}

async fn index_page() -> Response {
    let mut resp = Response::new(Body::from(include_str!("web_ui.html")));
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    attach_security_headers(h, false);
    resp
}

async fn manifest_json() -> Response {
    let body = r##"{"name":"Vigil Share","short_name":"Vigil Share","start_url":"/","display":"standalone","background_color":"#111318","theme_color":"#0067c0"}"##;
    let mut resp = Response::new(Body::from(body));
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/manifest+json"),
    );
    resp
}

async fn health(State(state): State<Arc<AppState>>) -> Json<HealthResp> {
    let (total_bytes, items) = state.db.total_storage_stats();
    Json(HealthResp {
        ok: true,
        version: "2.0.0",
        items,
        total_bytes,
        max_storage_bytes: state.max_global_bytes,
    })
}

async fn api_me(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Json<MeResp> {
    let user = authenticate(&state, &headers).ok();
    Json(MeResp {
        authenticated: user.is_some(),
        user,
        max_upload_mb: state.max_upload_bytes / (1024 * 1024),
        default_expire_days: state.default_expire_days,
        public_base_url: infer_base_url(&state, &headers),
    })
}

async fn api_login(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<LoginReq>,
) -> Result<Response, (StatusCode, String)> {
    let ip = extract_client_ip(&headers);
    if let Err(wait_sec) = state.rate_limiter.check(&ip) {
        return Err((
            StatusCode::TOO_MANY_REQUESTS,
            format!("失败次数过多，请 {} 秒后再试", wait_sec.max(1)),
        ));
    }

    let Some(user) = state.db.authenticate_user(&req.username, &req.password) else {
        state.rate_limiter.record_failure(&ip);
        state
            .db
            .log_audit(&ip, &req.username, "login_failed", "用户名或密码错误 / 账号已禁用");
        return Err((StatusCode::UNAUTHORIZED, "用户名或密码错误".into()));
    };

    state.rate_limiter.record_success(&ip);
    let session_raw = state
        .db
        .create_session(user.id, &ip, 14 * 86400)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    state
        .db
        .log_audit(&ip, &user.username, "login_ok", "网页端登录成功");

    let body = serde_json::to_string(&serde_json::json!({ "ok": true, "user": user }))
        .unwrap_or_else(|_| r#"{"ok":true}"#.to_string());
    let mut resp = Response::new(Body::from(body));
    let secure = is_https_request(&state, &headers);
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    h.insert(
        header::SET_COOKIE,
        build_cookie(SESSION_COOKIE, &session_raw, 14 * 86400, secure),
    );
    attach_security_headers(h, false);
    Ok(resp)
}

async fn api_logout(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Some(tok) = extract_cookie(&headers, SESSION_COOKIE) {
        state.db.delete_session(&tok);
    }
    let mut resp = Response::new(Body::from(r#"{"ok":true}"#));
    let secure = is_https_request(&state, &headers);
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    h.insert(
        header::SET_COOKIE,
        build_cookie(SESSION_COOKIE, "", 0, secure),
    );
    resp
}

async fn api_change_password(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<ChangePassReq>,
) -> Result<Response, (StatusCode, String)> {
    let user = authenticate(&state, &headers)?;
    let ip = extract_client_ip(&headers);
    if state
        .db
        .authenticate_user(&user.username, &req.current_password)
        .is_none()
    {
        return Err((StatusCode::BAD_REQUEST, "当前密码不正确".into()));
    }
    state
        .db
        .change_password(user.id, &req.new_password)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    state
        .db
        .log_audit(&ip, &user.username, "change_password", "修改密码并注销旧会话");

    // Issue fresh session for current browser
    let fresh = state
        .db
        .create_session(user.id, &ip, 14 * 86400)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let mut resp = Response::new(Body::from(r#"{"ok":true}"#));
    let secure = is_https_request(&state, &headers);
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    h.insert(
        header::SET_COOKIE,
        build_cookie(SESSION_COOKIE, &fresh, 14 * 86400, secure),
    );
    Ok(resp)
}

async fn api_list_tokens(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Vec<ApiTokenInfo>>, (StatusCode, String)> {
    let user = authenticate(&state, &headers)?;
    Ok(Json(state.db.list_api_tokens(user.id)))
}

async fn api_create_token(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<CreateTokenReq>,
) -> Result<Json<CreateTokenResp>, (StatusCode, String)> {
    let user = authenticate(&state, &headers)?;
    let ip = extract_client_ip(&headers);
    let (token, secret) = state
        .db
        .create_api_token(user.id, &req.name)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    state.db.log_audit(
        &ip,
        &user.username,
        "create_token",
        &format!("创建令牌 {}", token.name),
    );
    Ok(Json(CreateTokenResp { token, secret }))
}

async fn api_revoke_token(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
) -> Result<StatusCode, (StatusCode, String)> {
    let user = authenticate(&state, &headers)?;
    let ip = extract_client_ip(&headers);
    if state.db.revoke_api_token(user.id, id) {
        state
            .db
            .log_audit(&ip, &user.username, "revoke_token", &format!("吊销令牌 #{id}"));
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err((StatusCode::NOT_FOUND, "令牌不存在".into()))
    }
}

async fn api_admin_overview(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<AdminOverviewResp>, (StatusCode, String)> {
    let _admin = require_admin(&state, &headers)?;
    let users = state.db.list_users();
    let (total_bytes, total_items) = state.db.total_storage_stats();
    let audit_logs = state.db.list_audit_logs(60);
    Ok(Json(AdminOverviewResp {
        users,
        total_bytes,
        total_items,
        max_global_bytes: state.max_global_bytes,
        audit_logs,
    }))
}

async fn api_admin_create_user(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<CreateUserReq>,
) -> Result<Json<User>, (StatusCode, String)> {
    let admin = require_admin(&state, &headers)?;
    let ip = extract_client_ip(&headers);
    let quota_bytes = req
        .quota_gb
        .map(|gb| (gb.max(0.1) * 1024.0 * 1024.0 * 1024.0) as i64)
        .unwrap_or(state.default_user_quota_bytes);
    let role = req.role.as_deref().unwrap_or("user");
    let created = state
        .db
        .create_user(&req.username, &req.password, role, quota_bytes)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    state.db.log_audit(
        &ip,
        &admin.username,
        "create_user",
        &format!("创建用户 {} (配额 {})", created.username, format_bytes(quota_bytes as u64)),
    );
    Ok(Json(created))
}

async fn api_admin_update_user(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(uid): AxumPath<i64>,
    Json(req): Json<UpdateUserReq>,
) -> Result<StatusCode, (StatusCode, String)> {
    let admin = require_admin(&state, &headers)?;
    let ip = extract_client_ip(&headers);
    if uid == admin.id && req.disabled == Some(true) {
        return Err((StatusCode::BAD_REQUEST, "不能禁用当前正在使用的管理员账号".into()));
    }
    let quota = req
        .quota_gb
        .map(|gb| (gb.max(0.1) * 1024.0 * 1024.0 * 1024.0) as i64);
    state
        .db
        .update_user(uid, quota, req.disabled, req.new_password.as_deref())
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    state.db.log_audit(
        &ip,
        &admin.username,
        "update_user",
        &format!("更新用户 #{uid} 配置"),
    );
    Ok(StatusCode::NO_CONTENT)
}

async fn api_admin_delete_user(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(uid): AxumPath<i64>,
) -> Result<StatusCode, (StatusCode, String)> {
    let admin = require_admin(&state, &headers)?;
    if uid == admin.id {
        return Err((StatusCode::BAD_REQUEST, "不能删除自己".into()));
    }
    let ip = extract_client_ip(&headers);
    let blob_ids = state
        .db
        .delete_user(uid)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    for id in blob_ids {
        let _ = fs::remove_file(blob_path(&state.blobs_dir, &id)).await;
    }
    state
        .db
        .log_audit(&ip, &admin.username, "delete_user", &format!("删除用户 #{uid}"));
    Ok(StatusCode::NO_CONTENT)
}

async fn api_list_items(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<ListQuery>,
) -> Result<Json<Vec<ShareItem>>, (StatusCode, String)> {
    let user = authenticate(&state, &headers)?;
    let want_all = user.role == "admin" && q.all.as_deref() == Some("1");
    Ok(Json(state.db.list_items_for_user(user.id, want_all)))
}

async fn api_upload(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<UploadResp>, (StatusCode, String)> {
    let user = authenticate(&state, &headers)?;
    let ip = extract_client_ip(&headers);

    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok());
    let raw_filename = headers
        .get("x-filename")
        .and_then(|v| v.to_str().ok())
        .map(decode_percent)
        .filter(|s| !s.trim().is_empty());
    let raw_title = headers
        .get("x-clip-title")
        .or_else(|| headers.get("x-title"))
        .and_then(|v| v.to_str().ok())
        .map(decode_percent)
        .filter(|s| !s.trim().is_empty());

    let prelim = raw_filename
        .or_else(|| {
            raw_title.as_ref().map(|t| {
                if t.contains('.') {
                    t.clone()
                } else if content_type == Some("video/mp4") {
                    format!("{t}.mp4")
                } else {
                    t.clone()
                }
            })
        })
        .unwrap_or_else(|| {
            if content_type == Some("video/mp4") {
                "clip.mp4".to_string()
            } else {
                "file.bin".to_string()
            }
        });

    let (ext, mime, kind, safe_inline) = classify_file(&prelim, content_type);
    let mut filename = sanitize_filename(&prelim);
    if Path::new(&filename).extension().is_none() {
        filename = format!("{filename}.{ext}");
    }
    let title = raw_title
        .map(|t| t.chars().take(160).collect())
        .unwrap_or_else(|| filename.clone());

    let share_pw_hash = match headers
        .get("x-password")
        .and_then(|v| v.to_str().ok())
        .map(decode_percent)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        Some(pw) => Some(hash_password(&pw).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?),
        None => None,
    };

    let burn_after_read = headers
        .get("x-burn")
        .and_then(|v| v.to_str().ok())
        .map(|s| s == "1" || s.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let is_favorite = headers
        .get("x-favorite")
        .and_then(|v| v.to_str().ok())
        .map(|s| s == "1" || s.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let folder_id = headers
        .get("x-folder-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<i64>().ok())
        .filter(|&fid| fid > 0 && state.db.folder_belongs_to(fid, user.id, user.role == "admin"));

    let created_unix = now_unix();
    let expires_unix = match headers
        .get("x-expire-hours")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<i64>().ok())
    {
        Some(0) => None,
        Some(h) if h > 0 => Some(created_unix.saturating_add(h.saturating_mul(3600))),
        _ => {
            if state.default_expire_days > 0 {
                Some(created_unix.saturating_add((state.default_expire_days as i64) * 86400))
            } else {
                None
            }
        }
    };

    let id = generate_share_id();
    let part_path = state.blobs_dir.join(format!("{id}.part"));
    let final_path = blob_path(&state.blobs_dir, &id);
    // RAII guard ensures any disconnect, timeout, or quota error cleans up `.part` immediately!
    let mut part_guard = TempPartGuard::new(part_path.clone());

    let mut file = File::create(&part_path)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("创建临时文件失败: {e}")))?;

    let mut stream = body.into_data_stream();
    let mut total_bytes: u64 = 0;

    while let Some(chunk) = stream.next().await {
        let data = chunk.map_err(|e| (StatusCode::BAD_REQUEST, format!("上传流中断: {e}")))?;
        total_bytes = total_bytes.saturating_add(data.len() as u64);
        if state.max_upload_bytes > 0 && total_bytes > state.max_upload_bytes {
            return Err((
                StatusCode::PAYLOAD_TOO_LARGE,
                format!("单文件超出上限（{} MB）", state.max_upload_bytes / (1024 * 1024)),
            ));
        }
        if user.quota_bytes > 0 && (total_bytes as i64) > user.quota_bytes {
            return Err((StatusCode::PAYLOAD_TOO_LARGE, "文件大小超过你的个人存储配额".into()));
        }
        file.write_all(&data)
            .await
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("写入文件失败: {e}")))?;
    }

    file.flush()
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("落盘失败: {e}")))?;
    drop(file);

    if total_bytes == 0 {
        return Err((StatusCode::BAD_REQUEST, "空文件无法上传".into()));
    }

    fs::rename(&part_path, &final_path)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("保存文件失败: {e}")))?;
    part_guard.disarm();

    let item = ShareItem {
        id: id.clone(),
        share_code: String::new(),
        user_id: user.id,
        owner_name: user.username.clone(),
        folder_id,
        title,
        filename: filename.clone(),
        ext: ext.clone(),
        mime,
        kind: kind.clone(),
        safe_inline,
        size_bytes: total_bytes as i64,
        created_unix,
        expires_unix,
        has_password: share_pw_hash.is_some(),
        password_hash: share_pw_hash,
        burn_after_read,
        is_favorite,
        views: 0,
    };
    if let Err(e) = state.db.insert_item(&item) {
        let _ = fs::remove_file(&final_path).await;
        return Err((StatusCode::INTERNAL_SERVER_ERROR, e));
    }

    state.db.log_audit(
        &ip,
        &user.username,
        "upload",
        &format!("上传 {} ({})", filename, format_bytes(total_bytes)),
    );

    let st_clean = state.clone();
    tokio::spawn(async move {
        run_cleanup(&st_clean).await;
    });

    let base = infer_base_url(&state, &headers);
    Ok(Json(UploadResp {
        code_url: String::new(),
        url: format!("{base}/v/{id}"),
        raw_url: format!("{base}/raw/{id}.{ext}"),
        id,
        code: String::new(),
        filename,
        kind,
        size_bytes: total_bytes,
    }))
}

async fn api_enable_share_code(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let user = authenticate(&state, &headers)?;
    if !is_valid_id(&id) {
        return Err((StatusCode::BAD_REQUEST, "无效 ID".into()));
    }
    let Some(code) = state
        .db
        .enable_share_code(&id, user.id, user.role == "admin")
    else {
        return Err((StatusCode::NOT_FOUND, "文件不存在或无权限".into()));
    };
    let base = infer_base_url(&state, &headers);
    Ok(Json(serde_json::json!({
        "id": id,
        "code": code,
        "code_url": format!("{base}/c/{code}")
    })))
}

async fn api_revoke_share_code(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<StatusCode, (StatusCode, String)> {
    let user = authenticate(&state, &headers)?;
    if !is_valid_id(&id) {
        return Err((StatusCode::BAD_REQUEST, "无效 ID".into()));
    }
    if !state
        .db
        .revoke_share_code(&id, user.id, user.role == "admin")
    {
        return Err((StatusCode::NOT_FOUND, "文件不存在或无权限".into()));
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn api_toggle_favorite(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<FavoriteResp>, (StatusCode, String)> {
    let user = authenticate(&state, &headers)?;
    if !is_valid_id(&id) {
        return Err((StatusCode::BAD_REQUEST, "无效 ID".into()));
    }
    let Some(now_fav) = state.db.toggle_favorite(&id, user.id, user.role == "admin") else {
        return Err((StatusCode::NOT_FOUND, "文件不存在或无权限".into()));
    };
    Ok(Json(FavoriteResp {
        id,
        is_favorite: now_fav,
    }))
}

async fn api_delete_item(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<StatusCode, (StatusCode, String)> {
    let user = authenticate(&state, &headers)?;
    let ip = extract_client_ip(&headers);
    if !is_valid_id(&id) {
        return Err((StatusCode::BAD_REQUEST, "无效 ID".into()));
    }
    let Some(item) = state.db.get_item(&id) else {
        return Err((StatusCode::NOT_FOUND, "文件不存在".into()));
    };
    if item.user_id != user.id && user.role != "admin" {
        return Err((StatusCode::FORBIDDEN, "无权删除他人文件".into()));
    }
    if item.is_favorite {
        return Err((StatusCode::CONFLICT, "该文件已收藏永久保留，请先取消收藏再删除".into()));
    }
    state.db.delete_item(&id);
    let _ = fs::remove_file(blob_path(&state.blobs_dir, &id)).await;
    state.db.log_audit(
        &ip,
        &user.username,
        "delete_item",
        &format!("删除 {} ({id})", item.filename),
    );
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct UpdateItemReq {
    title: Option<String>,
    /// Use `null` to move to root, or an integer folder ID to move into a folder; omit to leave unchanged.
    #[serde(default)]
    folder_id: Option<serde_json::Value>,
}

async fn api_update_item(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<UpdateItemReq>,
) -> Result<Json<ShareItem>, (StatusCode, String)> {
    let user = authenticate(&state, &headers)?;
    if !is_valid_id(&id) {
        return Err((StatusCode::BAD_REQUEST, "无效 ID".into()));
    }
    let folder_change = match req.folder_id {
        None => None,
        Some(serde_json::Value::Null) => Some(None),
        Some(serde_json::Value::Number(n)) => Some(n.as_i64()),
        _ => return Err((StatusCode::BAD_REQUEST, "无效的文件夹 ID".into())),
    };
    state
        .db
        .update_item(
            &id,
            user.id,
            user.role == "admin",
            req.title.as_deref(),
            folder_change,
        )
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    let updated = state
        .db
        .get_item(&id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, "文件不存在".into()))?;
    Ok(Json(updated))
}

#[derive(Deserialize)]
struct BatchItemsReq {
    ids: Vec<String>,
    action: String, // "delete" | "move" | "favorite" | "unfavorite"
    folder_id: Option<i64>,
}

async fn api_batch_items(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<BatchItemsReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let user = authenticate(&state, &headers)?;
    let ip = extract_client_ip(&headers);
    if req.ids.is_empty() {
        return Ok(Json(serde_json::json!({ "affected": 0, "skipped_favorites": 0 })));
    }
    let is_admin = user.role == "admin";
    match req.action.as_str() {
        "delete" => {
            let (deleted_ids, skipped_fav) =
                state.db.batch_delete_items(&req.ids, user.id, is_admin);
            for id in &deleted_ids {
                let _ = fs::remove_file(blob_path(&state.blobs_dir, id)).await;
            }
            if !deleted_ids.is_empty() {
                state.db.log_audit(
                    &ip,
                    &user.username,
                    "batch_delete",
                    &format!("批量删除 {} 个文件", deleted_ids.len()),
                );
            }
            Ok(Json(serde_json::json!({
                "affected": deleted_ids.len(),
                "skipped_favorites": skipped_fav
            })))
        }
        "move" => {
            let affected = state
                .db
                .batch_move_items(&req.ids, user.id, is_admin, req.folder_id)
                .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
            Ok(Json(serde_json::json!({ "affected": affected })))
        }
        "favorite" => {
            let affected = state.db.batch_set_favorite(&req.ids, user.id, is_admin, true);
            Ok(Json(serde_json::json!({ "affected": affected })))
        }
        "unfavorite" => {
            let affected = state.db.batch_set_favorite(&req.ids, user.id, is_admin, false);
            Ok(Json(serde_json::json!({ "affected": affected })))
        }
        _ => Err((StatusCode::BAD_REQUEST, "不支持的批量操作".into())),
    }
}

async fn api_list_folders(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<ListQuery>,
) -> Result<Json<Vec<Folder>>, (StatusCode, String)> {
    let user = authenticate(&state, &headers)?;
    let want_all = user.role == "admin" && q.all.as_deref() == Some("1");
    Ok(Json(state.db.list_folders_for_user(user.id, want_all)))
}

#[derive(Deserialize)]
struct CreateFolderReq {
    name: String,
    parent_id: Option<i64>,
}

async fn api_create_folder(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<CreateFolderReq>,
) -> Result<Json<Folder>, (StatusCode, String)> {
    let user = authenticate(&state, &headers)?;
    let folder = state
        .db
        .create_folder(user.id, &user.username, req.parent_id, &req.name)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(folder))
}

#[derive(Deserialize)]
struct UpdateFolderReq {
    name: Option<String>,
    #[serde(default)]
    parent_id: Option<serde_json::Value>,
}

async fn api_update_folder(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(fid): AxumPath<i64>,
    Json(req): Json<UpdateFolderReq>,
) -> Result<StatusCode, (StatusCode, String)> {
    let user = authenticate(&state, &headers)?;
    let parent_change = match req.parent_id {
        None => None,
        Some(serde_json::Value::Null) => Some(None),
        Some(serde_json::Value::Number(n)) => Some(n.as_i64()),
        _ => return Err((StatusCode::BAD_REQUEST, "无效的父文件夹 ID".into())),
    };
    state
        .db
        .update_folder(
            fid,
            user.id,
            user.role == "admin",
            req.name.as_deref(),
            parent_change,
        )
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(StatusCode::NO_CONTENT)
}

async fn api_delete_folder(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(fid): AxumPath<i64>,
) -> Result<StatusCode, (StatusCode, String)> {
    let user = authenticate(&state, &headers)?;
    state
        .db
        .delete_folder(fid, user.id, user.role == "admin")
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(StatusCode::NO_CONTENT)
}

async fn api_auto_organize_folders(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let user = authenticate(&state, &headers)?;
    let (moved, created_folders) = state
        .db
        .auto_organize_game_recordings(user.id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(serde_json::json!({
        "moved": moved,
        "created_folders": created_folders
    })))
}

fn is_item_expired(item: &ShareItem) -> bool {
    if item.is_favorite {
        return false;
    }
    if let Some(exp) = item.expires_unix {
        return exp > 0 && now_unix() >= exp;
    }
    false
}

fn has_valid_unlock_cookie(state: &AppState, headers: &HeaderMap, item_id: &str) -> bool {
    let cookie_name = format!("{UNLOCK_COOKIE_PREFIX}{item_id}");
    let Some(raw) = extract_cookie(headers, &cookie_name) else {
        return false;
    };
    let digest = sha256_hex(&raw);
    if let Ok(map) = state.unlock_tokens.lock() {
        if let Some((stored_id, exp)) = map.get(&digest) {
            return stored_id == item_id && *exp > now_unix();
        }
    }
    false
}

async fn unlock_item_post(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    axum::Form(form): axum::Form<UnlockForm>,
) -> Result<Response, StatusCode> {
    if !is_valid_id(&id) {
        return Err(StatusCode::NOT_FOUND);
    }
    let ip = extract_client_ip(&headers);
    if state.rate_limiter.check(&ip).is_err() {
        return Ok(render_password_response(&id, "访问受限", Some("尝试过于频繁，请 15 分钟后再试")));
    }
    let item = state.db.get_item(&id).ok_or(StatusCode::NOT_FOUND)?;
    if is_item_expired(&item) {
        state.db.delete_item(&id);
        let _ = fs::remove_file(blob_path(&state.blobs_dir, &id)).await;
        return Err(StatusCode::NOT_FOUND);
    }

    let ok = item
        .password_hash
        .as_deref()
        .map(|h| verify_password(form.pw.trim(), h))
        .unwrap_or(true);
    if !ok {
        state.rate_limiter.record_failure(&ip);
        return Ok(render_password_response(&id, &item.title, Some("访问密码不正确，请重试")));
    }
    state.rate_limiter.record_success(&ip);

    // Issue short-lived HttpOnly unlock token (2 hours) — password NEVER enters any URL!
    let raw_tok = random_hex(24);
    let digest = sha256_hex(&raw_tok);
    if let Ok(mut map) = state.unlock_tokens.lock() {
        map.insert(digest, (id.clone(), now_unix() + 7200));
    }

    let mut resp = Response::new(Body::empty());
    *resp.status_mut() = StatusCode::SEE_OTHER;
    let secure = is_https_request(&state, &headers);
    let h = resp.headers_mut();
    h.insert(
        header::LOCATION,
        HeaderValue::from_str(&format!("/v/{id}")).unwrap(),
    );
    h.insert(
        header::SET_COOKIE,
        build_cookie(&format!("{UNLOCK_COOKIE_PREFIX}{id}"), &raw_tok, 7200, secure),
    );
    attach_security_headers(h, false);
    Ok(resp)
}

async fn view_item_page(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Response, StatusCode> {
    if !is_valid_id(&id) {
        return Err(StatusCode::NOT_FOUND);
    }
    let item = state.db.get_item(&id).ok_or(StatusCode::NOT_FOUND)?;
    if is_item_expired(&item) {
        state.db.delete_item(&id);
        let _ = fs::remove_file(blob_path(&state.blobs_dir, &id)).await;
        return Err(StatusCode::NOT_FOUND);
    }
    let file_path = blob_path(&state.blobs_dir, &id);
    if !file_path.exists() {
        return Err(StatusCode::NOT_FOUND);
    }

    // Check password protection via HttpOnly unlock cookie (or owner/admin session)
    if item.has_password {
        let is_owner = authenticate(&state, &headers)
            .map(|u| u.id == item.user_id || u.role == "admin")
            .unwrap_or(false);
        if !is_owner && !has_valid_unlock_cookie(&state, &headers, &id) {
            return Ok(render_password_response(&id, &item.title, None));
        }
    }

    state.db.increment_views(&id);

    let base = infer_base_url(&state, &headers);
    let raw_url = format!("{base}/raw/{}.{}", item.id, item.ext);
    let dl_url = format!("{base}/raw/{}.{}?dl=1", item.id, item.ext);
    let page_url = format!("{base}/v/{id}");
    let title_esc = escape_html(&item.title);
    let fname_esc = escape_html(&item.filename);
    let size_str = format_bytes(item.size_bytes as u64);
    let date_str = DateTime::<Utc>::from_timestamp(item.created_unix, 0)
        .map(|d| d.format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_default();

    let og_tags = if item.safe_inline && item.kind == "video" {
        format!(
            r#"<meta property="og:type" content="video.other" />
<meta property="og:video" content="{raw_url}" />
<meta property="og:video:secure_url" content="{raw_url}" />
<meta property="og:video:type" content="{}" />"#,
            escape_html(&item.mime)
        )
    } else if item.safe_inline && item.kind == "image" {
        format!(
            r#"<meta property="og:type" content="website" />
<meta property="og:image" content="{raw_url}" />
<meta name="twitter:card" content="summary_large_image" />"#
        )
    } else {
        r#"<meta property="og:type" content="website" />"#.to_string()
    };

    let preview_html = match item.kind.as_str() {
        "video" if item.safe_inline => format!(
            r#"<video controls autoplay playsinline preload="metadata" src="{raw_url}"></video>"#
        ),
        "image" if item.safe_inline => format!(
            r#"<div class="img-box"><img src="{raw_url}" alt="{title_esc}" /></div>"#
        ),
        "audio" if item.safe_inline => format!(
            r#"<div class="pad"><audio controls style="width:100%" src="{raw_url}"></audio></div>"#
        ),
        "text" => {
            let mut f = File::open(&file_path).await.ok();
            let mut buf = vec![0u8; (item.size_bytes as usize).min(256 * 1024)];
            if let Some(ref mut file) = f {
                let n = file.read(&mut buf).await.unwrap_or(0);
                buf.truncate(n);
            }
            let txt = String::from_utf8_lossy(&buf);
            format!(r#"<pre class="code-box">{}</pre>"#, escape_html(&txt))
        }
        _ => format!(
            r#"<div class="file-box">
                <div class="file-icon">FILE</div>
                <div class="file-name">{fname_esc}</div>
                <div class="meta">{size_str}</div>
                <a class="btn btn-primary" style="margin-top:14px;display:inline-block" href="{dl_url}">安全下载文件</a>
               </div>"#
        ),
    };

    if item.burn_after_read && item.kind == "text" {
        state.db.delete_item(&id);
        let _ = fs::remove_file(&file_path).await;
    }

    let burn_badge = if item.burn_after_read {
        r#"<span class="badge-warn">阅后即焚</span>"#
    } else {
        ""
    };
    let fav_badge = if item.is_favorite {
        r#"<span class="badge-fav">★ 永久保留</span>"#
    } else {
        ""
    };
    let code_btn_html = if !item.share_code.is_empty() {
        let code_esc = escape_html(&item.share_code);
        format!(
            r#"<button class="btn" style="font-family:Consolas,monospace;letter-spacing:1px" onclick="navigator.clipboard.writeText('{code_esc}');this.textContent='已复制 {code_esc}'">分享码 {code_esc}</button>"#
        )
    } else {
        String::new()
    };

    let html = format!(
        r#"<!DOCTYPE html>
<html lang="zh-CN"><head>
<meta charset="utf-8"/><meta name="viewport" content="width=device-width,initial-scale=1"/>
<title>{title_esc} · Vigil Share</title>
<meta property="og:title" content="{title_esc}"/><meta property="og:url" content="{page_url}"/>
{og_tags}
<style>
  :root {{ color-scheme: light dark; }}
  * {{ box-sizing: border-box; }}
  body {{ margin:0; font-family:"Segoe UI",-apple-system,sans-serif; background:#f3f3f3; color:#1b1c22; min-height:100vh; display:flex; flex-direction:column; align-items:center; padding:24px 16px; }}
  .wrap {{ width:100%; max-width:1040px; }}
  .card {{ background:#fff; border:1px solid #e2e4e9; border-radius:10px; overflow:hidden; box-shadow:0 2px 12px rgba(0,0,0,.05); }}
  video {{ width:100%; max-height:76vh; display:block; background:#090b10; }}
  .img-box {{ background:#0b0d12; display:flex; justify-content:center; padding:12px; }}
  .img-box img {{ max-width:100%; max-height:76vh; border-radius:6px; }}
  .code-box {{ margin:0; padding:18px; max-height:72vh; overflow:auto; font-family:Consolas,monospace; font-size:13px; background:#f8fafc; white-space:pre-wrap; word-break:break-word; }}
  .file-box {{ padding:48px 24px; text-align:center; }}
  .file-icon {{ display:inline-block; padding:8px 16px; border-radius:8px; background:#e5e7eb; font-weight:700; margin-bottom:10px; }}
  .file-name {{ font-size:16px; font-weight:600; margin-bottom:4px; word-break:break-all; }}
  .pad {{ padding:28px; }}
  .bar {{ display:flex; flex-wrap:wrap; align-items:center; justify-content:space-between; gap:12px; padding:14px 18px; border-top:1px solid #e5e7eb; }}
  .title {{ font-size:15px; font-weight:600; }}
  .meta {{ font-size:12px; color:#6b7280; margin-top:3px; }}
  .badge-warn {{ display:inline-block; margin-left:6px; padding:2px 6px; border-radius:4px; background:#fee2e2; color:#b91c1c; font-size:11px; }}
  .badge-fav {{ display:inline-block; margin-left:6px; padding:2px 6px; border-radius:4px; background:#fef3c7; color:#b45309; font-size:11px; }}
  .btns {{ display:flex; gap:8px; }}
  .btn {{ padding:7px 14px; border-radius:6px; border:1px solid #d1d5db; background:#fff; color:#1b1c22; font-size:13px; text-decoration:none; cursor:pointer; font-weight:500; }}
  .btn-primary {{ background:#0067c0; color:#fff; border-color:#0067c0; }}
  @media (prefers-color-scheme: dark) {{
    body {{ background:#181a1f; color:#f1f5f9; }}
    .card {{ background:#22252c; border-color:#323640; }}
    .bar {{ border-color:#323640; }}
    .code-box {{ background:#14161b; color:#e2e8f0; }}
    .btn {{ background:#2a2e38; border-color:#3c4250; color:#f1f5f9; }}
    .btn-primary {{ background:#4cc2ff; color:#0b0d12; border-color:#4cc2ff; }}
  }}
</style></head><body>
<div class="wrap"><div class="card">
  {preview_html}
  <div class="bar">
    <div>
      <div class="title">{title_esc}{fav_badge}{burn_badge}</div>
      <div class="meta">{size_str} · {date_str} · {} 次查看</div>
    </div>
    <div class="btns">
      {code_btn_html}
      <button class="btn" onclick="navigator.clipboard.writeText(location.href);this.textContent='已复制链接'">复制链接</button>
      <a class="btn btn-primary" href="{dl_url}">下载 ({size_str})</a>
    </div>
  </div>
</div></div>
</body></html>"#,
        item.views + 1
    );

    let mut resp = Response::new(Body::from(html));
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    attach_security_headers(h, false);
    Ok(resp)
}

async fn resolve_code_redirect(
    State(state): State<Arc<AppState>>,
    AxumPath(raw_code): AxumPath<String>,
) -> Response {
    let Some(code) = normalize_share_code(&raw_code) else {
        return (StatusCode::BAD_REQUEST, "分享码格式不正确（应为纯字母）").into_response();
    };
    let Some(item) = state.db.get_item_by_code(&code) else {
        return (StatusCode::NOT_FOUND, "分享码不存在或已过期").into_response();
    };
    if let Some(exp) = item.expires_unix {
        if !item.is_favorite && exp > 0 && exp <= now_unix() {
            return (StatusCode::GONE, "分享已过期").into_response();
        }
    }
    let loc = format!("/v/{}", item.id);
    let mut resp = Response::new(Body::empty());
    *resp.status_mut() = StatusCode::FOUND;
    if let Ok(val) = HeaderValue::from_str(&loc) {
        resp.headers_mut().insert(header::LOCATION, val);
    }
    attach_security_headers(resp.headers_mut(), false);
    resp
}

async fn api_resolve_code(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(raw_code): AxumPath<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let Some(code) = normalize_share_code(&raw_code) else {
        return Err((StatusCode::BAD_REQUEST, "请输入纯字母分享码".into()));
    };
    let Some(item) = state.db.get_item_by_code(&code) else {
        return Err((StatusCode::NOT_FOUND, "分享码不存在或已过期".into()));
    };
    if let Some(exp) = item.expires_unix {
        if !item.is_favorite && exp > 0 && exp <= now_unix() {
            return Err((StatusCode::GONE, "分享已过期".into()));
        }
    }
    let base = infer_base_url(&state, &headers);
    Ok(Json(serde_json::json!({
        "ok": true,
        "id": item.id,
        "code": item.share_code,
        "title": item.title,
        "kind": item.kind,
        "url": format!("{base}/v/{}", item.id),
        "path": format!("/v/{}", item.id)
    })))
}

fn render_password_response(id: &str, title: &str, err: Option<&str>) -> Response {
    let title_esc = escape_html(title);
    let err_html = err
        .map(|e| format!(r#"<div style="color:#dc2626;font-size:12px;margin-bottom:10px">{}</div>"#, escape_html(e)))
        .unwrap_or_default();
    let html = format!(
        r#"<!DOCTYPE html><html lang="zh-CN"><head><meta charset="utf-8"/><meta name="viewport" content="width=device-width,initial-scale=1"/>
<title>{title_esc} · 需要访问密码</title>
<style>body{{margin:0;min-height:100vh;display:grid;place-items:center;font-family:"Segoe UI",sans-serif;background:#f3f3f3;color:#1b1c22}}
.box{{background:#fff;border:1px solid #e2e4e9;border-radius:10px;padding:24px;width:330px;box-shadow:0 4px 16px rgba(0,0,0,.06)}}
input{{width:100%;padding:9px 11px;border:1px solid #d1d5db;border-radius:6px;margin:10px 0;box-sizing:border-box}}
button{{width:100%;padding:9px;border:0;border-radius:6px;background:#0067c0;color:#fff;cursor:pointer;font-weight:600}}</style></head>
<body><form class="box" method="POST" action="/v/{id}/unlock">
<h3 style="margin:0 0 6px">{title_esc}</h3>
<div style="font-size:12px;color:#6b7280;margin-bottom:10px">该分享受密码保护，请输入密码解锁</div>
{err_html}
<input type="password" name="pw" placeholder="输入访问密码" autofocus required/>
<button type="submit">解锁查看</button></form></body></html>"#
    );
    let mut resp = Response::new(Body::from(html));
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    attach_security_headers(h, false);
    resp
}

async fn stream_raw_item(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(file_name): AxumPath<String>,
    Query(q): Query<ViewQuery>,
) -> Result<Response, StatusCode> {
    let id = file_name.split('.').next().unwrap_or(&file_name);
    if !is_valid_id(id) {
        return Err(StatusCode::NOT_FOUND);
    }
    let item = state.db.get_item(id).ok_or(StatusCode::NOT_FOUND)?;
    if is_item_expired(&item) {
        state.db.delete_item(id);
        let _ = fs::remove_file(blob_path(&state.blobs_dir, id)).await;
        return Err(StatusCode::NOT_FOUND);
    }

    if item.has_password {
        let is_owner = authenticate(&state, &headers)
            .map(|u| u.id == item.user_id || u.role == "admin")
            .unwrap_or(false);
        if !is_owner && !has_valid_unlock_cookie(&state, &headers, id) {
            return Err(StatusCode::FORBIDDEN);
        }
    }

    let path = blob_path(&state.blobs_dir, id);
    let mut file = File::open(&path).await.map_err(|_| StatusCode::NOT_FOUND)?;
    let total_len = file
        .metadata()
        .await
        .map_err(|_| StatusCode::NOT_FOUND)?
        .len();

    let force_dl = q.dl.as_deref() == Some("1") || !item.safe_inline;
    let content_type = if force_dl && !item.safe_inline {
        HeaderValue::from_static("application/octet-stream")
    } else {
        HeaderValue::from_str(&item.mime)
            .unwrap_or(HeaderValue::from_static("application/octet-stream"))
    };
    let disposition = if force_dl {
        format!(
            "attachment; filename*=UTF-8''{}",
            percent_encode(&item.filename)
        )
    } else {
        format!("inline; filename*=UTF-8''{}", percent_encode(&item.filename))
    };

    // Burn-after-read: delete metadata & schedule cleanup after full download completes
    let burn_on_eof = item.burn_after_read;

    if let Some(range_val) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) {
        if let Some((start, end)) = parse_byte_range(range_val, total_len) {
            let chunk_len = end - start + 1;
            file.seek(std::io::SeekFrom::Start(start))
                .await
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
            let stream = ReaderStream::new(file.take(chunk_len));
            let mut resp = Response::new(Body::from_stream(stream));
            *resp.status_mut() = StatusCode::PARTIAL_CONTENT;
            let h = resp.headers_mut();
            h.insert(header::CONTENT_TYPE, content_type);
            h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
            h.insert(
                header::CONTENT_LENGTH,
                HeaderValue::from_str(&chunk_len.to_string()).unwrap(),
            );
            h.insert(
                header::CONTENT_RANGE,
                HeaderValue::from_str(&format!("bytes {start}-{end}/{total_len}")).unwrap(),
            );
            h.insert(
                header::CONTENT_DISPOSITION,
                HeaderValue::from_str(&disposition).unwrap(),
            );
            attach_security_headers(h, true);
            return Ok(resp);
        }
    }

    let state_burn = state.clone();
    let id_burn = id.to_string();
    let base_stream = ReaderStream::new(file);
    let body = if burn_on_eof {
        // Delete immediately once the stream finishes transferring to the client
        let wrapped = async_stream_burn(base_stream, state_burn, id_burn);
        Body::from_stream(wrapped)
    } else {
        Body::from_stream(base_stream)
    };

    let mut resp = Response::new(body);
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, content_type);
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    h.insert(
        header::CONTENT_LENGTH,
        HeaderValue::from_str(&total_len.to_string()).unwrap(),
    );
    h.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&disposition).unwrap(),
    );
    attach_security_headers(h, true);
    Ok(resp)
}

/// Stream wrapper that deletes a burn-after-read file as soon as the transfer stream ends or drops.
struct BurnStream<S> {
    inner: S,
    state: Arc<AppState>,
    item_id: String,
    burned: bool,
}

impl<S: futures_util::Stream + Unpin> futures_util::Stream for BurnStream<S> {
    type Item = S::Item;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        let res = std::pin::Pin::new(&mut self.inner).poll_next(cx);
        if matches!(res, std::task::Poll::Ready(None)) {
            self.trigger_burn();
        }
        res
    }
}

impl<S> BurnStream<S> {
    fn trigger_burn(&mut self) {
        if !self.burned {
            self.burned = true;
            let st = self.state.clone();
            let id = self.item_id.clone();
            st.db.delete_item(&id);
            tokio::spawn(async move {
                // Brief yield so the file handle drops first on Windows hosts too
                tokio::time::sleep(Duration::from_millis(250)).await;
                let _ = fs::remove_file(blob_path(&st.blobs_dir, &id)).await;
            });
        }
    }
}

impl<S> Drop for BurnStream<S> {
    fn drop(&mut self) {
        self.trigger_burn();
    }
}

fn async_stream_burn<S>(inner: S, state: Arc<AppState>, item_id: String) -> BurnStream<S> {
    BurnStream {
        inner,
        state,
        item_id,
        burned: false,
    }
}

fn parse_byte_range(header_val: &str, total_len: u64) -> Option<(u64, u64)> {
    if total_len == 0 {
        return None;
    }
    let spec = header_val.strip_prefix("bytes=")?.split(',').next()?.trim();
    let (start_s, end_s) = spec.split_once('-')?;
    if start_s.is_empty() {
        let suffix: u64 = end_s.parse().ok()?;
        let start = total_len.saturating_sub(suffix);
        return Some((start, total_len - 1));
    }
    let start: u64 = start_s.parse().ok()?;
    if start >= total_len {
        return None;
    }
    let end = if end_s.is_empty() {
        total_len - 1
    } else {
        end_s.parse::<u64>().ok()?.min(total_len - 1)
    };
    if start <= end {
        Some((start, end))
    } else {
        None
    }
}

fn format_bytes(bytes: u64) -> String {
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
