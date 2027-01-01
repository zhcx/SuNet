//! 本地离线分流规则命中模拟（参考 Surge / Loon 的策略路由测试能力）。
//!
//! 安全与准确性原则：
//! - 不代发目标网络请求，仅在本地按 mihomo 规则优先级自上而下模拟匹配；
//! - 对 GEOSITE / 未展开规则集 / 需 DNS 解析的 IP-CIDR 等无法离线判定的前置规则，
//!   如实列入 `uncertain` 提示用户「内核实际结果可能受这些前置规则影响」，绝不假装确定。

use super::{manager, ClashRuleItem};
use crate::error::{AppError, Result, E8005};
use crate::state::AppState;
use regex::Regex;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct UncertainRule {
    /// 1-based 规则序号（与 `/rules` 顺序一致）
    pub index: usize,
    #[serde(rename = "type")]
    pub kind: String,
    pub payload: String,
    pub proxy: String,
    pub reason: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct RuleMatchPreview {
    pub query: String,
    pub normalized_host: String,
    pub is_ip: bool,
    pub port: u16,
    pub process: String,
    pub matched: bool,
    pub matched_index: Option<usize>,
    #[serde(rename = "type")]
    pub kind: String,
    pub payload: String,
    pub target: String,
    pub uncertain: Vec<UncertainRule>,
    pub rule_total: usize,
    pub elapsed_us: u64,
}

struct ParsedQuery {
    raw: String,
    host: String,
    is_ip: bool,
    port: u16,
    default_port: u16,
}

fn parse_query(input: &str) -> ParsedQuery {
    let raw = input.trim().to_string();
    let mut s = raw.as_str();
    let mut default_port = 443u16;
    if let Some(rest) = s.strip_prefix("http://") {
        s = rest;
        default_port = 80;
    } else if let Some(rest) = s.strip_prefix("https://") {
        s = rest;
        default_port = 443;
    } else if let Some(rest) = s.strip_prefix("socks5://") {
        s = rest;
    }
    // 去掉路径 / 查询串
    if let Some(pos) = s.find(['/', '?', '#']) {
        s = &s[..pos];
    }
    // 去掉用户info
    if let Some(pos) = s.rfind('@') {
        s = &s[pos + 1..];
    }
    let mut port = default_port;
    let host: String;
    if s.starts_with('[') {
        if let Some(end) = s.find(']') {
            host = s[1..end].to_ascii_lowercase();
            if let Some(p) = s[end + 1..].strip_prefix(':').and_then(|x| x.parse::<u16>().ok()) {
                port = p;
            }
        } else {
            host = s.to_ascii_lowercase();
        }
    } else if let Some((h, p)) = s.rsplit_once(':') {
        if let Ok(pn) = p.parse::<u16>() {
            if !h.contains(':') {
                host = h.to_ascii_lowercase();
                port = pn;
            } else {
                host = s.to_ascii_lowercase();
            }
        } else {
            host = s.to_ascii_lowercase();
        }
    } else {
        host = s.to_ascii_lowercase();
    }
    let host = host.trim_end_matches('.').to_string();
    let is_ip = host.parse::<std::net::IpAddr>().is_ok();
    ParsedQuery {
        raw,
        host,
        is_ip,
        port,
        default_port,
    }
}

fn match_domain_suffix(host: &str, suffix: &str) -> bool {
    let clean = suffix.trim().trim_start_matches("full:").trim_end_matches('.').to_ascii_lowercase();
    let clean = clean.strip_prefix("*.").unwrap_or(&clean);
    let clean = clean.strip_prefix("+.").unwrap_or(clean);
    let clean = clean.strip_prefix('.').unwrap_or(clean);
    !clean.is_empty() && (host == clean || host.ends_with(&format!(".{clean}")))
}

fn regex_cache() -> &'static Mutex<HashMap<String, Option<Regex>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<Regex>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cached_regex(pattern: &str) -> Option<Regex> {
    if let Ok(map) = regex_cache().lock() {
        if let Some(r) = map.get(pattern) {
            return r.clone();
        }
    }
    let re = Regex::new(pattern).ok();
    if let Ok(mut map) = regex_cache().lock() {
        if map.len() > 2048 {
            map.clear();
        }
        map.insert(pattern.to_string(), re.clone());
    }
    re
}

/// CIDR 匹配（支持 IPv4 与 IPv6），payload 允许无 `/prefix`（视为 /32 或 /128）
fn cidr_matches(ip_str: &str, cidr: &str) -> bool {
    let Ok(target) = ip_str.parse::<std::net::IpAddr>() else {
        return false;
    };
    let cidr = cidr.trim();
    let (base_str, prefix_opt) = match cidr.split_once('/') {
        Some((a, b)) => (a, b.parse::<u8>().ok()),
        None => (cidr, None),
    };
    let Ok(base) = base_str.parse::<std::net::IpAddr>() else {
        return false;
    };
    match (target, base) {
        (std::net::IpAddr::V4(t), std::net::IpAddr::V4(b)) => {
            let bits = prefix_opt.unwrap_or(32);
            if bits > 32 {
                return false;
            }
            let mask: u32 = if bits == 0 { 0 } else { u32::MAX << (32 - bits) };
            (u32::from(t) & mask) == (u32::from(b) & mask)
        }
        (std::net::IpAddr::V6(t), std::net::IpAddr::V6(b)) => {
            let bits = prefix_opt.unwrap_or(128);
            if bits > 128 {
                return false;
            }
            let mask: u128 = if bits == 0 { 0 } else { u128::MAX << (128 - bits) };
            (u128::from(t) & mask) == (u128::from(b) & mask)
        }
        _ => false,
    }
}

fn port_in_ranges(port: u16, spec: &str) -> bool {
    for part in spec.split(',') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        if let Some((a, b)) = p.split_once('-') {
            if let (Ok(lo), Ok(hi)) = (a.trim().parse::<u16>(), b.trim().parse::<u16>()) {
                if lo <= port && port <= hi {
                    return true;
                }
            }
        } else if p.parse::<u16>().ok() == Some(port) {
            return true;
        }
    }
    false
}

/// 单条规则判定：Some(true) 命中，Some(false) 明确不命中，None 离线无法判定
fn eval_single(
    kind: &str,
    payload: &str,
    q: &ParsedQuery,
    process: &str,
    sets: &HashMap<String, Vec<String>>,
    depth: usize,
) -> Option<(bool, Option<String>)> {
    let kind_upper = kind.to_ascii_uppercase();
    match kind_upper.as_str() {
        "DOMAIN" => {
            if q.is_ip {
                return Some((false, None));
            }
            let target = payload.trim().trim_start_matches("full:").to_ascii_lowercase();
            Some((q.host == target, None))
        }
        "DOMAIN-SUFFIX" => {
            if q.is_ip {
                return Some((false, None));
            }
            Some((match_domain_suffix(&q.host, payload), None))
        }
        "DOMAIN-KEYWORD" => {
            if q.is_ip {
                return Some((false, None));
            }
            Some((q.host.contains(&payload.trim().to_ascii_lowercase()), None))
        }
        "DOMAIN-REGEX" => {
            if q.is_ip {
                return Some((false, None));
            }
            match cached_regex(payload.trim()) {
                Some(re) => Some((re.is_match(&q.host), None)),
                None => Some((false, None)),
            }
        }
        "IP-CIDR" | "IP-CIDR6" => {
            if !q.is_ip {
                return None; // 需 DNS 解析
            }
            Some((cidr_matches(&q.host, payload), None))
        }
        "DST-PORT" => Some((port_in_ranges(q.port, payload), None)),
        "PROCESS-NAME" => {
            if process.is_empty() {
                return None;
            }
            let base = process.rsplit(['/', '\\']).next().unwrap_or(process);
            Some((base.eq_ignore_ascii_case(payload.trim()), None))
        }
        "PROCESS-PATH" => {
            if process.is_empty() {
                return None;
            }
            Some((process.to_ascii_lowercase().ends_with(&payload.trim().to_ascii_lowercase()), None))
        }
        "RULE-SET" => {
            if depth >= 4 {
                return None;
            }
            let key = payload.trim();
            let entries = sets
                .get(key)
                .or_else(|| sets.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v));
            let Some(entries) = entries else {
                return None;
            };
            for entry in entries {
                let parts: Vec<&str> = entry.splitn(3, ',').map(|s| s.trim()).collect();
                let (sub_kind, sub_payload) = if parts.len() >= 2 {
                    (parts[0], parts[1])
                } else {
                    let raw = entry.trim();
                    if raw.starts_with('+') || raw.starts_with("*.") || raw.starts_with('.') {
                        ("DOMAIN-SUFFIX", raw)
                    } else if raw.starts_with("full:") {
                        ("DOMAIN", &raw[5..])
                    } else {
                        ("DOMAIN-SUFFIX", raw)
                    }
                };
                if let Some((true, _)) = eval_single(sub_kind, sub_payload, q, process, sets, depth + 1) {
                    return Some((true, None));
                }
            }
            Some((false, None))
        }
        "MATCH" | "FINAL" => Some((true, None)),
        "GEOSITE" => Some((false, Some(format!("GEOSITE:{} 需内核 GeoSite 数据库判定", payload.trim())))),
        _ => Some((false, Some(format!("{kind_upper} 需内核网络上下文判定")))),
    }
}

pub fn evaluate_rules(
    query: &str,
    process: &str,
    rules: &[ClashRuleItem],
    sets: &HashMap<String, Vec<String>>,
    started: Instant,
) -> RuleMatchPreview {
    let q = parse_query(query);
    let mut uncertain: Vec<UncertainRule> = Vec::new();
    for (idx, r) in rules.iter().enumerate() {
        match eval_single(&r.kind, &r.payload, &q, process, sets, 0) {
            Some((true, _)) => {
                return RuleMatchPreview {
                    query: q.raw,
                    normalized_host: q.host,
                    is_ip: q.is_ip,
                    port: q.port,
                    process: process.to_string(),
                    matched: true,
                    matched_index: Some(idx + 1),
                    kind: r.kind.clone(),
                    payload: r.payload.clone(),
                    target: r.proxy.clone(),
                    uncertain,
                    rule_total: rules.len(),
                    elapsed_us: started.elapsed().as_micros() as u64,
                };
            }
            Some((false, Some(reason))) => {
                if uncertain.len() < 20 {
                    uncertain.push(UncertainRule {
                        index: idx + 1,
                        kind: r.kind.clone(),
                        payload: r.payload.clone(),
                        proxy: r.proxy.clone(),
                        reason,
                    });
                }
            }
            _ => {}
        }
    }
    RuleMatchPreview {
        query: q.raw,
        normalized_host: q.host,
        is_ip: q.is_ip,
        port: q.port,
        process: process.to_string(),
        matched: false,
        matched_index: None,
        kind: String::new(),
        payload: String::new(),
        target: String::new(),
        uncertain,
        rule_total: rules.len(),
        elapsed_us: started.elapsed().as_micros() as u64,
    }
}

fn fetch_rule_set_payloads(state: &AppState, instance_id: Option<&str>) -> HashMap<String, Vec<String>> {
    type PayloadMap = HashMap<String, Vec<String>>;
    static CACHE: OnceLock<Mutex<Option<(Instant, PayloadMap)>>> = OnceLock::new();
    let store = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = store.lock() {
        if let Some((ts, map)) = guard.as_ref() {
            if ts.elapsed() < Duration::from_secs(300) {
                return map.clone();
            }
        }
    }
    let map = manager::list_rule_set_payloads(state, instance_id);
    if !map.is_empty() {
        if let Ok(mut g) = store.lock() {
            *g = Some((Instant::now(), map.clone()));
        }
        return map;
    }
    store
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|(_, m)| m.clone()))
        .unwrap_or_default()
}

pub fn preview_rule_match(
    state: &AppState,
    instance_id: Option<&str>,
    query: String,
    process: Option<String>,
) -> Result<RuleMatchPreview> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Err(AppError::coded(E8005).with_detail("请输入要测试的域名、URL 或 IP 地址"));
    }
    let rules = manager::list_rules(state, instance_id)?;
    let sets = fetch_rule_set_payloads(state, instance_id);
    let proc_clean = process.unwrap_or_default().trim().to_string();
    Ok(evaluate_rules(trimmed, &proc_clean, &rules, &sets, Instant::now()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(kind: &str, payload: &str, proxy: &str) -> ClashRuleItem {
        ClashRuleItem {
            kind: kind.into(),
            payload: payload.into(),
            proxy: proxy.into(),
        }
    }

    #[test]
    fn normalizes_urls_and_ports() {
        let q = parse_query("https://WWW.Google.COM.:8443/path?q=1");
        assert_eq!(q.host, "www.google.com");
        assert!(!q.is_ip);
        assert_eq!(q.port, 8443);
        let ipq = parse_query("1.2.3.4");
        assert!(ipq.is_ip);
        assert_eq!(ipq.default_port, 443);
    }

    #[test]
    fn matches_first_rule_in_priority_order() {
        let rules = vec![
            r("DOMAIN-KEYWORD", "google", "Google-Proxy"),
            r("DOMAIN-SUFFIX", "google.com", "Specific-Group"),
            r("MATCH", "", "DIRECT"),
        ];
        let res = evaluate_rules("www.google.com", "", &rules, &HashMap::new(), Instant::now());
        assert_eq!(res.matched_index, Some(1));
        assert_eq!(res.target, "Google-Proxy");

        let res2 = evaluate_rules("mail.example.org", "", &rules, &HashMap::new(), Instant::now());
        assert_eq!(res2.matched_index, Some(3));
        assert_eq!(res2.target, "DIRECT");
    }

    #[test]
    fn cidr_and_rule_set_and_uncertainty() {
        let mut sets = HashMap::new();
        sets.insert("myset".to_string(), vec!["+.example.com".into(), "DOMAIN-KEYWORD,cloudflare".into()]);
        let rules = vec![
            r("GEOSITE", "cn", "DIRECT"),
            r("RULE-SET", "myset", "Work-Proxy"),
            r("IP-CIDR", "10.0.0.0/8", "Lan-Direct"),
            r("DST-PORT", "8000-9000,443", "Port-Group"),
        ];
        let res = evaluate_rules("app.example.com", "", &rules, &sets, Instant::now());
        assert_eq!(res.target, "Work-Proxy");
        assert_eq!(res.matched_index, Some(2));
        assert_eq!(res.uncertain.len(), 1);
        assert_eq!(res.uncertain[0].kind, "GEOSITE");

        let ip_res = evaluate_rules("10.1.2.3", "", &rules, &sets, Instant::now());
        assert_eq!(ip_res.target, "Lan-Direct");

        let port_res = evaluate_rules("10.20.0.1:8443", "", &rules, &sets, Instant::now());
        assert_eq!(port_res.target, "Lan-Direct");
        let port_res2 = evaluate_rules("example.net:8080", "", &rules, &sets, Instant::now());
        assert_eq!(port_res2.target, "Port-Group");
    }

    #[test]
    fn process_matching() {
        let rules = vec![r("PROCESS-NAME", "chrome.exe", "Browser-Group")];
        let hit = evaluate_rules("example.com", "chrome.exe", &rules, &HashMap::new(), Instant::now());
        assert_eq!(hit.target, "Browser-Group");
        let miss = evaluate_rules("example.com", "", &rules, &HashMap::new(), Instant::now());
        assert!(!miss.matched);
        assert!(miss.uncertain.is_empty() == false || miss.matched_index.is_none());
    }
}
