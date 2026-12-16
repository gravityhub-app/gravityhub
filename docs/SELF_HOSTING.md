# Self-Hosting & Build Guide

This guide covers building GravityHub from source, configuring custom OAuth desktop clients, self-hosting the Family Governance & E2EE Sync backend, and verifying official release artifacts.

---

## 1. Building Desktop Binaries from Source

### Prerequisites
- **Node.js**: 20+ (`npm`)
- **Rust**: Stable toolchain (`cargo`, `rustfmt`, `clippy`)
- **Tauri v2 System Dependencies**:
  - **Windows**: Microsoft Visual Studio C++ Build Tools + WebView2 (preinstalled on Windows 10/11).
  - **macOS**: Xcode Command Line Tools (`xcode-select --install`).
  - **Linux (Debian / Ubuntu)**:
    ```bash
    sudo apt-get update
    sudo apt-get install -y --no-install-recommends \
      libwebkit2gtk-4.1-dev \
      libayatana-appindicator3-dev \
      librsvg2-dev \
      libgtk-3-dev \
      libssl-dev \
      pkg-config \
      build-essential \
      patchelf
    ```

### Build & Test Commands
```bash
git clone https://github.com/gravityhub-app/gravityhub.git
cd gravityhub

# 1. Install frontend dependencies & verify TypeScript + Vite bundle
npm install
npm run typecheck
npm run build

# 2. Run Rust unit tests (Zero-Proxy clean-room suite & native CLI)
cargo test --manifest-path src-tauri/Cargo.toml --lib --locked
cargo test --manifest-path cli/Cargo.toml --locked

# 3. Package native desktop installer (NSIS / DMG / AppImage / DEB) & standalone ghub CLI
npm run tauri build
cargo build --manifest-path cli/Cargo.toml --release --locked
```

### Installing the `ghub` CLI & Official Agent Skill
- **macOS (one-line SHA-256 verified install)**: `curl -fsSL https://raw.githubusercontent.com/gravityhub-app/gravityhub/main/scripts/install-ghub.sh | sh`
- **Windows PowerShell (one-line SHA-256 verified install)**: `irm https://raw.githubusercontent.com/gravityhub-app/gravityhub/main/scripts/install-ghub.ps1 | iex`
- **Desktop macOS quarantine tip**: If Gatekeeper flags the unsigned `.app` after downloading `.dmg` in a browser, run `xattr -cr /Applications/GravityHub.app` once.
- Or download `ghub-windows-x86_64.exe` / `ghub-macos-universal.tar.gz` manually from [GitHub Releases](https://github.com/gravityhub-app/gravityhub/releases).
- Copy [`skills/gravityhub/SKILL.md`](../skills/gravityhub/SKILL.md) into `~/.gemini/config/skills/gravityhub/` or `~/.agents/skills/gravityhub/` (or pass `GHUB_INSTALL_SKILL=1` to the install script).

> [!NOTE]
> `tauri::generate_context!()` expects `dist/` to exist when running `cargo check` or `cargo test` directly. Always run `npm run build` at least once before running Rust test commands.

---

## 2. OAuth Client Resolution (Zero Hardcoded Secrets)

GravityHub never embeds an OAuth `client_secret` in source code or binaries. At runtime, `google_api.rs` resolves the Google OAuth desktop client in this order:

1. **Environment variables** (runtime or compile-time):
   - `GRAVITYHUB_OAUTH_CLIENT_ID`
   - `GRAVITYHUB_OAUTH_CLIENT_SECRET`
2. **Application Settings (`~/.gravityhub/config.json`)**:
   - Configure inside the desktop UI under **Settings -> Google OAuth Client (Optional)**.
3. **Read-Only Local Antigravity Discovery**:
   - Automatically inspects your locally installed official Antigravity application bundle in read-only mode.

---

## 3. Self-Hosted Family Governance & E2EE Sync

GravityHub provides two zero-server-cost options for running the `/v1/family/*` governance ledger and `GHS1` personal sync relay.

### Option A: Cloudflare Workers + D1 / KV (Free Tier)

The template in `deploy/cloudflare-worker/` runs comfortably within Cloudflare's permanent free tier (100,000 writes/day and 5,000,000 reads/day on D1):

- Bind **`SYNC_KV`** only: Enables zero-knowledge `GHS1` multi-device personal sync.
- Bind **`FAMILY_DB`** (D1) only: Enables the Family Governance dashboard, `MAX()` high-water locking, drop attribution, and 10-minute Cron health checks.
- Bind **both**: Combines both capabilities while physically isolating member tokens from `SYNC_KV`.

#### 30-Second CLI Deployment
**Windows (PowerShell):**
```powershell
cd deploy/cloudflare-worker
.\deploy.ps1
```

**macOS / Linux:**
```bash
cd deploy/cloudflare-worker
chmod +x deploy.sh && ./deploy.sh
```

The script logs into Wrangler, provisions `gravityhub-family` (D1), applies `migrations/0001_family_init.sql`, generates a random `FAMILY_DEPLOY_SECRET`, and deploys `worker.js`.

#### Pure Web Console Deployment (No CLI)
1. Create a new Cloudflare Worker and paste the contents of `deploy/cloudflare-worker/worker.js`.
2. Create a D1 database named `gravityhub-family` under **Storage & Databases -> D1**.
3. Bind the D1 database to the Worker using variable name `FAMILY_DB`.
4. (Optional) Add `FAMILY_DEPLOY_SECRET` under **Settings -> Variables and Secrets** to restrict group creation.
5. On first request to `/v1/family/*`, the schema initializes idempotently.

### Option B: Built-in Local SQLite Server (Zero Cloud Accounts)

If you prefer not to register any cloud service:
1. Open the **Family** tab inside GravityHub.
2. Enable **Built-in Local SQLite Server** (`~/.gravityhub/family_server.db`).
3. Share your LAN or Tailscale/ZeroTier endpoint with family members, or click **Copy 1-Click Agent Config** to let your local coding agent configure rules and Webhooks automatically.

### Supported Webhook Destinations
Configure any Webhook URL in Family Rules; GravityHub automatically formats payloads based on host:
- **DingTalk**: `oapi.dingtalk.com`
- **Feishu / Lark**: `open.feishu.cn` / `open.larksuite.com`
- **WeCom**: `qyapi.weixin.qq.com`
- **Telegram**: `api.telegram.org`
- **Discord**: `discord.com/api/webhooks`
- **Generic JSON**: Any other HTTPS endpoint receives `{ source, title, text, meta, timestamp }`.

---

## 4. Verifying Official Release Artifacts

Every tagged release (`v*.*.*`) published via `.github/workflows/release.yml` includes SHA-256 checksums and SLSA Build Provenance attestations (`actions/attest-build-provenance@v2`).

```bash
# Verify SHA-256 integrity
sha256sum -c SHA256SUMS.txt

# Verify GitHub SLSA Build Provenance
gh attestation verify GravityHub-*.exe --repo gravityhub-app/gravityhub
```

On Windows PowerShell:
```powershell
Get-FileHash .\GravityHub-*.exe -Algorithm SHA256
```

Compare the lowercase hash against `SHA256SUMS.txt` attached to the release.
