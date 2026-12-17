<div align="center">

<img src="public/icon.png" width="84" alt="GravityHub Logo" />

# GravityHub

**Local-First, Zero-Proxy Workspace Orchestrator & Exact Token Accounting Hub for Antigravity**

[![License](https://img.shields.io/badge/License-Apache--2.0-blue.svg)](LICENSE)
[![CI](https://github.com/gravityhub-app/gravityhub/actions/workflows/ci.yml/badge.svg)](https://github.com/gravityhub-app/gravityhub/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/gravityhub-app/gravityhub?label=Release)](https://github.com/gravityhub-app/gravityhub/releases)
[![Built with Tauri v2](https://img.shields.io/badge/Tauri-v2-24C8DB?logo=tauri&logoColor=white)](https://v2.tauri.app/)
[![Rust + React](https://img.shields.io/badge/Stack-Rust%20%2B%20React%20%2B%20TypeScript-orange.svg)](#architecture)

[English](README.md) | [简体中文](README_CN.md) | [Architecture](docs/ARCHITECTURE.md) | [Self-Hosting](docs/SELF_HOSTING.md)

</div>

---

## Why GravityHub?

Managing multiple legitimate Antigravity accounts across desktop windows, CLI sessions, and shared family/team plans comes with sharp edges: overlapping OS credential stores, stale unified sessions in Antigravity 2.40+, inaccurate token/cost calculators that double-count system prompts or forked conversations, and no built-in way for shared plans to track fair quota consumption.

**GravityHub** solves these problems cleanly from first principles — built with **Tauri v2 + Rust + React**, encrypted locally with **AES-256-GCM**, and strictly committed to a **Zero-Proxy, Compliance-First** architecture.

---

## Visual Tour (Light & Dark Themes)

> All screenshots below are captured directly from the clean-room open-source build using 100% synthetic demo data (`*@example.dev`).

<table>
  <tr>
    <td width="50%" align="center">
      <strong>Workspace Orchestrator (Light)</strong><br />
      <img src="docs/images/workspace-en-light.png" alt="GravityHub Workspace Light Theme" />
    </td>
    <td width="50%" align="center">
      <strong>Workspace Orchestrator (Dark)</strong><br />
      <img src="docs/images/workspace-en-dark.png" alt="GravityHub Workspace Dark Theme" />
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <strong>Reset-Cycle Token Accounting (Dark)</strong><br />
      <img src="docs/images/usage-reset-en-dark.png" alt="GravityHub Reset-Cycle Usage Dark Theme" />
    </td>
    <td width="50%" align="center">
      <strong>7-Day Usage &amp; Model Breakdown (Light)</strong><br />
      <img src="docs/images/usage-en-light.png" alt="GravityHub Usage 7-Day Light Theme" />
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <strong>Self-Hosted Family Governance (Dark)</strong><br />
      <img src="docs/images/family-board-en-dark.png" alt="GravityHub Family Governance Dark Theme" />
    </td>
    <td width="50%" align="center">
      <strong>Zero-Proxy Settings &amp; E2EE Sync (Light)</strong><br />
      <img src="docs/images/settings-oss-en-light.png" alt="GravityHub Settings Light Theme" />
    </td>
  </tr>
</table>

> **Native Bilingual UI (`English` / `简体中文`)**: Automatically follows your OS locale on first launch, with instant in-app switching across the titlebar, system tray popover, and Settings without interrupting running windows.

---

## Core Pillars

### 1. Zero-Proxy ToS-First Design
- **No API Relay, No Binary Patching**: GravityHub never runs an HTTP request relay over internal Google endpoints, never extracts OAuth tokens for external forwarding, and never modifies official Antigravity binaries.
- **Zero Hardcoded Secrets**: No OAuth `client_secret` is embedded in source code or releases. Credentials resolve dynamically from `GRAVITYHUB_OAUTH_CLIENT_ID` / `GRAVITYHUB_OAUTH_CLIENT_SECRET`, `~/.gravityhub/config.json`, or read-only discovery from your locally installed official Antigravity client.
- **Local Vault (`AES-256-GCM`)**: Account credentials and TOTP 2FA vaults are encrypted at rest in `~/.gravityhub/vault.enc` and `~/.gravityhub/totp_vault.enc` with per-machine keys.

### 2. Multi-Window Isolation & Antigravity 2.40+ Unified Sync
- **Primary + Isolated Secondary Windows**: Atomically updates the primary OS credential entry (`CredWriteW` on Windows / Keychain on macOS) and cleans stale Antigravity 2.40+ unified session files (`jetski-standalone-oauth-token-unified*`) to prevent credential shadowing.
- **In-Place Hot-Switch & Turn-Safe Failover Gating**: Secondary isolated slots (`~/.antigravity_instances/`) preserve directory links and sync active trajectories via `LoadTrajectory`. Auto-failover triggers only below configurable quota thresholds (default 8% / 2% for Ultra) and never interrupts an active conversation turn.

### 3. Reset-Cycle Exact Token Accounting (`v2`)
- **Read-Only SQLite Inspection**: Scans `conversations/*.db` across desktop, CLI, IDE, ACP, Orca sessions, and isolated instances in strict `SQLITE_OPEN_READ_ONLY` mode with `std::fs::canonicalize` deduplication (prevents Windows junction double-counting).
- **Exact Protobuf Attribution**:
  - Reads official `input_tokens` directly without double-counting system context.
  - Parses `tok_cache_write` alongside `tok_cache_read`, `tok_in`, and `tok_out` (which already includes thinking tokens).
  - Deduplicates inherited steps in forked sessions via `GenerationReference` protobuf metadata (`foreign_steps`) and binds exact step timestamps.
  - Restores tiered Orchestrator/Worker model labels (`Gemini 4 Carbon / Argon / Neon / Hydrogen`) and aligns unit pricing with `cc-switch` v4.0.55.

### 4. Self-Hosted Family Governance & E2EE Sync
- **Zero-Cloud or Zero-Cost Cloud**: Run the `/v1/family/*` governance ledger on **Cloudflare Workers + D1** (free tier: 100k writes/day, 5M reads/day) or directly inside GravityHub's **built-in local SQLite server** (`~/.gravityhub/family_server.db`).
- **Tamper-Resistant Monotonic Accounting**: Uses `MAX()` high-water marks per reset cycle, intersection tracking across shared quotas, and automated Webhook alerts for DingTalk, Feishu/Lark, WeCom, Telegram, and Discord.
- **E2EE Personal Sync (`GHS1`)**: Client-side encrypted state bundles (`GHS1` envelope) keep multi-device accounts and `usage.db` history synchronized across Windows and macOS via LAN or self-hosted Cloudflare KV.

### 5. Native CLI (`ghub`) & Official Agent Skill
- **Zero-Proxy Companion CLI (`ghub`)**: Inspect live quota pools, running slots, reset-cycle token accounting (`ghub usage --cycle --json`), family ledgers, and run diagnostics (`ghub doctor`) straight from any terminal or automation script.
- **Agent-Ready Skill (`skills/gravityhub/SKILL.md`)**: Ready-to-install skill manifest with built-in read-only/confirmation guardrails so coding agents (Antigravity, Claude Code, Codex, Cursor) can inspect usage and orchestrate workspaces safely.

---

## Architecture

```mermaid
flowchart LR
    UI["React + TypeScript UI (Vite)"] -->|Tauri IPC / Loopback :3428| Core["Rust Core Daemon (tokio + axum)"]
    Core --> Vault["AES-256-GCM Vault (~/.gravityhub/vault.enc)"]
    Core --> Creds["OS Credential Store & Isolated Profiles"]
    Core -->|Read-Only SQLite| DBs["Antigravity / CLI / ACP / Orca DBs"]
    Core --> UsageDB["Local Accounting Store (usage.db)"]
    Core -->|E2EE GHS1 Envelope| Sync["Self-Hosted Cloudflare Worker (KV / D1)"]
    Core -->|LAN / Tailscale HTTP| BuiltinFamily["Built-in SQLite Family Server"]
```

Deep dive into internals, cryptographic boundaries, and protobuf decoding in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

---

## Objective Comparison

| Dimension | GravityHub (OSS) | Traditional API Relay Tools | Manual Profile Switching |
| :--- | :--- | :--- | :--- |
| **Transport Model** | **Zero-Proxy** (official client & CLI only) | Local/remote HTTP reverse transport | Official client only |
| **Hardcoded OAuth Secrets** | **None** (BYO or local client discovery) | Often embedded | N/A |
| **Antigravity 2.40+ Unified Sync** | **Native handling** (prevents session shadowing) | N/A | Manual file cleanup |
| **Forked Session Deduplication** | **Protobuf `GenerationReference` exact dedup** | Usually double-counted | None |
| **Cache Write & Tiered Models** | **Full `tok_cache_write` + Carbon/Argon/Neon/Hydrogen** | Partial / generic mapping | None |
| **Family Quota Governance** | **Built-in SQLite + Cloudflare D1 (Free Tier)** | None or paid SaaS | Spreadsheet |
| **Supply Chain Verification** | **SLSA Build Provenance + `SHA256SUMS.txt`** | Varies | N/A |

---

## Self-Hosting & Quick Start

### Option A: Prebuilt Releases & One-Line `ghub` CLI Install (Verified with SLSA Provenance)

**One-line `ghub` CLI install (auto-verifies `SHA256SUMS.txt`):**
```bash
# macOS (Universal arm64/x86_64) — add GHUB_INSTALL_SKILL=1 to also install the Agent Skill
curl -fsSL https://raw.githubusercontent.com/gravityhub-app/gravityhub/main/scripts/install-ghub.sh | sh
```
```powershell
# Windows (PowerShell 5.1 / 7+) — add $env:GHUB_INSTALL_SKILL='1'; before | iex for the Agent Skill
irm https://raw.githubusercontent.com/gravityhub-app/gravityhub/main/scripts/install-ghub.ps1 | iex
```

**Desktop installers:** Download Windows NSIS installers (`.exe`) and macOS Universal bundles (`.dmg` / `.app.tar.gz`) from [GitHub Releases](https://github.com/gravityhub-app/gravityhub/releases), then verify checksums and build provenance:

```bash
sha256sum -c SHA256SUMS.txt
gh attestation verify <artifact-file> --repo gravityhub-app/gravityhub
```

> [!NOTE]
> **macOS First-Launch Tip (Open-Source Ad-Hoc Signed Build)**: Because public open-source releases do not embed a paid Apple Developer notarization certificate yet, macOS Gatekeeper may show `"damaged or cannot be verified"` on first launch after browser download. Clear the quarantine flag once:
> ```bash
> xattr -cr /Applications/GravityHub.app
> ```

### Option B: Desktop + CLI (`ghub`) Build from Source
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

### Option C: Using `ghub` CLI & Agent Skill
```bash
ghub doctor --json
ghub quota --json
ghub usage --cycle --json
ghub family board --json
```
Copy [`skills/gravityhub/SKILL.md`](skills/gravityhub/SKILL.md) into your AI coding agent's skills directory (e.g. `~/.gemini/config/skills/gravityhub/` or `~/.agents/skills/gravityhub/`).

### Option D: Self-Hosted Family Governance (Cloudflare Workers + D1 or Built-in SQLite)
See [docs/SELF_HOSTING.md](docs/SELF_HOSTING.md) and [`deploy/cloudflare-worker/README.md`](deploy/cloudflare-worker/README.md) for the full 30-second setup:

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

Prefer zero cloud accounts? Open **Family** inside GravityHub and enable the **Built-in Local SQLite Server** for LAN or Tailscale/ZeroTier teams.

---

## Documentation & Community

| Document | Purpose |
| :--- | :--- |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | Process topology, Protobuf v2 accounting, cryptography, and Zero-Proxy guarantees |
| [docs/SELF_HOSTING.md](docs/SELF_HOSTING.md) | Source builds, custom OAuth setup, Cloudflare D1 deployment, and artifact verification |
| [CONTRIBUTING.md](CONTRIBUTING.md) | Development setup, architectural boundaries, and PR checklist |
| [SECURITY.md](SECURITY.md) | Threat model, cryptographic guarantees, and private vulnerability reporting |
| [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) | Community standards (Contributor Covenant v2.1) |
| [CHANGELOG.md](CHANGELOG.md) | Release history and notable engineering changes |

---

## Disclaimer & Compliance Notice

GravityHub is an independent, community-driven local workspace management and read-only telemetry tool. It is **not** affiliated with, endorsed by, or sponsored by Google LLC. Users are solely responsible for complying with all applicable service terms, rate limits, and organizational policies. This repository intentionally excludes any API relay, request forwarding, or binary modification capabilities.

## License

Licensed under the [Apache License 2.0](LICENSE).
