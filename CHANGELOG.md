# Changelog

All notable changes to GravityHub will be documented in this file.

## [0.4.7] - 2026-12-30

### Fixed & Improved
- **Fine-Grained `.gemini/config` & Theme Plugin Hardlink Isolation**: Stopped whole-directory linking of `.gemini/config`; safely detaches legacy Junctions/symlinks without touching targets (zero `remove_dir_all`), creates real `config/` and `plugins/` directories, materializes theme plugins (containing `themes/`) via real directories + hard links (with copy fallback across volumes), keeps non-theme plugins linked, and skips lock/backup/remote sync state files (`config.json.bak*`, `config.json.tmp`, `.remote_plugin_sync_state.lock`, `remote_plugin_sync_state.json*`).
- **Per-Window Standalone `config.json`**: Copies `config.json` once from the primary home when absent and never links or overwrites it, eliminating cross-window settings bleed and write contention.
- **One-Time Locale & Appearance Preference Inheritance**: Moved `hubSurfaceBackgroundColor` out of overwrite layout keys and introduced an insert-if-missing tier for 11 locale/appearance keys (`agy.locale`, `agy.i18n.autoLocaleBannerDismissed`, `theme-preset-light`, `theme-preset-dark`, `jetski.pluginThemePresetCache.v1`, `hubSurfaceBackgroundColor`, `jetski.fontSize`, `jetski.contrast`, `jetski.typeface`, `jetski.seasonalTouches.enabled`, `zoomLevel`). Rewrites `file:///` plugin theme cache URIs to the slot's home (case-insensitive Windows drive letters, `%3A`, `%20`, and macOS `/Users/...`) without clobbering customized slot choices.

## [0.4.6] - 2026-12-30

### Fixed & Improved
- **Native Same-Account Multi-Window (`Ctrl+Shift+N` / `File -> New Window`)**: When a target slot already has an active running PID, `open_same_account_window` sends native Win32 `SendInput` `Ctrl+Shift+N` on Windows (zero PowerShell subprocess) and clicks `File -> New Window` via `osascript` on macOS (fallback `Cmd+Shift+N`) instead of spawning ignored `--new-window` flags under Electron `requestSingleInstanceLock()`.
- **HTTP 200 `loadCodeAssist` `ineligibleTiers` Detection**: Accurately detects `VALIDATION_REQUIRED` (with `validationUrl`), `UNSUPPORTED_LOCATION` (even alongside `paidTier`), and `TOS`/`SUSPEND` returned inside HTTP 200 `loadCodeAssist` JSON bodies; preserves status/reason/URL across quota fetches, `probe_account_tos`, OAuth login, and pasted callback imports. Excluded `unsupported_location` from scheduling, polling, slow refreshes, and healthy pools, and stopped `recheck_single_account` from falsely reporting `ok`.
- **Restricted Account Guard Modal & Built-In Exit-IP Check**: Intercepts launch/switch/OAuth import for restricted accounts with direct verification/country-association-form/appeal links, inline single-account exit-IP checking (`api.testAccountProxy`), single-account read-only recheck (`重新检测`), and optional force-launch action.

## [0.4.5] - 2026-12-25

### Fixed & Improved
- **Fixed macOS Isolated Sub-Window "Continue with Google" Sign-In Prompt**: Injected `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1` alongside `SSH_CONNECTION` in all isolated sub-window and CLI slot launch paths (`launch_new_slot`, `restart_slot_antigravity_app`, `open_same_account_window`, `prepare_cli_slot_in`). Newer Antigravity 2.40+ builds probe `probeDarwinKeychainUnlocked()` on macOS and ignore `SSH_CONNECTION` whenever the login keychain is unlocked; `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1` unconditionally enforces slot-local file token loading on macOS, Windows, and Linux.
- **Fixed `acc-*` Isolated Slot Daemon Discovery**: Updated `merge_hub_daemon_files` to scan both `acc-*` and legacy `slot-*` directories under `~/.antigravity_instances/` so live `language_server` email verification and active session counts work reliably on v0.4.0+ dedicated account slots.
- **Primary Window Close with Confirmation Modal**: Added a close button with an explicit confirmation modal (including a busy-session warning when conversations are running) to the official Primary Window card in Workspace, terminating only the primary window and its own `language_server` without affecting sub-windows.

## [0.4.4] - 2026-12-23

### Fixed & Improved
- **Restored Official Hub User-Agent & Gemini Pool Coverage**: Restored the native `antigravity/hub/<ver>` desktop client identifier required by Google CloudCode so `retrieveUserQuotaSummary` and `fetchAvailableModels` return Gemini 5h/7d pools and the full 30+ model list again. Paid accounts with a previously degraded non-Gemini cache automatically refresh model coverage and bypass the 5-minute manual-refresh skip once to self-heal.
- **Dynamic Group Naming & Gemini-First Ordering**: Renamed third-party pool display from `Claude/GPT` to `Claude` dynamically when upstream metadata omits GPT models (automatically restoring `Claude/GPT` if GPT returns). Unified pool ordering to `Gemini (5h -> 7d) -> Claude (5h -> 7d) -> Argon -> others` across backend, main window cards, switch modal, and tray popover (showing up to 4 pools instead of truncating to 2).
- **Streaming Per-Account Slow Refresh**: Added `quota-refresh-progress` events and decoupled refresh buttons from the global `busyAction` lock so each completed account flushes and appears immediately with live `X/Y` button progress.

## [0.4.3] - 2026-12-22

### Added & Hardened
- **Ultra-Low-Frequency Dormant + On-Demand Wakeup**: Stretched background hot-account quota polling to 12-16h (1-2x/day), Cloud Relay background floor to 6h (30m upload spacing), local usage scanning to 60m, and update checks to 24h. Focusing the main window or opening the tray popover triggers debounced on-demand refreshes (30s usage, 30m active quota, 30m dirty cloud sync, 6h update check).
- **Exact Accounting Locks & Safe Defaults**: Forced incremental usage scans immediately before desktop/CLI account switches, Family Group reports, and multi-device sync exports so data stays exact even while dormant. Changed `PeerSyncSettings::default().sync_accounts` to `false` to prevent automatic cross-IP `refresh_token` rotation.
- **Strictly Silent Abnormal Accounts & Layered Refresh**: Removed automatic probing when expanding the abnormal accounts section; split manual refresh into `Refresh Active` (default, active windows/CLI only) and `Refresh All Healthy` (serial slow sweep strictly skipping abnormal/unverified accounts).
- **One-Way Conversation Migration with Equal-Length UUID Rewrite**: Added `Migrate Conversations` modal and `list_conversation_sources` / `migrate_slot_conversations` commands (plus HTTP bridge routes). Copies all 12 isolated trajectory directories read-only and one-way with zero symlinks, rewriting fresh equal-length 36-byte `cascade_id`/`trajectory_id` UUIDs across SQLite tables/blobs and auxiliary files while leaving `gen_metadata` untouched so usage deduplication prevents double-counting.

## [0.4.2] - 2026-12-21

### Fixed & Hardened
- **Updater Origin Scoping & Error Recovery**: Checked manifest URL origin before attaching saved bearer tokens in `check_for_updates`, added `UPDATE_CHECK_LOCK` to coalesce concurrent checks, and reset `update_state` to `error` on download HTTP failures so retries remain usable.
- **Real CloudCode Metadata TTL & Error Propagation**: Tracked actual `loadCodeAssist`/`fetchAvailableModels` fetch timestamps separately from `quota.updated_at` so 6h metadata TTL expires properly; propagated `429/503` (with `Retry-After` honored in backoff) and `403 TOS_VIOLATION/VALIDATION_REQUIRED` out of `fetchAvailableModels` instead of swallowing errors.
- **Strict Read-Only Paths & Persistent Relay Deduplication**: Reloaded and patched single Family profiles before saving so concurrent syncs never resurrect deleted profiles; made Family profile switching and HTTP bridge GET strictly read-only; persisted Cloud Relay upload signatures/watermarks across `--sync-once` runs; skipped marking `CLOUD_SEEN_PEERS` on failed usage merges; enforced `in_flight` guard in keyring healing; removed redundant post-import auto-recheck; reported busy lock contention accurately in `probe_all_tos`; and aligned Cloudflare deploy script cron to `0 */2 * * *`.

## [0.4.1] - 2026-12-21

### Fixed & Hardened
- **Primary Keyring Guard Failure Loop Fix**: Raised `KEYRING_GUARD_COOLDOWN_SECS` to 300s (5m), stamped cooldown before any Google OAuth refresh, and enforced exponential failure backoff so network/revoked errors can never spin in a 4s retry loop.
- **Strictly Serial & Deduplicated CloudCode Requests**: Replaced 3-way parallel `tokio::join!` inside `fetch_account_quota` with serial execution and 6h caching for `loadCodeAssist`/`fetchAvailableModels` (steady-state refresh sends only 1 read-only `retrieveUserQuotaSummary` POST, aborts immediately on `TOS_VIOLATION`/`VALIDATION_REQUIRED`, and stops `fetchAvailableModels` from double-firing on 429/5xx). Merged `recheck_single_account` from 5 POSTs into a single serial pass with 15s debounce.
- **Zero Tombstone Probing & Duplicate Follow-up Elimination**: Removed 4-way concurrent Google probing of deleted tombstone accounts during legacy migration; skipped follow-up background fetches right after account add/OAuth/paste import when quota is already fresh.
- **Global Single-Flight Locks, Safety Gates & Lower Idle Overhead**: Guarded `run_hot_quota_check`, `refresh_overdue_reset_accounts`, and `probe_all_tos` with `full_quota_refresh_lock` plus cross-entrypoint per-account in-flight deduplication; aborted quota chains immediately on HTTP 429/503 with `Retry-After` preservation; enforced `--readonly` across keyring-heal/failover/CDP-retry; aligned `FOREGROUND_STALE_REFRESH_SECS` to 1800s (30m); made Family board opening read-only with in-flight guard and budget tracking; added 15m auto-upload floor, single-flight lock, and fixed usage-only watermark matching for Cloudflare KV relay; scoped updater bearer tokens strictly to manifest origin and reused recent authoritative manifests with SHA-256 intact; paused hidden-tab/popover timers in `TrayPopover`, `UsagePage`, and `RequestsPage`, and relaxed tray tooltip/CLI status polling.

## [0.4.0] - 2026-12-21

### Security & Hardening
- **Physical Trajectory Isolation & Dedicated `acc-<email>` Slots**: Moved all 12 conversation/trajectory/context directories (`conversations`, `brain`, `chapter_titles`, `annotations`, `context_state`, `worktrees`, `browser_recordings`, `playground`, `knowledge`, `implicit`, `code_tracker`, `scratch`) out of `AGY_SHARED_DIRS` into isolated per-slot directories, retaining only 7 identity-free tool/plugin directories. Legacy Junctions/symlinks are safely detached without touching primary history. Secondary slots now bind to dedicated `acc-<email>` directories with `.slot_account` usage attribution fallback.
- **Same-Account Native Multi-Window (`--new-window`)**: Added `open_same_account_window` for both Primary Window and active isolated slots so users can run multiple windows on the same account (e.g., local + SSH remote) without creating duplicate isolated profiles.
- **Outbound Google Hygiene & Anti-Linkage Defaults**: Aligned CloudCode User-Agent to remove the third-party `/hub/` marker; permanently disabled `weekly_warmup` generative inference and `generateContent("ping")` TOS probes (read-only checks only); restricted background quota polling strictly to active running windows (35-55m jittered interval, 30m cache TTL, zero background calls for unopened standby/family accounts); eliminated 4s/8s live-recheck loops via 5m cooldown + backoff; serialized manual quota/action-link refreshes; fixed `orca_sync` to respect per-account Fail-Closed proxies without corrupting live primary credentials.
- **UI & CLI Safety Hardening**: Defaulted `failover.enabled`, `auto_retry_on_exhausted`, and `realtime_session_sync` to `false` and removed the high-risk auto-failover/retry/cross-window sync strip from Workspace; removed CLI `--conversation` cross-account resume; added explicit confirmation modals before switching Primary or global CLI credentials; tightened Family Group sync intervals (30m active / 2h idle / 60s hard manual cooldown) and added rate limiting on embedded write routes.

## [0.3.9] - 2026-12-21

### Added & Fixed
- **Same-Group Multi-Identity Coexistence**: Switched local Family Group indexing, incremental bucket caches, rate budgets, board caches, and removal from bare `group_id` to `(group_id, member_id)`. A single app can now host a group's manager identity alongside member identities on the same machine so every account reports accurately without blackhole loss.
- **Manager Protection & Smart Matching**: Blocked consuming one-time invites when the selected email is already bound as manager of the same group, demoted already-bound emails during invite preview matching, kept manager-only actions strictly on the manager token, and treated co-hosted sibling accounts as `verified` instead of `other_account`.
- **UI & CLI Parity**: Added identity-scoped tab labels (`role · display_name`), co-hosted identity count badge, identity-scoped removal button, automatic `board` tab reset when switching to a member identity, and optional `--member <member_id>` support in `ghub family` commands.

## [0.3.8] - 2026-12-19

### Fixed & Improved
- **Antigravity CLI Account Switching (Windows/macOS Keyring Sync + Guard Coordination)**: `switch_agy_cli_account` now updates both the shared OS keyring (`gemini:antigravity` / Keychain) and `~/.gemini/antigravity-cli/antigravity-oauth-token` without touching desktop primary's `jetski-standalone-oauth-token`, performs read-back verification, and coordinates with Primary Keyring Guard so deliberate CLI switches are never reverted back 4s later.
- **Accurate CLI Identity & Mismatch Indicator**: `read_primary_cli_email` now follows `agy` `ChainedAuth` precedence (OS keyring first on Windows/macOS) and exposes `file_email` + `keyring_mismatch` in `AgyCliStatus`.
- **10x Faster Manual Quota Refresh**: Added per-proxy pooled `reqwest::Client` reuse (Fail-Closed preserved), parallelized `loadCodeAssist` + `retrieveUserQuotaSummary` + `fetchAvailableModels`, skipped guaranteed-403 summary calls for confirmed free-tier accounts, and introduced `refresh_all_quotas_fast` (hot-first, 3-way concurrency, 150-350ms jitter, incremental vault flush, skips `validation_required` by default). Background automatic polling remains strictly serial with 2-5.5s jitter.

## [0.3.7] - 2026-12-19

### Added & Improved
- **Headless Linux Daemon (`gravityhubd`)**: Added zero-GUI binary compiled with `--no-default-features --features headless` (zero GTK, WebKit2GTK, X11, or tray dependencies). Supports `--daemon`, `--readonly`, `--port`, `--sync-port`, `--sync-once`, `--cloud-url`, `--sync-code`, `--full-usage`, `--switch-cli <email>`, and `--print-systemd-unit`.
- **Cloud VM One-Shot Sync & Linux Support**: Added Linux x86_64 CI build (`gravityhubd-linux-x86_64.tar.gz` & `ghub-linux-x86_64.tar.gz`), Linux CLI credential discovery, `ss -tlnp` port fallback, and updated `scripts/install-ghub.sh` with `GHUB_INSTALL_DAEMON=1`.
- **Near-100% GUI Parity in `ghub` CLI**: Expanded `ghub` with account import/export/recheck/remove/migrate/links, proxy set/test, switch-log, launch, CLI status/switch/shared-server/slots, pure-Rust RFC 6238 TOTP/2FA commands, reset markers, history import, full family management, sync configure, warmup, orca, update, settings, and raw loopback API calls.

## [0.3.6] - 2026-12-18

### Added & Improved
- **Zero-Subprocess Native Win32 Process Discovery**: Replaced 4s `powershell.exe` / `tasklist.exe` child process polling on Windows with native Win32 `ToolHelp32` + `NtQueryInformationProcess` PEB command-line inspection, cutting background daemon CPU overhead near zero.
- **Hard Background Network Rate Budgets & Idle Relaxation**: Enforced disk-persisted `family_sync_budget.json` (max 2/1h, 12/12h, 24/24h; 20m active / 60m idle), relaxed idle Cloudflare KV relay polling to 30m when unchanged, slowed hidden-window instance polling & tray tooltips, and paused hidden frontend polling timers.
- **Antigravity CLI Orchestration & 24h Attribution**: Added native `Antigravity CLI` slot management (`switch_agy_cli_account`, `AGY_ENABLE_SHARED_SERVER` toggle, per-session `--conversation=` reconnect) and automatic CLI usage attribution across live processes and 24h session databases.
- **Inline Family Member Quota Editing**: Added quick "Adjust Quota" (`Gemini % / Claude %`) inline editing directly on Family Board member cards.

## [0.3.5] - 2026-12-17

### Added & Improved
- **Native Bilingual UI (`English` / `简体中文`) & Auto Locale Detection**: Added lossless bilingual switching backed by OS language auto-detection, live titlebar and tray quick-panel toggles, and Settings controls across all pages and modals.
- **Official Brand Icon & Updated English Showcase**: Unified repository README branding around `public/icon.png` (removing the mismatched `public/logo.svg`), added 6 high-DPI English light/dark UI screenshots (`docs/images/*-en-*.png`), and updated `README.md` with bilingual documentation.
- **macOS Release Runner Stability**: Switched the `build-macos` GitHub Actions job in `release.yml` to `macos-15-intel` while retaining universal `arm64`/`x86_64` bundle & `lipo` CLI builds.

## [0.3.4] - 2026-12-17

### Added & Improved
- **Standard Per-Account `proxy_url` with Fail-Closed Isolation**: Added an optional `proxy_url` field (`http://`, `https://`, `socks5://`, `socks5h://`, or `direct` to bypass the system proxy) to `AccountRecord`. No third-party proxy tool lock-in—works out of the box with Clash, Sing-box, V2Ray, or residential proxy URLs.
- **Strict Fail-Closed Guarantee & Slot Propagation**: If an explicit proxy is unreachable or invalid, requests fail closed immediately and never silently fall back to the default host IP. Configured proxies automatically propagate to isolated desktop sub-windows and `agy` CLI slots (credential-bearing URLs are injected via env vars only, never argv).
- **Lightweight Proxy Egress Diagnostics & TcpListener Isolation Tests**: Added a lightweight non-OAuth connectivity & egress IP check modal plus automated `tokio::net::TcpListener` integration tests verifying strict 4-contract traffic isolation and Fail-Closed behavior.
- **On-Demand Single-Account Recheck (Read-Only Background Polling)**: Removed automatic and batch 1-token inference probes (`probe_account_tos`) from background polling, batch quota refresh, and legacy revival paths; routine polling is strictly read-only, while single-account on-demand recheck remains available per card.

## [0.3.3] - 2026-12-17

### Removed & Simplified
- **Unified Zero-Proxy Architecture**: Completely removed legacy unused local API routing pages, proxy-pool scaffolding, and 18 YAML specs (~16,000 lines of dead code) along with optional `serde-yaml` / `unsafe-libyaml` dependencies.
- **Single Upstream Codebase**: Main development repository and public open-source releases now share the exact same Zero-Proxy & Local-First desktop app and `ghub` CLI binaries without feature splits or divergence.
- **Lossless Local Data Compatibility**: Verified existing `~/.gravityhub/vault.enc` and `config.json` files containing historical gateway fields continue to deserialize seamlessly with zero data loss.

## [0.3.2] - 2026-12-16

### Added & Improved
- **One-Line `ghub` CLI Installers (`scripts/install-ghub.sh` & `scripts/install-ghub.ps1`)**: Automated SHA-256 checksum verification against `SHA256SUMS.txt`, automatic macOS Gatekeeper quarantine removal, Windows `User PATH` registration, and optional `GHUB_INSTALL_SKILL=1` Agent Skill installation.
- **Exact Lightweight Model Pricing (`cc-switch` Parity v3)**: Added exact input/output/cache-read pricing for `gemini-3-flash-preview`, `gemini-3.1-flash-lite`, and `gemini-2.5-flash-lite` in `model_registry.rs`.
- **Cross-Session Fork Fingerprint Dedup**: Added `dedup_cross_session_fork_events_in_conn` during DB init and cross-device sync merges to eliminate historical forked-session duplicates while prioritizing attributed accounts.
- **Documentation & Release Notes**: Added macOS first-launch `xattr -cr /Applications/GravityHub.app` Gatekeeper instructions.

## [0.3.1] - 2026-12-16

### Changed & Optimized
- **Cloudflare D1 & KV Quota Reduction (90%+)**:
  - Switched Family Group background sync to 10 minutes with incremental dirty-bucket reporting (6h full reconciliation fallback) and inline `board` response inside `POST /v1/family/report` to eliminate redundant `GET /board` calls.
  - Updated Cloudflare Worker (`worker.js`) to batch single-`SELECT` + diff-skip unchanged buckets (`0` D1 row writes when unchanged), batch witness updates, cache schema checks per isolate, and skip redundant KV index writes while reducing default Cron triggers from 10m to 30m.
  - Updated personal Cloud Sync default interval to 15 minutes (`30m` option added) with an explicit KV daily free-tier warning banner when high-frequency intervals (`< 10m`) are selected.
- **Plain-Language Family UI & Dual Open + Copy Links**:
  - Replaced internal enum strings (`warn_only`, `MEMBER_JOINED`, `--headless`, `0-Token Hook`) with clear localized labels across the Family dashboard, audit log, and collapsible local resilience panel (LAN endpoint stays hidden unless enabled).
  - Elevated Family sub-tabs into a dedicated top navigation bar (`用量总览` / `邀请与规则` / `异常排查`).
  - Added unified `ExternalLinkActions` (one-click open + one-click copy URL) for role-aware Google Family (`myaccount.google.com/family/details`), Google One sharing (`one.google.com/settings`), Cloudflare Workers Console, and full onboarding invite guides.

## [0.3.0] - 2026-12-16

### Added
- **Native Zero-Proxy CLI (`ghub`)**: Added standalone Rust crate `cli/` (`ghub` binary) with `--json` structured output, `status`, `accounts`, `quota`, `slots`, `switch`, `usage (--cycle | --day | --days)`, `requests`, `family [state|board|sync]`, `sync [info|run]`, `doctor`, and automatic refresh-token redaction.
- **Official Agent Skill (`skills/gravityhub/SKILL.md`)**: Ready-to-install skill manifest with read-only defaults and explicit safety/confirmation guardrails for AI coding agents.
- **Automated Responsive UI & Modal Hardening**: Verified zero overflow, zero button squashing, and zero modal clipping across 6 viewport tiers (`680x540` to `2560x1080`) in both light and dark themes.

### Fixed
- **FamilyPage Sync Flicker & TotpToolsPage Layout**: Eliminated infinite sync-loop flicker when unconfigured (`cecb8bc`), fixed 2FA quick-code sub-card collapse, and added scrollable low-height window support (`AccountJsonModal`) plus strict `flex-shrink: 0` protection on action buttons.

## [0.2.1] - 2026-12-15

### Added
- **Zero-Proxy Clean-Room Open-Source Architecture**: Decoupled local workspace orchestration, quota observation, and accounting from any proxy transport.
- **Dynamic OAuth Client Resolution**: Removed all hardcoded OAuth credentials; added runtime resolution via environment variables, Settings UI, and read-only local Antigravity installation discovery.
- **Reset-Cycle Exact Token Accounting (`v2`)**:
  - Fixed `tok_in` double-counting by reading official `input_tokens` directly without adding system prompt overhead twice.
  - Added full `tok_cache_write` parsing (`uf` Tag 4) and `model_registry` pricing parity with `cc-switch` v4.0.55 (`version = 2`).
  - Added `foreign_steps` deduplication for forked conversations via `GenerationReference` protobuf metadata and exact step timestamp binding.
  - Restored Orchestrator / Worker tiered model display names (`Gemini 4 Carbon / Argon / Neon / Hydrogen`).
  - Expanded cross-IDE conversation database discovery across Antigravity desktop, CLI, IDE, ACP, Orca sessions, and isolated instances with canonical path deduplication.
- **Self-Hosted Family Governance**: Dual-mode backend supporting Cloudflare Workers + D1 (`deploy/cloudflare-worker/`) and zero-cloud built-in SQLite server, with monotonic `MAX()` high-water accounting and multi-platform Webhooks.
- **Supply-Chain Hardening**: Minimal-quota GitHub Actions CI + tag-driven Windows/macOS Release workflow with `SHA256SUMS.txt` and `actions/attest-build-provenance@v2`.
