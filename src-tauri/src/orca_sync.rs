use crate::credential;
use crate::daemon::SharedState;
use crate::google_api;
use crate::models::AccountRecord;
use crate::vault;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrcaNativeAccount {
    pub id: String,
    pub email: Option<String>,
    pub subject: Option<String>,
    #[serde(default)]
    pub auth_method: Option<String>,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrcaNativeAccountsSnapshot {
    pub available: bool,
    pub error: Option<String>,
    pub active_account_id: Option<String>,
    pub selected_account_id: Option<String>,
    pub active_email: Option<String>,
    pub agy_installed: bool,
    pub accounts: Vec<OrcaNativeAccount>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrcaSyncItemFailure {
    pub email: String,
    pub error: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrcaSyncReport {
    pub ok: bool,
    pub added: Vec<String>,
    pub skipped: Vec<String>,
    pub failed: Vec<OrcaSyncItemFailure>,
    pub restored_primary: bool,
    pub snapshot: OrcaNativeAccountsSnapshot,
}

#[derive(Debug, Clone)]
struct OrcaRuntimeEndpoint {
    runtime_id: Option<String>,
    auth_token: String,
    kind: String,
    endpoint: String,
}

fn orca_user_data_dir() -> Result<PathBuf, String> {
    if let Ok(override_dir) = std::env::var("ORCA_USER_DATA_PATH") {
        let trimmed = override_dir.trim();
        if !trimmed.is_empty() {
            return Ok(PathBuf::from(trimmed));
        }
    }
    #[cfg(target_os = "windows")]
    {
        let appdata = std::env::var("APPDATA")
            .map_err(|_| "未找到 APPDATA 环境变量，无法定位 Orca 运行目录".to_string())?;
        Ok(PathBuf::from(appdata).join("orca"))
    }
    #[cfg(target_os = "macos")]
    {
        let home = dirs::home_dir()
            .ok_or_else(|| "无法获取用户主目录，无法定位 Orca 运行目录".to_string())?;
        Ok(home.join("Library").join("Application Support").join("orca"))
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
            if !xdg.trim().is_empty() {
                return Ok(PathBuf::from(xdg).join("orca"));
            }
        }
        let home = dirs::home_dir()
            .ok_or_else(|| "无法获取用户主目录，无法定位 Orca 运行目录".to_string())?;
        Ok(home.join(".config").join("orca"))
    }
}

fn parse_runtime_metadata(raw: &str) -> Result<OrcaRuntimeEndpoint, String> {
    let val: Value =
        serde_json::from_str(raw).map_err(|e| format!("解析 orca-runtime.json 失败: {e}"))?;
    let auth_token = val
        .get("authToken")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "orca-runtime.json 缺少 authToken".to_string())?;
    let runtime_id = val
        .get("runtimeId")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    let mut chosen: Option<(String, String)> = None;
    if let Some(arr) = val.get("transports").and_then(|v| v.as_array()) {
        for t in arr {
            let kind = t.get("kind").and_then(|v| v.as_str()).unwrap_or("");
            let ep = t.get("endpoint").and_then(|v| v.as_str()).unwrap_or("");
            if (kind == "named-pipe" || kind == "unix") && !ep.is_empty() {
                chosen = Some((kind.to_string(), ep.to_string()));
                break;
            }
        }
    }
    if chosen.is_none() {
        if let Some(t) = val.get("transport") {
            let kind = t.get("kind").and_then(|v| v.as_str()).unwrap_or("");
            let ep = t.get("endpoint").and_then(|v| v.as_str()).unwrap_or("");
            if (kind == "named-pipe" || kind == "unix") && !ep.is_empty() {
                chosen = Some((kind.to_string(), ep.to_string()));
            }
        }
    }

    let (kind, endpoint) = chosen
        .ok_or_else(|| "orca-runtime.json 中未找到可用的本地 named-pipe / unix 通道".to_string())?;
    Ok(OrcaRuntimeEndpoint {
        runtime_id,
        auth_token,
        kind,
        endpoint,
    })
}

fn read_runtime_endpoint_from(dir: &Path) -> Result<OrcaRuntimeEndpoint, String> {
    let meta_path = dir.join("orca-runtime.json");
    let raw = std::fs::read_to_string(&meta_path)
        .map_err(|e| format!("未检测到正在运行的 Orca ({}): {e}", meta_path.display()))?;
    parse_runtime_metadata(&raw)
}

fn rpc_roundtrip_on_stream<S: std::io::Read + std::io::Write>(
    mut stream: S,
    ep: &OrcaRuntimeEndpoint,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    let req_id = Uuid::new_v4().to_string();
    let payload = json!({
        "id": req_id,
        "authToken": ep.auth_token,
        "method": method,
        "params": params,
    });
    let mut line = serde_json::to_string(&payload)
        .map_err(|e| format!("序列化 Orca RPC 请求失败: {e}"))?;
    line.push('\n');

    stream
        .write_all(line.as_bytes())
        .map_err(|e| format!("发送 Orca RPC ({method}) 失败: {e}"))?;
    stream
        .flush()
        .map_err(|e| format!("刷新 Orca RPC ({method}) 失败: {e}"))?;

    let mut reader = BufReader::new(stream);
    let mut buf = String::new();
    for _ in 0..64 {
        buf.clear();
        let n = reader
            .read_line(&mut buf)
            .map_err(|e| format!("读取 Orca RPC ({method}) 响应失败: {e}"))?;
        if n == 0 {
            return Err(format!("Orca runtime 在返回 {method} 结果前关闭了连接"));
        }
        let trimmed = buf.trim();
        if trimmed.is_empty() {
            continue;
        }
        let frame: Value = serde_json::from_str(trimmed)
            .map_err(|e| format!("解析 Orca RPC ({method}) 响应 JSON 失败: {e}"))?;
        if frame.get("_keepalive").is_some() {
            continue;
        }
        if frame.get("id").and_then(|v| v.as_str()) != Some(req_id.as_str()) {
            continue;
        }
        if let Some(ref expected_rt) = ep.runtime_id {
            if let Some(actual_rt) = frame
                .get("_meta")
                .and_then(|m| m.get("runtimeId"))
                .and_then(|v| v.as_str())
            {
                if actual_rt != expected_rt {
                    return Err("Orca runtime 已重启，请重试操作".to_string());
                }
            }
        }
        if frame.get("ok").and_then(|v| v.as_bool()) == Some(true) {
            return Ok(frame.get("result").cloned().unwrap_or(Value::Null));
        }
        let err_msg = frame
            .get("error")
            .and_then(|e| {
                e.as_str()
                    .map(|s| s.to_string())
                    .or_else(|| e.get("message").and_then(|m| m.as_str()).map(|s| s.to_string()))
            })
            .unwrap_or_else(|| format!("Orca RPC {method} 返回失败"));
        return Err(err_msg);
    }
    Err(format!("Orca RPC ({method}) 收到过多心跳帧但未收到结果"))
}

#[cfg(target_os = "windows")]
fn call_orca_rpc_sync(method: &str, params: Value) -> Result<Value, String> {
    let dir = orca_user_data_dir()?;
    let ep = read_runtime_endpoint_from(&dir)?;
    if ep.kind != "named-pipe" {
        return Err(format!("Windows 端不支持的 Orca 通道类型: {}", ep.kind));
    }
    let pipe = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&ep.endpoint)
        .map_err(|e| format!("连接本机 Orca runtime 通道失败（请确认 Orca 正在运行）: {e}"))?;
    rpc_roundtrip_on_stream(pipe, &ep, method, params)
}

#[cfg(unix)]
fn call_orca_rpc_sync(method: &str, params: Value) -> Result<Value, String> {
    use std::os::unix::net::UnixStream;
    let dir = orca_user_data_dir()?;
    let ep = read_runtime_endpoint_from(&dir)?;
    if ep.kind != "unix" {
        return Err(format!("Unix 端不支持的 Orca 通道类型: {}", ep.kind));
    }
    let stream = UnixStream::connect(&ep.endpoint)
        .map_err(|e| format!("连接本机 Orca runtime socket 失败（请确认 Orca 正在运行）: {e}"))?;
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(25)));
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(10)));
    rpc_roundtrip_on_stream(stream, &ep, method, params)
}

pub async fn call_orca_rpc(method: &'static str, params: Value) -> Result<Value, String> {
    tokio::task::spawn_blocking(move || call_orca_rpc_sync(method, params))
        .await
        .map_err(|e| format!("Orca RPC 执行线程异常: {e}"))?
}

fn parse_accounts_snapshot(result: &Value) -> OrcaNativeAccountsSnapshot {
    let active_account_id = result
        .get("activeAccountId")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let selected_account_id = result
        .get("selectedAccountId")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let active_email = result
        .get("currentAccount")
        .and_then(|c| c.get("email"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let agy_installed = result
        .get("agyInstalled")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let mut accounts = Vec::new();
    if let Some(arr) = result.get("accounts").and_then(|v| v.as_array()) {
        for item in arr {
            let id = item
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if id.is_empty() {
                continue;
            }
            let email = item
                .get("email")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let subject = item
                .get("subject")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let auth_method = item
                .get("authMethod")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let active = active_account_id.as_deref() == Some(id.as_str());
            accounts.push(OrcaNativeAccount {
                id,
                email,
                subject,
                auth_method,
                active,
            });
        }
    }

    OrcaNativeAccountsSnapshot {
        available: true,
        error: None,
        active_account_id,
        selected_account_id,
        active_email,
        agy_installed,
        accounts,
    }
}

pub async fn list_orca_antigravity_accounts() -> OrcaNativeAccountsSnapshot {
    match call_orca_rpc("accounts.antigravityList", json!({ "runtime": "host" })).await {
        Ok(val) => parse_accounts_snapshot(&val),
        Err(err) => OrcaNativeAccountsSnapshot {
            available: false,
            error: Some(err),
            active_account_id: None,
            selected_account_id: None,
            active_email: None,
            agy_installed: false,
            accounts: Vec::new(),
        },
    }
}

pub async fn open_orca_plugin_panel(
    plugin_key: &str,
    panel_id: Option<&str>,
) -> Result<Value, String> {
    let mut params = json!({ "pluginKey": plugin_key });
    if let Some(pid) = panel_id.filter(|s| !s.trim().is_empty()) {
        params["panelId"] = json!(pid);
    }
    call_orca_rpc("plugins.open", params).await
}

fn has_fresh_token_and_identity(acc: &AccountRecord) -> bool {
    let has_access = acc
        .access_token
        .as_deref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    if !has_access {
        return false;
    }
    let Some(ref exp_str) = acc.expiry else {
        return false;
    };
    let Ok(exp) = DateTime::parse_from_rfc3339(exp_str) else {
        return false;
    };
    exp.with_timezone(&Utc) > Utc::now() + chrono::Duration::seconds(180)
}

async fn ensure_account_access_token(
    client: &reqwest::Client,
    acc: &mut AccountRecord,
) -> Result<(String, bool), String> {
    if has_fresh_token_and_identity(acc) {
        if let Some(ref at) = acc.access_token {
            return Ok((at.clone(), false));
        }
    }
    let refreshed = google_api::refresh_access_token(client, &acc.refresh_token).await?;
    let at = refreshed.access_token.clone();
    acc.access_token = Some(refreshed.access_token);
    acc.expiry = Some(refreshed.expiry);
    if let Some(it) = refreshed.id_token {
        acc.id_token = Some(it);
    }
    google_api::apply_aicode_scope_status(acc, refreshed.has_aicode_scope);
    Ok((at, true))
}

/// Sync healthy GravityHub accounts into Orca's official Antigravity accounts vault via Orca's
/// own `accounts.antigravityAddCurrent` RPC. Preserves and unconditionally restores the user's
/// original native `gemini:antigravity` credential and Orca selected account on exit.
pub async fn sync_accounts_to_orca(
    state: &Arc<SharedState>,
    requested_emails: Option<Vec<String>>,
) -> Result<OrcaSyncReport, String> {
    let _sync_guard = state.orca_sync_lock.lock().await;

    // 1. Read Orca's current Antigravity account list first (verifies Orca is running)
    let before_raw = call_orca_rpc("accounts.antigravityList", json!({ "runtime": "host" })).await?;
    let before = parse_accounts_snapshot(&before_raw);
    // Only re-select in Orca if Orca already had an active saved account matching the native login;
    // otherwise keep the exact byte-for-byte original OS credential untouched after restore.
    let orig_orca_active_id = before.active_account_id.clone();

    let mut existing_emails: HashSet<String> = before
        .accounts
        .iter()
        .filter_map(|a| a.email.as_ref().map(|e| e.trim().to_lowercase()))
        .collect();

    // 2. Select target accounts from GravityHub vault
    let filter_set: Option<HashSet<String>> = requested_emails.and_then(|list| {
        let s: HashSet<String> = list
            .into_iter()
            .map(|e| e.trim().to_lowercase())
            .filter(|e| !e.is_empty())
            .collect();
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    });

    let candidates: Vec<AccountRecord> = {
        let guard = state.vault.lock().await;
        guard
            .accounts
            .iter()
            .filter(|a| {
                let em = a.email.trim().to_lowercase();
                if let Some(ref fs) = filter_set {
                    fs.contains(&em) && !a.refresh_token.trim().is_empty()
                } else {
                    a.is_schedulable() && !a.refresh_token.trim().is_empty()
                }
            })
            .cloned()
            .collect()
    };

    let mut added: Vec<String> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    let mut failed: Vec<OrcaSyncItemFailure> = Vec::new();
    let mut to_import: Vec<AccountRecord> = Vec::new();

    for acc in candidates {
        let em = acc.email.trim().to_lowercase();
        if existing_emails.contains(&em) {
            skipped.push(acc.email);
        } else {
            to_import.push(acc);
        }
    }

    if to_import.is_empty() {
        return Ok(OrcaSyncReport {
            ok: true,
            added,
            skipped,
            failed,
            restored_primary: true,
            snapshot: before,
        });
    }

    // 3. Guard against corrupting a live desktop primary window via shared OS keyring.
    if crate::instances::discover_antigravity_windows().contains_key("primary")
    {
        return Err("检测到 Antigravity 桌面主窗正在运行，为防止污染主窗账号与触发跨号风控，请先关闭主窗后再执行 Orca 凭据同步".to_string());
    }

    // 4. Snapshot original native `gemini:antigravity` + `gemini:antigravity-unified` credentials & CLI token file
    let orig_legacy_cred = credential::read_primary_legacy_credential().ok().flatten();
    let orig_unified_cred = credential::read_primary_unified_credential().ok().flatten();
    let orig_cli_file = credential::read_primary_cli_token_file();

    let mut refreshed_records: Vec<AccountRecord> = Vec::new();
    let mut wrote_any_credential = false;

    for mut acc in to_import {
        let email = acc.email.clone();
        // Fail-Closed: always use per-account proxy client, never fall back to shared default IP.
        let http_client = match google_api::build_http_client_for_account(&acc) {
            Ok(c) => c,
            Err(e) => {
                failed.push(OrcaSyncItemFailure { email, error: e });
                continue;
            }
        };
        let token_res = ensure_account_access_token(&http_client, &mut acc).await;
        let access_token = match token_res {
            Ok((at, changed)) => {
                if changed {
                    refreshed_records.push(acc.clone());
                }
                at
            }
            Err(e) => {
                failed.push(OrcaSyncItemFailure { email, error: e });
                continue;
            }
        };

        let payload = credential::build_compact_antigravity_oauth_payload(&acc, &access_token);
        if let Err(e) = credential::write_primary_credential_store_only(&payload) {
            failed.push(OrcaSyncItemFailure { email, error: e });
            continue;
        }
        wrote_any_credential = true;

        match call_orca_rpc("accounts.antigravityAddCurrent", json!({ "runtime": "host" })).await {
            Ok(_) => {
                existing_emails.insert(email.trim().to_lowercase());
                added.push(email);
            }
            Err(e) => {
                failed.push(OrcaSyncItemFailure { email, error: e });
            }
        }
    }

    // 4. Unconditionally restore original native credentials (legacy + unified) & Orca active selection
    let mut restored_primary = true;
    if wrote_any_credential {
        if let Some(ref orig_payload) = orig_legacy_cred {
            if credential::write_primary_credential_store_only(orig_payload).is_err() {
                restored_primary = false;
            }
        }
        if let Some(ref orig_unified) = orig_unified_cred {
            if credential::write_primary_unified_credential(orig_unified).is_err() {
                restored_primary = false;
            }
        }
        credential::restore_primary_cli_token_file(orig_cli_file.as_deref());

        if let Some(ref orig_id) = orig_orca_active_id {
            let _ = call_orca_rpc(
                "accounts.antigravitySelect",
                json!({
                    "target": { "runtime": "host" },
                    "accountId": orig_id
                }),
            )
            .await;
        }
    }

    // 5. Persist any refreshed tokens back to vault
    if !refreshed_records.is_empty() {
        let mut guard = state.vault.lock().await;
        for rec in refreshed_records {
            vault::upsert_account(&mut guard, rec);
        }
        let _ = vault::save_vault(&guard);
    }

    // 6. Fetch fresh Orca account snapshot as proof of work
    let snapshot = list_orca_antigravity_accounts().await;

    Ok(OrcaSyncReport {
        ok: failed.is_empty() && restored_primary,
        added,
        skipped,
        failed,
        restored_primary,
        snapshot,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::AccountRecord;

    #[test]
    fn test_parse_runtime_metadata_modern_transports() {
        let raw = r#"{
            "runtimeId": "rt-123",
            "authToken": "tok-abc",
            "transports": [
                { "kind": "tcp", "endpoint": "127.0.0.1:9999" },
                { "kind": "named-pipe", "endpoint": "\\\\.\\pipe\\orca-1-rt" }
            ]
        }"#;
        let ep = parse_runtime_metadata(raw).expect("should parse modern metadata");
        assert_eq!(ep.runtime_id.as_deref(), Some("rt-123"));
        assert_eq!(ep.auth_token, "tok-abc");
        assert_eq!(ep.kind, "named-pipe");
        assert_eq!(ep.endpoint, r"\\.\pipe\orca-1-rt");
    }

    #[test]
    fn test_parse_runtime_metadata_legacy_transport() {
        let raw = r#"{
            "authToken": "tok-legacy",
            "transport": { "kind": "unix", "endpoint": "/tmp/orca.sock" }
        }"#;
        let ep = parse_runtime_metadata(raw).expect("should parse legacy metadata");
        assert_eq!(ep.kind, "unix");
        assert_eq!(ep.endpoint, "/tmp/orca.sock");
    }

    #[test]
    fn test_compact_payload_is_single_line_and_compact() {
        let acc = AccountRecord {
            email: "user@example.com".to_string(),
            label: None,
            refresh_token: "1//sample-refresh-token".to_string(),
            access_token: Some("ya29.sample".to_string()),
            id_token: Some("eyJhbGciOiJSUzI1NiJ9.payload.sig".to_string()),
            expiry: Some("2026-12-03T18:00:00Z".to_string()),
            has_aicode_scope: None,
            source: "manual".to_string(),
            disabled: false,
            tos_status: "ok".to_string(),
            tos_reason: None,
            appeal_url: None,
            tos_checked_at: None,
            quota: None,
            totp_secret: None,
            backup_codes: None,
            project_id: None,
            proxy_url: None,
            added_at: 0,
        };
        let pretty = credential::build_antigravity_oauth_payload(&acc, "ya29.sample");
        let compact = credential::build_compact_antigravity_oauth_payload(&acc, "ya29.sample");
        assert!(!compact.contains('\n'));
        assert!(compact.len() < pretty.len());
        assert!(compact.len() <= 2560);
    }

    #[test]
    fn test_parse_accounts_snapshot() {
        let sample = json!({
            "accounts": [
                { "id": "id-1", "email": "a@example.com", "subject": "101", "authMethod": "consumer" },
                { "id": "id-2", "email": "b@example.com", "subject": "202", "authMethod": "consumer" }
            ],
            "activeAccountId": "id-1",
            "selectedAccountId": "id-1",
            "currentAccount": { "email": "a@example.com" },
            "agyInstalled": true
        });
        let snap = parse_accounts_snapshot(&sample);
        assert!(snap.available);
        assert!(snap.agy_installed);
        assert_eq!(snap.active_email.as_deref(), Some("a@example.com"));
        assert_eq!(snap.accounts.len(), 2);
        assert!(snap.accounts[0].active);
        assert!(!snap.accounts[1].active);
    }
}
