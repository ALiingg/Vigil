# Vigil / Vigil Share 交接文档

> 更新：2026-12-13　｜　仓库：`C:\Users\29337\.gemini\antigravity\scratch\cliplite-rs`
> 状态：桌面端 `cargo build --release` 通过、已部署运行；服务端 v2 `cargo check` 通过，**Web 前端尚未重写**。

---

## 1. 项目构成

一个仓库两个二进制：

| 组件 | 包名 / 版本 | 位置 | 说明 |
| :--- | :--- | :--- | :--- |
| **Vigil 桌面端** | `vigil` 0.2.0 | `src/` | 纯 Rust Windows 游戏录制器：Win32 托盘宿主 + 按需启动的 GPUI 子进程 UI，TCP 本地 IPC |
| **Vigil Share 服务端** | `vigil-share` 2.0.0 | `server/` | 纯 Rust `axum` 自建多用户共享云盘，目标 Synology Docker 部署 |

### 桌面端文件职责（`src/`）

| 文件 | 职责 |
| :--- | :--- |
| `main.rs` | 入口：`--tray` / `--ui` / `--pick-folder` / `--smoke-test`；`SetProcessMitigationPolicy` 阻断第三方 D3D11 注入；`GPUI_DISABLE_DIRECT_COMPOSITION=1` |
| `engine.rs` | 录制状态机、配置读写、存储清理、R6 `.rec` 后台解析、快照广播 |
| `capture/mod.rs` | 采集主循环：视频包 + 音频包 → 编码器；音频混音（系统声 / 按进程 / 麦克风 + 独立增益） |
| `capture/wgc.rs` | WGC 抓屏、10 槽 RAII 纹理池、5s 卡帧自愈重建 |
| `capture/encoder.rs` | Media Foundation H.264/HEVC 编码，PCV 码率约束、2s GOP、BT.709 + sRGB 元数据 |
| `capture/audio.rs` | WASAPI：系统环回、`ActivateAudioInterfaceAsync` 进程环回（`find_root_pids_for_exes`）、麦克风枚举与打开 |
| `clipper.rs` | 剪辑核心：关键帧无损裁剪、`PreviewPlayer`（720p 视频 + WASAPI 同步出声 + 音量）、`trim_mp4_compressed`（压到 <10MB / <25MB）、`stitch_mp4_segments`（多段拼接） |
| `storage.rs` | 扫描录像、`favorites.json` 收藏、配额清理（跳过收藏与录制中文件） |
| `gdrive.rs` | Google Drive OAuth + 4MB 分片上传 + 云端配额清理 + 列表/限速下载/删除 |
| `r6_rec.rs` | 纯 Rust R6 `.rec`（`ruzstd`）解析击杀/回合，生成 `<mp4>.marks.json` |
| `match_detector.rs` | 对局检测：塔科夫日志、LoL、R6 `DissectTmp`/`MatchReplay` |
| `ui.rs` | 全部 GPUI 界面（38 万字符的大文件，Argus × Arke Fluent 风格） |
| `autostart.rs` | `HKCU\...\Run` 开机自启 |
| `uploader.rs` | 上传到 Vigil Share（`POST /api/upload`，Bearer Token） |
| `picker.rs` / `ipc.rs` / `watcher.rs` | 文件夹选择子进程 / 本地 TCP IPC / 进程监听 |

### 服务端文件职责（`server/src/`）

| 文件 | 状态 | 职责 |
| :--- | :--- | :--- |
| `security.rs` | ✅ 新写完成 | Argon2id 密码、SHA-256 摘要、随机 ID、登录限流、文件类型判定与 XSS 白名单、安全响应头、Cookie、百分号编解码、HTML 转义 |
| `db.rs` | ✅ 新写完成 | SQLite（WAL）schema 与全部数据访问：用户/会话/API Token/文件/审计、配额与过期清理 |
| `main.rs` | ✅ 新写完成 | 路由 + 全部 handler（认证、上传、列表、删除、收藏、管理后台、分享页、沙箱流式下载） |
| `web_ui.html` | ❌ **仍是旧版** | 老单令牌 PWA，调用了已删除的 `/api/qr-login-code`、`/auth/qr`，**必须整体重写** |

---

## 2. 构建与运行

### 桌面端（Windows）

```powershell
$env:PATH = "C:\msys64\ucrt64\bin;" + $env:PATH
$env:GPUI_SHADERS_DIR = "C:\Users\29337\.gemini\antigravity\scratch\cliplite-rs\target\gpui-shaders"
cargo build --release            # 产物 target\release\Vigil.exe

# 冒烟测试（2.6s 录制 + 无损裁剪自检）
.\target\release\Vigil.exe --smoke-test $env:TEMP\vigil_smoke.mp4
```

- 工具链：`x86_64-pc-windows-gnu`；**必须**把 `C:\msys64\ucrt64\bin` 加进 `PATH`，否则链接失败。
- 运行时配置：`%APPDATA%\Vigil\config.json`（收藏在 `favorites.json`，GDrive 凭据在 `gdrive_tokens.json`）。

### 服务端

```powershell
cd server
$env:PATH = "C:\msys64\ucrt64\bin;" + $env:PATH
cargo check          # 当前已通过
cargo run
```

```bash
docker compose up -d --build     # Synology 上部署（compose 仍需按第 6 节加固）
```

---

## 3. 桌面端：已完成功能（可直接验收）

1. **录制**：WGC 抓屏（显示器 / 指定游戏窗口）、30/60fps、H.264/HEVC、码率约束防 AMD VCN 超码率、2s 强制 IDR 防「录出来一个静止画面」。
2. **音频**：系统环回 / **按软件进程环回**（自动抓当前游戏 + Discord 等白名单，零 OpenProcess，BattlEye 安全）、指定麦克风、游戏与麦克风独立 0~200% 增益、设备热切换自动重连。
3. **对局检测**：塔科夫日志、LoL、R6（`DissectTmp` + `MatchReplay`，Alt-Tab 安全）。
4. **R6 复盘**：`.rec` 击杀/回合解析 → 剪辑页红点 + 一键框选 + **一键载入全部击杀合并连杀**。
5. **剪辑**：720p 硬件预览 **带声音**、音量/静音（也作用于压缩导出）、双端裁剪框、滚轮时间轴缩放（最高 40×）、空格/方向键/`I`/`O` 快捷键、三档导出（无损 / `<10MB` / `<25MB`）、**多段拼接集锦**。
6. **库管理**：`原片 | 子剪辑 | ★ 已收藏 | 云盘` 四标签页、父子剪辑关联、收藏三重保护（本地配额 / 云端配额 / 删除按钮锁定）。
7. **云端**：Google Drive 直连（最小权限 `drive.file`、分片上传、自动公开链接、云端配额、**限速下载到临时缓存后直接剪辑**）。
8. **系统**：开机静默自启（`--tray`，托盘常驻约 2.8 MB）、存储配额滚动清理、R6 marks 后台提取。

---

## 4. Vigil Share v2：已完成 vs 待办

### ✅ 已完成（`db.rs` / `security.rs` / `main.rs`，`cargo check` 通过）

**数据层（SQLite WAL，单文件 `data/vigil_share.db`）**
- `users`：`argon2id` 密码哈希、`admin/user` 角色、个人配额、禁用位
- `sessions`：256-bit 随机 token，**库里只存 SHA-256 摘要**，改密/禁用即全端下线
- `api_tokens`：桌面端用个人令牌，支持创建/列表/吊销，记录 `last_used`
- `items`：归属用户、`safe_inline` 标记、`is_favorite`、`expires_unix`、`password_hash`、`views`
- `audit_logs`：保留最近 500 条（登录失败、建号、上传、删除、改密…）

**安全（`security.rs`）**
- Argon2id + 16 字节随机盐；登录限流：同 IP 5 次失败锁 15 分钟（`CF-Connecting-IP` / `X-Forwarded-For` 感知）
- 文件类型白名单：`svg / html / xml / js / exe…` 强制 `application/octet-stream` + `attachment`，**永不内联渲染**（防存储型 XSS）
- 全站 `X-Content-Type-Options: nosniff`、`Referrer-Policy: no-referrer`、`X-Frame-Options: DENY`，`/raw/*` 追加 `CSP default-src 'none'; sandbox`
- 磁盘只按服务端随机 ID 落盘（`data/blobs/<id>.bin`），**绝不使用用户文件名拼路径**
- 上传写 `.part` + `TempPartGuard`（任何错误/断流/超配额都自动删除）；启动时清理历史 `.part`
- 密码保护的分享改为 **POST 表单 + 2 小时 HttpOnly 解锁 Cookie**，密码不进 URL / 历史 / 日志
- 阅后即焚：`BurnStream` 在流结束或 drop 时删除 metadata 与文件

**接口（与桌面端向后兼容）**

| 方法 | 路径 | 说明 |
| :--- | :--- | :--- |
| POST | `/api/login` | 用户名 + 密码 → HttpOnly 会话 Cookie |
| POST | `/api/logout` | 注销并清 Cookie |
| GET | `/api/me` | 当前用户 + 配额 + 上传上限 |
| POST | `/api/password` | 改密（校验旧密码，注销全部旧会话） |
| GET/POST | `/api/tokens` | 列出 / 创建个人 API Token（返回一次明文） |
| DELETE | `/api/tokens/{id}` | 吊销 |
| POST | `/api/upload` | Bearer 或 Cookie；`x-filename` / `x-clip-title` / `x-password` / `x-burn` / `x-favorite` / `x-expire-hours` |
| GET | `/api/items` | 我的文件（管理员可 `?all=1` 看全部） |
| DELETE | `/api/items/{id}` | 删除（他人文件需管理员；收藏文件拒绝删除，409） |
| POST | `/api/items/{id}/favorite` | 收藏 / 取消收藏 |
| GET | `/api/admin/overview` | 管理员：用户列表 + 总用量 + 审计日志 |
| POST | `/api/admin/users` | 建号（`username`/`password`/`role`/`quota_gb`） |
| PATCH / DELETE | `/api/admin/users/{id}` | 改配额 / 禁用 / 重置密码；删号（连带清磁盘） |
| GET | `/v/{id}` | 公开分享页（OG 卡片、密码页、文本预览、阅后即焚） |
| POST | `/v/{id}/unlock` | 密码解锁（发 2h Cookie，303 回分享页） |
| GET | `/raw/{file}` | 流式下载，支持 `Range` 206；不安全类型强制附件 |

**兼容性**：环境变量 `CLIPLITE_TOKEN` 会自动导入为管理员 API Token，老部署可平滑迁移；`CLIPLITE_*` 与 `VIGIL_*` 前缀都认。

### ❌ 待办（按优先级）

| # | 任务 | 位置 | 要点 |
| :--- | :--- | :--- | :--- |
| **1** | **重写 `web_ui.html`** | `server/src/web_ui.html` | 登录页（用户名+密码）→ 用户云盘（拖拽上传、网格/列表、收藏、复制链接、设密码/有效期、删除前二次确认）→ 个人设置（改密、API Token 管理）→ 管理员面板（建号、配额、禁用、查看审计日志）；深色模式；单文件内嵌 CSS/JS，不引 CDN |
| **2** | 加固 `Dockerfile` / `docker-compose.yml` | `server/` | 非 root（`user: "1000:1000"`）、`read_only: true` + `tmpfs: /tmp`、`cap_drop: [ALL]`、`security_opt: [no-new-privileges:true]`、只挂一个专属数据目录、`CLIPLITE_TOKEN` 换成强随机值、公开 URL 走 Cloudflare Tunnel / 反代 HTTPS |
| **3** | 更新 `server/Cargo.lock` | `server/` | 已加 `rusqlite(bundled)` / `argon2` / `sha2` / `hex`，`cargo build --release` 会让 lock 自动同步；Docker 构建前先本地 build 一次验证 |
| **4** | 桌面端接上「服务端云盘」 | `src/ui.rs`、`src/uploader.rs`、`src/config.rs` | 目前 `clips_scope` 的 `Cloud` 只连 Google Drive。建议抽一个 `cloud::Provider` 枚举（GDrive / VigilShare），让 `/api/items`、`/raw/{file}` 也走同一套「列表 → 限速下载到临时缓存 → 剪辑 → 回传」流程；配置里 `share_server_token` 改为「个人 API Token」并加测试连接按钮 |
| **5** | 服务端补「限速下载」与健康探测 | `server/src/main.rs` | 反代层限速更省事；但桌面端拉流时可加 `Range` 分段 sleep 实现软限速（参考 `gdrive.rs::download_cloud_video`） |
| **6** | 部署文档 | 新 `server/DEPLOY.md` | Synology Container Manager 导入 compose、Cloudflare Tunnel 配置、Btrfs 定时快照、备份 `data/` 目录（含 `vigil_share.db` 与 `blobs/`） |
| **7** | 可选增强 | `server/src/main.rs` | 文件夹/标签、批量上传、缩略图、WebDAV、`/sitemap.xml`、二次验证 TOTP |

---

## 5. 环境变量参考（服务端）

| 变量 | 默认值 | 说明 |
| :--- | :--- | :--- |
| `CLIPLITE_BIND` / `VIGIL_BIND` | `0.0.0.0:8787` | 监听地址 |
| `CLIPLITE_DATA_DIR` / `VIGIL_DATA_DIR` | `./data` | 数据根目录（内含 `vigil_share.db` 与 `blobs/`） |
| `CLIPLITE_PUBLIC_URL` / `VIGIL_PUBLIC_URL` | 空（按 Host 推断） | 生成分享链接用的对外域名，**生产必须设** |
| `CLIPLITE_MAX_STORAGE_GB` | `50` | 全局存储上限（收藏文件不参与清理） |
| `VIGIL_DEFAULT_USER_QUOTA_GB` | `15` | 新用户默认配额 |
| `CLIPLITE_EXPIRE_DAYS` / `VIGIL_EXPIRE_DAYS` | `30` | 默认过期天数，`0` = 不过期 |
| `CLIPLITE_MAX_UPLOAD_MB` / `VIGIL_MAX_UPLOAD_MB` | `1024` | 单文件上限 |
| `VIGIL_ADMIN_USER` | `admin` | 首次启动创建的管理员用户名 |
| `VIGIL_ADMIN_PASS` | 空（随机生成并打印到日志） | 首次启动密码，**强烈建议显式设置** |
| `CLIPLITE_TOKEN` | 空 | 老版本令牌，自动导入为管理员 API Token（迁移用） |

> 首启若未给 `VIGIL_ADMIN_PASS`，控制台会打印一次性随机密码，务必去容器日志取。

---

## 6. Synology 部署安全基线（建议照抄）

```yaml
services:
  vigil-share:
    build: .
    container_name: vigil-share
    restart: unless-stopped
    user: "1000:1000"                 # 非 root，且只对专属目录有写权限
    read_only: true
    tmpfs:
      - /tmp
    cap_drop: [ALL]
    security_opt:
      - no-new-privileges:true
    ports:
      - "127.0.0.1:8787:8787"         # 只监听本机，由反代/Tunnel 对外
    environment:
      - CLIPLITE_BIND=0.0.0.0:8787
      - CLIPLITE_DATA_DIR=/data
      - CLIPLITE_PUBLIC_URL=https://share.example.com
      - VIGIL_ADMIN_USER=admin
      - VIGIL_ADMIN_PASS=换成强密码
      - CLIPLITE_MAX_STORAGE_GB=50
      - VIGIL_DEFAULT_USER_QUOTA_GB=15
      - CLIPLITE_EXPIRE_DAYS=30
      - CLIPLITE_MAX_UPLOAD_MB=1024
    volumes:
      - /volume1/docker/vigil-share:/data   # 只挂这一个空目录！
```

配套措施：
1. **绝不**把 DSM `5000/5001`、SSH 暴露公网；只通过 **Cloudflare Tunnel**（免端口转发、免公网 IP）或 Caddy/Nginx 反代出 HTTPS。
2. NAS 上对 `/volume1/docker/vigil-share` 开 **Btrfs 定时只读快照**，误删/被清空可秒级回滚。
3. 用户只走「管理员建号」的邀请制，**不开公开注册**。
4. 每个用户单独配额；定期看管理员面板的审计日志（登录失败集中出现就说明在被扫）。

---

## 7. 已知坑 / 注意事项

1. **Rust 2024 保留字**：`gen` 不能当变量名（`db.rs` 已修）。
2. **GPUI 图标**：`ui.rs` 只能用 `gpui_kit::component::IconName`（随包 105 个 SVG），用 `gpui_kit::assets::IconName` 会渲染成空白。
3. **改完 UI 必须重启 `Vigil.exe`**；重建前先确认没在录制：
   ```powershell
   # 采样两次 WriteTransferCount，差为 0 才说明空闲，可安全 kill
   ```
4. 托盘进程与 UI 进程是两个：托盘约 2.8 MB、UI 约 83 MB，属正常。
5. **不要自动 `git commit`**，除非用户明确要求。
6. 旧 `web_ui.html` 调用的 `/api/qr-login-code`、`/auth/qr` 已在 v2 移除，重写时不要沿用。
7. Google Drive 需在 Cloud Console 建「桌面应用」OAuth 客户端，把测试用户加进同意屏幕，否则授权 403。
8. 服务端 `rusqlite` 用了 `bundled` 特性，构建需要 C 编译器（Windows 下用 `C:\msys64\ucrt64\bin`，Docker 内为 `gcc`，`rust:1-slim` 需装 `build-essential`）。

---

## 8. 快速验收清单

```powershell
# 桌面端
$env:PATH = "C:\msys64\ucrt64\bin;" + $env:PATH
$env:GPUI_SHADERS_DIR = "...\target\gpui-shaders"
cargo build --release
.\target\release\Vigil.exe --smoke-test $env:TEMP\smoke.mp4   # 期待 exit 0 + trim_ok=true

# 服务端
cd server; cargo check
$env:CLIPLITE_DATA_DIR = "$env:TEMP\vigil-share-test"
$env:VIGIL_ADMIN_PASS = "TestPassw0rd!"
cargo run
# 另开窗口：
#   1. POST /api/login {"username":"admin","password":"TestPassw0rd!"} → 拿 Cookie
#   2. POST /api/tokens {"name":"pc"} → 拿 secret
#   3. POST /api/upload（Bearer secret，body 任意 mp4）→ 得 /v/{id}
#   4. 浏览器开 /v/{id} 能播放；/raw/{id}.mp4 能 206 拖进度
```

---

## 9. 下一步建议

1. 先写 `web_ui.html`（唯一阻塞正常使用的大件）。
2. 再改 `Dockerfile` / `docker-compose.yml`（照第 6 节），在 Synology Container Manager 导入验证。
3. 桌面端抽 `cloud::Provider`，把「服务端云盘」接进「云盘」标签页。
4. 最后补 `server/DEPLOY.md` 与自动化测试（`/api/login` 限流、XSS 类型拦截、配额清理、收藏保护）。
