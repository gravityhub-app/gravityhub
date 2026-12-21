//! GravityHub Native CLI (`ghub`)
//!
//! Lightweight, Zero-Proxy command-line interface communicating with the local
//! GravityHub daemon (`http://127.0.0.1:3428` by default) over loopback HTTP.

use serde_json::{json, Value};
use std::env;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const DEFAULT_BASE_URL: &str = "http://127.0.0.1:3428";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalOpts {
    pub base_url: String,
    pub json_output: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HttpMethod {
    Get,
    Post,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Help,
    Version,
    Status,
    Accounts { refresh: bool },
    Quota { refresh: bool },
    Slots,
    Switch {
        slot: String,
        email: String,
        restart_primary: bool,
        force: bool,
    },
    Usage {
        cycle: bool,
        day: Option<String>,
        days: i64,
        account: Option<String>,
        refresh: bool,
        mode: String,
    },
    Requests {
        limit: usize,
        account: Option<String>,
        model: Option<String>,
    },
    Family { action: FamilyAction },
    Sync { action: SyncAction },
    Doctor,
    HttpCall {
        method: HttpMethod,
        path: String,
        body: Option<Value>,
        out_file: Option<String>,
        raw_field: Option<String>,
        redact: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FamilyAction {
    State,
    Board { group: Option<String>, member: Option<String> },
    Sync,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncAction {
    Info,
    Run { force_full_usage: bool },
}

fn default_base_url() -> String {
    env::var("GRAVITYHUB_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_BASE_URL.to_string())
}

pub fn parse_cli_args(args: &[String]) -> Result<(GlobalOpts, Command), String> {
    let mut base_url = default_base_url();
    let mut json_output = false;
    let mut positionals: Vec<String> = Vec::new();
    let mut i = 0usize;

    while i < args.len() {
        let a = &args[i];
        match a.as_str() {
            "-h" | "--help" => return Ok((GlobalOpts { base_url, json_output }, Command::Help)),
            "-V" | "--version" => return Ok((GlobalOpts { base_url, json_output }, Command::Version)),
            "--json" => json_output = true,
            "--url" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| "Missing value for --url".to_string())?;
                base_url = normalize_base_url(v)?;
            }
            s if s.starts_with("--url=") => {
                base_url = normalize_base_url(&s["--url=".len()..])?;
            }
            _ => positionals.push(a.clone()),
        }
        i += 1;
    }

    let opts = GlobalOpts {
        base_url,
        json_output,
    };

    if positionals.is_empty() {
        return Ok((opts, Command::Help));
    }

    let sub = positionals[0].to_lowercase();
    let rest = &positionals[1..];

    let cmd = match sub.as_str() {
        "help" => Command::Help,
        "version" => Command::Version,
        "status" => {
            if !rest.is_empty() {
                return Err(format!("Unexpected arguments for `status`: {}", rest.join(" ")));
            }
            Command::Status
        }
        "accounts" => parse_accounts_args(rest)?,
        "proxy" => parse_proxy_args(rest)?,
        "switch-log" => parse_switch_log_args(rest)?,
        "launch" => parse_launch_args(rest)?,
        "cli" => parse_cli_sub_args(rest)?,
        "totp" => parse_totp_args(rest)?,
        "reset-marker" => parse_reset_marker_args(rest)?,
        "import-history" => Command::HttpCall {
            method: HttpMethod::Post,
            path: "/api/import_history".to_string(),
            body: Some(json!({})),
            out_file: None,
            raw_field: None,
            redact: true,
        },
        "warmup" => parse_simple_action_args(rest, "warmup", "/api/warmup/status", "/api/warmup/run")?,
        "orca" => parse_simple_action_args(rest, "orca", "/api/orca/accounts", "/api/orca/sync")?,
        "update" => parse_update_args(rest)?,
        "settings" => parse_settings_args(rest)?,
        "api" => parse_raw_api_args(rest)?,
        "quota" => Command::Quota {
            refresh: parse_flag_only(rest, "--refresh", "quota")?,
        },
        "slots" => {
            if !rest.is_empty() {
                return Err(format!("Unexpected arguments for `slots`: {}", rest.join(" ")));
            }
            Command::Slots
        }
        "switch" => parse_switch_args(rest)?,
        "usage" => parse_usage_args(rest)?,
        "requests" => parse_requests_args(rest)?,
        "family" => parse_family_args(rest)?,
        "sync" => parse_sync_args(rest)?,
        "doctor" => {
            if !rest.is_empty() {
                return Err(format!("Unexpected arguments for `doctor`: {}", rest.join(" ")));
            }
            Command::Doctor
        }
        other => {
            return Err(format!(
                "Unknown subcommand `{other}`. Run `ghub --help` for usage."
            ))
        }
    };

    Ok((opts, cmd))
}

fn normalize_base_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err(format!("Invalid --url `{raw}`: expected http:// or https://"));
    }
    Ok(trimmed.to_string())
}

fn parse_flag_only(rest: &[String], expected_flag: &str, cmd_name: &str) -> Result<bool, String> {
    let mut found = false;
    for tok in rest {
        if tok == expected_flag {
            found = true;
        } else {
            return Err(format!("Unknown argument `{tok}` for `{cmd_name}`"));
        }
    }
    Ok(found)
}

fn parse_switch_args(rest: &[String]) -> Result<Command, String> {
    let mut pos: Vec<String> = Vec::new();
    let mut restart_primary = true;
    let mut force = false;
    for tok in rest {
        match tok.as_str() {
            "--no-restart" => restart_primary = false,
            "--force" => force = true,
            s if s.starts_with('-') => return Err(format!("Unknown flag `{s}` for `switch`")),
            s => pos.push(s.to_string()),
        }
    }
    if pos.len() != 2 {
        return Err("Usage: ghub switch <slot_id> <email> [--no-restart] [--force]".to_string());
    }
    let slot = pos[0].trim().to_string();
    let email = pos[1].trim().to_string();
    if !email.contains('@') {
        return Err(format!("Invalid email address `{email}` for `switch`"));
    }
    Ok(Command::Switch {
        slot,
        email,
        restart_primary,
        force,
    })
}

fn parse_usage_args(rest: &[String]) -> Result<Command, String> {
    let mut cycle = false;
    let mut day: Option<String> = None;
    let mut days: i64 = 7;
    let mut account: Option<String> = None;
    let mut refresh = false;
    let mut mode = "per_account".to_string();

    let mut i = 0usize;
    while i < rest.len() {
        match rest[i].as_str() {
            "--cycle" => cycle = true,
            "--refresh" => refresh = true,
            "--pooled" => mode = "pooled".to_string(),
            "--day" => {
                i += 1;
                let v = rest.get(i).ok_or_else(|| "Missing YYYY-MM-DD after --day".to_string())?;
                if !is_valid_iso_day(v) {
                    return Err(format!("Invalid --day `{v}` (expected YYYY-MM-DD)"));
                }
                day = Some(v.clone());
            }
            "--days" => {
                i += 1;
                let v = rest.get(i).ok_or_else(|| "Missing number after --days".to_string())?;
                days = v.parse::<i64>().map_err(|_| format!("Invalid --days `{v}`"))?.clamp(1, 365);
            }
            "--account" => {
                i += 1;
                let v = rest.get(i).ok_or_else(|| "Missing email after --account".to_string())?;
                account = Some(v.trim().to_string());
            }
            other => return Err(format!("Unknown option `{other}` for `usage`")),
        }
        i += 1;
    }

    Ok(Command::Usage {
        cycle,
        day,
        days,
        account,
        refresh,
        mode,
    })
}

fn parse_requests_args(rest: &[String]) -> Result<Command, String> {
    let mut limit: usize = 20;
    let mut account: Option<String> = None;
    let mut model: Option<String> = None;
    let mut i = 0usize;
    while i < rest.len() {
        match rest[i].as_str() {
            "--limit" => {
                i += 1;
                let v = rest.get(i).ok_or_else(|| "Missing number after --limit".to_string())?;
                limit = v.parse::<usize>().map_err(|_| format!("Invalid --limit `{v}`"))?.clamp(1, 500);
            }
            "--account" => {
                i += 1;
                let v = rest.get(i).ok_or_else(|| "Missing email after --account".to_string())?;
                account = Some(v.trim().to_string());
            }
            "--model" => {
                i += 1;
                let v = rest.get(i).ok_or_else(|| "Missing name after --model".to_string())?;
                model = Some(v.trim().to_string());
            }
            other => return Err(format!("Unknown option `{other}` for `requests`")),
        }
        i += 1;
    }
    Ok(Command::Requests {
        limit,
        account,
        model,
    })
}

fn url_encode_cli(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn read_json_flag_or_file(args: &[String], flag_json: &str, flag_file: &str) -> Result<Option<Value>, String> {
    let mut i = 0usize;
    while i < args.len() {
        if args[i] == flag_json {
            let raw = args.get(i + 1).ok_or_else(|| format!("Missing JSON after {flag_json}"))?;
            let v: Value = serde_json::from_str(raw).map_err(|e| format!("Invalid JSON for {flag_json}: {e}"))?;
            return Ok(Some(v));
        }
        if args[i] == flag_file {
            let path = args.get(i + 1).ok_or_else(|| format!("Missing path after {flag_file}"))?;
            let raw = std::fs::read_to_string(path).map_err(|e| format!("Failed reading {path}: {e}"))?;
            let v: Value = serde_json::from_str(&raw).map_err(|e| format!("Invalid JSON in {path}: {e}"))?;
            return Ok(Some(v));
        }
        i += 1;
    }
    Ok(None)
}

fn find_flag_value(args: &[String], flag: &str) -> Option<String> {
    let mut i = 0usize;
    while i < args.len() {
        if args[i] == flag {
            return args.get(i + 1).cloned();
        }
        if let Some(rest) = args[i].strip_prefix(&format!("{flag}=")) {
            return Some(rest.to_string());
        }
        i += 1;
    }
    None
}

fn parse_accounts_args(rest: &[String]) -> Result<Command, String> {
    if rest.is_empty() || rest.iter().all(|t| t == "--refresh") {
        return Ok(Command::Accounts {
            refresh: parse_flag_only(rest, "--refresh", "accounts")?,
        });
    }
    match rest[0].to_lowercase().as_str() {
        "list" => Ok(Command::Accounts {
            refresh: parse_flag_only(&rest[1..], "--refresh", "accounts list")?,
        }),
        "recheck" => {
            let email = rest.get(1).ok_or_else(|| "Usage: ghub accounts recheck <email>".to_string())?;
            Ok(Command::HttpCall {
                method: HttpMethod::Post,
                path: "/api/accounts/recheck".to_string(),
                body: Some(json!({ "email": email.trim() })),
                out_file: None,
                raw_field: None,
                redact: true,
            })
        }
        "remove" => {
            let email = rest.get(1).ok_or_else(|| "Usage: ghub accounts remove <email>".to_string())?;
            Ok(Command::HttpCall {
                method: HttpMethod::Post,
                path: "/api/accounts/remove".to_string(),
                body: Some(json!({ "email": email.trim() })),
                out_file: None,
                raw_field: None,
                redact: true,
            })
        }
        "migrate" => Ok(Command::HttpCall {
            method: HttpMethod::Post,
            path: "/api/migrate".to_string(),
            body: Some(json!({})),
            out_file: None,
            raw_field: None,
            redact: true,
        }),
        "import" => {
            let src = rest.get(1).ok_or_else(|| "Usage: ghub accounts import <file|->".to_string())?;
            let raw_text = if src == "-" {
                use std::io::Read;
                let mut buf = String::new();
                std::io::stdin()
                    .read_to_string(&mut buf)
                    .map_err(|e| format!("Failed reading stdin: {e}"))?;
                buf
            } else {
                std::fs::read_to_string(src).map_err(|e| format!("Failed reading {src}: {e}"))?
            };
            Ok(Command::HttpCall {
                method: HttpMethod::Post,
                path: "/api/accounts/import_paste".to_string(),
                body: Some(json!({ "raw_text": raw_text })),
                out_file: None,
                raw_field: None,
                redact: true,
            })
        }
        "export" => {
            let email = find_flag_value(&rest[1..], "--email");
            let all = rest[1..].iter().any(|x| x == "--all");
            let include_totp = rest[1..].iter().any(|x| x == "--include-totp");
            let out_file = find_flag_value(&rest[1..], "--out");
            let mut qs = vec![format!("only_healthy={}", if all { "false" } else { "true" })];
            if include_totp {
                qs.push("include_totp=true".to_string());
            }
            if let Some(em) = email {
                qs.push(format!("email={}", url_encode_cli(&em)));
            }
            Ok(Command::HttpCall {
                method: HttpMethod::Get,
                path: format!("/api/accounts/export_json?{}", qs.join("&")),
                body: None,
                raw_field: out_file.as_ref().map(|_| "json".to_string()),
                out_file,
                redact: false,
            })
        }
        "link" => {
            let email = rest.get(1).ok_or_else(|| "Usage: ghub accounts link <email> [--force]".to_string())?;
            let force = rest[2..].iter().any(|x| x == "--force");
            Ok(Command::HttpCall {
                method: HttpMethod::Post,
                path: "/api/accounts/action_link".to_string(),
                body: Some(json!({ "email": email.trim(), "force_refresh": force })),
                out_file: None,
                raw_field: None,
                redact: true,
            })
        }
        "links-batch" => {
            let kind = find_flag_value(&rest[1..], "--kind").unwrap_or_else(|| "all".to_string());
            let force = rest[1..].iter().any(|x| x == "--force");
            Ok(Command::HttpCall {
                method: HttpMethod::Post,
                path: "/api/accounts/action_links_batch".to_string(),
                body: Some(json!({ "kind": kind, "force_refresh": force })),
                out_file: None,
                raw_field: None,
                redact: true,
            })
        }
        other => Err(format!("Unknown `accounts` subcommand `{other}`. Run `ghub --help`.")),
    }
}

fn parse_proxy_args(rest: &[String]) -> Result<Command, String> {
    let sub = rest.first().map(|s| s.to_lowercase()).unwrap_or_default();
    match sub.as_str() {
        "set" => {
            let email = rest.get(1).ok_or_else(|| "Usage: ghub proxy set <email> <url|direct|clear>".to_string())?;
            let raw = rest.get(2).ok_or_else(|| "Usage: ghub proxy set <email> <url|direct|clear>".to_string())?;
            let proxy_url = if raw.eq_ignore_ascii_case("clear") || raw.eq_ignore_ascii_case("none") {
                Value::Null
            } else {
                json!(raw.trim())
            };
            Ok(Command::HttpCall {
                method: HttpMethod::Post,
                path: "/api/accounts/proxy".to_string(),
                body: Some(json!({ "email": email.trim(), "proxy_url": proxy_url })),
                out_file: None,
                raw_field: None,
                redact: true,
            })
        }
        "test" => {
            let proxy_url = rest.get(1).map(|s| s.trim().to_string());
            Ok(Command::HttpCall {
                method: HttpMethod::Post,
                path: "/api/proxy/test".to_string(),
                body: Some(json!({ "proxy_url": proxy_url })),
                out_file: None,
                raw_field: None,
                redact: true,
            })
        }
        _ => Err("Usage: ghub proxy <set <email> <url|direct|clear> | test [url]>".to_string()),
    }
}

fn parse_switch_log_args(rest: &[String]) -> Result<Command, String> {
    let limit = find_flag_value(rest, "--limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(50)
        .clamp(1, 500);
    Ok(Command::HttpCall {
        method: HttpMethod::Get,
        path: format!("/api/switch_events?limit={limit}"),
        body: None,
        out_file: None,
        raw_field: None,
        redact: true,
    })
}

fn parse_launch_args(rest: &[String]) -> Result<Command, String> {
    let email = rest.first().ok_or_else(|| "Usage: ghub launch <email>".to_string())?;
    Ok(Command::HttpCall {
        method: HttpMethod::Post,
        path: "/api/agy/launch".to_string(),
        body: Some(json!({ "email": email.trim() })),
        out_file: None,
        raw_field: None,
        redact: true,
    })
}

fn parse_cli_sub_args(rest: &[String]) -> Result<Command, String> {
    let sub = rest.first().map(|s| s.to_lowercase()).unwrap_or_else(|| "status".to_string());
    match sub.as_str() {
        "status" => Ok(Command::HttpCall {
            method: HttpMethod::Get,
            path: "/api/agy/cli".to_string(),
            body: None,
            out_file: None,
            raw_field: None,
            redact: true,
        }),
        "switch" => {
            let email = rest.get(1).ok_or_else(|| "Usage: ghub cli switch <email> [--restart-conv <id>]".to_string())?;
            let cid = find_flag_value(&rest[2..], "--restart-conv");
            Ok(Command::HttpCall {
                method: HttpMethod::Post,
                path: "/api/agy/cli/switch".to_string(),
                body: Some(json!({ "email": email.trim(), "restart_conversation_id": cid })),
                out_file: None,
                raw_field: None,
                redact: true,
            })
        }
        "shared-server" => {
            let mode = rest.get(1).map(|s| s.to_lowercase()).unwrap_or_default();
            let enabled = match mode.as_str() {
                "on" | "1" | "true" | "enable" => true,
                "off" | "0" | "false" | "disable" => false,
                _ => return Err("Usage: ghub cli shared-server <on|off>".to_string()),
            };
            Ok(Command::HttpCall {
                method: HttpMethod::Post,
                path: "/api/agy/cli/shared-server".to_string(),
                body: Some(json!({ "enabled": enabled })),
                out_file: None,
                raw_field: None,
                redact: true,
            })
        }
        "slots" => Ok(Command::HttpCall {
            method: HttpMethod::Get,
            path: "/api/cli/slots".to_string(),
            body: None,
            out_file: None,
            raw_field: None,
            redact: true,
        }),
        "slot-prep" => {
            let slot = rest.get(1).ok_or_else(|| "Usage: ghub cli slot-prep <slot_id> <email>".to_string())?;
            let email = rest.get(2).ok_or_else(|| "Usage: ghub cli slot-prep <slot_id> <email>".to_string())?;
            Ok(Command::HttpCall {
                method: HttpMethod::Post,
                path: "/api/cli/slot".to_string(),
                body: Some(json!({ "slot_id": slot.trim(), "email": email.trim() })),
                out_file: None,
                raw_field: None,
                redact: true,
            })
        }
        _ => Err("Usage: ghub cli [status | switch <email> [--restart-conv <id>] | shared-server <on|off> | slots | slot-prep <slot> <email>]".to_string()),
    }
}

fn parse_totp_args(rest: &[String]) -> Result<Command, String> {
    let sub = rest.first().map(|s| s.to_lowercase()).unwrap_or_else(|| "list".to_string());
    match sub.as_str() {
        "list" => {
            let reveal = rest[1..].iter().any(|x| x == "--reveal");
            Ok(Command::HttpCall {
                method: HttpMethod::Get,
                path: if reveal { "/api/totp?reveal=1".to_string() } else { "/api/totp".to_string() },
                body: None,
                out_file: None,
                raw_field: None,
                redact: !reveal,
            })
        }
        "code" => {
            let target = rest.get(1).ok_or_else(|| "Usage: ghub totp code <name|id|email>".to_string())?;
            Ok(Command::HttpCall {
                method: HttpMethod::Get,
                path: format!("/api/totp/code?target={}", url_encode_cli(target)),
                body: None,
                out_file: None,
                raw_field: None,
                redact: true,
            })
        }
        "add" => {
            let name = find_flag_value(&rest[1..], "--name").ok_or_else(|| "Missing --name".to_string())?;
            let secret = find_flag_value(&rest[1..], "--secret").ok_or_else(|| "Missing --secret".to_string())?;
            let issuer = find_flag_value(&rest[1..], "--issuer").unwrap_or_default();
            let backup = find_flag_value(&rest[1..], "--backup").unwrap_or_default();
            Ok(Command::HttpCall {
                method: HttpMethod::Post,
                path: "/api/totp/save".to_string(),
                body: Some(json!({ "name": name, "issuer": issuer, "secret": secret, "backup_codes": backup })),
                out_file: None,
                raw_field: None,
                redact: true,
            })
        }
        "delete" => {
            let id = rest.get(1).ok_or_else(|| "Usage: ghub totp delete <id>".to_string())?;
            Ok(Command::HttpCall {
                method: HttpMethod::Post,
                path: "/api/totp/delete".to_string(),
                body: Some(json!({ "id": id.trim() })),
                out_file: None,
                raw_field: None,
                redact: true,
            })
        }
        "account" => {
            let email = rest.get(1).ok_or_else(|| "Usage: ghub totp account <email> [--reveal]".to_string())?;
            let reveal = rest[2..].iter().any(|x| x == "--reveal");
            Ok(Command::HttpCall {
                method: HttpMethod::Get,
                path: format!("/api/totp/account?email={}{}", url_encode_cli(email), if reveal { "&reveal=1" } else { "" }),
                body: None,
                out_file: None,
                raw_field: None,
                redact: !reveal,
            })
        }
        "account-set" => {
            let email = rest.get(1).ok_or_else(|| "Usage: ghub totp account-set <email> [--secret <s>] [--backup <b>]".to_string())?;
            let mut body = json!({ "email": email.trim() });
            if let Some(s) = find_flag_value(&rest[2..], "--secret") {
                body["totp_secret"] = json!(s);
            }
            if let Some(b) = find_flag_value(&rest[2..], "--backup") {
                body["backup_codes"] = json!(b);
            }
            Ok(Command::HttpCall {
                method: HttpMethod::Post,
                path: "/api/totp/account".to_string(),
                body: Some(body),
                out_file: None,
                raw_field: None,
                redact: true,
            })
        }
        _ => Err("Usage: ghub totp [list [--reveal] | code <target> | add --name <n> --secret <s> | delete <id> | account <email> | account-set <email>]".to_string()),
    }
}

fn parse_reset_marker_args(rest: &[String]) -> Result<Command, String> {
    let sub = rest.first().map(|s| s.to_lowercase()).unwrap_or_default();
    match sub.as_str() {
        "add" => {
            let scope_or_email = rest.get(1).ok_or_else(|| "Usage: ghub reset-marker add <email|global> [--ts <unix>] [--note <text>]".to_string())?;
            let is_global = scope_or_email.eq_ignore_ascii_case("global");
            let mut body = json!({
                "scope": if is_global { "global" } else { "account" },
                "account": if is_global { Value::Null } else { json!(scope_or_email.trim()) },
                "note": find_flag_value(&rest[2..], "--note").unwrap_or_default(),
            });
            if let Some(ts_s) = find_flag_value(&rest[2..], "--ts") {
                let ts = ts_s.parse::<i64>().map_err(|_| format!("Invalid --ts `{ts_s}`"))?;
                body["reset_ts"] = json!(ts);
            }
            Ok(Command::HttpCall {
                method: HttpMethod::Post,
                path: "/api/usage/reset-marker".to_string(),
                body: Some(body),
                out_file: None,
                raw_field: None,
                redact: true,
            })
        }
        "delete" => {
            let id_s = rest.get(1).ok_or_else(|| "Usage: ghub reset-marker delete <id>".to_string())?;
            let id = id_s.parse::<i64>().map_err(|_| format!("Invalid id `{id_s}`"))?;
            Ok(Command::HttpCall {
                method: HttpMethod::Post,
                path: "/api/usage/reset-marker/delete".to_string(),
                body: Some(json!({ "id": id })),
                out_file: None,
                raw_field: None,
                redact: true,
            })
        }
        _ => Err("Usage: ghub reset-marker <add <email|global> [--ts <unix>] [--note <t>] | delete <id>>".to_string()),
    }
}

fn parse_simple_action_args(rest: &[String], name: &str, status_path: &str, run_path: &str) -> Result<Command, String> {
    let sub = rest.first().map(|s| s.to_lowercase()).unwrap_or_else(|| "status".to_string());
    match sub.as_str() {
        "status" | "accounts" => Ok(Command::HttpCall {
            method: HttpMethod::Get,
            path: status_path.to_string(),
            body: None,
            out_file: None,
            raw_field: None,
            redact: true,
        }),
        "run" | "sync" => Ok(Command::HttpCall {
            method: HttpMethod::Post,
            path: run_path.to_string(),
            body: Some(json!({})),
            out_file: None,
            raw_field: None,
            redact: true,
        }),
        _ => Err(format!("Usage: ghub {name} [status|run]")),
    }
}

fn parse_update_args(rest: &[String]) -> Result<Command, String> {
    let sub = rest.first().map(|s| s.to_lowercase()).unwrap_or_else(|| "status".to_string());
    match sub.as_str() {
        "status" => Ok(Command::HttpCall {
            method: HttpMethod::Get,
            path: "/api/update/status".to_string(),
            body: None,
            out_file: None,
            raw_field: None,
            redact: true,
        }),
        "check" => Ok(Command::HttpCall {
            method: HttpMethod::Post,
            path: "/api/update/check".to_string(),
            body: Some(json!({})),
            out_file: None,
            raw_field: None,
            redact: true,
        }),
        "install" => Ok(Command::HttpCall {
            method: HttpMethod::Post,
            path: "/api/update/install".to_string(),
            body: Some(json!({})),
            out_file: None,
            raw_field: None,
            redact: true,
        }),
        _ => Err("Usage: ghub update [status|check|install]".to_string()),
    }
}

fn parse_settings_args(rest: &[String]) -> Result<Command, String> {
    let sub = rest.first().map(|s| s.to_lowercase()).unwrap_or_else(|| "get".to_string());
    match sub.as_str() {
        "get" => {
            let reveal = rest[1..].iter().any(|x| x == "--reveal");
            Ok(Command::HttpCall {
                method: HttpMethod::Get,
                path: if reveal { "/api/settings?reveal=1".to_string() } else { "/api/settings".to_string() },
                body: None,
                out_file: None,
                raw_field: None,
                redact: !reveal,
            })
        }
        "set" => {
            let body = read_json_flag_or_file(&rest[1..], "--json", "--file")?
                .ok_or_else(|| "Usage: ghub settings set (--json '<obj>' | --file <path>)".to_string())?;
            Ok(Command::HttpCall {
                method: HttpMethod::Post,
                path: "/api/settings".to_string(),
                body: Some(body),
                out_file: None,
                raw_field: None,
                redact: true,
            })
        }
        _ => Err("Usage: ghub settings [get [--reveal] | set (--json '<obj>' | --file <path>)]".to_string()),
    }
}

fn parse_raw_api_args(rest: &[String]) -> Result<Command, String> {
    let method_s = rest.first().ok_or_else(|| "Usage: ghub api <GET|POST> <path> [--json '<obj>' | --file <path>]".to_string())?;
    let path = rest.get(1).ok_or_else(|| "Usage: ghub api <GET|POST> <path> [--json '<obj>' | --file <path>]".to_string())?;
    if !path.starts_with('/') {
        return Err(format!("API path must start with '/': {path}"));
    }
    let method = match method_s.to_ascii_uppercase().as_str() {
        "GET" => HttpMethod::Get,
        "POST" => HttpMethod::Post,
        _ => return Err(format!("Unsupported HTTP method `{method_s}` (expected GET or POST)")),
    };
    let body = if method == HttpMethod::Post {
        Some(read_json_flag_or_file(&rest[2..], "--json", "--file")?.unwrap_or_else(|| json!({})))
    } else {
        None
    };
    Ok(Command::HttpCall {
        method,
        path: path.clone(),
        body,
        out_file: None,
        raw_field: None,
        redact: true,
    })
}

fn parse_family_args(rest: &[String]) -> Result<Command, String> {
    if rest.is_empty() {
        return Ok(Command::Family {
            action: FamilyAction::Board { group: None, member: None },
        });
    }
    match rest[0].to_lowercase().as_str() {
        "state" if rest.len() == 1 => Ok(Command::Family {
            action: FamilyAction::State,
        }),
        "board" => {
            let group = find_flag_value(&rest[1..], "--group");
            let member = find_flag_value(&rest[1..], "--member");
            Ok(Command::Family {
                action: FamilyAction::Board { group, member },
            })
        }
        "sync" if rest.len() == 1 => Ok(Command::Family {
            action: FamilyAction::Sync,
        }),
        "sync" => {
            let group = find_flag_value(&rest[1..], "--group").unwrap_or_default();
            let member = find_flag_value(&rest[1..], "--member");
            let mut body = json!({ "group_id": group });
            if let Some(mid) = member {
                body["member_id"] = json!(mid);
            }
            Ok(Command::HttpCall {
                method: HttpMethod::Post,
                path: "/api/family/sync".to_string(),
                body: Some(body),
                out_file: None,
                raw_field: None,
                redact: true,
            })
        }
        "create" => {
            let body = read_json_flag_or_file(&rest[1..], "--body", "--file")?
                .ok_or_else(|| "Usage: ghub family create (--body '<json>' | --file <path>)".to_string())?;
            Ok(Command::HttpCall {
                method: HttpMethod::Post,
                path: "/api/family/groups".to_string(),
                body: Some(body),
                out_file: None,
                raw_field: None,
                redact: true,
            })
        }
        "preview-invite" => {
            let code = rest.get(1).ok_or_else(|| "Usage: ghub family preview-invite <code>".to_string())?;
            Ok(Command::HttpCall {
                method: HttpMethod::Post,
                path: "/api/family/invite/preview".to_string(),
                body: Some(json!({ "invite_code": code.trim() })),
                out_file: None,
                raw_field: None,
                redact: true,
            })
        }
        "join" => {
            let body = read_json_flag_or_file(&rest[1..], "--body", "--file")?
                .ok_or_else(|| "Usage: ghub family join (--body '<json>' | --file <path>)".to_string())?;
            Ok(Command::HttpCall {
                method: HttpMethod::Post,
                path: "/api/family/join".to_string(),
                body: Some(body),
                out_file: None,
                raw_field: None,
                redact: true,
            })
        }
        "invite" => {
            let group_id = find_flag_value(&rest[1..], "--group").ok_or_else(|| "Missing --group".to_string())?;
            let display_name = find_flag_value(&rest[1..], "--name").ok_or_else(|| "Missing --name".to_string())?;
            let expected_email = find_flag_value(&rest[1..], "--email");
            let gem: f64 = find_flag_value(&rest[1..], "--gemini").and_then(|v| v.parse().ok()).unwrap_or(20.0);
            let cla: f64 = find_flag_value(&rest[1..], "--claude").and_then(|v| v.parse().ok()).unwrap_or(20.0);
            Ok(Command::HttpCall {
                method: HttpMethod::Post,
                path: "/api/family/invites".to_string(),
                body: Some(json!({
                    "group_id": group_id,
                    "display_name": display_name,
                    "expected_email": expected_email,
                    "gemini_share_pct": gem,
                    "claude_share_pct": cla,
                })),
                out_file: None,
                raw_field: None,
                redact: true,
            })
        }
        "rules" => {
            let group_id = find_flag_value(&rest[1..], "--group").ok_or_else(|| "Missing --group".to_string())?;
            let mut body = read_json_flag_or_file(&rest[1..], "--body", "--file")?
                .ok_or_else(|| "Usage: ghub family rules --group <id> (--body '<json>' | --file <path>)".to_string())?;
            body["group_id"] = json!(group_id);
            Ok(Command::HttpCall {
                method: HttpMethod::Post,
                path: "/api/family/rules".to_string(),
                body: Some(body),
                out_file: None,
                raw_field: None,
                redact: true,
            })
        }
        "webhook-test" => {
            let group_id = find_flag_value(&rest[1..], "--group").ok_or_else(|| "Missing --group".to_string())?;
            let url = find_flag_value(&rest[1..], "--webhook");
            Ok(Command::HttpCall {
                method: HttpMethod::Post,
                path: "/api/family/webhook/test".to_string(),
                body: Some(json!({ "group_id": group_id, "webhook_url": url.unwrap_or_default() })),
                out_file: None,
                raw_field: None,
                redact: true,
            })
        }
        "member" => {
            let group_id = find_flag_value(&rest[1..], "--group").ok_or_else(|| "Missing --group".to_string())?;
            let member_id = find_flag_value(&rest[1..], "--member").ok_or_else(|| "Missing --member".to_string())?;
            let mut body = read_json_flag_or_file(&rest[1..], "--body", "--file")?
                .ok_or_else(|| "Usage: ghub family member --group <id> --member <mid> (--body '<json>' | --file <path>)".to_string())?;
            body["group_id"] = json!(group_id);
            body["member_id"] = json!(member_id);
            Ok(Command::HttpCall {
                method: HttpMethod::Post,
                path: "/api/family/member/update".to_string(),
                body: Some(body),
                out_file: None,
                raw_field: None,
                redact: true,
            })
        }
        "remove" => {
            let group_id = rest.get(1).ok_or_else(|| "Usage: ghub family remove <group_id> [--member <member_id>]".to_string())?;
            let member = find_flag_value(&rest[2..], "--member");
            let mut body = json!({ "group_id": group_id.trim() });
            if let Some(mid) = member {
                body["member_id"] = json!(mid);
            }
            Ok(Command::HttpCall {
                method: HttpMethod::Post,
                path: "/api/family/group/remove".to_string(),
                body: Some(body),
                out_file: None,
                raw_field: None,
                redact: true,
            })
        }
        "report-preview" => {
            let group_id = find_flag_value(&rest[1..], "--group").ok_or_else(|| "Missing --group".to_string())?;
            let member = find_flag_value(&rest[1..], "--member");
            let mut path = format!("/api/family/report-preview?group_id={}", url_encode_cli(&group_id));
            if let Some(mid) = member {
                path.push_str(&format!("&member_id={}", url_encode_cli(&mid)));
            }
            Ok(Command::HttpCall {
                method: HttpMethod::Get,
                path,
                body: None,
                out_file: None,
                raw_field: None,
                redact: true,
            })
        }
        "local-options" => {
            let body = read_json_flag_or_file(&rest[1..], "--body", "--file")?
                .ok_or_else(|| "Usage: ghub family local-options (--body '<json>' | --file <path>)".to_string())?;
            Ok(Command::HttpCall {
                method: HttpMethod::Post,
                path: "/api/family/local-options".to_string(),
                body: Some(body),
                out_file: None,
                raw_field: None,
                redact: true,
            })
        }
        _ => Err("Usage: ghub family [state | board | sync | create | preview-invite | join | invite | rules | webhook-test | member | remove | report-preview | local-options]".to_string()),
    }
}

fn parse_sync_args(rest: &[String]) -> Result<Command, String> {
    if rest.is_empty() {
        return Ok(Command::Sync {
            action: SyncAction::Info,
        });
    }
    match rest[0].to_lowercase().as_str() {
        "info" if rest.len() == 1 => Ok(Command::Sync {
            action: SyncAction::Info,
        }),
        "run" => {
            let full = parse_flag_only(&rest[1..], "--full-usage", "sync run")?;
            Ok(Command::Sync {
                action: SyncAction::Run {
                    force_full_usage: full,
                },
            })
        }
        "configure" => {
            let body = read_json_flag_or_file(&rest[1..], "--body", "--file")?
                .ok_or_else(|| "Usage: ghub sync configure (--body '<json>' | --file <path>)".to_string())?;
            Ok(Command::HttpCall {
                method: HttpMethod::Post,
                path: "/api/peer_sync/configure".to_string(),
                body: Some(body),
                out_file: None,
                raw_field: None,
                redact: true,
            })
        }
        _ => Err("Usage: ghub sync [info | run [--full-usage] | configure --body '<json>']".to_string()),
    }
}

fn is_valid_iso_day(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[0..4].iter().all(|b| b.is_ascii_digit())
        && bytes[5..7].iter().all(|b| b.is_ascii_digit())
        && bytes[8..10].iter().all(|b| b.is_ascii_digit())
}

fn print_help() {
    println!(
        "ghub {APP_VERSION} - GravityHub Native Zero-Proxy CLI

USAGE:
  ghub [GLOBAL OPTIONS] <SUBCOMMAND> [OPTIONS]

GLOBAL OPTIONS:
  --url <URL>     Daemon HTTP base URL (default: $GRAVITYHUB_URL or {DEFAULT_BASE_URL})
  --json          Output structured JSON (safe for scripts & AI agents)
  -h, --help      Show this help message
  -V, --version   Print version information

SUBCOMMANDS:
  status                         Overview of daemon health, active slots, and account pool
  accounts [SUBCMD]              list [--refresh] | recheck <e> | import <file|-> | export | remove <e>
                                 migrate | link <e> [--force] | links-batch [--kind all|validation|appeal]
  proxy <SUBCMD>                 set <email> <url|direct|clear> | test [url]
  quota [--refresh]              Show detailed 5h / 7d / Claude / Argon quota matrix
  slots                          List desktop primary/isolated slots and PID status
  switch <slot> <email>          Switch target slot to <email> [--no-restart] [--force]
  switch-log [--limit N]         View account switch & drift audit events
  launch <email>                 Launch an isolated desktop slot for <email>
  cli [SUBCMD]                   status | switch <e> [--restart-conv <id>] | shared-server <on|off>
                                 slots | slot-prep <slot> <email>
  totp [SUBCMD]                  list [--reveal] | code <target> | add --name <n> --secret <s>
                                 delete <id> | account <e> | account-set <e> --secret <s>
  usage [OPTIONS]                Token & cost accounting (--cycle | --day YYYY-MM-DD | --days N)
                                 Optional: --account <email> --refresh --pooled
  reset-marker <SUBCMD>          add <email|global> [--ts <unix>] [--note <t>] | delete <id>
  requests [OPTIONS]             Recent conversation steps (--limit N --account <email> --model <m>)
  import-history                 Import legacy local usage history
  family [SUBCMD]                state | board | sync | create | preview-invite | join | invite
                                 rules | webhook-test | member | remove | report-preview | local-options
  sync [SUBCMD]                  info | run [--full-usage] | configure --body '<json>'
  warmup [status|run]            Inspect or trigger 7d weekly warmup scheduler
  orca [accounts|sync]           Inspect or sync Orca provider accounts
  update [status|check|install]  Inspect, check, or stage GravityHub updates
  settings [SUBCMD]              get [--reveal] | set (--json '<obj>' | --file <path>)
  api <GET|POST> <path>          Call any local daemon endpoint directly (--json '<obj>' | --file <path>)
  doctor                         Diagnose local daemon, ~/.gravityhub store, locks & updates"
    );
}

fn build_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| format!("Failed to initialize HTTP client: {e}"))
}

async fn get_json(client: &reqwest::Client, base_url: &str, path: &str) -> Result<Value, String> {
    let url = format!("{base_url}{path}");
    let res = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("Cannot reach GravityHub daemon at {base_url} ({e}). Start GravityHub first."))?;
    let status = res.status();
    let val: Value = res
        .json()
        .await
        .map_err(|e| format!("Invalid JSON from {url} (HTTP {status}): {e}"))?;
    if !status.is_success() || val.get("ok").and_then(|v| v.as_bool()) == Some(false) {
        let msg = val
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("request failed");
        return Err(format!("HTTP {status} from {path}: {msg}"));
    }
    Ok(val)
}

async fn post_json(
    client: &reqwest::Client,
    base_url: &str,
    path: &str,
    body: Value,
) -> Result<Value, String> {
    let url = format!("{base_url}{path}");
    let res = client
        .post(&url)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Cannot reach GravityHub daemon at {base_url} ({e}). Start GravityHub first."))?;
    let status = res.status();
    let val: Value = res
        .json()
        .await
        .map_err(|e| format!("Invalid JSON from {url} (HTTP {status}): {e}"))?;
    if !status.is_success() || val.get("ok").and_then(|v| v.as_bool()) == Some(false) {
        let msg = val
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("request failed");
        return Err(format!("HTTP {status} from {path}: {msg}"));
    }
    Ok(val)
}

fn fmt_tokens(n: i64) -> String {
    if n >= 1_000_000 {
        format!("{:.2}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else {
        format!("{n}")
    }
}

fn fmt_pct(v: Option<&Value>) -> String {
    match v.and_then(|x| x.as_f64()) {
        Some(n) => format!("{n:.1}%"),
        None => "-".to_string(),
    }
}

fn home_gravityhub_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".gravityhub")
}

/// Strip any accidental secret-like values before emitting CLI output.
pub fn redact_sensitive_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find("1//") {
        out.push_str(&rest[..pos]);
        out.push_str("1//<redacted>");
        let after = &rest[pos + 3..];
        let skip = after
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'/'))
            .count();
        rest = &after[skip..];
    }
    out.push_str(rest);
    out
}

fn emit_json(val: &Value) {
    let raw = serde_json::to_string_pretty(val).unwrap_or_else(|_| "{}".to_string());
    println!("{}", redact_sensitive_text(&raw));
}

async fn run_command(opts: GlobalOpts, cmd: Command) -> Result<(), String> {
    match cmd {
        Command::Help => {
            print_help();
            return Ok(());
        }
        Command::Version => {
            if opts.json_output {
                emit_json(&json!({ "cli": "ghub", "version": APP_VERSION }));
            } else {
                println!("ghub {APP_VERSION}");
            }
            return Ok(());
        }
        _ => {}
    }

    let client = build_client()?;
    let base = &opts.base_url;

    match cmd {
        Command::Status => {
            let health = get_json(&client, base, "/api/health").await?;
            let accs = get_json(&client, base, "/api/accounts").await?;
            let insts = get_json(&client, base, "/api/agy/instances").await?;

            let accounts = accs.get("accounts").and_then(|v| v.as_array()).cloned().unwrap_or_default();
            let slots = insts.get("instances").and_then(|v| v.as_array()).cloned().unwrap_or_default();
            let healthy_cnt = accounts
                .iter()
                .filter(|a| a.get("tos_status").and_then(|s| s.as_str()) == Some("ok") && a.get("disabled").and_then(|d| d.as_bool()) != Some(true))
                .count();
            let running_slots = slots
                .iter()
                .filter(|s| s.get("running").and_then(|r| r.as_bool()) == Some(true))
                .count();

            let summary = json!({
                "ok": true,
                "daemon_url": base,
                "app_version": health.get("version").and_then(|v| v.as_str()).unwrap_or("unknown"),
                "active_primary_email": accs.get("active_email").cloned().unwrap_or(Value::Null),
                "total_accounts": accounts.len(),
                "healthy_accounts": healthy_cnt,
                "running_slots": running_slots,
                "total_slots": slots.len(),
            });
            if opts.json_output {
                emit_json(&summary);
            } else {
                println!(
                    "GravityHub v{} @ {}",
                    summary["app_version"].as_str().unwrap_or("-"),
                    base
                );
                println!(
                    "  Primary Account : {}",
                    summary["active_primary_email"].as_str().unwrap_or("(none)")
                );
                println!(
                    "  Account Pool    : {}/{} healthy",
                    healthy_cnt,
                    accounts.len()
                );
                println!(
                    "  Active Windows  : {}/{} running",
                    running_slots,
                    slots.len()
                );
            }
        }
        Command::Accounts { refresh } | Command::Quota { refresh } => {
            if refresh {
                let _ = post_json(&client, base, "/api/refresh_quotas", json!({})).await?;
            }
            let accs = get_json(&client, base, "/api/accounts").await?;
            if opts.json_output {
                emit_json(&accs);
            } else {
                let list = accs.get("accounts").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                println!(
                    "{:<38} {:<10} {:<10} {:>6} {:>6} {:>6} {:>6} {}",
                    "EMAIL", "TIER", "STATUS", "5H", "7D", "CLAUDE", "ARGON", "SLOT"
                );
                println!("{}", "-".repeat(98));
                for a in list {
                    let email = a.get("email").and_then(|v| v.as_str()).unwrap_or("-");
                    let tier = a.get("plan_tier").and_then(|v| v.as_str()).unwrap_or("-");
                    let status = a.get("tos_status").and_then(|v| v.as_str()).unwrap_or("-");
                    let slot = a.get("active_slot").and_then(|v| v.as_str()).unwrap_or("-");
                    println!(
                        "{:<38} {:<10} {:<10} {:>6} {:>6} {:>6} {:>6} {}",
                        email,
                        tier,
                        status,
                        fmt_pct(a.get("quota_5h")),
                        fmt_pct(a.get("quota_7d")),
                        fmt_pct(a.get("quota_claude")),
                        fmt_pct(a.get("quota_argon")),
                        slot
                    );
                }
            }
        }
        Command::Slots => {
            let insts = get_json(&client, base, "/api/agy/instances").await?;
            if opts.json_output {
                emit_json(&insts);
            } else {
                let list = insts.get("instances").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                println!("{:<12} {:<14} {:<8} {:<8} {:<36} {}", "SLOT", "LABEL", "STATE", "PID", "EMAIL", "SESSIONS");
                println!("{}", "-".repeat(90));
                for s in list {
                    let slot_id = s.get("slot_id").and_then(|v| v.as_str()).unwrap_or("-");
                    let label = s.get("label").and_then(|v| v.as_str()).unwrap_or("-");
                    let running = if s.get("running").and_then(|v| v.as_bool()) == Some(true) {
                        "running"
                    } else {
                        "stopped"
                    };
                    let pid = s
                        .get("pid")
                        .and_then(|v| v.as_u64())
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| "-".to_string());
                    let email = s.get("email").and_then(|v| v.as_str()).unwrap_or("(none)");
                    let sess = s
                        .get("active_sessions")
                        .and_then(|v| v.as_array())
                        .map(|a| a.len())
                        .unwrap_or(0);
                    println!("{:<12} {:<14} {:<8} {:<8} {:<36} {}", slot_id, label, running, pid, email, sess);
                }
            }
        }
        Command::Switch {
            slot,
            email,
            restart_primary,
            force,
        } => {
            let res = post_json(
                &client,
                base,
                "/api/agy/switch",
                json!({
                    "slot_id": slot,
                    "email": email,
                    "restart_primary": restart_primary,
                    "force": force,
                }),
            )
            .await?;
            if opts.json_output {
                emit_json(&res);
            } else {
                println!(
                    "Switched slot `{}` to `{}`: {}",
                    slot,
                    email,
                    res.get("message").and_then(|v| v.as_str()).unwrap_or("ok")
                );
            }
        }
        Command::Usage {
            cycle,
            day,
            days,
            account,
            refresh,
            mode,
        } => {
            if cycle {
                let mut qs = vec![format!("mode={mode}")];
                if refresh {
                    qs.push("refresh=1".to_string());
                }
                let path = format!("/api/usage/cycles?{}", qs.join("&"));
                let res = get_json(&client, base, &path).await?;
                if opts.json_output {
                    emit_json(&res);
                } else {
                    let report = &res["report"];
                    let sum = &report["summary"];
                    println!(
                        "Reset-Cycle Report (mode={}): total=${:.2}, tokens={}, requests={}",
                        mode,
                        sum["total_cost_usd"].as_f64().unwrap_or(0.0),
                        fmt_tokens(sum["total_tokens"].as_i64().unwrap_or(0)),
                        sum["total_requests"].as_i64().unwrap_or(0)
                    );
                    if let Some(accs) = report["per_account_cycles"].as_array() {
                        println!("{:<36} {:<10} {:>10} {:>10} {:>9}", "ACCOUNT", "TIER", "USED_7D", "TOKENS", "COST_USD");
                        println!("{}", "-".repeat(82));
                        for a in accs {
                            let em = a["email"].as_str().unwrap_or("-");
                            if let Some(ref filter) = account {
                                if !em.eq_ignore_ascii_case(filter) {
                                    continue;
                                }
                            }
                            println!(
                                "{:<36} {:<10} {:>9} {:>10} ${:>8.2}",
                                em,
                                a["plan_tier"].as_str().unwrap_or("-"),
                                fmt_pct(a.get("used_7d_pct")),
                                fmt_tokens(a["total_tokens"].as_i64().unwrap_or(0)),
                                a["cost_usd"].as_f64().unwrap_or(0.0),
                            );
                        }
                    }
                }
            } else {
                let mut qs = vec![format!("days={days}")];
                if refresh {
                    qs.push("refresh=1".to_string());
                }
                if let Some(d) = day.as_deref() {
                    qs.push(format!("day={d}"));
                }
                if let Some(acc) = account.as_deref() {
                    qs.push(format!("account={acc}"));
                }
                let path = format!("/api/usage/summary?{}", qs.join("&"));
                let res = get_json(&client, base, &path).await?;
                if opts.json_output {
                    emit_json(&res);
                } else {
                    let s = &res["summary"];
                    println!(
                        "Usage Summary ({}): {} requests | ${:.2} USD (cache hit {:.1}%)",
                        day.unwrap_or_else(|| format!("last {days}d")),
                        s["total_requests"].as_i64().unwrap_or(0),
                        s["total_cost_usd"].as_f64().unwrap_or(0.0),
                        s["cache_hit_rate"].as_f64().unwrap_or(0.0)
                    );
                    println!(
                        "  Input      : {}   | Cache Read  : {}",
                        fmt_tokens(s["total_input_tokens"].as_i64().unwrap_or(0)),
                        fmt_tokens(s["total_cache_read_tokens"].as_i64().unwrap_or(0))
                    );
                    println!(
                        "  Output     : {}   | Thinking    : {} | Total: {}",
                        fmt_tokens(s["total_output_tokens"].as_i64().unwrap_or(0)),
                        fmt_tokens(s["total_thinking_tokens"].as_i64().unwrap_or(0)),
                        fmt_tokens(s["total_tokens"].as_i64().unwrap_or(0))
                    );
                }
            }
        }
        Command::Requests {
            limit,
            account,
            model,
        } => {
            let mut qs = vec![format!("limit={limit}")];
            if let Some(acc) = account.as_deref() {
                qs.push(format!("account={acc}"));
            }
            if let Some(m) = model.as_deref() {
                qs.push(format!("model={m}"));
            }
            let path = format!("/api/usage/requests?{}", qs.join("&"));
            let res = get_json(&client, base, &path).await?;
            if opts.json_output {
                emit_json(&res);
            } else {
                let rows = res["requests"].as_array().cloned().unwrap_or_default();
                println!("Recent Requests ({} shown):", rows.len());
                println!("{:<24} {:<30} {:>8} {:>8} {:>8} {:>8}", "MODEL", "ACCOUNT", "IN", "C_READ", "OUT", "COST");
                println!("{}", "-".repeat(92));
                for r in rows {
                    println!(
                        "{:<24} {:<30} {:>8} {:>8} {:>8} ${:>7.4}",
                        r["model"].as_str().unwrap_or("-"),
                        r["account"].as_str().unwrap_or("-"),
                        fmt_tokens(r["input_tokens"].as_i64().unwrap_or(0)),
                        fmt_tokens(r["cache_read_tokens"].as_i64().unwrap_or(0)),
                        fmt_tokens(r["output_tokens"].as_i64().unwrap_or(0)),
                        r["cost_usd"].as_f64().unwrap_or(0.0),
                    );
                }
            }
        }
        Command::Family { action } => match action {
            FamilyAction::State => {
                let res = get_json(&client, base, "/api/family/state").await?;
                if opts.json_output {
                    emit_json(&res);
                } else {
                    let groups = res["groups"].as_array().cloned().unwrap_or_default();
                    println!("Family State: {} configured group(s)", groups.len());
                    for g in groups {
                        println!(
                            "  - [{}] {} (role={}, server={})",
                            g["group_id"].as_str().unwrap_or("-"),
                            g["group_name"].as_str().or_else(|| g["name"].as_str()).unwrap_or("-"),
                            g["role"].as_str().unwrap_or("-"),
                            g["server_url"].as_str().unwrap_or("builtin")
                        );
                    }
                }
            }
            FamilyAction::Board { group, member } => {
                let (gid, mid_opt) = match group {
                    Some(g) => (g, member),
                    None => {
                        let st = get_json(&client, base, "/api/family/state").await?;
                        match st["groups"].as_array().and_then(|arr| arr.first()) {
                            Some(first) => {
                                let id = first["group_id"].as_str().unwrap_or("").trim().to_string();
                                if id.is_empty() {
                                    if opts.json_output {
                                        emit_json(&json!({ "ok": true, "board": null, "groups": [] }));
                                    } else {
                                        println!("No family group configured yet.");
                                    }
                                    return Ok(());
                                }
                                let m = member.or_else(|| {
                                    first["member_id"].as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
                                });
                                (id, m)
                            }
                            None => {
                                if opts.json_output {
                                    emit_json(&json!({ "ok": true, "board": null, "groups": [] }));
                                } else {
                                    println!("No family group configured yet.");
                                }
                                return Ok(());
                            }
                        }
                    }
                };
                let mut url_path = format!("/api/family/board?group_id={}", url_encode_cli(&gid));
                if let Some(mid) = mid_opt.as_deref().filter(|s| !s.trim().is_empty()) {
                    url_path.push_str(&format!("&member_id={}", url_encode_cli(mid)));
                }
                let res = get_json(&client, base, &url_path).await?;
                if opts.json_output {
                    emit_json(&res);
                } else {
                    let b = &res["board"];
                    println!(
                        "Family Board: {} ({})",
                        b["group"]["name"].as_str().unwrap_or("-"),
                        b["group"]["cycle_id"].as_str().unwrap_or("-")
                    );
                    if let Some(members) = b["members"].as_array() {
                        println!("  Members: {}", members.len());
                        for m in members {
                            println!(
                                "    - {} ({}) : ${:.2} / {} tokens",
                                m["display_name"].as_str().unwrap_or("-"),
                                m["role"].as_str().unwrap_or("-"),
                                m["total_usd"].as_f64().unwrap_or(0.0),
                                fmt_tokens(m["total_tokens"].as_i64().unwrap_or(0)),
                            );
                        }
                    }
                }
            }
            FamilyAction::Sync => {
                let res = post_json(&client, base, "/api/family/sync", json!({})).await?;
                if opts.json_output {
                    emit_json(&res);
                } else {
                    println!(
                        "Family Sync: {}",
                        res.get("message").and_then(|v| v.as_str()).unwrap_or("completed")
                    );
                }
            }
        },
        Command::Sync { action } => match action {
            SyncAction::Info => {
                let res = get_json(&client, base, "/api/peer_sync/info").await?;
                if opts.json_output {
                    emit_json(&res);
                } else {
                    println!(
                        "Peer Sync: mode={}, accept_incoming={}, addresses={}",
                        res["settings"]["sync_mode"].as_str().unwrap_or("-"),
                        res["settings"]["accept_incoming"].as_bool().unwrap_or(false),
                        res["info"]["addresses"]
                            .as_array()
                            .map(|a| a.len())
                            .unwrap_or(0)
                    );
                }
            }
            SyncAction::Run { force_full_usage } => {
                let res = post_json(
                    &client,
                    base,
                    "/api/peer_sync/run",
                    json!({ "force_full_usage": force_full_usage }),
                )
                .await?;
                if opts.json_output {
                    emit_json(&res);
                } else {
                    println!(
                        "Peer Sync Run: {}",
                        res.get("message").and_then(|v| v.as_str()).unwrap_or("ok")
                    );
                }
            }
        },
        Command::Doctor => {
            let store_dir = home_gravityhub_dir();
            let files = [
                ("vault.enc", store_dir.join("vault.enc").exists()),
                ("config.json", store_dir.join("config.json").exists()),
                ("usage.db", store_dir.join("usage.db").exists()),
                ("family.json", store_dir.join("family.json").exists()),
            ];
            let health = get_json(&client, base, "/api/health").await;
            let locks = get_json(&client, base, "/api/agy/locks").await;
            let update = get_json(&client, base, "/api/update/status").await;

            let report = json!({
                "cli_version": APP_VERSION,
                "daemon_url": base,
                "daemon_reachable": health.is_ok(),
                "daemon_version": health.as_ref().ok().and_then(|v| v["version"].as_str()),
                "store_dir": store_dir.to_string_lossy(),
                "store_files": files.iter().map(|(k, v)| (k.to_string(), json!(v))).collect::<serde_json::Map<String, Value>>(),
                "active_locks": locks.as_ref().ok().and_then(|v| v["locks"].as_array()).map(|a| a.len()),
                "update_has_update": update.as_ref().ok().and_then(|v| v["has_update"].as_bool()),
            });

            if opts.json_output {
                emit_json(&report);
            } else {
                println!("GravityHub Doctor (ghub v{APP_VERSION})");
                match &health {
                    Ok(h) => println!(
                        "  [PASS] Daemon reachable at {} (app v{})",
                        base,
                        h["version"].as_str().unwrap_or("?")
                    ),
                    Err(e) => println!("  [FAIL] Daemon unreachable: {e}"),
                }
                println!("  [INFO] Store dir: {}", store_dir.display());
                for (name, exists) in files {
                    println!(
                        "  [{}] {}",
                        if exists { "PASS" } else { "WARN" },
                        name
                    );
                }
                if let Ok(l) = locks {
                    let cnt = l["locks"].as_array().map(|a| a.len()).unwrap_or(0);
                    println!("  [INFO] Active conversation locks: {cnt}");
                }
                if let Ok(u) = update {
                    let has = u["has_update"].as_bool().unwrap_or(false);
                    println!("  [INFO] Update available: {has}");
                }
            }
            if health.is_err() {
                return Err("Daemon health check failed".to_string());
            }
        }
        Command::HttpCall {
            method,
            path,
            body,
            out_file,
            raw_field,
            redact,
        } => {
            let val = match method {
                HttpMethod::Get => get_json(&client, base, &path).await?,
                HttpMethod::Post => {
                    post_json(&client, base, &path, body.unwrap_or_else(|| json!({}))).await?
                }
            };
            if let (Some(dest), Some(field)) = (out_file, raw_field) {
                let text = val
                    .get(&field)
                    .and_then(|x| x.as_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| serde_json::to_string_pretty(&val).unwrap_or_default());
                std::fs::write(&dest, text).map_err(|e| format!("Failed writing {dest}: {e}"))?;
                println!("{}", json!({ "ok": true, "saved_to": dest }));
            } else {
                let rendered = serde_json::to_string_pretty(&val).unwrap_or_else(|_| val.to_string());
                if redact {
                    println!("{}", redact_sensitive_text(&rendered));
                } else {
                    println!("{rendered}");
                }
            }
        }
        Command::Help | Command::Version => {}
    }

    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let (opts, cmd) = match parse_cli_args(&args) {
        Ok(parsed) => parsed,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::from(2);
        }
    };

    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error: failed to initialize async runtime: {e}");
            return ExitCode::from(1);
        }
    };

    match rt.block_on(run_command(opts, cmd)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {}", redact_sensitive_text(&e));
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn svec(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn test_global_flags_in_any_order() {
        let (o1, c1) = parse_cli_args(&svec(&["--json", "--url", "http://127.0.0.1:4000/", "usage", "--cycle"]))
            .expect("parse before subcommand");
        assert!(o1.json_output);
        assert_eq!(o1.base_url, "http://127.0.0.1:4000");
        assert!(matches!(c1, Command::Usage { cycle: true, .. }));

        let (o2, c2) = parse_cli_args(&svec(&["usage", "--day", "2026-12-16", "--json", "--account", "alex@example.dev"]))
            .expect("parse after subcommand");
        assert!(o2.json_output);
        assert_eq!(
            c2,
            Command::Usage {
                cycle: false,
                day: Some("2026-12-16".to_string()),
                days: 7,
                account: Some("alex@example.dev".to_string()),
                refresh: false,
                mode: "per_account".to_string(),
            }
        );
    }

    #[test]
    fn test_switch_validation_and_flags() {
        let (_o, c) = parse_cli_args(&svec(&["switch", "slot-1", "alex@example.dev", "--no-restart", "--force"]))
            .expect("valid switch");
        assert_eq!(
            c,
            Command::Switch {
                slot: "slot-1".to_string(),
                email: "alex@example.dev".to_string(),
                restart_primary: false,
                force: true,
            }
        );

        assert!(parse_cli_args(&svec(&["switch", "slot-1"])).is_err());
        assert!(parse_cli_args(&svec(&["switch", "slot-1", "not_an_email"])).is_err());
    }

    #[test]
    fn test_subcommand_validation_and_redaction() {
        assert!(parse_cli_args(&svec(&["unknown-cmd"])).is_err());
        assert!(parse_cli_args(&svec(&["usage", "--day", "12-16"])).is_err());
        assert!(parse_cli_args(&svec(&["--url", "ftp://bad.host", "status"])).is_err());

        let (_, f_cmd) = parse_cli_args(&svec(&["family", "sync"])).expect("family sync");
        assert!(matches!(f_cmd, Command::Family { action: FamilyAction::Sync }));

        let (_, fb_cmd) = parse_cli_args(&svec(&["family", "board", "--group", "grp-123"]))
            .expect("family board with group");
        assert_eq!(
            fb_cmd,
            Command::Family {
                action: FamilyAction::Board {
                    group: Some("grp-123".to_string()),
                    member: None,
                }
            }
        );

        let (_, fbm_cmd) = parse_cli_args(&svec(&["family", "board", "--group", "grp-123", "--member", "mem-9"]))
            .expect("family board with group and member");
        assert_eq!(
            fbm_cmd,
            Command::Family {
                action: FamilyAction::Board {
                    group: Some("grp-123".to_string()),
                    member: Some("mem-9".to_string()),
                }
            }
        );

        let (_, s_cmd) = parse_cli_args(&svec(&["sync", "run", "--full-usage"])).expect("sync run");
        assert!(matches!(
            s_cmd,
            Command::Sync {
                action: SyncAction::Run { force_full_usage: true }
            }
        ));

        assert_eq!(
            redact_sensitive_text("{\"a\":\"1//secret_abc-123\",\"b\":42}"),
            "{\"a\":\"1//<redacted>\",\"b\":42}"
        );
    }

    #[test]
    fn test_extended_gui_parity_commands_parse() {
        assert!(parse_cli_args(&svec(&["proxy", "set", "alex@example.dev", "socks5h://127.0.0.1:1080"])).is_ok());
        assert!(parse_cli_args(&svec(&["proxy", "set", "alex@example.dev", "clear"])).is_ok());
        assert!(parse_cli_args(&svec(&["cli", "switch", "alex@example.dev", "--restart-conv", "abc-123"])).is_ok());
        assert!(parse_cli_args(&svec(&["cli", "shared-server", "on"])).is_ok());
        assert!(parse_cli_args(&svec(&["totp", "code", "alex@example.dev"])).is_ok());
        assert!(parse_cli_args(&svec(&["family", "member", "--group", "g1", "--member", "m1", "--body", "{\"gemini_share_pct\":30}"])).is_ok());
        assert!(parse_cli_args(&svec(&["family", "remove", "g1", "--member", "m1"])).is_ok());
        assert!(parse_cli_args(&svec(&["family", "report-preview", "--group", "g1", "--member", "m1"])).is_ok());
        assert!(parse_cli_args(&svec(&["settings", "get"])).is_ok());
        assert!(parse_cli_args(&svec(&["warmup", "status"])).is_ok());
        assert!(parse_cli_args(&svec(&["update", "check"])).is_ok());
        assert!(parse_cli_args(&svec(&["orca", "accounts"])).is_ok());
        assert!(parse_cli_args(&svec(&["api", "GET", "/api/health"])).is_ok());
        assert!(parse_cli_args(&svec(&["api", "GET", "relative-bad"])).is_err());
    }
}
