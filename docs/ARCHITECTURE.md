# GravityHub Architecture

This document describes the internal design, process boundaries, cryptographic primitives, and accounting pipeline of the **GravityHub Zero-Proxy Open-Source Edition**.

---

## 1. Core Design Principles

1. **Zero-Proxy, Compliance-First**: GravityHub is strictly a local workspace orchestrator and read-only telemetry hub. It contains no HTTP/SSE request relay, no token-forwarding proxy, and no binary patching logic.
2. **Local-First Persistence**: All credentials, TOTP secrets, usage ledgers, and family governance state live under `~/.gravityhub/` (`paths::gravityhub_dir()`).
3. **Zero Hardcoded OAuth Secrets**: No OAuth `client_secret` is embedded in the source code or compiled release artifacts.

---

## 2. Process & IPC Topology

```mermaid
flowchart TB
    subgraph Frontend["WebView / Browser UI (React 18 + Vite)"]
        App["App.tsx + Pages"]
        API["src/api.ts (Tauri IPC / Loopback / Preview Fallback)"]
    end

    subgraph Backend["Rust Core (Tauri v2 + tokio + axum)"]
        IPC["Tauri Command Handler (src-tauri/src/lib.rs)"]
        Bridge["Loopback HTTP Bridge (127.0.0.1:3428, http_bridge.rs)"]
        Daemon["Background Watchdog & Failover Loop (daemon.rs)"]
        Instances["Multi-Window & Slot Manager (instances.rs)"]
        Usage["Protobuf & SQLite Accounting Engine (usage_tracker.rs)"]
        Sync["E2EE Peer / KV Sync (peer_sync.rs)"]
        Family["Family Client & Built-in SQLite Server (family_sync.rs, family_server.rs)"]
    end

    App --> API
    API -->|Desktop Tauri Runtime| IPC
    API -->|Local Companion / Orca Plugin| Bridge
    IPC --> Daemon
    IPC --> Instances
    IPC --> Usage
    IPC --> Sync
    IPC --> Family
    Bridge --> Family
```

### Runtime Modes
- **Desktop Tauri v2 Mode**: The React UI invokes Rust commands directly via `@tauri-apps/api/core` (`invoke`).
- **Loopback HTTP Bridge (`127.0.0.1:3428`)**: Used by local companion integrations (such as `orca-plugin`) to read status, trigger slot actions, or access the local family ledger.
- **Browser Preview Mode**: When opened in a standard browser without Tauri (`!isTauriRuntime()`), `src/api.ts` serves deterministic synthetic demo snapshots (`*@example.dev`) so UI contributors can iterate without backend setup.

---

## 3. Multi-Window Isolation & Antigravity 2.40+ Unified Sync

Antigravity 2.40+ introduced unified OAuth session files under `~/.gemini/` (such as `jetski-standalone-oauth-token` and `jetski-standalone-oauth-token-unified*`), which can override OS credential store updates if left stale.

- **Primary Window (`primary`)**:
  - Updates OS credential entries atomically (`CredWriteW` on Windows via `credential.rs`, Keychain operations on macOS).
  - Synchronizes and cleans stale `jetski-standalone-oauth-token-unified*` files to prevent old sessions from shadowing a newly switched account.
- **Isolated Secondary Slots (`slot-1`, `slot-2`, ...)**:
  - Stored under `~/.antigravity_instances/<slot_id>/home` (`paths::instances_root_dir()`), overriding `USERPROFILE` / `HOME` per process.
  - `paths::real_home_dir()` resolves the true user home even when GravityHub itself is invoked inside an isolated slot environment.
  - Preserves shared conversation links and synchronizes active trajectories via `LoadTrajectory`.
- **Turn-Safe Failover Gating (`daemon.rs`)**:
  - Monitors remaining quota windows (`5h` / `7d`) and live generation state (`busy`).
  - Failover is suppressed while a turn is actively streaming and requires consecutive threshold confirmations before switching.

---

## 4. Reset-Cycle Exact Token Accounting (`v2`)

The accounting subsystem (`src-tauri/src/usage_tracker.rs` and `src-tauri/src/model_registry.rs`) inspects local conversation databases (`conversations/*.db`) without mutating upstream files:

1. **Read-Only Multi-Source Discovery**:
   - Opens databases with `OpenFlags::SQLITE_OPEN_READ_ONLY`.
   - Scans Antigravity desktop, CLI, IDE, ACP, Orca sessions, and `~/.antigravity_instances/` slots.
   - Deduplicates discovered paths with `std::fs::canonicalize` so Windows directory junctions are never counted twice.
2. **Protobuf Binary Frame Decoding**:
   - Reads official `input_tokens` (`uf` Tag 2) directly without adding system prompt length a second time.
   - Extracts `tok_cache_write` (`uf` Tag 4) alongside `tok_cache_read`, `tok_in`, and `tok_out` (already inclusive of thinking tokens).
   - Inspects `GenerationReference` (Tag 20) inside `steps` to detect inherited steps (`foreign_steps`) from forked parent sessions and exclude them from re-billing.
   - Binds exact per-step creation timestamps for accurate local calendar-day and reset-cycle attribution.
3. **Tiered Model Naming & Pricing (`model_registry.rs`)**:
   - Maps internal Orchestrator/Worker placeholders back to tiered labels (`Gemini 4 Carbon`, `Gemini 4 Argon`, `Gemini 4 Neon`, `Gemini 4 Hydrogen`).
   - Aligns unit rates (`rate_in`, `rate_out`, `rate_cr`, cache write) with `cc-switch` v4.0.55 (`version = 2`), stored in `~/.gravityhub/usage.db`.

---

## 5. Cryptography & Credential Isolation

| Artifact | Path | Protection |
| :--- | :--- | :--- |
| Account Vault | `~/.gravityhub/vault.enc` | `AES-256-GCM` encrypted with local machine key (`~/.gravityhub/vault.key`) |
| 2FA / TOTP Vault | `~/.gravityhub/totp_vault.enc` | `AES-256-GCM` encrypted at rest (`totp_store.rs`) |
| E2EE Personal Sync | LAN / Self-Hosted KV | Client-side `GHS1` encrypted envelope (`peer_sync.rs`); sync codes are decoupled from family tokens |
| Family Member Tokens | `~/.gravityhub/family.json` | Scoped exclusively to `/v1/family/*`; zero access to `vault.enc` or `SYNC_KV` |
| OAuth Client Discovery | Runtime Env / Config / Local App | Resolved dynamically via `GRAVITYHUB_OAUTH_CLIENT_ID`, `GRAVITYHUB_OAUTH_CLIENT_SECRET`, `config.json`, or read-only bundle scan (`google_api.rs`) |

---

## 6. Self-Hosted Family Governance Ledger

Both the **Cloudflare Workers + D1** backend (`deploy/cloudflare-worker/worker.js`) and the **Built-in SQLite Family Server** (`src-tauri/src/family_server.rs`, `~/.gravityhub/family_server.db`) implement the identical `/v1/family/*` protocol across 10 relational tables (`migrations/0001_family_init.sql`):

- **Monotonic High-Water Locking**: `family_pool_watermarks` tracks `MAX()` reported usage and remaining pool checkpoints per reset cycle so client disconnects or clock skew cannot roll back accounted usage.
- **Drop Snapshots & Solo-Rate Auditing**: `family_drop_snapshots` and `family_solo_samples` correlate sudden pool drops against active member heartbeats to surface unattributed quota drops transparently.
- **Invite & Onboarding Flow**: One-time `GHFAM1.<payload>` invite codes embed only group metadata, endpoint URL, and hashed verification references—never personal OAuth tokens.
- **Automated Webhooks**: Dispatches threshold, offline, and reset alerts to DingTalk, Feishu/Lark, WeCom, Telegram, Discord, or generic JSON endpoints.
