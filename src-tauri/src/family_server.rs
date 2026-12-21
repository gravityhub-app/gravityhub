//! Embedded Local Family Group Server (Zero-Cloud-Account SQLite Backend)
//!
//! Implements the exact same `/v1/family/*` HTTP JSON protocol as `deploy/cloudflare-worker/worker.js`
//! backed by `~/.gravityhub/family_server.db`, allowing managers to host a family group directly
//! over LAN / Tailscale / ZeroTier / Tunnel without registering any third-party cloud account.

use axum::{
    extract::{Path, Request},
    http::{HeaderMap, StatusCode},
    routing::{get, patch, post},
    Json, Router,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use chrono::Utc;
use rand::RngCore;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

const HOUR_SECS: i64 = 3600;
const DAY_SECS: i64 = 86400;
const WEEK_SECS: i64 = 7 * DAY_SECS;

fn now_sec() -> i64 {
    Utc::now().timestamp()
}

fn round1(n: f64) -> f64 {
    (n * 10.0).round() / 10.0
}

fn round2(n: f64) -> f64 {
    (n * 100.0).round() / 100.0
}

pub fn sha256_hex(input: &str) -> String {
    let mut h = Sha256::new();
    h.update(input.as_bytes());
    let d = h.finalize();
    d.iter().map(|b| format!("{b:02x}")).collect()
}

fn random_token(prefix: &str, bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::thread_rng().fill_bytes(&mut buf);
    let hex: String = buf.iter().map(|b| format!("{b:02x}")).collect();
    if prefix.is_empty() {
        hex
    } else {
        format!("{prefix}_{hex}")
    }
}

fn median(mut vals: Vec<f64>) -> f64 {
    vals.retain(|v| v.is_finite());
    if vals.is_empty() {
        return 0.0;
    }
    vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mid = vals.len() / 2;
    if vals.len() % 2 == 1 {
        vals[mid]
    } else {
        (vals[mid - 1] + vals[mid]) / 2.0
    }
}

fn default_rules_value() -> Value {
    json!({
        "policy_mode": "warn_only",
        "warn_pct": 80,
        "spike_hourly_pct": 8,
        "blackhole_drop_pct": 5,
        "solo_rate_warn_ratio": 0.65,
        "offline_alert_hours": 24,
        "endgame_reclaim_enabled": false,
        "endgame_reclaim_hours": 24,
        "endgame_reclaim_min_remaining_pct": 20,
        "webhook_url": "",
        "webhook_events": ["quota_warn", "quota_exceeded", "spike", "blackhole", "wipe_attempt", "lock_bypassed"]
    })
}

fn normalize_rules(raw: &Value) -> Value {
    let base = default_rules_value();
    let policy_raw = raw
        .get("policy_mode")
        .and_then(|v| v.as_str())
        .unwrap_or("warn_only");
    let policy_mode = match policy_raw {
        "warn_only" | "auto_lock" | "manual_lock" => policy_raw,
        _ => "warn_only",
    };
    let warn_pct = raw
        .get("warn_pct")
        .and_then(|v| v.as_f64())
        .unwrap_or(80.0)
        .clamp(10.0, 99.0);
    let spike_hourly_pct = raw
        .get("spike_hourly_pct")
        .and_then(|v| v.as_f64())
        .unwrap_or(8.0)
        .clamp(2.0, 80.0);
    let blackhole_drop_pct = raw
        .get("blackhole_drop_pct")
        .and_then(|v| v.as_f64())
        .unwrap_or(5.0)
        .clamp(2.0, 50.0);
    let solo_rate_warn_ratio = raw
        .get("solo_rate_warn_ratio")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.65)
        .clamp(0.2, 0.95);
    let offline_alert_hours = raw
        .get("offline_alert_hours")
        .and_then(|v| v.as_i64())
        .unwrap_or(24)
        .clamp(1, 168);
    let endgame_reclaim_enabled = raw
        .get("endgame_reclaim_enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let endgame_reclaim_hours = raw
        .get("endgame_reclaim_hours")
        .and_then(|v| v.as_i64())
        .unwrap_or(24)
        .clamp(1, 72);
    let endgame_reclaim_min_remaining_pct = raw
        .get("endgame_reclaim_min_remaining_pct")
        .and_then(|v| v.as_f64())
        .unwrap_or(20.0)
        .clamp(1.0, 90.0);
    let webhook_url = raw
        .get("webhook_url")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .chars()
        .take(512)
        .collect::<String>();
    let webhook_events = raw
        .get("webhook_events")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .take(20)
                .collect::<Vec<_>>()
        })
        .unwrap_or_else(|| {
            base["webhook_events"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect()
        });
    json!({
        "policy_mode": policy_mode,
        "warn_pct": warn_pct,
        "spike_hourly_pct": spike_hourly_pct,
        "blackhole_drop_pct": blackhole_drop_pct,
        "solo_rate_warn_ratio": solo_rate_warn_ratio,
        "offline_alert_hours": offline_alert_hours,
        "endgame_reclaim_enabled": endgame_reclaim_enabled,
        "endgame_reclaim_hours": endgame_reclaim_hours,
        "endgame_reclaim_min_remaining_pct": endgame_reclaim_min_remaining_pct,
        "webhook_url": webhook_url,
        "webhook_events": webhook_events,
    })
}

pub fn detect_webhook_platform(url: &str) -> &'static str {
    let low = url.trim().to_ascii_lowercase();
    if low.contains("oapi.dingtalk.com") {
        "dingtalk"
    } else if low.contains("open.feishu.cn") || low.contains("open.larksuite.com") {
        "feishu"
    } else if low.contains("qyapi.weixin.qq.com") {
        "wecom"
    } else if low.contains("api.telegram.org") {
        "telegram"
    } else if low.contains("discord.com/api/webhooks") || low.contains("discordapp.com/api/webhooks")
    {
        "discord"
    } else {
        "generic"
    }
}

pub fn build_webhook_payload(platform: &str, title: &str, text: &str) -> Value {
    match platform {
        "dingtalk" => json!({
            "msgtype": "markdown",
            "markdown": { "title": title, "text": format!("### {title}\n\n{text}") }
        }),
        "feishu" => json!({
            "msg_type": "text",
            "content": { "text": format!("[{title}]\n{text}") }
        }),
        "wecom" => json!({
            "msgtype": "markdown",
            "markdown": { "content": format!("### {title}\n{text}") }
        }),
        "telegram" => json!({
            "text": format!("[{title}]\n{text}"),
            "disable_web_page_preview": true
        }),
        "discord" => json!({
            "content": format!("**{title}**\n{text}")
        }),
        _ => json!({
            "source": "gravityhub-family",
            "title": title,
            "text": text,
            "timestamp": now_sec()
        }),
    }
}

pub async fn send_webhook_alert(webhook_url: &str, title: &str, text: &str) -> Value {
    let url = webhook_url.trim();
    if url.is_empty() || (!url.starts_with("https://") && !url.starts_with("http://")) {
        return json!({ "ok": false, "sent": false, "status": 0, "platform": "none", "error": "webhook_url 为空或格式无效" });
    }
    let platform = detect_webhook_platform(url);
    let body = build_webhook_payload(platform, title, text);
    let client = crate::google_api::build_http_client();
    match client.post(url).json(&body).send().await {
        Ok(resp) => {
            let status = resp.status().as_u16();
            let ok = resp.status().is_success();
            let txt = resp.text().await.unwrap_or_default();
            json!({
                "ok": ok,
                "sent": ok,
                "status": status,
                "platform": platform,
                "response": txt.chars().take(240).collect::<String>(),
            })
        }
        Err(e) => json!({
            "ok": false,
            "sent": false,
            "status": 0,
            "platform": platform,
            "error": format!("{e}"),
        }),
    }
}

pub fn open_family_db_at(path: &std::path::Path) -> Result<Connection, String> {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let conn = Connection::open(path).map_err(|e| format!("打开家庭组数据库失败: {e}"))?;
    conn.execute_batch(
        "
        PRAGMA journal_mode = WAL;
        PRAGMA busy_timeout = 5000;
        CREATE TABLE IF NOT EXISTS family_groups (
          id TEXT PRIMARY KEY,
          name TEXT NOT NULL,
          manager_name TEXT NOT NULL,
          manager_email_masked TEXT NOT NULL DEFAULT '',
          plan_tier TEXT NOT NULL DEFAULT '',
          rules_json TEXT NOT NULL DEFAULT '{}',
          created_at INTEGER NOT NULL,
          updated_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS family_members (
          id TEXT PRIMARY KEY,
          group_id TEXT NOT NULL,
          role TEXT NOT NULL DEFAULT 'member',
          display_name TEXT NOT NULL,
          email_hash TEXT NOT NULL DEFAULT '',
          email_masked TEXT NOT NULL DEFAULT '',
          gemini_share_pct REAL NOT NULL DEFAULT 20.0,
          claude_share_pct REAL NOT NULL DEFAULT 20.0,
          status TEXT NOT NULL DEFAULT 'pending_invite',
          manual_lock_pools TEXT NOT NULL DEFAULT '[]',
          token_hash TEXT NOT NULL DEFAULT '',
          joined_at INTEGER NOT NULL DEFAULT 0,
          created_at INTEGER NOT NULL,
          updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_fm_group ON family_members(group_id);
        CREATE INDEX IF NOT EXISTS idx_fm_token ON family_members(token_hash);
        CREATE TABLE IF NOT EXISTS family_invites (
          code_hash TEXT PRIMARY KEY,
          group_id TEXT NOT NULL,
          member_id TEXT NOT NULL,
          expected_email_hash TEXT NOT NULL DEFAULT '',
          pending_join INTEGER NOT NULL DEFAULT 0,
          expires_at INTEGER NOT NULL,
          used_at INTEGER NOT NULL DEFAULT 0,
          created_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS family_devices (
          group_id TEXT NOT NULL,
          member_id TEXT NOT NULL,
          device_id TEXT NOT NULL,
          device_name TEXT NOT NULL DEFAULT '',
          platform TEXT NOT NULL DEFAULT '',
          app_version TEXT NOT NULL DEFAULT '',
          active_state TEXT NOT NULL DEFAULT 'verified',
          last_heartbeat_at INTEGER NOT NULL DEFAULT 0,
          updated_at INTEGER NOT NULL DEFAULT 0,
          PRIMARY KEY (group_id, member_id, device_id)
        );
        CREATE TABLE IF NOT EXISTS family_usage_buckets (
          group_id TEXT NOT NULL,
          member_id TEXT NOT NULL,
          device_id TEXT NOT NULL,
          hour_ts INTEGER NOT NULL,
          model TEXT NOT NULL,
          pool TEXT NOT NULL DEFAULT 'gemini',
          requests INTEGER NOT NULL DEFAULT 0,
          input_tokens INTEGER NOT NULL DEFAULT 0,
          output_tokens INTEGER NOT NULL DEFAULT 0,
          cache_read_tokens INTEGER NOT NULL DEFAULT 0,
          cost_usd REAL NOT NULL DEFAULT 0.0,
          updated_at INTEGER NOT NULL DEFAULT 0,
          PRIMARY KEY (group_id, member_id, device_id, hour_ts, model)
        );
        CREATE TABLE IF NOT EXISTS family_quota_witnesses (
          group_id TEXT NOT NULL,
          member_id TEXT NOT NULL,
          pool_key TEXT NOT NULL,
          remaining_pct REAL NOT NULL,
          reset_at INTEGER NOT NULL DEFAULT 0,
          plan_tier TEXT NOT NULL DEFAULT '',
          observed_at INTEGER NOT NULL DEFAULT 0,
          PRIMARY KEY (group_id, member_id, pool_key)
        );
        CREATE TABLE IF NOT EXISTS family_pool_watermarks (
          group_id TEXT NOT NULL,
          pool TEXT NOT NULL,
          last_remaining_pct REAL NOT NULL,
          last_reset_at INTEGER NOT NULL DEFAULT 0,
          last_reported_usd REAL NOT NULL DEFAULT 0.0,
          last_reported_tokens INTEGER NOT NULL DEFAULT 0,
          updated_at INTEGER NOT NULL DEFAULT 0,
          PRIMARY KEY (group_id, pool)
        );
        CREATE TABLE IF NOT EXISTS family_drop_snapshots (
          id INTEGER PRIMARY KEY AUTOINCREMENT,
          group_id TEXT NOT NULL,
          pool TEXT NOT NULL,
          drop_pct REAL NOT NULL,
          remaining_pct REAL NOT NULL,
          reported_usd REAL NOT NULL,
          expected_floor_usd REAL NOT NULL,
          member_states_json TEXT NOT NULL DEFAULT '[]',
          detected_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS family_solo_samples (
          id INTEGER PRIMARY KEY AUTOINCREMENT,
          group_id TEXT NOT NULL,
          member_id TEXT NOT NULL,
          pool TEXT NOT NULL,
          drop_pct REAL NOT NULL,
          reported_usd REAL NOT NULL,
          reported_tokens INTEGER NOT NULL,
          usd_per_pct REAL NOT NULL,
          tokens_per_pct REAL NOT NULL,
          detected_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS family_audit_events (
          id INTEGER PRIMARY KEY AUTOINCREMENT,
          group_id TEXT NOT NULL,
          member_id TEXT NOT NULL DEFAULT '',
          kind TEXT NOT NULL,
          severity TEXT NOT NULL DEFAULT 'info',
          summary TEXT NOT NULL,
          detail_json TEXT NOT NULL DEFAULT '{}',
          created_at INTEGER NOT NULL
        );
        ",
    )
    .map_err(|e| format!("初始化家庭组表结构失败: {e}"))?;
    Ok(conn)
}

#[derive(Debug, Clone)]
struct MemberRow {
    id: String,
    group_id: String,
    role: String,
    display_name: String,
    email_hash: String,
    email_masked: String,
    gemini_share_pct: f64,
    claude_share_pct: f64,
    status: String,
    manual_lock_pools: String,
    joined_at: i64,
}

#[derive(Debug, Clone)]
struct WitnessRow {
    member_id: String,
    pool_key: String,
    remaining_pct: f64,
    reset_at: i64,
    #[allow(dead_code)]
    plan_tier: String,
    observed_at: i64,
}

#[derive(Debug, Clone)]
struct DeviceRow {
    member_id: String,
    device_id: String,
    device_name: String,
    platform: String,
    app_version: String,
    active_state: String,
    last_heartbeat_at: i64,
}

#[derive(Debug, Clone)]
struct PoolReconciled {
    available: bool,
    remaining_pct: Option<f64>,
    consumed_pct: f64,
    reset_at: Option<i64>,
    cycle_start_at: Option<i64>,
    witness_count: usize,
    manager_reset_at: Option<i64>,
}

fn auth_member(conn: &Connection, bearer: Option<&str>) -> Option<MemberRow> {
    let tok = bearer?.trim();
    if tok.is_empty() {
        return None;
    }
    let th = sha256_hex(tok);
    conn.query_row(
        "SELECT id, group_id, role, display_name, email_hash, email_masked, gemini_share_pct, claude_share_pct, status, manual_lock_pools, joined_at
         FROM family_members WHERE token_hash = ?1 AND status != 'revoked' LIMIT 1",
        params![th],
        |r| {
            Ok(MemberRow {
                id: r.get(0)?,
                group_id: r.get(1)?,
                role: r.get(2)?,
                display_name: r.get(3)?,
                email_hash: r.get(4)?,
                email_masked: r.get(5)?,
                gemini_share_pct: r.get(6)?,
                claude_share_pct: r.get(7)?,
                status: r.get(8)?,
                manual_lock_pools: r.get(9)?,
                joined_at: r.get(10)?,
            })
        },
    )
    .optional()
    .ok()
    .flatten()
}

fn insert_audit(
    conn: &Connection,
    group_id: &str,
    member_id: &str,
    kind: &str,
    severity: &str,
    summary: &str,
    detail: &Value,
) {
    let _ = conn.execute(
        "INSERT INTO family_audit_events (group_id, member_id, kind, severity, summary, detail_json, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![group_id, member_id, kind, severity, summary, detail.to_string(), now_sec()],
    );
}

fn reconcile_pool(
    witnesses: &[WitnessRow],
    members_by_id: &HashMap<String, MemberRow>,
    pool_key: &str,
    now: i64,
) -> PoolReconciled {
    #[derive(Clone)]
    struct Cand {
        is_manager: bool,
        remaining_pct: f64,
        reset_at: i64,
        observed_at: i64,
    }
    let mut cands: Vec<Cand> = Vec::new();
    for w in witnesses {
        if w.pool_key != pool_key || now - w.observed_at > WEEK_SECS {
            continue;
        }
        let Some(m) = members_by_id.get(&w.member_id) else {
            continue;
        };
        if m.status == "revoked" {
            continue;
        }
        let expired = w.reset_at > 0 && w.reset_at <= now;
        let eff_pct = if expired {
            100.0
        } else {
            w.remaining_pct.clamp(0.0, 100.0)
        };
        cands.push(Cand {
            is_manager: m.role == "manager",
            remaining_pct: round1(eff_pct),
            reset_at: if w.reset_at > now { w.reset_at } else { 0 },
            observed_at: w.observed_at,
        });
    }
    if cands.is_empty() {
        return PoolReconciled {
            available: false,
            remaining_pct: None,
            consumed_pct: 0.0,
            reset_at: None,
            cycle_start_at: None,
            witness_count: 0,
            manager_reset_at: None,
        };
    }
    cands.sort_by(|a, b| {
        b.observed_at
            .cmp(&a.observed_at)
            .then_with(|| b.is_manager.cmp(&a.is_manager))
    });
    let anchor = &cands[0];
    let same_window: Vec<&Cand> = if anchor.reset_at > 0 {
        cands
            .iter()
            .filter(|c| c.reset_at == 0 || (c.reset_at - anchor.reset_at).abs() <= 600)
            .collect()
    } else {
        cands.iter().collect()
    };
    let min_pct = same_window
        .iter()
        .fold(100.0_f64, |acc, c| acc.min(c.remaining_pct));
    let mgr_reset = cands
        .iter()
        .find(|c| c.is_manager && c.reset_at > 0)
        .map(|c| c.reset_at);
    let reset_at = mgr_reset.or(if anchor.reset_at > 0 {
        Some(anchor.reset_at)
    } else {
        None
    });
    let win_secs = if pool_key.ends_with("-5h") {
        5 * HOUR_SECS
    } else {
        WEEK_SECS
    };
    let cycle_start = reset_at
        .map(|r| ((r - win_secs) / HOUR_SECS) * HOUR_SECS)
        .unwrap_or(((now - win_secs) / HOUR_SECS) * HOUR_SECS);
    PoolReconciled {
        available: true,
        remaining_pct: Some(round1(min_pct)),
        consumed_pct: round1((100.0 - min_pct).max(0.0)),
        reset_at,
        cycle_start_at: Some(cycle_start),
        witness_count: same_window.len(),
        manager_reset_at: mgr_reset,
    }
}

fn eval_alignment(
    member_id: &str,
    role: &str,
    witnesses: &[WitnessRow],
    manager_reset_at: Option<i64>,
    now: i64,
) -> Value {
    if role == "manager" {
        return json!({ "status": "manager", "label": "管理员主池基准", "reset_diff_secs": 0 });
    }
    let own = witnesses
        .iter()
        .find(|w| w.member_id == member_id && w.pool_key == "gemini-7d" && w.reset_at > now);
    let Some(own) = own else {
        return json!({ "status": "pending", "label": "待采集共享池水位", "reset_diff_secs": null });
    };
    let Some(mgr) = manager_reset_at else {
        return json!({ "status": "pending", "label": "待管理员上报主池基准", "reset_diff_secs": null });
    };
    let diff = (own.reset_at - mgr).abs();
    if diff <= 600 {
        let label = if diff < 60 {
            "共享池已对齐 · 误差 <1m".to_string()
        } else {
            format!("共享池已对齐 · 误差 {}m", (diff as f64 / 60.0).round() as i64)
        };
        json!({ "status": "aligned", "label": label, "reset_diff_secs": diff })
    } else {
        json!({
            "status": "mismatch",
            "label": format!("重置时间偏差 {}m · 请核对账号", (diff as f64 / 60.0).round() as i64),
            "reset_diff_secs": diff
        })
    }
}

fn load_group_members(conn: &Connection, group_id: &str) -> Vec<MemberRow> {
    let mut stmt = match conn.prepare(
        "SELECT id, group_id, role, display_name, email_hash, email_masked, gemini_share_pct, claude_share_pct, status, manual_lock_pools, joined_at
         FROM family_members WHERE group_id = ?1 AND status != 'revoked'
         ORDER BY CASE WHEN role = 'manager' THEN 0 ELSE 1 END, created_at ASC",
    ) {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };
    let rows = match stmt.query_map(params![group_id], |r| {
        Ok(MemberRow {
            id: r.get(0)?,
            group_id: r.get(1)?,
            role: r.get(2)?,
            display_name: r.get(3)?,
            email_hash: r.get(4)?,
            email_masked: r.get(5)?,
            gemini_share_pct: r.get(6)?,
            claude_share_pct: r.get(7)?,
            status: r.get(8)?,
            manual_lock_pools: r.get(9)?,
            joined_at: r.get(10)?,
        })
    }) {
        Ok(it) => it,
        Err(_) => return Vec::new(),
    };
    rows.filter_map(|x| x.ok()).collect()
}

fn load_group_devices(conn: &Connection, group_id: &str) -> Vec<DeviceRow> {
    let mut stmt = match conn.prepare(
        "SELECT member_id, device_id, device_name, platform, app_version, active_state, last_heartbeat_at
         FROM family_devices WHERE group_id = ?1",
    ) {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };
    let rows = match stmt.query_map(params![group_id], |r| {
        Ok(DeviceRow {
            member_id: r.get(0)?,
            device_id: r.get(1)?,
            device_name: r.get(2)?,
            platform: r.get(3)?,
            app_version: r.get(4)?,
            active_state: r.get(5)?,
            last_heartbeat_at: r.get(6)?,
        })
    }) {
        Ok(it) => it,
        Err(_) => return Vec::new(),
    };
    rows.filter_map(|x| x.ok()).collect()
}

fn load_group_witnesses(conn: &Connection, group_id: &str) -> Vec<WitnessRow> {
    let mut stmt = match conn.prepare(
        "SELECT member_id, pool_key, remaining_pct, reset_at, plan_tier, observed_at
         FROM family_quota_witnesses WHERE group_id = ?1",
    ) {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };
    let rows = match stmt.query_map(params![group_id], |r| {
        Ok(WitnessRow {
            member_id: r.get(0)?,
            pool_key: r.get(1)?,
            remaining_pct: r.get(2)?,
            reset_at: r.get(3)?,
            plan_tier: r.get(4)?,
            observed_at: r.get(5)?,
        })
    }) {
        Ok(it) => it,
        Err(_) => return Vec::new(),
    };
    rows.filter_map(|x| x.ok()).collect()
}

pub fn create_group_in_db(db_path: &std::path::Path, body: &Value) -> Result<Value, (u16, String)> {
    let conn = open_family_db_at(db_path).map_err(|e| (500, e))?;
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("我的家庭组")
        .trim()
        .chars()
        .take(64)
        .collect::<String>();
    let manager_name = body
        .get("manager_name")
        .and_then(|v| v.as_str())
        .unwrap_or("管理员")
        .trim()
        .chars()
        .take(48)
        .collect::<String>();
    let email_hash = body
        .get("email_hash")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let email_masked = body
        .get("email_masked")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .chars()
        .take(64)
        .collect::<String>();
    let plan_tier = body
        .get("plan_tier")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .chars()
        .take(32)
        .collect::<String>();
    let rules = normalize_rules(body.get("rules").unwrap_or(&json!({})));
    let gem_share = body
        .get("gemini_share_pct")
        .and_then(|v| v.as_f64())
        .unwrap_or(100.0)
        .clamp(0.0, 100.0);
    let cla_share = body
        .get("claude_share_pct")
        .and_then(|v| v.as_f64())
        .unwrap_or(100.0)
        .clamp(0.0, 100.0);

    let ts = now_sec();
    let group_id = random_token("fam", 8);
    let member_id = random_token("mem", 8);
    let member_token = random_token("ghfm", 24);
    let token_hash = sha256_hex(&member_token);

    conn.execute(
        "INSERT INTO family_groups (id, name, manager_name, manager_email_masked, plan_tier, rules_json, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![group_id, name, manager_name, email_masked, plan_tier, rules.to_string(), ts, ts],
    )
    .map_err(|e| (500, format!("创建家庭组失败: {e}")))?;

    conn.execute(
        "INSERT INTO family_members (id, group_id, role, display_name, email_hash, email_masked, gemini_share_pct, claude_share_pct, status, manual_lock_pools, token_hash, joined_at, created_at, updated_at)
         VALUES (?1, ?2, 'manager', ?3, ?4, ?5, ?6, ?7, 'active', '[]', ?8, ?9, ?10, ?11)",
        params![member_id, group_id, manager_name, email_hash, email_masked, gem_share, cla_share, token_hash, ts, ts, ts],
    )
    .map_err(|e| (500, format!("创建管理员记录失败: {e}")))?;

    if let Some(dev_id) = body.get("device_id").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
        let _ = conn.execute(
            "INSERT OR REPLACE INTO family_devices (group_id, member_id, device_id, device_name, platform, app_version, active_state, last_heartbeat_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'verified', ?7, ?8)",
            params![
                group_id,
                member_id,
                dev_id,
                body.get("device_name").and_then(|v| v.as_str()).unwrap_or("主设备"),
                body.get("platform").and_then(|v| v.as_str()).unwrap_or(""),
                body.get("app_version").and_then(|v| v.as_str()).unwrap_or(""),
                ts,
                ts,
            ],
        );
    }

    insert_audit(
        &conn,
        &group_id,
        &member_id,
        "GROUP_CREATED",
        "info",
        &format!("管理员 {manager_name} 创建家庭组「{name}」"),
        &json!({}),
    );

    Ok(json!({
        "ok": true,
        "group_id": group_id,
        "member_id": member_id,
        "role": "manager",
        "member_token": member_token,
        "group": {
            "id": group_id,
            "name": name,
            "manager_name": manager_name,
            "manager_email_masked": email_masked,
            "plan_tier": plan_tier,
            "rules": rules,
        }
    }))
}

pub fn create_invite_in_db(
    db_path: &std::path::Path,
    bearer: Option<&str>,
    gid: &str,
    body: &Value,
    default_endpoint: &str,
) -> Result<Value, (u16, String)> {
    let conn = open_family_db_at(db_path).map_err(|e| (500, e))?;
    let mgr = auth_member(&conn, bearer).ok_or((401, "未授权或凭证无效".to_string()))?;
    if mgr.role != "manager" || mgr.group_id != gid {
        return Err((403, "仅管理员可生成成员邀请码".to_string()));
    }

    let cnt: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM family_members WHERE group_id = ?1 AND status != 'revoked'",
            params![gid],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let existing_mid = body
        .get("member_id")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if cnt >= 6 && existing_mid.is_none() {
        return Err((400, "Google 家庭组最多 6 个席位（1 管理员 + 5 成员）".to_string()));
    }

    let (g_name, mgr_name, mgr_email_masked, plan_tier): (String, String, String, String) = conn
        .query_row(
            "SELECT name, manager_name, manager_email_masked, plan_tier FROM family_groups WHERE id = ?1",
            params![gid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .map_err(|_| (404, "家庭组不存在".to_string()))?;

    let display_name = body
        .get("display_name")
        .and_then(|v| v.as_str())
        .unwrap_or("新成员")
        .trim()
        .chars()
        .take(48)
        .collect::<String>();
    let expected_email_hash = body
        .get("expected_email_hash")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let email_masked = body
        .get("email_masked")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .chars()
        .take(64)
        .collect::<String>();
    let gem_share = body
        .get("gemini_share_pct")
        .and_then(|v| v.as_f64())
        .unwrap_or(20.0)
        .clamp(0.0, 100.0);
    let cla_share = body
        .get("claude_share_pct")
        .and_then(|v| v.as_f64())
        .unwrap_or(20.0)
        .clamp(0.0, 100.0);
    let pending_join = if body.get("pending_join").and_then(|v| v.as_bool()).unwrap_or(false) {
        1
    } else {
        0
    };
    let ttl_hours = body
        .get("expires_hours")
        .and_then(|v| v.as_i64())
        .unwrap_or(72)
        .clamp(1, 720);

    let ts = now_sec();
    let member_id = match existing_mid {
        Some(mid) => mid,
        None => {
            let mid = random_token("mem", 8);
            conn.execute(
                "INSERT INTO family_members (id, group_id, role, display_name, email_hash, email_masked, gemini_share_pct, claude_share_pct, status, manual_lock_pools, token_hash, joined_at, created_at, updated_at)
                 VALUES (?1, ?2, 'member', ?3, ?4, ?5, ?6, ?7, 'pending_invite', '[]', '', 0, ?8, ?9)",
                params![mid, gid, display_name, expected_email_hash, email_masked, gem_share, cla_share, ts, ts],
            )
            .map_err(|e| (500, format!("创建成员席位失败: {e}")))?;
            mid
        }
    };

    let invite_token = random_token("ghinv", 18);
    let code_hash = sha256_hex(&invite_token);
    let expires_at = ts + ttl_hours * HOUR_SECS;
    conn.execute(
        "INSERT INTO family_invites (code_hash, group_id, member_id, expected_email_hash, pending_join, expires_at, used_at, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7)",
        params![code_hash, gid, member_id, expected_email_hash, pending_join, expires_at, ts],
    )
    .map_err(|e| (500, format!("写入邀请码失败: {e}")))?;

    let witnesses = load_group_witnesses(&conn, gid);
    let mut pool_hint = serde_json::Map::new();
    for w in witnesses.iter().filter(|w| w.member_id == mgr.id) {
        pool_hint.insert(
            w.pool_key.clone(),
            json!({ "remaining_pct": w.remaining_pct, "reset_at": w.reset_at }),
        );
    }

    let endpoint = body
        .get("public_endpoint")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default_endpoint.trim_end_matches('/').to_string());

    let mut payload = json!({
        "v": 1,
        "e": endpoint,
        "g": gid,
        "gn": g_name,
        "mn": mgr_name,
        "me": mgr_email_masked,
        "pt": plan_tier,
        "dn": display_name,
        "t": invite_token,
    });
    if !expected_email_hash.is_empty() {
        payload["eh"] = json!(expected_email_hash);
    }
    if pending_join == 1 {
        payload["pj"] = json!(1);
    }
    if !pool_hint.is_empty() {
        payload["ph"] = Value::Object(pool_hint);
    }
    let encoded = URL_SAFE_NO_PAD.encode(payload.to_string().as_bytes());
    let invite_code = format!("GHFAM1.{encoded}");

    Ok(json!({
        "ok": true,
        "member_id": member_id,
        "invite_code": invite_code,
        "expires_at": expires_at,
    }))
}

pub fn join_group_in_db(db_path: &std::path::Path, body: &Value) -> Result<Value, (u16, String)> {
    let conn = open_family_db_at(db_path).map_err(|e| (500, e))?;
    let invite_token = body
        .get("invite_token")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if invite_token.is_empty() {
        return Err((400, "缺少邀请令牌".to_string()));
    }
    let code_hash = sha256_hex(invite_token);
    let ts = now_sec();
    let inv: Option<(String, String, String, i64, i64, i64)> = conn
        .query_row(
            "SELECT group_id, member_id, expected_email_hash, pending_join, expires_at, used_at
             FROM family_invites WHERE code_hash = ?1 LIMIT 1",
            params![code_hash],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )
        .optional()
        .map_err(|e| (500, format!("{e}")))?;

    let Some((gid, mid, expected_eh, pending_join, expires_at, used_at)) = inv else {
        return Err((404, "邀请码无效或不存在".to_string()));
    };
    if used_at > 0 {
        return Err((409, "该一次性邀请码已被使用，请联系管理员重新生成".to_string()));
    }
    if expires_at > 0 && ts > expires_at {
        return Err((410, "邀请码已过期，请联系管理员重新生成".to_string()));
    }

    let email_hash = body
        .get("email_hash")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let email_masked = body
        .get("email_masked")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .chars()
        .take(64)
        .collect::<String>();
    if !expected_eh.is_empty() && !email_hash.is_empty() && expected_eh != email_hash {
        return Err((403, "当前选择的账号与管理员预填的家庭组邮箱不匹配".to_string()));
    }

    let (g_name, mgr_name, mgr_email_masked): (String, String, String) = conn
        .query_row(
            "SELECT name, manager_name, manager_email_masked FROM family_groups WHERE id = ?1",
            params![gid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(|_| (404, "家庭组不存在".to_string()))?;

    let (orig_name, role, orig_eh, orig_em): (String, String, String, String) = conn
        .query_row(
            "SELECT display_name, role, email_hash, email_masked FROM family_members WHERE id = ?1",
            params![mid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .map_err(|_| (404, "成员席位不存在".to_string()))?;

    let final_name = body
        .get("display_name")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().chars().take(48).collect::<String>())
        .filter(|s| !s.is_empty())
        .unwrap_or(orig_name);
    let final_eh = if !email_hash.is_empty() {
        email_hash
    } else if !expected_eh.is_empty() {
        expected_eh
    } else {
        orig_eh
    };
    let final_em = if !email_masked.is_empty() {
        email_masked
    } else {
        orig_em
    };

    let member_token = random_token("ghfm", 24);
    let token_hash = sha256_hex(&member_token);
    let dev_id = body
        .get("device_id")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().chars().take(64).collect::<String>())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| random_token("dev", 6));

    conn.execute(
        "UPDATE family_invites SET used_at = ?1 WHERE code_hash = ?2",
        params![ts, code_hash],
    )
    .map_err(|e| (500, format!("{e}")))?;

    conn.execute(
        "UPDATE family_members SET display_name = ?1, email_hash = ?2, email_masked = ?3, status = 'active', token_hash = ?4, joined_at = ?5, updated_at = ?6 WHERE id = ?7",
        params![final_name, final_eh, final_em, token_hash, ts, ts, mid],
    )
    .map_err(|e| (500, format!("{e}")))?;

    let _ = conn.execute(
        "INSERT OR REPLACE INTO family_devices (group_id, member_id, device_id, device_name, platform, app_version, active_state, last_heartbeat_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            gid,
            mid,
            dev_id,
            body.get("device_name").and_then(|v| v.as_str()).unwrap_or("成员设备"),
            body.get("platform").and_then(|v| v.as_str()).unwrap_or(""),
            body.get("app_version").and_then(|v| v.as_str()).unwrap_or(""),
            if pending_join == 1 { "pending_join" } else { "verified" },
            ts,
            ts,
        ],
    );

    insert_audit(
        &conn,
        &gid,
        &mid,
        "MEMBER_JOINED",
        "info",
        &format!("成员 {final_name}（{}）完成自助绑定入组", if final_em.is_empty() { "未公开邮箱" } else { &final_em }),
        &json!({}),
    );

    Ok(json!({
        "ok": true,
        "group_id": gid,
        "group_name": g_name,
        "manager_name": mgr_name,
        "manager_email_masked": mgr_email_masked,
        "member_id": mid,
        "role": role,
        "display_name": final_name,
        "member_token": member_token,
        "joined_at": ts,
    }))
}

pub fn compute_board_in_db(
    db_path: &std::path::Path,
    bearer: Option<&str>,
) -> Result<Value, (u16, String)> {
    let conn = open_family_db_at(db_path).map_err(|e| (500, e))?;
    let viewer = auth_member(&conn, bearer).ok_or((401, "未授权或凭证无效".to_string()))?;
    compute_board_with_conn(&conn, &viewer)
}

fn compute_board_with_conn(conn: &Connection, viewer: &MemberRow) -> Result<Value, (u16, String)> {
    let now = now_sec();
    let gid = &viewer.group_id;
    let (g_name, mgr_name, mgr_email_masked, plan_tier, rules_str): (String, String, String, String, String) = conn
        .query_row(
            "SELECT name, manager_name, manager_email_masked, plan_tier, rules_json FROM family_groups WHERE id = ?1",
            params![gid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .map_err(|_| (404, "家庭组不存在".to_string()))?;
    let rules_raw: Value = serde_json::from_str(&rules_str).unwrap_or_else(|_| json!({}));
    let rules = normalize_rules(&rules_raw);

    let members = load_group_members(conn, gid);
    let devices = load_group_devices(conn, gid);
    let witnesses = load_group_witnesses(conn, gid);
    let members_by_id: HashMap<String, MemberRow> =
        members.iter().map(|m| (m.id.clone(), m.clone())).collect();

    let g7 = reconcile_pool(&witnesses, &members_by_id, "gemini-7d", now);
    let g5 = reconcile_pool(&witnesses, &members_by_id, "gemini-5h", now);
    let c7 = reconcile_pool(&witnesses, &members_by_id, "3p-7d", now);
    let c5 = reconcile_pool(&witnesses, &members_by_id, "3p-5h", now);

    let g_start = g7
        .cycle_start_at
        .unwrap_or(((now - WEEK_SECS) / HOUR_SECS) * HOUR_SECS);
    let c_start = c7
        .cycle_start_at
        .unwrap_or(((now - WEEK_SECS) / HOUR_SECS) * HOUR_SECS);
    let earliest = g_start.min(c_start);

    #[derive(Default)]
    struct Agg {
        g_usd: f64,
        c_usd: f64,
        g_tok: u64,
        c_tok: u64,
        g_req: u64,
        c_req: u64,
    }
    let mut agg: HashMap<String, Agg> = HashMap::new();
    for m in &members {
        agg.insert(m.id.clone(), Agg::default());
    }
    let mut total_g_usd = 0.0_f64;
    let mut total_c_usd = 0.0_f64;

    if let Ok(mut stmt) = conn.prepare(
        "SELECT member_id, hour_ts, pool, requests, input_tokens, output_tokens, cache_read_tokens, cost_usd
         FROM family_usage_buckets WHERE group_id = ?1 AND hour_ts >= ?2",
    ) {
        if let Ok(rows) = stmt.query_map(params![gid, earliest], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?.max(0) as u64,
                (r.get::<_, i64>(4)?.max(0) + r.get::<_, i64>(5)?.max(0) + r.get::<_, i64>(6)?.max(0)) as u64,
                r.get::<_, f64>(7)?.max(0.0),
            ))
        }) {
            for item in rows.flatten() {
                let (mid, hts, pool, reqs, toks, usd) = item;
                if let Some(a) = agg.get_mut(&mid) {
                    if pool == "third_party" {
                        if hts >= c_start {
                            a.c_usd += usd;
                            a.c_tok += toks;
                            a.c_req += reqs;
                            total_c_usd += usd;
                        }
                    } else if hts >= g_start {
                        a.g_usd += usd;
                        a.g_tok += toks;
                        a.g_req += reqs;
                        total_g_usd += usd;
                    }
                }
            }
        }
    }

    // Load solo-rate samples (last 30d)
    #[derive(Clone)]
    struct SoloRow {
        member_id: String,
        pool: String,
        usd_per_pct: f64,
    }
    let mut solo_rows: Vec<SoloRow> = Vec::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT member_id, pool, usd_per_pct FROM family_solo_samples WHERE group_id = ?1 AND detected_at >= ?2 ORDER BY detected_at DESC LIMIT 120",
    ) {
        if let Ok(rows) = stmt.query_map(params![gid, now - 30 * DAY_SECS], |r| {
            Ok(SoloRow {
                member_id: r.get(0)?,
                pool: r.get(1)?,
                usd_per_pct: r.get(2)?,
            })
        }) {
            solo_rows = rows.filter_map(|x| x.ok()).collect();
        }
    }
    let g_usd_per_pct = median(
        solo_rows
            .iter()
            .filter(|r| r.pool != "third_party")
            .map(|r| r.usd_per_pct)
            .collect(),
    );
    let c_usd_per_pct = median(
        solo_rows
            .iter()
            .filter(|r| r.pool == "third_party")
            .map(|r| r.usd_per_pct)
            .collect(),
    );
    let bh_thresh = rules["blackhole_drop_pct"].as_f64().unwrap_or(5.0);

    let calc_bh = |p: &PoolReconciled, rep_usd: f64, cal: f64| -> (f64, f64, bool) {
        if !p.available || p.consumed_pct < 3.0 {
            return (0.0, round1(p.consumed_pct), false);
        }
        if cal > 0.15 {
            let attr = (rep_usd / cal).min(p.consumed_pct);
            let gap = (p.consumed_pct - attr).max(0.0);
            return (round1(gap), round1(attr), gap >= bh_thresh);
        }
        let floor_usd = (p.consumed_pct * 0.08).max(0.8);
        if rep_usd < floor_usd && p.consumed_pct >= 12.0 {
            let attr = ((rep_usd / floor_usd) * p.consumed_pct).min(p.consumed_pct);
            let gap = (p.consumed_pct - attr).max(0.0);
            return (round1(gap), round1(attr), gap >= bh_thresh);
        }
        (0.0, round1(p.consumed_pct), false)
    };
    let (g_unattr, g_attr, g_gap_warn) = calc_bh(&g7, total_g_usd, g_usd_per_pct);
    let (c_unattr, c_attr, c_gap_warn) = calc_bh(&c7, total_c_usd, c_usd_per_pct);

    let endgame_enabled = rules["endgame_reclaim_enabled"].as_bool().unwrap_or(false);
    let endgame_hrs = rules["endgame_reclaim_hours"].as_i64().unwrap_or(24);
    let endgame_min_pct = rules["endgame_reclaim_min_remaining_pct"]
        .as_f64()
        .unwrap_or(20.0);
    let is_endgame = |p: &PoolReconciled| -> bool {
        if !endgame_enabled || !p.available {
            return false;
        }
        let Some(r) = p.reset_at else {
            return false;
        };
        let left = r - now;
        left > 0
            && left <= endgame_hrs * HOUR_SECS
            && p.remaining_pct.unwrap_or(0.0) >= endgame_min_pct
    };
    let g_endgame = is_endgame(&g7);
    let c_endgame = is_endgame(&c7);
    let policy_mode = rules["policy_mode"].as_str().unwrap_or("warn_only");
    let offline_hrs = rules["offline_alert_hours"].as_i64().unwrap_or(24);

    let mut member_views: Vec<Value> = Vec::new();
    let mut self_lock_pools: Vec<String> = Vec::new();
    let mut self_lock_reason = String::new();

    for m in &members {
        let a = agg.get(&m.id).unwrap();
        let devs: Vec<&DeviceRow> = devices.iter().filter(|d| d.member_id == m.id).collect();
        let latest_hb = devs.iter().map(|d| d.last_heartbeat_at).max().unwrap_or(0);
        let online_devs: Vec<&&DeviceRow> = devs
            .iter()
            .filter(|d| now - d.last_heartbeat_at <= 600)
            .collect();
        let active_state = if let Some(first) = online_devs.first() {
            first.active_state.as_str()
        } else if latest_hb > 0 {
            "offline"
        } else {
            "never_seen"
        };

        let g_used_pct = if total_g_usd > 0.0 && g_attr > 0.0 {
            round1((a.g_usd / total_g_usd) * g_attr)
        } else {
            0.0
        };
        let c_used_pct = if total_c_usd > 0.0 && c_attr > 0.0 {
            round1((a.c_usd / total_c_usd) * c_attr)
        } else {
            0.0
        };

        let g_prog = if m.gemini_share_pct > 0.0 {
            round1((g_used_pct / m.gemini_share_pct) * 100.0)
        } else if g_used_pct > 0.0 {
            999.0
        } else {
            0.0
        };
        let c_prog = if m.claude_share_pct > 0.0 {
            round1((c_used_pct / m.claude_share_pct) * 100.0)
        } else if c_used_pct > 0.0 {
            999.0
        } else {
            0.0
        };

        let manual_locked: Vec<String> =
            serde_json::from_str(&m.manual_lock_pools).unwrap_or_default();
        let mut locked_set: HashSet<String> = HashSet::new();
        let mut lock_reason = String::new();
        if m.role != "manager" {
            if m.status == "locked" {
                locked_set.insert("gemini".to_string());
                locked_set.insert("third_party".to_string());
                lock_reason = "管理员已手动冻结该成员".to_string();
            } else {
                for p in &manual_locked {
                    locked_set.insert(p.clone());
                }
                if policy_mode == "auto_lock" {
                    if !g_endgame && g_prog >= 100.0 {
                        locked_set.insert("gemini".to_string());
                        lock_reason = format!(
                            "Gemini 周份额已用满 ({g_used_pct}% / {}%)",
                            m.gemini_share_pct
                        );
                    }
                    if !c_endgame && c_prog >= 100.0 {
                        locked_set.insert("third_party".to_string());
                        if lock_reason.is_empty() {
                            lock_reason = format!(
                                "Claude 周份额已用满 ({c_used_pct}% / {}%)",
                                m.claude_share_pct
                            );
                        } else {
                            lock_reason.push_str("；Claude 周份额已用满");
                        }
                    }
                }
            }
        }
        let mut locked_pools: Vec<String> = locked_set.into_iter().collect();
        locked_pools.sort();

        if m.id == viewer.id {
            self_lock_pools = locked_pools.clone();
            self_lock_reason = lock_reason.clone();
        }

        let alignment = eval_alignment(&m.id, &m.role, &witnesses, g7.manager_reset_at, now);
        let offline_alert = m.status == "active"
            && m.role != "manager"
            && latest_hb > 0
            && now - latest_hb >= offline_hrs * HOUR_SECS;

        member_views.push(json!({
            "id": m.id,
            "role": m.role,
            "display_name": m.display_name,
            "email_masked": m.email_masked,
            "has_bound_email": !m.email_hash.is_empty(),
            "status": m.status,
            "joined_at": m.joined_at,
            "gemini_share_pct": m.gemini_share_pct,
            "claude_share_pct": m.claude_share_pct,
            "gemini_used_pool_pct": g_used_pct,
            "claude_used_pool_pct": c_used_pct,
            "gemini_share_progress_pct": g_prog,
            "claude_share_progress_pct": c_prog,
            "gemini_usd": round2(a.g_usd),
            "claude_usd": round2(a.c_usd),
            "total_usd": round2(a.g_usd + a.c_usd),
            "gemini_tokens": a.g_tok,
            "claude_tokens": a.c_tok,
            "total_tokens": a.g_tok + a.c_tok,
            "requests": a.g_req + a.c_req,
            "device_count": devs.len(),
            "online_device_count": online_devs.len(),
            "devices": devs.iter().map(|d| json!({
                "device_id": d.device_id,
                "device_name": d.device_name,
                "platform": d.platform,
                "app_version": d.app_version,
                "active_state": d.active_state,
                "last_heartbeat_at": d.last_heartbeat_at,
            })).collect::<Vec<_>>(),
            "active_state": active_state,
            "last_heartbeat_at": latest_hb,
            "offline_alert": offline_alert,
            "alignment": alignment,
            "locked_pools": locked_pools,
            "lock_reason": lock_reason,
            "manual_lock_pools": manual_locked,
        }));
    }

    let mut out = json!({
        "ok": true,
        "server_time": now,
        "group": {
            "id": gid,
            "name": g_name,
            "manager_name": mgr_name,
            "manager_email_masked": mgr_email_masked,
            "plan_tier": plan_tier,
            "rules": rules,
        },
        "pools": {
            "gemini_7d": {
                "available": g7.available,
                "remaining_pct": g7.remaining_pct,
                "consumed_pct": g7.consumed_pct,
                "reset_at": g7.reset_at,
                "cycle_start_at": g7.cycle_start_at,
                "witness_count": g7.witness_count,
                "reported_usd": round2(total_g_usd),
                "unattributed_pct": g_unattr,
                "attributed_pct": g_attr,
                "gap_warning": g_gap_warn,
                "endgame_reclaim_active": g_endgame,
            },
            "gemini_5h": {
                "available": g5.available,
                "remaining_pct": g5.remaining_pct,
                "consumed_pct": g5.consumed_pct,
                "reset_at": g5.reset_at,
                "witness_count": g5.witness_count,
            },
            "claude_7d": {
                "available": c7.available,
                "remaining_pct": c7.remaining_pct,
                "consumed_pct": c7.consumed_pct,
                "reset_at": c7.reset_at,
                "cycle_start_at": c7.cycle_start_at,
                "witness_count": c7.witness_count,
                "reported_usd": round2(total_c_usd),
                "unattributed_pct": c_unattr,
                "attributed_pct": c_attr,
                "gap_warning": c_gap_warn,
                "endgame_reclaim_active": c_endgame,
            },
            "claude_5h": {
                "available": c5.available,
                "remaining_pct": c5.remaining_pct,
                "consumed_pct": c5.consumed_pct,
                "reset_at": c5.reset_at,
                "witness_count": c5.witness_count,
            },
        },
        "members": member_views,
        "self_member_id": viewer.id,
        "self_role": viewer.role,
        "my_lock_state": {
            "locked_pools": self_lock_pools,
            "reason": self_lock_reason,
            "gemini_reset_at": g7.reset_at,
            "claude_reset_at": c7.reset_at,
            "endgame_reclaim_active": g_endgame || c_endgame,
            "updated_at": now,
        }
    });

    if viewer.role == "manager" {
        let mut drops: Vec<Value> = Vec::new();
        let mut corr: HashMap<String, (String, u32, u32, u32, u32)> = HashMap::new();
        if let Ok(mut stmt) = conn.prepare(
            "SELECT id, pool, drop_pct, remaining_pct, reported_usd, expected_floor_usd, member_states_json, detected_at
             FROM family_drop_snapshots WHERE group_id = ?1 AND detected_at >= ?2 ORDER BY detected_at DESC LIMIT 30",
        ) {
            if let Ok(rows) = stmt.query_map(params![gid, now - 14 * DAY_SECS], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, f64>(2)?,
                    r.get::<_, f64>(3)?,
                    r.get::<_, f64>(4)?,
                    r.get::<_, f64>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, i64>(7)?,
                ))
            }) {
                for (id, pool, dp, rp, rep_u, floor_u, st_json, det_at) in rows.flatten() {
                    let states: Value = serde_json::from_str(&st_json).unwrap_or_else(|_| json!([]));
                    if let Some(arr) = states.as_array() {
                        for st in arr {
                            let Some(mid) = st.get("member_id").and_then(|v| v.as_str()) else {
                                continue;
                            };
                            let dn = st
                                .get("display_name")
                                .and_then(|v| v.as_str())
                                .unwrap_or(mid);
                            let s = st.get("state").and_then(|v| v.as_str()).unwrap_or("");
                            let entry = corr
                                .entry(mid.to_string())
                                .or_insert_with(|| (dn.to_string(), 0, 0, 0, 0));
                            entry.1 += 1;
                            if s != "reported" {
                                entry.2 += 1;
                                if s == "offline" || s == "never_seen" {
                                    entry.3 += 1;
                                } else if s == "other_account" {
                                    entry.4 += 1;
                                }
                            }
                        }
                    }
                    if drops.len() < 15 {
                        drops.push(json!({
                            "id": id,
                            "pool": pool,
                            "drop_pct": round1(dp),
                            "remaining_pct": round1(rp),
                            "reported_usd": round2(rep_u),
                            "expected_floor_usd": round2(floor_u),
                            "member_states": states,
                            "detected_at": det_at,
                        }));
                    }
                }
            }
        }
        let mut suspects: Vec<Value> = corr
            .into_iter()
            .map(|(mid, (dn, total, hits, off_hits, other_hits))| {
                let ratio = if total > 0 {
                    round1((hits as f64 / total as f64) * 100.0)
                } else {
                    0.0
                };
                json!({
                    "member_id": mid,
                    "display_name": dn,
                    "total_drops": total,
                    "suspect_hits": hits,
                    "offline_hits": off_hits,
                    "other_account_hits": other_hits,
                    "hit_ratio_pct": ratio,
                })
            })
            .collect();
        suspects.sort_by(|a, b| {
            b["suspect_hits"]
                .as_u64()
                .cmp(&a["suspect_hits"].as_u64())
                .then_with(|| {
                    b["hit_ratio_pct"]
                        .as_f64()
                        .partial_cmp(&a["hit_ratio_pct"].as_f64())
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        });

        let solo_warn_ratio = rules["solo_rate_warn_ratio"].as_f64().unwrap_or(0.65);
        let mut solo_audit: Vec<Value> = Vec::new();
        for pool_key in ["gemini", "third_party"] {
            let pool_rows: Vec<&SoloRow> = solo_rows
                .iter()
                .filter(|r| {
                    if pool_key == "third_party" {
                        r.pool == "third_party"
                    } else {
                        r.pool != "third_party"
                    }
                })
                .collect();
            let mut by_m: HashMap<String, Vec<f64>> = HashMap::new();
            for r in &pool_rows {
                by_m.entry(r.member_id.clone())
                    .or_default()
                    .push(r.usd_per_pct);
            }
            for (mid, vals) in by_m {
                let peer_vals: Vec<f64> = pool_rows
                    .iter()
                    .filter(|r| r.member_id != mid)
                    .map(|r| r.usd_per_pct)
                    .collect();
                let own_med = median(vals.clone());
                let peer_med = if peer_vals.len() >= 2 {
                    Some(median(peer_vals))
                } else {
                    None
                };
                let ratio = peer_med
                    .filter(|&pm| pm > 0.15)
                    .map(|pm| round2(own_med / pm));
                let flagged = vals.len() >= 2
                    && ratio.map(|r| r < solo_warn_ratio).unwrap_or(false);
                let dn = members_by_id
                    .get(&mid)
                    .map(|m| m.display_name.clone())
                    .unwrap_or_else(|| mid.clone());
                solo_audit.push(json!({
                    "member_id": mid,
                    "display_name": dn,
                    "pool": pool_key,
                    "samples": vals.len(),
                    "usd_per_pct": round2(own_med),
                    "peer_usd_per_pct": peer_med.map(round2),
                    "ratio": ratio,
                    "flagged": flagged,
                }));
            }
        }

        let mut events: Vec<Value> = Vec::new();
        if let Ok(mut stmt) = conn.prepare(
            "SELECT id, member_id, kind, severity, summary, created_at FROM family_audit_events WHERE group_id = ?1 ORDER BY created_at DESC LIMIT 40",
        ) {
            if let Ok(rows) = stmt.query_map(params![gid], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, i64>(5)?,
                ))
            }) {
                for (id, mid, kind, sev, summary, cat) in rows.flatten() {
                    let dn = members_by_id
                        .get(&mid)
                        .map(|m| m.display_name.clone())
                        .unwrap_or_default();
                    events.push(json!({
                        "id": id,
                        "member_id": mid,
                        "display_name": dn,
                        "kind": kind,
                        "severity": sev,
                        "summary": summary,
                        "created_at": cat,
                    }));
                }
            }
        }

        out["audit"] = json!({
            "drop_snapshots": drops,
            "blackhole_suspects": suspects,
            "solo_rate_audit": solo_audit,
            "recent_events": events,
        });
    }

    Ok(out)
}

pub fn ingest_report_in_db(
    db_path: &std::path::Path,
    bearer: Option<&str>,
    body: &Value,
) -> Result<(Value, Vec<(String, String, String)>), (u16, String)> {
    let conn = open_family_db_at(db_path).map_err(|e| (500, e))?;
    let member = auth_member(&conn, bearer).ok_or((401, "未授权或凭证无效".to_string()))?;
    let ts = now_sec();
    let dev_id = body
        .get("device_id")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().chars().take(64).collect::<String>())
        .filter(|s| !s.is_empty())
        .ok_or((400, "缺少 device_id".to_string()))?;

    let (g_name, rules_str): (String, String) = conn
        .query_row(
            "SELECT name, rules_json FROM family_groups WHERE id = ?1",
            params![member.group_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|_| (404, "家庭组不存在".to_string()))?;
    let rules = normalize_rules(&serde_json::from_str(&rules_str).unwrap_or_else(|_| json!({})));
    let webhook_url = rules["webhook_url"].as_str().unwrap_or("").to_string();
    let mut webhooks_to_send: Vec<(String, String, String)> = Vec::new();

    let rep_eh = body
        .get("email_hash")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let active_state = body
        .get("active_state")
        .and_then(|v| v.as_str())
        .unwrap_or("verified");
    let email_matches =
        member.email_hash.is_empty() || rep_eh.is_empty() || member.email_hash == rep_eh;

    let _ = conn.execute(
        "INSERT INTO family_devices (group_id, member_id, device_id, device_name, platform, app_version, active_state, last_heartbeat_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(group_id, member_id, device_id) DO UPDATE SET
           device_name = excluded.device_name,
           platform = excluded.platform,
           app_version = excluded.app_version,
           active_state = excluded.active_state,
           last_heartbeat_at = excluded.last_heartbeat_at,
           updated_at = excluded.updated_at",
        params![
            member.group_id,
            member.id,
            dev_id,
            body.get("device_name").and_then(|v| v.as_str()).unwrap_or(""),
            body.get("platform").and_then(|v| v.as_str()).unwrap_or(""),
            body.get("app_version").and_then(|v| v.as_str()).unwrap_or(""),
            if email_matches { active_state } else { "other_account" },
            ts,
            ts,
        ],
    );

    let join_hour_floor = if member.joined_at > 0 {
        (member.joined_at / HOUR_SECS) * HOUR_SECS
    } else {
        0
    };
    let mut accepted = 0usize;
    let mut wipe_detected = false;

    if email_matches {
        if let Some(buckets) = body.get("buckets").and_then(|v| v.as_array()) {
            for b in buckets.iter().take(500) {
                let raw_hts = b.get("hour_ts").and_then(|v| v.as_i64()).unwrap_or(0);
                let hts = (raw_hts / HOUR_SECS) * HOUR_SECS;
                let model = b
                    .get("model")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .chars()
                    .take(80)
                    .collect::<String>();
                if hts <= 0 || model.is_empty() || hts < join_hour_floor {
                    continue;
                }
                let pool = match b.get("pool").and_then(|v| v.as_str()) {
                    Some("third_party") => "third_party",
                    _ => crate::usage_tracker::classify_model_quota_pool(&model),
                };
                let reqs = b.get("requests").and_then(|v| v.as_i64()).unwrap_or(0).max(0);
                let in_tok = b.get("input_tokens").and_then(|v| v.as_i64()).unwrap_or(0).max(0);
                let out_tok = b.get("output_tokens").and_then(|v| v.as_i64()).unwrap_or(0).max(0);
                let cache_tok = b
                    .get("cache_read_tokens")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0)
                    .max(0);
                let cost = b.get("cost_usd").and_then(|v| v.as_f64()).unwrap_or(0.0).max(0.0);

                if let Ok(Some((prev_in, prev_out, prev_cost))) = conn
                    .query_row(
                        "SELECT input_tokens, output_tokens, cost_usd FROM family_usage_buckets
                         WHERE group_id = ?1 AND member_id = ?2 AND device_id = ?3 AND hour_ts = ?4 AND model = ?5",
                        params![member.group_id, member.id, dev_id, hts, model],
                        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, f64>(2)?)),
                    )
                    .optional()
                {
                    let prev_tok = prev_in + prev_out;
                    let next_tok = in_tok + out_tok;
                    if (prev_tok > 1000 && (next_tok as f64) < (prev_tok as f64) * 0.85)
                        || (prev_cost > 0.05 && cost < prev_cost * 0.85)
                    {
                        wipe_detected = true;
                    }
                }

                let _ = conn.execute(
                    "INSERT INTO family_usage_buckets (group_id, member_id, device_id, hour_ts, model, pool, requests, input_tokens, output_tokens, cache_read_tokens, cost_usd, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                     ON CONFLICT(group_id, member_id, device_id, hour_ts, model) DO UPDATE SET
                       requests = MAX(requests, excluded.requests),
                       input_tokens = MAX(input_tokens, excluded.input_tokens),
                       output_tokens = MAX(output_tokens, excluded.output_tokens),
                       cache_read_tokens = MAX(cache_read_tokens, excluded.cache_read_tokens),
                       cost_usd = MAX(cost_usd, excluded.cost_usd),
                       updated_at = excluded.updated_at",
                    params![member.group_id, member.id, dev_id, hts, model, pool, reqs, in_tok, out_tok, cache_tok, cost, ts],
                );
                accepted += 1;
            }
        }

        if let Some(witnesses) = body.get("witnesses").and_then(|v| v.as_array()) {
            for w in witnesses.iter().take(12) {
                let pk = w.get("pool_key").and_then(|v| v.as_str()).unwrap_or("");
                if !matches!(pk, "gemini-5h" | "gemini-7d" | "3p-5h" | "3p-7d") {
                    continue;
                }
                let Some(pct) = w.get("remaining_pct").and_then(|v| v.as_f64()) else {
                    continue;
                };
                if !pct.is_finite() {
                    continue;
                }
                let reset_at = w.get("reset_at").and_then(|v| v.as_i64()).unwrap_or(0).max(0);
                let pt = w.get("plan_tier").and_then(|v| v.as_str()).unwrap_or("");
                let _ = conn.execute(
                    "INSERT INTO family_quota_witnesses (group_id, member_id, pool_key, remaining_pct, reset_at, plan_tier, observed_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                     ON CONFLICT(group_id, member_id, pool_key) DO UPDATE SET
                       remaining_pct = excluded.remaining_pct,
                       reset_at = excluded.reset_at,
                       plan_tier = CASE WHEN excluded.plan_tier != '' THEN excluded.plan_tier ELSE plan_tier END,
                       observed_at = excluded.observed_at",
                    params![member.group_id, member.id, pk, pct.clamp(0.0, 100.0), reset_at, pt, ts],
                );
                if member.role == "manager" && !pt.is_empty() {
                    let _ = conn.execute(
                        "UPDATE family_groups SET plan_tier = ?1, updated_at = ?2 WHERE id = ?3",
                        params![pt, ts, member.group_id],
                    );
                }
            }
        }
    }

    if wipe_detected {
        let msg = format!(
            "检测到成员 {}（设备 {dev_id}）上报的小时桶数值低于云端高水位，已由服务端 MAX() 锁拦截回退",
            member.display_name
        );
        insert_audit(&conn, &member.group_id, &member.id, "WIPE_ATTEMPT", "high", &msg, &json!({ "device_id": dev_id }));
        if !webhook_url.is_empty() {
            webhooks_to_send.push((webhook_url.clone(), format!("GravityHub 防篡改告警 · {g_name}"), msg));
        }
    }

    // Drop snapshot & solo-rate calibration pass
    let members = load_group_members(&conn, &member.group_id);
    let members_by_id: HashMap<String, MemberRow> =
        members.iter().map(|m| (m.id.clone(), m.clone())).collect();
    let devices = load_group_devices(&conn, &member.group_id);
    let witnesses = load_group_witnesses(&conn, &member.group_id);
    let bh_thresh = rules["blackhole_drop_pct"].as_f64().unwrap_or(5.0);

    for (pool, pool_key) in [("gemini", "gemini-7d"), ("third_party", "3p-7d")] {
        let info = reconcile_pool(&witnesses, &members_by_id, pool_key, ts);
        let Some(cur_rem) = info.remaining_pct else {
            continue;
        };
        let cycle_start = info
            .cycle_start_at
            .unwrap_or(((ts - WEEK_SECS) / HOUR_SECS) * HOUR_SECS);
        let (cur_usd, cur_toks): (f64, i64) = conn
            .query_row(
                "SELECT COALESCE(SUM(cost_usd), 0.0), COALESCE(SUM(input_tokens + output_tokens + cache_read_tokens), 0)
                 FROM family_usage_buckets WHERE group_id = ?1 AND pool = ?2 AND hour_ts >= ?3",
                params![member.group_id, pool, cycle_start],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap_or((0.0, 0));

        let prev_wm: Option<(f64, i64, f64, i64, i64)> = conn
            .query_row(
                "SELECT last_remaining_pct, last_reset_at, last_reported_usd, last_reported_tokens, updated_at
                 FROM family_pool_watermarks WHERE group_id = ?1 AND pool = ?2",
                params![member.group_id, pool],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()
            .ok()
            .flatten();

        let same_reset = prev_wm
            .as_ref()
            .and_then(|wm| info.reset_at.map(|r| wm.1 > 0 && (wm.1 - r).abs() <= 600))
            .unwrap_or(false);

        if let Some((prev_rem, _, prev_usd, prev_toks, prev_upd)) = prev_wm {
            if same_reset {
                let drop_pct = prev_rem - cur_rem;
                let delta_usd = (cur_usd - prev_usd).max(0.0);
                let delta_toks = (cur_toks - prev_toks).max(0);
                if drop_pct >= bh_thresh {
                    let floor_usd = (drop_pct * 0.08).max(0.5);
                    let mut reported_set: HashSet<String> = HashSet::new();
                    if let Ok(mut stmt) = conn.prepare(
                        "SELECT DISTINCT member_id FROM family_usage_buckets WHERE group_id = ?1 AND pool = ?2 AND updated_at >= ?3",
                    ) {
                        if let Ok(rows) = stmt.query_map(
                            params![member.group_id, pool, (prev_upd - 120).max(ts - HOUR_SECS)],
                            |r| r.get::<_, String>(0),
                        ) {
                            for mid in rows.flatten() {
                                reported_set.insert(mid);
                            }
                        }
                    }

                    let member_states: Vec<Value> = members
                        .iter()
                        .map(|m| {
                            let devs: Vec<&DeviceRow> =
                                devices.iter().filter(|d| d.member_id == m.id).collect();
                            let fresh = devs.iter().find(|d| ts - d.last_heartbeat_at <= 900);
                            let st = if reported_set.contains(&m.id) {
                                "reported"
                            } else if let Some(d) = fresh {
                                if d.active_state == "other_account" {
                                    "other_account"
                                } else {
                                    "idle_online"
                                }
                            } else if devs.is_empty() {
                                "never_seen"
                            } else {
                                "offline"
                            };
                            json!({ "member_id": m.id, "display_name": m.display_name, "state": st })
                        })
                        .collect();

                    if delta_usd < floor_usd {
                        let _ = conn.execute(
                            "INSERT INTO family_drop_snapshots (group_id, pool, drop_pct, remaining_pct, reported_usd, expected_floor_usd, member_states_json, detected_at)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                            params![
                                member.group_id,
                                pool,
                                round1(drop_pct),
                                cur_rem,
                                round2(delta_usd),
                                round2(floor_usd),
                                Value::Array(member_states.clone()).to_string(),
                                ts
                            ],
                        );
                        let summary = format!(
                            "{} 共享池骤降 {:.1}%（余 {:.1}%），上报仅 ${:.2}，已记录黑洞快照",
                            if pool == "third_party" { "Claude" } else { "Gemini" },
                            round1(drop_pct),
                            cur_rem,
                            round2(delta_usd)
                        );
                        insert_audit(&conn, &member.group_id, "", "BLACKHOLE_DROP", "high", &summary, &json!({ "pool": pool, "drop_pct": drop_pct }));
                        if !webhook_url.is_empty() {
                            webhooks_to_send.push((webhook_url.clone(), format!("GravityHub 黑洞掉额告警 · {g_name}"), summary));
                        }
                    } else if reported_set.len() == 1 && drop_pct >= 3.0 && delta_usd > 0.0 {
                        let sole = reported_set.iter().next().unwrap();
                        let others_clean = member_states.iter().all(|s| {
                            s["member_id"].as_str() == Some(sole.as_str())
                                || s["state"].as_str() == Some("idle_online")
                        });
                        if others_clean {
                            let _ = conn.execute(
                                "INSERT INTO family_solo_samples (group_id, member_id, pool, drop_pct, reported_usd, reported_tokens, usd_per_pct, tokens_per_pct, detected_at)
                                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                                params![
                                    member.group_id,
                                    sole,
                                    pool,
                                    round1(drop_pct),
                                    round2(delta_usd),
                                    delta_toks,
                                    round2(delta_usd / drop_pct),
                                    (delta_toks as f64 / drop_pct).round() as i64,
                                    ts
                                ],
                            );
                        }
                    }
                }
            }
        }

        if prev_wm.is_none()
            || !same_reset
            || prev_wm.map(|w| w.0 - cur_rem >= 2.0).unwrap_or(false)
        {
            let _ = conn.execute(
                "INSERT INTO family_pool_watermarks (group_id, pool, last_remaining_pct, last_reset_at, last_reported_usd, last_reported_tokens, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(group_id, pool) DO UPDATE SET
                   last_remaining_pct = excluded.last_remaining_pct,
                   last_reset_at = excluded.last_reset_at,
                   last_reported_usd = excluded.last_reported_usd,
                   last_reported_tokens = excluded.last_reported_tokens,
                   updated_at = excluded.updated_at",
                params![
                    member.group_id,
                    pool,
                    cur_rem,
                    info.reset_at.unwrap_or(0),
                    cur_usd,
                    cur_toks,
                    ts
                ],
            );
        }
    }

    let board = compute_board_with_conn(&conn, &member)?;
    let self_row = board["members"]
        .as_array()
        .and_then(|arr| arr.iter().find(|x| x["id"].as_str() == Some(member.id.as_str())));

    Ok((
        json!({
            "ok": true,
            "accepted_buckets": accepted,
            "wipe_detected": wipe_detected,
            "email_matches": email_matches,
            "lock_state": board["my_lock_state"],
            "alignment": self_row.map(|r| r["alignment"].clone()).unwrap_or(Value::Null),
            "board": board,
        }),
        webhooks_to_send,
    ))
}

pub fn update_rules_in_db(
    db_path: &std::path::Path,
    bearer: Option<&str>,
    gid: &str,
    body: &Value,
) -> Result<Value, (u16, String)> {
    let conn = open_family_db_at(db_path).map_err(|e| (500, e))?;
    let mgr = auth_member(&conn, bearer).ok_or((401, "未授权".to_string()))?;
    if mgr.role != "manager" || mgr.group_id != gid {
        return Err((403, "仅管理员可修改规则".to_string()));
    }
    let (orig_name, orig_mgr, orig_rules): (String, String, String) = conn
        .query_row(
            "SELECT name, manager_name, rules_json FROM family_groups WHERE id = ?1",
            params![gid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(|_| (404, "家庭组不存在".to_string()))?;
    let mut merged = serde_json::from_str::<Value>(&orig_rules).unwrap_or_else(|_| json!({}));
    let patch_obj = body.get("rules").unwrap_or(body);
    if let (Some(dst), Some(src)) = (merged.as_object_mut(), patch_obj.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    let next_rules = normalize_rules(&merged);
    let next_name = body
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().chars().take(64).collect::<String>())
        .filter(|s| !s.is_empty())
        .unwrap_or(orig_name);
    let next_mgr = body
        .get("manager_name")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().chars().take(48).collect::<String>())
        .filter(|s| !s.is_empty())
        .unwrap_or(orig_mgr);

    conn.execute(
        "UPDATE family_groups SET name = ?1, manager_name = ?2, rules_json = ?3, updated_at = ?4 WHERE id = ?5",
        params![next_name, next_mgr, next_rules.to_string(), now_sec(), gid],
    )
    .map_err(|e| (500, format!("{e}")))?;

    insert_audit(
        &conn,
        gid,
        &mgr.id,
        "RULES_UPDATED",
        "info",
        &format!("管理员更新家庭组规则（策略：{}）", next_rules["policy_mode"].as_str().unwrap_or("warn_only")),
        &json!({}),
    );
    Ok(json!({ "ok": true, "name": next_name, "manager_name": next_mgr, "rules": next_rules }))
}

pub fn update_member_in_db(
    db_path: &std::path::Path,
    bearer: Option<&str>,
    gid: &str,
    mid: &str,
    body: &Value,
) -> Result<Value, (u16, String)> {
    let conn = open_family_db_at(db_path).map_err(|e| (500, e))?;
    let mgr = auth_member(&conn, bearer).ok_or((401, "未授权".to_string()))?;
    if mgr.role != "manager" || mgr.group_id != gid {
        return Err((403, "仅管理员可管理成员".to_string()));
    }
    let target = conn
        .query_row(
            "SELECT id, group_id, role, display_name, email_hash, email_masked, gemini_share_pct, claude_share_pct, status, manual_lock_pools, joined_at
             FROM family_members WHERE id = ?1 AND group_id = ?2",
            params![mid, gid],
            |r| {
                Ok(MemberRow {
                    id: r.get(0)?,
                    group_id: r.get(1)?,
                    role: r.get(2)?,
                    display_name: r.get(3)?,
                    email_hash: r.get(4)?,
                    email_masked: r.get(5)?,
                    gemini_share_pct: r.get(6)?,
                    claude_share_pct: r.get(7)?,
                    status: r.get(8)?,
                    manual_lock_pools: r.get(9)?,
                    joined_at: r.get(10)?,
                })
            },
        )
        .optional()
        .map_err(|e| (500, format!("{e}")))?
        .ok_or((404, "成员不存在".to_string()))?;

    let next_status = body
        .get("status")
        .and_then(|v| v.as_str())
        .filter(|s| matches!(*s, "pending_invite" | "active" | "locked" | "revoked"))
        .unwrap_or(&target.status);
    if target.role == "manager" && next_status == "revoked" {
        return Err((400, "无法移出管理员本人".to_string()));
    }
    let next_name = body
        .get("display_name")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().chars().take(48).collect::<String>())
        .filter(|s| !s.is_empty())
        .unwrap_or(target.display_name.clone());
    let next_gem = body
        .get("gemini_share_pct")
        .and_then(|v| v.as_f64())
        .unwrap_or(target.gemini_share_pct)
        .clamp(0.0, 100.0);
    let next_cla = body
        .get("claude_share_pct")
        .and_then(|v| v.as_f64())
        .unwrap_or(target.claude_share_pct)
        .clamp(0.0, 100.0);
    let next_manual = body
        .get("manual_lock_pools")
        .and_then(|v| v.as_array())
        .map(|arr| {
            let clean: Vec<&str> = arr
                .iter()
                .filter_map(|x| x.as_str())
                .filter(|s| *s == "gemini" || *s == "third_party")
                .collect();
            json!(clean).to_string()
        })
        .unwrap_or(target.manual_lock_pools.clone());
    let reset_email = body
        .get("reset_email_lock")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    if next_status == "revoked" {
        conn.execute(
            "UPDATE family_members SET display_name=?1, gemini_share_pct=?2, claude_share_pct=?3, status=?4, manual_lock_pools=?5, token_hash='', updated_at=?6 WHERE id=?7",
            params![next_name, next_gem, next_cla, next_status, next_manual, now_sec(), mid],
        )
        .map_err(|e| (500, format!("{e}")))?;
    } else if reset_email {
        conn.execute(
            "UPDATE family_members SET display_name=?1, gemini_share_pct=?2, claude_share_pct=?3, status=?4, manual_lock_pools=?5, email_hash='', email_masked='', updated_at=?6 WHERE id=?7",
            params![next_name, next_gem, next_cla, next_status, next_manual, now_sec(), mid],
        )
        .map_err(|e| (500, format!("{e}")))?;
    } else {
        conn.execute(
            "UPDATE family_members SET display_name=?1, gemini_share_pct=?2, claude_share_pct=?3, status=?4, manual_lock_pools=?5, updated_at=?6 WHERE id=?7",
            params![next_name, next_gem, next_cla, next_status, next_manual, now_sec(), mid],
        )
        .map_err(|e| (500, format!("{e}")))?;
    }

    insert_audit(
        &conn,
        gid,
        mid,
        "MEMBER_UPDATED",
        if next_status == "revoked" || next_status == "locked" { "warn" } else { "info" },
        &format!("管理员更新成员 {next_name}：状态={next_status}，份额={next_gem}%/{next_cla}%"),
        &json!({}),
    );
    Ok(json!({ "ok": true, "member_id": mid, "status": next_status }))
}

/* ==================== Axum Router Mount (Local Embedded Server Mode) ==================== */

fn extract_bearer(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get("authorization")?.to_str().ok()?;
    raw.strip_prefix("Bearer ").map(|s| s.trim().to_string())
}

fn ensure_embedded_enabled(is_loopback_route: bool) -> Result<PathBuf, (StatusCode, Json<Value>)> {
    if !is_loopback_route && !crate::family_sync::is_local_family_server_enabled() {
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!({ "ok": false, "error": "本机未开启「内嵌家庭组服务端」开关" })),
        ));
    }
    Ok(crate::paths::family_server_db_file())
}

fn check_embedded_write_rate_limit(route: &str, max_per_min: usize) -> Result<(), (StatusCode, Json<Value>)> {
    use once_cell::sync::Lazy;
    use std::sync::Mutex;
    static HITS: Lazy<Mutex<HashMap<String, Vec<i64>>>> = Lazy::new(|| Mutex::new(HashMap::new()));
    let now = Utc::now().timestamp();
    let mut map = HITS
        .lock()
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": "rate limiter lock failed" }))))?;
    let list = map.entry(route.to_string()).or_default();
    list.retain(|&ts| now.saturating_sub(ts) < 60);
    if list.len() >= max_per_min {
        return Err((
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({ "ok": false, "error": "请求过于频繁，请 1 分钟后再试" })),
        ));
    }
    list.push(now);
    Ok(())
}

fn map_err((code, msg): (u16, String)) -> (StatusCode, Json<Value>) {
    (
        StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        Json(json!({ "ok": false, "error": msg })),
    )
}

pub fn build_embedded_family_router(is_loopback: bool) -> Router {
    Router::new()
        .route(
            "/v1/family/groups",
            post(move |Json(body): Json<Value>| async move {
                let db = ensure_embedded_enabled(is_loopback)?;
                if !is_loopback {
                    check_embedded_write_rate_limit("groups", 5)?;
                }
                let res = tokio::task::spawn_blocking(move || create_group_in_db(&db, &body))
                    .await
                    .map_err(|e| map_err((500, format!("{e}"))))?
                    .map_err(map_err)?;
                Ok::<Json<Value>, (StatusCode, Json<Value>)>(Json(res))
            }),
        )
        .route(
            "/v1/family/join",
            post(move |Json(body): Json<Value>| async move {
                let db = ensure_embedded_enabled(is_loopback)?;
                if !is_loopback {
                    check_embedded_write_rate_limit("join", 5)?;
                }
                let res = tokio::task::spawn_blocking(move || join_group_in_db(&db, &body))
                    .await
                    .map_err(|e| map_err((500, format!("{e}"))))?
                    .map_err(map_err)?;
                Ok::<Json<Value>, (StatusCode, Json<Value>)>(Json(res))
            }),
        )
        .route(
            "/v1/family/board",
            get(move |headers: HeaderMap| async move {
                let db = ensure_embedded_enabled(is_loopback)?;
                let bearer = extract_bearer(&headers);
                let res = tokio::task::spawn_blocking(move || {
                    compute_board_in_db(&db, bearer.as_deref())
                })
                .await
                .map_err(|e| map_err((500, format!("{e}"))))?
                .map_err(map_err)?;
                Ok::<Json<Value>, (StatusCode, Json<Value>)>(Json(res))
            }),
        )
        .route(
            "/v1/family/report",
            post(move |headers: HeaderMap, Json(body): Json<Value>| async move {
                let db = ensure_embedded_enabled(is_loopback)?;
                let bearer = extract_bearer(&headers);
                let (res, hooks) = tokio::task::spawn_blocking(move || {
                    ingest_report_in_db(&db, bearer.as_deref(), &body)
                })
                .await
                .map_err(|e| map_err((500, format!("{e}"))))?
                .map_err(map_err)?;
                for (url, title, text) in hooks {
                    tokio::spawn(async move {
                        let _ = send_webhook_alert(&url, &title, &text).await;
                    });
                }
                Ok::<Json<Value>, (StatusCode, Json<Value>)>(Json(res))
            }),
        )
        .route(
            "/v1/family/groups/:gid/invites",
            post(move |Path(gid): Path<String>, req: Request| async move {
                let db = ensure_embedded_enabled(is_loopback)?;
                let bearer = extract_bearer(req.headers());
                let host = req
                    .headers()
                    .get("host")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("127.0.0.1:3428")
                    .to_string();
                let default_ep = format!("http://{host}");
                let bytes = axum::body::to_bytes(req.into_body(), 2 * 1024 * 1024)
                    .await
                    .unwrap_or_default();
                let body: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
                let res = tokio::task::spawn_blocking(move || {
                    create_invite_in_db(&db, bearer.as_deref(), &gid, &body, &default_ep)
                })
                .await
                .map_err(|e| map_err((500, format!("{e}"))))?
                .map_err(map_err)?;
                Ok::<Json<Value>, (StatusCode, Json<Value>)>(Json(res))
            }),
        )
        .route(
            "/v1/family/groups/:gid/rules",
            patch(
                move |Path(gid): Path<String>, headers: HeaderMap, Json(body): Json<Value>| async move {
                    let db = ensure_embedded_enabled(is_loopback)?;
                    let bearer = extract_bearer(&headers);
                    let res = tokio::task::spawn_blocking(move || {
                        update_rules_in_db(&db, bearer.as_deref(), &gid, &body)
                    })
                    .await
                    .map_err(|e| map_err((500, format!("{e}"))))?
                    .map_err(map_err)?;
                    Ok::<Json<Value>, (StatusCode, Json<Value>)>(Json(res))
                },
            ),
        )
        .route(
            "/v1/family/groups/:gid/webhook/test",
            post(
                move |Path(gid): Path<String>, headers: HeaderMap, Json(body): Json<Value>| async move {
                    let db = ensure_embedded_enabled(is_loopback)?;
                    let bearer = extract_bearer(&headers);
                    let (target_url, g_name, mgr_name, policy) =
                        tokio::task::spawn_blocking(move || {
                            let conn = open_family_db_at(&db).map_err(|e| (500, e))?;
                            let mgr = auth_member(&conn, bearer.as_deref())
                                .ok_or((401, "未授权".to_string()))?;
                            if mgr.role != "manager" || mgr.group_id != gid {
                                return Err((403, "仅管理员可测试 Webhook".to_string()));
                            }
                            let (gn, mn, rs): (String, String, String) = conn
                                .query_row(
                                    "SELECT name, manager_name, rules_json FROM family_groups WHERE id=?1",
                                    params![gid],
                                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                                )
                                .map_err(|_| (404, "家庭组不存在".to_string()))?;
                            let rules = normalize_rules(
                                &serde_json::from_str(&rs).unwrap_or_else(|_| json!({})),
                            );
                            let u = body
                                .get("webhook_url")
                                .and_then(|v| v.as_str())
                                .map(|s| s.trim().to_string())
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| {
                                    rules["webhook_url"].as_str().unwrap_or("").to_string()
                                });
                            Ok((
                                u,
                                gn,
                                mn,
                                rules["policy_mode"]
                                    .as_str()
                                    .unwrap_or("warn_only")
                                    .to_string(),
                            ))
                        })
                        .await
                        .map_err(|e| map_err((500, format!("{e}"))))?
                        .map_err(map_err)?;
                    let res = send_webhook_alert(
                        &target_url,
                        &format!("GravityHub 家庭组测试通知 · {g_name}"),
                        &format!("管理员 {mgr_name} 触发的 Webhook 连通性测试已通过（策略模式：{policy}）。"),
                    )
                    .await;
                    Ok::<Json<Value>, (StatusCode, Json<Value>)>(Json(res))
                },
            ),
        )
        .route(
            "/v1/family/groups/:gid/members/:mid",
            patch(
                move |Path((gid, mid)): Path<(String, String)>,
                      headers: HeaderMap,
                      Json(body): Json<Value>| async move {
                    let db = ensure_embedded_enabled(is_loopback)?;
                    let bearer = extract_bearer(&headers);
                    let res = tokio::task::spawn_blocking(move || {
                        update_member_in_db(&db, bearer.as_deref(), &gid, &mid, &body)
                    })
                    .await
                    .map_err(|e| map_err((500, format!("{e}"))))?
                    .map_err(map_err)?;
                    Ok::<Json<Value>, (StatusCode, Json<Value>)>(Json(res))
                },
            ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_family_lifecycle_anti_tamper_blackhole_and_autolock() {
        let tmp = std::env::temp_dir().join(format!(
            "gh_family_srv_test_{}.db",
            uuid::Uuid::new_v4().simple()
        ));
        let reset_at = now_sec() + 5 * DAY_SECS;
        let hour_now = (now_sec() / HOUR_SECS) * HOUR_SECS;

        // 1. Manager creates group
        let created = create_group_in_db(
            &tmp,
            &json!({
                "name": "Ultra 20x 家庭组",
                "manager_name": "Alex",
                "email_hash": sha256_hex("mgr@example.com"),
                "email_masked": "mg***@example.com",
                "plan_tier": "ULTRA_20X",
                "device_id": "win-mgr",
                "rules": { "policy_mode": "auto_lock", "blackhole_drop_pct": 5 }
            }),
        )
        .unwrap();
        let gid = created["group_id"].as_str().unwrap().to_string();
        let mgr_tok = created["member_token"].as_str().unwrap().to_string();

        // Manager reports baseline witness (95% remaining)
        let _ = ingest_report_in_db(
            &tmp,
            Some(&mgr_tok),
            &json!({
                "device_id": "win-mgr",
                "email_hash": sha256_hex("mgr@example.com"),
                "witnesses": [{ "pool_key": "gemini-7d", "remaining_pct": 95.0, "reset_at": reset_at, "plan_tier": "ULTRA_20X" }]
            }),
        )
        .unwrap();

        // 2. Manager invites Alice (20% share)
        let inv = create_invite_in_db(
            &tmp,
            Some(&mgr_tok),
            &gid,
            &json!({ "display_name": "Alice", "gemini_share_pct": 20.0, "claude_share_pct": 20.0 }),
            "http://127.0.0.1:3428",
        )
        .unwrap();
        let invite_code = inv["invite_code"].as_str().unwrap();
        assert!(invite_code.starts_with("GHFAM1."));
        let raw_b64 = invite_code.strip_prefix("GHFAM1.").unwrap();
        let inv_payload: Value =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(raw_b64).unwrap()).unwrap();
        assert_eq!(inv_payload["gn"], "Ultra 20x 家庭组");
        assert_eq!(inv_payload["mn"], "Alex");
        let inv_token = inv_payload["t"].as_str().unwrap();

        // 3. Alice joins and consumes the one-time invite
        let joined = join_group_in_db(
            &tmp,
            &json!({
                "invite_token": inv_token,
                "email_hash": sha256_hex("alice@example.com"),
                "email_masked": "al***@example.com",
                "device_id": "mac-alice"
            }),
        )
        .unwrap();
        let alice_tok = joined["member_token"].as_str().unwrap().to_string();

        // Reusing one-time invite MUST fail with 409
        let reuse = join_group_in_db(&tmp, &json!({ "invite_token": inv_token }));
        assert_eq!(reuse.unwrap_err().0, 409);

        // 4. Alice reports heavy usage (burns pool from 95% -> 70%, exceeding her 20% share)
        let (rep1, _) = ingest_report_in_db(
            &tmp,
            Some(&alice_tok),
            &json!({
                "device_id": "mac-alice",
                "email_hash": sha256_hex("alice@example.com"),
                "buckets": [{
                    "hour_ts": hour_now,
                    "model": "gemini-4-neon",
                    "requests": 50,
                    "input_tokens": 500000,
                    "output_tokens": 200000,
                    "cache_read_tokens": 100000,
                    "cost_usd": 30.0
                }],
                "witnesses": [{ "pool_key": "gemini-7d", "remaining_pct": 70.0, "reset_at": reset_at + 15 }]
            }),
        )
        .unwrap();
        assert_eq!(rep1["accepted_buckets"], 1);
        assert_eq!(rep1["wipe_detected"], false);
        // Alignment must pass (<1m diff) and auto_lock must lock gemini pool
        assert_eq!(rep1["alignment"]["status"], "aligned");
        let locked = rep1["lock_state"]["locked_pools"].as_array().unwrap();
        assert!(locked.iter().any(|x| x.as_str() == Some("gemini")));

        // 5. Alice tries to tamper/wipe local DB and report lower tokens -> MAX() lock holds & WIPE_ATTEMPT recorded
        let (rep2, _) = ingest_report_in_db(
            &tmp,
            Some(&alice_tok),
            &json!({
                "device_id": "mac-alice",
                "email_hash": sha256_hex("alice@example.com"),
                "buckets": [{
                    "hour_ts": hour_now,
                    "model": "gemini-4-neon",
                    "requests": 1,
                    "input_tokens": 100,
                    "output_tokens": 50,
                    "cache_read_tokens": 0,
                    "cost_usd": 0.01
                }]
            }),
        )
        .unwrap();
        assert_eq!(rep2["wipe_detected"], true);

        // 6. Pool suddenly drops from 70% -> 55% with ZERO reported usage -> blackhole snapshot recorded
        let _ = ingest_report_in_db(
            &tmp,
            Some(&mgr_tok),
            &json!({
                "device_id": "win-mgr",
                "email_hash": sha256_hex("mgr@example.com"),
                "witnesses": [{ "pool_key": "gemini-7d", "remaining_pct": 55.0, "reset_at": reset_at }]
            }),
        )
        .unwrap();

        let board = compute_board_in_db(&tmp, Some(&mgr_tok)).unwrap();
        let alice_row = board["members"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["display_name"] == "Alice")
            .unwrap();
        // Monotonic MAX() preserved $30.00 despite wipe attempt
        assert_eq!(alice_row["gemini_usd"], 30.0);
        // Audit events must include WIPE_ATTEMPT and BLACKHOLE_DROP
        let events = board["audit"]["recent_events"].as_array().unwrap();
        assert!(events.iter().any(|e| e["kind"] == "WIPE_ATTEMPT"));
        assert!(events.iter().any(|e| e["kind"] == "BLACKHOLE_DROP"));
        assert!(!board["audit"]["drop_snapshots"].as_array().unwrap().is_empty());

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn test_webhook_platform_auto_detection() {
        assert_eq!(detect_webhook_platform("https://oapi.dingtalk.com/robot/send?access_token=abc"), "dingtalk");
        assert_eq!(detect_webhook_platform("https://open.feishu.cn/open-apis/bot/v2/hook/xyz"), "feishu");
        assert_eq!(detect_webhook_platform("https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=1"), "wecom");
        assert_eq!(detect_webhook_platform("https://api.telegram.org/bot123/sendMessage?chat_id=1"), "telegram");
        assert_eq!(detect_webhook_platform("https://discord.com/api/webhooks/1/2"), "discord");
        assert_eq!(detect_webhook_platform("https://example.com/hook"), "generic");
    }
}
