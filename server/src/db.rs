use std::path::Path;
use std::sync::Mutex;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::security::{
    generate_share_code, hash_password, now_unix, random_hex, sha256_hex, verify_password,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct User {
    pub id: i64,
    pub username: String,
    pub role: String, // "admin" | "user"
    pub quota_bytes: i64,
    pub disabled: bool,
    pub created_unix: i64,
    #[serde(default)]
    pub used_bytes: i64,
    #[serde(default)]
    pub item_count: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApiTokenInfo {
    pub id: i64,
    pub name: String,
    pub prefix: String,
    pub created_unix: i64,
    pub last_used_unix: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Folder {
    pub id: i64,
    pub user_id: i64,
    pub owner_name: String,
    pub parent_id: Option<i64>,
    pub name: String,
    pub created_unix: i64,
    #[serde(default)]
    pub item_count: i64,
    #[serde(default)]
    pub total_bytes: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShareItem {
    pub id: String,
    #[serde(default)]
    pub share_code: String,
    pub user_id: i64,
    pub owner_name: String,
    #[serde(default)]
    pub folder_id: Option<i64>,
    pub title: String,
    pub filename: String,
    pub ext: String,
    pub mime: String,
    pub kind: String,
    pub safe_inline: bool,
    pub size_bytes: i64,
    pub created_unix: i64,
    pub expires_unix: Option<i64>,
    pub has_password: bool,
    #[serde(skip_serializing)]
    pub password_hash: Option<String>,
    pub burn_after_read: bool,
    pub is_favorite: bool,
    pub views: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct AuditEntry {
    pub id: i64,
    pub created_unix: i64,
    pub ip: String,
    pub username: String,
    pub action: String,
    pub detail: String,
}

pub struct Database {
    conn: Mutex<Connection>,
}

impl Database {
    pub fn open(db_path: &Path) -> Result<Self, String> {
        let conn = Connection::open(db_path).map_err(|e| format!("打开 SQLite 失败: {e}"))?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;

             CREATE TABLE IF NOT EXISTS users (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 username TEXT NOT NULL UNIQUE COLLATE NOCASE,
                 password_hash TEXT NOT NULL,
                 role TEXT NOT NULL DEFAULT 'user',
                 quota_bytes INTEGER NOT NULL DEFAULT 10737418240,
                 disabled INTEGER NOT NULL DEFAULT 0,
                 created_unix INTEGER NOT NULL
             );

             CREATE TABLE IF NOT EXISTS sessions (
                 token_hash TEXT PRIMARY KEY,
                 user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                 expires_unix INTEGER NOT NULL,
                 created_unix INTEGER NOT NULL,
                 ip TEXT NOT NULL DEFAULT ''
             );

             CREATE TABLE IF NOT EXISTS api_tokens (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                 name TEXT NOT NULL,
                 token_hash TEXT NOT NULL UNIQUE,
                 prefix TEXT NOT NULL,
                 created_unix INTEGER NOT NULL,
                 last_used_unix INTEGER NOT NULL DEFAULT 0
             );

             CREATE TABLE IF NOT EXISTS items (
                 id TEXT PRIMARY KEY,
                 user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                 title TEXT NOT NULL,
                 filename TEXT NOT NULL,
                 ext TEXT NOT NULL,
                 mime TEXT NOT NULL,
                 kind TEXT NOT NULL,
                 safe_inline INTEGER NOT NULL DEFAULT 0,
                 size_bytes INTEGER NOT NULL,
                 created_unix INTEGER NOT NULL,
                 expires_unix INTEGER,
                 password_hash TEXT,
                 burn_after_read INTEGER NOT NULL DEFAULT 0,
                 is_favorite INTEGER NOT NULL DEFAULT 0,
                 views INTEGER NOT NULL DEFAULT 0
             );
             CREATE INDEX IF NOT EXISTS idx_items_user_created ON items(user_id, created_unix DESC);

             CREATE TABLE IF NOT EXISTS audit_logs (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 created_unix INTEGER NOT NULL,
                 ip TEXT NOT NULL,
                 username TEXT NOT NULL,
                 action TEXT NOT NULL,
                 detail TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_audit_created ON audit_logs(created_unix DESC);",
        )
        .map_err(|e| format!("初始化数据库表失败: {e}"))?;

        // Hot-migrate existing databases to include nullable `share_code` (opt-in per item).
        let _ = conn.execute("ALTER TABLE items ADD COLUMN share_code TEXT", []);
        let _ = conn.execute(
            "CREATE UNIQUE INDEX IF NOT EXISTS idx_items_share_code ON items(share_code)",
            [],
        );

        // Hot-migrate folders table & nullable `items.folder_id` for Synology-style file management.
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS folders (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                 parent_id INTEGER REFERENCES folders(id) ON DELETE SET NULL,
                 name TEXT NOT NULL,
                 created_unix INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_folders_user_parent ON folders(user_id, parent_id);",
        )
        .map_err(|e| format!("初始化文件夹表失败: {e}"))?;
        let _ = conn.execute("ALTER TABLE items ADD COLUMN folder_id INTEGER", []);
        let _ = conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_items_folder ON items(user_id, folder_id, created_unix DESC)",
            [],
        );

        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Ensure at least one admin user exists on first boot, and optionally register legacy `CLIPLITE_TOKEN`.
    pub fn bootstrap_admin(
        &self,
        admin_user: &str,
        admin_pass: Option<&str>,
        legacy_token: Option<&str>,
        default_quota_bytes: i64,
    ) -> Result<Option<String>, String> {
        let conn = self.conn.lock().map_err(|_| "db lock poisoned".to_string())?;
        let admin_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM users WHERE role = 'admin'",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);

        let mut generated_pass = None;
        let admin_id: i64 = if admin_count == 0 {
            let pass = match admin_pass.map(str::trim).filter(|s| !s.is_empty()) {
                Some(p) => p.to_string(),
                None => {
                    let gen_pass = format!("Vigil-{}", random_hex(8));
                    generated_pass = Some(gen_pass.clone());
                    gen_pass
                }
            };
            let hash = hash_password(&pass)?;
            conn.execute(
                "INSERT INTO users(username, password_hash, role, quota_bytes, disabled, created_unix)
                 VALUES (?1, ?2, 'admin', ?3, 0, ?4)",
                params![admin_user.trim(), hash, default_quota_bytes, now_unix()],
            )
            .map_err(|e| format!("创建默认管理员失败: {e}"))?;
            conn.last_insert_rowid()
        } else {
            conn.query_row(
                "SELECT id FROM users WHERE role = 'admin' ORDER BY id ASC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap_or(1)
        };

        // Sync optional legacy env CLIPLITE_TOKEN as an admin API token for zero-friction migration
        if let Some(tok) = legacy_token.map(str::trim).filter(|s| s.len() >= 6) {
            let thash = sha256_hex(tok);
            let exists: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM api_tokens WHERE token_hash = ?1",
                    params![thash],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if exists == 0 {
                let prefix: String = tok.chars().take(6).collect();
                let _ = conn.execute(
                    "INSERT INTO api_tokens(user_id, name, token_hash, prefix, created_unix, last_used_unix)
                     VALUES (?1, '环境变量默认令牌', ?2, ?3, ?4, 0)",
                    params![admin_id, thash, format!("{prefix}…"), now_unix()],
                );
            }
        }

        Ok(generated_pass)
    }

    pub fn log_audit(&self, ip: &str, username: &str, action: &str, detail: &str) {
        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute(
                "INSERT INTO audit_logs(created_unix, ip, username, action, detail)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![now_unix(), ip, username, action, detail],
            );
            // Keep latest 500 audit records
            let _ = conn.execute(
                "DELETE FROM audit_logs WHERE id NOT IN (SELECT id FROM audit_logs ORDER BY id DESC LIMIT 500)",
                [],
            );
        }
    }

    pub fn list_audit_logs(&self, limit: i64) -> Vec<AuditEntry> {
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT id, created_unix, ip, username, action, detail
             FROM audit_logs ORDER BY id DESC LIMIT ?1",
        ) else {
            return Vec::new();
        };
        stmt.query_map(params![limit], |r| {
            Ok(AuditEntry {
                id: r.get(0)?,
                created_unix: r.get(1)?,
                ip: r.get(2)?,
                username: r.get(3)?,
                action: r.get(4)?,
                detail: r.get(5)?,
            })
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
    }

    pub fn authenticate_user(&self, username: &str, password: &str) -> Option<User> {
        let conn = self.conn.lock().ok()?;
        let row: Option<(i64, String, String, String, i64, i64, i64)> = conn
            .query_row(
                "SELECT id, username, password_hash, role, quota_bytes, disabled, created_unix
                 FROM users WHERE username = ?1",
                params![username.trim()],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                    ))
                },
            )
            .optional()
            .ok()?;

        let (id, uname, phash, role, quota, disabled, created) = row?;
        if disabled != 0 {
            return None;
        }
        if !verify_password(password, &phash) {
            return None;
        }
        let (used, cnt) = Self::user_usage_locked(&conn, id);
        Some(User {
            id,
            username: uname,
            role,
            quota_bytes: quota,
            disabled: false,
            created_unix: created,
            used_bytes: used,
            item_count: cnt,
        })
    }

    fn user_usage_locked(conn: &Connection, user_id: i64) -> (i64, i64) {
        conn.query_row(
            "SELECT COALESCE(SUM(size_bytes), 0), COUNT(*) FROM items WHERE user_id = ?1",
            params![user_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap_or((0, 0))
    }

    pub fn create_session(&self, user_id: i64, ip: &str, ttl_secs: i64) -> Result<String, String> {
        let raw_token = random_hex(32); // 256-bit cryptographically random session id
        let hash = sha256_hex(&raw_token);
        let now = now_unix();
        let conn = self.conn.lock().map_err(|_| "db lock".to_string())?;
        conn.execute(
            "INSERT INTO sessions(token_hash, user_id, expires_unix, created_unix, ip)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![hash, user_id, now + ttl_secs, now, ip],
        )
        .map_err(|e| format!("创建会话失败: {e}"))?;
        let _ = conn.execute("DELETE FROM sessions WHERE expires_unix < ?1", params![now]);
        Ok(raw_token)
    }

    pub fn delete_session(&self, raw_token: &str) {
        let hash = sha256_hex(raw_token);
        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute("DELETE FROM sessions WHERE token_hash = ?1", params![hash]);
        }
    }

    pub fn get_user_by_session(&self, raw_token: &str) -> Option<User> {
        let hash = sha256_hex(raw_token);
        let now = now_unix();
        let conn = self.conn.lock().ok()?;
        let row: Option<(i64, String, String, i64, i64, i64)> = conn
            .query_row(
                "SELECT u.id, u.username, u.role, u.quota_bytes, u.disabled, u.created_unix
                 FROM sessions s JOIN users u ON s.user_id = u.id
                 WHERE s.token_hash = ?1 AND s.expires_unix > ?2",
                params![hash, now],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )
            .optional()
            .ok()?;
        let (id, username, role, quota_bytes, disabled, created_unix) = row?;
        if disabled != 0 {
            return None;
        }
        let (used, cnt) = Self::user_usage_locked(&conn, id);
        Some(User {
            id,
            username,
            role,
            quota_bytes,
            disabled: false,
            created_unix,
            used_bytes: used,
            item_count: cnt,
        })
    }

    pub fn get_user_by_api_token(&self, raw_token: &str) -> Option<User> {
        let hash = sha256_hex(raw_token.trim());
        let conn = self.conn.lock().ok()?;
        let row: Option<(i64, i64, String, String, i64, i64, i64)> = conn
            .query_row(
                "SELECT t.id, u.id, u.username, u.role, u.quota_bytes, u.disabled, u.created_unix
                 FROM api_tokens t JOIN users u ON t.user_id = u.id
                 WHERE t.token_hash = ?1",
                params![hash],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                    ))
                },
            )
            .optional()
            .ok()?;
        let (tid, id, username, role, quota_bytes, disabled, created_unix) = row?;
        if disabled != 0 {
            return None;
        }
        let _ = conn.execute(
            "UPDATE api_tokens SET last_used_unix = ?1 WHERE id = ?2",
            params![now_unix(), tid],
        );
        let (used, cnt) = Self::user_usage_locked(&conn, id);
        Some(User {
            id,
            username,
            role,
            quota_bytes,
            disabled: false,
            created_unix,
            used_bytes: used,
            item_count: cnt,
        })
    }

    pub fn create_api_token(&self, user_id: i64, name: &str) -> Result<(ApiTokenInfo, String), String> {
        let clean_name = name.trim();
        let label = if clean_name.is_empty() {
            "Vigil 桌面端令牌"
        } else {
            clean_name
        };
        let raw_token = format!("vs_{}", random_hex(24));
        let hash = sha256_hex(&raw_token);
        let prefix = format!("{}…", &raw_token[..10]);
        let now = now_unix();
        let conn = self.conn.lock().map_err(|_| "db lock".to_string())?;
        conn.execute(
            "INSERT INTO api_tokens(user_id, name, token_hash, prefix, created_unix, last_used_unix)
             VALUES (?1, ?2, ?3, ?4, ?5, 0)",
            params![user_id, label, hash, prefix, now],
        )
        .map_err(|e| format!("创建 API Token 失败: {e}"))?;
        let id = conn.last_insert_rowid();
        Ok((
            ApiTokenInfo {
                id,
                name: label.to_string(),
                prefix,
                created_unix: now,
                last_used_unix: 0,
            },
            raw_token,
        ))
    }

    pub fn list_api_tokens(&self, user_id: i64) -> Vec<ApiTokenInfo> {
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT id, name, prefix, created_unix, last_used_unix
             FROM api_tokens WHERE user_id = ?1 ORDER BY id DESC",
        ) else {
            return Vec::new();
        };
        stmt.query_map(params![user_id], |r| {
            Ok(ApiTokenInfo {
                id: r.get(0)?,
                name: r.get(1)?,
                prefix: r.get(2)?,
                created_unix: r.get(3)?,
                last_used_unix: r.get(4)?,
            })
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
    }

    pub fn revoke_api_token(&self, user_id: i64, token_id: i64) -> bool {
        let Ok(conn) = self.conn.lock() else {
            return false;
        };
        conn.execute(
            "DELETE FROM api_tokens WHERE id = ?1 AND user_id = ?2",
            params![token_id, user_id],
        )
        .map(|n| n > 0)
        .unwrap_or(false)
    }

    pub fn change_password(&self, user_id: i64, new_password: &str) -> Result<(), String> {
        if new_password.len() < 8 {
            return Err("密码长度至少需要 8 位".into());
        }
        let hash = hash_password(new_password)?;
        let conn = self.conn.lock().map_err(|_| "db lock".to_string())?;
        conn.execute(
            "UPDATE users SET password_hash = ?1 WHERE id = ?2",
            params![hash, user_id],
        )
        .map_err(|e| format!("更新密码失败: {e}"))?;
        // Invalidate all existing sessions on password change
        let _ = conn.execute("DELETE FROM sessions WHERE user_id = ?1", params![user_id]);
        Ok(())
    }

    pub fn create_user(
        &self,
        username: &str,
        password: &str,
        role: &str,
        quota_bytes: i64,
    ) -> Result<User, String> {
        let uname = username.trim();
        if uname.len() < 2
            || uname.len() > 32
            || !uname
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        {
            return Err("用户名需为 2~32 位字母、数字、下划线或连字符".into());
        }
        if password.len() < 8 {
            return Err("密码至少需要 8 位".into());
        }
        let clean_role = if role == "admin" { "admin" } else { "user" };
        let hash = hash_password(password)?;
        let now = now_unix();
        let conn = self.conn.lock().map_err(|_| "db lock".to_string())?;
        conn.execute(
            "INSERT INTO users(username, password_hash, role, quota_bytes, disabled, created_unix)
             VALUES (?1, ?2, ?3, ?4, 0, ?5)",
            params![uname, hash, clean_role, quota_bytes.max(100 * 1024 * 1024), now],
        )
        .map_err(|e| format!("创建用户失败（用户名可能已存在）: {e}"))?;
        let id = conn.last_insert_rowid();
        Ok(User {
            id,
            username: uname.to_string(),
            role: clean_role.to_string(),
            quota_bytes,
            disabled: false,
            created_unix: now,
            used_bytes: 0,
            item_count: 0,
        })
    }

    pub fn list_users(&self) -> Vec<User> {
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT u.id, u.username, u.role, u.quota_bytes, u.disabled, u.created_unix,
                    COALESCE((SELECT SUM(size_bytes) FROM items i WHERE i.user_id = u.id), 0),
                    COALESCE((SELECT COUNT(*) FROM items i WHERE i.user_id = u.id), 0)
             FROM users u ORDER BY u.id ASC",
        ) else {
            return Vec::new();
        };
        stmt.query_map([], |r| {
            Ok(User {
                id: r.get(0)?,
                username: r.get(1)?,
                role: r.get(2)?,
                quota_bytes: r.get(3)?,
                disabled: r.get::<_, i64>(4)? != 0,
                created_unix: r.get(5)?,
                used_bytes: r.get(6)?,
                item_count: r.get(7)?,
            })
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
    }

    pub fn update_user(
        &self,
        user_id: i64,
        quota_bytes: Option<i64>,
        disabled: Option<bool>,
        new_password: Option<&str>,
    ) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|_| "db lock".to_string())?;
        if let Some(q) = quota_bytes {
            conn.execute(
                "UPDATE users SET quota_bytes = ?1 WHERE id = ?2",
                params![q.max(100 * 1024 * 1024), user_id],
            )
            .map_err(|e| e.to_string())?;
        }
        if let Some(dis) = disabled {
            conn.execute(
                "UPDATE users SET disabled = ?1 WHERE id = ?2",
                params![if dis { 1 } else { 0 }, user_id],
            )
            .map_err(|e| e.to_string())?;
            if dis {
                let _ = conn.execute("DELETE FROM sessions WHERE user_id = ?1", params![user_id]);
            }
        }
        if let Some(pw) = new_password.map(str::trim).filter(|s| !s.is_empty()) {
            if pw.len() < 8 {
                return Err("重置密码至少需要 8 位".into());
            }
            let hash = hash_password(pw)?;
            conn.execute(
                "UPDATE users SET password_hash = ?1 WHERE id = ?2",
                params![hash, user_id],
            )
            .map_err(|e| e.to_string())?;
            let _ = conn.execute("DELETE FROM sessions WHERE user_id = ?1", params![user_id]);
        }
        Ok(())
    }

    /// Delete a user and return all their blob IDs so the caller can remove files from disk.
    pub fn delete_user(&self, user_id: i64) -> Result<Vec<String>, String> {
        let conn = self.conn.lock().map_err(|_| "db lock".to_string())?;
        let mut stmt = conn
            .prepare("SELECT id FROM items WHERE user_id = ?1")
            .map_err(|e| e.to_string())?;
        let ids: Vec<String> = stmt
            .query_map(params![user_id], |r| r.get(0))
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default();
        drop(stmt);
        conn.execute("DELETE FROM users WHERE id = ?1", params![user_id])
            .map_err(|e| format!("删除用户失败: {e}"))?;
        Ok(ids)
    }

    pub fn enable_share_code(&self, id: &str, user_id: i64, is_admin: bool) -> Option<String> {
        let conn = self.conn.lock().ok()?;
        let (owner_id, existing): (i64, Option<String>) = conn
            .query_row(
                "SELECT user_id, share_code FROM items WHERE id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()??;
        if !is_admin && owner_id != user_id {
            return None;
        }
        if let Some(code) = existing.filter(|c| !c.is_empty()) {
            return Some(code);
        }
        for _ in 0..32 {
            let code = generate_share_code();
            if conn
                .execute(
                    "UPDATE items SET share_code = ?1 WHERE id = ?2",
                    params![code, id],
                )
                .is_ok()
            {
                return Some(code);
            }
        }
        None
    }

    pub fn revoke_share_code(&self, id: &str, user_id: i64, is_admin: bool) -> bool {
        let Ok(conn) = self.conn.lock() else {
            return false;
        };
        let owner_id: Option<i64> = conn
            .query_row(
                "SELECT user_id FROM items WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        let Some(owner_id) = owner_id else {
            return false;
        };
        if !is_admin && owner_id != user_id {
            return false;
        }
        conn.execute(
            "UPDATE items SET share_code = NULL WHERE id = ?1",
            params![id],
        )
        .is_ok()
    }

    pub fn insert_item(&self, item: &ShareItem) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|_| "db lock".to_string())?;
        let code_opt: Option<&str> = if item.share_code.is_empty() {
            None
        } else {
            Some(item.share_code.as_str())
        };
        conn.execute(
            "INSERT INTO items(id, share_code, user_id, folder_id, title, filename, ext, mime, kind, safe_inline,
                               size_bytes, created_unix, expires_unix, password_hash,
                               burn_after_read, is_favorite, views)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
            params![
                item.id,
                code_opt,
                item.user_id,
                item.folder_id,
                item.title,
                item.filename,
                item.ext,
                item.mime,
                item.kind,
                if item.safe_inline { 1 } else { 0 },
                item.size_bytes,
                item.created_unix,
                item.expires_unix,
                item.password_hash,
                if item.burn_after_read { 1 } else { 0 },
                if item.is_favorite { 1 } else { 0 },
                item.views,
            ],
        )
        .map_err(|e| format!("写入文件记录失败: {e}"))?;
        Ok(())
    }

    pub fn get_item(&self, id: &str) -> Option<ShareItem> {
        let conn = self.conn.lock().ok()?;
        conn.query_row(
            "SELECT i.id, COALESCE(i.share_code, ''), i.user_id, COALESCE(u.username, ''), i.folder_id, i.title, i.filename, i.ext, i.mime,
                    i.kind, i.safe_inline, i.size_bytes, i.created_unix, i.expires_unix,
                    i.password_hash, i.burn_after_read, i.is_favorite, i.views
             FROM items i LEFT JOIN users u ON i.user_id = u.id
             WHERE i.id = ?1",
            params![id],
            Self::map_item_row,
        )
        .optional()
        .ok()?
    }

    pub fn get_item_by_code(&self, code: &str) -> Option<ShareItem> {
        let conn = self.conn.lock().ok()?;
        conn.query_row(
            "SELECT i.id, COALESCE(i.share_code, ''), i.user_id, COALESCE(u.username, ''), i.folder_id, i.title, i.filename, i.ext, i.mime,
                    i.kind, i.safe_inline, i.size_bytes, i.created_unix, i.expires_unix,
                    i.password_hash, i.burn_after_read, i.is_favorite, i.views
             FROM items i LEFT JOIN users u ON i.user_id = u.id
             WHERE UPPER(i.share_code) = UPPER(?1)",
            params![code],
            Self::map_item_row,
        )
        .optional()
        .ok()?
    }

    fn map_item_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ShareItem> {
        let pw_hash: Option<String> = r.get(14)?;
        Ok(ShareItem {
            id: r.get(0)?,
            share_code: r.get(1)?,
            user_id: r.get(2)?,
            owner_name: r.get(3)?,
            folder_id: r.get(4)?,
            title: r.get(5)?,
            filename: r.get(6)?,
            ext: r.get(7)?,
            mime: r.get(8)?,
            kind: r.get(9)?,
            safe_inline: r.get::<_, i64>(10)? != 0,
            size_bytes: r.get(11)?,
            created_unix: r.get(12)?,
            expires_unix: r.get(13)?,
            has_password: pw_hash.as_ref().map(|s| !s.is_empty()).unwrap_or(false),
            password_hash: pw_hash,
            burn_after_read: r.get::<_, i64>(15)? != 0,
            is_favorite: r.get::<_, i64>(16)? != 0,
            views: r.get(17)?,
        })
    }

    pub fn list_items_for_user(&self, user_id: i64, all_for_admin: bool) -> Vec<ShareItem> {
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        let sql = if all_for_admin {
            "SELECT i.id, COALESCE(i.share_code, ''), i.user_id, COALESCE(u.username, ''), i.folder_id, i.title, i.filename, i.ext, i.mime,
                    i.kind, i.safe_inline, i.size_bytes, i.created_unix, i.expires_unix,
                    i.password_hash, i.burn_after_read, i.is_favorite, i.views
             FROM items i LEFT JOIN users u ON i.user_id = u.id
             ORDER BY i.created_unix DESC LIMIT 2000"
        } else {
            "SELECT i.id, COALESCE(i.share_code, ''), i.user_id, COALESCE(u.username, ''), i.folder_id, i.title, i.filename, i.ext, i.mime,
                    i.kind, i.safe_inline, i.size_bytes, i.created_unix, i.expires_unix,
                    i.password_hash, i.burn_after_read, i.is_favorite, i.views
             FROM items i LEFT JOIN users u ON i.user_id = u.id
             WHERE i.user_id = ?1 ORDER BY i.created_unix DESC LIMIT 2000"
        };
        let Ok(mut stmt) = conn.prepare(sql) else {
            return Vec::new();
        };
        let mapped = if all_for_admin {
            stmt.query_map([], Self::map_item_row)
        } else {
            stmt.query_map(params![user_id], Self::map_item_row)
        };
        mapped
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    }

    pub fn increment_views(&self, id: &str) {
        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute(
                "UPDATE items SET views = views + 1 WHERE id = ?1",
                params![id],
            );
        }
    }

    pub fn toggle_favorite(&self, id: &str, user_id: i64, is_admin: bool) -> Option<bool> {
        let conn = self.conn.lock().ok()?;
        let row: Option<(i64, i64)> = conn
            .query_row(
                "SELECT user_id, is_favorite FROM items WHERE id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()?;
        let (owner_id, cur_fav) = row?;
        if owner_id != user_id && !is_admin {
            return None;
        }
        let next = if cur_fav == 0 { 1 } else { 0 };
        let _ = conn.execute(
            "UPDATE items SET is_favorite = ?1 WHERE id = ?2",
            params![next, id],
        );
        Some(next != 0)
    }

    pub fn delete_item(&self, id: &str) {
        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute("DELETE FROM items WHERE id = ?1", params![id]);
        }
    }

    pub fn folder_belongs_to(&self, folder_id: i64, user_id: i64, is_admin: bool) -> bool {
        let Ok(conn) = self.conn.lock() else {
            return false;
        };
        let owner: Option<i64> = conn
            .query_row(
                "SELECT user_id FROM folders WHERE id = ?1",
                params![folder_id],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        match owner {
            Some(uid) => is_admin || uid == user_id,
            None => false,
        }
    }

    pub fn list_folders_for_user(&self, user_id: i64, all_for_admin: bool) -> Vec<Folder> {
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        let sql = if all_for_admin {
            "SELECT f.id, f.user_id, COALESCE(u.username, ''), f.parent_id, f.name, f.created_unix,
                    (SELECT COUNT(*) FROM items i WHERE i.folder_id = f.id),
                    (SELECT COALESCE(SUM(i.size_bytes), 0) FROM items i WHERE i.folder_id = f.id)
             FROM folders f LEFT JOIN users u ON f.user_id = u.id
             ORDER BY f.name COLLATE NOCASE ASC"
        } else {
            "SELECT f.id, f.user_id, COALESCE(u.username, ''), f.parent_id, f.name, f.created_unix,
                    (SELECT COUNT(*) FROM items i WHERE i.folder_id = f.id),
                    (SELECT COALESCE(SUM(i.size_bytes), 0) FROM items i WHERE i.folder_id = f.id)
             FROM folders f LEFT JOIN users u ON f.user_id = u.id
             WHERE f.user_id = ?1
             ORDER BY f.name COLLATE NOCASE ASC"
        };
        let Ok(mut stmt) = conn.prepare(sql) else {
            return Vec::new();
        };
        let map_row = |r: &rusqlite::Row<'_>| {
            Ok(Folder {
                id: r.get(0)?,
                user_id: r.get(1)?,
                owner_name: r.get(2)?,
                parent_id: r.get(3)?,
                name: r.get(4)?,
                created_unix: r.get(5)?,
                item_count: r.get(6)?,
                total_bytes: r.get(7)?,
            })
        };
        let mapped = if all_for_admin {
            stmt.query_map([], map_row)
        } else {
            stmt.query_map(params![user_id], map_row)
        };
        mapped
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    }

    pub fn create_folder(
        &self,
        user_id: i64,
        owner_name: &str,
        parent_id: Option<i64>,
        raw_name: &str,
    ) -> Result<Folder, String> {
        let name = raw_name.trim().replace(['/', '\\'], "_");
        if name.is_empty() || name.len() > 80 {
            return Err("文件夹名称需为 1–80 个字符".into());
        }
        let conn = self.conn.lock().map_err(|_| "db lock".to_string())?;
        if let Some(pid) = parent_id {
            let p_owner: Option<i64> = conn
                .query_row("SELECT user_id FROM folders WHERE id = ?1", params![pid], |r| {
                    r.get(0)
                })
                .optional()
                .map_err(|e| e.to_string())?;
            if p_owner != Some(user_id) {
                return Err("父文件夹不存在或无权限".into());
            }
        }
        let now = now_unix();
        conn.execute(
            "INSERT INTO folders(user_id, parent_id, name, created_unix) VALUES (?1, ?2, ?3, ?4)",
            params![user_id, parent_id, name, now],
        )
        .map_err(|e| format!("创建文件夹失败: {e}"))?;
        let id = conn.last_insert_rowid();
        Ok(Folder {
            id,
            user_id,
            owner_name: owner_name.to_string(),
            parent_id,
            name,
            created_unix: now,
            item_count: 0,
            total_bytes: 0,
        })
    }

    pub fn update_folder(
        &self,
        folder_id: i64,
        user_id: i64,
        is_admin: bool,
        new_name: Option<&str>,
        new_parent: Option<Option<i64>>,
    ) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|_| "db lock".to_string())?;
        let owner: Option<i64> = conn
            .query_row(
                "SELECT user_id FROM folders WHERE id = ?1",
                params![folder_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some(owner_id) = owner else {
            return Err("文件夹不存在".into());
        };
        if !is_admin && owner_id != user_id {
            return Err("无权修改该文件夹".into());
        }
        if let Some(raw) = new_name {
            let name = raw.trim().replace(['/', '\\'], "_");
            if name.is_empty() || name.len() > 80 {
                return Err("文件夹名称需为 1–80 个字符".into());
            }
            conn.execute(
                "UPDATE folders SET name = ?1 WHERE id = ?2",
                params![name, folder_id],
            )
            .map_err(|e| e.to_string())?;
        }
        if let Some(pid_opt) = new_parent {
            if let Some(pid) = pid_opt {
                if pid == folder_id {
                    return Err("不能将文件夹移动到自身".into());
                }
                // Cycle check
                let mut cur = Some(pid);
                let mut hops = 0;
                while let Some(cid) = cur {
                    if cid == folder_id {
                        return Err("不能将文件夹移动到其子文件夹内".into());
                    }
                    hops += 1;
                    if hops > 32 {
                        break;
                    }
                    cur = conn
                        .query_row(
                            "SELECT parent_id FROM folders WHERE id = ?1",
                            params![cid],
                            |r| r.get(0),
                        )
                        .optional()
                        .ok()
                        .flatten();
                }
            }
            conn.execute(
                "UPDATE folders SET parent_id = ?1 WHERE id = ?2",
                params![pid_opt, folder_id],
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Safely delete a folder: moves contained items and subfolders to `parent_id` (root if None) so no files are lost.
    pub fn delete_folder(&self, folder_id: i64, user_id: i64, is_admin: bool) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|_| "db lock".to_string())?;
        let row: Option<(i64, Option<i64>)> = conn
            .query_row(
                "SELECT user_id, parent_id FROM folders WHERE id = ?1",
                params![folder_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some((owner_id, parent_id)) = row else {
            return Err("文件夹不存在".into());
        };
        if !is_admin && owner_id != user_id {
            return Err("无权删除该文件夹".into());
        }
        conn.execute(
            "UPDATE items SET folder_id = ?1 WHERE folder_id = ?2",
            params![parent_id, folder_id],
        )
        .map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE folders SET parent_id = ?1 WHERE parent_id = ?2",
            params![parent_id, folder_id],
        )
        .map_err(|e| e.to_string())?;
        conn.execute("DELETE FROM folders WHERE id = ?1", params![folder_id])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn update_item(
        &self,
        id: &str,
        user_id: i64,
        is_admin: bool,
        new_title: Option<&str>,
        new_folder_id: Option<Option<i64>>,
    ) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|_| "db lock".to_string())?;
        let owner: Option<i64> = conn
            .query_row("SELECT user_id FROM items WHERE id = ?1", params![id], |r| {
                r.get(0)
            })
            .optional()
            .map_err(|e| e.to_string())?;
        let Some(owner_id) = owner else {
            return Err("文件不存在".into());
        };
        if !is_admin && owner_id != user_id {
            return Err("无权修改他人文件".into());
        }
        if let Some(raw) = new_title {
            let t = raw.trim();
            if t.is_empty() || t.len() > 160 {
                return Err("文件名需为 1–160 个字符".into());
            }
            conn.execute(
                "UPDATE items SET title = ?1, filename = ?1 WHERE id = ?2",
                params![t, id],
            )
            .map_err(|e| e.to_string())?;
        }
        if let Some(fid_opt) = new_folder_id {
            if let Some(fid) = fid_opt {
                let f_owner: Option<i64> = conn
                    .query_row(
                        "SELECT user_id FROM folders WHERE id = ?1",
                        params![fid],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?;
                if f_owner.is_none() || (!is_admin && f_owner != Some(user_id)) {
                    return Err("目标文件夹不存在或无权限".into());
                }
            }
            conn.execute(
                "UPDATE items SET folder_id = ?1 WHERE id = ?2",
                params![fid_opt, id],
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn batch_move_items(
        &self,
        ids: &[String],
        user_id: i64,
        is_admin: bool,
        folder_id: Option<i64>,
    ) -> Result<usize, String> {
        let conn = self.conn.lock().map_err(|_| "db lock".to_string())?;
        if let Some(fid) = folder_id {
            let f_owner: Option<i64> = conn
                .query_row(
                    "SELECT user_id FROM folders WHERE id = ?1",
                    params![fid],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            if f_owner.is_none() || (!is_admin && f_owner != Some(user_id)) {
                return Err("目标文件夹不存在或无权限".into());
            }
        }
        let mut count = 0usize;
        for id in ids {
            let n = if is_admin {
                conn.execute(
                    "UPDATE items SET folder_id = ?1 WHERE id = ?2",
                    params![folder_id, id],
                )
            } else {
                conn.execute(
                    "UPDATE items SET folder_id = ?1 WHERE id = ?2 AND user_id = ?3",
                    params![folder_id, id, user_id],
                )
            }
            .unwrap_or(0);
            count += n;
        }
        Ok(count)
    }

    pub fn batch_set_favorite(
        &self,
        ids: &[String],
        user_id: i64,
        is_admin: bool,
        fav: bool,
    ) -> usize {
        let Ok(conn) = self.conn.lock() else {
            return 0;
        };
        let v = if fav { 1 } else { 0 };
        let mut count = 0usize;
        for id in ids {
            let n = if is_admin {
                conn.execute("UPDATE items SET is_favorite = ?1 WHERE id = ?2", params![v, id])
            } else {
                conn.execute(
                    "UPDATE items SET is_favorite = ?1 WHERE id = ?2 AND user_id = ?3",
                    params![v, id, user_id],
                )
            }
            .unwrap_or(0);
            count += n;
        }
        count
    }

    /// Delete non-favorite items owned by user (or any if admin); returns `(deleted_ids, skipped_favorites)`.
    pub fn batch_delete_items(
        &self,
        ids: &[String],
        user_id: i64,
        is_admin: bool,
    ) -> (Vec<String>, usize) {
        let Ok(conn) = self.conn.lock() else {
            return (Vec::new(), 0);
        };
        let mut deleted = Vec::new();
        let mut skipped_fav = 0usize;
        for id in ids {
            let row: Option<(i64, i64)> = conn
                .query_row(
                    "SELECT user_id, is_favorite FROM items WHERE id = ?1",
                    params![id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .ok()
                .flatten();
            let Some((owner_id, is_fav)) = row else {
                continue;
            };
            if !is_admin && owner_id != user_id {
                continue;
            }
            if is_fav != 0 {
                skipped_fav += 1;
                continue;
            }
            if conn.execute("DELETE FROM items WHERE id = ?1", params![id]).is_ok() {
                deleted.push(id.clone());
            }
        }
        (deleted, skipped_fav)
    }

    /// Auto-organize root-level Vigil game recordings (`YYYYMMDD_HHMMSS_<Game>_hevc.mp4`) into per-game folders.
    pub fn auto_organize_game_recordings(&self, user_id: i64) -> Result<(usize, usize), String> {
        let conn = self.conn.lock().map_err(|_| "db lock".to_string())?;
        let mut stmt = conn
            .prepare(
                "SELECT id, filename FROM items WHERE user_id = ?1 AND folder_id IS NULL AND kind = 'video'",
            )
            .map_err(|e| e.to_string())?;
        let rows: Vec<(String, String)> = stmt
            .query_map(params![user_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|e| e.to_string())?
            .filter_map(Result::ok)
            .collect();
        drop(stmt);

        let mut moved = 0usize;
        let mut created_folders = 0usize;
        let now = now_unix();

        for (item_id, filename) in rows {
            let Some(game_name) = extract_game_folder_name(&filename) else {
                continue;
            };
            let existing_fid: Option<i64> = conn
                .query_row(
                    "SELECT id FROM folders WHERE user_id = ?1 AND parent_id IS NULL AND LOWER(name) = LOWER(?2)",
                    params![user_id, game_name],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            let fid = match existing_fid {
                Some(id) => id,
                None => {
                    conn.execute(
                        "INSERT INTO folders(user_id, parent_id, name, created_unix) VALUES (?1, NULL, ?2, ?3)",
                        params![user_id, game_name, now],
                    )
                    .map_err(|e| e.to_string())?;
                    created_folders += 1;
                    conn.last_insert_rowid()
                }
            };
            if conn
                .execute(
                    "UPDATE items SET folder_id = ?1 WHERE id = ?2",
                    params![fid, item_id],
                )
                .is_ok()
            {
                moved += 1;
            }
        }
        Ok((moved, created_folders))
    }

    pub fn total_storage_stats(&self) -> (i64, i64) {
        let Ok(conn) = self.conn.lock() else {
            return (0, 0);
        };
        conn.query_row(
            "SELECT COALESCE(SUM(size_bytes), 0), COUNT(*) FROM items",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap_or((0, 0))
    }

    /// Return expired non-favorite item IDs and oldest non-favorite item IDs over global cap.
    pub fn collect_prunable_ids(&self, max_global_bytes: i64) -> Vec<String> {
        let mut to_delete = Vec::new();
        let Ok(conn) = self.conn.lock() else {
            return to_delete;
        };
        let now = now_unix();

        // 1. Expired items (favorited items are permanently preserved!)
        if let Ok(mut stmt) = conn.prepare(
            "SELECT id FROM items WHERE is_favorite = 0 AND expires_unix IS NOT NULL AND expires_unix > 0 AND expires_unix <= ?1",
        ) {
            if let Ok(rows) = stmt.query_map(params![now], |r| r.get::<_, String>(0)) {
                for id in rows.flatten() {
                    to_delete.push(id);
                }
            }
        }
        for id in &to_delete {
            let _ = conn.execute("DELETE FROM items WHERE id = ?1", params![id]);
        }

        // 2. Enforce global storage cap (oldest non-favorite first)
        let mut total: i64 = conn
            .query_row("SELECT COALESCE(SUM(size_bytes), 0) FROM items", [], |r| {
                r.get(0)
            })
            .unwrap_or(0);
        if max_global_bytes > 0 && total > max_global_bytes {
            if let Ok(mut stmt) = conn.prepare(
                "SELECT id, size_bytes FROM items WHERE is_favorite = 0 ORDER BY created_unix ASC",
            ) {
                if let Ok(rows) =
                    stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
                {
                    let candidates: Vec<(String, i64)> = rows.flatten().collect();
                    for (id, sz) in candidates {
                        if total <= max_global_bytes {
                            break;
                        }
                        let _ = conn.execute("DELETE FROM items WHERE id = ?1", params![id]);
                        total = total.saturating_sub(sz);
                        to_delete.push(id);
                    }
                }
            }
        }

        // 3. Enforce per-user quota (oldest non-favorite per user)
        if let Ok(mut u_stmt) = conn.prepare("SELECT id, quota_bytes FROM users") {
            let users: Vec<(i64, i64)> = u_stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .map(|rows| rows.flatten().collect())
                .unwrap_or_default();
            for (uid, quota) in users {
                if quota <= 0 {
                    continue;
                }
                let (mut used, _) = Self::user_usage_locked(&conn, uid);
                if used > quota {
                    if let Ok(mut stmt) = conn.prepare(
                        "SELECT id, size_bytes FROM items WHERE user_id = ?1 AND is_favorite = 0 ORDER BY created_unix ASC",
                    ) {
                        let cands: Vec<(String, i64)> = stmt
                            .query_map(params![uid], |r| Ok((r.get(0)?, r.get(1)?)))
                            .map(|rows| rows.flatten().collect())
                            .unwrap_or_default();
                        for (id, sz) in cands {
                            if used <= quota {
                                break;
                            }
                            let _ = conn.execute("DELETE FROM items WHERE id = ?1", params![id]);
                            used = used.saturating_sub(sz);
                            to_delete.push(id);
                        }
                    }
                }
            }
        }

        to_delete
    }
}

fn extract_game_folder_name(filename: &str) -> Option<String> {
    // Matches Vigil recording names like `20261222_024622_EscapeFromTarkov_hevc.mp4`
    let stem = filename.rsplit_once('.').map(|(s, _)| s).unwrap_or(filename);
    let parts: Vec<&str> = stem.split('_').collect();
    if parts.len() >= 3
        && parts[0].len() == 8
        && parts[0].bytes().all(|b| b.is_ascii_digit())
        && parts[1].len() == 6
        && parts[1].bytes().all(|b| b.is_ascii_digit())
    {
        let game = parts[2].trim();
        if !game.is_empty() && game.len() <= 48 {
            return Some(game.to_string());
        }
    }
    None
}
