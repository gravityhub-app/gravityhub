use crate::paths;
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::RwLock;

const PRICE_TABLE_VERSION: u32 = 3;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PriceRule {
    pub match_key: String, // exact "=model" or substring
    pub in_rate: f64,
    pub out_rate: f64,
    pub cr_rate: f64,
    #[serde(default)]
    pub cw_rate: f64,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PriceTableFile {
    pub version: u32,
    pub updated_at: i64,
    pub rules: Vec<PriceRule>,
}

static DYNAMIC_PRICES: Lazy<RwLock<Vec<PriceRule>>> = Lazy::new(|| RwLock::new(load_or_init_prices()));
static MODEL_CATALOG: Lazy<RwLock<HashMap<String, String>>> =
    Lazy::new(|| RwLock::new(load_model_catalog()));

fn rule(match_key: &str, in_rate: f64, out_rate: f64, cr_rate: f64, cw_rate: f64, note: &str) -> PriceRule {
    PriceRule {
        match_key: match_key.to_string(),
        in_rate,
        out_rate,
        cr_rate,
        cw_rate,
        note: note.to_string(),
    }
}

pub(crate) fn default_price_rules() -> Vec<PriceRule> {
    vec![
        rule("argon", 4.00, 20.00, 0.20, 0.0, "Google Gemini 4 Argon"),
        rule("carbon", 4.00, 20.00, 0.20, 0.0, "Google Gemini 4 Carbon"),
        rule("neon", 3.00, 15.00, 0.15, 0.0, "Google Gemini 4 Neon"),
        rule("hydrogen", 1.50, 7.50, 0.075, 0.0, "Google Gemini 4 Hydrogen"),
        rule("pro-orchestrator", 4.00, 20.00, 0.20, 0.0, "Antigravity Pro Orchestrator"),
        rule("3.8-flash", 0.75, 3.75, 0.075, 0.0, "Google Gemini 3.8 Flash"),
        rule("3.8 flash", 0.75, 3.75, 0.075, 0.0, "Google Gemini 3.8 Flash"),
        rule("3.7-flash", 0.75, 3.75, 0.075, 0.0, "Google Gemini 3.7 Flash"),
        rule("3.7 flash", 0.75, 3.75, 0.075, 0.0, "Google Gemini 3.7 Flash"),
        rule("3.6-flash", 0.75, 3.75, 0.075, 0.0, "Google Gemini 3.6 Flash"),
        rule("3.6 flash", 0.75, 3.75, 0.075, 0.0, "Google Gemini 3.6 Flash"),
        rule("3.5-flash", 1.50, 9.00, 0.15, 0.0, "Google Gemini 3.5 Flash"),
        rule("3.5 flash", 1.50, 9.00, 0.15, 0.0, "Google Gemini 3.5 Flash"),
        rule("gemini-3.1-pro", 2.00, 12.00, 0.20, 0.0, "Google Gemini 3.1 Pro"),
        rule("gemini 3.1 pro", 2.00, 12.00, 0.20, 0.0, "Google Gemini 3.1 Pro"),
        rule("gemini-3-pro", 2.00, 12.00, 0.20, 0.0, "Google Gemini 3 Pro"),
        rule("gemini 3 pro", 2.00, 12.00, 0.20, 0.0, "Google Gemini 3 Pro"),
        rule("3-pro", 2.00, 12.00, 0.20, 0.0, "Google Gemini 3 Pro"),
        rule("2.5-pro", 1.25, 10.00, 0.125, 0.0, "Google Gemini 2.5 Pro"),
        rule("2.5 pro", 1.25, 10.00, 0.125, 0.0, "Google Gemini 2.5 Pro"),
        rule("gemini-3-flash-preview", 0.50, 3.00, 0.05, 0.0, "Google Gemini 3 Flash Preview"),
        rule("gemini 3 flash preview", 0.50, 3.00, 0.05, 0.0, "Google Gemini 3 Flash Preview"),
        rule("gemini-3.1-flash-lite", 0.25, 1.50, 0.025, 0.0, "Google Gemini 3.1 Flash Lite"),
        rule("gemini 3.1 flash lite", 0.25, 1.50, 0.025, 0.0, "Google Gemini 3.1 Flash Lite"),
        rule("2.5-flash-lite", 0.10, 0.40, 0.01, 0.0, "Google Gemini 2.5 Flash Lite"),
        rule("2.5 flash lite", 0.10, 0.40, 0.01, 0.0, "Google Gemini 2.5 Flash Lite"),
        rule("2.5-flash", 0.30, 2.50, 0.03, 0.0, "Google Gemini 2.5 Flash"),
        rule("2.5 flash", 0.30, 2.50, 0.03, 0.0, "Google Gemini 2.5 Flash"),
        rule("flash", 0.30, 2.50, 0.03, 0.0, "Google Gemini Flash"),
        rule("opus-5-5", 4.00, 20.00, 0.20, 5.00, "Anthropic Claude Opus 5.5"),
        rule("opus 5.5", 4.00, 20.00, 0.20, 5.00, "Anthropic Claude Opus 5.5"),
        rule("opus-5", 5.00, 25.00, 0.50, 6.25, "Anthropic Claude Opus 5"),
        rule("opus 5", 5.00, 25.00, 0.50, 6.25, "Anthropic Claude Opus 5"),
        rule("opus-4-8", 5.00, 25.00, 0.50, 6.25, "Anthropic Claude Opus 4.8"),
        rule("opus-4.8", 5.00, 25.00, 0.50, 6.25, "Anthropic Claude Opus 4.8"),
        rule("opus 4.8", 5.00, 25.00, 0.50, 6.25, "Anthropic Claude Opus 4.8"),
        rule("opus-4-7", 5.00, 25.00, 0.50, 6.25, "Anthropic Claude Opus 4.7"),
        rule("opus-4.7", 5.00, 25.00, 0.50, 6.25, "Anthropic Claude Opus 4.7"),
        rule("opus 4.7", 5.00, 25.00, 0.50, 6.25, "Anthropic Claude Opus 4.7"),
        rule("opus-4-6", 5.00, 25.00, 0.50, 6.25, "Anthropic Claude Opus 4.6"),
        rule("opus-4.6", 5.00, 25.00, 0.50, 6.25, "Anthropic Claude Opus 4.6"),
        rule("opus 4.6", 5.00, 25.00, 0.50, 6.25, "Anthropic Claude Opus 4.6"),
        rule("opus-4-5", 5.00, 25.00, 0.50, 6.25, "Anthropic Claude Opus 4.5"),
        rule("opus-4.5", 5.00, 25.00, 0.50, 6.25, "Anthropic Claude Opus 4.5"),
        rule("opus 4.5", 5.00, 25.00, 0.50, 6.25, "Anthropic Claude Opus 4.5"),
        rule("opus", 5.00, 25.00, 0.50, 6.25, "Anthropic Claude Opus"),
        rule("sonnet-5-5", 2.00, 10.00, 0.10, 2.50, "Anthropic Claude Sonnet 5.5"),
        rule("sonnet 5.5", 2.00, 10.00, 0.10, 2.50, "Anthropic Claude Sonnet 5.5"),
        rule("sonnet-5", 2.00, 10.00, 0.20, 2.50, "Anthropic Claude Sonnet 5"),
        rule("sonnet 5", 2.00, 10.00, 0.20, 2.50, "Anthropic Claude Sonnet 5"),
        rule("sonnet", 3.00, 15.00, 0.30, 3.75, "Anthropic Claude Sonnet"),
        rule("haiku-5-5", 0.10, 0.50, 0.01, 0.125, "Anthropic Claude Haiku 5.5"),
        rule("haiku 5.5", 0.10, 0.50, 0.01, 0.125, "Anthropic Claude Haiku 5.5"),
        rule("haiku", 1.00, 5.00, 0.10, 1.25, "Anthropic Claude Haiku"),
    ]
}

pub(crate) fn load_or_init_prices_from_path(p: &Path) -> Vec<PriceRule> {
    if p.exists() {
        if let Ok(raw) = fs::read_to_string(p) {
            if let Ok(parsed) = serde_json::from_str::<PriceTableFile>(&raw) {
                if parsed.version >= PRICE_TABLE_VERSION && !parsed.rules.is_empty() {
                    return parsed.rules;
                }
            }
        }
    }
    let rules = default_price_rules();
    let doc = PriceTableFile {
        version: PRICE_TABLE_VERSION,
        updated_at: chrono::Utc::now().timestamp(),
        rules: rules.clone(),
    };
    if let Ok(text) = serde_json::to_string_pretty(&doc) {
        let _ = fs::write(p, text);
    }
    rules
}

fn load_or_init_prices() -> Vec<PriceRule> {
    load_or_init_prices_from_path(&paths::model_prices_file())
}

fn load_model_catalog() -> HashMap<String, String> {
    let p = paths::model_catalog_file();
    if let Ok(raw) = fs::read_to_string(&p) {
        if let Ok(map) = serde_json::from_str::<HashMap<String, String>>(&raw) {
            return map;
        }
    }
    HashMap::new()
}

/// Merge newly discovered model IDs/display names from live Antigravity `GetAvailableModels`
/// and persist to `~/.gravityhub/model_catalog.json` so future models are recognized automatically.
pub fn merge_and_persist_model_catalog(discovered: &HashMap<String, String>) -> usize {
    if discovered.is_empty() {
        return 0;
    }
    let mut added = 0usize;
    let snapshot = {
        let Ok(mut guard) = MODEL_CATALOG.write() else {
            return 0;
        };
        for (k, v) in discovered {
            if !k.trim().is_empty() && !v.trim().is_empty() {
                if guard.get(k) != Some(v) {
                    guard.insert(k.clone(), v.clone());
                    added += 1;
                }
            }
        }
        guard.clone()
    };
    if added > 0 {
        if let Ok(raw) = serde_json::to_string_pretty(&snapshot) {
            let _ = fs::write(paths::model_catalog_file(), raw);
        }
    }
    added
}

pub fn get_model_catalog_snapshot() -> HashMap<String, String> {
    MODEL_CATALOG
        .read()
        .map(|g| g.clone())
        .unwrap_or_default()
}

pub(crate) fn lookup_rate_in_rules(
    rules: &[PriceRule],
    model_name: &str,
) -> Option<(f64, f64, f64, f64)> {
    let ml = model_name.trim().to_lowercase();
    if ml.is_empty() {
        return None;
    }
    // 1. Exact match ("=model")
    for r in rules.iter() {
        if let Some(exact) = r.match_key.strip_prefix('=') {
            if ml == exact.to_lowercase() {
                return Some((r.in_rate, r.out_rate, r.cr_rate, r.cw_rate));
            }
        }
    }
    // 2. Substring match
    for r in rules.iter() {
        let key = r.match_key.trim_start_matches('=').to_lowercase();
        if !key.is_empty() && ml.contains(&key) {
            return Some((r.in_rate, r.out_rate, r.cr_rate, r.cw_rate));
        }
    }
    None
}

pub fn lookup_dynamic_rate(model_name: &str) -> Option<(f64, f64, f64, f64)> {
    let guard = DYNAMIC_PRICES.read().ok()?;
    lookup_rate_in_rules(&guard, model_name)
}

pub(crate) fn parse_price_rules_from_value(val: &serde_json::Value) -> Vec<PriceRule> {
    let mut parsed_rules: Vec<PriceRule> = Vec::new();
    if let Some(arr) = val.get("rules").and_then(|v| v.as_array()) {
        for item in arr {
            if let Ok(r) = serde_json::from_value::<PriceRule>(item.clone()) {
                parsed_rules.push(r);
            } else if let Some(tuple) = item.as_array() {
                // AgentUsage format: ["=gemini-4-argon", in, out, cr, cw, note]
                if tuple.len() >= 4 {
                    let key = tuple[0].as_str().unwrap_or("").to_string();
                    let in_r = tuple[1].as_f64().unwrap_or(0.0);
                    let out_r = tuple[2].as_f64().unwrap_or(0.0);
                    let cr_r = tuple[3].as_f64().unwrap_or(0.0);
                    let cw_r = tuple.get(4).and_then(|v| v.as_f64()).unwrap_or(0.0);
                    let note = tuple.get(5).and_then(|v| v.as_str()).unwrap_or("").to_string();
                    if !key.is_empty() && in_r > 0.0 && out_r > 0.0 {
                        parsed_rules.push(PriceRule {
                            match_key: key,
                            in_rate: in_r,
                            out_rate: out_r,
                            cr_rate: cr_r,
                            cw_rate: cw_r,
                            note,
                        });
                    }
                }
            }
        }
    }
    parsed_rules
}

/// Sync pricing rules from an optional remote JSON feed URL (supports both GravityHub PriceTableFile
/// and AgentUsage `model-prices.json` array format `[match_key, in, out, cr, cw, note]`).
pub async fn sync_prices_from_url(url: &str) -> Result<usize, String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Ok(0);
    }
    let client = crate::google_api::build_http_client();
    let resp = client
        .get(trimmed)
        .send()
        .await
        .map_err(|e| format!("拉取远端定价表失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("远端定价表返回状态码 {}", resp.status().as_u16()));
    }
    let val: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| format!("解析远端定价表失败: {e}"))?;

    let parsed_rules = parse_price_rules_from_value(&val);

    if parsed_rules.is_empty() {
        return Err("远端定价表未包含有效规则".to_string());
    }
    let count = parsed_rules.len();
    let doc = PriceTableFile {
        version: PRICE_TABLE_VERSION,
        updated_at: chrono::Utc::now().timestamp(),
        rules: parsed_rules.clone(),
    };
    if let Ok(text) = serde_json::to_string_pretty(&doc) {
        let _ = fs::write(paths::model_prices_file(), text);
    }
    if let Ok(mut guard) = DYNAMIC_PRICES.write() {
        *guard = parsed_rules;
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_v2_ccswitch_rates_and_precedence() {
        let rules = default_price_rules();

        assert_eq!(lookup_rate_in_rules(&rules, "Gemini 4 Argon (High)"), Some((4.00, 20.00, 0.20, 0.0)));
        assert_eq!(lookup_rate_in_rules(&rules, "Gemini 4 Carbon (High)"), Some((4.00, 20.00, 0.20, 0.0)));
        assert_eq!(lookup_rate_in_rules(&rules, "Gemini 4 Neon (XHigh)"), Some((3.00, 15.00, 0.15, 0.0)));
        assert_eq!(lookup_rate_in_rules(&rules, "Gemini 4 Hydrogen (High)"), Some((1.50, 7.50, 0.075, 0.0)));
        assert_eq!(lookup_rate_in_rules(&rules, "Gemini 3.8 Flash (High)"), Some((0.75, 3.75, 0.075, 0.0)));
        assert_eq!(lookup_rate_in_rules(&rules, "gemini-3.7-flash"), Some((0.75, 3.75, 0.075, 0.0)));
        assert_eq!(lookup_rate_in_rules(&rules, "gemini-3.6-flash"), Some((0.75, 3.75, 0.075, 0.0)));
        assert_eq!(lookup_rate_in_rules(&rules, "gemini-3.5-flash"), Some((1.50, 9.00, 0.15, 0.0)));
        assert_eq!(lookup_rate_in_rules(&rules, "gemini-3.1-pro-preview"), Some((2.00, 12.00, 0.20, 0.0)));
        assert_eq!(lookup_rate_in_rules(&rules, "gemini-3-pro"), Some((2.00, 12.00, 0.20, 0.0)));
        assert_eq!(lookup_rate_in_rules(&rules, "gemini-2.5-pro"), Some((1.25, 10.00, 0.125, 0.0)));
        assert_eq!(lookup_rate_in_rules(&rules, "gemini-3-flash-preview"), Some((0.50, 3.00, 0.05, 0.0)));
        assert_eq!(lookup_rate_in_rules(&rules, "gemini-3.1-flash-lite"), Some((0.25, 1.50, 0.025, 0.0)));
        assert_eq!(lookup_rate_in_rules(&rules, "gemini-2.5-flash-lite"), Some((0.10, 0.40, 0.01, 0.0)));
        assert_eq!(lookup_rate_in_rules(&rules, "gemini-2.5-flash"), Some((0.30, 2.50, 0.03, 0.0)));
        assert_eq!(lookup_rate_in_rules(&rules, "Gemini Flash"), Some((0.30, 2.50, 0.03, 0.0)));

        assert_eq!(lookup_rate_in_rules(&rules, "Claude Opus 5.5 (High)"), Some((4.00, 20.00, 0.20, 5.00)));
        assert_eq!(lookup_rate_in_rules(&rules, "claude-opus-5"), Some((5.00, 25.00, 0.50, 6.25)));
        assert_eq!(lookup_rate_in_rules(&rules, "claude-opus-4-8"), Some((5.00, 25.00, 0.50, 6.25)));
        assert_eq!(lookup_rate_in_rules(&rules, "Claude Opus 4.6 (Thinking)"), Some((5.00, 25.00, 0.50, 6.25)));
        assert_eq!(lookup_rate_in_rules(&rules, "claude-sonnet-5-5-high"), Some((2.00, 10.00, 0.10, 2.50)));
        assert_eq!(lookup_rate_in_rules(&rules, "Claude Sonnet 5"), Some((2.00, 10.00, 0.20, 2.50)));
        assert_eq!(lookup_rate_in_rules(&rules, "Claude Sonnet 4.6 (Thinking)"), Some((3.00, 15.00, 0.30, 3.75)));
        assert_eq!(lookup_rate_in_rules(&rules, "claude-haiku-5-5"), Some((0.10, 0.50, 0.01, 0.125)));
        assert_eq!(lookup_rate_in_rules(&rules, "claude-haiku-4-5"), Some((1.00, 5.00, 0.10, 1.25)));
    }

    #[test]
    fn test_v1_price_file_auto_upgrades_to_v2_and_parses_tuple_cw_rate() {
        let dir = std::env::temp_dir().join(format!("gh_price_test_{}", uuid::Uuid::new_v4()));
        let _ = fs::create_dir_all(&dir);
        let file = dir.join("model_prices.json");

        // Write legacy version=1 file with outdated carbon rate
        let v1 = PriceTableFile {
            version: 1,
            updated_at: 1000,
            rules: vec![PriceRule {
                match_key: "carbon".into(),
                in_rate: 0.75,
                out_rate: 3.75,
                cr_rate: 0.075,
                cw_rate: 0.0,
                note: "legacy".into(),
            }],
        };
        fs::write(&file, serde_json::to_string_pretty(&v1).unwrap()).unwrap();

        let loaded = load_or_init_prices_from_path(&file);
        assert_eq!(lookup_rate_in_rules(&loaded, "Gemini 4 Carbon"), Some((4.00, 20.00, 0.20, 0.0)));

        let upgraded: PriceTableFile =
            serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(upgraded.version, PRICE_TABLE_VERSION);

        // AgentUsage tuple format parsing with 5th item cw_rate
        let payload = serde_json::json!({
            "rules": [
                ["=claude-sonnet-4-6", 3.0, 15.0, 0.30, 3.75, "Sonnet 4.6"]
            ]
        });
        let parsed = parse_price_rules_from_value(&payload);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].cw_rate, 3.75);
        assert_eq!(parsed[0].note, "Sonnet 4.6");

        let _ = fs::remove_dir_all(&dir);
    }
}
