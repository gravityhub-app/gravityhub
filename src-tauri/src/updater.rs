use crate::daemon::SharedState;
use crate::models::{
    ReleaseChangelogEntry, UpdateManifest, UpdatePlatformArtifact, UpdateStatus,
};
use crate::vault;
use chrono::Utc;
use flate2::read::GzDecoder;
use futures_util::StreamExt;
use once_cell::sync::Lazy;
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex};

static LAST_FETCHED_MANIFEST: Lazy<StdMutex<Option<(String, i64, UpdateManifest)>>> =
    Lazy::new(|| StdMutex::new(None));
static UPDATE_CHECK_LOCK: Lazy<tokio::sync::Mutex<()>> = Lazy::new(|| tokio::sync::Mutex::new(()));

pub fn current_app_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

pub fn current_platform_key() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x86_64",
        "aarch64" => "aarch64",
        other => other,
    };
    format!("{os}-{arch}")
}

pub fn builtin_changelog() -> Vec<ReleaseChangelogEntry> {
    vec![
        ReleaseChangelogEntry {
            version: "0.4.7".to_string(),
            published_at: "2026-12-30".to_string(),
            title: "Theme Plugin Hardlink Isolation, Per-Window config.json & One-Time Locale/Appearance Inheritance".to_string(),
            notes: vec![
                "Isolated `.gemini/config` per slot instead of linking the entire directory: safely detached legacy junctions/symlinks without touching targets (zero `remove_dir_all`), created real `config/` and `plugins/` directories, materialized theme plugins (containing `themes/`) via real directories + hard links (copy fallback across volumes), and kept non-theme plugins and shared folders linked".to_string(),
                "Isolated `config.json` per window (copied once when absent, never linked or overwritten) and skipped lock/backup/remote sync state files (`config.json.bak*`, `config.json.tmp`, `.remote_plugin_sync_state.lock`, `remote_plugin_sync_state.json*`) to eliminate cross-window lock contention and setting bleed".to_string(),
                "Split `app_storage.json` sync into overwrite layout keys and insert-if-missing appearance/locale preference keys (`agy.locale`, `agy.i18n.autoLocaleBannerDismissed`, `theme-preset-light/dark`, `jetski.pluginThemePresetCache.v1`, `hubSurfaceBackgroundColor`, `jetski.fontSize`, `jetski.contrast`, `jetski.typeface`, `jetski.seasonalTouches.enabled`, `zoomLevel`), rewriting `file:///` plugin theme cache URIs to each slot home without overwriting customized slot preferences".to_string(),
            ],
        },
        ReleaseChangelogEntry {
            version: "0.4.6".to_string(),
            published_at: "2026-12-30".to_string(),
            title: "Native Same-Account Multi-Window, HTTP 200 ineligibleTiers Detection & Restricted Account Guard".to_string(),
            notes: vec![
                "Fixed same-account multi-window opening on Antigravity 2.43+ (`open_same_account_window`): when the slot is already running, Windows sends native Win32 `SendInput` `Ctrl+Shift+N` (zero PowerShell subprocess) and macOS triggers `File -> New Window` via `osascript` (fallback `Cmd+Shift+N`) instead of ignored `--new-window` flags".to_string(),
                "Parsed HTTP 200 `loadCodeAssist` `ineligibleTiers` (`VALIDATION_REQUIRED` with `validationUrl`, `UNSUPPORTED_LOCATION` even alongside `paidTier`, and `TOS`/`SUSPEND`) without dropping metadata on `fetch_account_quota`, `probe_account_tos`, or OAuth/callback imports; excluded `unsupported_location` from scheduling, polling, and healthy pools, and prevented `recheck_single_account` from falsely reporting recovered".to_string(),
                "Added built-in single-account exit-IP check (`检测出口 IP`), renamed single-account recheck to `重新检测`, and added the Restricted Account Guard modal for launch/switch/OAuth import flows (with direct verification, country-association-form, appeal, and optional force-launch actions)".to_string(),
            ],
        },
        ReleaseChangelogEntry {
            version: "0.4.5".to_string(),
            published_at: "2026-12-25".to_string(),
            title: "Fix macOS Isolated Sub-Window Sign-In Prompt, acc-* Daemon Discovery & Primary Window Close".to_string(),
            notes: vec![
                "Injected `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1` alongside `SSH_CONNECTION` across all isolated desktop sub-window (`launch_new_slot`, `restart_slot_antigravity_app`, `open_same_account_window`) and CLI slot launch paths, fixing the macOS unlocked-Keychain regression where Antigravity 2.40+ ignored `SSH_CONNECTION` and prompted `Continue with Google` on sub-windows".to_string(),
                "Fixed `merge_hub_daemon_files` to discover `acc-*` isolated slot `daemon/hub_*.json` descriptors in addition to legacy `slot-*` directories so live account verification and active session tracking work accurately for dedicated account windows".to_string(),
                "Enabled closing the official Antigravity primary window directly from the Workspace running-windows strip with a confirmation modal (highlighting active running sessions if busy) without affecting any isolated sub-windows".to_string(),
            ],
        },
        ReleaseChangelogEntry {
            version: "0.4.4".to_string(),
            published_at: "2026-12-23".to_string(),
            title: "Restore Official Hub User-Agent, Gemini-First Pools & Streaming Slow Refresh".to_string(),
            notes: vec![
                "Restored the official Antigravity 2.0 `antigravity/hub/<ver>` User-Agent required by Google CloudCode to return Gemini 5h/7d quota pools and full 30+ model coverage; paid accounts holding a degraded non-Gemini cache automatically self-heal on next refresh".to_string(),
                "Normalized third-party quota group label from legacy `Claude/GPT` to `Claude` whenever upstream metadata no longer lists GPT models (while dynamically restoring `Claude/GPT` if GPT returns), and unified pool ordering to `Gemini (5h -> 7d) -> Claude (5h -> 7d) -> Argon -> others` across backend, workspace, running window cards, switch modal, and tray popover".to_string(),
                "Streamed manual refreshes per account via `quota-refresh-progress` events without locking unrelated controls: each completed account flushes and renders immediately with live `Refreshing X/Y` progress on its own button".to_string(),
            ],
        },
        ReleaseChangelogEntry {
            version: "0.4.3".to_string(),
            published_at: "2026-12-22".to_string(),
            title: "Ultra-Low-Frequency On-Demand Wakeup, Exact Pre-Sync Accounting & One-Way Chat Migration with UUID Rewrite".to_string(),
            notes: vec![
                "Switched to an ultra-low-frequency dormant + on-demand wakeup architecture: background hot-account quota polling stretched to 12-16h (1-2x/day), Cloud Relay background floor to 6h (30m min upload spacing), local usage scanning to 60m fallback, and update checks to 24h; focusing the main window or opening the tray popover wakes lightweight debounced refreshes (30s usage, 30m active quota, 30m dirty cloud sync, 6h update check)".to_string(),
                "Guaranteed 100% exact accounting and sync accuracy by forcing incremental usage scans immediately before account switches (desktop & CLI), Family Group reports, and multi-device sync exports; defaulted `peer_sync.sync_accounts` to `false` so new setups only sync usage ledgers automatically without rotating refresh tokens across IPs".to_string(),
                "Made abnormal-account expansion strictly read-only (zero auto-probes on expand), split quota refresh into `Refresh Active` (default, active windows/CLI only) and `Refresh All Healthy` (serial slow sweep skipping abnormal/unverified accounts), and added one-way `Migrate Conversations` with equal-length UUID rewriting (`cascade_id` & `trajectory_id`) across all 12 isolated trajectory directories while preserving protobuf framing and `gen_metadata` deduplication".to_string(),
            ],
        },
        ReleaseChangelogEntry {
            version: "0.4.2".to_string(),
            published_at: "2026-12-21".to_string(),
            title: "Round 5/6 Deep Hardening: Origin-Scoped Manifest Auth, Real Metadata TTL & Strict Read-Only Paths".to_string(),
            notes: vec![
                "Fixed manifest URL override auth scoping in `check_for_updates`, added `UPDATE_CHECK_LOCK` to prevent concurrent checks, and reset `update_state` to `error` on download HTTP failures so retry never locks up".to_string(),
                "Tracked real CloudCode metadata fetch timestamps separately from `quota.updated_at` so 6h `loadCodeAssist`/`fetchAvailableModels` TTL actually refreshes; propagated `403 TOS_VIOLATION/VALIDATION_REQUIRED` and `429/503` errors out of `fetchAvailableModels` without blind retries, and honored `Retry-After` inside exponential backoff".to_string(),
                "Fixed Family sync stale-config overwrite (reload & patch single profile before saving so removed profiles stay removed), made profile switching & HTTP bridge GET strictly read-only, persisted Cloud Relay upload signatures/watermarks across `--sync-once` runs, skipped updating `CLOUD_SEEN_PEERS` on failed usage merges, enforced `in_flight` lock in keyring heal, removed redundant post-import auto-recheck, and aligned Cloudflare deploy script cron to `0 */2 * * *`".to_string(),
            ],
        },
        ReleaseChangelogEntry {
            version: "0.4.1".to_string(),
            published_at: "2026-12-21".to_string(),
            title: "Eliminate Outbound Bursts, Duplicate Checks, Failure Loops & Hidden Polling".to_string(),
            notes: vec![
                "Fixed Primary Keyring Guard failure loop: stamped 5m cooldown BEFORE Google OAuth refresh and wired failure backoff so refresh errors can never retry every 4 seconds".to_string(),
                "De-bursted and deduplicated CloudCode calls: converted `fetch_account_quota` from 3-way parallel `tokio::join!` to strictly serial single-call steady-state refresh (6h metadata cache TTL, immediate abort on TOS/validation errors), merged `recheck_single_account` from 5 POSTs to 1 serial pass with 15s debounce, and removed 4-way concurrent Google probes on deleted tombstones during legacy migration".to_string(),
                "Tightened locks & polling: guarded `run_hot_quota_check`, `refresh_overdue_reset_accounts`, and `probe_all_tos` with `full_quota_refresh_lock` plus cross-entrypoint per-account in-flight deduplication; aborted quota chains immediately on HTTP 429/503 with `Retry-After` preservation; enforced `--readonly` across keyring-heal/failover/CDP-retry; aligned foreground-focus refresh cooldown to 30m; skipped post-add/OAuth duplicate follow-up fetches when quota is already fresh or non-schedulable; made Family board opening read-only with in-flight guard and budget tracking; added 15m auto-upload floor and single-flight lock for Cloudflare KV relay; scoped updater bearer tokens strictly to manifest origin and reused recent authoritative manifests with SHA-256 intact; paused hidden-tab/popover frontend intervals and relaxed tray tooltip/usage/requests timers".to_string(),
            ],
        },
        ReleaseChangelogEntry {
            version: "0.4.0".to_string(),
            published_at: "2026-12-21".to_string(),
            title: "Comprehensive Account Safety Hardening, Trajectory Isolation & Same-Account Multi-Window".to_string(),
            notes: vec![
                "Physically isolated all 12 conversation/trajectory/context directories (`conversations`, `brain`, `chapter_titles`, `annotations`, `context_state`, `worktrees`, `browser_recordings`, `playground`, `knowledge`, `implicit`, `code_tracker`, `scratch`) per slot and upgraded sub-windows from recycled `slot-N` to dedicated `acc-<email>` directories with `.slot_account` usage attribution fallback; legacy Junctions/symlinks are safely detached without touching primary history".to_string(),
                "Hardened all Google outbound paths: aligned User-Agent to remove the third-party `/hub/` tag, permanently disabled `weekly_warmup` generative inference and `generateContent(\"ping\")` TOS probes (read-only checks only), serialized manual quota/action-link refreshes with jitter, restricted background polling strictly to active running windows (35-55m interval, 30m cache TTL, zero background calls for unopened standby/family accounts), eliminated 4s/8s live-recheck loops via 5m cooldown + backoff, and fixed `orca_sync` to respect per-account Fail-Closed proxies without corrupting live primary credentials".to_string(),
                "Removed high-risk auto-failover/retry/cross-window trajectory sync bar from Workspace (defaults forced `false`), removed CLI `--conversation` cross-account resume, added explicit confirmation modals before switching Primary or global CLI credentials, added native `--new-window` same-account multi-window support, and tightened Family Group sync intervals (30m active / 2h idle / 60s hard manual cooldown)".to_string(),
            ],
        },
        ReleaseChangelogEntry {
            version: "0.3.9".to_string(),
            published_at: "2026-12-21".to_string(),
            title: "Same-Group Multi-Identity Coexistence for Family Groups".to_string(),
            notes: vec![
                "Upgraded local Family Group identity keying from `group_id` to `(group_id, member_id)` so a single app can bind both a manager account and member accounts of the same family group without overwriting manager permissions".to_string(),
                "Added pre-join guard blocking one-time invite consumption if the selected email is already bound as manager of that group, demoted already-bound accounts in invite auto-matching, and treated co-hosted sibling accounts as verified instead of flagging `other_account`".to_string(),
                "Isolated board cache, incremental bucket watermarks, rate budgets, and local removal per `(group_id, member_id)`; manager actions always use the manager token, and manual sync updates sibling identities together".to_string(),
            ],
        },
        ReleaseChangelogEntry {
            version: "0.3.8".to_string(),
            published_at: "2026-12-19".to_string(),
            title: "Fix Antigravity CLI Account Switching & 10x Faster Manual Quota Refresh".to_string(),
            notes: vec![
                "Fixed `agy` CLI switching on Windows/macOS: writes shared OS keyring (`gemini:antigravity` / Keychain) alongside `~/.gemini/antigravity-cli/antigravity-oauth-token`, adds read-back verification, and coordinates with Primary Keyring Guard so deliberate CLI switches are never reverted".to_string(),
                "Updated `read_primary_cli_email` to match `agy` ChainedAuth precedence (OS keyring first on Windows/macOS) and surface `keyring_mismatch` badges instead of false-success displays".to_string(),
                "Accelerated manual quota refresh (~68s down to a few seconds): pooled per-proxy HTTP clients, parallelized `loadCodeAssist` + `retrieveUserQuotaSummary` + `fetchAvailableModels`, skipped guaranteed-403 summary calls for confirmed free-tier accounts, skipped `validation_required` by default, and enabled 3-way bounded concurrency with hot-first incremental flushing (background polling stays strictly serial and conservative)".to_string(),
            ],
        },
        ReleaseChangelogEntry {
            version: "0.3.7".to_string(),
            published_at: "2026-12-19".to_string(),
            title: "Headless Linux Daemon (gravityhubd), Cloud VM One-Shot Sync & Full ghub CLI Parity".to_string(),
            notes: vec![
                "Added zero-GUI headless binary `gravityhubd` (--daemon / --readonly / --sync-once / --switch-cli / --print-systemd-unit) with zero GTK/WebKit2GTK/X11 dependencies".to_string(),
                "Added Linux x86_64 release builds (`gravityhubd-linux-x86_64.tar.gz` & `ghub-linux-x86_64.tar.gz`), Linux credential/port discovery, and unified SHA-256 installer script".to_string(),
                "Expanded `ghub` CLI to near-100% GUI parity: accounts import/export/recheck/links, proxy set/test, cli switch/shared-server/slots, TOTP/2FA codes, reset markers, family management, warmup, orca, update, settings, and raw API".to_string(),
            ],
        },
        ReleaseChangelogEntry {
            version: "0.3.6".to_string(),
            published_at: "2026-12-18".to_string(),
            title: "Zero-Subprocess Win32 Discovery, Hard Sync Budgets & CLI Orchestration".to_string(),
            notes: vec![
                "Replaced periodic PowerShell/tasklist process scanning on Windows with native Win32 ToolHelp32 + PEB memory inspection, eliminating background CPU spikes".to_string(),
                "Enforced persistent 1h/12h/24h Family sync rate budgets (20m active / 60m idle), relaxed idle cloud KV relay & tray/hidden-window timers".to_string(),
                "Added Antigravity CLI account discovery, shared-server hot-swap & per-session reconnect orchestration, 24h CLI usage attribution, and inline Family quota share editing".to_string(),
            ],
        },
        ReleaseChangelogEntry {
            version: "0.3.5".to_string(),
            published_at: "2026-12-17".to_string(),
            title: "中英文双语实时切换、官方图标统一与家庭组防刷加固".to_string(),
            notes: vec![
                "新增原生中英文（简体中文 / English）双向实时切换与系统语言自动识别，支持标题栏、托盘面板及设置页一键切换".to_string(),
                "统一官方图标与英文高分屏双主题展示，并默认接入 GitHub Releases 原生 latest.json 热更新支持".to_string(),
                "加固家庭组服务端多级缓存与防并发单飞锁，彻底避免旧客户端高频刷新触发 D1 限额".to_string(),
            ],
        },
        ReleaseChangelogEntry {
            version: "0.3.4".to_string(),
            published_at: "2026-12-17".to_string(),
            title: "账号级标准 proxy_url Fail-Closed 隔离与按需复核".to_string(),
            notes: vec![
                "支持为单账号配置标准代理 URL（HTTP/HTTPS/SOCKS5/direct），严格 Fail-Closed 并透传至多开副窗与 agy CLI".to_string(),
                "彻底移除后台及批量自动推理探针，常规巡检严格保持只读，仅在手动点击「复核」时触发单次检查".to_string(),
            ],
        },
        ReleaseChangelogEntry {
            version: "0.2.1".to_string(),
            published_at: "2026-12-10".to_string(),
            title: "极简顶栏图标交互与新版 OAuth Scope 对齐".to_string(),
            notes: vec![
                "右上角「更新」与「使用指南」平时精简为纯图标按钮，仅在发现新版本时自动高亮并显示「更新」二字，并新增浅/深双主题悬浮提示气泡".to_string(),
                "OAuth 登录授权同步补齐官方新版 agy 所需 Scope（aicode 与 flexible-api），新登录或重登账号后彻底消除 CLI 顶部 Sign-in update needed 提示".to_string(),
                "优化 960px 最小窗口宽度下顶部导航栏与右侧控制按钮的紧凑单行排版，兼顾 Windows 与 macOS 多屏缩放".to_string(),
            ],
        },
        ReleaseChangelogEntry {
            version: "0.2.0".to_string(),
            published_at: "2026-12-10".to_string(),
            title: "主号防反写守卫、agy 终端无感联切与内置更新中心".to_string(),
            notes: vec![
                "新增主账号共享凭据防反写守卫（Primary Keyring Guard），自动拦截后台旧 agy 终端刷新污染 gemini:antigravity，彻底防止主窗运行 1 小时后被顶回旧号".to_string(),
                "切主号时自动联动 agy 共享 CLI 服务（AGY_ENABLE_SHARED_SERVER=1）执行 server restart --wait，已打开的共享模式终端自动重连切换新号、无需关闭终端；并修复全仓 4 处切号竞态误报".to_string(),
                "新增右上角更新中心按钮（发现新版本自动高亮）与编号更新内容弹窗（1、2、3），并在设置页新增「静默自动安装更新」与跨平台自定义更新源配置".to_string(),
            ],
        },
        ReleaseChangelogEntry {
            version: "0.1.0".to_string(),
            published_at: "2026-12-08".to_string(),
            title: "多账号调度、云端加密同步与重置周期核算".to_string(),
            notes: vec![
                "支持 Antigravity 2.0 官方主窗与多开副窗协同调度、实时配额核验与自动接续".to_string(),
                "支持多设备端到端加密同步与家庭组共享额度治理".to_string(),
                "新增单日 24 小时用量视图、自然日校准与 7 天重置周期费用核算".to_string(),
            ],
        },
    ]
}

pub(crate) fn resolve_effective_manifest_url(configured: &str) -> String {
    let trimmed = configured.trim();
    if trimmed.eq_ignore_ascii_case("off") || trimmed.eq_ignore_ascii_case("disabled") {
        return String::new();
    }
    if trimmed.is_empty() {
        return crate::models::default_update_manifest_url();
    }
    trimmed.to_string()
}

pub fn initial_update_status(last_checked_at: Option<i64>) -> UpdateStatus {
    UpdateStatus {
        current_version: current_app_version().to_string(),
        platform_key: current_platform_key(),
        state: "idle".to_string(),
        has_update: false,
        latest_version: None,
        published_at: None,
        release_title: None,
        release_notes: Vec::new(),
        current_notes: builtin_changelog(),
        download_url: None,
        artifact_kind: None,
        artifact_size: None,
        downloaded_bytes: 0,
        total_bytes: 0,
        progress_pct: 0.0,
        last_checked_at,
        message: None,
        error: None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedSemver {
    core: Vec<u64>,
    prerelease: Option<String>,
}

fn parse_semver(raw: &str) -> Option<ParsedSemver> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    if trimmed.is_empty() {
        return None;
    }
    let without_build = trimmed.split('+').next().unwrap_or(trimmed);
    let mut parts = without_build.splitn(2, '-');
    let core_str = parts.next()?.trim();
    let prerelease = parts
        .next()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let mut core = Vec::new();
    for seg in core_str.split('.') {
        let num = seg.trim().parse::<u64>().ok()?;
        core.push(num);
    }
    if core.is_empty() {
        return None;
    }
    while core.len() < 3 {
        core.push(0);
    }
    Some(ParsedSemver { core, prerelease })
}

/// Returns true iff `candidate` is strictly newer than `current`.
pub fn is_newer_version(candidate: &str, current: &str) -> bool {
    let Some(cand) = parse_semver(candidate) else {
        return false;
    };
    let Some(curr) = parse_semver(current) else {
        return false;
    };
    let max_len = cand.core.len().max(curr.core.len());
    for idx in 0..max_len {
        let a = cand.core.get(idx).copied().unwrap_or(0);
        let b = curr.core.get(idx).copied().unwrap_or(0);
        if a != b {
            return a > b;
        }
    }
    match (&cand.prerelease, &curr.prerelease) {
        (None, Some(_)) => true, // stable > prerelease of same core
        (Some(_), None) => false,
        (Some(a), Some(b)) => a > b,
        (None, None) => false,
    }
}

/// Strip leading bullet/numbering prefixes ("1.", "1、", "- ", "* ") so the UI renders clean 1/2/3 rows.
pub fn normalize_release_notes(notes: &[String], notes_text: Option<&str>) -> Vec<String> {
    let raw_lines: Vec<String> = if !notes.is_empty() {
        notes.to_vec()
    } else if let Some(text) = notes_text {
        text.lines().map(|s| s.to_string()).collect()
    } else {
        Vec::new()
    };

    raw_lines
        .into_iter()
        .filter_map(|line| {
            let mut s = line.trim();
            if s.is_empty() {
                return None;
            }
            for prefix in ["- ", "* ", "• ", "· "] {
                if let Some(rest) = s.strip_prefix(prefix) {
                    s = rest.trim();
                    break;
                }
            }
            // Strip leading "1." / "1、" / "1)" / "(1)" numbering
            let bytes = s.as_bytes();
            let mut digit_end = 0usize;
            while digit_end < bytes.len() && bytes[digit_end].is_ascii_digit() {
                digit_end += 1;
            }
            if digit_end > 0 && digit_end < s.len() {
                let rest = &s[digit_end..];
                for sep in [".", "、", ")", "）", ":", "："] {
                    if let Some(after) = rest.strip_prefix(sep) {
                        let cleaned = after.trim();
                        if !cleaned.is_empty() {
                            s = cleaned;
                        }
                        break;
                    }
                }
            }
            if s.is_empty() {
                None
            } else {
                Some(s.to_string())
            }
        })
        .collect()
}

fn select_platform_artifact(
    manifest: &UpdateManifest,
    platform_key: &str,
) -> Option<UpdatePlatformArtifact> {
    if let Some(exact) = manifest.platforms.get(platform_key) {
        return Some(exact.clone());
    }
    let lower = platform_key.to_ascii_lowercase();
    manifest
        .platforms
        .iter()
        .find(|(k, _)| k.to_ascii_lowercase() == lower)
        .map(|(_, v)| v.clone())
}

fn emit_update_status(state: &Arc<SharedState>, status: &UpdateStatus) {
    crate::runtime::emit_event(state, "update-status-changed", status.clone());
}

fn build_updater_http_client(timeout_secs: u64) -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(timeout_secs))
        .user_agent(format!("GravityHub/{}", current_app_version()))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

pub async fn get_cached_update_status(state: &Arc<SharedState>) -> UpdateStatus {
    let mut st = state.update_state.lock().await.clone();
    if st.current_notes.is_empty() {
        st.current_notes = builtin_changelog();
    }
    if st.platform_key.is_empty() {
        st.platform_key = current_platform_key();
    }
    st
}

pub async fn check_for_updates(
    state: &Arc<SharedState>,
    manifest_url_override: Option<String>,
) -> Result<UpdateStatus, String> {
    let Ok(_check_guard) = UPDATE_CHECK_LOCK.try_lock() else {
        return Ok(get_cached_update_status(state).await);
    };
    let (configured_manifest_url, manifest_url, auth_token) = {
        let s = state.settings.lock().await;
        let configured = resolve_effective_manifest_url(&s.update.manifest_url);
        let url = manifest_url_override
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty())
            .map(|u| u.to_string())
            .unwrap_or_else(|| configured.clone());
        (configured, url, s.update.auth_token.clone())
    };

    if manifest_url.is_empty() {
        let msg = "未配置自动更新清单地址，开源版请前往 GitHub Releases 获取最新版本".to_string();
        let mut guard = state.update_state.lock().await;
        guard.state = "idle".to_string();
        guard.has_update = false;
        guard.error = None;
        guard.message = Some(msg.clone());
        let snap = guard.clone();
        drop(guard);
        emit_update_status(state, &snap);
        return Err(msg);
    }

    {
        let mut guard = state.update_state.lock().await;
        guard.state = "checking".to_string();
        guard.error = None;
        guard.message = Some("正在检查远端最新版本...".to_string());
        let snap = guard.clone();
        drop(guard);
        emit_update_status(state, &snap);
    }

    let client = build_updater_http_client(15);
    let mut req = client
        .get(&manifest_url)
        .header("Cache-Control", "no-cache")
        .header("Pragma", "no-cache");
    if should_attach_auth_token_for_artifact(&configured_manifest_url, &manifest_url) {
        if let Some(tok) = auth_token.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
            req = req.bearer_auth(tok);
        }
    }

    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            let msg = format!("连接更新源失败: {e}");
            let mut guard = state.update_state.lock().await;
            guard.state = "error".to_string();
            guard.error = Some(msg.clone());
            guard.message = Some(msg.clone());
            let snap = guard.clone();
            drop(guard);
            emit_update_status(state, &snap);
            return Err(msg);
        }
    };

    if !resp.status().is_success() {
        let code = resp.status();
        let msg = format!("更新源返回异常状态 HTTP {code}");
        let mut guard = state.update_state.lock().await;
        guard.state = "error".to_string();
        guard.error = Some(msg.clone());
        guard.message = Some(msg.clone());
        let snap = guard.clone();
        drop(guard);
        emit_update_status(state, &snap);
        return Err(msg);
    }

    let manifest: UpdateManifest = match resp.json().await {
        Ok(m) => m,
        Err(e) => {
            let msg = format!("解析更新清单 JSON 失败: {e}");
            let mut guard = state.update_state.lock().await;
            guard.state = "error".to_string();
            guard.error = Some(msg.clone());
            guard.message = Some(msg.clone());
            let snap = guard.clone();
            drop(guard);
            emit_update_status(state, &snap);
            return Err(msg);
        }
    };

    let now = Utc::now().timestamp();
    if let Ok(mut cache) = LAST_FETCHED_MANIFEST.lock() {
        *cache = Some((manifest_url.clone(), now, manifest.clone()));
    }
    let current = current_app_version().to_string();
    let platform = current_platform_key();
    let latest_clean = manifest.version.trim().trim_start_matches(['v', 'V']).to_string();
    let has_update = is_newer_version(&latest_clean, &current);
    let artifact = select_platform_artifact(&manifest, &platform);
    let notes = normalize_release_notes(&manifest.notes, manifest.notes_text.as_deref());

    let next_status = UpdateStatus {
        current_version: current.clone(),
        platform_key: platform,
        state: if has_update {
            "available".to_string()
        } else {
            "up_to_date".to_string()
        },
        has_update,
        latest_version: Some(latest_clean.clone()),
        published_at: if manifest.published_at.trim().is_empty() {
            None
        } else {
            Some(manifest.published_at.trim().to_string())
        },
        release_title: if manifest.title.trim().is_empty() {
            Some(format!("GravityHub v{latest_clean}"))
        } else {
            Some(manifest.title.trim().to_string())
        },
        release_notes: notes,
        current_notes: builtin_changelog(),
        download_url: artifact.as_ref().map(|a| a.url.clone()),
        artifact_kind: artifact.as_ref().map(|a| {
            if a.kind.trim().is_empty() {
                infer_artifact_kind(&a.url).to_string()
            } else {
                a.kind.trim().to_ascii_lowercase()
            }
        }),
        artifact_size: artifact.as_ref().and_then(|a| a.size),
        downloaded_bytes: 0,
        total_bytes: artifact.as_ref().and_then(|a| a.size).unwrap_or(0),
        progress_pct: 0.0,
        last_checked_at: Some(now),
        message: Some(if has_update {
            format!("发现新版本 v{latest_clean}")
        } else {
            format!("当前已是最新版本 v{current}")
        }),
        error: None,
    };

    {
        let mut s = state.settings.lock().await;
        s.update.last_checked_at = Some(now);
        let _ = vault::save_settings(&s);
    }
    {
        let mut guard = state.update_state.lock().await;
        *guard = next_status.clone();
    }
    emit_update_status(state, &next_status);
    Ok(next_status)
}

fn infer_artifact_kind(url: &str) -> &'static str {
    let low = url.to_ascii_lowercase();
    if low.ends_with(".exe.gz") || low.ends_with(".bin.gz") || low.ends_with(".gz") {
        "binary_gz"
    } else if low.ends_with("-setup.exe") || low.ends_with("setup.exe") {
        "nsis_installer"
    } else if low.ends_with(".exe") {
        "binary"
    } else {
        "external"
    }
}

fn staged_binary_path_for(current_exe: &std::path::Path) -> Result<PathBuf, String> {
    let dir = current_exe
        .parent()
        .ok_or_else(|| "无法解析当前可执行文件所在目录".to_string())?;
    let stem = current_exe
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("gravityhub");
    let ext = current_exe
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let staged_name = if ext.is_empty() {
        format!("{stem}.new")
    } else {
        format!("{stem}.new.{ext}")
    };
    Ok(dir.join(staged_name))
}

fn verify_executable_magic(bytes_head: &[u8]) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        if bytes_head.len() < 2 || &bytes_head[..2] != b"MZ" {
            return Err("校验失败：解压后的更新包不是有效的 Windows 可执行文件".to_string());
        }
    }
    #[cfg(target_os = "macos")]
    {
        if bytes_head.len() < 4 {
            return Err("校验失败：更新包文件过小".to_string());
        }
        let magic = u32::from_be_bytes([bytes_head[0], bytes_head[1], bytes_head[2], bytes_head[3]]);
        let valid = matches!(
            magic,
            0xfeedface | 0xcefaedfe | 0xfeedfacf | 0xcffaedfe | 0xcafebabe | 0xbebafeca
        );
        if !valid {
            return Err("校验失败：解压后的更新包不是有效的 macOS Mach-O 可执行文件".to_string());
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if bytes_head.len() < 4 || &bytes_head[..4] != b"\x7fELF" {
            return Err("校验失败：解压后的更新包不是有效的 Linux 可执行文件".to_string());
        }
    }
    Ok(())
}

fn extract_url_origin(raw: &str) -> Option<(String, String, u16)> {
    let parsed = reqwest::Url::parse(raw.trim()).ok()?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    let host = parsed.host_str()?.to_ascii_lowercase();
    let port = parsed.port_or_known_default()?;
    Some((scheme, host, port))
}

fn should_attach_auth_token_for_artifact(manifest_url: &str, artifact_url: &str) -> bool {
    match (extract_url_origin(manifest_url), extract_url_origin(artifact_url)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// Download, SHA-256 verify, stage into `<exe>.new`, and atomically relaunch in-place.
/// When `silent_background` is true, keeps the app hidden in tray if it wasn't focused/visible.
pub async fn download_and_install_update(
    state: &Arc<SharedState>,
    silent_background: bool,
) -> Result<String, String> {
    let Ok(_install_guard) = state.update_install_lock.try_lock() else {
        return Err("更新安装正在进行中，请稍候...".to_string());
    };

    let (manifest_url, auth_token) = {
        let s = state.settings.lock().await;
        (
            resolve_effective_manifest_url(&s.update.manifest_url),
            s.update.auth_token.clone(),
        )
    };
    if manifest_url.is_empty() {
        return Err("未配置自动更新清单地址，开源版请前往 GitHub Releases 获取最新版本".to_string());
    }

    let client = build_updater_http_client(300);
    // Reuse the full authoritative manifest (preserving artifact SHA-256) if freshly fetched within 120s.
    let now_ts = Utc::now().timestamp();
    let cached_manifest = LAST_FETCHED_MANIFEST
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .filter(|(u, ts, _)| u == &manifest_url && now_ts.saturating_sub(*ts) < 120)
        .map(|(_, _, m)| m);

    let manifest: UpdateManifest = match cached_manifest {
        Some(m) => m,
        None => {
            let mut m_req = client
                .get(&manifest_url)
                .header("Cache-Control", "no-cache")
                .header("Pragma", "no-cache");
            if let Some(tok) = auth_token.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
                m_req = m_req.bearer_auth(tok);
            }
            let fetched: UpdateManifest = m_req
                .send()
                .await
                .map_err(|e| format!("拉取更新清单失败: {e}"))?
                .error_for_status()
                .map_err(|e| format!("更新清单响应错误: {e}"))?
                .json()
                .await
                .map_err(|e| format!("解析更新清单失败: {e}"))?;
            if let Ok(mut cache) = LAST_FETCHED_MANIFEST.lock() {
                *cache = Some((manifest_url.clone(), now_ts, fetched.clone()));
            }
            fetched
        }
    };

    let latest_clean = manifest.version.trim().trim_start_matches(['v', 'V']).to_string();
    if !is_newer_version(&latest_clean, current_app_version()) {
        return Ok(format!("当前已是最新版本 v{}", current_app_version()));
    }

    let platform = current_platform_key();
    let artifact = select_platform_artifact(&manifest, &platform)
        .ok_or_else(|| format!("更新清单中未提供当前平台（{platform}）的更新包"))?;

    let kind = if artifact.kind.trim().is_empty() {
        infer_artifact_kind(&artifact.url).to_string()
    } else {
        artifact.kind.trim().to_ascii_lowercase()
    };

    if kind == "external" {
        let _ = open::that(&artifact.url);
        return Ok(format!("已在浏览器中打开 v{latest_clean} 下载页"));
    }

    // Download stream with SHA-256 hashing & progress reporting
    {
        let mut guard = state.update_state.lock().await;
        guard.state = "downloading".to_string();
        guard.downloaded_bytes = 0;
        guard.total_bytes = artifact.size.unwrap_or(0);
        guard.progress_pct = 0.0;
        guard.error = None;
        guard.message = Some(format!("正在下载 v{latest_clean}..."));
        let snap = guard.clone();
        drop(guard);
        emit_update_status(state, &snap);
    }

    let mut d_req = client
        .get(&artifact.url)
        .header("Accept-Encoding", "identity");
    if should_attach_auth_token_for_artifact(&manifest_url, &artifact.url) {
        if let Some(tok) = auth_token.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
            d_req = d_req.bearer_auth(tok);
        }
    }
    let resp = match d_req.send().await {
        Ok(r) => match r.error_for_status() {
            Ok(ok_r) => ok_r,
            Err(e) => {
                let msg = format!("下载更新包返回错误: {e}");
                let mut guard = state.update_state.lock().await;
                guard.state = "error".to_string();
                guard.error = Some(msg.clone());
                guard.message = Some(msg.clone());
                let snap = guard.clone();
                drop(guard);
                emit_update_status(state, &snap);
                return Err(msg);
            }
        },
        Err(e) => {
            let msg = format!("下载更新包失败: {e}");
            let mut guard = state.update_state.lock().await;
            guard.state = "error".to_string();
            guard.error = Some(msg.clone());
            guard.message = Some(msg.clone());
            let snap = guard.clone();
            drop(guard);
            emit_update_status(state, &snap);
            return Err(msg);
        }
    };

    let total_bytes = resp.content_length().or(artifact.size).unwrap_or(0);
    let tmp_dir = std::env::temp_dir().join("gravityhub_update_stage");
    std::fs::create_dir_all(&tmp_dir).map_err(|e| format!("创建临时更新目录失败: {e}"))?;
    let download_tmp = tmp_dir.join(format!("payload-{}.tmp", uuid::Uuid::new_v4().simple()));
    let mut out_file =
        std::fs::File::create(&download_tmp).map_err(|e| format!("创建临时下载文件失败: {e}"))?;

    let mut hasher = Sha256::new();
    let mut downloaded: u64 = 0;
    let mut last_emit_ms: i64 = 0;
    let mut stream = resp.bytes_stream();
    while let Some(chunk_res) = stream.next().await {
        let chunk = match chunk_res {
            Ok(c) => c,
            Err(e) => {
                let _ = std::fs::remove_file(&download_tmp);
                let msg = format!("下载中断: {e}");
                let mut guard = state.update_state.lock().await;
                guard.state = "error".to_string();
                guard.error = Some(msg.clone());
                let snap = guard.clone();
                drop(guard);
                emit_update_status(state, &snap);
                return Err(msg);
            }
        };
        if let Err(e) = out_file.write_all(&chunk) {
            let _ = std::fs::remove_file(&download_tmp);
            return Err(format!("写入下载缓存失败: {e}"));
        }
        hasher.update(&chunk);
        downloaded += chunk.len() as u64;

        let now_ms = Utc::now().timestamp_millis();
        if now_ms - last_emit_ms >= 220 || (total_bytes > 0 && downloaded >= total_bytes) {
            last_emit_ms = now_ms;
            let pct = if total_bytes > 0 {
                ((downloaded as f64 / total_bytes as f64) * 100.0).min(100.0)
            } else {
                0.0
            };
            let mut guard = state.update_state.lock().await;
            guard.downloaded_bytes = downloaded;
            guard.total_bytes = total_bytes;
            guard.progress_pct = pct;
            guard.message = Some(if total_bytes > 0 {
                format!(
                    "正在下载 v{latest_clean} ({:.1} / {:.1} MB)",
                    downloaded as f64 / 1_048_576.0,
                    total_bytes as f64 / 1_048_576.0
                )
            } else {
                format!(
                    "正在下载 v{latest_clean} ({:.1} MB)",
                    downloaded as f64 / 1_048_576.0
                )
            });
            let snap = guard.clone();
            drop(guard);
            emit_update_status(state, &snap);
        }
    }
    let _ = out_file.sync_all();
    drop(out_file);

    // Verify SHA-256 digest when provided
    let actual_sha = format!("{:x}", hasher.finalize());
    if let Some(expected_sha) = artifact
        .sha256
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
    {
        if actual_sha != expected_sha {
            let _ = std::fs::remove_file(&download_tmp);
            let msg = format!(
                "更新包 SHA-256 校验失败（期望 {}…，实得 {}…）",
                &expected_sha[..expected_sha.len().min(12)],
                &actual_sha[..actual_sha.len().min(12)]
            );
            let mut guard = state.update_state.lock().await;
            guard.state = "error".to_string();
            guard.error = Some(msg.clone());
            let snap = guard.clone();
            drop(guard);
            emit_update_status(state, &snap);
            return Err(msg);
        }
    }

    {
        let mut guard = state.update_state.lock().await;
        guard.state = "installing".to_string();
        guard.progress_pct = 100.0;
        guard.message = Some(format!("校验通过，正在静默安装 v{latest_clean}..."));
        let snap = guard.clone();
        drop(guard);
        emit_update_status(state, &snap);
    }

    if kind == "nsis_installer" {
        let installer_path = tmp_dir.join(format!("GravityHub-{latest_clean}-setup.exe"));
        let _ = std::fs::remove_file(&installer_path);
        std::fs::rename(&download_tmp, &installer_path)
            .map_err(|e| format!("准备安装包失败: {e}"))?;

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x08000000;
            std::process::Command::new(&installer_path)
                .arg("/S")
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .map_err(|e| format!("拉起静默安装包失败: {e}"))?;
        }
        if let Some(app) = state.app_handle.get().cloned() {
            crate::runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                crate::graceful_quit_app(&app);
            });
        }
        return Ok(format!("已启动 v{latest_clean} 静默安装程序"));
    }

    // In-place atomic binary hot-swap (`binary_gz` or raw `binary`)
    let current_exe = std::env::current_exe()
        .map_err(|e| format!("读取当前程序路径失败: {e}"))?;
    let staged_path = staged_binary_path_for(&current_exe)?;
    let kind_clone = kind.clone();
    let dl_clone = download_tmp.clone();
    let staged_clone = staged_path.clone();

    tokio::task::spawn_blocking(move || -> Result<(), String> {
        let _ = std::fs::remove_file(&staged_clone);
        if kind_clone == "binary_gz" {
            let src = std::fs::File::open(&dl_clone)
                .map_err(|e| format!("读取压缩更新包失败: {e}"))?;
            let mut decoder = GzDecoder::new(src);
            let mut dst = std::fs::File::create(&staged_clone)
                .map_err(|e| format!("写入暂存更新文件失败（请检查安装目录权限）: {e}"))?;
            std::io::copy(&mut decoder, &mut dst)
                .map_err(|e| format!("解压更新包失败: {e}"))?;
            let _ = dst.sync_all();
        } else {
            std::fs::copy(&dl_clone, &staged_clone)
                .map_err(|e| format!("复制更新文件到程序目录失败: {e}"))?;
        }
        let _ = std::fs::remove_file(&dl_clone);

        // Verify executable header before swapping
        let mut head = [0u8; 8];
        {
            use std::io::Read;
            let mut f = std::fs::File::open(&staged_clone)
                .map_err(|e| format!("读取暂存程序失败: {e}"))?;
            let n = f
                .read(&mut head)
                .map_err(|e| format!("校验暂存程序头失败: {e}"))?;
            if let Err(err) = verify_executable_magic(&head[..n]) {
                let _ = std::fs::remove_file(&staged_clone);
                return Err(err);
            }
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&staged_clone, std::fs::Permissions::from_mode(0o755));
        }
        Ok(())
    })
    .await
    .map_err(|e| format!("安装任务异常: {e}"))??;

    let (launch_exe, swapped) = crate::prepare_staged_update_for_relaunch(true)?;
    if !swapped {
        return Err("未能定位已暂存的更新文件".to_string());
    }

    // In headless mode, staged update is swapped in-place on disk; restart is managed by systemd/caller.
    #[cfg(not(feature = "gui"))]
    {
        let _ = launch_exe;
        let _ = silent_background;
        let _ = state;
        return Ok(format!(
            "v{latest_clean} 已完成校验并原地替换（无头模式请重启 gravityhubd 进程/服务生效）"
        ));
    }

    #[cfg(feature = "gui")]
    {
        use tauri::Manager;
        let app = state
            .app_handle
            .get()
            .cloned()
            .ok_or_else(|| "应用句柄未就绪，无法自动重启完成更新".to_string())?;

        // If silent auto-install was triggered while main window is hidden in tray, relaunch silently in tray
        let relaunch_hidden = if silent_background {
            app.get_webview_window("main")
                .and_then(|w| w.is_visible().ok())
                .map(|vis| !vis)
                .unwrap_or(true)
        } else {
            false
        };

        let state_for_log = state.clone();
        *state_for_log.last_sync_event.lock().await = Some(format!(
            "{} 已安装 GravityHub v{}，正在无缝重启...",
            chrono::Local::now().format("%H:%M:%S"),
            latest_clean
        ));

        let bridge_shutdown = state.bridge_shutdown.clone();
        crate::runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
            bridge_shutdown.notify_waiters();
            tokio::time::sleep(std::time::Duration::from_millis(80)).await;
            crate::execute_main_thread_relaunch(&app, launch_exe, relaunch_hidden);
        });

        Ok(format!("v{latest_clean} 已完成校验并原地替换，正在无缝重启..."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_semver_comparison_cases() {
        assert!(is_newer_version("0.2.0", "0.1.0"));
        assert!(is_newer_version("v0.2.1", "0.2.0"));
        assert!(is_newer_version("1.0.0", "0.9.99"));
        assert!(is_newer_version("0.2.0", "0.2.0-beta.1"));
        assert!(!is_newer_version("0.2.0", "0.2.0"));
        assert!(!is_newer_version("0.1.9", "0.2.0"));
        assert!(!is_newer_version("0.2.0-beta.1", "0.2.0"));
        assert!(!is_newer_version("not-a-version", "0.2.0"));
    }

    #[test]
    fn test_normalize_release_notes_strips_duplicate_numbers() {
        let input = vec![
            "1. 新增主账号防反写守卫".to_string(),
            "2、修复同秒误报".to_string(),
            "- 新增右上角更新弹窗".to_string(),
            "   ".to_string(),
        ];
        assert_eq!(
            normalize_release_notes(&input, None),
            vec![
                "新增主账号防反写守卫".to_string(),
                "修复同秒误报".to_string(),
                "新增右上角更新弹窗".to_string(),
            ]
        );

        let fallback = normalize_release_notes(&[], Some("1) 第一条\n2) 第二条\n"));
        assert_eq!(
            fallback,
            vec!["第一条".to_string(), "第二条".to_string()]
        );
    }

    #[test]
    fn test_gzip_binary_roundtrip_and_sha256_integrity() {
        use flate2::{write::GzEncoder, Compression};
        let mut raw = vec![b'M', b'Z', 0x90, 0x00];
        raw.extend_from_slice(b"GRAVITYHUB_FAKE_PAYLOAD_V2");

        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&raw).unwrap();
        let gz_bytes = enc.finish().unwrap();

        let digest = format!("{:x}", Sha256::digest(&gz_bytes));
        assert_eq!(digest.len(), 64);

        let mut dec = GzDecoder::new(gz_bytes.as_slice());
        let mut decoded = Vec::new();
        std::io::Read::read_to_end(&mut dec, &mut decoded).unwrap();
        assert_eq!(decoded, raw);
        #[cfg(target_os = "windows")]
        assert!(verify_executable_magic(&decoded).is_ok());
    }

    #[test]
    fn test_resolve_effective_manifest_url_fallback_and_opt_out() {
        let def = crate::models::default_update_manifest_url();
        assert!(!def.is_empty());
        assert!(def.ends_with("/latest.json"));
        assert_eq!(resolve_effective_manifest_url(""), def);
        assert_eq!(resolve_effective_manifest_url("   "), def);
        assert_eq!(resolve_effective_manifest_url("off"), "");
        assert_eq!(resolve_effective_manifest_url("DISABLED"), "");
        assert_eq!(
            resolve_effective_manifest_url("  https://custom.example/latest.json  "),
            "https://custom.example/latest.json"
        );
    }

    #[test]
    fn test_updater_auth_token_same_origin_only() {
        assert!(should_attach_auth_token_for_artifact(
            "https://updates.example.com/gravityhub/latest.json",
            "https://updates.example.com/releases/app.exe.gz"
        ));
        assert!(!should_attach_auth_token_for_artifact(
            "https://updates.example.com/gravityhub/latest.json",
            "https://cdn.other.example/releases/app.exe.gz"
        ));
        assert!(!should_attach_auth_token_for_artifact(
            "https://updates.example.com:8443/latest.json",
            "https://updates.example.com/app.exe.gz"
        ));
        assert!(!should_attach_auth_token_for_artifact(
            "https://updates.example.com/latest.json",
            "http://updates.example.com/app.exe.gz"
        ));
    }
}
