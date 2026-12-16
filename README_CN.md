<div align="center">

<img src="public/logo.svg" width="84" alt="GravityHub Logo" />

# GravityHub

**本地优先、零代理架构的 Antigravity 多账号工作台与精确 Token 核算中心**

[![License](https://img.shields.io/badge/License-Apache--2.0-blue.svg)](LICENSE)
[![CI](https://github.com/gravityhub-app/gravityhub/actions/workflows/ci.yml/badge.svg)](https://github.com/gravityhub-app/gravityhub/actions/workflows/ci.yml)
[![Release](https://github.com/gravityhub-app/gravityhub/actions/workflows/release.yml/badge.svg)](https://github.com/gravityhub-app/gravityhub/releases)
[![Built with Tauri v2](https://img.shields.io/badge/Tauri-v2-24C8DB?logo=tauri&logoColor=white)](https://v2.tauri.app/)
[![Rust + React](https://img.shields.io/badge/Stack-Rust%20%2B%20React%20%2B%20TypeScript-orange.svg)](#系统架构)

[English](README.md) | [简体中文](README_CN.md) | [架构设计](docs/ARCHITECTURE.md) | [自托管指南](docs/SELF_HOSTING.md)

</div>

---

## 为什么选择 GravityHub？

在日常同时使用 Antigravity 桌面端、CLI 与多终端时，多账号协作与成本核算常面临诸多工程痛点：系统凭据相互覆盖、Antigravity 2.40+ 统一会话文件残留导致切号失效、Token 统计重复计入系统提示词或继承了分叉会话历史、以及家庭组共享套餐缺少客观透明的用量账本。

**GravityHub** 基于 **Tauri v2 + Rust + React** 从第一性原理重构本地工作流：全量凭据采用 **AES-256-GCM** 本地加密存储，并严格恪守 **Zero-Proxy（零代理、合规优先）** 工程边界。

---

## 实机界面画廊（亮色 / 暗色双主题）

> 以下全部截图均直接采集自开源净室版本，使用 100% 虚构脱敏演示数据（`*@example.dev`）。

<table>
  <tr>
    <td width="50%" align="center">
      <strong>工作台与多窗调度（亮色主题）</strong><br />
      <img src="docs/images/workspace-light.png" alt="GravityHub 工作台亮色主题" />
    </td>
    <td width="50%" align="center">
      <strong>工作台与多窗调度（暗色主题）</strong><br />
      <img src="docs/images/workspace-dark.png" alt="GravityHub 工作台暗色主题" />
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <strong>重置周期精确 Token 核算（暗色主题）</strong><br />
      <img src="docs/images/usage-reset-dark.png" alt="GravityHub 重置周期核算暗色主题" />
    </td>
    <td width="50%" align="center">
      <strong>7 日用量趋势与模型分布（亮色主题）</strong><br />
      <img src="docs/images/usage-light.png" alt="GravityHub 7日用量亮色主题" />
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <strong>自托管家庭组共享治理看板（暗色主题）</strong><br />
      <img src="docs/images/family-board-dark.png" alt="GravityHub 家庭组看板暗色主题" />
    </td>
    <td width="50%" align="center">
      <strong>零代理 OAuth 发现与同步设置（亮色主题）</strong><br />
      <img src="docs/images/settings-oss-light.png" alt="GravityHub 设置页亮色主题" />
    </td>
  </tr>
</table>

---

## 四大核心能力

### 1. Zero-Proxy 合规优先架构（Zero-Proxy ToS-First Design）
- **零中转转发、零二进制篡改**：开源版彻底剥离一切 HTTP 请求转发/协议转换逻辑，不提取转发 OAuth Token，不修改任何官方客户端可执行文件。
- **零硬编码密钥**：源码与安装包内不嵌入任何 Google OAuth `client_secret`。运行时按优先级从 `GRAVITYHUB_OAUTH_CLIENT_ID` / `GRAVITYHUB_OAUTH_CLIENT_SECRET`、`~/.gravityhub/config.json` 或本机已安装的官方 Antigravity 客户端只读自动发现。
- **本地加密保险库**：账号凭据与 TOTP 2FA 密钥使用每机独立密钥以 **AES-256-GCM** 加密落盘于 `~/.gravityhub/vault.enc` 与 `~/.gravityhub/totp_vault.enc`。

### 2. 多窗隔离与 Antigravity 2.40+ 统一会话同步
- **主窗 + 隔离副窗协同**：Windows 端通过系统原生凭据接口（`CredWriteW`）原子更新主凭据，macOS 端通过系统 Keychain 同步，并自动清理 Antigravity 2.40+ 统一登录态文件（`jetski-standalone-oauth-token-unified*`），避免旧会话阴影干扰。
- **原地热切与安全接续门控**：副窗隔离目录（`~/.antigravity_instances/`）保留目录联接并支持 `LoadTrajectory` 会话同步；自动接续仅在达到预设配额阈值（默认 8% / Ultra 2%）且对话处于安全空闲点时触发，绝不打断正在生成的回复。

### 3. 周期对齐的精确 Token 与费用核算（`v2`）
- **全生态只读采集**：以严格只读模式（`SQLITE_OPEN_READ_ONLY`）自动扫描 Antigravity 桌面端、CLI、IDE、ACP、Orca 会话及隔离槽位下的 `conversations/*.db`，通过 `std::fs::canonicalize` 路径归一化去重，杜绝 Windows Junction 重复统计。
- **Protobuf 逐帧精准解码**：
  - 直接读取官方 `input_tokens`，消除早期系统提示词重复叠加导致的输入虚高。
  - 完整解析 `tok_cache_write`（`uf` Tag 4），与 `tok_in`、`tok_cache_read`、`tok_out`（已含 thinking）分项计费。
  - 基于 `GenerationReference` Protobuf 元数据剔除 Fork 分叉会话继承的旧轮次步数（`foreign_steps` 去重），并精确绑定每轮步骤时间戳。
  - 自动还原 Orchestrator / Worker 分层模型展示名（`Gemini 4 Carbon / Argon / Neon / Hydrogen`），单价表全面对齐 `cc-switch` v4.0.55。

### 4. 自托管家庭组治理与 E2EE 跨设备同步
- **双模式零服务器成本后端**：支持一键部署至 **Cloudflare Workers + D1**（永久免费额度：每日 10 万次写入 / 500 万次读取），也可直接启用 GravityHub **内置本地 SQLite 服务端**（`~/.gravityhub/family_server.db`，免云账号，适配局域网 / Tailscale / ZeroTier）。
- **防删改单调账本与多端通知**：每个重置周期采用 `MAX()` 高水位锁账，支持黑洞掉额交集归因与钉钉、飞书、企业微信、Telegram、Discord Webhook 自动提醒。
- **端到端加密同步（`GHS1`）**：客户端先加密为 `GHS1` 信封再经局域网直连或自托管 Cloudflare KV 同步，跨 Windows / macOS 合并账本不断档。

### 5. 原生命令行工具（`ghub` CLI）与官方 Agent Skill
- **零代理伴侣 CLI（`ghub`）**：在任意终端或自动化脚本中实时查询配额矩阵、运行窗口槽位、重置周期 Token 与费用核算（`ghub usage --cycle --json`）、家庭组看板与 `ghub doctor` 一键体检，全接口支持 `--json` 输出与自动脱敏保护。
- **Agent-Ready 官方技能（`skills/gravityhub/SKILL.md`）**：开箱即用的标准 Skill 规范（内建只读优先、危险操作二次确认、严禁回显密钥护栏），可一键装入 Antigravity、Claude Code、Codex 或 Cursor。

---

## 系统架构

```mermaid
flowchart LR
    UI["React + TypeScript 界面 (Vite)"] -->|Tauri IPC / 本地端口 :3428| Core["Rust 核心守护进程 (tokio + axum)"]
    Core --> Vault["AES-256-GCM 加密库 (~/.gravityhub/vault.enc)"]
    Core --> Creds["系统凭据库与隔离配置目录"]
    Core -->|只读 SQLite 扫描| DBs["Antigravity / CLI / ACP / Orca 数据库"]
    Core --> UsageDB["本地用量账本 (usage.db)"]
    Core -->|端到端加密 GHS1| Sync["自托管 Cloudflare Worker (KV / D1)"]
    Core -->|局域网 HTTP| BuiltinFamily["内置 SQLite 家庭组服务端"]
```

深入内部模块、加密边界与 Protobuf 解码管线，请参阅 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。

---

## 与同类工具客观对比

| 维度 | GravityHub（开源版） | 传统请求中转网关工具 | 纯手工切换配置目录 |
| :--- | :--- | :--- | :--- |
| **运行模式** | **Zero-Proxy 零代理**（仅调度官方客户端与原生 CLI） | 本地/远程 HTTP 请求中转 | 仅官方客户端 |
| **硬编码 OAuth 密钥** | **无**（支持自定义填写或本机客户端自动发现） | 常见内置提取凭据 | 无 |
| **Antigravity 2.40+ 统一态同步** | **原生兼容清理**（避免旧登录态覆盖） | 不涉及 | 需手工排查文件 |
| **Fork 分叉会话重复统计** | **Protobuf `GenerationReference` 精确去重** | 易重复计费 | 无统计 |
| **缓存写入与分层模型定价** | **完整 `tok_cache_write` + Carbon/Argon/Neon/Hydrogen** | 部分支持或泛化映射 | 无 |
| **家庭组公平配额治理** | **内置 SQLite + Cloudflare D1 免费方案** | 无或依赖商业后端 | 人工表格统计 |
| **发布供应链溯源** | **SLSA 构建溯源证明 + `SHA256SUMS.txt`** | 视项目而定 | 无 |

---

## 自托管与快速开始

### 方式一：下载预编译 Release 与一行命令安装 `ghub` CLI（含 SLSA 构建溯源）

**一行命令安装原生 `ghub` CLI（自动核验 `SHA256SUMS.txt`）：**
```bash
# macOS (Universal arm64/x86_64) — 追加 env GHUB_INSTALL_SKILL=1 可顺手安装 Agent Skill
curl -fsSL https://raw.githubusercontent.com/gravityhub-app/gravityhub/main/scripts/install-ghub.sh | sh
```
```powershell
# Windows (PowerShell 5.1 / 7+) — 前置 $env:GHUB_INSTALL_SKILL='1'; 可顺手安装 Agent Skill
irm https://raw.githubusercontent.com/gravityhub-app/gravityhub/main/scripts/install-ghub.ps1 | iex
```

**桌面端安装包：** 从 [GitHub Releases](https://github.com/gravityhub-app/gravityhub/releases) 下载 Windows NSIS 安装包（`.exe`）或 macOS Universal 压缩包（`.dmg` / `.app.tar.gz`），并验证哈希与构建溯源：

```bash
sha256sum -c SHA256SUMS.txt
gh attestation verify <安装包文件名> --repo gravityhub-app/gravityhub
```

> [!NOTE]
> **macOS 首次打开提示（开源未公证签名）**：公开仓库构建采用开源 ad-hoc 签名（无商业 Apple 开发者公证），通过浏览器下载 `.dmg` 后 macOS Gatekeeper 会打上隔离属性导致弹窗提示“已损坏或无法验证”。拖入应用程序后执行一次以下命令即可正常打开：
> ```bash
> xattr -cr /Applications/GravityHub.app
> ```

### 方式二：本地从源码构建桌面端与 `ghub` CLI
```bash
git clone https://github.com/gravityhub-app/gravityhub.git
cd gravityhub
npm install
npm run typecheck
npm run build
cargo test --manifest-path src-tauri/Cargo.toml --lib --locked
cargo test --manifest-path cli/Cargo.toml --locked
npm run tauri build
cargo build --manifest-path cli/Cargo.toml --release --locked
```

### 方式三：使用 `ghub` CLI 与安装 Agent Skill
```bash
ghub doctor --json
ghub quota --json
ghub usage --cycle --json
ghub family board --json
```
将 [`skills/gravityhub/SKILL.md`](skills/gravityhub/SKILL.md) 拷贝到您的 AI 编程助手技能目录（如 `~/.gemini/config/skills/gravityhub/` 或 `~/.agents/skills/gravityhub/`），即可直接用自然语言查询配额、费用或安全调度窗口。

### 方式四：部署家庭组治理（Cloudflare Workers + D1 或内置 SQLite）
完整指南请参阅 [docs/SELF_HOSTING.md](docs/SELF_HOSTING.md) 与 [`deploy/cloudflare-worker/README.md`](deploy/cloudflare-worker/README.md)：

```powershell
# Windows PowerShell
cd deploy/cloudflare-worker
.\deploy.ps1
```

```bash
# macOS / Linux
cd deploy/cloudflare-worker
chmod +x deploy.sh && ./deploy.sh
```

若不想注册任何云平台，可在应用内「家庭组」页面开启 **「本机内嵌服务端（零云账号）」**，即可使用内置 SQLite 运行完整家庭组协议。

---

## 文档导航与社区规范

| 文档 | 说明 |
| :--- | :--- |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | 进程拓扑、Protobuf v2 精确核算流水线、加密体系与零代理边界 |
| [docs/SELF_HOSTING.md](docs/SELF_HOSTING.md) | 源码编译、自定义 OAuth 客户端、Cloudflare D1 部署与 SLSA 验签 |
| [CONTRIBUTING.md](CONTRIBUTING.md) | 本地开发环境、架构红线与 Pull Request 自检清单 |
| [SECURITY.md](SECURITY.md) | 安全威胁模型、加密保障与漏洞私密上报渠道 |
| [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) | 社区行为准则（Contributor Covenant v2.1） |
| [CHANGELOG.md](CHANGELOG.md) | 版本更新日志 |

---

## 免责声明与合规说明

GravityHub 为独立开源的本地工作区管理与只读数据统计工具，与 Google LLC 无任何隶属、背书或赞助关系。使用者应自行确保遵守所有相关服务条款与组织使用规范。本开源仓库不包含任何请求转发网关、协议模拟或二进制修改代码。

## 开源协议

基于 [Apache License 2.0](LICENSE) 协议开源。
