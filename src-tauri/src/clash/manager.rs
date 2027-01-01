//! Clash / Mihomo 双引擎业务门面（实例管理 / 策略切换 / 智能测速 / 系统代理联动）

use super::controller::ControllerClient;
use super::{
    gfwlist, overrides, pac_server, secret_ref_for, secrets, validate_controller_url,
    BestNodeResult, ClashConnectionsSnapshot, ClashInstanceView, ClashMode, ClashOverview,
    ClashRuleItem, DelayResult, OverridesView,
};
use crate::apply::{self, ApplyTargets, ProxyEndpoint, ProxyTarget};
use crate::config::{
    ClashInstance, ClashInstanceKind, ClashOverrides, ClashProbeConfig, ClashProxyRule,
    GfwListConfig, DEFAULT_BYPASS,
};
use crate::error::{AppError, Result, E3005, E8001, E8002, E8005, E8006, E8007};
use crate::state::AppState;
use serde::Deserialize;

#[derive(Deserialize, Clone, Debug)]
pub struct SaveClashInstanceInput {
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub kind: ClashInstanceKind,
    pub host: String,
    #[serde(default)]
    pub mixed_port: u16,
    #[serde(default)]
    pub http_port: u16,
    #[serde(default)]
    pub socks_port: u16,
    #[serde(default)]
    pub rule_port: u16,
    #[serde(default)]
    pub routing_mode: String,
    pub controller_url: String,
    /// `None` = 保留原有 Secret；`Some("")` = 清除 Secret；`Some("...")` = 更新 Secret
    #[serde(default)]
    pub secret: Option<String>,
    #[serde(default)]
    pub allow_insecure_http_lan: bool,
    #[serde(default)]
    pub sync_system_proxy: bool,
    #[serde(default)]
    pub bypass: String,
    #[serde(default)]
    pub set_active: bool,
}

pub fn normalize_routing_mode(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "rule_port" | "rule" => "rule_port".into(),
        "gfwlist_pac" | "gfwlist" | "pac" => "gfwlist_pac".into(),
        _ => "mixed".into(),
    }
}

fn to_view(inst: &ClashInstance, active_id: Option<&str>) -> ClashInstanceView {
    ClashInstanceView {
        id: inst.id.clone(),
        name: inst.name.clone(),
        kind: match inst.kind {
            ClashInstanceKind::Remote => "remote".into(),
            ClashInstanceKind::Local => "local".into(),
        },
        host: inst.host.clone(),
        mixed_port: inst.mixed_port,
        http_port: inst.http_port,
        socks_port: inst.socks_port,
        rule_port: inst.rule_port,
        routing_mode: normalize_routing_mode(&inst.routing_mode),
        controller_url: inst.controller_url.clone(),
        has_secret: secrets::has(&inst.secret_ref),
        allow_insecure_http_lan: inst.allow_insecure_http_lan,
        sync_system_proxy: inst.sync_system_proxy,
        bypass: inst.bypass.clone(),
        pinned_groups: inst.pinned_groups.clone(),
        pinned_nodes: inst.pinned_nodes.clone(),
        is_active: active_id == Some(inst.id.as_str()),
    }
}

pub fn list_instances(state: &AppState) -> Result<Vec<ClashInstanceView>> {
    let cfg = state.cfg_clone()?;
    let active = cfg
        .clash
        .active_instance()
        .map(|i| i.id.clone());
    Ok(cfg
        .clash
        .instances
        .iter()
        .map(|i| to_view(i, active.as_deref()))
        .collect())
}

pub fn save_instance(state: &AppState, input: SaveClashInstanceInput) -> Result<ClashInstanceView> {
    state.assert_writable()?;
    let name = input.name.trim().to_string();
    if name.is_empty() {
        return Err(AppError::coded(E8005).with_detail("实例名称不能为空"));
    }
    let host = crate::os::proxy_addr::strip_brackets(input.host.trim()).to_string();
    if !crate::os::proxy_addr::host_ok(&host) {
        return Err(AppError::coded(E8005).with_detail(format!("代理主机地址非法：{host}")));
    }
    let controller_url =
        validate_controller_url(&input.controller_url, input.allow_insecure_http_lan)?;

    let id = if input.id.trim().is_empty() {
        format!("clash-{}", &uuid::Uuid::new_v4().to_string()[..8])
    } else {
        input.id.trim().to_string()
    };
    let secret_ref = secret_ref_for(&id);

    // 先处理凭据库，成功后再落盘配置（绝不把 Secret 放进 config.json）
    if let Some(ref secret_val) = input.secret {
        let trimmed = secret_val.trim();
        if trimmed.is_empty() {
            secrets::delete(&secret_ref)?;
        } else {
            secrets::set(&secret_ref, trimmed)?;
        }
    }

    let view = state.with_cfg_mut(|c| {
        c.clash.enabled = Some(true);
        let existing_pins = c
            .clash
            .instance(&id)
            .map(|x| (x.pinned_groups.clone(), x.pinned_nodes.clone()))
            .unwrap_or_default();
        let inst = ClashInstance {
            id: id.clone(),
            name,
            kind: input.kind,
            host,
            mixed_port: input.mixed_port,
            http_port: input.http_port,
            socks_port: input.socks_port,
            rule_port: input.rule_port,
            routing_mode: normalize_routing_mode(&input.routing_mode),
            controller_url,
            secret_ref,
            allow_insecure_http_lan: input.allow_insecure_http_lan,
            sync_system_proxy: input.sync_system_proxy,
            bypass: input.bypass.trim().to_string(),
            pinned_groups: existing_pins.0,
            pinned_nodes: existing_pins.1,
        };
        if let Some(slot) = c.clash.instances.iter_mut().find(|x| x.id == id) {
            *slot = inst;
        } else {
            c.clash.instances.push(inst);
        }
        if input.set_active || c.clash.active_instance_id.is_none() {
            c.clash.active_instance_id = Some(id.clone());
        }
        let active_id = c.clash.active_instance().map(|x| x.id.clone());
        let saved = c.clash.instance(&id).cloned().ok_or_else(|| AppError::internal("实例保存异常"))?;
        Ok(to_view(&saved, active_id.as_deref()))
    })?;
    state.save_cfg()?;
    Ok(view)
}

pub fn delete_instance(state: &AppState, id: &str) -> Result<()> {
    state.assert_writable()?;
    let removed_ref = state.with_cfg_mut(|c| {
        let idx = c
            .clash
            .instances
            .iter()
            .position(|i| i.id == id)
            .ok_or_else(|| AppError::internal(format!("Clash 实例不存在：{id}")))?;
        let removed = c.clash.instances.remove(idx);
        if c.clash.active_instance_id.as_deref() == Some(id) {
            c.clash.active_instance_id = c.clash.instances.first().map(|i| i.id.clone());
        }
        Ok(removed.secret_ref)
    })?;
    let _ = secrets::delete(&removed_ref);
    state.save_cfg()?;
    Ok(())
}

pub fn activate_instance(state: &AppState, id: &str) -> Result<ClashInstanceView> {
    state.assert_writable()?;
    let view = state.with_cfg_mut(|c| {
        if c.clash.instance(id).is_none() {
            return Err(AppError::internal(format!("Clash 实例不存在：{id}")));
        }
        c.clash.enabled = Some(true);
        c.clash.active_instance_id = Some(id.to_string());
        let inst = c.clash.instance(id).unwrap().clone();
        Ok(to_view(&inst, Some(id)))
    })?;
    state.save_cfg()?;
    Ok(view)
}

pub fn resolve_instance(state: &AppState, id: Option<&str>) -> Result<ClashInstance> {
    let cfg = state.cfg_clone()?;
    let inst = match id.filter(|s| !s.trim().is_empty()) {
        Some(target) => cfg.clash.instance(target),
        None => cfg.clash.active_instance(),
    };
    inst.cloned()
        .ok_or_else(|| AppError::coded(E8001).with_detail("尚未配置任何 Clash / NAS 实例"))
}

pub fn client_for(inst: &ClashInstance) -> Result<ControllerClient> {
    let url = validate_controller_url(&inst.controller_url, inst.allow_insecure_http_lan)?;
    let secret = secrets::get(&inst.secret_ref)?;
    Ok(ControllerClient::new(url, secret))
}

fn format_controller_offline(
    inst: &ClashInstance,
    client: &ControllerClient,
    err: Option<&AppError>,
) -> String {
    let endpoint = client
        .endpoint()
        .map(|(h, p)| format!("{h}:{p}"))
        .unwrap_or_else(|| inst.controller_url.clone());
    if let Some(e) = err {
        if e.code == E8002 {
            return if inst.kind == ClashInstanceKind::Local {
                "内置 Mihomo 鉴权失败（Secret 不匹配，可尝试重启内核）".into()
            } else {
                format!("Controller {endpoint} 鉴权失败，请检查「编辑 → Secret 密钥」")
            };
        }
        let detail = e.detail.as_deref().unwrap_or("");
        if detail.contains("响应超时") {
            return if inst.kind == ClashInstanceKind::Local {
                format!("内置 Mihomo 控制端口 {endpoint} 有监听但无响应（可能 TUN 内核卡住，点击「重启」即可恢复）")
            } else {
                format!("远端控制器 {endpoint} 响应超时，请检查服务状态或重启")
            };
        }
        if !detail.is_empty() && !detail.contains("error sending request") {
            return if inst.kind == ClashInstanceKind::Local {
                format!("内置 Mihomo 连接异常（{detail}）")
            } else {
                format!("远端控制器 {endpoint} 连接异常（{detail}）")
            };
        }
    }
    if inst.kind == ClashInstanceKind::Local {
        format!("本机控制端口 {endpoint} 当前未监听，启动内置 Mihomo 后即可使用。")
    } else {
        format!("无法连接到 {endpoint}，请确认服务与 External Controller 已开启。")
    }
}

pub fn overview(state: &AppState, instance_id: Option<&str>) -> Result<ClashOverview> {
    let cfg = state.cfg_clone()?;
    let inst = resolve_instance(state, instance_id)?;
    let active_id = cfg.clash.active_instance().map(|i| i.id.clone());
    let view = to_view(&inst, active_id.as_deref());
    let client = client_for(&inst)?;

    // TCP 快速探测：离线时零 HTTP 线程浪费，且直接给出清晰的本机/远端中文提示
    if !client.is_reachable() {
        let msg = format_controller_offline(&inst, &client, None);
        update_health(state, &inst, "offline", None, None, Some(msg.clone()));
        return Ok(ClashOverview {
            instance: view,
            status: "offline".into(),
            version: None,
            mode: ClashMode::Rule,
            groups: Vec::new(),
            up_bytes_per_sec: 0,
            down_bytes_per_sec: 0,
            message: Some(msg),
            prev_proxy_label: pre_clash_proxy_label(&cfg),
        });
    }

    // 短超时 HTTP /version 预检：防止遇到「端口 LISTENING 但内核已卡死」时 3 线程挂满 6~10s 卡死界面
    let ping_timeout = if crate::probe::is_loopback_host(&inst.host) {
        std::time::Duration::from_millis(1800)
    } else {
        std::time::Duration::from_millis(3000)
    };
    let version = match client.ping_version(ping_timeout) {
        Ok(v) => v,
        Err(e) => {
            let status = if e.code == E8002 {
                "auth_error"
            } else {
                "offline"
            };
            let msg = format_controller_offline(&inst, &client, Some(&e));
            update_health(state, &inst, status, None, None, Some(msg.clone()));
            return Ok(ClashOverview {
                instance: view,
                status: status.into(),
                version: None,
                mode: ClashMode::Rule,
                groups: Vec::new(),
                up_bytes_per_sec: 0,
                down_bytes_per_sec: 0,
                message: Some(msg),
                prev_proxy_label: pre_clash_proxy_label(&cfg),
            });
        }
    };

    let (up, down, cache) = state
        .clash
        .lock()
        .map(|rt| {
            (
                rt.health.up_bytes_per_sec,
                rt.health.down_bytes_per_sec,
                rt.delay_cache.clone(),
            )
        })
        .unwrap_or_default();

    // 并发拉取 /configs 与 /proxies：已确认控制器健康，总耗时仅 ~1×RTT
    let (mode_res, groups_res) = std::thread::scope(|s| {
        let t_mode = s.spawn(|| client.get_mode());
        let t_groups = s.spawn(|| {
            client.list_groups(&inst.pinned_groups, &inst.pinned_nodes, &cache)
        });
        (
            t_mode
                .join()
                .unwrap_or_else(|_| Err(AppError::internal("mode 线程异常"))),
            t_groups
                .join()
                .unwrap_or_else(|_| Err(AppError::internal("groups 线程异常"))),
        )
    });
    let mode = mode_res.unwrap_or(ClashMode::Rule);
    let groups = groups_res.unwrap_or_default();
    update_health(
        state,
        &inst,
        "online",
        Some(mode.as_str().to_string()),
        Some(version.version.clone()),
        None,
    );
    Ok(ClashOverview {
        instance: view,
        status: "online".into(),
        version: Some(version),
        mode,
        groups,
        up_bytes_per_sec: up,
        down_bytes_per_sec: down,
        message: None,
        prev_proxy_label: pre_clash_proxy_label(&cfg),
    })
}

fn update_health(
    state: &AppState,
    inst: &ClashInstance,
    status: &str,
    mode: Option<String>,
    version: Option<String>,
    message: Option<String>,
) {
    if let Ok(mut rt) = state.clash.lock() {
        rt.health.instance_id = Some(inst.id.clone());
        rt.health.instance_name = Some(inst.name.clone());
        rt.health.status = status.into();
        if let Some(m) = mode {
            rt.health.mode = Some(m);
        }
        if let Some(v) = version {
            rt.health.version = Some(v);
        }
        rt.health.last_checked_at = Some(chrono::Local::now().to_rfc3339());
        rt.health.message = message;
        if status == "online" {
            rt.health.fail_count = 0;
        }
    }
}

pub fn set_mode(state: &AppState, instance_id: Option<&str>, mode: ClashMode) -> Result<()> {
    let inst = resolve_instance(state, instance_id)?;
    let client = client_for(&inst)?;
    client.set_mode(mode)?;
    if let Ok(mut rt) = state.clash.lock() {
        rt.health.mode = Some(mode.as_str().to_string());
    }
    log::info!(target: "clash", "已切换 Clash 模式：{} → {}", inst.name, mode.as_str());
    Ok(())
}

pub fn select_proxy(
    state: &AppState,
    instance_id: Option<&str>,
    group: &str,
    name: &str,
) -> Result<()> {
    let inst = resolve_instance(state, instance_id)?;
    let client = client_for(&inst)?;
    client.select_proxy(group, name)?;
    log::info!(target: "clash", "策略组切换：{} [{}] → {}", inst.name, group, name);
    Ok(())
}

pub fn test_delay(
    state: &AppState,
    instance_id: Option<&str>,
    name: &str,
) -> Result<DelayResult> {
    let cfg = state.cfg_clone()?;
    let inst = resolve_instance(state, instance_id)?;
    let client = client_for(&inst)?;
    let res = client.delay_proxy(name, &cfg.clash.probe.test_url, cfg.clash.probe.timeout_ms);
    let now = chrono::Local::now().to_rfc3339();
    if let Ok(mut rt) = state.clash.lock() {
        rt.delay_cache
            .insert(res.name.clone(), (res.delay_ms.unwrap_or(0), now));
    }
    Ok(res)
}

pub fn test_group(
    state: &AppState,
    instance_id: Option<&str>,
    group: &str,
) -> Result<Vec<DelayResult>> {
    let cfg = state.cfg_clone()?;
    let inst = resolve_instance(state, instance_id)?;
    let client = client_for(&inst)?;
    let groups = client.list_groups(&inst.pinned_groups, &inst.pinned_nodes, &Default::default())?;
    let target = groups
        .iter()
        .find(|g| g.name == group)
        .ok_or_else(|| AppError::internal(format!("策略组不存在：{group}")))?;
    let names: Vec<String> = target.nodes.iter().map(|n| n.name.clone()).collect();
    let results = client.delay_group(
        &names,
        &cfg.clash.probe.test_url,
        cfg.clash.probe.timeout_ms,
        cfg.clash.probe.concurrency as usize,
    );
    let now = chrono::Local::now().to_rfc3339();
    if let Ok(mut rt) = state.clash.lock() {
        for r in &results {
            rt.delay_cache
                .insert(r.name.clone(), (r.delay_ms.unwrap_or(0), now.clone()));
        }
    }
    Ok(results)
}

/// 直接按指定节点名批量并发测速（跳过额外 /proxies 拉取，支持流式批量回调）。
pub fn test_nodes<F>(
    state: &AppState,
    instance_id: Option<&str>,
    names: Vec<String>,
    on_batch: F,
) -> Result<Vec<DelayResult>>
where
    F: Fn(&[DelayResult]) + Sync,
{
    let cfg = state.cfg_clone()?;
    let inst = resolve_instance(state, instance_id)?;
    let client = client_for(&inst)?;
    let mut seen = std::collections::HashSet::new();
    let unique: Vec<String> = names
        .into_iter()
        .filter(|n| !n.trim().is_empty() && seen.insert(n.clone()))
        .take(2000)
        .collect();
    let results = client.delay_group_with(
        &unique,
        &cfg.clash.probe.test_url,
        cfg.clash.probe.timeout_ms,
        cfg.clash.probe.concurrency as usize,
        |r| on_batch(std::slice::from_ref(r)),
    );
    let now = chrono::Local::now().to_rfc3339();
    if let Ok(mut rt) = state.clash.lock() {
        for r in &results {
            rt.delay_cache
                .insert(r.name.clone(), (r.delay_ms.unwrap_or(0), now.clone()));
        }
    }
    Ok(results)
}

/// 并发测速后自动切换到延迟最低的可用节点（排除 REJECT / 嵌套策略组）
pub fn select_best(
    state: &AppState,
    instance_id: Option<&str>,
    group: &str,
) -> Result<BestNodeResult> {
    let cfg = state.cfg_clone()?;
    let inst = resolve_instance(state, instance_id)?;
    let client = client_for(&inst)?;
    let groups = client.list_groups(&inst.pinned_groups, &inst.pinned_nodes, &Default::default())?;
    let target = groups
        .iter()
        .find(|g| g.name == group)
        .ok_or_else(|| AppError::internal(format!("策略组不存在：{group}")))?;
    let selectable_names: Vec<String> = target
        .nodes
        .iter()
        .filter(|n| {
            !matches!(
                n.kind.as_str(),
                "Direct" | "Reject" | "RejectDrop" | "Compatible" | "Pass"
            ) && !n.name.eq_ignore_ascii_case("DIRECT")
                && !n.name.eq_ignore_ascii_case("REJECT")
                && !n.name.eq_ignore_ascii_case("REJECT-DROP")
        })
        .map(|n| n.name.clone())
        .collect();
    if selectable_names.is_empty() {
        return Err(AppError::coded(E8007).with_detail("当前策略组没有可测速的服务器节点"));
    }
    let results = client.delay_group(
        &selectable_names,
        &cfg.clash.probe.test_url,
        cfg.clash.probe.timeout_ms,
        cfg.clash.probe.concurrency as usize,
    );
    let now = chrono::Local::now().to_rfc3339();
    if let Ok(mut rt) = state.clash.lock() {
        for r in &results {
            rt.delay_cache
                .insert(r.name.clone(), (r.delay_ms.unwrap_or(0), now.clone()));
        }
    }
    let best = results
        .into_iter()
        .filter(|r| r.ok && r.delay_ms.is_some())
        .min_by_key(|r| r.delay_ms.unwrap_or(u32::MAX))
        .ok_or_else(|| AppError::coded(E8007).with_detail("当前策略组没有可用节点"))?;
    let delay_ms = best.delay_ms.unwrap_or(0);
    // 若传入的是只读 `AllNodes` 汇总视图，切到主 `Selector` 组里执行
    let apply_group = if target.kind == "AllNodes" {
        groups
            .iter()
            .find(|g| g.kind == "Selector" && g.name != "GLOBAL" && g.nodes.iter().any(|n| n.name == best.name))
            .map(|g| g.name.as_str())
            .unwrap_or("GLOBAL")
    } else {
        group
    };
    select_proxy(state, instance_id, apply_group, &best.name)?;
    Ok(BestNodeResult {
        group: apply_group.to_string(),
        selected: best.name,
        delay_ms,
    })
}

/// 智能自动选择：优先测速全部服务器，切换到最低延迟可用节点（带迟滞防抖阈值）
pub fn auto_select_fastest(
    state: &AppState,
    instance_id: Option<&str>,
    respect_tolerance: bool,
) -> Result<Option<BestNodeResult>> {
    let cfg = state.cfg_clone()?;
    let inst = resolve_instance(state, instance_id)?;
    let client = client_for(&inst)?;
    let groups = client.list_groups(&inst.pinned_groups, &inst.pinned_nodes, &Default::default())?;

    // 找到主 Selector 组（优先置顶、排除 GLOBAL 和只读 AllNodes）
    let main_group = groups
        .iter()
        .find(|g| g.pinned && g.kind == "Selector" && g.name != "GLOBAL")
        .or_else(|| groups.iter().find(|g| g.kind == "Selector" && g.name != "GLOBAL" && g.name != "全部服务器"))
        .or_else(|| groups.iter().find(|g| g.kind == "Selector" && g.name != "GLOBAL"))
        .ok_or_else(|| AppError::coded(E8007).with_detail("未找到可自动切换的 Selector 策略组"))?;

    let is_real_candidate = |kind: &str, name: &str| -> bool {
        !matches!(
            kind,
            "Selector" | "URLTest" | "Fallback" | "LoadBalance" | "Relay" | "Direct" | "Reject" | "RejectDrop" | "Compatible" | "Pass"
        ) && !name.eq_ignore_ascii_case("DIRECT")
            && !name.eq_ignore_ascii_case("REJECT")
            && !name.eq_ignore_ascii_case("REJECT-DROP")
    };

    // 优先在主组里测真实服务器；若主组只引用子组（如 `自动选择`），则回退到 `全部服务器` 测真实节点
    let mut candidates: Vec<String> = main_group
        .nodes
        .iter()
        .filter(|n| is_real_candidate(&n.kind, &n.name))
        .map(|n| n.name.clone())
        .collect();
    if candidates.is_empty() {
        if let Some(all_g) = groups.iter().find(|g| g.name == "全部服务器") {
            candidates = all_g
                .nodes
                .iter()
                .filter(|n| is_real_candidate(&n.kind, &n.name))
                .map(|n| n.name.clone())
                .collect();
        }
    }
    if candidates.is_empty() {
        // 如果存在原生 url-test 自动选择组且在主组中，直接切过去
        if let Some(auto_g) = groups
            .iter()
            .find(|g| g.kind == "URLTest" && main_group.nodes.iter().any(|n| n.name == g.name))
        {
            select_proxy(state, instance_id, &main_group.name, &auto_g.name)?;
            return Ok(Some(BestNodeResult {
                group: main_group.name.clone(),
                selected: auto_g.name.clone(),
                delay_ms: 0,
            }));
        }
        return Err(AppError::coded(E8007).with_detail("未找到可供测速优选的服务器节点"));
    }

    let results = client.delay_group(
        &candidates,
        &cfg.clash.probe.test_url,
        cfg.clash.probe.timeout_ms,
        cfg.clash.probe.concurrency as usize,
    );
    let now = chrono::Local::now().to_rfc3339();
    if let Ok(mut rt) = state.clash.lock() {
        for r in &results {
            rt.delay_cache
                .insert(r.name.clone(), (r.delay_ms.unwrap_or(0), now.clone()));
        }
    }

    let current_delay = results
        .iter()
        .find(|r| r.name == main_group.now && r.ok)
        .and_then(|r| r.delay_ms);
    let Some(best) = results
        .into_iter()
        .filter(|r| r.ok && r.delay_ms.is_some())
        .min_by_key(|r| r.delay_ms.unwrap_or(u32::MAX))
    else {
        return Err(AppError::coded(E8007).with_detail("测速后没有可用服务器节点"));
    };
    let best_ms = best.delay_ms.unwrap_or(0);
    if respect_tolerance {
        let tol = cfg.clash.probe.auto_select_tolerance_ms;
        if let Some(cur_ms) = current_delay {
            if best.name == main_group.now || cur_ms <= best_ms.saturating_add(tol) {
                return Ok(None);
            }
        }
    }
    let apply_group = if main_group.nodes.iter().any(|n| n.name == best.name) {
        main_group.name.as_str()
    } else if let Some(all_sel) = groups
        .iter()
        .find(|g| g.kind == "Selector" && g.name != "GLOBAL" && g.nodes.iter().any(|n| n.name == best.name))
    {
        all_sel.name.as_str()
    } else {
        main_group.name.as_str()
    };
    select_proxy(state, instance_id, apply_group, &best.name)?;
    Ok(Some(BestNodeResult {
        group: apply_group.to_string(),
        selected: best.name,
        delay_ms: best_ms,
    }))
}

pub fn close_connections(state: &AppState, instance_id: Option<&str>) -> Result<()> {
    let inst = resolve_instance(state, instance_id)?;
    let client = client_for(&inst)?;
    client.close_all_connections()
}

pub fn close_connection(state: &AppState, instance_id: Option<&str>, id: &str) -> Result<()> {
    let inst = resolve_instance(state, instance_id)?;
    let client = client_for(&inst)?;
    client.close_connection(id)
}

pub fn list_connections(
    state: &AppState,
    instance_id: Option<&str>,
) -> Result<ClashConnectionsSnapshot> {
    let inst = resolve_instance(state, instance_id)?;
    let client = client_for(&inst)?;
    client.list_connections()
}

pub fn list_rules(state: &AppState, instance_id: Option<&str>) -> Result<Vec<ClashRuleItem>> {
    let inst = resolve_instance(state, instance_id)?;
    let client = client_for(&inst)?;
    client.list_rules()
}

pub fn list_rule_set_payloads(
    state: &AppState,
    instance_id: Option<&str>,
) -> std::collections::HashMap<String, Vec<String>> {
    resolve_instance(state, instance_id)
        .ok()
        .and_then(|inst| client_for(&inst).ok())
        .map(|c| c.list_rule_set_payloads())
        .unwrap_or_default()
}

pub fn get_overrides_view(state: &AppState) -> Result<OverridesView> {
    let cfg = state.cfg_clone()?;
    let o = cfg.clash.overrides;
    let rules = overrides::build_rules(&o);
    let yaml = overrides::render_yaml_snippet(&o);
    Ok(OverridesView {
        overrides: o,
        rule_pack_catalog: overrides::rule_pack_catalog(),
        yaml_snippet: yaml,
        rule_count: rules.len(),
    })
}

pub fn save_overrides(state: &AppState, input: ClashOverrides) -> Result<OverridesView> {
    state.assert_writable()?;
    let clean = overrides::sanitize(input)?;
    state.with_cfg_mut(|c| {
        c.clash.overrides = clean.clone();
        Ok(())
    })?;
    state.save_cfg()?;
    let rules = overrides::build_rules(&clean);
    let yaml = overrides::render_yaml_snippet(&clean);
    reload_pac_if_running(state, &clean);
    Ok(OverridesView {
        overrides: clean,
        rule_pack_catalog: overrides::rule_pack_catalog(),
        yaml_snippet: yaml,
        rule_count: rules.len(),
    })
}

pub fn list_providers(
    state: &AppState,
    instance_id: Option<&str>,
) -> Result<super::ClashProvidersSnapshot> {
    let inst = resolve_instance(state, instance_id)?;
    let client = client_for(&inst)?;
    client.list_providers()
}

pub fn update_provider(
    state: &AppState,
    instance_id: Option<&str>,
    kind: &str,
    name: &str,
) -> Result<()> {
    let inst = resolve_instance(state, instance_id)?;
    let client = client_for(&inst)?;
    client.update_provider(kind, name)
}

/// 从四层诊断一键添加置顶直连或代理规则
pub fn quick_add_override(
    state: &AppState,
    domain: &str,
    target: &str,
) -> Result<OverridesView> {
    state.assert_writable()?;
    let clean_domain = overrides::normalize_domain(domain)?;
    let target = target.trim();
    if target.is_empty() {
        return Err(AppError::coded(E8005).with_detail("目标策略不能为空"));
    }
    let mut o = state.cfg_clone()?.clash.overrides;
    if target.eq_ignore_ascii_case("DIRECT") {
        o.proxy_rules.retain(|r| r.domain != clean_domain);
        if !o.direct_domains.contains(&clean_domain) {
            o.direct_domains.insert(0, clean_domain);
        }
    } else {
        o.direct_domains.retain(|d| d != &clean_domain);
        if let Some(slot) = o.proxy_rules.iter_mut().find(|r| r.domain == clean_domain) {
            slot.target = target.to_string();
        } else {
            o.proxy_rules.insert(
                0,
                ClashProxyRule {
                    domain: clean_domain,
                    target: target.to_string(),
                },
            );
        }
    }
    save_overrides(state, o)
}

/// 从四层诊断一键将域名追加到系统代理绕过列表（直连，立即生效）
pub fn add_system_bypass(state: &AppState, domain: &str) -> Result<apply::ApplyReport> {
    let clean_domain = overrides::normalize_domain(domain)?;
    let cur = crate::os::system_proxy::read()?;
    if !cur.enable {
        return Err(AppError::coded(E8005).with_detail("当前系统代理未开启，无需添加绕过域名"));
    }
    let merged = crate::os::proxy_addr::ensure_proxy_hosts_bypassed(&cur.bypass, &[&clean_domain]);
    let http = cur
        .http_proxy
        .as_deref()
        .and_then(crate::os::proxy_addr::parse);
    let https = cur
        .https_proxy
        .as_deref()
        .and_then(crate::os::proxy_addr::parse)
        .filter(|(_, p)| *p > 0)
        .map(|(host, port)| ProxyEndpoint { host, port });
    let socks = cur
        .socks_proxy
        .as_deref()
        .and_then(crate::os::proxy_addr::parse)
        .filter(|(_, p)| *p > 0)
        .map(|(host, port)| ProxyEndpoint { host, port });
    let (host, port) = http.unwrap_or_default();
    let targets = ApplyTargets {
        proxy: Some(ProxyTarget {
            enable: true,
            host,
            port,
            https,
            socks,
            bypass: merged,
            probe: false,
            disable_pac: false,
        }),
        strict_verify: false,
        ..Default::default()
    };
    apply::apply(state, &targets, &format!("系统代理绕过添加 {clean_domain}"))
}

pub fn toggle_pin_group(state: &AppState, instance_id: Option<&str>, group: &str) -> Result<Vec<String>> {
    state.assert_writable()?;
    let target_id = resolve_instance(state, instance_id)?.id;
    let out = state.with_cfg_mut(|c| {
        let inst = c
            .clash
            .instances
            .iter_mut()
            .find(|i| i.id == target_id)
            .ok_or_else(|| AppError::internal("Clash 实例不存在"))?;
        if let Some(pos) = inst.pinned_groups.iter().position(|g| g == group) {
            inst.pinned_groups.remove(pos);
        } else {
            inst.pinned_groups.push(group.to_string());
        }
        Ok(inst.pinned_groups.clone())
    })?;
    state.save_cfg()?;
    Ok(out)
}

pub fn toggle_pin_node(state: &AppState, instance_id: Option<&str>, node: &str) -> Result<Vec<String>> {
    state.assert_writable()?;
    let target_id = resolve_instance(state, instance_id)?.id;
    let out = state.with_cfg_mut(|c| {
        let inst = c
            .clash
            .instances
            .iter_mut()
            .find(|i| i.id == target_id)
            .ok_or_else(|| AppError::internal("Clash 实例不存在"))?;
        if let Some(pos) = inst.pinned_nodes.iter().position(|n| n == node) {
            inst.pinned_nodes.remove(pos);
        } else {
            inst.pinned_nodes.push(node.to_string());
        }
        Ok(inst.pinned_nodes.clone())
    })?;
    state.save_cfg()?;
    Ok(out)
}

pub fn save_probe_config(state: &AppState, probe: ClashProbeConfig) -> Result<ClashProbeConfig> {
    state.assert_writable()?;
    let clamped = ClashProbeConfig {
        test_url: if probe.test_url.trim().is_empty() {
            ClashProbeConfig::default().test_url
        } else {
            probe.test_url.trim().to_string()
        },
        concurrency: probe.concurrency.clamp(1, 32),
        timeout_ms: probe.timeout_ms.clamp(500, 15_000),
        watch_interval_sec: if probe.watch_interval_sec == 0 {
            0
        } else {
            probe.watch_interval_sec.clamp(10, 300)
        },
        fail_threshold: probe.fail_threshold.clamp(1, 10),
        auto_fallback: probe.auto_fallback,
        auto_select_enabled: probe.auto_select_enabled,
        auto_select_interval_sec: probe.auto_select_interval_sec.clamp(60, 3600),
        auto_select_tolerance_ms: probe.auto_select_tolerance_ms.clamp(10, 500),
    };
    state.with_cfg_mut(|c| {
        c.clash.probe = clamped.clone();
        Ok(())
    })?;
    state.save_cfg()?;
    Ok(clamped)
}

/// 若本地规则端口 PAC 服务正在运行，使用最新 GFWList + 覆写原地热更新
fn reload_pac_if_running(state: &AppState, ov: &ClashOverrides) {
    if !pac_server::status().running {
        return;
    }
    let Ok(inst) = resolve_instance(state, None) else {
        return;
    };
    let rule_port = effective_rule_port(&inst);
    if rule_port == 0 {
        return;
    }
    let cache = gfwlist::load_cache();
    let (p_cnt, w_cnt) = cache
        .as_ref()
        .map(|c| (c.proxy_domains.len(), c.whitelist_domains.len()))
        .unwrap_or((0, 0));
    let script = gfwlist::build_pac_script(
        &inst.host,
        rule_port,
        inst.socks_port,
        cache.as_ref(),
        ov,
    );
    pac_server::hot_reload(
        script,
        crate::os::proxy_addr::format(&inst.host, rule_port),
        p_cnt,
        w_cnt,
    );
}

fn effective_rule_port(inst: &ClashInstance) -> u16 {
    if inst.rule_port > 0 {
        inst.rule_port
    } else if inst.mixed_port > 0 {
        inst.mixed_port
    } else {
        inst.http_port
    }
}

fn clear_sunet_pac_if_active() -> bool {
    let cur = crate::os::system_proxy::read().ok();
    let is_ours = cur
        .as_ref()
        .and_then(|s| s.autoconfig_url.as_deref())
        .is_some_and(pac_server::is_sunet_pac_url);
    pac_server::stop();
    is_ours
}

/// 系统代理当前是否由某个 Clash 实例（混合端口 / 规则端口 / SuNet GFWList PAC）联动接管
#[derive(serde::Serialize, Clone, Debug, PartialEq, Eq)]
pub struct ClashProxyLink {
    pub instance_id: String,
    pub instance_name: String,
    /// "mixed" | "rule_port" | "gfwlist_pac"
    pub routing_mode: String,
    /// "混合端口" | "规则端口" | "GFWList 分流"
    pub mode_label: String,
    pub endpoint: String,
    pub is_pac: bool,
}

fn routing_mode_label(mode: &str) -> &'static str {
    match mode {
        "rule_port" => "规则端口",
        "gfwlist_pac" => "GFWList 分流",
        _ => "混合端口",
    }
}

fn matched_clash_port(
    cur: &crate::os::system_proxy::ProxyState,
    inst: &ClashInstance,
) -> Option<u16> {
    let inst_ports = [inst.mixed_port, inst.rule_port, inst.http_port, inst.socks_port];
    let match_one = |raw: &str| {
        crate::os::proxy_addr::parse(raw).and_then(|(h, p)| {
            (h.eq_ignore_ascii_case(&inst.host) && p > 0 && inst_ports.contains(&p)).then_some(p)
        })
    };
    cur.http_proxy
        .as_deref()
        .and_then(match_one)
        .or_else(|| cur.https_proxy.as_deref().and_then(match_one))
        .or_else(|| cur.socks_proxy.as_deref().and_then(match_one))
        .or_else(|| (!cur.server.contains('=')).then_some(cur.server.as_str()).and_then(match_one))
}

fn is_clash_owned_proxy(cur: &crate::os::system_proxy::ProxyState, inst: &ClashInstance) -> bool {
    if cur
        .autoconfig_url
        .as_deref()
        .is_some_and(pac_server::is_sunet_pac_url)
    {
        return true;
    }
    if !cur.enable {
        return false;
    }
    matched_clash_port(cur, inst).is_some()
}

/// 识别当前系统代理是否正由 Clash 实例接管（含混合端口、规则端口与 SuNet 回环 GFWList PAC），
/// 供主界面底栏、快捷小窗、方案总览、代理页、Clash 页与托盘共用同一口径。
pub fn active_clash_proxy_link(
    cfg: &crate::config::Config,
    cur: &crate::os::system_proxy::ProxyState,
) -> Option<ClashProxyLink> {
    if !cfg.clash.is_enabled() || cfg.clash.instances.is_empty() {
        return None;
    }
    let is_sunet_pac = cur
        .pac_present
        && cur
            .autoconfig_url
            .as_deref()
            .is_some_and(pac_server::is_sunet_pac_url);
    if is_sunet_pac {
        let inst = cfg
            .clash
            .active_instance()
            .or_else(|| cfg.clash.instances.first())?;
        let pac_ep = pac_server::status().target_endpoint;
        let port = effective_rule_port(inst);
        let endpoint = if !pac_ep.trim().is_empty() {
            pac_ep
        } else if port > 0 {
            crate::os::proxy_addr::format(&inst.host, port)
        } else {
            inst.host.clone()
        };
        return Some(ClashProxyLink {
            instance_id: inst.id.clone(),
            instance_name: inst.name.clone(),
            routing_mode: "gfwlist_pac".into(),
            mode_label: routing_mode_label("gfwlist_pac").into(),
            endpoint,
            is_pac: true,
        });
    }
    if !cur.enable || cur.pac_present {
        return None;
    }
    let check_inst = |inst: &ClashInstance| {
        let port = matched_clash_port(cur, inst)?;
        let norm_mode = normalize_routing_mode(&inst.routing_mode);
        let routing_mode = if inst.rule_port > 0
            && port == inst.rule_port
            && (inst.mixed_port != inst.rule_port || norm_mode == "rule_port")
        {
            "rule_port"
        } else {
            "mixed"
        };
        Some(ClashProxyLink {
            instance_id: inst.id.clone(),
            instance_name: inst.name.clone(),
            routing_mode: routing_mode.into(),
            mode_label: routing_mode_label(routing_mode).into(),
            endpoint: crate::os::proxy_addr::format(&inst.host, port),
            is_pac: false,
        })
    };
    if let Some(active) = cfg.clash.active_instance() {
        if let Some(link) = check_inst(active) {
            return Some(link);
        }
    }
    cfg.clash.instances.iter().find_map(check_inst)
}

/// 在 Clash 接管系统代理前，记录用户原本生效的系统代理（跳过 Clash 自身地址与 SuNet PAC）
fn remember_pre_clash_proxy(state: &AppState, inst: &ClashInstance) {
    if state.assert_writable().is_err() {
        return;
    }
    let Ok(cur) = crate::os::system_proxy::read() else {
        return;
    };
    if is_clash_owned_proxy(&cur, inst) {
        return;
    }
    if !cur.enable && !cur.pac_present {
        return;
    }
    let _ = state.with_cfg_mut(|c| {
        c.clash.pre_clash_proxy = Some(cur);
        Ok(())
    });
    let _ = state.save_cfg();
}

/// 生成「恢复原代理」按钮的简洁标签（优先取 Clash 接管前保存的系统代理，其次取当前已配代理的方案）
pub fn pre_clash_proxy_label(cfg: &crate::config::Config) -> Option<String> {
    if let Some(ref prev) = cfg.clash.pre_clash_proxy {
        if prev.enable {
            let ep = prev
                .http_proxy
                .as_deref()
                .or(prev.https_proxy.as_deref())
                .or(prev.socks_proxy.as_deref())
                .unwrap_or(prev.server.as_str())
                .trim();
            if !ep.is_empty() {
                return Some(format!("原代理 {ep}"));
            }
            return Some("原系统代理".into());
        }
        if prev.pac_present {
            return Some("原 PAC 代理".into());
        }
    }
    if let Some(p) = cfg.active_profile() {
        if !p.is_builtin && p.proxy.enabled && p.proxy.any_endpoint() {
            return Some(format!("方案「{}」", p.name));
        }
    }
    None
}

/// 一键恢复 Clash 接管前的系统代理（或当前已启用代理的方案）
pub fn restore_pre_clash_proxy(state: &AppState) -> Result<apply::ApplyReport> {
    let _cleared = clear_sunet_pac_if_active();
    let cfg = state.cfg_clone()?;

    if let Some(prev) = cfg.clash.pre_clash_proxy.clone() {
        let notified = crate::proxy_ops::restore(&prev)?;
        if state.assert_writable().is_ok() {
            let _ = state.with_cfg_mut(|c| {
                c.clash.pre_clash_proxy = None;
                Ok(())
            });
            let _ = state.save_cfg();
        }
        let label = if prev.enable {
            let ep = prev
                .http_proxy
                .as_deref()
                .or(prev.https_proxy.as_deref())
                .or(prev.socks_proxy.as_deref())
                .unwrap_or(prev.server.as_str());
            format!("已恢复原系统代理 {ep}")
        } else {
            "已恢复原系统代理配置".into()
        };
        let msg = if notified {
            label.clone()
        } else {
            format!("{label}（[E3004] 变更通知失败，部分应用需重启）")
        };
        return Ok(apply::ApplyReport {
            ok: true,
            steps: vec![crate::ipc::ApplyStep {
                kind: "proxy".into(),
                applied: true,
                verified: true,
                message: msg.clone(),
            }],
            rolled_back: false,
            recovery_required: false,
            snapshot_id: None,
            message: msg,
            prompted: false,
            txn: Default::default(),
        });
    }

    if let Some(p) = cfg.active_profile() {
        if !p.is_builtin && p.proxy.enabled && p.proxy.any_endpoint() {
            return apply::apply_profile(state, &p.id);
        }
    }

    sync_system_proxy_with_mode(state, None, false, "mixed")
}

/// 切换并立即应用分流模式：`mixed`（混合端口）| `rule_port`（规则端口分流）| `gfwlist_pac`（规则端口 + GFWList 本地 PAC 分流）
pub fn apply_routing_mode(
    state: &AppState,
    instance_id: Option<&str>,
    mode: &str,
) -> Result<apply::ApplyReport> {
    let norm = normalize_routing_mode(mode);
    let inst = resolve_instance(state, instance_id)?;

    // 持久化实例当前选中的分流模式
    state.with_cfg_mut(|c| {
        if let Some(slot) = c.clash.instances.iter_mut().find(|x| x.id == inst.id) {
            slot.routing_mode = norm.clone();
        }
        Ok(())
    })?;
    let _ = state.save_cfg();

    if norm == "gfwlist_pac" {
        let rule_port = effective_rule_port(&inst);
        if rule_port == 0 {
            return Err(AppError::coded(E8005)
                .with_detail("请先在实例中填写「规则端口」或「Mixed 端口 / HTTP 端口」"));
        }
        // 保护非 SuNet 的第三方 PAC（如公司 VPN），不静默覆盖
        if let Ok(cur) = crate::os::system_proxy::read() {
            if cur.pac_present {
                let url = cur.autoconfig_url.as_deref().unwrap_or("");
                if !pac_server::is_sunet_pac_url(url) {
                    return Err(AppError::coded(E3005)
                        .with_detail("检测到第三方 PAC 正在接管系统代理，请先在「代理」页确认清除后再启用 GFWList 分流"));
                }
            }
        }
        remember_pre_clash_proxy(state, &inst);
        let cfg = state.cfg_clone()?;
        let cache = gfwlist::load_cache();
        let (p_cnt, w_cnt) = cache
            .as_ref()
            .map(|c| (c.proxy_domains.len(), c.whitelist_domains.len()))
            .unwrap_or((0, 0));
        let script = gfwlist::build_pac_script(
            &inst.host,
            rule_port,
            inst.socks_port,
            cache.as_ref(),
            &cfg.clash.overrides,
        );
        let endpoint = crate::os::proxy_addr::format(&inst.host, rule_port);
        let pac_url = pac_server::start_or_update(script, endpoint.clone(), p_cnt, w_cnt)?;
        crate::proxy_ops::set_pac_url(Some(&pac_url))?;
        // 顺手尝试把远端/本机 Mihomo Controller 切成 rule 模式（失败不阻断 PAC）
        if let Ok(client) = client_for(&inst) {
            let _ = client.set_mode(ClashMode::Rule);
            if let Ok(mut rt) = state.clash.lock() {
                rt.health.mode = Some("rule".into());
            }
        }
        let msg = if p_cnt > 0 {
            format!("已启用规则端口 + GFWList 分流（→ {endpoint}，{p_cnt} 条代理域名 / {w_cnt} 条白名单）")
        } else {
            format!("已启用规则端口 PAC 分流（→ {endpoint}，尚未同步 GFWList，当前仅生效自定义覆写规则）")
        };
        return Ok(apply::ApplyReport {
            ok: true,
            steps: vec![crate::ipc::ApplyStep {
                kind: "proxy".into(),
                applied: true,
                verified: true,
                message: msg.clone(),
            }],
            rolled_back: false,
            recovery_required: false,
            snapshot_id: None,
            message: msg,
            prompted: false,
            txn: Default::default(),
        });
    }

    // `rule_port` 模式：尽力将 Mihomo 切成 rule 模式
    if norm == "rule_port" {
        if let Ok(client) = client_for(&inst) {
            let _ = client.set_mode(ClashMode::Rule);
            if let Ok(mut rt) = state.clash.lock() {
                rt.health.mode = Some("rule".into());
            }
        }
    }

    sync_system_proxy_with_mode(state, Some(&inst.id), true, &norm)
}

pub fn gfwlist_status(state: &AppState) -> Result<gfwlist::GfwListStatusView> {
    let cfg = state.cfg_clone()?.clash.gfwlist;
    let cache = gfwlist::load_cache();
    let (cache_exists, sample_proxy, sample_whitelist) = match cache {
        Some(c) => (
            true,
            c.proxy_domains.into_iter().take(12).collect(),
            c.whitelist_domains.into_iter().take(12).collect(),
        ),
        None => (false, Vec::new(), Vec::new()),
    };
    Ok(gfwlist::GfwListStatusView {
        config: cfg,
        presets: gfwlist::builtin_presets(),
        cache_exists,
        sample_proxy,
        sample_whitelist,
    })
}

pub fn gfwlist_save(state: &AppState, input: GfwListConfig) -> Result<GfwListConfig> {
    state.assert_writable()?;
    let target = if input.target_group.trim().is_empty() {
        "PROXY".to_string()
    } else {
        input.target_group.trim().to_string()
    };
    if target.contains([',', '\n', '\r']) {
        return Err(AppError::coded(E8005).with_detail("策略组名称包含非法字符"));
    }
    let out = state.with_cfg_mut(|c| {
        c.clash.gfwlist.enabled = input.enabled;
        c.clash.gfwlist.url = input.url.trim().to_string();
        c.clash.gfwlist.mirror = input.mirror.trim().to_string();
        c.clash.gfwlist.allow_insecure_http_lan = input.allow_insecure_http_lan;
        c.clash.gfwlist.target_group = target;
        c.clash.gfwlist.inject_to_core = input.inject_to_core;
        Ok(c.clash.gfwlist.clone())
    })?;
    state.save_cfg()?;
    Ok(out)
}

pub fn gfwlist_sync(state: &AppState) -> Result<gfwlist::GfwListSyncReport> {
    let cfg = state.cfg_clone()?;
    let report = gfwlist::sync(&cfg.clash.gfwlist);
    if state.assert_writable().is_ok() {
        let _ = state.with_cfg_mut(|c| {
            c.clash.gfwlist = report.config.clone();
            Ok(())
        });
        let _ = state.save_cfg();
    }
    if report.ok {
        reload_pac_if_running(state, &cfg.clash.overrides);
    }
    Ok(report)
}

pub fn gfwlist_export_yaml(state: &AppState) -> Result<String> {
    let cfg = state.cfg_clone()?.clash.gfwlist;
    let cache = gfwlist::load_cache()
        .ok_or_else(|| AppError::coded(E8006).with_detail("尚未同步 GFWList，请先点击「立即同步」"))?;
    Ok(gfwlist::render_yaml_snippet(&cache, &cfg.target_group))
}

/// 将指定 Clash 实例（如 NAS Mixed Port 或规则端口）一键同步写入本机系统代理
pub fn sync_system_proxy(
    state: &AppState,
    instance_id: Option<&str>,
    enable: bool,
) -> Result<apply::ApplyReport> {
    let inst = resolve_instance(state, instance_id).ok();
    let mode = inst
        .as_ref()
        .map(|i| normalize_routing_mode(&i.routing_mode))
        .unwrap_or_else(|| "mixed".into());
    if enable && mode == "gfwlist_pac" {
        return apply_routing_mode(state, instance_id, "gfwlist_pac");
    }
    sync_system_proxy_with_mode(state, instance_id, enable, &mode)
}

fn sync_system_proxy_with_mode(
    state: &AppState,
    instance_id: Option<&str>,
    enable: bool,
    mode: &str,
) -> Result<apply::ApplyReport> {
    let cleared_sunet_pac = clear_sunet_pac_if_active();
    if !enable {
        let targets = ApplyTargets {
            proxy: Some(ProxyTarget {
                enable: false,
                disable_pac: cleared_sunet_pac,
                ..Default::default()
            }),
            strict_verify: false,
            ..Default::default()
        };
        return apply::apply(state, &targets, "Clash 切换为直连（关闭系统代理）");
    }
    let inst = resolve_instance(state, instance_id)?;
    remember_pre_clash_proxy(state, &inst);
    let use_rule_port = mode == "rule_port" && inst.rule_port > 0;
    let primary_port = if use_rule_port {
        inst.rule_port
    } else if inst.mixed_port > 0 {
        inst.mixed_port
    } else {
        inst.http_port
    };
    let http_port = primary_port;
    let https_port = primary_port;
    let socks_port = if use_rule_port {
        inst.rule_port
    } else if inst.mixed_port > 0 {
        inst.mixed_port
    } else {
        inst.socks_port
    };
    if http_port == 0 && socks_port == 0 {
        return Err(AppError::coded(E8005).with_detail("请先为该实例填写 Mixed 端口、规则端口或 HTTP/SOCKS 端口"));
    }
    let cfg = state.cfg_clone()?;
    let mut bypass = if inst.bypass.trim().is_empty() {
        DEFAULT_BYPASS.to_string()
    } else {
        inst.bypass.clone()
    };
    let extra = overrides::extra_system_bypass_tokens(&cfg.clash.overrides);
    if !extra.is_empty() {
        bypass = crate::os::proxy_addr::ensure_proxy_hosts_bypassed(&bypass, &extra);
    }
    let targets = ApplyTargets {
        proxy: Some(ProxyTarget {
            enable: true,
            host: if http_port > 0 {
                inst.host.clone()
            } else {
                String::new()
            },
            port: http_port,
            https: (https_port > 0).then(|| ProxyEndpoint {
                host: inst.host.clone(),
                port: https_port,
            }),
            socks: (socks_port > 0).then(|| ProxyEndpoint {
                host: inst.host.clone(),
                port: socks_port,
            }),
            bypass,
            probe: cfg.settings.proxy_probe_before_enable,
            disable_pac: cleared_sunet_pac,
        }),
        strict_verify: true,
        ..Default::default()
    };
    let label = if use_rule_port {
        format!("联动 Clash 规则端口「{}」(:{})", inst.name, inst.rule_port)
    } else {
        format!("联动 Clash 实例「{}」", inst.name)
    };
    apply::apply(state, &targets, &label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_clash_owned_proxy_and_formats_pre_clash_label() {
        let inst = ClashInstance {
            id: "local-mihomo".into(),
            name: "内置 Mihomo".into(),
            host: "127.0.0.1".into(),
            mixed_port: 7897,
            rule_port: 7897,
            ..Default::default()
        };
        let mut nas_proxy = crate::os::system_proxy::ProxyState {
            enable: true,
            server: "http=10.0.0.10:20173;https=10.0.0.10:20173".into(),
            http_proxy: Some("10.0.0.10:20173".into()),
            https_proxy: Some("10.0.0.10:20173".into()),
            ..Default::default()
        };
        assert!(!is_clash_owned_proxy(&nas_proxy, &inst));

        let local_proxy = crate::os::system_proxy::ProxyState {
            enable: true,
            server: "127.0.0.1:7897".into(),
            http_proxy: Some("127.0.0.1:7897".into()),
            ..Default::default()
        };
        assert!(is_clash_owned_proxy(&local_proxy, &inst));

        let pac_proxy = crate::os::system_proxy::ProxyState {
            enable: false,
            pac_present: true,
            autoconfig_url: Some("http://127.0.0.1:51788/sunet-gfwlist.pac".into()),
            ..Default::default()
        };
        assert!(is_clash_owned_proxy(&pac_proxy, &inst));

        let mut cfg = crate::config::Config::default();
        cfg.clash.pre_clash_proxy = Some(nas_proxy.clone());
        assert_eq!(pre_clash_proxy_label(&cfg).as_deref(), Some("原代理 10.0.0.10:20173"));

        nas_proxy.enable = false;
        cfg.clash.pre_clash_proxy = None;
        assert_eq!(pre_clash_proxy_label(&cfg), None);
    }

    #[test]
    fn active_clash_proxy_link_identifies_mixed_rule_and_gfwlist_pac() {
        let inst = ClashInstance {
            id: "local-mihomo".into(),
            name: "内置 Mihomo".into(),
            host: "127.0.0.1".into(),
            mixed_port: 7897,
            rule_port: 7898,
            routing_mode: "mixed".into(),
            ..Default::default()
        };
        let mut cfg = crate::config::Config::default();
        cfg.clash.enabled = Some(true);
        cfg.clash.active_instance_id = Some(inst.id.clone());
        cfg.clash.instances.push(inst);

        let mixed = crate::os::system_proxy::ProxyState {
            enable: true,
            server: "127.0.0.1:7897".into(),
            http_proxy: Some("127.0.0.1:7897".into()),
            ..Default::default()
        };
        let link_m = active_clash_proxy_link(&cfg, &mixed).unwrap();
        assert_eq!(link_m.routing_mode, "mixed");
        assert!(!link_m.is_pac);
        assert_eq!(link_m.endpoint, "127.0.0.1:7897");

        let rule = crate::os::system_proxy::ProxyState {
            enable: true,
            server: "127.0.0.1:7898".into(),
            http_proxy: Some("127.0.0.1:7898".into()),
            ..Default::default()
        };
        let link_r = active_clash_proxy_link(&cfg, &rule).unwrap();
        assert_eq!(link_r.routing_mode, "rule_port");
        assert_eq!(link_r.mode_label, "规则端口");

        let pac = crate::os::system_proxy::ProxyState {
            enable: false,
            pac_present: true,
            autoconfig_url: Some("http://127.0.0.1:51788/sunet-gfwlist.pac".into()),
            ..Default::default()
        };
        let link_p = active_clash_proxy_link(&cfg, &pac).unwrap();
        assert_eq!(link_p.routing_mode, "gfwlist_pac");
        assert!(link_p.is_pac);

        // 第三方 PAC 不归属 Clash
        let corp_pac = crate::os::system_proxy::ProxyState {
            enable: false,
            pac_present: true,
            autoconfig_url: Some("https://corp.example.com/proxy.pac".into()),
            ..Default::default()
        };
        assert!(active_clash_proxy_link(&cfg, &corp_pac).is_none());

        // 模块停用时不归属 Clash
        cfg.clash.enabled = Some(false);
        assert!(active_clash_proxy_link(&cfg, &mixed).is_none());
    }
}
