use crate::models::{
    AccountRecord, AccountResetCycleStat, GlobalResetCycleSlice, QuotaResetEventRecord,
    QuotaSnapshot, ResetCycleReport, SwitchEvent, UsageAccountStat, UsageDayStat, UsageHourStat,
    UsageModelStat, UsageRequestItem, UsageSummary,
};
use crate::paths;
use chrono::{DateTime, Local, NaiveDate, TimeZone, Timelike, Utc};
use once_cell::sync::Lazy;
use rusqlite::{params, Connection, OpenFlags};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

const CNY_FX: f64 = 7.12;
const SEVEN_DAYS_SECS: i64 = 7 * 86_400;

static USAGE_DATA_VERSION: AtomicU64 = AtomicU64::new(1);
static SUMMARY_CACHE: Lazy<Mutex<HashMap<String, (u64, UsageSummary)>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

pub fn bump_usage_cache_version() {
    USAGE_DATA_VERSION.fetch_add(1, Ordering::Relaxed);
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FamilyHourlyBucketRow {
    pub hour_ts: i64,
    pub model: String,
    pub pool: String, // "gemini" | "third_party"
    pub requests: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cost_usd: f64,
}

pub fn classify_model_quota_pool(model: &str) -> &'static str {
    let low = model.trim().to_ascii_lowercase();
    if low.contains("claude")
        || low.contains("opus")
        || low.contains("sonnet")
        || low.contains("haiku")
        || low.contains("gpt")
        || low.contains("o1")
        || low.contains("o3")
    {
        "third_party"
    } else {
        "gemini"
    }
}

/// Pure numeric hourly bucket aggregation for a single bound account since `since_ts`.
/// Strictly filters by exact lowercase email so personal accounts or multi-window accounts never mix.
/// Never reads conversation contents, prompts, or file paths.
pub fn query_account_hourly_buckets_since(
    email: &str,
    since_ts: i64,
) -> Result<Vec<FamilyHourlyBucketRow>, String> {
    let target = email.trim().to_lowercase();
    if target.is_empty() {
        return Ok(Vec::new());
    }
    let conn = open_usage_db()?;
    let mut stmt = conn
        .prepare(
            "SELECT (ts / 3600) * 3600 AS hour_ts, model, COUNT(*) AS reqs,
                    COALESCE(SUM(tok_in), 0), COALESCE(SUM(tok_out), 0),
                    COALESCE(SUM(tok_cache_read), 0), COALESCE(SUM(cost_usd), 0.0)
             FROM usage_events
             WHERE ts >= ?1 AND LOWER(TRIM(account)) = ?2
             GROUP BY hour_ts, model
             ORDER BY hour_ts ASC",
        )
        .map_err(|e| format!("查询小时桶失败: {e}"))?;
    let rows = stmt
        .query_map(params![since_ts, target], |r| {
            let model: String = r.get(1)?;
            let pool = classify_model_quota_pool(&model).to_string();
            Ok(FamilyHourlyBucketRow {
                hour_ts: r.get(0)?,
                model,
                pool,
                requests: r.get::<_, i64>(2)?.max(0) as u64,
                input_tokens: r.get::<_, i64>(3)?.max(0) as u64,
                output_tokens: r.get::<_, i64>(4)?.max(0) as u64,
                cache_read_tokens: r.get::<_, i64>(5)?.max(0) as u64,
                cost_usd: r.get::<_, f64>(6)?.max(0.0),
            })
        })
        .map_err(|e| format!("映射小时桶失败: {e}"))?;
    let mut out = Vec::new();
    for item in rows {
        if let Ok(v) = item {
            out.push(v);
        }
    }
    Ok(out)
}

pub fn warm_usage_summary_cache() {
    let _ = query_usage_summary(30);
    let _ = query_usage_summary(1);
}

/// Convert Unix seconds to local calendar day string `YYYY-MM-DD`.
pub(crate) fn local_day_from_ts(ts: i64) -> String {
    DateTime::<Utc>::from_timestamp(ts, 0)
        .map(|d| d.with_timezone(&Local).format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| Local::now().format("%Y-%m-%d").to_string())
}

/// Local timezone offset signature used to detect whether historical `day` values need re-normalization.
fn local_tz_norm_key() -> String {
    let offset_secs = Local::now().offset().local_minus_utc();
    format!("v1:{offset_secs}")
}

/// Compute `[start_ts, end_ts_exclusive)` in Unix seconds for a local calendar day `YYYY-MM-DD`.
pub(crate) fn local_day_bounds(day_str: &str) -> Option<(i64, i64)> {
    let date = NaiveDate::parse_from_str(day_str.trim(), "%Y-%m-%d").ok()?;
    let start_naive = date.and_hms_opt(0, 0, 0)?;
    let next_date = date.succ_opt()?;
    let end_naive = next_date.and_hms_opt(0, 0, 0)?;
    let start_dt = Local
        .from_local_datetime(&start_naive)
        .earliest()
        .or_else(|| Local.from_local_datetime(&start_naive).latest())?;
    let end_dt = Local
        .from_local_datetime(&end_naive)
        .earliest()
        .or_else(|| Local.from_local_datetime(&end_naive).latest())?;
    Some((start_dt.timestamp(), end_dt.timestamp()))
}

/// Compute local midnight Unix timestamp for the start of an N-calendar-day window ending today
/// (`range_days = 1` -> today 00:00:00; `range_days = 7` -> 6 days ago 00:00:00; etc.).
pub(crate) fn local_calendar_range_start_ts(range_days: i64) -> Option<i64> {
    if range_days <= 0 {
        return None;
    }
    let today = Local::now().date_naive();
    let offset = (range_days - 1).max(0);
    let start_date = today - chrono::Duration::days(offset);
    let start_naive = start_date.and_hms_opt(0, 0, 0)?;
    let start_dt = Local
        .from_local_datetime(&start_naive)
        .earliest()
        .or_else(|| Local.from_local_datetime(&start_naive).latest())?;
    Some(start_dt.timestamp())
}

fn parse_rfc3339_ts(raw: Option<&str>) -> Option<i64> {
    let s = raw?.trim();
    if s.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|d| d.timestamp())
}

fn format_local_short_ts(ts: i64) -> String {
    DateTime::<Utc>::from_timestamp(ts, 0)
        .map(|d| d.with_timezone(&Local).format("%m-%d %H:%M").to_string())
        .unwrap_or_else(|| "--".to_string())
}

#[derive(Debug, Clone, Copy)]
pub struct ModelRate {
    pub in_rate: f64,
    pub out_rate: f64,
    pub cr_rate: f64,
    pub cw_rate: f64,
}

/// Official API-equivalent pricing table (USD per 1M tokens) synchronized with cc-switch v4.0.55 / Google / Anthropic published rates.
pub fn resolve_model_rate(model_name: &str) -> ModelRate {
    if let Some((in_rate, out_rate, cr_rate, cw_rate)) =
        crate::model_registry::lookup_dynamic_rate(model_name)
    {
        return ModelRate {
            in_rate,
            out_rate,
            cr_rate,
            cw_rate,
        };
    }
    let m = model_name.to_lowercase();
    if m.contains("gemini") {
        return ModelRate {
            in_rate: 1.25,
            out_rate: 10.0,
            cr_rate: 0.125,
            cw_rate: 0.0,
        };
    }
    ModelRate {
        in_rate: 0.75,
        out_rate: 3.75,
        cr_rate: 0.075,
        cw_rate: 0.0,
    }
}

/// Exact cost formula including cache write tokens (`tok_cw`).
/// In Antigravity `gen_metadata`, `tok_in` is ALREADY uncached input tokens (separate from `tok_cr`/`tok_cw`),
/// and `tok_out` already includes thinking tokens.
pub fn compute_cost_usd_with_cw(
    model: &str,
    tok_in: u64,
    tok_cr: u64,
    tok_cw: u64,
    tok_out: u64,
) -> f64 {
    let r = resolve_model_rate(model);
    let uncached_in = tok_in as f64;
    let cr = tok_cr as f64;
    let cw = tok_cw as f64;
    let out = tok_out as f64;
    (uncached_in * r.in_rate + cr * r.cr_rate + cw * r.cw_rate + out * r.out_rate) / 1_000_000.0
}

/// Backward-compatible 4-argument cost helper (`tok_cw = 0`).
pub fn compute_cost_usd(model: &str, tok_in: u64, tok_cr: u64, tok_out: u64) -> f64 {
    compute_cost_usd_with_cw(model, tok_in, tok_cr, 0, tok_out)
}

// --- Minimal protobuf wire decoder for Antigravity conversations/*.db `gen_metadata` ---

enum PbVal<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
}

fn pb_parse(data: &[u8]) -> Vec<(u32, PbVal<'_>)> {
    let mut out = Vec::new();
    let mut i = 0;
    let n = data.len();
    while i < n {
        let mut tag: u64 = 0;
        let mut shift = 0;
        while i < n && shift < 64 {
            let b = data[i];
            i += 1;
            tag |= ((b & 0x7f) as u64) << shift;
            shift += 7;
            if b & 0x80 == 0 {
                break;
            }
        }
        let field_no = (tag >> 3) as u32;
        let wire_type = (tag & 7) as u8;
        if field_no == 0 {
            break;
        }
        match wire_type {
            0 => {
                let mut v: u64 = 0;
                let mut sh = 0;
                while i < n && sh < 64 {
                    let b = data[i];
                    i += 1;
                    v |= ((b & 0x7f) as u64) << sh;
                    sh += 7;
                    if b & 0x80 == 0 {
                        break;
                    }
                }
                out.push((field_no, PbVal::Varint(v)));
            }
            2 => {
                let mut len: usize = 0;
                let mut sh = 0;
                while i < n && sh < 64 {
                    let b = data[i];
                    i += 1;
                    len |= ((b & 0x7f) as usize) << sh;
                    sh += 7;
                    if b & 0x80 == 0 {
                        break;
                    }
                }
                if i + len > n {
                    break;
                }
                out.push((field_no, PbVal::Bytes(&data[i..i + len])));
                i += len;
            }
            1 => {
                if i + 8 > n {
                    break;
                }
                i += 8;
            }
            5 => {
                if i + 4 > n {
                    break;
                }
                i += 4;
            }
            _ => break,
        }
    }
    out
}

fn pb_get_bytes<'a>(fields: &[(u32, PbVal<'a>)], no: u32) -> Option<&'a [u8]> {
    for (f, v) in fields {
        if *f == no {
            if let PbVal::Bytes(b) = v {
                return Some(*b);
            }
        }
    }
    None
}

fn pb_get_varint(fields: &[(u32, PbVal<'_>)], no: u32) -> Option<u64> {
    for (f, v) in fields {
        if *f == no {
            if let PbVal::Varint(x) = v {
                return Some(*x);
            }
        }
    }
    None
}

fn pb_timestamp(data: &[u8]) -> Option<i64> {
    let f = pb_parse(data);
    pb_get_varint(&f, 1).filter(|&v| v > 0).map(|v| v as i64)
}

/// 解析 `google.protobuf.Duration` (`f1`=seconds, `f2`=nanos) 为毫秒。
pub fn pb_duration_ms(data: &[u8]) -> u64 {
    let f = pb_parse(data);
    let secs_raw = pb_get_varint(&f, 1).unwrap_or(0) as i64;
    let nanos_raw = pb_get_varint(&f, 2).unwrap_or(0) as i64;
    // 过滤负值或超过 24 小时的异常损坏数据
    if secs_raw < 0 || secs_raw > 86_400 || nanos_raw < 0 {
        return 0;
    }
    let nanos_clamped = (nanos_raw as u64).min(999_999_999);
    (secs_raw as u64)
        .saturating_mul(1000)
        .saturating_add(nanos_clamped / 1_000_000)
}

fn match_effort_token(raw: &str) -> Option<&'static str> {
    let low = raw.trim().to_ascii_lowercase();
    if low.is_empty() {
        return None;
    }
    if low == "xhigh"
        || low == "x-high"
        || low == "x_high"
        || low == "extra high"
        || low == "extra-high"
        || low == "extra_high"
        || low == "max"
    {
        return Some("XHigh");
    }
    if low == "orchestrator" {
        return Some("Orchestrator");
    }
    if low == "minimal" || low == "min" || low == "none" || low == "off" {
        return Some("Minimal");
    }
    if low == "medium" || low == "med" {
        return Some("Medium");
    }
    if low == "low" {
        return Some("Low");
    }
    if low == "high" || low == "thinking" {
        return Some("High");
    }
    if low == "standard" || low == "default" {
        return Some("Standard");
    }
    None
}

fn infer_effort_from_hint(hint: &str) -> Option<&'static str> {
    let trimmed = hint.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(exact) = match_effort_token(trimmed) {
        return Some(exact);
    }
    let low = trimmed.to_ascii_lowercase();
    // 优先检查括号内标注，例如 "Gemini 4 Neon (XHigh)"
    if let (Some(open), Some(close)) = (low.rfind('('), low.rfind(')')) {
        if close > open {
            let inner = &low[open + 1..close];
            if let Some(e) = match_effort_token(inner) {
                return Some(e);
            }
        }
    }
    // 检查常见分隔符切片（先查 xhigh 再查 high，防止 xhigh 被 high 截胡）
    let tokens: Vec<&str> = low
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    if low.contains("extra-high") || low.contains("extra_high") || low.contains("extra high") || tokens.contains(&"xhigh") {
        return Some("XHigh");
    }
    if tokens.contains(&"orchestrator") {
        return Some("Orchestrator");
    }
    if tokens.contains(&"minimal") {
        return Some("Minimal");
    }
    if tokens.contains(&"medium") {
        return Some("Medium");
    }
    if tokens.contains(&"low") {
        return Some("Low");
    }
    if tokens.contains(&"high") {
        return Some("High");
    }
    if tokens.contains(&"thinking") {
        return Some("High");
    }
    None
}

/// 从模型名（含官方展示名与网关 slug）及可选配置提示（如 `root.f3.f28` 或请求 `reasoning_effort`）
/// 精确拆分 `(base_model, reasoning_effort)`。
/// 标准化强度枚举：`XHigh` | `High` | `Medium` | `Low` | `Minimal` | `Orchestrator` | `Standard`。
pub fn parse_model_and_effort(raw_model: &str, cfg_hint: Option<&str>) -> (String, String) {
    let mut cleaned = raw_model.trim().to_string();
    // 去掉网关分池后缀 `:paid` / `:free`
    for pool_suffix in [":paid", ":free"] {
        if cleaned.to_ascii_lowercase().ends_with(pool_suffix) && cleaned.len() > pool_suffix.len() {
            cleaned.truncate(cleaned.len() - pool_suffix.len());
            cleaned = cleaned.trim().to_string();
        }
    }
    if cleaned.is_empty() {
        let eff = cfg_hint
            .and_then(infer_effort_from_hint)
            .unwrap_or("Standard");
        return ("unknown".to_string(), eff.to_string());
    }

    let hint_effort = cfg_hint.and_then(infer_effort_from_hint);
    let mut detected_effort: Option<&'static str> = None;
    let mut detected_was_generic_thinking = false;
    let mut base = cleaned.clone();

    // 1. 括号后缀形式，例如 "Gemini 4 Neon (XHigh)" / "Claude Sonnet 4.6 (Thinking)"
    if base.ends_with(')') {
        if let Some(open) = base.rfind('(') {
            let inner = base[open + 1..base.len() - 1].trim();
            if let Some(eff) = match_effort_token(inner) {
                detected_was_generic_thinking = inner.eq_ignore_ascii_case("thinking");
                detected_effort = Some(eff);
                let prefix = base[..open].trim();
                if !prefix.is_empty() {
                    base = prefix.to_string();
                }
            }
        }
    }

    // 2. 连字符 / 空格 / 下划线后缀形式，例如 "gemini-4-neon-xhigh" / "claude-opus-5-5-high" / "pro-orchestrator"
    if detected_effort.is_none() {
        const SUFFIX_RULES: &[(&str, &str, bool)] = &[
            ("-extra-high", "XHigh", false),
            ("_extra_high", "XHigh", false),
            (" extra high", "XHigh", false),
            ("-xhigh", "XHigh", false),
            ("_xhigh", "XHigh", false),
            (" xhigh", "XHigh", false),
            ("-orchestrator", "Orchestrator", false),
            ("_orchestrator", "Orchestrator", false),
            (" orchestrator", "Orchestrator", false),
            ("-minimal", "Minimal", false),
            ("_minimal", "Minimal", false),
            (" minimal", "Minimal", false),
            ("-medium", "Medium", false),
            ("_medium", "Medium", false),
            (" medium", "Medium", false),
            ("-low", "Low", false),
            ("_low", "Low", false),
            (" low", "Low", false),
            ("-high", "High", false),
            ("_high", "High", false),
            (" high", "High", false),
            ("-thinking", "High", true),
            ("_thinking", "High", true),
            (" thinking", "High", true),
        ];
        let low = base.to_ascii_lowercase();
        for &(suf, eff, is_thinking) in SUFFIX_RULES {
            if low.ends_with(suf) && base.len() > suf.len() {
                let candidate = base[..base.len() - suf.len()].trim();
                if !candidate.is_empty() {
                    base = candidate.to_string();
                    detected_effort = Some(eff);
                    detected_was_generic_thinking = is_thinking;
                    break;
                }
            }
        }
    }

    // 3. 若仅命中泛指 "Thinking" 但 cfg_hint 给出了更精确的强度（如 XHigh / Medium / Low），优先采用 cfg_hint
    let final_effort = match (detected_effort, hint_effort) {
        (Some(_), Some(h)) if detected_was_generic_thinking && h != "Standard" => h,
        (Some(d), _) => d,
        (None, Some(h)) => h,
        (None, None) => "Standard",
    };

    (base, final_effort.to_string())
}

struct GenEvent {
    model: String,
    cfg_hint: Option<String>,
    tok_in: u64,
    tok_out: u64,
    tok_cr: u64,
    tok_cw: u64,
    tok_thinking: u64,
    ttft_ms: u64,
    gen_duration_ms: u64,
    ts: Option<i64>,
}

fn map_placeholder_model(raw: &str) -> Option<&'static str> {
    let low = raw.trim().to_ascii_lowercase();
    if low.is_empty() {
        return None;
    }
    if low.contains("gemini-pro-orchestrator-argon")
        || low.contains("gemini-pro-orchestrator-g1-pro")
        || low.contains("orchestrator-argon")
        || low == "orchestrator (argon)"
    {
        return Some("Gemini 4 Argon");
    }
    if low.contains("gemini-pro-orchestrator-neon")
        || low.contains("orchestrator-neon")
        || low == "orchestrator (neon)"
    {
        return Some("Gemini 4 Neon");
    }
    if low.contains("gemini-pro-orchestrator")
        || low.contains("orchestrator-carbon")
        || low == "orchestrator (carbon)"
    {
        return Some("Gemini 4 Carbon");
    }
    if low.contains("gemini-flash-worker-agy") {
        return Some("Gemini 4 Hydrogen");
    }
    None
}

fn is_generic_or_unknown_tiered(raw: &str) -> bool {
    let low = raw.trim().to_ascii_lowercase();
    low.is_empty()
        || low == "unknown"
        || low == "antigravity-model"
        || low == "gemini flash"
        || low == "gemini-flash"
        || low == "gemini pro"
        || low == "gemini-pro"
        || low == "gemini-pro-default"
        || low.starts_with("orchestrator")
        || low.starts_with("gemini-pro-orchestrator")
        || low.starts_with("gemini-flash-worker")
}

fn resolve_orchestrator_or_worker_model(
    tiered_opt: Option<&str>,
    base_opt: Option<&str>,
) -> String {
    let tiered = tiered_opt.map(str::trim).filter(|s| !s.is_empty());
    let base = base_opt.map(str::trim).filter(|s| !s.is_empty());

    if let Some(t) = tiered {
        if !is_generic_or_unknown_tiered(t) {
            return t.to_string();
        }
    }

    if let Some(restored) = tiered
        .and_then(map_placeholder_model)
        .or_else(|| base.and_then(map_placeholder_model))
    {
        return restored.to_string();
    }

    if let Some(b) = base {
        if !b.eq_ignore_ascii_case("unknown") {
            return b.to_string();
        }
    }
    if let Some(t) = tiered {
        return t.to_string();
    }
    "antigravity-model".to_string()
}

fn decode_gen_metadata(blob: &[u8]) -> Option<GenEvent> {
    let root = pb_parse(blob);
    let wrap = pb_get_bytes(&root, 1)?;
    let wf = pb_parse(wrap);
    let usage = pb_get_bytes(&wf, 4)?;
    let uf = pb_parse(usage);

    let sys_tok = pb_get_varint(&uf, 1).unwrap_or(0);
    let tin = pb_get_varint(&uf, 2).unwrap_or(0);
    let tout = pb_get_varint(&uf, 3).unwrap_or(0);
    let tcw = pb_get_varint(&uf, 4).unwrap_or(0);
    let tcr = pb_get_varint(&uf, 5).unwrap_or(0);
    let tok_thinking = pb_get_varint(&uf, 9).unwrap_or(0);
    let resp_out = pb_get_varint(&uf, 10).unwrap_or(0);

    // uf Tag 2 (tin) is already official input_tokens; only fall back to sys_tok when tin == 0.
    let tok_in = if tin > 0 { tin } else { sys_tok };
    // uf Tag 3 (tout) already includes thinking tokens; only fall back to response_output + tok_thinking when tout == 0.
    let tok_out = if tout > 0 {
        tout
    } else if resp_out > 0 {
        resp_out.saturating_add(tok_thinking)
    } else {
        0
    };

    let ttft_ms = pb_get_bytes(&wf, 11).map(pb_duration_ms).unwrap_or(0);
    let gen_duration_ms = pb_get_bytes(&wf, 12).map(pb_duration_ms).unwrap_or(0);

    let cfg_hint = pb_get_bytes(&root, 3)
        .and_then(|r3| pb_get_bytes(&pb_parse(r3), 28))
        .and_then(|b| std::str::from_utf8(b).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let tiered_str = pb_get_bytes(&wf, 21).and_then(|b| std::str::from_utf8(b).ok());
    let base_str = pb_get_bytes(&wf, 19).and_then(|b| std::str::from_utf8(b).ok());
    let model_str = resolve_orchestrator_or_worker_model(tiered_str, base_str);

    if tok_in == 0 && tok_out == 0 && tcr == 0 && tcw == 0 && tok_thinking == 0 {
        return None;
    }

    let ts = pb_get_bytes(&wf, 9)
        .and_then(|t| pb_get_bytes(&pb_parse(t), 4))
        .and_then(pb_timestamp);

    Some(GenEvent {
        model: model_str,
        cfg_hint,
        tok_in,
        tok_out,
        tok_cr: tcr,
        tok_cw: tcw,
        tok_thinking,
        ttft_ms,
        gen_duration_ms,
        ts,
    })
}

pub(crate) fn init_usage_schema(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "
        PRAGMA journal_mode = WAL;
        CREATE TABLE IF NOT EXISTS usage_events (
            event_key TEXT PRIMARY KEY,
            ts INTEGER NOT NULL,
            day TEXT NOT NULL,
            account TEXT NOT NULL,
            model TEXT NOT NULL,
            session_id TEXT NOT NULL,
            tok_in INTEGER NOT NULL,
            tok_cache_read INTEGER NOT NULL,
            tok_cache_write INTEGER NOT NULL DEFAULT 0,
            tok_out INTEGER NOT NULL,
            tok_thinking INTEGER NOT NULL DEFAULT 0,
            cost_usd REAL NOT NULL,
            ttft_ms INTEGER NOT NULL DEFAULT 0,
            gen_duration_ms INTEGER NOT NULL DEFAULT 0,
            reasoning_effort TEXT NOT NULL DEFAULT '',
            source TEXT NOT NULL DEFAULT 'antigravity'
        );
        CREATE TABLE IF NOT EXISTS session_accounts (
            session_id TEXT PRIMARY KEY,
            account TEXT NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS session_account_spans (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id TEXT NOT NULL,
            account TEXT NOT NULL,
            seen_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS scanned_files (
            path TEXT PRIMARY KEY,
            mtime INTEGER NOT NULL,
            size INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS tier_events (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            email TEXT NOT NULL,
            old_tier TEXT NOT NULL DEFAULT '',
            new_tier TEXT NOT NULL,
            raw_tier TEXT NOT NULL DEFAULT '',
            model_count INTEGER NOT NULL DEFAULT 0,
            recorded_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS switch_events (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            ts INTEGER NOT NULL,
            slot_id TEXT NOT NULL,
            from_email TEXT NOT NULL DEFAULT '',
            to_email TEXT NOT NULL DEFAULT '',
            trigger_kind TEXT NOT NULL,
            plan_tier TEXT NOT NULL DEFAULT '',
            quota_before_pct REAL,
            threshold_pct REAL,
            verified_live INTEGER NOT NULL DEFAULT 0,
            outcome TEXT NOT NULL DEFAULT 'ok',
            reason TEXT NOT NULL DEFAULT ''
        );
        CREATE TABLE IF NOT EXISTS usage_meta (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS quota_reset_events (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            scope TEXT NOT NULL,
            account TEXT NOT NULL DEFAULT '',
            reset_ts INTEGER NOT NULL,
            source TEXT NOT NULL,
            note TEXT NOT NULL DEFAULT '',
            prev_remaining_pct REAL,
            new_remaining_pct REAL,
            next_reset_ts INTEGER,
            created_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS quota_observations (
            account TEXT PRIMARY KEY,
            remaining_7d_pct REAL NOT NULL,
            reset_7d_ts INTEGER,
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_spans_sid ON session_account_spans(session_id, seen_at);
        CREATE INDEX IF NOT EXISTS idx_usage_day ON usage_events(day);
        CREATE INDEX IF NOT EXISTS idx_usage_ts ON usage_events(ts DESC);
        CREATE INDEX IF NOT EXISTS idx_usage_account_ts ON usage_events(account, ts DESC);
        CREATE INDEX IF NOT EXISTS idx_tier_events_email_ts ON tier_events(email, recorded_at DESC);
        CREATE INDEX IF NOT EXISTS idx_switch_events_ts ON switch_events(ts DESC);
        CREATE INDEX IF NOT EXISTS idx_quota_reset_scope_ts ON quota_reset_events(scope, account, reset_ts DESC);
        ",
    )
    .map_err(|e| format!("初始化用量表失败: {e}"))?;

    // 幂等检查老库列结构：首次新增速率、强度与 cache_write 列时自动清空 scanned_files 触发一次全量历史回填
    let mut existing_cols: std::collections::HashSet<String> = std::collections::HashSet::new();
    if let Ok(mut stmt) = conn.prepare("PRAGMA table_info(usage_events)") {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(1)) {
            for col in rows.flatten() {
                existing_cols.insert(col.to_ascii_lowercase());
            }
        }
    }

    const MIGRATIONS: &[(&str, &str)] = &[
        (
            "tok_cache_write",
            "ALTER TABLE usage_events ADD COLUMN tok_cache_write INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "ttft_ms",
            "ALTER TABLE usage_events ADD COLUMN ttft_ms INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "gen_duration_ms",
            "ALTER TABLE usage_events ADD COLUMN gen_duration_ms INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "reasoning_effort",
            "ALTER TABLE usage_events ADD COLUMN reasoning_effort TEXT NOT NULL DEFAULT ''",
        ),
        (
            "source",
            "ALTER TABLE usage_events ADD COLUMN source TEXT NOT NULL DEFAULT 'antigravity'",
        ),
    ];

    let mut migrated_new_columns = false;
    for &(col, sql) in MIGRATIONS {
        if !existing_cols.contains(col) {
            conn.execute(sql, [])
                .map_err(|e| format!("迁移 usage_events 列 {col} 失败: {e}"))?;
            migrated_new_columns = true;
        }
    }

    let calibrated_v2: Option<String> = conn
        .query_row(
            "SELECT value FROM usage_meta WHERE key = 'usage_calibration_v2_ccswitch'",
            [],
            |r| r.get(0),
        )
        .ok();
    let needs_v2_recalibration = calibrated_v2.as_deref() != Some("1");

    if migrated_new_columns || needs_v2_recalibration {
        let _ = conn.execute("DELETE FROM scanned_files", []);
    }
    if needs_v2_recalibration {
        let _ = conn.execute(
            "INSERT INTO usage_meta (key, value) VALUES ('usage_calibration_v2_ccswitch', '1')
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [],
        );
        bump_usage_cache_version();
    }

    let _ = normalize_historical_days_if_needed(conn);

    let dedup_v3: Option<String> = conn
        .query_row(
            "SELECT value FROM usage_meta WHERE key = 'usage_fork_dedup_v3'",
            [],
            |r| r.get(0),
        )
        .ok();
    if dedup_v3.as_deref() != Some("1") {
        let removed = dedup_cross_session_fork_events_in_conn(conn);
        let _ = conn.execute(
            "INSERT INTO usage_meta (key, value) VALUES ('usage_fork_dedup_v3', '1')
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [],
        );
        if removed > 0 {
            bump_usage_cache_version();
        }
    }

    Ok(())
}

/// Remove historical or synced cross-session fork duplicates that share identical
/// `(ts, model, tok_in, tok_cache_read, tok_out)` and `:step_index` suffix across distinct sessions.
/// Prefers retaining rows with a real account email, then lexicographically smallest `event_key`.
pub(crate) fn dedup_cross_session_fork_events_in_conn(conn: &Connection) -> usize {
    let mut groups: Vec<(i64, String, i64, i64, i64, String)> = Vec::new();
    {
        let Ok(mut stmt) = conn.prepare(
            "SELECT ts, model, tok_in, tok_cache_read, tok_out,
                    substr(event_key, instr(event_key, ':')) AS step_sfx
             FROM usage_events
             WHERE source = 'antigravity'
               AND ts > 0
               AND (tok_in + tok_out) > 0
               AND instr(event_key, ':') > 0
             GROUP BY ts, model, tok_in, tok_cache_read, tok_out, step_sfx
             HAVING COUNT(DISTINCT session_id) > 1",
        ) else {
            return 0;
        };
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, String>(5)?,
            ))
        }) {
            for g in rows.flatten() {
                groups.push(g);
            }
        };
    }
    if groups.is_empty() {
        return 0;
    }

    let mut keys_to_delete: Vec<String> = Vec::new();
    if let Ok(mut row_stmt) = conn.prepare(
        "SELECT event_key, session_id
         FROM usage_events
         WHERE source = 'antigravity'
           AND ts = ?1 AND model = ?2 AND tok_in = ?3 AND tok_cache_read = ?4 AND tok_out = ?5
           AND substr(event_key, instr(event_key, ':')) = ?6
         ORDER BY CASE WHEN instr(account, '@') > 0 THEN 0 ELSE 1 END ASC, event_key ASC",
    ) {
        for (ts, model, tin, tcr, tout, sfx) in groups {
            if let Ok(rows) = row_stmt.query_map(params![ts, model, tin, tcr, tout, sfx], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            }) {
                let mut seen_winner = false;
                for (ek, _sid) in rows.flatten() {
                    if !seen_winner {
                        seen_winner = true;
                    } else {
                        keys_to_delete.push(ek);
                    }
                }
            }
        }
    }

    let mut deleted = 0usize;
    if let Ok(mut del_stmt) = conn.prepare_cached("DELETE FROM usage_events WHERE event_key = ?1") {
        for ek in keys_to_delete {
            if let Ok(n) = del_stmt.execute(params![ek]) {
                deleted += n;
            }
        }
    }
    deleted
}

/// Normalize every historical `usage_events.day` to match the local calendar date of `ts`.
/// Runs once per local timezone offset signature via `usage_meta` so subsequent opens are 0ms.
pub(crate) fn normalize_historical_days_if_needed(conn: &Connection) -> Result<usize, String> {
    let target_key = local_tz_norm_key();
    let existing_key: Option<String> = conn
        .query_row(
            "SELECT value FROM usage_meta WHERE key = 'day_tz_norm'",
            [],
            |r| r.get(0),
        )
        .ok();
    if existing_key.as_deref() == Some(target_key.as_str()) {
        return Ok(0);
    }
    let fixed = normalize_all_days_in_conn(conn)?;
    let _ = conn.execute(
        "INSERT INTO usage_meta (key, value) VALUES ('day_tz_norm', ?1)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![target_key],
    );
    let _ = conn.execute(
        "INSERT INTO usage_meta (key, value) VALUES ('day_norm_fixed_count', ?1)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![fixed.to_string()],
    );
    if fixed > 0 {
        bump_usage_cache_version();
    }
    Ok(fixed)
}

pub(crate) fn normalize_all_days_in_conn(conn: &Connection) -> Result<usize, String> {
    let mut updates: Vec<(i64, String)> = Vec::new();
    {
        let mut stmt = conn
            .prepare("SELECT rowid, ts, day FROM usage_events WHERE ts > 0")
            .map_err(|e| format!("扫描历史日期失败: {e}"))?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(|e| format!("读取历史日期失败: {e}"))?;
        for (rowid, ts, stored_day) in rows.flatten() {
            let expected = local_day_from_ts(ts);
            if stored_day != expected {
                updates.push((rowid, expected));
            }
        }
    }
    if updates.is_empty() {
        return Ok(0);
    }
    let fixed = updates.len();
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| format!("开启日期校正事务失败: {e}"))?;
    let res: Result<(), String> = (|| {
        let mut upd = conn
            .prepare_cached("UPDATE usage_events SET day = ?1 WHERE rowid = ?2")
            .map_err(|e| format!("准备日期校正语句失败: {e}"))?;
        for (rowid, day) in updates {
            upd.execute(params![day, rowid])
                .map_err(|e| format!("更新历史日期失败: {e}"))?;
        }
        Ok(())
    })();
    match res {
        Ok(()) => {
            conn.execute_batch("COMMIT;")
                .map_err(|e| format!("提交日期校正事务失败: {e}"))?;
            Ok(fixed)
        }
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK;");
            Err(e)
        }
    }
}

fn read_normalized_day_fix_count(conn: &Connection) -> usize {
    conn.query_row(
        "SELECT value FROM usage_meta WHERE key = 'day_norm_fixed_count'",
        [],
        |r| r.get::<_, String>(0),
    )
    .ok()
    .and_then(|s| s.parse::<usize>().ok())
    .unwrap_or(0)
}

fn open_usage_db() -> Result<Connection, String> {
    let conn = Connection::open(paths::usage_db_file())
        .map_err(|e| format!("打开用量数据库失败: {e}"))?;
    init_usage_schema(&conn)?;
    Ok(conn)
}

pub(crate) fn record_tier_change_in_conn(
    conn: &Connection,
    email: &str,
    prev_tier: Option<&str>,
    new_tier: &str,
    raw_tier: Option<&str>,
    model_count: usize,
    recorded_at: i64,
) -> Result<bool, String> {
    let em = email.trim().to_lowercase();
    let nt = new_tier.trim().to_uppercase();
    if em.is_empty() || nt.is_empty() {
        return Ok(false);
    }
    let last_recorded: Option<String> = conn
        .query_row(
            "SELECT new_tier FROM tier_events WHERE email = ?1 ORDER BY id DESC LIMIT 1",
            params![&em],
            |r| r.get(0),
        )
        .ok();
    if last_recorded.as_deref() == Some(nt.as_str()) {
        return Ok(false);
    }
    let old_t = last_recorded
        .or_else(|| prev_tier.map(|s| s.trim().to_uppercase()))
        .unwrap_or_default();
    let raw_t = raw_tier.unwrap_or("").trim();
    conn.execute(
        "INSERT INTO tier_events (email, old_tier, new_tier, raw_tier, model_count, recorded_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![&em, &old_t, &nt, raw_t, model_count as i64, recorded_at],
    )
    .map_err(|e| format!("写入套餐变更记录失败: {e}"))?;
    Ok(true)
}

/// Persist account subscription tier transitions (e.g. ULTRA_5X -> FREE -> ULTRA_5X) into `usage.db`.
pub fn record_tier_change_if_needed(
    email: &str,
    prev_tier: Option<&str>,
    new_tier: &str,
    raw_tier: Option<&str>,
    model_count: usize,
) -> Result<bool, String> {
    let conn = open_usage_db()?;
    let now = Utc::now().timestamp();
    record_tier_change_in_conn(&conn, email, prev_tier, new_tier, raw_tier, model_count, now)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn record_switch_event_in_conn(
    conn: &Connection,
    ts: i64,
    slot_id: &str,
    from_email: &str,
    to_email: &str,
    trigger_kind: &str,
    plan_tier: &str,
    quota_before_pct: Option<f64>,
    threshold_pct: Option<f64>,
    verified_live: bool,
    outcome: &str,
    reason: &str,
) -> Result<(), String> {
    conn.execute(
        "INSERT INTO switch_events (
            ts, slot_id, from_email, to_email, trigger_kind, plan_tier,
            quota_before_pct, threshold_pct, verified_live, outcome, reason
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            ts,
            slot_id.trim(),
            from_email.trim().to_lowercase(),
            to_email.trim().to_lowercase(),
            trigger_kind.trim(),
            plan_tier.trim().to_uppercase(),
            quota_before_pct,
            threshold_pct,
            if verified_live { 1i64 } else { 0i64 },
            outcome.trim(),
            reason.trim(),
        ],
    )
    .map_err(|e| format!("写入切号审计记录失败: {e}"))?;
    Ok(())
}

/// Persist every manual, bridge API, automatic failover, retry-in-place, or blocked-verification event.
#[allow(clippy::too_many_arguments)]
pub fn record_switch_event(
    slot_id: &str,
    from_email: &str,
    to_email: &str,
    trigger_kind: &str,
    plan_tier: &str,
    quota_before_pct: Option<f64>,
    threshold_pct: Option<f64>,
    verified_live: bool,
    outcome: &str,
    reason: &str,
) -> Result<(), String> {
    let conn = open_usage_db()?;
    let now = Utc::now().timestamp();
    record_switch_event_in_conn(
        &conn,
        now,
        slot_id,
        from_email,
        to_email,
        trigger_kind,
        plan_tier,
        quota_before_pct,
        threshold_pct,
        verified_live,
        outcome,
        reason,
    )
}

pub(crate) fn query_switch_events_in_conn(
    conn: &Connection,
    limit: usize,
) -> Result<Vec<SwitchEvent>, String> {
    let lim = limit.clamp(1, 200) as i64;
    let mut stmt = conn
        .prepare(
            "SELECT id, ts, slot_id, from_email, to_email, trigger_kind, plan_tier,
                    quota_before_pct, threshold_pct, verified_live, outcome, reason
             FROM switch_events
             ORDER BY ts DESC, id DESC
             LIMIT ?1",
        )
        .map_err(|e| format!("查询切号审计记录失败: {e}"))?;
    let rows = stmt
        .query_map(params![lim], |r| {
            Ok(SwitchEvent {
                id: r.get(0)?,
                ts: r.get(1)?,
                slot_id: r.get(2)?,
                from_email: r.get(3)?,
                to_email: r.get(4)?,
                trigger_kind: r.get(5)?,
                plan_tier: r.get(6)?,
                quota_before_pct: r.get(7)?,
                threshold_pct: r.get(8)?,
                verified_live: r.get::<_, i64>(9)? != 0,
                outcome: r.get(10)?,
                reason: r.get(11)?,
            })
        })
        .map_err(|e| format!("读取切号审计记录失败: {e}"))?;
    let mut out = Vec::new();
    for item in rows.flatten() {
        out.push(item);
    }
    Ok(out)
}

pub fn query_switch_events(limit: usize) -> Result<Vec<SwitchEvent>, String> {
    let conn = open_usage_db()?;
    query_switch_events_in_conn(&conn, limit)
}

/// Infer which quota family (`"3p"` for Claude/GPT vs `"gemini"` for Gemini) an account most recently used.
pub fn latest_model_family_for_account(email: &str, max_age_secs: i64) -> Option<String> {
    let em = email.trim().to_lowercase();
    if em.is_empty() {
        return None;
    }
    let conn = open_usage_db().ok()?;
    let cutoff = Utc::now().timestamp() - max_age_secs.max(60);
    let model: String = conn
        .query_row(
            "SELECT model FROM usage_events
             WHERE lower(account) = ?1 AND ts >= ?2
             ORDER BY ts DESC
             LIMIT 1",
            params![&em, cutoff],
            |r| r.get(0),
        )
        .ok()?;
    let m = model.to_ascii_lowercase();
    if m.contains("claude")
        || m.contains("opus")
        || m.contains("sonnet")
        || m.contains("haiku")
        || m.contains("gpt")
        || m.contains("openai")
        || m.contains("o1")
        || m.contains("o3")
        || m.contains("o4")
    {
        Some("3p".to_string())
    } else if m.contains("gemini")
        || m.contains("neon")
        || m.contains("carbon")
        || m.contains("hydrogen")
        || m.contains("argon")
        || m.contains("flash")
    {
        Some("gemini".to_string())
    } else {
        None
    }
}

/// Record accurate mapping of active `cascade_id -> account_email` observed on live windows,
/// including per-timestamp spans so even mid-session account switches attribute accurately.
pub fn record_session_accounts(pairs: &[(String, String)]) -> Result<(), String> {
    if pairs.is_empty() {
        return Ok(());
    }
    let mut conn = open_usage_db()?;
    let now = Utc::now().timestamp();
    let tx = conn
        .transaction()
        .map_err(|e| format!("开启会话归属事务失败: {e}"))?;
    for (sid, acc) in pairs {
        if sid.is_empty() || !acc.contains('@') {
            continue;
        }
        let prev_acc: Option<String> = tx
            .query_row(
                "SELECT account FROM session_accounts WHERE session_id = ?1",
                params![sid],
                |r| r.get(0),
            )
            .ok();

        let _ = tx.execute(
            "INSERT INTO session_accounts (session_id, account, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(session_id) DO UPDATE SET account = excluded.account, updated_at = excluded.updated_at",
            params![sid, acc, now],
        );

        // Insert a timeline span whenever this session is first observed or switched to a different account
        if prev_acc.as_deref() != Some(acc.as_str()) {
            let _ = tx.execute(
                "INSERT INTO session_account_spans (session_id, account, seen_at) VALUES (?1, ?2, ?3)",
                params![sid, acc, now],
            );
        }

        // Backfill recent events (within last 24 hours) for this live session that had unknown attribution
        let recent_cutoff = now - 86400;
        backfill_session_events_in_tx(&tx, acc, sid, recent_cutoff);
    }
    tx.commit().map_err(|e| format!("提交会话归属失败: {e}"))?;
    bump_usage_cache_version();
    Ok(())
}

fn strip_windows_verbatim(p: std::path::PathBuf) -> std::path::PathBuf {
    #[cfg(windows)]
    {
        let s = p.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return std::path::PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return std::path::PathBuf::from(rest);
        }
    }
    p
}

fn push_subdirs_conversations(base: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(base) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            out.push(p.join("conversations"));
        }
    }
}

pub(crate) fn collect_candidate_conversation_dirs_for(
    home: &std::path::Path,
    appdata_dir: Option<&std::path::Path>,
    xdg_config_dir: Option<&std::path::Path>,
) -> Vec<std::path::PathBuf> {
    let mut dirs = Vec::new();
    let gemini = home.join(".gemini");

    dirs.push(gemini.join("antigravity").join("conversations"));
    dirs.push(gemini.join("antigravity-cli").join("conversations"));
    dirs.push(gemini.join("antigravity-ide").join("conversations"));
    dirs.push(gemini.join("antigravity-acp").join("conversations"));

    // ~/.antigravity_instances/*/home/.gemini/{antigravity,antigravity-cli}/conversations
    if let Ok(entries) = std::fs::read_dir(home.join(".antigravity_instances")) {
        for entry in entries.flatten() {
            let slot = entry.path();
            if slot.is_dir() {
                let g = slot.join("home").join(".gemini");
                dirs.push(g.join("antigravity").join("conversations"));
                dirs.push(g.join("antigravity-cli").join("conversations"));
            }
        }
    }

    // ~/.gemini/sessions/*/conversations
    push_subdirs_conversations(&gemini.join("sessions"), &mut dirs);

    // Orca sessions: %APPDATA%/orca/agy-sessions/*/conversations (mac: ~/Library/Application Support/orca/..., linux: ~/.config/orca/...)
    let mut orca_roots: Vec<std::path::PathBuf> = Vec::new();
    #[cfg(target_os = "windows")]
    {
        let _ = xdg_config_dir;
        if let Some(ad) = appdata_dir {
            orca_roots.push(ad.join("orca").join("agy-sessions"));
        }
        orca_roots.push(home.join("AppData").join("Roaming").join("orca").join("agy-sessions"));
    }
    #[cfg(target_os = "macos")]
    {
        let _ = (appdata_dir, xdg_config_dir);
        orca_roots.push(
            home.join("Library")
                .join("Application Support")
                .join("orca")
                .join("agy-sessions"),
        );
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = appdata_dir;
        if let Some(xdg) = xdg_config_dir {
            orca_roots.push(xdg.join("orca").join("agy-sessions"));
        } else {
            orca_roots.push(home.join(".config").join("orca").join("agy-sessions"));
        }
    }
    for root in orca_roots {
        push_subdirs_conversations(&root, &mut dirs);
    }

    dirs
}

pub(crate) fn collect_dbs_from_candidate_dirs(
    candidate_dirs: &[std::path::PathBuf],
) -> Vec<std::path::PathBuf> {
    let mut seen_dirs: std::collections::HashSet<std::path::PathBuf> =
        std::collections::HashSet::new();
    let mut seen_files: std::collections::HashSet<std::path::PathBuf> =
        std::collections::HashSet::new();
    let mut db_paths: Vec<std::path::PathBuf> = Vec::new();

    for raw_dir in candidate_dirs {
        if !raw_dir.is_dir() {
            continue;
        }
        let canon_dir = std::fs::canonicalize(raw_dir)
            .map(strip_windows_verbatim)
            .unwrap_or_else(|_| raw_dir.clone());
        if !seen_dirs.insert(canon_dir.clone()) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&canon_dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("db") {
                let canon_file = std::fs::canonicalize(&p)
                    .map(strip_windows_verbatim)
                    .unwrap_or(p);
                if seen_files.insert(canon_file.clone()) {
                    db_paths.push(canon_file);
                }
            }
        }
    }

    db_paths.sort();
    db_paths
}

/// Discover all Antigravity conversation SQLite DBs across the full local ecosystem
/// (`antigravity`, `antigravity-cli`, `antigravity-ide`, `antigravity-acp`, multi-window slots,
/// Orca `agy-sessions`, and `.gemini/sessions`), deduplicated via `std::fs::canonicalize`.
pub fn discover_all_antigravity_conversation_dbs() -> Vec<std::path::PathBuf> {
    let home = paths::real_home_dir();
    let appdata = std::env::var_os("APPDATA").map(std::path::PathBuf::from);
    let xdg_config = std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from);
    let mut candidate_dirs = vec![paths::antigravity_conversations_dir()];
    candidate_dirs.extend(collect_candidate_conversation_dirs_for(
        &home,
        appdata.as_deref(),
        xdg_config.as_deref(),
    ));
    collect_dbs_from_candidate_dirs(&candidate_dirs)
}

pub(crate) fn resolve_slot_account_fallback(db_path: &std::path::Path) -> Option<String> {
    let mut cur = db_path.parent();
    while let Some(dir) = cur {
        if let Some(parent) = dir.parent() {
            if parent.file_name().and_then(|s| s.to_str()) == Some(".antigravity_instances") {
                return crate::instances::read_slot_account_marker(dir);
            }
        }
        cur = dir.parent();
    }
    None
}

pub(crate) fn collect_official_usage_from_dbs_in_conn(
    dst: &mut Connection,
    db_paths: &[std::path::PathBuf],
    model_name_map: &HashMap<String, String>,
) -> Result<usize, String> {
    if db_paths.is_empty() {
        return Ok(0);
    }
    let mut inserted = 0usize;
    let mut deleted = 0usize;
    let fallback_acc = "未记录账号（历史会话）";

    // Load timeline spans (session_id -> [(seen_at, account)]) for accurate per-request attribution
    let mut session_spans: HashMap<String, Vec<(i64, String)>> = HashMap::new();
    if let Ok(mut stmt) = dst.prepare(
        "SELECT session_id, seen_at, account FROM session_account_spans ORDER BY seen_at ASC",
    ) {
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        }) {
            for (sid, seen_at, acc) in rows.flatten() {
                session_spans.entry(sid).or_default().push((seen_at, acc));
            }
        }
    }

    // Load scanned_files cache so unchanged historical .db files (500+) are skipped in <1ms!
    let mut scanned_cache: HashMap<String, (i64, i64)> = HashMap::new();
    if let Ok(mut stmt) = dst.prepare("SELECT path, mtime, size FROM scanned_files") {
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        }) {
            for (p, mt, sz) in rows.flatten() {
                scanned_cache.insert(p, (mt, sz));
            }
        }
    }

    let tx = dst
        .transaction()
        .map_err(|e| format!("开启用量事务失败: {e}"))?;

    for db_path in db_paths {
        let clean_path = strip_windows_verbatim(db_path.clone());
        // Compute combined (max_mtime, combined_size) of .db + .db-wal for instant incremental skipping
        let db_meta = std::fs::metadata(&clean_path).ok();
        let db_mtime = db_meta
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let db_size = db_meta.as_ref().map(|m| m.len() as i64).unwrap_or(0);

        let wal_path = std::path::PathBuf::from(format!("{}-wal", clean_path.to_string_lossy()));
        let wal_meta = std::fs::metadata(&wal_path).ok();
        let wal_mtime = wal_meta
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let wal_size = wal_meta.as_ref().map(|m| m.len() as i64).unwrap_or(0);

        let combined_mtime = db_mtime.max(wal_mtime);
        let combined_size = db_size + wal_size;
        let path_key = clean_path.to_string_lossy().to_string();

        if let Some(&(prev_mt, prev_sz)) = scanned_cache.get(&path_key) {
            if prev_mt == combined_mtime && prev_sz == combined_size {
                continue;
            }
        }

        let slot_fallback_acc = resolve_slot_account_fallback(&clean_path);
        let db_fallback_acc = slot_fallback_acc.as_deref().unwrap_or(fallback_acc);

        // Use mode=ro WITHOUT immutable=1 so active SQLite `-wal` frames (latest live turns!) are read immediately.
        let uri = format!(
            "file:{}?mode=ro",
            clean_path.to_string_lossy().replace('\\', "/")
        );
        let Ok(src) = Connection::open_with_flags(
            &uri,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
        ) else {
            continue;
        };
        let _ = src.busy_timeout(std::time::Duration::from_millis(800));

        let stem = clean_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown")
            .to_string();
        let stem_uuid = uuid::Uuid::parse_str(stem.trim()).ok();

        let file_mtime = if combined_mtime > 0 {
            combined_mtime
        } else {
            Utc::now().timestamp()
        };

        let mut step_ts_by_idx: HashMap<i64, i64> = HashMap::new();
        let mut all_step_ts: Vec<i64> = Vec::new();
        let mut gen_ts_map: HashMap<i64, i64> = HashMap::new();
        let mut foreign_gen_indices: std::collections::HashSet<i64> =
            std::collections::HashSet::new();
        if let Ok(mut stmt) = src.prepare("SELECT idx, metadata FROM steps ORDER BY idx ASC") {
            if let Ok(rows) = stmt.query_map([], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, Option<Vec<u8>>>(1)?))
            }) {
                for row in rows.flatten() {
                    if let Some(md) = row.1 {
                        let f = pb_parse(&md);
                        let step_ts = pb_get_bytes(&f, 1).and_then(pb_timestamp);
                        if let Some(t) = step_ts {
                            step_ts_by_idx.insert(row.0, t);
                            all_step_ts.push(t);
                        }
                        for (tag, val) in &f {
                            if *tag == 20 {
                                if let PbVal::Bytes(gen_ref_bytes) = val {
                                    let gf = pb_parse(gen_ref_bytes);
                                    let gen_idx = pb_get_varint(&gf, 3).unwrap_or(0) as i64;
                                    let is_foreign = pb_get_bytes(&gf, 4)
                                        .and_then(|b| std::str::from_utf8(b).ok())
                                        .map(str::trim)
                                        .and_then(|src_s| uuid::Uuid::parse_str(src_s).ok())
                                        .map(|src_uuid| match stem_uuid {
                                            Some(cur_uuid) => src_uuid != cur_uuid,
                                            None => true,
                                        })
                                        .unwrap_or(false);
                                    if is_foreign {
                                        foreign_gen_indices.insert(gen_idx);
                                    } else if let Some(t) = step_ts {
                                        gen_ts_map.entry(gen_idx).or_insert(t);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        let mut raw_gens: Vec<(i64, GenEvent)> = Vec::new();
        if let Ok(mut stmt) = src.prepare("SELECT idx, data FROM gen_metadata ORDER BY idx ASC") {
            if let Ok(rows) = stmt.query_map([], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, Option<Vec<u8>>>(1)?))
            }) {
                for row in rows.flatten() {
                    let Some(blob) = row.1 else { continue };
                    let Some(ev) = decode_gen_metadata(&blob) else { continue };
                    raw_gens.push((row.0, ev));
                }
            }
        };

        let gen_len = raw_gens.len();
        let step_len = all_step_ts.len();
        for (pos, (gen_idx, ev)) in raw_gens.into_iter().enumerate() {
            let key = format!("{stem}:{gen_idx}");
            if foreign_gen_indices.contains(&gen_idx) {
                if let Ok(n) =
                    tx.execute("DELETE FROM usage_events WHERE event_key = ?1", params![&key])
                {
                    deleted += n;
                }
                continue;
            }

            // 1. Exact timestamp inside gen_metadata if present;
            // 2. Exact GenerationReference -> step created timestamp (`gen_ts_map`);
            // 3. Otherwise map gen_metadata ordinal proportionally onto steps timeline (latest gen -> latest step!)
            //    so modern Antigravity WAL entries without embedded gen_metadata timestamps are NEVER dropped.
            let ts = ev
                .ts
                .or_else(|| gen_ts_map.get(&gen_idx).copied())
                .or_else(|| {
                    if step_len > 0 {
                        let mapped_pos = if gen_len <= 1 {
                            step_len - 1
                        } else {
                            (pos * (step_len - 1)) / (gen_len - 1)
                        };
                        Some(all_step_ts[mapped_pos])
                    } else {
                        step_ts_by_idx.get(&gen_idx).copied()
                    }
                })
                .unwrap_or(file_mtime);

            let display_model = model_name_map
                .get(&ev.model)
                .cloned()
                .unwrap_or(ev.model);
            let (_base_model, effort) =
                parse_model_and_effort(&display_model, ev.cfg_hint.as_deref());
            let cost = compute_cost_usd_with_cw(
                &display_model,
                ev.tok_in,
                ev.tok_cr,
                ev.tok_cw,
                ev.tok_out,
            );
            let dt = DateTime::<Utc>::from_timestamp(ts, 0)
                .map(|d| d.with_timezone(&Local))
                .unwrap_or_else(Local::now);
            let day = dt.format("%Y-%m-%d").to_string();

            let attributed_acc = session_spans
                .get(&stem)
                .and_then(|spans| {
                    spans
                        .iter()
                        .rev()
                        .find(|(seen_at, _)| *seen_at <= ts + 120)
                        .map(|(_, acc)| acc.as_str())
                })
                .unwrap_or(db_fallback_acc);

            if let Ok(n) = tx.execute(
                "INSERT INTO usage_events
                 (event_key, ts, day, account, model, session_id, tok_in, tok_cache_read, tok_cache_write, tok_out, tok_thinking, cost_usd, ttft_ms, gen_duration_ms, reasoning_effort, source)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, 'antigravity')
                 ON CONFLICT(event_key) DO UPDATE SET
                   ts = CASE WHEN excluded.ts > 0 THEN excluded.ts ELSE usage_events.ts END,
                   day = CASE WHEN excluded.ts > 0 THEN excluded.day ELSE usage_events.day END,
                   account = CASE
                     WHEN usage_events.account IN ('local-antigravity', '未记录账号（历史会话）')
                          AND excluded.account != '未记录账号（历史会话）'
                     THEN excluded.account
                     ELSE usage_events.account
                   END,
                   model = excluded.model,
                   tok_in = excluded.tok_in,
                   tok_cache_read = excluded.tok_cache_read,
                   tok_cache_write = excluded.tok_cache_write,
                   tok_out = excluded.tok_out,
                   tok_thinking = CASE
                     WHEN excluded.tok_thinking > usage_events.tok_thinking THEN excluded.tok_thinking
                     ELSE usage_events.tok_thinking
                   END,
                   cost_usd = excluded.cost_usd,
                   ttft_ms = CASE
                     WHEN excluded.ttft_ms > 0 THEN excluded.ttft_ms
                     ELSE usage_events.ttft_ms
                   END,
                   gen_duration_ms = CASE
                     WHEN excluded.gen_duration_ms > 0 THEN excluded.gen_duration_ms
                     ELSE usage_events.gen_duration_ms
                   END,
                   reasoning_effort = CASE
                     WHEN excluded.reasoning_effort != '' THEN excluded.reasoning_effort
                     ELSE usage_events.reasoning_effort
                   END,
                   source = CASE
                     WHEN usage_events.source = '' THEN excluded.source
                     ELSE usage_events.source
                   END",
                params![
                    key,
                    ts,
                    day,
                    attributed_acc,
                    display_model,
                    stem,
                    ev.tok_in as i64,
                    ev.tok_cr as i64,
                    ev.tok_cw as i64,
                    ev.tok_out as i64,
                    ev.tok_thinking as i64,
                    cost,
                    ev.ttft_ms as i64,
                    ev.gen_duration_ms as i64,
                    effort
                ],
            ) {
                inserted += n;
            }
        }

        let _ = tx.execute(
            "INSERT INTO scanned_files (path, mtime, size) VALUES (?1, ?2, ?3)
             ON CONFLICT(path) DO UPDATE SET mtime = excluded.mtime, size = excluded.size",
            params![path_key, combined_mtime, combined_size],
        );
    }

    tx.commit().map_err(|e| format!("提交用量事务失败: {e}"))?;
    if inserted > 0 || deleted > 0 {
        bump_usage_cache_version();
    }
    Ok(inserted)
}

/// Incrementally scan all discovered Antigravity conversation `.db` files (`gen_metadata` table)
/// in strict read-only mode so GravityHub has 100% official Antigravity Token accuracy without locking IDE DBs.
pub fn collect_official_usage(
    _default_account: Option<&str>,
    model_name_map: &HashMap<String, String>,
) -> Result<usize, String> {
    let db_paths = discover_all_antigravity_conversation_dbs();
    if db_paths.is_empty() {
        return Ok(0);
    }
    let mut dst = open_usage_db()?;
    collect_official_usage_from_dbs_in_conn(&mut dst, &db_paths, model_name_map)
}


#[derive(Default)]
struct ModelAgg {
    display_model: String,
    base_model: String,
    reasoning_effort: String,
    requests: u64,
    input_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    output_tokens: u64,
    thinking_tokens: u64,
    timed_requests: u64,
    timed_out_tokens: u64,
    timed_gen_ms: u64,
    timed_ttft_ms: u64,
    all_ttft_count: u64,
    all_ttft_sum_ms: u64,
}

#[derive(Debug, Clone, Default)]
pub struct UsageSummaryFilter {
    pub range_days: i64,
    pub day: Option<String>,
    pub start_ts: Option<i64>,
    pub end_ts: Option<i64>,
    pub account: Option<String>,
}

fn query_available_day_bounds(conn: &Connection) -> (Option<String>, Option<String>) {
    conn.query_row(
        "SELECT MIN(day), MAX(day) FROM usage_events WHERE day != ''",
        [],
        |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?)),
    )
    .unwrap_or((None, None))
}

fn build_empty_24h_buckets() -> Vec<UsageHourStat> {
    (0..24u8)
        .map(|h| UsageHourStat {
            hour: h,
            requests: 0,
            input_tokens: 0,
            cache_read_tokens: 0,
            output_tokens: 0,
            thinking_tokens: 0,
            cost_usd: 0.0,
        })
        .collect()
}

/// Core filtered usage summary query supporting:
/// - Single local calendar day (`day: Some("YYYY-MM-DD")`) with full 24-hour breakdown (`by_hour`)
/// - Arbitrary Unix timestamp window (`[start_ts, end_ts)`)
/// - Calendar-aligned rolling ranges (`range_days = 1` -> today 00:00..23:59 with `by_hour`; `7`/`30` -> full N calendar days)
/// - Optional account filter (case-insensitive exact match)
pub(crate) fn query_usage_summary_filtered_in_conn(
    conn: &Connection,
    filter: &UsageSummaryFilter,
) -> Result<UsageSummary, String> {
    let today_str = Local::now().format("%Y-%m-%d").to_string();
    let explicit_day = filter
        .day
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok())
        .map(|s| s.to_string());

    let account_filter = filter
        .account
        .as_deref()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty());

    let (selected_day, min_ts, max_ts_exclusive, include_hours) = if let Some(day_s) = explicit_day {
        let (s_ts, e_ts) = local_day_bounds(&day_s).unwrap_or((0, i64::MAX));
        (Some(day_s), s_ts, Some(e_ts), true)
    } else if filter.start_ts.is_some() || filter.end_ts.is_some() {
        let s_ts = filter.start_ts.unwrap_or(0);
        let e_ts = filter.end_ts;
        let span_secs = e_ts.unwrap_or_else(|| Utc::now().timestamp()) - s_ts;
        (None, s_ts, e_ts, (0..=172_800).contains(&span_secs))
    } else if filter.range_days == 1 {
        let (s_ts, e_ts) = local_day_bounds(&today_str).unwrap_or((0, i64::MAX));
        (Some(today_str), s_ts, Some(e_ts), true)
    } else if filter.range_days > 1 {
        let s_ts = local_calendar_range_start_ts(filter.range_days)
            .unwrap_or_else(|| Utc::now().timestamp() - filter.range_days * 86400);
        (None, s_ts, None, false)
    } else {
        (None, 0, None, false)
    };

    let mut total_requests = 0u64;
    let mut total_in = 0u64;
    let mut total_cr = 0u64;
    let mut total_cw = 0u64;
    let mut total_out = 0u64;
    let mut total_think = 0u64;
    let mut total_cost = 0.0f64;
    let mut total_timed_requests = 0u64;
    let mut total_timed_out_tokens = 0u64;
    let mut total_timed_gen_ms = 0u64;
    let mut total_timed_ttft_ms = 0u64;
    let mut total_all_ttft_count = 0u64;
    let mut total_all_ttft_sum_ms = 0u64;

    let mut day_map: std::collections::BTreeMap<String, UsageDayStat> =
        std::collections::BTreeMap::new();
    let mut model_map: HashMap<(String, String), ModelAgg> = HashMap::new();
    let mut acc_map: HashMap<String, (u64, u64, f64)> = HashMap::new();

    let max_ts_bound = max_ts_exclusive.unwrap_or(i64::MAX);
    let acc_param = account_filter.clone().unwrap_or_default();

    // Single-pass SQL aggregation with weighted tok/s & reasoning_effort dimensions
    if let Ok(mut stmt) = conn.prepare(
        "SELECT day, account, model, reasoning_effort,
                COUNT(*),
                COALESCE(SUM(tok_in),0),
                COALESCE(SUM(tok_cache_read),0),
                COALESCE(SUM(tok_cache_write),0),
                COALESCE(SUM(tok_out),0),
                COALESCE(SUM(tok_thinking),0),
                COALESCE(SUM(CASE WHEN (ttft_ms + gen_duration_ms) >= 200 AND tok_out > 0 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN (ttft_ms + gen_duration_ms) >= 200 AND tok_out > 0 THEN tok_out ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN (ttft_ms + gen_duration_ms) >= 200 AND tok_out > 0 THEN gen_duration_ms ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN (ttft_ms + gen_duration_ms) >= 200 AND tok_out > 0 THEN ttft_ms ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN ttft_ms > 0 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN ttft_ms > 0 THEN ttft_ms ELSE 0 END), 0)
         FROM usage_events
         WHERE ts >= ?1 AND ts < ?2
           AND (?3 = '' OR lower(account) = ?3)
         GROUP BY day, account, model, reasoning_effort",
    ) {
        if let Ok(rows) = stmt.query_map(params![min_ts, max_ts_bound, acc_param], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3).unwrap_or_default(),
                r.get::<_, i64>(4)?.max(0) as u64,
                r.get::<_, i64>(5)?.max(0) as u64,
                r.get::<_, i64>(6)?.max(0) as u64,
                r.get::<_, i64>(7)?.max(0) as u64,
                r.get::<_, i64>(8)?.max(0) as u64,
                r.get::<_, i64>(9)?.max(0) as u64,
                r.get::<_, i64>(10)?.max(0) as u64,
                r.get::<_, i64>(11)?.max(0) as u64,
                r.get::<_, i64>(12)?.max(0) as u64,
                r.get::<_, i64>(13)?.max(0) as u64,
                r.get::<_, i64>(14)?.max(0) as u64,
                r.get::<_, i64>(15)?.max(0) as u64,
            ))
        }) {
            for (
                day,
                acc,
                model,
                stored_effort,
                reqs,
                tin,
                tcr,
                tcw,
                tout,
                tth,
                timed_reqs,
                timed_out,
                timed_gen,
                timed_ttft,
                all_ttft_cnt,
                all_ttft_sum,
            ) in rows.flatten()
            {
                let c = compute_cost_usd_with_cw(&model, tin, tcr, tcw, tout);
                total_requests += reqs;
                total_in += tin;
                total_cr += tcr;
                total_cw += tcw;
                total_out += tout;
                total_think += tth;
                total_cost += c;
                total_timed_requests += timed_reqs;
                total_timed_out_tokens += timed_out;
                total_timed_gen_ms += timed_gen;
                total_timed_ttft_ms += timed_ttft;
                total_all_ttft_count += all_ttft_cnt;
                total_all_ttft_sum_ms += all_ttft_sum;

                let d_entry = day_map.entry(day.clone()).or_insert(UsageDayStat {
                    day,
                    requests: 0,
                    input_tokens: 0,
                    cache_read_tokens: 0,
                    output_tokens: 0,
                    thinking_tokens: 0,
                    cost_usd: 0.0,
                });
                d_entry.requests += reqs;
                d_entry.input_tokens += tin;
                d_entry.cache_read_tokens += tcr;
                d_entry.output_tokens += tout;
                d_entry.thinking_tokens += tth;
                d_entry.cost_usd += c;

                let hint_opt = if stored_effort.trim().is_empty() {
                    None
                } else {
                    Some(stored_effort.as_str())
                };
                let (base_model, effort) = parse_model_and_effort(&model, hint_opt);
                let display_label = if effort == "Standard" {
                    base_model.clone()
                } else {
                    format!("{base_model} ({effort})")
                };
                let m_key = (base_model.clone(), effort.clone());
                let m_entry = model_map.entry(m_key).or_insert_with(|| ModelAgg {
                    display_model: display_label,
                    base_model,
                    reasoning_effort: effort,
                    ..Default::default()
                });
                m_entry.requests += reqs;
                m_entry.input_tokens += tin;
                m_entry.cache_read_tokens += tcr;
                m_entry.cache_write_tokens += tcw;
                m_entry.output_tokens += tout;
                m_entry.thinking_tokens += tth;
                m_entry.timed_requests += timed_reqs;
                m_entry.timed_out_tokens += timed_out;
                m_entry.timed_gen_ms += timed_gen;
                m_entry.timed_ttft_ms += timed_ttft;
                m_entry.all_ttft_count += all_ttft_cnt;
                m_entry.all_ttft_sum_ms += all_ttft_sum;

                let a_entry = acc_map.entry(acc).or_insert((0, 0, 0.0));
                a_entry.0 += reqs;
                a_entry.1 += tin + tcr + tcw + tout;
                a_entry.2 += c;
            }
        }
    }

    let mut by_hour = Vec::new();
    if include_hours {
        let mut buckets = build_empty_24h_buckets();
        if let Ok(mut stmt) = conn.prepare(
            "SELECT ts, model, tok_in, tok_cache_read, tok_cache_write, tok_out, tok_thinking
             FROM usage_events
             WHERE ts >= ?1 AND ts < ?2
               AND (?3 = '' OR lower(account) = ?3)",
        ) {
            if let Ok(rows) = stmt.query_map(params![min_ts, max_ts_bound, acc_param], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?.max(0) as u64,
                    r.get::<_, i64>(3)?.max(0) as u64,
                    r.get::<_, i64>(4)?.max(0) as u64,
                    r.get::<_, i64>(5)?.max(0) as u64,
                    r.get::<_, i64>(6)?.max(0) as u64,
                ))
            }) {
                for (ts, model, tin, tcr, tcw, tout, tth) in rows.flatten() {
                    if let Some(dt) = DateTime::<Utc>::from_timestamp(ts, 0) {
                        let h = dt.with_timezone(&Local).hour().min(23) as usize;
                        let b = &mut buckets[h];
                        b.requests += 1;
                        b.input_tokens += tin;
                        b.cache_read_tokens += tcr;
                        b.output_tokens += tout;
                        b.thinking_tokens += tth;
                        b.cost_usd += compute_cost_usd_with_cw(&model, tin, tcr, tcw, tout);
                    }
                }
            }
        }
        by_hour = buckets;
    }

    let by_day: Vec<UsageDayStat> = day_map.into_values().collect();
    let (available_min_day, available_max_day) = query_available_day_bounds(conn);

    let mut by_model: Vec<UsageModelStat> = model_map
        .into_values()
        .map(|agg| {
            let rate = resolve_model_rate(&agg.display_model);
            let cost = compute_cost_usd_with_cw(
                &agg.display_model,
                agg.input_tokens,
                agg.cache_read_tokens,
                agg.cache_write_tokens,
                agg.output_tokens,
            );
            let prompt_total = agg.input_tokens + agg.cache_read_tokens;
            let hit_rate = if prompt_total > 0 {
                (agg.cache_read_tokens as f64 / prompt_total as f64) * 100.0
            } else {
                0.0
            };
            let total_timed_ms = agg.timed_ttft_ms.saturating_add(agg.timed_gen_ms);
            let avg_tokens_per_sec = if total_timed_ms >= 200 && agg.timed_out_tokens > 0 {
                agg.timed_out_tokens as f64 / (total_timed_ms as f64 / 1000.0)
            } else {
                0.0
            };
            let avg_ttft_ms = if agg.timed_requests > 0 {
                agg.timed_ttft_ms as f64 / agg.timed_requests as f64
            } else if agg.all_ttft_count > 0 {
                agg.all_ttft_sum_ms as f64 / agg.all_ttft_count as f64
            } else {
                0.0
            };
            let avg_duration_ms = if agg.timed_requests > 0 {
                (agg.timed_ttft_ms + agg.timed_gen_ms) as f64 / agg.timed_requests as f64
            } else {
                0.0
            };
            UsageModelStat {
                model: agg.display_model,
                base_model: agg.base_model,
                reasoning_effort: agg.reasoning_effort,
                requests: agg.requests,
                input_tokens: agg.input_tokens,
                cache_read_tokens: agg.cache_read_tokens,
                output_tokens: agg.output_tokens,
                thinking_tokens: agg.thinking_tokens,
                total_tokens: agg.input_tokens
                    + agg.cache_read_tokens
                    + agg.cache_write_tokens
                    + agg.output_tokens,
                cache_hit_rate: hit_rate,
                cost_usd: cost,
                rate_in: rate.in_rate,
                rate_out: rate.out_rate,
                rate_cr: rate.cr_rate,
                timed_requests: agg.timed_requests,
                avg_tokens_per_sec,
                avg_ttft_ms,
                avg_duration_ms,
            }
        })
        .collect();
    by_model.sort_by(|a, b| b.total_tokens.cmp(&a.total_tokens));

    let mut by_account: Vec<UsageAccountStat> = acc_map
        .into_iter()
        .map(|(account, (requests, total_tokens, cost_usd))| UsageAccountStat {
            account,
            requests,
            total_tokens,
            cost_usd,
        })
        .collect();
    by_account.sort_by(|a, b| {
        b.cost_usd
            .partial_cmp(&a.cost_usd)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let total_prompt = total_in + total_cr;
    let cache_hit_rate = if total_prompt > 0 {
        (total_cr as f64 / total_prompt as f64) * 100.0
    } else {
        0.0
    };
    let total_e2e_ms = total_timed_ttft_ms.saturating_add(total_timed_gen_ms);
    let avg_tokens_per_sec = if total_e2e_ms >= 200 && total_timed_out_tokens > 0 {
        total_timed_out_tokens as f64 / (total_e2e_ms as f64 / 1000.0)
    } else {
        0.0
    };
    let avg_ttft_ms = if total_timed_requests > 0 {
        total_timed_ttft_ms as f64 / total_timed_requests as f64
    } else if total_all_ttft_count > 0 {
        total_all_ttft_sum_ms as f64 / total_all_ttft_count as f64
    } else {
        0.0
    };

    Ok(UsageSummary {
        range_days: filter.range_days,
        selected_day,
        window_start_ts: if min_ts > 0 { Some(min_ts) } else { None },
        window_end_ts: max_ts_exclusive,
        total_requests,
        total_input_tokens: total_in,
        total_cache_read_tokens: total_cr,
        total_output_tokens: total_out,
        total_thinking_tokens: total_think,
        total_tokens: total_in + total_cr + total_cw + total_out,
        cache_hit_rate,
        total_cost_usd: total_cost,
        total_cost_cny: total_cost * CNY_FX,
        avg_tokens_per_sec,
        avg_ttft_ms,
        timed_requests: total_timed_requests,
        by_day,
        by_hour,
        by_model,
        by_account,
        available_min_day,
        available_max_day,
        last_collected_at: Utc::now().timestamp(),
    })
}

#[cfg(test)]
pub(crate) fn query_usage_summary_in_conn(
    conn: &Connection,
    range_days: i64,
) -> Result<UsageSummary, String> {
    query_usage_summary_filtered_in_conn(
        conn,
        &UsageSummaryFilter {
            range_days,
            ..Default::default()
        },
    )
}

pub fn query_usage_summary_filtered(filter: UsageSummaryFilter) -> Result<UsageSummary, String> {
    let ver = USAGE_DATA_VERSION.load(Ordering::Relaxed);
    let cache_key = format!(
        "d={}|day={}|s={:?}|e={:?}|a={}|today={}",
        filter.range_days,
        filter.day.as_deref().unwrap_or(""),
        filter.start_ts,
        filter.end_ts,
        filter.account.as_deref().unwrap_or(""),
        Local::now().format("%Y-%m-%d")
    );
    if let Ok(guard) = SUMMARY_CACHE.lock() {
        if let Some((cached_ver, cached_summary)) = guard.get(&cache_key) {
            if *cached_ver == ver {
                return Ok(cached_summary.clone());
            }
        }
    }

    let conn = open_usage_db()?;
    let summary = query_usage_summary_filtered_in_conn(&conn, &filter)?;

    if let Ok(mut guard) = SUMMARY_CACHE.lock() {
        if guard.len() > 48 {
            guard.clear();
        }
        guard.insert(cache_key, (ver, summary.clone()));
    }

    Ok(summary)
}

pub fn query_usage_summary(range_days: i64) -> Result<UsageSummary, String> {
    query_usage_summary_filtered(UsageSummaryFilter {
        range_days,
        ..Default::default()
    })
}

#[derive(Debug, Clone, Default)]
pub struct UsageRequestsFilter {
    pub limit: usize,
    pub model_filter: Option<String>,
    pub search: Option<String>,
    pub day: Option<String>,
    pub start_ts: Option<i64>,
    pub end_ts: Option<i64>,
    pub account: Option<String>,
}

pub(crate) fn query_usage_requests_filtered_in_conn(
    conn: &Connection,
    filter: &UsageRequestsFilter,
) -> Result<Vec<UsageRequestItem>, String> {
    let limit = filter.limit.clamp(1, 2000);
    let mf = filter
        .model_filter
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let q = filter.search.as_deref().unwrap_or("").trim().to_lowercase();
    let acc_filter = filter
        .account
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_lowercase();

    let (min_ts, max_ts_bound) = if let Some(day_s) = filter
        .day
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some((s, e)) = local_day_bounds(day_s) {
            (s, e)
        } else {
            (filter.start_ts.unwrap_or(0), filter.end_ts.unwrap_or(i64::MAX))
        }
    } else {
        (filter.start_ts.unwrap_or(0), filter.end_ts.unwrap_or(i64::MAX))
    };

    let fetch_cap = if mf.is_empty() && q.is_empty() {
        limit as i64
    } else {
        (limit * 6).max(600).min(12000) as i64
    };

    let mut out = Vec::new();
    let mut stmt = conn
        .prepare(
            "SELECT event_key, ts, day, account, model, session_id, tok_in, tok_cache_read, tok_cache_write, tok_out, tok_thinking, cost_usd, ttft_ms, gen_duration_ms, reasoning_effort, source
             FROM usage_events
             WHERE ts >= ?1 AND ts < ?2
               AND (?3 = '' OR lower(account) = ?3)
             ORDER BY ts DESC
             LIMIT ?4",
        )
        .map_err(|e| format!("查询请求记录失败: {e}"))?;

    let rows = stmt
        .query_map(params![min_ts, max_ts_bound, acc_filter, fetch_cap], |r| {
            let model: String = r.get(4)?;
            let tin = r.get::<_, i64>(6)?.max(0) as u64;
            let tcr = r.get::<_, i64>(7)?.max(0) as u64;
            let tcw = r.get::<_, i64>(8).unwrap_or(0).max(0) as u64;
            let tout = r.get::<_, i64>(9)?.max(0) as u64;
            let tth = r.get::<_, i64>(10)?.max(0) as u64;
            let ttft_ms = r.get::<_, i64>(12).unwrap_or(0).max(0) as u64;
            let gen_duration_ms = r.get::<_, i64>(13).unwrap_or(0).max(0) as u64;
            let stored_effort = r.get::<_, String>(14).unwrap_or_default();
            let raw_source = r.get::<_, String>(15).unwrap_or_default();
            let exact_cost = compute_cost_usd_with_cw(&model, tin, tcr, tcw, tout);
            let (_, reasoning_effort) = parse_model_and_effort(
                &model,
                if stored_effort.trim().is_empty() {
                    None
                } else {
                    Some(stored_effort.as_str())
                },
            );
            let total_ms = ttft_ms.saturating_add(gen_duration_ms);
            let tokens_per_sec = if total_ms >= 200 && tout > 0 {
                tout as f64 / (total_ms as f64 / 1000.0)
            } else {
                0.0
            };
            let source = if raw_source.trim().is_empty() {
                "antigravity".to_string()
            } else {
                raw_source
            };
            Ok(UsageRequestItem {
                event_key: r.get(0)?,
                ts: r.get(1)?,
                day: r.get(2)?,
                account: r.get(3)?,
                model,
                reasoning_effort,
                session_id: r.get(5)?,
                input_tokens: tin,
                cache_read_tokens: tcr,
                output_tokens: tout,
                thinking_tokens: tth,
                cost_usd: exact_cost,
                ttft_ms,
                gen_duration_ms,
                tokens_per_sec,
                source,
            })
        })
        .map_err(|e| format!("读取请求记录失败: {e}"))?;

    for item in rows.flatten() {
        if !mf.is_empty() && !item.model.to_lowercase().contains(&mf) {
            continue;
        }
        if !q.is_empty()
            && !item.model.to_lowercase().contains(&q)
            && !item.account.to_lowercase().contains(&q)
            && !item.session_id.to_lowercase().contains(&q)
            && !item.reasoning_effort.to_lowercase().contains(&q)
            && !item.source.to_lowercase().contains(&q)
        {
            continue;
        }
        out.push(item);
        if out.len() >= limit {
            break;
        }
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) fn query_usage_requests_in_conn(
    conn: &Connection,
    limit: usize,
    model_filter: Option<&str>,
    search: Option<&str>,
) -> Result<Vec<UsageRequestItem>, String> {
    query_usage_requests_filtered_in_conn(
        conn,
        &UsageRequestsFilter {
            limit,
            model_filter: model_filter.map(|s| s.to_string()),
            search: search.map(|s| s.to_string()),
            ..Default::default()
        },
    )
}

pub fn query_usage_requests_filtered(
    filter: UsageRequestsFilter,
) -> Result<Vec<UsageRequestItem>, String> {
    let conn = open_usage_db()?;
    query_usage_requests_filtered_in_conn(&conn, &filter)
}

#[allow(dead_code)]
pub fn query_usage_requests(
    limit: usize,
    model_filter: Option<&str>,
    search: Option<&str>,
) -> Result<Vec<UsageRequestItem>, String> {
    query_usage_requests_filtered(UsageRequestsFilter {
        limit,
        model_filter: model_filter.map(|s| s.to_string()),
        search: search.map(|s| s.to_string()),
        ..Default::default()
    })
}

/// Import historical Antigravity usage events from an external AgentUsage SQLite database (`usage.db`).
/// Read-only source open, deduplicated by `event_key`, and exact cost computed via official rates.
pub fn import_from_agentusage_db(db_path: &std::path::Path) -> Result<usize, String> {
    if !db_path.exists() {
        return Err(format!("未找到历史用量数据库：{}", db_path.display()));
    }
    let uri = format!(
        "file:{}?mode=ro",
        db_path.to_string_lossy().replace('\\', "/")
    );
    let src = Connection::open_with_flags(
        &uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )
    .map_err(|e| format!("只读打开外部用量库失败: {e}"))?;

    let mut dst = open_usage_db()?;
    let mut inserted = 0usize;
    let tx = dst
        .transaction()
        .map_err(|e| format!("开启导入事务失败: {e}"))?;

    {
        let mut stmt = src
            .prepare(
                "SELECT event_key, ts, day, model, session_id, tok_in, tok_cache_read, tok_out
                 FROM usage_events WHERE app = 'antigravity'",
            )
            .map_err(|e| format!("读取外部用量表失败: {e}"))?;

        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, i64>(5)?.max(0) as u64,
                    r.get::<_, i64>(6)?.max(0) as u64,
                    r.get::<_, i64>(7)?.max(0) as u64,
                ))
            })
            .map_err(|e| format!("遍历外部用量记录失败: {e}"))?;

        for row in rows.flatten() {
            let (key, ts, raw_day, model, sid_raw, tin, tcr, tout) = row;
            if tin == 0 && tcr == 0 && tout == 0 {
                continue;
            }
            let day = if ts > 0 { local_day_from_ts(ts) } else { raw_day };
            let sid = sid_raw.strip_prefix("agy:").unwrap_or(&sid_raw).to_string();
            let cost = compute_cost_usd(&model, tin, tcr, tout);
            if let Ok(n) = tx.execute(
                "INSERT OR IGNORE INTO usage_events
                 (event_key, ts, day, account, model, session_id, tok_in, tok_cache_read, tok_out, tok_thinking, cost_usd)
                 VALUES (?1, ?2, ?3, '未记录账号（历史会话）', ?4, ?5, ?6, ?7, ?8, 0, ?9)",
                params![key, ts, day, model, sid, tin as i64, tcr as i64, tout as i64, cost],
            ) {
                inserted += n;
            }
        }
    }

    tx.commit().map_err(|e| format!("提交历史用量导入失败: {e}"))?;
    if inserted > 0 {
        bump_usage_cache_version();
    }
    Ok(inserted)
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
pub struct UsageSyncBundle {
    /// Compact tuple: (event_key, ts, day, account, model, session_id, tok_in, tok_cache_read, tok_out, tok_thinking, cost_usd)
    pub events: Vec<(String, i64, String, String, String, String, u64, u64, u64, u64, f64)>,
    /// (session_id, account, updated_at)
    pub session_accounts: Vec<(String, String, i64)>,
    /// (session_id, account, seen_at)
    pub session_spans: Vec<(String, String, i64)>,
    /// Optional per-event timing & attribution metadata (100% backward-compatible with older peers):
    /// (event_key, ttft_ms, gen_duration_ms, reasoning_effort, source)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub event_metrics: Vec<(String, u64, u64, String, String)>,
}

pub(crate) fn export_usage_sync_bundle_in_conn(
    conn: &Connection,
    since_ts: i64,
) -> Result<UsageSyncBundle, String> {
    let mut events = Vec::new();
    let mut event_metrics = Vec::new();
    {
        let mut stmt = conn
            .prepare(
                "SELECT event_key, ts, day, account, model, session_id, tok_in, tok_cache_read, tok_out, tok_thinking, cost_usd,
                        ttft_ms, gen_duration_ms, reasoning_effort, source
                 FROM usage_events
                 WHERE ts >= ?1",
            )
            .map_err(|e| format!("查询待同步用量事件失败: {e}"))?;
        let rows = stmt
            .query_map(params![since_ts], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, i64>(6)?.max(0) as u64,
                    r.get::<_, i64>(7)?.max(0) as u64,
                    r.get::<_, i64>(8)?.max(0) as u64,
                    r.get::<_, i64>(9)?.max(0) as u64,
                    r.get::<_, f64>(10)?,
                    r.get::<_, i64>(11).unwrap_or(0).max(0) as u64,
                    r.get::<_, i64>(12).unwrap_or(0).max(0) as u64,
                    r.get::<_, String>(13).unwrap_or_default(),
                    r.get::<_, String>(14).unwrap_or_default(),
                ))
            })
            .map_err(|e| format!("遍历待同步用量事件失败: {e}"))?;
        for row in rows.flatten() {
            let (
                key,
                ts,
                day,
                acc,
                model,
                sid,
                tin,
                tcr,
                tout,
                tth,
                cost,
                ttft_ms,
                gen_duration_ms,
                effort,
                source,
            ) = row;
            if ttft_ms > 0
                || gen_duration_ms > 0
                || !effort.trim().is_empty()
                || (!source.trim().is_empty() && source != "antigravity")
            {
                event_metrics.push((key.clone(), ttft_ms, gen_duration_ms, effort, source));
            }
            events.push((key, ts, day, acc, model, sid, tin, tcr, tout, tth, cost));
        }
    }

    let mut session_accounts = Vec::new();
    if let Ok(mut stmt) =
        conn.prepare("SELECT session_id, account, updated_at FROM session_accounts")
    {
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))
        }) {
            for row in rows.flatten() {
                session_accounts.push(row);
            }
        }
    }

    let mut session_spans = Vec::new();
    if let Ok(mut stmt) =
        conn.prepare("SELECT session_id, account, seen_at FROM session_account_spans")
    {
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))
        }) {
            for row in rows.flatten() {
                session_spans.push(row);
            }
        }
    }

    Ok(UsageSyncBundle {
        events,
        session_accounts,
        session_spans,
        event_metrics,
    })
}

/// Export local usage events with `ts >= since_ts` (use `since_ts = 0` for full initial merge)
/// plus all session-to-account attribution mappings.
pub fn export_usage_sync_bundle(since_ts: i64) -> Result<UsageSyncBundle, String> {
    let conn = open_usage_db()?;
    export_usage_sync_bundle_in_conn(&conn, since_ts)
}

pub(crate) fn merge_usage_sync_bundle_in_conn(
    conn: &mut Connection,
    bundle: &UsageSyncBundle,
) -> Result<(usize, usize), String> {
    let tx = conn
        .transaction()
        .map_err(|e| format!("开启用量合并事务失败: {e}"))?;

    let mut changed = 0usize;
    {
        let mut stmt = tx
            .prepare_cached(
                "INSERT INTO usage_events
                 (event_key, ts, day, account, model, session_id, tok_in, tok_cache_read, tok_out, tok_thinking, cost_usd)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                 ON CONFLICT(event_key) DO UPDATE SET
                   account = CASE
                     WHEN usage_events.account IN ('', 'local-antigravity', '未记录账号（历史会话）')
                          AND excluded.account NOT IN ('', 'local-antigravity', '未记录账号（历史会话）')
                     THEN excluded.account
                     ELSE usage_events.account
                   END
                 WHERE usage_events.account IN ('', 'local-antigravity', '未记录账号（历史会话）')
                   AND excluded.account NOT IN ('', 'local-antigravity', '未记录账号（历史会话）')",
            )
            .map_err(|e| format!("准备用量合并语句失败: {e}"))?;

        for (key, ts, raw_day, acc, model, sid, tin, tcr, tout, tth, cost) in &bundle.events {
            let norm_day = if *ts > 0 {
                local_day_from_ts(*ts)
            } else {
                raw_day.clone()
            };
            if let Ok(n) = stmt.execute(params![
                key,
                ts,
                norm_day,
                acc,
                model,
                sid,
                *tin as i64,
                *tcr as i64,
                *tout as i64,
                *tth as i64,
                cost
            ]) {
                changed += n;
            }
        }
    }

    if !bundle.event_metrics.is_empty() {
        let mut m_stmt = tx
            .prepare_cached(
                "UPDATE usage_events
                 SET ttft_ms = CASE WHEN ttft_ms = 0 AND ?2 > 0 THEN ?2 ELSE ttft_ms END,
                     gen_duration_ms = CASE WHEN gen_duration_ms = 0 AND ?3 > 0 THEN ?3 ELSE gen_duration_ms END,
                     reasoning_effort = CASE WHEN reasoning_effort = '' AND ?4 != '' THEN ?4 ELSE reasoning_effort END,
                     source = CASE WHEN (source = '' OR source = 'antigravity') AND ?5 != '' AND ?5 != 'antigravity' THEN ?5 ELSE source END
                 WHERE event_key = ?1
                   AND (
                     (ttft_ms = 0 AND ?2 > 0)
                     OR (gen_duration_ms = 0 AND ?3 > 0)
                     OR (reasoning_effort = '' AND ?4 != '')
                     OR ((source = '' OR source = 'antigravity') AND ?5 != '' AND ?5 != 'antigravity')
                   )",
            )
            .map_err(|e| format!("准备耗时指标回填语句失败: {e}"))?;

        for (key, ttft_ms, gen_duration_ms, effort, source) in &bundle.event_metrics {
            if let Ok(n) = m_stmt.execute(params![
                key,
                *ttft_ms as i64,
                *gen_duration_ms as i64,
                effort.trim(),
                source.trim(),
            ]) {
                changed += n;
            }
        }
    }

    for (sid, acc, upd) in &bundle.session_accounts {
        if sid.is_empty() || !acc.contains('@') {
            continue;
        }
        let _ = tx.execute(
            "INSERT INTO session_accounts (session_id, account, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(session_id) DO UPDATE SET
               account = CASE WHEN excluded.updated_at >= session_accounts.updated_at THEN excluded.account ELSE session_accounts.account END,
               updated_at = MAX(session_accounts.updated_at, excluded.updated_at)",
            params![sid, acc, upd],
        );
    }

    for (sid, acc, seen) in &bundle.session_spans {
        if sid.is_empty() || !acc.contains('@') {
            continue;
        }
        let exists: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM session_account_spans WHERE session_id = ?1 AND account = ?2 AND seen_at = ?3",
                params![sid, acc, seen],
                |r| r.get(0),
            )
            .unwrap_or(0);
        if exists == 0 {
            let _ = tx.execute(
                "INSERT INTO session_account_spans (session_id, account, seen_at) VALUES (?1, ?2, ?3)",
                params![sid, acc, seen],
            );
        }
    }

    tx.commit().map_err(|e| format!("提交用量合并事务失败: {e}"))?;

    let deduped = dedup_cross_session_fork_events_in_conn(conn);
    changed += deduped;

    let total: usize = conn
        .query_row("SELECT COUNT(*) FROM usage_events", [], |r| r.get::<_, i64>(0))
        .unwrap_or(0)
        .max(0) as usize;
    Ok((changed, total))
}

/// Idempotently merge a remote `UsageSyncBundle` into local `usage.db` in a single transaction.
/// Guarantees zero double-counting via `event_key` primary key, and lets known real emails
/// upgrade previously unattributed (`未记录账号（历史会话）`) records.
/// Returns `(merged_changes, total_events_after_merge)`.
pub fn merge_usage_sync_bundle(bundle: &UsageSyncBundle) -> Result<(usize, usize), String> {
    let mut conn = open_usage_db()?;
    let (changed, total) = merge_usage_sync_bundle_in_conn(&mut conn, bundle)?;
    if changed > 0 {
        bump_usage_cache_version();
    }
    Ok((changed, total))
}

// ============================================================================
// Quota Reset Observation, Custom Reset Markers & Per-Cycle Usage Accounting
// ============================================================================

/// Observe a freshly fetched account `QuotaSnapshot` and automatically record either:
/// 1. `natural_7d`: official 7-day `reset_time` advanced forward by >= 1 hour;
/// 2. `official_manual`: 7d remaining quota jumped upward by >= 15% to >= 90% even when `reset_time`
///    did not advance (typical when staff manually reset/refill quota mid-cycle).
pub(crate) fn observe_account_quota_reset_in_conn(
    conn: &Connection,
    email: &str,
    snap: &QuotaSnapshot,
    now: i64,
) -> Result<Option<String>, String> {
    let em = email.trim().to_lowercase();
    if em.is_empty() || !snap.seven_day.is_verified() {
        return Ok(None);
    }
    let new_pct = snap.seven_day.remaining_pct.clamp(0.0, 100.0);
    let new_reset_ts = parse_rfc3339_ts(snap.seven_day.reset_time.as_deref());

    let prev: Option<(f64, Option<i64>)> = conn
        .query_row(
            "SELECT remaining_7d_pct, reset_7d_ts FROM quota_observations WHERE account = ?1",
            params![&em],
            |r| Ok((r.get::<_, f64>(0)?, r.get::<_, Option<i64>>(1)?)),
        )
        .ok();

    let mut detected_kind: Option<String> = None;

    if let Some((prev_pct, prev_reset_ts)) = prev {
        // Signal 1: official 7-day reset timestamp advanced forward by >= 1 hour
        let natural_advanced = match (prev_reset_ts, new_reset_ts) {
            (Some(p), Some(n)) => n - p >= 3600,
            _ => false,
        };

        if natural_advanced {
            if let Some(nr) = new_reset_ts {
                let cycle_start = (nr - SEVEN_DAYS_SECS).min(now);
                let dup: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM quota_reset_events
                         WHERE scope = 'account' AND account = ?1 AND source = 'natural_7d'
                           AND ABS(reset_ts - ?2) <= 3600",
                        params![&em, cycle_start],
                        |r| r.get(0),
                    )
                    .unwrap_or(0);
                if dup == 0 {
                    let note = format!(
                        "官方 7 天周期自然重置（余量 {:.1}% → {:.1}%）",
                        prev_pct, new_pct
                    );
                    let _ = conn.execute(
                        "INSERT INTO quota_reset_events
                         (scope, account, reset_ts, source, note, prev_remaining_pct, new_remaining_pct, next_reset_ts, created_at)
                         VALUES ('account', ?1, ?2, 'natural_7d', ?3, ?4, ?5, ?6, ?7)",
                        params![&em, cycle_start, note, prev_pct, new_pct, Some(nr), now],
                    );
                    detected_kind = Some("natural_7d".to_string());
                }
            }
        } else if (new_pct - prev_pct) >= 15.0 && new_pct >= 90.0 {
            // Signal 2: staff manually reset / refilled quota mid-cycle
            let dup: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM quota_reset_events
                     WHERE scope = 'account' AND account = ?1 AND source = 'official_manual'
                       AND ABS(reset_ts - ?2) <= 1800",
                    params![&em, now],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if dup == 0 {
                let note = format!(
                    "自动侦测官方手动重置（7d 余量 {:.1}% → {:.1}%）",
                    prev_pct, new_pct
                );
                let _ = conn.execute(
                    "INSERT INTO quota_reset_events
                     (scope, account, reset_ts, source, note, prev_remaining_pct, new_remaining_pct, next_reset_ts, created_at)
                     VALUES ('account', ?1, ?2, 'official_manual', ?3, ?4, ?5, ?6, ?7)",
                    params![&em, now, note, prev_pct, new_pct, new_reset_ts, now],
                );
                detected_kind = Some("official_manual".to_string());
            }
        }
    }

    let _ = conn.execute(
        "INSERT INTO quota_observations (account, remaining_7d_pct, reset_7d_ts, updated_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(account) DO UPDATE SET
           remaining_7d_pct = excluded.remaining_7d_pct,
           reset_7d_ts = excluded.reset_7d_ts,
           updated_at = excluded.updated_at",
        params![&em, new_pct, new_reset_ts, now],
    );

    if detected_kind.is_some() {
        bump_usage_cache_version();
    }
    Ok(detected_kind)
}

pub fn observe_account_quota_reset(email: &str, snap: &QuotaSnapshot) -> Result<Option<String>, String> {
    let conn = open_usage_db()?;
    let now = Utc::now().timestamp();
    observe_account_quota_reset_in_conn(&conn, email, snap, now)
}

pub(crate) fn add_quota_reset_marker_in_conn(
    conn: &Connection,
    scope: &str,
    account: Option<&str>,
    reset_ts: i64,
    note: &str,
    now: i64,
) -> Result<QuotaResetEventRecord, String> {
    let norm_scope = if scope.trim().eq_ignore_ascii_case("account") {
        "account"
    } else {
        "global"
    };
    let norm_acc = if norm_scope == "account" {
        let em = account.unwrap_or("").trim().to_lowercase();
        if em.is_empty() {
            return Err("单账号校正重置起点时必须指定账号邮箱".to_string());
        }
        em
    } else {
        String::new()
    };
    if reset_ts <= 1_577_836_800 || reset_ts > now + 86_400 {
        return Err("重置时间戳超出有效范围".to_string());
    }
    let clean_note = if note.trim().is_empty() {
        if norm_scope == "global" {
            "手动标记全池重置起点".to_string()
        } else {
            "手动校正账号重置起点".to_string()
        }
    } else {
        note.trim().to_string()
    };

    conn.execute(
        "INSERT INTO quota_reset_events
         (scope, account, reset_ts, source, note, prev_remaining_pct, new_remaining_pct, next_reset_ts, created_at)
         VALUES (?1, ?2, ?3, 'user_manual', ?4, NULL, NULL, NULL, ?5)",
        params![norm_scope, &norm_acc, reset_ts, &clean_note, now],
    )
    .map_err(|e| format!("写入重置起点记录失败: {e}"))?;

    let id = conn.last_insert_rowid();
    Ok(QuotaResetEventRecord {
        id,
        scope: norm_scope.to_string(),
        account: norm_acc,
        reset_ts,
        source: "user_manual".to_string(),
        note: clean_note,
        prev_remaining_pct: None,
        new_remaining_pct: None,
        next_reset_ts: None,
        created_at: now,
    })
}

pub fn add_quota_reset_marker(
    scope: &str,
    account: Option<&str>,
    reset_ts: Option<i64>,
    note: Option<&str>,
) -> Result<QuotaResetEventRecord, String> {
    let conn = open_usage_db()?;
    let now = Utc::now().timestamp();
    let ts = reset_ts.unwrap_or(now);
    let rec = add_quota_reset_marker_in_conn(&conn, scope, account, ts, note.unwrap_or(""), now)?;
    bump_usage_cache_version();
    Ok(rec)
}

pub(crate) fn delete_quota_reset_marker_in_conn(conn: &Connection, id: i64) -> Result<bool, String> {
    let n = conn
        .execute("DELETE FROM quota_reset_events WHERE id = ?1", params![id])
        .map_err(|e| format!("删除重置起点记录失败: {e}"))?;
    Ok(n > 0)
}

pub fn delete_quota_reset_marker(id: i64) -> Result<bool, String> {
    let conn = open_usage_db()?;
    let deleted = delete_quota_reset_marker_in_conn(&conn, id)?;
    if deleted {
        bump_usage_cache_version();
    }
    Ok(deleted)
}

fn load_quota_reset_events_in_conn(
    conn: &Connection,
    limit: usize,
) -> Vec<QuotaResetEventRecord> {
    let mut out = Vec::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT id, scope, account, reset_ts, source, note, prev_remaining_pct, new_remaining_pct, next_reset_ts, created_at
         FROM quota_reset_events
         ORDER BY reset_ts DESC, id DESC
         LIMIT ?1",
    ) {
        if let Ok(rows) = stmt.query_map(params![limit as i64], |r| {
            Ok(QuotaResetEventRecord {
                id: r.get(0)?,
                scope: r.get(1)?,
                account: r.get(2)?,
                reset_ts: r.get(3)?,
                source: r.get(4)?,
                note: r.get(5)?,
                prev_remaining_pct: r.get(6)?,
                new_remaining_pct: r.get(7)?,
                next_reset_ts: r.get(8)?,
                created_at: r.get(9)?,
            })
        }) {
            for item in rows.flatten() {
                out.push(item);
            }
        }
    }
    out
}

/// Infer the dominant pool-wide 7-day cycle start timestamp from active accounts' official `reset_7d`.
/// Clusters starts into 2-hour buckets and takes the earliest start of the largest cluster so one
/// staggered account does not skew the main weekly cohort.
fn infer_pool_anchor_start_ts(accounts: &[AccountRecord], now: i64) -> i64 {
    let mut starts: Vec<i64> = Vec::new();
    for a in accounts {
        if let Some(ref q) = a.quota {
            if let Some(next_ts) = parse_rfc3339_ts(q.seven_day.reset_time.as_deref()) {
                let start_ts = next_ts - SEVEN_DAYS_SECS;
                if start_ts <= now + 3600 && start_ts >= now - 14 * 86_400 {
                    starts.push(start_ts);
                }
            }
        }
    }
    if starts.is_empty() {
        return local_calendar_range_start_ts(7).unwrap_or(now - SEVEN_DAYS_SECS);
    }
    let mut buckets: HashMap<i64, Vec<i64>> = HashMap::new();
    for s in starts {
        let key = s.div_euclid(7200);
        buckets.entry(key).or_default().push(s);
    }
    buckets
        .into_values()
        .max_by(|a, b| {
            a.len()
                .cmp(&b.len())
                .then_with(|| b.iter().min().cmp(&a.iter().min()))
        })
        .and_then(|v| v.into_iter().min())
        .unwrap_or_else(|| local_calendar_range_start_ts(7).unwrap_or(now - SEVEN_DAYS_SECS))
}

/// Single-pass indexed scan that fills `(requests, total_tokens, cost_usd)` for every slice in
/// `ranges` (`(start_ts, end_ts_opt)`) in one shot instead of scanning the table per slice.
fn batch_window_totals(
    conn: &Connection,
    ranges: &[(i64, Option<i64>)],
) -> Vec<(u64, u64, f64)> {
    let mut totals = vec![(0u64, 0u64, 0.0f64); ranges.len()];
    if ranges.is_empty() {
        return totals;
    }
    let min_start = ranges.iter().map(|(s, _)| *s).min().unwrap_or(0);
    let max_end = ranges
        .iter()
        .map(|(_, e)| e.unwrap_or(i64::MAX))
        .max()
        .unwrap_or(i64::MAX);

    if let Ok(mut stmt) = conn.prepare(
        "SELECT ts, model, tok_in, tok_cache_read, tok_cache_write, tok_out
         FROM usage_events
         WHERE ts >= ?1 AND ts < ?2",
    ) {
        if let Ok(rows) = stmt.query_map(params![min_start, max_end], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?.max(0) as u64,
                r.get::<_, i64>(3)?.max(0) as u64,
                r.get::<_, i64>(4).unwrap_or(0).max(0) as u64,
                r.get::<_, i64>(5)?.max(0) as u64,
            ))
        }) {
            for (ts, model, tin, tcr, tcw, tout) in rows.flatten() {
                let toks = tin + tcr + tcw + tout;
                let cost = compute_cost_usd_with_cw(&model, tin, tcr, tcw, tout);
                for (idx, &(s, e_opt)) in ranges.iter().enumerate() {
                    if ts >= s && ts < e_opt.unwrap_or(i64::MAX) {
                        totals[idx].0 += 1;
                        totals[idx].1 += toks;
                        totals[idx].2 += cost;
                        break;
                    }
                }
            }
        }
    }
    totals
}

fn resolve_account_cycle_start(
    email_lower: &str,
    official_next_reset_ts: Option<i64>,
    acc_events: &[&QuotaResetEventRecord],
    latest_global_manual: Option<&QuotaResetEventRecord>,
    pool_anchor_start_ts: i64,
    now: i64,
) -> (i64, String, String, Option<i64>) {
    let inferred = official_next_reset_ts
        .map(|nr| nr - SEVEN_DAYS_SECS)
        .filter(|&s| s <= now + 3600);

    let latest_acc_manual = acc_events
        .iter()
        .copied()
        .filter(|e| e.source == "user_manual")
        .max_by_key(|e| (e.created_at, e.id));

    let latest_acc_auto = acc_events
        .iter()
        .copied()
        .filter(|e| e.source != "user_manual")
        .max_by_key(|e| (e.reset_ts, e.id));

    // Latest manual override between account-specific and global user_manual
    let chosen_manual: Option<&QuotaResetEventRecord> = match (latest_acc_manual, latest_global_manual) {
        (Some(a), Some(g)) => {
            if (a.created_at, a.id) >= (g.created_at, g.id) {
                Some(a)
            } else {
                Some(g)
            }
        }
        (Some(a), None) => Some(a),
        (None, Some(g)) => Some(g),
        (None, None) => None,
    };

    // Baseline automatic start: newer of auto-observed reset event vs official 7d inferred start
    let auto_baseline: Option<(i64, String, String, Option<i64>)> = match (latest_acc_auto, inferred) {
        (Some(ev), Some(inf)) => {
            if ev.reset_ts >= inf - 600 {
                Some((ev.reset_ts, ev.source.clone(), ev.note.clone(), Some(ev.id)))
            } else {
                Some((
                    inf,
                    "inferred_7d".to_string(),
                    "按官方 7 天重置时间推算".to_string(),
                    None,
                ))
            }
        }
        (Some(ev), None) => Some((ev.reset_ts, ev.source.clone(), ev.note.clone(), Some(ev.id))),
        (None, Some(inf)) => Some((
            inf,
            "inferred_7d".to_string(),
            "按官方 7 天重置时间推算".to_string(),
            None,
        )),
        (None, None) => None,
    };

    if let Some(m) = chosen_manual {
        // Respect manual anchor unless a newer automatic reset occurred AFTER the manual reset time
        let superseded_by_auto = match auto_baseline {
            Some((auto_ts, ref src, _, _)) => {
                let threshold = if src == "official_manual" { 300 } else { 3600 };
                auto_ts > m.reset_ts + threshold
            }
            None => false,
        };
        if !superseded_by_auto {
            let note = if m.note.is_empty() {
                if m.scope == "global" {
                    "全池手动重置起点".to_string()
                } else {
                    format!("已手动校正 {email_lower} 周期起点")
                }
            } else {
                m.note.clone()
            };
            return (m.reset_ts, "user_manual".to_string(), note, Some(m.id));
        }
    }

    auto_baseline.unwrap_or_else(|| {
        (
            pool_anchor_start_ts,
            "global_fallback".to_string(),
            "使用全池周重置基准".to_string(),
            None,
        )
    })
}

/// Build an aggregated `UsageSummary` across per-account heterogeneous cycle start timestamps
/// (`email_lower -> cycle_start_ts`), keeping each account strictly within its own reset cycle.
fn build_per_account_cycles_summary_in_conn(
    conn: &Connection,
    account_starts: &HashMap<String, i64>,
    min_bound_ts: i64,
    unattr_start_ts: i64,
    now: i64,
) -> (UsageSummary, u64, u64, f64) {
    let mut total_requests = 0u64;
    let mut total_in = 0u64;
    let mut total_cr = 0u64;
    let mut total_cw = 0u64;
    let mut total_out = 0u64;
    let mut total_think = 0u64;
    let mut total_cost = 0.0f64;
    let mut total_timed_requests = 0u64;
    let mut total_timed_out_tokens = 0u64;
    let mut total_timed_gen_ms = 0u64;
    let mut total_timed_ttft_ms = 0u64;
    let mut total_all_ttft_count = 0u64;
    let mut total_all_ttft_sum_ms = 0u64;

    let mut unattr_reqs = 0u64;
    let mut unattr_tokens = 0u64;
    let mut unattr_cost = 0.0f64;

    let mut day_map: std::collections::BTreeMap<String, UsageDayStat> =
        std::collections::BTreeMap::new();
    let mut model_map: HashMap<(String, String), ModelAgg> = HashMap::new();
    let mut acc_map: HashMap<String, (u64, u64, f64)> = HashMap::new();

    if let Ok(mut stmt) = conn.prepare(
        "SELECT ts, day, account, model, reasoning_effort,
                tok_in, tok_cache_read, tok_cache_write, tok_out, tok_thinking, ttft_ms, gen_duration_ms
         FROM usage_events
         WHERE ts >= ?1 AND ts <= ?2",
    ) {
        if let Ok(rows) = stmt.query_map(params![min_bound_ts, now + 60], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4).unwrap_or_default(),
                r.get::<_, i64>(5)?.max(0) as u64,
                r.get::<_, i64>(6)?.max(0) as u64,
                r.get::<_, i64>(7).unwrap_or(0).max(0) as u64,
                r.get::<_, i64>(8)?.max(0) as u64,
                r.get::<_, i64>(9)?.max(0) as u64,
                r.get::<_, i64>(10).unwrap_or(0).max(0) as u64,
                r.get::<_, i64>(11).unwrap_or(0).max(0) as u64,
            ))
        }) {
            for (ts, day, acc, model, stored_effort, tin, tcr, tcw, tout, tth, ttft_ms, gen_ms) in
                rows.flatten()
            {
                let acc_low = acc.trim().to_lowercase();
                let cost = compute_cost_usd_with_cw(&model, tin, tcr, tcw, tout);
                if let Some(&start_ts) = account_starts.get(&acc_low) {
                    if ts < start_ts {
                        continue;
                    }
                    total_requests += 1;
                    total_in += tin;
                    total_cr += tcr;
                    total_cw += tcw;
                    total_out += tout;
                    total_think += tth;
                    total_cost += cost;

                    let timed = ttft_ms.saturating_add(gen_ms) >= 200 && tout > 0;
                    if timed {
                        total_timed_requests += 1;
                        total_timed_out_tokens += tout;
                        total_timed_gen_ms += gen_ms;
                        total_timed_ttft_ms += ttft_ms;
                    }
                    if ttft_ms > 0 {
                        total_all_ttft_count += 1;
                        total_all_ttft_sum_ms += ttft_ms;
                    }

                    let d_entry = day_map.entry(day.clone()).or_insert(UsageDayStat {
                        day,
                        requests: 0,
                        input_tokens: 0,
                        cache_read_tokens: 0,
                        output_tokens: 0,
                        thinking_tokens: 0,
                        cost_usd: 0.0,
                    });
                    d_entry.requests += 1;
                    d_entry.input_tokens += tin;
                    d_entry.cache_read_tokens += tcr;
                    d_entry.output_tokens += tout;
                    d_entry.thinking_tokens += tth;
                    d_entry.cost_usd += cost;

                    let hint_opt = if stored_effort.trim().is_empty() {
                        None
                    } else {
                        Some(stored_effort.as_str())
                    };
                    let (base_model, effort) = parse_model_and_effort(&model, hint_opt);
                    let display_label = if effort == "Standard" {
                        base_model.clone()
                    } else {
                        format!("{base_model} ({effort})")
                    };
                    let m_key = (base_model.clone(), effort.clone());
                    let m_entry = model_map.entry(m_key).or_insert_with(|| ModelAgg {
                        display_model: display_label,
                        base_model,
                        reasoning_effort: effort,
                        ..Default::default()
                    });
                    m_entry.requests += 1;
                    m_entry.input_tokens += tin;
                    m_entry.cache_read_tokens += tcr;
                    m_entry.cache_write_tokens += tcw;
                    m_entry.output_tokens += tout;
                    m_entry.thinking_tokens += tth;
                    if timed {
                        m_entry.timed_requests += 1;
                        m_entry.timed_out_tokens += tout;
                        m_entry.timed_gen_ms += gen_ms;
                        m_entry.timed_ttft_ms += ttft_ms;
                    }
                    if ttft_ms > 0 {
                        m_entry.all_ttft_count += 1;
                        m_entry.all_ttft_sum_ms += ttft_ms;
                    }

                    let a_entry = acc_map.entry(acc).or_insert((0, 0, 0.0));
                    a_entry.0 += 1;
                    a_entry.1 += tin + tcr + tcw + tout;
                    a_entry.2 += cost;
                } else if !acc.contains('@') && ts >= unattr_start_ts {
                    unattr_reqs += 1;
                    unattr_tokens += tin + tcr + tcw + tout;
                    unattr_cost += cost;
                }
            }
        }
    }

    let (available_min_day, available_max_day) = query_available_day_bounds(conn);
    let by_day: Vec<UsageDayStat> = day_map.into_values().collect();
    let mut by_model: Vec<UsageModelStat> = model_map
        .into_values()
        .map(|agg| {
            let rate = resolve_model_rate(&agg.display_model);
            let cost = compute_cost_usd_with_cw(
                &agg.display_model,
                agg.input_tokens,
                agg.cache_read_tokens,
                agg.cache_write_tokens,
                agg.output_tokens,
            );
            let prompt_total = agg.input_tokens + agg.cache_read_tokens;
            let hit_rate = if prompt_total > 0 {
                (agg.cache_read_tokens as f64 / prompt_total as f64) * 100.0
            } else {
                0.0
            };
            let total_timed_ms = agg.timed_ttft_ms.saturating_add(agg.timed_gen_ms);
            let avg_tokens_per_sec = if total_timed_ms >= 200 && agg.timed_out_tokens > 0 {
                agg.timed_out_tokens as f64 / (total_timed_ms as f64 / 1000.0)
            } else {
                0.0
            };
            let avg_ttft_ms = if agg.timed_requests > 0 {
                agg.timed_ttft_ms as f64 / agg.timed_requests as f64
            } else if agg.all_ttft_count > 0 {
                agg.all_ttft_sum_ms as f64 / agg.all_ttft_count as f64
            } else {
                0.0
            };
            let avg_duration_ms = if agg.timed_requests > 0 {
                (agg.timed_ttft_ms + agg.timed_gen_ms) as f64 / agg.timed_requests as f64
            } else {
                0.0
            };
            UsageModelStat {
                model: agg.display_model,
                base_model: agg.base_model,
                reasoning_effort: agg.reasoning_effort,
                requests: agg.requests,
                input_tokens: agg.input_tokens,
                cache_read_tokens: agg.cache_read_tokens,
                output_tokens: agg.output_tokens,
                thinking_tokens: agg.thinking_tokens,
                total_tokens: agg.input_tokens
                    + agg.cache_read_tokens
                    + agg.cache_write_tokens
                    + agg.output_tokens,
                cache_hit_rate: hit_rate,
                cost_usd: cost,
                rate_in: rate.in_rate,
                rate_out: rate.out_rate,
                rate_cr: rate.cr_rate,
                timed_requests: agg.timed_requests,
                avg_tokens_per_sec,
                avg_ttft_ms,
                avg_duration_ms,
            }
        })
        .collect();
    by_model.sort_by(|a, b| b.total_tokens.cmp(&a.total_tokens));

    let mut by_account: Vec<UsageAccountStat> = acc_map
        .into_iter()
        .map(|(account, (requests, total_tokens, cost_usd))| UsageAccountStat {
            account,
            requests,
            total_tokens,
            cost_usd,
        })
        .collect();
    by_account.sort_by(|a, b| {
        b.cost_usd
            .partial_cmp(&a.cost_usd)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let total_prompt = total_in + total_cr;
    let cache_hit_rate = if total_prompt > 0 {
        (total_cr as f64 / total_prompt as f64) * 100.0
    } else {
        0.0
    };
    let total_e2e_ms = total_timed_ttft_ms.saturating_add(total_timed_gen_ms);
    let avg_tokens_per_sec = if total_e2e_ms >= 200 && total_timed_out_tokens > 0 {
        total_timed_out_tokens as f64 / (total_e2e_ms as f64 / 1000.0)
    } else {
        0.0
    };
    let avg_ttft_ms = if total_timed_requests > 0 {
        total_timed_ttft_ms as f64 / total_timed_requests as f64
    } else if total_all_ttft_count > 0 {
        total_all_ttft_sum_ms as f64 / total_all_ttft_count as f64
    } else {
        0.0
    };

    let summary = UsageSummary {
        range_days: 7,
        selected_day: None,
        window_start_ts: Some(min_bound_ts),
        window_end_ts: None,
        total_requests,
        total_input_tokens: total_in,
        total_cache_read_tokens: total_cr,
        total_output_tokens: total_out,
        total_thinking_tokens: total_think,
        total_tokens: total_in + total_cr + total_cw + total_out,
        cache_hit_rate,
        total_cost_usd: total_cost,
        total_cost_cny: total_cost * CNY_FX,
        avg_tokens_per_sec,
        avg_ttft_ms,
        timed_requests: total_timed_requests,
        by_day,
        by_hour: Vec::new(),
        by_model,
        by_account,
        available_min_day,
        available_max_day,
        last_collected_at: now,
    };

    (summary, unattr_reqs, unattr_tokens, unattr_cost)
}

pub(crate) fn query_reset_cycle_report_in_conn(
    conn: &Connection,
    accounts: &[AccountRecord],
    mode: &str,
    selected_cycle_id: Option<&str>,
    now: i64,
) -> Result<ResetCycleReport, String> {
    let norm_mode = if mode.trim().eq_ignore_ascii_case("global_cycle") {
        "global_cycle"
    } else {
        "per_account"
    };
    let all_events = load_quota_reset_events_in_conn(conn, 120);
    let global_events: Vec<&QuotaResetEventRecord> = all_events
        .iter()
        .filter(|e| e.scope == "global")
        .collect();
    let latest_global_manual = global_events
        .iter()
        .copied()
        .filter(|e| e.source == "user_manual")
        .max_by_key(|e| (e.created_at, e.id));

    let mut account_events_map: HashMap<String, Vec<&QuotaResetEventRecord>> = HashMap::new();
    for ev in all_events.iter().filter(|e| e.scope == "account") {
        account_events_map
            .entry(ev.account.trim().to_lowercase())
            .or_default()
            .push(ev);
    }

    let pool_anchor_start_ts = infer_pool_anchor_start_ts(accounts, now);

    // Build global cycle boundaries combining manual global markers + 8 rolling weekly cohorts
    // anchored on `pool_anchor_start_ts` so past weeks can be inspected immediately.
    struct Boundary {
        ts: i64,
        source: String,
        note: String,
        event_id: Option<i64>,
    }
    let mut raw_boundaries: Vec<Boundary> = Vec::new();
    for ev in &global_events {
        raw_boundaries.push(Boundary {
            ts: ev.reset_ts,
            source: ev.source.clone(),
            note: ev.note.clone(),
            event_id: Some(ev.id),
        });
    }
    let min_db_ts: i64 = conn
        .query_row("SELECT COALESCE(MIN(ts), 0) FROM usage_events WHERE ts > 0", [], |r| r.get(0))
        .unwrap_or(0);
    for w in 0..8i64 {
        let w_ts = pool_anchor_start_ts - w * SEVEN_DAYS_SECS;
        if w > 0 && min_db_ts > 0 && (w_ts + SEVEN_DAYS_SECS) < min_db_ts {
            break;
        }
        let near_existing = raw_boundaries
            .iter()
            .any(|b| (b.ts - w_ts).abs() <= 7200);
        if !near_existing {
            raw_boundaries.push(Boundary {
                ts: w_ts,
                source: if w == 0 {
                    "inferred_7d".to_string()
                } else {
                    "natural_7d".to_string()
                },
                note: if w == 0 {
                    "本轮 7 天周周期基准".to_string()
                } else {
                    format!("第 -{w} 周历史周期")
                },
                event_id: None,
            });
        }
    }
    raw_boundaries.sort_by(|a, b| b.ts.cmp(&a.ts).then_with(|| b.event_id.cmp(&a.event_id)));

    let slice_ranges: Vec<(i64, Option<i64>)> = raw_boundaries
        .iter()
        .enumerate()
        .map(|(idx, b)| {
            let end_ts = if idx == 0 { None } else { Some(raw_boundaries[idx - 1].ts) };
            (b.ts, end_ts)
        })
        .collect();
    let slice_totals = batch_window_totals(conn, &slice_ranges);

    let mut global_cycles: Vec<GlobalResetCycleSlice> = Vec::new();
    for (idx, b) in raw_boundaries.iter().enumerate() {
        let end_ts = slice_ranges[idx].1;
        let (reqs, toks, cost) = slice_totals[idx];
        let id = if idx == 0 {
            "current".to_string()
        } else if let Some(eid) = b.event_id {
            format!("event:{eid}")
        } else {
            format!("week:{}", b.ts)
        };
        let range_str = match end_ts {
            None => format!("{} ~ 至今", format_local_short_ts(b.ts)),
            Some(e) => format!("{} ~ {}", format_local_short_ts(b.ts), format_local_short_ts(e)),
        };
        let prefix = if idx == 0 {
            if b.source == "user_manual" && !b.note.is_empty() {
                b.note.clone()
            } else {
                "本轮重置后".to_string()
            }
        } else if b.source == "user_manual" && !b.note.is_empty() {
            b.note.clone()
        } else {
            format!("历史周期 #{idx}")
        };
        global_cycles.push(GlobalResetCycleSlice {
            id,
            label: format!("{prefix} ({range_str})"),
            start_ts: b.ts,
            end_ts,
            source: b.source.clone(),
            note: b.note.clone(),
            event_id: b.event_id,
            is_current: idx == 0,
            requests: reqs,
            total_tokens: toks,
            cost_usd: cost,
        });
    }

    let wanted_id = selected_cycle_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("current");
    let chosen_slice = global_cycles
        .iter()
        .find(|c| c.id == wanted_id)
        .or_else(|| global_cycles.first())
        .cloned()
        .unwrap_or_else(|| GlobalResetCycleSlice {
            id: "current".to_string(),
            label: format!("本轮重置后 ({} ~ 至今)", format_local_short_ts(pool_anchor_start_ts)),
            start_ts: pool_anchor_start_ts,
            end_ts: None,
            source: "inferred_7d".to_string(),
            note: String::new(),
            event_id: None,
            is_current: true,
            requests: 0,
            total_tokens: 0,
            cost_usd: 0.0,
        });

    // Resolve per-account cycle windows first, then aggregate ALL accounts in ONE indexed pass!
    struct AccountCycleMeta<'a> {
        acc: &'a AccountRecord,
        em_low: String,
        cycle_start_ts: i64,
        cycle_end_ts: Option<i64>,
        end_bound: i64,
        reset_source: String,
        reset_note: String,
        reset_event_id: Option<i64>,
    }

    let mut metas: Vec<AccountCycleMeta<'_>> = Vec::new();
    let mut account_windows: HashMap<String, (i64, i64)> = HashMap::new();
    let mut account_start_map: HashMap<String, i64> = HashMap::new();
    let mut known_emails: std::collections::HashSet<String> = std::collections::HashSet::new();

    for acc in accounts {
        let em_low = acc.email.trim().to_lowercase();
        if em_low.is_empty() || !known_emails.insert(em_low.clone()) {
            continue;
        }
        let official_next_reset = acc
            .quota
            .as_ref()
            .and_then(|q| parse_rfc3339_ts(q.seven_day.reset_time.as_deref()));
        let acc_evs = account_events_map
            .get(&em_low)
            .map(|v| v.as_slice())
            .unwrap_or(&[]);

        let (cycle_start_ts, cycle_end_ts, reset_source, reset_note, reset_event_id) =
            if norm_mode == "global_cycle" && !chosen_slice.is_current {
                (
                    chosen_slice.start_ts,
                    chosen_slice.end_ts,
                    chosen_slice.source.clone(),
                    chosen_slice.note.clone(),
                    chosen_slice.event_id,
                )
            } else {
                let (s_ts, src, note, eid) = resolve_account_cycle_start(
                    &em_low,
                    official_next_reset,
                    acc_evs,
                    latest_global_manual,
                    pool_anchor_start_ts,
                    now,
                );
                (s_ts, official_next_reset, src, note, eid)
            };

        let end_bound = if norm_mode == "global_cycle" && !chosen_slice.is_current {
            chosen_slice.end_ts.unwrap_or(now + 60)
        } else {
            now + 60
        };

        account_start_map.insert(em_low.clone(), cycle_start_ts);
        account_windows.insert(em_low.clone(), (cycle_start_ts, end_bound));
        metas.push(AccountCycleMeta {
            acc,
            em_low,
            cycle_start_ts,
            cycle_end_ts,
            end_bound,
            reset_source,
            reset_note,
            reset_event_id,
        });
    }

    let min_cycle_start = account_start_map
        .values()
        .copied()
        .min()
        .unwrap_or(chosen_slice.start_ts)
        .min(chosen_slice.start_ts);
    let extra_end = if norm_mode == "global_cycle" && !chosen_slice.is_current {
        chosen_slice.end_ts.unwrap_or(now + 60)
    } else {
        now + 60
    };
    let max_scan_end = account_windows
        .values()
        .map(|&(_, e)| e)
        .max()
        .unwrap_or(extra_end)
        .max(extra_end);

    // Single indexed scan across `[min_cycle_start, max_scan_end)` aggregates both known & historical accounts
    #[derive(Default)]
    struct AccCycleAgg {
        raw_email: String,
        reqs: u64,
        tin: u64,
        tcr: u64,
        tcw: u64,
        tout: u64,
        tth: u64,
        cost: f64,
    }
    let mut agg_map: HashMap<String, AccCycleAgg> = HashMap::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT ts, account, model, tok_in, tok_cache_read, tok_cache_write, tok_out, tok_thinking
         FROM usage_events
         WHERE ts >= ?1 AND ts < ?2",
    ) {
        if let Ok(rows) = stmt.query_map(params![min_cycle_start, max_scan_end], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?.max(0) as u64,
                r.get::<_, i64>(4)?.max(0) as u64,
                r.get::<_, i64>(5).unwrap_or(0).max(0) as u64,
                r.get::<_, i64>(6)?.max(0) as u64,
                r.get::<_, i64>(7)?.max(0) as u64,
            ))
        }) {
            for (ts, acc_raw, model, i, cr, cw, o, th) in rows.flatten() {
                let low = acc_raw.trim().to_lowercase();
                if low.is_empty() || !low.contains('@') {
                    continue;
                }
                let (win_s, win_e) = account_windows
                    .get(&low)
                    .copied()
                    .unwrap_or((chosen_slice.start_ts, extra_end));
                if ts < win_s || ts >= win_e {
                    continue;
                }
                let entry = agg_map.entry(low).or_insert_with(|| AccCycleAgg {
                    raw_email: acc_raw,
                    ..Default::default()
                });
                entry.reqs += 1;
                entry.tin += i;
                entry.tcr += cr;
                entry.tcw += cw;
                entry.tout += o;
                entry.tth += th;
                entry.cost += compute_cost_usd_with_cw(&model, i, cr, cw, o);
            }
        }
    }

    let mut per_account_cycles: Vec<AccountResetCycleStat> = Vec::new();
    let is_live_cycle = norm_mode == "per_account" || chosen_slice.is_current;

    for m in metas {
        let _ = m.end_bound;
        let agg = agg_map.remove(&m.em_low).unwrap_or_default();
        let total_tokens = agg.tin + agg.tcr + agg.tcw + agg.tout;
        let prompt_total = agg.tin + agg.tcr;
        let cache_hit_rate = if prompt_total > 0 {
            (agg.tcr as f64 / prompt_total as f64) * 100.0
        } else {
            0.0
        };

        let remaining_7d_pct = if is_live_cycle {
            m.acc
                .quota
                .as_ref()
                .filter(|q| q.seven_day.is_verified())
                .map(|q| q.seven_day.remaining_pct.clamp(0.0, 100.0))
        } else {
            None
        };
        let remaining_5h_pct = if is_live_cycle {
            m.acc
                .quota
                .as_ref()
                .filter(|q| q.five_hour.is_verified())
                .map(|q| q.five_hour.remaining_pct.clamp(0.0, 100.0))
        } else {
            None
        };
        let used_7d_pct = remaining_7d_pct.map(|r| (100.0 - r).clamp(0.0, 100.0));

        let (tokens_per_1pct, cost_per_1pct, est_full_cycle_tokens) = match used_7d_pct {
            Some(used) if used >= 1.0 && total_tokens > 0 => {
                let t_per = total_tokens as f64 / used;
                let c_per = agg.cost / used;
                (Some(t_per), Some(c_per), Some(t_per * 100.0))
            }
            _ => (None, None, None),
        };

        let plan_tier = m
            .acc
            .quota
            .as_ref()
            .map(|q| q.plan_tier.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "FREE".to_string());

        per_account_cycles.push(AccountResetCycleStat {
            email: m.acc.email.clone(),
            label: m.acc.label.clone(),
            plan_tier,
            tos_status: m.acc.tos_status.clone(),
            cycle_start_ts: m.cycle_start_ts,
            cycle_end_ts: m.cycle_end_ts,
            reset_source: m.reset_source,
            reset_note: m.reset_note,
            reset_event_id: m.reset_event_id,
            remaining_7d_pct,
            used_7d_pct,
            remaining_5h_pct,
            requests: agg.reqs,
            input_tokens: agg.tin,
            cache_read_tokens: agg.tcr,
            output_tokens: agg.tout,
            thinking_tokens: agg.tth,
            total_tokens,
            cache_hit_rate,
            cost_usd: agg.cost,
            tokens_per_1pct,
            cost_per_1pct,
            est_full_cycle_tokens,
        });
    }

    // Include remaining historical/removed email accounts that had usage in the window
    for (low, agg) in agg_map {
        if agg.reqs == 0 {
            continue;
        }
        account_start_map.insert(low, chosen_slice.start_ts);
        let total_tokens = agg.tin + agg.tcr + agg.tcw + agg.tout;
        let prompt_total = agg.tin + agg.tcr;
        per_account_cycles.push(AccountResetCycleStat {
            email: agg.raw_email,
            label: Some("历史/已移除账号".to_string()),
            plan_tier: "UNKNOWN".to_string(),
            tos_status: "unknown".to_string(),
            cycle_start_ts: chosen_slice.start_ts,
            cycle_end_ts: chosen_slice.end_ts,
            reset_source: "global_fallback".to_string(),
            reset_note: "使用全池周重置基准".to_string(),
            reset_event_id: None,
            remaining_7d_pct: None,
            used_7d_pct: None,
            remaining_5h_pct: None,
            requests: agg.reqs,
            input_tokens: agg.tin,
            cache_read_tokens: agg.tcr,
            output_tokens: agg.tout,
            thinking_tokens: agg.tth,
            total_tokens,
            cache_hit_rate: if prompt_total > 0 {
                (agg.tcr as f64 / prompt_total as f64) * 100.0
            } else {
                0.0
            },
            cost_usd: agg.cost,
            tokens_per_1pct: None,
            cost_per_1pct: None,
            est_full_cycle_tokens: None,
        });
    }

    per_account_cycles.sort_by(|a, b| {
        b.total_tokens
            .cmp(&a.total_tokens)
            .then_with(|| {
                b.used_7d_pct
                    .unwrap_or(-1.0)
                    .partial_cmp(&a.used_7d_pct.unwrap_or(-1.0))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| a.email.cmp(&b.email))
    });

    let (summary, unattributed_requests, unattributed_tokens, unattributed_cost_usd, active_start, active_end) =
        if norm_mode == "global_cycle" {
            let sum = query_usage_summary_filtered_in_conn(
                conn,
                &UsageSummaryFilter {
                    range_days: 7,
                    start_ts: Some(chosen_slice.start_ts),
                    end_ts: chosen_slice.end_ts,
                    ..Default::default()
                },
            )?;
            let (mut ur, mut ut, mut uc) = (0u64, 0u64, 0.0f64);
            for a in &sum.by_account {
                if !a.account.contains('@') {
                    ur += a.requests;
                    ut += a.total_tokens;
                    uc += a.cost_usd;
                }
            }
            (sum, ur, ut, uc, chosen_slice.start_ts, chosen_slice.end_ts)
        } else {
            let (sum, ur, ut, uc) = build_per_account_cycles_summary_in_conn(
                conn,
                &account_start_map,
                min_cycle_start,
                pool_anchor_start_ts,
                now,
            );
            (sum, ur, ut, uc, pool_anchor_start_ts, None)
        };

    let normalized_day_fixes = read_normalized_day_fix_count(conn);

    Ok(ResetCycleReport {
        generated_at: now,
        mode: norm_mode.to_string(),
        selected_cycle_id: chosen_slice.id,
        active_window_start_ts: active_start,
        active_window_end_ts: active_end,
        summary,
        per_account_cycles,
        unattributed_tokens,
        unattributed_cost_usd,
        unattributed_requests,
        global_cycles,
        recent_reset_events: all_events.into_iter().take(40).collect(),
        normalized_day_fixes,
    })
}

pub fn query_reset_cycle_report(
    accounts: &[AccountRecord],
    mode: &str,
    selected_cycle_id: Option<&str>,
) -> Result<ResetCycleReport, String> {
    let conn = open_usage_db()?;
    let now = Utc::now().timestamp();
    query_reset_cycle_report_in_conn(&conn, accounts, mode, selected_cycle_id, now)
}

pub(crate) fn backfill_session_events_in_tx(
    tx: &Connection,
    acc: &str,
    sid: &str,
    recent_cutoff: i64,
) {
    let _ = tx.execute(
        "UPDATE usage_events SET account = ?1
         WHERE session_id = ?2
           AND ts >= ?3
           AND account IN ('local-antigravity', '未记录账号（历史会话）')",
        params![acc, sid, recent_cutoff],
    );
}

pub fn quick_usage_watermark() -> (i64, i64) {
    let Ok(conn) = open_usage_db() else {
        return (0, 0);
    };
    conn.query_row(
        "SELECT COUNT(*), COALESCE(MAX(ts), 0) FROM usage_events",
        [],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
    )
    .unwrap_or((0, 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_varint(mut v: u64, out: &mut Vec<u8>) {
        loop {
            let mut b = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            out.push(b);
            if v == 0 {
                break;
            }
        }
    }

    fn pb_varint_field(field_no: u32, val: u64) -> Vec<u8> {
        let mut buf = Vec::new();
        encode_varint(((field_no as u64) << 3) | 0, &mut buf);
        encode_varint(val, &mut buf);
        buf
    }

    fn pb_bytes_field(field_no: u32, payload: &[u8]) -> Vec<u8> {
        let mut buf = Vec::new();
        encode_varint(((field_no as u64) << 3) | 2, &mut buf);
        encode_varint(payload.len() as u64, &mut buf);
        buf.extend_from_slice(payload);
        buf
    }

    #[test]
    fn test_pb_duration_ms_and_decode_gen_metadata_full() {
        // Duration: 1s + 250_000_000ns = 1250ms
        let mut ttft_pb = Vec::new();
        ttft_pb.extend(pb_varint_field(1, 1));
        ttft_pb.extend(pb_varint_field(2, 250_000_000));
        assert_eq!(pb_duration_ms(&ttft_pb), 1250);

        // Duration: 4s + 500_000_000ns = 4500ms
        let mut gen_pb = Vec::new();
        gen_pb.extend(pb_varint_field(1, 4));
        gen_pb.extend(pb_varint_field(2, 500_000_000));
        assert_eq!(pb_duration_ms(&gen_pb), 4500);

        // usage: f1=100(sys), f2=300(in), f3=900(out), f5=5000(cr), f9=420(thinking)
        let mut usage_pb = Vec::new();
        usage_pb.extend(pb_varint_field(1, 100));
        usage_pb.extend(pb_varint_field(2, 300));
        usage_pb.extend(pb_varint_field(3, 900));
        usage_pb.extend(pb_varint_field(5, 5000));
        usage_pb.extend(pb_varint_field(9, 420));

        // wrap: f4=usage, f11=ttft, f12=gen_duration, f21=model
        let mut wrap_pb = Vec::new();
        wrap_pb.extend(pb_bytes_field(4, &usage_pb));
        wrap_pb.extend(pb_bytes_field(11, &ttft_pb));
        wrap_pb.extend(pb_bytes_field(12, &gen_pb));
        wrap_pb.extend(pb_bytes_field(21, b"Gemini 4 Neon"));

        // root.f3.f28 = "gemini-4-neon-xhigh"
        let r3_pb = pb_bytes_field(28, b"gemini-4-neon-xhigh");

        let mut root_pb = Vec::new();
        root_pb.extend(pb_bytes_field(1, &wrap_pb));
        root_pb.extend(pb_bytes_field(3, &r3_pb));

        let ev = decode_gen_metadata(&root_pb).expect("should decode gen_metadata");
        assert_eq!(ev.model, "Gemini 4 Neon");
        assert_eq!(ev.cfg_hint.as_deref(), Some("gemini-4-neon-xhigh"));
        assert_eq!(ev.tok_in, 300);
        assert_eq!(ev.tok_out, 900);
        assert_eq!(ev.tok_cr, 5000);
        assert_eq!(ev.tok_cw, 0);
        assert_eq!(ev.tok_thinking, 420);
        assert_eq!(ev.ttft_ms, 1250);
        assert_eq!(ev.gen_duration_ms, 4500);

        let (base, effort) = parse_model_and_effort(&ev.model, ev.cfg_hint.as_deref());
        assert_eq!(base, "Gemini 4 Neon");
        assert_eq!(effort, "XHigh");
    }

    #[test]
    fn test_parse_model_and_effort_variants() {
        assert_eq!(
            parse_model_and_effort("Gemini 4 Neon (XHigh)", None),
            ("Gemini 4 Neon".to_string(), "XHigh".to_string())
        );
        assert_eq!(
            parse_model_and_effort("gemini-4-neon-high", None),
            ("gemini-4-neon".to_string(), "High".to_string())
        );
        assert_eq!(
            parse_model_and_effort("gemini-4-neon-xhigh:paid", None),
            ("gemini-4-neon".to_string(), "XHigh".to_string())
        );
        assert_eq!(
            parse_model_and_effort("Claude Opus 5.5 (High)", None),
            ("Claude Opus 5.5".to_string(), "High".to_string())
        );
        assert_eq!(
            parse_model_and_effort("Gemini 4 Carbon (Medium)", None),
            ("Gemini 4 Carbon".to_string(), "Medium".to_string())
        );
        assert_eq!(
            parse_model_and_effort("gemini-3.8-flash-low", None),
            ("gemini-3.8-flash".to_string(), "Low".to_string())
        );
        assert_eq!(
            parse_model_and_effort("gemini-3.8-flash-minimal", None),
            ("gemini-3.8-flash".to_string(), "Minimal".to_string())
        );
        assert_eq!(
            parse_model_and_effort("antigravity-pro-orchestrator", None),
            ("antigravity-pro".to_string(), "Orchestrator".to_string())
        );
        assert_eq!(
            parse_model_and_effort("Claude Sonnet 4.6 (Thinking)", Some("medium")),
            ("Claude Sonnet 4.6".to_string(), "Medium".to_string())
        );
        assert_eq!(
            parse_model_and_effort("gemini-2.5-flash", None),
            ("gemini-2.5-flash".to_string(), "Standard".to_string())
        );
    }

    #[test]
    fn test_schema_migration_clears_scanned_files_once_and_weighted_speed_summary() {
        let conn = Connection::open_in_memory().unwrap();
        // 模拟老版本数据库结构（无 ttft_ms / gen_duration_ms / reasoning_effort / source 列）
        conn.execute_batch(
            "
            CREATE TABLE usage_events (
                event_key TEXT PRIMARY KEY,
                ts INTEGER NOT NULL,
                day TEXT NOT NULL,
                account TEXT NOT NULL,
                model TEXT NOT NULL,
                session_id TEXT NOT NULL,
                tok_in INTEGER NOT NULL,
                tok_cache_read INTEGER NOT NULL,
                tok_out INTEGER NOT NULL,
                tok_thinking INTEGER NOT NULL DEFAULT 0,
                cost_usd REAL NOT NULL
            );
            CREATE TABLE scanned_files (
                path TEXT PRIMARY KEY,
                mtime INTEGER NOT NULL,
                size INTEGER NOT NULL
            );
            INSERT INTO scanned_files (path, mtime, size) VALUES ('old.db', 100, 200);
            ",
        )
        .unwrap();

        // 首次迁移必须补列并清空 scanned_files 触发回填
        init_usage_schema(&conn).unwrap();
        let remaining: i64 = conn
            .query_row("SELECT COUNT(*) FROM scanned_files", [], |r| r.get(0))
            .unwrap();
        assert_eq!(remaining, 0, "首次新增速率列后必须清空 scanned_files");

        // 再次运行 init_usage_schema 必须幂等且保留新的 scanned_files 记录
        conn.execute(
            "INSERT INTO scanned_files (path, mtime, size) VALUES ('new.db', 300, 400)",
            [],
        )
        .unwrap();
        init_usage_schema(&conn).unwrap();
        let kept: i64 = conn
            .query_row("SELECT COUNT(*) FROM scanned_files", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kept, 1, "已迁移库再次打开不得重复清空 scanned_files");

        // 写入 3 条测试事件：
        // 1) Neon XHigh: 1000 out / 5000ms (200 tok/s), ttft=1000ms
        let insert_sample = |event_key: &str,
                             model: &str,
                             effort_hint: Option<&str>,
                             session_id: &str,
                             tok_in: u64,
                             tok_cache_read: u64,
                             tok_out: u64,
                             tok_thinking: u64,
                             ttft_ms: u64,
                             gen_duration_ms: u64| {
{
                let ts = Utc::now().timestamp();
                let day = Local::now().format("%Y-%m-%d").to_string();
                let (_base, effort) = parse_model_and_effort(model, effort_hint);
                let cost = compute_cost_usd(model, tok_in, tok_cache_read, tok_out);
                conn.execute(
                    "INSERT INTO usage_events
                     (event_key, ts, day, account, model, session_id, tok_in, tok_cache_read, tok_out, tok_thinking, cost_usd, ttft_ms, gen_duration_ms, reasoning_effort, source)
                     VALUES (?1, ?2, ?3, 'alice@example.com', ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 'gateway')",
                    params![
                        event_key,
                        ts,
                        day,
                        model,
                        session_id,
                        tok_in as i64,
                        tok_cache_read as i64,
                        tok_out as i64,
                        tok_thinking as i64,
                        cost,
                        ttft_ms as i64,
                        gen_duration_ms as i64,
                        effort
                    ],
                )
                .unwrap();
            }
        };

        insert_sample("gw:1", "Gemini 4 Neon (XHigh)", None, "sess-1", 500, 1500, 1000, 300, 1000, 5000);

        // 2) Neon XHigh: 500 out, ttft=2000ms, gen=5000ms -> e2e = 7000ms
        // 加权端到端有效速率应为 (1000+500) / ((1000+5000 + 2000+5000)/1000.0) = 1500 / 13.0 = 115.3846 tok/s
        insert_sample("gw:2", "Gemini 4 Neon", Some("xhigh"), "sess-2", 200, 800, 500, 100, 2000, 5000);

        // 3) 极短耗时 (<200ms) 样本不计入 timed_requests 与加权速率
        insert_sample("gw:3", "Gemini 4 Neon (XHigh)", None, "sess-3", 100, 0, 80, 0, 10, 20);

        let summary = query_usage_summary_in_conn(&conn, 30).unwrap();
        assert_eq!(summary.total_requests, 3);
        assert_eq!(summary.timed_requests, 2);
        let expected_weighted = 1500.0 / 13.0;
        assert!((summary.avg_tokens_per_sec - expected_weighted).abs() < 0.05);
        assert!((summary.avg_ttft_ms - 1500.0).abs() < 0.01);
        assert_eq!(summary.by_model.len(), 1);
        let m = &summary.by_model[0];
        assert_eq!(m.base_model, "Gemini 4 Neon");
        assert_eq!(m.reasoning_effort, "XHigh");
        assert_eq!(m.thinking_tokens, 400);
        assert_eq!(m.timed_requests, 2);
        assert!((m.avg_tokens_per_sec - expected_weighted).abs() < 0.05);
        assert!((m.avg_ttft_ms - 1500.0).abs() < 0.01);
        assert!((m.avg_duration_ms - 6500.0).abs() < 0.01);

        let reqs = query_usage_requests_in_conn(&conn, 10, None, None).unwrap();
        assert_eq!(reqs.len(), 3);
        let r1 = reqs.iter().find(|r| r.event_key == "gw:1").unwrap();
        assert_eq!(r1.source, "gateway");
        assert_eq!(r1.reasoning_effort, "XHigh");
        assert!((r1.tokens_per_sec - (1000.0 / 6.0)).abs() < 0.05);
        let r3 = reqs.iter().find(|r| r.event_key == "gw:3").unwrap();
        assert_eq!(r3.tokens_per_sec, 0.0, "total_ms < 200ms 必须返回 0.0");

        // 4) 工具调用大块塞进 TTFT 的真实场景（ttft=25s, gen=1s, out=6000）不得虚高为 6000 tok/s
        insert_sample("gw:4", "Gemini 4 Hydrogen (High)", None, "sess-4", 500, 0, 6000, 200, 25000, 1000);
        let reqs2 = query_usage_requests_in_conn(&conn, 10, None, None).unwrap();
        let r4 = reqs2.iter().find(|r| r.event_key == "gw:4").unwrap();
        assert!((r4.tokens_per_sec - (6000.0 / 26.0)).abs() < 0.1);
    }

    #[test]
    fn test_usage_sync_bundle_preserves_timing_and_backward_compat() {
        let src_conn = Connection::open_in_memory().unwrap();
        init_usage_schema(&src_conn).unwrap();
{
            let ts = Utc::now().timestamp();
            let day = Local::now().format("%Y-%m-%d").to_string();
            let (_base, effort) = parse_model_and_effort("Gemini 4 Neon", Some("high"));
            let cost = compute_cost_usd("Gemini 4 Neon", 300, 500, 1200);
            src_conn
                .execute(
                    "INSERT INTO usage_events
                     (event_key, ts, day, account, model, session_id, tok_in, tok_cache_read, tok_out, tok_thinking, cost_usd, ttft_ms, gen_duration_ms, reasoning_effort, source)
                     VALUES ('gw:sync-1', ?1, ?2, 'alice@example.com', 'Gemini 4 Neon', 'sess-sync', 300, 500, 1200, 400, ?3, 1500, 4500, ?4, 'gateway')",
                    params![ts, day, cost, effort],
                )
                .unwrap();
        }

        let bundle = export_usage_sync_bundle_in_conn(&src_conn, 0).unwrap();
        assert_eq!(bundle.events.len(), 1);
        assert_eq!(bundle.event_metrics.len(), 1);
        assert_eq!(bundle.event_metrics[0].1, 1500);
        assert_eq!(bundle.event_metrics[0].2, 4500);
        assert_eq!(bundle.event_metrics[0].3, "High");
        assert_eq!(bundle.event_metrics[0].4, "gateway");

        // 1) 向后兼容：模拟老版本对端发送的 JSON（不含 event_metrics 字段）
        let legacy_json = serde_json::json!({
            "events": bundle.events,
            "session_accounts": [],
            "session_spans": []
        });
        let legacy_parsed: UsageSyncBundle = serde_json::from_value(legacy_json).unwrap();
        assert!(legacy_parsed.event_metrics.is_empty());

        let mut dst_conn = Connection::open_in_memory().unwrap();
        init_usage_schema(&dst_conn).unwrap();
        // 先按旧格式导入（无耗时）
        let (changed_legacy, _) = merge_usage_sync_bundle_in_conn(&mut dst_conn, &legacy_parsed).unwrap();
        assert_eq!(changed_legacy, 1);
        let reqs_before = query_usage_requests_in_conn(&dst_conn, 5, None, None).unwrap();
        assert_eq!(reqs_before[0].ttft_ms, 0);
        assert_eq!(reqs_before[0].gen_duration_ms, 0);

        // 再收到新版同步包，应自动把耗时、effort、source 精准回填到已有记录！
        let (changed_new, total_after) = merge_usage_sync_bundle_in_conn(&mut dst_conn, &bundle).unwrap();
        assert_eq!(changed_new, 1);
        assert_eq!(total_after, 1);
        let reqs_after = query_usage_requests_in_conn(&dst_conn, 5, None, None).unwrap();
        assert_eq!(reqs_after[0].ttft_ms, 1500);
        assert_eq!(reqs_after[0].gen_duration_ms, 4500);
        assert_eq!(reqs_after[0].reasoning_effort, "High");
        assert_eq!(reqs_after[0].source, "gateway");
        assert!((reqs_after[0].tokens_per_sec - 200.0).abs() < 0.05);
    }

    #[test]
    fn test_switch_events_record_and_query_desc() {
        let conn = Connection::open_in_memory().unwrap();
        init_usage_schema(&conn).unwrap();
        record_switch_event_in_conn(
            &conn,
            1000,
            "primary",
            "Ultra@Example.com",
            "",
            "blocked_verify",
            "ULTRA_20X",
            Some(100.0),
            Some(2.0),
            false,
            "skipped",
            "实时复核余量充足",
        )
        .unwrap();
        record_switch_event_in_conn(
            &conn,
            1010,
            "slot-1",
            "pro1@example.com",
            "pro2@example.com",
            "auto_failover",
            "PRO",
            Some(1.5),
            Some(8.0),
            true,
            "ok",
            "连续 2 次命中并实时确认",
        )
        .unwrap();

        let rows = query_switch_events_in_conn(&conn, 10).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].slot_id, "slot-1");
        assert_eq!(rows[0].trigger_kind, "auto_failover");
        assert!(rows[0].verified_live);
        assert_eq!(rows[1].from_email, "ultra@example.com");
        assert_eq!(rows[1].outcome, "skipped");
        assert!(!rows[1].verified_live);
    }

    #[test]
    fn test_historical_day_normalization_and_single_day_24h_summary() {
        let conn = Connection::open_in_memory().unwrap();
        init_usage_schema(&conn).unwrap();

        // Pick a deterministic local day and two distinct local hours
        let day_str = "2026-10-15";
        let (day_start, _) = local_day_bounds(day_str).expect("valid local day");
        let ts_h09 = day_start + 9 * 3600 + 300;
        let ts_h14 = day_start + 14 * 3600 + 600;
        let ts_prev = day_start - 3600; // previous local day 23:00

        // Deliberately insert a mismatched `day` value (`2026-10-14` for ts_h14) to verify auto-fix
        conn.execute(
            "INSERT INTO usage_events (event_key, ts, day, account, model, session_id, tok_in, tok_cache_read, tok_out, tok_thinking, cost_usd)
             VALUES ('e1', ?1, '2026-10-15', 'a@example.com', 'Gemini 4 Neon', 's1', 1000, 5000, 400, 100, 0.01)",
            params![ts_h09],
        ).unwrap();
        conn.execute(
            "INSERT INTO usage_events (event_key, ts, day, account, model, session_id, tok_in, tok_cache_read, tok_out, tok_thinking, cost_usd)
             VALUES ('e2', ?1, '2026-10-14', 'b@example.com', 'Gemini 4 Neon', 's2', 2000, 8000, 600, 200, 0.02)",
            params![ts_h14],
        ).unwrap();
        conn.execute(
            "INSERT INTO usage_events (event_key, ts, day, account, model, session_id, tok_in, tok_cache_read, tok_out, tok_thinking, cost_usd)
             VALUES ('e0', ?1, '2026-10-14', 'a@example.com', 'Gemini 4 Neon', 's0', 9999, 0, 999, 0, 0.5)",
            params![ts_prev],
        ).unwrap();

        let fixed = normalize_all_days_in_conn(&conn).unwrap();
        assert_eq!(fixed, 1, "only mismatched row e2 should be fixed");
        let fixed_day: String = conn
            .query_row("SELECT day FROM usage_events WHERE event_key = 'e2'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(fixed_day, "2026-10-15");

        let sum = query_usage_summary_filtered_in_conn(
            &conn,
            &UsageSummaryFilter {
                range_days: 1,
                day: Some(day_str.to_string()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(sum.selected_day.as_deref(), Some(day_str));
        assert_eq!(sum.total_requests, 2);
        assert_eq!(sum.total_input_tokens, 3000);
        assert_eq!(sum.total_output_tokens, 1000);
        assert_eq!(sum.by_hour.len(), 24);
        assert_eq!(sum.by_hour[9].requests, 1);
        assert_eq!(sum.by_hour[14].requests, 1);
        assert_eq!(sum.by_hour[23].requests, 0);

        let reqs = query_usage_requests_filtered_in_conn(
            &conn,
            &UsageRequestsFilter {
                limit: 50,
                day: Some(day_str.to_string()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(reqs.len(), 2);
    }

    #[test]
    fn test_quota_reset_detection_official_manual_and_natural_7d() {
        let conn = Connection::open_in_memory().unwrap();
        init_usage_schema(&conn).unwrap();

        let make_snap = |pct: f64, reset_iso: &str| QuotaSnapshot {
            seven_day: crate::models::QuotaWindow {
                remaining_pct: pct,
                reset_time: Some(reset_iso.to_string()),
                status: "ok".to_string(),
            },
            ..Default::default()
        };

        let t0 = 1_796_000_000i64;
        // Baseline observation: 42% left, next reset 2026-12-13T01:00:00Z
        let first = observe_account_quota_reset_in_conn(
            &conn,
            "staff@example.com",
            &make_snap(42.0, "2026-12-13T01:00:00Z"),
            t0,
        )
        .unwrap();
        assert!(first.is_none());

        // Staff manually refills quota mid-cycle: 42% -> 100%, reset_time unchanged!
        let second = observe_account_quota_reset_in_conn(
            &conn,
            "staff@example.com",
            &make_snap(100.0, "2026-12-13T01:00:00Z"),
            t0 + 600,
        )
        .unwrap();
        assert_eq!(second.as_deref(), Some("official_manual"));

        // Duplicate poll 5 minutes later should NOT double-record
        let dup = observe_account_quota_reset_in_conn(
            &conn,
            "staff@example.com",
            &make_snap(100.0, "2026-12-13T01:00:00Z"),
            t0 + 900,
        )
        .unwrap();
        assert!(dup.is_none());

        // One week later, official reset_time advances by 7 days -> natural_7d
        let third = observe_account_quota_reset_in_conn(
            &conn,
            "staff@example.com",
            &make_snap(100.0, "2026-12-20T01:00:00Z"),
            t0 + SEVEN_DAYS_SECS,
        )
        .unwrap();
        assert_eq!(third.as_deref(), Some("natural_7d"));

        let events = load_quota_reset_events_in_conn(&conn, 10);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].source, "natural_7d");
        assert_eq!(events[1].source, "official_manual");
    }

    #[test]
    fn test_reset_cycle_report_per_account_isolation_and_manual_marker() {
        let conn = Connection::open_in_memory().unwrap();
        init_usage_schema(&conn).unwrap();

        let now = 1_796_700_000i64;
        let acc_a_next = now + 3 * 86_400; // started 4 days ago
        let acc_a_start = acc_a_next - SEVEN_DAYS_SECS;
        let acc_b_next = now + 6 * 86_400; // started 1 day ago (staggered)
        let acc_b_start = acc_b_next - SEVEN_DAYS_SECS;

        let mk_acc = |email: &str, rem7: f64, next_ts: i64| AccountRecord {
            email: email.to_string(),
            refresh_token: "1//test".to_string(),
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
                plan_tier: "PRO".to_string(),
                seven_day: crate::models::QuotaWindow {
                    remaining_pct: rem7,
                    reset_time: Some(
                        DateTime::<Utc>::from_timestamp(next_ts, 0)
                            .unwrap()
                            .to_rfc3339(),
                    ),
                    status: "ok".to_string(),
                },
                ..Default::default()
            }),
            totp_secret: None,
            backup_codes: None,
            proxy_url: None,
            added_at: 0,
        };

        let accounts = vec![
            mk_acc("a@example.com", 50.0, acc_a_next),
            mk_acc("b@example.com", 90.0, acc_b_next),
        ];

        // Event for A inside A's cycle
        conn.execute(
            "INSERT INTO usage_events (event_key, ts, day, account, model, session_id, tok_in, tok_cache_read, tok_out, tok_thinking, cost_usd)
             VALUES ('a_in', ?1, ?2, 'a@example.com', 'Gemini 4 Neon', 'sa', 100000, 400000, 50000, 0, 1.0)",
            params![acc_a_start + 3600, local_day_from_ts(acc_a_start + 3600)],
        ).unwrap();
        // Event for B BEFORE B's cycle (should be excluded from B's cycle even though inside A's cycle!)
        conn.execute(
            "INSERT INTO usage_events (event_key, ts, day, account, model, session_id, tok_in, tok_cache_read, tok_out, tok_thinking, cost_usd)
             VALUES ('b_old', ?1, ?2, 'b@example.com', 'Gemini 4 Neon', 'sb1', 900000, 0, 100000, 0, 9.0)",
            params![acc_b_start - 7200, local_day_from_ts(acc_b_start - 7200)],
        ).unwrap();
        // Event for B INSIDE B's cycle
        conn.execute(
            "INSERT INTO usage_events (event_key, ts, day, account, model, session_id, tok_in, tok_cache_read, tok_out, tok_thinking, cost_usd)
             VALUES ('b_in', ?1, ?2, 'b@example.com', 'Gemini 4 Neon', 'sb2', 20000, 80000, 10000, 0, 0.2)",
            params![acc_b_start + 1800, local_day_from_ts(acc_b_start + 1800)],
        ).unwrap();

        let report = query_reset_cycle_report_in_conn(&conn, &accounts, "per_account", None, now).unwrap();
        assert_eq!(report.summary.total_requests, 2);
        assert_eq!(report.summary.total_tokens, 550_000 + 110_000);
        let row_a = report.per_account_cycles.iter().find(|r| r.email == "a@example.com").unwrap();
        assert_eq!(row_a.total_tokens, 550_000);
        // 50% used -> 11,000 tokens per 1%
        assert!((row_a.tokens_per_1pct.unwrap() - 11_000.0).abs() < 1.0);
        let row_b = report.per_account_cycles.iter().find(|r| r.email == "b@example.com").unwrap();
        assert_eq!(row_b.total_tokens, 110_000);

        // User marks a global manual reset at `now - 600` (after both a_in and b_in)
        let ev = add_quota_reset_marker_in_conn(&conn, "global", None, now - 600, "官方公告补偿重置", now).unwrap();
        let after_manual = query_reset_cycle_report_in_conn(&conn, &accounts, "per_account", None, now).unwrap();
        assert_eq!(after_manual.summary.total_requests, 0);
        assert!(delete_quota_reset_marker_in_conn(&conn, ev.id).unwrap());
    }

    #[test]
    fn test_tok_in_no_sys_addition_response_out_fallback_and_cache_write() {
        // Case A: tin > 0 ignores sys_tok; tout == 0 falls back to resp_out + thinking; cw = Tag 4
        let mut usage_a = Vec::new();
        usage_a.extend(pb_varint_field(1, 1525));
        usage_a.extend(pb_varint_field(2, 300));
        usage_a.extend(pb_varint_field(4, 2000));
        usage_a.extend(pb_varint_field(5, 5000));
        usage_a.extend(pb_varint_field(9, 158));
        usage_a.extend(pb_varint_field(10, 60));

        let mut wrap_a = Vec::new();
        wrap_a.extend(pb_bytes_field(4, &usage_a));
        wrap_a.extend(pb_bytes_field(21, b"Claude Sonnet 4.6 (Thinking)"));
        let root_a = pb_bytes_field(1, &wrap_a);

        let ev_a = decode_gen_metadata(&root_a).unwrap();
        assert_eq!(ev_a.tok_in, 300);
        assert_eq!(ev_a.tok_out, 218);
        assert_eq!(ev_a.tok_cw, 2000);
        assert_eq!(ev_a.tok_cr, 5000);
        assert_eq!(ev_a.tok_thinking, 158);

        // Case B: tin == 0 falls back to sys_tok; tout > 0 does NOT add thinking again
        let mut usage_b = Vec::new();
        usage_b.extend(pb_varint_field(1, 1525));
        usage_b.extend(pb_varint_field(3, 900));
        usage_b.extend(pb_varint_field(9, 420));
        usage_b.extend(pb_varint_field(10, 480));

        let mut wrap_b = Vec::new();
        wrap_b.extend(pb_bytes_field(4, &usage_b));
        wrap_b.extend(pb_bytes_field(21, b"Gemini 4 Neon"));
        let root_b = pb_bytes_field(1, &wrap_b);

        let ev_b = decode_gen_metadata(&root_b).unwrap();
        assert_eq!(ev_b.tok_in, 1525);
        assert_eq!(ev_b.tok_out, 900);
    }

    #[test]
    fn test_orchestrator_and_worker_model_restoration() {
        let decode_models = |f19: &str, f21: &str| -> String {
            let mut usage_pb = Vec::new();
            usage_pb.extend(pb_varint_field(2, 100));
            usage_pb.extend(pb_varint_field(3, 50));
            let mut wrap_pb = Vec::new();
            wrap_pb.extend(pb_bytes_field(4, &usage_pb));
            if !f19.is_empty() {
                wrap_pb.extend(pb_bytes_field(19, f19.as_bytes()));
            }
            if !f21.is_empty() {
                wrap_pb.extend(pb_bytes_field(21, f21.as_bytes()));
            }
            let root_pb = pb_bytes_field(1, &wrap_pb);
            decode_gen_metadata(&root_pb).unwrap().model
        };

        assert_eq!(decode_models("gemini-pro-orchestrator", "Orchestrator (Carbon)"), "Gemini 4 Carbon");
        assert_eq!(decode_models("orchestrator-carbon", ""), "Gemini 4 Carbon");
        assert_eq!(decode_models("gemini-pro-orchestrator-g1-pro", "Orchestrator (Argon)"), "Gemini 4 Argon");
        assert_eq!(decode_models("gemini-pro-orchestrator-argon", "unknown"), "Gemini 4 Argon");
        assert_eq!(decode_models("orchestrator-argon", ""), "Gemini 4 Argon");
        assert_eq!(decode_models("gemini-pro-orchestrator-neon", "unknown"), "Gemini 4 Neon");
        assert_eq!(decode_models("orchestrator-neon", "Orchestrator"), "Gemini 4 Neon");
        assert_eq!(decode_models("gemini-flash-worker-agy", "Gemini Flash"), "Gemini 4 Hydrogen");
        assert_eq!(
            decode_models("gemini-flash-worker-agy", "Gemini 4 Hydrogen (Orchestrator)"),
            "Gemini 4 Hydrogen (Orchestrator)"
        );
    }

    #[test]
    fn test_compute_cost_usd_with_cw_and_summary_total_tokens() {
        let conn = Connection::open_in_memory().unwrap();
        init_usage_schema(&conn).unwrap();

        // Claude Sonnet 4.6: in=3.0, out=15.0, cr=0.30, cw=3.75 (per 1M)
        let cost = compute_cost_usd_with_cw("Claude Sonnet 4.6", 1_000_000, 1_000_000, 1_000_000, 1_000_000);
        assert!((cost - (3.0 + 0.30 + 3.75 + 15.0)).abs() < 1e-6);

        let now = Utc::now().timestamp();
        let day = local_day_from_ts(now);
        conn.execute(
            "INSERT INTO usage_events (event_key, ts, day, account, model, session_id, tok_in, tok_cache_read, tok_cache_write, tok_out, tok_thinking, cost_usd)
             VALUES ('cw-1', ?1, ?2, 'alice@example.com', 'Claude Sonnet 4.6', 's-cw', 1000, 10000, 2000, 500, 100, 0.0)",
            params![now, day],
        )
        .unwrap();

        let sum = query_usage_summary_in_conn(&conn, 1).unwrap();
        assert_eq!(sum.total_tokens, 13_500);
        assert_eq!(sum.by_model[0].total_tokens, 13_500);
        assert_eq!(sum.by_account[0].total_tokens, 13_500);
        let expected_cost = (1000.0 * 3.0 + 10000.0 * 0.30 + 2000.0 * 3.75 + 500.0 * 15.0) / 1_000_000.0;
        assert!((sum.total_cost_usd - expected_cost).abs() < 1e-9);
    }

    #[test]
    fn test_collect_official_usage_fork_dedup_exact_ts_and_v2_recalibration() {
        let dir = std::env::temp_dir().join(format!("gh_fork_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        let parent_uuid = "a1d76548-f265-4785-803d-505ab2e6a354";
        let child_uuid = "0845818e-ab17-4143-80e3-49ae85c12e7f";
        let db_path = dir.join(format!("{child_uuid}.db"));

        {
            let src = Connection::open(&db_path).unwrap();
            src.execute_batch(
                "
                CREATE TABLE steps (idx INTEGER PRIMARY KEY, metadata BLOB);
                CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB);
                ",
            )
            .unwrap();

            // Step 0: foreign step pointing to parent_uuid, gen_idx omitted (defaults to 0)
            let ts0_pb = pb_varint_field(1, 1_796_000_100);
            let mut gen_ref0 = Vec::new();
            gen_ref0.extend(pb_bytes_field(1, b"step-uuid-0"));
            gen_ref0.extend(pb_bytes_field(4, parent_uuid.as_bytes()));
            let mut md0 = Vec::new();
            md0.extend(pb_bytes_field(1, &ts0_pb));
            md0.extend(pb_bytes_field(20, &gen_ref0));
            src.execute("INSERT INTO steps (idx, metadata) VALUES (0, ?1)", params![md0]).unwrap();

            // Step 1: local step pointing to child_uuid, gen_idx = 1, created = 1_796_000_250
            let ts1_pb = pb_varint_field(1, 1_796_000_250);
            let mut gen_ref1 = Vec::new();
            gen_ref1.extend(pb_bytes_field(1, b"step-uuid-1"));
            gen_ref1.extend(pb_varint_field(3, 1));
            gen_ref1.extend(pb_bytes_field(4, child_uuid.as_bytes()));
            let mut md1 = Vec::new();
            md1.extend(pb_bytes_field(1, &ts1_pb));
            md1.extend(pb_bytes_field(20, &gen_ref1));
            src.execute("INSERT INTO steps (idx, metadata) VALUES (1, ?1)", params![md1]).unwrap();

            // gen_metadata 0 (foreign, should be skipped + deleted)
            let mut u0 = Vec::new();
            u0.extend(pb_varint_field(2, 5000));
            u0.extend(pb_varint_field(3, 1000));
            let mut w0 = Vec::new();
            w0.extend(pb_bytes_field(4, &u0));
            w0.extend(pb_bytes_field(21, b"Gemini 4 Neon"));
            let g0 = pb_bytes_field(1, &w0);
            src.execute("INSERT INTO gen_metadata (idx, data) VALUES (0, ?1)", params![g0]).unwrap();

            // gen_metadata 1 (local, orchestrator placeholder, cache write, no embedded wf.f9 ts)
            let mut u1 = Vec::new();
            u1.extend(pb_varint_field(1, 1525));
            u1.extend(pb_varint_field(2, 400));
            u1.extend(pb_varint_field(3, 200));
            u1.extend(pb_varint_field(4, 100));
            u1.extend(pb_varint_field(5, 1000));
            let mut w1 = Vec::new();
            w1.extend(pb_bytes_field(4, &u1));
            w1.extend(pb_bytes_field(19, b"gemini-pro-orchestrator"));
            w1.extend(pb_bytes_field(21, b"Orchestrator (Carbon)"));
            let g1 = pb_bytes_field(1, &w1);
            src.execute("INSERT INTO gen_metadata (idx, data) VALUES (1, ?1)", params![g1]).unwrap();
        }

        // Pre-populate destination DB before v2 calibration
        let mut dst = Connection::open_in_memory().unwrap();
        dst.execute_batch(
            "
            CREATE TABLE usage_events (
                event_key TEXT PRIMARY KEY,
                ts INTEGER NOT NULL,
                day TEXT NOT NULL,
                account TEXT NOT NULL,
                model TEXT NOT NULL,
                session_id TEXT NOT NULL,
                tok_in INTEGER NOT NULL,
                tok_cache_read INTEGER NOT NULL,
                tok_out INTEGER NOT NULL,
                tok_thinking INTEGER NOT NULL DEFAULT 0,
                cost_usd REAL NOT NULL
            );
            CREATE TABLE scanned_files (
                path TEXT PRIMARY KEY,
                mtime INTEGER NOT NULL,
                size INTEGER NOT NULL
            );
            ",
        )
        .unwrap();

        let fk_key = format!("{child_uuid}:0");
        let ok_key = format!("{child_uuid}:1");
        dst.execute(
            "INSERT INTO usage_events (event_key, ts, day, account, model, session_id, tok_in, tok_cache_read, tok_out, tok_thinking, cost_usd)
             VALUES (?1, 1796000100, '2026-12-01', 'alice@example.com', 'Gemini 4 Neon', ?2, 5000, 0, 1000, 0, 0.5)",
            params![&fk_key, child_uuid],
        ).unwrap();
        dst.execute(
            "INSERT INTO usage_events (event_key, ts, day, account, model, session_id, tok_in, tok_cache_read, tok_out, tok_thinking, cost_usd)
             VALUES (?1, 1796999999, '2026-12-11', 'alice@example.com', 'Orchestrator (Carbon)', ?2, 1925, 1000, 200, 0, 0.1)",
            params![&ok_key, child_uuid],
        ).unwrap();
        // Remote Mac synced event must NEVER be deleted
        dst.execute(
            "INSERT INTO usage_events (event_key, ts, day, account, model, session_id, tok_in, tok_cache_read, tok_out, tok_thinking, cost_usd)
             VALUES ('mac-remote-uuid:0', 1796000050, '2026-12-01', 'alice@example.com', 'Gemini 4 Neon', 'mac-remote-uuid', 800, 200, 100, 0, 0.01)",
            [],
        ).unwrap();
        dst.execute(
            "INSERT INTO scanned_files (path, mtime, size) VALUES (?1, 1, 1)",
            params![db_path.to_string_lossy().to_string()],
        ).unwrap();

        // init_usage_schema runs v2 recalibration: clears scanned_files, preserves usage_events
        init_usage_schema(&dst).unwrap();
        let scanned_cnt: i64 = dst.query_row("SELECT COUNT(*) FROM scanned_files", [], |r| r.get(0)).unwrap();
        assert_eq!(scanned_cnt, 0);
        let mac_cnt: i64 = dst.query_row("SELECT COUNT(*) FROM usage_events WHERE event_key = 'mac-remote-uuid:0'", [], |r| r.get(0)).unwrap();
        assert_eq!(mac_cnt, 1, "Mac synced history must be preserved");

        let mmap = HashMap::new();
        collect_official_usage_from_dbs_in_conn(&mut dst, std::slice::from_ref(&db_path), &mmap).unwrap();

        let fk_exists: i64 = dst.query_row("SELECT COUNT(*) FROM usage_events WHERE event_key = ?1", params![&fk_key], |r| r.get(0)).unwrap();
        assert_eq!(fk_exists, 0, "Foreign forked step must be deleted from usage_events");

        let (ts, model, tin, tcr, tcw, tout): (i64, String, i64, i64, i64, i64) = dst
            .query_row(
                "SELECT ts, model, tok_in, tok_cache_read, tok_cache_write, tok_out FROM usage_events WHERE event_key = ?1",
                params![&ok_key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .unwrap();
        assert_eq!(ts, 1_796_000_250);
        assert_eq!(model, "Gemini 4 Carbon");
        assert_eq!(tin, 400);
        assert_eq!(tcr, 1000);
        assert_eq!(tcw, 100);
        assert_eq!(tout, 200);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_discover_ecosystem_dirs_and_canonical_dedup() {
        let root = std::env::temp_dir().join(format!("gh_eco_test_{}", uuid::Uuid::new_v4()));
        let home = root.join("home");
        let appdata = root.join("appdata");
        let xdg = root.join("xdg");

        let expected_dirs = [
            home.join(".gemini/antigravity/conversations"),
            home.join(".gemini/antigravity-cli/conversations"),
            home.join(".gemini/antigravity-ide/conversations"),
            home.join(".gemini/antigravity-acp/conversations"),
            home.join(".antigravity_instances/slot-1/home/.gemini/antigravity/conversations"),
            home.join(".antigravity_instances/slot-1/home/.gemini/antigravity-cli/conversations"),
            home.join(".gemini/sessions/sess-a/conversations"),
            #[cfg(target_os = "windows")]
            appdata.join("orca/agy-sessions/orca-1/conversations"),
            #[cfg(target_os = "macos")]
            home.join("Library/Application Support/orca/agy-sessions/orca-1/conversations"),
            #[cfg(not(any(target_os = "windows", target_os = "macos")))]
            xdg.join("orca/agy-sessions/orca-1/conversations"),
        ];

        for (idx, d) in expected_dirs.iter().enumerate() {
            std::fs::create_dir_all(d).unwrap();
            std::fs::write(d.join(format!("conv_{idx}.db")), b"sqlite-placeholder").unwrap();
        }

        let mut candidates = collect_candidate_conversation_dirs_for(&home, Some(&appdata), Some(&xdg));
        // Duplicate an entry (and non-canonical relative segment) to verify canonical dedup
        candidates.push(home.join(".gemini/antigravity/../antigravity/conversations"));

        let dbs = collect_dbs_from_candidate_dirs(&candidates);
        assert_eq!(dbs.len(), expected_dirs.len());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_cross_session_fork_fingerprint_dedup() {
        let conn = Connection::open_in_memory().unwrap();
        init_usage_schema(&conn).unwrap();

        // Insert a cross-session fork duplicate (different session_id, same ts/model/tokens/:step_idx)
        // One has no real email, one has real email -> must keep real email row and drop orphan fork
        conn.execute(
            "INSERT INTO usage_events (event_key, ts, day, account, model, session_id, tok_in, tok_cache_read, tok_out, tok_thinking, cost_usd, source)
             VALUES ('aaa-orphan:42', 1797005726, '2026-12-16', '未记录账号（历史会话）', 'Gemini 4 Neon (High)', 'aaa-orphan', 3723, 27896, 285, 100, 0.02, 'antigravity')",
            [],
        ).unwrap();
        conn.execute(
            "INSERT INTO usage_events (event_key, ts, day, account, model, session_id, tok_in, tok_cache_read, tok_out, tok_thinking, cost_usd, source)
             VALUES ('zzz-fork:42', 1797005726, '2026-12-16', 'alex@example.com', 'Gemini 4 Neon (High)', 'zzz-fork', 3723, 27896, 285, 100, 0.02, 'antigravity')",
            [],
        ).unwrap();
        // Same tokens/ts but DIFFERENT step suffix (:43) -> must NOT be deleted
        conn.execute(
            "INSERT INTO usage_events (event_key, ts, day, account, model, session_id, tok_in, tok_cache_read, tok_out, tok_thinking, cost_usd, source)
             VALUES ('other-step:43', 1797005726, '2026-12-16', 'alex@example.com', 'Gemini 4 Neon (High)', 'other-step', 3723, 27896, 285, 100, 0.02, 'antigravity')",
            [],
        ).unwrap();

        let removed = dedup_cross_session_fork_events_in_conn(&conn);
        assert_eq!(removed, 1);

        let keys: Vec<String> = {
            let mut stmt = conn
                .prepare("SELECT event_key FROM usage_events ORDER BY event_key ASC")
                .unwrap();
            stmt.query_map([], |r| r.get(0))
                .unwrap()
                .flatten()
                .collect()
        };
        assert_eq!(keys, vec!["other-step:43".to_string(), "zzz-fork:42".to_string()]);
    }

    #[test]
    fn test_24h_cli_backfill_preserves_attributed_rows() {
        let conn = Connection::open_in_memory().unwrap();
        init_usage_schema(&conn).unwrap();
        let now = 2_000_000i64;
        // Unknown row within 24h -> should be backfilled
        conn.execute(
            "INSERT INTO usage_events (event_key, ts, day, account, model, session_id, tok_in, tok_cache_read, tok_out, tok_thinking, cost_usd, source)
             VALUES ('cli-1:1', ?1, '2026-12-18', '未记录账号（历史会话）', 'Gemini 4 Neon', 'cli-sess-1', 100, 0, 50, 0, 0.01, 'antigravity')",
            params![now - 10_800],
        ).unwrap();
        // Legacy 'local-antigravity' within 24h -> should be backfilled
        conn.execute(
            "INSERT INTO usage_events (event_key, ts, day, account, model, session_id, tok_in, tok_cache_read, tok_out, tok_thinking, cost_usd, source)
             VALUES ('cli-1:2', ?1, '2026-12-18', 'local-antigravity', 'Gemini 4 Neon', 'cli-sess-1', 100, 0, 50, 0, 0.01, 'antigravity')",
            params![now - 43_200],
        ).unwrap();
        // Already attributed row -> MUST stay preserved
        conn.execute(
            "INSERT INTO usage_events (event_key, ts, day, account, model, session_id, tok_in, tok_cache_read, tok_out, tok_thinking, cost_usd, source)
             VALUES ('cli-1:3', ?1, '2026-12-18', 'kept@example.com', 'Gemini 4 Neon', 'cli-sess-1', 100, 0, 50, 0, 0.01, 'antigravity')",
            params![now - 3_600],
        ).unwrap();
        // Unknown row older than 24h -> MUST NOT be backfilled
        conn.execute(
            "INSERT INTO usage_events (event_key, ts, day, account, model, session_id, tok_in, tok_cache_read, tok_out, tok_thinking, cost_usd, source)
             VALUES ('cli-1:0', ?1, '2026-12-16', '未记录账号（历史会话）', 'Gemini 4 Neon', 'cli-sess-1', 100, 0, 50, 0, 0.01, 'antigravity')",
            params![now - 90_000],
        ).unwrap();

        backfill_session_events_in_tx(&conn, "cli@example.com", "cli-sess-1", now - 86400);

        let fetch = |k: &str| -> String {
            conn.query_row("SELECT account FROM usage_events WHERE event_key = ?1", params![k], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(fetch("cli-1:1"), "cli@example.com");
        assert_eq!(fetch("cli-1:2"), "cli@example.com");
        assert_eq!(fetch("cli-1:3"), "kept@example.com");
        assert_eq!(fetch("cli-1:0"), "未记录账号（历史会话）");
    }

    #[test]
    fn test_resolve_slot_account_fallback_for_isolated_slots() {
        let tmp = std::env::temp_dir().join(format!(
            "gravityhub_slot_acc_fb_{}_{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let inst_root = tmp.join(".antigravity_instances");
        let slot_a = inst_root.join("acc-alice-example-com");
        let slot_b = inst_root.join("acc-bob-example-com");
        let db_a = slot_a.join("home/.gemini/antigravity/conversations/conv-a.db");
        let db_b = slot_b.join("home/.gemini/antigravity-cli/conversations/conv-b.db");
        let db_primary = tmp.join(".gemini/antigravity/conversations/conv-p.db");
        std::fs::create_dir_all(db_a.parent().unwrap()).unwrap();
        std::fs::create_dir_all(db_b.parent().unwrap()).unwrap();
        std::fs::create_dir_all(db_primary.parent().unwrap()).unwrap();
        std::fs::write(slot_a.join(".slot_account"), "alice@example.com\n").unwrap();
        std::fs::write(slot_b.join(".slot_account"), "bob@example.com\n").unwrap();

        assert_eq!(resolve_slot_account_fallback(&db_a).as_deref(), Some("alice@example.com"));
        assert_eq!(resolve_slot_account_fallback(&db_b).as_deref(), Some("bob@example.com"));
        assert_eq!(resolve_slot_account_fallback(&db_primary), None);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
