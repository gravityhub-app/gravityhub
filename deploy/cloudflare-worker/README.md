# GravityHub 自托管云端服务模板（Cloudflare Workers + KV / D1）

本目录是面向开源与个人自托管的 **零硬编码、零服务器成本** 云端后端模板。

**核心原则**：谁当家庭组管理员，谁用自己的免费 Cloudflare 账号部署；**其余 5 名家庭组成员无需注册 Cloudflare**，只需在 GravityHub 粘贴管理员发给的一次性邀请码 `GHFAM1.<...>` 即可自动连入。

## 双模式自适应（按绑定自动解锁）
- 仅绑定 `SYNC_KV`：个人零知识端到端加密（E2EE `GHS1`）多设备同步中继；
- 仅绑定 `FAMILY_DB`（D1）：家庭组公平用量看板、防删改 `MAX()` 高水位锁、黑洞掉额交集、单人窗口换算率、多平台 Webhook 与 10 分钟 Cron 巡检；
- 同时绑定 `SYNC_KV` + `FAMILY_DB`：两套能力合一，且路由与权限彻底物理隔离（家庭组成员令牌绝无权限接触 `SYNC_KV`）。

## 方式一：30 秒一键脚本部署（推荐）
- **Windows PowerShell**：
  ```powershell
  .\deploy.ps1
  ```
- **macOS / Linux**：
  ```bash
  chmod +x deploy.sh && ./deploy.sh
  ```
脚本会自动完成登录、建免费 D1 数据库、执行建表 SQL、生成随机 `FAMILY_DEPLOY_SECRET` 并部署 Worker。

## 方式二：纯网页端部署（免命令行）
1. 在 Cloudflare 控制台新建 Worker，把本目录的 `worker.js` 粘贴进去；
2. 在 **Storage & Databases → D1** 创建一个免费数据库 `gravityhub-family`；
3. 在 Worker 的 **Settings → Bindings** 中将该 D1 绑定为变量名 `FAMILY_DB`；
4. 可选：在 **Settings → Variables and Secrets** 添加密钥 `FAMILY_DEPLOY_SECRET`（防止公网陌生人建组）；
5. 首次请求 `/v1/family/*` 时会自动幂等初始化全部表结构，无需手动建表。

## 方式三：不想注册任何云平台？
直接在 GravityHub 客户端内打开「家庭组」→ 选择 **「本机内嵌服务端（零云账号）」**，即可使用 GravityHub 内置 SQLite 跑同一套 `/v1/family/*` 协议（适合局域网、Tailscale/ZeroTier 组网或自有公网 Tunnel）。

## 国内网络提示
若直连默认的 `*.workers.dev` 偶发波动，建议在 Cloudflare Worker 设置里免费绑定一个自己的自定义子域名（如 `gh.example.com`），或在 GravityHub 中开启代理转发。

## Webhook 自动适配
在家庭组规则中填入任意机器人的 Webhook URL，服务端按域名自动识别格式：
- 钉钉（`oapi.dingtalk.com`）
- 飞书 / Lark（`open.feishu.cn` / `open.larksuite.com`）
- 企业微信（`qyapi.weixin.qq.com`）
- Telegram（`api.telegram.org`）
- Discord（`discord.com/api/webhooks`）
- 其他地址：发送标准 JSON `{ source, title, text, meta, timestamp }`
