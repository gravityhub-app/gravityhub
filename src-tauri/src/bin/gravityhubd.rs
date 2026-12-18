//! GravityHub Headless Daemon & One-Shot Sync Tool (`gravityhubd`).
//!
//! Zero-GUI, zero-GTK/WebKit binary for Linux servers (VPS with systemd)
//! and ephemeral cloud VMs (one-shot short-HTTP `--sync-once` compatible with MITM proxies).

use gravityhub_lib::daemon::{self, SharedState};
use gravityhub_lib::{
    family_sync, http_bridge, instances, peer_sync, runtime, usage_tracker, vault,
};
use serde_json::json;
use std::env;
use std::process::ExitCode;
use std::sync::{atomic::Ordering, Arc};

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

fn print_help() {
    println!(
        r#"gravityhubd {APP_VERSION} - GravityHub Headless Daemon & One-Shot CLI Sync

USAGE:
  gravityhubd [OPTIONS]

MODES:
  --daemon                     Run headless daemon serving :3428 (local HTTP) & :3429 (P2P sync)
  --sync-once                  Collect local agy CLI usage once & push via short HTTPS cloud relay
  --switch-cli <email>         Switch ~/.gemini/antigravity-cli/antigravity-oauth-token to <email>
  --print-systemd-unit         Print systemd service unit template for Linux servers

DAEMON OPTIONS:
  --port <N>                   Local HTTP bridge port (default: settings.bridge_port or 3428)
  --sync-port <N>              P2P encrypted sync port (default: settings.peer_sync.listen_port or 3429)
  --readonly                   Disable automatic background Google quota/warmup/update refreshes

SYNC-ONCE OPTIONS:
  --cloud-url <URL>            Override Cloudflare relay URL (or $GRAVITYHUB_CLOUD_URL)
  --sync-code <CODE>           Override E2EE sync code (or $GRAVITYHUB_SYNC_CODE)
  --full-usage                 Force full usage upload instead of incremental watermark

GENERAL:
  -h, --help                   Show this help message
  -V, --version                Print version information"#
    );
}

fn print_systemd_unit(readonly: bool, port: Option<u16>, sync_port: Option<u16>) {
    let exe = env::current_exe()
        .ok()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "/usr/local/bin/gravityhubd".to_string());
    let mut args = vec!["--daemon".to_string()];
    if readonly {
        args.push("--readonly".to_string());
    }
    if let Some(p) = port {
        args.push(format!("--port {p}"));
    }
    if let Some(sp) = sync_port {
        args.push(format!("--sync-port {sp}"));
    }
    println!(
        r#"[Unit]
Description=GravityHub Headless Daemon
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
ExecStart={exe} {}
Restart=on-failure
RestartSec=5
Environment=RUST_LOG=info

[Install]
WantedBy=multi-user.target"#,
        args.join(" ")
    );
}

fn arg_value(args: &[String], idx: usize, flag: &str) -> Result<String, String> {
    args.get(idx + 1)
        .cloned()
        .ok_or_else(|| format!("参数 {flag} 缺少值"))
}

async fn run_sync_once(
    state: Arc<SharedState>,
    cloud_url: Option<String>,
    sync_code: Option<String>,
    full_usage: bool,
) -> Result<(), String> {
    let cli_email = instances::read_primary_cli_email();
    let mmap_snap = state.model_name_map.lock().await.clone();
    let (cli_pairs_count, collected) = tokio::task::spawn_blocking(move || {
        let pairs = daemon::collect_cli_attribution_pairs();
        let pair_count = pairs.len();
        if !pairs.is_empty() {
            let _ = usage_tracker::record_session_accounts(&pairs);
        }
        let res = usage_tracker::collect_official_usage(None, &mmap_snap);
        (pair_count, res)
    })
    .await
    .map_err(|e| format!("采集任务异常: {e}"))?;

    let mut cfg_updated = false;
    {
        let mut s = state.settings.lock().await;
        let url_env = env::var("GRAVITYHUB_CLOUD_URL")
            .ok()
            .filter(|v| !v.trim().is_empty());
        let code_env = env::var("GRAVITYHUB_SYNC_CODE")
            .ok()
            .filter(|v| !v.trim().is_empty());
        if let Some(u) = cloud_url.or(url_env) {
            s.peer_sync.sync_mode = "cloud".to_string();
            s.peer_sync.cloud_relay_url = u.trim().trim_end_matches('/').to_string();
            cfg_updated = true;
        }
        if let Some(c) = sync_code.or(code_env) {
            s.peer_sync.sync_mode = "cloud".to_string();
            s.peer_sync.cloud_sync_code = c.trim().to_string();
            cfg_updated = true;
        }
        if cfg_updated {
            let _ = vault::save_settings(&s);
        }
    }

    let ps = state.settings.lock().await.peer_sync.clone();
    let sync_result = if ps.sync_mode == "cloud"
        && !ps.cloud_relay_url.trim().is_empty()
        && !ps.cloud_sync_code.trim().is_empty()
    {
        Some(peer_sync::run_cloud_relay_sync(&state, full_usage).await?)
    } else {
        None
    };

    let (ev_count, max_ts) = tokio::task::spawn_blocking(usage_tracker::quick_usage_watermark)
        .await
        .unwrap_or((0, 0));

    let out = json!({
        "ok": true,
        "version": APP_VERSION,
        "mode": "sync-once",
        "cli_email": cli_email,
        "cli_attribution_pairs": cli_pairs_count,
        "usage_collected_ok": collected.is_ok(),
        "usage_events_total": ev_count,
        "usage_max_ts": max_ts,
        "cloud_sync_summary": sync_result,
    });
    println!("{}", serde_json::to_string_pretty(&out).unwrap_or_else(|_| out.to_string()));
    Ok(())
}

async fn run_daemon(
    state: Arc<SharedState>,
    port_override: Option<u16>,
    sync_port_override: Option<u16>,
    readonly: bool,
) -> Result<(), String> {
    state.readonly_mode.store(readonly, Ordering::Relaxed);
    let (bridge_port, sync_port) = {
        let mut s = state.settings.lock().await;
        if s.peer_sync.local_sync_code.trim().is_empty() {
            s.peer_sync.local_sync_code = peer_sync::generate_sync_code();
            let _ = vault::save_settings(&s);
        }
        (
            port_override.unwrap_or(if s.bridge_port == 0 { 3428 } else { s.bridge_port }),
            sync_port_override.unwrap_or(if s.peer_sync.listen_port == 0 {
                3429
            } else {
                s.peer_sync.listen_port
            }),
        )
    };

    eprintln!(
        "gravityhubd {APP_VERSION} starting (bridge=127.0.0.1:{bridge_port}, sync=0.0.0.0:{sync_port}, readonly={readonly})"
    );
    daemon::spawn_background_daemon(state.clone());
    http_bridge::spawn_http_bridge(state.clone(), runtime::AppHandle::default(), bridge_port);
    peer_sync::spawn_peer_sync_server(state.clone(), sync_port);

    let shutdown = state.bridge_shutdown.clone();
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {
            eprintln!("gravityhubd received SIGINT, shutting down...");
        }
        _ = shutdown.notified() => {
            eprintln!("gravityhubd received shutdown signal...");
        }
    }
    let _ = family_sync::load_family_config();
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut mode = "daemon".to_string();
    let mut readonly = false;
    let mut full_usage = false;
    let mut port_override: Option<u16> = None;
    let mut sync_port_override: Option<u16> = None;
    let mut cloud_url: Option<String> = None;
    let mut sync_code: Option<String> = None;
    let mut switch_email: Option<String> = None;

    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_help();
                return ExitCode::SUCCESS;
            }
            "-V" | "--version" => {
                println!("gravityhubd {APP_VERSION}");
                return ExitCode::SUCCESS;
            }
            "--daemon" => mode = "daemon".to_string(),
            "--sync-once" => mode = "sync-once".to_string(),
            "--print-systemd-unit" => mode = "systemd".to_string(),
            "--readonly" => readonly = true,
            "--full-usage" => full_usage = true,
            "--port" => match arg_value(&args, i, "--port").and_then(|v| {
                v.parse::<u16>()
                    .map_err(|_| format!("无效端口: {v}"))
            }) {
                Ok(p) => {
                    port_override = Some(p);
                    i += 1;
                }
                Err(e) => {
                    eprintln!("Error: {e}");
                    return ExitCode::FAILURE;
                }
            },
            "--sync-port" => match arg_value(&args, i, "--sync-port").and_then(|v| {
                v.parse::<u16>()
                    .map_err(|_| format!("无效同步端口: {v}"))
            }) {
                Ok(p) => {
                    sync_port_override = Some(p);
                    i += 1;
                }
                Err(e) => {
                    eprintln!("Error: {e}");
                    return ExitCode::FAILURE;
                }
            },
            "--cloud-url" => match arg_value(&args, i, "--cloud-url") {
                Ok(v) => {
                    cloud_url = Some(v);
                    i += 1;
                }
                Err(e) => {
                    eprintln!("Error: {e}");
                    return ExitCode::FAILURE;
                }
            },
            "--sync-code" => match arg_value(&args, i, "--sync-code") {
                Ok(v) => {
                    sync_code = Some(v);
                    i += 1;
                }
                Err(e) => {
                    eprintln!("Error: {e}");
                    return ExitCode::FAILURE;
                }
            },
            "--switch-cli" => match arg_value(&args, i, "--switch-cli") {
                Ok(v) => {
                    mode = "switch-cli".to_string();
                    switch_email = Some(v);
                    i += 1;
                }
                Err(e) => {
                    eprintln!("Error: {e}");
                    return ExitCode::FAILURE;
                }
            },
            other => {
                eprintln!("Unknown option: {other}\nRun `gravityhubd --help` for usage.");
                return ExitCode::FAILURE;
            }
        }
        i += 1;
    }

    if mode == "systemd" {
        print_systemd_unit(readonly, port_override, sync_port_override);
        return ExitCode::SUCCESS;
    }

    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => {
            eprintln!("Failed to start Tokio runtime: {e}");
            return ExitCode::FAILURE;
        }
    };

    let res = rt.block_on(async move {
        let state = Arc::new(SharedState::new());
        match mode.as_str() {
            "sync-once" => run_sync_once(state, cloud_url, sync_code, full_usage).await,
            "switch-cli" => {
                let email = switch_email.unwrap_or_default();
                let msg = instances::switch_agy_cli_account(&state, &email, None).await?;
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({ "ok": true, "message": msg }))
                        .unwrap_or(msg)
                );
                Ok(())
            }
            _ => run_daemon(state, port_override, sync_port_override, readonly).await,
        }
    });

    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{}", json!({ "ok": false, "error": e }));
            ExitCode::FAILURE
        }
    }
}
