use crate::daemon::{self, SharedState};
use crate::google_api;
use crate::models::{AccountRecord, PasteImportItem, PasteImportReport};
use crate::oauth_login;
use crate::vault;
use std::sync::Arc;

pub(crate) async fn import_pasted_accounts_core(
    state: &Arc<SharedState>,
    raw_text: &str,
) -> Result<PasteImportReport, String> {
    let candidates = oauth_login::parse_pasted_account_text(raw_text);
    if candidates.is_empty() {
        return Err("请粘贴账号内容（支持 localhost 回调链接、1// Refresh Token、email----1//token 或 JSON）".to_string());
    }

    let client = google_api::build_http_client();
    let existing_emails: std::collections::HashSet<String> = {
        let guard = state.vault.lock().await;
        guard
            .accounts
            .iter()
            .map(|a| a.email.trim().to_lowercase())
            .collect()
    };

    let mut added = 0usize;
    let mut updated = 0usize;
    let mut failed = 0usize;
    let mut items: Vec<PasteImportItem> = Vec::new();
    let mut to_save: Vec<AccountRecord> = Vec::new();

    for cand in candidates {
        match cand {
            oauth_login::ParsedPasteCandidate::CallbackUrl(url) => {
                match oauth_login::complete_oauth_from_callback_url(&url).await {
                    Ok(rec) => {
                        let em = rec.email.clone();
                        let tier = rec
                            .quota
                            .as_ref()
                            .map(|q| q.plan_tier.clone())
                            .unwrap_or_else(|| "FREE".to_string());
                        let is_upd = existing_emails.contains(&em);
                        if is_upd {
                            updated += 1;
                        } else {
                            added += 1;
                        }
                        items.push(PasteImportItem {
                            email: em,
                            plan_tier: tier.clone(),
                            status: if is_upd { "updated" } else { "added" }.to_string(),
                            message: if is_upd {
                                format!("OAuth 回调核验成功，已更新凭证（{tier}）")
                            } else {
                                format!("OAuth 回调核验成功，已加入账号库（{tier}）")
                            },
                        });
                        to_save.push(rec);
                    }
                    Err(err) => {
                        failed += 1;
                        items.push(PasteImportItem {
                            email: "OAuth 回调链接".to_string(),
                            plan_tier: String::new(),
                            status: "failed".to_string(),
                            message: err,
                        });
                    }
                }
            }
            oauth_login::ParsedPasteCandidate::RefreshToken {
                refresh_token,
                hint_email,
                label,
                totp_secret,
            } => {
                let display_hint = hint_email
                    .clone()
                    .unwrap_or_else(|| format!("{}...", refresh_token.chars().take(16).collect::<String>()));
                match oauth_login::verify_refresh_token_and_build_record(
                    &client,
                    &refresh_token,
                    hint_email,
                    label,
                    totp_secret,
                )
                .await
                {
                    Ok(rec) => {
                        let em = rec.email.clone();
                        let tier = rec
                            .quota
                            .as_ref()
                            .map(|q| q.plan_tier.clone())
                            .unwrap_or_else(|| "FREE".to_string());
                        let is_upd = existing_emails.contains(&em);
                        if is_upd {
                            updated += 1;
                        } else {
                            added += 1;
                        }
                        items.push(PasteImportItem {
                            email: em,
                            plan_tier: tier.clone(),
                            status: if is_upd { "updated" } else { "added" }.to_string(),
                            message: if is_upd {
                                format!("Google OAuth 核验通过，已更新凭证（{tier}）")
                            } else {
                                format!("Google OAuth 核验通过，已加入账号库（{tier}）")
                            },
                        });
                        to_save.push(rec);
                    }
                    Err(err) => {
                        failed += 1;
                        items.push(PasteImportItem {
                            email: display_hint,
                            plan_tier: String::new(),
                            status: "failed".to_string(),
                            message: err,
                        });
                    }
                }
            }
            oauth_login::ParsedPasteCandidate::UnsupportedLine { preview, reason } => {
                failed += 1;
                items.push(PasteImportItem {
                    email: preview,
                    plan_tier: String::new(),
                    status: "failed".to_string(),
                    message: reason,
                });
            }
        }
    }

    if !to_save.is_empty() {
        let missing_quota_emails: Vec<String> = to_save
            .iter()
            .filter(|r| r.quota.is_none() && r.is_schedulable())
            .map(|r| r.email.clone())
            .collect();
        let mut guard = state.vault.lock().await;
        for rec in to_save {
            vault::clear_deleted_tombstone(&mut guard, &rec.email);
            vault::upsert_account(&mut guard, rec);
        }
        vault::save_vault(&guard)?;

        if !missing_quota_emails.is_empty() {
            let st = state.clone();
            crate::runtime::spawn(async move {
                daemon::run_silent_tos_and_quota_check_for_emails(st, missing_quota_emails).await;
            });
        }
    }

    let summary = format!("导入核验完成：新增 {added} 个，更新 {updated} 个，失败 {failed} 个");
    Ok(PasteImportReport {
        added,
        updated,
        failed,
        items,
        summary,
    })
}

fn account_to_export_value(a: &AccountRecord, include_totp: bool) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    map.insert("email".to_string(), serde_json::Value::String(a.email.clone()));
    map.insert(
        "refresh_token".to_string(),
        serde_json::Value::String(a.refresh_token.clone()),
    );
    if let Some(ref lbl) = a.label {
        if !lbl.trim().is_empty() {
            map.insert("label".to_string(), serde_json::Value::String(lbl.clone()));
        }
    }
    if let Some(ref pid) = a.project_id {
        if !pid.trim().is_empty() {
            map.insert("project_id".to_string(), serde_json::Value::String(pid.clone()));
        }
    }
    if let Some(ref q) = a.quota {
        map.insert(
            "plan_tier".to_string(),
            serde_json::Value::String(q.plan_tier.clone()),
        );
    }
    map.insert(
        "tos_status".to_string(),
        serde_json::Value::String(a.tos_status.clone()),
    );
    map.insert("source".to_string(), serde_json::Value::String(a.source.clone()));
    if include_totp {
        if let Some(ref sec) = a.totp_secret {
            if !sec.trim().is_empty() {
                map.insert("totp_secret".to_string(), serde_json::Value::String(sec.clone()));
            }
        }
        if let Some(ref codes) = a.backup_codes {
            if !codes.trim().is_empty() {
                map.insert("backup_codes".to_string(), serde_json::Value::String(codes.clone()));
            }
        }
    }
    serde_json::Value::Object(map)
}

pub(crate) async fn build_export_accounts_json(
    state: &Arc<SharedState>,
    email: Option<&str>,
    only_healthy: bool,
    include_totp: bool,
) -> Result<String, String> {
    let accounts = state.vault.lock().await.accounts.clone();
    if let Some(target) = email.map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()) {
        let acc = accounts
            .iter()
            .find(|a| a.email.trim().to_lowercase() == target)
            .ok_or_else(|| format!("账号库中未找到 {target}"))?;
        let val = account_to_export_value(acc, include_totp);
        return serde_json::to_string_pretty(&val)
            .map_err(|e| format!("序列化账号 JSON 失败: {e}"));
    }
    let list: Vec<serde_json::Value> = accounts
        .iter()
        .filter(|a| {
            if !only_healthy {
                return true;
            }
            a.is_schedulable()
        })
        .map(|a| account_to_export_value(a, include_totp))
        .collect();
    serde_json::to_string_pretty(&list).map_err(|e| format!("序列化账号 JSON 列表失败: {e}"))
}
