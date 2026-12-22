//! Client-side Family Group Sync, Smart Account Matching, 0-Token Quota Guard,
//! Native PreInvocation Hook Installer & OS-level Headless Crash Watchdog.
//!
//! Privacy & isolation guarantees:
//! - Stored exclusively in `~/.gravityhub/family.json` (0600) & `family_lock_state.json`,
//!   completely isolated from `vault.enc` (OAuth / 2FA) and personal cloud sync codes.
//! - Plaintext emails NEVER leave the client; only SHA-256 hashes + masked hints (`ab***@example.com`)
//!   and pure numeric hourly buckets (requests, tokens, cost_usd) are transmitted.

use crate::daemon::SharedState;
use crate::family_server;
use crate::models::{AccountFamilyBadge, AccountRecord};
use crate::paths;
use crate::usage_tracker::{self, FamilyHourlyBucketRow};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use chrono::{DateTime, Utc};
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::process::Command;
use std::sync::{Arc, RwLock};

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;
#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x08000000;

fn new_hidden_command(program: &str) -> Command {
    #[cfg(target_os = "windows")]
    {
        let mut cmd = Command::new(program);
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd
    }
    #[cfg(not(target_os = "windows"))]
    {
        Command::new(program)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FamilyGroupProfile {
    pub group_id: String,
    pub group_name: String,
    pub endpoint: String,
    #[serde(default)]
    pub mode: String, // "cloudflare" | "embedded" | "custom"
    pub role: String, // "manager" | "member"
    pub member_id: String,
    pub display_name: String,
    #[serde(default)]
    pub manager_name: String,
    #[serde(default)]
    pub manager_email_masked: String,
    pub member_token: String,
    pub bound_email: String, // kept strictly local for usage.db filtering
    pub bound_email_hash: String,
    pub bound_email_masked: String,
    #[serde(default)]
    pub joined_at: i64,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub last_sync_at: Option<i64>,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub align_status: String,
    #[serde(default)]
    pub align_label: String,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FamilyConfigFile {
    pub version: u32,
    pub device_id: String,
    pub device_name: String,
    #[serde(default)]
    pub local_server_enabled: bool,
    #[serde(default)]
    pub watchdog_enabled: bool,
    #[serde(default)]
    pub native_hook_enabled: bool,
    #[serde(default)]
    pub groups: Vec<FamilyGroupProfile>,
}

impl Default for FamilyConfigFile {
    fn default() -> Self {
        let host = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| format!("{}-pc", std::env::consts::OS));
        Self {
            version: 1,
            device_id: format!("dev_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
            device_name: host,
            local_server_enabled: false,
            watchdog_enabled: false,
            native_hook_enabled: false,
            groups: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AccountFamilyLock {
    pub group_id: String,
    pub group_name: String,
    pub email_hash: String,
    pub locked_pools: Vec<String>, // ["gemini"] | ["third_party"] | both
    pub reason: String,
    pub gemini_reset_at: Option<i64>,
    pub claude_reset_at: Option<i64>,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FamilyLockStateFile {
    pub updated_at: i64,
    pub locks: HashMap<String, AccountFamilyLock>, // keyed by email_hash
}

type BucketWatermark = (u64, u64, u64, u64, i64);

const MANUAL_SYNC_COOLDOWN_SECS: i64 = 60;
const ACTIVE_SYNC_INTERVAL_SECS: i64 = 1800; // 30m active sync floor
const IDLE_HEARTBEAT_INTERVAL_SECS: i64 = 7200; // 2h idle heartbeat floor
const LIMIT_BACKOFF_SECS: i64 = 1800;
const BUDGET_MAX_PER_1H: usize = 2;
const BUDGET_MAX_PER_12H: usize = 8;
const BUDGET_MAX_PER_24H: usize = 16;

#[derive(Debug, Clone, Default)]
struct GroupSyncGuard {
    last_payload_sig: String,
    last_sync_at: i64,
    backoff_until: i64,
    last_manual_sync_at: i64,
}

static LOCK_CACHE: Lazy<RwLock<FamilyLockStateFile>> =
    Lazy::new(|| RwLock::new(load_lock_state_from_disk()));
static BOARD_CACHE: Lazy<RwLock<HashMap<String, Value>>> =
    Lazy::new(|| RwLock::new(load_board_cache_from_disk()));
static BADGE_CACHE: Lazy<RwLock<HashMap<String, AccountFamilyBadge>>> =
    Lazy::new(|| RwLock::new(rebuild_badges_from_config(&load_family_config())));
static LAST_REPORTED_BUCKETS: Lazy<
    RwLock<HashMap<String, (i64, HashMap<(i64, String), BucketWatermark>)>>,
> = Lazy::new(|| RwLock::new(HashMap::new()));
static GROUP_SYNC_GUARDS: Lazy<RwLock<HashMap<String, GroupSyncGuard>>> =
    Lazy::new(|| RwLock::new(HashMap::new()));
static SYNC_BUDGET_CACHE: Lazy<RwLock<HashMap<String, Vec<i64>>>> =
    Lazy::new(|| RwLock::new(load_sync_budget_from_disk()));
static IN_FLIGHT_FAMILY_SYNCS: Lazy<RwLock<std::collections::HashSet<String>>> =
    Lazy::new(|| RwLock::new(std::collections::HashSet::new()));

struct FamilySyncFlightGuard(String);
impl Drop for FamilySyncFlightGuard {
    fn drop(&mut self) {
        if let Ok(mut set) = IN_FLIGHT_FAMILY_SYNCS.write() {
            set.remove(&self.0);
        }
    }
}

fn try_acquire_family_sync_flight(key: &str) -> Option<FamilySyncFlightGuard> {
    let mut set = IN_FLIGHT_FAMILY_SYNCS.write().ok()?;
    if set.insert(key.to_string()) {
        Some(FamilySyncFlightGuard(key.to_string()))
    } else {
        None
    }
}

fn bucket_watermark(b: &FamilyHourlyBucketRow) -> BucketWatermark {
    (
        b.requests,
        b.input_tokens,
        b.output_tokens,
        b.cache_read_tokens,
        (b.cost_usd.max(0.0) * 1_000_000.0).round() as i64,
    )
}

fn filter_incremental_buckets_against_cache(
    cache: &HashMap<String, (i64, HashMap<(i64, String), BucketWatermark>)>,
    group_id: &str,
    now: i64,
    incremental: bool,
    buckets: Vec<FamilyHourlyBucketRow>,
) -> (Vec<FamilyHourlyBucketRow>, bool) {
    if !incremental {
        return (buckets, true);
    }
    let Some((last_full_ts, map)) = cache.get(group_id) else {
        return (buckets, true);
    };
    if now - *last_full_ts >= 6 * 3600 {
        return (buckets, true);
    }
    let dirty = buckets
        .into_iter()
        .filter(|b| {
            let wm = bucket_watermark(b);
            match map.get(&(b.hour_ts, b.model.clone())) {
                None => true,
                Some(prev) => {
                    wm.0 > prev.0
                        || wm.1 > prev.1
                        || wm.2 > prev.2
                        || wm.3 > prev.3
                        || wm.4 > prev.4
                }
            }
        })
        .collect();
    (dirty, false)
}

fn record_reported_buckets_in_cache(
    cache: &mut HashMap<String, (i64, HashMap<(i64, String), BucketWatermark>)>,
    group_id: &str,
    now: i64,
    is_full: bool,
    sent_rows: &[(i64, String, BucketWatermark)],
) {
    let entry = cache
        .entry(group_id.to_string())
        .or_insert_with(|| (now, HashMap::new()));
    if is_full {
        entry.0 = now;
        entry.1.clear();
    }
    for (hts, model, wm) in sent_rows {
        entry.1.insert((*hts, model.clone()), *wm);
    }
}

pub fn hash_email_sha256(email: &str) -> String {
    let norm = email.trim().to_lowercase();
    if norm.is_empty() {
        return String::new();
    }
    family_server::sha256_hex(&norm)
}

pub fn mask_email(email: &str) -> String {
    let norm = email.trim().to_lowercase();
    let Some((local, domain)) = norm.split_once('@') else {
        return String::new();
    };
    let chars: Vec<char> = local.chars().collect();
    if chars.len() <= 1 {
        format!("***@{domain}")
    } else if chars.len() == 2 {
        format!("{}***@{domain}", chars[0])
    } else {
        format!("{}{}***@{domain}", chars[0], chars[1])
    }
}

fn write_private_json<T: Serialize>(path: &std::path::Path, val: &T) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let body = serde_json::to_string_pretty(val).map_err(|e| format!("序列化失败: {e}"))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, &body).map_err(|e| format!("写入临时文件失败: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, path).map_err(|e| format!("原子落盘失败: {e}"))?;
    Ok(())
}

pub fn load_family_config() -> FamilyConfigFile {
    let path = paths::family_config_file();
    if let Ok(raw) = std::fs::read_to_string(&path) {
        if let Ok(mut cfg) = serde_json::from_str::<FamilyConfigFile>(&raw) {
            if cfg.device_id.trim().is_empty() {
                cfg.device_id = format!("dev_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
            }
            return cfg;
        }
    }
    FamilyConfigFile::default()
}

pub fn save_family_config(cfg: &FamilyConfigFile) -> Result<(), String> {
    write_private_json(&paths::family_config_file(), cfg)?;
    let badges = rebuild_badges_from_config(cfg);
    if let Ok(mut w) = BADGE_CACHE.write() {
        *w = badges;
    }
    Ok(())
}

pub fn is_local_family_server_enabled() -> bool {
    load_family_config().local_server_enabled
}

fn load_lock_state_from_disk() -> FamilyLockStateFile {
    let path = paths::family_lock_state_file();
    if let Ok(raw) = std::fs::read_to_string(&path) {
        if let Ok(st) = serde_json::from_str::<FamilyLockStateFile>(&raw) {
            return st;
        }
    }
    FamilyLockStateFile::default()
}

fn save_lock_state(state: &FamilyLockStateFile) {
    let _ = write_private_json(&paths::family_lock_state_file(), state);
    if let Ok(mut w) = LOCK_CACHE.write() {
        *w = state.clone();
    }
}

fn load_board_cache_from_path(path: &std::path::Path) -> HashMap<String, Value> {
    if let Ok(raw) = std::fs::read_to_string(path) {
        if let Ok(map) = serde_json::from_str::<HashMap<String, Value>>(&raw) {
            return map;
        }
    }
    HashMap::new()
}

fn load_board_cache_from_disk() -> HashMap<String, Value> {
    load_board_cache_from_path(&paths::family_board_cache_file())
}

fn save_board_cache_to_disk(map: &HashMap<String, Value>) {
    let _ = write_private_json(&paths::family_board_cache_file(), map);
}

fn load_sync_budget_from_path(path: &std::path::Path) -> HashMap<String, Vec<i64>> {
    if let Ok(raw) = std::fs::read_to_string(path) {
        if let Ok(map) = serde_json::from_str::<HashMap<String, Vec<i64>>>(&raw) {
            return map;
        }
    }
    HashMap::new()
}

fn load_sync_budget_from_disk() -> HashMap<String, Vec<i64>> {
    load_sync_budget_from_path(&paths::family_sync_budget_file())
}

fn save_sync_budget_to_disk(map: &HashMap<String, Vec<i64>>) {
    let _ = write_private_json(&paths::family_sync_budget_file(), map);
}

fn check_sync_budget_window(history: &[i64], now: i64) -> bool {
    let mut c1h = 0usize;
    let mut c12h = 0usize;
    let mut c24h = 0usize;
    for &ts in history {
        let age = now.saturating_sub(ts);
        if ts <= now + 60 && age < 86_400 {
            c24h += 1;
            if age < 43_200 {
                c12h += 1;
            }
            if age < 3_600 {
                c1h += 1;
            }
        }
    }
    c1h < BUDGET_MAX_PER_1H && c12h < BUDGET_MAX_PER_12H && c24h < BUDGET_MAX_PER_24H
}

fn record_sync_budget_timestamp(
    map: &mut HashMap<String, Vec<i64>>,
    group_id: &str,
    now: i64,
) {
    let list = map.entry(group_id.to_string()).or_default();
    list.retain(|&ts| ts <= now + 60 && now.saturating_sub(ts) < 86_400);
    list.push(now);
}

fn compute_report_payload_sig(payload: &Value) -> String {
    let active_state = payload
        .get("active_state")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let witnesses = payload.get("witnesses").cloned().unwrap_or(Value::Null);
    let buckets = payload.get("buckets").cloned().unwrap_or(Value::Null);
    let raw = format!("{active_state}|{}|{}", witnesses, buckets);
    family_server::sha256_hex(&raw)
}

fn is_rate_limit_error(err: &str) -> bool {
    let low = err.to_ascii_lowercase();
    low.contains("429")
        || low.contains("d1_daily_limit")
        || low.contains("7500")
        || low.contains("too many requests")
        || low.contains("limit") && low.contains("utc")
}

fn compute_limit_backoff_until(now: i64) -> i64 {
    let next_utc_midnight = ((now / 86400) + 1) * 86400 + 60;
    next_utc_midnight
        .max(now + LIMIT_BACKOFF_SECS)
        .min(now + 12 * 3600)
}

fn decide_background_sync(
    now: i64,
    guard: Option<&GroupSyncGuard>,
    budget_history: Option<&[i64]>,
    payload_sig: &str,
    has_dirty_buckets: bool,
) -> bool {
    if let Some(hist) = budget_history {
        if !check_sync_budget_window(hist, now) {
            return false;
        }
    }
    let Some(g) = guard else {
        return true;
    };
    if now < g.backoff_until {
        return false;
    }
    if g.last_sync_at > 0 {
        let elapsed = now - g.last_sync_at;
        if elapsed < ACTIVE_SYNC_INTERVAL_SECS {
            return false;
        }
        if !has_dirty_buckets
            && g.last_payload_sig == payload_sig
            && elapsed < IDLE_HEARTBEAT_INTERVAL_SECS
        {
            return false;
        }
    }
    true
}

fn rebuild_badges_from_config(cfg: &FamilyConfigFile) -> HashMap<String, AccountFamilyBadge> {
    let lock_snap = LOCK_CACHE.read().ok().map(|g| g.clone()).unwrap_or_default();
    let mut map = HashMap::new();
    for g in &cfg.groups {
        if !g.enabled || g.bound_email.trim().is_empty() {
            continue;
        }
        let key = g.bound_email.trim().to_lowercase();
        let lk = lock_snap.locks.get(&g.bound_email_hash);
        let align_status = if !g.align_status.is_empty() {
            g.align_status.clone()
        } else if g.role == "manager" {
            "manager".to_string()
        } else {
            "pending".to_string()
        };
        let align_label = if !g.align_label.is_empty() {
            g.align_label.clone()
        } else if g.role == "manager" {
            "管理员主池基准".to_string()
        } else {
            "待同步共享池校验".to_string()
        };
        map.insert(
            key,
            AccountFamilyBadge {
                group_id: g.group_id.clone(),
                group_name: g.group_name.clone(),
                manager_name: g.manager_name.clone(),
                manager_email_masked: g.manager_email_masked.clone(),
                role: g.role.clone(),
                align_status,
                align_label,
                locked_pools: lk.map(|x| x.locked_pools.clone()).unwrap_or_default(),
                lock_reason: lk.map(|x| x.reason.clone()).unwrap_or_default(),
            },
        );
    }
    map
}

pub fn get_account_family_badges() -> HashMap<String, AccountFamilyBadge> {
    BADGE_CACHE
        .read()
        .ok()
        .map(|g| g.clone())
        .unwrap_or_default()
}

/// Fast O(1) 0-Token quota guard check called by the quota guard module before forwarding requests.
/// Returns `Some(reason)` if the bound family account is currently locked for the requested model's pool.
/// Personal (non-family) accounts and unlocked pools always return `None`.
pub fn check_account_family_lock(email: &str, model: &str) -> Option<String> {
    let eh = hash_email_sha256(email);
    if eh.is_empty() {
        return None;
    }
    let pool = usage_tracker::classify_model_quota_pool(model);
    let cache = LOCK_CACHE.read().ok()?;
    let lock = cache.locks.get(&eh)?;
    let now = Utc::now().timestamp();
    // Auto-release if the pool's recorded reset timestamp has already elapsed
    if pool == "gemini" {
        if let Some(rst) = lock.gemini_reset_at {
            if rst > 0 && now >= rst {
                return None;
            }
        }
    } else if let Some(rst) = lock.claude_reset_at {
        if rst > 0 && now >= rst {
            return None;
        }
    }
    if lock.locked_pools.iter().any(|p| p == pool) {
        let msg = if lock.reason.is_empty() {
            format!(
                "家庭组「{}」当前已暂停该账号的 {} 配额池",
                lock.group_name,
                if pool == "third_party" { "Claude/3P" } else { "Gemini" }
            )
        } else {
            format!("家庭组「{}」0-Token 保护拦截：{}", lock.group_name, lock.reason)
        };
        return Some(msg);
    }
    None
}

/* ==================== Invite Code Decoding & 3-Tier Smart Account Matching ==================== */

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecodedInvitePreview {
    pub endpoint: String,
    pub group_id: String,
    pub group_name: String,
    pub manager_name: String,
    pub manager_email_masked: String,
    pub plan_tier: String,
    pub suggested_display_name: String,
    pub invite_token: String,
    pub expected_email_hash: String,
    pub pending_join: bool,
    pub manager_gemini_7d_reset_at: Option<i64>,
    pub candidates: Vec<AccountMatchCandidate>,
    pub recommended_email: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountMatchCandidate {
    pub email: String,
    pub email_masked: String,
    pub plan_tier: String,
    pub score: u32,
    pub match_reason: String,
    pub reset_diff_secs: Option<i64>,
}

fn parse_rfc3339_ts(raw: Option<&str>) -> Option<i64> {
    DateTime::parse_from_rfc3339(raw?.trim())
        .ok()
        .map(|d| d.timestamp())
}

pub fn profile_cache_key(group_id: &str, member_id: &str) -> String {
    let gid = group_id.trim();
    let mid = member_id.trim();
    if mid.is_empty() {
        gid.to_string()
    } else {
        format!("{gid}:{mid}")
    }
}

pub fn find_profile_index(
    groups: &[FamilyGroupProfile],
    group_id: &str,
    member_id: Option<&str>,
) -> Option<usize> {
    let gid = group_id.trim();
    if let Some(mid) = member_id.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(idx) = groups
            .iter()
            .position(|g| g.group_id == gid && g.member_id == mid)
        {
            return Some(idx);
        }
    }
    groups
        .iter()
        .position(|g| g.group_id == gid && g.role == "manager")
        .or_else(|| groups.iter().position(|g| g.group_id == gid))
}

fn find_manager_profile<'a>(
    groups: &'a [FamilyGroupProfile],
    group_id: &str,
) -> Option<&'a FamilyGroupProfile> {
    let gid = group_id.trim();
    groups
        .iter()
        .find(|g| g.group_id == gid && g.role == "manager")
        .or_else(|| groups.iter().find(|g| g.group_id == gid))
}

pub fn decode_and_match_invite(
    invite_code: &str,
    accounts: &[AccountRecord],
) -> Result<DecodedInvitePreview, String> {
    let cfg = load_family_config();
    let gid_hint: Option<String> = invite_code
        .trim()
        .strip_prefix("GHFAM1.")
        .and_then(|b64| URL_SAFE_NO_PAD.decode(b64).ok())
        .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
        .and_then(|v| v.get("g").and_then(|x| x.as_str()).map(|s| s.to_string()));
    let existing: std::collections::HashSet<String> = gid_hint
        .map(|gid| {
            cfg.groups
                .iter()
                .filter(|g| g.group_id == gid)
                .map(|g| g.bound_email.trim().to_lowercase())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    decode_and_match_invite_with_existing(invite_code, accounts, &existing)
}

pub fn decode_and_match_invite_with_existing(
    invite_code: &str,
    accounts: &[AccountRecord],
    existing_bound_emails_in_group: &std::collections::HashSet<String>,
) -> Result<DecodedInvitePreview, String> {
    let trimmed = invite_code.trim();
    let b64 = trimmed
        .strip_prefix("GHFAM1.")
        .ok_or_else(|| "邀请码格式无效（需以 GHFAM1. 开头）".to_string())?;
    let raw = URL_SAFE_NO_PAD
        .decode(b64)
        .map_err(|e| format!("邀请码 Base64 解码失败: {e}"))?;
    let val: Value =
        serde_json::from_slice(&raw).map_err(|e| format!("邀请码 JSON 无效: {e}"))?;

    let endpoint = val
        .get("e")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
        .ok_or_else(|| "邀请码缺少有效的服务端地址".to_string())?;
    let group_id = val
        .get("g")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let invite_token = val
        .get("t")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if group_id.is_empty() || invite_token.is_empty() {
        return Err("邀请码缺少家庭组 ID 或令牌".to_string());
    }

    let group_name = val
        .get("gn")
        .and_then(|v| v.as_str())
        .unwrap_or("家庭组")
        .to_string();
    let manager_name = val
        .get("mn")
        .and_then(|v| v.as_str())
        .unwrap_or("管理员")
        .to_string();
    let manager_email_masked = val
        .get("me")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let plan_tier = val
        .get("pt")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let suggested_display_name = val
        .get("dn")
        .and_then(|v| v.as_str())
        .unwrap_or("成员")
        .to_string();
    let expected_email_hash = val
        .get("eh")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let pending_join = val.get("pj").and_then(|v| v.as_i64()).unwrap_or(0) == 1;
    let mgr_g7_reset = val
        .get("ph")
        .and_then(|p| p.get("gemini-7d"))
        .and_then(|b| b.get("reset_at"))
        .and_then(|v| v.as_i64())
        .filter(|&x| x > 0);

    let active_accs: Vec<&AccountRecord> = accounts.iter().filter(|a| !a.disabled).collect();
    let mut candidates: Vec<AccountMatchCandidate> = Vec::new();
    for acc in &active_accs {
        let eh = hash_email_sha256(&acc.email);
        let acc_tier = acc
            .quota
            .as_ref()
            .map(|q| q.plan_tier.clone())
            .unwrap_or_default();
        let acc_g7_reset = acc
            .quota
            .as_ref()
            .and_then(|q| parse_rfc3339_ts(q.seven_day.reset_time.as_deref()));
        let diff = match (mgr_g7_reset, acc_g7_reset) {
            (Some(m), Some(a)) => Some((m - a).abs()),
            _ => None,
        };

        let is_already_bound =
            existing_bound_emails_in_group.contains(&acc.email.trim().to_lowercase());
        let (score, reason) = if !expected_email_hash.is_empty() && eh == expected_email_hash {
            (100, "精确命中管理员预填邮箱指纹".to_string())
        } else if is_already_bound {
            (
                1,
                "该账号已绑定在本家庭组，如需同组多身份请选择其他成员账号".to_string(),
            )
        } else if let Some(d) = diff.filter(|&d| d <= 600) {
            let tier_match = !plan_tier.is_empty()
                && acc_tier
                    .to_ascii_lowercase()
                    .contains(if plan_tier.to_ascii_lowercase().contains("ultra") {
                        "ultra"
                    } else {
                        "pro"
                    });
            if tier_match {
                (
                    92,
                    format!("自动命中共享池（套餐匹配且重置时间误差 {}s）", d),
                )
            } else {
                (85, format!("重置时间与管理员主池对齐（误差 {}s）", d))
            }
        } else if active_accs.len() == 1 {
            (75, "本机唯一可用账号".to_string())
        } else if !plan_tier.is_empty()
            && acc_tier
                .to_ascii_lowercase()
                .contains(if plan_tier.to_ascii_lowercase().contains("ultra") {
                    "ultra"
                } else {
                    "pro"
                })
        {
            (60, format!("同为 {acc_tier} 套餐，请核对后选择"))
        } else {
            (20, "本地账号".to_string())
        };

        candidates.push(AccountMatchCandidate {
            email: acc.email.clone(),
            email_masked: mask_email(&acc.email),
            plan_tier: acc_tier,
            score,
            match_reason: reason,
            reset_diff_secs: diff,
        });
    }
    candidates.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.email.cmp(&b.email)));
    let recommended_email = candidates
        .first()
        .filter(|c| c.score >= 75)
        .map(|c| c.email.clone());

    Ok(DecodedInvitePreview {
        endpoint,
        group_id,
        group_name,
        manager_name,
        manager_email_masked,
        plan_tier,
        suggested_display_name,
        invite_token,
        expected_email_hash,
        pending_join,
        manager_gemini_7d_reset_at: mgr_g7_reset,
        candidates,
        recommended_email,
    })
}

/* ==================== Payload Construction & Transparent Audit Preview ==================== */

fn extract_witnesses_for_account(acc: &AccountRecord) -> Vec<Value> {
    let Some(q) = acc.quota.as_ref() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let pt = q.plan_tier.clone();
    if q.five_hour.is_verified() {
        out.push(json!({
            "pool_key": "gemini-5h",
            "remaining_pct": q.five_hour.remaining_pct,
            "reset_at": parse_rfc3339_ts(q.five_hour.reset_time.as_deref()).unwrap_or(0),
            "plan_tier": pt,
        }));
    }
    if q.seven_day.is_verified() {
        out.push(json!({
            "pool_key": "gemini-7d",
            "remaining_pct": q.seven_day.remaining_pct,
            "reset_at": parse_rfc3339_ts(q.seven_day.reset_time.as_deref()).unwrap_or(0),
            "plan_tier": pt,
        }));
    }
    if q.claude.is_verified() {
        out.push(json!({
            "pool_key": "3p-7d",
            "remaining_pct": q.claude.remaining_pct,
            "reset_at": parse_rfc3339_ts(q.claude.reset_time.as_deref()).unwrap_or(0),
            "plan_tier": pt,
        }));
    }
    for p in &q.pools {
        if !p.is_verified() {
            continue;
        }
        if p.is_3p_pool() && p.window_label.eq_ignore_ascii_case("5h") {
            out.push(json!({
                "pool_key": "3p-5h",
                "remaining_pct": p.remaining_pct,
                "reset_at": parse_rfc3339_ts(p.reset_time.as_deref()).unwrap_or(0),
                "plan_tier": pt,
            }));
            break;
        }
    }
    out
}

pub async fn build_report_payload(
    state: &Arc<SharedState>,
    cfg: &FamilyConfigFile,
    profile: &FamilyGroupProfile,
) -> Result<Value, String> {
    let (payload, _, _) = build_report_payload_inner(state, cfg, profile, false).await?;
    Ok(payload)
}

async fn build_report_payload_inner(
    state: &Arc<SharedState>,
    cfg: &FamilyConfigFile,
    profile: &FamilyGroupProfile,
    incremental: bool,
) -> Result<(Value, bool, Vec<(i64, String, BucketWatermark)>), String> {
    let now = Utc::now().timestamp();
    // Respect joined_at time wall (never leak pre-join personal history) & cap scan window at 14 days
    let since_ts = if profile.joined_at > 0 {
        profile.joined_at.max(now - 14 * 86400)
    } else {
        now - 7 * 86400
    };
    // Force an incremental local DB scan right before aggregating hourly buckets so reporting is exact even when dormant.
    crate::daemon::collect_usage_incremental_now(state, 10).await;
    let bound_email = profile.bound_email.clone();
    let all_buckets: Vec<FamilyHourlyBucketRow> = tokio::task::spawn_blocking(move || {
        usage_tracker::query_account_hourly_buckets_since(&bound_email, since_ts)
    })
    .await
    .map_err(|e| format!("聚合小时桶失败: {e}"))??;

    let cache_key = profile_cache_key(&profile.group_id, &profile.member_id);
    let (buckets, is_full) = {
        let guard = LAST_REPORTED_BUCKETS
            .read()
            .map_err(|_| "读取家庭组增量缓存失败".to_string())?;
        filter_incremental_buckets_against_cache(&guard, &cache_key, now, incremental, all_buckets)
    };
    let sent_marks: Vec<(i64, String, BucketWatermark)> = buckets
        .iter()
        .map(|b| (b.hour_ts, b.model.clone(), bucket_watermark(b)))
        .collect();

    let (acc_opt, running_emails) = {
        let v = state.vault.lock().await;
        let insts = state.cached_instances.lock().await;
        let acc = v
            .accounts
            .iter()
            .find(|a| a.email.eq_ignore_ascii_case(&profile.bound_email))
            .cloned();
        let active: Vec<String> = insts
            .iter()
            .filter(|i| i.running)
            .filter_map(|i| i.email.as_deref().map(|s| s.trim().to_lowercase()))
            .collect();
        (acc, active)
    };

    let bound_norm = profile.bound_email.trim().to_lowercase();
    let sibling_emails_in_group: Vec<String> = cfg
        .groups
        .iter()
        .filter(|g| g.enabled && g.group_id == profile.group_id)
        .map(|g| g.bound_email.trim().to_lowercase())
        .filter(|e| !e.is_empty())
        .collect();
    let active_state = if running_emails.is_empty()
        || running_emails
            .iter()
            .any(|e| e == &bound_norm || sibling_emails_in_group.iter().any(|s| s == e))
    {
        "verified"
    } else {
        "other_account"
    };
    let witnesses = acc_opt
        .as_ref()
        .map(extract_witnesses_for_account)
        .unwrap_or_default();

    Ok((
        json!({
            "device_id": cfg.device_id,
            "device_name": cfg.device_name,
            "platform": format!("{}/{}", std::env::consts::OS, std::env::consts::ARCH),
            "app_version": env!("CARGO_PKG_VERSION"),
            "active_state": active_state,
            "email_hash": profile.bound_email_hash,
            "email_masked": profile.bound_email_masked,
            "buckets": buckets,
            "witnesses": witnesses,
        }),
        is_full,
        sent_marks,
    ))
}

/* ==================== HTTP Operations Against Cloudflare or Embedded Server ==================== */

async fn post_family_json(
    endpoint: &str,
    path: &str,
    bearer: Option<&str>,
    deploy_secret: Option<&str>,
    body: &Value,
) -> Result<Value, String> {
    let url = format!("{}{}", endpoint.trim_end_matches('/'), path);
    let client = crate::google_api::build_http_client();
    let mut req = client.post(&url).json(body);
    if let Some(tok) = bearer {
        req = req.bearer_auth(tok);
    }
    if let Some(sec) = deploy_secret.filter(|s| !s.trim().is_empty()) {
        req = req.header("X-Deploy-Secret", sec.trim());
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("连接家庭组服务失败 ({url}): {e}"))?;
    let status = resp.status();
    let val: Value = resp
        .json()
        .await
        .unwrap_or_else(|_| json!({ "ok": false, "error": format!("HTTP {status}") }));
    if !status.is_success() || val.get("ok").and_then(|v| v.as_bool()) == Some(false) {
        let msg = val
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("服务端返回错误");
        return Err(format!("{msg} (HTTP {})", status.as_u16()));
    }
    Ok(val)
}

async fn patch_family_json(
    endpoint: &str,
    path: &str,
    bearer: &str,
    body: &Value,
) -> Result<Value, String> {
    let url = format!("{}{}", endpoint.trim_end_matches('/'), path);
    let client = crate::google_api::build_http_client();
    let resp = client
        .patch(&url)
        .bearer_auth(bearer)
        .json(body)
        .send()
        .await
        .map_err(|e| format!("连接家庭组服务失败 ({url}): {e}"))?;
    let status = resp.status();
    let val: Value = resp
        .json()
        .await
        .unwrap_or_else(|_| json!({ "ok": false, "error": format!("HTTP {status}") }));
    if !status.is_success() || val.get("ok").and_then(|v| v.as_bool()) == Some(false) {
        let msg = val
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("服务端返回错误");
        return Err(format!("{msg} (HTTP {})", status.as_u16()));
    }
    Ok(val)
}

async fn get_family_json(endpoint: &str, path: &str, bearer: &str) -> Result<Value, String> {
    let url = format!("{}{}", endpoint.trim_end_matches('/'), path);
    let client = crate::google_api::build_http_client();
    let resp = client
        .get(&url)
        .bearer_auth(bearer)
        .send()
        .await
        .map_err(|e| format!("拉取家庭组看板失败 ({url}): {e}"))?;
    let status = resp.status();
    let val: Value = resp
        .json()
        .await
        .unwrap_or_else(|_| json!({ "ok": false, "error": format!("HTTP {status}") }));
    if !status.is_success() || val.get("ok").and_then(|v| v.as_bool()) == Some(false) {
        let msg = val
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("服务端返回错误");
        return Err(format!("{msg} (HTTP {})", status.as_u16()));
    }
    Ok(val)
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateFamilyGroupInput {
    pub mode: String, // "cloudflare" | "embedded" | "custom"
    pub endpoint: String,
    pub deploy_secret: Option<String>,
    pub group_name: String,
    pub manager_name: String,
    pub manager_email: String,
    pub policy_mode: Option<String>,
    pub webhook_url: Option<String>,
}

pub async fn create_family_group(
    state: &Arc<SharedState>,
    input: CreateFamilyGroupInput,
) -> Result<FamilyGroupProfile, String> {
    let mut cfg = load_family_config();
    let port = state.settings.lock().await.bridge_port;
    let endpoint = if input.mode == "embedded" {
        cfg.local_server_enabled = true;
        save_family_config(&cfg)?;
        if input.endpoint.trim().is_empty() {
            format!("http://127.0.0.1:{port}")
        } else {
            input.endpoint.trim().trim_end_matches('/').to_string()
        }
    } else {
        let ep = input.endpoint.trim().trim_end_matches('/').to_string();
        if !ep.starts_with("http://") && !ep.starts_with("https://") {
            return Err("请输入有效的服务端地址（以 https:// 或 http:// 开头）".to_string());
        }
        ep
    };

    let bound_email = input.manager_email.trim().to_lowercase();
    if !bound_email.contains('@') {
        return Err("请选择有效的管理员 Google 账号邮箱".to_string());
    }
    let email_hash = hash_email_sha256(&bound_email);
    let email_masked = mask_email(&bound_email);
    let plan_tier = {
        let v = state.vault.lock().await;
        v.accounts
            .iter()
            .find(|a| a.email.eq_ignore_ascii_case(&bound_email))
            .and_then(|a| a.quota.as_ref().map(|q| q.plan_tier.clone()))
            .unwrap_or_default()
    };

    let body = json!({
        "name": input.group_name.trim(),
        "manager_name": input.manager_name.trim(),
        "email_hash": email_hash,
        "email_masked": email_masked,
        "plan_tier": plan_tier,
        "device_id": cfg.device_id,
        "device_name": cfg.device_name,
        "platform": format!("{}/{}", std::env::consts::OS, std::env::consts::ARCH),
        "app_version": env!("CARGO_PKG_VERSION"),
        "rules": {
            "policy_mode": input.policy_mode.as_deref().unwrap_or("warn_only"),
            "webhook_url": input.webhook_url.as_deref().unwrap_or(""),
        }
    });

    let res = post_family_json(
        &endpoint,
        "/v1/family/groups",
        None,
        input.deploy_secret.as_deref(),
        &body,
    )
    .await?;

    let group_id = res["group_id"]
        .as_str()
        .ok_or_else(|| "服务端未返回 group_id".to_string())?
        .to_string();
    let member_id = res["member_id"]
        .as_str()
        .ok_or_else(|| "服务端未返回 member_id".to_string())?
        .to_string();
    let member_token = res["member_token"]
        .as_str()
        .ok_or_else(|| "服务端未返回 member_token".to_string())?
        .to_string();

    let profile = FamilyGroupProfile {
        group_id: group_id.clone(),
        group_name: input.group_name.trim().to_string(),
        endpoint,
        mode: input.mode,
        role: "manager".to_string(),
        member_id,
        display_name: input.manager_name.trim().to_string(),
        manager_name: input.manager_name.trim().to_string(),
        manager_email_masked: email_masked.clone(),
        member_token,
        bound_email,
        bound_email_hash: email_hash,
        bound_email_masked: email_masked,
        joined_at: Utc::now().timestamp(),
        enabled: true,
        last_sync_at: None,
        last_error: None,
        align_status: "manager".to_string(),
        align_label: "管理员主池基准".to_string(),
    };

    let mid = profile.member_id.clone();
    cfg.groups
        .retain(|g| !(g.group_id == group_id && g.member_id == mid));
    cfg.groups.push(profile.clone());
    save_family_config(&cfg)?;

    let _ = sync_group_now_for_profile(state, &group_id, Some(&mid)).await;
    Ok(profile)
}

#[derive(Debug, Clone, Deserialize)]
pub struct JoinFamilyGroupInput {
    pub invite_code: String,
    pub bound_email: String,
    pub display_name: Option<String>,
}

pub async fn join_family_group(
    state: &Arc<SharedState>,
    input: JoinFamilyGroupInput,
) -> Result<FamilyGroupProfile, String> {
    let accounts = state.vault.lock().await.accounts.clone();
    let preview = decode_and_match_invite(&input.invite_code, &accounts)?;
    let bound_email = input.bound_email.trim().to_lowercase();
    if !bound_email.contains('@') {
        return Err("请选择要绑定到该家庭组的本地 Google 账号".to_string());
    }
    let email_hash = hash_email_sha256(&bound_email);
    let email_masked = mask_email(&bound_email);
    if !preview.expected_email_hash.is_empty() && preview.expected_email_hash != email_hash {
        return Err("所选账号与管理员预填的家庭组邮箱不匹配，请切换正确账号".to_string());
    }

    let mut cfg = load_family_config();
    // Block consuming a one-time invite if the selected account is already bound as manager of this group.
    if cfg.groups.iter().any(|g| {
        g.group_id == preview.group_id
            && g.bound_email.eq_ignore_ascii_case(&bound_email)
            && g.role == "manager"
    }) {
        return Err(
            "当前账号已作为该家庭组管理员绑定在本机，无需重复用邀请码加入（如需添加同组其他成员账号，请在下方选择对应的成员 Google 账号）"
                .to_string(),
        );
    }
    let display_name = input
        .display_name
        .as_deref()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(&preview.suggested_display_name)
        .to_string();

    let body = json!({
        "invite_token": preview.invite_token,
        "display_name": display_name,
        "email_hash": email_hash,
        "email_masked": email_masked,
        "device_id": cfg.device_id,
        "device_name": cfg.device_name,
        "platform": format!("{}/{}", std::env::consts::OS, std::env::consts::ARCH),
        "app_version": env!("CARGO_PKG_VERSION"),
    });

    let res = post_family_json(&preview.endpoint, "/v1/family/join", None, None, &body).await?;
    let member_id = res["member_id"]
        .as_str()
        .ok_or_else(|| "服务端未返回 member_id".to_string())?
        .to_string();
    let member_token = res["member_token"]
        .as_str()
        .ok_or_else(|| "服务端未返回 member_token".to_string())?
        .to_string();
    let joined_at = res["joined_at"].as_i64().unwrap_or_else(|| Utc::now().timestamp());

    let profile = FamilyGroupProfile {
        group_id: preview.group_id.clone(),
        group_name: res["group_name"]
            .as_str()
            .unwrap_or(&preview.group_name)
            .to_string(),
        endpoint: preview.endpoint,
        mode: "member".to_string(),
        role: res["role"].as_str().unwrap_or("member").to_string(),
        member_id,
        display_name: res["display_name"]
            .as_str()
            .unwrap_or(&display_name)
            .to_string(),
        manager_name: res["manager_name"]
            .as_str()
            .unwrap_or(&preview.manager_name)
            .to_string(),
        manager_email_masked: res["manager_email_masked"]
            .as_str()
            .unwrap_or(&preview.manager_email_masked)
            .to_string(),
        member_token,
        bound_email,
        bound_email_hash: email_hash,
        bound_email_masked: email_masked,
        joined_at,
        enabled: true,
        last_sync_at: None,
        last_error: None,
        align_status: "pending".to_string(),
        align_label: "待同步共享池校验".to_string(),
    };

    let mid = profile.member_id.clone();
    cfg.groups.retain(|g| {
        !(g.group_id == preview.group_id
            && (g.member_id == mid
                || (g.role != "manager"
                    && g.bound_email.eq_ignore_ascii_case(&profile.bound_email))))
    });
    cfg.groups.push(profile.clone());
    save_family_config(&cfg)?;

    let _ = sync_group_now_for_profile(state, &preview.group_id, Some(&mid)).await;
    Ok(profile)
}

pub async fn sync_group_now(state: &Arc<SharedState>, group_id: &str) -> Result<Value, String> {
    sync_group_now_for_profile(state, group_id, None).await
}

pub async fn sync_group_now_for_profile(
    state: &Arc<SharedState>,
    group_id: &str,
    member_id: Option<&str>,
) -> Result<Value, String> {
    let cfg = load_family_config();
    let target_idx = find_profile_index(&cfg.groups, group_id, member_id)
        .ok_or_else(|| "未找到该家庭组配置".to_string())?;
    let target_mid = cfg.groups[target_idx].member_id.clone();

    // Also best-effort sync sibling local identities in the same group (each protected by 30s cooldown)
    // so a single manual sync reflects all co-hosted member usage immediately.
    let sibling_mids: Vec<String> = cfg
        .groups
        .iter()
        .filter(|g| g.enabled && g.group_id == group_id && g.member_id != target_mid)
        .map(|g| g.member_id.clone())
        .collect();
    for smid in sibling_mids {
        let _ = sync_group_internal(state, group_id, Some(&smid), true).await;
    }
    sync_group_internal(state, group_id, Some(&target_mid), true).await
}

fn update_profile_on_disk<F>(group_id: &str, member_id: &str, mut f: F)
where
    F: FnMut(&mut FamilyGroupProfile),
{
    let mut latest = load_family_config();
    if let Some(p) = latest
        .groups
        .iter_mut()
        .find(|g| g.group_id == group_id && g.member_id == member_id)
    {
        f(p);
        let _ = save_family_config(&latest);
    }
}

async fn sync_group_internal(
    state: &Arc<SharedState>,
    group_id: &str,
    member_id: Option<&str>,
    manual: bool,
) -> Result<Value, String> {
    let cfg = load_family_config();
    let idx = find_profile_index(&cfg.groups, group_id, member_id)
        .ok_or_else(|| "未找到该家庭组配置".to_string())?;
    let profile = cfg.groups[idx].clone();
    let cache_key = profile_cache_key(&profile.group_id, &profile.member_id);
    let now_pre = Utc::now().timestamp();

    let Some(_flight_guard) = try_acquire_family_sync_flight(&cache_key) else {
        if let Some(cached) = get_cached_board_for_profile(&profile.group_id, Some(&profile.member_id)) {
            return Ok(cached);
        }
        return Err("当前家庭组同步正在进行中，请稍候".to_string());
    };

    if manual {
        let guard_opt = GROUP_SYNC_GUARDS
            .read()
            .ok()
            .and_then(|m| m.get(&cache_key).cloned());
        if let Some(ref g) = guard_opt {
            if now_pre < g.backoff_until {
                if let Some(cached) = get_cached_board_for_profile(&profile.group_id, Some(&profile.member_id)) {
                    return Ok(cached);
                }
                let remain = g.backoff_until.saturating_sub(now_pre);
                return Err(format!("家庭组处于限流退避窗口（剩余约 {remain} 秒），请稍后再试"));
            }
            if g.last_manual_sync_at > 0 && now_pre - g.last_manual_sync_at < MANUAL_SYNC_COOLDOWN_SECS {
                let remain = MANUAL_SYNC_COOLDOWN_SECS - (now_pre - g.last_manual_sync_at);
                return Err(format!("手动同步冷却中（请 {remain} 秒后再试，避免高频消耗配额）"));
            }
        }
        // Stamp cooldown BEFORE the network call so both failures and empty-cache clicks are hard-throttled.
        if let Ok(mut gm) = GROUP_SYNC_GUARDS.write() {
            gm.entry(cache_key.clone()).or_default().last_manual_sync_at = now_pre;
        }
    }

    let (payload, is_full, sent_marks) =
        build_report_payload_inner(state, &cfg, &profile, true).await?;
    let payload_sig = compute_report_payload_sig(&payload);
    let has_dirty_buckets = !sent_marks.is_empty();

    if !manual {
        let should_run = {
            let gm = GROUP_SYNC_GUARDS.read().ok();
            let bm = SYNC_BUDGET_CACHE.read().ok();
            let guard = gm.as_ref().and_then(|m| m.get(&cache_key));
            let hist = bm.as_ref().and_then(|m| m.get(&cache_key).map(|v| v.as_slice()));
            decide_background_sync(now_pre, guard, hist, &payload_sig, has_dirty_buckets)
        };
        if !should_run {
            if let Some(cached) = get_cached_board_for_profile(&profile.group_id, Some(&profile.member_id)) {
                return Ok(cached);
            }
            return Err("后台处于低频保活或限额退避窗口，已跳过远端请求".to_string());
        }
        if let Ok(mut bm) = SYNC_BUDGET_CACHE.write() {
            record_sync_budget_timestamp(&mut bm, &cache_key, now_pre);
            save_sync_budget_to_disk(&bm);
        }
    } else if let Ok(mut bm) = SYNC_BUDGET_CACHE.write() {
        record_sync_budget_timestamp(&mut bm, &cache_key, now_pre);
        save_sync_budget_to_disk(&bm);
    }

    let report_res = post_family_json(
        &profile.endpoint,
        "/v1/family/report",
        Some(&profile.member_token),
        None,
        &payload,
    )
    .await;

    let now = Utc::now().timestamp();
    let inline_board: Option<Value> = match report_res {
        Ok(rep) => {
            if let Ok(mut w) = LAST_REPORTED_BUCKETS.write() {
                record_reported_buckets_in_cache(&mut w, &cache_key, now, is_full, &sent_marks);
            }
            let align_st = rep
                .get("alignment")
                .and_then(|a| a.get("status"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let align_lb = rep
                .get("alignment")
                .and_then(|a| a.get("label"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            if let Some(ls) = rep.get("lock_state") {
                let mut lf = LOCK_CACHE.read().ok().map(|g| g.clone()).unwrap_or_default();
                let locked_pools: Vec<String> = ls
                    .get("locked_pools")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_str().map(|s| s.to_string()))
                            .collect()
                    })
                    .unwrap_or_default();
                lf.updated_at = now;
                lf.locks.insert(
                    profile.bound_email_hash.clone(),
                    AccountFamilyLock {
                        group_id: profile.group_id.clone(),
                        group_name: profile.group_name.clone(),
                        email_hash: profile.bound_email_hash.clone(),
                        locked_pools,
                        reason: ls
                            .get("reason")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        gemini_reset_at: ls.get("gemini_reset_at").and_then(|v| v.as_i64()),
                        claude_reset_at: ls.get("claude_reset_at").and_then(|v| v.as_i64()),
                        updated_at: now,
                    },
                );
                save_lock_state(&lf);
            }
            // Reload fresh config and update only this profile so removed profiles are never resurrected.
            update_profile_on_disk(&profile.group_id, &profile.member_id, |p| {
                if let Some(ref st) = align_st {
                    p.align_status = st.clone();
                }
                if let Some(ref lb) = align_lb {
                    p.align_label = lb.clone();
                }
                p.last_sync_at = Some(now);
                p.last_error = None;
            });
            rep.get("board").filter(|v| v.is_object()).cloned()
        }
        Err(err) => {
            if is_rate_limit_error(&err) {
                if let Ok(mut gm) = GROUP_SYNC_GUARDS.write() {
                    let g = gm.entry(cache_key.clone()).or_default();
                    g.backoff_until = compute_limit_backoff_until(now);
                }
            }
            update_profile_on_disk(&profile.group_id, &profile.member_id, |p| {
                p.last_error = Some(err.clone());
            });
            return Err(err);
        }
    };

    let board = match inline_board {
        Some(b) => b,
        None => match get_family_json(&profile.endpoint, "/v1/family/board", &profile.member_token).await {
            Ok(b) => b,
            Err(err) => {
                if is_rate_limit_error(&err) {
                    if let Ok(mut gm) = GROUP_SYNC_GUARDS.write() {
                        let g = gm.entry(cache_key.clone()).or_default();
                        g.backoff_until = compute_limit_backoff_until(now);
                    }
                }
                return Err(err);
            }
        },
    };
    if let Some(g_name) = board.pointer("/group/name").and_then(|v| v.as_str()) {
        if !g_name.is_empty() && profile.group_name != g_name {
            update_profile_on_disk(&profile.group_id, &profile.member_id, |p| {
                p.group_name = g_name.to_string();
            });
        }
    }
    if let Ok(mut gm) = GROUP_SYNC_GUARDS.write() {
        let g = gm.entry(cache_key.clone()).or_default();
        g.last_payload_sig = payload_sig;
        g.last_sync_at = now;
        g.backoff_until = 0;
        if manual {
            g.last_manual_sync_at = now;
        }
    }
    if let Ok(mut w) = BOARD_CACHE.write() {
        w.insert(cache_key.clone(), board.clone());
        save_board_cache_to_disk(&w);
    }
    crate::runtime::emit_event(
        state,
        "family-board-updated",
        json!({ "group_id": profile.group_id, "member_id": profile.member_id, "board": board }),
    );
    Ok(board)
}

pub async fn sync_all_family_groups(state: &Arc<SharedState>) {
    let cfg = load_family_config();
    for g in cfg.groups.into_iter().filter(|g| g.enabled) {
        let _ = sync_group_internal(state, &g.group_id, Some(&g.member_id), false).await;
    }
}

pub fn get_cached_board(group_id: &str) -> Option<Value> {
    get_cached_board_for_profile(group_id, None)
}

pub fn get_cached_board_for_profile(group_id: &str, member_id: Option<&str>) -> Option<Value> {
    let cfg = load_family_config();
    let resolved_mid = member_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .or_else(|| {
            find_profile_index(&cfg.groups, group_id, None)
                .map(|i| cfg.groups[i].member_id.clone())
        });
    let keys: Vec<String> = match resolved_mid {
        Some(ref mid) if !mid.is_empty() => vec![profile_cache_key(group_id, mid), group_id.trim().to_string()],
        _ => vec![group_id.trim().to_string()],
    };
    if let Ok(map) = BOARD_CACHE.read() {
        for k in &keys {
            if let Some(v) = map.get(k).cloned() {
                return Some(v);
            }
        }
    }
    let disk = load_board_cache_from_disk();
    for k in &keys {
        if let Some(v) = disk.get(k).cloned() {
            if let Ok(mut w) = BOARD_CACHE.write() {
                w.insert(k.clone(), v.clone());
            }
            return Some(v);
        }
    }
    None
}

pub async fn create_member_invite(
    group_id: &str,
    display_name: &str,
    expected_email: Option<&str>,
    gemini_share_pct: f64,
    claude_share_pct: f64,
    pending_join: bool,
    public_endpoint_override: Option<&str>,
) -> Result<Value, String> {
    let cfg = load_family_config();
    let profile = find_manager_profile(&cfg.groups, group_id)
        .ok_or_else(|| "家庭组不存在".to_string())?;
    let expected_email_hash = expected_email
        .map(hash_email_sha256)
        .unwrap_or_default();
    let email_masked = expected_email.map(mask_email).unwrap_or_default();
    let body = json!({
        "display_name": display_name.trim(),
        "expected_email_hash": expected_email_hash,
        "email_masked": email_masked,
        "gemini_share_pct": gemini_share_pct,
        "claude_share_pct": claude_share_pct,
        "pending_join": pending_join,
        "public_endpoint": public_endpoint_override.unwrap_or(""),
    });
    post_family_json(
        &profile.endpoint,
        &format!("/v1/family/groups/{group_id}/invites"),
        Some(&profile.member_token),
        None,
        &body,
    )
    .await
}

pub async fn update_group_rules(group_id: &str, patch: &Value) -> Result<Value, String> {
    let cfg = load_family_config();
    let profile = find_manager_profile(&cfg.groups, group_id)
        .ok_or_else(|| "家庭组不存在".to_string())?;
    patch_family_json(
        &profile.endpoint,
        &format!("/v1/family/groups/{group_id}/rules"),
        &profile.member_token,
        patch,
    )
    .await
}

pub async fn test_group_webhook(group_id: &str, webhook_url: Option<&str>) -> Result<Value, String> {
    let cfg = load_family_config();
    let profile = find_manager_profile(&cfg.groups, group_id)
        .ok_or_else(|| "家庭组不存在".to_string())?;
    let body = json!({ "webhook_url": webhook_url.unwrap_or("") });
    post_family_json(
        &profile.endpoint,
        &format!("/v1/family/groups/{group_id}/webhook/test"),
        Some(&profile.member_token),
        None,
        &body,
    )
    .await
}

pub async fn update_group_member(
    group_id: &str,
    member_id: &str,
    patch: &Value,
) -> Result<Value, String> {
    let cfg = load_family_config();
    let profile = find_manager_profile(&cfg.groups, group_id)
        .ok_or_else(|| "家庭组不存在".to_string())?;
    patch_family_json(
        &profile.endpoint,
        &format!("/v1/family/groups/{group_id}/members/{member_id}"),
        &profile.member_token,
        patch,
    )
    .await
}

pub fn remove_local_group(group_id: &str) -> Result<(), String> {
    remove_local_group_profile(group_id, None)
}

pub fn remove_local_group_profile(group_id: &str, member_id: Option<&str>) -> Result<(), String> {
    let mut cfg = load_family_config();
    let mid_opt = member_id.map(str::trim).filter(|s| !s.is_empty());
    let mut removed_keys: Vec<String> = Vec::new();
    let mut removed_hashes: Vec<String> = Vec::new();
    cfg.groups.retain(|g| {
        let should_remove = match mid_opt {
            Some(mid) => g.group_id == group_id && g.member_id == mid,
            None => g.group_id == group_id,
        };
        if should_remove {
            removed_keys.push(profile_cache_key(&g.group_id, &g.member_id));
            if mid_opt.is_none() {
                removed_keys.push(g.group_id.clone());
            }
            if !g.bound_email_hash.is_empty() {
                removed_hashes.push(g.bound_email_hash.clone());
            }
        }
        !should_remove
    });
    // Also clean legacy bare group_id board cache if no remaining profile belongs to that group.
    if !cfg.groups.iter().any(|g| g.group_id == group_id) {
        removed_keys.push(group_id.trim().to_string());
    }
    save_family_config(&cfg)?;

    if !removed_keys.is_empty() {
        if let Ok(mut w) = BOARD_CACHE.write() {
            for k in &removed_keys {
                w.remove(k);
            }
            save_board_cache_to_disk(&w);
        }
        if let Ok(mut w) = LAST_REPORTED_BUCKETS.write() {
            for k in &removed_keys {
                w.remove(k);
            }
        }
        if let Ok(mut w) = GROUP_SYNC_GUARDS.write() {
            for k in &removed_keys {
                w.remove(k);
            }
        }
        if let Ok(mut w) = SYNC_BUDGET_CACHE.write() {
            for k in &removed_keys {
                w.remove(k);
            }
            save_sync_budget_to_disk(&w);
        }
    }
    if !removed_hashes.is_empty() {
        let remaining_hashes: std::collections::HashSet<String> = cfg
            .groups
            .iter()
            .map(|g| g.bound_email_hash.clone())
            .collect();
        let mut lf = LOCK_CACHE.read().ok().map(|g| g.clone()).unwrap_or_default();
        let mut changed = false;
        for h in removed_hashes {
            if !remaining_hashes.contains(&h) && lf.locks.remove(&h).is_some() {
                changed = true;
            }
        }
        if changed {
            lf.updated_at = Utc::now().timestamp();
            save_lock_state(&lf);
        }
    }
    Ok(())
}

/* ==================== OS-Level Headless Crash Watchdog & Native Hook ==================== */

pub fn apply_headless_watchdog(enabled: bool) -> Result<String, String> {
    let mut cfg = load_family_config();

    #[cfg(target_os = "windows")]
    {
        const TASK_NAME: &str = "GravityHubWatchdog";
        if enabled {
            let exe = std::env::current_exe()
                .map_err(|e| format!("获取当前可执行文件路径失败: {e}"))?;
            let tr = format!("\"{}\" --headless", exe.display());
            let out = new_hidden_command("schtasks.exe")
                .args(["/Create", "/TN", TASK_NAME, "/TR", &tr, "/SC", "MINUTE", "/MO", "5", "/F"])
                .output()
                .map_err(|e| format!("调用 schtasks 失败: {e}"))?;
            if !out.status.success() {
                let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                return Err(format!("创建 Windows 无窗保活任务失败: {err}"));
            }
        } else {
            let _ = new_hidden_command("schtasks.exe")
                .args(["/Delete", "/TN", TASK_NAME, "/F"])
                .output();
        }
    }

    #[cfg(target_os = "macos")]
    {
        let plist_dir = paths::real_home_dir().join("Library").join("LaunchAgents");
        let plist_path = plist_dir.join("io.gravityhub.watchdog.plist");
        if enabled {
            std::fs::create_dir_all(&plist_dir)
                .map_err(|e| format!("创建 LaunchAgents 目录失败: {e}"))?;
            let exe = std::env::current_exe()
                .map_err(|e| format!("获取可执行文件路径失败: {e}"))?;
            let exe_str = exe.to_string_lossy().replace('&', "&amp;").replace('<', "&lt;");
            let plist = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>io.gravityhub.watchdog</string>
    <key>ProgramArguments</key>
    <array>
        <string>{exe_str}</string>
        <string>--headless</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>ThrottleInterval</key>
    <integer>30</integer>
</dict>
</plist>
"#
            );
            std::fs::write(&plist_path, plist).map_err(|e| format!("写入守护 plist 失败: {e}"))?;
            let _ = new_hidden_command("launchctl")
                .args(["load", "-w", &plist_path.to_string_lossy()])
                .output();
        } else if plist_path.exists() {
            let _ = new_hidden_command("launchctl")
                .args(["unload", "-w", &plist_path.to_string_lossy()])
                .output();
            let _ = std::fs::remove_file(&plist_path);
        }
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if enabled {
            return Err("Linux 请使用 `gravityhubd --print-systemd-unit` 生成 systemd 服务并启用常驻守护（云端无 systemd 环境推荐使用 `gravityhubd --sync-once` 配定时任务）".to_string());
        }
    }

    cfg.watchdog_enabled = enabled;
    save_family_config(&cfg)?;
    Ok(if enabled {
        "已开启系统级无窗保活守护（崩溃或意外关窗后自动静默恢复统计与心跳）".to_string()
    } else {
        "已关闭并清理系统级无窗保活守护".to_string()
    })
}

pub fn apply_native_family_hook(enabled: bool) -> Result<String, String> {
    let mut cfg = load_family_config();
    let hooks_dir = paths::real_home_dir()
        .join(".gemini")
        .join("config")
        .join("hooks");
    let hook_file = hooks_dir.join("gravityhub_family_guard.mjs");

    if enabled {
        std::fs::create_dir_all(&hooks_dir)
            .map_err(|e| format!("创建 hooks 目录失败: {e}"))?;
        let script = r#"#!/usr/bin/env node
// GravityHub Family Group 0-Token Quota Guard (auditable zero-dependency hook)
// Reads strictly ~/.gravityhub/family_lock_state.json; allows personal accounts & unlocked pools immediately.
import { createHash } from 'node:crypto';
import { existsSync, readFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { join } from 'node:path';

try {
  const lockPath = join(homedir(), '.gravityhub', 'family_lock_state.json');
  if (!existsSync(lockPath)) process.exit(0);
  const state = JSON.parse(readFileSync(lockPath, 'utf8'));
  const inputRaw = readFileSync(0, 'utf8').trim();
  const payload = inputRaw ? JSON.parse(inputRaw) : {};
  const email = String(payload.email || payload.user_email || payload.account?.email || '').trim().toLowerCase();
  const model = String(payload.model || payload.model_name || '').trim().toLowerCase();
  if (!email) process.exit(0);
  const hash = createHash('sha256').update(email).digest('hex');
  const lock = state?.locks?.[hash];
  if (!lock || !Array.isArray(lock.locked_pools) || lock.locked_pools.length === 0) process.exit(0);
  const pool = (model.includes('claude') || model.includes('opus') || model.includes('sonnet') || model.includes('gpt')) ? 'third_party' : 'gemini';
  const now = Math.floor(Date.now() / 1000);
  const resetAt = pool === 'third_party' ? Number(lock.claude_reset_at || 0) : Number(lock.gemini_reset_at || 0);
  if (resetAt > 0 && now >= resetAt) process.exit(0);
  if (lock.locked_pools.includes(pool)) {
    const msg = lock.reason || `GravityHub 家庭组「${lock.group_name}」已暂停 ${pool} 池，请切换其他池或个人号`;
    process.stderr.write(`[GravityHub Family Guard] ${msg}\n`);
    process.exit(2);
  }
} catch {
  process.exit(0);
}
"#;
        std::fs::write(&hook_file, script).map_err(|e| format!("写入本地拦截 Hook 失败: {e}"))?;
    } else if hook_file.exists() {
        let _ = std::fs::remove_file(&hook_file);
    }

    cfg.native_hook_enabled = enabled;
    save_family_config(&cfg)?;
    Ok(if enabled {
        format!("已安装本地 0-Token 拦截 Hook：{}", hook_file.display())
    } else {
        "已卸载本地 0-Token 拦截 Hook".to_string()
    })
}

pub fn set_local_family_server_enabled(enabled: bool) -> Result<String, String> {
    let mut cfg = load_family_config();
    cfg.local_server_enabled = enabled;
    save_family_config(&cfg)?;
    Ok(if enabled {
        "已开启本机内嵌家庭组服务端（免云账号，支持局域网 / Tailscale 直连）".to_string()
    } else {
        "已关闭本机内嵌家庭组服务端对外访问".to_string()
    })
}

/* ==================== Built-in One-Click Cloudflare Worker + D1 Deployment ==================== */

const EMBEDDED_CLOUDFLARE_WORKER_JS: &str =
    include_str!("../../deploy/cloudflare-worker/worker.js");
const EMBEDDED_CLOUDFLARE_MIGRATION_SQL: &str =
    include_str!("../../deploy/cloudflare-worker/migrations/0001_family_init.sql");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudflareDeployResult {
    pub worker_url: String,
    pub deploy_secret: String,
    pub db_id: String,
    pub worker_name: String,
    pub db_name: String,
    pub reused_db: bool,
    pub message: String,
}

fn sanitize_cf_slug(raw: Option<&str>, default_val: &str) -> String {
    let cleaned: String = raw
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if cleaned.is_empty() {
        default_val.to_string()
    } else {
        cleaned.chars().take(48).collect()
    }
}

fn parse_d1_uuid_from_list_json(stdout: &str, db_name: &str) -> Option<String> {
    for (idx, ch) in stdout.char_indices() {
        if ch != '[' {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(&stdout[idx..]) else {
            continue;
        };
        let Some(arr) = val.as_array() else {
            continue;
        };
        for item in arr {
            let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
            if name.eq_ignore_ascii_case(db_name) {
                if let Some(uuid) = item.get("uuid").and_then(|v| v.as_str()) {
                    let u = uuid.trim();
                    if !u.is_empty() {
                        return Some(u.to_string());
                    }
                }
            }
        }
    }
    None
}

fn parse_d1_uuid_from_create_output(text: &str) -> Option<String> {
    let re = regex::Regex::new(r#"database_id\s*=\s*"([a-fA-F0-9-]+)""#).ok()?;
    re.captures(text)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

fn parse_worker_url_from_deploy_output(text: &str) -> Option<String> {
    let re = regex::Regex::new(r"https://[a-zA-Z0-9._-]+\.workers\.dev").ok()?;
    re.find(text).map(|m| m.as_str().to_string())
}

fn resolve_wrangler_runner() -> Result<(String, Vec<String>), String> {
    #[cfg(target_os = "windows")]
    let candidates: &[(&str, &[&str])] = &[
        ("wrangler.cmd", &[]),
        ("wrangler", &[]),
        ("npx.cmd", &["--yes", "wrangler"]),
        ("npx", &["--yes", "wrangler"]),
    ];
    #[cfg(not(target_os = "windows"))]
    let candidates: &[(&str, &[&str])] = &[
        ("wrangler", &[]),
        ("npx", &["--yes", "wrangler"]),
    ];

    for (bin, prefix) in candidates {
        let mut cmd = std::process::Command::new(bin);
        for p in *prefix {
            cmd.arg(p);
        }
        cmd.arg("--version");
        cmd.stdin(std::process::Stdio::null());
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        if let Ok(out) = cmd.output() {
            if out.status.success() {
                return Ok((
                    (*bin).to_string(),
                    prefix.iter().map(|s| (*s).to_string()).collect(),
                ));
            }
        }
    }
    Err("未检测到 wrangler 或 Node.js (npx)。请先安装 Node.js（https://nodejs.org），或执行 `npm install -g wrangler` 后重试。".to_string())
}

fn run_wrangler_cmd(
    bin: &str,
    prefix: &[String],
    cwd: &std::path::Path,
    args: &[&str],
    stdin_payload: Option<&str>,
) -> Result<(i32, String, String), String> {
    use std::io::Write;
    let mut cmd = std::process::Command::new(bin);
    for p in prefix {
        cmd.arg(p);
    }
    for a in args {
        cmd.arg(a);
    }
    cmd.current_dir(cwd);
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());
    if stdin_payload.is_some() {
        cmd.stdin(std::process::Stdio::piped());
    } else {
        cmd.stdin(std::process::Stdio::null());
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动 {bin} 失败: {e}"))?;
    if let Some(payload) = stdin_payload {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(payload.as_bytes());
        }
    }
    let output = child
        .wait_with_output()
        .map_err(|e| format!("等待 {bin} 执行结果失败: {e}"))?;
    let code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    Ok((code, stdout, stderr))
}

/// Built-in one-click deployment of GravityHub's Cloudflare Worker + D1 family backend.
/// Works directly from packaged desktop installers without requiring any source repository on disk.
pub async fn deploy_family_cloudflare_worker(
    worker_name: Option<String>,
    db_name: Option<String>,
) -> Result<CloudflareDeployResult, String> {
    let w_name = sanitize_cf_slug(worker_name.as_deref(), "gravityhub-hub");
    let d_name = sanitize_cf_slug(db_name.as_deref(), "gravityhub-family");

    let deployed = tokio::task::spawn_blocking(move || -> Result<CloudflareDeployResult, String> {
        let (bin, prefix) = resolve_wrangler_runner()?;
        let work_dir = paths::gravityhub_dir().join("cf-deploy");
        let mig_dir = work_dir.join("migrations");
        std::fs::create_dir_all(&mig_dir)
            .map_err(|e| format!("创建本地 Cloudflare 部署临时目录失败: {e}"))?;
        std::fs::write(work_dir.join("worker.js"), EMBEDDED_CLOUDFLARE_WORKER_JS)
            .map_err(|e| format!("释放内嵌 worker.js 失败: {e}"))?;
        std::fs::write(
            mig_dir.join("0001_family_init.sql"),
            EMBEDDED_CLOUDFLARE_MIGRATION_SQL,
        )
        .map_err(|e| format!("释放内嵌建表 SQL 失败: {e}"))?;

        // 1. Ensure Cloudflare OAuth session (auto opens browser for one-click Authorize if needed)
        let (who_rc, _, _) = run_wrangler_cmd(&bin, &prefix, &work_dir, &["whoami"], None)?;
        if who_rc != 0 {
            let (login_rc, login_out, login_err) =
                run_wrangler_cmd(&bin, &prefix, &work_dir, &["login"], None)?;
            if login_rc != 0 {
                return Err(format!(
                    "Cloudflare 浏览器授权未完成，请确认在弹出的页面点击 Authorize 后重试。详情：{}",
                    format!("{login_out} {login_err}").trim().chars().take(240).collect::<String>()
                ));
            }
        }

        // 2. Find or create D1 database
        let mut reused_db = false;
        let (_, list_out, _) =
            run_wrangler_cmd(&bin, &prefix, &work_dir, &["d1", "list", "--json"], None)?;
        let db_id = if let Some(existing) = parse_d1_uuid_from_list_json(&list_out, &d_name) {
            reused_db = true;
            existing
        } else {
            let (c_rc, c_out, c_err) =
                run_wrangler_cmd(&bin, &prefix, &work_dir, &["d1", "create", &d_name], None)?;
            let combined = format!("{c_out}\n{c_err}");
            if c_rc != 0 {
                return Err(format!(
                    "创建免费 Cloudflare D1 数据库失败：{}",
                    combined.trim().chars().take(280).collect::<String>()
                ));
            }
            if let Some(id) = parse_d1_uuid_from_create_output(&combined) {
                id
            } else {
                let (_, list_out2, _) =
                    run_wrangler_cmd(&bin, &prefix, &work_dir, &["d1", "list", "--json"], None)?;
                parse_d1_uuid_from_list_json(&list_out2, &d_name)
                    .ok_or_else(|| "D1 数据库已创建但未能解析 database_id，请重试。".to_string())?
            }
        };

        // 3. Write wrangler.local.toml
        let cfg = format!(
            "name = \"{w_name}\"\nmain = \"worker.js\"\ncompatibility_date = \"2025-01-01\"\n\n[[d1_databases]]\nbinding = \"FAMILY_DB\"\ndatabase_name = \"{d_name}\"\ndatabase_id = \"{db_id}\"\nmigrations_dir = \"migrations\"\n\n[triggers]\ncrons = [\"0 */2 * * *\"]\n"
        );
        std::fs::write(work_dir.join("wrangler.local.toml"), cfg)
            .map_err(|e| format!("写入 wrangler.local.toml 失败: {e}"))?;

        // 4. Apply remote D1 schema migration
        let (m_rc, m_out, m_err) = run_wrangler_cmd(
            &bin,
            &prefix,
            &work_dir,
            &[
                "d1",
                "execute",
                &d_name,
                "--remote",
                "--yes",
                "--file=./migrations/0001_family_init.sql",
                "--config=./wrangler.local.toml",
            ],
            None,
        )?;
        if m_rc != 0 {
            return Err(format!(
                "执行 D1 建表 SQL 失败：{}",
                format!("{m_out}\n{m_err}").trim().chars().take(280).collect::<String>()
            ));
        }

        // 5. Deploy Worker
        let (d_rc, d_out, d_err) = run_wrangler_cmd(
            &bin,
            &prefix,
            &work_dir,
            &["deploy", "--config=./wrangler.local.toml"],
            None,
        )?;
        let deploy_combined = format!("{d_out}\n{d_err}");
        if d_rc != 0 {
            return Err(format!(
                "部署 Cloudflare Worker 失败：{}",
                deploy_combined.trim().chars().take(300).collect::<String>()
            ));
        }
        let worker_url = parse_worker_url_from_deploy_output(&deploy_combined).ok_or_else(|| {
            "Worker 已上传但未解析到 *.workers.dev 域名，请在 Cloudflare Workers 控制台开启 workers.dev 子域后重试。"
                .to_string()
        })?;

        // 6. Generate 40-char random FAMILY_DEPLOY_SECRET & upload
        let mut raw_bytes = [0u8; 20];
        rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut raw_bytes);
        let deploy_secret: String = raw_bytes.iter().map(|b| format!("{b:02x}")).collect();
        let (s_rc, s_out, s_err) = run_wrangler_cmd(
            &bin,
            &prefix,
            &work_dir,
            &[
                "secret",
                "put",
                "FAMILY_DEPLOY_SECRET",
                "--config=./wrangler.local.toml",
            ],
            Some(&format!("{deploy_secret}\n")),
        )?;
        if s_rc != 0 {
            return Err(format!(
                "写入 Worker 密钥 FAMILY_DEPLOY_SECRET 失败：{}",
                format!("{s_out}\n{s_err}").trim().chars().take(240).collect::<String>()
            ));
        }

        let res = CloudflareDeployResult {
            worker_url: worker_url.clone(),
            deploy_secret: deploy_secret.clone(),
            db_id: db_id.clone(),
            worker_name: w_name.clone(),
            db_name: d_name.clone(),
            reused_db,
            message: format!("已完成一键部署：{worker_url}（已自动回填地址与安全密钥）"),
        };
        if let Ok(meta_json) = serde_json::to_string_pretty(&res) {
            let _ = std::fs::write(work_dir.join("deployed_meta.json"), meta_json);
        }
        Ok(res)
    })
    .await
    .map_err(|e| format!("部署任务异常中断: {e}"))??;

    // Live health check (non-fatal if DNS propagation takes a couple seconds)
    let client = crate::google_api::build_http_client();
    let health_url = format!("{}/health", deployed.worker_url.trim_end_matches('/'));
    if let Ok(resp) = client.get(&health_url).send().await {
        if resp.status().is_success() {
            return Ok(deployed);
        }
    }
    Ok(deployed)
}

/* ==================== One-Click AI Agent Configuration Prompt ==================== */

pub fn build_agent_config_prompt(bridge_port: u16, group: Option<&FamilyGroupProfile>) -> String {
    let gid = group.map(|g| g.group_id.as_str()).unwrap_or("<GROUP_ID>");
    let gname = group.map(|g| g.group_name.as_str()).unwrap_or("我的家庭组");
    let ep = group
        .map(|g| g.endpoint.as_str())
        .unwrap_or("https://<your-worker>.workers.dev");
    format!(
        r#"请帮我配置 GravityHub 家庭组「{gname}」的告警 Webhook 与治理规则（全部走本地 API，无需修改源码）：

1. 本地 GravityHub Bridge 地址：`http://127.0.0.1:{bridge_port}`
2. 当前家庭组 ID：`{gid}`
3. 家庭组服务端地址：`{ep}`
4. 支持自动识别的 Webhook 平台（直接粘贴对应机器人完整 URL 即可，无需手写模板）：
   - 钉钉（oapi.dingtalk.com）
   - 飞书 / Lark（open.feishu.cn）
   - 企业微信（qyapi.weixin.qq.com）
   - Telegram Bot（api.telegram.org）
   - Discord（discord.com/api/webhooks）
   - 其他自定义 HTTP Webhook（发送标准 JSON）

请按以下两步执行：
步骤 A：向我索取（或使用我提供的）Webhook URL 以及期望的策略模式（`warn_only` 仅提醒 / `auto_lock` 超额 0-Token 拦截 / `manual_lock` 手动锁），调用：
POST http://127.0.0.1:{bridge_port}/api/family/rules
Content-Type: application/json
{{
  "group_id": "{gid}",
  "rules": {{
    "policy_mode": "warn_only",
    "warn_pct": 80,
    "blackhole_drop_pct": 5,
    "offline_alert_hours": 24,
    "webhook_url": "<替换成我的机器人 Webhook URL>"
  }}
}}

步骤 B：保存后立即调用测试接口验证通道畅通，并汇报返回状态：
POST http://127.0.0.1:{bridge_port}/api/family/webhook/test
Content-Type: application/json
{{ "group_id": "{gid}" }}

（如果尚未部署自己的 Cloudflare Worker + D1 服务端，也可直接运行本机仓库 `deploy/cloudflare-worker/deploy.ps1` 或 `deploy.sh` 自动完成免费 D1 建库与部署。）"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{QuotaSnapshot, QuotaWindow};

    #[test]
    fn test_invite_decode_and_smart_pool_alignment_match() {
        let now = Utc::now().timestamp();
        let mgr_reset = now + 4 * 86400;
        let payload = json!({
            "v": 1,
            "e": "https://my-hub.example.workers.dev",
            "g": "fam_abc123",
            "gn": "Team Ultra 20x",
            "mn": "Alex",
            "me": "me***@example.com",
            "pt": "ULTRA_20X",
            "dn": "Bob",
            "t": "ghinv_secret",
            "ph": { "gemini-7d": { "remaining_pct": 88.0, "reset_at": mgr_reset } }
        });
        let code = format!("GHFAM1.{}", URL_SAFE_NO_PAD.encode(payload.to_string().as_bytes()));

        let mk = |email: &str, tier: &str, reset_ts: i64| AccountRecord {
            email: email.to_string(),
            refresh_token: "1//rt".to_string(),
            access_token: None,
            id_token: None,
            expiry: None,
            has_aicode_scope: None,
            project_id: None,
            label: None,
            source: "oauth".to_string(),
            disabled: false,
            tos_status: "ok".to_string(),
            tos_reason: None,
            appeal_url: None,
            tos_checked_at: Some(now),
            quota: Some(QuotaSnapshot {
                plan_tier: tier.to_string(),
                seven_day: QuotaWindow {
                    remaining_pct: 88.0,
                    reset_time: Some(DateTime::<Utc>::from_timestamp(reset_ts, 0).unwrap().to_rfc3339()),
                    status: "ok".to_string(),
                },
                ..Default::default()
            }),
            totp_secret: None,
            backup_codes: None,
            proxy_url: None,
            added_at: now,
        };

        let accs = vec![
            mk("personal@example.com", "FREE", mgr_reset + 2 * 86400),
            mk("bob_family@example.com", "ULTRA_20X", mgr_reset + 20),
        ];

        let preview = decode_and_match_invite(&code, &accs).unwrap();
        assert_eq!(preview.group_name, "Team Ultra 20x");
        assert_eq!(preview.manager_name, "Alex");
        assert_eq!(preview.recommended_email.as_deref(), Some("bob_family@example.com"));
        assert_eq!(preview.candidates[0].email, "bob_family@example.com");
        assert!(preview.candidates[0].score >= 90);
    }

    #[test]
    fn test_gateway_zero_token_lock_respects_pool_and_personal_isolation() {
        let family_email = "member_locked@example.com";
        let eh = hash_email_sha256(family_email);
        let now = Utc::now().timestamp();
        {
            let mut w = LOCK_CACHE.write().unwrap();
            w.locks.insert(
                eh.clone(),
                AccountFamilyLock {
                    group_id: "fam_1".to_string(),
                    group_name: "测试家庭组".to_string(),
                    email_hash: eh,
                    locked_pools: vec!["third_party".to_string()],
                    reason: "Claude 周份额已用满".to_string(),
                    gemini_reset_at: Some(now + 3600),
                    claude_reset_at: Some(now + 3600),
                    updated_at: now,
                },
            );
        }
        // Locked for Claude -> blocked (0-Token)
        assert!(check_account_family_lock(family_email, "claude-opus-4-6").is_some());
        // Unlocked for Gemini -> allowed
        assert!(check_account_family_lock(family_email, "gemini-4-neon").is_none());
        // Personal non-family account -> always allowed
        assert!(check_account_family_lock("my_personal@example.com", "claude-opus-4-6").is_none());
    }

    #[test]
    fn test_cloudflare_deploy_output_parsers_and_slug() {
        assert_eq!(sanitize_cf_slug(Some(" GravityHub Hub! "), "gravityhub-hub"), "gravityhubhub");
        assert_eq!(sanitize_cf_slug(Some("   "), "gravityhub-hub"), "gravityhub-hub");
        assert_eq!(
            sanitize_cf_slug(Some("my_worker-1"), "gravityhub-hub"),
            "my_worker-1"
        );

        let list_out = "▲ [WARNING] Proxy detected\n[{\"uuid\":\"12ccc823-7728-4c43-861e-438dceef8a7c\",\"name\":\"gravityhub-family\"}]";
        assert_eq!(
            parse_d1_uuid_from_list_json(list_out, "gravityhub-family").as_deref(),
            Some("12ccc823-7728-4c43-861e-438dceef8a7c")
        );

        let create_out = "database_name = \"gravityhub-family\"\ndatabase_id = \"abcdef01-2345-6789-abcd-ef0123456789\"\n";
        assert_eq!(
            parse_d1_uuid_from_create_output(create_out).as_deref(),
            Some("abcdef01-2345-6789-abcd-ef0123456789")
        );

        let deploy_out = "Deployed gravityhub-hub triggers\n  https://gravityhub-hub.example-user.workers.dev\n  schedule: */30 * * * *\n";
        assert_eq!(
            parse_worker_url_from_deploy_output(deploy_out).as_deref(),
            Some("https://gravityhub-hub.example-user.workers.dev")
        );
    }

    #[test]
    fn test_incremental_bucket_filtering_and_6h_full_fallback() {
        let mut cache = HashMap::new();
        let row = |hour_ts: i64, model: &str, reqs: u64, cost: f64| FamilyHourlyBucketRow {
            hour_ts,
            model: model.to_string(),
            pool: "gemini".to_string(),
            requests: reqs,
            input_tokens: reqs * 1000,
            output_tokens: reqs * 200,
            cache_read_tokens: 0,
            cost_usd: cost,
        };

        // 1. First report -> full sync
        let r1 = vec![row(1000, "gemini-4-neon", 3, 0.12), row(2000, "gemini-4-neon", 1, 0.04)];
        let (dirty1, full1) = filter_incremental_buckets_against_cache(&cache, "fam_a", 10_000, true, r1);
        assert!(full1);
        assert_eq!(dirty1.len(), 2);
        let marks1: Vec<_> = dirty1
            .iter()
            .map(|b| (b.hour_ts, b.model.clone(), bucket_watermark(b)))
            .collect();
        record_reported_buckets_in_cache(&mut cache, "fam_a", 10_000, full1, &marks1);

        // 2. Unchanged rows within 6h -> skipped (0 dirty buckets)
        let r2 = vec![row(1000, "gemini-4-neon", 3, 0.12), row(2000, "gemini-4-neon", 1, 0.04)];
        let (dirty2, full2) = filter_incremental_buckets_against_cache(&cache, "fam_a", 10_600, true, r2);
        assert!(!full2);
        assert!(dirty2.is_empty());

        // 3. One row grew + new hour -> only changed/new sent
        let r3 = vec![
            row(1000, "gemini-4-neon", 3, 0.12),
            row(2000, "gemini-4-neon", 2, 0.08),
            row(3000, "claude-sonnet-4-5", 1, 0.05),
        ];
        let (dirty3, full3) = filter_incremental_buckets_against_cache(&cache, "fam_a", 11_200, true, r3);
        assert!(!full3);
        assert_eq!(dirty3.len(), 2);
        assert_eq!(dirty3[0].hour_ts, 2000);
        assert_eq!(dirty3[1].hour_ts, 3000);

        // 4. After 6 hours -> full reconciliation fallback
        let r4 = vec![row(1000, "gemini-4-neon", 3, 0.12)];
        let (dirty4, full4) = filter_incremental_buckets_against_cache(&cache, "fam_a", 10_000 + 6 * 3600, true, r4);
        assert!(full4);
        assert_eq!(dirty4.len(), 1);
    }

    #[test]
    fn test_background_sync_idle_throttling_and_dirty_bypass() {
        let g = GroupSyncGuard {
            last_payload_sig: "sig_same".to_string(),
            last_sync_at: 10_000,
            backoff_until: 0,
            last_manual_sync_at: 0,
        };
        // Within 20m active floor -> skip even when dirty or changed
        assert!(!decide_background_sync(10_600, Some(&g), None, "sig_same", true));
        assert!(!decide_background_sync(10_600, Some(&g), None, "sig_changed", false));
        // After 20m active floor: idle unchanged still skips until 60m, dirty/changed bypasses
        let at_25m = 10_000 + ACTIVE_SYNC_INTERVAL_SECS + 300;
        assert!(!decide_background_sync(at_25m, Some(&g), None, "sig_same", false));
        assert!(decide_background_sync(at_25m, Some(&g), None, "sig_same", true));
        assert!(decide_background_sync(at_25m, Some(&g), None, "sig_changed", false));
        // After 60m idle heartbeat interval -> allow
        assert!(decide_background_sync(10_000 + IDLE_HEARTBEAT_INTERVAL_SECS, Some(&g), None, "sig_same", false));
    }

    #[test]
    fn test_family_sync_hard_budget_limits_and_disk_roundtrip() {
        assert_eq!(ACTIVE_SYNC_INTERVAL_SECS, 1800);
        assert_eq!(IDLE_HEARTBEAT_INTERVAL_SECS, 7200);
        assert_eq!(BUDGET_MAX_PER_1H, 2);
        assert_eq!(BUDGET_MAX_PER_12H, 8);
        assert_eq!(BUDGET_MAX_PER_24H, 16);

        let now = 200_000i64;
        let mut hist = vec![now - 100, now - 500];
        // 2 requests within 1h -> blocked
        assert!(!check_sync_budget_window(&hist, now));
        assert!(!decide_background_sync(now, None, Some(&hist), "sig", true));

        // 12 requests spread over 12h (outside last 1h) -> blocked by 12h cap
        hist.clear();
        for i in 1..=BUDGET_MAX_PER_12H {
            hist.push(now - 3700 - (i as i64) * 600);
        }
        assert!(!check_sync_budget_window(&hist, now));

        // 24 requests spread over 13h..23h -> blocked by 24h cap
        hist.clear();
        for i in 1..=BUDGET_MAX_PER_24H {
            hist.push(now - 44_000 - (i as i64) * 100);
        }
        assert!(!check_sync_budget_window(&hist, now));

        // Stale >24h entries pruned automatically upon record
        let mut map = HashMap::new();
        map.insert("fam_budget".to_string(), vec![now - 90_000]);
        record_sync_budget_timestamp(&mut map, "fam_budget", now);
        assert_eq!(map["fam_budget"], vec![now]);

        let dir = std::env::temp_dir().join(format!("ghub_budget_test_{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("family_sync_budget.json");
        write_private_json(&file, &map).unwrap();
        let loaded = load_sync_budget_from_path(&file);
        assert_eq!(loaded.get("fam_budget"), Some(&vec![now]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_rate_limit_backoff_respects_utc_midnight_bounds() {
        assert!(is_rate_limit_error("D1_DAILY_LIMIT (HTTP 429)"));
        assert!(is_rate_limit_error("error code 7500 exceeded limit"));
        assert!(!is_rate_limit_error("connection timed out"));

        // Right before UTC midnight (86300) -> floors to at least now + 1800
        let now_near_mid = 86_400 * 20_000 + 86_300;
        let b1 = compute_limit_backoff_until(now_near_mid);
        assert_eq!(b1, now_near_mid + LIMIT_BACKOFF_SECS);

        // Far from UTC midnight (04:00 UTC) -> caps at now + 12h
        let now_early = 86_400 * 20_000 + 14_400;
        let b2 = compute_limit_backoff_until(now_early);
        assert_eq!(b2, now_early + 12 * 3600);

        // Blocked while backoff active even with dirty buckets
        let g = GroupSyncGuard {
            last_payload_sig: "sig".to_string(),
            last_sync_at: now_early,
            backoff_until: b2,
            last_manual_sync_at: now_early,
        };
        assert!(!decide_background_sync(now_early + 600, Some(&g), None, "sig2", true));
        assert!(decide_background_sync(b2, Some(&g), None, "sig2", true));
    }

    #[test]
    fn test_disk_board_cache_roundtrip_and_manual_cooldown_constant() {
        assert_eq!(MANUAL_SYNC_COOLDOWN_SECS, 60);
        let dir = std::env::temp_dir().join(format!("ghub_board_cache_test_{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("family_board_cache.json");
        let mut map = HashMap::new();
        map.insert("fam_1".to_string(), json!({ "ok": true, "group": { "name": "Test" } }));
        write_private_json(&file, &map).unwrap();
        let loaded = load_board_cache_from_path(&file);
        assert_eq!(loaded.get("fam_1").and_then(|v| v.pointer("/group/name")).and_then(|v| v.as_str()), Some("Test"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_same_group_multi_identity_coexistence_and_isolation() {
        let mk_profile = |gid: &str, mid: &str, role: &str, email: &str| FamilyGroupProfile {
            group_id: gid.to_string(),
            group_name: "Ultra Family".to_string(),
            endpoint: "https://example.workers.dev".to_string(),
            mode: "cloudflare".to_string(),
            role: role.to_string(),
            member_id: mid.to_string(),
            display_name: mid.to_string(),
            manager_name: "Yuu".to_string(),
            manager_email_masked: "yu***@gmail.com".to_string(),
            member_token: format!("tok_{mid}"),
            bound_email: email.to_string(),
            bound_email_hash: hash_email_sha256(email),
            bound_email_masked: mask_email(email),
            joined_at: 1_000,
            enabled: true,
            last_sync_at: None,
            last_error: None,
            align_status: if role == "manager" { "manager" } else { "aligned" }.to_string(),
            align_label: "OK".to_string(),
        };

        let p_member = mk_profile("fam_x", "mem_jankow", "member", "jankow@example.com");
        let p_manager = mk_profile("fam_x", "mem_yuu", "manager", "yuu@example.com");
        // Intentionally place member BEFORE manager to verify manager lookup prefers role=="manager"
        let groups = vec![p_member.clone(), p_manager.clone()];

        assert_eq!(profile_cache_key("fam_x", "mem_yuu"), "fam_x:mem_yuu");
        assert_eq!(profile_cache_key("fam_x", "mem_jankow"), "fam_x:mem_jankow");
        assert_eq!(profile_cache_key("fam_x", ""), "fam_x");

        assert_eq!(find_profile_index(&groups, "fam_x", Some("mem_jankow")), Some(0));
        assert_eq!(find_profile_index(&groups, "fam_x", Some("mem_yuu")), Some(1));
        assert_eq!(find_profile_index(&groups, "fam_x", None), Some(1));
        assert_eq!(
            find_manager_profile(&groups, "fam_x").map(|p| p.member_id.as_str()),
            Some("mem_yuu")
        );

        // Incremental bucket cache & rate budget keys must stay isolated per identity
        let mut bcache = HashMap::new();
        let row = |hour_ts: i64, reqs: u64| FamilyHourlyBucketRow {
            hour_ts,
            model: "gemini-4-neon".to_string(),
            pool: "gemini".to_string(),
            requests: reqs,
            input_tokens: reqs * 1000,
            output_tokens: reqs * 200,
            cache_read_tokens: 0,
            cost_usd: 0.1 * (reqs as f64),
        };
        let k_mgr = profile_cache_key("fam_x", "mem_yuu");
        let k_mem = profile_cache_key("fam_x", "mem_jankow");
        let (d_mgr, full_mgr) = filter_incremental_buckets_against_cache(&bcache, &k_mgr, 10_000, true, vec![row(1000, 2)]);
        assert!(full_mgr);
        let marks: Vec<_> = d_mgr.iter().map(|b| (b.hour_ts, b.model.clone(), bucket_watermark(b))).collect();
        record_reported_buckets_in_cache(&mut bcache, &k_mgr, 10_000, true, &marks);
        // Member identity has not reported yet -> must still be treated as full sync
        let (d_mem, full_mem) = filter_incremental_buckets_against_cache(&bcache, &k_mem, 10_100, true, vec![row(1000, 2)]);
        assert!(full_mem);
        assert_eq!(d_mem.len(), 1);

        let now = 300_000i64;
        let mut budget_map = HashMap::new();
        record_sync_budget_timestamp(&mut budget_map, &k_mgr, now - 60);
        record_sync_budget_timestamp(&mut budget_map, &k_mgr, now - 30);
        assert!(!check_sync_budget_window(&budget_map[&k_mgr], now));
        assert!(budget_map.get(&k_mem).map(|h| check_sync_budget_window(h, now)).unwrap_or(true));

        // Invite matching must demote already-bound manager email and recommend the other member email
        let mk_acc = |email: &str| AccountRecord {
            email: email.to_string(),
            refresh_token: "rt_dummy".to_string(),
            access_token: None,
            id_token: None,
            expiry: None,
            has_aicode_scope: Some(true),
            project_id: None,
            label: None,
            source: "oauth".to_string(),
            disabled: false,
            tos_status: "ok".to_string(),
            tos_reason: None,
            appeal_url: None,
            tos_checked_at: None,
            quota: Some(QuotaSnapshot {
                plan_tier: "ULTRA_20X".to_string(),
                seven_day: QuotaWindow {
                    remaining_pct: 80.0,
                    reset_time: Some("2026-12-26T00:00:00Z".to_string()),
                    status: "ok".to_string(),
                },
                ..Default::default()
            }),
            totp_secret: None,
            backup_codes: None,
            proxy_url: None,
            added_at: 0,
        };
        let payload = json!({
            "v": 1,
            "e": "https://example.workers.dev",
            "g": "fam_x",
            "gn": "Ultra Family",
            "mn": "Yuu",
            "me": "yu***@example.com",
            "pt": "ULTRA_20X",
            "dn": "Jankow",
            "t": "inv_tok_123",
            "ph": {
                "gemini-7d": {
                    "reset_at": DateTime::parse_from_rfc3339("2026-12-26T00:00:00Z").unwrap().timestamp()
                }
            }
        });
        let code = format!("GHFAM1.{}", URL_SAFE_NO_PAD.encode(payload.to_string().as_bytes()));
        let mut existing = std::collections::HashSet::new();
        existing.insert("yuu@example.com".to_string());
        let preview = decode_and_match_invite_with_existing(
            &code,
            &[mk_acc("yuu@example.com"), mk_acc("jankow@example.com")],
            &existing,
        )
        .unwrap();
        assert_eq!(preview.recommended_email.as_deref(), Some("jankow@example.com"));
        let yuu_cand = preview.candidates.iter().find(|c| c.email == "yuu@example.com").unwrap();
        assert_eq!(yuu_cand.score, 1);

        // Badges map must retain both accounts under the same group
        let cfg = FamilyConfigFile {
            groups,
            ..Default::default()
        };
        let badges = rebuild_badges_from_config(&cfg);
        assert_eq!(badges.get("yuu@example.com").map(|b| b.role.as_str()), Some("manager"));
        assert_eq!(badges.get("jankow@example.com").map(|b| b.role.as_str()), Some("member"));
    }
}
