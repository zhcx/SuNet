//! 全局状态与并发控制（设计方案 §5.4.1 / §6.3 / §7.2）

use crate::config::Config;
use crate::error::{AppError, Result};
use crate::os::system_proxy::ProxyState;
use crate::paths;
use serde::{Deserialize, Serialize};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 共享句柄：Tauri 托管 `Arc<AppState>`，命令层 clone 后丢进 blocking 线程池
pub type SharedState = std::sync::Arc<AppState>;

/// 进程内锁：所有 apply_* / rollback 命令先取这把锁（§7.2 第 1 层）
pub struct AppState {
    pub cfg: Mutex<Config>,
    /// Some(err) = 只读模式（配置由更新版本创建 / 损坏），任何写操作被拒
    pub read_only: Mutex<Option<AppError>>,
    pub apply_lock: Mutex<()>,
    /// 订阅同步/提交的串行锁：并发同步不得交错写暂存或互相覆盖（§10.1）
    pub subscribe_lock: Mutex<()>,
    pub runtime: Mutex<RuntimeStatus>,
    /// Clash 实时状态缓存与流控制（纯内存，不阻塞 get_app_state）
    pub clash: Mutex<ClashRuntime>,
}

/// Clash 探活与实时状态（内存态）
#[derive(Clone, Debug, Default, Serialize)]
pub struct ClashHealthSnapshot {
    pub instance_id: Option<String>,
    pub instance_name: Option<String>,
    /// unknown | online | offline | auth_error
    pub status: String,
    pub mode: Option<String>,
    pub version: Option<String>,
    pub fail_count: u32,
    pub last_checked_at: Option<String>,
    pub message: Option<String>,
    pub up_bytes_per_sec: u64,
    pub down_bytes_per_sec: u64,
}

#[derive(Default)]
pub struct ClashRuntime {
    pub health: ClashHealthSnapshot,
    /// 当前活跃 `/traffic` 流的取消令牌（切走窗口/实例时置 true 立刻终止）
    pub traffic_cancel: Option<Arc<AtomicBool>>,
    /// 流代数：防止旧流退出时误清新流令牌
    pub traffic_gen: u64,
    /// 当前活跃 `/logs` 流的取消令牌与代数
    pub log_cancel: Option<Arc<AtomicBool>>,
    pub log_gen: u64,
    /// 用户在本会话手动切换后暂停自动场景切换（避免软件跟用户抢开关）
    pub auto_scene_paused: bool,
    /// 延迟缓存：node_name → (delay_ms, checked_at_rfc3339)；0 表示超时
    pub delay_cache: std::collections::HashMap<String, (u32, String)>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ClearState {
    pub before: ProxyState,
    pub cleared_at: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct CrashInfo {
    pub detected_at: String,
    pub marker: String,
    pub snapshot_id: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct RuntimeStatus {
    /// 是否存在未回滚的变更（§6.3）
    pub dirty: bool,
    /// 通知被系统抑制 / 发送失败时的降级标记（§5.4.5）
    pub warn_unread: bool,
    /// 热键真实注册结果 —— 不允许读配置文件就显示"已启用"（§5.5.3）
    pub shortcut_registered: bool,
    pub shortcut_error: Option<AppError>,
    pub shortcut_binding: String,
    /// 彻底清零的撤销暂存（**只在内存**，不落盘，§5.5.7）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_clear: Option<ClearState>,
    #[serde(skip)]
    pub clear_deadline: Option<Instant>,
    pub crash_recovery: Option<CrashInfo>,
    pub lock_contended: bool,
    /// 最近一次已知的真实 DNS 摘要（v4, v6），避免为了 tooltip 反复起 PowerShell
    #[serde(skip)]
    pub dns_summary: Option<(String, String)>,
    /// 快捷面板正在执行操作：此时失焦不收起（否则 UAC 一抢焦点面板就消失，
    /// 用户看不到操作结果）
    #[serde(skip)]
    pub quick_pinned: bool,
    /// 面板本次显示的时刻：show 后短窗口内（约几百毫秒）系统会投递一次
    /// 竞态失焦（显示瞬间的激活抖动），按时间阈值忽略。
    #[serde(skip)]
    pub quick_shown_at: Option<Instant>,
    /// 面板本次显示以来是否真的获得过焦点。**冷启动 / 后台弹出时
    /// `SetForegroundWindow` 可能被前台锁定拒绝** —— 面板看得见却从未激活，
    /// 之后任何失焦（WebView2 就绪、别的窗口激活）都不该把它收掉；
    /// 只有真的拿到过焦点，"点到别处收起"才成立。
    #[serde(skip)]
    pub quick_focus_seen: bool,
    /// 面板最近一次因失焦被收起的时刻：托盘左键点击既会让面板失焦（触发
    /// 收起）又会到达 toggle —— 若不认得"刚被失焦收起"，toggle 会把它
    /// 当成"面板本来就没开"再弹出来，表现为点托盘关不上。
    #[serde(skip)]
    pub quick_blur_hidden_at: Option<Instant>,
}

impl RuntimeStatus {
    pub fn clear_expired(&self) -> bool {
        match self.clear_deadline {
            Some(t) => Instant::now() > t,
            None => true,
        }
    }
}

impl AppState {
    pub fn new(cfg: Config, read_only: Option<AppError>) -> Self {
        let binding = cfg.settings.shortcuts.clear_proxy.binding.clone();
        Self {
            cfg: Mutex::new(cfg),
            read_only: Mutex::new(read_only),
            apply_lock: Mutex::new(()),
            subscribe_lock: Mutex::new(()),
            runtime: Mutex::new(RuntimeStatus {
                shortcut_binding: binding,
                ..Default::default()
            }),
            clash: Mutex::new(ClashRuntime {
                health: ClashHealthSnapshot {
                    status: "unknown".into(),
                    ..Default::default()
                },
                ..Default::default()
            }),
        }
    }

    /// 取进程内申请锁；只读模式下拒绝
    pub fn lock_apply(&self) -> Result<std::sync::MutexGuard<'_, ()>> {
        self.assert_writable()?;
        self.apply_lock
            .lock()
            .map_err(|_| AppError::internal("申请锁已被污染"))
    }

    /// 取订阅串行锁；只读模式下拒绝
    pub fn lock_subscribe(&self) -> Result<std::sync::MutexGuard<'_, ()>> {
        self.assert_writable()?;
        self.subscribe_lock
            .lock()
            .map_err(|_| AppError::internal("订阅锁已被污染"))
    }

    pub fn assert_writable(&self) -> Result<()> {
        match self.read_only.lock() {
            Ok(guard) => match guard.as_ref() {
                Some(e) => Err(e.clone()),
                None => Ok(()),
            },
            Err(_) => Err(AppError::internal("只读状态锁已被污染")),
        }
    }

    /// 保存配置（只读模式下会被 assert_writable 拦下，调用方应先检查）
    pub fn save_cfg(&self) -> Result<()> {
        let cfg = self
            .cfg
            .lock()
            .map_err(|_| AppError::internal("配置锁已被污染"))?
            .clone();
        crate::config::save(&cfg)
    }

    pub fn cfg_clone(&self) -> Result<Config> {
        self.cfg
            .lock()
            .map(|g| g.clone())
            .map_err(|_| AppError::internal("配置锁已被污染"))
    }

    pub fn with_cfg_mut<T>(&self, f: impl FnOnce(&mut Config) -> Result<T>) -> Result<T> {
        let mut guard = self
            .cfg
            .lock()
            .map_err(|_| AppError::internal("配置锁已被污染"))?;
        f(&mut guard)
    }

    pub fn set_dirty(&self, dirty: bool) {
        if let Ok(mut r) = self.runtime.lock() {
            r.dirty = dirty;
        }
        write_session_marker(dirty);
    }

    pub fn mark_warn_unread(&self) {
        if let Ok(mut r) = self.runtime.lock() {
            r.warn_unread = true;
        }
    }

    pub fn clear_warn_unread(&self) {
        if let Ok(mut r) = self.runtime.lock() {
            r.warn_unread = false;
        }
    }
}

// ---------------------------------------------------------------------------
// 会话标记与崩溃恢复（§6.3）
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SessionMarker {
    pub pid: u32,
    pub started_at: String,
    pub dirty: bool,
}

pub fn write_session_marker(dirty: bool) {
    let marker = SessionMarker {
        pid: std::process::id(),
        started_at: chrono::Local::now().to_rfc3339(),
        dirty,
    };
    if let Ok(text) = serde_json::to_string(&marker) {
        let _ = std::fs::write(paths::session_marker_path(), text.as_bytes());
    }
}

pub fn read_session_marker() -> Option<SessionMarker> {
    let text = std::fs::read_to_string(paths::session_marker_path()).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn clear_session_marker() {
    let _ = std::fs::remove_file(paths::session_marker_path());
}

/// 启动时检测上次是否异常退出（§6.3：**不做自动还原**，只给信息 + 给选择）
pub fn detect_crash_recovery() -> Option<CrashInfo> {
    let marker = read_session_marker()?;
    startup_crash_info(&marker, std::process::id())
}

/// 纯决策函数：必须先检查旧标记，再写入本次启动的新标记。
pub fn startup_crash_info(marker: &SessionMarker, current_pid: u32) -> Option<CrashInfo> {
    if marker.pid == current_pid || !marker.dirty {
        return None;
    }
    let snapshot_id = crate::backup::latest().ok().flatten().map(|s| s.id);
    log::warn!(
        target: "recovery",
        "检测到上次异常退出：pid={} 于 {}，未回滚变更，对应快照 {}",
        marker.pid,
        marker.started_at,
        snapshot_id.clone().unwrap_or_else(|| "无".into())
    );
    Some(CrashInfo {
        detected_at: chrono::Local::now().to_rfc3339(),
        marker: format!("pid={} 启动于 {}", marker.pid, marker.started_at),
        snapshot_id,
    })
}

/// 撤销窗口时长（§5.5.7：5 秒）
pub const CLEAR_UNDO_WINDOW: Duration = Duration::from_secs(5);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_preserves_previous_dirty_marker() {
        let previous = SessionMarker {
            pid: 123,
            started_at: "old".into(),
            dirty: true,
        };
        let current = SessionMarker {
            pid: 456,
            started_at: "new".into(),
            dirty: false,
        };
        assert!(startup_crash_info(&previous, current.pid).is_some());
        assert!(startup_crash_info(&previous, previous.pid).is_none());
        assert!(startup_crash_info(&current, previous.pid).is_none());
    }
}
