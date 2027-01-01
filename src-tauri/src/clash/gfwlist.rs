//! GFWList 规则订阅与零依赖解析器
//!
//! 特点：
//!   - 零新增依赖：内置标准 Base64 解码器，自动识别 Base64 密文与明文 AutoProxy / 域名列表
//!   - 安全拉取：公网强制 HTTPS、4 MiB 体积上限、主源失败自动切换镜像、失败绝不清零旧缓存
//!   - 双重用途：
//!       1. 生成 O(标签深度) 哈希表查询的 `FindProxyForURL` PAC 脚本（用于「规则端口 + GFWList」分流）
//!       2. 导出 Clash `DOMAIN-SUFFIX` 规则片段（供本机 Mihomo 注入或粘贴到 NAS OpenClash）

use super::{is_private_or_lan_host, parse_controller_url};
use crate::config::{ClashOverrides, GfwListConfig};
use crate::error::{AppError, Result, E8006};
use crate::paths;
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::Read;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

const MAX_GFWLIST_BYTES: u64 = 4 * 1024 * 1024;
const MAX_GFWLIST_DOMAINS: usize = 30_000;

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct GfwListCache {
    pub updated_at: String,
    pub source_url: String,
    pub proxy_domains: Vec<String>,
    pub whitelist_domains: Vec<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct GfwListPreset {
    pub id: String,
    pub name: String,
    pub url: String,
    pub mirror: String,
    pub note: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct GfwListSyncReport {
    pub config: GfwListConfig,
    pub ok: bool,
    pub used_url: String,
    pub proxy_count: usize,
    pub whitelist_count: usize,
    pub message: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct GfwListStatusView {
    pub config: GfwListConfig,
    pub presets: Vec<GfwListPreset>,
    pub cache_exists: bool,
    pub sample_proxy: Vec<String>,
    pub sample_whitelist: Vec<String>,
}

pub fn builtin_presets() -> Vec<GfwListPreset> {
    vec![
        GfwListPreset {
            id: "gfwlist-official".into(),
            name: "GFWList 官方规则（jsDelivr 加速）".into(),
            url: "https://cdn.jsdelivr.net/gh/gfwlist/gfwlist@master/gfwlist.txt".into(),
            mirror: "https://raw.githubusercontent.com/gfwlist/gfwlist/master/gfwlist.txt".into(),
            note: "标准 Base64 AutoProxy 格式，更新稳定".into(),
        },
        GfwListPreset {
            id: "gfwlist-fastly".into(),
            name: "GFWList 官方（Fastly 镜像）".into(),
            url: "https://fastly.jsdelivr.net/gh/gfwlist/gfwlist@master/gfwlist.txt".into(),
            mirror: "https://cdn.jsdelivr.net/gh/gfwlist/gfwlist@master/gfwlist.txt".into(),
            note: "适合 jsDelivr 主节点较慢的网络环境".into(),
        },
        GfwListPreset {
            id: "gfwlist-raw".into(),
            name: "GFWList GitHub 原站".into(),
            url: "https://raw.githubusercontent.com/gfwlist/gfwlist/master/gfwlist.txt".into(),
            mirror: "https://cdn.jsdelivr.net/gh/gfwlist/gfwlist@master/gfwlist.txt".into(),
            note: "直连 GitHub 源站，实时性最高".into(),
        },
    ]
}

fn http_client() -> Result<&'static Client> {
    static CLIENT: OnceLock<std::result::Result<Client, String>> = OnceLock::new();
    let cell = CLIENT.get_or_init(|| {
        Client::builder()
            .timeout(Duration::from_secs(25))
            .connect_timeout(Duration::from_secs(10))
            .pool_idle_timeout(Duration::from_secs(60))
            .user_agent("SuNet-GFWList/1.0")
            .redirect(reqwest::redirect::Policy::limited(5))
            .build()
            .map_err(|e| e.to_string())
    });
    cell.as_ref()
        .map_err(|e| AppError::internal(format!("构建 GFWList HTTP 客户端失败：{e}")))
}

fn validate_url(raw: &str, allow_lan_http: bool) -> Result<String> {
    let u = raw.trim();
    if u.is_empty() {
        return Err(AppError::coded(E8006).with_detail("GFWList 订阅地址不能为空"));
    }
    let (scheme, host, _) = parse_controller_url(u)
        .map_err(|e| AppError::coded(E8006).with_detail(e.detail.unwrap_or(e.message)))?;
    if scheme == "http" && (!allow_lan_http || !is_private_or_lan_host(&host)) {
        return Err(AppError::coded(E8006).with_detail("公网 GFWList 订阅仅允许 https:// 地址"));
    }
    Ok(u.to_string())
}

pub fn cache_path() -> PathBuf {
    paths::clash_dir().join("gfwlist.json")
}

pub fn load_cache() -> Option<GfwListCache> {
    let text = std::fs::read_to_string(cache_path()).ok()?;
    serde_json::from_str::<GfwListCache>(&text).ok()
}

pub fn save_cache(cache: &GfwListCache) -> Result<()> {
    let dir = paths::clash_dir();
    std::fs::create_dir_all(&dir)?;
    let path = cache_path();
    let tmp = dir.join(".gfwlist.json.tmp");
    let json = serde_json::to_string(cache)?;
    std::fs::write(&tmp, json.as_bytes())?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

/// 零依赖标准 Base64 解码（自动忽略空白与换行）
pub fn decode_base64(input: &str) -> Option<Vec<u8>> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' | b'-' => Some(62),
            b'/' | b'_' => Some(63),
            _ => None,
        }
    }
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    let mut pad_seen = false;
    for &b in input.as_bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            pad_seen = true;
            continue;
        }
        if pad_seen {
            return None;
        }
        let v = val(b)?;
        buf = (buf << 6) | (v as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// 若文本像 Base64 编码后的 AutoProxy 规则，则先解码再返回
pub fn maybe_decode_gfwlist(raw: &str) -> String {
    let t = raw.trim();
    if t.starts_with("[AutoProxy") || t.contains("\n||") || t.starts_with("||") || t.starts_with('!') {
        return t.to_string();
    }
    if let Some(bytes) = decode_base64(t) {
        if let Ok(decoded) = String::from_utf8(bytes) {
            if decoded.contains("[AutoProxy")
                || decoded.contains("||")
                || decoded.contains('\n')
            {
                return decoded;
            }
        }
    }
    t.to_string()
}

/// 从单条 AutoProxy / GFWList 规则提取干净的域名
fn extract_domain_token(raw: &str) -> Option<String> {
    let mut s = raw.trim().to_ascii_lowercase();
    if s.is_empty() || s.starts_with('!') || s.starts_with('#') || s.starts_with('[') {
        return None;
    }
    // 忽略正则规则 `/.../`
    if s.starts_with('/') && s.ends_with('/') {
        return None;
    }
    if let Some(rest) = s.strip_prefix("||") {
        s = rest.to_string();
    } else if let Some(rest) = s.strip_prefix('|') {
        s = rest.to_string();
    }
    if let Some(rest) = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
    {
        s = rest.to_string();
    }
    // 截取路径、查询、通配与锚点之前的主机部分
    if let Some(idx) = s.find(['/', '?', '#', '^', '$', '*']) {
        s.truncate(idx);
    }
    let s = s.trim_matches('.').trim();
    if s.is_empty() || s.contains(':') || s.contains('%') {
        return None;
    }
    // 至少包含一个点，且不含非法字符
    if !s.contains('.') || !crate::os::proxy_addr::host_ok(s) {
        return None;
    }
    Some(s.to_string())
}

/// 解析 GFWList（支持 Base64 密文或明文 AutoProxy / 纯域名清单）
pub fn parse_gfwlist(raw: &str) -> Result<(Vec<String>, Vec<String>)> {
    let decoded = maybe_decode_gfwlist(raw);
    let trimmed = decoded.trim();
    if trimmed.is_empty() {
        return Err(AppError::coded(E8006).with_detail("GFWList 内容为空"));
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("<!doctype") || lower.starts_with("<html") {
        return Err(AppError::coded(E8006).with_detail("响应为 HTML 页面，不是有效的 GFWList"));
    }

    let mut proxy_set = BTreeSet::new();
    let mut white_set = BTreeSet::new();

    for line in trimmed.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('!') || t.starts_with('#') || t.starts_with('[') {
            continue;
        }
        if let Some(rest) = t.strip_prefix("@@") {
            if let Some(d) = extract_domain_token(rest) {
                if white_set.len() < MAX_GFWLIST_DOMAINS {
                    white_set.insert(d);
                }
            }
            continue;
        }
        if let Some(d) = extract_domain_token(t) {
            if proxy_set.len() < MAX_GFWLIST_DOMAINS {
                proxy_set.insert(d);
            }
        }
    }

    // 白名单优先：同时存在于两边时从代理集剔除
    for w in &white_set {
        proxy_set.remove(w);
    }

    if proxy_set.is_empty() {
        return Err(AppError::coded(E8006).with_detail("未解析到任何有效域名规则"));
    }

    Ok((proxy_set.into_iter().collect(), white_set.into_iter().collect()))
}

fn fetch_once(url: &str, allow_lan_http: bool) -> Result<String> {
    let url = validate_url(url, allow_lan_http)?;
    let resp = http_client()?
        .get(&url)
        .send()
        .map_err(|e| AppError::coded(E8006).with_detail(format!("请求失败：{e}")))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(AppError::coded(E8006).with_detail(format!("HTTP {}", status.as_u16())));
    }
    if let Some(len) = resp.content_length() {
        if len > MAX_GFWLIST_BYTES {
            return Err(AppError::coded(E8006).with_detail(format!("GFWList 体积超限（{len} B）")));
        }
    }
    let mut body = String::new();
    resp.take(MAX_GFWLIST_BYTES + 1)
        .read_to_string(&mut body)
        .map_err(|e| AppError::coded(E8006).with_detail(format!("读取响应失败：{e}")))?;
    if body.len() as u64 > MAX_GFWLIST_BYTES {
        return Err(AppError::coded(E8006).with_detail("GFWList 体积超过 4 MB 上限"));
    }
    Ok(body)
}

/// 同步 GFWList（主源 + 镜像回退；失败保留旧缓存）
pub fn sync(cfg: &GfwListConfig) -> GfwListSyncReport {
    let mut next = cfg.clone();
    let mut last_err = None;
    let mut fetched: Option<(String, String)> = None;

    for url in [&cfg.url, &cfg.mirror] {
        if url.trim().is_empty() {
            continue;
        }
        match fetch_once(url, cfg.allow_insecure_http_lan) {
            Ok(body) => {
                fetched = Some((body, url.trim().to_string()));
                break;
            }
            Err(e) => {
                log::warn!(
                    target: "clash",
                    "GFWList 拉取失败（{}）：{e}",
                    crate::logging::redact_url(url)
                );
                last_err = Some(e);
            }
        }
    }

    let Some((raw, used_url)) = fetched else {
        let msg = last_err
            .map(|e| format!("{e}（已保留本地旧 GFWList）"))
            .unwrap_or_else(|| "主源与镜像均不可达（已保留本地旧 GFWList）".into());
        next.last_status = "failed".into();
        next.last_message = Some(msg.clone());
        return GfwListSyncReport {
            config: next,
            ok: false,
            used_url: crate::logging::redact_url(&cfg.url),
            proxy_count: cfg.proxy_count,
            whitelist_count: cfg.whitelist_count,
            message: msg,
        };
    };

    match parse_gfwlist(&raw) {
        Ok((proxy_domains, whitelist_domains)) => {
            let now = chrono::Local::now().to_rfc3339();
            let cache = GfwListCache {
                updated_at: now.clone(),
                source_url: crate::logging::redact_url(&used_url),
                proxy_domains,
                whitelist_domains,
            };
            if let Err(e) = save_cache(&cache) {
                let msg = format!("写入缓存失败：{e}");
                next.last_status = "failed".into();
                next.last_message = Some(msg.clone());
                return GfwListSyncReport {
                    config: next,
                    ok: false,
                    used_url: crate::logging::redact_url(&used_url),
                    proxy_count: cfg.proxy_count,
                    whitelist_count: cfg.whitelist_count,
                    message: msg,
                };
            }
            let p_cnt = cache.proxy_domains.len();
            let w_cnt = cache.whitelist_domains.len();
            let msg = format!("同步成功：{p_cnt} 条代理域名 / {w_cnt} 条直连白名单");
            next.last_sync = Some(now);
            next.last_status = "ok".into();
            next.last_message = Some(msg.clone());
            next.proxy_count = p_cnt;
            next.whitelist_count = w_cnt;
            log::info!(
                target: "clash",
                "GFWList 同步成功（{}）：{p_cnt} 代理 / {w_cnt} 白名单",
                crate::logging::redact_url(&used_url)
            );
            GfwListSyncReport {
                config: next,
                ok: true,
                used_url: crate::logging::redact_url(&used_url),
                proxy_count: p_cnt,
                whitelist_count: w_cnt,
                message: msg,
            }
        }
        Err(e) => {
            let msg = format!("{e}（已保留本地旧 GFWList）");
            next.last_status = "failed".into();
            next.last_message = Some(msg.clone());
            GfwListSyncReport {
                config: next,
                ok: false,
                used_url: crate::logging::redact_url(&used_url),
                proxy_count: cfg.proxy_count,
                whitelist_count: cfg.whitelist_count,
                message: msg,
            }
        }
    }
}

/// 域名后缀匹配（精确等于或子域匹配）
pub fn domain_matches_suffix(domain: &str, suffix: &str) -> bool {
    let d = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    let s = suffix.trim().trim_end_matches('.').to_ascii_lowercase();
    if d == s {
        return true;
    }
    d.strip_suffix(&s).is_some_and(|rest| rest.ends_with('.'))
}

/// 返回 `"whitelist"` | `"proxy"` | `None`
pub fn classify_domain(cache: &GfwListCache, domain: &str) -> Option<&'static str> {
    if cache
        .whitelist_domains
        .iter()
        .any(|w| domain_matches_suffix(domain, w))
    {
        return Some("whitelist");
    }
    if cache
        .proxy_domains
        .iter()
        .any(|p| domain_matches_suffix(domain, p))
    {
        return Some("proxy");
    }
    None
}

/// 导出为 Clash `DOMAIN-SUFFIX` 规则列表（白名单直连置顶）
pub fn build_clash_rules(cache: &GfwListCache, target_group: &str) -> Vec<String> {
    let target = if target_group.trim().is_empty() {
        "PROXY"
    } else {
        target_group.trim()
    };
    let mut rules = Vec::with_capacity(cache.whitelist_domains.len() + cache.proxy_domains.len());
    for d in &cache.whitelist_domains {
        rules.push(format!("DOMAIN-SUFFIX,{d},DIRECT"));
    }
    for d in &cache.proxy_domains {
        rules.push(format!("DOMAIN-SUFFIX,{d},{target}"));
    }
    rules
}

/// 导出为可直接粘贴至 OpenClash / Mihomo 覆写的 YAML 片段
pub fn render_yaml_snippet(cache: &GfwListCache, target_group: &str) -> String {
    let rules = build_clash_rules(cache, target_group);
    let mut out = String::with_capacity(rules.len() * 34 + 256);
    out.push_str("# 由 SuNet GFWList 订阅生成（可直接粘贴到 OpenClash / Mihomo 规则覆写）\n");
    out.push_str(&format!(
        "# 代理域名：{} 条 · 白名单：{} 条 · 更新时间：{}\n",
        cache.proxy_domains.len(),
        cache.whitelist_domains.len(),
        cache.updated_at
    ));
    out.push_str("rules:\n");
    for r in rules {
        out.push_str("  - '");
        out.push_str(&r.replace('\'', "''"));
        out.push_str("'\n");
    }
    out
}

fn json_string_set(domains: &[String]) -> String {
    let mut out = String::with_capacity(domains.len() * 18 + 4);
    out.push('{');
    for (i, d) in domains.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let escaped = d.replace('\\', "\\\\").replace('"', "\\\"");
        out.push('"');
        out.push_str(&escaped);
        out.push_str("\":1");
    }
    out.push('}');
    out
}

/// 生成高性能 O(标签深度) 哈希表 `FindProxyForURL` PAC 脚本
pub fn build_pac_script(
    proxy_host: &str,
    rule_port: u16,
    socks_port: u16,
    cache: Option<&GfwListCache>,
    overrides: &ClashOverrides,
) -> String {
    let host_fmt = if proxy_host.contains(':') && !proxy_host.starts_with('[') {
        format!("[{proxy_host}]")
    } else {
        proxy_host.trim().to_string()
    };
    let proxy_directive = if socks_port > 0 && socks_port != rule_port {
        format!("PROXY {host_fmt}:{rule_port}; SOCKS5 {host_fmt}:{socks_port}; DIRECT")
    } else {
        format!("PROXY {host_fmt}:{rule_port}; DIRECT")
    };

    let mut white: BTreeSet<String> = BTreeSet::new();
    let mut proxy: BTreeSet<String> = BTreeSet::new();

    if let Some(c) = cache {
        for d in &c.whitelist_domains {
            white.insert(d.to_ascii_lowercase());
        }
        for d in &c.proxy_domains {
            proxy.insert(d.to_ascii_lowercase());
        }
    }
    // 用户自定义覆写优先级高于 GFWList
    for r in &overrides.proxy_rules {
        let d = r.domain.trim().to_ascii_lowercase();
        if !d.is_empty() {
            if r.target.eq_ignore_ascii_case("DIRECT") {
                proxy.remove(&d);
                white.insert(d);
            } else {
                white.remove(&d);
                proxy.insert(d);
            }
        }
    }
    for d in &overrides.direct_domains {
        let d = d.trim().to_ascii_lowercase();
        if !d.is_empty() {
            proxy.remove(&d);
            white.insert(d);
        }
    }

    let white_vec: Vec<String> = white.into_iter().collect();
    let proxy_vec: Vec<String> = proxy.into_iter().collect();
    let tailscale_check = if overrides.bypass_tailscale {
        "  if (isInNet(host, \"100.64.0.0\", \"255.192.0.0\")) return \"DIRECT\";\n"
    } else {
        ""
    };
    let proxy_host_escaped = proxy_host.replace('\\', "\\\\").replace('"', "\\\"");

    format!(
        r#"// 由 SuNet 规则端口分流（GFWList PAC）动态生成
var SUNET_PROXY = "{proxy_directive}";
var SUNET_PROXY_HOST = "{proxy_host_escaped}";
var SUNET_DIRECT = {white_map};
var SUNET_GFW = {proxy_map};

function sunetMatch(map, host) {{
  var pos = -1;
  var cur = host;
  while (cur.length > 0) {{
    if (map[cur] === 1) return true;
    pos = cur.indexOf(".");
    if (pos < 0) break;
    cur = cur.substring(pos + 1);
  }}
  return false;
}}

function FindProxyForURL(url, host) {{
  if (!host) return "DIRECT";
  host = host.toLowerCase();
  if (isPlainHostName(host) || host === "localhost" || host === "tauri.localhost" ||
      shExpMatch(host, "*.localhost") || host === "127.0.0.1" || host === SUNET_PROXY_HOST.toLowerCase() ||
      shExpMatch(host, "*.local") || shExpMatch(host, "*.lan") || shExpMatch(host, "*.home.arpa")) {{
    return "DIRECT";
  }}
  if (isInNet(host, "127.0.0.0", "255.0.0.0") ||
      isInNet(host, "10.0.0.0", "255.0.0.0") ||
      isInNet(host, "172.16.0.0", "255.240.0.0") ||
      isInNet(host, "192.168.0.0", "255.255.0.0") ||
      isInNet(host, "169.254.0.0", "255.255.0.0")) {{
    return "DIRECT";
  }}
{tailscale_check}  if (sunetMatch(SUNET_DIRECT, host)) return "DIRECT";
  if (sunetMatch(SUNET_GFW, host)) return SUNET_PROXY;
  return "DIRECT";
}}
"#,
        proxy_directive = proxy_directive.replace('"', "\\\""),
        proxy_host_escaped = proxy_host_escaped,
        white_map = json_string_set(&white_vec),
        proxy_map = json_string_set(&proxy_vec),
        tailscale_check = tailscale_check,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_base64_and_parses_autoproxy_rules() {
        let plain = "[AutoProxy 0.2.9]\n! comment line\n||google.com\n|https://github.com/zhcx\n@@||cn.bing.com\n@@||google.com\n/regex-skip/\nexample.org\n";
        let (proxy, white) = parse_gfwlist(plain).unwrap();
        assert!(proxy.contains(&"github.com".to_string()));
        assert!(proxy.contains(&"example.org".to_string()));
        // 白名单优先，google.com 应仅出现在 white
        assert!(white.contains(&"google.com".to_string()));
        assert!(white.contains(&"cn.bing.com".to_string()));
        assert!(!proxy.contains(&"google.com".to_string()));

        // Base64 解码验证
        let b64 = "W0F1dG9Qcm94eSAwLjIuOV0KfHx5b3V0dWJlLmNvbQp8fHR3aXR0ZXIuY29tCg==";
        let (p2, w2) = parse_gfwlist(b64).unwrap();
        assert_eq!(p2, vec!["twitter.com", "youtube.com"]);
        assert!(w2.is_empty());
    }

    #[test]
    fn pac_script_uses_fast_map_and_respects_overrides() {
        let cache = GfwListCache {
            updated_at: "2026-12-30".into(),
            source_url: "https://example.com/gfwlist.txt".into(),
            proxy_domains: vec!["google.com".into(), "github.com".into()],
            whitelist_domains: vec!["cn.bing.com".into()],
        };
        let ov = ClashOverrides {
            direct_domains: vec!["github.com".into()],
            proxy_rules: vec![crate::config::ClashProxyRule {
                domain: "openai.com".into(),
                target: "AI".into(),
            }],
            bypass_tailscale: true,
            ..Default::default()
        };
        let pac = build_pac_script("192.168.1.50", 7890, 0, Some(&cache), &ov);
        assert!(pac.contains("PROXY 192.168.1.50:7890; DIRECT"));
        assert!(pac.contains("\"google.com\":1"));
        assert!(pac.contains("\"openai.com\":1"));
        // 用户 direct_domains 覆写把 github.com 挪进 DIRECT
        assert!(pac.contains("var SUNET_DIRECT = {\"cn.bing.com\":1,\"github.com\":1};"));
        assert!(pac.contains("100.64.0.0"));
    }

    #[test]
    fn classify_domain_handles_subdomains_and_whitelist() {
        let cache = GfwListCache {
            proxy_domains: vec!["google.com".into()],
            whitelist_domains: vec!["dl.google.com".into()],
            ..Default::default()
        };
        assert_eq!(classify_domain(&cache, "www.google.com"), Some("proxy"));
        assert_eq!(classify_domain(&cache, "dl.google.com"), Some("whitelist"));
        assert_eq!(classify_domain(&cache, "baidu.com"), None);
    }
}
