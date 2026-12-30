use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct QuotaWindow {
    pub remaining_pct: f64,
    pub reset_time: Option<String>,
    pub status: String, // "ok" | "low" | "locked" | "unknown" | "unavailable"
}

impl QuotaWindow {
    /// True only when this window holds a verified live reading (strictly excludes `unknown` / `unavailable`).
    pub fn is_verified(&self) -> bool {
        let s = self.status.trim().to_ascii_lowercase();
        matches!(s.as_str(), "ok" | "low" | "locked") && self.remaining_pct.is_finite()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct NamedQuotaPool {
    pub name: String,
    pub bucket_id: String,
    pub window_label: String, // "5h" | "7d" | custom
    pub remaining_pct: f64,
    pub reset_time: Option<String>,
    pub status: String,
}

impl NamedQuotaPool {
    /// True only when this pool holds a verified live reading (strictly excludes `unknown` / `unavailable`).
    pub fn is_verified(&self) -> bool {
        let s = self.status.trim().to_ascii_lowercase();
        matches!(s.as_str(), "ok" | "low" | "locked") && self.remaining_pct.is_finite()
    }

    pub fn is_3p_pool(&self) -> bool {
        let bid = self.bucket_id.to_ascii_lowercase();
        let name = self.name.to_ascii_lowercase();
        bid.starts_with("3p-") || name.contains("claude") || name.contains("gpt")
    }

    pub fn is_gemini_pool(&self) -> bool {
        if self.is_3p_pool() {
            return false;
        }
        let bid = self.bucket_id.to_ascii_lowercase();
        let name = self.name.to_ascii_lowercase();
        bid.starts_with("gemini-") || name.contains("gemini")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct QuotaSnapshot {
    pub five_hour: QuotaWindow,
    pub seven_day: QuotaWindow,
    pub argon: QuotaWindow,
    pub claude: QuotaWindow,
    #[serde(default)]
    pub pools: Vec<NamedQuotaPool>,
    pub plan_tier: String,
    #[serde(default)]
    pub model_count: usize,
    #[serde(default)]
    pub recommended_count: usize,
    #[serde(default)]
    pub model_families: Vec<String>,
    pub updated_at: i64,
}

impl QuotaSnapshot {
    pub fn is_ultra_tier(&self) -> bool {
        is_high_tier_plan(&self.plan_tier)
    }

    pub fn is_free_tier(&self) -> bool {
        is_free_plan_tier(&self.plan_tier)
    }
}

/// Dynamically extract numeric multiplier like `20X`, `5X`, `50X` from a tier string without hardcoded tables.
pub fn extract_tier_multiplier(tier: &str) -> Option<u32> {
    let bytes = tier.trim().as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let prev_ok = i == 0 || !bytes[i - 1].is_ascii_alphabetic();
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if prev_ok && i < bytes.len() && (bytes[i] == b'x' || bytes[i] == b'X') {
                let next_ok = i + 1 == bytes.len() || !bytes[i + 1].is_ascii_alphanumeric();
                if next_ok {
                    if let Ok(s) = std::str::from_utf8(&bytes[start..i]) {
                        if let Ok(val) = s.parse::<u32>() {
                            if val > 0 {
                                return Some(val);
                            }
                        }
                    }
                }
            }
        } else {
            i += 1;
        }
    }
    None
}

pub fn is_free_plan_tier(tier: &str) -> bool {
    let up = tier.trim().to_ascii_uppercase();
    up.is_empty()
        || matches!(
            up.as_str(),
            "FREE" | "FREE-TIER" | "FREE_TIER" | "NONE" | "UNKNOWN"
        )
}

/// Generic high-capacity tier check: matches any `>= 5x` multiplier or known high-tier families
/// (`ULTRA`, `MAX`, `ENTERPRISE`, `TEAM`, `BUSINESS`) without hardcoding fixed enum variants.
pub fn is_high_tier_plan(tier: &str) -> bool {
    if is_free_plan_tier(tier) {
        return false;
    }
    if let Some(mult) = extract_tier_multiplier(tier) {
        if mult >= 5 {
            return true;
        }
    }
    let up = tier.trim().to_ascii_uppercase();
    up.contains("ULTRA")
        || up.contains("MAX")
        || up.contains("ENTERPRISE")
        || up.contains("TEAM")
        || up.contains("BUSINESS")
}

/// Dynamic tier priority score for candidate ranking and display ordering.
pub fn plan_tier_rank_score(tier: &str) -> f64 {
    if is_free_plan_tier(tier) {
        return 0.0;
    }
    if let Some(mult) = extract_tier_multiplier(tier) {
        let clamped = mult.min(200) as f64;
        if mult >= 5 {
            return 310.0 + clamped * 9.5;
        }
        return 200.0 + clamped * 25.0;
    }
    if is_high_tier_plan(tier) {
        return 380.0;
    }
    200.0
}

/// Format any upstream `plan_tier` identifier into a clean human-readable label
/// (e.g. `ULTRA_20X` -> `Ultra 20x`, `ULTRA_50X` -> `Ultra 50x`, `TEAM` -> `Team`, `PRO` -> `Pro`).
pub fn format_plan_tier_label(tier: &str) -> String {
    if is_free_plan_tier(tier) {
        return "Free".to_string();
    }
    let parts: Vec<String> = tier
        .trim()
        .split(['_', '-', ' '])
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("tier"))
        .map(|tok| {
            let low = tok.to_ascii_lowercase();
            let is_mult = low.ends_with('x')
                && low.len() > 1
                && low[..low.len() - 1].chars().all(|c| c.is_ascii_digit());
            if is_mult {
                low
            } else {
                let mut chars = low.chars();
                match chars.next() {
                    Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                    None => String::new(),
                }
            }
        })
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() {
        "Pro".to_string()
    } else {
        parts.join(" ")
    }
}

/// Aggregate all distinct normalized plan tiers currently present in the account vault,
/// ordered from highest tier rank to lowest.
pub fn collect_dynamic_plan_tiers(accounts: &[AccountRecord]) -> Vec<String> {
    let mut set: std::collections::HashSet<String> = std::collections::HashSet::new();
    for a in accounts {
        let raw = a
            .quota
            .as_ref()
            .map(|q| q.plan_tier.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "FREE".to_string());
        let norm = if is_free_plan_tier(&raw) {
            "FREE".to_string()
        } else {
            raw
        };
        set.insert(norm);
    }
    let mut out: Vec<String> = set.into_iter().collect();
    out.sort_by(|a, b| {
        plan_tier_rank_score(b)
            .partial_cmp(&plan_tier_rank_score(a))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.cmp(b))
    });
    out
}


pub const REQUIRED_AICODE_SCOPE: &str = "https://www.googleapis.com/auth/aicode";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountRecord {
    pub email: String,
    pub refresh_token: String,
    #[serde(default)]
    pub access_token: Option<String>,
    #[serde(default)]
    pub id_token: Option<String>,
    #[serde(default)]
    pub expiry: Option<String>,
    #[serde(default)]
    pub has_aicode_scope: Option<bool>,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub source: String, // "manual" | "cockpit" | "local" | "oauth"
    #[serde(default)]
    pub disabled: bool,
    #[serde(default)]
    pub tos_status: String, // "ok" | "tos_violation" | "validation_required" | "unsupported_location" | "auth_expired" | "scope_outdated" | "suspended" | "unknown"
    #[serde(default)]
    pub tos_reason: Option<String>,
    #[serde(default)]
    pub appeal_url: Option<String>,
    #[serde(default)]
    pub tos_checked_at: Option<i64>,
    #[serde(default)]
    pub quota: Option<QuotaSnapshot>,
    #[serde(default)]
    pub totp_secret: Option<String>,
    #[serde(default)]
    pub backup_codes: Option<String>,
    #[serde(default)]
    pub proxy_url: Option<String>,
    #[serde(default)]
    pub added_at: i64,
}

impl AccountRecord {
    /// Returns true if this account is blocked by TOS, Google verification, unsupported location, expired OAuth credentials, or missing required scopes.
    pub fn is_restricted_tos(&self) -> bool {
        matches!(
            self.tos_status.as_str(),
            "tos_violation"
                | "validation_required"
                | "unsupported_location"
                | "auth_expired"
                | "scope_outdated"
                | "suspended"
        )
    }

    /// Returns true if this account is eligible for scheduling and switching.
    pub fn is_schedulable(&self) -> bool {
        !self.disabled && !self.is_restricted_tos()
    }
}


#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AccountFamilyBadge {
    pub group_id: String,
    pub group_name: String,
    pub manager_name: String,
    #[serde(default)]
    pub manager_email_masked: String,
    pub role: String, // "manager" | "member"
    pub align_status: String, // "manager" | "aligned" | "mismatch" | "pending"
    pub align_label: String,
    #[serde(default)]
    pub locked_pools: Vec<String>,
    #[serde(default)]
    pub lock_reason: String,
}

/// Public account view sent to frontend (never exposes raw refresh_token unless explicitly exported)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountView {
    pub email: String,
    pub label: Option<String>,
    pub source: String,
    pub disabled: bool,
    pub tos_status: String,
    pub tos_reason: Option<String>,
    pub appeal_url: Option<String>,
    pub tos_checked_at: Option<i64>,
    #[serde(default)]
    pub has_aicode_scope: Option<bool>,
    pub quota: Option<QuotaSnapshot>,
    pub has_totp: bool,
    pub added_at: i64,
    pub active_in_slots: Vec<String>,
    pub sort_score: f64,
    #[serde(default)]
    pub proxy_url: Option<String>,
    #[serde(default)]
    pub family_badge: Option<AccountFamilyBadge>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyTestResult {
    pub ok: bool,
    pub proxy_mode: String, // "system" | "direct" | "custom"
    pub normalized_proxy: Option<String>,
    pub latency_ms: u64,
    pub egress_ip: Option<String>,
    pub http_status: Option<u16>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Account2FA {
    pub email: String,
    pub totp_secret: String,
    pub backup_codes: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveSessionInfo {
    pub cascade_id: String,
    pub title: String,
    pub status: String, // "running" | "idle" | "error"
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct InstanceInfo {
    pub slot_id: String, // "primary" | "slot-1" | "slot-2" ...
    pub display_name: String,
    pub is_primary: bool,
    pub running: bool,
    pub pid: Option<u32>,
    pub ls_pid: Option<u32>,
    pub ls_port: Option<u16>,
    pub cdp_port: Option<u16>,
    pub email: Option<String>,
    #[serde(default)]
    pub email_verified_live: bool,
    pub active_sessions: Vec<ActiveSessionInfo>,
    pub total_sessions: usize,
    pub busy: bool,
    pub pending_failover: bool,
    pub failover_target: Option<String>,
    pub quota_5h_pct: Option<f64>,
    pub quota_argon_pct: Option<f64>,
    #[serde(default)]
    pub plan_tier: Option<String>,
    pub last_switch_at: Option<i64>,
}

fn default_ultra_threshold_pct() -> f64 {
    2.0
}

fn default_confirm_consecutive_hits() -> u32 {
    2
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FailoverSettings {
    pub enabled: bool,
    pub threshold_pct: f64, // default 8.0 for Pro (options: 3.0, 5.0, 8.0, 10.0)
    #[serde(default = "default_ultra_threshold_pct")]
    pub ultra_threshold_pct: f64, // default 2.0 for Ultra 5x/20x (options: 1.0, 2.0, 5.0)
    #[serde(default)]
    pub allow_primary_auto_failover: bool, // default false: protect official primary window from silent swaps
    #[serde(default = "default_confirm_consecutive_hits")]
    pub confirm_consecutive_hits: u32, // default 2 consecutive checks before live re-verify
    pub auto_retry_on_exhausted: bool,
    pub realtime_session_sync: bool,
    pub cooldown_secs: u64, // default 300
    pub max_retries_per_5m: u32, // default 2
    pub sync_interval_secs: u64, // default 10
}

impl Default for FailoverSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            threshold_pct: 8.0,
            ultra_threshold_pct: default_ultra_threshold_pct(),
            allow_primary_auto_failover: false,
            confirm_consecutive_hits: default_confirm_consecutive_hits(),
            auto_retry_on_exhausted: false,
            realtime_session_sync: false,
            cooldown_secs: 300,
            max_retries_per_5m: 2,
            sync_interval_secs: 10,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwitchEvent {
    pub id: i64,
    pub ts: i64,
    pub slot_id: String,
    pub from_email: String,
    pub to_email: String,
    pub trigger_kind: String, // "manual_ui" | "bridge_api" | "auto_failover" | "auto_cdp_retry" | "auto_retry_in_place" | "blocked_verify"
    pub plan_tier: String,
    pub quota_before_pct: Option<f64>,
    pub threshold_pct: Option<f64>,
    pub verified_live: bool,
    pub outcome: String, // "ok" | "skipped" | "failed"
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SshSyncSettings {
    pub enabled: bool,
    pub remote_host: String,
    pub remote_user: String,
    pub remote_path: String,
    pub port: u16,
}

impl Default for SshSyncSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            remote_host: String::new(),
            remote_user: String::new(),
            remote_path: "~/.gravityhub/sync-bundle.enc".to_string(),
            port: 22,
        }
    }
}

fn default_sync_mode() -> String {
    "direct".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerSyncSettings {
    #[serde(default = "default_sync_mode")]
    pub sync_mode: String, // "direct" | "cloud"
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub cloud_relay_url: String,
    #[serde(default)]
    pub cloud_sync_code: String,
    pub accept_incoming: bool,
    pub listen_port: u16,
    pub local_sync_code: String,
    pub peer_addr: String,
    pub peer_sync_code: String,
    pub sync_accounts: bool,
    pub sync_usage: bool,
    pub auto_sync_enabled: bool,
    pub auto_sync_interval_mins: u64,
    #[serde(default)]
    pub last_usage_sync_ts: i64,
    #[serde(default)]
    pub last_sync_at: Option<i64>,
    #[serde(default)]
    pub last_sync_summary: Option<String>,
}

impl Default for PeerSyncSettings {
    fn default() -> Self {
        let default_relay = option_env!("GRAVITYHUB_DEFAULT_RELAY_URL")
            .unwrap_or("")
            .trim()
            .to_string();
        Self {
            sync_mode: if default_relay.is_empty() {
                "direct".to_string()
            } else {
                "cloud".to_string()
            },
            device_id: String::new(),
            cloud_relay_url: default_relay,
            cloud_sync_code: String::new(),
            accept_incoming: false,
            listen_port: 3429,
            local_sync_code: String::new(),
            peer_addr: String::new(),
            peer_sync_code: String::new(),
            // Default false so multi-device usage sync never rotates the same refresh_token from multiple IPs automatically.
            sync_accounts: false,
            sync_usage: true,
            auto_sync_enabled: false,
            auto_sync_interval_mins: 15,
            last_usage_sync_ts: 0,
            last_sync_at: None,
            last_sync_summary: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalSyncInfo {
    pub sync_code: String,
    pub listen_port: u16,
    pub accept_incoming: bool,
    pub addresses: Vec<String>,
    pub pairing_uri: String,
}

fn default_true() -> bool {
    true
}

fn default_warmup_min_mins() -> u64 {
    8
}

fn default_warmup_max_mins() -> u64 {
    25
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WeeklyWarmupSettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_warmup_min_mins")]
    pub min_interval_mins: u64,
    #[serde(default = "default_warmup_max_mins")]
    pub max_interval_mins: u64,
    #[serde(default = "default_true")]
    pub paid_only: bool,
    #[serde(default)]
    pub last_triggered_at: Option<i64>,
    #[serde(default)]
    pub last_summary: Option<String>,
}

impl Default for WeeklyWarmupSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            min_interval_mins: default_warmup_min_mins(),
            max_interval_mins: default_warmup_max_mins(),
            paid_only: true,
            last_triggered_at: None,
            last_summary: None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WeeklyWarmupRuntime {
    pub pending_count: usize,
    pub next_trigger_at: Option<i64>,
    pub next_target_email: Option<String>,
}

pub(crate) fn default_update_manifest_url() -> String {
    option_env!("GRAVITYHUB_DEFAULT_MANIFEST_URL")
        .or_else(|| option_env!("GRAVITYHUB_UPDATE_MANIFEST_URL"))
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("https://github.com/gravityhub-app/gravityhub/releases/latest/download/latest.json")
        .to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateSettings {
    #[serde(default = "default_true")]
    pub auto_check: bool,
    #[serde(default)]
    pub silent_auto_install: bool,
    #[serde(default = "default_update_manifest_url")]
    pub manifest_url: String,
    #[serde(default)]
    pub auth_token: Option<String>,
    #[serde(default)]
    pub last_checked_at: Option<i64>,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            auto_check: true,
            silent_auto_install: false,
            manifest_url: default_update_manifest_url(),
            auth_token: None,
            last_checked_at: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseChangelogEntry {
    pub version: String,
    #[serde(default)]
    pub published_at: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdatePlatformArtifact {
    /// "binary_gz" | "binary" | "nsis_installer" | "external"
    #[serde(default)]
    pub kind: String,
    pub url: String,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub size: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateManifest {
    pub version: String,
    #[serde(default)]
    pub published_at: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub notes: Vec<String>,
    #[serde(default)]
    pub notes_text: Option<String>,
    #[serde(default)]
    pub min_version: Option<String>,
    #[serde(default)]
    pub platforms: std::collections::HashMap<String, UpdatePlatformArtifact>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateStatus {
    pub current_version: String,
    pub platform_key: String,
    pub state: String, // "idle" | "checking" | "available" | "up_to_date" | "downloading" | "installing" | "error"
    pub has_update: bool,
    #[serde(default)]
    pub latest_version: Option<String>,
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub release_title: Option<String>,
    #[serde(default)]
    pub release_notes: Vec<String>,
    #[serde(default)]
    pub current_notes: Vec<ReleaseChangelogEntry>,
    #[serde(default)]
    pub download_url: Option<String>,
    #[serde(default)]
    pub artifact_kind: Option<String>,
    #[serde(default)]
    pub artifact_size: Option<u64>,
    #[serde(default)]
    pub downloaded_bytes: u64,
    #[serde(default)]
    pub total_bytes: u64,
    #[serde(default)]
    pub progress_pct: f64,
    #[serde(default)]
    pub last_checked_at: Option<i64>,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

impl Default for UpdateStatus {
    fn default() -> Self {
        Self {
            current_version: env!("CARGO_PKG_VERSION").to_string(),
            platform_key: String::new(),
            state: "idle".to_string(),
            has_update: false,
            latest_version: None,
            published_at: None,
            release_title: None,
            release_notes: Vec::new(),
            current_notes: Vec::new(),
            download_url: None,
            artifact_kind: None,
            artifact_size: None,
            downloaded_bytes: 0,
            total_bytes: 0,
            progress_pct: 0.0,
            last_checked_at: None,
            message: None,
            error: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub failover: FailoverSettings,
    pub ssh_sync: SshSyncSettings,
    #[serde(default)]
    pub peer_sync: PeerSyncSettings,
    #[serde(default)]
    pub weekly_warmup: WeeklyWarmupSettings,
    #[serde(default)]
    pub update: UpdateSettings,
    #[serde(default)]
    pub desired_primary_email: Option<String>,
    pub launch_on_startup: bool,
    pub minimize_to_tray: bool,
    pub bridge_port: u16,
    pub antigravity_path_override: Option<String>,
    #[serde(default)]
    pub pricing_feed_url: Option<String>,
    #[serde(default)]
    pub oauth_client_id: Option<String>,
    #[serde(default)]
    pub oauth_client_secret: Option<String>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            failover: FailoverSettings::default(),
            ssh_sync: SshSyncSettings::default(),
            peer_sync: PeerSyncSettings::default(),
            weekly_warmup: WeeklyWarmupSettings::default(),
            update: UpdateSettings::default(),
            desired_primary_email: None,
            launch_on_startup: false,
            minimize_to_tray: true,
            bridge_port: 3428,
            antigravity_path_override: None,
            pricing_feed_url: None,
            oauth_client_id: None,
            oauth_client_secret: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationResult {
    pub imported: usize,
    pub skipped: usize,
    #[serde(default)]
    pub revived: usize,
    #[serde(default)]
    pub skipped_deleted_invalid: usize,
    #[serde(default)]
    pub revived_emails: Vec<String>,
    pub sources: Vec<String>,
    pub details: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountActionLinkResult {
    pub email: String,
    pub plan_tier: Option<String>,
    pub tos_status: String,
    pub kind: String, // "validation" | "appeal" | "ok" | "other"
    pub url: Option<String>,
    pub refreshed: bool,
    pub checked_at: Option<i64>,
    pub ttl_secs: i64, // 180 for short-lived plt validation links; 0 for permanent appeal links
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchActionLinksResult {
    pub items: Vec<AccountActionLinkResult>,
    pub refreshed_count: usize,
    pub recovered_count: usize,
    pub formatted_text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PasteImportItem {
    pub email: String,
    pub plan_tier: String,
    pub status: String, // "added" | "updated" | "failed"
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PasteImportReport {
    pub added: usize,
    pub updated: usize,
    pub failed: usize,
    pub items: Vec<PasteImportItem>,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageDayStat {
    pub day: String,
    pub requests: u64,
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub output_tokens: u64,
    pub thinking_tokens: u64,
    pub cost_usd: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageModelStat {
    pub model: String,
    #[serde(default)]
    pub base_model: String,
    #[serde(default)]
    pub reasoning_effort: String,
    pub requests: u64,
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub output_tokens: u64,
    #[serde(default)]
    pub thinking_tokens: u64,
    pub total_tokens: u64,
    pub cache_hit_rate: f64,
    pub cost_usd: f64,
    pub rate_in: f64,
    pub rate_out: f64,
    pub rate_cr: f64,
    #[serde(default)]
    pub timed_requests: u64,
    #[serde(default)]
    pub avg_tokens_per_sec: f64,
    #[serde(default)]
    pub avg_ttft_ms: f64,
    #[serde(default)]
    pub avg_duration_ms: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageAccountStat {
    pub account: String,
    pub requests: u64,
    pub total_tokens: u64,
    pub cost_usd: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageHourStat {
    pub hour: u8,
    pub requests: u64,
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub output_tokens: u64,
    pub thinking_tokens: u64,
    pub cost_usd: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageSummary {
    pub range_days: i64,
    #[serde(default)]
    pub selected_day: Option<String>,
    #[serde(default)]
    pub window_start_ts: Option<i64>,
    #[serde(default)]
    pub window_end_ts: Option<i64>,
    pub total_requests: u64,
    pub total_input_tokens: u64,
    pub total_cache_read_tokens: u64,
    pub total_output_tokens: u64,
    pub total_thinking_tokens: u64,
    pub total_tokens: u64,
    pub cache_hit_rate: f64,
    pub total_cost_usd: f64,
    pub total_cost_cny: f64,
    #[serde(default)]
    pub avg_tokens_per_sec: f64,
    #[serde(default)]
    pub avg_ttft_ms: f64,
    #[serde(default)]
    pub timed_requests: u64,
    pub by_day: Vec<UsageDayStat>,
    #[serde(default)]
    pub by_hour: Vec<UsageHourStat>,
    pub by_model: Vec<UsageModelStat>,
    pub by_account: Vec<UsageAccountStat>,
    #[serde(default)]
    pub available_min_day: Option<String>,
    #[serde(default)]
    pub available_max_day: Option<String>,
    pub last_collected_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuotaResetEventRecord {
    pub id: i64,
    pub scope: String, // "global" | "account"
    pub account: String,
    pub reset_ts: i64,
    pub source: String, // "natural_7d" | "official_manual" | "user_manual"
    pub note: String,
    pub prev_remaining_pct: Option<f64>,
    pub new_remaining_pct: Option<f64>,
    pub next_reset_ts: Option<i64>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountResetCycleStat {
    pub email: String,
    pub label: Option<String>,
    pub plan_tier: String,
    pub tos_status: String,
    pub cycle_start_ts: i64,
    pub cycle_end_ts: Option<i64>,
    pub reset_source: String, // "official_manual" | "user_manual" | "natural_7d" | "inferred_7d" | "global_fallback"
    pub reset_note: String,
    pub reset_event_id: Option<i64>,
    pub remaining_7d_pct: Option<f64>,
    pub used_7d_pct: Option<f64>,
    pub remaining_5h_pct: Option<f64>,
    pub requests: u64,
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub output_tokens: u64,
    pub thinking_tokens: u64,
    pub total_tokens: u64,
    pub cache_hit_rate: f64,
    pub cost_usd: f64,
    pub tokens_per_1pct: Option<f64>,
    pub cost_per_1pct: Option<f64>,
    pub est_full_cycle_tokens: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GlobalResetCycleSlice {
    pub id: String,
    pub label: String,
    pub start_ts: i64,
    pub end_ts: Option<i64>,
    pub source: String,
    pub note: String,
    pub event_id: Option<i64>,
    pub is_current: bool,
    pub requests: u64,
    pub total_tokens: u64,
    pub cost_usd: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResetCycleReport {
    pub generated_at: i64,
    pub mode: String, // "per_account" | "global_cycle"
    pub selected_cycle_id: String,
    pub active_window_start_ts: i64,
    pub active_window_end_ts: Option<i64>,
    pub summary: UsageSummary,
    pub per_account_cycles: Vec<AccountResetCycleStat>,
    pub unattributed_tokens: u64,
    pub unattributed_cost_usd: f64,
    pub unattributed_requests: u64,
    pub global_cycles: Vec<GlobalResetCycleSlice>,
    pub recent_reset_events: Vec<QuotaResetEventRecord>,
    pub normalized_day_fixes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageRequestItem {
    pub event_key: String,
    pub ts: i64,
    pub day: String,
    pub account: String,
    pub model: String,
    #[serde(default)]
    pub reasoning_effort: String,
    pub session_id: String,
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub output_tokens: u64,
    pub thinking_tokens: u64,
    pub cost_usd: f64,
    #[serde(default)]
    pub ttft_ms: u64,
    #[serde(default)]
    pub gen_duration_ms: u64,
    #[serde(default)]
    pub tokens_per_sec: f64,
    #[serde(default)]
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AgyCliProcessInfo {
    pub pid: u32,
    pub conversation_id: Option<String>,
    pub command_hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AgyCliStatus {
    pub installed: bool,
    pub exe_path: Option<String>,
    pub email: Option<String>,
    #[serde(default)]
    pub file_email: Option<String>,
    #[serde(default)]
    pub keyring_mismatch: bool,
    pub shared_server_enabled: bool,
    pub shared_server_running: bool,
    pub shared_server_pid: Option<u32>,
    pub running_count: usize,
    pub processes: Vec<AgyCliProcessInfo>,
    pub recent_conversation_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DashboardSnapshot {
    pub accounts: Vec<AccountView>,
    pub instances: Vec<InstanceInfo>,
    pub settings: AppSettings,
    pub antigravity_detected: Option<String>,
    pub bridge_url: String,
    pub last_sync_event: Option<String>,
    pub model_name_map: HashMap<String, String>,
    #[serde(default)]
    pub weekly_warmup_runtime: WeeklyWarmupRuntime,
    #[serde(default)]
    pub app_version: String,
    #[serde(default)]
    pub update_status: UpdateStatus,
    #[serde(default)]
    pub agy_cli: AgyCliStatus,
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_dynamic_tier_multiplier_and_labels() {
        assert_eq!(extract_tier_multiplier("ULTRA_20X"), Some(20));
        assert_eq!(extract_tier_multiplier("ultra-50x"), Some(50));
        assert_eq!(extract_tier_multiplier("MAX"), None);
        assert_eq!(format_plan_tier_label("ULTRA_20X"), "Ultra 20x");
        assert_eq!(format_plan_tier_label("ULTRA_50X"), "Ultra 50x");
        assert_eq!(format_plan_tier_label("TEAM_TIER"), "Team");
        assert_eq!(format_plan_tier_label("ENTERPRISE"), "Enterprise");
        assert_eq!(format_plan_tier_label("PRO"), "Pro");
        assert_eq!(format_plan_tier_label("FREE"), "Free");

        assert!(plan_tier_rank_score("ULTRA_50X") > plan_tier_rank_score("ULTRA_20X"));
        assert!(plan_tier_rank_score("ULTRA_20X") > plan_tier_rank_score("ULTRA_5X"));
        assert!(plan_tier_rank_score("TEAM") > plan_tier_rank_score("PRO"));
        assert!(plan_tier_rank_score("PRO") > plan_tier_rank_score("FREE"));
    }

    #[test]
    fn test_legacy_gateway_fields_ignored_losslessly() {
        let legacy_acc_json = format!(
            r#"{{
            "email": "user@example.com",
            "refresh_token": "1//legacy-refresh",
            "source": "oauth",
            "disabled": false,
            "tos_status": "ok",
            "{0}_gateway": {{
                "enabled": true,
                "priority": 1,
                "{0}": "socks5://127.0.0.1:7890",
                "avoid_desktop": true
            }},
            "added_at": 1700000000
        }}"#,
            "proxy"
        );
        let acc: AccountRecord = serde_json::from_str(&legacy_acc_json)
            .expect("legacy AccountRecord should deserialize");
        assert_eq!(acc.email, "user@example.com");
        assert_eq!(acc.refresh_token, "1//legacy-refresh");
        assert!(acc.is_schedulable());

        let mut val = serde_json::to_value(AppSettings::default())
            .expect("default AppSettings should serialize");
        if let Some(obj) = val.as_object_mut() {
            obj.insert(
                "gateway".to_string(),
                serde_json::json!({
                    "enabled": true,
                    "port": 3428,
                    "api_key": "sk-legacy",
                    "disabled_tiers": ["ULTRA_20X"]
                }),
            );
        }
        let settings: AppSettings = serde_json::from_value(val)
            .expect("legacy AppSettings with unknown gateway field should deserialize");
        assert!(!settings.failover.enabled);
        assert!(!settings.failover.auto_retry_on_exhausted);
        assert!(!settings.failover.realtime_session_sync);
        assert_eq!(settings.failover.threshold_pct, 8.0);
    }

    #[test]
    fn test_unsupported_location_is_restricted_and_unschedulable() {
        let mut acc: AccountRecord = serde_json::from_str(
            r#"{
                "email": "geo@example.com",
                "refresh_token": "1//rt",
                "tos_status": "unsupported_location"
            }"#,
        )
        .unwrap();
        assert!(acc.is_restricted_tos());
        assert!(!acc.is_schedulable());

        acc.tos_status = "ok".to_string();
        assert!(!acc.is_restricted_tos());
        assert!(acc.is_schedulable());
    }
}
