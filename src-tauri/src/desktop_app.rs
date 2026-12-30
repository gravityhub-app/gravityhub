use crate::{build_export_accounts_json, import_pasted_accounts_core,
    cleanup_old_executables_in_dir, daemon, family_sync, google_api,
    http_bridge, instances, models, oauth_login, paths,
    peer_sync, sync_and_startup, totp_store, updater, usage_tracker, vault,
};

use crate::daemon::{max_healthy_model_count, score_account_with_baseline, SharedState};
use crate::models::{
    Account2FA, AccountRecord, AccountView, AppSettings, DashboardSnapshot, LocalSyncInfo,
    MigrationResult, PasteImportReport, UsageRequestItem, UsageSummary,
};
use chrono::Utc;
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicI64, Ordering},
    Arc, Mutex, OnceLock,
};
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    Emitter, Manager, PhysicalPosition, Position, Rect, Size, State, WindowEvent,
};

static LAST_TRAY_BLUR_MS: AtomicI64 = AtomicI64::new(0);
static INSTANCE_GUARD: OnceLock<Mutex<Option<SingleInstanceGuard>>> = OnceLock::new();

fn build_account_views(
    accounts: &[AccountRecord],
    insts: &[models::InstanceInfo],
) -> Vec<AccountView> {
    let mut active_map: HashMap<String, Vec<String>> = HashMap::new();
    for inst in insts {
        if inst.running {
            if let Some(ref em) = inst.email {
                active_map
                    .entry(em.trim().to_lowercase())
                    .or_default()
                    .push(inst.display_name.clone());
            }
        }
    }

    let max_models = max_healthy_model_count(accounts);
    let family_badges = family_sync::get_account_family_badges();
    let mut views: Vec<AccountView> = accounts
        .iter()
        .map(|a| {
            let em = a.email.trim().to_lowercase();
            let family_badge = family_badges.get(&em).cloned();
            AccountView {
                email: a.email.clone(),
                label: a.label.clone(),
                source: a.source.clone(),
                disabled: a.disabled,
                tos_status: a.tos_status.clone(),
                tos_reason: a.tos_reason.clone(),
                appeal_url: a.appeal_url.clone(),
                tos_checked_at: a.tos_checked_at,
                has_aicode_scope: a.has_aicode_scope,
                quota: a.quota.clone(),
                has_totp: a
                    .totp_secret
                    .as_deref()
                    .map(|s| !s.trim().is_empty())
                    .unwrap_or(false),
                added_at: a.added_at,
                active_in_slots: active_map.remove(&em).unwrap_or_default(),
                sort_score: score_account_with_baseline(a, max_models),
                proxy_url: a.proxy_url.clone(),
                family_badge,
            }
        })
        .collect();

    views.sort_by(|a, b| {
        b.sort_score
            .partial_cmp(&a.sort_score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.email.cmp(&b.email))
    });
    views
}

static AGY_CLI_STATUS_CACHE: once_cell::sync::Lazy<
    std::sync::Mutex<Option<(i64, models::AgyCliStatus)>>,
> = once_cell::sync::Lazy::new(|| std::sync::Mutex::new(None));

async fn get_cached_or_fresh_agy_cli_status(force_refresh: bool) -> models::AgyCliStatus {
    let now = Utc::now().timestamp();
    if !force_refresh {
        if let Ok(guard) = AGY_CLI_STATUS_CACHE.lock() {
            if let Some((ts, ref cached)) = *guard {
                if now.saturating_sub(ts) < 15 {
                    return cached.clone();
                }
            }
        }
    }
    let fresh = tokio::task::spawn_blocking(instances::collect_agy_cli_status)
        .await
        .unwrap_or_default();
    if let Ok(mut guard) = AGY_CLI_STATUS_CACHE.lock() {
        *guard = Some((now, fresh.clone()));
    }
    fresh
}

#[tauri::command]
async fn get_dashboard_snapshot(
    state: State<'_, Arc<SharedState>>,
    refresh_instances: Option<bool>,
) -> Result<DashboardSnapshot, String> {
    let settings = state.settings.lock().await.clone();
    let accounts = state.vault.lock().await.accounts.clone();
    // 默认读缓存毫秒级响应；前端显式切回窗口/手动刷新时传 refresh_instances=true 立刻走节流实扫
    let insts = if refresh_instances.unwrap_or(false) {
        let _ = daemon::trigger_foreground_stale_refresh_if_needed(state.inner().clone());
        daemon::refresh_instances_cache_throttled(state.inner(), 800).await
    } else {
        let cached = state.cached_instances.lock().await.clone();
        if cached.is_empty() {
            let st = state.inner().clone();
            tauri::async_runtime::spawn(async move {
                let _ = daemon::refresh_instances_cache(&st).await;
            });
        }
        cached
    };

    let views = build_account_views(&accounts, &insts);
    let last_sync = state.last_sync_event.lock().await.clone();
    let detected = paths::detect_antigravity_exe().map(|p| p.to_string_lossy().to_string());
    let bridge_url = format!("http://127.0.0.1:{}", settings.bridge_port);
    let weekly_warmup_runtime = daemon::build_weekly_warmup_runtime(state.inner()).await;
    let update_status = updater::get_cached_update_status(state.inner()).await;

    Ok(DashboardSnapshot {
        accounts: views,
        instances: insts,
        settings,
        antigravity_detected: detected,
        bridge_url,
        last_sync_event: last_sync,
        model_name_map: state.model_name_map.lock().await.clone(),
        weekly_warmup_runtime,
        app_version: updater::current_app_version().to_string(),
        update_status,
        agy_cli: get_cached_or_fresh_agy_cli_status(refresh_instances.unwrap_or(false)).await,
    })
}

#[tauri::command]
async fn trigger_weekly_warmup_now(
    state: State<'_, Arc<SharedState>>,
    email: Option<String>,
) -> Result<String, String> {
    daemon::run_single_weekly_warmup(state.inner(), email, false).await
}

#[tauri::command]
async fn migrate_legacy_accounts(
    state: State<'_, Arc<SharedState>>,
) -> Result<MigrationResult, String> {
    let res = vault::migrate_from_legacy_sources_with_revive(state.inner()).await?;
    if res.imported > 0 {
        let st = state.inner().clone();
        tauri::async_runtime::spawn(async move {
            let _ = daemon::refresh_instances_cache(&st).await;
        });
    }
    Ok(res)
}

#[tauri::command]
async fn add_account_manual(
    state: State<'_, Arc<SharedState>>,
    email: String,
    refresh_token: String,
    label: Option<String>,
) -> Result<String, String> {
    let hint = email.trim().to_lowercase();
    let rt = refresh_token.trim().to_string();
    if rt.is_empty() {
        return Err("请输入有效的 OAuth Refresh Token（以 1// 开头）".to_string());
    }
    let client = google_api::build_http_client();
    let rec = oauth_login::verify_refresh_token_and_build_record(
        &client,
        &rt,
        if hint.contains('@') { Some(hint) } else { None },
        label.filter(|s| !s.trim().is_empty()),
        None,
    )
    .await?;
    let verified_email = rec.email.clone();
    let tier = rec
        .quota
        .as_ref()
        .map(|q| q.plan_tier.clone())
        .unwrap_or_else(|| "FREE".to_string());
    {
        let mut guard = state.vault.lock().await;
        vault::clear_deleted_tombstone(&mut guard, &rec.email);
        vault::upsert_account(&mut guard, rec);
        vault::save_vault(&guard)?;
    }
    Ok(format!("已验证并保存账号 {verified_email} ({tier})"))
}


#[tauri::command]
async fn import_pasted_accounts(
    state: State<'_, Arc<SharedState>>,
    raw_text: String,
) -> Result<PasteImportReport, String> {
    import_pasted_accounts_core(state.inner(), &raw_text).await
}

#[tauri::command]
async fn remove_account(
    state: State<'_, Arc<SharedState>>,
    email: String,
) -> Result<String, String> {
    let em = email.trim().to_lowercase();
    let mut guard = state.vault.lock().await;
    vault::remove_account_with_tombstone(&mut guard, &em);
    vault::save_vault(&guard)?;
    Ok(format!("已永久移除账号 {em}（并同步标记防恢复）"))
}


#[tauri::command]
async fn export_accounts_json(
    state: State<'_, Arc<SharedState>>,
    email: Option<String>,
    only_healthy: Option<bool>,
    include_totp: Option<bool>,
) -> Result<String, String> {
    build_export_accounts_json(
        state.inner(),
        email.as_deref(),
        only_healthy.unwrap_or(true),
        include_totp.unwrap_or(false),
    )
    .await
}

#[tauri::command]
async fn save_json_export_file(filename: String, content: String) -> Result<String, String> {
    let safe_name: String = filename
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '@') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let final_name = if safe_name.is_empty() {
        format!(
            "gravityhub-accounts-{}.json",
            chrono::Local::now().format("%Y%m%d-%H%M%S")
        )
    } else if safe_name.ends_with(".json") {
        safe_name
    } else {
        format!("{safe_name}.json")
    };

    let downloads = dirs::download_dir().unwrap_or_else(|| paths::real_home_dir().join("Downloads"));
    std::fs::create_dir_all(&downloads).map_err(|e| format!("创建下载目录失败: {e}"))?;
    let target = downloads.join(&final_name);
    std::fs::write(&target, content.as_bytes()).map_err(|e| format!("写入 JSON 文件失败: {e}"))?;
    Ok(target.to_string_lossy().to_string())
}

#[tauri::command]
async fn refresh_all_quotas(
    state: State<'_, Arc<SharedState>>,
    active_only: Option<bool>,
) -> Result<String, String> {
    let only_active = active_only.unwrap_or(true);
    let (ok_cnt, err_cnt, skipped_cnt) =
        daemon::refresh_all_quotas_fast(state.inner().clone(), false, only_active).await;

    // Also refresh instance cache in parallel
    let st = state.inner().clone();
    tauri::async_runtime::spawn(async move {
        let _ = daemon::refresh_instances_cache(&st).await;
    });

    let scope = if only_active { "活跃号配额" } else { "全部正常号配额" };
    if skipped_cnt > 0 {
        Ok(format!(
            "{scope}刷新完成：成功 {ok_cnt} 个，失败 {err_cnt} 个（已跳过 {skipped_cnt} 个闲置/新鲜/待验证）"
        ))
    } else {
        Ok(format!("{scope}刷新完成：成功 {ok_cnt} 个，失败 {err_cnt} 个"))
    }
}

#[tauri::command]
async fn set_account_proxy(
    state: State<'_, Arc<SharedState>>,
    email: String,
    proxy_url: Option<String>,
) -> Result<Option<String>, String> {
    let target = email.trim().to_lowercase();
    if target.is_empty() {
        return Err("邮箱不能为空".to_string());
    }
    let normalized = google_api::normalize_proxy_url(proxy_url.as_deref())?;
    let mut guard = state.vault.lock().await;
    let slot = guard
        .accounts
        .iter_mut()
        .find(|a| a.email.trim().to_lowercase() == target)
        .ok_or_else(|| format!("账号库中未找到 {target}"))?;
    slot.proxy_url = normalized.clone();
    vault::save_vault(&guard)?;
    Ok(normalized)
}

#[tauri::command]
async fn test_account_proxy(proxy_url: Option<String>) -> Result<models::ProxyTestResult, String> {
    Ok(google_api::test_proxy_connectivity(proxy_url.as_deref()).await)
}

#[tauri::command]
async fn recheck_account_status(
    state: State<'_, Arc<SharedState>>,
    email: String,
) -> Result<String, String> {
    let (_, msg) = daemon::recheck_single_account(state.inner(), &email).await?;
    Ok(msg)
}

#[tauri::command]
async fn get_account_action_link(
    state: State<'_, Arc<SharedState>>,
    email: String,
    force_refresh: Option<bool>,
) -> Result<models::AccountActionLinkResult, String> {
    daemon::get_fresh_account_action_link(state.inner(), &email, force_refresh.unwrap_or(false))
        .await
}

#[tauri::command]
async fn get_batch_action_links(
    state: State<'_, Arc<SharedState>>,
    kind: Option<String>,
    force_refresh: Option<bool>,
) -> Result<models::BatchActionLinksResult, String> {
    daemon::get_fresh_action_links_batch(
        state.inner(),
        kind.as_deref().unwrap_or("all"),
        force_refresh.unwrap_or(false),
    )
    .await
}

#[tauri::command]
async fn probe_all_tos(state: State<'_, Arc<SharedState>>) -> Result<String, String> {
    if state.full_quota_refresh_lock.try_lock().is_err() {
        return Ok("已有配额或状态体检任务正在运行，请稍候完成后再试".to_string());
    }
    let (checked, err_cnt, skipped) =
        daemon::refresh_all_quotas_fast(state.inner().clone(), false, false).await;
    let banned = {
        let guard = state.vault.lock().await;
        guard
            .accounts
            .iter()
            .filter(|acc| {
                acc.tos_status == "tos_violation"
                    || acc.tos_status == "validation_required"
                    || acc.tos_status == "unsupported_location"
                    || acc.tos_status == "suspended"
                    || acc.tos_status == "auth_expired"
                    || acc.tos_status == "scope_outdated"
            })
            .count()
    };
    if skipped > 0 {
        Ok(format!(
            "只读状态体检完成：成功 {checked} 个，失败 {err_cnt} 个，跳过 {skipped} 个（缓存新鲜/退避/待验证），异常 {banned} 个"
        ))
    } else {
        Ok(format!(
            "只读状态体检完成：成功 {checked} 个，失败 {err_cnt} 个，异常 {banned} 个"
        ))
    }
}

#[tauri::command]
async fn list_conversation_sources(
    state: State<'_, Arc<SharedState>>,
) -> Result<Vec<instances::ConversationMigrationSource>, String> {
    let accounts = state.vault.lock().await.accounts.clone();
    tokio::task::spawn_blocking(move || instances::list_conversation_migration_sources(&accounts))
        .await
        .map_err(|e| format!("读取对话目录失败: {e}"))
}

#[tauri::command]
async fn migrate_slot_conversations(
    source_id: String,
    target_slot_id: String,
    rewrite_ids: Option<bool>,
) -> Result<instances::ConversationMigrationResult, String> {
    let do_rewrite = rewrite_ids.unwrap_or(true);
    tokio::task::spawn_blocking(move || {
        instances::migrate_conversations_one_way(&source_id, &target_slot_id, do_rewrite)
    })
    .await
    .map_err(|e| format!("迁移对话任务异常: {e}"))?
}

#[tauri::command]
async fn switch_agy_cli_account(
    state: State<'_, Arc<SharedState>>,
    email: String,
    restart_conversation_id: Option<String>,
) -> Result<String, String> {
    daemon::collect_usage_incremental_now(state.inner(), 0).await;
    instances::switch_agy_cli_account(&state, &email, restart_conversation_id.as_deref()).await
}

#[tauri::command]
async fn set_agy_shared_server_env(enabled: bool) -> Result<String, String> {
    tokio::task::spawn_blocking(move || instances::set_agy_shared_server_env(enabled))
        .await
        .map_err(|e| format!("后台任务异常: {e}"))?
}

#[tauri::command]
async fn switch_slot_account(
    state: State<'_, Arc<SharedState>>,
    slot_id: String,
    email: String,
    restart_primary: Option<bool>,
) -> Result<String, String> {
    let em = email.trim().to_lowercase();
    let exe_override = state.settings.lock().await.antigravity_path_override.clone();
    let mut acc = {
        let guard = state.vault.lock().await;
        guard
            .accounts
            .iter()
            .find(|a| a.email.trim().to_lowercase() == em)
            .cloned()
            .ok_or_else(|| format!("账号库中未找到 {em}"))?
    };
    let from_email = {
        let cached = state.cached_instances.lock().await;
        cached
            .iter()
            .find(|i| i.slot_id == slot_id)
            .and_then(|i| i.email.clone())
            .unwrap_or_default()
    };
    let target_tier = acc
        .quota
        .as_ref()
        .map(|q| q.plan_tier.clone())
        .unwrap_or_default();
    let should_restart = restart_primary.unwrap_or(true);
    // Lock current session attribution right before switching accounts so accounting stays exact even when dormant.
    daemon::collect_usage_incremental_now(state.inner(), 0).await;
    daemon::mark_slot_switch_started(state.inner(), &slot_id).await;
    let outcome = match instances::switch_slot_account_verified(
        &slot_id,
        &mut acc,
        should_restart,
        exe_override.as_deref(),
    )
    .await
    {
        Ok(out) => {
            let s_slot = slot_id.clone();
            let s_from = from_email.clone();
            let s_to = em.clone();
            let s_tier = target_tier.clone();
            let s_reason = out.message.clone();
            let s_verified = out.verified;
            let s_outcome = if out.verified { "ok" } else { "unverified" };
            let _ = tokio::task::spawn_blocking(move || {
                let _ = usage_tracker::record_switch_event(
                    &s_slot,
                    &s_from,
                    &s_to,
                    "manual_ui",
                    &s_tier,
                    None,
                    None,
                    s_verified,
                    s_outcome,
                    &s_reason,
                );
            })
            .await;
            out
        }
        Err(e) => {
            if acc.tos_status == "scope_outdated" || acc.has_aicode_scope == Some(false) {
                let mut guard = state.vault.lock().await;
                vault::upsert_account(&mut guard, acc);
                let _ = vault::save_vault(&guard);
                drop(guard);
                crate::runtime::emit_event(state.inner(), "instances-changed", ());
            }
            let s_slot = slot_id.clone();
            let s_from = from_email.clone();
            let s_to = em.clone();
            let s_tier = target_tier.clone();
            let s_reason = e.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let _ = usage_tracker::record_switch_event(
                    &s_slot,
                    &s_from,
                    &s_to,
                    "manual_ui",
                    &s_tier,
                    None,
                    None,
                    false,
                    "failed",
                    &s_reason,
                );
            })
            .await;
            return Err(e);
        }
    };
    {
        let mut guard = state.vault.lock().await;
        vault::upsert_account(&mut guard, acc);
        let _ = vault::save_vault(&guard);
    }
    daemon::mark_slot_switch_finished(
        state.inner(),
        &slot_id,
        if outcome.verified || !should_restart {
            Some(em.as_str())
        } else {
            None
        },
    )
    .await;
    // Immediately refresh cached_instances so UI reflects the switched account right away
    let _ = daemon::refresh_instances_cache(state.inner()).await;
    Ok(outcome.message)
}

#[tauri::command]
async fn get_switch_events(limit: Option<usize>) -> Result<Vec<models::SwitchEvent>, String> {
    let lim = limit.unwrap_or(40).clamp(1, 200);
    tokio::task::spawn_blocking(move || usage_tracker::query_switch_events(lim))
        .await
        .map_err(|e| format!("查询切号审计记录失败: {e}"))?
}

#[tauri::command]
async fn open_same_account_window(
    state: State<'_, Arc<SharedState>>,
    slot_id: String,
) -> Result<String, String> {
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
    instances::open_same_account_window(&slot_id, exe_override.as_deref(), proxy_url.as_deref())
}

#[tauri::command]
async fn launch_slot_window(
    state: State<'_, Arc<SharedState>>,
    app: tauri::AppHandle,
    email: String,
    force: Option<bool>,
) -> Result<String, String> {
    // 串行化保护，防止快速双击「新开窗口」并发算出同一个槽位或连弹 2 个窗口
    let _launch_guard = state.launch_slot_lock.lock().await;
    let em = email.trim().to_lowercase();
    let exe_override = state.settings.lock().await.antigravity_path_override.clone();
    let mut acc = {
        let guard = state.vault.lock().await;
        guard
            .accounts
            .iter()
            .find(|a| a.email.trim().to_lowercase() == em)
            .cloned()
            .ok_or_else(|| format!("账号库中未找到 {em}"))?
    };
    instances::check_launch_restriction(&acc, force.unwrap_or(false))?;
    let msg = match instances::launch_new_slot(&mut acc, exe_override.as_deref()).await {
        Ok(m) => m,
        Err(e) => {
            if acc.tos_status == "scope_outdated" || acc.has_aicode_scope == Some(false) {
                let mut guard = state.vault.lock().await;
                vault::upsert_account(&mut guard, acc);
                let _ = vault::save_vault(&guard);
                drop(guard);
                crate::runtime::emit_event(state.inner(), "instances-changed", ());
            }
            return Err(e);
        }
    };
    {
        let mut guard = state.vault.lock().await;
        vault::upsert_account(&mut guard, acc);
        let _ = vault::save_vault(&guard);
    }
    let refreshed = daemon::refresh_instances_cache(state.inner()).await;
    let running_count = refreshed.iter().filter(|i| i.running).count();
    let final_msg = if running_count > 2 {
        format!(
            "{msg}（提醒：当前已同时运行 {running_count} 个桌面窗口，日常建议控制在 2 个以内以降低多账号池化风控风险）"
        )
    } else {
        msg
    };
    let st = state.inner().clone();
    tauri::async_runtime::spawn(async move {
        update_tray_tooltip(&app, &st).await;
    });
    Ok(final_msg)
}

#[tauri::command]
async fn focus_instance(pid: u32) -> Result<(), String> {
    instances::focus_window_by_pid(pid)
}

#[tauri::command]
async fn close_instance(
    state: State<'_, Arc<SharedState>>,
    app: tauri::AppHandle,
    slot_id: String,
    pid: u32,
) -> Result<(), String> {
    let slot_owned = slot_id.clone();
    tokio::task::spawn_blocking(move || instances::close_slot_window(&slot_owned, pid))
        .await
        .map_err(|e| format!("关闭窗口任务失败: {e}"))??;
    // 关闭并确认退出后立即刷新实例缓存与托盘提示，彻底消灭关闭后界面滞留 2 个窗口的问题
    let _ = daemon::refresh_instances_cache(state.inner()).await;
    let st = state.inner().clone();
    tauri::async_runtime::spawn(async move {
        update_tray_tooltip(&app, &st).await;
    });
    Ok(())
}

#[tauri::command]
async fn sync_primary_layout() -> Result<String, String> {
    tokio::task::spawn_blocking(instances::sync_primary_layout_all)
        .await
        .map_err(|e| format!("同步主窗布局失败: {e}"))?
}

#[tauri::command]
async fn get_oauth_login_link() -> Result<oauth_login::PreparedOAuthLink, String> {
    oauth_login::build_copyable_oauth_link()
}

#[tauri::command]
async fn complete_oauth_callback_url(
    state: State<'_, Arc<SharedState>>,
    callback_url: String,
) -> Result<String, String> {
    let rec = oauth_login::complete_oauth_from_callback_url(&callback_url).await?;
    let msg = instances::format_restricted_oauth_message("已通过回调链接完成授权并保存账号", &rec);
    {
        let mut guard = state.vault.lock().await;
        vault::clear_deleted_tombstone(&mut guard, &rec.email);
        vault::upsert_account(&mut guard, rec);
        vault::save_vault(&guard)?;
    }
    Ok(msg)
}

#[tauri::command]
async fn list_standalone_totps() -> Result<Vec<totp_store::StandaloneTotpItem>, String> {
    tokio::task::spawn_blocking(totp_store::list_items)
        .await
        .map_err(|e| format!("读取 2FA 列表失败: {e}"))?
}

#[tauri::command]
async fn save_standalone_totp(
    name: String,
    issuer: String,
    secret: String,
    backup_codes: String,
) -> Result<totp_store::StandaloneTotpItem, String> {
    tokio::task::spawn_blocking(move || totp_store::add_or_update_item(name, issuer, secret, backup_codes))
        .await
        .map_err(|e| format!("保存 2FA 失败: {e}"))?
}

#[tauri::command]
async fn delete_standalone_totp(id: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || totp_store::delete_item(&id))
        .await
        .map_err(|e| format!("删除 2FA 失败: {e}"))?
}

#[tauri::command]
async fn oauth_login_account(state: State<'_, Arc<SharedState>>) -> Result<String, String> {
    let rec = oauth_login::login_google_account_via_browser().await?;
    let msg = instances::format_restricted_oauth_message("已通过浏览器授权登录并保存账号", &rec);
    {
        let mut guard = state.vault.lock().await;
        vault::clear_deleted_tombstone(&mut guard, &rec.email);
        vault::upsert_account(&mut guard, rec);
        vault::save_vault(&guard)?;
    }
    Ok(msg)
}

#[tauri::command]
async fn sync_ssh_accounts(state: State<'_, Arc<SharedState>>) -> Result<String, String> {
    let ssh_cfg = state.settings.lock().await.ssh_sync.clone();
    let mut local_vault = state.vault.lock().await.clone();
    let (msg, updated_vault) = tokio::task::spawn_blocking(move || {
        let msg = sync_and_startup::run_ssh_bidirectional_sync(&ssh_cfg, &mut local_vault)?;
        Ok::<(String, vault::VaultData), String>((msg, local_vault))
    })
    .await
    .map_err(|e| format!("执行同步任务失败: {e}"))??;
    {
        let mut guard = state.vault.lock().await;
        *guard = updated_vault;
        vault::save_vault(&guard)?;
    }
    Ok(msg)
}

#[tauri::command]
async fn get_local_sync_info(state: State<'_, Arc<SharedState>>) -> Result<LocalSyncInfo, String> {
    Ok(peer_sync::get_local_sync_info(state.inner()).await)
}

#[tauri::command]
async fn regenerate_sync_code(state: State<'_, Arc<SharedState>>) -> Result<LocalSyncInfo, String> {
    {
        let mut settings = state.settings.lock().await;
        settings.peer_sync.local_sync_code = peer_sync::generate_sync_code();
        vault::save_settings(&settings)?;
    }
    Ok(peer_sync::get_local_sync_info(state.inner()).await)
}

#[tauri::command]
async fn run_peer_sync(
    state: State<'_, Arc<SharedState>>,
    force_full_usage: Option<bool>,
) -> Result<String, String> {
    peer_sync::run_peer_bidirectional_sync(state.inner(), force_full_usage.unwrap_or(false)).await
}

#[tauri::command]
async fn get_account_2fa(
    state: State<'_, Arc<SharedState>>,
    email: String,
) -> Result<Account2FA, String> {
    let em = email.trim().to_lowercase();
    let guard = state.vault.lock().await;
    let acc = guard
        .accounts
        .iter()
        .find(|a| a.email.trim().to_lowercase() == em)
        .ok_or_else(|| format!("账号库中未找到 {em}"))?;
    Ok(Account2FA {
        email: acc.email.clone(),
        totp_secret: acc.totp_secret.clone().unwrap_or_default(),
        backup_codes: acc.backup_codes.clone().unwrap_or_default(),
    })
}

#[tauri::command]
async fn save_account_2fa(
    state: State<'_, Arc<SharedState>>,
    email: String,
    totp_secret: String,
    backup_codes: String,
) -> Result<String, String> {
    let em = email.trim().to_lowercase();
    let mut guard = state.vault.lock().await;
    let acc = guard
        .accounts
        .iter_mut()
        .find(|a| a.email.trim().to_lowercase() == em)
        .ok_or_else(|| format!("账号库中未找到 {em}"))?;
    let sec = totp_secret.trim().to_string();
    let codes = backup_codes.trim().to_string();
    acc.totp_secret = if sec.is_empty() { None } else { Some(sec) };
    acc.backup_codes = if codes.is_empty() { None } else { Some(codes) };
    vault::save_vault(&guard)?;
    Ok(format!("已加密保存 {em} 的 2FA 凭证"))
}

#[tauri::command]
async fn import_agentusage_history(db_path: String) -> Result<String, String> {
    let trimmed = db_path.trim().to_string();
    if trimmed.is_empty() {
        return Err("请填写历史用量数据库 (usage.db) 路径".to_string());
    }
    let p = std::path::PathBuf::from(trimmed);
    let inserted = tokio::task::spawn_blocking(move || usage_tracker::import_from_agentusage_db(&p))
        .await
        .map_err(|e| format!("导入任务失败: {e}"))??;
    Ok(format!("历史用量导入完成：新增 {inserted} 条 Antigravity 记录"))
}

#[tauri::command]
async fn update_settings(
    state: State<'_, Arc<SharedState>>,
    mut settings: AppSettings,
) -> Result<AppSettings, String> {
    let (prev_startup, prev_desired_primary, prev_last_checked) = {
        let cur = state.settings.lock().await;
        (
            cur.launch_on_startup,
            cur.desired_primary_email.clone(),
            cur.update.last_checked_at,
        )
    };
    if settings.desired_primary_email.is_none() {
        settings.desired_primary_email = prev_desired_primary;
    }
    if settings.update.last_checked_at.is_none() {
        settings.update.last_checked_at = prev_last_checked;
    }
    if prev_startup != settings.launch_on_startup {
        sync_and_startup::apply_launch_on_startup(settings.launch_on_startup)?;
    }
    vault::save_settings_explicit(&settings)?;
    google_api::invalidate_oauth_credentials_cache();
    if !settings.weekly_warmup.enabled {
        *state.next_warmup_slot.lock().await = None;
    }
    *state.settings.lock().await = settings.clone();
    Ok(settings)
}

#[tauri::command]
async fn get_update_status(
    state: State<'_, Arc<SharedState>>,
) -> Result<models::UpdateStatus, String> {
    Ok(updater::get_cached_update_status(state.inner()).await)
}

#[tauri::command]
async fn check_for_updates(
    state: State<'_, Arc<SharedState>>,
    manifest_url: Option<String>,
) -> Result<models::UpdateStatus, String> {
    updater::check_for_updates(state.inner(), manifest_url).await
}

#[tauri::command]
async fn install_latest_update(
    state: State<'_, Arc<SharedState>>,
) -> Result<String, String> {
    updater::download_and_install_update(state.inner(), false).await
}

#[tauri::command]
async fn get_usage_summary(
    state: State<'_, Arc<SharedState>>,
    range_days: i64,
    refresh: bool,
    day: Option<String>,
    start_ts: Option<i64>,
    end_ts: Option<i64>,
    account: Option<String>,
) -> Result<UsageSummary, String> {
    if refresh {
        let mmap = state.model_name_map.lock().await.clone();
        let primary = instances::read_slot_email_from_file("primary");
        let _ = tokio::task::spawn_blocking(move || {
            usage_tracker::collect_official_usage(primary.as_deref(), &mmap)
        })
        .await;
    }
    let filter = usage_tracker::UsageSummaryFilter {
        range_days,
        day,
        start_ts,
        end_ts,
        account,
    };
    tokio::task::spawn_blocking(move || usage_tracker::query_usage_summary_filtered(filter))
        .await
        .map_err(|e| format!("查询用量失败: {e}"))?
}

#[tauri::command]
async fn get_usage_requests(
    limit: usize,
    model_filter: Option<String>,
    search: Option<String>,
    day: Option<String>,
    start_ts: Option<i64>,
    end_ts: Option<i64>,
    account: Option<String>,
) -> Result<Vec<UsageRequestItem>, String> {
    let filter = usage_tracker::UsageRequestsFilter {
        limit,
        model_filter,
        search,
        day,
        start_ts,
        end_ts,
        account,
    };
    // Instant indexed SQLite read (<3ms); background daemon performs mtime-incremental collection every 10s
    tokio::task::spawn_blocking(move || usage_tracker::query_usage_requests_filtered(filter))
        .await
        .map_err(|e| format!("查询请求记录失败: {e}"))?
}

#[tauri::command]
async fn get_reset_cycle_report(
    state: State<'_, Arc<SharedState>>,
    mode: Option<String>,
    cycle_id: Option<String>,
    refresh: Option<bool>,
) -> Result<models::ResetCycleReport, String> {
    if refresh.unwrap_or(false) {
        let mmap = state.model_name_map.lock().await.clone();
        let primary = instances::read_slot_email_from_file("primary");
        let _ = tokio::task::spawn_blocking(move || {
            usage_tracker::collect_official_usage(primary.as_deref(), &mmap)
        })
        .await;
    }
    let accounts = state.vault.lock().await.accounts.clone();
    let mode_s = mode.unwrap_or_else(|| "per_account".to_string());
    tokio::task::spawn_blocking(move || {
        usage_tracker::query_reset_cycle_report(&accounts, &mode_s, cycle_id.as_deref())
    })
    .await
    .map_err(|e| format!("查询重置周期统计失败: {e}"))?
}

#[tauri::command]
async fn add_quota_reset_marker(
    scope: String,
    account: Option<String>,
    reset_ts: Option<i64>,
    note: Option<String>,
) -> Result<models::QuotaResetEventRecord, String> {
    tokio::task::spawn_blocking(move || {
        usage_tracker::add_quota_reset_marker(
            &scope,
            account.as_deref(),
            reset_ts,
            note.as_deref(),
        )
    })
    .await
    .map_err(|e| format!("添加重置起点失败: {e}"))?
}

#[tauri::command]
async fn delete_quota_reset_marker(id: i64) -> Result<bool, String> {
    tokio::task::spawn_blocking(move || usage_tracker::delete_quota_reset_marker(id))
        .await
        .map_err(|e| format!("删除重置起点失败: {e}"))?
}

pub(crate) fn reveal_main_window(app: &tauri::AppHandle) {
    if let Some(st) = app.try_state::<Arc<SharedState>>() {
        st.main_window_visible.store(true, Ordering::Relaxed);
        let st_clone = st.inner().clone();
        let _ = daemon::trigger_foreground_stale_refresh_if_needed(st_clone.clone());
        tauri::async_runtime::spawn(async move {
            let _ = daemon::refresh_instances_cache_throttled(&st_clone, 1200).await;
        });
    }
    let h = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(p) = h.get_webview_window("tray-popover") {
            let _ = p.hide();
        }
        if let Some(w) = h.get_webview_window("main") {
            let _ = w.unminimize();
            let _ = w.show();
            let _ = w.set_always_on_top(true);
            let _ = w.set_always_on_top(false);
            let _ = w.set_focus();
        }
    });
}

fn position_tray_popover(w: &tauri::WebviewWindow, click_rect: Option<Rect>) {
    let win_size = w
        .outer_size()
        .unwrap_or(tauri::PhysicalSize::new(356, 500));
    let win_w = win_size.width as i32;
    let win_h = win_size.height as i32;

    let monitor = w
        .current_monitor()
        .ok()
        .flatten()
        .or_else(|| w.primary_monitor().ok().flatten());

    let (mon_x, mon_y, mon_w, mon_h, scale) = if let Some(m) = monitor {
        let pos = m.position();
        let sz = m.size();
        (pos.x, pos.y, sz.width as i32, sz.height as i32, m.scale_factor())
    } else {
        (0, 0, 1920, 1080, 1.0)
    };
    let margin = (10.0 * scale).round() as i32;
    let gap = (8.0 * scale).round() as i32;

    let (mut x, mut y) = if let Some(rect) = click_rect {
        let (rx, ry) = match rect.position {
            Position::Physical(p) => (p.x, p.y),
            Position::Logical(p) => ((p.x * scale).round() as i32, (p.y * scale).round() as i32),
        };
        let (rw, rh) = match rect.size {
            Size::Physical(s) => (s.width as i32, s.height as i32),
            Size::Logical(s) => ((s.width * scale).round() as i32, (s.height * scale).round() as i32),
        };
        let cx = rx + rw / 2 - win_w / 2;
        let is_bottom_taskbar = (ry - mon_y) > (mon_h / 2);
        let cy = if is_bottom_taskbar {
            ry - win_h - gap
        } else {
            ry + rh + gap
        };
        (cx, cy)
    } else {
        #[cfg(target_os = "macos")]
        {
            (mon_x + mon_w - win_w - margin, mon_y + (34.0 * scale).round() as i32)
        }
        #[cfg(not(target_os = "macos"))]
        {
            (
                mon_x + mon_w - win_w - margin,
                mon_y + mon_h - win_h - (56.0 * scale).round() as i32,
            )
        }
    };

    let min_x = mon_x + margin;
    let max_x = (mon_x + mon_w - win_w - margin).max(min_x);
    let min_y = mon_y + margin;
    let max_y = (mon_y + mon_h - win_h - margin).max(min_y);
    x = x.clamp(min_x, max_x);
    y = y.clamp(min_y, max_y);

    let _ = w.set_position(Position::Physical(PhysicalPosition::new(x, y)));
}

pub(crate) fn toggle_tray_popover(app: &tauri::AppHandle, click_rect: Option<Rect>) {
    let Some(w) = app.get_webview_window("tray-popover") else {
        reveal_main_window(app);
        return;
    };
    if w.is_visible().unwrap_or(false) {
        let _ = w.hide();
        return;
    }
    let now_ms = Utc::now().timestamp_millis();
    let last_blur = LAST_TRAY_BLUR_MS.load(Ordering::Relaxed);
    if click_rect.is_some() && (now_ms - last_blur).abs() < 260 {
        return;
    }
    position_tray_popover(&w, click_rect);
    let _ = w.unminimize();
    let _ = w.show();
    let _ = w.set_always_on_top(true);
    let _ = w.set_focus();
    let _ = app.emit_to("tray-popover", "tray-popover-shown", ());
    if let Some(st) = app.try_state::<Arc<SharedState>>() {
        let st_clone = st.inner().clone();
        daemon::trigger_interactive_wakeup_if_needed(st_clone.clone());
        tauri::async_runtime::spawn(async move {
            let _ = daemon::refresh_instances_cache_throttled(&st_clone, 1200).await;
        });
    }
}

fn clamp_utf16_tooltip(s: &str, max_units: usize) -> String {
    let mut out = String::new();
    let mut units = 0usize;
    for ch in s.chars() {
        let len = ch.len_utf16();
        if units + len > max_units {
            break;
        }
        out.push(ch);
        units += len;
    }
    out
}

async fn build_tray_tooltip_text(state: &Arc<SharedState>) -> String {
    let insts = state.cached_instances.lock().await.clone();
    let running_count = insts.iter().filter(|i| i.running).count();
    let primary_email = insts
        .iter()
        .find(|i| i.is_primary)
        .and_then(|i| i.email.clone())
        .or_else(|| instances::read_slot_email_from_file("primary"));

    let active_acc = {
        let vault = state.vault.lock().await;
        if let Some(ref em) = primary_email {
            vault
                .accounts
                .iter()
                .find(|a| a.email.eq_ignore_ascii_case(em))
                .cloned()
        } else {
            vault
                .accounts
                .iter()
                .find(|a| a.is_schedulable())
                .cloned()
        }
    };

    let today = tokio::task::spawn_blocking(|| usage_tracker::query_usage_summary(1))
        .await
        .ok()
        .and_then(|r| r.ok());

    let mut lines: Vec<String> = Vec::with_capacity(4);
    lines.push(if running_count > 0 {
        format!("GravityHub · {} 窗运行中", running_count)
    } else {
        "GravityHub · 后台待机".to_string()
    });

    if let Some(acc) = active_acc {
        let name = acc
            .email
            .split('@')
            .next()
            .unwrap_or(&acc.email)
            .chars()
            .take(18)
            .collect::<String>();
        let tier = acc
            .quota
            .as_ref()
            .map(|q| models::format_plan_tier_label(&q.plan_tier))
            .unwrap_or_else(|| "Free".to_string());
        lines.push(format!("主窗: {} ({})", name, tier));
        if let Some(q) = acc.quota {
            let mut parts: Vec<String> = Vec::new();
            if !q.pools.is_empty() {
                for p in q.pools.iter().take(3) {
                    let short_n = p.name.split('/').next().unwrap_or(&p.name);
                    parts.push(format!("{} {} {}%", short_n, p.window_label, p.remaining_pct.round() as i64));
                }
            } else {
                if q.five_hour.status != "unknown" {
                    parts.push(format!("5h {}%", q.five_hour.remaining_pct.round() as i64));
                }
                if q.seven_day.status != "unknown" {
                    parts.push(format!("7d {}%", q.seven_day.remaining_pct.round() as i64));
                }
                if q.claude.status != "unknown" {
                    parts.push(format!("Claude {}%", q.claude.remaining_pct.round() as i64));
                }
            }
            if !parts.is_empty() {
                lines.push(parts.join(" · "));
            }
        }
    } else {
        lines.push("主窗: 暂无已连接账号".to_string());
    }

    if let Some(u) = today {
        lines.push(format!("今日 {} 次 · ${:.2}", u.total_requests, u.total_cost_usd));
    }

    // Windows NOTIFYICONDATAW.szTip hard limit is 127 UTF-16 code units (+ NUL)
    clamp_utf16_tooltip(&lines.join("\n"), 124)
}

async fn update_tray_tooltip(app: &tauri::AppHandle, state: &Arc<SharedState>) {
    let text = build_tray_tooltip_text(state).await;
    let h = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(tray) = h.tray_by_id("main-tray") {
            let _ = tray.set_tooltip(Some(text));
        }
    });
}

pub(crate) fn release_single_instance_guard() {
    if let Some(slot) = INSTANCE_GUARD.get() {
        if let Ok(mut guard) = slot.lock() {
            let _ = guard.take();
        }
    }
}

pub(crate) fn graceful_quit_app(app: &tauri::AppHandle) {
    // 严格派发至主线程执行 AppKit / Win32 托盘卸载与退出，彻底杜绝 macOS 后台线程卸载 NSStatusItem 触发 SIGTRAP 崩溃报告
    let h = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(p) = h.get_webview_window("tray-popover") {
            let _ = p.hide();
        }
        if let Some(w) = h.get_webview_window("main") {
            let _ = w.hide();
        }
        if let Some(tray) = h.remove_tray_by_id("main-tray") {
            drop(tray);
        }
        release_single_instance_guard();
        h.exit(0);
    });
}

pub(crate) fn execute_main_thread_relaunch(
    app: &tauri::AppHandle,
    launch_exe: std::path::PathBuf,
    background: bool,
) {
    let h = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(p) = h.get_webview_window("tray-popover") {
            let _ = p.hide();
        }
        if let Some(w) = h.get_webview_window("main") {
            let _ = w.hide();
        }
        if let Some(tray) = h.remove_tray_by_id("main-tray") {
            drop(tray);
        }
        release_single_instance_guard();

        let mut cmd = std::process::Command::new(&launch_exe);
        cmd.arg("--relaunch");
        if background {
            cmd.arg("--background");
        }
        let _ = cmd.spawn();
        h.exit(0);
    });
}

#[tauri::command]
fn open_main_window(app: tauri::AppHandle) {
    reveal_main_window(&app);
}

#[tauri::command]
fn quit_app(app: tauri::AppHandle) {
    graceful_quit_app(&app);
}

/// OS-level atomic single-instance lock (0ms race window) so rapid double-clicks
/// or overlapping launches can NEVER spawn duplicate processes or duplicate tray icons.
struct SingleInstanceGuard {
    #[cfg(target_os = "windows")]
    handle: windows_sys::Win32::Foundation::HANDLE,
    #[cfg(not(target_os = "windows"))]
    _file: std::fs::File,
}

// Windows HANDLE / Unix File 均为进程级内核句柄，跨线程安全释放
unsafe impl Send for SingleInstanceGuard {}

impl SingleInstanceGuard {
    #[cfg(target_os = "windows")]
    fn acquire() -> Option<Self> {
        use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
        use windows_sys::Win32::System::Threading::CreateMutexW;

        let name: Vec<u16> = "Local\\GravityHubSingleInstanceMutex\0"
            .encode_utf16()
            .collect();
        unsafe {
            let h = CreateMutexW(std::ptr::null(), 1, name.as_ptr());
            if h.is_null() {
                return None;
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(h);
                return None;
            }
            Some(Self { handle: h })
        }
    }

    #[cfg(not(target_os = "windows"))]
    fn acquire() -> Option<Self> {
        use std::os::unix::io::AsRawFd;
        extern "C" {
            fn flock(fd: i32, operation: i32) -> i32;
        }
        const LOCK_EX: i32 = 2;
        const LOCK_NB: i32 = 4;

        let dir = paths::gravityhub_dir();
        let _ = std::fs::create_dir_all(&dir);
        let lock_path = dir.join(".instance.lock");
        let file = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(lock_path)
            .ok()?;
        let rc = unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) };
        if rc != 0 {
            return None;
        }
        Some(Self { _file: file })
    }
}

#[cfg(target_os = "windows")]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

/// Fast single-instance guard via local HTTP bridge:
/// - If launched normally while an instance is already running (even hidden in tray),
///   wakes and brings the existing window to foreground immediately and returns `true`.
/// - If launched with `--background` while already running, exits silently and returns `true`.
fn try_wake_existing_instance(bridge_port: u16, start_hidden: bool) -> bool {
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpStream};
    use std::time::Duration;

    let addr: SocketAddr = match format!("127.0.0.1:{bridge_port}").parse() {
        Ok(a) => a,
        Err(_) => return false,
    };
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(250)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(400)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(400)));
    let req = if start_hidden {
        format!("GET /api/health HTTP/1.1\r\nHost: 127.0.0.1:{bridge_port}\r\nConnection: close\r\n\r\n")
    } else {
        format!("POST /api/window/show HTTP/1.1\r\nHost: 127.0.0.1:{bridge_port}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
    };
    if stream.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut buf = [0u8; 128];
    let n = stream.read(&mut buf).unwrap_or(0);
    let head = String::from_utf8_lossy(&buf[..n]);
    head.contains("200 OK")
}

// ---------------------------------------------------------------------------
// Gemini 双协议网关与 18 款 Agent 托管 Tauri Commands
// ---------------------------------------------------------------------------


#[tauri::command]
async fn get_family_state(state: State<'_, Arc<SharedState>>) -> Result<serde_json::Value, String> {
    let cfg = family_sync::load_family_config();
    let bridge_port = state.settings.lock().await.bridge_port;
    let sync_port = state.settings.lock().await.peer_sync.listen_port;
    let local_info = peer_sync::get_local_sync_info(state.inner()).await;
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
    let sanitized_groups: Vec<serde_json::Value> = cfg
        .groups
        .iter()
        .map(|g| {
            let mut v = serde_json::to_value(g).unwrap_or_else(|_| serde_json::json!({}));
            if let Some(obj) = v.as_object_mut() {
                let preview = if g.member_token.len() > 10 {
                    format!("{}…", &g.member_token[..10])
                } else {
                    "***".to_string()
                };
                obj.insert("member_token".to_string(), serde_json::json!(preview));
            }
            v
        })
        .collect();
    let primary_group = cfg
        .groups
        .iter()
        .find(|g| g.role == "manager")
        .or_else(|| cfg.groups.first());
    let agent_prompt = family_sync::build_agent_config_prompt(bridge_port, primary_group);
    let badges = family_sync::get_account_family_badges();
    Ok(serde_json::json!({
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

#[tauri::command]
async fn create_family_group(
    state: State<'_, Arc<SharedState>>,
    input: family_sync::CreateFamilyGroupInput,
) -> Result<serde_json::Value, String> {
    let p = family_sync::create_family_group(state.inner(), input).await?;
    Ok(serde_json::json!({ "ok": true, "group_id": p.group_id, "member_id": p.member_id, "group_name": p.group_name, "role": p.role }))
}

#[tauri::command]
async fn preview_family_invite(
    state: State<'_, Arc<SharedState>>,
    invite_code: String,
) -> Result<family_sync::DecodedInvitePreview, String> {
    let accounts = state.vault.lock().await.accounts.clone();
    family_sync::decode_and_match_invite(&invite_code, &accounts)
}

#[tauri::command]
async fn join_family_group(
    state: State<'_, Arc<SharedState>>,
    input: family_sync::JoinFamilyGroupInput,
) -> Result<serde_json::Value, String> {
    let p = family_sync::join_family_group(state.inner(), input).await?;
    Ok(serde_json::json!({ "ok": true, "group_id": p.group_id, "member_id": p.member_id, "group_name": p.group_name, "role": p.role }))
}

#[tauri::command]
async fn sync_family_group(
    state: State<'_, Arc<SharedState>>,
    group_id: String,
    member_id: Option<String>,
) -> Result<serde_json::Value, String> {
    family_sync::sync_group_now_for_profile(state.inner(), &group_id, member_id.as_deref()).await
}

#[tauri::command]
async fn get_family_board_cached(
    group_id: String,
    member_id: Option<String>,
) -> Option<serde_json::Value> {
    family_sync::get_cached_board_for_profile(&group_id, member_id.as_deref())
}

#[tauri::command]
async fn get_family_report_preview(
    state: State<'_, Arc<SharedState>>,
    group_id: String,
    member_id: Option<String>,
) -> Result<serde_json::Value, String> {
    let cfg = family_sync::load_family_config();
    let idx = family_sync::find_profile_index(&cfg.groups, &group_id, member_id.as_deref())
        .ok_or_else(|| "家庭组不存在".to_string())?;
    let profile = &cfg.groups[idx];
    family_sync::build_report_payload(state.inner(), &cfg, profile).await
}

#[tauri::command]
async fn create_family_invite(
    group_id: String,
    display_name: String,
    expected_email: Option<String>,
    gemini_share_pct: f64,
    claude_share_pct: f64,
    pending_join: Option<bool>,
    public_endpoint: Option<String>,
) -> Result<serde_json::Value, String> {
    family_sync::create_member_invite(
        &group_id,
        &display_name,
        expected_email.as_deref(),
        gemini_share_pct,
        claude_share_pct,
        pending_join.unwrap_or(false),
        public_endpoint.as_deref(),
    )
    .await
}

#[tauri::command]
async fn update_family_rules(
    group_id: String,
    patch: serde_json::Value,
) -> Result<serde_json::Value, String> {
    family_sync::update_group_rules(&group_id, &patch).await
}

#[tauri::command]
async fn test_family_webhook(
    group_id: String,
    webhook_url: Option<String>,
) -> Result<serde_json::Value, String> {
    family_sync::test_group_webhook(&group_id, webhook_url.as_deref()).await
}

#[tauri::command]
async fn update_family_member(
    group_id: String,
    member_id: String,
    patch: serde_json::Value,
) -> Result<serde_json::Value, String> {
    family_sync::update_group_member(&group_id, &member_id, &patch).await
}

#[tauri::command]
async fn remove_family_group_local(
    group_id: String,
    member_id: Option<String>,
) -> Result<bool, String> {
    family_sync::remove_local_group_profile(&group_id, member_id.as_deref())?;
    Ok(true)
}

#[tauri::command]
async fn update_family_local_options(
    local_server_enabled: Option<bool>,
    watchdog_enabled: Option<bool>,
    native_hook_enabled: Option<bool>,
) -> Result<String, String> {
    let mut msgs = Vec::new();
    if let Some(v) = local_server_enabled {
        msgs.push(family_sync::set_local_family_server_enabled(v)?);
    }
    if let Some(v) = watchdog_enabled {
        msgs.push(family_sync::apply_headless_watchdog(v)?);
    }
    if let Some(v) = native_hook_enabled {
        msgs.push(family_sync::apply_native_family_hook(v)?);
    }
    Ok(msgs.join("；"))
}

#[tauri::command]
async fn deploy_family_cloudflare_worker(
    worker_name: Option<String>,
    db_name: Option<String>,
) -> Result<family_sync::CloudflareDeployResult, String> {
    family_sync::deploy_family_cloudflare_worker(worker_name, db_name).await
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let start_hidden = std::env::args()
        .any(|a| a == "--background" || a == "--minimized" || a == "--headless");
    let is_relaunch = std::env::args().any(|a| a == "--relaunch");
    let (bridge_port, sync_port) = {
        let mut s = vault::load_settings();
        if s.peer_sync.local_sync_code.trim().is_empty() {
            s.peer_sync.local_sync_code = peer_sync::generate_sync_code();
            let _ = vault::save_settings(&s);
        }
        (s.bridge_port, s.peer_sync.listen_port)
    };

    // OS-level atomic single-instance check (zero race window, prevents duplicate tray icons)
    // 热重启模式（--relaunch）下等待旧实例释放互斥锁（最长 3 秒），且跳过误唤醒旧实例
    let acquired_guard = if is_relaunch {
        let mut g = None;
        for _ in 0..25 {
            if let Some(lock) = SingleInstanceGuard::acquire() {
                g = Some(lock);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(120));
        }
        g
    } else {
        SingleInstanceGuard::acquire()
    };

    let Some(instance_guard) = acquired_guard else {
        if !start_hidden && !is_relaunch {
            // Retry briefly in case the primary instance is still binding its local HTTP bridge
            for _ in 0..10 {
                if try_wake_existing_instance(bridge_port, false) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
        }
        return;
    };

    let slot = INSTANCE_GUARD.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = slot.lock() {
        *g = Some(instance_guard);
    }

    // Fallback check for any legacy running instance started before OS mutex support
    if !is_relaunch && try_wake_existing_instance(bridge_port, start_hidden) {
        release_single_instance_guard();
        return;
    }

    let shared = Arc::new(SharedState::new());
    shared
        .main_window_visible
        .store(!start_hidden, Ordering::Relaxed);
    {
        // Keep shared settings synced with any newly generated sync code
        let loaded = vault::load_settings();
        if let Ok(mut g) = shared.settings.try_lock() {
            *g = loaded;
        }
    }

    let shared_for_setup = shared.clone();
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .manage(shared)
        .setup(move |app| {
            let _ = shared_for_setup.app_handle.set(app.handle().clone());

            // 启动后异步清理上次热更新留下的 `.old` 备份文件（延迟 1.5s 确保旧进程完全退出）
            tauri::async_runtime::spawn(async {
                tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                if let Ok(exe) = std::env::current_exe() {
                    let _ = tokio::task::spawn_blocking(move || {
                        cleanup_old_executables_in_dir(&exe);
                    })
                    .await;
                }
            });

            // Only show main window when NOT launched with `--background` / `--minimized` (zero flash on OS startup!)
            if !start_hidden {
                let handle = app.handle().clone();
                reveal_main_window(&handle);
                // Guard against Windows WebView2 initial show race: ensure foreground once webview settles
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(450)).await;
                    reveal_main_window(&handle);
                });
            }

            // Start background daemon, local HTTP bridge (127.0.0.1) & isolated P2P sync server (0.0.0.0:3429)
            daemon::spawn_background_daemon(shared_for_setup.clone());
            http_bridge::spawn_http_bridge(
                shared_for_setup.clone(),
                app.handle().clone(),
                bridge_port,
            );
            peer_sync::spawn_peer_sync_server(shared_for_setup.clone(), sync_port);

            // System tray with crisp icon, quick popover on left-click & native menu on right-click
            let popover_item = MenuItem::with_id(app, "popover", "打开快捷状态面板", true, None::<&str>)?;
            let show_item = MenuItem::with_id(app, "show", "打开 GravityHub 主窗口", true, None::<&str>)?;
            let sync_item = MenuItem::with_id(app, "sync", "立即执行多设备同步", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "退出 GravityHub", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&popover_item, &show_item, &sync_item, &quit_item])?;
            let shared_for_tray = shared_for_setup.clone();
            let shared_for_hover = shared_for_setup.clone();
            let shared_for_tooltip_loop = shared_for_setup.clone();
            let last_hover_refresh = Arc::new(AtomicI64::new(0));

            let mut tray_builder = TrayIconBuilder::with_id("main-tray")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .tooltip("GravityHub — 单击打开快捷面板，双击打开主窗口")
                .on_menu_event(move |app, event| match event.id.as_ref() {
                    "popover" => {
                        toggle_tray_popover(app, None);
                    }
                    "show" => {
                        reveal_main_window(app);
                    }
                    "sync" => {
                        let st = shared_for_tray.clone();
                        let h = app.clone();
                        tauri::async_runtime::spawn(async move {
                            let _ = peer_sync::run_peer_bidirectional_sync(&st, false).await;
                            update_tray_tooltip(&h, &st).await;
                        });
                    }
                    "quit" => {
                        graceful_quit_app(app);
                    }
                    _ => {}
                })
                .on_tray_icon_event(move |tray, event| match event {
                    TrayIconEvent::Enter { .. } => {
                        let now_ms = Utc::now().timestamp_millis();
                        let prev = last_hover_refresh.load(Ordering::Relaxed);
                        if (now_ms - prev).abs() >= 3000 {
                            last_hover_refresh.store(now_ms, Ordering::Relaxed);
                            let h = tray.app_handle().clone();
                            let st = shared_for_hover.clone();
                            tauri::async_runtime::spawn(async move {
                                update_tray_tooltip(&h, &st).await;
                            });
                        }
                    }
                    TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        rect,
                        ..
                    } => {
                        toggle_tray_popover(tray.app_handle(), Some(rect));
                    }
                    TrayIconEvent::DoubleClick {
                        button: MouseButton::Left,
                        ..
                    } => {
                        reveal_main_window(tray.app_handle());
                    }
                    _ => {}
                });

            if let Some(icon) = app.default_window_icon() {
                tray_builder = tray_builder.icon(icon.clone());
            }
            let _ = tray_builder.build(app)?;

            // Periodically refresh dynamic tray hover tooltip (active account, quotas, today's usage)
            let app_for_tooltip = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                loop {
                    update_tray_tooltip(&app_for_tooltip, &shared_for_tooltip_loop).await;
                    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                }
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "tray-popover" {
                match event {
                    WindowEvent::Focused(false) => {
                        LAST_TRAY_BLUR_MS.store(Utc::now().timestamp_millis(), Ordering::Relaxed);
                        let _ = window.hide();
                    }
                    WindowEvent::CloseRequested { api, .. } => {
                        api.prevent_close();
                        let _ = window.hide();
                    }
                    _ => {}
                }
                return;
            }
            match event {
                WindowEvent::Focused(focused) => {
                    if let Some(st) = window.app_handle().try_state::<Arc<SharedState>>() {
                        let vis = *focused && window.is_visible().unwrap_or(false);
                        st.main_window_visible.store(vis, Ordering::Relaxed);
                        if vis {
                            daemon::trigger_interactive_wakeup_if_needed(st.inner().clone());
                        }
                    }
                }
                WindowEvent::CloseRequested { api, .. } => {
                    let minimize = vault::load_settings().minimize_to_tray;
                    if minimize {
                        api.prevent_close();
                        let _ = window.hide();
                        if let Some(st) = window.app_handle().try_state::<Arc<SharedState>>() {
                            st.main_window_visible.store(false, Ordering::Relaxed);
                        }
                    }
                }
                _ => {}
            }
        })
        .invoke_handler(tauri::generate_handler![
            open_main_window,
            quit_app,
            get_dashboard_snapshot,
            migrate_legacy_accounts,
            add_account_manual,
            import_pasted_accounts,
            export_accounts_json,
            save_json_export_file,
            remove_account,
            refresh_all_quotas,
            recheck_account_status,
            set_account_proxy,
            test_account_proxy,
            get_account_action_link,
            get_batch_action_links,
            probe_all_tos,
            switch_slot_account,
            list_conversation_sources,
            migrate_slot_conversations,
            switch_agy_cli_account,
            set_agy_shared_server_env,
            get_switch_events,
            launch_slot_window,
            open_same_account_window,
            focus_instance,
            close_instance,
            sync_primary_layout,
            oauth_login_account,
            get_oauth_login_link,
            complete_oauth_callback_url,
            list_standalone_totps,
            save_standalone_totp,
            delete_standalone_totp,
            sync_ssh_accounts,
            get_local_sync_info,
            regenerate_sync_code,
            run_peer_sync,
            trigger_weekly_warmup_now,
            get_account_2fa,
            save_account_2fa,
            import_agentusage_history,
            update_settings,
            get_update_status,
            check_for_updates,
            install_latest_update,
            get_usage_summary,
            get_usage_requests,
            get_reset_cycle_report,
            add_quota_reset_marker,
            delete_quota_reset_marker,
            get_family_state,
            create_family_group,
            preview_family_invite,
            join_family_group,
            sync_family_group,
            get_family_board_cached,
            get_family_report_preview,
            create_family_invite,
            update_family_rules,
            test_family_webhook,
            update_family_member,
            remove_family_group_local,
            update_family_local_options,
            deploy_family_cloudflare_worker,
        ])
        .run(tauri::generate_context!())
        .expect("error while running GravityHub");
}
