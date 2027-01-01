//! 「为什么这个域名走这里？」四层分流透视（SuNet 独有杀手锏）
//!
//! 联动 SuNet 掌控的全部四层：
//!   1. hosts 托管层（是否命中手动/订阅区块）
//!   2. 系统 DNS 层（当前网卡 DNS + 解析结果与耗时）
//!   3. 系统代理层（开关/PAC/绕过列表是否覆盖该域名）
//!   4. Clash 规则与策略层（模拟匹配 Mihomo `/rules` 并展开策略链及延迟）

use super::overrides::normalize_domain;
use super::{manager, ClashRuleItem, ProxyGroupView, TraceLayerView, TraceReport};
use crate::state::AppState;
use std::net::IpAddr;
use std::time::{Duration, Instant};

/// 对目标域名执行四层全链路诊断
pub fn trace_domain(
    state: &AppState,
    raw_input: &str,
    instance_id: Option<&str>,
) -> crate::error::Result<TraceReport> {
    let domain = normalize_domain(raw_input)?;
    let mut layers: Vec<TraceLayerView> = Vec::with_capacity(4);
    let mut suggestions: Vec<String> = Vec::new();

    // ── 第 1 层：hosts 托管区块 ──
    let hosts_hit = crate::os::hosts_file::read_block_entries()
        .ok()
        .and_then(|entries| {
            entries
                .into_iter()
                .filter(|e| e.enabled)
                .find(|e| e.hostnames().iter().any(|h| h == &domain))
                .map(|e| e.ip)
        });
    layers.push(match &hosts_hit {
        Some(ip) => TraceLayerView {
            layer: "hosts".into(),
            title: "1. hosts 托管层".into(),
            status: "hit".into(),
            summary: format!("命中托管区块 → {ip}"),
            detail: Some("系统会优先使用该 IP，不再发起 DNS 查询".into()),
        },
        None => TraceLayerView {
            layer: "hosts".into(),
            title: "1. hosts 托管层".into(),
            status: "pass".into(),
            summary: "未命中托管区块".into(),
            detail: None,
        },
    });

    // ── 第 2 层：系统 DNS 解析 ──
    let dns_server_desc = crate::os::dns_client::list_interfaces()
        .ok()
        .and_then(|list| crate::os::dns_client::pick_in_use(&list))
        .map(|nic| {
            if nic.v4.is_dhcp {
                format!("{}（DHCP 自动）", nic.alias)
            } else {
                format!("{}（手动：{}）", nic.alias, nic.v4.servers.join(", "))
            }
        })
        .unwrap_or_else(|| "未知网卡".into());

    let dns_started = Instant::now();
    let resolved_addrs = crate::probe::resolve_within(&domain, 0, Duration::from_secs(3));
    let dns_ms = dns_started.elapsed().as_millis();
    let resolved_ips: Vec<IpAddr> = resolved_addrs
        .unwrap_or_default()
        .into_iter()
        .map(|a| a.ip())
        .collect();
    layers.push(if resolved_ips.is_empty() {
        suggestions.push("DNS 未能解析该域名：若走远端代理，将交由代理端（NAS）远端解析".into());
        TraceLayerView {
            layer: "dns".into(),
            title: "2. 系统 DNS 层".into(),
            status: "warn".into(),
            summary: format!("解析失败/超时（{dns_ms} ms）"),
            detail: Some(format!("当前网卡：{dns_server_desc}")),
        }
    } else {
        let ip_list: Vec<String> = resolved_ips.iter().take(4).map(|ip| ip.to_string()).collect();
        TraceLayerView {
            layer: "dns".into(),
            title: "2. 系统 DNS 层".into(),
            status: "ok".into(),
            summary: format!("{}（{dns_ms} ms）", ip_list.join(" / ")),
            detail: Some(format!("当前网卡：{dns_server_desc}")),
        }
    });

    // ── 第 3 层：系统代理与绕过列表 ──
    let mut bypassed = false;
    let sys_proxy = crate::os::system_proxy::read().ok();
    match sys_proxy {
        Some(ref st) if st.pac_present => {
            let pac_url = st.autoconfig_url.clone().unwrap_or_default();
            if super::pac_server::is_sunet_pac_url(&pac_url) {
                let gfw_hit = super::gfwlist::load_cache()
                    .and_then(|c| super::gfwlist::classify_domain(&c, &domain));
                let (status, summary) = match gfw_hit {
                    Some("proxy") => {
                        ("proxy", "SuNet 规则端口分流（GFWList 命中）→ 走代理端口")
                    }
                    Some("whitelist") => {
                        bypassed = true;
                        ("direct", "SuNet GFWList 白名单命中 → 直连")
                    }
                    _ => {
                        bypassed = true;
                        ("direct", "SuNet GFWList 未命中 → 国内/直连")
                    }
                };
                layers.push(TraceLayerView {
                    layer: "proxy".into(),
                    title: "3. 系统代理层".into(),
                    status: status.into(),
                    summary: summary.into(),
                    detail: Some(format!("本地规则 PAC：{pac_url}")),
                });
            } else {
                layers.push(TraceLayerView {
                    layer: "proxy".into(),
                    title: "3. 系统代理层".into(),
                    status: "warn".into(),
                    summary: "当前由 PAC 自动脚本接管".into(),
                    detail: st.autoconfig_url.clone(),
                });
                suggestions.push("PAC 优先级高于手动代理，具体分流由 PAC 脚本决定".into());
            }
        }
        Some(ref st) if st.enable => {
            let bypass_hit = st
                .bypass
                .split(';')
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .find(|tok| {
                    if *tok == "<local>" {
                        !domain.contains('.')
                    } else {
                        crate::os::proxy_addr::bypass_token_covers(tok, &domain)
                    }
                });
            if let Some(tok) = bypass_hit {
                bypassed = true;
                layers.push(TraceLayerView {
                    layer: "proxy".into(),
                    title: "3. 系统代理层".into(),
                    status: "direct".into(),
                    summary: format!("命中绕过规则「{tok}」→ 直连"),
                    detail: Some("不会进入 NAS / Clash 代理".into()),
                });
            } else {
                let target = st
                    .endpoints()
                    .into_iter()
                    .map(|(l, a)| format!("{l} {a}"))
                    .collect::<Vec<_>>()
                    .join(" / ");
                layers.push(TraceLayerView {
                    layer: "proxy".into(),
                    title: "3. 系统代理层".into(),
                    status: "proxy".into(),
                    summary: format!("未命中绕过 → 进入系统代理（{target}）"),
                    detail: None,
                });
            }
        }
        Some(_) => {
            bypassed = true;
            layers.push(TraceLayerView {
                layer: "proxy".into(),
                title: "3. 系统代理层".into(),
                status: "direct".into(),
                summary: "系统代理已关闭 → 本机直连".into(),
                detail: None,
            });
        }
        None => {
            layers.push(TraceLayerView {
                layer: "proxy".into(),
                title: "3. 系统代理层".into(),
                status: "warn".into(),
                summary: "无法读取系统代理状态".into(),
                detail: None,
            });
        }
    }

    // ── 第 4 层：Clash 规则与策略链 ──
    let mut matched_rule: Option<ClashRuleItem> = None;
    let mut policy_chain: Vec<String> = Vec::new();
    let mut final_delay_ms: Option<u32> = None;

    if let Ok(inst) = manager::resolve_instance(state, instance_id) {
        if let Ok(client) = manager::client_for(&inst) {
            let mode = client.get_mode().unwrap_or(super::ClashMode::Rule);
            let cache = state
                .clash
                .lock()
                .map(|rt| rt.delay_cache.clone())
                .unwrap_or_default();
            let groups = client
                .list_groups(&inst.pinned_groups, &inst.pinned_nodes, &cache)
                .unwrap_or_default();

            if bypassed {
                layers.push(TraceLayerView {
                    layer: "clash".into(),
                    title: "4. Clash 规则层".into(),
                    status: "pass".into(),
                    summary: "流量在系统层已直连，不会经过 Clash".into(),
                    detail: Some(format!("实例「{}」当前为 {} 模式", inst.name, mode.as_str())),
                });
            } else if mode == super::ClashMode::Direct {
                policy_chain.push("DIRECT".into());
                layers.push(TraceLayerView {
                    layer: "clash".into(),
                    title: "4. Clash 规则层".into(),
                    status: "direct".into(),
                    summary: format!("实例「{}」当前处于直连（direct）模式", inst.name),
                    detail: None,
                });
            } else if mode == super::ClashMode::Global {
                let (chain, delay) = resolve_chain("GLOBAL", &groups);
                policy_chain = chain;
                final_delay_ms = delay;
                layers.push(TraceLayerView {
                    layer: "clash".into(),
                    title: "4. Clash 规则层".into(),
                    status: "proxy".into(),
                    summary: format!("全局模式 → {}", policy_chain.join(" → ")),
                    detail: final_delay_ms.map(|ms| format!("当前出口节点延迟：{ms} ms")),
                });
            } else {
                match client.list_rules() {
                    Ok(rules) => {
                        let (hit, uncertain) = match_rules(&rules, &domain, &resolved_ips);
                        if let Some(r) = hit {
                            let (chain, delay) = resolve_chain(&r.proxy, &groups);
                            policy_chain = chain;
                            final_delay_ms = delay;
                            let status = if r.proxy.eq_ignore_ascii_case("DIRECT") {
                                "direct"
                            } else if r.proxy.eq_ignore_ascii_case("REJECT")
                                || r.proxy.eq_ignore_ascii_case("REJECT-DROP")
                            {
                                "warn"
                            } else {
                                "proxy"
                            };
                            let detail = if uncertain.is_empty() {
                                Some(format!(
                                    "规则：{},{} → {}",
                                    r.kind, r.payload, r.proxy
                                ))
                            } else {
                                Some(format!(
                                    "规则：{},{}（前方存在 {} 条需内核实时判定的规则：如 {}）",
                                    r.kind,
                                    r.payload,
                                    uncertain.len(),
                                    uncertain[0]
                                ))
                            };
                            matched_rule = Some(r);
                            layers.push(TraceLayerView {
                                layer: "clash".into(),
                                title: "4. Clash 规则层".into(),
                                status: status.into(),
                                summary: format!("走向：{}", policy_chain.join(" → ")),
                                detail,
                            });
                        } else {
                            layers.push(TraceLayerView {
                                layer: "clash".into(),
                                title: "4. Clash 规则层".into(),
                                status: "warn".into(),
                                summary: "未匹配到确定规则（可能命中 GEOSITE/GEOIP/RULE-SET）".into(),
                                detail: (!uncertain.is_empty())
                                    .then(|| format!("涉及 {} 条动态规则，如：{}", uncertain.len(), uncertain.into_iter().take(3).collect::<Vec<_>>().join(" / "))),
                            });
                            suggestions.push("可在「连接」页发起一次访问以查看内核实际命中的规则与出口节点".into());
                        }
                    }
                    Err(e) => {
                        layers.push(TraceLayerView {
                            layer: "clash".into(),
                            title: "4. Clash 规则层".into(),
                            status: "warn".into(),
                            summary: "无法读取 Clash 规则表".into(),
                            detail: Some(e.to_string()),
                        });
                    }
                }
            }
        } else {
            layers.push(TraceLayerView {
                layer: "clash".into(),
                title: "4. Clash 规则层".into(),
                status: "warn".into(),
                summary: "Clash Controller 配置不可用".into(),
                detail: None,
            });
        }
    } else {
        layers.push(TraceLayerView {
            layer: "clash".into(),
            title: "4. Clash 规则层".into(),
            status: "pass".into(),
            summary: "未配置 Clash 实例".into(),
            detail: None,
        });
    }

    let available_groups: Vec<String> = manager::resolve_instance(state, instance_id)
        .ok()
        .and_then(|i| manager::client_for(&i).ok())
        .and_then(|c| c.list_groups(&[], &[], &Default::default()).ok())
        .map(|gs| gs.into_iter().map(|g| g.name).collect())
        .unwrap_or_default();

    Ok(TraceReport {
        domain,
        hosts_hit,
        resolved_ips: resolved_ips.into_iter().map(|ip| ip.to_string()).collect(),
        dns_latency_ms: Some(dns_ms),
        bypassed,
        matched_rule,
        policy_chain,
        final_delay_ms,
        layers,
        suggestions,
        available_groups,
    })
}

/// 纯函数：模拟匹配 Clash 规则表（返回命中的规则 + 前置无法离线判定的规则样例）
pub fn match_rules(
    rules: &[ClashRuleItem],
    domain: &str,
    ips: &[IpAddr],
) -> (Option<ClashRuleItem>, Vec<String>) {
    let d = domain.to_ascii_lowercase();
    let mut uncertain: Vec<String> = Vec::new();
    for r in rules {
        let kind = r.kind.to_ascii_uppercase();
        let payload = r.payload.trim().to_ascii_lowercase();
        let matched = match kind.as_str() {
            "DOMAIN" => d == payload,
            "DOMAIN-SUFFIX" => {
                let suf = payload.trim_start_matches('.');
                d == suf || d.ends_with(&format!(".{suf}"))
            }
            "DOMAIN-KEYWORD" => !payload.is_empty() && d.contains(&payload),
            "IP-CIDR" | "IP-CIDR6" => ips.iter().any(|ip| ip_in_cidr(ip, r.payload.trim())),
            "MATCH" => true,
            "GEOSITE" | "GEOIP" | "RULE-SET" | "DOMAIN-REGEX" => {
                if uncertain.len() < 5 {
                    uncertain.push(format!("{},{}", r.kind, r.payload));
                }
                false
            }
            _ => false,
        };
        if matched {
            return (Some(r.clone()), uncertain);
        }
    }
    (None, uncertain)
}

/// IPv4 / IPv6 通用 CIDR 包含判定
pub fn ip_in_cidr(ip: &IpAddr, cidr: &str) -> bool {
    let Some((net, bits_s)) = cidr.split_once('/') else {
        return false;
    };
    let Ok(bits) = bits_s.trim().parse::<u32>() else {
        return false;
    };
    match (ip, net.trim().parse::<IpAddr>()) {
        (IpAddr::V4(ip4), Ok(IpAddr::V4(net4))) => {
            if bits > 32 {
                return false;
            }
            if bits == 0 {
                return true;
            }
            let mask = u32::MAX << (32 - bits);
            (u32::from(*ip4) & mask) == (u32::from(net4) & mask)
        }
        (IpAddr::V6(ip6), Ok(IpAddr::V6(net6))) => {
            if bits > 128 {
                return false;
            }
            if bits == 0 {
                return true;
            }
            let mask = u128::MAX << (128 - bits);
            (u128::from(*ip6) & mask) == (u128::from(net6) & mask)
        }
        _ => false,
    }
}

/// 沿着策略组 `now` 递归展开最终出口链（防环，最多 8 层）
pub fn resolve_chain(start: &str, groups: &[ProxyGroupView]) -> (Vec<String>, Option<u32>) {
    let mut chain = vec![start.to_string()];
    let mut cur = start.to_string();
    for _ in 0..8 {
        let Some(g) = groups.iter().find(|g| g.name == cur) else {
            break;
        };
        if g.now.is_empty() || chain.contains(&g.now) {
            break;
        }
        let next = g.now.clone();
        chain.push(next.clone());
        cur = next;
    }
    let delay = groups
        .iter()
        .flat_map(|g| g.nodes.iter())
        .find(|n| n.name == cur)
        .and_then(|n| n.delay_ms);
    (chain, delay)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_domain_rules_and_cidr_in_order() {
        let rules = vec![
            ClashRuleItem {
                kind: "DOMAIN-SUFFIX".into(),
                payload: "internal.lan".into(),
                proxy: "DIRECT".into(),
            },
            ClashRuleItem {
                kind: "DOMAIN-KEYWORD".into(),
                payload: "github".into(),
                proxy: "开发加速".into(),
            },
            ClashRuleItem {
                kind: "IP-CIDR".into(),
                payload: "100.64.0.0/10".into(),
                proxy: "DIRECT".into(),
            },
            ClashRuleItem {
                kind: "MATCH".into(),
                payload: String::new(),
                proxy: "PROXY".into(),
            },
        ];
        let (r1, _) = match_rules(&rules, "api.github.com", &[]);
        assert_eq!(r1.unwrap().proxy, "开发加速");
        let (r2, _) = match_rules(&rules, "nas.internal.lan", &[]);
        assert_eq!(r2.unwrap().proxy, "DIRECT");
        let ts_ip: IpAddr = "100.88.1.2".parse().unwrap();
        let (r3, _) = match_rules(&rules, "unlisted.box", &[ts_ip]);
        assert_eq!(r3.unwrap().proxy, "DIRECT");
        let (r4, _) = match_rules(&rules, "example.org", &[]);
        assert_eq!(r4.unwrap().kind, "MATCH");
    }

    #[test]
    fn resolves_nested_policy_chain_without_cycles() {
        let groups = vec![
            ProxyGroupView {
                name: "PROXY".into(),
                kind: "Selector".into(),
                now: "自动选择".into(),
                pinned: false,
                nodes: vec![],
            },
            ProxyGroupView {
                name: "自动选择".into(),
                kind: "URLTest".into(),
                now: "JP-01".into(),
                pinned: false,
                nodes: vec![super::super::ProxyNodeView {
                    name: "JP-01".into(),
                    kind: "Trojan".into(),
                    delay_ms: Some(42),
                    timed_out: false,
                    pinned: false,
                    udp: true,
                    history_ms: vec![42],
                }],
            },
        ];
        let (chain, delay) = resolve_chain("PROXY", &groups);
        assert_eq!(chain, vec!["PROXY", "自动选择", "JP-01"]);
        assert_eq!(delay, Some(42));
    }

    #[test]
    fn ipv6_cidr_matching_works() {
        let ula: IpAddr = "fd12:3456::1".parse().unwrap();
        let pub6: IpAddr = "2606:4700:4700::1111".parse().unwrap();
        assert!(ip_in_cidr(&ula, "fc00::/7"));
        assert!(!ip_in_cidr(&pub6, "fc00::/7"));
    }
}
