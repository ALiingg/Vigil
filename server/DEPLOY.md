# Vigil Share v2 — 群晖（Synology）安全部署指南

本文面向在 **群晖 NAS（Container Manager / Docker）** 上自建多用户共享云盘 **Vigil Share v2** 的场景，目标是**零暴露群晖管理后台、容器最小权限隔离、防勒索误删**。

---

## 一、核心安全架构

1. **网络零公网端口暴露**：容器只监听 `127.0.0.1:8787`，绝不把 DSM `5000/5001`、SSH 或 `8787` 端口转发到公网；统一由 **Cloudflare Tunnel**（或反代 + HTTPS）对外提供加密访问。
2. **容器硬隔离**：非 root 运行（`1000:1000`）、根文件系统只读（`read_only: true`）、剥离全部 Linux Capabilities（`cap_drop: [ALL]`）、禁止提权（`no-new-privileges:true`）。
3. **存储硬隔离**：只挂载一个全新的空目录 `/volume1/docker/vigil-share:/data`，**绝不挂载**群晖里的私人照片、文档或其他共享文件夹。
4. **防勒索回滚**：对 `/volume1/docker/vigil-share` 开启 Btrfs 定时只读快照，哪怕账号泄露或文件被清空也能秒级回滚。
5. **应用层防护**：邀请制（仅管理员建号）、Argon2id 密码哈希、同 IP 5 次输错锁 15 分钟、SVG/HTML/JS 强制附件下载 + `CSP sandbox` 封死存储型 XSS、密码分享走 POST + HttpOnly 解锁 Cookie（不进 URL/日志）。

---

## 二、群晖部署步骤

### 1. 准备隔离数据目录与权限
SSH 登录群晖（或通过 File Station 创建共享文件夹），新建专属空目录并把属主设为容器非 root UID `1000:1000`：

```bash
sudo mkdir -p /volume1/docker/vigil-share
sudo chown -R 1000:1000 /volume1/docker/vigil-share
sudo chmod 700 /volume1/docker/vigil-share
```

### 2. 上传代码并修改 `docker-compose.yml`
把本仓库的 `server/` 目录拷到群晖（如 `/volume1/docker/vigil-share-src/`），修改 `docker-compose.yml` 中的两个必填项：

```yaml
    environment:
      - VIGIL_PUBLIC_URL=https://share.你的域名.com   # 改成你的实际域名
      - VIGIL_ADMIN_USER=admin
      - VIGIL_ADMIN_PASS=换成16位以上强密码           # 首次启动后即生效，建议随后在网页改密
      - CLIPLITE_MAX_STORAGE_GB=50                   # 全局云盘上限（收藏文件不参与清理）
      - VIGIL_DEFAULT_USER_QUOTA_GB=15               # 新建普通用户默认配额
      - VIGIL_EXPIRE_DAYS=30                         # 默认过期天数（0=不过期）
      - VIGIL_MAX_UPLOAD_MB=1024                     # 单文件大小上限
```

### 3. 构建并启动容器
在 **Container Manager → 项目 → 新增** 导入 `docker-compose.yml`，或在 SSH 中执行：

```bash
cd /volume1/docker/vigil-share-src
sudo docker compose up -d --build
```

验证本机健康状态：

```bash
curl -s http://127.0.0.1:8787/health
# 期待返回：{"ok":true,"version":"2.0.0",...}
```

### 4. 配置 Cloudflare Tunnel（推荐，免公网 IP / 免端口转发）
1. 在 [Cloudflare Zero Trust](https://one.dash.cloudflare.com/) → **Networks → Tunnels** 创建一个 Tunnel，复制 Docker 启动命令跑在群晖的 Container Manager 中（用 `--network host` 或同网桥）。
2. 添加一条 **Public Hostname**：
   - Subdomain：`share` / Domain：`你的域名.com`
   - Service：`HTTP` → `http://127.0.0.1:8787`
3. （可选加固）在 Cloudflare WAF 对 `/api/login` 和 `/v/*/unlock` 叠加一层 Rate Limiting 规则。

### 5. 开启 Btrfs 定时只读快照（防勒索与误删）
打开群晖套件 **Snapshot Replication**：
- 选中 `docker`（或专门为 `vigil-share` 建的独立共享文件夹）→ **设置 → 启用快照计划**（例如每 6 小时一次，保留最近 7 天，只读不可篡改）。

---

## 三、首次登录 & 连接 Vigil 桌面端

1. 浏览器访问 `https://share.你的域名.com`，用 `VIGIL_ADMIN_USER` / `VIGIL_ADMIN_PASS` 登录。
2. 点击右上角 **「管理后台」** 可以给朋友/队友创建独立账号并分配各自配额（例如每人 10 GB）。
3. 点击 **「个人设置 → API Token」** 创建一个名为 `我的台式机` 的个人 Token（仅显示一次，立即复制）。
4. 打开 Windows 桌面端 **Vigil → 设置 → 在线分享**：
   - 切换通道为 **「自建 Vigil Share」**；
   - 填入 `服务器地址`（如 `https://share.你的域名.com`）与刚才生成的 `个人 API Token`；
   - 点击 **「保存并测试连接」**，看到绿色账号和配额提示即可；
   - 之后在 **「录像库 → 云盘」** 就能直接浏览云端视频、一键复制 `/v/{id}` 分享链接、同步服务端 `★` 收藏保护，以及 **限速下载到临时缓存后直接进大影院无损/压缩剪辑**。

---

## 四、日常备份

所有数据都在单个挂载目录 `/volume1/docker/vigil-share/` 中：
- `vigil_share.db`（SQLite WAL：用户、Token、文件元数据、审计日志）
- `blobs/`（随机 ID 落盘的原始文件内容）

使用群晖 **Hyper Backup** 定期增量备份该目录即可完整恢复全部数据。
