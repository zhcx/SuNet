//! Mihomo / Clash External Controller 客户端（REST + 流式 `/traffic` + 端口发现）
//!
//! 关键细节：
//!   - 显式 `.no_proxy()`：控制端请求绝不能绕回自己刚设置的系统代理（防止自环/断控）。
//!   - 所有路径段（策略组名/节点名）均经 RFC 3986 百分比编码，支持中文与 Emoji。
//!   - 401/403 明确映射为 `E8002`（Secret 不匹配）；连接/超时映射为 `E8001`。

use super::{
    percent_encode, ClashConnectionItem, ClashConnectionsSnapshot, ClashLogLine, ClashMode,
    ClashProviderItem, ClashProvidersSnapshot, ClashRuleItem, ClashTraffic, ClashVersion,
    DelayResult, DiscoverResult, DiscoveredPort, ProxyGroupView, ProxyNodeView,
};
use crate::error::{AppError, Result, E8001, E8002, E8007};
use reqwest::blocking::Client;
use reqwest::StatusCode;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

static REST_CLIENT: OnceLock<std::result::Result<Client, String>> = OnceLock::new();
static STREAM_CLIENT: OnceLock<std::result::Result<Client, String>> = OnceLock::new();

fn rest_client() -> Result<&'static Client> {
    let cell = REST_CLIENT.get_or_init(|| {
        Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_millis(1500))
            .timeout(Duration::from_secs(6))
            .pool_idle_timeout(Duration::from_secs(60))
            .pool_max_idle_per_host(32)
            .user_agent("SuNet-Clash/1.0")
            .build()
            .map_err(|e| e.to_string())
    });
    cell.as_ref()
        .map_err(|e| AppError::internal(format!("构建 Clash HTTP 客户端失败：{e}")))
}

fn stream_client() -> Result<&'static Client> {
    let cell = STREAM_CLIENT.get_or_init(|| {
        Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(3))
            // `/traffic` 为持续分块 JSON 流（Mihomo 每秒推送一行）；不设整体 timeout，
            // 否则正常长连接会被定时切断，取消信号在每次收到 tick 后立即生效。
            .user_agent("SuNet-Clash/1.0")
            .build()
            .map_err(|e| e.to_string())
    });
    cell.as_ref()
        .map_err(|e| AppError::internal(format!("构建 Clash 流客户端失败：{e}")))
}

#[derive(Clone, Debug)]
pub struct ControllerClient {
    base_url: String,
    secret: Option<String>,
}

impl ControllerClient {
    pub fn new(base_url: impl Into<String>, secret: Option<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            secret: secret.filter(|s| !s.is_empty()),
        }
    }

    pub fn endpoint(&self) -> Option<(String, u16)> {
        super::parse_controller_url(&self.base_url)
            .ok()
            .map(|(_, h, p)| (h, p))
    }

    /// 控制器端口连通性快检超时：本机 350ms 快速失败，局域网 900ms，远端 2s。
    /// 避免 Mihomo 未启动时在 Windows 上触发 3 路并发 2~3 秒的 TCP SYN 重试拖慢整个页面。
    pub fn reach_timeout_for(host: &str) -> Duration {
        if crate::probe::is_loopback_host(host) {
            return Duration::from_millis(350);
        }
        let h = crate::os::proxy_addr::strip_brackets(host);
        if h.to_ascii_lowercase().ends_with(".local") {
            return Duration::from_millis(900);
        }
        if let Ok(ip) = h.parse::<std::net::IpAddr>() {
            let is_lan = match ip {
                std::net::IpAddr::V4(v4) => v4.is_private() || v4.is_link_local(),
                std::net::IpAddr::V6(v6) => {
                    (v6.segments()[0] & 0xfe00) == 0xfc00
                        || (v6.segments()[0] & 0xffc0) == 0xfe80
                }
            };
            if is_lan {
                return Duration::from_millis(900);
            }
        }
        Duration::from_millis(2000)
    }

    pub fn is_reachable(&self) -> bool {
        let Some((host, port)) = self.endpoint() else {
            return false;
        };
        crate::probe::tcp_probe(&host, port, Self::reach_timeout_for(&host))
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    fn auth(&self, rb: reqwest::blocking::RequestBuilder) -> reqwest::blocking::RequestBuilder {
        match &self.secret {
            Some(s) => rb.bearer_auth(s),
            None => rb,
        }
    }

    fn map_status(status: StatusCode, body: &str) -> AppError {
        if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
            return AppError::coded(E8002).with_detail(format!("HTTP {}", status.as_u16()));
        }
        let msg = if body.trim().is_empty() {
            format!("HTTP {}", status.as_u16())
        } else {
            format!("HTTP {}：{}", status.as_u16(), body.chars().take(180).collect::<String>())
        };
        AppError::coded(E8001).with_detail(msg)
    }

    pub fn version(&self) -> Result<ClashVersion> {
        self.ping_version(Duration::from_secs(4))
    }

    /// 带显式超时的 `/version` 探活：准确区分「TCP 有监听但 HTTP 无响应（内核卡死）」与「正常运行」。
    pub fn ping_version(&self, timeout: Duration) -> Result<ClashVersion> {
        let resp = self
            .auth(rest_client()?.get(self.url("/version")).timeout(timeout))
            .send()
            .map_err(|e| {
                let kind = if e.is_timeout() {
                    "控制器响应超时"
                } else {
                    "连接失败"
                };
                AppError::coded(E8001).with_detail(format!("{kind}：{e}"))
            })?;
        let status = resp.status();
        let text = resp.text().unwrap_or_default();
        if !status.is_success() {
            return Err(Self::map_status(status, &text));
        }
        serde_json::from_str(&text)
            .map_err(|e| AppError::coded(E8001).with_detail(format!("解析 /version 失败：{e}")))
    }

    /// 调用控制器 `POST /upgrade/geo` 热更新在线运行的 Mihomo GeoIP / GeoSite 数据库。
    pub fn upgrade_geo(&self) -> Result<()> {
        let resp = self
            .auth(
                rest_client()?
                    .post(self.url("/upgrade/geo"))
                    .timeout(Duration::from_secs(60)),
            )
            .send()
            .map_err(|e| AppError::coded(E8001).with_detail(format!("触发 Geo 数据库热更新失败：{e}")))?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().unwrap_or_default();
            return Err(Self::map_status(status, &text));
        }
        Ok(())
    }

    pub fn get_mode(&self) -> Result<ClashMode> {
        let resp = self
            .auth(rest_client()?.get(self.url("/configs")))
            .send()
            .map_err(|e| AppError::coded(E8001).with_detail(format!("连接失败：{e}")))?;
        let status = resp.status();
        let text = resp.text().unwrap_or_default();
        if !status.is_success() {
            return Err(Self::map_status(status, &text));
        }
        let v: Value = serde_json::from_str(&text)
            .map_err(|e| AppError::coded(E8001).with_detail(format!("解析 /configs 失败：{e}")))?;
        Ok(ClashMode::from_lossy(v["mode"].as_str().unwrap_or("rule")))
    }

    pub fn set_mode(&self, mode: ClashMode) -> Result<()> {
        let body = serde_json::to_string(&json!({ "mode": mode.as_str() }))?;
        let resp = self
            .auth(rest_client()?.patch(self.url("/configs")))
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .map_err(|e| AppError::coded(E8001).with_detail(format!("切换模式失败：{e}")))?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().unwrap_or_default();
            return Err(Self::map_status(status, &text));
        }
        Ok(())
    }

    pub fn list_providers(&self) -> Result<ClashProvidersSnapshot> {
        if !self.is_reachable() {
            return Err(AppError::coded(E8001).with_detail("Controller 端口未监听"));
        }
        let (p_res, r_res) = std::thread::scope(|s| {
            let tp = s.spawn(|| {
                self.auth(
                    rest_client()?
                        .get(self.url("/providers/proxies"))
                        .timeout(Duration::from_secs(3)),
                )
                    .send()
                    .map_err(|e| AppError::coded(E8001).with_detail(format!("读取代理集合失败：{e}")))
                    .and_then(|resp| {
                        let status = resp.status();
                        let text = resp.text().unwrap_or_default();
                        if !status.is_success() {
                            return Err(Self::map_status(status, &text));
                        }
                        let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                        Ok(parse_proxy_providers_json(&v))
                    })
            });
            let tr = s.spawn(|| {
                self.auth(
                    rest_client()?
                        .get(self.url("/providers/rules"))
                        .timeout(Duration::from_secs(3)),
                )
                    .send()
                    .map_err(|e| AppError::coded(E8001).with_detail(format!("读取规则集合失败：{e}")))
                    .and_then(|resp| {
                        let status = resp.status();
                        let text = resp.text().unwrap_or_default();
                        if !status.is_success() {
                            return Err(Self::map_status(status, &text));
                        }
                        let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                        Ok(parse_rule_providers_json(&v))
                    })
            });
            (
                tp.join().unwrap_or_else(|_| Ok(Vec::new())),
                tr.join().unwrap_or_else(|_| Ok(Vec::new())),
            )
        });
        Ok(ClashProvidersSnapshot {
            proxy_providers: p_res.unwrap_or_default(),
            rule_providers: r_res.unwrap_or_default(),
        })
    }

    pub fn update_provider(&self, kind: &str, name: &str) -> Result<()> {
        let bucket = if kind == "rule" { "rules" } else { "proxies" };
        let path = format!("/providers/{bucket}/{}", percent_encode(name));
        let resp = self
            .auth(rest_client()?.put(self.url(&path)))
            .send()
            .map_err(|e| AppError::coded(E8001).with_detail(format!("更新 Provider 失败：{e}")))?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().unwrap_or_default();
            return Err(Self::map_status(status, &text));
        }
        Ok(())
    }

    /// 读取 `/proxies` 并组装策略组视图（置顶组与置顶节点优先排序）。
    pub fn list_groups(
        &self,
        pinned_groups: &[String],
        pinned_nodes: &[String],
        delay_cache: &HashMap<String, (u32, String)>,
    ) -> Result<Vec<ProxyGroupView>> {
        let resp = self
            .auth(rest_client()?.get(self.url("/proxies")))
            .send()
            .map_err(|e| AppError::coded(E8001).with_detail(format!("读取策略组失败：{e}")))?;
        let status = resp.status();
        let text = resp.text().unwrap_or_default();
        if !status.is_success() {
            return Err(Self::map_status(status, &text));
        }
        let v: Value = serde_json::from_str(&text)
            .map_err(|e| AppError::coded(E8001).with_detail(format!("解析 /proxies 失败：{e}")))?;
        Ok(parse_groups_json(&v, pinned_groups, pinned_nodes, delay_cache))
    }

    pub fn select_proxy(&self, group: &str, name: &str) -> Result<()> {
        let path = format!("/proxies/{}", percent_encode(group));
        let body = serde_json::to_string(&json!({ "name": name }))?;
        let resp = self
            .auth(rest_client()?.put(self.url(&path)))
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .map_err(|e| AppError::coded(E8001).with_detail(format!("切换节点失败：{e}")))?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().unwrap_or_default();
            return Err(Self::map_status(status, &text));
        }
        Ok(())
    }

    pub fn delay_proxy(&self, name: &str, test_url: &str, timeout_ms: u32) -> DelayResult {
        let timeout_ms = timeout_ms.clamp(500, 15_000);
        let path = format!(
            "/proxies/{}/delay?timeout={timeout_ms}&url={}",
            percent_encode(name),
            percent_encode(test_url)
        );
        // 复用全局 keep-alive 连接池（不再为每个节点重建 TLS/TCP 客户端），
        // 仅通过 RequestBuilder::timeout 覆盖单次请求超时。
        let client = match rest_client() {
            Ok(c) => c,
            Err(e) => {
                return DelayResult {
                    name: name.to_string(),
                    delay_ms: None,
                    ok: false,
                    message: e.to_string(),
                };
            }
        };
        let req = client
            .get(self.url(&path))
            .timeout(Duration::from_millis(timeout_ms as u64 + 2000));
        let resp = match self.auth(req).send() {
            Ok(r) => r,
            Err(e) => {
                // 区分「控制器无响应（如 TUN 内核卡死）」与「单个服务器节点超时」，避免误导用户
                let msg = if e.is_connect() || e.is_timeout() {
                    format!("控制器无响应（请检查或重启内核）：{e}")
                } else {
                    format!("超时或连接异常：{e}")
                };
                return DelayResult {
                    name: name.to_string(),
                    delay_ms: None,
                    ok: false,
                    message: msg,
                };
            }
        };
        let status = resp.status();
        let text = resp.text().unwrap_or_default();
        if !status.is_success() {
            return DelayResult {
                name: name.to_string(),
                delay_ms: None,
                ok: false,
                message: if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
                    format!("[{E8002}] 鉴权失败")
                } else {
                    format!("[{E8007}] HTTP {}", status.as_u16())
                },
            };
        }
        let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        match parsed["delay"].as_u64() {
            Some(ms) if ms > 0 => DelayResult {
                name: name.to_string(),
                delay_ms: Some(ms as u32),
                ok: true,
                message: format!("{ms} ms"),
            },
            _ => DelayResult {
                name: name.to_string(),
                delay_ms: None,
                ok: false,
                message: "超时".into(),
            },
        }
    }

    /// 并发测速一组节点（原子索引工作队列 + 共享连接池，无批次木桶等待，保持输入顺序）。
    pub fn delay_group(
        &self,
        names: &[String],
        test_url: &str,
        timeout_ms: u32,
        concurrency: usize,
    ) -> Vec<DelayResult> {
        self.delay_group_with(names, test_url, timeout_ms, concurrency, |_| {})
    }

    /// 同上，并在每完成一个节点时回调（调用方负责节流聚合后推送前端）。
    pub fn delay_group_with<F>(
        &self,
        names: &[String],
        test_url: &str,
        timeout_ms: u32,
        concurrency: usize,
        on_item: F,
    ) -> Vec<DelayResult>
    where
        F: Fn(&DelayResult) + Sync,
    {
        if names.is_empty() {
            return Vec::new();
        }
        let workers = concurrency.clamp(1, 32).min(names.len());
        let next = std::sync::atomic::AtomicUsize::new(0);
        let slots: Vec<std::sync::Mutex<Option<DelayResult>>> =
            (0..names.len()).map(|_| std::sync::Mutex::new(None)).collect();
        std::thread::scope(|scope| {
            for _ in 0..workers {
                let next = &next;
                let slots = &slots;
                let on_item = &on_item;
                scope.spawn(move || loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= names.len() {
                        break;
                    }
                    let r = self.delay_proxy(&names[i], test_url, timeout_ms);
                    on_item(&r);
                    if let Ok(mut slot) = slots[i].lock() {
                        *slot = Some(r);
                    }
                });
            }
        });
        names
            .iter()
            .zip(slots.iter())
            .map(|(name, slot)| {
                slot.lock().ok().and_then(|g| g.clone()).unwrap_or_else(|| DelayResult {
                    name: name.clone(),
                    delay_ms: None,
                    ok: false,
                    message: "测速线程异常".into(),
                })
            })
            .collect()
    }

    pub fn close_all_connections(&self) -> Result<()> {
        let resp = self
            .auth(rest_client()?.delete(self.url("/connections")))
            .send()
            .map_err(|e| AppError::coded(E8001).with_detail(format!("断开连接失败：{e}")))?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().unwrap_or_default();
            return Err(Self::map_status(status, &text));
        }
        Ok(())
    }

    pub fn close_connection(&self, id: &str) -> Result<()> {
        let path = format!("/connections/{}", percent_encode(id));
        let resp = self
            .auth(rest_client()?.delete(self.url(&path)))
            .send()
            .map_err(|e| AppError::coded(E8001).with_detail(format!("断开单条连接失败：{e}")))?;
        let status = resp.status();
        if !status.is_success() && status != StatusCode::NOT_FOUND {
            let text = resp.text().unwrap_or_default();
            return Err(Self::map_status(status, &text));
        }
        Ok(())
    }

    pub fn list_connections(&self) -> Result<ClashConnectionsSnapshot> {
        let resp = self
            .auth(rest_client()?.get(self.url("/connections")))
            .send()
            .map_err(|e| AppError::coded(E8001).with_detail(format!("读取活跃连接失败：{e}")))?;
        let status = resp.status();
        let text = resp.text().unwrap_or_default();
        if !status.is_success() {
            return Err(Self::map_status(status, &text));
        }
        let v: Value = serde_json::from_str(&text)
            .map_err(|e| AppError::coded(E8001).with_detail(format!("解析 /connections 失败：{e}")))?;
        Ok(parse_connections_json(&v))
    }

    pub fn list_rules(&self) -> Result<Vec<ClashRuleItem>> {
        let resp = self
            .auth(rest_client()?.get(self.url("/rules")))
            .send()
            .map_err(|e| AppError::coded(E8001).with_detail(format!("读取规则列表失败：{e}")))?;
        let status = resp.status();
        let text = resp.text().unwrap_or_default();
        if !status.is_success() {
            return Err(Self::map_status(status, &text));
        }
        let v: Value = serde_json::from_str(&text)
            .map_err(|e| AppError::coded(E8001).with_detail(format!("解析 /rules 失败：{e}")))?;
        let rules = v["rules"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| serde_json::from_value::<ClashRuleItem>(item.clone()).ok())
                    .collect()
            })
            .unwrap_or_default();
        Ok(rules)
    }

    /// 读取 `/providers/rules` 中各规则集内嵌的 payload 明细（供本地离线规则命中模拟）。
    pub fn list_rule_set_payloads(&self) -> std::collections::HashMap<String, Vec<String>> {
        let mut out = std::collections::HashMap::new();
        let Ok(client) = rest_client() else {
            return out;
        };
        let req = client
            .get(self.url("/providers/rules"))
            .timeout(Duration::from_millis(2500));
        let Ok(resp) = self.auth(req).send() else {
            return out;
        };
        if !resp.status().is_success() {
            return out;
        }
        let Ok(text) = resp.text() else {
            return out;
        };
        let Ok(v) = serde_json::from_str::<Value>(&text) else {
            return out;
        };
        if let Some(map) = v.get("providers").and_then(|p| p.as_object()) {
            for (name, obj) in map {
                if let Some(arr) = obj.get("payload").and_then(|p| p.as_array()) {
                    let items: Vec<String> = arr
                        .iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect();
                    if !items.is_empty() {
                        out.insert(name.clone(), items);
                    }
                }
            }
        }
        out
    }

    /// 订阅 `/logs?level=...` 实时日志流，强制经 `logging::redact_text` 脱敏。
    pub fn stream_logs<F>(&self, level: &str, cancel: &AtomicBool, mut on_line: F) -> Result<()>
    where
        F: FnMut(ClashLogLine),
    {
        #[derive(Deserialize)]
        struct RawLog {
            #[serde(rename = "type")]
            level: String,
            payload: String,
        }
        let safe_level = match level.trim().to_ascii_lowercase().as_str() {
            "debug" | "info" | "warning" | "error" => level.trim().to_ascii_lowercase(),
            _ => "info".to_string(),
        };
        let path = format!("/logs?level={safe_level}");
        let resp = self
            .auth(stream_client()?.get(self.url(&path)))
            .send()
            .map_err(|e| AppError::coded(E8001).with_detail(format!("订阅日志流失败：{e}")))?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().unwrap_or_default();
            return Err(Self::map_status(status, &text));
        }
        let mut reader = BufReader::new(resp);
        let mut line = String::new();
        while !cancel.load(Ordering::Relaxed) {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    if let Ok(raw) = serde_json::from_str::<RawLog>(line.trim()) {
                        on_line(ClashLogLine {
                            level: raw.level,
                            payload: crate::logging::redact_text(&raw.payload),
                        });
                    }
                }
                Err(e)
                    if e.kind() == std::io::ErrorKind::TimedOut
                        || e.kind() == std::io::ErrorKind::WouldBlock =>
                {
                    continue;
                }
                Err(e) => {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    return Err(AppError::coded(E8001).with_detail(format!("日志流中断：{e}")));
                }
            }
        }
        Ok(())
    }

    /// 订阅 `/traffic` 实时分块 JSON 流；`cancel` 置为 true 时在最多 3 秒内退出。
    pub fn stream_traffic<F>(&self, cancel: &AtomicBool, mut on_tick: F) -> Result<()>
    where
        F: FnMut(ClashTraffic),
    {
        #[derive(Deserialize)]
        struct Tick {
            up: u64,
            down: u64,
        }
        let resp = self
            .auth(stream_client()?.get(self.url("/traffic")))
            .send()
            .map_err(|e| AppError::coded(E8001).with_detail(format!("订阅流量流失败：{e}")))?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().unwrap_or_default();
            return Err(Self::map_status(status, &text));
        }
        let mut reader = BufReader::new(resp);
        let mut line = String::new();
        while !cancel.load(Ordering::Relaxed) {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    if let Ok(t) = serde_json::from_str::<Tick>(line.trim()) {
                        on_tick(ClashTraffic {
                            up: t.up,
                            down: t.down,
                        });
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut
                    || e.kind() == std::io::ErrorKind::WouldBlock =>
                {
                    continue;
                }
                Err(e) => {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    return Err(AppError::coded(E8001).with_detail(format!("流量流中断：{e}")));
                }
            }
        }
        Ok(())
    }
}

/// 纯函数：解析 Mihomo `/providers/proxies`
pub fn parse_proxy_providers_json(v: &Value) -> Vec<ClashProviderItem> {
    let Some(map) = v["providers"].as_object() else {
        return Vec::new();
    };
    let mut out: Vec<ClashProviderItem> = map
        .iter()
        .filter(|(name, obj)| {
            let veh = obj["vehicleType"].as_str().unwrap_or("");
            *name != "default" && !veh.eq_ignore_ascii_case("Compatible")
        })
        .map(|(name, obj)| ClashProviderItem {
            name: name.clone(),
            kind: "proxy".into(),
            vehicle_type: obj["vehicleType"].as_str().unwrap_or("HTTP").to_string(),
            count: obj["proxies"].as_array().map(|a| a.len()).unwrap_or(0),
            updated_at: obj["updatedAt"].as_str().unwrap_or("").to_string(),
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// 纯函数：解析 Mihomo `/providers/rules`
pub fn parse_rule_providers_json(v: &Value) -> Vec<ClashProviderItem> {
    let Some(map) = v["providers"].as_object() else {
        return Vec::new();
    };
    let mut out: Vec<ClashProviderItem> = map
        .iter()
        .map(|(name, obj)| ClashProviderItem {
            name: name.clone(),
            kind: "rule".into(),
            vehicle_type: obj["vehicleType"].as_str().unwrap_or("HTTP").to_string(),
            count: obj["ruleCount"].as_u64().unwrap_or(0) as usize,
            updated_at: obj["updatedAt"].as_str().unwrap_or("").to_string(),
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// 纯函数：解析 Mihomo `/connections` JSON
pub fn parse_connections_json(v: &Value) -> ClashConnectionsSnapshot {
    let upload_total = v["uploadTotal"].as_u64().unwrap_or(0);
    let download_total = v["downloadTotal"].as_u64().unwrap_or(0);
    let connections = v["connections"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .map(|c| {
                    let meta = &c["metadata"];
                    let host = meta["host"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .or_else(|| meta["destinationIP"].as_str())
                        .unwrap_or("")
                        .to_string();
                    let chains = c["chains"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|x| x.as_str().map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default();
                    let proc_path = meta["process"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .or_else(|| meta["processPath"].as_str())
                        .unwrap_or("");
                    let process = proc_path
                        .rsplit(['/', '\\'])
                        .next()
                        .unwrap_or(proc_path)
                        .to_string();
                    ClashConnectionItem {
                        id: c["id"].as_str().unwrap_or("").to_string(),
                        host,
                        destination_ip: meta["destinationIP"].as_str().unwrap_or("").to_string(),
                        destination_port: meta["destinationPort"]
                            .as_str()
                            .unwrap_or("")
                            .to_string(),
                        network: meta["network"].as_str().unwrap_or("").to_string(),
                        process,
                        rule: c["rule"].as_str().unwrap_or("").to_string(),
                        rule_payload: c["rulePayload"].as_str().unwrap_or("").to_string(),
                        chains,
                        upload: c["upload"].as_u64().unwrap_or(0),
                        download: c["download"].as_u64().unwrap_or(0),
                        start: c["start"].as_str().unwrap_or("").to_string(),
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    ClashConnectionsSnapshot {
        upload_total,
        download_total,
        connections,
    }
}

/// 提取 mihomo `/proxies` 节点最近延迟历史（正序最多 8 条；0 保留用于计算丢包率）
fn history_ms_list(node_obj: Option<&Value>) -> Vec<u32> {
    let mut list: Vec<u32> = node_obj
        .and_then(|n| n["history"].as_array())
        .map(|h| {
            h.iter()
                .filter_map(|v| v["delay"].as_u64())
                .map(|ms| ms.min(u32::MAX as u64) as u32)
                .collect()
        })
        .unwrap_or_default();
    if list.len() > 8 {
        list.drain(0..list.len() - 8);
    }
    list
}

/// 纯函数：解析 Mihomo `/proxies` JSON → 策略组列表（便于单测）
pub fn parse_groups_json(
    v: &Value,
    pinned_groups: &[String],
    pinned_nodes: &[String],
    delay_cache: &HashMap<String, (u32, String)>,
) -> Vec<ProxyGroupView> {
    let Some(map) = v["proxies"].as_object() else {
        return Vec::new();
    };
    let pinned_g: HashSet<String> = pinned_groups.iter().map(|s| s.to_string()).collect();
    let pinned_n: HashSet<String> = pinned_nodes.iter().map(|s| s.to_string()).collect();

    let mut groups: Vec<ProxyGroupView> = Vec::new();
    // 使用 GLOBAL.all 里的顺序（如果有）让主界面分组顺序与 Clash 配置一致
    let preferred_order: Vec<String> = map
        .get("GLOBAL")
        .and_then(|g| g["all"].as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();

    for (name, obj) in map {
        let Some(all) = obj["all"].as_array() else {
            continue;
        };
        let kind = obj["type"].as_str().unwrap_or("Selector").to_string();
        let now = obj["now"].as_str().unwrap_or("").to_string();
        let mut nodes: Vec<ProxyNodeView> = all
            .iter()
            .filter_map(|item| item.as_str())
            .map(|node_name| {
                let node_obj = map.get(node_name);
                let node_kind = node_obj
                    .and_then(|n| n["type"].as_str())
                    .unwrap_or("Unknown")
                    .to_string();
                let udp = node_obj
                    .and_then(|n| n["udp"].as_bool())
                    .unwrap_or(false);
                // 优先用本地最近一次测速缓存，其次回退服务端 history 最后一条
                let (delay_ms, timed_out) = if let Some(&(ms, _)) = delay_cache.get(node_name) {
                    if ms > 0 {
                        (Some(ms), false)
                    } else {
                        (None, true)
                    }
                } else if let Some(last) = node_obj
                    .and_then(|n| n["history"].as_array())
                    .and_then(|h| h.last())
                {
                    match last["delay"].as_u64() {
                        Some(ms) if ms > 0 => (Some(ms as u32), false),
                        Some(0) => (None, true),
                        _ => (None, false),
                    }
                } else {
                    (None, false)
                };
                ProxyNodeView {
                    name: node_name.to_string(),
                    kind: node_kind,
                    delay_ms,
                    timed_out,
                    pinned: pinned_n.contains(node_name),
                    udp,
                    history_ms: history_ms_list(node_obj),
                }
            })
            .collect();
        // 置顶节点排前，其余保持原顺序
        nodes.sort_by_key(|n| if n.pinned { 0u8 } else { 1u8 });
        groups.push(ProxyGroupView {
            name: name.clone(),
            kind,
            now,
            pinned: pinned_g.contains(name),
            nodes,
        });
    }

    groups.sort_by(|a, b| {
        let pa = if a.pinned { 0u8 } else { 1u8 };
        let pb = if b.pinned { 0u8 } else { 1u8 };
        pa.cmp(&pb).then_with(|| {
            let ia = preferred_order
                .iter()
                .position(|x| x == &a.name)
                .unwrap_or(usize::MAX);
            let ib = preferred_order
                .iter()
                .position(|x| x == &b.name)
                .unwrap_or(usize::MAX);
            ia.cmp(&ib).then_with(|| a.name.cmp(&b.name))
        })
    });

    // 确保无论远端 NAS 还是内置订阅，只要 /proxies 里存在真实服务器节点，都能统一看到「全部服务器」
    let is_meta_or_group = |ty: &str| {
        matches!(
            ty,
            "Selector"
                | "URLTest"
                | "Fallback"
                | "LoadBalance"
                | "Relay"
                | "Direct"
                | "Reject"
                | "RejectDrop"
                | "Compatible"
                | "Pass"
        )
    };
    let mut all_real_nodes: Vec<ProxyNodeView> = map
        .iter()
        .filter_map(|(name, obj)| {
            let ty = obj["type"].as_str().unwrap_or("");
            if obj["all"].is_array() || is_meta_or_group(ty) {
                return None;
            }
            let udp = obj["udp"].as_bool().unwrap_or(false);
            let (delay_ms, timed_out) = if let Some(&(ms, _)) = delay_cache.get(name) {
                if ms > 0 {
                    (Some(ms), false)
                } else {
                    (None, true)
                }
            } else if let Some(last) = obj["history"].as_array().and_then(|h| h.last()) {
                match last["delay"].as_u64() {
                    Some(ms) if ms > 0 => (Some(ms as u32), false),
                    Some(0) => (None, true),
                    _ => (None, false),
                }
            } else {
                (None, false)
            };
            Some(ProxyNodeView {
                name: name.clone(),
                kind: ty.to_string(),
                delay_ms,
                timed_out,
                pinned: pinned_n.contains(name),
                udp,
                history_ms: history_ms_list(Some(obj)),
            })
        })
        .collect();
    if !all_real_nodes.is_empty() && !groups.iter().any(|g| g.name == "全部服务器") {
        all_real_nodes.sort_by(|a, b| {
            let pa = if a.pinned { 0u8 } else { 1u8 };
            let pb = if b.pinned { 0u8 } else { 1u8 };
            pa.cmp(&pb).then_with(|| a.name.cmp(&b.name))
        });
        // `AllNodes` 为只读/汇总视图：用户可搜索、排序、全量测速；切换时交由主 Selector 组执行
        groups.push(ProxyGroupView {
            name: "全部服务器".into(),
            kind: "AllNodes".into(),
            now: String::new(),
            pinned: pinned_g.contains("全部服务器"),
            nodes: all_real_nodes,
        });
    }
    groups
}

/// 并发自动发现常见 NAS Clash / OpenClash 端口与 External Controller
pub fn discover_nas(host: &str) -> DiscoverResult {
    let host_clean = crate::os::proxy_addr::strip_brackets(host).to_string();
    const CANDIDATES: &[(u16, &str)] = &[
        (7890, "mixed"),
        (7893, "mixed"),
        (7891, "socks"),
        (7892, "http"),
        (9090, "controller"),
        (9091, "controller"),
    ];
    let timeout = crate::probe::probe_timeout_for_host(&host_clean).min(Duration::from_millis(1200));
    let ports: Vec<DiscoveredPort> = std::thread::scope(|scope| {
        let handles: Vec<_> = CANDIDATES
            .iter()
            .map(|&(port, role)| {
                let h = host_clean.as_str();
                scope.spawn(move || {
                    let tcp_ok = crate::probe::tcp_probe(h, port, timeout);
                    if !tcp_ok {
                        return DiscoveredPort {
                            port,
                            role: role.into(),
                            ok: false,
                            needs_secret: false,
                            note: "未监听".into(),
                        };
                    }
                    if role == "controller" {
                        let url_host = if h.contains(':') {
                            format!("[{h}]")
                        } else {
                            h.to_string()
                        };
                        let url = format!("http://{url_host}:{port}");
                        let c = ControllerClient::new(url, None);
                        return match c.version() {
                            Ok(v) => DiscoveredPort {
                                port,
                                role: role.into(),
                                ok: true,
                                needs_secret: false,
                                note: if v.version.is_empty() {
                                    "Controller 可用（无 Secret）".into()
                                } else {
                                    format!("Controller 可用（{}）", v.version)
                                },
                            },
                            Err(e) if e.code == E8002 => DiscoveredPort {
                                port,
                                role: role.into(),
                                ok: true,
                                needs_secret: true,
                                note: "Controller 可用（需要 Secret）".into(),
                            },
                            Err(_) => DiscoveredPort {
                                port,
                                role: role.into(),
                                ok: false,
                                needs_secret: false,
                                note: "端口已开，但不是 Mihomo Controller".into(),
                            },
                        };
                    }
                    DiscoveredPort {
                        port,
                        role: role.into(),
                        ok: true,
                        needs_secret: false,
                        note: "端口可达".into(),
                    }
                })
            })
            .collect();
        handles
            .into_iter()
            .enumerate()
            .map(|(i, h)| {
                h.join().unwrap_or(DiscoveredPort {
                    port: CANDIDATES[i].0,
                    role: CANDIDATES[i].1.into(),
                    ok: false,
                    needs_secret: false,
                    note: "探测异常".into(),
                })
            })
            .collect()
    });

    let suggested_mixed_port = ports
        .iter()
        .find(|p| p.role == "mixed" && p.ok)
        .map(|p| p.port)
        .unwrap_or(0);
    let suggested_http_port = ports
        .iter()
        .find(|p| p.role == "http" && p.ok)
        .map(|p| p.port)
        .unwrap_or(0);
    let suggested_socks_port = ports
        .iter()
        .find(|p| p.role == "socks" && p.ok)
        .map(|p| p.port)
        .unwrap_or(0);
    let ctrl = ports.iter().find(|p| p.role == "controller" && p.ok);
    let url_host = if host_clean.contains(':') {
        format!("[{host_clean}]")
    } else {
        host_clean.clone()
    };
    let suggested_controller_url = ctrl.map(|c| format!("http://{url_host}:{}", c.port));
    let controller_needs_secret = ctrl.is_some_and(|c| c.needs_secret);

    DiscoverResult {
        host: host_clean,
        suggested_mixed_port,
        suggested_http_port,
        suggested_socks_port,
        suggested_controller_url,
        controller_needs_secret,
        ports,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn parses_providers_json_cleanly() {
        let pp = json!({
            "providers": {
                "default": { "vehicleType": "Compatible", "proxies": [] },
                "Airport-A": { "vehicleType": "HTTP", "proxies": [{}, {}, {}], "updatedAt": "2026-12-30T10:00:00Z" }
            }
        });
        let rp = json!({
            "providers": {
                "openai": { "vehicleType": "HTTP", "ruleCount": 42, "updatedAt": "2026-12-30T10:00:00Z" }
            }
        });
        let plist = parse_proxy_providers_json(&pp);
        assert_eq!(plist.len(), 1);
        assert_eq!(plist[0].name, "Airport-A");
        assert_eq!(plist[0].count, 3);
        let rlist = parse_rule_providers_json(&rp);
        assert_eq!(rlist.len(), 1);
        assert_eq!(rlist[0].count, 42);
    }

    #[test]
    fn parses_groups_and_pins_order() {
        let data = json!({
            "proxies": {
                "GLOBAL": { "type": "Selector", "now": "PROXY", "all": ["开发", "PROXY", "DIRECT"] },
                "PROXY": { "type": "Selector", "now": "A", "all": ["A", "B"] },
                "开发": { "type": "URLTest", "now": "B", "all": ["B", "A"] },
                "A": { "type": "Shadowsocks", "udp": true, "history": [{ "delay": 120 }] },
                "B": { "type": "Trojan", "udp": false, "history": [{ "delay": 0 }] }
            }
        });
        let mut cache = HashMap::new();
        cache.insert("A".to_string(), (88, "2026-12-30T00:00:00Z".into()));
        let groups = parse_groups_json(&data, &["PROXY".into()], &["B".into()], &cache);
        assert_eq!(groups[0].name, "PROXY", "置顶组排最前");
        assert!(groups[0].pinned);
        assert_eq!(groups[0].nodes[0].name, "B", "置顶节点排最前");
        assert!(groups[0].nodes[0].timed_out);
        assert_eq!(groups[0].nodes[1].delay_ms, Some(88), "本地缓存优先于 history");
        assert_eq!(groups[1].name, "开发");
        assert_eq!(groups[2].name, "GLOBAL");
    }

    #[test]
    fn mock_controller_roundtrip_and_auth() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = std::thread::spawn(move || {
            for idx in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                if idx == 0 {
                    assert!(req.contains("GET /version"));
                    assert!(req
                        .to_ascii_lowercase()
                        .contains("authorization: bearer topsecret"));
                    let body = r#"{"version":"v1.18.0","meta":true}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    stream.write_all(resp.as_bytes()).unwrap();
                } else if idx == 1 {
                    let resp = "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n";
                    stream.write_all(resp.as_bytes()).unwrap();
                } else {
                    assert!(req.contains("PATCH /configs"));
                    let resp = "HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n";
                    stream.write_all(resp.as_bytes()).unwrap();
                }
            }
        });

        let c = ControllerClient::new(format!("http://127.0.0.1:{}", addr.port()), Some("topsecret".into()));
        let v = c.version().unwrap();
        assert_eq!(v.version, "v1.18.0");
        assert!(v.meta);

        let err = c.version().unwrap_err();
        assert_eq!(err.code, E8002);

        c.set_mode(ClashMode::Global).unwrap();
        srv.join().unwrap();
    }

    #[test]
    fn parses_history_ms_for_groups_and_virtual_all_group() {
        let data = json!({
            "proxies": {
                "PROXY": { "type": "Selector", "now": "A", "all": ["A", "B"] },
                "A": { "type": "Vmess", "history": [{ "delay": 150 }, { "delay": 0 }, { "delay": 132 }] },
                "B": { "type": "Trojan", "history": [{ "delay": 88 }] }
            }
        });
        let groups = parse_groups_json(&data, &[], &[], &HashMap::new());
        let pa = groups.iter().find(|g| g.name == "PROXY").unwrap();
        let node_a = pa.nodes.iter().find(|n| n.name == "A").unwrap();
        assert_eq!(node_a.history_ms, vec![150, 0, 132], "history 保留 0 延迟供前端算丢包并维持顺序");
        let all_group = groups.iter().find(|g| g.name == "全部服务器").unwrap();
        let real_b = all_group.nodes.iter().find(|n| n.name == "B").unwrap();
        assert_eq!(real_b.history_ms, vec![88]);
    }

    #[test]
    fn delay_group_with_concurrent_and_order_preserving() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let total = 6usize;
        let handled = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let handled_srv = handled.clone();
        let srv = std::thread::spawn(move || {
            let mut workers = Vec::new();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while handled_srv.load(Ordering::SeqCst) < total
                && std::time::Instant::now() < deadline
            {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let h = handled_srv.clone();
                        workers.push(std::thread::spawn(move || {
                            let mut buf = [0u8; 4096];
                            let n = stream.read(&mut buf).unwrap_or(0);
                            let req = String::from_utf8_lossy(&buf[..n]).to_string();
                            // 慢节点排前面：验证并发执行与按输入顺序回收结果
                            let sleep_ms = if req.contains("slow-0") || req.contains("slow-1") { 120 } else { 15 };
                            std::thread::sleep(Duration::from_millis(sleep_ms));
                            let body = r#"{"delay":66}"#;
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = stream.write_all(resp.as_bytes());
                            h.fetch_add(1, Ordering::SeqCst);
                        }));
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
            for w in workers {
                let _ = w.join();
            }
        });

        let c = ControllerClient::new(format!("http://127.0.0.1:{}", addr.port()), None);
        let names: Vec<String> = (0..total).map(|i| format!("slow-{i}")).collect();
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hits_cb = hits.clone();
        let results = c.delay_group_with(&names, "http://www.gstatic.com/generate_204", 2000, 6, move |_| {
            hits_cb.fetch_add(1, Ordering::SeqCst);
        });
        srv.join().unwrap();
        assert_eq!(results.len(), total);
        assert_eq!(hits.load(Ordering::SeqCst), total, "每个节点完成时都流式回调");
        for (i, r) in results.iter().enumerate() {
            assert_eq!(r.name, format!("slow-{i}"), "结果顺序与输入顺序一致");
        }
    }
}
