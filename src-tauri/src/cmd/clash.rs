//! Clash / Mihomo IPC 命令层（所有外部请求均在 Rust 后台线程执行，严守 CSP）

use crate::apply::ApplyReport;
use crate::clash::gfwlist::{GfwListStatusView, GfwListSyncReport};
use crate::clash::manager::{self, SaveClashInstanceInput};
use crate::clash::pac_server::{self, PacServerStatus};
use crate::clash::subscription::{self, ClashSyncReport, SubSnapshotItem};
use crate::clash::supervisor::{self, CoreStatusView};
use crate::clash::{
    BestNodeResult, ClashConnectionsSnapshot, ClashInstanceView, ClashLogLine, ClashMode,
    ClashOverview, ClashRuleItem, ClashTraffic, DelayResult, DiscoverResult, OverridesView,
    TraceReport,
};
use crate::config::{
    ClashCoreConfig, ClashOverrides, ClashProbeConfig, ClashSceneRule, ClashSubscription,
    GfwListConfig,
};
use crate::error::Result;
use crate::state::SharedState;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tauri::{AppHandle, Emitter, Manager, State, Window};

fn stream_owners() -> &'static Mutex<HashSet<String>> {
    static OWNERS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    OWNERS.get_or_init(|| Mutex::new(HashSet::new()))
}

fn log_owners() -> &'static Mutex<HashSet<String>> {
    static OWNERS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    OWNERS.get_or_init(|| Mutex::new(HashSet::new()))
}

#[tauri::command]
pub async fn clash_list_instances(state: State<'_, SharedState>) -> Result<Vec<ClashInstanceView>> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || manager::list_instances(&s)).await
}

#[tauri::command]
pub async fn clash_save_instance(
    app: AppHandle,
    input: SaveClashInstanceInput,
    state: State<'_, SharedState>,
) -> Result<ClashInstanceView> {
    let s = state.inner().clone();
    let view = crate::cmd::blocking(move || manager::save_instance(&s, input)).await?;
    crate::cmd::emit_refresh(&app);
    crate::cmd::after_change(&app);
    Ok(view)
}

#[tauri::command]
pub async fn clash_delete_instance(
    app: AppHandle,
    id: String,
    state: State<'_, SharedState>,
) -> Result<()> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || manager::delete_instance(&s, &id)).await?;
    stop_traffic_stream(&app);
    crate::cmd::emit_refresh(&app);
    crate::cmd::after_change(&app);
    Ok(())
}

#[tauri::command]
pub async fn clash_activate_instance(
    app: AppHandle,
    id: String,
    state: State<'_, SharedState>,
) -> Result<ClashInstanceView> {
    let s = state.inner().clone();
    let view = crate::cmd::blocking(move || manager::activate_instance(&s, &id)).await?;
    // 切换活跃实例时若流量流仍在运行，重新指向新实例
    let has_owners = stream_owners()
        .lock()
        .map(|o| !o.is_empty())
        .unwrap_or(false);
    if has_owners {
        restart_traffic_stream(&app);
    }
    crate::cmd::emit_refresh(&app);
    crate::cmd::after_change(&app);
    Ok(view)
}

#[tauri::command]
pub async fn clash_discover(host: String) -> Result<DiscoverResult> {
    crate::cmd::blocking(move || Ok(crate::clash::controller::discover_nas(&host))).await
}

#[tauri::command]
pub async fn clash_overview(
    instance_id: Option<String>,
    state: State<'_, SharedState>,
) -> Result<ClashOverview> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || manager::overview(&s, instance_id.as_deref())).await
}

#[tauri::command]
pub async fn clash_set_mode(
    app: AppHandle,
    instance_id: Option<String>,
    mode: ClashMode,
    state: State<'_, SharedState>,
) -> Result<()> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || manager::set_mode(&s, instance_id.as_deref(), mode)).await?;
    crate::cmd::emit_refresh(&app);
    crate::cmd::after_change(&app);
    Ok(())
}

#[tauri::command]
pub async fn clash_select_proxy(
    app: AppHandle,
    instance_id: Option<String>,
    group: String,
    name: String,
    state: State<'_, SharedState>,
) -> Result<()> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || manager::select_proxy(&s, instance_id.as_deref(), &group, &name))
        .await?;
    crate::cmd::emit_refresh(&app);
    Ok(())
}

#[tauri::command]
pub async fn clash_test_delay(
    instance_id: Option<String>,
    name: String,
    state: State<'_, SharedState>,
) -> Result<DelayResult> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || manager::test_delay(&s, instance_id.as_deref(), &name)).await
}

#[tauri::command]
pub async fn clash_test_group(
    instance_id: Option<String>,
    group: String,
    state: State<'_, SharedState>,
) -> Result<Vec<DelayResult>> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || manager::test_group(&s, instance_id.as_deref(), &group)).await
}

#[tauri::command]
pub async fn clash_test_nodes(
    app: AppHandle,
    instance_id: Option<String>,
    names: Vec<String>,
    state: State<'_, SharedState>,
) -> Result<Vec<DelayResult>> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || {
        let pending = std::sync::Mutex::new((
            Vec::<DelayResult>::with_capacity(16),
            std::time::Instant::now(),
        ));
        let results = manager::test_nodes(&s, instance_id.as_deref(), names, |r| {
            let mut guard = pending.lock().unwrap_or_else(|e| e.into_inner());
            guard.0.extend_from_slice(r);
            if guard.0.len() >= 6 || guard.1.elapsed() >= std::time::Duration::from_millis(45) {
                let out = std::mem::take(&mut guard.0);
                guard.1 = std::time::Instant::now();
                drop(guard);
                let _ = app.emit("sunet://clash-delay-batch", &out);
            }
        });
        if let Ok(mut guard) = pending.lock() {
            if !guard.0.is_empty() {
                let out = std::mem::take(&mut guard.0);
                let _ = app.emit("sunet://clash-delay-batch", &out);
            }
        }
        results
    })
    .await
}

#[tauri::command]
pub async fn clash_match_rule(
    instance_id: Option<String>,
    query: String,
    process: Option<String>,
    state: State<'_, SharedState>,
) -> Result<crate::clash::rule_match::RuleMatchPreview> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || {
        crate::clash::rule_match::preview_rule_match(&s, instance_id.as_deref(), query, process)
    })
    .await
}

#[tauri::command]
pub async fn clash_select_best(
    app: AppHandle,
    instance_id: Option<String>,
    group: String,
    state: State<'_, SharedState>,
) -> Result<BestNodeResult> {
    let s = state.inner().clone();
    let best = crate::cmd::blocking(move || manager::select_best(&s, instance_id.as_deref(), &group))
        .await?;
    crate::cmd::emit_refresh(&app);
    Ok(best)
}

#[tauri::command]
pub async fn clash_close_connections(
    instance_id: Option<String>,
    state: State<'_, SharedState>,
) -> Result<()> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || manager::close_connections(&s, instance_id.as_deref())).await
}

#[tauri::command]
pub async fn clash_close_connection(
    instance_id: Option<String>,
    id: String,
    state: State<'_, SharedState>,
) -> Result<()> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || manager::close_connection(&s, instance_id.as_deref(), &id)).await
}

#[tauri::command]
pub async fn clash_connections(
    instance_id: Option<String>,
    state: State<'_, SharedState>,
) -> Result<ClashConnectionsSnapshot> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || manager::list_connections(&s, instance_id.as_deref())).await
}

#[tauri::command]
pub async fn clash_rules(
    instance_id: Option<String>,
    state: State<'_, SharedState>,
) -> Result<Vec<ClashRuleItem>> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || manager::list_rules(&s, instance_id.as_deref())).await
}

#[tauri::command]
pub async fn clash_trace_domain(
    domain: String,
    instance_id: Option<String>,
    state: State<'_, SharedState>,
) -> Result<TraceReport> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || {
        crate::clash::trace::trace_domain(&s, &domain, instance_id.as_deref())
    })
    .await
}

#[tauri::command]
pub async fn clash_overrides_get(state: State<'_, SharedState>) -> Result<OverridesView> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || manager::get_overrides_view(&s)).await
}

#[tauri::command]
pub async fn clash_overrides_save(
    app: AppHandle,
    overrides: ClashOverrides,
    reload_core: Option<bool>,
    state: State<'_, SharedState>,
) -> Result<(OverridesView, bool)> {
    let s = state.inner().clone();
    let (view, reloaded) = crate::cmd::blocking(move || {
        let view = manager::save_overrides(&s, overrides)?;
        let mut reloaded = false;
        if reload_core.unwrap_or(false) {
            if let Ok(cfg) = s.cfg_clone() {
                if supervisor::status(&cfg.clash).running {
                    let core_view = supervisor::start(&cfg.clash)?;
                    register_local_instance(&s, &core_view);
                    reloaded = true;
                }
            }
        }
        Ok((view, reloaded))
    })
    .await?;
    if reloaded {
        emit_clash_health(&app, state.inner(), "online", None);
        crate::cmd::emit_refresh(&app);
    }
    Ok((view, reloaded))
}

#[tauri::command]
pub async fn clash_providers_list(
    instance_id: Option<String>,
    state: State<'_, SharedState>,
) -> Result<crate::clash::ClashProvidersSnapshot> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || manager::list_providers(&s, instance_id.as_deref())).await
}

#[tauri::command]
pub async fn clash_provider_update(
    instance_id: Option<String>,
    kind: String,
    name: String,
    state: State<'_, SharedState>,
) -> Result<()> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || manager::update_provider(&s, instance_id.as_deref(), &kind, &name))
        .await
}

/// 显式开启/关闭 Clash 模块：
///   - 关闭时停止内置内核、回环 PAC 与后台流量/日志流，快捷窗口与托盘隐藏全部 Clash 信息；
///   - 保留用户已保存的 NAS 实例、订阅与覆写配置，随时可一键重新开启。
#[tauri::command]
pub async fn clash_set_module_enabled(
    app: AppHandle,
    enabled: bool,
    state: State<'_, SharedState>,
) -> Result<bool> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || {
        s.assert_writable()?;
        s.with_cfg_mut(|c| {
            c.clash.enabled = Some(enabled);
            Ok(())
        })?;
        s.save_cfg()?;
        if !enabled {
            supervisor::stop_if_child();
            if pac_server::status().running {
                pac_server::stop();
                if let Ok(cur) = crate::os::system_proxy::read() {
                    if cur
                        .autoconfig_url
                        .as_deref()
                        .is_some_and(pac_server::is_sunet_pac_url)
                    {
                        let _ = crate::proxy_ops::set_pac_url(None);
                    }
                }
            }
        }
        Ok(())
    })
    .await?;
    if enabled {
        let a = app.clone();
        std::thread::spawn(move || auto_start_builtin_core(&a));
    } else {
        stop_traffic_stream(&app);
        stop_log_stream(&app);
        emit_clash_health(&app, state.inner(), "offline", Some("Clash 模块已停用".into()));
    }
    crate::cmd::emit_refresh(&app);
    crate::cmd::after_change(&app);
    Ok(enabled)
}

#[tauri::command]
pub async fn clash_override_quick_add(
    domain: String,
    target: String,
    state: State<'_, SharedState>,
) -> Result<OverridesView> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || manager::quick_add_override(&s, &domain, &target)).await
}

#[tauri::command]
pub async fn clash_bypass_add(
    app: AppHandle,
    domain: String,
    state: State<'_, SharedState>,
) -> Result<ApplyReport> {
    let s = state.inner().clone();
    let report = crate::cmd::blocking(move || manager::add_system_bypass(&s, &domain)).await?;
    crate::cmd::emit_report(&app, &report);
    crate::cmd::after_change(&app);
    Ok(report)
}

#[tauri::command]
pub async fn clash_stream_logs(
    app: AppHandle,
    window: Window,
    enabled: bool,
    level: Option<String>,
) -> Result<()> {
    let owner = window.label().to_string();
    let should_run = {
        let mut owners = log_owners()
            .lock()
            .map_err(|_| crate::error::AppError::internal("日志流状态锁异常"))?;
        if enabled {
            owners.insert(owner);
        } else {
            owners.remove(&owner);
        }
        !owners.is_empty()
    };
    if should_run {
        restart_log_stream(&app, level.unwrap_or_else(|| "info".into()));
    } else {
        stop_log_stream(&app);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// P2：Clash 订阅安全中心 / 本机 Mihomo 内核托管 / 场景自动化
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn clash_subs_list(state: State<'_, SharedState>) -> Result<Vec<ClashSubscription>> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || Ok(s.cfg_clone()?.clash.subscriptions)).await
}

#[tauri::command]
pub async fn clash_subs_save(
    sub: ClashSubscription,
    state: State<'_, SharedState>,
) -> Result<ClashSubscription> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || {
        s.assert_writable()?;
        if sub.name.trim().is_empty() || sub.url.trim().is_empty() {
            return Err(crate::error::AppError::coded(crate::error::E8006)
                .with_detail("订阅名称与地址不能为空"));
        }
        let mut item = sub;
        if item.id.trim().is_empty() {
            item.id = format!("csub-{}", &uuid::Uuid::new_v4().to_string()[..8]);
        }
        s.with_cfg_mut(|c| {
            if let Some(slot) = c.clash.subscriptions.iter_mut().find(|x| x.id == item.id) {
                // 编辑地址/名称时保留已有统计状态
                slot.name = item.name.trim().to_string();
                slot.url = item.url.trim().to_string();
                slot.mirror = item.mirror.trim().to_string();
                slot.interval_hours = item.interval_hours.max(1);
                slot.allow_insecure_http_lan = item.allow_insecure_http_lan;
                item = slot.clone();
            } else {
                item.name = item.name.trim().to_string();
                item.url = item.url.trim().to_string();
                item.mirror = item.mirror.trim().to_string();
                item.interval_hours = item.interval_hours.max(1);
                c.clash.subscriptions.push(item.clone());
            }
            if c.clash.core.active_subscription_id.is_none() {
                c.clash.core.active_subscription_id = Some(item.id.clone());
            }
            Ok(())
        })?;
        s.save_cfg()?;
        Ok(item)
    })
    .await
}

#[tauri::command]
pub async fn clash_subs_delete(id: String, state: State<'_, SharedState>) -> Result<()> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || {
        s.assert_writable()?;
        s.with_cfg_mut(|c| {
            c.clash.subscriptions.retain(|x| x.id != id);
            if c.clash.core.active_subscription_id.as_deref() == Some(&id) {
                c.clash.core.active_subscription_id =
                    c.clash.subscriptions.first().map(|x| x.id.clone());
            }
            Ok(())
        })?;
        s.save_cfg()?;
        let _ = std::fs::remove_file(subscription::profile_file_path(&id));
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn clash_subs_sync(
    app: AppHandle,
    id: String,
    state: State<'_, SharedState>,
) -> Result<ClashSyncReport> {
    let s = state.inner().clone();
    let report = crate::cmd::blocking(move || {
        let sub = s
            .cfg_clone()?
            .clash
            .subscriptions
            .into_iter()
            .find(|x| x.id == id)
            .ok_or_else(|| crate::error::AppError::coded(crate::error::E8006).with_detail("订阅不存在"))?;
        let mut report = subscription::sync_subscription(&sub);
        let mut should_reload_local = false;
        s.with_cfg_mut(|c| {
            if let Some(slot) = c.clash.subscriptions.iter_mut().find(|x| x.id == id) {
                *slot = report.subscription.clone();
            }
            if report.ok {
                if c.clash.core.active_subscription_id.is_none()
                    || c.clash.core.active_subscription_id.as_deref() == Some(id.as_str())
                {
                    c.clash.core.active_subscription_id = Some(id.clone());
                    should_reload_local = c.clash.instances.is_empty()
                        || c.clash
                            .active_instance()
                            .is_some_and(|i| i.id == "local-mihomo");
                }
            }
            Ok(())
        })?;
        s.save_cfg()?;

        // 同步成功后立即重载内置 Mihomo，确保打开「策略组」立刻看到全部服务器与自动选择组
        let mut reloaded_ok = false;
        if should_reload_local {
            if let Ok(cfg) = s.cfg_clone() {
                if supervisor::resolve_binary(&cfg.clash).is_some() {
                    match supervisor::start(&cfg.clash) {
                        Ok(view) => {
                            register_local_instance(&s, &view);
                            reloaded_ok = true;
                            let msg = format!("{}，已自动重载内置 Mihomo，全部服务器已就绪", report.message);
                            report.message = msg.clone();
                            report.subscription.last_message = Some(msg);
                        }
                        Err(e) => {
                            let msg = format!("{}（重载内置 Mihomo 失败：{e}）", report.message);
                            report.message = msg.clone();
                            report.subscription.last_message = Some(msg);
                        }
                    }
                }
            }
        }
        Ok((report, reloaded_ok))
    })
    .await?;
    let (report, reloaded_ok) = report;
    if reloaded_ok {
        emit_clash_health(&app, state.inner(), "online", None);
    }
    crate::cmd::emit_refresh(&app);
    crate::cmd::after_change(&app);
    Ok(report)
}

#[tauri::command]
pub async fn clash_auto_select_now(
    app: AppHandle,
    instance_id: Option<String>,
    state: State<'_, SharedState>,
) -> Result<Option<BestNodeResult>> {
    let s = state.inner().clone();
    let res = crate::cmd::blocking(move || {
        manager::auto_select_fastest(&s, instance_id.as_deref(), false)
    })
    .await?;
    crate::cmd::emit_refresh(&app);
    Ok(res)
}

#[tauri::command]
pub async fn clash_get_probe_config(state: State<'_, SharedState>) -> Result<ClashProbeConfig> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || Ok(s.cfg_clone()?.clash.probe)).await
}

/// 通知前端 Clash 健康状态已变化（Hero 徽章、底栏胶囊、托盘即时同步）
fn emit_clash_health(app: &AppHandle, state: &SharedState, status: &str, msg: Option<String>) {
    let snap = {
        let Ok(mut rt) = state.clash.lock() else {
            return;
        };
        if rt.health.instance_id.is_none() || rt.health.instance_id.as_deref() == Some("local-mihomo") {
            rt.health.instance_id = Some("local-mihomo".into());
            rt.health.instance_name = Some("内置 Mihomo（本机）".into());
        }
        rt.health.status = status.into();
        rt.health.last_checked_at = Some(chrono::Local::now().to_rfc3339());
        rt.health.message = msg;
        if status == "online" {
            rt.health.fail_count = 0;
        }
        rt.health.clone()
    };
    let _ = app.emit("sunet://clash-health", &snap);
}
fn register_local_instance(s: &SharedState, view: &supervisor::CoreStatusView) {
    if s.assert_writable().is_ok() {
        let _ = s.with_cfg_mut(|c| {
            let local_id = "local-mihomo".to_string();
            let inst = crate::config::ClashInstance {
                id: local_id.clone(),
                name: "内置 Mihomo（本机）".into(),
                kind: crate::config::ClashInstanceKind::Local,
                host: "127.0.0.1".into(),
                mixed_port: view.mixed_port,
                http_port: 0,
                socks_port: 0,
                rule_port: view.mixed_port,
                routing_mode: c
                    .clash
                    .instance(&local_id)
                    .map(|x| x.routing_mode.clone())
                    .filter(|m| !m.is_empty())
                    .unwrap_or_else(|| "rule_port".into()),
                controller_url: format!("http://127.0.0.1:{}", view.controller_port),
                secret_ref: supervisor::LOCAL_SECRET_REF.into(),
                allow_insecure_http_lan: true,
                sync_system_proxy: true,
                bypass: String::new(),
                pinned_groups: c
                    .clash
                    .instance(&local_id)
                    .map(|x| x.pinned_groups.clone())
                    .unwrap_or_default(),
                pinned_nodes: c
                    .clash
                    .instance(&local_id)
                    .map(|x| x.pinned_nodes.clone())
                    .unwrap_or_default(),
            };
            if let Some(slot) = c.clash.instances.iter_mut().find(|x| x.id == local_id) {
                *slot = inst;
            } else {
                c.clash.instances.push(inst);
            }
            c.clash.enabled = Some(true);
            c.clash.active_instance_id = Some(local_id);
            Ok(())
        });
        let _ = s.save_cfg();
    }
}

#[tauri::command]
pub async fn clash_subs_snapshots(id: String) -> Result<Vec<SubSnapshotItem>> {
    crate::cmd::blocking(move || Ok(subscription::list_snapshots(&id))).await
}

#[tauri::command]
pub async fn clash_subs_restore(
    app: AppHandle,
    id: String,
    snap_id: String,
    state: State<'_, SharedState>,
) -> Result<ClashSubscription> {
    let s = state.inner().clone();
    let out = crate::cmd::blocking(move || {
        s.assert_writable()?;
        let (proxy_count, rule_count, warnings) = subscription::restore_snapshot(&id, &snap_id)?;
        let mut reload_local = false;
        let out = s.with_cfg_mut(|c| {
            let slot = c
                .clash
                .subscriptions
                .iter_mut()
                .find(|x| x.id == id)
                .ok_or_else(|| crate::error::AppError::coded(crate::error::E8006).with_detail("订阅不存在"))?;
            slot.proxy_count = proxy_count;
            slot.rule_count = rule_count;
            slot.warnings = warnings;
            slot.last_status = "ok".into();
            slot.last_message = Some(format!("已回退至快照 {snap_id}"));
            let out = slot.clone();
            reload_local = c.clash.core.active_subscription_id.as_deref() == Some(id.as_str())
                && c.clash.active_instance().is_some_and(|i| i.id == "local-mihomo");
            Ok(out)
        })?;
        s.save_cfg()?;
        if reload_local {
            if let Ok(cfg) = s.cfg_clone() {
                if supervisor::status(&cfg.clash).running {
                    if let Ok(view) = supervisor::start(&cfg.clash) {
                        register_local_instance(&s, &view);
                    }
                }
            }
        }
        Ok(out)
    })
    .await?;
    emit_clash_health(&app, state.inner(), "online", None);
    crate::cmd::emit_refresh(&app);
    Ok(out)
}

#[tauri::command]
pub async fn clash_core_status(state: State<'_, SharedState>) -> Result<CoreStatusView> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || {
        let cfg = s.cfg_clone()?;
        Ok(supervisor::status(&cfg.clash))
    })
    .await
}

#[tauri::command]
pub async fn clash_core_import(
    path: String,
    state: State<'_, SharedState>,
) -> Result<CoreStatusView> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || {
        s.assert_writable()?;
        let (dst, hash, ver) = supervisor::import_binary(std::path::Path::new(path.trim()))?;
        s.with_cfg_mut(|c| {
            c.clash.core.binary_path = dst;
            c.clash.core.expected_sha256 = hash;
            c.clash.core.version = ver;
            Ok(())
        })?;
        s.save_cfg()?;
        Ok(supervisor::status(&s.cfg_clone()?.clash))
    })
    .await
}

#[tauri::command]
pub async fn clash_core_save_config(
    app: AppHandle,
    core: ClashCoreConfig,
    state: State<'_, SharedState>,
) -> Result<CoreStatusView> {
    let s = state.inner().clone();
    let view = crate::cmd::blocking(move || {
        s.assert_writable()?;
        let mut need_reload = false;
        s.with_cfg_mut(|c| {
            let next_stack = match core.tun_stack.trim().to_ascii_lowercase().as_str() {
                "system" => "system".to_string(),
                "gvisor" => "gvisor".to_string(),
                _ => "mixed".to_string(),
            };
            let changed = c.clash.core.active_subscription_id != core.active_subscription_id
                || c.clash.core.mixed_port != core.mixed_port.max(1024)
                || c.clash.core.controller_port != core.controller_port.max(1024)
                || c.clash.core.enable_tun != core.enable_tun
                || c.clash.core.tun_stack != next_stack
                || c.clash.core.dns_leak_guard != core.dns_leak_guard
                || c.clash.core.enable_ipv6 != core.enable_ipv6
                || c.clash.core.allow_lan != core.allow_lan
                || c.clash.core.sniffer_enabled != core.sniffer_enabled
                || c.clash.core.unified_delay != core.unified_delay;
            c.clash.core.mixed_port = core.mixed_port.max(1024);
            c.clash.core.controller_port = core.controller_port.max(1024);
            c.clash.core.auto_port_fallback = core.auto_port_fallback;
            c.clash.core.auto_start = core.auto_start;
            c.clash.core.active_subscription_id = core.active_subscription_id;
            c.clash.core.enable_tun = core.enable_tun;
            c.clash.core.tun_stack = next_stack;
            c.clash.core.dns_leak_guard = core.dns_leak_guard;
            c.clash.core.enable_ipv6 = core.enable_ipv6;
            c.clash.core.allow_lan = core.allow_lan;
            c.clash.core.sniffer_enabled = core.sniffer_enabled;
            c.clash.core.unified_delay = core.unified_delay;
            need_reload = changed && supervisor::status(&c.clash).running;
            Ok(())
        })?;
        s.save_cfg()?;
        if need_reload {
            let cfg = s.cfg_clone()?;
            let view = supervisor::start(&cfg.clash)?;
            register_local_instance(&s, &view);
            return Ok(view);
        }
        Ok(supervisor::status(&s.cfg_clone()?.clash))
    })
    .await?;
    if view.running {
        emit_clash_health(&app, state.inner(), "online", None);
    }
    crate::cmd::emit_refresh(&app);
    Ok(view)
}

#[tauri::command]
pub async fn clash_core_start(
    app: AppHandle,
    state: State<'_, SharedState>,
) -> Result<CoreStatusView> {
    let s = state.inner().clone();
    emit_clash_health(&app, &s, "starting", Some("正在启动内置 Mihomo…".into()));
    let result = crate::cmd::blocking(move || {
        let cfg = s.cfg_clone()?;
        let view = supervisor::start(&cfg.clash)?;
        register_local_instance(&s, &view);
        Ok(view)
    })
    .await;
    match &result {
        Ok(_) => emit_clash_health(&app, state.inner(), "online", None),
        Err(e) => emit_clash_health(&app, state.inner(), "offline", Some(e.to_string())),
    }
    crate::cmd::emit_refresh(&app);
    crate::cmd::after_change(&app);
    result
}

/// 启动时后台自动拉起内置 Mihomo（仅当模块已启用、auto_start 开启且用户尚未切到远端 NAS 实例）
pub fn auto_start_builtin_core(app: &AppHandle) {
    let Some(state) = app.try_state::<SharedState>() else {
        return;
    };
    let Ok(cfg) = state.cfg_clone() else {
        return;
    };
    if !cfg.clash.is_enabled() || !cfg.clash.core.auto_start {
        return;
    }
    let should_start = cfg.clash.instances.is_empty()
        || cfg.clash.active_instance().is_some_and(|i| i.id == "local-mihomo");
    if !should_start || supervisor::resolve_binary(&cfg.clash).is_none() {
        return;
    }
    emit_clash_health(app, &state, "starting", Some("正在后台启动内置 Mihomo…".into()));
    match supervisor::start(&cfg.clash) {
        Ok(view) => {
            register_local_instance(&state, &view);
            emit_clash_health(app, &state, "online", None);
            crate::cmd::emit_refresh(app);
            crate::cmd::after_change(app);
        }
        Err(e) => {
            log::warn!(target: "clash", "启动时自动拉起内置 Mihomo 失败：{e}");
            emit_clash_health(app, &state, "offline", Some(format!("自动启动失败：{e}")));
            crate::cmd::emit_refresh(app);
            crate::cmd::after_change(app);
        }
    }
}

#[tauri::command]
pub async fn clash_core_stop(
    app: AppHandle,
    state: State<'_, SharedState>,
) -> Result<CoreStatusView> {
    let s = state.inner().clone();
    let view = crate::cmd::blocking(move || {
        supervisor::stop();
        // 停止内置内核时顺手停止并清除 SuNet 自身的回环 GFWList PAC，避免残留失效 AutoConfigURL
        if pac_server::status().running {
            pac_server::stop();
        }
        if let Ok(cur) = crate::os::system_proxy::read() {
            if cur
                .autoconfig_url
                .as_deref()
                .is_some_and(pac_server::is_sunet_pac_url)
            {
                let _ = crate::proxy_ops::set_pac_url(None);
            }
        }
        Ok(supervisor::status(&s.cfg_clone()?.clash))
    })
    .await?;
    emit_clash_health(&app, state.inner(), "offline", Some("内置 Mihomo 已手动停止".into()));
    crate::cmd::emit_refresh(&app);
    crate::cmd::after_change(&app);
    Ok(view)
}

#[tauri::command]
pub async fn clash_scene_list(state: State<'_, SharedState>) -> Result<(Vec<ClashSceneRule>, bool)> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || {
        let rules = s.cfg_clone()?.clash.scene_rules;
        let paused = s.clash.lock().map(|rt| rt.auto_scene_paused).unwrap_or(false);
        Ok((rules, paused))
    })
    .await
}

#[tauri::command]
pub async fn clash_scene_save(
    rule: ClashSceneRule,
    state: State<'_, SharedState>,
) -> Result<Vec<ClashSceneRule>> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || {
        s.assert_writable()?;
        let mut r = rule;
        if r.id.trim().is_empty() {
            r.id = format!("scene-{}", &uuid::Uuid::new_v4().to_string()[..8]);
        }
        if r.name.trim().is_empty() {
            r.name = if r.trigger == "nas_online" {
                "NAS 恢复在线".into()
            } else {
                "NAS 离线保护".into()
            };
        }
        let out = s.with_cfg_mut(|c| {
            if let Some(slot) = c.clash.scene_rules.iter_mut().find(|x| x.id == r.id) {
                *slot = r;
            } else {
                c.clash.scene_rules.push(r);
            }
            Ok(c.clash.scene_rules.clone())
        })?;
        s.save_cfg()?;
        Ok(out)
    })
    .await
}

#[tauri::command]
pub async fn clash_scene_delete(id: String, state: State<'_, SharedState>) -> Result<Vec<ClashSceneRule>> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || {
        s.assert_writable()?;
        let out = s.with_cfg_mut(|c| {
            c.clash.scene_rules.retain(|x| x.id != id);
            Ok(c.clash.scene_rules.clone())
        })?;
        s.save_cfg()?;
        Ok(out)
    })
    .await
}

#[tauri::command]
pub async fn clash_scene_set_paused(paused: bool, state: State<'_, SharedState>) -> Result<bool> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || {
        if let Ok(mut rt) = s.clash.lock() {
            rt.auto_scene_paused = paused;
        }
        Ok(paused)
    })
    .await
}

#[tauri::command]
pub async fn clash_pin_group(
    instance_id: Option<String>,
    group: String,
    state: State<'_, SharedState>,
) -> Result<Vec<String>> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || manager::toggle_pin_group(&s, instance_id.as_deref(), &group))
        .await
}

#[tauri::command]
pub async fn clash_pin_node(
    instance_id: Option<String>,
    node: String,
    state: State<'_, SharedState>,
) -> Result<Vec<String>> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || manager::toggle_pin_node(&s, instance_id.as_deref(), &node)).await
}

#[tauri::command]
pub async fn clash_save_probe_config(
    probe: ClashProbeConfig,
    state: State<'_, SharedState>,
) -> Result<ClashProbeConfig> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || manager::save_probe_config(&s, probe)).await
}

#[tauri::command]
pub async fn clash_sync_system_proxy(
    app: AppHandle,
    instance_id: Option<String>,
    enable: bool,
    state: State<'_, SharedState>,
) -> Result<ApplyReport> {
    let s = state.inner().clone();
    let report = crate::cmd::blocking(move || {
        manager::sync_system_proxy(&s, instance_id.as_deref(), enable)
    })
    .await?;
    crate::cmd::emit_report(&app, &report);
    crate::cmd::after_change(&app);
    Ok(report)
}

#[tauri::command]
pub async fn clash_restore_prev_proxy(
    app: AppHandle,
    state: State<'_, SharedState>,
) -> Result<ApplyReport> {
    let s = state.inner().clone();
    let report = crate::cmd::blocking(move || manager::restore_pre_clash_proxy(&s)).await?;
    crate::cmd::emit_report(&app, &report);
    crate::cmd::after_change(&app);
    Ok(report)
}

#[tauri::command]
pub async fn clash_set_routing_mode(
    app: AppHandle,
    instance_id: Option<String>,
    mode: String,
    state: State<'_, SharedState>,
) -> Result<ApplyReport> {
    let s = state.inner().clone();
    let report = crate::cmd::blocking(move || {
        manager::apply_routing_mode(&s, instance_id.as_deref(), &mode)
    })
    .await?;
    crate::cmd::emit_report(&app, &report);
    crate::cmd::after_change(&app);
    Ok(report)
}

#[tauri::command]
pub async fn clash_gfwlist_status(state: State<'_, SharedState>) -> Result<GfwListStatusView> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || manager::gfwlist_status(&s)).await
}

#[tauri::command]
pub async fn clash_gfwlist_save(
    config: GfwListConfig,
    state: State<'_, SharedState>,
) -> Result<GfwListConfig> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || manager::gfwlist_save(&s, config)).await
}

#[tauri::command]
pub async fn clash_gfwlist_sync(state: State<'_, SharedState>) -> Result<GfwListSyncReport> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || manager::gfwlist_sync(&s)).await
}

#[tauri::command]
pub async fn clash_gfwlist_export_yaml(state: State<'_, SharedState>) -> Result<String> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || manager::gfwlist_export_yaml(&s)).await
}

#[tauri::command]
pub async fn clash_pac_status() -> Result<PacServerStatus> {
    Ok(pac_server::status())
}

#[tauri::command]
pub async fn clash_geo_assets_status() -> Result<Vec<crate::clash::updater::GeoAssetItem>> {
    crate::cmd::blocking(|| Ok(crate::clash::updater::geo_assets_status())).await
}

#[tauri::command]
pub async fn clash_geo_update(
    target_id: Option<String>,
    state: State<'_, SharedState>,
) -> Result<crate::clash::updater::GeoUpdateReport> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || {
        let online = s
            .clash
            .lock()
            .map(|rt| rt.health.status == "online")
            .unwrap_or(false);
        let local_proxy = manager::resolve_instance(&s, None)
            .ok()
            .map(|inst| inst.mixed_port)
            .filter(|p| *p > 0);
        let report = crate::clash::updater::update_geo_assets(
            target_id.as_deref().filter(|x| !x.trim().is_empty()),
            online,
            || {
                let inst = manager::resolve_instance(&s, None)?;
                let client = manager::client_for(&inst)?;
                client.upgrade_geo()
            },
            local_proxy,
        );
        Ok(report)
    })
    .await
}

#[tauri::command]
pub async fn clash_core_check_update(
    state: State<'_, SharedState>,
) -> Result<crate::clash::updater::CoreUpdateCheck> {
    let s = state.inner().clone();
    crate::cmd::blocking(move || {
        let cfg = s.cfg_clone()?;
        crate::clash::updater::check_core_update(&cfg.clash)
    })
    .await
}

#[tauri::command]
pub async fn clash_core_online_update(
    app: AppHandle,
    state: State<'_, SharedState>,
) -> Result<crate::clash::updater::CoreUpdateResult> {
    let s = state.inner().clone();
    let res = crate::cmd::blocking(move || {
        s.assert_writable()?;
        let cfg = s.cfg_clone()?;
        let was_running = supervisor::status(&cfg.clash).running;
        let check = crate::clash::updater::check_core_update(&cfg.clash)?;
        if !check.has_update {
            return Ok(crate::clash::updater::CoreUpdateResult {
                ok: true,
                version: check.current_version,
                sha256: cfg.clash.core.expected_sha256,
                restarted: false,
                message: check.message,
            });
        }
        let local_proxy = manager::resolve_instance(&s, None)
            .ok()
            .map(|inst| inst.mixed_port)
            .filter(|p| *p > 0);
        let (bin_path, sha, ver) = crate::clash::updater::download_and_install_core(&check, local_proxy)?;
        s.with_cfg_mut(|c| {
            c.clash.core.binary_path = bin_path;
            c.clash.core.expected_sha256 = sha.clone();
            c.clash.core.version = ver.clone();
            Ok(())
        })?;
        s.save_cfg()?;
        let mut restarted = false;
        if was_running {
            let next_cfg = s.cfg_clone()?;
            if let Ok(view) = supervisor::start(&next_cfg.clash) {
                register_local_instance(&s, &view);
                restarted = true;
            }
        }
        let message = if restarted {
            format!("已更新内核至 {ver} 并自动重启")
        } else {
            format!("已更新内核至 {ver}（SHA-256 已校验）")
        };
        Ok(crate::clash::updater::CoreUpdateResult {
            ok: true,
            version: ver,
            sha256: sha,
            restarted,
            message,
        })
    })
    .await?;
    if res.restarted {
        emit_clash_health(&app, state.inner(), "online", None);
    }
    crate::cmd::emit_refresh(&app);
    crate::cmd::after_change(&app);
    Ok(res)
}

/// 按窗口 label 幂等订阅/取消 `/traffic` 实时速率流：
/// 主窗口切离 Clash 页或快捷面板隐藏时立刻断开，后台零常驻连接与零 CPU 开销。
#[tauri::command]
pub async fn clash_stream_traffic(app: AppHandle, window: Window, enabled: bool) -> Result<()> {
    let owner = window.label().to_string();
    let should_run = {
        let mut owners = stream_owners()
            .lock()
            .map_err(|_| crate::error::AppError::internal("流量流状态锁异常"))?;
        if enabled {
            owners.insert(owner);
        } else {
            owners.remove(&owner);
        }
        !owners.is_empty()
    };
    if should_run {
        ensure_traffic_stream(&app);
    } else {
        stop_traffic_stream(&app);
    }
    Ok(())
}

fn ensure_traffic_stream(app: &AppHandle) {
    let Some(state) = app.try_state::<SharedState>() else {
        return;
    };
    let already_running = state
        .clash
        .lock()
        .map(|rt| {
            rt.traffic_cancel
                .as_ref()
                .is_some_and(|c| !c.load(Ordering::Relaxed))
        })
        .unwrap_or(false);
    if already_running {
        return;
    }
    restart_traffic_stream(app);
}

/// 窗口隐藏/关闭时主动释放该窗口的流量流与日志流订阅（避免 WebView2 未触发 visibilitychange）
pub fn release_owner(app: &AppHandle, owner: &str) {
    let empty_traffic = match stream_owners().lock() {
        Ok(mut owners) => {
            owners.remove(owner);
            owners.is_empty()
        }
        Err(_) => true,
    };
    if empty_traffic {
        stop_traffic_stream(app);
    }
    let empty_logs = match log_owners().lock() {
        Ok(mut owners) => {
            owners.remove(owner);
            owners.is_empty()
        }
        Err(_) => true,
    };
    if empty_logs {
        stop_log_stream(app);
    }
}

fn stop_log_stream(app: &AppHandle) {
    let Some(state) = app.try_state::<SharedState>() else {
        return;
    };
    if let Ok(mut rt) = state.clash.lock() {
        if let Some(cancel) = rt.log_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
    };
}

fn restart_log_stream(app: &AppHandle, level: String) {
    let Some(state) = app.try_state::<SharedState>() else {
        return;
    };
    let (cancel, gen) = {
        let Ok(mut rt) = state.clash.lock() else {
            return;
        };
        if let Some(old) = rt.log_cancel.take() {
            old.store(true, Ordering::Relaxed);
        }
        rt.log_gen = rt.log_gen.wrapping_add(1);
        let c = Arc::new(AtomicBool::new(false));
        rt.log_cancel = Some(Arc::clone(&c));
        (c, rt.log_gen)
    };
    let app_c = app.clone();
    std::thread::spawn(move || {
        let Some(st) = app_c.try_state::<SharedState>() else {
            return;
        };
        if let Ok(inst) = manager::resolve_instance(&st, None) {
            if let Ok(client) = manager::client_for(&inst) {
                let app_emit = app_c.clone();
                let _ = client.stream_logs(&level, &cancel, |line: ClashLogLine| {
                    let _ = app_emit.emit("sunet://clash-log", &line);
                });
            }
        }
        if let Some(st) = app_c.try_state::<SharedState>() {
            if let Ok(mut rt) = st.clash.lock() {
                if rt.log_gen == gen {
                    rt.log_cancel = None;
                }
            }
        }
    });
}

fn stop_traffic_stream(app: &AppHandle) {
    let Some(state) = app.try_state::<SharedState>() else {
        return;
    };
    if let Ok(mut rt) = state.clash.lock() {
        if let Some(cancel) = rt.traffic_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        rt.health.up_bytes_per_sec = 0;
        rt.health.down_bytes_per_sec = 0;
    };
}

fn restart_traffic_stream(app: &AppHandle) {
    let Some(state) = app.try_state::<SharedState>() else {
        return;
    };
    let (cancel, gen) = {
        let Ok(mut rt) = state.clash.lock() else {
            return;
        };
        if let Some(old) = rt.traffic_cancel.take() {
            old.store(true, Ordering::Relaxed);
        }
        rt.traffic_gen = rt.traffic_gen.wrapping_add(1);
        let c = Arc::new(AtomicBool::new(false));
        rt.traffic_cancel = Some(Arc::clone(&c));
        (c, rt.traffic_gen)
    };
    let app_c = app.clone();
    std::thread::spawn(move || {
        while !cancel.load(Ordering::Relaxed) {
            let Some(st) = app_c.try_state::<SharedState>() else {
                break;
            };
            let inst = match manager::resolve_instance(&st, None) {
                Ok(i) => i,
                Err(_) => break,
            };
            let client = match manager::client_for(&inst) {
                Ok(c) => c,
                Err(_) => break,
            };
            let app_emit = app_c.clone();
            let st_tick = st.inner().clone();
            let _ = client.stream_traffic(&cancel, |t: ClashTraffic| {
                if let Ok(mut rt) = st_tick.clash.lock() {
                    rt.health.up_bytes_per_sec = t.up;
                    rt.health.down_bytes_per_sec = t.down;
                }
                let _ = app_emit.emit("sunet://clash-traffic", &t);
            });
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            // 流意外中断后短暂退避再重试一次（仍受 cancel 控制）
            for _ in 0..20 {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
        if let Some(st) = app_c.try_state::<SharedState>() {
            if let Ok(mut rt) = st.clash.lock() {
                if rt.traffic_gen == gen {
                    rt.traffic_cancel = None;
                }
            }
        }
    });
}
