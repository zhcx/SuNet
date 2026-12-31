//! Clash / Mihomo 订阅安全中心（P2）
//!
//! 安全基线（继承 `subscribe.rs`）：
//!   - 公网强制 HTTPS，局域网 HTTP 须显式勾选 `allow_insecure_http_lan`
//!   - 响应体上限 16 MiB，主源失败自动切换镜像；失败绝不清零或覆盖上一份可用订阅
//!   - 日志中强制脱敏 URL 查询参数（保护订阅 token）
//!   - 解析 `Subscription-Userinfo` 流量/到期头、检测风险项（`0.0.0.0` / `allow-lan`）
//!   - 每次更新自动留快照（最多保留 5 份），支持一键回退

use super::{is_private_or_lan_host, overrides, parse_controller_url};
use crate::config::{ClashOverrides, ClashSubscription, ClashUserInfo};
use crate::error::{AppError, Result, E8005, E8006};
use crate::paths;
use reqwest::blocking::Client;
use serde::Serialize;
use std::io::Read;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

const MAX_SUB_BYTES: u64 = 16 * 1024 * 1024;
const KEEP_SNAPSHOTS: usize = 5;

#[derive(Serialize, Clone, Debug)]
pub struct ClashSyncReport {
    pub subscription: ClashSubscription,
    pub ok: bool,
    pub used_url: String,
    pub prev_proxy_count: usize,
    pub prev_rule_count: usize,
    pub message: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct SubSnapshotItem {
    pub id: String,
    pub file_name: String,
    pub bytes: u64,
    pub created_at: String,
}

fn http_client() -> Result<&'static Client> {
    static CLIENT: OnceLock<std::result::Result<Client, String>> = OnceLock::new();
    let cell = CLIENT.get_or_init(|| {
        Client::builder()
            .timeout(Duration::from_secs(25))
            .connect_timeout(Duration::from_secs(10))
            .pool_idle_timeout(Duration::from_secs(60))
            .user_agent("clash.meta/v1.18.0 SuNet/0.0.9")
            .redirect(reqwest::redirect::Policy::limited(5))
            .build()
            .map_err(|e| e.to_string())
    });
    cell.as_ref()
        .map_err(|e| AppError::internal(format!("构建订阅 HTTP 客户端失败：{e}")))
}

fn validate_sub_url(raw: &str, allow_lan_http: bool) -> Result<String> {
    let u = raw.trim();
    if u.is_empty() {
        return Err(AppError::coded(E8006).with_detail("订阅地址不能为空"));
    }
    let (scheme, host, _) = parse_controller_url(u)
        .map_err(|e| AppError::coded(E8006).with_detail(e.detail.unwrap_or(e.message)))?;
    if scheme == "http" && (!allow_lan_http || !is_private_or_lan_host(&host)) {
        return Err(AppError::coded(E8006).with_detail("公网订阅仅允许 https:// 地址"));
    }
    Ok(u.to_string())
}

/// 解析 `Subscription-Userinfo: upload=123; download=456; total=789; expire=1700000000`
pub fn parse_userinfo(header: &str) -> Option<ClashUserInfo> {
    let mut info = ClashUserInfo::default();
    let mut hit = false;
    for part in header.split(';') {
        let Some((k, v)) = part.trim().split_once('=') else {
            continue;
        };
        let Ok(num) = v.trim().parse::<u64>() else {
            continue;
        };
        match k.trim().to_ascii_lowercase().as_str() {
            "upload" => {
                info.upload = num;
                hit = true;
            }
            "download" => {
                info.download = num;
                hit = true;
            }
            "total" => {
                info.total = num;
                hit = true;
            }
            "expire" => {
                info.expire = num;
                hit = true;
            }
            _ => {}
        }
    }
    hit.then_some(info)
}

/// 规范化订阅内容：去除 UTF-8 BOM；若为 Base64 编码的 Clash YAML 则自动解码
fn normalize_yaml_input(raw: &str) -> String {
    let trimmed = raw.trim_start_matches('\u{feff}').trim();
    if trimmed.contains("proxies:") || trimmed.contains("proxy-providers:") {
        return trimmed.to_string();
    }
    if let Some(bytes) = super::gfwlist::decode_base64(trimmed) {
        if let Ok(decoded) = String::from_utf8(bytes) {
            let d = decoded.trim_start_matches('\u{feff}').trim();
            if d.contains("proxies:") || d.contains("proxy-providers:") {
                return d.to_string();
            }
            if d.contains("vmess://")
                || d.contains("vless://")
                || d.contains("trojan://")
                || d.contains("ss://")
                || d.contains("hysteria2://")
            {
                return "__SUNET_URI_LIST__".into();
            }
        }
    }
    trimmed.to_string()
}

/// 剥离 YAML 标量值外层引号并反转义
fn unquote_yaml_scalar(s: &str) -> String {
    let t = s.trim();
    if let Some(inner) = t.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')) {
        return inner.replace("''", "'");
    }
    if let Some(inner) = t.strip_prefix('"').and_then(|x| x.strip_suffix('"')) {
        return inner.replace("\\\"", "\"").replace("\\\\", "\\");
    }
    t.to_string()
}

fn yaml_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// 从 YAML 顶层 `proxies:` 节提取全部真实服务器名称（同时支持 flow `{ name: ... }` 与 block `name: ...` 写法）
pub fn extract_proxy_names(raw: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut in_proxies = false;
    let mut push_name = |raw_name: &str| {
        let n = unquote_yaml_scalar(raw_name).trim().to_string();
        if !n.is_empty() && seen.insert(n.clone()) {
            names.push(n);
        }
    };

    for line in raw.trim_start_matches('\u{feff}').lines() {
        let stripped = line.trim_end_matches('\r');
        let t = stripped.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let is_top_key = !stripped.starts_with(' ') && !stripped.starts_with('\t');
        if is_top_key {
            if let Some((k, _)) = t.split_once(':') {
                in_proxies = k.trim().eq_ignore_ascii_case("proxies");
                continue;
            }
            in_proxies = false;
            continue;
        }
        if !in_proxies {
            continue;
        }
        // flow 写法：- { name: "US-01", type: ss, ... } 或 - {name: 'US-01', ...}
        if let Some(after_dash) = t.strip_prefix('-') {
            let item = after_dash.trim();
            if item.starts_with('{') {
                if let Some(n) = extract_flow_field(item, "name") {
                    push_name(&n);
                }
                continue;
            }
            if let Some(val) = item.strip_prefix("name:") {
                push_name(val);
                continue;
            }
        }
        // block 写法：    name: US-01
        if let Some(val) = t.strip_prefix("name:") {
            // 排除嵌套对象里的 `name:`（如 opts/headers 内部通常缩进较深且很少叫 name，仅取非空值）
            let indent = stripped.len() - stripped.trim_start().len();
            if indent <= 6 {
                push_name(val);
            }
        }
    }
    names
}

/// 从 YAML flow mapping（如 `{ name: "a, b", type: vless }`）安全读取指定键的标量值
fn extract_flow_field(flow: &str, key: &str) -> Option<String> {
    let body = flow.trim().strip_prefix('{')?;
    let body = body.rsplit_once('}').map(|(a, _)| a).unwrap_or(body);
    let mut i = 0usize;
    let bytes = body.as_bytes();
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1;
        }
        let k_start = i;
        while i < bytes.len() && bytes[i] != b':' && bytes[i] != b',' {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b':' {
            continue;
        }
        let k = body[k_start..i].trim();
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let v_start = i;
        if i < bytes.len() && (bytes[i] == b'\'' || bytes[i] == b'"') {
            let quote = bytes[i];
            i += 1;
            while i < bytes.len() {
                if quote == b'"' && bytes[i] == b'\\' {
                    i = (i + 2).min(bytes.len());
                    continue;
                }
                if quote == b'\'' && bytes[i] == b'\'' && i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
        } else {
            let mut depth = 0i32;
            while i < bytes.len() {
                match bytes[i] {
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        if depth == 0 {
                            break;
                        }
                        depth -= 1;
                    }
                    b',' if depth == 0 => break,
                    _ => {}
                }
                i += 1;
            }
        }
        let raw_val = body[v_start..i].trim();
        if k.eq_ignore_ascii_case(key) {
            return Some(unquote_yaml_scalar(raw_val));
        }
    }
    None
}

#[derive(Default)]
struct ProxyGroupMeta {
    has_section: bool,
    item_indent: String,
    names: Vec<String>,
    has_url_test: bool,
    first_select: Option<String>,
}

/// 扫描顶层 `proxy-groups:` 节：识别已有策略组名、是否存在 `url-test`、以及缩进风格
fn scan_proxy_groups(raw: &str) -> ProxyGroupMeta {
    let mut meta = ProxyGroupMeta {
        item_indent: "  ".into(),
        ..Default::default()
    };
    let mut in_groups = false;
    let mut current_name: Option<String> = None;
    let mut saw_indent = false;

    for line in raw.trim_start_matches('\u{feff}').lines() {
        let stripped = line.trim_end_matches('\r');
        let t = stripped.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let is_top_key = !stripped.starts_with(' ') && !stripped.starts_with('\t');
        if is_top_key {
            if let Some((k, val)) = t.split_once(':') {
                if k.trim().eq_ignore_ascii_case("proxy-groups") {
                    meta.has_section = !val.trim().starts_with('[');
                    in_groups = true;
                    continue;
                }
            }
            in_groups = false;
            continue;
        }
        if !in_groups {
            continue;
        }
        if let Some(after_dash) = t.strip_prefix('-') {
            if !saw_indent {
                let indent_len = stripped.len() - stripped.trim_start().len();
                meta.item_indent = " ".repeat(indent_len);
                saw_indent = true;
            }
            let item = after_dash.trim();
            if item.starts_with('{') {
                let n = extract_flow_field(item, "name").unwrap_or_default();
                let ty = extract_flow_field(item, "type").unwrap_or_default();
                if !n.is_empty() {
                    if ty.eq_ignore_ascii_case("url-test") {
                        meta.has_url_test = true;
                    }
                    if ty.eq_ignore_ascii_case("select") && meta.first_select.is_none() {
                        meta.first_select = Some(n.clone());
                    }
                    meta.names.push(n);
                }
                current_name = None;
                continue;
            }
            if let Some(val) = item.strip_prefix("name:") {
                let n = unquote_yaml_scalar(val);
                if !n.is_empty() {
                    meta.names.push(n.clone());
                    current_name = Some(n);
                }
                continue;
            }
        }
        if let Some(val) = t.strip_prefix("name:") {
            let n = unquote_yaml_scalar(val);
            if !n.is_empty() && !meta.names.contains(&n) {
                meta.names.push(n.clone());
                current_name = Some(n);
            }
        } else if let Some(val) = t.strip_prefix("type:") {
            let ty = unquote_yaml_scalar(val);
            if ty.eq_ignore_ascii_case("url-test") {
                meta.has_url_test = true;
            } else if ty.eq_ignore_ascii_case("select") && meta.first_select.is_none() {
                meta.first_select = current_name.clone();
            }
        }
    }
    meta
}

/// 轻量扫描 Clash YAML（零依赖）：统计 `proxies`/`rules` 条目数并识别高风险项
pub fn inspect_yaml(yaml: &str) -> Result<(usize, usize, Vec<String>)> {
    let normalized = normalize_yaml_input(yaml);
    if normalized == "__SUNET_URI_LIST__" {
        return Err(AppError::coded(E8006).with_detail(
            "检测到 V2Ray/Base64 节点链接订阅（非 Clash YAML），请在机场获取 Clash/Mihomo 格式订阅链接（通常带 ?flag=clash 或使用订阅转换）",
        ));
    }
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        return Err(AppError::coded(E8006).with_detail("订阅响应为空"));
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("<!doctype") || lower.starts_with("<html") {
        return Err(AppError::coded(E8006).with_detail("响应为 HTML 页面，不是有效的 Clash YAML 配置"));
    }
    let mut section = "";
    let mut proxy_count = 0usize;
    let mut rule_count = 0usize;
    let mut warnings: Vec<String> = Vec::new();
    for raw in trimmed.lines() {
        let line = raw.trim_end_matches('\r');
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        // 顶层键（无前导缩进）
        if !line.starts_with(' ') && !line.starts_with('\t') {
            if let Some((key, val)) = t.split_once(':') {
                let k = key.trim().to_ascii_lowercase();
                let v = val.trim().to_ascii_lowercase();
                section = match k.as_str() {
                    "proxies" => "proxies",
                    "rules" => "rules",
                    _ => "",
                };
                if k == "allow-lan" && v == "true" {
                    warnings.push("订阅启用了 allow-lan: true（本机运行时会被 SuNet 强制覆写为安全值）".into());
                } else if k == "bind-address" && (v.contains("0.0.0.0") || v == "'*'" || v == "\"*\"") {
                    warnings.push("订阅设置了 bind-address: 0.0.0.0".into());
                } else if k == "external-controller" && v.contains("0.0.0.0") {
                    warnings.push("订阅将 external-controller 暴露到 0.0.0.0（本机运行时会被强制改回 127.0.0.1）".into());
                }
            }
            continue;
        }
        if t.starts_with("- ") || t == "-" {
            match section {
                "proxies" => proxy_count += 1,
                "rules" => rule_count += 1,
                _ => {}
            }
        }
    }
    if proxy_count == 0 {
        let extracted = extract_proxy_names(trimmed);
        if !extracted.is_empty() {
            proxy_count = extracted.len();
        }
    }
    if proxy_count == 0 && !trimmed.contains("proxy-providers:") {
        return Err(
            AppError::coded(E8006).with_detail("未检测到 proxies 或 proxy-providers，请确认是 Clash YAML 订阅"),
        );
    }
    Ok((proxy_count, rule_count, warnings))
}

fn fetch_once(url: &str, allow_lan_http: bool) -> Result<(String, Option<ClashUserInfo>)> {
    let url = validate_sub_url(url, allow_lan_http)?;
    let resp = http_client()?
        .get(&url)
        .send()
        .map_err(|e| AppError::coded(E8006).with_detail(format!("请求失败：{e}")))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(AppError::coded(E8006).with_detail(format!("HTTP {}", status.as_u16())));
    }
    if let Some(len) = resp.content_length() {
        if len > MAX_SUB_BYTES {
            return Err(AppError::coded(E8006).with_detail(format!("订阅体积超过 16 MB 上限（{len} B）")));
        }
    }
    let userinfo = resp
        .headers()
        .get("subscription-userinfo")
        .and_then(|v| v.to_str().ok())
        .and_then(parse_userinfo);
    let mut body = String::new();
    let mut limited = resp.take(MAX_SUB_BYTES + 1);
    limited
        .read_to_string(&mut body)
        .map_err(|e| AppError::coded(E8006).with_detail(format!("读取响应失败：{e}")))?;
    if body.len() as u64 > MAX_SUB_BYTES {
        return Err(AppError::coded(E8006).with_detail("订阅体积超过 16 MB 上限"));
    }
    Ok((body, userinfo))
}

pub fn profile_file_path(sub_id: &str) -> PathBuf {
    let safe: String = sub_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    paths::clash_profiles_dir().join(format!("{safe}.yaml"))
}

fn snapshots_dir_for(sub_id: &str) -> PathBuf {
    let safe: String = sub_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    paths::clash_profiles_dir().join(format!("{safe}.snapshots"))
}

fn write_with_snapshot(sub_id: &str, yaml: &str) -> Result<()> {
    let dir = paths::clash_profiles_dir();
    std::fs::create_dir_all(&dir)?;
    let path = profile_file_path(sub_id);
    if path.exists() {
        let snap_dir = snapshots_dir_for(sub_id);
        std::fs::create_dir_all(&snap_dir)?;
        let ts = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
        let snap_path = snap_dir.join(format!("{ts}.yaml"));
        let _ = std::fs::copy(&path, &snap_path);
        // 清理超量旧快照
        if let Ok(rd) = std::fs::read_dir(&snap_dir) {
            let mut files: Vec<PathBuf> = rd
                .filter_map(|e| e.ok().map(|x| x.path()))
                .filter(|p| p.extension().is_some_and(|ext| ext == "yaml"))
                .collect();
            files.sort();
            while files.len() > KEEP_SNAPSHOTS {
                let oldest = files.remove(0);
                let _ = std::fs::remove_file(oldest);
            }
        }
    }
    let tmp = dir.join(format!(".{sub_id}.tmp"));
    std::fs::write(&tmp, yaml.as_bytes())?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

pub fn list_snapshots(sub_id: &str) -> Vec<SubSnapshotItem> {
    let snap_dir = snapshots_dir_for(sub_id);
    let Ok(rd) = std::fs::read_dir(&snap_dir) else {
        return Vec::new();
    };
    let mut out: Vec<SubSnapshotItem> = rd
        .filter_map(|e| e.ok())
        .filter_map(|entry| {
            let p = entry.path();
            if p.extension().and_then(|s| s.to_str()) != Some("yaml") {
                return None;
            }
            let file_name = p.file_name()?.to_string_lossy().to_string();
            let id = p.file_stem()?.to_string_lossy().to_string();
            let bytes = entry.metadata().ok()?.len();
            Some(SubSnapshotItem {
                id: id.clone(),
                file_name,
                bytes,
                created_at: id,
            })
        })
        .collect();
    out.sort_by(|a, b| b.id.cmp(&a.id));
    out
}

pub fn restore_snapshot(sub_id: &str, snap_id: &str) -> Result<(usize, usize, Vec<String>)> {
    let safe_snap: String = snap_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    let snap_path = snapshots_dir_for(sub_id).join(format!("{safe_snap}.yaml"));
    if !snap_path.exists() {
        return Err(AppError::coded(E8006).with_detail("快照文件不存在"));
    }
    let yaml = std::fs::read_to_string(&snap_path)?;
    let (proxy_count, rule_count, warnings) = inspect_yaml(&yaml)?;
    write_with_snapshot(sub_id, &yaml)?;
    Ok((proxy_count, rule_count, warnings))
}

/// 同步单个订阅（主源 + 镜像回退；失败保留旧文件）
pub fn sync_subscription(sub: &ClashSubscription) -> ClashSyncReport {
    let prev_proxy_count = sub.proxy_count;
    let prev_rule_count = sub.rule_count;
    let mut updated = sub.clone();
    let mut last_err = None;
    let mut ok_pair: Option<(String, Option<ClashUserInfo>, String)> = None;

    for url in [&sub.url, &sub.mirror] {
        if url.trim().is_empty() {
            continue;
        }
        match fetch_once(url, sub.allow_insecure_http_lan) {
            Ok((body, info)) => {
                ok_pair = Some((body, info, url.clone()));
                break;
            }
            Err(e) => {
                log::warn!(
                    target: "clash",
                    "订阅「{}」拉取失败（{}）：{e}",
                    sub.name,
                    crate::logging::redact_url(url)
                );
                last_err = Some(e);
            }
        }
    }

    let Some((yaml, userinfo, used_url)) = ok_pair else {
        updated.last_status = "failed".into();
        let msg = last_err
            .map(|e| format!("{e}（已保留本地旧订阅）"))
            .unwrap_or_else(|| "主源与镜像均不可达（已保留本地旧订阅）".into());
        updated.last_message = Some(msg.clone());
        return ClashSyncReport {
            subscription: updated,
            ok: false,
            used_url: crate::logging::redact_url(&sub.url),
            prev_proxy_count,
            prev_rule_count,
            message: msg,
        };
    };

    let normalized_yaml = normalize_yaml_input(&yaml);
    match inspect_yaml(&normalized_yaml).and_then(|res| {
        write_with_snapshot(&sub.id, &normalized_yaml)?;
        Ok(res)
    }) {
        Ok((proxy_count, rule_count, warnings)) => {
            updated.last_status = "ok".into();
            updated.last_sync = Some(chrono::Local::now().to_rfc3339());
            updated.proxy_count = proxy_count;
            updated.rule_count = rule_count;
            updated.warnings = warnings;
            if userinfo.is_some() {
                updated.userinfo = userinfo;
            }
            let msg = format!("同步成功：{proxy_count} 个节点 / {rule_count} 条规则");
            updated.last_message = Some(msg.clone());
            log::info!(
                target: "clash",
                "订阅「{}」同步成功（{}）：{proxy_count} 节点 / {rule_count} 规则",
                sub.name,
                crate::logging::redact_url(&used_url)
            );
            ClashSyncReport {
                subscription: updated,
                ok: true,
                used_url: crate::logging::redact_url(&used_url),
                prev_proxy_count,
                prev_rule_count,
                message: msg,
            }
        }
        Err(e) => {
            updated.last_status = "failed".into();
            let msg = format!("{e}（已保留本地旧订阅）");
            updated.last_message = Some(msg.clone());
            ClashSyncReport {
                subscription: updated,
                ok: false,
                used_url: crate::logging::redact_url(&used_url),
                prev_proxy_count,
                prev_rule_count,
                message: msg,
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct RuntimeComposeOptions<'a> {
    pub mixed_port: u16,
    pub controller_port: u16,
    pub secret: Option<&'a str>,
    pub enable_tun: bool,
    pub tun_stack: &'a str,
    pub dns_leak_guard: bool,
    pub enable_ipv6: bool,
    pub allow_lan: bool,
    pub sniffer_enabled: bool,
    pub unified_delay: bool,
    pub extra_rules: Vec<String>,
}

/// 扫描顶层 `rules:` 节首个列表项的缩进宽度，确保注入前置规则时与订阅原始缩进（0 / 2 / 4 空格）完全一致
fn scan_rules_indent(raw: &str) -> String {
    let mut in_rules = false;
    for line in raw.trim_start_matches('\u{feff}').lines() {
        let stripped = line.trim_end_matches('\r');
        let t = stripped.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let is_top_key = !stripped.starts_with(' ') && !stripped.starts_with('\t');
        if is_top_key {
            if let Some((k, _)) = t.split_once(':') {
                if k.trim().eq_ignore_ascii_case("rules") {
                    in_rules = true;
                    continue;
                }
            }
            if in_rules {
                break;
            }
            continue;
        }
        if in_rules && (t.starts_with("- ") || t == "-") {
            let indent_len = stripped.len() - stripped.trim_start().len();
            return " ".repeat(indent_len);
        }
    }
    "  ".into()
}

/// 识别机场订阅常见的状态提示假节点（如「剩余流量：...」「套餐到期：...」），避免被选为默认出口
fn is_info_banner_node(name: &str) -> bool {
    let lower = name.to_lowercase();
    const PATTERNS: &[&str] = &[
        "剩余流量",
        "距离下次重置",
        "套餐到期",
        "到期时间",
        "过期时间",
        "流量重置",
        "官网",
        "最新地址",
        "电报群",
        "traffic left",
        "expire",
    ];
    PATTERNS.iter().any(|p| lower.contains(p))
}

/// 生成供三层合成使用的运行时 YAML 字符串（纯函数，便于单测）
///
/// 关键保障：
///   - 去除 UTF-8 BOM、剥离冲突的顶层监听/mode/TUN/DNS 字段
///   - 自动对齐 `proxy-groups:` 与 `rules:` 的原始列表缩进（兼容 0/2/4 空格订阅）
///   - 若订阅包含真实节点且缺少 `url-test` 自动测速组，自动注入「自动选择」组（含全部服务器）
///   - 若订阅包含真实节点且缺少汇总「全部服务器」组，自动注入「全部服务器」组（方便一眼看全并手选/测速）
///   - 若订阅完全缺少 `proxy-groups:`，自动合成「节点选择」+「自动选择」
///   - 自动修正附加规则（如 GFWList）里不存在的目标策略组名，避免 `mihomo -t` 校验失败
pub fn render_runtime_yaml(raw: &str, ov: &ClashOverrides, opt: &RuntimeComposeOptions<'_>) -> String {
    let clean_raw = raw.trim_start_matches('\u{feff}');
    let proxy_names = extract_proxy_names(clean_raw);
    let real_proxy_names: Vec<String> = proxy_names
        .iter()
        .filter(|n| !is_info_banner_node(n))
        .cloned()
        .collect();
    let usable_proxies: &[String] = if real_proxy_names.is_empty() {
        &proxy_names
    } else {
        &real_proxy_names
    };
    let pg_meta = scan_proxy_groups(clean_raw);
    let rules_indent = scan_rules_indent(clean_raw);
    let raw_has_dns = clean_raw.lines().any(|l| {
        let t = l.trim();
        !l.starts_with(' ')
            && !l.starts_with('\t')
            && !t.starts_with('#')
            && t.split_once(':')
                .is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case("dns"))
    });
    // 订阅已自带 dns: 段（通常含可用的 proxy-server-nameserver 与国内 DoH）时优先保留，
    // 仅在缺失 dns: 段时才合成安全的内置 Fake-IP + 国内 DoH + proxy-server-nameserver。
    let synthesize_dns = opt.dns_leak_guard && !raw_has_dns;

    let need_auto_group = !proxy_names.is_empty()
        && !pg_meta.has_url_test
        && !pg_meta.names.iter().any(|n| n == "自动选择");
    let need_all_group = !proxy_names.is_empty()
        && pg_meta.has_section
        && !pg_meta.names.iter().any(|n| n == "全部服务器");
    let need_select_group = !proxy_names.is_empty() && !pg_meta.has_section;

    let custom_groups_to_inject: Vec<&crate::config::ClashCustomGroup> = ov
        .custom_groups
        .iter()
        .filter(|g| !g.name.trim().is_empty() && !pg_meta.names.iter().any(|n| n == g.name.trim()))
        .collect();
    let need_any_group =
        need_auto_group || need_all_group || need_select_group || !custom_groups_to_inject.is_empty();

    let fallback_target = if let Some(sel) = pg_meta.first_select.as_deref() {
        sel.to_string()
    } else if need_select_group {
        "节点选择".to_string()
    } else if let Some(first) = pg_meta.names.first() {
        first.clone()
    } else if need_auto_group {
        "自动选择".to_string()
    } else {
        "DIRECT".to_string()
    };

    // 检查有效策略组集合，避免 extra_rules / 规则包里的 target（例如默认 PROXY）在订阅里不存在而触发 mihomo -t 报错
    let mut known_groups: std::collections::HashSet<String> = pg_meta
        .names
        .iter()
        .map(|s| s.to_string())
        .collect();
    for builtin in ["DIRECT", "REJECT", "REJECT-DROP", "PASS", "COMPATIBLE"] {
        known_groups.insert(builtin.into());
    }
    if need_auto_group {
        known_groups.insert("自动选择".into());
    }
    if need_all_group {
        known_groups.insert("全部服务器".into());
    }
    if need_select_group {
        known_groups.insert("节点选择".into());
    }
    for cg in &custom_groups_to_inject {
        known_groups.insert(cg.name.trim().to_string());
    }

    let rewrite_rule_target = |rule: &str| -> String {
        let parts: Vec<&str> = rule.split(',').collect();
        if parts.len() >= 3 {
            let target_idx = if parts.len() >= 4
                && parts.last().is_some_and(|x| x.trim().eq_ignore_ascii_case("no-resolve"))
            {
                parts.len() - 2
            } else {
                parts.len() - 1
            };
            let target = parts[target_idx].trim();
            if !known_groups.contains(target) && !proxy_names.iter().any(|p| p == target) {
                let mut fixed: Vec<String> = parts.iter().map(|s| s.to_string()).collect();
                fixed[target_idx] = fallback_target.clone();
                return fixed.join(",");
            }
        }
        rule.to_string()
    };

    let prepend = {
        let mut p: Vec<String> = overrides::build_rules(ov)
            .into_iter()
            .map(|r| rewrite_rule_target(&r))
            .collect();
        for r in &opt.extra_rules {
            p.push(rewrite_rule_target(r));
        }
        p
    };

    let format_injected_groups = |indent: &str| -> String {
        let inner = format!("{indent}  ");
        let item_in = format!("{inner}  ");
        let mut buf = String::new();
        if need_select_group {
            buf.push_str(&format!("{indent}- name: 节点选择\n"));
            buf.push_str(&format!("{inner}type: select\n"));
            buf.push_str(&format!("{inner}proxies:\n"));
            if need_auto_group {
                buf.push_str(&format!("{item_in}- '自动选择'\n"));
            }
            buf.push_str(&format!("{item_in}- DIRECT\n"));
            for p in usable_proxies {
                buf.push_str(&format!("{item_in}- {}\n", yaml_single_quote(p)));
            }
        }
        if need_auto_group {
            buf.push_str(&format!("{indent}- name: 自动选择\n"));
            buf.push_str(&format!("{inner}type: url-test\n"));
            buf.push_str(&format!("{inner}url: http://www.gstatic.com/generate_204\n"));
            buf.push_str(&format!("{inner}interval: 300\n"));
            buf.push_str(&format!("{inner}tolerance: 50\n"));
            buf.push_str(&format!("{inner}proxies:\n"));
            for p in usable_proxies {
                buf.push_str(&format!("{item_in}- {}\n", yaml_single_quote(p)));
            }
        }
        if need_all_group {
            buf.push_str(&format!("{indent}- name: 全部服务器\n"));
            buf.push_str(&format!("{inner}type: select\n"));
            buf.push_str(&format!("{inner}proxies:\n"));
            if need_auto_group {
                buf.push_str(&format!("{item_in}- '自动选择'\n"));
            }
            for p in usable_proxies {
                buf.push_str(&format!("{item_in}- {}\n", yaml_single_quote(p)));
            }
        }
        for cg in &custom_groups_to_inject {
            let gname = cg.name.trim();
            let ty = overrides::normalize_group_kind(&cg.kind);
            let matched = overrides::filter_node_names(usable_proxies, &cg.filter);
            let members = if !matched.is_empty() {
                matched
            } else if !usable_proxies.is_empty() {
                usable_proxies.to_vec()
            } else {
                vec!["DIRECT".to_string()]
            };
            buf.push_str(&format!("{indent}- name: {}\n", yaml_single_quote(gname)));
            buf.push_str(&format!("{inner}type: {ty}\n"));
            if ty == "url-test" || ty == "fallback" {
                buf.push_str(&format!("{inner}url: http://www.gstatic.com/generate_204\n"));
                buf.push_str(&format!("{inner}interval: {}\n", cg.interval_sec.clamp(60, 3600)));
                buf.push_str(&format!("{inner}tolerance: 50\n"));
            }
            buf.push_str(&format!("{inner}proxies:\n"));
            for p in &members {
                if p == "DIRECT" {
                    buf.push_str(&format!("{item_in}- DIRECT\n"));
                } else {
                    buf.push_str(&format!("{item_in}- {}\n", yaml_single_quote(p)));
                }
            }
        }
        buf
    };

    let safe_stack = match opt.tun_stack.trim().to_ascii_lowercase().as_str() {
        "system" => "system",
        "gvisor" => "gvisor",
        _ => "mixed",
    };

    let mut out = String::with_capacity(clean_raw.len() + proxy_names.len() * 64 + 3072);
    // 强制覆写顶层监听参数，绝不允许订阅把 Controller 暴露到 0.0.0.0 或未授权开放局域网代理
    out.push_str("# 由 SuNet 运行时合成（请勿直接编辑）\n");
    out.push_str(&format!("mixed-port: {}\n", opt.mixed_port));
    out.push_str(&format!("allow-lan: {}\n", if opt.allow_lan { "true" } else { "false" }));
    out.push_str(&format!(
        "bind-address: {}\n",
        if opt.allow_lan { "'*'" } else { "127.0.0.1" }
    ));
    out.push_str(&format!("ipv6: {}\n", if opt.enable_ipv6 { "true" } else { "false" }));
    if opt.unified_delay {
        out.push_str("unified-delay: true\n");
        out.push_str("tcp-concurrent: true\n");
    }
    out.push_str("mode: rule\n");
    out.push_str(&format!("external-controller: 127.0.0.1:{}\n", opt.controller_port));
    if let Some(sec) = opt.secret.filter(|s| !s.is_empty()) {
        out.push_str(&format!("secret: '{}'\n", sec.replace('\'', "''")));
    }
    if opt.sniffer_enabled {
        out.push_str("sniffer:\n");
        out.push_str("  enable: true\n");
        out.push_str("  sniff:\n");
        out.push_str("    HTTP:\n");
        out.push_str("      ports: [80, 8080-8880]\n");
        out.push_str("      override-destination: true\n");
        out.push_str("    TLS:\n");
        out.push_str("      ports: [443, 8443]\n");
        out.push_str("    QUIC:\n");
        out.push_str("      ports: [443, 8443]\n");
    }
    if opt.enable_tun {
        out.push_str("tun:\n");
        out.push_str("  enable: true\n");
        out.push_str(&format!("  stack: {safe_stack}\n"));
        out.push_str("  auto-route: true\n");
        out.push_str("  auto-detect-interface: true\n");
        out.push_str("  dns-hijack:\n");
        out.push_str("    - 'any:53'\n");
        out.push_str("    - 'tcp://any:53'\n");
    }
    if synthesize_dns {
        out.push_str("dns:\n");
        out.push_str("  enable: true\n");
        out.push_str(&format!("  ipv6: {}\n", if opt.enable_ipv6 { "true" } else { "false" }));
        out.push_str("  enhanced-mode: fake-ip\n");
        out.push_str("  fake-ip-range: 198.18.0.1/16\n");
        out.push_str("  fake-ip-filter:\n");
        out.push_str("    - '*.lan'\n");
        out.push_str("    - '*.local'\n");
        out.push_str("    - '*.home.arpa'\n");
        out.push_str("    - 'localhost.ptlogin2.qq.com'\n");
        out.push_str("    - '+.msftconnecttest.com'\n");
        out.push_str("    - '+.msftncsi.com'\n");
        for d in &ov.direct_domains {
            let d = d.trim();
            if !d.is_empty() {
                out.push_str(&format!("    - '+.{}'\n", d.replace('\'', "''")));
            }
        }
        out.push_str("  default-nameserver:\n");
        out.push_str("    - 223.5.5.5\n");
        out.push_str("    - 119.29.29.29\n");
        out.push_str("  proxy-server-nameserver:\n");
        out.push_str("    - https://doh.pub/dns-query\n");
        out.push_str("    - https://dns.alidns.com/dns-query\n");
        out.push_str("    - 223.5.5.5\n");
        out.push_str("  direct-nameserver:\n");
        out.push_str("    - 223.5.5.5\n");
        out.push_str("    - 119.29.29.29\n");
        out.push_str("  nameserver:\n");
        out.push_str("    - https://doh.pub/dns-query\n");
        out.push_str("    - https://dns.alidns.com/dns-query\n");
    }

    let mut skip_section = false;
    let mut in_raw_dns = false;
    let mut injected_prepend = prepend.is_empty();
    let mut injected_groups = !need_any_group;
    for line in clean_raw.lines() {
        let t = line.trim();
        let is_top_key =
            !line.starts_with(' ') && !line.starts_with('\t') && !t.starts_with('#') && !t.is_empty();
        if is_top_key {
            let key = t
                .split_once(':')
                .map(|(k, _)| k.trim().to_ascii_lowercase())
                .unwrap_or_default();
            in_raw_dns = !synthesize_dns && key == "dns";
            // 剥离订阅自带的冲突监听/mode/TUN/sniffer/ipv6 节（当 SuNet 显式接管时）
            let strip_key = matches!(
                key.as_str(),
                "port"
                    | "socks-port"
                    | "redir-port"
                    | "tproxy-port"
                    | "mixed-port"
                    | "allow-lan"
                    | "bind-address"
                    | "ipv6"
                    | "mode"
                    | "external-controller"
                    | "secret"
            ) || (opt.unified_delay && matches!(key.as_str(), "unified-delay" | "tcp-concurrent"))
                || (opt.sniffer_enabled && key == "sniffer")
                || (opt.enable_tun && key == "tun")
                || (synthesize_dns && key == "dns");
            if strip_key {
                skip_section = true;
                continue;
            }
            skip_section = false;
            if key == "proxy-groups" && !injected_groups {
                if pg_meta.has_section {
                    out.push_str("proxy-groups:\n");
                    out.push_str(&format_injected_groups(&pg_meta.item_indent));
                    injected_groups = true;
                    continue;
                }
                // `proxy-groups: []`：替换成合成好的节点选择 + 自动选择
                skip_section = true;
                continue;
            }
            if key == "rules" {
                if !injected_groups {
                    out.push_str("proxy-groups:\n");
                    out.push_str(&format_injected_groups("  "));
                    injected_groups = true;
                }
                out.push_str("rules:\n");
                for r in &prepend {
                    out.push_str(&format!("{rules_indent}- '{}'\n", r.replace('\'', "''")));
                }
                injected_prepend = true;
                continue;
            }
        }
        if skip_section {
            continue;
        }
        if in_raw_dns && t.starts_with("ipv6:") {
            let indent_len = line.len() - line.trim_start().len();
            let pad = " ".repeat(indent_len);
            out.push_str(&format!(
                "{pad}ipv6: {}\n",
                if opt.enable_ipv6 { "true" } else { "false" }
            ));
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    if !injected_groups {
        out.push_str("\nproxy-groups:\n");
        out.push_str(&format_injected_groups("  "));
    }
    if !injected_prepend {
        out.push_str("\nrules:\n");
        for r in &prepend {
            out.push_str(&format!("  - '{}'\n", r.replace('\'', "''")));
        }
        out.push_str(&format!("  - 'MATCH,{fallback_target}'\n"));
    }
    out
}

/// 无订阅时生成的开箱即用默认运行时 YAML（支持直连、规则覆写、GFWList 注入与 Controller 管理）
pub fn render_default_runtime_yaml(ov: &ClashOverrides, opt: &RuntimeComposeOptions<'_>) -> String {
    let raw = "proxies: []\nproxy-groups:\n  - name: PROXY\n    type: select\n    proxies:\n      - DIRECT\nrules:\n  - MATCH,DIRECT\n";
    render_runtime_yaml(raw, ov, opt)
}

/// 生成供开箱即用内置内核使用的默认 `runtime-config.yaml`
pub fn compose_default_runtime_config(
    ov: &ClashOverrides,
    opt: &RuntimeComposeOptions<'_>,
) -> Result<PathBuf> {
    let out = render_default_runtime_yaml(ov, opt);
    let runtime_path = paths::clash_dir().join("runtime-config.yaml");
    std::fs::create_dir_all(paths::clash_dir())?;
    std::fs::write(&runtime_path, out.as_bytes())?;
    Ok(runtime_path)
}

/// 三层配置合成：原始订阅 YAML + 可视化 `overrides` 置顶规则 + 本机安全监听/TUN/DNS 防泄漏参数
pub fn compose_runtime_config(
    sub_id: &str,
    ov: &ClashOverrides,
    opt: &RuntimeComposeOptions<'_>,
) -> Result<PathBuf> {
    let base_path = profile_file_path(sub_id);
    if !base_path.exists() {
        return Err(AppError::coded(E8005).with_detail("选中的订阅尚未同步到本地，请先同步订阅"));
    }
    let raw = std::fs::read_to_string(&base_path)?;
    let out = render_runtime_yaml(&raw, ov, opt);
    let runtime_path = paths::clash_dir().join("runtime-config.yaml");
    std::fs::create_dir_all(paths::clash_dir())?;
    std::fs::write(&runtime_path, out.as_bytes())?;
    Ok(runtime_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_userinfo_header() {
        let info =
            parse_userinfo("upload=1024; download=2048; total=1048576; expire=1800000000").unwrap();
        assert_eq!(info.upload, 1024);
        assert_eq!(info.download, 2048);
        assert_eq!(info.total, 1048576);
        assert_eq!(info.expire, 1800000000);
        assert!(parse_userinfo("invalid").is_none());
    }

    #[test]
    fn inspects_yaml_and_flags_risks() {
        let yaml = r#"
allow-lan: true
external-controller: 0.0.0.0:9090
proxies:
  - { name: A, type: ss }
  - { name: B, type: trojan }
rules:
  - MATCH,PROXY
"#;
        let (p, r, w) = inspect_yaml(yaml).unwrap();
        assert_eq!(p, 2);
        assert_eq!(r, 1);
        assert_eq!(w.len(), 2);
        assert!(inspect_yaml("<html>error</html>").is_err());
    }

    #[test]
    fn runtime_yaml_injects_tun_and_dns_leak_guard_safely() {
        let raw = "allow-lan: true\nexternal-controller: 0.0.0.0:9090\nproxies:\n  - { name: A, type: ss }\nrules:\n  - MATCH,PROXY\n";
        let ov = ClashOverrides {
            direct_domains: vec!["nas.home".into()],
            ..Default::default()
        };
        let out = render_runtime_yaml(
            raw,
            &ov,
            &RuntimeComposeOptions {
                mixed_port: 7897,
                controller_port: 9097,
                secret: Some("abc"),
                enable_tun: true,
                tun_stack: "mixed",
                dns_leak_guard: true,
                enable_ipv6: true,
                allow_lan: false,
                sniffer_enabled: true,
                unified_delay: true,
                extra_rules: Vec::new(),
            },
        );
        assert!(out.contains("allow-lan: false"));
        assert!(out.contains("ipv6: true"));
        assert!(out.contains("unified-delay: true"));
        assert!(out.contains("sniffer:\n  enable: true"));
        assert!(out.contains("external-controller: 127.0.0.1:9097"));
        assert!(out.contains("tun:\n  enable: true\n  stack: mixed"));
        assert!(out.contains("proxy-server-nameserver:"));
        assert!(!out.contains("1.1.1.1/dns-query"), "不得注入易被阻断的海外 DoH fallback");
        assert!(out.contains("fake-ip-filter:"));
        assert!(out.contains("'+.nas.home'"));
        assert!(!out.contains("0.0.0.0:9090"));
        assert!(out.contains("DOMAIN-SUFFIX,nas.home,DIRECT"));

        // 订阅自带 dns:（含 proxy-server-nameserver）时必须保留，仅同步 ipv6 开关
        let raw_with_dns = "dns:\n  enable: true\n  ipv6: false\n  proxy-server-nameserver: ['https://doh.pub/dns-query']\nproxies:\n  - { name: '剩余流量：10 GB', type: ss }\n  - { name: 'HK 01', type: trojan }\nproxy-groups:\n  - { name: '节点选择', type: select, proxies: ['HK 01'] }\nrules:\n  - MATCH,节点选择\n";
        let out2 = render_runtime_yaml(
            raw_with_dns,
            &ClashOverrides::default(),
            &RuntimeComposeOptions {
                mixed_port: 7897,
                controller_port: 9097,
                secret: Some("abc"),
                enable_tun: false,
                tun_stack: "mixed",
                dns_leak_guard: true,
                enable_ipv6: true,
                allow_lan: false,
                sniffer_enabled: false,
                unified_delay: false,
                extra_rules: Vec::new(),
            },
        );
        assert!(out2.contains("proxy-server-nameserver: ['https://doh.pub/dns-query']"));
        assert!(out2.contains("  ipv6: true"));
        assert!(!out2.contains("    - '剩余流量：10 GB'"), "合成策略组应过滤机场流量提示假节点");
    }

    #[test]
    fn extracts_flow_and_block_proxies_and_synthesizes_auto_select() {
        let raw = "\u{feff}mode: global\nproxies:\n  - { name: '🇯🇵 日本 01', type: ss, server: 1.1.1.1, port: 443 }\n  - name: \"🇺🇸 美国 01\"\n    type: vless\n    server: 2.2.2.2\n    port: 443\nproxy-groups:\n  - name: 节点选择\n    type: select\n    proxies:\n      - '🇯🇵 日本 01'\nrules:\n  - MATCH,节点选择\n";
        let names = extract_proxy_names(raw);
        assert_eq!(names, vec!["🇯🇵 日本 01", "🇺🇸 美国 01"]);

        let out = render_runtime_yaml(
            raw,
            &ClashOverrides {
                custom_groups: vec![crate::config::ClashCustomGroup {
                    name: "AI 专线".into(),
                    kind: "url-test".into(),
                    filter: "美国|US".into(),
                    interval_sec: 300,
                    dialer_proxy: String::new(),
                }],
                rule_packs: vec![crate::config::ClashRulePackBinding {
                    id: "ai_core".into(),
                    enabled: true,
                    target: "AI 专线".into(),
                }],
                ..Default::default()
            },
            &RuntimeComposeOptions {
                mixed_port: 7897,
                controller_port: 9097,
                secret: Some("s"),
                enable_tun: false,
                tun_stack: "mixed",
                dns_leak_guard: false,
                enable_ipv6: false,
                allow_lan: false,
                sniffer_enabled: false,
                unified_delay: false,
                extra_rules: vec!["DOMAIN-SUFFIX,google.com,PROXY".into()],
            },
        );
        // 剥离重复 mode: global，仅保留 mode: rule
        assert_eq!(out.matches("mode:").count(), 1);
        assert!(out.contains("mode: rule"));
        // 自动注入「自动选择」(url-test)、「全部服务器」(select) 与自定义「AI 专线」
        assert!(out.contains("name: 自动选择"));
        assert!(out.contains("type: url-test"));
        assert!(out.contains("name: 全部服务器"));
        assert!(out.contains("name: 'AI 专线'"));
        assert!(out.contains("DOMAIN-SUFFIX,openai.com,AI 专线"));
        assert!(out.contains("- '🇺🇸 美国 01'"));
        // GFWList 规则中不存在的 PROXY 自动改写为存在的「节点选择」
        assert!(out.contains("DOMAIN-SUFFIX,google.com,节点选择"));
    }

    #[test]
    fn preserves_four_space_rules_indentation_for_real_subscriptions() {
        let raw = "proxies:\n    - { name: 'HK 01', type: trojan, server: 1.1.1.1, port: 443 }\nproxy-groups:\n    - { name: '节点选择', type: select, proxies: ['HK 01'] }\nrules:\n    - 'DOMAIN-SUFFIX,local,DIRECT'\n    - 'MATCH,节点选择'\n";
        let out = render_runtime_yaml(
            raw,
            &ClashOverrides {
                bypass_tailscale: true,
                bypass_private_ipv6: false,
                ..Default::default()
            },
            &RuntimeComposeOptions {
                mixed_port: 7897,
                controller_port: 9097,
                secret: Some("s"),
                enable_tun: false,
                tun_stack: "mixed",
                dns_leak_guard: false,
                enable_ipv6: false,
                allow_lan: false,
                sniffer_enabled: false,
                unified_delay: false,
                extra_rules: Vec::new(),
            },
        );
        // 注入的规则必须同样是 4 空格缩进，避免 yaml: did not find expected '-' indicator
        assert!(out.contains("rules:\n    - 'IP-CIDR,100.64.0.0/10,DIRECT,no-resolve'\n    - 'DOMAIN-SUFFIX,local,DIRECT'"));
        assert!(out.contains("    - name: 全部服务器\n"));
    }
}
