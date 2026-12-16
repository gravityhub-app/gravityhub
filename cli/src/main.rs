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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FamilyAction {
    State,
    Board { group: Option<String> },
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
        "accounts" => Command::Accounts {
            refresh: parse_flag_only(rest, "--refresh", "accounts")?,
        },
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

fn parse_family_args(rest: &[String]) -> Result<Command, String> {
    if rest.is_empty() {
        return Ok(Command::Family {
            action: FamilyAction::Board { group: None },
        });
    }
    match rest[0].to_lowercase().as_str() {
        "state" if rest.len() == 1 => Ok(Command::Family {
            action: FamilyAction::State,
        }),
        "board" => {
            let mut group: Option<String> = None;
            let mut i = 1usize;
            while i < rest.len() {
                if rest[i] == "--group" {
                    i += 1;
                    let v = rest.get(i).ok_or_else(|| "Missing ID after --group".to_string())?;
                    group = Some(v.trim().to_string());
                } else {
                    return Err(format!("Unknown option `{}` for `family board`", rest[i]));
                }
                i += 1;
            }
            Ok(Command::Family {
                action: FamilyAction::Board { group },
            })
        }
        "sync" if rest.len() == 1 => Ok(Command::Family {
            action: FamilyAction::Sync,
        }),
        _ => Err("Usage: ghub family [state | board [--group <id>] | sync]".to_string()),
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
        _ => Err("Usage: ghub sync [info | run [--full-usage]]".to_string()),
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
  accounts [--refresh]           List accounts ordered by health/quota score
  quota [--refresh]              Show detailed 5h / 7d / Claude / Argon quota matrix
  slots                          List desktop primary/isolated slots and PID status
  switch <slot> <email>          Switch target slot to <email> [--no-restart] [--force]
  usage [OPTIONS]                Token & cost accounting (--cycle | --day YYYY-MM-DD | --days N)
                                 Optional: --account <email> --refresh --pooled
  requests [OPTIONS]             Recent conversation steps (--limit N --account <email> --model <m>)
  family [state|board|sync]      Query or sync self-hosted family governance (board accepts --group <id>)
  sync [info|run [--full-usage]] Show E2EE peer sync status or trigger bidirectional sync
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
            FamilyAction::Board { group } => {
                let gid = match group {
                    Some(g) => g,
                    None => {
                        let st = get_json(&client, base, "/api/family/state").await?;
                        match st["groups"]
                            .as_array()
                            .and_then(|arr| arr.first())
                            .and_then(|g| g["group_id"].as_str())
                        {
                            Some(id) if !id.trim().is_empty() => id.to_string(),
                            _ => {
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
                let res = get_json(&client, base, &format!("/api/family/board?group_id={gid}")).await?;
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
                    group: Some("grp-123".to_string())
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
}
