//! 可视化 Clash / Mihomo 规则覆写层（P1）
//!
//! 让普通用户不用手写 YAML Merge / JS 脚本：
//! - 一键置顶直连域名 / 自定义策略映射
//! - 一键开启内网 / Tailscale / IPv6 ULA 直连保护
//! - 产出规范的 Mihomo `prepend-rules` YAML 片段，可直接粘贴至 OpenClash / NAS 覆写，
//!   同时也是 P2 本机托管内核的配置合成输入。

use super::RulePackMeta;
use crate::config::{ClashCustomGroup, ClashOverrides, ClashProxyRule, ClashRulePackBinding};
use crate::error::{AppError, Result, E8005};

struct RulePackDef {
    id: &'static str,
    name: &'static str,
    default_target: &'static str,
    note: &'static str,
    domains: &'static [&'static str],
}

const RULE_PACK_DEFS: &[RulePackDef] = &[
    RulePackDef {
        id: "ai_core",
        name: "AI 核心服务",
        default_target: "自动选择",
        note: "OpenAI / Claude / Gemini / Cursor / Perplexity / Grok",
        domains: &[
            "openai.com",
            "chatgpt.com",
            "oaistatic.com",
            "oaiusercontent.com",
            "anthropic.com",
            "claude.ai",
            "gemini.google.com",
            "aistudio.google.com",
            "perplexity.ai",
            "cursor.sh",
            "cursor.com",
            "x.ai",
            "grok.com",
            "poe.com",
            "openrouter.ai",
        ],
    },
    RulePackDef {
        id: "streaming",
        name: "国际流媒体",
        default_target: "自动选择",
        note: "Netflix / YouTube / Disney+ / Spotify / Twitch",
        domains: &[
            "netflix.com",
            "nflxvideo.net",
            "youtube.com",
            "ytimg.com",
            "googlevideo.com",
            "disneyplus.com",
            "spotify.com",
            "twitch.tv",
            "primevideo.com",
        ],
    },
    RulePackDef {
        id: "dev",
        name: "开发者加速",
        default_target: "自动选择",
        note: "GitHub / Docker / NPM / PyPI / Crates / HuggingFace",
        domains: &[
            "github.com",
            "githubusercontent.com",
            "githubassets.com",
            "gitlab.com",
            "docker.com",
            "docker.io",
            "npmjs.org",
            "pypi.org",
            "crates.io",
            "huggingface.co",
            "stackoverflow.com",
        ],
    },
    RulePackDef {
        id: "social",
        name: "通讯与社交",
        default_target: "自动选择",
        note: "Telegram / Discord / X / Reddit",
        domains: &[
            "t.me",
            "telegram.org",
            "discord.com",
            "discordapp.com",
            "x.com",
            "twitter.com",
            "twimg.com",
            "reddit.com",
        ],
    },
    RulePackDef {
        id: "adblock",
        name: "常见广告拦截",
        default_target: "REJECT",
        note: "常见广告联盟与统计追踪域名",
        domains: &[
            "doubleclick.net",
            "googlesyndication.com",
            "googleadservices.com",
            "adnxs.com",
            "scorecardresearch.com",
            "taboola.com",
            "outbrain.com",
            "criteo.com",
        ],
    },
    RulePackDef {
        id: "china_direct",
        name: "国内常用直连",
        default_target: "DIRECT",
        note: "常见国内门户、云厂商与音视频站点",
        domains: &[
            "qq.com",
            "weixin.qq.com",
            "taobao.com",
            "jd.com",
            "alipay.com",
            "bilibili.com",
            "douyin.com",
            "baidu.com",
            "163.com",
            "zhihu.com",
        ],
    },
];

pub fn rule_pack_catalog() -> Vec<RulePackMeta> {
    RULE_PACK_DEFS
        .iter()
        .map(|d| RulePackMeta {
            id: d.id.into(),
            name: d.name.into(),
            default_target: d.default_target.into(),
            domain_count: d.domains.len(),
            sample: d.domains.iter().take(4).map(|s| (*s).to_string()).collect(),
            note: d.note.into(),
        })
        .collect()
}

/// 清洗单个域名条目（支持用户粘贴 URL 或带前后空白/通配符的写法）
pub fn normalize_domain(raw: &str) -> Result<String> {
    let mut s = raw.trim().to_ascii_lowercase();
    if let Some(rest) = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
    {
        s = rest.to_string();
    }
    if let Some((host, _)) = s.split_once(['/', '?', '#']) {
        s = host.to_string();
    }
    if let Some(rest) = s.strip_prefix("*.") {
        s = rest.to_string();
    }
    let s = s.trim_matches('.').trim();
    if let Some((host, port)) = s.rsplit_once(':') {
        if !host.contains(':') && port.chars().all(|c| c.is_ascii_digit()) {
            return normalize_domain(host);
        }
    }
    if s.is_empty() || !crate::os::proxy_addr::host_ok(s) {
        return Err(AppError::coded(E8005).with_detail(format!("域名或地址格式非法：{raw}")));
    }
    Ok(s.to_string())
}

/// 生成置顶规则清单（顺序：直连域名 → 自定义分流 → 已启用规则包 → 可选组网/私网模板）
pub fn build_rules(o: &ClashOverrides) -> Vec<String> {
    let mut rules: Vec<String> = Vec::new();
    for d in &o.direct_domains {
        let d = d.trim();
        if !d.is_empty() {
            rules.push(format!("DOMAIN-SUFFIX,{d},DIRECT"));
        }
    }
    for r in &o.proxy_rules {
        let d = r.domain.trim();
        let t = r.target.trim();
        if !d.is_empty() && !t.is_empty() {
            rules.push(format!("DOMAIN-SUFFIX,{d},{t}"));
        }
    }
    for bind in &o.rule_packs {
        if !bind.enabled {
            continue;
        }
        let Some(def) = RULE_PACK_DEFS.iter().find(|p| p.id == bind.id.trim()) else {
            continue;
        };
        let target = if bind.target.trim().is_empty() {
            def.default_target
        } else {
            bind.target.trim()
        };
        for d in def.domains {
            rules.push(format!("DOMAIN-SUFFIX,{d},{target}"));
        }
    }
    if o.bypass_tailscale {
        rules.push("IP-CIDR,100.64.0.0/10,DIRECT,no-resolve".into());
    }
    if o.bypass_private_ipv6 {
        rules.push("IP-CIDR6,fc00::/7,DIRECT,no-resolve".into());
        rules.push("IP-CIDR6,fe80::/10,DIRECT,no-resolve".into());
    }
    rules
}

/// 导出为可直接用于 Clash Verge / Mihomo / OpenClash 覆写的 YAML 片段（含自定义策略组预览）
pub fn render_yaml_snippet(o: &ClashOverrides) -> String {
    let rules = build_rules(o);
    let mut out = String::new();
    out.push_str("# 由 SuNet 可视化规则覆写生成（可粘贴到 NAS OpenClash / Mihomo 覆写中）\n");
    if !o.custom_groups.is_empty() {
        out.push_str("# --- 自定义策略组 ---\n");
        out.push_str("proxy-groups:\n");
        for g in &o.custom_groups {
            let name = g.name.trim();
            if name.is_empty() {
                continue;
            }
            let ty = normalize_group_kind(&g.kind);
            out.push_str(&format!("  - name: '{}'\n", name.replace('\'', "''")));
            out.push_str(&format!("    type: {ty}\n"));
            if ty == "url-test" || ty == "fallback" {
                out.push_str("    url: http://www.gstatic.com/generate_204\n");
                out.push_str(&format!("    interval: {}\n", g.interval_sec.clamp(60, 3600)));
            }
            if !g.filter.trim().is_empty() {
                out.push_str("    include-all: true\n");
                out.push_str(&format!(
                    "    filter: '(?i){}'\n",
                    g.filter.trim().replace('\'', "''")
                ));
            }
            if !g.dialer_proxy.trim().is_empty() {
                out.push_str(&format!(
                    "    # 二级中转参考（dialer-proxy）：{}\n",
                    g.dialer_proxy.trim()
                ));
            }
        }
        out.push('\n');
    }
    out.push_str("prepend-rules:\n");
    if rules.is_empty() {
        out.push_str("  # 暂无置顶规则\n");
    } else {
        for r in rules {
            out.push_str("  - '");
            out.push_str(&r.replace('\'', "''"));
            out.push_str("'\n");
        }
    }
    let extra = o.merge_yaml.trim();
    if !extra.is_empty() {
        out.push('\n');
        out.push_str("# --- 高级自定义补充 ---\n");
        out.push_str(extra);
        out.push('\n');
    }
    out
}

pub fn normalize_group_kind(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "url-test" | "urltest" => "url-test",
        "fallback" => "fallback",
        "load-balance" | "loadbalance" => "load-balance",
        _ => "select",
    }
}

/// 按关键词（`|` 分隔，大小写不敏感）匹配真实节点名
pub fn filter_node_names(all_nodes: &[String], raw_filter: &str) -> Vec<String> {
    let f = raw_filter.trim();
    if f.is_empty() {
        return all_nodes.to_vec();
    }
    let tokens: Vec<String> = f
        .split('|')
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    if tokens.is_empty() {
        return all_nodes.to_vec();
    }
    all_nodes
        .iter()
        .filter(|n| {
            let nl = n.to_lowercase();
            tokens.iter().any(|tk| nl.contains(tk))
        })
        .cloned()
        .collect()
}

/// 校验并归一化用户提交的覆写对象
pub fn sanitize(input: ClashOverrides) -> Result<ClashOverrides> {
    let mut direct_domains: Vec<String> = Vec::new();
    for raw in input.direct_domains {
        if raw.trim().is_empty() {
            continue;
        }
        let d = normalize_domain(&raw)?;
        if !direct_domains.contains(&d) {
            direct_domains.push(d);
        }
    }
    let mut proxy_rules: Vec<ClashProxyRule> = Vec::new();
    for raw in input.proxy_rules {
        if raw.domain.trim().is_empty() {
            continue;
        }
        let domain = normalize_domain(&raw.domain)?;
        let target = raw.target.trim().to_string();
        if target.is_empty() {
            return Err(
                AppError::coded(E8005).with_detail(format!("域名 {domain} 缺少目标策略组")),
            );
        }
        if target.contains([',', '\n', '\r']) {
            return Err(AppError::coded(E8005).with_detail("策略组名称包含非法字符"));
        }
        if let Some(slot) = proxy_rules.iter_mut().find(|r| r.domain == domain) {
            slot.target = target;
        } else {
            proxy_rules.push(ClashProxyRule { domain, target });
        }
    }
    let mut rule_packs: Vec<ClashRulePackBinding> = Vec::new();
    for raw in input.rule_packs {
        let Some(def) = RULE_PACK_DEFS.iter().find(|p| p.id == raw.id.trim()) else {
            continue;
        };
        let target = if raw.target.trim().is_empty() {
            def.default_target.to_string()
        } else {
            raw.target.trim().to_string()
        };
        if target.contains([',', '\n', '\r']) {
            return Err(AppError::coded(E8005).with_detail("规则包目标策略组包含非法字符"));
        }
        if let Some(slot) = rule_packs.iter_mut().find(|b| b.id == def.id) {
            slot.enabled = raw.enabled;
            slot.target = target;
        } else {
            rule_packs.push(ClashRulePackBinding {
                id: def.id.to_string(),
                enabled: raw.enabled,
                target,
            });
        }
    }
    let mut custom_groups: Vec<ClashCustomGroup> = Vec::new();
    for raw in input.custom_groups {
        let name = raw.name.trim().to_string();
        if name.is_empty() {
            continue;
        }
        if name.contains([',', '\n', '\r']) {
            return Err(AppError::coded(E8005).with_detail("自定义策略组名称包含非法字符"));
        }
        let dialer = raw.dialer_proxy.trim().to_string();
        if dialer.contains([',', '\n', '\r']) {
            return Err(AppError::coded(E8005).with_detail("前置中转策略组名称包含非法字符"));
        }
        let g = ClashCustomGroup {
            name: name.clone(),
            kind: normalize_group_kind(&raw.kind).to_string(),
            filter: raw.filter.trim().to_string(),
            interval_sec: if raw.interval_sec == 0 {
                300
            } else {
                raw.interval_sec.clamp(60, 3600)
            },
            dialer_proxy: dialer,
        };
        if let Some(slot) = custom_groups.iter_mut().find(|x| x.name == name) {
            *slot = g;
        } else {
            custom_groups.push(g);
        }
    }
    if input.merge_yaml.len() > 128 * 1024 {
        return Err(AppError::coded(E8005).with_detail("自定义 YAML 片段超过 128 KB 上限"));
    }
    Ok(ClashOverrides {
        direct_domains,
        proxy_rules,
        rule_packs,
        custom_groups,
        bypass_tailscale: input.bypass_tailscale,
        bypass_private_ipv6: input.bypass_private_ipv6,
        merge_yaml: input.merge_yaml,
    })
}

/// 根据现有配置，生成供系统代理绕过列表使用的追加域名清单（如 Tailscale 与内网 IPv6 段）
pub fn extra_system_bypass_tokens(o: &ClashOverrides) -> Vec<&'static str> {
    let mut out = Vec::new();
    if o.bypass_tailscale {
        out.push("100.64.*");
    }
    if o.bypass_private_ipv6 {
        out.push("fc00::/7");
        out.push("fe80::/10");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_domain_accepts_urls_and_wildcards() {
        assert_eq!(
            normalize_domain("https://GitHub.com/zhcx/SuNet?tab=1").unwrap(),
            "github.com"
        );
        assert_eq!(normalize_domain("*.nas.local:5000").unwrap(), "nas.local");
        assert!(normalize_domain("bad host name").is_err());
    }

    #[test]
    fn renders_yaml_snippet_with_templates() {
        let o = ClashOverrides {
            direct_domains: vec!["nas.home".into()],
            proxy_rules: vec![ClashProxyRule {
                domain: "github.com".into(),
                target: "开发加速".into(),
            }],
            rule_packs: vec![ClashRulePackBinding {
                id: "ai_core".into(),
                enabled: true,
                target: "AI 专线".into(),
            }],
            custom_groups: vec![ClashCustomGroup {
                name: "AI 专线".into(),
                kind: "url-test".into(),
                filter: "美|US|日本|JP".into(),
                interval_sec: 300,
                dialer_proxy: String::new(),
            }],
            bypass_tailscale: true,
            bypass_private_ipv6: true,
            merge_yaml: String::new(),
        };
        let yaml = render_yaml_snippet(&o);
        assert!(yaml.contains("DOMAIN-SUFFIX,nas.home,DIRECT"));
        assert!(yaml.contains("DOMAIN-SUFFIX,github.com,开发加速"));
        assert!(yaml.contains("DOMAIN-SUFFIX,openai.com,AI 专线"));
        assert!(yaml.contains("name: 'AI 专线'"));
        assert!(yaml.contains("IP-CIDR,100.64.0.0/10,DIRECT,no-resolve"));
        assert!(yaml.contains("IP-CIDR6,fc00::/7,DIRECT,no-resolve"));
        assert_eq!(
            filter_node_names(&["HK-01".into(), "JP-Tokyo".into(), "US-LA".into()], "日|JP|US"),
            vec!["JP-Tokyo".to_string(), "US-LA".to_string()]
        );
    }
}
