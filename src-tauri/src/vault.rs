use crate::models::{AccountRecord, AppSettings, MigrationResult};
use crate::paths;
use aes_gcm::{
    aead::{Aead, KeyInit},
    Aes256Gcm, Nonce,
};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use chrono::Utc;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct VaultData {
    pub version: u32,
    pub accounts: Vec<AccountRecord>,
    /// Tombstones of permanently removed accounts (`email_lower -> deleted_at_unix_ts`)
    /// propagated across multi-device sync so deleted accounts never resurrect.
    #[serde(default)]
    pub deleted_emails: HashMap<String, i64>,
}

fn load_or_create_key() -> Result<[u8; 32], String> {
    let key_path = paths::vault_key_file();
    if key_path.exists() {
        let raw = fs::read_to_string(&key_path).map_err(|e| format!("读取密钥失败: {e}"))?;
        let bytes = B64
            .decode(raw.trim())
            .map_err(|e| format!("解码密钥失败: {e}"))?;
        if bytes.len() == 32 {
            let mut arr = [0u8; 32];
            arr.copy_from_slice(&bytes);
            return Ok(arr);
        }
    }
    let mut key = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut key);
    fs::write(&key_path, B64.encode(key)).map_err(|e| format!("写入密钥失败: {e}"))?;
    Ok(key)
}

/// 从任意错误文本/JSON 中提取首个 HTTPS 链接（支持优先匹配如 `https://forms.gle/`）
pub fn extract_first_url(text: &str, preferred_prefix: Option<&str>) -> Option<String> {
    let find_from = |needle: &str| -> Option<String> {
        let start = text.find(needle)?;
        let rest = &text[start..];
        let end = rest
            .find(|c: char| {
                c.is_whitespace()
                    || matches!(c, '"' | '\'' | '\\' | '<' | '>' | ')' | ']' | '}' | ',')
            })
            .unwrap_or(rest.len());
        let url = rest[..end].trim_end_matches(['.', ';', ':']).to_string();
        if url.len() > needle.len() {
            Some(url)
        } else {
            None
        }
    };
    if let Some(pref) = preferred_prefix {
        if let Some(u) = find_from(pref) {
            return Some(u);
        }
    }
    find_from("https://")
}


fn disable_account_gateway_on_restrict(_acc: &mut AccountRecord) {}

/// 自愈迁移历史写入的非标状态账号：
/// 1. `tos_status == "suspended"` 自动规范为 `"tos_violation"`，回填 `appeal_url` 并重置受限账号状态；
/// 2. 历史上因 OAuth `invalid_grant` 被混标为 `"validation_required"`（且 `tos_reason` 为凭证过期、无验证链接）的账号，自动规范为 `"auth_expired"`。
pub fn heal_legacy_suspended_accounts(data: &mut VaultData) -> bool {
    let now = Utc::now().timestamp();
    let mut changed = false;
    for acc in &mut data.accounts {
        if acc.tos_status.eq_ignore_ascii_case("suspended") {
            acc.tos_status = "tos_violation".to_string();
            if acc
                .appeal_url
                .as_deref()
                .map(|s| s.trim().is_empty())
                .unwrap_or(true)
            {
                if let Some(reason) = acc.tos_reason.as_deref() {
                    if let Some(url) = extract_first_url(reason, Some("https://forms.gle/")) {
                        acc.appeal_url = Some(url);
                    }
                }
            }
            if acc.tos_checked_at.is_none() {
                acc.tos_checked_at = Some(now);
            }
            disable_account_gateway_on_restrict(acc);
            changed = true;
        } else if acc.tos_status == "validation_required"
            && acc
                .appeal_url
                .as_deref()
                .map(|s| s.trim().is_empty())
                .unwrap_or(true)
        {
            let reason_low = acc.tos_reason.as_deref().unwrap_or("").to_lowercase();
            if reason_low.contains("invalid_grant")
                || reason_low.contains("登录凭证已过期")
                || reason_low.contains("重新授权")
            {
                acc.tos_status = "auth_expired".to_string();
                disable_account_gateway_on_restrict(acc);
                changed = true;
            }
        }
    }
    changed
}

pub fn load_vault() -> Result<VaultData, String> {
    let path = paths::vault_file();
    if !path.exists() {
        return Ok(VaultData {
            version: 1,
            accounts: Vec::new(),
            deleted_emails: HashMap::new(),
        });
    }
    let key = load_or_create_key()?;
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| format!("初始化加密器失败: {e}"))?;
    let raw = fs::read(&path).map_err(|e| format!("读取账号库失败: {e}"))?;
    if raw.len() < 13 {
        return Err("加密账号库数据长度异常".to_string());
    }
    let nonce = Nonce::from_slice(&raw[..12]);
    let plaintext = cipher
        .decrypt(nonce, &raw[12..])
        .map_err(|e| format!("解密账号库失败: {e}"))?;
    let mut data: VaultData =
        serde_json::from_slice(&plaintext).map_err(|e| format!("解析账号库失败: {e}"))?;
    if heal_legacy_suspended_accounts(&mut data) {
        let _ = save_vault(&data);
    }
    Ok(data)
}

pub fn save_vault(data: &VaultData) -> Result<(), String> {
    let key = load_or_create_key()?;
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| format!("初始化加密器失败: {e}"))?;
    let plaintext = serde_json::to_vec(data).map_err(|e| format!("序列化账号库失败: {e}"))?;
    let mut nonce_bytes = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher
        .encrypt(nonce, plaintext.as_ref())
        .map_err(|e| format!("加密账号库失败: {e}"))?;
    let mut out = Vec::with_capacity(12 + ciphertext.len());
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ciphertext);
    let path = paths::vault_file();
    let tmp = path.with_extension("enc.tmp");
    fs::write(&tmp, &out).map_err(|e| format!("写入临时账号库失败: {e}"))?;
    fs::rename(&tmp, &path).map_err(|e| format!("落盘账号库失败: {e}"))?;
    Ok(())
}

pub fn load_settings() -> AppSettings {
    let path = paths::config_file();
    if let Ok(raw) = fs::read_to_string(&path) {
        if let Ok(cfg) = serde_json::from_str::<AppSettings>(&raw) {
            return cfg;
        }
    }
    AppSettings::default()
}

fn save_settings_to_path(
    path: &std::path::Path,
    cfg: &AppSettings,
    preserve_disk_oauth: bool,
) -> Result<(), String> {
    let mut to_write = cfg.clone();
    if preserve_disk_oauth {
        if let Ok(existing_raw) = fs::read_to_string(path) {
            if let Ok(disk_cfg) = serde_json::from_str::<AppSettings>(&existing_raw) {
                let mem_id_empty = to_write
                    .oauth_client_id
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or("")
                    .is_empty();
                let mem_sec_empty = to_write
                    .oauth_client_secret
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or("")
                    .is_empty();
                if mem_id_empty
                    && disk_cfg
                        .oauth_client_id
                        .as_deref()
                        .map(str::trim)
                        .is_some_and(|s| !s.is_empty())
                {
                    to_write.oauth_client_id = disk_cfg.oauth_client_id;
                }
                if mem_sec_empty
                    && disk_cfg
                        .oauth_client_secret
                        .as_deref()
                        .map(str::trim)
                        .is_some_and(|s| !s.is_empty())
                {
                    to_write.oauth_client_secret = disk_cfg.oauth_client_secret;
                }
            }
        }
    }
    let raw = serde_json::to_string_pretty(&to_write).map_err(|e| format!("序列化配置失败: {e}"))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, &raw).map_err(|e| format!("写入临时配置失败: {e}"))?;
    fs::rename(&tmp, path).map_err(|e| format!("保存配置失败: {e}"))
}

/// Save settings from background tasks (daemon / peer_sync / updater):
/// preserves any externally edited `oauth_client_id` / `oauth_client_secret` on disk.
pub fn save_settings(cfg: &AppSettings) -> Result<(), String> {
    let path = paths::config_file();
    save_settings_to_path(&path, cfg, true)
}

/// Save settings explicitly edited from the Settings UI (allows intentionally clearing OAuth fields).
pub fn save_settings_explicit(cfg: &AppSettings) -> Result<(), String> {
    let path = paths::config_file();
    save_settings_to_path(&path, cfg, false)
}

pub fn remove_account_with_tombstone(vault: &mut VaultData, email: &str) -> bool {
    let em = email.trim().to_lowercase();
    if em.is_empty() {
        return false;
    }
    let before = vault.accounts.len();
    vault
        .accounts
        .retain(|a| a.email.trim().to_lowercase() != em);
    vault.deleted_emails.insert(em, Utc::now().timestamp());
    vault.accounts.len() < before
}

pub fn clear_deleted_tombstone(vault: &mut VaultData, email: &str) {
    let em = email.trim().to_lowercase();
    vault.deleted_emails.remove(&em);
}

pub fn is_tombstoned(vault: &VaultData, email: &str, added_at: i64) -> bool {
    let em = email.trim().to_lowercase();
    vault
        .deleted_emails
        .get(&em)
        .map(|&del_ts| del_ts >= added_at)
        .unwrap_or(false)
}

/// Merge remote deletion tombstones (keeping the newer timestamp) and purge local accounts
/// covered by any tombstone (`deleted_at >= acc.added_at`). Returns the count of purged accounts.
pub fn merge_deleted_tombstones(
    vault: &mut VaultData,
    remote_deleted: &HashMap<String, i64>,
) -> usize {
    for (k, &ts) in remote_deleted {
        let em = k.trim().to_lowercase();
        if em.is_empty() || ts <= 0 {
            continue;
        }
        let entry = vault.deleted_emails.entry(em).or_insert(0);
        if ts > *entry {
            *entry = ts;
        }
    }
    let before = vault.accounts.len();
    let tombstones = &vault.deleted_emails;
    vault.accounts.retain(|a| {
        let em = a.email.trim().to_lowercase();
        !tombstones
            .get(&em)
            .map(|&del_ts| del_ts >= a.added_at)
            .unwrap_or(false)
    });
    before.saturating_sub(vault.accounts.len())
}

pub fn upsert_account(vault: &mut VaultData, rec: AccountRecord) {
    let email_lower = rec.email.trim().to_lowercase();
    if let Some(existing) = vault
        .accounts
        .iter_mut()
        .find(|a| a.email.trim().to_lowercase() == email_lower)
    {
        let token_changed =
            !rec.refresh_token.is_empty() && existing.refresh_token != rec.refresh_token;
        if !rec.refresh_token.is_empty() {
            existing.refresh_token = rec.refresh_token;
        }
        if rec.access_token.is_some() {
            existing.access_token = rec.access_token;
        }
        if rec.id_token.is_some() {
            existing.id_token = rec.id_token;
        }
        if rec.expiry.is_some() {
            existing.expiry = rec.expiry;
        }
        if token_changed {
            existing.has_aicode_scope = rec.has_aicode_scope;
        } else if rec.has_aicode_scope.is_some() {
            existing.has_aicode_scope = rec.has_aicode_scope;
        }
        let incoming_scope_outdated =
            rec.has_aicode_scope == Some(false) || rec.tos_status == "scope_outdated";
        if rec.project_id.is_some() {
            existing.project_id = rec.project_id;
        }
        if rec.label.is_some() {
            existing.label = rec.label;
        }
        if let Some(incoming_q) = rec.quota {
            let should_take = token_changed
                || existing
                    .quota
                    .as_ref()
                    .map(|cur| incoming_q.updated_at >= cur.updated_at)
                    .unwrap_or(true);
            if should_take {
                existing.quota = Some(incoming_q);
            }
            // Re-verified credentials revive previously expired/validation_required/scope_outdated entries
            if existing.tos_status == "validation_required"
                || existing.tos_status == "auth_expired"
                || (existing.tos_status == "scope_outdated" && !incoming_scope_outdated)
                || (token_changed && !incoming_scope_outdated)
            {
                existing.tos_status = "unknown".to_string();
                existing.tos_reason = None;
                existing.appeal_url = None;
                existing.tos_checked_at = None;
                existing.disabled = false;
            } else if incoming_scope_outdated && token_changed {
                existing.tos_status = "scope_outdated".to_string();
                existing.tos_reason = rec.tos_reason.clone();
                existing.appeal_url = None;
                existing.tos_checked_at = rec.tos_checked_at;
                existing.disabled = false;
            }
        } else if token_changed
            && (existing.tos_status == "validation_required"
                || existing.tos_status == "auth_expired"
                || existing.tos_status == "scope_outdated")
        {
            if incoming_scope_outdated {
                existing.tos_status = "scope_outdated".to_string();
                existing.tos_reason = rec.tos_reason.clone();
                existing.appeal_url = None;
                existing.tos_checked_at = rec.tos_checked_at;
                existing.disabled = false;
            } else {
                existing.tos_status = "unknown".to_string();
                existing.tos_reason = None;
                existing.appeal_url = None;
                existing.tos_checked_at = None;
                existing.disabled = false;
            }
        } else if incoming_scope_outdated
            && !matches!(
                existing.tos_status.as_str(),
                "tos_violation" | "suspended" | "validation_required" | "auth_expired"
            )
        {
            existing.tos_status = "scope_outdated".to_string();
            existing.tos_reason = rec.tos_reason.clone();
            existing.appeal_url = None;
            existing.tos_checked_at = rec.tos_checked_at;
            existing.disabled = false;
        }
        if rec.totp_secret.is_some() {
            existing.totp_secret = rec.totp_secret;
        }
        if rec.backup_codes.is_some() {
            existing.backup_codes = rec.backup_codes;
        }
        if rec.proxy_url.is_some() {
            existing.proxy_url = rec.proxy_url;
        }
        if existing.source.is_empty() {
            existing.source = rec.source;
        }
    } else {
        vault.accounts.push(rec);
    }
}

fn extract_from_json_value(v: &serde_json::Value, source: &str) -> Vec<AccountRecord> {
    let mut out = Vec::new();
    let now = Utc::now().timestamp();

    let mut try_obj = |obj: &serde_json::Map<String, serde_json::Value>| {
        let email = obj
            .get("email")
            .or_else(|| obj.get("id_token_email"))
            .or_else(|| obj.get("account_email"))
            .and_then(|x| x.as_str())
            .map(|s| s.trim().to_lowercase());
        let token_obj = obj.get("token").and_then(|x| x.as_object());
        let refresh = obj
            .get("refresh_token")
            .or_else(|| obj.get("refreshToken"))
            .or_else(|| token_obj.and_then(|t| t.get("refresh_token")))
            .and_then(|x| x.as_str())
            .map(|s| s.trim().to_string());
        let access = obj
            .get("access_token")
            .or_else(|| obj.get("accessToken"))
            .or_else(|| token_obj.and_then(|t| t.get("access_token")))
            .and_then(|x| x.as_str())
            .map(|s| s.to_string());
        let expiry = obj
            .get("expiry")
            .or_else(|| token_obj.and_then(|t| t.get("expiry")))
            .and_then(|x| x.as_str())
            .map(|s| s.to_string());
        let project_id = obj
            .get("project_id")
            .or_else(|| obj.get("projectId"))
            .and_then(|x| x.as_str())
            .map(|s| s.to_string());
        let disabled = obj
            .get("disabled")
            .and_then(|x| x.as_bool())
            .unwrap_or(false);

        if let (Some(em), Some(rt)) = (email, refresh) {
            if !em.is_empty() && !rt.is_empty() && em.contains('@') {
                out.push(AccountRecord {
                    email: em,
                    refresh_token: rt,
                    access_token: access,
                    id_token: None,
                    expiry,
                    has_aicode_scope: None,
                    project_id,
                    label: None,
                    source: source.to_string(),
                    disabled,
                    tos_status: "unknown".to_string(),
                    tos_reason: None,
                    appeal_url: None,
                    tos_checked_at: None,
                    quota: None,
                    totp_secret: None,
                    backup_codes: None,
                    proxy_url: None,
                    added_at: now,
                });
            }
        }
    };

    if let Some(arr) = v.as_array() {
        for item in arr {
            if let Some(obj) = item.as_object() {
                try_obj(obj);
            }
        }
    } else if let Some(obj) = v.as_object() {
        try_obj(obj);
        if let Some(arr) = obj.get("accounts").and_then(|x| x.as_array()) {
            for item in arr {
                if let Some(sub) = item.as_object() {
                    try_obj(sub);
                }
            }
        }
        if let Some(map) = obj.get("accounts").and_then(|x| x.as_object()) {
            for (k, item) in map {
                if let Some(mut sub) = item.as_object().cloned() {
                    if !sub.contains_key("email") && k.contains('@') {
                        sub.insert("email".to_string(), serde_json::Value::String(k.clone()));
                    }
                    try_obj(&sub);
                }
            }
        }
    }
    out
}

fn scan_json_dir(dir: &Path, source: &str) -> Vec<AccountRecord> {
    let mut out = Vec::new();
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("json") {
                if let Ok(raw) = fs::read_to_string(&p) {
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                        out.extend(extract_from_json_value(&val, source));
                    }
                }
            }
        }
    }
    out
}

/// Decrypt Cockpit Tools `~/.antigravity_cockpit/accounts/*.json` using `secure-account-storage.key`.
fn import_cockpit_encrypted_accounts(cdir: &Path) -> Vec<AccountRecord> {
    let mut out = Vec::new();
    let key_path = cdir.join("secure-account-storage.key");
    let acc_dir = cdir.join("accounts");
    if !key_path.exists() || !acc_dir.exists() {
        return out;
    }
    let Ok(raw_key) = fs::read_to_string(&key_path) else {
        return out;
    };
    let Ok(key_bytes) = B64.decode(raw_key.trim()) else {
        return out;
    };
    let Ok(cipher) = Aes256Gcm::new_from_slice(&key_bytes) else {
        return out;
    };

    let now = Utc::now().timestamp();
    if let Ok(entries) = fs::read_dir(&acc_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if !p.is_file() || p.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Ok(raw) = fs::read_to_string(&p) else {
                continue;
            };
            let Ok(enc) = serde_json::from_str::<serde_json::Value>(&raw) else {
                continue;
            };
            let (Some(n_b64), Some(ct_b64)) = (
                enc.get("nonce").and_then(|v| v.as_str()),
                enc.get("ciphertext").and_then(|v| v.as_str()),
            ) else {
                // Fallback: maybe unencrypted JSON
                out.extend(extract_from_json_value(&enc, "cockpit"));
                continue;
            };
            let (Ok(nonce_bytes), Ok(ct_bytes)) = (B64.decode(n_b64), B64.decode(ct_b64)) else {
                continue;
            };
            if nonce_bytes.len() != 12 {
                continue;
            }
            let nonce = Nonce::from_slice(&nonce_bytes);
            let Ok(pt) = cipher.decrypt(nonce, ct_bytes.as_ref()) else {
                continue;
            };
            let Ok(val) = serde_json::from_slice::<serde_json::Value>(&pt) else {
                continue;
            };
            let email = val
                .get("email")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_lowercase());
            let tok = val.get("token").and_then(|v| v.as_object());
            let refresh = tok
                .and_then(|t| t.get("refresh_token"))
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string());
            let access = tok
                .and_then(|t| t.get("access_token"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let expiry = tok
                .and_then(|t| t.get("expiry_timestamp"))
                .and_then(|v| v.as_i64())
                .and_then(|ts| chrono::DateTime::<Utc>::from_timestamp(ts, 0))
                .map(|dt| dt.to_rfc3339());
            let disabled = val
                .get("disabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

            if let (Some(em), Some(rt)) = (email, refresh) {
                if em.contains('@') && !rt.is_empty() {
                    out.push(AccountRecord {
                        email: em,
                        refresh_token: rt,
                        access_token: access,
                        id_token: None,
                        expiry,
                        has_aicode_scope: None,
                        project_id: val
                            .get("project_id")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string()),
                        label: None,
                        source: "cockpit".to_string(),
                        disabled,
                        tos_status: "unknown".to_string(),
                        tos_reason: None,
                        appeal_url: None,
                        tos_checked_at: None,
                        quota: None,
                        totp_secret: None,
                        backup_codes: None,
                        proxy_url: None,
                        added_at: now,
                    });
                }
            }
        }
    }
    out
}


fn scan_optional_external_sources(
    _home: &Path,
    _found: &mut HashMap<String, AccountRecord>,
    _sources: &mut Vec<String>,
    _details: &mut Vec<String>,
) {
}

/// Pure helper: scan local Cockpit / Antigravity sources without mutating `VaultData`.
pub fn scan_legacy_sources() -> (HashMap<String, AccountRecord>, Vec<String>, Vec<String>) {
    let home = paths::real_home_dir();
    let mut found: HashMap<String, AccountRecord> = HashMap::new();
    let mut sources: Vec<String> = Vec::new();
    let mut details: Vec<String> = Vec::new();

    scan_optional_external_sources(&home, &mut found, &mut sources, &mut details);

    // 2. Cockpit Tools (~/.antigravity_cockpit/ encrypted AES-GCM accounts & ~/.antigravity_tools/)
    for (dir_name, label) in [
        (".antigravity_cockpit", "Cockpit Tools"),
        (".antigravity_tools", "Antigravity Tools"),
    ] {
        let cdir = home.join(dir_name);
        if cdir.exists() {
            let mut cnt = 0usize;
            for r in import_cockpit_encrypted_accounts(&cdir) {
                found.entry(r.email.clone()).or_insert(r);
                cnt += 1;
            }
            for f in [cdir.join("accounts.json"), cdir.join("data.json")] {
                if f.exists() {
                    if let Ok(raw) = fs::read_to_string(&f) {
                        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                            for r in extract_from_json_value(&val, "cockpit") {
                                found.entry(r.email.clone()).or_insert(r);
                                cnt += 1;
                            }
                        }
                    }
                }
            }
            for sub in ["accounts", "tokens"] {
                let sdir = cdir.join(sub);
                if sdir.exists() {
                    for r in scan_json_dir(&sdir, "cockpit") {
                        found.entry(r.email.clone()).or_insert(r);
                        cnt += 1;
                    }
                }
            }
            if cnt > 0 {
                sources.push(label.to_string());
                details.push(format!("从 {label} 发现 {cnt} 条账号记录"));
            }
        }
    }

    // 3. Official Antigravity primary token file & Windows Credential Manager
    let primary_tok = paths::primary_oauth_token_file();
    if primary_tok.exists() {
        if let Ok(raw) = fs::read_to_string(&primary_tok) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                for r in extract_from_json_value(&val, "local") {
                    found.entry(r.email.clone()).or_insert(r);
                    sources.push("本地官方登录态".to_string());
                }
            }
        }
    }
    if let Ok(Some(cred_json)) = crate::credential::read_primary_credential() {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&cred_json) {
            for r in extract_from_json_value(&val, "local") {
                found.entry(r.email.clone()).or_insert(r);
                if !sources.iter().any(|s| s == "Windows 凭据管理器") {
                    sources.push("Windows 凭据管理器".to_string());
                }
            }
        }
    }

    (found, sources, details)
}

/// Partition discovered legacy accounts against current vault:
/// - New accounts (not in vault and not tombstoned) are imported immediately;
/// - Existing accounts are counted as `skipped`;
/// - Previously deleted (`deleted_emails`) accounts are returned separately so manual migration
///   can live-probe them and auto-revive only those verified as healthy (`ok`).
pub fn apply_legacy_candidates_and_collect_tombstoned(
    vault: &mut VaultData,
    found: HashMap<String, AccountRecord>,
) -> (usize, usize, Vec<AccountRecord>) {
    let existing_emails: std::collections::HashSet<String> = vault
        .accounts
        .iter()
        .map(|a| a.email.trim().to_lowercase())
        .collect();
    let mut imported = 0usize;
    let mut skipped = 0usize;
    let mut tombstoned_candidates = Vec::new();

    for (email, rec) in found {
        let em = email.trim().to_lowercase();
        if existing_emails.contains(&em) {
            skipped += 1;
        } else if vault.deleted_emails.contains_key(&em) {
            tombstoned_candidates.push(rec);
        } else {
            upsert_account(vault, rec);
            imported += 1;
        }
    }
    (imported, skipped, tombstoned_candidates)
}

/// Apply live-probe outcomes for previously deleted candidates:
/// only candidates whose live probe succeeded (`"ok"`) clear their tombstone and re-enter the vault.
pub fn apply_probed_tombstone_revivals(
    vault: &mut VaultData,
    probed: Vec<(AccountRecord, bool)>,
) -> (usize, usize, Vec<String>) {
    let mut revived = 0usize;
    let mut skipped_deleted_invalid = 0usize;
    let mut revived_emails = Vec::new();

    for (mut rec, is_healthy) in probed {
        if is_healthy {
            let em = rec.email.trim().to_lowercase();
            rec.disabled = false;
            rec.tos_status = "ok".to_string();
            rec.tos_reason = None;
            rec.appeal_url = None;
            clear_deleted_tombstone(vault, &em);
            upsert_account(vault, rec);
            revived += 1;
            revived_emails.push(em);
        } else {
            skipped_deleted_invalid += 1;
        }
    }
    revived_emails.sort();
    (revived, skipped_deleted_invalid, revived_emails)
}

/// Manual one-click migration with live auto-revival for previously deleted accounts:
/// - New accounts are imported immediately;
/// - Accounts in `deleted_emails` are live-probed with a minimal 1-token request:
///   if Google confirms `"ok"`, their tombstone is cleared, live quota is fetched, and they auto-revive;
///   if still banned / validation_required / auth_expired, they stay out of the vault.
pub async fn migrate_from_legacy_sources_with_revive(
    state: &std::sync::Arc<crate::daemon::SharedState>,
) -> Result<MigrationResult, String> {
    use futures_util::stream::{self, StreamExt};

    let (found, sources, mut details) = tokio::task::spawn_blocking(scan_legacy_sources)
        .await
        .map_err(|e| format!("扫描本地账号源失败: {e}"))?;

    let (mut imported, skipped, tombstoned_candidates) = {
        let mut guard = state.vault.lock().await;
        let res = apply_legacy_candidates_and_collect_tombstoned(&mut guard, found);
        if res.0 > 0 {
            save_vault(&guard)?;
        }
        res
    };

    let mut revived = 0usize;
    let mut skipped_deleted_invalid = 0usize;
    let mut revived_emails: Vec<String> = Vec::new();

    if !tombstoned_candidates.is_empty() {
        let probed: Vec<(AccountRecord, bool)> = stream::iter(tombstoned_candidates)
            .map(|mut rec| async move {
                let Ok(cli) = crate::google_api::build_http_client_for_account(&rec) else {
                    return (rec, false);
                };
                match crate::google_api::fetch_account_quota(&cli, &mut rec).await {
                    Ok(_) if rec.is_schedulable() => {
                        rec.disabled = false;
                        (rec, true)
                    }
                    _ => (rec, false),
                }
            })
            .buffer_unordered(4)
            .collect()
            .await;

        let mut guard = state.vault.lock().await;
        let (rev_cnt, inv_cnt, rev_list) = apply_probed_tombstone_revivals(&mut guard, probed);
        revived = rev_cnt;
        skipped_deleted_invalid = inv_cnt;
        revived_emails = rev_list;
        imported += revived;
        if revived > 0 {
            save_vault(&guard)?;
        }
    }

    if revived > 0 {
        details.push(format!(
            "已对曾移除账号执行只读配额体检，自动复原 {} 个可用账号：{}",
            revived,
            revived_emails.join(", ")
        ));
    }
    if skipped_deleted_invalid > 0 {
        details.push(format!(
            "已跳过 {} 个曾移除且当前仍不可用的账号",
            skipped_deleted_invalid
        ));
    }

    Ok(MigrationResult {
        imported,
        skipped,
        revived,
        skipped_deleted_invalid,
        revived_emails,
        sources,
        details,
    })
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_heal_legacy_suspended_accounts_and_appeal_url_extraction() {
        let mut vault = VaultData::default();
        vault.accounts.push(AccountRecord {
            email: "suspended_user@example.com".to_string(),
            refresh_token: "rt_legacy".to_string(),
            access_token: None,
            id_token: None,
            expiry: None,
            has_aicode_scope: None,
            project_id: None,
            label: None,
            source: "oauth".to_string(),
            disabled: false,
            tos_status: "suspended".to_string(),
            tos_reason: Some(
                r#"网关上游 403 触发熔断: {"error":{"code":403,"details":[{"reason":"TOS_VIOLATION","metadata":{"appeal_url":"https://forms.gle/hGzM9MEUv2azZsrb9"}}]}} "#.to_string(),
            ),
            appeal_url: None,
            tos_checked_at: None,
            quota: None,
            totp_secret: None,
            backup_codes: None,
            proxy_url: None,
            added_at: 0,
        });

        let changed = heal_legacy_suspended_accounts(&mut vault);
        assert!(changed);
        let acc = &vault.accounts[0];
        assert_eq!(acc.tos_status, "tos_violation");
        assert_eq!(
            acc.appeal_url.as_deref(),
            Some("https://forms.gle/hGzM9MEUv2azZsrb9")
        );
        assert!(acc.tos_checked_at.is_some());

        // 幂等性验证：第二次调用不再触发变更
        assert!(!heal_legacy_suspended_accounts(&mut vault));
    }

    #[test]
    fn test_deleted_tombstone_prevents_resurrection_and_clears_on_readd() {
        let mut dev_a = VaultData::default();
        let mut dev_b = VaultData::default();
        let old_ts = 1_700_000_000i64;
        let mk = |em: &str, added: i64| AccountRecord {
            email: em.to_string(),
            refresh_token: "1//tok".to_string(),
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
            quota: None,
            totp_secret: None,
            backup_codes: None,
            proxy_url: None,
            added_at: added,
        };

        dev_a.accounts.push(mk("old@example.com", old_ts));
        dev_b.accounts.push(mk("old@example.com", old_ts));
        dev_b.accounts.push(mk("keep@example.com", old_ts));

        // Device A permanently removes old@example.com
        assert!(remove_account_with_tombstone(&mut dev_a, "OLD@example.com"));
        assert!(dev_a.accounts.is_empty());
        assert!(dev_a.deleted_emails.contains_key("old@example.com"));

        // Device B syncs tombstones from A -> old@example.com is purged & never resurrected
        let purged = merge_deleted_tombstones(&mut dev_b, &dev_a.deleted_emails);
        assert_eq!(purged, 1);
        assert_eq!(dev_b.accounts.len(), 1);
        assert_eq!(dev_b.accounts[0].email, "keep@example.com");
        assert!(is_tombstoned(&dev_b, "old@example.com", old_ts));

        // Manually re-adding later clears the tombstone
        clear_deleted_tombstone(&mut dev_b, "old@example.com");
        assert!(!is_tombstoned(&dev_b, "old@example.com", old_ts));
    }

    #[test]
    fn test_heal_legacy_auth_expired_without_touching_real_validation() {
        let mut vault = VaultData::default();
        let mk = |email: &str, reason: &str, url: Option<&str>| AccountRecord {
            email: email.to_string(),
            refresh_token: "rt".to_string(),
            access_token: None,
            id_token: None,
            expiry: None,
            has_aicode_scope: None,
            project_id: None,
            label: None,
            source: "cockpit".to_string(),
            disabled: false,
            tos_status: "validation_required".to_string(),
            tos_reason: Some(reason.to_string()),
            appeal_url: url.map(|s| s.to_string()),
            tos_checked_at: Some(1_700_000_000),
            quota: None,
            totp_secret: None,
            backup_codes: None,
            proxy_url: None,
            added_at: 0,
        };
        vault.accounts.push(mk("expired@example.com", "登录凭证已过期，需重新授权登录", None));
        vault.accounts.push(mk(
            "real_verify@example.com",
            "需要完成 Google 账号身份验证",
            Some("https://accounts.google.com/signin/continue?plt=abc"),
        ));

        let changed = heal_legacy_suspended_accounts(&mut vault);
        assert!(changed);
        assert_eq!(vault.accounts[0].tos_status, "auth_expired");
        assert_eq!(vault.accounts[1].tos_status, "validation_required");
        assert_eq!(
            vault.accounts[1].appeal_url.as_deref(),
            Some("https://accounts.google.com/signin/continue?plt=abc")
        );
        // 幂等性验证
        assert!(!heal_legacy_suspended_accounts(&mut vault));
    }

    #[test]
    fn test_legacy_migration_auto_revives_healthy_tombstones_only() {
        let mut vault = VaultData::default();
        let mk = |email: &str| AccountRecord {
            email: email.to_string(),
            refresh_token: "1//rt".to_string(),
            access_token: None,
            id_token: None,
            expiry: None,
            has_aicode_scope: None,
            project_id: None,
            label: None,
            source: "cockpit".to_string(),
            disabled: false,
            tos_status: "unknown".to_string(),
            tos_reason: None,
            appeal_url: None,
            tos_checked_at: None,
            quota: None,
            totp_secret: None,
            backup_codes: None,
            proxy_url: None,
            added_at: 1_700_000_000,
        };

        // Existing account + two previously deleted tombstones
        vault.accounts.push(mk("existing@example.com"));
        vault.deleted_emails.insert("revived@example.com".to_string(), 1_700_000_100);
        vault.deleted_emails.insert("stillbad@example.com".to_string(), 1_700_000_200);

        let mut found = HashMap::new();
        found.insert("existing@example.com".to_string(), mk("existing@example.com"));
        found.insert("brandnew@example.com".to_string(), mk("brandnew@example.com"));
        found.insert("revived@example.com".to_string(), mk("revived@example.com"));
        found.insert("stillbad@example.com".to_string(), mk("stillbad@example.com"));

        let (imported, skipped, tombstoned) =
            apply_legacy_candidates_and_collect_tombstoned(&mut vault, found);
        assert_eq!(imported, 1);
        assert_eq!(skipped, 1);
        assert_eq!(tombstoned.len(), 2);

        // Simulate live probe results: revived is healthy ("ok"), stillbad remains unhealthy
        let probed: Vec<(AccountRecord, bool)> = tombstoned
            .into_iter()
            .map(|r| {
                let ok = r.email == "revived@example.com";
                (r, ok)
            })
            .collect();

        let (revived, skipped_invalid, revived_emails) =
            apply_probed_tombstone_revivals(&mut vault, probed);
        assert_eq!(revived, 1);
        assert_eq!(skipped_invalid, 1);
        assert_eq!(revived_emails, vec!["revived@example.com".to_string()]);
        assert!(!vault.deleted_emails.contains_key("revived@example.com"));
        assert!(vault.deleted_emails.contains_key("stillbad@example.com"));
        assert!(vault.accounts.iter().any(|a| a.email == "revived@example.com" && a.tos_status == "ok"));
        assert!(!vault.accounts.iter().any(|a| a.email == "stillbad@example.com"));
    }

    #[test]
    fn test_save_settings_preserves_disk_oauth_on_background_save() {
        let dir = std::env::temp_dir().join(format!(
            "gh_vault_cfg_test_{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");

        // 模拟用户外部手写 OAuth 凭据到磁盘
        let mut disk_cfg = AppSettings::default();
        disk_cfg.oauth_client_id = Some("test-oauth-client-id-on-disk".to_string());
        disk_cfg.oauth_client_secret = Some("test-oauth-client-secret-on-disk".to_string());
        save_settings_to_path(&path, &disk_cfg, false).unwrap();

        // 后台任务用内存里未带 OAuth 字段的旧快照保存：磁盘凭据必须完整保留
        let mut bg_cfg = AppSettings::default();
        bg_cfg.oauth_client_id = None;
        bg_cfg.oauth_client_secret = Some("   ".to_string());
        bg_cfg.peer_sync.auto_sync_interval_mins = 42;
        save_settings_to_path(&path, &bg_cfg, true).unwrap();

        let reloaded: AppSettings =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(reloaded.peer_sync.auto_sync_interval_mins, 42);
        assert_eq!(
            reloaded.oauth_client_id.as_deref(),
            Some("test-oauth-client-id-on-disk")
        );
        assert_eq!(
            reloaded.oauth_client_secret.as_deref(),
            Some("test-oauth-client-secret-on-disk")
        );

        // UI 显式清空保存（preserve_disk_oauth = false）：允许清空
        let mut explicit_cfg = AppSettings::default();
        explicit_cfg.oauth_client_id = None;
        explicit_cfg.oauth_client_secret = None;
        save_settings_to_path(&path, &explicit_cfg, false).unwrap();
        let cleared: AppSettings =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert!(cleared.oauth_client_id.is_none());
        assert!(cleared.oauth_client_secret.is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_upsert_account_revives_scope_outdated_on_new_token_only() {
        let mut vault = VaultData::default();
        let old = AccountRecord {
            email: "veer@example.com".to_string(),
            refresh_token: "1//old".to_string(),
            access_token: None,
            id_token: None,
            expiry: None,
            has_aicode_scope: Some(false),
            project_id: None,
            label: None,
            source: "paste".to_string(),
            disabled: false,
            tos_status: "scope_outdated".to_string(),
            tos_reason: Some("缺少 aicode".to_string()),
            appeal_url: None,
            tos_checked_at: Some(100),
            quota: None,
            totp_secret: None,
            backup_codes: None,
            proxy_url: None,
            added_at: 100,
        };
        upsert_account(&mut vault, old.clone());
        assert_eq!(vault.accounts[0].tos_status, "scope_outdated");

        // New OAuth token with aicode scope revives account
        let mut renewed = old.clone();
        renewed.refresh_token = "1//new-oauth".to_string();
        renewed.has_aicode_scope = Some(true);
        renewed.tos_status = "ok".to_string();
        renewed.tos_reason = None;
        upsert_account(&mut vault, renewed);
        assert_eq!(vault.accounts[0].has_aicode_scope, Some(true));
        assert_eq!(vault.accounts[0].tos_status, "unknown");
        assert!(vault.accounts[0].tos_reason.is_none());

        // Replacing with another legacy token missing aicode keeps it scope_outdated
        let mut bad_again = old;
        bad_again.refresh_token = "1//another-legacy".to_string();
        bad_again.has_aicode_scope = Some(false);
        bad_again.tos_status = "scope_outdated".to_string();
        upsert_account(&mut vault, bad_again);
        assert_eq!(vault.accounts[0].has_aicode_scope, Some(false));
        assert_eq!(vault.accounts[0].tos_status, "scope_outdated");
    }
}
