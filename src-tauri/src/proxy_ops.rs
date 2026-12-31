//! 系统代理「写」操作的唯一出口（跨平台提权封装）
//!
//! 读操作（`read` / `verify` / `parse_server`）各平台都不需要权限，照旧直接调用。
//! 写操作在 Windows 上写 HKCU，普通权限即可；在 macOS 上必须改
//! SystemConfiguration（`networksetup -setwebproxy` 等），**需要 root**。
//!
//! 因此这里把「写」统一收口：
//!   - `os::system_proxy::proxy_write_needs_root()` 为 false（Windows）→ 进程内直接调；
//!   - 为 true（macOS）→ 走 `elevation::run_elevated`（常驻 helper，回退 osascript）。
//!
//! 调用方语义不变：返回「系统配置变更通知是否成功」（E3004 降级用）。

use crate::error::Result;
use crate::os::system_proxy::{self, ProxyState};
use crate::os::ManualProxy;
use serde_json::json;

/// 任务名（与 `task_runner::execute` 的固定函数表对应）
pub const TASK_WRITE: &str = "proxy_write";
pub const TASK_RESTORE: &str = "proxy_restore";
pub const TASK_CLEAR: &str = "proxy_clear";
pub const TASK_PAC_SET: &str = "proxy_pac_set";

fn via_elevation(task: &str, data: serde_json::Value) -> Result<()> {
    // run_elevated 在 !out.ok 时已把 error 转成 Err，这里只做丢弃
    crate::elevation::run_elevated(task, data, crate::elevation::TASK_TIMEOUT)?;
    Ok(())
}

/// 写入手动代理（逐协议：`enable=false` 即关闭全部协议）。
///
/// 载荷直接用 [`ManualProxy`] 的序列化结果（键名 `enable` / `server` / `https` /
/// `socks` / `bypass`）：`server` 是 HTTP 落点的历史键名，**不能改** ——
/// 常驻 helper 是安装那一刻的可执行文件拷贝，旧版本只认识这几个键中的一个子集
/// （见 `crate::os::ManualProxy` 与 `crate::helper`）。
pub fn write_manual(p: &ManualProxy) -> Result<bool> {
    if system_proxy::proxy_write_needs_root() {
        via_elevation(TASK_WRITE, serde_json::to_value(p)?)?;
        return Ok(system_proxy::notify_changed());
    }
    system_proxy::write_manual(p)?;
    Ok(system_proxy::notify_changed())
}

/// 按给定状态原样还原（含 PAC）
pub fn restore(state: &ProxyState) -> Result<bool> {
    if system_proxy::proxy_write_needs_root() {
        via_elevation(TASK_RESTORE, json!({ "state": state }))?;
        return Ok(system_proxy::notify_changed());
    }
    system_proxy::restore(state)?;
    Ok(system_proxy::notify_changed())
}

/// 彻底清空代理配置（保留绕过列表）
pub fn hard_clear() -> Result<bool> {
    if system_proxy::proxy_write_needs_root() {
        via_elevation(TASK_CLEAR, json!({}))?;
        return Ok(system_proxy::notify_changed());
    }
    system_proxy::hard_clear()?;
    Ok(system_proxy::notify_changed())
}

/// 设置或清除系统 PAC（AutoConfigURL）。
///
/// `Some(url)` 只接受本程序回环 PAC 服务的地址（`clash::pac_server::is_sunet_pac_url`），
/// `None` 为清除。macOS 的 networksetup 需要 root → 走提权任务；Windows 写注册表，
/// 进程内直接写。
pub fn set_pac_url(url: Option<&str>) -> Result<()> {
    if system_proxy::proxy_write_needs_root() {
        via_elevation(TASK_PAC_SET, json!({ "url": url }))?;
        return Ok(());
    }
    system_proxy::set_pac_url(url)
}
