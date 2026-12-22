use crate::daemon::{self, SharedState};
use crate::instances;
use crate::orca_sync;
use crate::usage_tracker;
use crate::vault;
use axum::{
    extract::{Query, State},
    http::StatusCode,
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use tower_http::cors::CorsLayer;

async fn api_health() -> Json<Value> {
    Json(json!({ "ok": true, "app": "GravityHub", "version": env!("CARGO_PKG_VERSION") }))
}

fn serialize_instance(inst: &crate::models::InstanceInfo) -> Value {
    let running_count = inst
        .active_sessions
        .iter()
        .filter(|s| s.status.eq_ignore_ascii_case("running"))
        .count();
    let sessions: Vec<Value> = inst
        .active_sessions
        .iter()
        .map(|s| {
            json!({
                "cascadeId": s.cascade_id,
                "title": s.title,
                "status": s.status,
                "updatedAt": s.updated_at,
            })
        })
        .collect();
    json!({
        "slot": inst.slot_id,
        "slot_id": inst.slot_id,
        "label": inst.display_name,
        "display_name": inst.display_name,
        "is_primary": inst.is_primary,
        "running": inst.running,
        "email": inst.email,
        "email_verified_live": inst.email_verified_live,
        "pid": inst.pid,
        "running_count": running_count,
        "busy": inst.busy || running_count > 0,
        "active_sessions": sessions,
    })
}

async fn api_accounts(State(state): State<Arc<SharedState>>) -> Json<Value> {
    let accounts = state.vault.lock().await.accounts.clone();
    let insts = state.cached_instances.lock().await.clone();
    if insts.is_empty() {
        let st = state.clone();
        tokio::spawn(async move {
            let _ = daemon::refresh_instances_cache(&st).await;
        });
    }

    let mut slot_by_email: HashMap<String, (String, String, bool)> = HashMap::new();
    let mut primary_email: Option<String> = None;
    for inst in &insts {
        if !inst.running {
            continue;
        }
        if let Some(em) = inst.email.as_ref().map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()) {
            if inst.is_primary {
                primary_email = Some(em.clone());
                slot_by_email.insert(em, (inst.slot_id.clone(), inst.display_name.clone(), true));
            } else {
                slot_by_email.entry(em).or_insert((inst.slot_id.clone(), inst.display_name.clone(), false));
            }
        }
    }

    let max_models = daemon::max_healthy_model_count(&accounts);
    let active_slots: Vec<Value> = insts.iter().map(serialize_instance).collect();
    let mut scored: Vec<(f64, Value)> = accounts
        .iter()
        .map(|a| {
            let key = a.email.trim().to_lowercase();
            let slot_meta = slot_by_email.get(&key);
            let score = daemon::score_account_with_baseline(a, max_models);
let acc_proxy = a.proxy_url.clone();
            let item = json!({
                "email": a.email,
                "label": a.label,
                "source": a.source,
                "tos_status": a.tos_status,
                "tos_reason": a.tos_reason,
                "appeal_url": a.appeal_url,
                "has_aicode_scope": a.has_aicode_scope,
                "disabled": a.disabled,
                "plan_tier": a.quota.as_ref().map(|q| q.plan_tier.clone()),
                "quota_5h": a.quota.as_ref().map(|q| q.five_hour.remaining_pct),
                "quota_7d": a.quota.as_ref().map(|q| q.seven_day.remaining_pct),
                "quota_argon": a.quota.as_ref().map(|q| q.argon.remaining_pct),
                "argon_status": a.quota.as_ref().map(|q| q.argon.status.clone()),
                "quota_claude": a.quota.as_ref().map(|q| q.claude.remaining_pct),
                "reset_5h": a.quota.as_ref().and_then(|q| q.five_hour.reset_time.clone()),
                "reset_7d": a.quota.as_ref().and_then(|q| q.seven_day.reset_time.clone()),
                "pools": a.quota.as_ref().map(|q| q.pools.clone()).unwrap_or_default(),
                "model_count": a.quota.as_ref().map(|q| q.model_count).unwrap_or(0),
                "recommended_count": a.quota.as_ref().map(|q| q.recommended_count).unwrap_or(0),
                "model_families": a.quota.as_ref().map(|q| q.model_families.clone()).unwrap_or_default(),
                "sort_score": (score * 10.0).round() / 10.0,
                "proxy": acc_proxy,
                "proxy_url": a.proxy_url,
                "active_slot": slot_meta.map(|m| m.0.clone()),
                "active_label": slot_meta.map(|m| m.1.clone()),
                "is_active": slot_meta.is_some(),
            });
            (score, item)
        })
        .collect();
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let list: Vec<Value> = scored.into_iter().map(|(_, v)| v).collect();
    Json(json!({
        "ok": true,
        "count": list.len(),
        "max_model_count": max_models,
        "active_email": primary_email,
        "active_slots": active_slots,
        "accounts": list,
    }))
}

async fn api_cli_status() -> Json<Value> {
    let cli = tokio::task::spawn_blocking(instances::collect_agy_cli_status)
        .await
        .unwrap_or_default();
    Json(json!({
        "ok": true,
        "cli": cli,
    }))
}

async fn api_cli_switch(
    State(state): State<Arc<SharedState>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let email = body
        .get("email")
        .or_else(|| body.get("target"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let restart_id = body
        .get("restart_conversation_id")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    match instances::switch_agy_cli_account(&state, &email, restart_id.as_deref()).await {
        Ok(msg) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "message": msg,
                "cli": instances::collect_agy_cli_status(),
            })),
        ),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e })),
        ),
    }
}

async fn api_cli_shared_server(Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    let enabled = body
        .get("enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let res = tokio::task::spawn_blocking(move || instances::set_agy_shared_server_env(enabled))
        .await
        .map_err(|e| format!("后台任务异常: {e}"))
        .and_then(|r| r);
    match res {
        Ok(msg) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "message": msg,
                "cli": instances::collect_agy_cli_status(),
            })),
        ),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e })),
        ),
    }
}

async fn api_instances(State(state): State<Arc<SharedState>>) -> Json<Value> {
    let accounts = state.vault.lock().await.accounts.clone();
    let pending = state.pending_failover.lock().await.clone();
    let sw = state.last_switch_at.lock().await.clone();
    let (insts, _) = instances::collect_instances(&accounts, &pending, &sw).await;
    if let Ok(mut guard) = state.cached_instances.try_lock() {
        *guard = insts.clone();
    }
    let serialized: Vec<Value> = insts.iter().map(serialize_instance).collect();
    Json(json!({
        "ok": true,
        "count": serialized.len(),
        "instances": serialized,
    }))
}

async fn api_list_conversation_sources(
    State(state): State<Arc<SharedState>>,
) -> Json<Value> {
    let accounts = state.vault.lock().await.accounts.clone();
    match tokio::task::spawn_blocking(move || instances::list_conversation_migration_sources(&accounts)).await {
        Ok(sources) => Json(json!({ "ok": true, "sources": sources })),
        Err(e) => Json(json!({ "ok": false, "error": e.to_string(), "sources": [] })),
    }
}

async fn api_migrate_conversations(
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let source_id = body.get("source_id").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let target_slot_id = body.get("target_slot_id").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let rewrite_ids = body.get("rewrite_ids").and_then(|v| v.as_bool()).unwrap_or(true);
    match tokio::task::spawn_blocking(move || {
        instances::migrate_conversations_one_way(&source_id, &target_slot_id, rewrite_ids)
    })
    .await
    {
        Ok(Ok(res)) => (StatusCode::OK, Json(json!({ "ok": true, "result": res }))),
        Ok(Err(e)) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e.to_string() }))),
    }
}

async fn api_switch_account(
    State(state): State<Arc<SharedState>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let email = body
        .get("email")
        .or_else(|| body.get("target"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_lowercase();
    if email.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "code": "E_BAD_REQUEST", "error": "缺少 email 参数" })),
        );
    }

    let raw_slot = body
        .get("slot_id")
        .or_else(|| body.get("slot"))
        .and_then(|v| v.as_str())
        .unwrap_or("auto")
        .trim()
        .to_lowercase();
    let force = body.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
    let restart_primary = body
        .get("restart_primary")
        .or_else(|| body.get("restartPrimary"))
        .or_else(|| body.get("restart_window"))
        .or_else(|| body.get("restartWindow"))
        .and_then(|v| v.as_bool())
        .unwrap_or(true);

    let accounts = state.vault.lock().await.accounts.clone();
    let Some(mut acc) = accounts
        .iter()
        .find(|a| a.email.trim().to_lowercase() == email)
        .cloned()
    else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "code": "E_ACCOUNT_NOT_FOUND", "error": format!("账号库中未找到 {email}") })),
        );
    };

    if !acc.is_schedulable() {
        let detail = acc
            .tos_reason
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|r| format!("：{r}"))
            .unwrap_or_default();
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "ok": false,
                "code": "E_ACCOUNT_BLOCKED",
                "error": format!("账号 {email} 当前状态异常（{}），拒绝切换{detail}", acc.tos_status),
            })),
        );
    }

    let pending = state.pending_failover.lock().await.clone();
    let sw = state.last_switch_at.lock().await.clone();
    let (insts, _) = instances::collect_instances(&accounts, &pending, &sw).await;

    let target_slot = if raw_slot.is_empty() || raw_slot == "auto" {
        // 优先选择空闲副窗槽位进行零重启热切，避免打断主窗；无空闲副窗时若主窗空闲则用 primary，否则自动新开副窗
        if let Some(idle_slot) = insts.iter().find(|i| !i.is_primary && i.running && !i.busy) {
            idle_slot.slot_id.clone()
        } else if let Some(primary) = insts.iter().find(|i| i.is_primary) {
            if !primary.busy {
                "primary".to_string()
            } else {
                "launch_new".to_string()
            }
        } else {
            "primary".to_string()
        }
    } else if raw_slot == "default" {
        "primary".to_string()
    } else {
        raw_slot
    };

    // 主窗安全锁保护：主窗存在 RUNNING 会话且未强制覆盖时返回 409 E_SESSION_LOCKED
    if target_slot == "primary" && !force {
        if let Some(primary) = insts.iter().find(|i| i.is_primary) {
            let running_sessions: Vec<Value> = primary
                .active_sessions
                .iter()
                .filter(|s| s.status.eq_ignore_ascii_case("running"))
                .map(|s| {
                    json!({
                        "cascadeId": s.cascade_id,
                        "slot": primary.slot_id,
                        "email": primary.email,
                        "title": s.title,
                        "status": s.status,
                    })
                })
                .collect();
            if !running_sessions.is_empty() {
                return (
                    StatusCode::CONFLICT,
                    Json(json!({
                        "ok": false,
                        "code": "E_SESSION_LOCKED",
                        "error": "主窗当前有正在运行的会话，请等待完成或改用副窗零重启热切",
                        "locks": running_sessions,
                    })),
                );
            }
        }
    }

    let exe_override = state.settings.lock().await.antigravity_path_override.clone();

    if target_slot == "launch_new" {
        let _launch_guard = state.launch_slot_lock.lock().await;
        return match instances::launch_new_slot(&mut acc, exe_override.as_deref()).await {
            Ok(msg) => {
                {
                    let mut guard = state.vault.lock().await;
                    vault::upsert_account(&mut guard, acc);
                    let _ = vault::save_vault(&guard);
                }
                let _ = daemon::refresh_instances_cache(&state).await;
                (
                    StatusCode::OK,
                    Json(json!({
                        "ok": true,
                        "slot_id": "new-slot",
                        "email": email,
                        "message": msg,
                    })),
                )
            }
            Err(e) => {
                if acc.tos_status == "scope_outdated" || acc.has_aicode_scope == Some(false) {
                    let mut guard = state.vault.lock().await;
                    vault::upsert_account(&mut guard, acc);
                    let _ = vault::save_vault(&guard);
                    drop(guard);
                    crate::runtime::emit_event(&state, "instances-changed", ());
                }
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "ok": false, "code": "E_LAUNCH_FAILED", "error": e })),
                )
            }
        };
    }

    let from_email = insts
        .iter()
        .find(|i| i.slot_id == target_slot)
        .and_then(|i| i.email.clone())
        .unwrap_or_default();
    let target_tier = acc
        .quota
        .as_ref()
        .map(|q| q.plan_tier.clone())
        .unwrap_or_default();

    daemon::collect_usage_incremental_now(&state, 0).await;
    daemon::mark_slot_switch_started(&state, &target_slot).await;
    match instances::switch_slot_account_verified(
        &target_slot,
        &mut acc,
        restart_primary,
        exe_override.as_deref(),
    )
    .await
    {
        Ok(outcome) => {
            {
                let mut guard = state.vault.lock().await;
                vault::upsert_account(&mut guard, acc);
                let _ = vault::save_vault(&guard);
            }
            let s_slot = target_slot.clone();
            let s_from = from_email.clone();
            let s_to = email.clone();
            let s_tier = target_tier.clone();
            let s_reason = outcome.message.clone();
            let s_verified = outcome.verified;
            let s_outcome = if outcome.verified { "ok" } else { "unverified" };
            let _ = tokio::task::spawn_blocking(move || {
                let _ = usage_tracker::record_switch_event(
                    &s_slot,
                    &s_from,
                    &s_to,
                    "bridge_api",
                    &s_tier,
                    None,
                    None,
                    s_verified,
                    s_outcome,
                    &s_reason,
                );
            })
            .await;
            daemon::mark_slot_switch_finished(
                &state,
                &target_slot,
                if outcome.verified || !restart_primary {
                    Some(email.as_str())
                } else {
                    None
                },
            )
            .await;
            let _ = daemon::refresh_instances_cache(&state).await;
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "verified": outcome.verified,
                    "slot_id": target_slot,
                    "email": email,
                    "message": outcome.message,
                })),
            )
        }
        Err(e) => {
            if acc.tos_status == "scope_outdated" || acc.has_aicode_scope == Some(false) {
                let mut guard = state.vault.lock().await;
                vault::upsert_account(&mut guard, acc);
                let _ = vault::save_vault(&guard);
                drop(guard);
                crate::runtime::emit_event(&state, "instances-changed", ());
            }
            let s_slot = target_slot.clone();
            let s_from = from_email.clone();
            let s_to = email.clone();
            let s_tier = target_tier.clone();
            let s_reason = e.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let _ = usage_tracker::record_switch_event(
                    &s_slot,
                    &s_from,
                    &s_to,
                    "bridge_api",
                    &s_tier,
                    None,
                    None,
                    false,
                    "failed",
                    &s_reason,
                );
            })
            .await;
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "code": "E_SWITCH_FAILED", "error": e })),
            )
        }
    }
}

async fn api_switch_events(
    State(state): State<Arc<SharedState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Json<Value> {
    let limit = params
        .get("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(40)
        .clamp(1, 200);
    let failover = state.settings.lock().await.failover.clone();
    match tokio::task::spawn_blocking(move || usage_tracker::query_switch_events(limit)).await {
        Ok(Ok(events)) => Json(json!({
            "ok": true,
            "count": events.len(),
            "failover": failover,
            "events": events,
        })),
        Ok(Err(e)) => Json(json!({ "ok": false, "error": e, "events": [] })),
        Err(e) => Json(json!({ "ok": false, "error": e.to_string(), "events": [] })),
    }
}

async fn api_launch_slot(
    State(state): State<Arc<SharedState>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let email = body
        .get("email")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_lowercase();
    if email.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "code": "E_BAD_REQUEST", "error": "缺少 email 参数" })),
        );
    }
    let exe_override = state.settings.lock().await.antigravity_path_override.clone();
    let Some(mut acc) = ({
        let guard = state.vault.lock().await;
        guard
            .accounts
            .iter()
            .find(|a| a.email.trim().to_lowercase() == email)
            .cloned()
    }) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "code": "E_ACCOUNT_NOT_FOUND", "error": format!("账号库中未找到 {email}") })),
        );
    };

    if !acc.is_schedulable() {
        let detail = acc
            .tos_reason
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|r| format!("：{r}"))
            .unwrap_or_default();
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "ok": false,
                "code": "E_ACCOUNT_BLOCKED",
                "error": format!("账号 {email} 当前状态异常（{}），禁止拉起副窗{detail}", acc.tos_status),
            })),
        );
    }

    let _launch_guard = state.launch_slot_lock.lock().await;
    match instances::launch_new_slot(&mut acc, exe_override.as_deref()).await {
        Ok(msg) => {
            {
                let mut guard = state.vault.lock().await;
                vault::upsert_account(&mut guard, acc);
                let _ = vault::save_vault(&guard);
            }
            let refreshed = daemon::refresh_instances_cache(&state).await;
            let running_count = refreshed.iter().filter(|i| i.running).count();
            let warning = if running_count > 2 {
                Some(format!(
                    "当前已同时运行 {running_count} 个桌面窗口，日常建议控制在 2 个以内以降低多账号池化风控风险"
                ))
            } else {
                None
            };
            let full_msg = match &warning {
                Some(w) => format!("{msg}（提醒：{w}）"),
                None => msg,
            };
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "email": email,
                    "running_windows": running_count,
                    "warning": warning,
                    "message": full_msg,
                })),
            )
        }
        Err(e) => {
            if acc.tos_status == "scope_outdated" || acc.has_aicode_scope == Some(false) {
                let mut guard = state.vault.lock().await;
                vault::upsert_account(&mut guard, acc);
                let _ = vault::save_vault(&guard);
                drop(guard);
                crate::runtime::emit_event(&state, "instances-changed", ());
            }
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "code": "E_LAUNCH_FAILED", "error": e })),
            )
        }
    }
}

async fn api_list_cli_slots() -> Json<Value> {
    let slots = tokio::task::spawn_blocking(instances::list_cli_slots)
        .await
        .unwrap_or_default();
    Json(json!({
        "ok": true,
        "count": slots.len(),
        "slots": slots,
    }))
}

async fn api_orca_accounts() -> Json<Value> {
    let snap = orca_sync::list_orca_antigravity_accounts().await;
    Json(json!({
        "ok": snap.available,
        "available": snap.available,
        "error": snap.error,
        "active_account_id": snap.active_account_id,
        "selected_account_id": snap.selected_account_id,
        "active_email": snap.active_email,
        "agy_installed": snap.agy_installed,
        "count": snap.accounts.len(),
        "accounts": snap.accounts,
    }))
}

async fn api_orca_sync(
    State(state): State<Arc<SharedState>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let emails: Option<Vec<String>> = if let Some(arr) = body.get("emails").and_then(|v| v.as_array()) {
        let list: Vec<String> = arr
            .iter()
            .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
            .filter(|s| !s.is_empty())
            .collect();
        if list.is_empty() { None } else { Some(list) }
    } else if let Some(single) = body.get("email").and_then(|v| v.as_str()) {
        let s = single.trim().to_string();
        if s.is_empty() { None } else { Some(vec![s]) }
    } else {
        None
    };

    match orca_sync::sync_accounts_to_orca(&state, emails).await {
        Ok(report) => (
            StatusCode::OK,
            Json(json!({
                "ok": report.ok,
                "added": report.added,
                "skipped": report.skipped,
                "failed": report.failed,
                "restored_primary": report.restored_primary,
                "orca": report.snapshot,
            })),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e })),
        ),
    }
}

async fn api_orca_open_panel(Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    let plugin_key = body
        .get("plugin_key")
        .or_else(|| body.get("pluginKey"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("local.gravityhub-switcher");
    let panel_id = body
        .get("panel_id")
        .or_else(|| body.get("panelId"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .or(Some("gravityhub-accounts"));
    match orca_sync::open_orca_plugin_panel(plugin_key, panel_id).await {
        Ok(res) => (StatusCode::OK, Json(json!({ "ok": true, "result": res }))),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e })),
        ),
    }
}

async fn api_prepare_cli_slot(
    State(state): State<Arc<SharedState>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let raw_email = body
        .get("email")
        .or_else(|| body.get("target"))
        .and_then(|v| v.as_str())
        .unwrap_or("auto")
        .trim()
        .to_lowercase();
    let requested_slot = body
        .get("slot_id")
        .or_else(|| body.get("slotId"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let proxy_override = body
        .get("proxy")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let use_account_proxy = body
        .get("use_account_proxy")
        .or_else(|| body.get("useAccountProxy"))
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let extra_args: Vec<String> = body
        .get("extra_args")
        .or_else(|| body.get("extraArgs"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    let exclude_emails: std::collections::HashSet<String> = body
        .get("exclude_emails")
        .or_else(|| body.get("excludeEmails"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.trim().to_lowercase()))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();

    let accounts = state.vault.lock().await.accounts.clone();
    let threshold = state.settings.lock().await.failover.threshold_pct;
    let insts = state.cached_instances.lock().await.clone();
    let primary_live_email: Option<String> = insts
        .iter()
        .find(|i| i.slot_id == "primary")
        .and_then(|i| i.email.as_ref().map(|s| s.trim().to_lowercase()))
        .filter(|s| !s.is_empty());

    let resolved_email = if raw_email.is_empty() || raw_email == "auto" {
        if cfg!(target_os = "windows") {
            // On Windows, `agy.exe` ChainedAuth prioritizes the shared OS keyring (`gemini:antigravity`).
            // Always align `auto` with the primary account rather than pretending to isolate a different account.
            primary_live_email.clone().unwrap_or_else(|| {
                let empty = std::collections::HashSet::new();
                daemon::pick_best_candidate(&accounts, &empty, 0.0).unwrap_or_default()
            })
        } else {
            let mut busy_emails: std::collections::HashSet<String> = insts
                .iter()
                .filter(|i| i.running)
                .filter_map(|i| i.email.as_ref().map(|s| s.trim().to_lowercase()))
                .collect();
            busy_emails.extend(exclude_emails.iter().cloned());

            daemon::pick_best_candidate(&accounts, &busy_emails, threshold)
                .or_else(|| daemon::pick_best_candidate(&accounts, &exclude_emails, 0.0))
                .or_else(|| {
                    let empty = std::collections::HashSet::new();
                    daemon::pick_best_candidate(&accounts, &empty, 0.0)
                })
                .unwrap_or_default()
        }
    } else {
        raw_email
    };

    let windows_cli_warning: Option<String> = if cfg!(target_os = "windows") {
        match primary_live_email.as_deref() {
            Some(prim) if !resolved_email.is_empty() && prim != resolved_email => Some(format!(
                "Windows 版 agy CLI 启动时强制优先读取系统主凭据（当前主窗为 {prim}），仅靠独立目录无法切换 CLI 登录态；如需在 CLI 使用 {resolved_email}，请同步切换主账号，或在独立桌面副窗中使用第二账号"
            )),
            _ => None,
        }
    } else {
        None
    };

    if resolved_email.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "ok": false,
                "code": "E_NO_AVAILABLE_ACCOUNT",
                "error": "账号库中没有可用的健康账号",
            })),
        );
    }

    let Some(mut acc) = accounts
        .iter()
        .find(|a| a.email.trim().to_lowercase() == resolved_email)
        .cloned()
    else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({
                "ok": false,
                "code": "E_ACCOUNT_NOT_FOUND",
                "error": format!("账号库中未找到 {resolved_email}"),
            })),
        );
    };

    if !acc.is_schedulable() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "ok": false,
                "code": "E_ACCOUNT_BLOCKED",
                "error": format!("账号 {resolved_email} 当前状态异常（{}），拒绝分配隔离槽位", acc.tos_status),
            })),
        );
    }

    match instances::prepare_cli_slot_account(
        &mut acc,
        requested_slot.as_deref(),
        proxy_override.as_deref(),
        use_account_proxy,
        &extra_args,
    )
    .await
    {
        Ok(prep) => {
            let plan_tier = acc.quota.as_ref().map(|q| q.plan_tier.clone());
            let quota_5h = acc.quota.as_ref().map(|q| q.five_hour.remaining_pct);
            let quota_7d = acc.quota.as_ref().map(|q| q.seven_day.remaining_pct);
            let model_count = acc.quota.as_ref().map(|q| q.model_count).unwrap_or(0);
            {
                let mut guard = state.vault.lock().await;
                vault::upsert_account(&mut guard, acc);
                let _ = vault::save_vault(&guard);
            }
            let effective_cli_email = if cfg!(target_os = "windows") {
                primary_live_email.unwrap_or_else(|| prep.email.clone())
            } else {
                prep.email.clone()
            };
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "slot_id": prep.slot_id,
                    "email": prep.email,
                    "effective_cli_email": effective_cli_email,
                    "windows_keyring_shared": cfg!(target_os = "windows"),
                    "warning": windows_cli_warning,
                    "plan_tier": plan_tier,
                    "quota_5h": quota_5h,
                    "quota_7d": quota_7d,
                    "model_count": model_count,
                    "slot_home": prep.slot_home,
                    "token_path": prep.token_path,
                    "proxy": prep.proxy,
                    "env": prep.env,
                    "shell_cmd": prep.shell_cmd,
                    "shell_cmd_ps": prep.shell_cmd_ps,
                    "shell_cmd_sh": prep.shell_cmd_sh,
                })),
            )
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "code": "E_CLI_SLOT_FAILED", "error": e })),
        ),
    }
}

async fn api_open_same_account_window(
    State(state): State<Arc<SharedState>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let slot_id = body
        .get("slot_id")
        .and_then(|v| v.as_str())
        .unwrap_or("primary")
        .trim()
        .to_string();
    let exe_override = state.settings.lock().await.antigravity_path_override.clone();
    let proxy_url = {
        let insts = state.cached_instances.lock().await;
        let email = insts
            .iter()
            .find(|i| i.slot_id.eq_ignore_ascii_case(&slot_id))
            .and_then(|i| i.email.clone());
        drop(insts);
        if let Some(em) = email {
            let v = state.vault.lock().await;
            v.accounts
                .iter()
                .find(|a| a.email.eq_ignore_ascii_case(&em))
                .and_then(|a| a.proxy_url.clone())
        } else {
            None
        }
    };
    match instances::open_same_account_window(&slot_id, exe_override.as_deref(), proxy_url.as_deref()) {
        Ok(msg) => (StatusCode::OK, Json(json!({ "ok": true, "message": msg }))),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))),
    }
}

async fn api_migrate(State(state): State<Arc<SharedState>>) -> Json<Value> {
    match vault::migrate_from_legacy_sources_with_revive(&state).await {
        Ok(res) => {
            if res.imported > 0 {
                let st = state.clone();
                crate::runtime::spawn(async move {
                    let _ = crate::daemon::refresh_instances_cache(&st).await;
                });
            }
            Json(json!({ "ok": true, "result": res }))
        }
        Err(err) => Json(json!({ "ok": false, "error": err })),
    }
}

#[derive(serde::Deserialize)]
struct RecheckAccountReq {
    email: String,
}

#[derive(serde::Deserialize)]
struct SetAccountProxyReq {
    email: String,
    proxy_url: Option<String>,
}

#[derive(serde::Deserialize)]
struct TestProxyReq {
    proxy_url: Option<String>,
}

#[derive(serde::Deserialize)]
struct ActionLinkReq {
    email: String,
    #[serde(default)]
    force_refresh: bool,
}

#[derive(serde::Deserialize)]
struct BatchActionLinksReq {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    force_refresh: bool,
}

async fn api_action_link(
    State(state): State<Arc<SharedState>>,
    Json(req): Json<ActionLinkReq>,
) -> (StatusCode, Json<Value>) {
    match crate::daemon::get_fresh_account_action_link(&state, &req.email, req.force_refresh).await {
        Ok(res) => (StatusCode::OK, Json(json!({ "ok": true, "result": res }))),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err })),
        ),
    }
}

async fn api_action_links_batch(
    State(state): State<Arc<SharedState>>,
    Json(req): Json<BatchActionLinksReq>,
) -> (StatusCode, Json<Value>) {
    let kind = req.kind.as_deref().unwrap_or("all");
    match crate::daemon::get_fresh_action_links_batch(&state, kind, req.force_refresh).await {
        Ok(res) => (StatusCode::OK, Json(json!({ "ok": true, "result": res }))),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err })),
        ),
    }
}

async fn api_recheck_account(
    State(state): State<Arc<SharedState>>,
    Json(req): Json<RecheckAccountReq>,
) -> (StatusCode, Json<Value>) {
    match crate::daemon::recheck_single_account(&state, &req.email).await {
        Ok((status, message)) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "email": req.email.trim().to_lowercase(),
                "tos_status": status,
                "message": message,
            })),
        ),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "ok": false,
                "error": err,
            })),
        ),
    }
}

async fn api_set_account_proxy(
    State(state): State<Arc<SharedState>>,
    Json(req): Json<SetAccountProxyReq>,
) -> (StatusCode, Json<Value>) {
    let target = req.email.trim().to_lowercase();
    if target.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "邮箱不能为空" })),
        );
    }
    let normalized = match crate::google_api::normalize_proxy_url(req.proxy_url.as_deref()) {
        Ok(n) => n,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": err })),
            );
        }
    };
    let mut guard = state.vault.lock().await;
    let Some(slot) = guard
        .accounts
        .iter_mut()
        .find(|a| a.email.trim().to_lowercase() == target)
    else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": format!("账号库中未找到 {target}") })),
        );
    };
    slot.proxy_url = normalized.clone();
    if let Err(err) = vault::save_vault(&guard) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": err })),
        );
    }
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "email": target,
            "proxy_url": normalized,
        })),
    )
}

async fn api_test_proxy(Json(req): Json<TestProxyReq>) -> Json<crate::models::ProxyTestResult> {
    Json(crate::google_api::test_proxy_connectivity(req.proxy_url.as_deref()).await)
}

async fn api_refresh_quotas(
    State(state): State<Arc<SharedState>>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Json<Value> {
    let t0 = std::time::Instant::now();
    let include_validation = params
        .get("include_validation")
        .map(|s| s == "1" || s.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let active_only = params
        .get("active_only")
        .map(|s| s == "1" || s.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let (ok_cnt, err_cnt, skipped_cnt) =
        crate::daemon::refresh_all_quotas_fast(state.clone(), include_validation, active_only)
            .await;
    let accounts = state.vault.lock().await.accounts.clone();
    let sample: Vec<Value> = accounts
        .iter()
        .filter_map(|a| {
            a.quota.as_ref().map(|q| {
                json!({
                    "email": a.email,
                    "tier": q.plan_tier,
                    "tos": a.tos_status,
                    "5h": (q.five_hour.remaining_pct * 10.0).round() / 10.0,
                    "7d": (q.seven_day.remaining_pct * 10.0).round() / 10.0,
                    "argon": if q.argon.status == "unavailable" { None } else { Some((q.argon.remaining_pct * 10.0).round() / 10.0) },
                    "claude": (q.claude.remaining_pct * 10.0).round() / 10.0,
                })
            })
        })
        .collect();
    Json(json!({
        "ok": true,
        "elapsed_ms": t0.elapsed().as_millis(),
        "refreshed_ok": ok_cnt,
        "refreshed_err": err_cnt,
        "skipped_validation": skipped_cnt,
        "with_quota": sample.len(),
        "sample": sample
    }))
}

async fn api_locks(State(state): State<Arc<SharedState>>) -> Json<Value> {
    let cached = state.cached_instances.lock().await.clone();
    let insts = if !cached.is_empty() {
        cached
    } else {
        let accounts = state.vault.lock().await.accounts.clone();
        let pending = state.pending_failover.lock().await.clone();
        let sw = state.last_switch_at.lock().await.clone();
        let (collected, _) = instances::collect_instances(&accounts, &pending, &sw).await;
        collected
    };
    let mut locks = Vec::new();
    for inst in &insts {
        for s in &inst.active_sessions {
            locks.push(json!({
                "cascadeId": s.cascade_id,
                "slot": inst.slot_id,
                "email": inst.email,
                "title": s.title,
                "status": s.status
            }));
        }
    }
    Json(json!({ "ok": true, "instances": insts.len(), "locks": locks }))
}

async fn api_usage(
    State(state): State<Arc<SharedState>>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Json<Value> {
    let force_refresh = params
        .get("refresh")
        .map(|s| s == "1" || s == "true")
        .unwrap_or(false);
    let days = params
        .get("days")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(30);
    let day = params
        .get("day")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let start_ts = params.get("start_ts").and_then(|s| s.parse::<i64>().ok());
    let end_ts = params.get("end_ts").and_then(|s| s.parse::<i64>().ok());
    let account = params
        .get("account")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if force_refresh {
        let mmap = state.model_name_map.lock().await.clone();
        let primary = instances::read_slot_email_from_file("primary");
        let _ = tokio::task::spawn_blocking(move || {
            usage_tracker::collect_official_usage(primary.as_deref(), &mmap)
        })
        .await;
    }
    let filter = usage_tracker::UsageSummaryFilter {
        range_days: days,
        day,
        start_ts,
        end_ts,
        account,
    };
    match tokio::task::spawn_blocking(move || usage_tracker::query_usage_summary_filtered(filter))
        .await
    {
        Ok(Ok(s)) => Json(json!({ "ok": true, "summary": s })),
        Ok(Err(e)) => Json(json!({ "ok": false, "error": e })),
        Err(e) => Json(json!({ "ok": false, "error": e.to_string() })),
    }
}

async fn api_requests(
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Json<Value> {
    let limit = params
        .get("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(100);
    let model_filter = params
        .get("model")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let search = params
        .get("search")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let day = params
        .get("day")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let start_ts = params.get("start_ts").and_then(|s| s.parse::<i64>().ok());
    let end_ts = params.get("end_ts").and_then(|s| s.parse::<i64>().ok());
    let account = params
        .get("account")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let filter = usage_tracker::UsageRequestsFilter {
        limit,
        model_filter,
        search,
        day,
        start_ts,
        end_ts,
        account,
    };
    match tokio::task::spawn_blocking(move || usage_tracker::query_usage_requests_filtered(filter))
        .await
    {
        Ok(Ok(rows)) => Json(json!({ "ok": true, "count": rows.len(), "requests": rows })),
        Ok(Err(e)) => Json(json!({ "ok": false, "error": e })),
        Err(e) => Json(json!({ "ok": false, "error": e.to_string() })),
    }
}

async fn api_usage_cycles(
    State(state): State<Arc<SharedState>>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Json<Value> {
    let force_refresh = params
        .get("refresh")
        .map(|s| s == "1" || s == "true")
        .unwrap_or(false);
    let mode = params
        .get("mode")
        .cloned()
        .unwrap_or_else(|| "per_account".to_string());
    let cycle_id = params
        .get("cycle_id")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if force_refresh {
        let mmap = state.model_name_map.lock().await.clone();
        let primary = instances::read_slot_email_from_file("primary");
        let _ = tokio::task::spawn_blocking(move || {
            usage_tracker::collect_official_usage(primary.as_deref(), &mmap)
        })
        .await;
    }
    let accounts = state.vault.lock().await.accounts.clone();
    match tokio::task::spawn_blocking(move || {
        usage_tracker::query_reset_cycle_report(&accounts, &mode, cycle_id.as_deref())
    })
    .await
    {
        Ok(Ok(report)) => Json(json!({ "ok": true, "report": report })),
        Ok(Err(e)) => Json(json!({ "ok": false, "error": e })),
        Err(e) => Json(json!({ "ok": false, "error": e.to_string() })),
    }
}

async fn api_usage_add_reset_marker(Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    let scope = body
        .get("scope")
        .and_then(|v| v.as_str())
        .unwrap_or("global")
        .to_string();
    let account = body
        .get("account")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let reset_ts = body.get("reset_ts").and_then(|v| v.as_i64());
    let note = body
        .get("note")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    match tokio::task::spawn_blocking(move || {
        usage_tracker::add_quota_reset_marker(
            &scope,
            account.as_deref(),
            reset_ts,
            note.as_deref(),
        )
    })
    .await
    {
        Ok(Ok(event)) => (StatusCode::OK, Json(json!({ "ok": true, "event": event }))),
        Ok(Err(e)) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        ),
    }
}

async fn api_usage_delete_reset_marker(Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    let Some(id) = body.get("id").and_then(|v| v.as_i64()) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "缺少 id 参数" })),
        );
    };
    match tokio::task::spawn_blocking(move || usage_tracker::delete_quota_reset_marker(id)).await {
        Ok(Ok(deleted)) => (StatusCode::OK, Json(json!({ "ok": true, "deleted": deleted }))),
        Ok(Err(e)) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        ),
    }
}

async fn api_import_history(Json(body): Json<Value>) -> Json<Value> {
    let path = body
        .get("path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if path.is_empty() {
        return Json(json!({ "ok": false, "error": "missing path" }));
    }
    let p = std::path::PathBuf::from(path);
    match tokio::task::spawn_blocking(move || usage_tracker::import_from_agentusage_db(&p)).await {
        Ok(Ok(inserted)) => Json(json!({ "ok": true, "inserted": inserted })),
        Ok(Err(e)) => Json(json!({ "ok": false, "error": e })),
        Err(e) => Json(json!({ "ok": false, "error": e.to_string() })),
    }
}

async fn api_remove_account(
    State(state): State<Arc<SharedState>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let email = body
        .get("email")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_lowercase();
    if email.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "缺少 email 参数" })),
        );
    }
    let mut guard = state.vault.lock().await;
    let removed = vault::remove_account_with_tombstone(&mut guard, &email);
    if let Err(e) = vault::save_vault(&guard) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e })),
        );
    }
    let remaining = guard.accounts.len();
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "email": email,
            "removed": removed,
            "remaining_count": remaining,
            "message": format!("已永久移除账号 {email} 并写入防恢复墓碑"),
        })),
    )
}

async fn api_import_paste(
    State(state): State<Arc<SharedState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let raw = body
        .get("raw_text")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    match crate::import_pasted_accounts_core(&state, raw).await {
        Ok(report) => Json(json!({ "ok": true, "report": report })),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

async fn api_export_json(
    State(state): State<Arc<SharedState>>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Json<Value> {
    let email = params.get("email").map(|s| s.as_str());
    let only_healthy = params
        .get("only_healthy")
        .map(|s| s != "false" && s != "0")
        .unwrap_or(true);
    let include_totp = params
        .get("include_totp")
        .map(|s| s == "true" || s == "1")
        .unwrap_or(false);
    match crate::build_export_accounts_json(&state, email, only_healthy, include_totp).await {
        Ok(raw) => Json(json!({ "ok": true, "json": raw })),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

async fn api_peer_sync_info(State(state): State<Arc<SharedState>>) -> Json<Value> {
    let info = crate::peer_sync::get_local_sync_info(&state).await;
    let settings = state.settings.lock().await.peer_sync.clone();
    Json(json!({ "ok": true, "info": info, "settings": settings }))
}

async fn api_peer_sync_configure(
    State(state): State<Arc<SharedState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let mut settings = state.settings.lock().await;
    if let Some(v) = body.get("sync_mode").and_then(|x| x.as_str()) {
        settings.peer_sync.sync_mode = v.trim().to_string();
    }
    if let Some(v) = body.get("cloud_relay_url").and_then(|x| x.as_str()) {
        settings.peer_sync.cloud_relay_url = v.trim().to_string();
    }
    if let Some(v) = body.get("cloud_sync_code").and_then(|x| x.as_str()) {
        settings.peer_sync.cloud_sync_code = v.trim().to_string();
    }
    if let Some(v) = body.get("accept_incoming").and_then(|x| x.as_bool()) {
        settings.peer_sync.accept_incoming = v;
    }
    if let Some(v) = body.get("peer_addr").and_then(|x| x.as_str()) {
        settings.peer_sync.peer_addr = v.trim().to_string();
    }
    if let Some(v) = body.get("peer_sync_code").and_then(|x| x.as_str()) {
        settings.peer_sync.peer_sync_code = v.trim().to_string();
    }
    if let Some(v) = body.get("sync_accounts").and_then(|x| x.as_bool()) {
        settings.peer_sync.sync_accounts = v;
    }
    if let Some(v) = body.get("sync_usage").and_then(|x| x.as_bool()) {
        settings.peer_sync.sync_usage = v;
    }
    if let Some(v) = body.get("auto_sync_enabled").and_then(|x| x.as_bool()) {
        settings.peer_sync.auto_sync_enabled = v;
    }
    if let Some(v) = body.get("auto_sync_interval_mins").and_then(|x| x.as_u64()) {
        settings.peer_sync.auto_sync_interval_mins = v.max(1);
    }
    let _ = vault::save_settings(&settings);
    Json(json!({ "ok": true, "peer_sync": settings.peer_sync }))
}

async fn api_peer_sync_run(
    State(state): State<Arc<SharedState>>,
    body: Option<Json<Value>>,
) -> Json<Value> {
    let force_full = body
        .as_ref()
        .and_then(|b| b.get("force_full_usage"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    match crate::peer_sync::run_peer_bidirectional_sync(&state, force_full).await {
        Ok(msg) => Json(json!({ "ok": true, "message": msg })),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

async fn api_warmup_status(State(state): State<Arc<SharedState>>) -> Json<Value> {
    let cfg = state.settings.lock().await.weekly_warmup.clone();
    let rt = crate::daemon::build_weekly_warmup_runtime(&state).await;
    Json(json!({ "ok": true, "settings": cfg, "runtime": rt }))
}

async fn api_warmup_run(
    State(state): State<Arc<SharedState>>,
    body: Option<Json<Value>>,
) -> Json<Value> {
    let email = body
        .as_ref()
        .and_then(|b| b.get("email"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    match crate::daemon::run_single_weekly_warmup(&state, email, false).await {
        Ok(msg) => Json(json!({ "ok": true, "message": msg })),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

// ---------------------------------------------------------------------------
// 扩展运行态接口
// ---------------------------------------------------------------------------


async fn api_update_status(State(state): State<Arc<SharedState>>) -> Json<Value> {
    let st = crate::updater::get_cached_update_status(&state).await;
    Json(serde_json::to_value(st).unwrap_or(json!({})))
}

async fn api_update_check(
    State(state): State<Arc<SharedState>>,
    body: Option<Json<Value>>,
) -> (StatusCode, Json<Value>) {
    let url = body
        .as_ref()
        .and_then(|b| b.get("manifest_url"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    match crate::updater::check_for_updates(&state, url).await {
        Ok(st) => (StatusCode::OK, Json(serde_json::to_value(st).unwrap_or(json!({})))),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "error": e })),
        ),
    }
}

async fn api_update_install(State(state): State<Arc<SharedState>>) -> (StatusCode, Json<Value>) {
    match crate::updater::download_and_install_update(&state, false).await {
        Ok(msg) => (StatusCode::OK, Json(json!({ "ok": true, "message": msg }))),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e })),
        ),
    }
}

async fn api_family_state(State(state): State<Arc<SharedState>>) -> Json<Value> {
    let cfg = crate::family_sync::load_family_config();
    let bridge_port = state.settings.lock().await.bridge_port;
    let sync_port = state.settings.lock().await.peer_sync.listen_port;
    let local_info = crate::peer_sync::get_local_sync_info(&state).await;
    let lan_ip = local_info
        .addresses
        .first()
        .cloned()
        .unwrap_or_else(|| "127.0.0.1".to_string());
    let lan_embedded_url = format!(
        "http://{lan_ip}:{}",
        if sync_port == 0 { 3429 } else { sync_port }
    );
    let local_loopback_url = format!("http://127.0.0.1:{bridge_port}");
    let sanitized_groups: Vec<Value> = cfg
        .groups
        .iter()
        .map(|g| {
            let mut v = serde_json::to_value(g).unwrap_or_else(|_| json!({}));
            if let Some(obj) = v.as_object_mut() {
                let preview = if g.member_token.len() > 10 {
                    format!("{}…", &g.member_token[..10])
                } else {
                    "***".to_string()
                };
                obj.insert("member_token".to_string(), json!(preview));
            }
            v
        })
        .collect();
    let first_group = cfg
        .groups
        .iter()
        .find(|g| g.role == "manager")
        .or_else(|| cfg.groups.first());
    let agent_prompt = crate::family_sync::build_agent_config_prompt(bridge_port, first_group);
    let badges = crate::family_sync::get_account_family_badges();
    Json(json!({
        "ok": true,
        "device_id": cfg.device_id,
        "device_name": cfg.device_name,
        "local_server_enabled": cfg.local_server_enabled,
        "watchdog_enabled": cfg.watchdog_enabled,
        "native_hook_enabled": cfg.native_hook_enabled,
        "lan_embedded_url": lan_embedded_url,
        "local_loopback_url": local_loopback_url,
        "groups": sanitized_groups,
        "badges": badges,
        "agent_prompt": agent_prompt,
    }))
}

async fn api_family_create_group(
    State(state): State<Arc<SharedState>>,
    Json(input): Json<crate::family_sync::CreateFamilyGroupInput>,
) -> (StatusCode, Json<Value>) {
    match crate::family_sync::create_family_group(&state, input).await {
        Ok(p) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "group_id": p.group_id, "member_id": p.member_id, "group_name": p.group_name, "role": p.role })),
        ),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))),
    }
}

async fn api_family_preview_invite(
    State(state): State<Arc<SharedState>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let code = body.get("invite_code").and_then(|v| v.as_str()).unwrap_or("");
    let accounts = state.vault.lock().await.accounts.clone();
    match crate::family_sync::decode_and_match_invite(code, &accounts) {
        Ok(preview) => (StatusCode::OK, Json(json!({ "ok": true, "preview": preview }))),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))),
    }
}

async fn api_family_join_group(
    State(state): State<Arc<SharedState>>,
    Json(input): Json<crate::family_sync::JoinFamilyGroupInput>,
) -> (StatusCode, Json<Value>) {
    match crate::family_sync::join_family_group(&state, input).await {
        Ok(p) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "group_id": p.group_id, "member_id": p.member_id, "group_name": p.group_name, "role": p.role })),
        ),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))),
    }
}

async fn api_family_sync(
    State(state): State<Arc<SharedState>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let gid = body.get("group_id").and_then(|v| v.as_str()).unwrap_or("").trim();
    let mid = body.get("member_id").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty());
    if gid.is_empty() {
        crate::family_sync::sync_all_family_groups(&state).await;
        return (StatusCode::OK, Json(json!({ "ok": true })));
    }
    match crate::family_sync::sync_group_now_for_profile(&state, gid, mid).await {
        Ok(board) => (StatusCode::OK, Json(json!({ "ok": true, "board": board }))),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))),
    }
}

async fn api_family_board(
    State(state): State<Arc<SharedState>>,
    Query(q): Query<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    let gid = q.get("group_id").map(|s| s.trim()).unwrap_or("");
    let mid = q.get("member_id").map(|s| s.trim()).filter(|s| !s.is_empty());
    if gid.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": "缺少 group_id" })));
    }
    let cached_only = q
        .get("cached_only")
        .map(|v| v == "1" || v == "true")
        .unwrap_or(false);
    if cached_only {
        let cached = crate::family_sync::get_cached_board_for_profile(gid, mid);
        return (
            StatusCode::OK,
            Json(json!({ "ok": true, "board": cached, "cached": true })),
        );
    }
    let refresh = q.get("refresh").map(|v| v == "1" || v == "true").unwrap_or(false);
    if !refresh {
        let cached = crate::family_sync::get_cached_board_for_profile(gid, mid);
        return (
            StatusCode::OK,
            Json(json!({ "ok": true, "board": cached, "cached": cached.is_some() })),
        );
    }
    match crate::family_sync::sync_group_now_for_profile(&state, gid, mid).await {
        Ok(board) => (StatusCode::OK, Json(json!({ "ok": true, "board": board }))),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))),
    }
}

async fn api_family_report_preview(
    State(state): State<Arc<SharedState>>,
    Query(q): Query<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    let gid = q.get("group_id").map(|s| s.trim()).unwrap_or("");
    let mid = q.get("member_id").map(|s| s.trim()).filter(|s| !s.is_empty());
    let cfg = crate::family_sync::load_family_config();
    let Some(idx) = crate::family_sync::find_profile_index(&cfg.groups, gid, mid) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "ok": false, "error": "家庭组不存在" })));
    };
    let profile = &cfg.groups[idx];
    match crate::family_sync::build_report_payload(&state, &cfg, profile).await {
        Ok(payload) => (StatusCode::OK, Json(json!({ "ok": true, "payload": payload }))),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e }))),
    }
}

async fn api_family_create_invite(Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    let gid = body.get("group_id").and_then(|v| v.as_str()).unwrap_or("");
    let dn = body.get("display_name").and_then(|v| v.as_str()).unwrap_or("新成员");
    let expected_email = body.get("expected_email").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty());
    let gem = body.get("gemini_share_pct").and_then(|v| v.as_f64()).unwrap_or(20.0);
    let cla = body.get("claude_share_pct").and_then(|v| v.as_f64()).unwrap_or(20.0);
    let pj = body.get("pending_join").and_then(|v| v.as_bool()).unwrap_or(false);
    let pub_ep = body.get("public_endpoint").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty());
    match crate::family_sync::create_member_invite(gid, dn, expected_email, gem, cla, pj, pub_ep).await {
        Ok(res) => (StatusCode::OK, Json(res)),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))),
    }
}

async fn api_family_update_rules(Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    let gid = body.get("group_id").and_then(|v| v.as_str()).unwrap_or("");
    match crate::family_sync::update_group_rules(gid, &body).await {
        Ok(res) => (StatusCode::OK, Json(res)),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))),
    }
}

async fn api_family_test_webhook(Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    let gid = body.get("group_id").and_then(|v| v.as_str()).unwrap_or("");
    let url = body.get("webhook_url").and_then(|v| v.as_str());
    match crate::family_sync::test_group_webhook(gid, url).await {
        Ok(res) => (StatusCode::OK, Json(res)),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))),
    }
}

async fn api_family_update_member(Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    let gid = body.get("group_id").and_then(|v| v.as_str()).unwrap_or("");
    let mid = body.get("member_id").and_then(|v| v.as_str()).unwrap_or("");
    match crate::family_sync::update_group_member(gid, mid, &body).await {
        Ok(res) => (StatusCode::OK, Json(res)),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))),
    }
}

async fn api_family_remove_group(Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    let gid = body.get("group_id").and_then(|v| v.as_str()).unwrap_or("");
    let mid = body.get("member_id").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty());
    match crate::family_sync::remove_local_group_profile(gid, mid) {
        Ok(()) => (StatusCode::OK, Json(json!({ "ok": true }))),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))),
    }
}

async fn api_family_local_options(Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    let mut msgs: Vec<String> = Vec::new();
    if let Some(v) = body.get("local_server_enabled").and_then(|x| x.as_bool()) {
        match crate::family_sync::set_local_family_server_enabled(v) {
            Ok(m) => msgs.push(m),
            Err(e) => return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))),
        }
    }
    if let Some(v) = body.get("watchdog_enabled").and_then(|x| x.as_bool()) {
        match crate::family_sync::apply_headless_watchdog(v) {
            Ok(m) => msgs.push(m),
            Err(e) => return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))),
        }
    }
    if let Some(v) = body.get("native_hook_enabled").and_then(|x| x.as_bool()) {
        match crate::family_sync::apply_native_family_hook(v) {
            Ok(m) => msgs.push(m),
            Err(e) => return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))),
        }
    }
    (StatusCode::OK, Json(json!({ "ok": true, "message": msgs.join("；") })))
}

async fn api_family_deploy_cloudflare(Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    let worker_name = body
        .get("worker_name")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let db_name = body
        .get("db_name")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    match crate::family_sync::deploy_family_cloudflare_worker(worker_name, db_name).await {
        Ok(res) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "worker_url": res.worker_url,
                "deploy_secret": res.deploy_secret,
                "db_id": res.db_id,
                "worker_name": res.worker_name,
                "db_name": res.db_name,
                "reused_db": res.reused_db,
                "message": res.message,
            })),
        ),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))),
    }
}

async fn api_totp_list(Query(q): Query<HashMap<String, String>>) -> (StatusCode, Json<Value>) {
    let reveal = q
        .get("reveal")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    match crate::totp_store::list_items() {
        Ok(items) => {
            let out: Vec<Value> = items
                .into_iter()
                .map(|it| {
                    let (code, rem) = crate::totp_code::generate_totp_now(&it.secret)
                        .unwrap_or_else(|_| ("------".to_string(), 0));
                    let mut obj = json!({
                        "id": it.id,
                        "name": it.name,
                        "issuer": it.issuer,
                        "code": code,
                        "remaining_secs": rem,
                        "has_backup_codes": !it.backup_codes.trim().is_empty(),
                        "created_at": it.created_at,
                    });
                    if reveal {
                        obj["secret"] = json!(it.secret);
                        obj["backup_codes"] = json!(it.backup_codes);
                    }
                    obj
                })
                .collect();
            (StatusCode::OK, Json(json!({ "ok": true, "count": out.len(), "items": out })))
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e }))),
    }
}

async fn api_totp_save(Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    let name = body.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let issuer = body.get("issuer").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let secret = body.get("secret").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let backup = body
        .get("backup_codes")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if let Err(e) = crate::totp_code::generate_totp_now(&secret) {
        return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e })));
    }
    match crate::totp_store::add_or_update_item(name, issuer, secret, backup) {
        Ok(it) => {
            let (code, rem) = crate::totp_code::generate_totp_now(&it.secret)
                .unwrap_or_else(|_| ("------".to_string(), 0));
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "item": {
                        "id": it.id,
                        "name": it.name,
                        "issuer": it.issuer,
                        "code": code,
                        "remaining_secs": rem,
                        "created_at": it.created_at,
                    }
                })),
            )
        }
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))),
    }
}

async fn api_totp_delete(Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    let id = body.get("id").and_then(|v| v.as_str()).unwrap_or("").trim();
    if id.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": "缺少 id" })));
    }
    match crate::totp_store::delete_item(id) {
        Ok(()) => (StatusCode::OK, Json(json!({ "ok": true, "id": id }))),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))),
    }
}

async fn api_totp_code(
    State(state): State<Arc<SharedState>>,
    Query(q): Query<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    let target = q.get("target").map(|s| s.trim()).unwrap_or("");
    if target.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": "缺少 target 参数" })));
    }
    let tl = target.to_lowercase();
    // Check vault accounts first (by email)
    if let Some(acc) = state
        .vault
        .lock()
        .await
        .accounts
        .iter()
        .find(|a| a.email.trim().to_lowercase() == tl)
        .cloned()
    {
        if let Some(sec) = acc.totp_secret.as_deref().filter(|s| !s.trim().is_empty()) {
            return match crate::totp_code::generate_totp_now(sec) {
                Ok((code, rem)) => (
                    StatusCode::OK,
                    Json(json!({
                        "ok": true,
                        "source": "account",
                        "target": acc.email,
                        "code": code,
                        "remaining_secs": rem,
                    })),
                ),
                Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))),
            };
        }
    }
    // Check standalone TOTP store (by id or name)
    if let Ok(items) = crate::totp_store::list_items() {
        if let Some(it) = items
            .into_iter()
            .find(|x| x.id == target || x.name.to_lowercase() == tl || x.name.to_lowercase().contains(&tl))
        {
            return match crate::totp_code::generate_totp_now(&it.secret) {
                Ok((code, rem)) => (
                    StatusCode::OK,
                    Json(json!({
                        "ok": true,
                        "source": "standalone",
                        "id": it.id,
                        "target": it.name,
                        "issuer": it.issuer,
                        "code": code,
                        "remaining_secs": rem,
                    })),
                ),
                Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))),
            };
        }
    }
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "ok": false, "error": format!("未找到 {target} 的 2FA 配置") })),
    )
}

async fn api_totp_account_get(
    State(state): State<Arc<SharedState>>,
    Query(q): Query<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    let email = q.get("email").map(|s| s.trim().to_lowercase()).unwrap_or_default();
    let reveal = q
        .get("reveal")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let guard = state.vault.lock().await;
    let Some(acc) = guard.accounts.iter().find(|a| a.email.trim().to_lowercase() == email) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "ok": false, "error": "账号不存在" })));
    };
    let has_secret = acc.totp_secret.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false);
    let (code, rem) = acc
        .totp_secret
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .and_then(|s| crate::totp_code::generate_totp_now(s).ok())
        .map(|(c, r)| (Some(c), Some(r)))
        .unwrap_or((None, None));
    let mut obj = json!({
        "ok": true,
        "email": acc.email,
        "has_secret": has_secret,
        "has_backup_codes": acc.backup_codes.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false),
        "code": code,
        "remaining_secs": rem,
    });
    if reveal {
        obj["totp_secret"] = json!(acc.totp_secret.clone().unwrap_or_default());
        obj["backup_codes"] = json!(acc.backup_codes.clone().unwrap_or_default());
    }
    (StatusCode::OK, Json(obj))
}

async fn api_totp_account_set(
    State(state): State<Arc<SharedState>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let email = body.get("email").and_then(|v| v.as_str()).unwrap_or("").trim().to_lowercase();
    let secret = body.get("totp_secret").or_else(|| body.get("secret")).and_then(|v| v.as_str()).map(|s| s.trim().to_string());
    let backup = body.get("backup_codes").and_then(|v| v.as_str()).map(|s| s.trim().to_string());
    if let Some(ref s) = secret {
        if !s.is_empty() {
            if let Err(e) = crate::totp_code::generate_totp_now(s) {
                return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e })));
            }
        }
    }
    let mut guard = state.vault.lock().await;
    let Some(acc) = guard.accounts.iter_mut().find(|a| a.email.trim().to_lowercase() == email) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "ok": false, "error": "账号不存在" })));
    };
    if let Some(s) = secret {
        acc.totp_secret = if s.is_empty() { None } else { Some(s) };
    }
    if let Some(b) = backup {
        acc.backup_codes = if b.is_empty() { None } else { Some(b) };
    }
    if let Err(e) = vault::save_vault(&guard) {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e })));
    }
    (StatusCode::OK, Json(json!({ "ok": true, "email": email })))
}

async fn api_settings_get(
    State(state): State<Arc<SharedState>>,
    Query(q): Query<HashMap<String, String>>,
) -> Json<Value> {
    let reveal = q
        .get("reveal")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let s = state.settings.lock().await.clone();
    let mut v = serde_json::to_value(&s).unwrap_or_else(|_| json!({}));
    if !reveal {
        if let Some(obj) = v.as_object_mut() {
            if obj.get("oauth_client_secret").and_then(|x| x.as_str()).map(|x| !x.is_empty()).unwrap_or(false) {
                obj.insert("oauth_client_secret".to_string(), json!("***"));
            }
        }
        if let Some(ps) = v.get_mut("peer_sync").and_then(|x| x.as_object_mut()) {
            for k in ["local_sync_code", "peer_sync_code", "cloud_sync_code"] {
                if ps.get(k).and_then(|x| x.as_str()).map(|x| !x.is_empty()).unwrap_or(false) {
                    ps.insert(k.to_string(), json!("***"));
                }
            }
        }
        if let Some(up) = v.get_mut("update").and_then(|x| x.as_object_mut()) {
            if up.get("auth_token").and_then(|x| x.as_str()).map(|x| !x.is_empty()).unwrap_or(false) {
                up.insert("auth_token".to_string(), json!("***"));
            }
        }
    }
    Json(json!({ "ok": true, "settings": v }))
}

fn merge_json_object(dst: &mut Value, patch: &Value) {
    if let (Some(d), Some(p)) = (dst.as_object_mut(), patch.as_object()) {
        for (k, v) in p {
            if v.is_object() && d.get(k).map(|x| x.is_object()).unwrap_or(false) {
                if let Some(dv) = d.get_mut(k) {
                    merge_json_object(dv, v);
                    continue;
                }
            }
            d.insert(k.clone(), v.clone());
        }
    }
}

async fn api_settings_set(
    State(state): State<Arc<SharedState>>,
    Json(patch): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let mut s = state.settings.lock().await;
    let mut cur = serde_json::to_value(&*s).unwrap_or_else(|_| json!({}));
    merge_json_object(&mut cur, &patch);
    let parsed: crate::models::AppSettings = match serde_json::from_value(cur) {
        Ok(val) => val,
        Err(e) => return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": format!("设置字段无效: {e}") }))),
    };
    if let Err(e) = vault::save_settings(&parsed) {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e })));
    }
    *s = parsed;
    (StatusCode::OK, Json(json!({ "ok": true, "message": "设置已保存" })))
}

pub fn spawn_http_bridge(state: Arc<SharedState>, app_handle: crate::runtime::AppHandle, port: u16) {
    crate::runtime::spawn(async move {
        let app_for_show = app_handle.clone();
        let app_for_quit = app_handle.clone();
        let app_for_relaunch = app_handle.clone();
        let shutdown_notify = state.bridge_shutdown.clone();
        let shutdown_for_quit = shutdown_notify.clone();
        let shutdown_for_relaunch = shutdown_notify.clone();
        let shutdown_for_serve = shutdown_notify.clone();

        let app = Router::new()
            .route("/api/health", get(api_health))
            .route(
                "/api/window/show",
                post(move || {
                    let h = app_for_show.clone();
                    async move {
                        crate::reveal_main_window(&h);
                        Json(json!({ "ok": !crate::runtime::is_headless() }))
                    }
                }),
            )
            .route(
                "/api/app/quit",
                post(move || {
                    let h = app_for_quit.clone();
                    let sd = shutdown_for_quit.clone();
                    async move {
                        crate::runtime::spawn(async move {
                            tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                            sd.notify_waiters();
                            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
                            crate::graceful_quit_app(&h);
                        });
                        Json(json!({ "ok": true }))
                    }
                }),
            )
            .route(
                "/api/app/relaunch",
                post(move |body: Option<Json<Value>>| {
                    let h = app_for_relaunch.clone();
                    let sd = shutdown_for_relaunch.clone();
                    async move {
                        let apply_staged = body
                            .as_ref()
                            .and_then(|b| b.get("apply_staged"))
                            .and_then(|v| v.as_bool())
                            .unwrap_or(true);
                        let background = body
                            .as_ref()
                            .and_then(|b| b.get("background"))
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        match crate::prepare_staged_update_for_relaunch(apply_staged) {
                            Ok((launch_exe, swapped)) => {
                                crate::runtime::spawn(async move {
                                    tokio::time::sleep(std::time::Duration::from_millis(90)).await;
                                    sd.notify_waiters();
                                    tokio::time::sleep(std::time::Duration::from_millis(60)).await;
                                    crate::execute_main_thread_relaunch(&h, launch_exe, background);
                                });
                                (
                                    StatusCode::OK,
                                    Json(json!({
                                        "ok": true,
                                        "swapped": swapped,
                                        "background": background,
                                        "relaunching": true
                                    })),
                                )
                            }
                            Err(e) => (
                                StatusCode::INTERNAL_SERVER_ERROR,
                                Json(json!({ "ok": false, "error": e })),
                            ),
                        }
                    }
                }),
            )
            .route("/api/accounts", get(api_accounts))
            .route("/api/accounts/recheck", post(api_recheck_account))
            .route("/api/accounts/proxy", post(api_set_account_proxy))
            .route("/api/proxy/test", post(api_test_proxy))
            .route("/api/accounts/action_link", post(api_action_link))
            .route("/api/accounts/action_links_batch", post(api_action_links_batch))
            .route("/api/accounts/remove", post(api_remove_account))
            .route("/api/accounts/import_paste", post(api_import_paste))
            .route("/api/accounts/export_json", get(api_export_json))
            .route("/api/peer_sync/info", get(api_peer_sync_info))
            .route("/api/peer_sync/configure", post(api_peer_sync_configure))
            .route("/api/peer_sync/run", post(api_peer_sync_run))
            .route("/api/warmup/status", get(api_warmup_status))
            .route("/api/warmup/run", post(api_warmup_run))
            .route("/api/update/status", get(api_update_status))
            .route("/api/update/check", post(api_update_check))
            .route("/api/update/install", post(api_update_install))
            .route("/api/migrate", post(api_migrate))
            .route("/api/refresh_quotas", post(api_refresh_quotas))
            .route("/api/agy/locks", get(api_locks))
            .route("/api/agy/instances", get(api_instances))
            .route("/api/agy/switch", post(api_switch_account))
            .route("/api/agy/cli", get(api_cli_status))
            .route("/api/agy/cli/switch", post(api_cli_switch))
            .route("/api/agy/cli/shared-server", post(api_cli_shared_server))
            .route("/api/switch_events", get(api_switch_events))
            .route("/api/agy/launch", post(api_launch_slot))
            .route("/api/slots/new-window", post(api_open_same_account_window))
            .route("/api/conversations/sources", get(api_list_conversation_sources))
            .route("/api/conversations/migrate", post(api_migrate_conversations))
            .route("/api/cli/slots", get(api_list_cli_slots))
            .route("/api/cli/slot", post(api_prepare_cli_slot))
            .route("/api/orca/accounts", get(api_orca_accounts))
            .route("/api/orca/sync", post(api_orca_sync))
            .route("/api/orca/open-panel", post(api_orca_open_panel))
            .route("/api/usage/summary", get(api_usage))
            .route("/api/usage/requests", get(api_requests))
            .route("/api/usage/cycles", get(api_usage_cycles))
            .route("/api/usage/reset-marker", post(api_usage_add_reset_marker))
            .route("/api/usage/reset-marker/delete", post(api_usage_delete_reset_marker))
            .route("/api/import_history", post(api_import_history))
            .route("/api/totp", get(api_totp_list))
            .route("/api/totp/save", post(api_totp_save))
            .route("/api/totp/delete", post(api_totp_delete))
            .route("/api/totp/code", get(api_totp_code))
            .route("/api/totp/account", get(api_totp_account_get).post(api_totp_account_set))
            .route("/api/settings", get(api_settings_get).post(api_settings_set));


        let app = app
            // 家庭组治理、透明对账与 AI Agent 开放接口
            .route("/api/family/state", get(api_family_state))
            .route("/api/family/groups", post(api_family_create_group))
            .route("/api/family/invite/preview", post(api_family_preview_invite))
            .route("/api/family/join", post(api_family_join_group))
            .route("/api/family/sync", post(api_family_sync))
            .route("/api/family/board", get(api_family_board))
            .route("/api/family/report-preview", get(api_family_report_preview))
            .route("/api/family/invites", post(api_family_create_invite))
            .route("/api/family/rules", post(api_family_update_rules))
            .route("/api/family/webhook/test", post(api_family_test_webhook))
            .route("/api/family/member/update", post(api_family_update_member))
            .route("/api/family/group/remove", post(api_family_remove_group))
            .route("/api/family/local-options", post(api_family_local_options))
            .route(
                "/api/family/cloudflare/deploy",
                post(api_family_deploy_cloudflare),
            )
            .with_state(state)
            .merge(crate::family_server::build_embedded_family_router(true))
            .layer(CorsLayer::permissive());

        let addr = format!("127.0.0.1:{port}");
        // 热重启交接时允许短重试绑定（最长 3 秒），确保旧实例退出释放端口后新实例无缝接管
        let mut bound = None;
        for _ in 0..30 {
            match tokio::net::TcpListener::bind(&addr).await {
                Ok(l) => {
                    bound = Some(l);
                    break;
                }
                Err(_) => tokio::time::sleep(std::time::Duration::from_millis(100)).await,
            }
        }
        if let Some(listener) = bound {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    shutdown_for_serve.notified().await;
                })
                .await;
        }
    });
}
