//! 事务式切换引擎（设计方案 §6）—— 本工具的核心
//!
//! 状态机：Idle → Backup → Apply(hosts → proxy → dns) → Verify → Committed
//!                                    任一步失败 ↓
//!                                 Rollback（逆序：dns → proxy → hosts）
//!                                    回滚也失败 ↓
//!                                 Recovery（人工介入，展示差异清单）
//!
//! **逆序还原是必须的**：先恢复解析层（dns/hosts），再恢复传输层（proxy）。
//! 反过来可能出现"hosts 已还原但代理还开着且代理进程已死"的组合。

use crate::backup::{self, Snapshot};
use crate::config::{Config, Profile};
use crate::elevation;
use crate::error::{AppError, Result, E3001, E3002, E4002};
use crate::ipc::ApplyStep;
use crate::os::dns_client::DnsFamilyState;
use crate::os::hosts_file::HostsEntry;
use crate::os::system_proxy::{self, ProxyState};
use crate::os::ManualProxy;
use crate::paths;
use crate::probe;
use crate::state::AppState;
use crate::txn::{TxnOp, TxnOutcome, TxnState, TxnTrace};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::Duration;

const DNS_TASK_TIMEOUT: Duration = Duration::from_secs(60);
/// 批处理（hosts + DNS 合并成一次提权）的超时：两层各自超时之和再留余量
const BATCH_TIMEOUT: Duration = Duration::from_secs(90);

#[derive(Serialize, Clone, Debug)]
pub struct ApplyReport {
    pub ok: bool,
    pub steps: Vec<ApplyStep>,
    pub rolled_back: bool,
    pub recovery_required: bool,
    pub snapshot_id: Option<String>,
    pub message: String,
    /// 这次事务里**弹过系统授权框 / UAC**（用户输了密码）。
    /// 界面据此提示"装一次免密通道（macOS 免密助手 / Windows 静默通道）就不用再输密码"。
    pub prompted: bool,
    /// 统一事务轨迹（阶段 2）：逐对象记录 + 四选一结局。
    /// 默认值保证旧调用点 / 旧前端不受影响。
    #[serde(default)]
    pub txn: TxnTrace,
}

/// 一个代理落点（逐协议代理用）。
///
/// 主落点（HTTP）用的是 [`ProxyTarget::host`] / [`ProxyTarget::port`] 两个平铺字段
/// —— 它们从 0.0.1 就是这个形状，界面、托盘、快捷面板都依赖它；
/// HTTPS / SOCKS 是 0.0.3 加的逐协议落点，`None` = **关闭该协议**（不是"保持不变"）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyEndpoint {
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub port: u16,
}

impl ProxyEndpoint {
    /// 写入载荷里的 `host:port` 形式（IPv6 自动补方括号，见 `os::proxy_addr::format`）
    fn to_server(&self) -> String {
        crate::os::proxy_addr::format(&self.host, self.port)
    }
}

#[derive(Clone, Debug, Default)]
pub struct ProxyTarget {
    pub enable: bool,
    pub host: String,
    pub port: u16,
    pub bypass: String,
    /// 开启前是否做 TCP 连通性自检（§3.4 硬性需求）
    pub probe: bool,
    /// HTTPS 代理落点（`None` = 关闭该协议）。macOS 写到各网络服务的 HTTPS 开关；
    /// Windows 编进 `ProxyServer` 的 `https=` 段
    pub https: Option<ProxyEndpoint>,
    /// SOCKS 代理落点（`None` = 关闭该协议）。macOS 写 `-setsocksfirewallproxy`；
    /// Windows 编进 `ProxyServer` 的 `socks=` 段（系统代理对 SOCKS 的原生写法）
    pub socks: Option<ProxyEndpoint>,
    /// 用户明确确认后停用 PAC/WPAD，避免自动配置继续覆盖手动代理。
    pub disable_pac: bool,
}

/// DNS 目标：None = 该族不改动；Some(空) = 该族还原为自动获取
#[derive(Clone, Debug, Default)]
pub struct DnsTarget {
    pub alias: String,
    pub v4: Option<Vec<String>>,
    pub v6: Option<Vec<String>>,
}

/// Clash 目标（P2：纳入四层原子事务；切换失败时逆序还原模式）
#[derive(Clone, Debug, Default)]
pub struct ClashTarget {
    pub instance_id: Option<String>,
    pub mode: Option<crate::clash::ClashMode>,
}

#[derive(Clone, Debug, Default)]
pub struct ApplyTargets {
    pub hosts: Option<Vec<HostsEntry>>,
    pub proxy: Option<ProxyTarget>,
    pub dns: Option<DnsTarget>,
    pub clash: Option<ClashTarget>,
    /// 校验失败（外网不通）时是否自动回滚：方案切换为 true，手动开关为 false
    pub strict_verify: bool,
}

fn step_ok(kind: &str, msg: impl Into<String>) -> ApplyStep {
    ApplyStep {
        kind: kind.into(),
        applied: true,
        verified: true,
        message: msg.into(),
    }
}

fn step_err(kind: &str, err: &AppError) -> ApplyStep {
    ApplyStep {
        kind: kind.into(),
        applied: false,
        verified: false,
        message: err.to_string(),
    }
}

fn step_soft(kind: &str, msg: impl Into<String>) -> ApplyStep {
    ApplyStep {
        kind: kind.into(),
        applied: true,
        verified: false,
        message: msg.into(),
    }
}

/// 由方案展开成写入目标
pub fn build_targets(cfg: &Config, p: &Profile) -> ApplyTargets {
    let hosts = if p.hosts.enabled {
        Some(cfg.resolve_hosts_entries(p))
    } else {
        None
    };
    let proxy = Some(ProxyTarget {
        enable: p.proxy.enabled,
        host: p.proxy.host.clone(),
        port: p.proxy.port,
        bypass: if p.proxy.bypass.trim().is_empty() {
            crate::config::DEFAULT_BYPASS.to_string()
        } else {
            p.proxy.bypass.clone()
        },
        probe: cfg.settings.proxy_probe_before_enable,
        // 方案里的逐协议落点：没填 = 关闭该协议（界面上的留空就是这个意思）
        https: p.proxy.https_endpoint(),
        socks: p.proxy.socks_endpoint(),
        disable_pac: false,
    });
    let dns = if p.dns.enabled {
        // 取消勾选 = 该族还原为自动获取（§4.3 规则 2：不留隐性残留）
        let v4 = if p.dns.enable_v4 {
            p.dns.v4.clone()
        } else {
            Vec::new()
        };
        let v6 = if p.dns.enable_v6 {
            p.dns.v6.clone()
        } else {
            Vec::new()
        };
        let mut alias = p.dns.interface_alias.clone();
        // 切换方案时，若保存的网卡已断开（如旧「以太网」已拔线）或误绑定到虚拟 TUN 网卡（如「Meta」），
        // 自动落点到当前在用物理网卡，防止静默把 DNS 写进离线/虚拟网卡导致目标 DNS 没生效。
        if !alias.trim().is_empty() {
            if let Ok(list) = crate::os::dns_client::list_interfaces() {
                let bound_bad = list
                    .iter()
                    .find(|i| i.alias == alias)
                    .is_some_and(|i| !i.status.eq_ignore_ascii_case("Up") || !i.is_physical);
                if bound_bad {
                    if let Some(live) = crate::os::dns_client::pick_in_use(&list) {
                        if live.is_physical && live.status.eq_ignore_ascii_case("Up") && live.alias != alias {
                            log::info!(
                                target: "apply",
                                "方案「{}」原绑定网卡「{}」未连接或为虚拟网卡，已自动改用当前在用网卡「{}」",
                                p.name,
                                alias,
                                live.alias
                            );
                            alias = live.alias;
                        }
                    }
                }
            }
        }
        Some(DnsTarget {
            alias,
            v4: Some(v4),
            v6: Some(v6),
        })
    } else {
        None
    };
    ApplyTargets {
        hosts,
        proxy,
        dns,
        clash: None,
        strict_verify: true,
    }
}

// ---------------------------------------------------------------------------
// no-op 剪枝
// ---------------------------------------------------------------------------

/// 剪掉「当前已经是目标状态」的层。
///
/// 这些层写下去也只能是 no-op，却要为它提权一次 —— Windows 上就是白弹一个 UAC。
/// 读当前状态不需要权限（FFI 枚举 + 读注册表/配置文件），所以这一步很便宜。
fn prune_satisfied(targets: &ApplyTargets) -> ApplyTargets {
    let mut out = targets.clone();

    // hosts：目标是「清空托管区块」且当前本来就没有区块 → 无事可做
    if out.hosts.as_ref().is_some_and(|e| e.is_empty()) {
        if let Ok(st) = crate::os::hosts_file::stats() {
            if !st.block_present && st.enabled_entries == 0 {
                out.hosts = None;
            }
        }
    }

    // proxy：目标是「关闭」且当前本来就关着、也没有待还原的接管前快照 → 无事可做。
    // 有快照时**不能剪**：关代理的语义是「按接管前的快照还原」，那一步可能反而是打开。
    if let Some(p) = out.proxy.as_ref() {
        if !p.enable && !crate::paths::proxy_snapshot_path().exists() {
            if let Ok(cur) = system_proxy::read() {
                if !cur.enable && !cur.pac_present {
                    out.proxy = None;
                }
            }
        }
    }

    // dns：逐族与当前状态比对，已一致的族不再下发
    if let Some(dns) = out.dns.as_ref() {
        let mut d = dns.clone();
        if let Some((cur4, cur6)) = current_dns_state(&d.alias) {
            d.v4 = prune_family(d.v4, &cur4);
            d.v6 = prune_family(d.v6, &cur6);
        }
        out.dns = if d.v4.is_none() && d.v6.is_none() {
            None
        } else {
            Some(d)
        };
    }
    out
}

/// 目标族与当前族一致 → 不需要写（None）；否则原样保留
fn prune_family(desired: Option<Vec<String>>, cur: &DnsFamilyState) -> Option<Vec<String>> {
    let want = desired?;
    if want.is_empty() {
        // 目标 = 还原为自动获取；当前已经是 DHCP → no-op
        return if cur.is_dhcp { None } else { Some(want) };
    }
    if !cur.is_dhcp && cur.servers == want {
        return None;
    }
    Some(want)
}

/// 当前 DNS 状态（v4, v6）。alias 为空时按「当前在用网卡」取，与 step_dns 的落点保持一致。
fn current_dns_state(alias: &str) -> Option<(DnsFamilyState, DnsFamilyState)> {
    let target = if alias.trim().is_empty() {
        let list = crate::os::dns_client::list_interfaces().ok()?;
        crate::os::dns_client::pick_in_use(&list)?.alias
    } else {
        alias.to_string()
    };
    let st = crate::os::dns_client::get(&target).ok()?;
    Some((st.v4, st.v6))
}

// ---------------------------------------------------------------------------
// 主流程
// ---------------------------------------------------------------------------

pub fn apply_profile(state: &AppState, profile_id: &str) -> Result<ApplyReport> {
    let cfg = state.cfg_clone()?;
    let profile = cfg
        .profile(profile_id)
        .ok_or_else(|| AppError::internal(format!("方案不存在：{profile_id}")))?
        .clone();
    let targets = build_targets(&cfg, &profile);
    let reason = format!("切换到方案「{}」", profile.name);
    let report = apply(state, &targets, &reason)?;

    if report.ok && !report.rolled_back && !report.recovery_required {
        state.with_cfg_mut(|c| {
            // 换到不同方案时记下被换掉的活动方案：热键「直连 ↔ 上一模式」靠它切回
            if c.active_profile_id.is_some() && c.active_profile_id != Some(profile.id.clone()) {
                c.previous_profile_id = c.active_profile_id.clone();
            }
            c.active_profile_id = Some(profile.id.clone());
            Ok(())
        })?;
        state.save_cfg()?;
        state.set_dirty(true);
    }
    Ok(report)
}

/// 事务式应用：快照 → 逐层执行并回读校验 → 失败逆序回滚
pub fn apply(state: &AppState, targets: &ApplyTargets, reason: &str) -> Result<ApplyReport> {
    // 进程内锁：锁包住整个事务，避免两个 apply 互相踩踏
    let _guard = state.lock_apply()?;

    // 先清掉别处（刷 DNS 缓存、安装免密助手…）留下的提权标记，只统计本次事务自己弹的框
    let _ = elevation::take_prompted();

    let cfg = state.cfg_clone()?;
    let keep = cfg.settings.hosts_backup_keep.max(3) as usize;
    let active_id = cfg.active_profile_id.clone();

    // 先解析 DNS 的实际网卡，再裁剪与快照；空 alias 的自动还原也必须快照同一个网卡。
    let targets = resolve_targets(targets)?;

    // 先剪掉「已经是目标状态」的层：避免为一次 no-op 白弹提权框、白起一个提权子进程
    let targets = &prune_satisfied(&targets);

    if targets.hosts.is_none()
        && targets.proxy.is_none()
        && targets.dns.is_none()
        && targets.clash.is_none()
    {
        return Ok(ApplyReport {
            ok: true,
            steps: vec![],
            rolled_back: false,
            recovery_required: false,
            snapshot_id: None,
            message: "没有需要变更的项目".into(),
            prompted: false,
            txn: TxnTrace {
                state: TxnState::Committed,
                outcome: TxnOutcome::Success,
                ops: Vec::new(),
            },
        });
    }

    // ── Backup ──
    let aliases: Vec<String> = targets.dns.iter().map(|d| d.alias.clone()).collect();
    let snap = backup::take(
        reason,
        active_id.as_deref(),
        keep,
        targets.hosts.is_some(),
        targets.proxy.is_some(),
        &aliases,
    )?;
    if let Some(target) = targets.dns.as_ref() {
        let captured = snap
            .dns
            .iter()
            .any(|d| d.interface_alias == target.alias || d.interface_guid == target.alias);
        if !captured {
            return Err(AppError::coded(crate::error::E4003).with_detail(format!(
                "无法采集 DNS 网卡「{}」的原始状态，已中止写入以便安全回滚",
                target.alias
            )));
        }
    }

    let mut steps: Vec<ApplyStep> = Vec::new();
    let mut applied: Vec<&'static str> = Vec::new();
    let mut failure: Option<AppError> = None;

    // ── Apply ⓪ clash：先记录原模式，再切换目标模式（回滚逆序时最后还原 Clash）──
    let mut prev_clash_state: Option<(Option<String>, crate::clash::ClashMode)> = None;
    if let Some(ct) = targets.clash.as_ref() {
        if let Some(want_mode) = ct.mode {
            if let Ok(inst) = crate::clash::manager::resolve_instance(state, ct.instance_id.as_deref()) {
                let prev_mode = crate::clash::manager::client_for(&inst)
                    .ok()
                    .and_then(|c| c.get_mode().ok());
                match crate::clash::manager::set_mode(state, Some(&inst.id), want_mode) {
                    Ok(()) => {
                        if let Some(pm) = prev_mode {
                            prev_clash_state = Some((Some(inst.id.clone()), pm));
                        }
                        steps.push(step_ok(
                            "clash",
                            format!("已切换 Clash 模式：{} → {}", inst.name, want_mode.as_str()),
                        ));
                        applied.push("clash");
                    }
                    Err(e) => {
                        steps.push(step_err("clash", &e));
                        failure = Some(e);
                    }
                }
            }
        }
    }

    // ── Apply ① proxy：父进程侧准备（校验 / 前置探测 / 快照）──
    //
    // 顺序说明（2026-10-08 调整）：代理改到 hosts / DNS 之前。
    //   · 代理的失败模式最多 —— 前置连通性自检（§3.4）本身就可能直接失败。先做它，
    //     "代理不通"时一个提权层都不用写，也就没有东西需要回滚；
    //   · 回滚是 apply 的逆序，于是变成 hosts → DNS → proxy，正好是设计方案要的
    //     "先恢复解析层（dns/hosts），再恢复传输层（proxy）"；
    //   · 旧顺序（hosts → proxy → dns）的逆序是 dns → proxy → hosts，与文档口径相悖。
    let mut proxy_plan: Option<ProxyPlan> = None;
    if failure.is_none() {
        if let Some(t) = targets.proxy.as_ref() {
            match prepare_proxy(t) {
                Ok(p) => proxy_plan = Some(p),
                Err(e) => {
                    steps.push(step_err("proxy", &e));
                    failure = Some(e);
                }
            }
        }
    }

    // 代理写入落在哪里：macOS 需要 root → 并入下面的提权批处理（一次切换只弹一次授权框）；
    // Windows 不需要 → 本进程直接写，行为与从前完全一致（不弹 UAC）。
    let proxy_needs_root = proxy_plan.as_ref().is_some_and(|p| p.write.needs_root());
    // 是否真的向系统发起了代理写入（失败回滚据此决定要不要把代理层也还原一遍）
    let mut proxy_write_attempted = false;
    if failure.is_none() && !proxy_needs_root {
        if let Some(p) = proxy_plan.as_ref() {
            proxy_write_attempted = true;
            match p.write.write_here() {
                Ok(notified) => {
                    let s = proxy_step(p, notified);
                    steps.push(s.clone());
                    applied.push("proxy");
                    if !s.verified {
                        // 关闭 / 还原也要校验：PAC 残留或回读失败不能报成功，
                        // 更不能提交后丢弃接管前快照。
                        failure =
                            Some(AppError::coded(E3002).with_detail(format!(
                                "代理写入后校验失败，已自动回滚：{}",
                                s.message
                            )));
                    }
                }
                Err(e) => {
                    steps.push(step_err("proxy", &e));
                    failure = Some(e);
                }
            }
        }
    }
    let batch_proxy: Option<&ProxyPlan> = match proxy_plan.as_ref() {
        Some(p) if proxy_needs_root && failure.is_none() => Some(p),
        _ => None,
    };

    // ── Apply ②③ hosts + DNS（macOS 上连 ① 代理一起）：打包成一次提权 ──
    //
    // 这些层都必须提权，原先各起一个提权进程（Windows = 连着两次 UAC，macOS 上含
    // hosts / DNS 的方案 = 连着两个授权框），现在合并成一次。
    // 客户端顺序、失败即停、逐层回滚的语义都不变：子进程把已完成的步骤如实上报。
    if failure.is_none()
        && (batch_proxy.is_some() || targets.hosts.is_some() || targets.dns.is_some())
    {
        match step_privileged_layers(targets, batch_proxy) {
            Ok(mut o) => {
                // 代理那一步的收尾只能由父进程做：子进程只知道"写成功了"，回读要读系统当前状态。
                // 子进程只写、不发变更通知（通知历来是调用方的事），这里补上，
                // 与 proxy_ops::write_manual 的语义对齐（macOS 上本就是个 no-op）。
                if let Some(p) = batch_proxy {
                    proxy_write_attempted = true;
                    if let Some(i) = o.steps.iter().position(|s| s.applied && s.kind == "proxy") {
                        let notified = system_proxy::notify_changed();
                        let step = proxy_step(p, notified);
                        if !step.verified && o.failure.is_none() {
                            o.failure = Some(AppError::coded(E3002).with_detail(format!(
                                "代理写入后校验失败，已自动回滚：{}",
                                step.message
                            )));
                        }
                        o.steps[i] = step;
                    }
                }
                steps.extend(o.steps);
                applied.extend(o.applied);
                if o.failure.is_some() {
                    failure = o.failure;
                }
            }
            Err(e) => {
                // 基础设施失败（启动 / 超时 / 取消）：一步都没执行，按第一个目标层报错
                let kind = if batch_proxy.is_some() {
                    "proxy"
                } else if targets.hosts.is_some() {
                    "hosts"
                } else {
                    "dns"
                };
                steps.push(step_err(kind, &e));
                failure = Some(e);
            }
        }
    }

    // ── Verify：代理配置回读 + 协议级复检 ──
    if failure.is_none() && targets.strict_verify {
        if let Some(p) = proxy_plan.as_ref() {
            let enabled_manual = matches!(&p.write, ProxyWrite::Manual(m) if m.enable);
            if enabled_manual {
                let readback_ok = steps
                    .iter()
                    .rev()
                    .find(|s| s.kind == "proxy")
                    .is_some_and(|s| s.verified);
                let result = if !readback_ok {
                    Err(AppError::coded(E3002).with_detail("代理写入后回读不一致，已自动回滚"))
                } else if p.pre_probed() {
                    // 前置探测刚刚已经通过了相同的直连协议握手，回读也已确认系统配置一致，
                    // 不再重复发一轮外部请求，避免每次开启代理耗时翻倍。
                    Ok(())
                } else {
                    verify_manual_proxy_protocols(&p.write)
                };
                if let Err(e) = result {
                    steps.push(step_soft(
                        "verify",
                        format!("[{E3002}] {}", e.detail.as_deref().unwrap_or(&e.message)),
                    ));
                    failure = Some(e);
                } else {
                    steps.push(step_ok(
                        "verify",
                        if p.pre_probed() {
                            "代理回读与前置协议探测均已通过"
                        } else {
                            "代理协议复检通过"
                        },
                    ));
                }
            }
        }
    }

    // ── Rollback（逆序：dns → proxy → hosts）──
    let mut rolled_back = false;
    let mut recovery_required = false;
    if failure.is_some() {
        // 代理"写了一半"也要回滚：写入本身可能已经部分改动系统（Windows 写注册表
        // 三个值、macOS 遍历网络服务），此时 `applied` 里还没有 "proxy"
        // （只有成功返回才 push），不回滚就等于把半套代理留在系统里。
        // 回滚按快照还原，对"已写一半"和"写完才失败"都成立；多一次无害还原，
        // 好过留下一个用户看不见的半开状态。
        let mut layers = applied.clone();
        if proxy_plan.is_some() && !layers.contains(&"proxy") && proxy_write_attempted {
            layers.insert(0, "proxy");
        }
        let (rollback_steps, recovery) = rollback_layers(&snap, &layers);
        steps.extend(rollback_steps);
        // 逆序回滚的最后一步：还原 Clash 运行模式
        if let Some((inst_id, prev_mode)) = prev_clash_state.take() {
            match crate::clash::manager::set_mode(state, inst_id.as_deref(), prev_mode) {
                Ok(()) => steps.push(step_ok(
                    "rollback",
                    format!("已回滚 Clash 模式为 {}", prev_mode.as_str()),
                )),
                Err(e) => {
                    steps.push(step_soft(
                        "rollback",
                        format!("回滚 Clash 模式失败：{e}"),
                    ));
                    recovery_required = true;
                }
            }
        }
        rolled_back = true;
        recovery_required = recovery_required || recovery;
        if !recovery {
            let _ = backup::mark_restored(&snap.id);
        }
        log::warn!(
            target: "apply",
            "事务失败并已回滚：原因={}，回滚层={:?}，恢复需人工介入={}",
            failure.as_ref().map(|e| e.to_string()).unwrap_or_default(),
            layers,
            recovery_required
        );
    }

    // 代理还原点的生命周期：只有**提交成功**时才推进 / 丢弃。
    // 失败并已回滚时保持原样 —— 系统已经回到"接管前"，文件也应当还是那份"接管前"的。
    if failure.is_none() {
        finish_proxy_takeover(proxy_plan.as_ref().map(|p| &p.write));
    } else if rolled_back && !recovery_required {
        // 回滚把系统还原了：我们不再持有接管，上次写入的记录随之失效
        drop_last_applied();
    }

    // 脏标记：已应用且成功 → dirty；已回滚干净 → 不脏
    if failure.is_none() && !applied.is_empty() {
        state.set_dirty(true);
    } else if rolled_back && !recovery_required {
        state.set_dirty(false);
    }

    let ok = failure.is_none();
    let message = match (&failure, recovery_required) {
        (Some(e), true) => format!("{e}；且回滚未完全成功，需人工介入"),
        (Some(e), false) => format!("{e}；已回滚到操作前状态"),
        (None, _) => "切换完成".to_string(),
    };

    let txn = {
        let outcome = TxnOutcome::derive(ok, rolled_back, recovery_required);
        let state = if ok {
            TxnState::Committed
        } else if rolled_back && !recovery_required {
            TxnState::RolledBack
        } else if rolled_back && recovery_required {
            TxnState::RollbackFailed
        } else {
            TxnState::Prepared
        };
        TxnTrace {
            state,
            outcome,
            ops: build_txn_ops(targets, &snap, &steps),
        }
    };

    Ok(ApplyReport {
        ok,
        steps,
        rolled_back,
        recovery_required,
        snapshot_id: Some(snap.id),
        message,
        prompted: elevation::take_prompted(),
        txn,
    })
}

// ---------------------------------------------------------------------------
// 单层执行
// ---------------------------------------------------------------------------

fn proxy_snapshot_file() -> std::path::PathBuf {
    paths::proxy_snapshot_path()
}

/// 首次启用代理前，把"接管前"的完整状态落盘（§3.3：快照文件是崩溃恢复的依据）
///
/// **陈旧还原点的判定**（2026-10-21）：文件存在 ≠ 它还是"接管前"的状态。用户可能
/// 在我们已经交出控制权之后自己改过系统代理（退出应用、换用公司 VPN、手动关掉），
/// 这时旧文件里记的是更早的配置；下一次「关闭代理」按它还原，等于把用户后来
/// 的设置整体抹掉（HANDOFF §6.5 实测记录里"陈旧还原点会胜出"就是这个）。
///
/// 判据是**当前状态是否仍等于我们上次写下去的状态**（`proxy_last_applied.json`）：
///   · 相等 → 接管仍在生效，旧还原点就是接管前的原样，保留；
///   · 不等 → 中间有人改过系统代理，旧还原点已过期，用当前状态重写一份；
///   · 没有记录（从旧版本升级上来）→ 沿用既有还原点，并把当前状态记成"已写入"，
///     从此开始精确判定 —— 升级当口不能猜，猜错就是把用户配置抹掉。
fn ensure_proxy_snapshot(before: &ProxyState) -> Result<()> {
    let path = proxy_snapshot_file();
    if path.exists() {
        match read_last_applied() {
            Some(applied) if same_proxy_state(&applied, before) => return Ok(()),
            Some(_) => log::info!(
                target: "proxy",
                "代理还原点已过期（当前状态与上次写入不一致），按当前状态重写"
            ),
            None => {
                log::info!(
                    target: "proxy",
                    "没有上次写入的记录（旧版本升级），沿用既有还原点并开始记录"
                );
                write_last_applied(before)?;
                return Ok(());
            }
        }
    }
    let text = serde_json::to_string_pretty(before)?;
    std::fs::write(&path, text.as_bytes())?;
    Ok(())
}

/// 两个状态是否"实际等效"（总开关 / 逐协议落点 / PAC）。
///
/// 实现放在 `os::proxy_snapshot::same_state`：macOS 平台层判它**自己**那份逐服务
/// 还原点是否过期时用的是同一条规则（root helper 的 HOME 与用户不同，读不到这里的
/// `proxy_last_applied.json`，但"算不算被改过"的口径必须一致）。
fn same_proxy_state(a: &ProxyState, b: &ProxyState) -> bool {
    crate::os::proxy_snapshot::same_state(a, b)
}

/// 我们上次**成功写下去**的代理状态（判还原点是否过期用）
fn last_applied_file() -> std::path::PathBuf {
    paths::appdata_dir().join("proxy_last_applied.json")
}

fn read_last_applied() -> Option<ProxyState> {
    let text = std::fs::read_to_string(last_applied_file()).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_last_applied(st: &ProxyState) -> Result<()> {
    let text = serde_json::to_string_pretty(st)?;
    if let Some(dir) = last_applied_file().parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(last_applied_file(), text.as_bytes())?;
    Ok(())
}

fn drop_last_applied() {
    let _ = std::fs::remove_file(last_applied_file());
}

/// 读出还原点。**不在读的时候删**：写入失败时还要靠它把系统还原回去
/// （从前这里 `remove_file` 在读之前执行，于是"写一半失败"之后回滚拿不到
/// 接管前状态，只能走 hard_clear —— 用户原来的代理配置就此丢失）。
/// 删除时机见 [`finish_proxy_takeover`]：只有真正提交、或明确不再需要时才清掉。
fn read_proxy_snapshot_file() -> Option<ProxyState> {
    let path = proxy_snapshot_file();
    let text = std::fs::read_to_string(&path).ok()?;
    serde_json::from_str(&text).ok()
}

/// 这份还原点现在还成立吗（只有成立时才允许"关闭代理"按它还原）。
///
/// `ensure_proxy_snapshot` 在**开启**侧会重写过期还原点，但"关闭"路径用的是
/// 上一次运行留下的文件：应用退出、崩溃，或用户在外面改过系统代理之后，
/// 文件里的"接管前状态"已经与用户现在的配置无关。按它还原 = 把用户后来做的
/// 设置整体抹掉（HANDOFF §6.5 实测：把原本开着的公司代理整个关掉）。
///
/// 判据与开启侧一致 —— 当前系统代理是否仍等于我们上次写下去的那份
/// （`proxy_last_applied.json`）。没有记录（旧版本升级）时**放行**：
/// 升级当口无法判定，退回旧行为，至少不会因为引入新机制而丢掉已有的还原能力。
fn snapshot_still_ours() -> bool {
    let applied = read_last_applied();
    match system_proxy::read() {
        Ok(now) => {
            let ok = snapshot_usable(applied.as_ref(), &now);
            if !ok {
                log::warn!(
                    target: "proxy",
                    "代理还原点已过期（系统代理与上次写入不一致，可能被其他工具或用户改过），忽略它"
                );
            }
            ok
        }
        Err(e) => {
            // 读不出当前状态就无法证伪，保守放行（还原本身也是"恢复到接管前"）
            log::warn!(target: "proxy", "读取系统代理状态失败，无法校验还原点时效：{e}");
            true
        }
    }
}

/// 判定本身（纯函数，便于单测）：没有"上次写入"记录时放行 —— 旧版本升级当口
/// 无从判断，退回旧行为；有记录时要求当前系统代理与之等效。
fn snapshot_usable(applied: Option<&ProxyState>, now: &ProxyState) -> bool {
    match applied {
        None => true,
        Some(a) => same_proxy_state(a, now),
    }
}

/// 丢弃不再成立的还原点（连同"上次写入"记录）
fn discard_stale_snapshot() {
    let _ = std::fs::remove_file(proxy_snapshot_file());
    drop_last_applied();
}

/// 事务提交后的还原点生命周期（只在代理层成功落地后调用）。
///
///   · 开启成功 → 记下"我们写下去的是什么"（下次据此判断还原点是否过期）
///   · 关闭 / 按快照还原成功 → 接管结束，还原点与记录一起丢弃
fn finish_proxy_takeover(write: Option<&ProxyWrite>) {
    match write {
        Some(ProxyWrite::Manual(p)) if p.enable => {
            if let Ok(st) = system_proxy::read() {
                if let Err(e) = write_last_applied(&st) {
                    log::warn!(target: "proxy", "记录已写入的代理状态失败（不影响本次切换）：{e}");
                }
            }
        }
        Some(_) => {
            // 关闭代理 / 按快照还原：无论哪条路径，接管都已结束
            let _ = std::fs::remove_file(proxy_snapshot_file());
            drop_last_applied();
        }
        None => {}
    }
}

fn valid_proxy_host(host: &str) -> bool {
    // 与探测侧、两平台回读解析共用同一份形状规则（含 IPv6）
    crate::os::proxy_addr::host_ok(host)
}

// ---------------------------------------------------------------------------
// 代理层：准备 → 写入 → 收尾
// ---------------------------------------------------------------------------
//
// 拆成三段，是为了让「写入落在哪里」由平台决定：
//   · Windows 写 HKCU，普通权限即可 → 本进程直接写（与从前一致，不弹 UAC）；
//   · macOS 的 networksetup 必须 root → 写入并入 hosts / DNS 的**同一个提权批处理**。
// 从前 macOS 上代理独占一次提权，于是含 hosts / DNS 的方案一次切换要弹两次系统授权框
// （hosts + DNS 早已合并成一次，代理这一路当时没跟上）。合并后只弹一次，而且校验 /
// 前置探测 / 快照都留在父进程 —— 失败时连授权框都不用弹。

/// 代理写入内容（父进程侧已完成校验、前置探测与快照落盘）
enum ProxyWrite {
    /// 写入手动代理（逐协议；`enable=false` 即关闭全部协议）
    Manual(ManualProxy),
    /// 按接管前的快照原样还原（含 PAC）
    Restore(ProxyState),
}

/// 代理层收尾（回读校验 + 报告文案）需要的语义信息
enum ProxyReport {
    Enabled {
        host: String,
        port: u16,
        bypass: String,
        /// 开启前是否做了 TCP 连通性自检（§3.4）
        probe: bool,
        /// 主落点所属协议（`None` = HTTP，文案保持历史口径）。
        /// HTTP 留空时主落点可能是 HTTPS / SOCKS —— 那时必须报出协议名，否则
        /// 「已启用系统代理 ***:7891」会让人以为 HTTP 在生效
        label: Option<&'static str>,
        /// 其它一起打开的协议（已转成 "HTTPS ***:7891" 这样的展示文案；空串 = 没有别的）
        extra_protocols: String,
    },
    /// 没有快照可还原：直接关掉手动开关
    Disabled { pac_present: bool },
    /// 已按快照还原
    Restored { enable: bool, pac_present: bool },
}

struct ProxyPlan {
    write: ProxyWrite,
    report: ProxyReport,
}

impl ProxyPlan {
    /// 前置协议级探测是否已经通过（开启代理时 `probe=true` 会先执行并失败即中止）
    fn pre_probed(&self) -> bool {
        matches!(self.report, ProxyReport::Enabled { probe: true, .. })
    }
}

impl ProxyWrite {
    /// macOS 的 networksetup 要 root；Windows 写 HKCU 不需要（见 `os::system_proxy`）
    fn needs_root(&self) -> bool {
        system_proxy::proxy_write_needs_root()
    }

    /// 在本进程直接写（Windows，或进程本身已是管理员 / root）。
    ///
    /// 仍然走 `proxy_ops` 这个「系统代理写操作的唯一出口」，返回的是
    /// 「系统配置变更通知是否成功」（E3004 降级用）。
    fn write_here(&self) -> Result<bool> {
        match self {
            ProxyWrite::Manual(p) => crate::proxy_ops::write_manual(p),
            ProxyWrite::Restore(state) => crate::proxy_ops::restore(state),
        }
    }

    /// 回读校验（逐协议：写下去的每个协议都要对得上，没写的协议必须是关的）
    fn verify(&self) -> Result<bool> {
        match self {
            ProxyWrite::Manual(p) => system_proxy::verify_manual(p),
            // 还原的期望就是快照里那个总开关（逐协议的部分由还原点逐服务回填，
            // 这里只能看主服务的总开关 —— 与 `verify` 的固有粒度一致）
            ProxyWrite::Restore(state) => system_proxy::verify(state.enable),
        }
    }

    /// 提权批处理里的子任务载荷（任务名必须落在 `task_runner` 的白名单里）
    fn op(&self) -> serde_json::Value {
        match self {
            // 载荷形状就是 ManualProxy 的序列化结果（enable / server / https / socks / bypass）：
            // `server` 是 HTTP 落点的历史键名，必须保持 —— 常驻 helper 可能是旧版本
            ProxyWrite::Manual(p) => json!({
                "task": crate::proxy_ops::TASK_WRITE,
                "data": p,
            }),
            ProxyWrite::Restore(state) => json!({
                "task": crate::proxy_ops::TASK_RESTORE,
                "data": { "state": state },
            }),
        }
    }
}

/// 逐协议落点归一化：三个协议**都是可选的**，留空 = 关闭该协议。
///
/// · 地址与端口都没填 → `None`（这个协议不参与这次写入，会被显式关掉）
/// · 只填一半 → 报错（"这个协议到底开不开"必须只有一个答案）
fn resolve_endpoint(label: Option<&str>, host: &str, port: u16) -> Result<Option<ProxyEndpoint>> {
    let host = host.trim();
    if host.is_empty() && port == 0 {
        return Ok(None);
    }
    if host.is_empty() || port == 0 {
        let what = match label {
            Some(l) => format!("{l} 代理"),
            None => "代理".to_string(),
        };
        return Err(AppError::coded(E4002).with_detail(format!(
            "{what}的地址与端口要成对填写（整套留空表示关闭该协议）"
        )));
    }
    Ok(Some(ProxyEndpoint {
        host: host.to_string(),
        port,
    }))
}

/// 代理落点校验：地址 / 端口不合法要在**探测和写入之前**就报错。
/// （"没填"已经在 [`resolve_endpoint`] 里分流掉了，这里只管"填了但是错的"）
fn validate_endpoint(label: Option<&str>, e: &ProxyEndpoint) -> Result<()> {
    let host = e.host.trim();
    let what = match label {
        Some(l) => format!("{l} 代理"),
        None => "代理".to_string(),
    };
    if e.port == 0 || host.is_empty() {
        return Err(AppError::coded(E4002).with_detail(format!("{what}地址与端口不完整")));
    }
    if !valid_proxy_host(host) {
        return Err(AppError::coded(E4002).with_detail(format!("{what}地址非法：{host}")));
    }
    Ok(())
}

fn protocol_for_label(label: Option<&str>) -> probe::ProxyProtocol {
    match label {
        Some("HTTPS") => probe::ProxyProtocol::Https,
        Some("SOCKS") => probe::ProxyProtocol::Socks,
        _ => probe::ProxyProtocol::Http,
    }
}

/// 逐协议并发探测（按主机去重 DNS 解析，局域网 / NAS 地址自动放宽超时），
/// 失败时按 HTTP → HTTPS → SOCKS 的顺序报**第一个**失败的协议。
fn probe_endpoints(endpoints: &[(Option<&'static str>, ProxyEndpoint)]) -> Result<()> {
    let items: Vec<(probe::ProxyProtocol, &str, u16, Duration)> = endpoints
        .iter()
        .map(|(label, e)| {
            let host = e.host.trim();
            (
                protocol_for_label(*label),
                host,
                e.port,
                probe::probe_timeout_for_host(host),
            )
        })
        .collect();
    let outcomes = probe::probe_endpoints_detailed(&items);
    for ((label, e), outcome) in endpoints.iter().zip(outcomes.into_iter()) {
        if outcome.ok {
            continue;
        }
        let protocol = protocol_for_label(*label);
        let what = match label {
            Some(l) => format!("（{l} 代理）"),
            None => String::new(),
        };
        let detail = if outcome.tcp_connected {
            format!(
                "端口 {}:{} 可达，但 {} 协议握手或上游响应失败/超时{what}。请检查代理协议类型、是否需要鉴权，或代理端（如 NAS）的外网连通性。",
                e.host.trim(),
                e.port,
                protocol.label()
            )
        } else {
            format!(
                "无法通过 {} 协议连接到 {}:{}{what}，开启后使用该协议的应用可能无法联网。请先启动代理软件，或检查地址和端口。",
                protocol.label(),
                e.host.trim(),
                e.port
            )
        };
        return Err(AppError::coded(E3001).with_detail(detail));
    }
    Ok(())
}

/// 写入后的协议级复检：直接外网探测不能证明系统代理可用，必须实际走
/// HTTP 请求 / CONNECT / SOCKS5 握手。任一协议失败都让事务进入既有逆序回滚。
fn verify_manual_proxy_protocols(write: &ProxyWrite) -> Result<()> {
    let ProxyWrite::Manual(p) = write else {
        return Ok(());
    };
    if !p.enable {
        return Ok(());
    }
    let mut endpoints = Vec::new();
    for (protocol, value) in [
        (probe::ProxyProtocol::Http, Some(p.http.as_str())),
        (probe::ProxyProtocol::Https, p.https.as_deref()),
        (probe::ProxyProtocol::Socks, p.socks.as_deref()),
    ] {
        let Some(value) = value.filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        let Some((host, port)) = crate::os::proxy_addr::parse(value) else {
            return Err(AppError::coded(E3002)
                .with_detail(format!("{} 代理地址无法解析，已回滚", protocol.label())));
        };
        endpoints.push((protocol, host, port));
    }
    let owned: Vec<(probe::ProxyProtocol, String, u16)> = endpoints;
    let items: Vec<(probe::ProxyProtocol, &str, u16, Duration)> = owned
        .iter()
        .map(|(protocol, host, port)| {
            (
                *protocol,
                host.as_str(),
                *port,
                probe::probe_timeout_for_host(host).max(Duration::from_millis(1000)),
            )
        })
        .collect();
    // 写入刚生效的瞬间，系统网络栈 / 代理进程可能有短暂抖动：单次探测失败就
    // 整单回滚过于敏感。这里做 3 轮、轮间 300ms 的重试，并复用同一主机的 DNS 解析；
    // 局域网 / NAS 地址按自适应超时（2500ms）放宽，避免公网出口慢误判回滚。
    let mut last_failed: Option<usize> = None;
    for round in 0..3 {
        if round > 0 {
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        let results = probe::probe_endpoints_detailed(&items);
        match results.iter().position(|o| !o.ok) {
            None => return Ok(()),
            Some(index) => last_failed = Some(index),
        }
    }
    if let Some(index) = last_failed {
        let (protocol, ref host, port) = owned[index];
        return Err(AppError::coded(E3002).with_detail(format!(
            "{} 代理 {}:{} 写入后协议复检失败，已自动回滚",
            protocol.label(),
            host,
            port
        )));
    }
    Ok(())
}

/// 代理层的父进程侧准备：校验 → 前置连通性自检 → 接管前快照。
///
/// 这一步**不碰系统代理配置**（写的部分见 [`ProxyWrite`]），所以授权框要等到
/// 确定真要写的时候才弹。
fn prepare_proxy(t: &ProxyTarget) -> Result<ProxyPlan> {
    if t.enable {
        // 逐协议落点：**三个协议都是可选的**（留空 = 关闭该协议），但至少要填一个。
        // 两平台语义一致：macOS 写到各网络服务的三个独立开关；Windows 编进
        // `ProxyServer` 的分段语法（`http=…;https=…;socks=…`）。
        let http = resolve_endpoint(None, &t.host, t.port)?;
        let pick = |label: &'static str, ep: Option<&ProxyEndpoint>| match ep {
            Some(e) => resolve_endpoint(Some(label), &e.host, e.port),
            None => Ok(None),
        };
        let https = pick("HTTPS", t.https.as_ref())?;
        let socks = pick("SOCKS", t.socks.as_ref())?;
        // 展示与探测的顺序固定 HTTP → HTTPS → SOCKS
        let mut endpoints: Vec<(Option<&'static str>, ProxyEndpoint)> = Vec::new();
        for (label, e) in [
            (None, http.clone()),
            (Some("HTTPS"), https.clone()),
            (Some("SOCKS"), socks.clone()),
        ] {
            if let Some(e) = e {
                endpoints.push((label, e));
            }
        }
        if endpoints.is_empty() {
            return Err(AppError::coded(E4002)
                .with_detail("请至少填写一个代理协议的地址与端口（HTTP / HTTPS / SOCKS）"));
        }
        // 先全部校验（便宜、在本地），再逐项探测（要连网、慢）
        for (label, e) in &endpoints {
            validate_endpoint(*label, e)?;
        }
        if t.probe {
            probe_endpoints(&endpoints)?;
        }
        let before = system_proxy::read()?;
        let is_sunet_pac = before
            .autoconfig_url
            .as_deref()
            .is_some_and(crate::clash::pac_server::is_sunet_pac_url);
        if is_sunet_pac {
            // 切换回 SuNet 方案或手动代理时，自动停用并清理 SuNet 自身的回环 GFWList PAC（绝不动第三方 PAC）
            crate::clash::pac_server::stop();
        } else {
            ensure_proxy_snapshot(&before)?;
        }
        let effective_disable_pac = t.disable_pac || is_sunet_pac;

        let manual = ManualProxy {
            enable: true,
            // `server` 是 HTTP 落点的历史键名（提权载荷的跨版本契约）：HTTP 留空时写空串，
            // 新助手按"该协议不参与"处理，旧助手会在解析地址时报错、什么也不写
            http: http
                .as_ref()
                .map(ProxyEndpoint::to_server)
                .unwrap_or_default(),
            https: https.as_ref().map(ProxyEndpoint::to_server),
            socks: socks.as_ref().map(ProxyEndpoint::to_server),
            bypass: t.bypass.clone(),
            disable_pac: effective_disable_pac,
        };
        let primary = &endpoints[0];
        let extra = endpoints[1..]
            .iter()
            .map(|(label, e)| format!("{} ***:{}", label.unwrap_or("HTTP"), e.port))
            .collect::<Vec<_>>();
        let extra_protocols = if extra.is_empty() {
            String::new()
        } else {
            format!("；{}", extra.join("、"))
        };
        Ok(ProxyPlan {
            write: ProxyWrite::Manual(manual),
            report: ProxyReport::Enabled {
                host: primary.1.host.clone(),
                port: primary.1.port,
                label: primary.0,
                bypass: t.bypass.clone(),
                probe: t.probe,
                extra_protocols,
            },
        })
    } else {
        // 关闭代理：不用"ProxyEnable=0"简单粗暴，而是快照还原（§3.3）
        //
        // 但还原点必须仍然"是我们的"且不得是 SuNet 自己已停止的回环 PAC URL，
        // 否则「默认 · 直连」会把失效的本地 PAC 又写回系统。
        let now = system_proxy::read()?;
        let now_is_sunet_pac = now
            .autoconfig_url
            .as_deref()
            .is_some_and(crate::clash::pac_server::is_sunet_pac_url);
        let usable = read_proxy_snapshot_file().filter(|snap| {
            let snap_is_sunet_pac = snap
                .autoconfig_url
                .as_deref()
                .is_some_and(crate::clash::pac_server::is_sunet_pac_url);
            !snap_is_sunet_pac && snapshot_still_ours()
        });
        if usable.is_none() {
            discard_stale_snapshot();
        }
        if t.disable_pac || now_is_sunet_pac {
            crate::clash::pac_server::stop();
        }
        match usable {
            Some(snap) => {
                let report = ProxyReport::Restored {
                    enable: snap.enable,
                    pac_present: snap.pac_present,
                };
                Ok(ProxyPlan {
                    write: ProxyWrite::Restore(snap),
                    report,
                })
            }
            None => {
                let disable_pac = t.disable_pac || now_is_sunet_pac;
                let mut off = ManualProxy::off(&now.bypass);
                off.disable_pac = disable_pac;
                Ok(ProxyPlan {
                    write: ProxyWrite::Manual(off),
                    report: ProxyReport::Disabled {
                        pac_present: now.pac_present && !disable_pac,
                    },
                })
            }
        }
    }
}

/// 代理层的收尾：回读校验 + 报告文案（写入已经完成，无论落在本进程还是提权子进程）
fn proxy_step(plan: &ProxyPlan, notified: bool) -> ApplyStep {
    match &plan.report {
        ProxyReport::Enabled {
            host,
            port,
            label,
            bypass,
            probe,
            extra_protocols,
        } => {
            // 区分「回读不一致」与「回读读取失败」：两者都不能报成功。
            let (verified, verify_note) = match plan.write.verify() {
                Ok(true) => (true, String::new()),
                Ok(false) => (false, "（回读不一致）".to_string()),
                Err(e) => (false, format!("（回读读取失败：{e}）")),
            };
            // 主落点是 HTTP 时保持历史文案（只有一个协议在起作用时它最自然），
            // HTTP 留空时把协议名报出来，否则会以为开的是 HTTP
            let head = match label {
                None => "已启用系统代理".to_string(),
                Some(l) => format!("已启用系统代理 {l}"),
            };
            let message = if verified {
                format!(
                    "{head} ***:{}（绕过：{}）{}{}",
                    port,
                    bypass,
                    extra_protocols,
                    if notified {
                        ""
                    } else {
                        "；[E3004] 变更通知失败，部分应用需重启"
                    }
                )
            } else {
                format!("代理已写入但回读校验不通过{verify_note}（***:{}）", port)
            };
            log::info!(
                target: "proxy",
                "代理变更：enable=true server={} 额外协议={:?} bypass={} 前置探测={} 通知={} 回读={}",
                crate::logging::redact_host_port(host, *port),
                extra_protocols,
                bypass,
                probe,
                notified,
                verified
            );
            ApplyStep {
                kind: "proxy".into(),
                applied: true,
                verified,
                message,
            }
        }
        ProxyReport::Restored {
            enable,
            pac_present,
        } => {
            // 还原必须校验**完整状态**（总开关 + 逐协议 + PAC），不能只看总开关。
            let (verified, note) = match (&plan.write, system_proxy::read()) {
                (ProxyWrite::Restore(snap), Ok(now)) => {
                    if same_proxy_state(snap, &now) {
                        (true, String::new())
                    } else {
                        (false, "（回读与快照不一致）".to_string())
                    }
                }
                (_, Ok(_)) => (
                    system_proxy::verify(*enable).unwrap_or(false),
                    String::new(),
                ),
                (_, Err(e)) => (false, format!("（回读读取失败：{e}）")),
            };
            log::info!(
                target: "proxy",
                "代理已按接管前快照还原：enable={} pac={} 回读={}",
                enable,
                pac_present,
                verified
            );
            ApplyStep {
                kind: "proxy".into(),
                applied: true,
                verified,
                message: if verified {
                    if *pac_present {
                        "已还原为接管前的代理配置（含 PAC）".into()
                    } else {
                        "已还原为接管前的代理配置".into()
                    }
                } else {
                    format!("已写入还原状态，但回读未通过{note}")
                },
            }
        }
        ProxyReport::Disabled { pac_present } => {
            // 关闭后按**总开关**回读一次；PAC 语义单独处理（见下）。
            let vres = system_proxy::verify(false);
            let verified = vres.as_ref().map(|b| *b).unwrap_or(false);
            let read_err = vres.err();
            let pac_blocks =
                *pac_present && !matches!(&plan.write, ProxyWrite::Manual(p) if p.disable_pac);
            if pac_blocks {
                // 显式停用 PAC 后，原来的 pac_present 只是操作前事实；
                // 未停用 PAC 时 ProxyEnable=0 并不生效，必须诚实报告。
                step_soft(
                    "proxy",
                    "[E3004] 已关闭手动代理，但系统存在 PAC（AutoConfigURL），代理仍由 PAC 接管；如需彻底清除请使用「清除代理设置」",
                )
            } else if verified {
                step_ok("proxy", "系统代理已关闭")
            } else if let Some(e) = read_err {
                step_soft(
                    "proxy",
                    format!("[E3002] 已写入关闭状态，但回读读取失败：{e}"),
                )
            } else {
                step_soft("proxy", "已写入关闭状态，但回读显示代理仍开着，请刷新确认")
            }
        }
    }
}

#[derive(Default)]
struct LayersOutcome {
    steps: Vec<ApplyStep>,
    /// 已落地的层（顺序即落地顺序，回滚按它的逆序走）
    applied: Vec<&'static str>,
    /// 子进程上报的失败（None = 全部成功）
    failure: Option<AppError>,
}

/// 一次提权要跑的子任务清单，顺序 = 落地顺序（回滚按它的逆序走）：
/// 代理（仅当它需要提权）→ hosts → DNS。
///
/// 代理排在最前，是为了让落地顺序与逐层调用时**完全一致** —— 逆序回滚于是仍是
/// dns → hosts → proxy，即设计方案要的"先恢复解析层，再恢复传输层"。
fn privileged_ops(
    targets: &ApplyTargets,
    proxy: Option<&ProxyPlan>,
) -> Result<Vec<serde_json::Value>> {
    let mut ops: Vec<serde_json::Value> = Vec::new();
    if let Some(p) = proxy {
        ops.push(p.write.op());
    }
    if let Some(entries) = targets.hosts.as_ref() {
        ops.push(json!({ "task": "hosts_apply", "data": { "entries": entries } }));
    }
    if let Some(t) = targets.dns.as_ref() {
        // alias 已在 apply 入口解析并用于快照，提权任务不得再次选择别的网卡。
        ops.push(json!({
            "task": "dns_set",
            "data": { "alias": t.alias, "v4": t.v4, "v6": t.v6 }
        }));
    }
    Ok(ops)
}

/// 把需要提权的层打包进**同一个提权子进程**执行。
///
/// 这些层都必须提权（hosts、DNS，以及 macOS 上的代理）：原先各起一个提权进程，
/// 一次方案切换就要连着弹好几次 UAC / 授权框；合并后只起一次。
/// `Err` 只表示"基础设施失败"（启动失败 / 超时 / 用户取消），此时一步都没执行；
/// 子任务本身的失败放在 [`LayersOutcome::failure`] 里返回，并把已完成的步骤一并带回来，
/// 父进程据此决定回滚哪些层。
fn step_privileged_layers(
    targets: &ApplyTargets,
    proxy: Option<&ProxyPlan>,
) -> Result<LayersOutcome> {
    let ops = match privileged_ops(targets, proxy) {
        Ok(ops) => ops,
        // 组装阶段的失败只可能来自 DNS 网卡解析（代理 / hosts 的载荷是纯数据）
        Err(e) => {
            return Ok(LayersOutcome {
                steps: vec![step_err("dns", &e)],
                applied: Vec::new(),
                failure: Some(e),
            })
        }
    };
    if ops.is_empty() {
        return Ok(LayersOutcome::default());
    }

    let out = elevation::run_elevated_raw("batch", json!({ "ops": ops }), BATCH_TIMEOUT)?;

    // 从子进程上报的步骤里反推哪些层已落地（顺序即 apply 的落地顺序）
    let mut applied: Vec<&'static str> = Vec::new();
    for s in &out.steps {
        if !s.applied {
            continue;
        }
        match s.kind.as_str() {
            "proxy" => applied.push("proxy"),
            "hosts" => applied.push("hosts"),
            "dns" => applied.push("dns"),
            _ => {}
        }
    }
    Ok(LayersOutcome {
        steps: out.steps,
        applied,
        failure: if out.ok {
            None
        } else {
            Some(
                out.error
                    .unwrap_or_else(|| AppError::internal("提权任务失败")),
            )
        },
    })
}

/// 把业务目标规范化为可直接快照和执行的形态；目前只解析 DNS 网卡。
fn resolve_targets(targets: &ApplyTargets) -> Result<ApplyTargets> {
    let mut resolved = targets.clone();
    if let Some(dns) = resolved.dns.as_mut() {
        dns.alias = resolve_dns_alias(dns)?;
    }
    Ok(resolved)
}

/// 方案未指定网卡（内置直连就是空网卡）时的语义：
///   - 要写手动地址 → 没有落点，必须报错让用户去选；
///   - 纯还原为自动（两族列表皆空）→ 自动选择"当前正在使用"的网卡
///     （物理 + 已连接 + 有默认网关优先，2026-10-07 用户要求）。
fn resolve_dns_alias(t: &DnsTarget) -> Result<String> {
    if !t.alias.trim().is_empty() {
        return Ok(t.alias.clone());
    }
    let wants_manual = t.v4.as_ref().is_some_and(|l| !l.is_empty())
        || t.v6.as_ref().is_some_and(|l| !l.is_empty());
    if wants_manual {
        return Err(AppError::coded(crate::error::E4001).with_detail(
            "方案未指定网卡：请编辑方案选择网卡，或将 DNS 模式改为「还原为自动获取」",
        ));
    }
    let list = crate::os::dns_client::list_interfaces()?;
    let picked = crate::os::dns_client::pick_in_use(&list)
        .map(|i| i.alias)
        .ok_or_else(|| AppError::coded(crate::error::E4001).with_detail("没有可用网卡"))?;
    log::info!(target: "apply", "方案未指定网卡，DNS 自动落点到当前使用网卡：{picked}");
    Ok(picked)
}

// ---------------------------------------------------------------------------
// 统一事务轨迹（阶段 2）
// ---------------------------------------------------------------------------

/// 由「已执行步骤 + 快照 + 目标」推导逐对象事务记录。
///
/// 只做**如实汇总**：没有出现的层不编造记录；没有 verified 的步骤记成未通过；
/// 回滚结果原样并入，绝不把“没发现错误”写成“操作成功”。
fn build_txn_ops(targets: &ApplyTargets, snap: &Snapshot, steps: &[ApplyStep]) -> Vec<TxnOp> {
    let mut ops: Vec<TxnOp> = Vec::new();
    let rollback_msgs: Vec<String> = steps
        .iter()
        .filter(|s| s.kind == "rollback")
        .map(|s| s.message.clone())
        .collect();

    if let Some(p) = targets.proxy.as_ref() {
        let mut op = TxnOp::new("op-proxy", "proxy", "系统代理");
        op.before = snap
            .proxy
            .as_ref()
            .map(|s| format!("enable={} pac={}", s.enable, s.pac_present));
        // 开启代理时快照必须完整；关闭代理且无快照也允许（会退回只关开关）。
        op.before_complete = snap.proxy.is_some() || !p.enable;
        for s in steps.iter().filter(|s| s.kind == "proxy") {
            if s.applied {
                op.attempted = true;
                if !op.changed.iter().any(|c| c == "系统代理") {
                    op.changed.push("系统代理".to_string());
                }
            }
            op.write_result = Some(s.message.clone());
            op.verify_result = Some(if s.verified {
                "回读通过".to_string()
            } else {
                "回读未通过".to_string()
            });
        }
        ops.push(op);
    }

    if targets.hosts.is_some() {
        let mut op = TxnOp::new("op-hosts", "hosts", "hosts 文件");
        op.before = snap
            .hosts_raw
            .as_ref()
            .map(|h| format!("原始内容 {} 字节", h.len() / 2));
        op.before_complete = snap.hosts_raw.is_some();
        for s in steps.iter().filter(|s| s.kind == "hosts") {
            if s.applied {
                op.attempted = true;
                if !op.changed.iter().any(|c| c == "hosts") {
                    op.changed.push("hosts".to_string());
                }
            }
            op.write_result = Some(s.message.clone());
            op.verify_result = Some(if s.verified {
                "回读通过".to_string()
            } else {
                "回读未通过".to_string()
            });
        }
        ops.push(op);
    }

    if let Some(d) = targets.dns.as_ref() {
        let mut op = TxnOp::new("op-dns", "dns", format!("DNS 网卡「{}」", d.alias));
        op.before = snap
            .dns
            .first()
            .map(|x| format!("IPv4={:?} IPv6={:?}", x.v4.servers, x.v6.servers));
        op.before_complete = !snap.dns.is_empty();
        for s in steps.iter().filter(|s| s.kind == "dns") {
            if s.applied {
                op.attempted = true;
                if s.message.contains("IPv4") && !op.changed.iter().any(|c| c == "IPv4") {
                    op.changed.push("IPv4".to_string());
                }
                if s.message.contains("IPv6") && !op.changed.iter().any(|c| c == "IPv6") {
                    op.changed.push("IPv6".to_string());
                }
            }
            op.write_result = Some(s.message.clone());
            op.verify_result = Some(if s.verified {
                "回读通过".to_string()
            } else {
                "回读未通过".to_string()
            });
        }
        ops.push(op);
    }

    if !rollback_msgs.is_empty() {
        let joined = rollback_msgs.join("；");
        for op in ops.iter_mut() {
            op.rollback_result = Some(joined.clone());
        }
    }
    ops
}

// ---------------------------------------------------------------------------
// 回滚（逆序）
// ---------------------------------------------------------------------------

/// 判断两族 DNS 状态是否一致（回滚后回读确认用）。
/// `is_dhcp=true` 只要求对方也是自动获取（DHCP 下发的地址本身可能变化）；
/// 手动模式则按地址集合比较（顺序无关）。
fn dns_family_matches(a: &DnsFamilyState, b: &DnsFamilyState) -> bool {
    // 任一侧状态未知（读取异常）都不能判定为「已还原」
    if a.read_error.is_some() || b.read_error.is_some() {
        return false;
    }
    if a.is_dhcp {
        return b.is_dhcp;
    }
    if b.is_dhcp {
        return false;
    }
    let mut x = a.servers.clone();
    let mut y = b.servers.clone();
    x.sort();
    y.sort();
    x == y
}

fn rollback_layers(snap: &Snapshot, applied: &[&str]) -> (Vec<ApplyStep>, bool) {
    let mut steps = Vec::new();
    let mut recovery = false;

    for layer in applied.iter().rev() {
        match *layer {
            "dns" => {
                // 逐网卡、逐协议族分别还原并分别记录结果（逆序：先 IPv6 再 IPv4）。
                // 任一族的失败都必须体现出来，不能因为另一族成功就报“已还原”。
                for d in snap.dns.iter().rev() {
                    let v4 = if d.v4.is_dhcp {
                        Vec::new()
                    } else {
                        d.v4.servers.clone()
                    };
                    let v6 = if d.v6.is_dhcp {
                        Vec::new()
                    } else {
                        d.v6.servers.clone()
                    };
                    for (label, key, list) in [("IPv6", "v6", v6), ("IPv4", "v4", v4)] {
                        let mut data = json!({ "alias": d.interface_alias });
                        data[key] = json!(list);
                        match elevation::run_elevated("dns_set", data, DNS_TASK_TIMEOUT) {
                            Ok(out) if out.ok => steps.push(step_ok(
                                "rollback",
                                format!("DNS {label} 已还原（{}）", d.interface_alias),
                            )),
                            Ok(out) => {
                                recovery = true;
                                let e = out.error.unwrap_or_else(|| {
                                    AppError::internal(format!("DNS {label} 还原失败"))
                                });
                                steps.push(step_err("rollback", &e));
                            }
                            Err(e) => {
                                recovery = true;
                                steps.push(step_err("rollback", &e));
                            }
                        }
                    }
                }
            }
            "proxy" => {
                match snap.proxy.as_ref() {
                    Some(p) => {
                        let result = crate::proxy_ops::restore(p).and_then(|_| {
                            let now = system_proxy::read()?;
                            if same_proxy_state(p, &now) {
                                Ok(())
                            } else {
                                Err(AppError::coded(crate::error::E3002)
                                    .with_detail("代理已还原但回读与快照不一致"))
                            }
                        });
                        match result {
                            Ok(_) => steps.push(step_ok("rollback", "系统代理已还原为操作前状态")),
                            Err(e) => {
                                recovery = true;
                                steps.push(step_err("rollback", &e));
                            }
                        }
                    }
                    None => {
                        // **未知原始状态绝不 hard_clear**：那会把用户自己的代理清掉。
                        // 如实报告跳过，并标记需要人工确认（无法确认即不声称已恢复）。
                        recovery = true;
                        steps.push(ApplyStep {
                            kind: "rollback".into(),
                            applied: false,
                            verified: false,
                            message:
                                "[E4003] 快照缺少代理原始状态，已跳过代理还原（不回写未知配置）"
                                    .into(),
                        });
                    }
                }
            }
            "hosts" => {
                let hex = snap
                    .hosts_raw
                    .clone()
                    .unwrap_or_else(|| crate::util::encode_hex(b""));
                match elevation::run_elevated(
                    "hosts_restore",
                    json!({ "raw_hex": hex }),
                    elevation::TASK_TIMEOUT,
                ) {
                    Ok(out) if out.ok => {
                        steps.push(step_ok("rollback", "hosts 已逐字节还原为操作前内容"))
                    }
                    Ok(out) => {
                        recovery = true;
                        steps.push(step_err(
                            "rollback",
                            &out.error
                                .unwrap_or_else(|| AppError::internal("hosts 还原失败")),
                        ));
                    }
                    Err(e) => {
                        recovery = true;
                        steps.push(step_err("rollback", &e));
                    }
                }
            }
            _ => {}
        }
    }

    // 回滚完成后**重新读取系统状态**：不能只用“命令返回成功”当“已经恢复”。
    let mut confirm_ok = true;
    for layer in applied.iter() {
        match *layer {
            "dns" => {
                for d in &snap.dns {
                    match crate::os::dns_client::get(&d.interface_alias) {
                        Ok(cur) => {
                            if !(dns_family_matches(&d.v4, &cur.v4)
                                && dns_family_matches(&d.v6, &cur.v6))
                            {
                                confirm_ok = false;
                            }
                        }
                        Err(_) => confirm_ok = false,
                    }
                }
            }
            "hosts" => {
                if let Some(hex) = snap.hosts_raw.as_ref() {
                    match crate::os::hosts_file::read_raw() {
                        Ok((bytes, _)) => {
                            if crate::util::encode_hex(&bytes) != *hex {
                                confirm_ok = false;
                            }
                        }
                        Err(_) => confirm_ok = false,
                    }
                }
            }
            "proxy" => {
                if let Some(p) = snap.proxy.as_ref() {
                    match system_proxy::read() {
                        Ok(now) => {
                            if !same_proxy_state(p, &now) {
                                confirm_ok = false;
                            }
                        }
                        Err(_) => confirm_ok = false,
                    }
                }
            }
            _ => {}
        }
    }
    if !applied.is_empty() {
        if confirm_ok {
            steps.push(step_ok("verify", "回滚后回读确认：系统状态与操作前一致"));
        } else {
            recovery = true;
            steps.push(step_soft(
                "verify",
                "回滚后回读与快照不一致或读取失败，系统状态需人工确认",
            ));
        }
    }
    (steps, recovery)
}

// ---------------------------------------------------------------------------
// 全局还原 / 崩溃恢复还原
// ---------------------------------------------------------------------------

/// 按快照还原三层（§6.3 的「还原」入口）
pub fn restore_from_snapshot(state: &AppState, snapshot_id: Option<&str>) -> Result<ApplyReport> {
    let _guard = state.lock_apply()?;
    let _ = elevation::take_prompted(); // 只统计本次还原自己弹的框
    let snap = match snapshot_id {
        Some(id) => backup::load(id)?,
        None => backup::latest()?.ok_or_else(|| AppError::internal("没有可用快照"))?,
    };
    let mut layers: Vec<&'static str> = Vec::new();
    if snap.hosts_raw.is_some() {
        layers.push("hosts");
    }
    // 只有快照里真的记录了代理状态，才允许把代理纳入还原。
    // 旧快照可能是 hosts-only（proxy=None 且历史 proxy_existed 恒 true），
    // 若据此还原会对未知原始状态执行 hard_clear，清掉用户自己的代理。
    if snap.proxy.is_some() {
        layers.push("proxy");
    }
    if !snap.dns.is_empty() {
        layers.push("dns");
    }
    let (steps, recovery) = rollback_layers(&snap, &layers);
    if !recovery {
        let _ = backup::mark_restored(&snap.id);
        state.set_dirty(false);
    }
    Ok(ApplyReport {
        ok: !recovery,
        steps,
        rolled_back: true,
        recovery_required: recovery,
        snapshot_id: Some(snap.id.clone()),
        message: if recovery {
            "还原未完全成功，需人工介入".into()
        } else {
            format!("已还原到快照（{}）", snap.created_at)
        },
        prompted: elevation::take_prompted(),
        txn: {
            let outcome = TxnOutcome::derive(!recovery, true, recovery);
            let state = if recovery {
                TxnState::RollbackFailed
            } else {
                TxnState::RolledBack
            };
            TxnTrace {
                state,
                outcome,
                ops: Vec::new(),
            }
        },
    })
}

/// 全局还原：清除托管区块 + 关闭代理 + DNS 还原为自动
pub fn global_restore(state: &AppState) -> Result<ApplyReport> {
    let cfg = state.cfg_clone()?;
    let targets = global_restore_targets(&cfg)?;
    let report = apply(state, &targets, "全局还原")?;
    if report.ok {
        state.with_cfg_mut(|c| {
            c.active_profile_id = None;
            Ok(())
        })?;
        state.save_cfg()?;
    }
    Ok(report)
}

fn global_restore_targets(cfg: &crate::config::Config) -> Result<ApplyTargets> {
    let alias = cfg
        .active_profile_id
        .as_deref()
        .and_then(|id| cfg.profile(id))
        .filter(|p| p.dns.enabled)
        .map(|p| p.dns.interface_alias.clone())
        .unwrap_or_default();
    Ok(ApplyTargets {
        hosts: Some(Vec::new()),
        proxy: Some(ProxyTarget {
            enable: false,
            // 全局还原意味着回到直连，必须显式停用 PAC；只关手动开关会被 PAC 覆盖。
            disable_pac: true,
            ..Default::default()
        }),
        dns: Some(DnsTarget {
            alias,
            v4: Some(Vec::new()),
            v6: Some(Vec::new()),
        }),
        clash: None,
        strict_verify: false,
    })
}

// ---------------------------------------------------------------------------
// 彻底清零 + 撤销（§5.5.6 / §5.5.7）
// ---------------------------------------------------------------------------

#[derive(Serialize, Clone, Debug)]
pub struct ClearReport {
    pub before: ProxyState,
    pub ok: bool,
    pub undone: bool,
}

/// 彻底清零：ProxyEnable=0 + 删 AutoConfigURL + ProxyServer 置空 + 保留 ProxyOverride
pub fn clear_proxy(state: &AppState) -> Result<ClearReport> {
    // 与 apply 共享同一把进程内锁 + 同一份快照逻辑（§5.5.8）
    let _guard = state
        .apply_lock
        .lock()
        .map_err(|_| AppError::internal("锁被污染"))?;
    let before = system_proxy::read()?;
    crate::proxy_ops::hard_clear()?;
    let ok = system_proxy::verify(false).unwrap_or(false);

    if let Ok(mut rt) = state.runtime.lock() {
        rt.last_clear = Some(crate::state::ClearState {
            before: before.clone(),
            cleared_at: chrono::Local::now().to_rfc3339(),
        });
        rt.clear_deadline = Some(std::time::Instant::now() + crate::state::CLEAR_UNDO_WINDOW);
    }

    log::info!(
        target: "proxy",
        "代理彻底清零：清除前 enable={} pac={} server=***:{}；回读校验={}",
        before.enable,
        before.pac_present,
        system_proxy::parse_server(&before.server).map(|(_, p)| p).unwrap_or(0),
        ok
    );

    Ok(ClearReport {
        before,
        ok,
        undone: false,
    })
}

/// 撤销上次清除（内存暂存，只保留最近一次）
pub fn undo_clear(state: &AppState) -> Result<bool> {
    let staged = {
        let mut rt = state
            .runtime
            .lock()
            .map_err(|_| AppError::internal("运行时锁被污染"))?;
        rt.clear_deadline = None;
        rt.last_clear.take()
    };
    let Some(staged) = staged else {
        return Ok(false);
    };
    crate::proxy_ops::restore(&staged.before)?;
    let verified = system_proxy::verify(staged.before.enable).unwrap_or(false);
    log::info!(
        target: "proxy",
        "已撤销上次代理清零：还原到 enable={} pac={}，回读校验={}",
        staged.before.enable,
        staged.before.pac_present,
        verified
    );
    Ok(true)
}

/// 丢弃过期的撤销暂存（超时未点 → 丢弃，但已在日志中留有记录）
pub fn expire_clear_undo(state: &AppState) {
    let mut should_drop = false;
    if let Ok(rt) = state.runtime.lock() {
        should_drop = rt.last_clear.is_some() && rt.clear_expired();
    }
    if should_drop {
        if let Ok(mut rt) = state.runtime.lock() {
            if let Some(c) = rt.last_clear.take() {
                log::info!(
                    target: "proxy",
                    "撤销窗口已过期，丢弃暂存（清除于 {}）",
                    c.cleared_at
                );
            }
            rt.clear_deadline = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_alias_is_preserved_for_snapshot_and_write() {
        let targets = ApplyTargets {
            dns: Some(DnsTarget {
                alias: "Wi-Fi".into(),
                v4: Some(vec!["1.1.1.1".into()]),
                v6: None,
            }),
            ..Default::default()
        };
        let resolved = resolve_targets(&targets).unwrap();
        assert_eq!(resolved.dns.unwrap().alias, "Wi-Fi");
    }

    #[test]
    fn global_restore_targets_include_dns_auto() {
        let cfg = crate::config::Config::default();
        let targets = global_restore_targets(&cfg).unwrap();
        assert_eq!(targets.hosts, Some(vec![]));
        let proxy = targets.proxy.unwrap();
        assert!(!proxy.enable);
        assert!(proxy.disable_pac, "全局还原必须显式停用 PAC");
        let dns = targets.dns.unwrap();
        assert_eq!(dns.alias, "");
        assert_eq!(dns.v4, Some(vec![]));
        assert_eq!(dns.v6, Some(vec![]));
    }

    fn enabled_proxy_plan() -> ProxyPlan {
        ProxyPlan {
            write: ProxyWrite::Manual(crate::os::ManualProxy::http_only(
                "127.0.0.1:7890",
                "localhost;127.*;<local>",
            )),
            report: ProxyReport::Enabled {
                host: "127.0.0.1".into(),
                port: 7890,
                label: None,
                bypass: "localhost;127.*;<local>".into(),
                probe: false,
                extra_protocols: String::new(),
            },
        }
    }

    fn targets_with_hosts_and_dns() -> ApplyTargets {
        ApplyTargets {
            hosts: Some(Vec::new()),
            proxy: Some(ProxyTarget {
                enable: true,
                ..Default::default()
            }),
            dns: Some(DnsTarget {
                alias: "Wi-Fi".into(),
                v4: Some(vec!["1.1.1.1".into()]),
                v6: None,
            }),
            clash: None,
            strict_verify: true,
        }
    }

    /// macOS 上代理必须和 hosts / DNS 落在**同一次**提权里 —— 从前代理独占一次提权，
    /// 于是含 hosts / DNS 的方案一次切换要弹两次系统授权框。
    /// 顺序也必须是 代理 → hosts → DNS：回滚按落地顺序的逆序走，才是 dns → hosts → proxy。
    #[test]
    fn privileged_ops_packs_proxy_with_hosts_and_dns_in_one_batch() {
        let plan = enabled_proxy_plan();
        let ops = privileged_ops(&targets_with_hosts_and_dns(), Some(&plan)).unwrap();

        let tasks: Vec<&str> = ops.iter().map(|o| o["task"].as_str().unwrap()).collect();
        assert_eq!(tasks, ["proxy_write", "hosts_apply", "dns_set"]);
        assert_eq!(ops[0]["data"]["server"], "127.0.0.1:7890");

        // 子任务名必须落在白名单里，否则整个 batch 会被子进程按 E1004 拒掉
        for op in &ops {
            let t = op["task"].as_str().unwrap();
            assert!(
                crate::task_runner::KNOWN_TASKS.contains(&t),
                "{t} 不在任务白名单里"
            );
        }
    }

    /// 方案不含 hosts / DNS 时（只有代理要提权），批处理里就只该有代理一步
    #[test]
    fn privileged_ops_without_hosts_or_dns_has_only_proxy() {
        let plan = enabled_proxy_plan();
        let targets = ApplyTargets {
            hosts: None,
            proxy: Some(ProxyTarget {
                enable: true,
                ..Default::default()
            }),
            dns: None,
            clash: None,
            strict_verify: true,
        };
        let ops = privileged_ops(&targets, Some(&plan)).unwrap();
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0]["task"], "proxy_write");
    }

    /// Windows（代理不需要提权）不会把代理塞进批处理：传 None 时清单里就没有它，
    /// 行为与从前完全一致
    #[test]
    fn privileged_ops_skips_proxy_when_it_needs_no_root() {
        let ops = privileged_ops(&targets_with_hosts_and_dns(), None).unwrap();
        let tasks: Vec<&str> = ops.iter().map(|o| o["task"].as_str().unwrap()).collect();
        assert_eq!(tasks, ["hosts_apply", "dns_set"]);
    }

    /// 还原路径（关闭代理 / 回滚）也可以进批处理，载荷形状必须是 `{ state: ProxyState }`
    #[test]
    fn proxy_restore_op_carries_snapshot_state() {
        let plan = ProxyPlan {
            write: ProxyWrite::Restore(ProxyState {
                enable: true,
                server: "10.0.0.1:1080".into(),
                ..Default::default()
            }),
            report: ProxyReport::Restored {
                enable: true,
                pac_present: false,
            },
        };
        let op = plan.write.op();
        assert_eq!(op["task"], "proxy_restore");
        assert_eq!(op["data"]["state"]["server"], "10.0.0.1:1080");
        assert!(crate::task_runner::KNOWN_TASKS.contains(&op["task"].as_str().unwrap()));
    }

    /// 还原点是否过期：只比"实际等效"的三件事，不比平台的原始串
    #[test]
    fn snapshot_staleness_uses_semantics_not_raw_strings() {
        let base = ProxyState {
            enable: true,
            server: "127.0.0.1:7890".into(),
            bypass: "localhost".into(),
            autoconfig_url: None,
            pac_present: false,
            http_proxy: Some("127.0.0.1:7890".into()),
            https_proxy: None,
            socks_proxy: Some("127.0.0.1:1080".into()),
        };
        // 同一份状态、平台写法不同（大小写 / 首尾空白 / 原始串不同）→ 不算过期
        let mut same = base.clone();
        same.server = "http=127.0.0.1:7890;socks=127.0.0.1:1080".into();
        same.bypass = "localhost;127.*;<local>".into();
        same.socks_proxy = Some(" 127.0.0.1:1080 ".into());
        assert!(same_proxy_state(&base, &same));

        // IPv6 的两种合法写法是同一个落点：我们自己写出去补方括号、读回来未必有
        let mut v6 = base.clone();
        v6.http_proxy = Some("[::1]:7890".into());
        v6.socks_proxy = Some("[::1]:1080".into());
        let mut v6_read_back = v6.clone();
        v6_read_back.http_proxy = Some("::1:7890".into());
        v6_read_back.socks_proxy = Some("[::1]:1080".into());
        assert!(same_proxy_state(&v6, &v6_read_back));

        // 但端口不同就是真的不同
        let mut v6_other_port = v6.clone();
        v6_other_port.http_proxy = Some("[::1]:7891".into());
        assert!(!same_proxy_state(&v6, &v6_other_port));

        // 用户在外面关掉了代理 → 过期
        let mut off = base.clone();
        off.enable = false;
        assert!(!same_proxy_state(&base, &off));

        // 用户换了落点 → 过期
        let mut moved = base.clone();
        moved.http_proxy = Some("10.0.0.2:8080".into());
        assert!(!same_proxy_state(&base, &moved));

        // 多出一个 PAC → 过期（PAC 优先级高于手动代理，属于"接管被覆盖"）
        let mut pac = base.clone();
        pac.pac_present = true;
        pac.autoconfig_url = Some("http://wpad/wpad.dat".into());
        assert!(!same_proxy_state(&base, &pac));
    }

    /// 关闭代理时若被 PAC 接管，报告必须是"诚实失败"而不是"已关闭"
    #[test]
    fn disabled_with_pac_reports_soft_failure() {
        let plan = ProxyPlan {
            write: ProxyWrite::Manual(ManualProxy::off("localhost")),
            report: ProxyReport::Disabled { pac_present: true },
        };
        let step = proxy_step(&plan, true);
        assert!(step.applied, "写入是成功的");
        assert!(!step.verified, "但系统里仍有 PAC，不能报成已关闭");
        assert!(step.message.contains("PAC"));
    }

    /// 关闭代理时能不能按还原点还原：只有系统状态仍等于我们上次写下的那份才允许
    #[test]
    fn stale_snapshot_is_not_restored_on_close() {
        let applied = ProxyState {
            enable: true,
            server: "127.0.0.1:7890".into(),
            bypass: String::new(),
            autoconfig_url: None,
            pac_present: false,
            http_proxy: Some("127.0.0.1:7890".into()),
            https_proxy: None,
            socks_proxy: None,
        };

        // 系统仍是我们写下的样子 → 还原点成立
        assert!(snapshot_usable(Some(&applied), &applied.clone()));

        // 用户在应用之外改了代理（换成公司代理）→ 还原点已过期
        let mut user_changed = applied.clone();
        user_changed.http_proxy = Some("10.0.0.10:20173".into());
        assert!(!snapshot_usable(Some(&applied), &user_changed));

        // 用户把代理关掉了 → 同样过期（按旧还原点会把更早的配置翻出来）
        let mut user_off = applied.clone();
        user_off.enable = false;
        assert!(!snapshot_usable(Some(&applied), &user_off));

        // 旧版本升级：没有"上次写入"记录 → 放行，退回旧行为
        assert!(snapshot_usable(None, &user_changed));
    }

    /// IPv6 落点必须能通过写前校验（两平台共用 host_ok）
    #[test]
    fn ipv6_endpoint_passes_validation() {
        let ep = ProxyEndpoint {
            host: "::1".into(),
            port: 7890,
        };
        assert!(validate_endpoint(None, &ep).is_ok());
        // 编码成 `host:port` 时补方括号，否则半段地址会被当成端口
        assert_eq!(ep.to_server(), "[::1]:7890");
    }

    /// 回滚后回读比较的语义：自动获取只看 is_dhcp；手动按地址集合（顺序无关）。
    #[test]
    fn dns_family_matches_semantics() {
        use crate::os::dns_client::DnsFamilyState;
        let dhcp = DnsFamilyState {
            is_dhcp: true,
            servers: vec!["9.9.9.9".into()],
            read_error: None,
        };
        let dhcp2 = DnsFamilyState {
            is_dhcp: true,
            servers: vec!["1.2.3.4".into()],
            read_error: None,
        };
        let manual = DnsFamilyState {
            is_dhcp: false,
            servers: vec!["1.1.1.1".into(), "8.8.8.8".into()],
            read_error: None,
        };
        let reordered = DnsFamilyState {
            is_dhcp: false,
            servers: vec!["8.8.8.8".into(), "1.1.1.1".into()],
            read_error: None,
        };
        let diff = DnsFamilyState {
            is_dhcp: false,
            servers: vec!["8.8.4.4".into()],
            read_error: None,
        };
        assert!(dns_family_matches(&dhcp, &dhcp2));
        assert!(!dns_family_matches(&dhcp, &manual));
        assert!(!dns_family_matches(&manual, &dhcp));
        assert!(dns_family_matches(&manual, &reordered));
        assert!(!dns_family_matches(&manual, &diff));
    }

    /// 没有 DNS 快照时，事务记录必须标 before_complete=false（禁止据此写入）。
    #[test]
    fn build_txn_ops_marks_incomplete_snapshot() {
        let targets = ApplyTargets {
            dns: Some(DnsTarget {
                alias: "Wi-Fi".into(),
                v4: Some(vec![]),
                v6: None,
            }),
            ..Default::default()
        };
        let snap = Snapshot {
            id: "x".into(),
            created_at: "t".into(),
            reason: "r".into(),
            hosts_raw: None,
            hosts_existed: false,
            proxy: None,
            proxy_existed: false,
            dns: vec![],
            active_profile_id: None,
            restored: false,
        };
        let steps = vec![step_err("dns", &AppError::internal("no snapshot"))];
        let ops = build_txn_ops(&targets, &snap, &steps);
        let dns = ops.iter().find(|o| o.kind == "dns").unwrap();
        assert!(!dns.before_complete, "无快照时必须标为不完整");
        assert!(dns.changed.is_empty(), "失败步骤不应记成已修改");
    }
}
