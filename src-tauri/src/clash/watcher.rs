//! 轻量 NAS / 远端 Clash 健康观察者（零外网流量 TCP 探活 + 防抖告警）
//!
//! 仅当配置了活跃 Clash 实例且 `watch_interval_sec > 0` 时探测；
//! 连续 `fail_threshold` 次不可达才触发告警与托盘更新，避免 Wi-Fi 瞬时抖动误报。

use crate::config::ClashInstance;
use crate::state::SharedState;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

pub fn spawn(app: AppHandle) {
    std::thread::spawn(move || {
        // 启动宽限：等待主窗口与托盘初始化完成
        std::thread::sleep(Duration::from_secs(6));
        let mut last_auto_select = std::time::Instant::now();
        loop {
            if app.get_webview_window("main").is_none() {
                break;
            }
            let Some(state) = app.try_state::<SharedState>() else {
                break;
            };
            let (module_on, inst, interval, threshold, auto_sel, auto_interval) = match state.cfg_clone() {
                Ok(c) => (
                    c.clash.is_enabled(),
                    c.clash.active_instance().cloned(),
                    c.clash.probe.watch_interval_sec,
                    c.clash.probe.fail_threshold.max(1),
                    c.clash.probe.auto_select_enabled,
                    c.clash.probe.auto_select_interval_sec.clamp(60, 3600),
                ),
                Err(_) => {
                    std::thread::sleep(Duration::from_secs(10));
                    continue;
                }
            };
            if !module_on || (interval == 0 && !auto_sel) {
                std::thread::sleep(Duration::from_secs(10));
                continue;
            }
            if let Some(inst) = inst {
                if interval > 0 {
                    check_once(&app, &state, &inst, threshold);
                }
                if auto_sel && last_auto_select.elapsed() >= Duration::from_secs(auto_interval as u64) {
                    last_auto_select = std::time::Instant::now();
                    let online = state
                        .clash
                        .lock()
                        .map(|rt| rt.health.status == "online")
                        .unwrap_or(false);
                    if online {
                        if let Ok(Some(best)) =
                            super::manager::auto_select_fastest(&state, Some(&inst.id), true)
                        {
                            log::info!(
                                target: "clash",
                                "自动测速优选已切换 [{}] → {}（{} ms）",
                                best.group,
                                best.selected,
                                best.delay_ms
                            );
                            crate::cmd::emit_refresh(&app);
                        }
                    }
                }
            }
            let sleep_sec = if interval > 0 {
                interval.max(10) as u64
            } else {
                30
            };
            std::thread::sleep(Duration::from_secs(sleep_sec));
        }
    });
}

fn target_port(inst: &ClashInstance) -> u16 {
    if inst.mixed_port > 0 {
        inst.mixed_port
    } else if inst.http_port > 0 {
        inst.http_port
    } else if inst.socks_port > 0 {
        inst.socks_port
    } else {
        super::parse_controller_url(&inst.controller_url)
            .map(|(_, _, p)| p)
            .unwrap_or(9090)
    }
}

fn check_once(app: &AppHandle, state: &SharedState, inst: &ClashInstance, threshold: u32) {
    let port = target_port(inst);
    let timeout = crate::probe::probe_timeout_for_host(&inst.host).min(Duration::from_millis(1800));
    // 用真正的 HTTP /version 探活（no_proxy），避免遇到「TCP 仍 LISTENING 但内核已卡死」时
    // 误判 online 并每 20 秒循环刷屏「已恢复连接」和触发前端卡顿刷新。
    let reachable = match super::manager::client_for(inst) {
        Ok(client) => client.ping_version(timeout).is_ok(),
        Err(_) => crate::probe::tcp_probe(&inst.host, port, timeout),
    };

    let (notify_offline, notify_recovered, snapshot) = {
        let Ok(mut rt) = state.clash.lock() else {
            return;
        };
        let was_offline = rt.health.status == "offline";
        rt.health.instance_id = Some(inst.id.clone());
        rt.health.instance_name = Some(inst.name.clone());
        rt.health.last_checked_at = Some(chrono::Local::now().to_rfc3339());
        let mut go_offline = false;
        let mut go_online = false;
        if reachable {
            rt.health.fail_count = 0;
            if rt.health.status != "auth_error" {
                rt.health.status = "online".into();
                rt.health.message = None;
            }
            go_online = was_offline;
        } else {
            rt.health.fail_count = rt.health.fail_count.saturating_add(1);
            if rt.health.fail_count >= threshold && !was_offline {
                rt.health.status = "offline".into();
                rt.health.message = Some(format!(
                    "连续 {} 次无法连接 {}:{}",
                    rt.health.fail_count, inst.host, port
                ));
                go_offline = true;
            }
        }
        (go_offline, go_online, rt.health.clone())
    };

    if notify_offline {
        log::warn!(target: "clash", "Clash 实例「{}」已离线（连续 {threshold} 次探活失败）", inst.name);
        let _ = app.emit("sunet://clash-health", &snapshot);
        crate::tray::refresh(app);
        // 本机内置内核可能是用户主动停止，避免补弹一条误导性的「NAS 离线」弹窗
        if inst.kind == crate::config::ClashInstanceKind::Local {
            return;
        }
        if run_scene_rules(app, state, "nas_offline") {
            return;
        }
        crate::notify::send(
            app,
            crate::notify::Level::Warn,
            "Clash 实例已离线",
            &format!(
                "「{}」连续 {threshold} 次无法连接，建议暂时切回直连以免断网",
                inst.name
            ),
            vec![crate::notify::action("查看详情", "open:clash")],
            false,
        );
    } else if notify_recovered {
        let kind_label = if inst.kind == crate::config::ClashInstanceKind::Local {
            "内置 Mihomo"
        } else {
            "远端 Clash 实例"
        };
        log::info!(target: "clash", "{kind_label}「{}」已恢复连接", inst.name);
        let _ = app.emit("sunet://clash-health", &snapshot);
        crate::tray::refresh(app);
        if inst.kind != crate::config::ClashInstanceKind::Local {
            let _ = run_scene_rules(app, state, "nas_online");
        }
    }
}

/// 触发匹配的启用场景规则（返回是否已自动执行了某条规则）
fn run_scene_rules(app: &AppHandle, state: &SharedState, trigger: &str) -> bool {
    let paused = state
        .clash
        .lock()
        .map(|rt| rt.auto_scene_paused)
        .unwrap_or(false);
    if paused {
        return false;
    }
    let rules = state
        .cfg_clone()
        .map(|c| c.clash.scene_rules)
        .unwrap_or_default();
    let Some(rule) = rules.into_iter().find(|r| r.enabled && r.trigger == trigger) else {
        return false;
    };
    log::info!(
        target: "clash",
        "触发场景自动规则「{}」（trigger={trigger}, action={}, target={}）",
        rule.name,
        rule.action,
        rule.target_id
    );
    let outcome = match rule.action.as_str() {
        "direct_system" => super::manager::sync_system_proxy(state, None, false)
            .map(|r| r.message),
        "switch_instance" if !rule.target_id.trim().is_empty() => {
            super::manager::activate_instance(state, &rule.target_id).and_then(|v| {
                if v.sync_system_proxy {
                    let _ = super::manager::sync_system_proxy(state, Some(&v.id), true)?;
                }
                Ok(format!("已切换至实例「{}」", v.name))
            })
        }
        "apply_profile" if !rule.target_id.trim().is_empty() => {
            crate::apply::apply_profile(state, &rule.target_id).map(|r| r.message)
        }
        _ => return false,
    };
    crate::cmd::emit_refresh(app);
    crate::tray::refresh(app);
    match outcome {
        Ok(msg) => crate::notify::send(
            app,
            crate::notify::Level::Info,
            &format!("已自动执行场景「{}」", rule.name),
            &msg,
            vec![crate::notify::action("查看详情", "open:clash")],
            false,
        ),
        Err(e) => crate::notify::send(
            app,
            crate::notify::Level::Warn,
            &format!("场景「{}」执行失败", rule.name),
            &e.to_string(),
            vec![crate::notify::action("查看详情", "open:clash")],
            false,
        ),
    }
    true
}
