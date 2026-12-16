---
name: gravityhub
description: >-
  GravityHub local workspace orchestrator & exact token accounting CLI/API skill (`ghub`).
  Use when checking Antigravity account quotas, diagnosing running desktop/isolated slots,
  querying reset-cycle or single-day token/cost accounting (`usage.db`), checking self-hosted
  family governance ledgers, triggering E2EE peer sync, or safely switching an account slot.
  当用户提到 GravityHub、ghub、查看配额、重置周期 Token 统计、切号副窗、家庭组账本或诊断 ~/.gravityhub 状态时使用。
---

# GravityHub Agent Skill (`ghub` & Local API)

> **Compliance & Safety Boundary (Zero-Proxy, Local-First)**
> - Never inspect, print, copy, or exfiltrate `~/.gravityhub/vault.enc`, `vault.key`, OAuth `refresh_token` (`1//...`), or raw 2FA secrets.
> - Read-only telemetry commands (`status`, `accounts`, `quota`, `slots`, `usage`, `requests`, `family board`, `sync info`, `doctor`) are safe to run immediately.
> - **Mutating commands** (`switch`, `family sync`, `sync run`) require explicit user intent; **do not** force-kill running Antigravity desktop windows on your own.

---

## 1. Execution Priority (`ghub` CLI First, `:3428` HTTP Fallback)

1. **Preferred**: Use the native console binary `ghub` with `--json` for machine-readable structured output.
   - Override daemon URL if needed via `--url http://127.0.0.1:3428` or `GRAVITYHUB_URL`.
   - Binary locations & one-line installers (if missing):
     - Windows one-line install: `irm https://raw.githubusercontent.com/gravityhub-app/gravityhub/main/scripts/install-ghub.ps1 | iex` (default install dir `%LOCALAPPDATA%\GravityHub\bin\ghub.exe` or desktop install directory)
     - macOS one-line install: `curl -fsSL https://raw.githubusercontent.com/gravityhub-app/gravityhub/main/scripts/install-ghub.sh | sh`
     - Cargo source fallback: `cargo run --manifest-path cli/Cargo.toml -- ...`
2. **Fallback**: If `ghub` is not in `PATH`, call the local loopback HTTP bridge directly (`http://127.0.0.1:3428/api/...`). On Windows PowerShell 5.1, always use `curl.exe` (never bare `curl` / `Invoke-WebRequest` without `-UseBasicParsing`).

---

## 2. Core Workflows

### A. Quick Health & Environment Diagnostics
```bash
ghub doctor --json
ghub status --json
```
- Confirms daemon reachability (`/api/health`), active primary account, healthy/total account ratio, active desktop slots, `~/.gravityhub/` file integrity (`vault.enc`, `config.json`, `usage.db`, `family.json`), active conversation locks, and available app updates.

### B. Quota & Account Pool Inspection
```bash
# Cached fast read
ghub quota --json

# Force live Google quota check first
ghub quota --refresh --json
```
- Returns accounts ranked by `sort_score` along with `plan_tier` (`ULTRA_20X`, `ULTRA_5X`, `PRO`, `FREE`), `tos_status`, `quota_5h`, `quota_7d`, `quota_claude`, `quota_argon`, `model_count`, and active `active_slot`.

### C. Reset-Cycle & Single-Day Exact Token Accounting (`v2`)
```bash
# Exact per-account reset-cycle consumption (deduplicated across desktop/CLI/ACP/Orca + forked GenerationReference)
ghub usage --cycle --json

# Specific natural calendar day (local timezone)
ghub usage --day 2026-12-16 --json

# Last N days, optionally filtered by account
ghub usage --days 7 --account alex@example.dev --json

# Recent individual request records with TTFT & throughput
ghub requests --limit 30 --json
```

### D. Desktop Slots & Safe Account Switching
```bash
# Inspect primary + isolated secondary slots and live conversation locks
ghub slots --json
```
- Only run a switch when explicitly requested by the user:
```bash
ghub switch slot-1 alex@example.dev
# Optional flags:
#   --no-restart   Update slot credentials without restarting the primary window
#   --force        Bypass busy-turn guard only if user explicitly confirms
```

### E. Self-Hosted Family Governance & E2EE Peer Sync
```bash
# Check configured family groups & active quota board
ghub family state --json
ghub family board --json

# Trigger monotonic high-water ledger sync (when asked)
ghub family sync --json

# Check E2EE cross-device sync info or run sync
ghub sync info --json
ghub sync run --json
```
- For self-hosting the optional Cloudflare Workers + D1 family backend (`100k writes/day` free tier) or built-in local SQLite server, inspect `deploy/cloudflare-worker/README.md` or `docs/SELF_HOSTING.md` in the GravityHub repository.

---

## 3. Loopback HTTP Endpoint Reference (Fallback)

| Action | Method & Endpoint |
| :--- | :--- |
| Health & version | `GET http://127.0.0.1:3428/api/health` |
| Accounts & quota matrix | `GET http://127.0.0.1:3428/api/accounts` |
| Refresh live quotas | `POST http://127.0.0.1:3428/api/refresh_quotas` |
| Running desktop/slot instances | `GET http://127.0.0.1:3428/api/agy/instances` |
| Switch slot account | `POST http://127.0.0.1:3428/api/agy/switch` |
| Reset-cycle accounting report | `GET http://127.0.0.1:3428/api/usage/cycles?mode=per_account` |
| Window/day usage summary | `GET http://127.0.0.1:3428/api/usage/summary?days=7` |
| Recent step/request logs | `GET http://127.0.0.1:3428/api/usage/requests?limit=50` |
| Family state & board | `GET http://127.0.0.1:3428/api/family/state` / `board` |
| Trigger family / peer sync | `POST http://127.0.0.1:3428/api/family/sync` / `peer_sync/run` |
