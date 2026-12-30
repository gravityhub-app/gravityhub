use crate::cdp_retry::{self, RetryRateLimiter};
use crate::instances;
use crate::models::{
    AccountRecord, AppSettings, FailoverSettings, InstanceInfo, QuotaSnapshot, UpdateStatus,
    WeeklyWarmupRuntime,
};
use crate::usage_tracker;
use crate::vault::{self, VaultData};
use chrono::Utc;
use std::collections::{HashMap, HashSet};
use std::sync::{
    atomic::{AtomicBool, AtomicI64, Ordering},
    Arc, OnceLock,
};
use tokio::sync::Mutex;

pub struct SharedState {
    pub vault: Mutex<VaultData>,
    pub settings: Mutex<AppSettings>,
    pub pending_failover: Mutex<HashMap<String, String>>,
    pub last_switch_at: Mutex<HashMap<String, i64>>,
    pub low_quota_strikes: Mutex<HashMap<String, u32>>,
    pub last_blocked_audit_at: Mutex<HashMap<String, i64>>,
    pub last_observed_live_email: Mutex<HashMap<String, String>>,
    pub last_sync_event: Mutex<Option<String>>,
    pub model_name_map: Mutex<HashMap<String, String>>,
    pub retry_limiter: Mutex<RetryRateLimiter>,
    pub cached_instances: Mutex<Vec<InstanceInfo>>,
    pub launch_slot_lock: Mutex<()>,
    pub orca_sync_lock: Mutex<()>,
    pub instances_refresh_lock: Mutex<()>,
    pub last_instances_refresh_ms: AtomicI64,
    pub app_handle: OnceLock<crate::runtime::AppHandle>,
    pub warmup_cooldowns: Mutex<HashMap<String, i64>>,
    pub next_warmup_slot: Mutex<Option<(i64, String)>>,
    pub last_keyring_heal_at: AtomicI64,
    pub update_state: Mutex<UpdateStatus>,
    pub update_install_lock: Mutex<()>,
    pub last_silent_update_fail_at: AtomicI64,
    pub bridge_shutdown: Arc<tokio::sync::Notify>,
    pub main_window_visible: AtomicBool,
    pub readonly_mode: AtomicBool,
    pub last_full_quota_refresh_at: AtomicI64,
    pub full_quota_refresh_lock: Mutex<()>,
    pub quota_failure_backoff: Mutex<HashMap<String, (u32, i64)>>,
    pub last_live_recheck_at: Mutex<HashMap<String, i64>>,
    pub next_hot_quota_check_at: AtomicI64,
    pub last_usage_collect_at: AtomicI64,
    pub cli_override_keyring_email: Mutex<Option<String>>,
    pub in_flight_quota_emails: Arc<std::sync::Mutex<HashSet<String>>>,
}

pub struct AccountQuotaFlightGuard {
    set: Arc<std::sync::Mutex<HashSet<String>>>,
    key: String,
}

impl Drop for AccountQuotaFlightGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = self.set.lock() {
            g.remove(&self.key);
        }
    }
}

pub fn try_acquire_account_quota_flight(
    state: &Arc<SharedState>,
    email: &str,
) -> Option<AccountQuotaFlightGuard> {
    let key = email.trim().to_lowercase();
    if key.is_empty() {
        return None;
    }
    let mut g = state.in_flight_quota_emails.lock().ok()?;
    if g.insert(key.clone()) {
        Some(AccountQuotaFlightGuard {
            set: state.in_flight_quota_emails.clone(),
            key,
        })
    } else {
        None
    }
}

impl SharedState {
    pub fn new() -> Self {
        let v = vault::load_vault().unwrap_or_default();
        let s = vault::load_settings();
        let init_update = crate::updater::initial_update_status(s.update.last_checked_at);
        Self {
            vault: Mutex::new(v),
            settings: Mutex::new(s),
            pending_failover: Mutex::new(HashMap::new()),
            last_switch_at: Mutex::new(HashMap::new()),
            low_quota_strikes: Mutex::new(HashMap::new()),
            last_blocked_audit_at: Mutex::new(HashMap::new()),
            last_observed_live_email: Mutex::new(HashMap::new()),
            last_sync_event: Mutex::new(None),
            model_name_map: Mutex::new(crate::model_registry::get_model_catalog_snapshot()),
            retry_limiter: Mutex::new(RetryRateLimiter::new()),
            cached_instances: Mutex::new(Vec::new()),
            launch_slot_lock: Mutex::new(()),
            orca_sync_lock: Mutex::new(()),
            instances_refresh_lock: Mutex::new(()),
            last_instances_refresh_ms: AtomicI64::new(0),
            app_handle: OnceLock::new(),
            warmup_cooldowns: Mutex::new(HashMap::new()),
            next_warmup_slot: Mutex::new(None),
            last_keyring_heal_at: AtomicI64::new(0),
            update_state: Mutex::new(init_update),
            update_install_lock: Mutex::new(()),
            last_silent_update_fail_at: AtomicI64::new(0),
            bridge_shutdown: Arc::new(tokio::sync::Notify::new()),
            main_window_visible: AtomicBool::new(false),
            readonly_mode: AtomicBool::new(false),
            last_full_quota_refresh_at: AtomicI64::new(0),
            full_quota_refresh_lock: Mutex::new(()),
            quota_failure_backoff: Mutex::new(HashMap::new()),
            last_live_recheck_at: Mutex::new(HashMap::new()),
            next_hot_quota_check_at: AtomicI64::new(0),
            last_usage_collect_at: AtomicI64::new(0),
            cli_override_keyring_email: Mutex::new(None),
            in_flight_quota_emails: Arc::new(std::sync::Mutex::new(HashSet::new())),
        }
    }
}

/// Pre-mark `last_switch_at` BEFORE executing a slot switch so concurrent 4s daemon ticks
/// never misclassify an in-flight GravityHub switch as an `external_drift`.
pub async fn mark_slot_switch_started(state: &Arc<SharedState>, slot_id: &str) {
    state
        .last_switch_at
        .lock()
        .await
        .insert(slot_id.to_string(), Utc::now().timestamp());
}

/// Refresh `last_switch_at` after a successful slot switch and persist `desired_primary_email`
/// when `slot_id == "primary"` so the Primary Keyring Guard immediately protects the target account.
pub async fn mark_slot_switch_finished(
    state: &Arc<SharedState>,
    slot_id: &str,
    target_email: Option<&str>,
) {
    let now = Utc::now().timestamp();
    state
        .last_switch_at
        .lock()
        .await
        .insert(slot_id.to_string(), now);
    if let Some(em) = target_email
        .map(|s| s.trim().to_lowercase())
        .filter(|s| s.contains('@'))
    {
        state
            .last_observed_live_email
            .lock()
            .await
            .insert(slot_id.to_string(), em.clone());
        if slot_id == "primary" {
            // An explicit primary desktop switch reclaims the shared OS keyring from any prior CLI override.
            *state.cli_override_keyring_email.lock().await = None;
            let mut s = state.settings.lock().await;
            if s.desired_primary_email.as_deref() != Some(em.as_str()) {
                s.desired_primary_email = Some(em);
                let _ = vault::save_settings(&s);
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyringGuardAction {
    Noop,
    HealKeyring {
        expected_email: String,
        polluted_email: String,
    },
    AdoptManualPrimary {
        new_email: String,
    },
}

/// Pure decision function for Primary Keyring Guard:
/// - If the primary window is live-verified on `desired_primary` and the OS keyring or primary token file
///   has been overwritten to another account by an external process (e.g., an unisolated old `agy.exe`),
///   immediately heal the shared credential back to `desired_primary`.
/// - If the user explicitly signed out and logged into another account in the official primary window
///   (`live == keyring == new_email`), adopt `new_email` as the new `desired_primary` without fighting them.
pub fn evaluate_primary_keyring_guard(
    desired_primary: Option<&str>,
    primary_running: bool,
    primary_live_verified: bool,
    primary_live_email: Option<&str>,
    keyring_email: Option<&str>,
    standalone_file_email: Option<&str>,
    recent_self_switch: bool,
    in_cooldown: bool,
) -> KeyringGuardAction {
    if !primary_running || !primary_live_verified || recent_self_switch {
        return KeyringGuardAction::Noop;
    }
    let Some(live) = primary_live_email
        .map(|s| s.trim().to_lowercase())
        .filter(|s| s.contains('@'))
    else {
        return KeyringGuardAction::Noop;
    };
    let desired = desired_primary
        .map(|s| s.trim().to_lowercase())
        .filter(|s| s.contains('@'));
    let kr = keyring_email
        .map(|s| s.trim().to_lowercase())
        .filter(|s| s.contains('@'));
    let file_em = standalone_file_email
        .map(|s| s.trim().to_lowercase())
        .filter(|s| s.contains('@'));

    // First-run bootstrap or genuine manual Sign Out -> Sign In inside the official primary app
    if desired.as_deref() != Some(live.as_str()) {
        if kr.as_deref() == Some(live.as_str()) {
            return KeyringGuardAction::AdoptManualPrimary { new_email: live };
        }
        return KeyringGuardAction::Noop;
    }

    if in_cooldown {
        return KeyringGuardAction::Noop;
    }

    // Primary window is live on `desired`, check whether external process polluted keyring or token file
    if let Some(kr_em) = kr.as_deref() {
        if kr_em != live.as_str() {
            return KeyringGuardAction::HealKeyring {
                expected_email: live,
                polluted_email: kr_em.to_string(),
            };
        }
    }
    if let Some(f_em) = file_em.as_deref() {
        if f_em != live.as_str() {
            return KeyringGuardAction::HealKeyring {
                expected_email: live,
                polluted_email: f_em.to_string(),
            };
        }
    }

    KeyringGuardAction::Noop
}

async fn run_primary_keyring_guard_tick(
    state: &Arc<SharedState>,
    insts: &[InstanceInfo],
    switch_snap: &HashMap<String, i64>,
) {
    if state.readonly_mode.load(Ordering::Relaxed) {
        return;
    }
    let Some(primary) = insts.iter().find(|i| i.is_primary) else {
        return;
    };
    if !primary.running || !primary.email_verified_live {
        return;
    }

    // Never interfere while Orca native sync temporarily borrows `gemini:antigravity`
    let Ok(_orca_guard) = state.orca_sync_lock.try_lock() else {
        return;
    };

    let now = Utc::now().timestamp();
    let recent_self_switch = switch_snap
        .get("primary")
        .map(|&t| now - t <= 35)
        .unwrap_or(false);
    let last_heal = state.last_keyring_heal_at.load(Ordering::Relaxed);
    let in_cooldown = last_heal > 0 && now - last_heal < KEYRING_GUARD_COOLDOWN_SECS;
    let desired = state.settings.lock().await.desired_primary_email.clone();

    let (kr_email, file_email, unified_matches_live) = tokio::task::spawn_blocking({
        let live_em = primary
            .email
            .as_deref()
            .map(|s| s.trim().to_lowercase())
            .unwrap_or_default();
        move || {
            let kr = instances::read_primary_keyring_email();
            let file_em = instances::read_primary_standalone_token_email();
            let unified_ok = crate::credential::read_primary_unified_credential()
                .ok()
                .flatten()
                .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
                .and_then(|v| {
                    v.get("id_token_email")
                        .and_then(|x| x.as_str())
                        .map(|s| s.trim().to_lowercase())
                })
                .map(|u_em| !live_em.is_empty() && u_em == live_em)
                .unwrap_or(false);
            (kr, file_em, unified_ok)
        }
    })
    .await
    .unwrap_or((None, None, false));

    let action = evaluate_primary_keyring_guard(
        desired.as_deref(),
        primary.running,
        primary.email_verified_live,
        primary.email.as_deref(),
        kr_email.as_deref(),
        file_email.as_deref(),
        recent_self_switch,
        in_cooldown,
    );

    match action {
        KeyringGuardAction::Noop => {}
        KeyringGuardAction::AdoptManualPrimary { new_email } => {
            let mut s = state.settings.lock().await;
            if s.desired_primary_email.as_deref() != Some(new_email.as_str()) {
                s.desired_primary_email = Some(new_email);
                let _ = vault::save_settings(&s);
            }
        }
        KeyringGuardAction::HealKeyring {
            expected_email,
            polluted_email,
        } => {
            // Respect deliberate CLI account switches initiated by the user via GravityHub.
            if let Some(cli_override) = state.cli_override_keyring_email.lock().await.clone() {
                if cli_override.eq_ignore_ascii_case(&polluted_email) {
                    return;
                }
            }
            // If the user is actively signed in via Antigravity 2.40+ official unified credential
            // matching `live`, never overwrite/delete their unified session just because a legacy file differs.
            if unified_matches_live {
                return;
            }
            let maybe_acc = {
                let v = state.vault.lock().await;
                v.accounts
                    .iter()
                    .find(|a| a.email.trim().eq_ignore_ascii_case(&expected_email))
                    .cloned()
            };
            let Some(mut acc) = maybe_acc else {
                return;
            };
            let exp_key = acc.email.trim().to_lowercase();
            let in_backoff = state
                .quota_failure_backoff
                .lock()
                .await
                .get(&exp_key)
                .map(|(_, until)| now < *until)
                .unwrap_or(false);
            if in_backoff {
                return;
            }
            // Stamp cooldown BEFORE any Google OAuth call so failures never spin in a 4s loop.
            let Some(_flight) = try_acquire_account_quota_flight(state, &acc.email) else {
                return;
            };
            state.last_keyring_heal_at.store(now, Ordering::Relaxed);
            let Ok(client) = crate::google_api::build_http_client_for_account(&acc) else {
                record_quota_attempt_outcome(state, &acc.email, false, now).await;
                return;
            };
            match crate::google_api::ensure_access_token_for_credential(&client, &mut acc).await {
                Ok(tok) => {
                    record_quota_attempt_outcome(state, &acc.email, true, now).await;
                    let payload = crate::credential::build_antigravity_oauth_payload(&acc, &tok);
                    let write_res = tokio::task::spawn_blocking(move || {
                        crate::credential::write_primary_credential(&payload)
                    })
                    .await
                    .unwrap_or_else(|e| Err(format!("写回主凭据线程失败: {e}")));

                    if write_res.is_ok() {
                        {
                            let mut v = state.vault.lock().await;
                            vault::upsert_account(&mut v, acc.clone());
                            let _ = vault::save_vault(&v);
                        }
                        let tier = acc
                            .quota
                            .as_ref()
                            .map(|q| q.plan_tier.clone())
                            .unwrap_or_default();
                        let from_em = polluted_email.clone();
                        let to_em = expected_email.clone();
                        let reason = format!(
                            "检测到外部进程（如旧 agy CLI）将共享凭据 gemini:antigravity 改写为 {polluted_email}，防反写守卫已静默还原为期望主号 {expected_email}（未重启主窗）"
                        );
                        let _ = tokio::task::spawn_blocking(move || {
                            let _ = usage_tracker::record_switch_event(
                                "primary",
                                &from_em,
                                &to_em,
                                "keyring_guard_heal",
                                &tier,
                                None,
                                None,
                                true,
                                "ok",
                                &reason,
                            );
                        })
                        .await;
                        *state.last_sync_event.lock().await = Some(format!(
                            "{} 防反写守卫已自动拦回共享凭据污染 ({} -> {})，主窗不受影响",
                            chrono::Local::now().format("%H:%M:%S"),
                            polluted_email,
                            expected_email
                        ));
                    }
                }
                Err(err) => {
                    record_quota_attempt_outcome_with_err(state, &acc.email, false, Some(&err), now)
                        .await;
                }
            }
        }
    }
}

async fn run_background_update_tick(state: &Arc<SharedState>) {
    run_background_update_tick_with_cooldown(state, 24 * 3600).await;
}

pub async fn run_background_update_tick_with_cooldown(
    state: &Arc<SharedState>,
    min_cooldown_secs: i64,
) {
    let upd_cfg = state.settings.lock().await.update.clone();
    if !upd_cfg.auto_check || upd_cfg.manifest_url.trim().is_empty() {
        return;
    }
    let now_pre = Utc::now().timestamp();
    let last_checked = state
        .update_state
        .lock()
        .await
        .last_checked_at
        .or(upd_cfg.last_checked_at)
        .unwrap_or(0);
    if last_checked > 0 && now_pre.saturating_sub(last_checked) < min_cooldown_secs {
        return;
    }
    let Ok(status) = crate::updater::check_for_updates(state, None).await else {
        return;
    };
    if !status.has_update || !upd_cfg.silent_auto_install {
        return;
    }
    let kind = status.artifact_kind.as_deref().unwrap_or("");
    if !matches!(kind, "binary_gz" | "binary" | "nsis_installer") {
        return;
    }
    let now = Utc::now().timestamp();
    let last_fail = state.last_silent_update_fail_at.load(Ordering::Relaxed);
    if last_fail > 0 && now - last_fail < 1800 {
        return;
    }
    // Avoid relaunching during an active slot switch or Orca sync window
    let recent_switch = state
        .last_switch_at
        .lock()
        .await
        .values()
        .any(|&ts| now - ts < 25);
    if recent_switch {
        return;
    }
    let Ok(_orca_idle) = state.orca_sync_lock.try_lock() else {
        return;
    };
    drop(_orca_idle);

    if crate::updater::download_and_install_update(state, true)
        .await
        .is_err()
    {
        state
            .last_silent_update_fail_at
            .store(Utc::now().timestamp(), Ordering::Relaxed);
    }
}

/// Compute the dynamic maximum visible model count among healthy accounts (zero hardcoded model names).
pub fn max_healthy_model_count(accounts: &[AccountRecord]) -> usize {
    accounts
        .iter()
        .filter(|a| a.is_schedulable())
        .filter_map(|a| a.quota.as_ref().map(|q| q.model_count))
        .max()
        .unwrap_or(0)
}

/// Unified dynamic sorting rule:
/// Ultra/Pro tier + dynamic model coverage (relative to pool max) + live dynamic pool remaining quota.
/// Excludes TOS-banned/disabled/expired accounts.
pub fn score_account_with_baseline(acc: &AccountRecord, max_model_count: usize) -> f64 {
    if !acc.is_schedulable() {
        return -1000.0;
    }
    let Some(ref q) = acc.quota else {
        return 10.0;
    };
    let tier_bonus = crate::models::plan_tier_rank_score(&q.plan_tier);
    let model_bonus = if max_model_count > 0 && q.model_count > 0 {
        let coverage = (q.model_count as f64 / max_model_count as f64).clamp(0.0, 1.0);
        let full_tier_bonus = if q.model_count >= max_model_count.saturating_sub(2) {
            60.0
        } else {
            0.0
        };
        coverage * 140.0 + full_tier_bonus
    } else {
        0.0
    };
    let pool_score = if !q.pools.is_empty() {
        let sum: f64 = q
            .pools
            .iter()
            .map(|p| {
                if p.window_label == "5h" {
                    p.remaining_pct * 1.5
                } else {
                    p.remaining_pct
                }
            })
            .sum();
        sum / (q.pools.len() as f64) * 2.0
    } else {
        q.five_hour.remaining_pct * 2.0 + q.seven_day.remaining_pct
    };
    tier_bonus + model_bonus + pool_score
}

#[derive(Debug, Clone, PartialEq)]
pub enum QuotaEval {
    Healthy {
        pct: f64,
        threshold: f64,
    },
    Exhausted {
        pct: f64,
        threshold: f64,
        family: Option<&'static str>,
        detail: String,
    },
    Indeterminate(String),
}

/// Resolve tier-aware 5h failover threshold:
/// - FREE: `None` (free tier has no 5h window; never auto-failover on missing/0% 5h)
/// - ULTRA_20X / ULTRA_5X / ULTRA: `ultra_threshold_pct` (default 2.0%)
/// - PRO / other paid tiers: `threshold_pct` (default 8.0%)
pub fn effective_failover_threshold(plan_tier: &str, settings: &FailoverSettings) -> Option<f64> {
    if crate::models::is_free_plan_tier(plan_tier) {
        return None;
    }
    if crate::models::is_high_tier_plan(plan_tier) {
        Some(settings.ultra_threshold_pct.clamp(0.0, 50.0))
    } else {
        Some(settings.threshold_pct.clamp(0.0, 80.0))
    }
}

fn verified_pool_pct(q: &QuotaSnapshot, family: &str, window: &str) -> Option<f64> {
    let from_pools = q
        .pools
        .iter()
        .filter(|p| {
            p.window_label == window
                && p.is_verified()
                && match family {
                    "3p" => p.is_3p_pool(),
                    "gemini" => p.is_gemini_pool(),
                    _ => true,
                }
        })
        .map(|p| p.remaining_pct)
        .reduce(f64::min);
    if from_pools.is_some() {
        return from_pools;
    }
    match (family, window) {
        ("gemini", "5h") if q.five_hour.is_verified() => Some(q.five_hour.remaining_pct),
        ("gemini", "7d") if q.seven_day.is_verified() => Some(q.seven_day.remaining_pct),
        _ => None,
    }
}

fn is_weekly_pool_locked(q: &QuotaSnapshot, family: &str) -> bool {
    q.pools.iter().any(|p| {
        p.window_label == "7d"
            && p.status.eq_ignore_ascii_case("locked")
            && p.remaining_pct <= 0.01
            && p.reset_time.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false)
            && match family {
                "3p" => p.is_3p_pool(),
                "gemini" => p.is_gemini_pool(),
                _ => true,
            }
    })
}

/// Multi-bucket verified quota evaluator.
/// NEVER returns `Exhausted` on `unknown` / `unavailable` / missing data.
pub fn evaluate_quota_exhaustion(
    quota: &QuotaSnapshot,
    recent_family: Option<&str>,
    settings: &FailoverSettings,
) -> QuotaEval {
    let Some(threshold) = effective_failover_threshold(&quota.plan_tier, settings) else {
        return QuotaEval::Indeterminate(format!(
            "套餐 {} 无 5h 自动接续窗口，跳过",
            if quota.plan_tier.is_empty() { "UNKNOWN" } else { &quota.plan_tier }
        ));
    };

    let gemini_5h = verified_pool_pct(quota, "gemini", "5h");
    let p3_5h = verified_pool_pct(quota, "3p", "5h");
    let gemini_7d_locked = is_weekly_pool_locked(quota, "gemini");
    let p3_7d_locked = is_weekly_pool_locked(quota, "3p");

    match recent_family {
        Some("3p") => {
            if p3_7d_locked {
                return QuotaEval::Exhausted {
                    pct: 0.0,
                    threshold,
                    family: Some("3p"),
                    detail: "Claude 7d 配额池已锁定 (0.0%)".to_string(),
                };
            }
            match p3_5h {
                Some(pct) if pct <= threshold => QuotaEval::Exhausted {
                    pct,
                    threshold,
                    family: Some("3p"),
                    detail: format!("Claude 5h 池 {:.1}% <= 阈值 {:.1}%", pct, threshold),
                },
                Some(pct) => QuotaEval::Healthy { pct, threshold },
                None => QuotaEval::Indeterminate("Claude 5h 池缺少已验证读数".to_string()),
            }
        }
        Some("gemini") => {
            if gemini_7d_locked {
                return QuotaEval::Exhausted {
                    pct: 0.0,
                    threshold,
                    family: Some("gemini"),
                    detail: "Gemini 7d 配额池已锁定 (0.0%)".to_string(),
                };
            }
            match gemini_5h {
                Some(pct) if pct <= threshold => QuotaEval::Exhausted {
                    pct,
                    threshold,
                    family: Some("gemini"),
                    detail: format!("Gemini 5h 池 {:.1}% <= 阈值 {:.1}%", pct, threshold),
                },
                Some(pct) => QuotaEval::Healthy { pct, threshold },
                None => QuotaEval::Indeterminate("Gemini 5h 池缺少已验证读数".to_string()),
            }
        }
        _ => {
            // Unknown/idle model family: require EVERY verified 5h family to be depleted so we never
            // falsely swap an account that still has a full primary pool (e.g. Gemini 100% / 3p 0%).
            let mut effective_families: Vec<(&'static str, f64)> = Vec::new();
            if let Some(g) = gemini_5h {
                effective_families.push(("gemini", if gemini_7d_locked { 0.0 } else { g }));
            }
            if let Some(p) = p3_5h {
                effective_families.push(("3p", if p3_7d_locked { 0.0 } else { p }));
            }
            if effective_families.is_empty() {
                // Fall back to any other verified custom 5h pool
                let other: Vec<f64> = quota
                    .pools
                    .iter()
                    .filter(|p| p.window_label == "5h" && p.is_verified())
                    .map(|p| p.remaining_pct)
                    .collect();
                if other.is_empty() {
                    return QuotaEval::Indeterminate("无任何已验证的 5h 配额池读数".to_string());
                }
                let max_pct = other.into_iter().reduce(f64::max).unwrap_or(100.0);
                return if max_pct <= threshold {
                    QuotaEval::Exhausted {
                        pct: max_pct,
                        threshold,
                        family: None,
                        detail: format!("全部已验证 5h 池最高仅 {:.1}% <= 阈值 {:.1}%", max_pct, threshold),
                    }
                } else {
                    QuotaEval::Healthy { pct: max_pct, threshold }
                };
            }
            let max_pct = effective_families
                .iter()
                .map(|(_, v)| *v)
                .reduce(f64::max)
                .unwrap_or(100.0);
            if max_pct <= threshold {
                let summary = effective_families
                    .iter()
                    .map(|(k, v)| format!("{k}={v:.1}%"))
                    .collect::<Vec<_>>()
                    .join(", ");
                QuotaEval::Exhausted {
                    pct: max_pct,
                    threshold,
                    family: if effective_families.len() == 1 {
                        Some(effective_families[0].0)
                    } else {
                        None
                    },
                    detail: format!("全部已验证 5h 池见底 ({summary}) <= 阈值 {threshold:.1}%"),
                }
            } else {
                QuotaEval::Healthy { pct: max_pct, threshold }
            }
        }
    }
}

/// Strictly select a verified, significantly healthier failover target.
/// Requires verified quota > `threshold + 5%` AND at least `15%` higher than `current_pct`
/// (and matching 7d pool not locked) to prevent ping-pong thrashing.
pub fn pick_best_candidate_verified(
    accounts: &[AccountRecord],
    exclude_emails: &HashSet<String>,
    current_pct: f64,
    threshold_pct: f64,
    target_family: Option<&str>,
) -> Option<String> {
    let min_required = (threshold_pct + 5.0).max(current_pct + 15.0).min(95.0);
    let max_models = max_healthy_model_count(accounts);
    let mut candidates: Vec<(&AccountRecord, f64)> = accounts
        .iter()
        .filter(|a| {
            let em = a.email.trim().to_lowercase();
            if exclude_emails.contains(&em) || !a.is_schedulable() {
                return false;
            }
            let Some(ref q) = a.quota else {
                return false;
            };
            if q.is_free_tier() {
                return false;
            }
            let fam = target_family.unwrap_or("gemini");
            if is_weekly_pool_locked(q, fam) {
                return false;
            }
            let Some(cand_pct) = verified_pool_pct(q, fam, "5h") else {
                return false;
            };
            cand_pct >= min_required
        })
        .map(|a| (a, score_account_with_baseline(a, max_models)))
        .collect();
    candidates.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    candidates.first().map(|(a, _)| a.email.clone())
}

pub fn pick_best_candidate(
    accounts: &[AccountRecord],
    exclude_emails: &HashSet<String>,
    threshold_pct: f64,
) -> Option<String> {
    let max_models = max_healthy_model_count(accounts);
    let mut candidates: Vec<(&AccountRecord, f64)> = accounts
        .iter()
        .filter(|a| {
            let em = a.email.trim().to_lowercase();
            if exclude_emails.contains(&em) {
                return false;
            }
            if !a.is_schedulable() {
                return false;
            }
            if let Some(ref q) = a.quota {
                q.five_hour.is_verified() && q.five_hour.remaining_pct > threshold_pct + 5.0
            } else {
                false
            }
        })
        .map(|a| (a, score_account_with_baseline(a, max_models)))
        .collect();
    candidates.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    candidates.first().map(|(a, _)| a.email.clone())
}

/// Collect accurate `(cascade_id, account_email)` attribution pairs without cross-window sync pollution:
/// - Always requires `email_verified_live == true` (never attribute based on stale disk fallback).
/// - When >= 2 windows are running, ONLY attribute `status == "running"` sessions so cross-window
///   `LoadTrajectory` synced `idle` sessions never bounce back and forth between accounts every tick.
pub fn collect_cli_attribution_pairs_for(
    cli_email: Option<&str>,
    cli_procs: &[crate::models::AgyCliProcessInfo],
    cli_conv_dir: Option<&std::path::Path>,
    now_ts: i64,
) -> Vec<(String, String)> {
    let Some(em) = cli_email
        .map(|s| s.trim().to_lowercase())
        .filter(|s| s.contains('@'))
    else {
        return Vec::new();
    };
    let mut sids: HashSet<String> = HashSet::new();
    for p in cli_procs {
        if let Some(sid) = p
            .conversation_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            sids.insert(sid.to_string());
        }
    }
    if let Some(dir) = cli_conv_dir {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for ent in entries.flatten() {
                let path = ent.path();
                let is_db = path
                    .extension()
                    .and_then(|s| s.to_str())
                    .map(|s| s.eq_ignore_ascii_case("db"))
                    .unwrap_or(false);
                if !is_db {
                    continue;
                }
                let recent = ent
                    .metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| now_ts.saturating_sub(d.as_secs() as i64) <= 86400)
                    .unwrap_or(false);
                if !recent {
                    continue;
                }
                if let Some(stem) = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    sids.insert(stem.to_string());
                }
            }
        }
    }
    let mut pairs: Vec<(String, String)> = sids.into_iter().map(|sid| (sid, em.clone())).collect();
    pairs.sort_by(|a, b| a.0.cmp(&b.0));
    pairs
}

pub fn collect_cli_attribution_pairs() -> Vec<(String, String)> {
    let cli_email = instances::read_primary_cli_email();
    let cli_procs = instances::discover_agy_cli_processes();
    let cli_conv_dir = crate::paths::real_home_dir()
        .join(".gemini")
        .join("antigravity-cli")
        .join("conversations");
    let now_ts = Utc::now().timestamp();
    collect_cli_attribution_pairs_for(cli_email.as_deref(), &cli_procs, Some(&cli_conv_dir), now_ts)
}

pub fn collect_attribution_pairs(insts: &[InstanceInfo]) -> Vec<(String, String)> {
    let running_windows = insts.iter().filter(|i| i.running && i.email.is_some()).count();
    let mut pairs: Vec<(String, String)> = Vec::new();
    for inst in insts {
        if !inst.running || !inst.email_verified_live {
            continue;
        }
        let Some(ref em) = inst.email else {
            continue;
        };
        for s in &inst.active_sessions {
            let is_running_session = s.status.eq_ignore_ascii_case("running");
            if is_running_session || running_windows <= 1 {
                pairs.push((s.cascade_id.clone(), em.clone()));
            }
        }
    }
    pairs
}

async fn record_throttled_blocked_audit(
    state: &Arc<SharedState>,
    slot_id: &str,
    from_email: &str,
    plan_tier: &str,
    quota_before_pct: Option<f64>,
    threshold_pct: Option<f64>,
    dedupe_key: &str,
    reason: String,
) {
    let now = Utc::now().timestamp();
    let full_key = format!("{slot_id}:{dedupe_key}");
    {
        let mut map = state.last_blocked_audit_at.lock().await;
        if let Some(&prev) = map.get(&full_key) {
            if now - prev < 300 {
                return;
            }
        }
        map.insert(full_key, now);
    }
    let slot = slot_id.to_string();
    let from = from_email.to_string();
    let tier = plan_tier.to_string();
    let _ = tokio::task::spawn_blocking(move || {
        let _ = usage_tracker::record_switch_event(
            &slot,
            &from,
            "",
            "blocked_verify",
            &tier,
            quota_before_pct,
            threshold_pct,
            false,
            "skipped",
            &reason,
        );
    })
    .await;
}

/// Confirm the live `language_server` for `slot_id` is STILL running `expected_email` and currently idle
/// right before committing a credential overwrite (TOCTOU protection).
async fn verify_slot_still_idle_on_email(slot_id: &str, expected_email: &str) -> Result<(), String> {
    let sid = slot_id.to_string();
    let ls_procs = tokio::task::spawn_blocking(instances::discover_language_servers)
        .await
        .unwrap_or_default();
    let Some(ls) = ls_procs.into_iter().find(|l| l.slot_id == sid) else {
        return Err("实时复核时未找到对应 language_server 进程".to_string());
    };
    let Some(port) = ls.port else {
        return Err("实时复核时 language_server 端口不可用".to_string());
    };
    let Some(live_email) = instances::query_ls_user_email(port, &ls.csrf_token).await else {
        return Err("实时 GetUserStatus 未返回邮箱（可能网络/LS 繁忙），拒绝盲切".to_string());
    };
    if !live_email.eq_ignore_ascii_case(expected_email.trim()) {
        return Err(format!(
            "实时邮箱已变为 {live_email}（预期 {expected_email}），取消切号"
        ));
    }
    let trajs = instances::query_ls_trajectories(port, &ls.csrf_token).await;
    if trajs.iter().any(|t| t.status.eq_ignore_ascii_case("running")) {
        return Err("复核期间检测到新对话开始运行，已延后切号".to_string());
    }
    Ok(())
}

fn parse_reset_ts(opt: &Option<String>) -> Option<i64> {
    let raw = opt.as_deref()?.trim();
    if raw.is_empty() {
        return None;
    }
    chrono::DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|dt| dt.timestamp())
}

/// Returns true if any non-full quota pool on this account has already passed its `reset_time`
/// since the last quota snapshot was fetched (`updated_at < reset_ts <= now_ts`).
fn has_overdue_reset_window(acc: &AccountRecord, now_ts: i64) -> bool {
    if !acc.is_schedulable() || acc.tos_status == "unsupported_location" {
        return false;
    }
    let Some(ref q) = acc.quota else {
        return false;
    };
    let check_window = |pct: f64, reset_opt: &Option<String>| -> bool {
        if pct >= 99.99999 {
            return false;
        }
        if let Some(rts) = parse_reset_ts(reset_opt) {
            rts <= now_ts && q.updated_at <= rts + 15
        } else {
            false
        }
    };
    if check_window(q.five_hour.remaining_pct, &q.five_hour.reset_time)
        || check_window(q.seven_day.remaining_pct, &q.seven_day.reset_time)
        || check_window(q.claude.remaining_pct, &q.claude.reset_time)
        || check_window(q.argon.remaining_pct, &q.argon.reset_time)
    {
        return true;
    }
    q.pools
        .iter()
        .any(|p| check_window(p.remaining_pct, &p.reset_time))
}

pub(crate) fn compute_failure_backoff_secs(fail_count: u32) -> i64 {
    match fail_count {
        0 => 0,
        1 => 900,    // 15 minutes
        2 => 3600,   // 1 hour
        3 => 14400,  // 4 hours
        _ => 86400,  // 24 hours
    }
}

pub(crate) fn account_metadata_mutated(
    before_status: &str,
    before_checked: Option<i64>,
    before_token: Option<&str>,
    before_aicode_scope: Option<bool>,
    acc: &AccountRecord,
) -> bool {
    acc.tos_status != before_status
        || acc.tos_checked_at != before_checked
        || acc.access_token.as_deref() != before_token
        || acc.has_aicode_scope != before_aicode_scope
}

pub(crate) fn next_jittered_hot_interval_secs() -> i64 {
    use rand::Rng;
    rand::thread_rng().gen_range(43200..=57600) // 12 to 16 hours (ultra-low-frequency safety net)
}

/// Incrementally collect local Antigravity & CLI usage into `usage.db` with optional debounce.
/// Pass `min_interval_secs = 0` at critical boundaries (account switch / sync / family report)
/// so attribution and exported totals stay exact even when background scanning is dormant.
pub async fn collect_usage_incremental_now(state: &Arc<SharedState>, min_interval_secs: i64) {
    let now = Utc::now().timestamp();
    let prev = state.last_usage_collect_at.load(Ordering::Relaxed);
    if min_interval_secs > 0 && prev > 0 && now.saturating_sub(prev) < min_interval_secs {
        return;
    }
    state.last_usage_collect_at.store(now, Ordering::Relaxed);
    let insts_snap = state.cached_instances.lock().await.clone();
    let pairs = collect_attribution_pairs(&insts_snap);
    let mmap_snap = state.model_name_map.lock().await.clone();
    let _ = tokio::task::spawn_blocking(move || {
        if !pairs.is_empty() {
            let _ = usage_tracker::record_session_accounts(&pairs);
        }
        let cli_pairs = collect_cli_attribution_pairs();
        if !cli_pairs.is_empty() {
            let _ = usage_tracker::record_session_accounts(&cli_pairs);
        }
        let _ = usage_tracker::collect_official_usage(None, &mmap_snap);
    })
    .await;
}

/// Unified on-demand wakeup invoked when the user actively opens/focuses the main window OR opens the tray popover.
/// Each sub-task enforces its own cooldown/single-flight lock so repeated clicks never spam Google/Cloudflare/GitHub.
pub fn trigger_interactive_wakeup_if_needed(state: Arc<SharedState>) {
    // 1. Local incremental usage scan (<15ms, 30s debounce)
    let st_usage = state.clone();
    crate::runtime::spawn(async move {
        collect_usage_incremental_now(&st_usage, 30).await;
    });

    if state.readonly_mode.load(Ordering::Relaxed) {
        return;
    }

    // 2. Active-window hot account quota refresh (30m cooldown, single-flight)
    let _ = trigger_foreground_stale_refresh_if_needed(state.clone());

    // 3. Cloud Relay sync on interaction (only if enabled, dirty, and >=30m since last sync)
    let st_sync = state.clone();
    crate::runtime::spawn(async move {
        let ps = st_sync.settings.lock().await.peer_sync.clone();
        if !ps.auto_sync_enabled || ps.sync_mode != "cloud" {
            return;
        }
        if ps.cloud_relay_url.trim().is_empty() || ps.cloud_sync_code.trim().is_empty() {
            return;
        }
        let now = Utc::now().timestamp();
        if let Some(last) = ps.last_sync_at {
            if last > 0 && now.saturating_sub(last) < 1800 {
                return;
            }
        }
        if !crate::peer_sync::should_poll_cloud_relay_auto(&st_sync, now).await {
            return;
        }
        let _ = crate::peer_sync::run_peer_bidirectional_sync(&st_sync, false).await;
    });

    // 4. Update check on interaction (6h cooldown)
    let st_upd = state.clone();
    crate::runtime::spawn(async move {
        run_background_update_tick_with_cooldown(&st_upd, 6 * 3600).await;
    });
}

pub(crate) async fn stagger_delay_ms(min_ms: u64, max_ms: u64) {
    let ms = {
        use rand::Rng;
        rand::thread_rng().gen_range(min_ms..=max_ms)
    };
    tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
}

fn parse_retry_after_secs(err: &str) -> Option<i64> {
    let idx = err.find("Retry-After:")?;
    let rest = err[idx + "Retry-After:".len()..].trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<i64>().ok().filter(|&v| v > 0)
}

pub(crate) async fn record_quota_attempt_outcome(
    state: &Arc<SharedState>,
    email: &str,
    succeeded: bool,
    now: i64,
) {
    record_quota_attempt_outcome_with_err(state, email, succeeded, None, now).await;
}

pub(crate) async fn record_quota_attempt_outcome_with_err(
    state: &Arc<SharedState>,
    email: &str,
    succeeded: bool,
    err_msg: Option<&str>,
    now: i64,
) {
    let key = email.trim().to_lowercase();
    let mut map = state.quota_failure_backoff.lock().await;
    if succeeded {
        map.remove(&key);
    } else {
        let next_cnt = map.get(&key).map(|(c, _)| c.saturating_add(1)).unwrap_or(1);
        let curve_delay = compute_failure_backoff_secs(next_cnt);
        let retry_after = err_msg
            .and_then(parse_retry_after_secs)
            .map(|s| s.clamp(60, 86400))
            .unwrap_or(0);
        map.insert(key, (next_cnt, now + curve_delay.max(retry_after)));
    }
}

pub(crate) async fn try_reserve_live_recheck(
    state: &Arc<SharedState>,
    email: &str,
    now: i64,
    min_cooldown_secs: i64,
) -> bool {
    let key = email.trim().to_lowercase();
    if key.is_empty() {
        return false;
    }
    let in_backoff = state
        .quota_failure_backoff
        .lock()
        .await
        .get(&key)
        .map(|(_, until)| now < *until)
        .unwrap_or(false);
    if in_backoff {
        return false;
    }
    let mut map = state.last_live_recheck_at.lock().await;
    if let Some(&last) = map.get(&key) {
        if now - last < min_cooldown_secs {
            return false;
        }
    }
    map.insert(key, now);
    true
}

/// Immediately refresh only currently-running accounts whose quota reset window has just elapsed, with per-account 15m backoff.
/// Idle standby and unopened family accounts strictly produce ZERO background Google requests.
async fn refresh_overdue_reset_accounts(
    state: Arc<SharedState>,
    last_attempt: Arc<Mutex<HashMap<String, i64>>>,
) {
    let Ok(_guard) = state.full_quota_refresh_lock.try_lock() else {
        return;
    };
    let now = Utc::now().timestamp();
    let (accounts, insts, backoff_snap) = {
        let v = state.vault.lock().await;
        let insts = state.cached_instances.lock().await.clone();
        let backoff = state.quota_failure_backoff.lock().await.clone();
        (v.accounts.clone(), insts, backoff)
    };
    let running_emails: HashSet<String> = insts
        .iter()
        .filter(|i| i.running)
        .filter_map(|i| {
            i.email
                .as_deref()
                .map(|s| s.trim().to_lowercase())
                .filter(|s| s.contains('@'))
        })
        .collect();
    if running_emails.is_empty() {
        return;
    }
    let candidates: Vec<AccountRecord> = {
        let mut attempts = last_attempt.lock().await;
        let mut out = Vec::new();
        for acc in accounts {
            let key = acc.email.trim().to_lowercase();
            if !running_emails.contains(&key) {
                continue;
            }
            if !acc.is_schedulable()
                || acc.tos_status == "unsupported_location"
                || !has_overdue_reset_window(&acc, now)
            {
                continue;
            }
            if backoff_snap
                .get(&key)
                .map(|(_, until)| now < *until)
                .unwrap_or(false)
            {
                continue;
            }
            let recent = attempts.get(&key).map(|&t| now - t < 900).unwrap_or(false);
            if !recent {
                attempts.insert(key, now);
                out.push(acc);
            }
        }
        out
    };
    if candidates.is_empty() {
        return;
    }
    let mut updated: Vec<(AccountRecord, bool)> = Vec::with_capacity(candidates.len());
    for (idx, mut acc) in candidates.into_iter().enumerate() {
        if idx > 0 {
            stagger_delay_ms(2000, 5000).await;
        }
        let Some(_flight) = try_acquire_account_quota_flight(&state, &acc.email) else {
            continue;
        };
        let prev_status = acc.tos_status.clone();
        let prev_checked = acc.tos_checked_at;
        let prev_tok = acc.access_token.clone();
        let prev_scope = acc.has_aicode_scope;
        let (ok, err_opt) = match crate::google_api::build_http_client_for_account(&acc) {
            Ok(client) => match crate::google_api::fetch_account_quota(&client, &mut acc).await {
                Ok(_) => (true, None),
                Err(e) => (false, Some(e)),
            },
            Err(e) => (false, Some(e)),
        };
        let attempt_now = Utc::now().timestamp();
        record_quota_attempt_outcome_with_err(&state, &acc.email, ok, err_opt.as_deref(), attempt_now)
            .await;
        let dirty = ok
            || account_metadata_mutated(
                &prev_status,
                prev_checked,
                prev_tok.as_deref(),
                prev_scope,
                &acc,
            );
        updated.push((acc, dirty));
    }

    let any_changed = updated.iter().any(|(_, d)| *d);
    if any_changed {
        let mut guard = state.vault.lock().await;
        for (acc, dirty) in updated {
            if dirty {
                if let Some(slot) = guard
                    .accounts
                    .iter_mut()
                    .find(|a| a.email.eq_ignore_ascii_case(&acc.email))
                {
                    *slot = acc;
                }
            }
        }
        let _ = vault::save_vault(&guard);
    }
}

pub const KEYRING_GUARD_COOLDOWN_SECS: i64 = 300;
pub const FOREGROUND_STALE_REFRESH_SECS: i64 = 1800;

/// Collect the hot account set that deserves low-frequency background quota monitoring:
/// STRICTLY only accounts currently active in a running desktop Antigravity window.
/// Unopened family-bound accounts, idle standby accounts, overdue unopened accounts,
/// and disabled/non-schedulable accounts are strictly excluded (0 background network calls).
pub fn collect_hot_account_emails(
    accounts: &[AccountRecord],
    insts: &[InstanceInfo],
    _gateway_enabled: bool,
    _family_emails: &HashSet<String>,
    _now: i64,
) -> HashSet<String> {
    let mut hot: HashSet<String> = HashSet::new();
    let schedulable: HashSet<String> = accounts
        .iter()
        .filter(|a| a.is_schedulable() && a.tos_status != "unsupported_location")
        .map(|a| a.email.trim().to_lowercase())
        .collect();

    for inst in insts {
        if inst.running {
            if let Some(em) = inst
                .email
                .as_deref()
                .map(|s| s.trim().to_lowercase())
                .filter(|s| s.contains('@'))
            {
                if schedulable.contains(&em) {
                    hot.insert(em);
                }
            }
        }
    }

    hot
}

fn read_family_bound_emails_best_effort() -> HashSet<String> {
    let mut out = HashSet::new();
    let path = crate::paths::gravityhub_dir().join("family.json");
    let Ok(raw) = std::fs::read_to_string(path) else {
        return out;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return out;
    };
    if let Some(groups) = val.get("groups").and_then(|v| v.as_array()) {
        for g in groups {
            if g.get("enabled").and_then(|v| v.as_bool()) == Some(false) {
                continue;
            }
            if let Some(em) = g.get("bound_email").and_then(|v| v.as_str()) {
                let norm = em.trim().to_lowercase();
                if norm.contains('@') {
                    out.insert(norm);
                }
            }
        }
    }
    out
}

/// Tray-silent hot-tier refresh: only refreshes hot accounts (running windows, active gateway pool,
/// active family-bound accounts, or just-elapsed reset windows). Idle standby and unavailable
/// accounts produce ZERO outbound requests while minimized to the tray.
pub async fn run_hot_quota_check(state: Arc<SharedState>) {
    let Ok(_guard) = state.full_quota_refresh_lock.try_lock() else {
        return;
    };
    let now = Utc::now().timestamp();
    let (accounts, gateway_enabled, insts, backoff_snap) = {
        let v = state.vault.lock().await;
        let insts = state.cached_instances.lock().await.clone();
        let backoff = state.quota_failure_backoff.lock().await.clone();
let gw_enabled = false;
        (v.accounts.clone(), gw_enabled, insts, backoff)
    };
    let family_emails = read_family_bound_emails_best_effort();
    let hot_set = collect_hot_account_emails(&accounts, &insts, gateway_enabled, &family_emails, now);
    if hot_set.is_empty() {
        return;
    }

    let targets: Vec<AccountRecord> = accounts
        .into_iter()
        .filter(|acc| {
            if !acc.is_schedulable() || acc.tos_status == "unsupported_location" {
                return false;
            }
            let key = acc.email.trim().to_lowercase();
            if !hot_set.contains(&key) {
                return false;
            }
            if backoff_snap
                .get(&key)
                .map(|(_, until)| now < *until)
                .unwrap_or(false)
            {
                return false;
            }
            has_overdue_reset_window(acc, now)
                || acc
                    .quota
                    .as_ref()
                    .map(|q| now - q.updated_at > 1800 || q.model_count == 0)
                    .unwrap_or(true)
        })
        .collect();

    if targets.is_empty() {
        return;
    }

    let mut updated: Vec<(AccountRecord, bool)> = Vec::with_capacity(targets.len());
    for (idx, mut acc) in targets.into_iter().enumerate() {
        if idx > 0 {
            stagger_delay_ms(2000, 5000).await;
        }
        let Some(_flight) = try_acquire_account_quota_flight(&state, &acc.email) else {
            continue;
        };
        let prev_status = acc.tos_status.clone();
        let prev_checked = acc.tos_checked_at;
        let prev_tok = acc.access_token.clone();
        let prev_scope = acc.has_aicode_scope;
        let (ok, err_opt) = match crate::google_api::build_http_client_for_account(&acc) {
            Ok(client) => match crate::google_api::fetch_account_quota(&client, &mut acc).await {
                Ok(_) => (true, None),
                Err(e) => (false, Some(e)),
            },
            Err(e) => (false, Some(e)),
        };
        let attempt_now = Utc::now().timestamp();
        record_quota_attempt_outcome_with_err(&state, &acc.email, ok, err_opt.as_deref(), attempt_now)
            .await;
        let dirty = ok
            || account_metadata_mutated(
                &prev_status,
                prev_checked,
                prev_tok.as_deref(),
                prev_scope,
                &acc,
            );
        updated.push((acc, dirty));
    }

    let any_changed = updated.iter().any(|(_, d)| *d);
    if any_changed {
        let mut guard = state.vault.lock().await;
        for (acc, dirty) in updated {
            if dirty {
                if let Some(slot) = guard
                    .accounts
                    .iter_mut()
                    .find(|a| a.email.eq_ignore_ascii_case(&acc.email))
                {
                    *slot = acc;
                }
            }
        }
        let _ = vault::save_vault(&guard);
        crate::runtime::emit_event(&state, "instances-changed", ());
    }
    state
        .last_full_quota_refresh_at
        .store(Utc::now().timestamp(), Ordering::Relaxed);
}

/// Trigger an asynchronous hot-account refresh when the main window becomes active/visible
/// and cached pool data is older than `FOREGROUND_STALE_REFRESH_SECS` (30 minutes).
pub fn trigger_foreground_stale_refresh_if_needed(state: Arc<SharedState>) -> bool {
    let now = Utc::now().timestamp();
    let last = state.last_full_quota_refresh_at.load(Ordering::Relaxed);
    if last > 0 && now - last < FOREGROUND_STALE_REFRESH_SECS {
        return false;
    }
    state
        .last_full_quota_refresh_at
        .store(now, Ordering::Relaxed);
    crate::runtime::spawn(async move {
        run_hot_quota_check(state).await;
    });
    true
}

/// Silently refresh quota only for specified newly-added/imported emails (zero impact on existing pool).
pub async fn run_silent_tos_and_quota_check_for_emails(
    state: Arc<SharedState>,
    target_emails: Vec<String>,
) {
    let targets_set: HashSet<String> = target_emails
        .into_iter()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| s.contains('@'))
        .collect();
    if targets_set.is_empty() {
        return;
    }
    let Ok(_guard) = state.full_quota_refresh_lock.try_lock() else {
        return;
    };
    let now = Utc::now().timestamp();
    let (accounts, backoff_snap) = {
        let v = state.vault.lock().await;
        let b = state.quota_failure_backoff.lock().await.clone();
        (v.accounts.clone(), b)
    };

    let mut updated: Vec<(AccountRecord, bool)> = Vec::new();
    let mut made_network_call = false;
    for mut acc in accounts {
        let key = acc.email.trim().to_lowercase();
        if !targets_set.contains(&key) {
            continue;
        }
        if acc.disabled
            || acc.tos_status == "auth_expired"
            || acc.tos_status == "scope_outdated"
            || acc.tos_status == "tos_violation"
            || acc.tos_status == "validation_required"
            || acc.tos_status == "unsupported_location"
        {
            continue;
        }
        if backoff_snap
            .get(&key)
            .map(|(_, until)| now < *until)
            .unwrap_or(false)
        {
            continue;
        }
        // Skip accounts whose quota was just verified within the last 5 minutes (prevents double-fetch after add/OAuth).
        if acc
            .quota
            .as_ref()
            .map(|q| now - q.updated_at < 300 && q.model_count > 0)
            .unwrap_or(false)
        {
            continue;
        }
        let Some(_flight) = try_acquire_account_quota_flight(&state, &acc.email) else {
            continue;
        };
        if made_network_call {
            stagger_delay_ms(1500, 3000).await;
        }
        made_network_call = true;

        let prev_status = acc.tos_status.clone();
        let prev_checked = acc.tos_checked_at;
        let prev_tok = acc.access_token.clone();
        let prev_scope = acc.has_aicode_scope;
        let mut dirty = false;
        let mut attempt_ok = true;

        match crate::google_api::build_http_client_for_account(&acc) {
            Ok(client) => {
                if crate::google_api::fetch_account_quota(&client, &mut acc)
                    .await
                    .is_ok()
                {
                    dirty = true;
                } else {
                    attempt_ok = false;
                }
            }
            Err(_) => {
                attempt_ok = false;
            }
        }
        if account_metadata_mutated(
            &prev_status,
            prev_checked,
            prev_tok.as_deref(),
            prev_scope,
            &acc,
        ) {
            dirty = true;
        }
        record_quota_attempt_outcome(&state, &acc.email, attempt_ok, Utc::now().timestamp()).await;
        updated.push((acc, dirty));
    }

    let any_changed = updated.iter().any(|(_, d)| *d);
    if any_changed {
        let mut guard = state.vault.lock().await;
        for (acc, dirty) in updated {
            if dirty {
                if let Some(slot) = guard.accounts.iter_mut().find(|a| a.email == acc.email) {
                    *slot = acc;
                }
            }
        }
        let _ = vault::save_vault(&guard);
        crate::runtime::emit_event(&state, "instances-changed", ());
    }
}

/// Silently refresh quota only for hot running accounts (read-only; zero automatic `ping` probes).
pub async fn run_silent_tos_and_quota_check(state: Arc<SharedState>) {
    run_hot_quota_check(state).await;
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct QuotaRefreshProgress {
    pub running: bool,
    pub active_only: bool,
    pub current: usize,
    pub total: usize,
    pub ok_cnt: usize,
    pub err_cnt: usize,
    pub skipped_cnt: usize,
    pub last_email: Option<String>,
}

/// Conservative manual batch quota refresh: strictly serial (concurrency = 1),
/// staggered random jitter (1.5-3.0s), hot-first ordering, skips accounts refreshed within 5 minutes
/// (unless a paid account is missing Gemini pools from an older degraded cache),
/// and streams vault flush + `quota-refresh-progress` events so each account appears immediately.
/// When `active_only` is true, refreshes ONLY healthy accounts bound to running windows or the active `agy` CLI
/// (zero outbound requests to idle standby accounts or abnormal/invalid accounts).
pub async fn refresh_all_quotas_fast(
    state: Arc<SharedState>,
    include_validation_required: bool,
    active_only: bool,
) -> (usize, usize, usize) {
    let Ok(_guard) = state.full_quota_refresh_lock.try_lock() else {
        return (0, 0, 0);
    };

    let (accounts, insts, backoff_snap) = {
        let v = state.vault.lock().await;
        let insts = state.cached_instances.lock().await.clone();
        let b = state.quota_failure_backoff.lock().await.clone();
        (v.accounts.clone(), insts, b)
    };
    let family_emails = HashSet::new();
    let now = Utc::now().timestamp();
    let mut hot_set = collect_hot_account_emails(&accounts, &insts, false, &family_emails, now);
    if active_only {
        if let Some(cli_em) = instances::read_primary_cli_email() {
            let norm = cli_em.trim().to_lowercase();
            if norm.contains('@') {
                hot_set.insert(norm);
            }
        }
    }

    let mut targets: Vec<(bool, AccountRecord)> = Vec::new();
    let mut skipped_cnt = 0usize;
    for acc in accounts {
        if acc.disabled
            || acc.tos_status == "auth_expired"
            || acc.tos_status == "scope_outdated"
            || acc.tos_status == "tos_violation"
            || acc.tos_status == "unsupported_location"
        {
            continue;
        }
        if !include_validation_required && acc.tos_status == "validation_required" {
            skipped_cnt += 1;
            continue;
        }
        let key = acc.email.trim().to_lowercase();
        let is_hot = hot_set.contains(&key);
        if active_only && !is_hot {
            skipped_cnt += 1;
            continue;
        }
        if backoff_snap
            .get(&key)
            .map(|(_, until)| now < *until)
            .unwrap_or(false)
        {
            skipped_cnt += 1;
            continue;
        }
        let needs_gemini_heal = acc
            .quota
            .as_ref()
            .map(|q| {
                !crate::models::is_free_plan_tier(&q.plan_tier)
                    && !q.pools.is_empty()
                    && !q.pools.iter().any(|p| {
                        p.bucket_id.to_lowercase().contains("gemini")
                            || p.name.to_lowercase().contains("gemini")
                    })
            })
            .unwrap_or(false);
        if !needs_gemini_heal
            && acc
                .quota
                .as_ref()
                .map(|q| q.model_count > 0 && now - q.updated_at < 300)
                .unwrap_or(false)
        {
            skipped_cnt += 1;
            continue;
        }
        targets.push((is_hot, acc));
    }
    // Refresh hot/active accounts first so the UI reflects them immediately.
    targets.sort_by_key(|(is_hot, _)| if *is_hot { 0u8 } else { 1u8 });

    if targets.is_empty() {
        return (0, 0, skipped_cnt);
    }

    let total = targets.len();
    crate::runtime::emit_event(
        &state,
        "quota-refresh-progress",
        QuotaRefreshProgress {
            running: true,
            active_only,
            current: 0,
            total,
            ok_cnt: 0,
            err_cnt: 0,
            skipped_cnt,
            last_email: None,
        },
    );

    let mut ok_cnt = 0usize;
    let mut err_cnt = 0usize;
    for (idx, (_is_hot, mut acc)) in targets.into_iter().enumerate() {
        if idx > 0 {
            stagger_delay_ms(1500, 3000).await;
        }
        let email_for_event = acc.email.clone();
        let Some(_flight) = try_acquire_account_quota_flight(&state, &acc.email) else {
            crate::runtime::emit_event(
                &state,
                "quota-refresh-progress",
                QuotaRefreshProgress {
                    running: true,
                    active_only,
                    current: idx + 1,
                    total,
                    ok_cnt,
                    err_cnt,
                    skipped_cnt,
                    last_email: Some(email_for_event),
                },
            );
            continue;
        };
        let prev_status = acc.tos_status.clone();
        let prev_checked = acc.tos_checked_at;
        let prev_tok = acc.access_token.clone();
        let prev_scope = acc.has_aicode_scope;
        let (ok, err_opt) = match crate::google_api::build_http_client_for_account(&acc) {
            Ok(client) => match crate::google_api::fetch_account_quota(&client, &mut acc).await {
                Ok(_) => (true, None),
                Err(e) => (false, Some(e)),
            },
            Err(e) => (false, Some(e)),
        };
        let attempt_now = Utc::now().timestamp();
        record_quota_attempt_outcome_with_err(&state, &acc.email, ok, err_opt.as_deref(), attempt_now)
            .await;
        let dirty = ok
            || account_metadata_mutated(
                &prev_status,
                prev_checked,
                prev_tok.as_deref(),
                prev_scope,
                &acc,
            );
        if ok {
            ok_cnt += 1;
        } else {
            err_cnt += 1;
        }
        if dirty {
            let mut guard = state.vault.lock().await;
            if let Some(slot) = guard
                .accounts
                .iter_mut()
                .find(|a| a.email.eq_ignore_ascii_case(&acc.email))
            {
                *slot = acc;
            }
            let _ = vault::save_vault(&guard);
            drop(guard);
            crate::runtime::emit_event(&state, "instances-changed", ());
        }
        crate::runtime::emit_event(
            &state,
            "quota-refresh-progress",
            QuotaRefreshProgress {
                running: true,
                active_only,
                current: idx + 1,
                total,
                ok_cnt,
                err_cnt,
                skipped_cnt,
                last_email: Some(email_for_event),
            },
        );
    }

    state
        .last_full_quota_refresh_at
        .store(Utc::now().timestamp(), Ordering::Relaxed);
    crate::runtime::emit_event(
        &state,
        "quota-refresh-progress",
        QuotaRefreshProgress {
            running: false,
            active_only,
            current: total,
            total,
            ok_cnt,
            err_cnt,
            skipped_cnt,
            last_email: None,
        },
    );
    (ok_cnt, err_cnt, skipped_cnt)
}

/// Re-probe a single account's real Google TOS / verification / OAuth status and refresh its quota
/// in a single serial pass (zero duplicate `loadCodeAssist` / `retrieveUserQuotaSummary` calls).
pub async fn recheck_single_account(
    state: &Arc<SharedState>,
    email: &str,
) -> Result<(String, String), String> {
    let target = email.trim().to_lowercase();
    if target.is_empty() {
        return Err("邮箱不能为空".to_string());
    }
    let now = Utc::now().timestamp();
    if !try_reserve_live_recheck(state, &target, now, 15).await {
        let existing_status = {
            let guard = state.vault.lock().await;
            guard
                .accounts
                .iter()
                .find(|a| a.email.trim().to_lowercase() == target)
                .map(|a| a.tos_status.clone())
                .unwrap_or_else(|| "unknown".to_string())
        };
        return Ok((
            existing_status,
            format!("{target} 刚刚已核验过，请稍候再试（防连点保护）"),
        ));
    }

    let Some(_flight) = try_acquire_account_quota_flight(state, &target) else {
        let existing_status = {
            let guard = state.vault.lock().await;
            guard
                .accounts
                .iter()
                .find(|a| a.email.trim().to_lowercase() == target)
                .map(|a| a.tos_status.clone())
                .unwrap_or_else(|| "unknown".to_string())
        };
        return Ok((
            existing_status,
            format!("{target} 正在核验中，请稍候（防并发重打保护）"),
        ));
    };

    let mut acc = {
        let guard = state.vault.lock().await;
        guard
            .accounts
            .iter()
            .find(|a| a.email.trim().to_lowercase() == target)
            .cloned()
            .ok_or_else(|| format!("账号库中未找到 {target}"))?
    };

    // Force fresh OAuth token scope & full read-only metadata check when user explicitly rechecks a single account.
    acc.has_aicode_scope = None;
    let client = crate::google_api::build_http_client_for_account(&acc)?;
    let fetch_res =
        crate::google_api::fetch_account_quota_with_options(&client, &mut acc, true).await;

    let (status_out, msg, return_err) = match fetch_res {
        Ok(_) => {
            record_quota_attempt_outcome(state, &acc.email, true, Utc::now().timestamp()).await;
            let now_checked = Utc::now().timestamp();
            if acc.tos_checked_at.is_none() {
                acc.tos_checked_at = Some(now_checked);
            }
            match acc.tos_status.as_str() {
                "validation_required" => {
                    let text = if acc.appeal_url.is_some() {
                        format!("{} 仍需完成 Google 账号身份验证（已刷新验证链接）", acc.email)
                    } else {
                        format!("{} 仍需完成 Google 账号身份验证", acc.email)
                    };
                    ("validation_required".to_string(), text, None)
                }
                "unsupported_location" => {
                    if acc
                        .appeal_url
                        .as_deref()
                        .map(|s| s.trim().is_empty())
                        .unwrap_or(true)
                    {
                        acc.appeal_url = Some(
                            crate::google_api::COUNTRY_ASSOCIATION_FORM_URL.to_string(),
                        );
                    }
                    let msg = acc.tos_reason.clone().unwrap_or_else(|| {
                        "Google 账号关联地区不受支持 (UNSUPPORTED_LOCATION)，请检测当前出口 IP 或申请更改账号关联地区".to_string()
                    });
                    (
                        "unsupported_location".to_string(),
                        format!("{}：{msg}", acc.email),
                        None,
                    )
                }
                "tos_violation" | "suspended" => (
                    acc.tos_status.clone(),
                    format!("{} 仍处于服务条款受限状态（TOS_VIOLATION）", acc.email),
                    None,
                ),
                _ if acc.has_aicode_scope == Some(false) => {
                    acc.tos_status = "scope_outdated".to_string();
                    acc.tos_reason = Some(
                        "缺少新版客户端所需的 aicode 授权权限，请点击「重新登录」补齐".to_string(),
                    );
                    acc.tos_checked_at = Some(now_checked);
                    (
                        "scope_outdated".to_string(),
                        format!(
                            "{} 缺少 aicode 授权权限，切入新版客户端会自动退出登录，请点击「重新登录」补齐",
                            acc.email
                        ),
                        None,
                    )
                }
                _ => {
                    acc.disabled = false;
                    acc.tos_status = "ok".to_string();
                    acc.tos_reason = None;
                    acc.appeal_url = None;
                    acc.tos_checked_at = Some(now_checked);
                    (
                        "ok".to_string(),
                        format!("复核通过：{} 已恢复可用", acc.email),
                        None,
                    )
                }
            }
        }
        Err(e) => {
            record_quota_attempt_outcome_with_err(
                state,
                &acc.email,
                false,
                Some(&e),
                Utc::now().timestamp(),
            )
            .await;
            match acc.tos_status.as_str() {
                "validation_required" => {
                    let text = if acc.appeal_url.is_some() {
                        format!("{} 仍需完成 Google 验证（已刷新验证链接）", acc.email)
                    } else {
                        format!("{} 仍需完成 Google 验证", acc.email)
                    };
                    ("validation_required".to_string(), text, None)
                }
                "unsupported_location" => {
                    if acc
                        .appeal_url
                        .as_deref()
                        .map(|s| s.trim().is_empty())
                        .unwrap_or(true)
                    {
                        acc.appeal_url = Some(
                            crate::google_api::COUNTRY_ASSOCIATION_FORM_URL.to_string(),
                        );
                    }
                    let msg = acc.tos_reason.clone().unwrap_or_else(|| {
                        "Google 账号关联地区不受支持 (UNSUPPORTED_LOCATION)，请检测当前出口 IP 或申请更改账号关联地区".to_string()
                    });
                    (
                        "unsupported_location".to_string(),
                        format!("{}：{msg}", acc.email),
                        None,
                    )
                }
                "tos_violation" | "suspended" => (
                    acc.tos_status.clone(),
                    format!("{} 仍处于服务条款受限状态（TOS_VIOLATION）", acc.email),
                    None,
                ),
                "auth_expired" => (
                    "auth_expired".to_string(),
                    format!("{} 登录凭证已过期，请重新授权登录", acc.email),
                    None,
                ),
                _ => (acc.tos_status.clone(), String::new(), Some(e)),
            }
        }
    };

    {
        let mut guard = state.vault.lock().await;
        if let Some(slot) = guard
            .accounts
            .iter_mut()
            .find(|a| a.email.trim().to_lowercase() == target)
        {
            *slot = acc;
        }
        vault::save_vault(&guard)?;
    }

    if let Some(err) = return_err {
        return Err(err);
    }

    let st = state.clone();
    crate::runtime::spawn(async move {
        let _ = refresh_instances_cache(&st).await;
    });

    Ok((status_out, msg))
}

/// Safe freshness window for Google's short-lived `plt=` validation links (3 minutes).
pub const VALIDATION_LINK_FRESH_SECS: i64 = 180;
/// Official fallback appeal URL when a TOS_VIOLATION account has no embedded `appeal_url`.
pub const DEFAULT_TOS_APPEAL_URL: &str = "https://antigravity.google.com/appeal";

/// Decide whether an account's cached validation/appeal link should be refreshed before copying or opening.
pub(crate) fn should_refresh_action_link(
    acc: &AccountRecord,
    now_ts: i64,
    force_refresh: bool,
) -> bool {
    if acc.tos_status == "unsupported_location" {
        return false;
    }
    if force_refresh {
        return true;
    }
    let has_url = acc
        .appeal_url
        .as_deref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    match acc.tos_status.as_str() {
        "unsupported_location" => false,
        "validation_required" => {
            if !has_url {
                return true;
            }
            acc.tos_checked_at
                .map(|ts| now_ts.saturating_sub(ts) >= VALIDATION_LINK_FRESH_SECS)
                .unwrap_or(true)
        }
        "tos_violation" | "suspended" => !has_url,
        _ => true,
    }
}

fn action_link_tier_rank(plan_tier: Option<&str>) -> u8 {
    let t = plan_tier.unwrap_or("").trim().to_uppercase();
    if t.contains("ULTRA_20X") || t == "ULTRA" {
        0
    } else if t.contains("ULTRA") {
        1
    } else if t.contains("PRO") || t.contains("PLUS") {
        2
    } else {
        3
    }
}

pub(crate) fn format_batch_action_links_text(
    items: &[crate::models::AccountActionLinkResult],
) -> String {
    let mut validation_items: Vec<&crate::models::AccountActionLinkResult> = items
        .iter()
        .filter(|i| i.kind == "validation" && i.url.as_deref().map(|u| !u.trim().is_empty()).unwrap_or(false))
        .collect();
    let mut location_items: Vec<&crate::models::AccountActionLinkResult> = items
        .iter()
        .filter(|i| {
            i.tos_status == "unsupported_location"
                && i.url.as_deref().map(|u| !u.trim().is_empty()).unwrap_or(false)
        })
        .collect();
    let mut appeal_items: Vec<&crate::models::AccountActionLinkResult> = items
        .iter()
        .filter(|i| {
            i.kind == "appeal"
                && i.tos_status != "unsupported_location"
                && i.url.as_deref().map(|u| !u.trim().is_empty()).unwrap_or(false)
        })
        .collect();

    let cmp = |a: &&crate::models::AccountActionLinkResult,
               b: &&crate::models::AccountActionLinkResult| {
        action_link_tier_rank(a.plan_tier.as_deref())
            .cmp(&action_link_tier_rank(b.plan_tier.as_deref()))
            .then_with(|| a.email.cmp(&b.email))
    };
    validation_items.sort_by(cmp);
    location_items.sort_by(cmp);
    appeal_items.sort_by(cmp);

    let mut sections: Vec<String> = Vec::new();
    if !validation_items.is_empty() {
        let mut lines = vec![format!("[需完成验证 ({})]", validation_items.len())];
        for (idx, item) in validation_items.iter().enumerate() {
            let tier = item
                .plan_tier
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("FREE");
            lines.push(format!(
                "{}. {} ({})\n{}",
                idx + 1,
                item.email,
                tier,
                item.url.as_deref().unwrap_or("")
            ));
        }
        sections.push(lines.join("\n"));
    }
    if !location_items.is_empty() {
        let mut lines = vec![format!("[地区不受支持·更换关联地区 ({})]", location_items.len())];
        for (idx, item) in location_items.iter().enumerate() {
            let tier = item
                .plan_tier
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("FREE");
            lines.push(format!(
                "{}. {} ({})\n{}",
                idx + 1,
                item.email,
                tier,
                item.url.as_deref().unwrap_or("")
            ));
        }
        sections.push(lines.join("\n"));
    }
    if !appeal_items.is_empty() {
        let mut lines = vec![format!("[服务条款受限·官方申诉 ({})]", appeal_items.len())];
        for (idx, item) in appeal_items.iter().enumerate() {
            let tier = item
                .plan_tier
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("FREE");
            lines.push(format!(
                "{}. {} ({})\n{}",
                idx + 1,
                item.email,
                tier,
                item.url.as_deref().unwrap_or("")
            ));
        }
        sections.push(lines.join("\n"));
    }
    sections.join("\n\n")
}

/// Return a guaranteed-fresh validation or appeal link for a single account:
/// - For `validation_required`: reuses cached link if younger than 3 minutes, otherwise auto-refreshes via live probe;
/// - For `tos_violation` / `suspended`: returns cached appeal URL (or probes / falls back to official appeal page);
/// - If a refresh discovers the account has already recovered (`"ok"`), reports `kind = "ok"` immediately.
pub async fn get_fresh_account_action_link(
    state: &Arc<SharedState>,
    email: &str,
    force_refresh: bool,
) -> Result<crate::models::AccountActionLinkResult, String> {
    let target = email.trim().to_lowercase();
    if target.is_empty() {
        return Err("邮箱不能为空".to_string());
    }

    let initial_acc = {
        let guard = state.vault.lock().await;
        guard
            .accounts
            .iter()
            .find(|a| a.email.trim().to_lowercase() == target)
            .cloned()
            .ok_or_else(|| format!("账号库中未找到 {target}"))?
    };

    if initial_acc.tos_status == "unsupported_location" {
        let url = crate::google_api::COUNTRY_ASSOCIATION_FORM_URL.to_string();
        if initial_acc.appeal_url.as_deref() != Some(url.as_str()) {
            let mut guard = state.vault.lock().await;
            if let Some(slot) = guard
                .accounts
                .iter_mut()
                .find(|a| a.email.trim().to_lowercase() == target)
            {
                slot.appeal_url = Some(url.clone());
                let _ = vault::save_vault(&guard);
            }
        }
        return Ok(crate::models::AccountActionLinkResult {
            email: initial_acc.email,
            plan_tier: initial_acc.quota.as_ref().map(|q| q.plan_tier.clone()),
            tos_status: "unsupported_location".to_string(),
            kind: "appeal".to_string(),
            url: Some(url),
            refreshed: false,
            checked_at: initial_acc.tos_checked_at,
            ttl_secs: 0,
            message: "Google 账号关联地区不受支持，请检测当前出口 IP 或打开表单申请更改关联地区"
                .to_string(),
        });
    }

    let now = Utc::now().timestamp();
    let need_refresh = should_refresh_action_link(&initial_acc, now, force_refresh);
    let mut refreshed = false;
    let mut probe_msg: Option<String> = None;

    if need_refresh {
        let (_, msg) = recheck_single_account(state, &target).await?;
        refreshed = true;
        probe_msg = Some(msg);
    }

    let mut acc = {
        let guard = state.vault.lock().await;
        guard
            .accounts
            .iter()
            .find(|a| a.email.trim().to_lowercase() == target)
            .cloned()
            .ok_or_else(|| format!("账号库中未找到 {target}"))?
    };

    let plan_tier = acc.quota.as_ref().map(|q| q.plan_tier.clone());
    match acc.tos_status.as_str() {
        "ok" => Ok(crate::models::AccountActionLinkResult {
            email: acc.email,
            plan_tier,
            tos_status: "ok".to_string(),
            kind: "ok".to_string(),
            url: None,
            refreshed,
            checked_at: acc.tos_checked_at,
            ttl_secs: 0,
            message: probe_msg.unwrap_or_else(|| "账号已恢复可用，无需再验证".to_string()),
        }),
        "validation_required" => {
            let url = acc
                .appeal_url
                .as_deref()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let message = if url.is_some() {
                if refreshed {
                    format!("已自动刷新 {} 的最新验证链接", acc.email)
                } else {
                    format!("已获取 {} 的有效验证链接", acc.email)
                }
            } else {
                format!("{} 暂未返回可用验证链接，请稍后重试", acc.email)
            };
            Ok(crate::models::AccountActionLinkResult {
                email: acc.email,
                plan_tier,
                tos_status: acc.tos_status,
                kind: "validation".to_string(),
                url,
                refreshed,
                checked_at: acc.tos_checked_at,
                ttl_secs: VALIDATION_LINK_FRESH_SECS,
                message,
            })
        }
        "unsupported_location" => {
            let url = crate::google_api::COUNTRY_ASSOCIATION_FORM_URL.to_string();
            Ok(crate::models::AccountActionLinkResult {
                email: acc.email,
                plan_tier,
                tos_status: acc.tos_status,
                kind: "appeal".to_string(),
                url: Some(url),
                refreshed,
                checked_at: acc.tos_checked_at,
                ttl_secs: 0,
                message: "Google 账号关联地区不受支持，请检测当前出口 IP 或打开表单申请更改关联地区"
                    .to_string(),
            })
        }
        "tos_violation" | "suspended" => {
            let url = acc
                .appeal_url
                .as_deref()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .or_else(|| Some(DEFAULT_TOS_APPEAL_URL.to_string()));
            // Persist fallback appeal URL if missing so UI stays consistent
            if acc
                .appeal_url
                .as_deref()
                .map(|s| s.trim().is_empty())
                .unwrap_or(true)
            {
                acc.appeal_url = url.clone();
                let mut guard = state.vault.lock().await;
                if let Some(slot) = guard
                    .accounts
                    .iter_mut()
                    .find(|a| a.email.trim().to_lowercase() == target)
                {
                    slot.appeal_url = url.clone();
                    let _ = vault::save_vault(&guard);
                }
            }
            let message = if refreshed {
                format!("已刷新 {} 的官方申诉链接", acc.email)
            } else {
                format!("已获取 {} 的官方申诉链接", acc.email)
            };
            Ok(crate::models::AccountActionLinkResult {
                email: acc.email,
                plan_tier,
                tos_status: acc.tos_status,
                kind: "appeal".to_string(),
                url,
                refreshed,
                checked_at: acc.tos_checked_at,
                ttl_secs: 0,
                message,
            })
        }
        other => Ok(crate::models::AccountActionLinkResult {
            email: acc.email,
            plan_tier,
            tos_status: other.to_string(),
            kind: "other".to_string(),
            url: acc.appeal_url,
            refreshed,
            checked_at: acc.tos_checked_at,
            ttl_secs: 0,
            message: probe_msg.unwrap_or_else(|| format!("账号当前状态：{other}")),
        }),
    }
}

/// Batch-fetch fresh validation and/or appeal links (concurrently refreshing expired `plt=` links).
pub async fn get_fresh_action_links_batch(
    state: &Arc<SharedState>,
    filter_kind: &str,
    force_refresh: bool,
) -> Result<crate::models::BatchActionLinksResult, String> {
    let want_validation = matches!(filter_kind, "validation" | "all" | "");
    let want_appeal = matches!(filter_kind, "appeal" | "all" | "");

    let targets: Vec<String> = {
        let guard = state.vault.lock().await;
        guard
            .accounts
            .iter()
            .filter(|a| {
                (want_validation && a.tos_status == "validation_required")
                    || (want_appeal
                        && matches!(
                            a.tos_status.as_str(),
                            "tos_violation" | "suspended" | "unsupported_location"
                        ))
            })
            .map(|a| a.email.clone())
            .collect()
    };

    let mut items = Vec::new();
    let mut refreshed_count = 0usize;
    let mut recovered_count = 0usize;
    for (idx, em) in targets.into_iter().enumerate() {
        if idx > 0 {
            stagger_delay_ms(1500, 3500).await;
        }
        if let Ok(item) = get_fresh_account_action_link(state, &em, force_refresh).await {
            if item.refreshed {
                refreshed_count += 1;
            }
            if item.kind == "ok" {
                recovered_count += 1;
            }
            items.push(item);
        }
    }

    items.sort_by(|a, b| {
        let kind_rank = |k: &str| match k {
            "validation" => 0,
            "appeal" => 1,
            "ok" => 2,
            _ => 3,
        };
        kind_rank(&a.kind)
            .cmp(&kind_rank(&b.kind))
            .then_with(|| {
                action_link_tier_rank(a.plan_tier.as_deref())
                    .cmp(&action_link_tier_rank(b.plan_tier.as_deref()))
            })
            .then_with(|| a.email.cmp(&b.email))
    });

    let formatted_text = format_batch_action_links_text(&items);
    Ok(crate::models::BatchActionLinksResult {
        items,
        refreshed_count,
        recovered_count,
        formatted_text,
    })
}

/// Only accounts whose 7-day weekly window is untouched (100% full) qualify for weekly warmup.
/// Intentionally ignores 5h windows so we never over-trigger short windows.
pub fn is_weekly_warmup_candidate(acc: &AccountRecord, paid_only: bool) -> bool {
    if !acc.is_schedulable() || acc.tos_status == "unsupported_location" {
        return false;
    }
    if acc.refresh_token.trim().is_empty() {
        return false;
    }
    let Some(ref q) = acc.quota else {
        return false;
    };
    if paid_only && crate::models::is_free_plan_tier(&q.plan_tier) {
        return false;
    }
    q.seven_day.status != "unknown" && q.seven_day.remaining_pct >= 99.99999
}

pub async fn build_weekly_warmup_runtime(state: &Arc<SharedState>) -> WeeklyWarmupRuntime {
    let cfg = state.settings.lock().await.weekly_warmup.clone();
    let accounts = state.vault.lock().await.accounts.clone();
    let pending_count = accounts
        .iter()
        .filter(|a| is_weekly_warmup_candidate(a, cfg.paid_only))
        .count();
    let slot = state.next_warmup_slot.lock().await.clone();
    WeeklyWarmupRuntime {
        pending_count,
        next_trigger_at: slot.as_ref().map(|(ts, _)| *ts),
        next_target_email: slot.map(|(_, em)| em),
    }
}

pub async fn run_single_weekly_warmup(
    _state: &Arc<SharedState>,
    _target_email: Option<String>,
    _respect_cooldown: bool,
) -> Result<String, String> {
    Err("为保障账号安全，已停用非官方周重置自动推理激活功能".to_string())
}

async fn tick_weekly_warmup_scheduler(state: &Arc<SharedState>) {
    *state.next_warmup_slot.lock().await = None;
}

type InstanceSignature = Vec<(String, bool, Option<u32>, Option<String>, bool, usize)>;

fn build_instances_signature(insts: &[InstanceInfo]) -> InstanceSignature {
    insts
        .iter()
        .map(|i| {
            (
                i.slot_id.clone(),
                i.running,
                i.pid,
                i.email.clone(),
                i.busy,
                i.active_sessions.len(),
            )
        })
        .collect()
}

pub async fn refresh_instances_cache(state: &Arc<SharedState>) -> Vec<InstanceInfo> {
    let _refresh_guard = state.instances_refresh_lock.lock().await;
    let accounts_snapshot = state.vault.lock().await.accounts.clone();
    let pending_snap = state.pending_failover.lock().await.clone();
    let switch_snap = state.last_switch_at.lock().await.clone();
    let (insts, mmap) =
        instances::collect_instances(&accounts_snapshot, &pending_snap, &switch_snap).await;
    if !mmap.is_empty() {
        let _ = crate::model_registry::merge_and_persist_model_catalog(&mmap);
        let mut guard = state.model_name_map.lock().await;
        for (k, v) in &mmap {
            guard.insert(k.clone(), v.clone());
        }
    }
    let changed = {
        let mut guard = state.cached_instances.lock().await;
        let prev_sig = build_instances_signature(&guard);
        let next_sig = build_instances_signature(&insts);
        let diff = prev_sig != next_sig;
        *guard = insts.clone();
        diff
    };
    state
        .last_instances_refresh_ms
        .store(Utc::now().timestamp_millis(), Ordering::Relaxed);
    if changed {
        crate::runtime::emit_event(state, "instances-changed", ());
    }
    insts
}

/// Throttled refresh used by window-focus / tray-reveal hooks so rapid switches stay instantaneous
/// without firing redundant OS process scans.
pub async fn refresh_instances_cache_throttled(
    state: &Arc<SharedState>,
    min_interval_ms: i64,
) -> Vec<InstanceInfo> {
    let now_ms = Utc::now().timestamp_millis();
    let last_ms = state.last_instances_refresh_ms.load(Ordering::Relaxed);
    if (now_ms - last_ms).abs() < min_interval_ms {
        let cached = state.cached_instances.lock().await.clone();
        if !cached.is_empty() {
            return cached;
        }
    }
    refresh_instances_cache(state).await
}

/// Background daemon handling:
/// 1. Quota Auto-Failover (default 8% threshold + Idle-Point Gate + 5m cooldown)
/// 2. Cross-window realtime sidebar session sync via `LoadTrajectory` every ~10s
/// 3. Periodic official usage collection from `~/.gemini/antigravity/conversations/*.db`
pub fn spawn_background_daemon(state: Arc<SharedState>) {
    // 0. Hot-tier startup refresh: only fire when main window is actually visible (background tray boot = 0 calls).
    let state_boot = state.clone();
    state.next_hot_quota_check_at.store(
        Utc::now().timestamp() + next_jittered_hot_interval_secs(),
        Ordering::Relaxed,
    );
    if !state.readonly_mode.load(Ordering::Relaxed) {
        crate::runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(8)).await;
            if state_boot.main_window_visible.load(Ordering::Relaxed) {
                run_hot_quota_check(state_boot).await;
            }
        });
    }

    crate::runtime::spawn(async move {
        // Warm instance cache, live session attribution & incremental usage immediately on boot
        let boot_insts = refresh_instances_cache(&state).await;
        let boot_pairs = collect_attribution_pairs(&boot_insts);
        let boot_mmap = state.model_name_map.lock().await.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if !boot_pairs.is_empty() {
                let _ = usage_tracker::record_session_accounts(&boot_pairs);
            }
            let cli_pairs = collect_cli_attribution_pairs();
            if !cli_pairs.is_empty() {
                let _ = usage_tracker::record_session_accounts(&cli_pairs);
            }
            let _ = usage_tracker::collect_official_usage(None, &boot_mmap);
            // Warm 30d & all-time usage summary caches right after boot so Usage page opens in <1ms
            usage_tracker::warm_usage_summary_cache();
        })
        .await;

        let mut last_layout_mtime: Option<std::time::SystemTime> = instances::primary_app_storage_path()
            .and_then(|p| std::fs::metadata(p).ok())
            .and_then(|m| m.modified().ok());

        let st_warmup_clear = state.clone();
        crate::runtime::spawn(async move {
            tick_weekly_warmup_scheduler(&st_warmup_clear).await;
        });

        let overdue_refresh_attempts: Arc<Mutex<HashMap<String, i64>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let mut tick: u64 = 0;
        loop {
            // 4 秒一次轻量窗口心跳（合并进程扫描 + 变化即推前端事件），消灭关窗/开窗后的界面滞后
            tokio::time::sleep(std::time::Duration::from_secs(4)).await;
            tick += 1;

            let is_readonly = state.readonly_mode.load(Ordering::Relaxed);
            let is_visible = state.main_window_visible.load(Ordering::Relaxed);
            // Overdue reset-window watch (~10m) only while user is actively viewing the main window (hidden in tray = 0 calls)
            if !is_readonly && is_visible && tick % 150 == 0 {
                let st = state.clone();
                let att = overdue_refresh_attempts.clone();
                crate::runtime::spawn(async move {
                    refresh_overdue_reset_accounts(st, att).await;
                });
            }

            // Auto-sync primary UI/Side layout to idle slots whenever primary app_storage.json changes (~60s check)
            if tick % 15 == 0 {
                if let Some(p) = instances::primary_app_storage_path() {
                    if let Ok(mtime) = std::fs::metadata(&p).and_then(|m| m.modified()) {
                        if last_layout_mtime.map(|prev| mtime > prev).unwrap_or(true) {
                            last_layout_mtime = Some(mtime);
                            let _ = tokio::task::spawn_blocking(instances::sync_primary_layout_all).await;
                        }
                    }
                }
            }

            // Daily remote pricing feed sync if user configured pricing_feed_url
            if tick == 2 || tick % 21600 == 0 {
                if let Some(url) = state.settings.lock().await.pricing_feed_url.clone() {
                    if !url.trim().is_empty() {
                        crate::runtime::spawn(async move {
                            let _ = crate::model_registry::sync_prices_from_url(&url).await;
                        });
                    }
                }
            }

            // Background update check safety net (every 24 hours; interactive wakeup handles 6h on-demand checks)
            if !is_readonly && tick % 21600 == 0 {
                let st = state.clone();
                crate::runtime::spawn(async move {
                    run_background_update_tick(&st).await;
                });
            }

            // Ultra-low-frequency 12-16 hour hot-tier quota safety net (1-2x/day; interactive wakeup handles on-demand refresh)
            let now_loop = Utc::now().timestamp();
            if !is_readonly && now_loop >= state.next_hot_quota_check_at.load(Ordering::Relaxed) {
                state
                    .next_hot_quota_check_at
                    .store(now_loop + next_jittered_hot_interval_secs(), Ordering::Relaxed);
                let st = state.clone();
                crate::runtime::spawn(async move {
                    run_hot_quota_check(st).await;
                });
            }

            // Periodic silent multi-device encrypted sync (cloud mode floored at 6h safety net; interactive wakeup handles 30m)
            {
                let ps = state.settings.lock().await.peer_sync.clone();
                let direct_ready = ps.sync_mode != "cloud"
                    && !ps.peer_addr.trim().is_empty()
                    && !ps.peer_sync_code.trim().is_empty();
                let cloud_ready = ps.sync_mode == "cloud"
                    && !ps.cloud_relay_url.trim().is_empty()
                    && !ps.cloud_sync_code.trim().is_empty();
                let is_cloud = cloud_ready && ps.sync_mode == "cloud";
                let min_mins = if is_cloud { 360 } else { 15 };
                let interval_ticks = (ps.auto_sync_interval_mins.max(min_mins) * 15).max(15);
                if ps.auto_sync_enabled && (direct_ready || cloud_ready) && tick % interval_ticks == 0 {
                    let st = state.clone();
                    let now_sync = Utc::now().timestamp();
                    crate::runtime::spawn(async move {
                        if is_cloud && !crate::peer_sync::should_poll_cloud_relay_auto(&st, now_sync).await {
                            return;
                        }
                        let _ = crate::peer_sync::run_peer_bidirectional_sync(&st, false).await;
                    });
                }
            }

            // Periodic silent family-group pure-numeric sync & heartbeat (~20 minutes, hard budget enforced)
            if tick == 6 || tick % 300 == 0 {
                let st = state.clone();
                crate::runtime::spawn(async move {
                    crate::family_sync::sync_all_family_groups(&st).await;
                });
            }

            let settings = state.settings.lock().await.clone();
            let accounts_snapshot = state.vault.lock().await.accounts.clone();
            let switch_snap = state.last_switch_at.lock().await.clone();

            let insts = if !state.main_window_visible.load(Ordering::Relaxed) && tick % 3 != 0 {
                state.cached_instances.lock().await.clone()
            } else {
                refresh_instances_cache(&state).await
            };

            // 0.5 Detect unexpected external account drift (e.g. unisolated `agy.exe` CLI refreshing hourly OAuth token into shared OS keyring)
            {
                let now_obs = Utc::now().timestamp();
                let mut obs = state.last_observed_live_email.lock().await;
                for inst in &insts {
                    if !inst.running || !inst.email_verified_live {
                        continue;
                    }
                    let Some(cur_em) = inst
                        .email
                        .as_deref()
                        .map(|s| s.trim().to_lowercase())
                        .filter(|s| s.contains('@'))
                    else {
                        continue;
                    };
                    if let Some(prev_em) = obs.get(&inst.slot_id).cloned() {
                        if prev_em != cur_em {
                            let recent_self_switch = switch_snap
                                .get(&inst.slot_id)
                                .map(|&t| now_obs - t <= 45)
                                .unwrap_or(false);
                            if !recent_self_switch {
                                let drift_slot = inst.slot_id.clone();
                                let drift_from = prev_em.clone();
                                let drift_to = cur_em.clone();
                                let drift_tier = inst.plan_tier.clone().unwrap_or_default();
                                let drift_reason = "非 GravityHub 发起的实时账号变更（通常由后台未隔离的 agy CLI / Orca 刷新共享系统凭据 gemini:antigravity 导致）".to_string();
                                let _ = tokio::task::spawn_blocking(move || {
                                    let _ = usage_tracker::record_switch_event(
                                        &drift_slot,
                                        &drift_from,
                                        &drift_to,
                                        "external_drift",
                                        &drift_tier,
                                        None,
                                        None,
                                        true,
                                        "ok",
                                        &drift_reason,
                                    );
                                })
                                .await;
                                *state.last_sync_event.lock().await = Some(format!(
                                    "{} 警告：检测到外部进程改写 {} 账号 ({} -> {})，已记入切号日志",
                                    chrono::Local::now().format("%H:%M:%S"),
                                    inst.display_name,
                                    prev_em,
                                    cur_em
                                ));
                            }
                        }
                    }
                    obs.insert(inst.slot_id.clone(), cur_em);
                }
            }

            // 0.6 Primary Keyring Guard: auto-heal shared OS keyring (`gemini:antigravity`) within 4s
            // if an external legacy `agy` CLI process overwrites it while primary stays live on desired account.
            run_primary_keyring_guard_tick(&state, &insts, &switch_snap).await;

            // 1. Cross-window realtime sidebar session sync via LoadTrajectory (仅在真实存在 >=2 个运行中窗口时执行，避免单窗白扫进程)
            let running_with_ls = insts
                .iter()
                .filter(|i| i.running && i.ls_port.is_some())
                .count();
            if settings.failover.realtime_session_sync && running_with_ls >= 2 && tick % 2 == 0 {
                let ls_procs = tokio::task::spawn_blocking(instances::discover_language_servers)
                    .await
                    .unwrap_or_default();
                if ls_procs.len() >= 2 {
                    let mut per_ls: Vec<(u16, String, HashSet<String>)> = Vec::new();
                    let mut union_ids: HashSet<String> = HashSet::new();
                    for ls in &ls_procs {
                        if let Some(port) = ls.port {
                            let trajs = instances::query_ls_trajectories(port, &ls.csrf_token).await;
                            let ids: HashSet<String> = trajs.into_iter().map(|t| t.cascade_id).collect();
                            for id in &ids {
                                union_ids.insert(id.clone());
                            }
                            per_ls.push((port, ls.csrf_token.clone(), ids));
                        }
                    }
                    let mut synced = 0usize;
                    let mut attempts = 0usize;
                    'sync_loop: for (port, csrf, ids) in per_ls {
                        for cid in &union_ids {
                            if !ids.contains(cid) {
                                attempts += 1;
                                if instances::load_trajectory_on_ls(port, &csrf, cid).await {
                                    synced += 1;
                                }
                                if attempts >= 5 {
                                    break 'sync_loop;
                                }
                            }
                        }
                    }
                    if synced > 0 {
                        *state.last_sync_event.lock().await = Some(format!(
                            "{} 已跨窗实时同步 {} 条新会话",
                            chrono::Local::now().format("%H:%M:%S"),
                            synced
                        ));
                    }
                }
            }

            // 2. Multi-Factor Verified Quota Auto-Failover with Idle-Point Gate
            if !is_readonly && settings.failover.enabled {
                let now = Utc::now().timestamp();
                let active_emails: HashSet<String> = insts
                    .iter()
                    .filter(|i| i.running)
                    .filter_map(|i| i.email.as_ref().map(|e| e.trim().to_lowercase()))
                    .filter(|e| !e.is_empty())
                    .collect();
                let required_hits = settings.failover.confirm_consecutive_hits.max(1);

                for inst in &insts {
                    if !inst.running {
                        state.low_quota_strikes.lock().await.remove(&inst.slot_id);
                        state.pending_failover.lock().await.remove(&inst.slot_id);
                        continue;
                    }
                    // Gate 1a: Primary window protection (disabled by default to prevent silent credential overwrites)
                    if inst.is_primary && !settings.failover.allow_primary_auto_failover {
                        state.low_quota_strikes.lock().await.remove(&inst.slot_id);
                        state.pending_failover.lock().await.remove(&inst.slot_id);
                        continue;
                    }
                    // Gate 1b: Live identity must be verified via GetUserStatus (never switch on stale disk fallback)
                    if !inst.email_verified_live {
                        state.low_quota_strikes.lock().await.remove(&inst.slot_id);
                        continue;
                    }
                    let Some(cur_email_raw) = inst.email.as_deref() else {
                        continue;
                    };
                    let cur_email = cur_email_raw.trim().to_lowercase();
                    let Some(cur_acc_cached) = accounts_snapshot
                        .iter()
                        .find(|a| a.email.trim().to_lowercase() == cur_email)
                        .cloned()
                    else {
                        continue;
                    };
                    let Some(ref cached_quota) = cur_acc_cached.quota else {
                        state.low_quota_strikes.lock().await.remove(&inst.slot_id);
                        continue;
                    };

                    // Infer recently active model family (within last 30 mins) for multi-bucket precision
                    let em_for_fam = cur_email.clone();
                    let recent_family = tokio::task::spawn_blocking(move || {
                        usage_tracker::latest_model_family_for_account(&em_for_fam, 1800)
                    })
                    .await
                    .ok()
                    .flatten();

                    // Gate 2 & 3: Verified multi-bucket status + tier-aware threshold (Pro vs Ultra vs Free)
                    let cached_eval = evaluate_quota_exhaustion(
                        cached_quota,
                        recent_family.as_deref(),
                        &settings.failover,
                    );
                    let QuotaEval::Exhausted {
                        pct: cached_pct,
                        threshold: eff_threshold,
                        family: cached_family,
                        ..
                    } = cached_eval
                    else {
                        state.low_quota_strikes.lock().await.remove(&inst.slot_id);
                        state.pending_failover.lock().await.remove(&inst.slot_id);
                        continue;
                    };

                    // Cooldown check (default 5 minutes)
                    if let Some(last_ts) = switch_snap.get(&inst.slot_id) {
                        if now - *last_ts < settings.failover.cooldown_secs as i64 {
                            continue;
                        }
                    }

                    // Gate 4a: Consecutive hit debounce before issuing live Google re-check
                    let strikes = {
                        let mut map = state.low_quota_strikes.lock().await;
                        let count = map.entry(inst.slot_id.clone()).or_insert(0);
                        *count = count.saturating_add(1);
                        *count
                    };
                    if strikes < required_hits {
                        continue;
                    }

                    let candidate_preview = pick_best_candidate_verified(
                        &accounts_snapshot,
                        &active_emails,
                        cached_pct,
                        eff_threshold,
                        cached_family,
                    );
                    let Some(preview_email) = candidate_preview else {
                        continue;
                    };

                    if inst.busy {
                        // Idle-Point Gate: mark pending, never interrupt active generation
                        state
                            .pending_failover
                            .lock()
                            .await
                            .insert(inst.slot_id.clone(), preview_email);
                        continue;
                    }

                    // Gate 4b: Live Google double-check right before switching (fail-safe on network/EOF error)
                    let recheck_now = Utc::now().timestamp();
                    let Some(_flight) = try_acquire_account_quota_flight(&state, &cur_email) else {
                        state.low_quota_strikes.lock().await.remove(&inst.slot_id);
                        continue;
                    };
                    if !try_reserve_live_recheck(&state, &cur_email, recheck_now, 300).await {
                        state.low_quota_strikes.lock().await.remove(&inst.slot_id);
                        continue;
                    }
                    let mut live_acc = cur_acc_cached.clone();
                    let live_quota = match crate::google_api::build_http_client_for_account(&live_acc) {
                        Ok(http_client) => {
                            match crate::google_api::fetch_account_quota(&http_client, &mut live_acc).await {
                                Ok(snap) => {
                                    record_quota_attempt_outcome(&state, &cur_email, true, recheck_now).await;
                                    let mut guard = state.vault.lock().await;
                                    if let Some(slot_rec) = guard
                                        .accounts
                                        .iter_mut()
                                        .find(|a| a.email.trim().to_lowercase() == cur_email)
                                    {
                                        *slot_rec = live_acc.clone();
                                        let _ = vault::save_vault(&guard);
                                    }
                                    snap
                                }
                                Err(e) => {
                                    record_quota_attempt_outcome(&state, &cur_email, false, recheck_now).await;
                                    state.low_quota_strikes.lock().await.remove(&inst.slot_id);
                                    record_throttled_blocked_audit(
                                        &state,
                                        &inst.slot_id,
                                        &cur_email,
                                        &cached_quota.plan_tier,
                                        Some(cached_pct),
                                        Some(eff_threshold),
                                        "live_fetch_err",
                                        format!("切前实时复核 Google 配额失败（Fail-Safe 取消切号）: {e}"),
                                    )
                                    .await;
                                    continue;
                                }
                            }
                        }
                        Err(e) => {
                            record_quota_attempt_outcome(&state, &cur_email, false, recheck_now).await;
                            state.low_quota_strikes.lock().await.remove(&inst.slot_id);
                            record_throttled_blocked_audit(
                                &state,
                                &inst.slot_id,
                                &cur_email,
                                &cached_quota.plan_tier,
                                Some(cached_pct),
                                Some(eff_threshold),
                                "proxy_build_err",
                                format!("账号代理构造失败（Fail-Closed 取消切号）: {e}"),
                            )
                            .await;
                            continue;
                        }
                    };

                    let live_eval = evaluate_quota_exhaustion(
                        &live_quota,
                        recent_family.as_deref(),
                        &settings.failover,
                    );
                    let QuotaEval::Exhausted {
                        pct: live_pct,
                        threshold: live_threshold,
                        family: live_family,
                        detail: live_detail,
                    } = live_eval
                    else {
                        state.low_quota_strikes.lock().await.remove(&inst.slot_id);
                        state.pending_failover.lock().await.remove(&inst.slot_id);
                        let why = match live_eval {
                            QuotaEval::Healthy { pct, threshold } => format!(
                                "切前实时复核余量仍充足（{pct:.1}% > 阈值 {threshold:.1}%），已拦截误切"
                            ),
                            QuotaEval::Indeterminate(msg) => {
                                format!("切前实时复核配额未知（{msg}），已拦截误切")
                            }
                            QuotaEval::Exhausted { .. } => unreachable!(),
                        };
                        record_throttled_blocked_audit(
                            &state,
                            &inst.slot_id,
                            &cur_email,
                            &live_quota.plan_tier,
                            Some(cached_pct),
                            Some(eff_threshold),
                            "live_recheck_healthy",
                            why,
                        )
                        .await;
                        continue;
                    };

                    // Gate 4c: Re-select strictly superior verified candidate against live reading
                    let fresh_accounts = state.vault.lock().await.accounts.clone();
                    let Some(target_email) = pick_best_candidate_verified(
                        &fresh_accounts,
                        &active_emails,
                        live_pct,
                        live_threshold,
                        live_family,
                    ) else {
                        state.low_quota_strikes.lock().await.remove(&inst.slot_id);
                        record_throttled_blocked_audit(
                            &state,
                            &inst.slot_id,
                            &cur_email,
                            &live_quota.plan_tier,
                            Some(live_pct),
                            Some(live_threshold),
                            "no_better_cand",
                            format!("已确认 {live_detail}，但无明显更高余量的已验证候选号（需高出 >=15%）"),
                        )
                        .await;
                        continue;
                    };

                    // Gate 4d: TOCTOU guard — confirm live window is still idle and on the exact same email
                    if let Err(why) = verify_slot_still_idle_on_email(&inst.slot_id, &cur_email).await {
                        if why.contains("开始运行") {
                            state
                                .pending_failover
                                .lock()
                                .await
                                .insert(inst.slot_id.clone(), target_email);
                        } else {
                            state.low_quota_strikes.lock().await.remove(&inst.slot_id);
                        }
                        record_throttled_blocked_audit(
                            &state,
                            &inst.slot_id,
                            &cur_email,
                            &live_quota.plan_tier,
                            Some(live_pct),
                            Some(live_threshold),
                            "toctou_abort",
                            why,
                        )
                        .await;
                        continue;
                    }

                    // All 6 verification gates passed: execute verified switch & write persistent audit row
                    let mut target_acc = fresh_accounts
                        .into_iter()
                        .find(|a| a.email.eq_ignore_ascii_case(&target_email));
                    if let Some(ref mut acc) = target_acc {
                        let restart_win = !inst.is_primary;
                        mark_slot_switch_started(&state, &inst.slot_id).await;
                        let switch_res = instances::switch_slot_account_verified(
                            &inst.slot_id,
                            acc,
                            restart_win,
                            settings.antigravity_path_override.as_deref(),
                        )
                        .await;
                        state.low_quota_strikes.lock().await.remove(&inst.slot_id);
                        match switch_res {
                            Ok(outcome) => {
                                state.pending_failover.lock().await.remove(&inst.slot_id);
                                mark_slot_switch_finished(
                                    &state,
                                    &inst.slot_id,
                                    Some(&target_email),
                                )
                                .await;
                                let audit_slot = inst.slot_id.clone();
                                let audit_from = cur_email.clone();
                                let audit_to = target_email.clone();
                                let audit_tier = live_quota.plan_tier.clone();
                                let audit_reason = format!(
                                    "连续 {strikes} 次命中并经 Google 实时复核确认：{live_detail}"
                                );
                                let audit_verified = outcome.verified;
                                let _ = tokio::task::spawn_blocking(move || {
                                    let _ = usage_tracker::record_switch_event(
                                        &audit_slot,
                                        &audit_from,
                                        &audit_to,
                                        "auto_failover",
                                        &audit_tier,
                                        Some(live_pct),
                                        Some(live_threshold),
                                        audit_verified,
                                        "ok",
                                        &audit_reason,
                                    );
                                })
                                .await;
                                *state.last_sync_event.lock().await = Some(format!(
                                    "{} 实时核验确认配额自动接续: {} ({} {:.1}%) -> {}{}",
                                    chrono::Local::now().format("%H:%M:%S"),
                                    inst.display_name,
                                    live_quota.plan_tier,
                                    live_pct,
                                    target_email,
                                    if outcome.verified { "（已核验生效）" } else { "（待重启生效）" }
                                ));
                            }
                            Err(e) => {
                                let audit_slot = inst.slot_id.clone();
                                let audit_from = cur_email.clone();
                                let audit_to = target_email.clone();
                                let audit_tier = live_quota.plan_tier.clone();
                                let audit_reason = format!("{live_detail}；切换执行失败: {e}");
                                let _ = tokio::task::spawn_blocking(move || {
                                    let _ = usage_tracker::record_switch_event(
                                        &audit_slot,
                                        &audit_from,
                                        &audit_to,
                                        "auto_failover",
                                        &audit_tier,
                                        Some(live_pct),
                                        Some(live_threshold),
                                        false,
                                        "failed",
                                        &audit_reason,
                                    );
                                })
                                .await;
                            }
                        }
                    }
                }
            }

            // 2.5 Record live session -> account attribution (strictly running sessions when multi-window)
            let session_pairs = collect_attribution_pairs(&insts);
            if !session_pairs.is_empty() {
                let _ = tokio::task::spawn_blocking(move || {
                    usage_tracker::record_session_accounts(&session_pairs)
                })
                .await;
            }

            // 2.6 Auto-Retry on Quota Exhausted via 副窗 CDP (live-verify quota FIRST: retry in-place if transient!)
            if !is_readonly && settings.failover.auto_retry_on_exhausted {
                let active_emails: HashSet<String> = insts
                    .iter()
                    .filter(|i| i.running)
                    .filter_map(|i| i.email.as_ref().map(|e| e.trim().to_lowercase()))
                    .filter(|e| !e.is_empty())
                    .collect();

                for inst in &insts {
                    // 安全闸门 ①：仅作用于空闲且已核验实时邮箱的多开副窗（绝不打断正在生成的对话，也不动主窗）
                    if !inst.running || inst.is_primary || inst.busy || !inst.email_verified_live {
                        continue;
                    }
                    let Some(cdp_port) = inst.cdp_port else {
                        continue;
                    };
                    let can_try = {
                        let mut lim = state.retry_limiter.lock().await;
                        lim.can_retry(&inst.slot_id, settings.failover.max_retries_per_5m)
                    };
                    if !can_try {
                        continue;
                    }
                    if cdp_retry::has_quota_exhausted_banner(cdp_port).await {
                        let cur_email = inst
                            .email
                            .as_deref()
                            .unwrap_or("")
                            .trim()
                            .to_lowercase();
                        let cur_acc_opt = accounts_snapshot
                            .iter()
                            .find(|a| a.email.trim().to_lowercase() == cur_email)
                            .cloned();

                        // 安全闸门 ②：先向 Google 实时核验当前账号余量，区分「临时并发/网络 429」与「真实配额耗尽」
                        // 强制 5 分钟冷却 + 退避 + 提前消耗限流计数，杜绝 4 秒无限轰炸死循环。
                        let cdp_now = Utc::now().timestamp();
                        let Some(_flight) = try_acquire_account_quota_flight(&state, &cur_email) else {
                            continue;
                        };
                        if !try_reserve_live_recheck(&state, &cur_email, cdp_now, 300).await {
                            continue;
                        }
                        state
                            .retry_limiter
                            .lock()
                            .await
                            .record_retry(&inst.slot_id);
                        let confirmed_exhausted: Option<(String, f64, f64, Option<&'static str>, String)>;
                        if let Some(mut live_acc) = cur_acc_opt {
                            let em_for_fam = cur_email.clone();
                            let recent_family = tokio::task::spawn_blocking(move || {
                                usage_tracker::latest_model_family_for_account(&em_for_fam, 1800)
                            })
                            .await
                            .ok()
                            .flatten();
                            let live_res = match crate::google_api::build_http_client_for_account(&live_acc) {
                                Ok(http_client) => crate::google_api::fetch_account_quota(&http_client, &mut live_acc).await,
                                Err(e) => Err(e),
                            };
                            match live_res {
                                Ok(live_quota) => {
                                    record_quota_attempt_outcome(&state, &cur_email, true, cdp_now).await;
                                    {
                                        let mut guard = state.vault.lock().await;
                                        if let Some(slot_rec) = guard
                                            .accounts
                                            .iter_mut()
                                            .find(|a| a.email.trim().to_lowercase() == cur_email)
                                        {
                                            *slot_rec = live_acc.clone();
                                            let _ = vault::save_vault(&guard);
                                        }
                                    }
                                    if live_acc.is_restricted_tos() {
                                        confirmed_exhausted = Some((
                                            live_quota.plan_tier.clone(),
                                            0.0,
                                            0.0,
                                            None,
                                            format!("检测到限流横幅且账号状态异常 ({})", live_acc.tos_status),
                                        ));
                                    } else {
                                        match evaluate_quota_exhaustion(
                                            &live_quota,
                                            recent_family.as_deref(),
                                            &settings.failover,
                                        ) {
                                            QuotaEval::Exhausted {
                                                pct,
                                                threshold,
                                                family,
                                                detail,
                                            } => {
                                                confirmed_exhausted = Some((
                                                    live_quota.plan_tier.clone(),
                                                    pct,
                                                    threshold,
                                                    family,
                                                    format!("CDP 限流横幅 + Google 实时复核确认: {detail}"),
                                                ));
                                            }
                                            QuotaEval::Healthy { pct, threshold } => {
                                                // 额度仍充足：判定为 Google 临时限流/并发抖动，直接原地 Retry，不切号、不重启！
                                                if let Ok(true) = cdp_retry::click_native_retry(cdp_port).await {
                                                    state
                                                        .retry_limiter
                                                        .lock()
                                                        .await
                                                        .record_retry(&inst.slot_id);
                                                    let audit_slot = inst.slot_id.clone();
                                                    let audit_from = cur_email.clone();
                                                    let audit_tier = live_quota.plan_tier.clone();
                                                    let reason = format!(
                                                        "命中限流横幅但实时余量仍充足（{pct:.1}% > 阈值 {threshold:.1}%），已原地重试未切号"
                                                    );
                                                    let _ = tokio::task::spawn_blocking(move || {
                                                        let _ = usage_tracker::record_switch_event(
                                                            &audit_slot,
                                                            &audit_from,
                                                            &audit_from,
                                                            "auto_retry_in_place",
                                                            &audit_tier,
                                                            Some(pct),
                                                            Some(threshold),
                                                            true,
                                                            "ok",
                                                            &reason,
                                                        );
                                                    })
                                                    .await;
                                                    *state.last_sync_event.lock().await = Some(format!(
                                                        "{} {} 检测到临时限流（余量 {:.1}% 充足），已原地点击重试（未切号）",
                                                        chrono::Local::now().format("%H:%M:%S"),
                                                        inst.display_name,
                                                        pct
                                                    ));
                                                }
                                                continue;
                                            }
                                            QuotaEval::Indeterminate(msg) => {
                                                record_throttled_blocked_audit(
                                                    &state,
                                                    &inst.slot_id,
                                                    &cur_email,
                                                    &live_quota.plan_tier,
                                                    None,
                                                    None,
                                                    "cdp_indeterminate",
                                                    format!("命中限流横幅但实时配额未知（{msg}），拒绝盲切"),
                                                )
                                                .await;
                                                continue;
                                            }
                                        }
                                    }
                                }
                                Err(e) => {
                                    record_quota_attempt_outcome(&state, &cur_email, false, cdp_now).await;
                                    // 仅当实时探测直接确认 TOS 封禁才切；网络 EOF/超时一律拒绝盲切
                                    if live_acc.is_restricted_tos() {
                                        confirmed_exhausted = Some((
                                            live_acc
                                                .quota
                                                .as_ref()
                                                .map(|q| q.plan_tier.clone())
                                                .unwrap_or_default(),
                                            0.0,
                                            0.0,
                                            None,
                                            format!("检测到限流横幅且 TOS 异常: {e}"),
                                        ));
                                    } else {
                                        record_throttled_blocked_audit(
                                            &state,
                                            &inst.slot_id,
                                            &cur_email,
                                            live_acc
                                                .quota
                                                .as_ref()
                                                .map(|q| q.plan_tier.as_str())
                                                .unwrap_or(""),
                                            None,
                                            None,
                                            "cdp_fetch_err",
                                            format!("命中限流横幅但实时复核网络失败（拒绝盲切）: {e}"),
                                        )
                                        .await;
                                        continue;
                                    }
                                }
                            }
                        } else {
                            continue;
                        }

                        let Some((live_tier, live_pct, live_threshold, live_family, exhaust_reason)) =
                            confirmed_exhausted
                        else {
                            continue;
                        };

                        let fresh_accounts = state.vault.lock().await.accounts.clone();
                        if let Some(target_email) = pick_best_candidate_verified(
                            &fresh_accounts,
                            &active_emails,
                            live_pct,
                            live_threshold,
                            live_family,
                        ) {
                            let mut target_acc = fresh_accounts
                                .into_iter()
                                .find(|a| a.email.eq_ignore_ascii_case(&target_email));
                            if let Some(ref mut acc) = target_acc {
                                // 安全闸门 ③：切号必须经 GetUserStatus 实测核验已变为目标新号（含副窗自动重启），未核验绝不盲点 Retry
                                mark_slot_switch_started(&state, &inst.slot_id).await;
                                if let Ok(outcome) = instances::switch_slot_account_verified(
                                    &inst.slot_id,
                                    acc,
                                    true,
                                    settings.antigravity_path_override.as_deref(),
                                )
                                .await
                                {
                                    mark_slot_switch_finished(
                                        &state,
                                        &inst.slot_id,
                                        Some(&target_email),
                                    )
                                    .await;
                                    let audit_slot = inst.slot_id.clone();
                                    let audit_from = cur_email.clone();
                                    let audit_to = target_email.clone();
                                    let audit_tier = live_tier.clone();
                                    let audit_reason = exhaust_reason.clone();
                                    let audit_verified = outcome.verified;
                                    let _ = tokio::task::spawn_blocking(move || {
                                        let _ = usage_tracker::record_switch_event(
                                            &audit_slot,
                                            &audit_from,
                                            &audit_to,
                                            "auto_cdp_retry",
                                            &audit_tier,
                                            Some(live_pct),
                                            Some(live_threshold),
                                            audit_verified,
                                            if audit_verified { "ok" } else { "skipped" },
                                            &audit_reason,
                                        );
                                    })
                                    .await;
                                    if !outcome.verified {
                                        *state.last_sync_event.lock().await = Some(format!(
                                            "{} 检测到限流并已写入 {}，但新号尚未核验就绪，已跳过自动重试",
                                            chrono::Local::now().format("%H:%M:%S"),
                                            target_email
                                        ));
                                        continue;
                                    }
                                    // 安全闸门 ④：等待新副窗 CDP 页面重新就绪并二次确认报错横幅仍在，再点击该横幅内原生 Retry
                                    let mut clicked = false;
                                    for _ in 0..8 {
                                        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                                        if cdp_retry::has_quota_exhausted_banner(cdp_port).await {
                                            if let Ok(true) = cdp_retry::click_native_retry(cdp_port).await {
                                                clicked = true;
                                                break;
                                            }
                                        }
                                    }
                                    if clicked {
                                        state
                                            .retry_limiter
                                            .lock()
                                            .await
                                            .record_retry(&inst.slot_id);
                                        *state.last_sync_event.lock().await = Some(format!(
                                            "{} 检测到限流，已切 {} 至 {}（核验生效）并触发原生重试",
                                            chrono::Local::now().format("%H:%M:%S"),
                                            inst.display_name,
                                            target_email
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // 3. Dormant 60-minute usage fallback (primary scans happen on-demand on window/tray open, switch, and before sync/report)
            if tick % 900 == 0 {
                collect_usage_incremental_now(&state, 60).await;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{QuotaSnapshot, QuotaWindow};

    fn mk_acc(email: &str, tier: &str, pct_5h: f64, model_count: usize) -> AccountRecord {
        AccountRecord {
            email: email.to_string(),
            refresh_token: "1//rt".to_string(),
            access_token: None,
            id_token: None,
            expiry: None,
            has_aicode_scope: None,
            project_id: None,
            label: None,
            source: "manual".to_string(),
            disabled: false,
            tos_status: "ok".to_string(),
            tos_reason: None,
            appeal_url: None,
            tos_checked_at: None,
            quota: Some(QuotaSnapshot {
                five_hour: QuotaWindow {
                    remaining_pct: pct_5h,
                    reset_time: None,
                    status: "ok".to_string(),
                },
                seven_day: QuotaWindow {
                    remaining_pct: 100.0,
                    reset_time: None,
                    status: "ok".to_string(),
                },
                argon: QuotaWindow::default(),
                claude: QuotaWindow::default(),
                pools: Vec::new(),
                plan_tier: tier.to_string(),
                model_count,
                recommended_count: model_count.saturating_sub(8),
                model_families: Vec::new(),
                updated_at: 1_700_000_000,
            }),
            totp_secret: None,
            backup_codes: None,
            proxy_url: None,
            added_at: 1_700_000_000,
        }
    }

    #[test]
    fn test_pick_best_candidate_prefers_full_model_coverage_and_falls_back_when_low() {
        let partial = mk_acc("a_partial@example.com", "PRO", 100.0, 23);
        let full = mk_acc("z_full@example.com", "PRO", 100.0, 37);
        let list = vec![partial.clone(), full.clone()];

        assert_eq!(max_healthy_model_count(&list), 37);
        let picked = pick_best_candidate(&list, &HashSet::new(), 8.0);
        assert_eq!(picked.as_deref(), Some("z_full@example.com"));

        // When the full-model account drops below failover threshold, gracefully fall back to healthy partial account
        let low_full = mk_acc("z_full@example.com", "PRO", 5.0, 37);
        let list2 = vec![partial, low_full];
        let picked2 = pick_best_candidate(&list2, &HashSet::new(), 8.0);
        assert_eq!(picked2.as_deref(), Some("a_partial@example.com"));
    }

    #[test]
    fn test_evaluate_quota_exhaustion_blocks_unknown_free_and_protects_ultra() {
        use crate::models::NamedQuotaPool;
        let settings = FailoverSettings::default(); // Pro 8%, Ultra 2%

        // 1. Unknown/missing 5h window at default 0.0% MUST return Indeterminate (never false failover)
        let unknown_snap = QuotaSnapshot {
            five_hour: QuotaWindow {
                remaining_pct: 0.0,
                reset_time: None,
                status: "unknown".to_string(),
            },
            seven_day: QuotaWindow {
                remaining_pct: 100.0,
                reset_time: None,
                status: "ok".to_string(),
            },
            plan_tier: "ULTRA_20X".to_string(),
            ..Default::default()
        };
        assert!(matches!(
            evaluate_quota_exhaustion(&unknown_snap, Some("gemini"), &settings),
            QuotaEval::Indeterminate(_)
        ));
        assert!(matches!(
            evaluate_quota_exhaustion(&unknown_snap, None, &settings),
            QuotaEval::Indeterminate(_)
        ));

        // 2. FREE tier has no 5h window: never trigger 5h failover even if five_hour is 0%
        let free_snap = QuotaSnapshot {
            five_hour: QuotaWindow {
                remaining_pct: 0.0,
                reset_time: None,
                status: "unavailable".to_string(),
            },
            plan_tier: "FREE".to_string(),
            ..Default::default()
        };
        assert!(matches!(
            evaluate_quota_exhaustion(&free_snap, None, &settings),
            QuotaEval::Indeterminate(_)
        ));

        // 3. ULTRA_20X at 6.5% is healthy (threshold is 2.0%, NOT Pro's 8.0%)
        let ultra_6_5 = QuotaSnapshot {
            five_hour: QuotaWindow {
                remaining_pct: 6.5,
                reset_time: Some("2026-12-04T05:00:00Z".to_string()),
                status: "low".to_string(),
            },
            pools: vec![
                NamedQuotaPool {
                    name: "Gemini".to_string(),
                    bucket_id: "gemini-5h".to_string(),
                    window_label: "5h".to_string(),
                    remaining_pct: 6.5,
                    reset_time: Some("2026-12-04T05:00:00Z".to_string()),
                    status: "low".to_string(),
                },
                NamedQuotaPool {
                    name: "Claude".to_string(),
                    bucket_id: "3p-5h".to_string(),
                    window_label: "5h".to_string(),
                    remaining_pct: 100.0,
                    reset_time: None,
                    status: "ok".to_string(),
                },
            ],
            plan_tier: "ULTRA_20X".to_string(),
            ..Default::default()
        };
        assert!(matches!(
            evaluate_quota_exhaustion(&ultra_6_5, Some("gemini"), &settings),
            QuotaEval::Healthy { .. }
        ));

        // 4. PRO with Gemini 100% + Claude 0%:
        //    - When recently using Gemini -> Healthy
        //    - When idle (no recent model) -> Healthy (other primary 5h pool is 100%)
        //    - When recently using Claude (3p) -> Exhausted
        let mixed_pro = QuotaSnapshot {
            five_hour: QuotaWindow {
                remaining_pct: 100.0,
                reset_time: None,
                status: "ok".to_string(),
            },
            pools: vec![
                NamedQuotaPool {
                    name: "Gemini".to_string(),
                    bucket_id: "gemini-5h".to_string(),
                    window_label: "5h".to_string(),
                    remaining_pct: 100.0,
                    reset_time: None,
                    status: "ok".to_string(),
                },
                NamedQuotaPool {
                    name: "Claude".to_string(),
                    bucket_id: "3p-5h".to_string(),
                    window_label: "5h".to_string(),
                    remaining_pct: 0.0,
                    reset_time: Some("2026-12-04T05:00:00Z".to_string()),
                    status: "locked".to_string(),
                },
            ],
            plan_tier: "PRO".to_string(),
            ..Default::default()
        };
        assert!(matches!(
            evaluate_quota_exhaustion(&mixed_pro, Some("gemini"), &settings),
            QuotaEval::Healthy { .. }
        ));
        assert!(matches!(
            evaluate_quota_exhaustion(&mixed_pro, None, &settings),
            QuotaEval::Healthy { .. }
        ));
        assert!(matches!(
            evaluate_quota_exhaustion(&mixed_pro, Some("3p"), &settings),
            QuotaEval::Exhausted {
                family: Some("3p"),
                ..
            }
        ));
    }

    #[test]
    fn test_pick_best_candidate_verified_requires_margin_and_skips_unknown() {
        let mut unknown = mk_acc("unknown@example.com", "ULTRA_20X", 0.0, 32);
        unknown.quota.as_mut().unwrap().five_hour.status = "unknown".to_string();
        let slim_margin = mk_acc("slim@example.com", "PRO", 14.0, 32);
        let healthy = mk_acc("healthy@example.com", "PRO", 60.0, 32);

        // Current at 5.0%, threshold 8.0%: requires >= max(13.0, 20.0) = 20.0%
        let picked_none = pick_best_candidate_verified(
            &[unknown.clone(), slim_margin.clone()],
            &HashSet::new(),
            5.0,
            8.0,
            Some("gemini"),
        );
        assert_eq!(picked_none, None);

        let picked_ok = pick_best_candidate_verified(
            &[unknown, slim_margin, healthy],
            &HashSet::new(),
            5.0,
            8.0,
            Some("gemini"),
        );
        assert_eq!(picked_ok.as_deref(), Some("healthy@example.com"));
    }

    #[test]
    fn test_collect_attribution_pairs_avoids_multi_window_idle_pollution() {
        use crate::models::ActiveSessionInfo;
        let mk_inst = |slot: &str, email: &str, verified: bool, status: &str| InstanceInfo {
            slot_id: slot.to_string(),
            display_name: slot.to_string(),
            is_primary: slot == "primary",
            running: true,
            pid: Some(1),
            ls_pid: Some(2),
            ls_port: Some(1234),
            cdp_port: None,
            email: Some(email.to_string()),
            email_verified_live: verified,
            active_sessions: vec![ActiveSessionInfo {
                cascade_id: "sess-1".to_string(),
                title: "demo".to_string(),
                status: status.to_string(),
                updated_at: None,
            }],
            total_sessions: 1,
            busy: status == "running",
            pending_failover: false,
            failover_target: None,
            quota_5h_pct: Some(100.0),
            quota_argon_pct: Some(100.0),
            plan_tier: Some("ULTRA_20X".to_string()),
            last_switch_at: None,
        };

        let insts = vec![
            mk_inst("primary", "ultra@example.com", true, "running"),
            mk_inst("slot-1", "pro@example.com", true, "idle"),
        ];
        let pairs = collect_attribution_pairs(&insts);
        assert_eq!(
            pairs,
            vec![("sess-1".to_string(), "ultra@example.com".to_string())]
        );

        // Unverified disk-fallback email must never emit attribution pairs
        let unverified = vec![mk_inst("primary", "stale@example.com", false, "running")];
        assert!(collect_attribution_pairs(&unverified).is_empty());
    }

    #[test]
    fn test_collect_cli_attribution_pairs_for_live_and_recent_24h_dbs() {
        let dir = std::env::temp_dir().join(format!("ghub_cli_attr_{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("0424a533-live-db.db"), b"db").unwrap();
        std::fs::write(dir.join("not-a-db.txt"), b"txt").unwrap();

        let now = Utc::now().timestamp();
        let procs = vec![crate::models::AgyCliProcessInfo {
            pid: 9999,
            conversation_id: Some("1111aaaa-live-pid".to_string()),
            command_hint: "agy --conversation=1111aaaa-live-pid".to_string(),
        }];

        let pairs = collect_cli_attribution_pairs_for(
            Some("CLI-User@Example.com"),
            &procs,
            Some(&dir),
            now,
        );
        assert_eq!(
            pairs,
            vec![
                ("0424a533-live-db".to_string(), "cli-user@example.com".to_string()),
                ("1111aaaa-live-pid".to_string(), "cli-user@example.com".to_string()),
            ]
        );
        assert!(collect_cli_attribution_pairs_for(None, &procs, Some(&dir), now).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_primary_keyring_guard_heals_pollution_and_respects_manual_login() {
        // 1. External old agy.exe overwrites OS keyring to secondary while primary window stays live on primary
        assert_eq!(
            evaluate_primary_keyring_guard(
                Some("primary_user@example.com"),
                true,
                true,
                Some("primary_user@example.com"),
                Some("secondary_user@example.com"),
                Some("primary_user@example.com"),
                false,
                false,
            ),
            KeyringGuardAction::HealKeyring {
                expected_email: "primary_user@example.com".to_string(),
                polluted_email: "secondary_user@example.com".to_string(),
            }
        );

        // 2. Also heals when standalone token file was overwritten
        assert_eq!(
            evaluate_primary_keyring_guard(
                Some("primary_user@example.com"),
                true,
                true,
                Some("primary_user@example.com"),
                Some("primary_user@example.com"),
                Some("secondary_user@example.com"),
                false,
                false,
            ),
            KeyringGuardAction::HealKeyring {
                expected_email: "primary_user@example.com".to_string(),
                polluted_email: "secondary_user@example.com".to_string(),
            }
        );

        // 3. Respects cooldown and recent_self_switch suppression
        assert_eq!(
            evaluate_primary_keyring_guard(
                Some("primary_user@example.com"),
                true,
                true,
                Some("primary_user@example.com"),
                Some("secondary_user@example.com"),
                None,
                true,
                false,
            ),
            KeyringGuardAction::Noop
        );
        assert_eq!(
            evaluate_primary_keyring_guard(
                Some("primary_user@example.com"),
                true,
                true,
                Some("primary_user@example.com"),
                Some("secondary_user@example.com"),
                None,
                false,
                true,
            ),
            KeyringGuardAction::Noop
        );

        // 4. User manually signs out and logs into another account in official app -> adopts cleanly
        assert_eq!(
            evaluate_primary_keyring_guard(
                Some("primary_user@example.com"),
                true,
                true,
                Some("manual_new@example.com"),
                Some("manual_new@example.com"),
                Some("manual_new@example.com"),
                false,
                false,
            ),
            KeyringGuardAction::AdoptManualPrimary {
                new_email: "manual_new@example.com".to_string(),
            }
        );

        // 5. Healthy matching state -> Noop
        assert_eq!(
            evaluate_primary_keyring_guard(
                Some("primary_user@example.com"),
                true,
                true,
                Some("primary_user@example.com"),
                Some("primary_user@example.com"),
                Some("primary_user@example.com"),
                false,
                false,
            ),
            KeyringGuardAction::Noop
        );

        // 6. Unverified / not running primary -> Noop
        assert_eq!(
            evaluate_primary_keyring_guard(
                Some("primary_user@example.com"),
                false,
                true,
                Some("primary_user@example.com"),
                Some("secondary_user@example.com"),
                None,
                false,
                false,
            ),
            KeyringGuardAction::Noop
        );
    }

    #[test]
    fn test_should_refresh_action_link_fresh_vs_expired_and_appeal() {
        let now = 1_797_000_000i64;
        let mk = |status: &str, url: Option<&str>, checked_at: Option<i64>| AccountRecord {
            email: "u@example.com".to_string(),
            refresh_token: "1//rt".to_string(),
            access_token: None,
            id_token: None,
            expiry: None,
            has_aicode_scope: None,
            project_id: None,
            label: None,
            source: "oauth".to_string(),
            disabled: false,
            tos_status: status.to_string(),
            tos_reason: None,
            appeal_url: url.map(|s| s.to_string()),
            tos_checked_at: checked_at,
            quota: None,
            totp_secret: None,
            backup_codes: None,
            proxy_url: None,
            added_at: 0,
        };

        // Validation link younger than 180s -> reuse without refresh
        let fresh_val = mk(
            "validation_required",
            Some("https://accounts.google.com/v3/signin/continue?plt=abc"),
            Some(now - 60),
        );
        assert!(!should_refresh_action_link(&fresh_val, now, false));
        assert!(should_refresh_action_link(&fresh_val, now, true));

        // Validation link >= 180s old -> auto-refresh
        let expired_val = mk(
            "validation_required",
            Some("https://accounts.google.com/v3/signin/continue?plt=old"),
            Some(now - VALIDATION_LINK_FRESH_SECS),
        );
        assert!(should_refresh_action_link(&expired_val, now, false));

        // Validation link missing -> auto-refresh
        let missing_val = mk("validation_required", None, Some(now - 10));
        assert!(should_refresh_action_link(&missing_val, now, false));

        // Appeal link present -> permanent, no refresh unless forced
        let appeal_ok = mk(
            "tos_violation",
            Some("https://antigravity.google.com/appeal"),
            Some(now - 86400),
        );
        assert!(!should_refresh_action_link(&appeal_ok, now, false));
        assert!(should_refresh_action_link(&appeal_ok, now, true));

        // Appeal link missing -> refresh to populate
        let appeal_missing = mk("tos_violation", None, Some(now - 10));
        assert!(should_refresh_action_link(&appeal_missing, now, false));

        // unsupported_location -> static country association form URL, never probes Google
        let geo_blocked = mk("unsupported_location", None, Some(now - 86400));
        assert!(!should_refresh_action_link(&geo_blocked, now, false));
        assert!(!should_refresh_action_link(&geo_blocked, now, true));
    }

    #[test]
    fn test_format_batch_action_links_text_grouping_and_tier_order() {
        let items = vec![
            crate::models::AccountActionLinkResult {
                email: "free@example.com".to_string(),
                plan_tier: Some("FREE".to_string()),
                tos_status: "validation_required".to_string(),
                kind: "validation".to_string(),
                url: Some("https://accounts.google.com/v3/signin/continue?plt=free".to_string()),
                refreshed: true,
                checked_at: Some(100),
                ttl_secs: VALIDATION_LINK_FRESH_SECS,
                message: String::new(),
            },
            crate::models::AccountActionLinkResult {
                email: "ultra@example.com".to_string(),
                plan_tier: Some("ULTRA_20X".to_string()),
                tos_status: "validation_required".to_string(),
                kind: "validation".to_string(),
                url: Some("https://accounts.google.com/v3/signin/continue?plt=ultra".to_string()),
                refreshed: false,
                checked_at: Some(100),
                ttl_secs: VALIDATION_LINK_FRESH_SECS,
                message: String::new(),
            },
            crate::models::AccountActionLinkResult {
                email: "ban@example.com".to_string(),
                plan_tier: Some("PRO".to_string()),
                tos_status: "tos_violation".to_string(),
                kind: "appeal".to_string(),
                url: Some("https://antigravity.google.com/appeal".to_string()),
                refreshed: false,
                checked_at: Some(100),
                ttl_secs: 0,
                message: String::new(),
            },
            crate::models::AccountActionLinkResult {
                email: "geo@example.com".to_string(),
                plan_tier: Some("PRO".to_string()),
                tos_status: "unsupported_location".to_string(),
                kind: "appeal".to_string(),
                url: Some(crate::google_api::COUNTRY_ASSOCIATION_FORM_URL.to_string()),
                refreshed: false,
                checked_at: Some(100),
                ttl_secs: 0,
                message: String::new(),
            },
        ];
        let text = format_batch_action_links_text(&items);
        let ultra_idx = text.find("ultra@example.com").expect("ultra present");
        let free_idx = text.find("free@example.com").expect("free present");
        let geo_idx = text.find("geo@example.com").expect("geo present");
        let ban_idx = text.find("ban@example.com").expect("ban present");
        assert!(ultra_idx < free_idx, "ULTRA_20X should sort before FREE");
        assert!(free_idx < geo_idx, "Validation section should appear before location section");
        assert!(geo_idx < ban_idx, "Location section should appear before appeal section");
        assert!(text.contains("[需完成验证 (2)]"));
        assert!(text.contains("[地区不受支持·更换关联地区 (1)]"));
        assert!(text.contains("[服务条款受限·官方申诉 (1)]"));
    }

    #[test]
    fn test_hot_account_filter_excludes_idle_standby_accounts() {
        let now = 1_765_440_000i64;
        let past_iso = chrono::DateTime::from_timestamp(now - 60, 0)
            .unwrap()
            .to_rfc3339();
        let future_iso = chrono::DateTime::from_timestamp(now + 3600, 0)
            .unwrap()
            .to_rfc3339();

        let mk_acc = |email: &str, tos: &str, disabled: bool, _gw_enabled: bool, reset_iso: &str| {
            AccountRecord {
                email: email.to_string(),
                label: None,
                refresh_token: "1//test".to_string(),
                access_token: None,
                id_token: None,
                expiry: None,
                has_aicode_scope: None,
                project_id: None,
                source: "test".to_string(),
                disabled,
                tos_status: tos.to_string(),
                tos_reason: None,
                appeal_url: None,
                tos_checked_at: Some(now),
                quota: Some(QuotaSnapshot {
                    five_hour: crate::models::QuotaWindow {
                        remaining_pct: 60.0,
                        reset_time: Some(reset_iso.to_string()),
                        status: "ok".to_string(),
                    },
                    seven_day: crate::models::QuotaWindow {
                        remaining_pct: 70.0,
                        reset_time: Some(future_iso.clone()),
                        status: "ok".to_string(),
                    },
                    ..Default::default()
                }),
                totp_secret: None,
                backup_codes: None,
                proxy_url: None,
                added_at: now,
            }
        };

        let accounts = vec![
            mk_acc("running@example.com", "ok", false, false, &future_iso),
            mk_acc("gw@example.com", "ok", false, true, &future_iso),
            mk_acc("family@example.com", "ok", false, false, &future_iso),
            mk_acc("overdue@example.com", "ok", false, false, &past_iso),
            mk_acc("idle_standby@example.com", "ok", false, false, &future_iso),
            mk_acc("banned@example.com", "tos_violation", false, true, &past_iso),
            mk_acc("geo@example.com", "unsupported_location", false, true, &past_iso),
            mk_acc("disabled@example.com", "ok", true, true, &past_iso),
        ];

        let insts = vec![
            InstanceInfo {
                slot_id: "primary".to_string(),
                display_name: "主窗口".to_string(),
                is_primary: true,
                running: true,
                email: Some("running@example.com".to_string()),
                ..Default::default()
            },
            InstanceInfo {
                slot_id: "acc-geo".to_string(),
                display_name: "Geo副窗".to_string(),
                is_primary: false,
                running: true,
                email: Some("geo@example.com".to_string()),
                ..Default::default()
            },
        ];
        let mut fam = HashSet::new();
        fam.insert("family@example.com".to_string());

        let hot = collect_hot_account_emails(&accounts, &insts, true, &fam, now);
        assert!(hot.contains("running@example.com"));
        assert!(!hot.contains("gw@example.com"));
        assert!(!hot.contains("family@example.com"));
        assert!(!hot.contains("overdue@example.com"));
        assert!(!hot.contains("idle_standby@example.com"));
        assert!(!hot.contains("banned@example.com"));
        assert!(!hot.contains("geo@example.com"));
        assert!(!hot.contains("disabled@example.com"));

        // When gateway is globally disabled, gw-only account should NOT be hot
        let hot_no_gw = collect_hot_account_emails(&accounts, &insts, false, &fam, now);
        assert!(!hot_no_gw.contains("gw@example.com"));
        assert!(!hot_no_gw.contains("family@example.com"));
    }

    #[test]
    fn test_failure_backoff_curve_and_dirty_mutation_detection() {
        assert_eq!(compute_failure_backoff_secs(0), 0);
        assert_eq!(compute_failure_backoff_secs(1), 900);
        assert_eq!(compute_failure_backoff_secs(2), 3600);
        assert_eq!(compute_failure_backoff_secs(3), 14400);
        assert_eq!(compute_failure_backoff_secs(4), 86400);
        assert_eq!(compute_failure_backoff_secs(9), 86400);

        let mut acc = AccountRecord {
            email: "expired@example.com".to_string(),
            label: None,
            refresh_token: "1//dead".to_string(),
            access_token: None,
            id_token: None,
            expiry: None,
            has_aicode_scope: None,
            project_id: None,
            source: "test".to_string(),
            disabled: false,
            tos_status: "ok".to_string(),
            tos_reason: None,
            appeal_url: None,
            tos_checked_at: Some(100),
            quota: None,
            totp_secret: None,
            backup_codes: None,
            proxy_url: None,
            added_at: 0,
        };
        assert!(!account_metadata_mutated("ok", Some(100), None, None, &acc));

        // Simulate error branch marking account auth_expired
        acc.tos_status = "auth_expired".to_string();
        acc.tos_checked_at = Some(200);
        assert!(account_metadata_mutated("ok", Some(100), None, None, &acc));

        // Scope change alone should trigger dirty persistence
        acc.tos_status = "ok".to_string();
        acc.tos_checked_at = Some(100);
        acc.has_aicode_scope = Some(false);
        assert!(account_metadata_mutated("ok", Some(100), None, None, &acc));
    }

    #[test]
    fn test_next_jittered_hot_interval_bounds() {
        let mut seen = HashSet::new();
        for _ in 0..20 {
            let secs = next_jittered_hot_interval_secs();
            assert!((43200..=57600).contains(&secs));
            seen.insert(secs);
        }
        assert!(seen.len() >= 2, "hot interval should be jittered, not fixed");
    }

    #[test]
    fn test_keyring_guard_cooldown_is_300s_and_foreground_stale_is_1800s() {
        assert_eq!(KEYRING_GUARD_COOLDOWN_SECS, 300);
        assert_eq!(FOREGROUND_STALE_REFRESH_SECS, 1800);
    }

    #[test]
    fn test_in_flight_quota_email_guard_prevents_overlap() {
        let state = Arc::new(SharedState::new());
        let g1 = try_acquire_account_quota_flight(&state, "Alice@Example.com");
        assert!(g1.is_some());
        assert!(try_acquire_account_quota_flight(&state, "alice@example.com").is_none());
        drop(g1);
        assert!(try_acquire_account_quota_flight(&state, "alice@example.com").is_some());
    }

    #[test]
    fn test_parse_retry_after_secs() {
        assert_eq!(
            parse_retry_after_secs("查询配额被限流 (HTTP 429, Retry-After: 120)"),
            Some(120)
        );
        assert_eq!(parse_retry_after_secs("HTTP 429 no header"), None);
    }
}
