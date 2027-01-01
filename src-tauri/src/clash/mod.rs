//! Clash / Mihomo 双引擎控制模块（P0：NAS / 远端控制中心 + 轻探活）
//!
//! 安全边界（与 SuNet 既有 Model C 与严格 CSP 保持一致）：
//!   1. 所有 External Controller REST / 流请求全部走 Rust 端（`.no_proxy()`），不放宽前端 CSP；
//!   2. Secret 绝不写入 `config.json` 或日志，仅通过 `clash::secrets` 存取系统凭据库；
//!   3. 默认强制 HTTPS，仅当目标属于回环/内网/组网/`.local` 且用户显式开启
//!      `allow_insecure_http_lan` 时允许 `http://`。

pub mod controller;
pub mod gfwlist;
pub mod manager;
pub mod overrides;
pub mod pac_server;
pub mod rule_match;
pub mod secrets;
pub mod subscription;
pub mod supervisor;
pub mod trace;
pub mod updater;
pub mod watcher;

use crate::error::{AppError, Result, E8005};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;

/// 代理运行模式（与 Mihomo `/configs` 的 `mode` 字段对齐）
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ClashMode {
    Rule,
    Global,
    Direct,
}

impl ClashMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ClashMode::Rule => "rule",
            ClashMode::Global => "global",
            ClashMode::Direct => "direct",
        }
    }

    pub fn from_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "global" => ClashMode::Global,
            "direct" => ClashMode::Direct,
            _ => ClashMode::Rule,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ClashVersion {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub meta: bool,
    #[serde(default)]
    pub premium: bool,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct ClashTraffic {
    pub up: u64,
    pub down: u64,
}

#[derive(Serialize, Clone, Debug)]
pub struct ProxyNodeView {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    /// 最新一次有效延迟（ms）；`None` = 未测或超时
    pub delay_ms: Option<u32>,
    /// 是否超时/不可用
    pub timed_out: bool,
    pub pinned: bool,
    pub udp: bool,
    /// 服务端最近若干次有效延迟历史（ms，升序追加，最多 8 条），用于计算抖动/稳定性
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history_ms: Vec<u32>,
}

#[derive(Serialize, Clone, Debug)]
pub struct ProxyGroupView {
    pub name: String,
    /// Selector | URLTest | Fallback | LoadBalance | Relay ...
    #[serde(rename = "type")]
    pub kind: String,
    pub now: String,
    pub pinned: bool,
    pub nodes: Vec<ProxyNodeView>,
}

#[derive(Serialize, Clone, Debug)]
pub struct ClashInstanceView {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub host: String,
    pub mixed_port: u16,
    pub http_port: u16,
    pub socks_port: u16,
    pub rule_port: u16,
    /// mixed | rule_port | gfwlist_pac
    pub routing_mode: String,
    pub controller_url: String,
    /// 是否已在系统凭据库中保存了 Secret（绝不向前端回传明文）
    pub has_secret: bool,
    pub allow_insecure_http_lan: bool,
    pub sync_system_proxy: bool,
    pub bypass: String,
    pub pinned_groups: Vec<String>,
    pub pinned_nodes: Vec<String>,
    pub is_active: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct ClashOverview {
    pub instance: ClashInstanceView,
    /// online | offline | auth_error
    pub status: String,
    pub version: Option<ClashVersion>,
    pub mode: ClashMode,
    pub groups: Vec<ProxyGroupView>,
    pub up_bytes_per_sec: u64,
    pub down_bytes_per_sec: u64,
    pub message: Option<String>,
    /// Clash 接管系统代理前保存的原代理（或当前已启用代理的方案）摘要，用于一键恢复
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev_proxy_label: Option<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct DiscoveredPort {
    pub port: u16,
    /// mixed | http | socks | controller
    pub role: String,
    pub ok: bool,
    pub needs_secret: bool,
    pub note: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct DiscoverResult {
    pub host: String,
    pub suggested_mixed_port: u16,
    pub suggested_http_port: u16,
    pub suggested_socks_port: u16,
    pub suggested_controller_url: Option<String>,
    pub controller_needs_secret: bool,
    pub ports: Vec<DiscoveredPort>,
}

#[derive(Serialize, Clone, Debug)]
pub struct DelayResult {
    pub name: String,
    pub delay_ms: Option<u32>,
    pub ok: bool,
    pub message: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct BestNodeResult {
    pub group: String,
    pub selected: String,
    pub delay_ms: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ClashRuleItem {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub payload: String,
    #[serde(default)]
    pub proxy: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct ClashConnectionItem {
    pub id: String,
    pub host: String,
    pub destination_ip: String,
    pub destination_port: String,
    pub network: String,
    pub process: String,
    pub rule: String,
    pub rule_payload: String,
    pub chains: Vec<String>,
    pub upload: u64,
    pub download: u64,
    pub start: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct ClashConnectionsSnapshot {
    pub upload_total: u64,
    pub download_total: u64,
    pub connections: Vec<ClashConnectionItem>,
}

#[derive(Serialize, Clone, Debug)]
pub struct ClashLogLine {
    #[serde(rename = "type")]
    pub level: String,
    pub payload: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct TraceLayerView {
    pub layer: String,
    pub title: String,
    /// ok | hit | pass | proxy | direct | warn
    pub status: String,
    pub summary: String,
    pub detail: Option<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct TraceReport {
    pub domain: String,
    pub hosts_hit: Option<String>,
    pub resolved_ips: Vec<String>,
    pub dns_latency_ms: Option<u128>,
    pub bypassed: bool,
    pub matched_rule: Option<ClashRuleItem>,
    pub policy_chain: Vec<String>,
    pub final_delay_ms: Option<u32>,
    pub layers: Vec<TraceLayerView>,
    pub suggestions: Vec<String>,
    pub available_groups: Vec<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct RulePackMeta {
    pub id: String,
    pub name: String,
    pub default_target: String,
    pub domain_count: usize,
    pub sample: Vec<String>,
    pub note: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct ClashProviderItem {
    pub name: String,
    /// proxy | rule
    pub kind: String,
    pub vehicle_type: String,
    pub count: usize,
    pub updated_at: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct ClashProvidersSnapshot {
    pub proxy_providers: Vec<ClashProviderItem>,
    pub rule_providers: Vec<ClashProviderItem>,
}

#[derive(Serialize, Clone, Debug)]
pub struct OverridesView {
    pub overrides: crate::config::ClashOverrides,
    pub rule_pack_catalog: Vec<RulePackMeta>,
    pub yaml_snippet: String,
    pub rule_count: usize,
}

/// 生成规范的凭据库键名（只允许安全字符）
pub fn secret_ref_for(instance_id: &str) -> String {
    let clean: String = instance_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    format!("sunet:clash:{clean}")
}

/// 从 `http(s)://host[:port][/path]` 提取 `(scheme, host, port)`，无需引入额外 url crate。
pub fn parse_controller_url(raw: &str) -> Result<(String, String, u16)> {
    let s = raw.trim().trim_end_matches('/');
    let (scheme, rest) = s
        .split_once("://")
        .ok_or_else(|| AppError::coded(E8005).with_detail("Controller 地址必须以 http:// 或 https:// 开头"))?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(
            AppError::coded(E8005).with_detail(format!("不支持的 Controller 协议：{scheme}"))
        );
    }
    // 禁止 URL 中携带 userinfo（避免凭据进入配置与日志）
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        return Err(
            AppError::coded(E8005).with_detail("Controller 地址不得包含用户名/密码，请使用 Secret 字段")
        );
    }
    if authority.is_empty() {
        return Err(AppError::coded(E8005).with_detail("Controller 地址缺少主机名"));
    }
    let default_port = if scheme == "https" { 443 } else { 9090 };
    let (host, port) = if let Some(after) = authority.strip_prefix('[') {
        let (h, tail) = after
            .split_once(']')
            .ok_or_else(|| AppError::coded(E8005).with_detail("IPv6 地址方括号未闭合"))?;
        let p = match tail.strip_prefix(':') {
            Some(ps) if !ps.is_empty() => ps
                .parse::<u16>()
                .map_err(|_| AppError::coded(E8005).with_detail("Controller 端口非法"))?,
            Some(_) => return Err(AppError::coded(E8005).with_detail("Controller 端口为空")),
            None => default_port,
        };
        (h.to_string(), p)
    } else if let Some((h, ps)) = authority.rsplit_once(':') {
        let p = ps
            .parse::<u16>()
            .map_err(|_| AppError::coded(E8005).with_detail("Controller 端口非法"))?;
        (h.to_string(), p)
    } else {
        (authority.to_string(), default_port)
    };
    if host.is_empty() || !crate::os::proxy_addr::host_ok(&host) || port == 0 {
        return Err(AppError::coded(E8005).with_detail(format!("Controller 地址非法：{s}")));
    }
    Ok((scheme, host, port))
}

/// 判断主机是否属于本机 / 局域网 / 异地组网（Tailscale/CGNAT）/ mDNS / 单标签主机名。
pub fn is_private_or_lan_host(host: &str) -> bool {
    let h = crate::os::proxy_addr::strip_brackets(host).to_ascii_lowercase();
    if h == "localhost" || h.ends_with(".local") || h.ends_with(".lan") || h.ends_with(".home.arpa")
    {
        return true;
    }
    if let Ok(ip) = h.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => {
                let o = v4.octets();
                v4.is_loopback()
                    || v4.is_private()
                    || v4.is_link_local()
                    // RFC 6598 CGNAT / Tailscale 100.64.0.0/10
                    || (o[0] == 100 && (64..=127).contains(&o[1]))
            }
            IpAddr::V6(v6) => {
                v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local()
            }
        };
    }
    // 不含点的主机名（如 `nas`、`openwrt`）视为局域网主机
    !h.is_empty() && !h.contains('.')
}

/// 校验并归一化 Controller URL：公网地址强制 HTTPS；局域网明文 HTTP 须显式放行。
pub fn validate_controller_url(raw: &str, allow_insecure_http_lan: bool) -> Result<String> {
    let (scheme, host, port) = parse_controller_url(raw)?;
    if scheme == "http" {
        if !is_private_or_lan_host(&host) {
            return Err(AppError::coded(E8005).with_detail(
                "公网 Controller 地址必须使用 https://（禁止明文传输 Secret）",
            ));
        }
        if !allow_insecure_http_lan {
            return Err(AppError::coded(E8005).with_detail(
                "使用 http:// 连接局域网 NAS Controller 时，请勾选「允许局域网 HTTP」",
            ));
        }
    }
    let formatted_host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host
    };
    Ok(format!("{scheme}://{formatted_host}:{port}"))
}

/// RFC 3986 百分比编码（用于策略组名 / 节点名 / 查询参数，完整支持中文与 Emoji）
pub fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for b in input.as_bytes() {
        let safe = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if safe {
            out.push(*b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_controller_urls_safely() {
        assert_eq!(
            validate_controller_url("http://192.168.1.50:9090/", true).unwrap(),
            "http://192.168.1.50:9090"
        );
        assert_eq!(
            validate_controller_url("http://nas.local:9090", true).unwrap(),
            "http://nas.local:9090"
        );
        assert_eq!(
            validate_controller_url("http://[::1]:9090", true).unwrap(),
            "http://[::1]:9090"
        );
        assert_eq!(
            validate_controller_url("https://clash.example.com", false).unwrap(),
            "https://clash.example.com:443"
        );
        // 局域网未显式勾选时拒绝明文 HTTP
        assert!(validate_controller_url("http://192.168.1.50:9090", false).is_err());
        // 公网明文 HTTP 即使勾选也拒绝
        assert!(validate_controller_url("http://clash.example.com:9090", true).is_err());
        // 禁止 URL 内嵌 userinfo
        assert!(validate_controller_url("https://user:pass@clash.example.com", false).is_err());
    }

    #[test]
    fn private_and_tailscale_hosts_detected() {
        assert!(is_private_or_lan_host("127.0.0.1"));
        assert!(is_private_or_lan_host("192.168.31.10"));
        assert!(is_private_or_lan_host("10.0.0.5"));
        assert!(is_private_or_lan_host("100.100.1.2")); // Tailscale CGNAT
        assert!(is_private_or_lan_host("nas.local"));
        assert!(is_private_or_lan_host("openwrt"));
        assert!(is_private_or_lan_host("[::1]"));
        assert!(is_private_or_lan_host("fd00::1"));
        assert!(!is_private_or_lan_host("8.8.8.8"));
        assert!(!is_private_or_lan_host("proxy.example.com"));
    }

    #[test]
    fn percent_encode_handles_cjk_emoji_and_spaces() {
        assert_eq!(percent_encode("PROXY"), "PROXY");
        assert_eq!(percent_encode("a b/c"), "a%20b%2Fc");
        assert_eq!(percent_encode("开发"), "%E5%BC%80%E5%8F%91");
    }
}
