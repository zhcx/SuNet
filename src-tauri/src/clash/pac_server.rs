//! 仅监听回环地址 `127.0.0.1` 的轻量级规则端口 PAC 服务（零新增依赖）
//!
//! 安全与生命周期保证：
//!   - 只绑定 `127.0.0.1:0`（不暴露给局域网或公网）
//!   - 固定路径 `/sunet-gfwlist.pac`，用于精确识别「是不是 SuNet 自己写入的 PAC」，
//!     退出或切回直连时绝不误删用户原有的公司 VPN PAC。
//!   - 支持内存热更新（更新 GFWList 或修改覆写无需重启服务）。

use crate::error::{AppError, Result};
use serde::Serialize;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Duration;

pub const PAC_PATH: &str = "/sunet-gfwlist.pac";

#[derive(Serialize, Clone, Debug, Default)]
pub struct PacServerStatus {
    pub running: bool,
    pub url: Option<String>,
    pub target_endpoint: String,
    pub proxy_domain_count: usize,
    pub whitelist_domain_count: usize,
}

struct RunningServer {
    port: u16,
    stop: Arc<AtomicBool>,
    pac_body: Arc<RwLock<String>>,
    target_endpoint: String,
    proxy_count: usize,
    whitelist_count: usize,
}

fn slot() -> &'static Mutex<Option<RunningServer>> {
    static SLOT: OnceLock<Mutex<Option<RunningServer>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

/// 精确判定某个 AutoConfigURL 是否为本程序启动的回环 PAC 服务
pub fn is_sunet_pac_url(url: &str) -> bool {
    let u = url.trim().to_ascii_lowercase();
    u.starts_with("http://127.0.0.1:") && u.contains("/sunet-gfwlist.pac")
}

pub fn status() -> PacServerStatus {
    let Ok(guard) = slot().lock() else {
        return PacServerStatus::default();
    };
    match guard.as_ref() {
        Some(s) => PacServerStatus {
            running: true,
            url: Some(format!("http://127.0.0.1:{}{PAC_PATH}", s.port)),
            target_endpoint: s.target_endpoint.clone(),
            proxy_domain_count: s.proxy_count,
            whitelist_domain_count: s.whitelist_count,
        },
        None => PacServerStatus::default(),
    }
}

/// 启动或热更新回环 PAC 服务，返回 `http://127.0.0.1:<port>/sunet-gfwlist.pac`
pub fn start_or_update(
    pac_script: String,
    target_endpoint: String,
    proxy_count: usize,
    whitelist_count: usize,
) -> Result<String> {
    let mut guard = slot()
        .lock()
        .map_err(|_| AppError::internal("PAC 服务状态锁异常"))?;

    if let Some(existing) = guard.as_mut() {
        if let Ok(mut body) = existing.pac_body.write() {
            *body = pac_script;
        }
        existing.target_endpoint = target_endpoint;
        existing.proxy_count = proxy_count;
        existing.whitelist_count = whitelist_count;
        return Ok(format!("http://127.0.0.1:{}{PAC_PATH}", existing.port));
    }

    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| AppError::internal(format!("启动本地 PAC 服务失败：{e}")))?;
    let port = listener
        .local_addr()
        .map_err(|e| AppError::internal(format!("读取本地 PAC 端口失败：{e}")))?
        .port();

    let stop = Arc::new(AtomicBool::new(false));
    let pac_body = Arc::new(RwLock::new(pac_script));
    let active_workers = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let stop_bg = Arc::clone(&stop);
    let body_bg = Arc::clone(&pac_body);
    let workers_bg = Arc::clone(&active_workers);

    std::thread::Builder::new()
        .name("sunet-pac".into())
        .spawn(move || {
            for conn in listener.incoming() {
                if stop_bg.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(stream) = conn else {
                    continue;
                };
                // 并发处理每个连接（上限 16）：防止浏览器/WinHTTP 的单个空闲 keep-alive 套接字
                // 阻塞整个回环 PAC 服务，导致系统代理卡顿或页面假死。
                if workers_bg.load(Ordering::Relaxed) >= 16 {
                    let _ = stream.set_write_timeout(Some(Duration::from_millis(300)));
                    let mut s = stream;
                    let _ = s.write_all(
                        b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                    continue;
                }
                workers_bg.fetch_add(1, Ordering::Relaxed);
                let body_c = Arc::clone(&body_bg);
                let workers_c = Arc::clone(&workers_bg);
                std::thread::spawn(move || {
                    struct Guard(Arc<std::sync::atomic::AtomicUsize>);
                    impl Drop for Guard {
                        fn drop(&mut self) {
                            self.0.fetch_sub(1, Ordering::Relaxed);
                        }
                    }
                    let _guard = Guard(workers_c);
                    let mut stream = stream;
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(1200)));
                    let _ = stream.set_write_timeout(Some(Duration::from_millis(1200)));
                    let mut req_buf = [0u8; 1024];
                    let n = stream.read(&mut req_buf).unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&req_buf[..n]);
                    let first_line = req.lines().next().unwrap_or("");
                    let is_pac_get = first_line.starts_with("GET ")
                        && first_line.contains(PAC_PATH);
                    if is_pac_get {
                        let body = body_c
                            .read()
                            .map(|g| g.clone())
                            .unwrap_or_else(|_| {
                                "function FindProxyForURL(u,h){return \"DIRECT\";}".into()
                            });
                        let bytes = body.as_bytes();
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/x-ns-proxy-autoconfig; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            bytes.len()
                        );
                        let _ = stream.write_all(header.as_bytes());
                        let _ = stream.write_all(bytes);
                    } else {
                        let _ = stream.write_all(
                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                    let _ = stream.flush();
                });
            }
        })
        .map_err(|e| AppError::internal(format!("启动本地 PAC 线程失败：{e}")))?;

    let url = format!("http://127.0.0.1:{port}{PAC_PATH}");
    *guard = Some(RunningServer {
        port,
        stop,
        pac_body,
        target_endpoint,
        proxy_count,
        whitelist_count,
    });
    log::info!(target: "clash", "本地规则端口 PAC 服务已启动：{url}");
    Ok(url)
}

/// 若当前运行中，则原地热更新 PAC 脚本（未启动则静默忽略）
pub fn hot_reload(
    pac_script: String,
    target_endpoint: String,
    proxy_count: usize,
    whitelist_count: usize,
) {
    if let Ok(mut guard) = slot().lock() {
        if let Some(existing) = guard.as_mut() {
            if let Ok(mut body) = existing.pac_body.write() {
                *body = pac_script;
            }
            existing.target_endpoint = target_endpoint;
            existing.proxy_count = proxy_count;
            existing.whitelist_count = whitelist_count;
        }
    }
}

/// 停止回环 PAC 服务
pub fn stop() {
    let taken = slot().lock().ok().and_then(|mut g| g.take());
    if let Some(s) = taken {
        s.stop.store(true, Ordering::Relaxed);
        // 主动唤醒 accept 循环，避免线程残留
        let _ = TcpStream::connect_timeout(
            &format!("127.0.0.1:{}", s.port).parse().unwrap(),
            Duration::from_millis(200),
        );
        log::info!(target: "clash", "本地规则端口 PAC 服务已停止");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_only_sunet_loopback_pac_urls() {
        assert!(is_sunet_pac_url("http://127.0.0.1:54321/sunet-gfwlist.pac"));
        assert!(!is_sunet_pac_url("https://corp.example.com/proxy.pac"));
        assert!(!is_sunet_pac_url("http://127.0.0.1:8080/other.pac"));
    }

    #[test]
    fn serves_pac_script_over_loopback() {
        let script = "function FindProxyForURL(u,h){return \"DIRECT\";}".to_string();
        let url = start_or_update(script.clone(), "127.0.0.1:7890".into(), 10, 2).unwrap();
        assert!(is_sunet_pac_url(&url));
        let port: u16 = url
            .trim_start_matches("http://127.0.0.1:")
            .split('/')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.write_all(format!("GET {PAC_PATH} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").as_bytes())
            .unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).unwrap();
        assert!(resp.starts_with("HTTP/1.1 200 OK"));
        assert!(resp.contains("application/x-ns-proxy-autoconfig"));
        assert!(resp.contains(&script));
        stop();
        assert!(!status().running);
    }
}
