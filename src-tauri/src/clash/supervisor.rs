//! 本机 Mihomo 内核托管器（P2）
//!
//! 职责：
//!   - 手动导入本地 `mihomo` / `mihomo.exe`（复制至 `clash/core/` 并计算记录 SHA-256）
//!   - 启动前校验 SHA-256、合成三层配置、检查并自动避让端口冲突、调用 `-t` 预校验配置
//!   - 以普通权限托管子进程（Windows 加 `CREATE_NO_WINDOW`），等待 `/version` 就绪
//!   - 优雅停止与退出清理，避免残留进程占用端口

use super::controller::ControllerClient;
use super::{secrets, subscription};
use crate::config::ClashConfig;
use crate::error::{AppError, Result, E8003, E8004, E8005};
use crate::paths;
use serde::Serialize;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[cfg(target_os = "windows")]
use std::os::windows::io::AsRawHandle;
#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;
#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Windows Job Object：绑定 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`。
/// 只要主进程 `SuNet.exe` 退出、崩溃、被任务管理器结束或被安装器关闭，
/// 内核会原子级立即回收 `mihomo.exe`，杜绝升级覆盖安装提示「mihomo.exe 正在使用」。
#[cfg(target_os = "windows")]
mod job_guard {
    use crate::os::winapi::{
        AssignProcessToJobObject, CreateJobObjectW, SetInformationJobObject, HANDLE,
    };
    use std::ffi::c_void;
    use std::sync::OnceLock;

    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;
    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: i32 = 9;

    #[repr(C)]
    #[derive(Default)]
    struct JobObjectBasicLimitInformation {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    pub struct JobObjectExtendedLimitInformation {
        basic_limit_information: JobObjectBasicLimitInformation,
        io_info: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    struct SendHandle(HANDLE);
    unsafe impl Send for SendHandle {}
    unsafe impl Sync for SendHandle {}

    fn shared_job() -> Option<HANDLE> {
        static JOB: OnceLock<Option<SendHandle>> = OnceLock::new();
        JOB.get_or_init(|| unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let mut info = JobObjectExtendedLimitInformation::default();
            info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
                (&info as *const JobObjectExtendedLimitInformation) as *const c_void,
                std::mem::size_of::<JobObjectExtendedLimitInformation>() as u32,
            );
            if ok == 0 {
                let _ = crate::os::winapi::CloseHandle(job);
                return None;
            }
            Some(SendHandle(job))
        })
        .as_ref()
        .map(|h| h.0)
    }

    pub fn assign_child(raw_process_handle: HANDLE) {
        if let Some(job) = shared_job() {
            let ok = unsafe { AssignProcessToJobObject(job, raw_process_handle) };
            if ok == 0 {
                log::warn!(target: "clash", "未能将 Mihomo 绑定至进程回收 Job Object");
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn extended_limit_info_matches_win64_abi() {
            if cfg!(target_pointer_width = "64") {
                assert_eq!(std::mem::size_of::<JobObjectExtendedLimitInformation>(), 144);
            }
        }
    }
}

pub const LOCAL_SECRET_REF: &str = "sunet:clash:local-core";

struct RunningCore {
    child: Option<Child>,
    privileged_tun: bool,
    mixed_port: u16,
    controller_port: u16,
}

fn proc_slot() -> &'static Mutex<Option<RunningCore>> {
    static SLOT: OnceLock<Mutex<Option<RunningCore>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

#[derive(Serialize, Clone, Debug)]
pub struct CoreStatusView {
    pub installed: bool,
    pub bundled: bool,
    pub running: bool,
    pub privileged_tun: bool,
    pub binary_path: String,
    pub sha256: String,
    pub version: String,
    pub pid: Option<u32>,
    pub mixed_port: u16,
    pub controller_port: u16,
    pub auto_port_fallback: bool,
    pub auto_start: bool,
    pub active_subscription_id: Option<String>,
    pub enable_tun: bool,
    pub tun_stack: String,
    pub dns_leak_guard: bool,
    pub enable_ipv6: bool,
    pub allow_lan: bool,
    pub sniffer_enabled: bool,
    pub unified_delay: bool,
    pub warnings: Vec<String>,
    pub message: Option<String>,
}

/// DNS 防泄漏与 IPv6 通路检查（供前端状态卡片与诊断包复用）
pub fn dns_leak_warnings(cfg: &ClashConfig) -> Vec<String> {
    let mut warnings = Vec::new();
    if let Ok(list) = crate::os::dns_client::list_interfaces() {
        if let Some(nic) = crate::os::dns_client::pick_in_use(&list) {
            if cfg.core.enable_tun && !nic.v4.is_dhcp {
                warnings.push(format!(
                    "网卡「{}」当前设置了手动 IPv4 DNS（{}），开启 TUN 后建议留意与 Fake-IP 的优先级冲突",
                    nic.alias,
                    nic.v4.servers.join(", ")
                ));
            }
            if cfg.core.dns_leak_guard && !nic.has_v6_global {
                warnings.push(format!(
                    "网卡「{}」无全局 IPv6 通路，如订阅含 IPv6 规则/节点可能拖慢解析，建议关闭 IPv6 或保持直连回退",
                    nic.alias
                ));
            }
        }
    }
    if cfg.core.enable_tun && cfg.core.expected_sha256.trim().is_empty() && bundled_binary_path().is_none() {
        warnings.push("TUN 模式要求已记录内核 SHA-256 摘要，请重新「导入并校验」本地内核".into());
    }
    warnings
}

pub fn managed_binary_path() -> PathBuf {
    let name = if cfg!(target_os = "windows") {
        "mihomo.exe"
    } else {
        "mihomo"
    };
    paths::clash_core_dir().join(name)
}

/// 定位随安装包内置的 Mihomo sidecar（Tauri `externalBin` 会将其置于主程序同级目录）
pub fn bundled_binary_path() -> Option<PathBuf> {
    let name = if cfg!(target_os = "windows") {
        "mihomo.exe"
    } else {
        "mihomo"
    };
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let beside = dir.join(name);
            if beside.is_file() {
                return Some(beside);
            }
        }
    }
    None
}

/// 按优先级解析可用内核：用户显式导入 > 托管目录 > 安装包内置 sidecar
pub fn resolve_binary_with_source(cfg: &ClashConfig) -> Option<(PathBuf, bool)> {
    if !cfg.core.binary_path.trim().is_empty() {
        let p = PathBuf::from(cfg.core.binary_path.trim());
        if p.exists() {
            let is_bundled = bundled_binary_path().is_some_and(|b| b == p);
            return Some((p, is_bundled));
        }
    }
    let managed = managed_binary_path();
    if managed.exists() {
        return Some((managed, false));
    }
    bundled_binary_path().map(|p| (p, true))
}

pub fn resolve_binary(cfg: &ClashConfig) -> Option<PathBuf> {
    resolve_binary_with_source(cfg).map(|(p, _)| p)
}

/// 导入用户本地已有的 Mihomo 二进制，计算 SHA-256 并写入托管目录
pub fn import_binary(src: &Path) -> Result<(String, String, String)> {
    if !src.exists() || !src.is_file() {
        return Err(AppError::coded(E8003).with_detail("指定的内核文件不存在"));
    }
    let dir = paths::clash_core_dir();
    std::fs::create_dir_all(&dir)?;
    let dst = managed_binary_path();
    std::fs::copy(src, &dst)
        .map_err(|e| AppError::coded(E8003).with_detail(format!("复制内核失败：{e}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dst, std::fs::Permissions::from_mode(0o755));
    }
    let hash = crate::util::sha256_file_hex(&dst)
        .map_err(|e| AppError::coded(E8003).with_detail(format!("计算 SHA-256 失败：{e}")))?;
    let ver = query_version(&dst).unwrap_or_else(|| "未知版本".into());
    Ok((dst.to_string_lossy().to_string(), hash, ver))
}

fn query_version(bin: &Path) -> Option<String> {
    let mut cmd = Command::new(bin);
    cmd.arg("-v").stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let out = cmd.output().ok()?;
    let line = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()?
        .trim()
        .to_string();
    (!line.is_empty()).then_some(line)
}

fn port_free(port: u16) -> bool {
    TcpListener::bind(("127.0.0.1", port)).is_ok()
}

fn pick_port(preferred: u16, auto_fallback: bool) -> Result<u16> {
    if port_free(preferred) {
        return Ok(preferred);
    }
    if !auto_fallback {
        return Err(AppError::coded(E8004).with_detail(format!("端口 {preferred} 已被占用")));
    }
    for offset in 1..=50u16 {
        let p = preferred.saturating_add(offset);
        if p > 1024 && port_free(p) {
            return Ok(p);
        }
    }
    Err(AppError::coded(E8004).with_detail(format!("端口 {preferred} 附近未找到空闲端口")))
}

fn verify_config_with_core(bin: &Path, cfg_path: &Path) -> Result<()> {
    let run_once = || {
        let mut cmd = Command::new(bin);
        cmd.args(["-t", "-d"])
            .arg(paths::clash_dir())
            .arg("-f")
            .arg(cfg_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(target_os = "windows")]
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd.output()
            .map_err(|e| AppError::coded(E8004).with_detail(format!("执行内核校验失败：{e}")))
    };
    let mut out = run_once()?;
    if !out.status.success() {
        // 瞬时失败（如运行中内核短暂占用文件）重试一次再判定
        std::thread::sleep(Duration::from_millis(500));
        out = run_once()?;
    }
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let combined = format!("{stderr}{stdout}");
        // mihomo 的启动 info 日志占据输出开头，真正的致命错误通常带 fatal/error
        // 关键字且位于末尾：优先提取关键字行，否则取最后几行，避免截断丢失根因。
        let key_line = combined
            .lines()
            .filter(|l| {
                let low = l.to_ascii_lowercase();
                low.contains("fatal") || low.contains("error") || low.contains("invalid")
                    || low.contains("unsupported") || low.contains("failed")
            })
            .last()
            .map(|l| l.trim().to_string());
        let msg = match key_line {
            Some(l) if !l.is_empty() => l,
            _ => combined
                .lines()
                .filter(|l| !l.trim().is_empty())
                .rev()
                .take(3)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join(" | "),
        };
        log::error!(target: "clash", "Mihomo 配置校验完整输出：\n{combined}");
        return Err(AppError::coded(E8005)
            .with_detail(format!("Mihomo 配置校验失败：{}", msg.chars().take(500).collect::<String>())));
    }
    Ok(())
}

/// 进程内缓存内置内核的 (path, size, mtime, sha256, version)，避免重复哈希 67MB sidecar 与起进程。
/// 文件大小或修改时间一旦变化会自动重算。
fn file_stamp(bin: &Path) -> (u64, Option<std::time::SystemTime>) {
    match std::fs::metadata(bin) {
        Ok(m) => (m.len(), m.modified().ok()),
        Err(_) => (0, None),
    }
}

fn cached_meta(bin: &Path) -> (String, String) {
    type Entry = (PathBuf, u64, Option<std::time::SystemTime>, String, String);
    static META: OnceLock<Mutex<Option<Entry>>> = OnceLock::new();
    let (len, mtime) = file_stamp(bin);
    let lock = META.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = lock.lock() {
        if let Some((p, l, mt, h, v)) = guard.as_ref() {
            if p == bin && *l == len && *mt == mtime && !h.is_empty() {
                return (h.clone(), v.clone());
            }
        }
    }
    let hash = crate::util::sha256_file_hex(bin).unwrap_or_default();
    let ver = query_version(bin).unwrap_or_else(|| "Mihomo（内置）".into());
    if let Ok(mut guard) = lock.lock() {
        *guard = Some((bin.to_path_buf(), len, mtime, hash.clone(), ver.clone()));
    }
    (hash, ver)
}

pub fn status(cfg: &ClashConfig) -> CoreStatusView {
    let resolved = resolve_binary_with_source(cfg);
    let (bin, bundled) = match resolved {
        Some((p, b)) => (Some(p), b),
        None => (None, false),
    };
    let (mut sha256, mut version) = (cfg.core.expected_sha256.clone(), cfg.core.version.clone());
    if let Some(ref p) = bin {
        if bundled || sha256.trim().is_empty() || version.trim().is_empty() {
            let (h, v) = cached_meta(p);
            if sha256.trim().is_empty() {
                sha256 = h;
            }
            if version.trim().is_empty() {
                version = v;
            }
        }
    }
    let mut guard = proc_slot().lock().unwrap_or_else(|e| e.into_inner());
    let (running, priv_tun, pid, mp, cp) = if let Some(ref mut rc) = *guard {
        if let Some(ref mut child) = rc.child {
            match child.try_wait() {
                Ok(None) => (true, rc.privileged_tun, Some(child.id()), rc.mixed_port, rc.controller_port),
                _ => {
                    *guard = None;
                    (false, false, None, cfg.core.mixed_port, cfg.core.controller_port)
                }
            }
        } else if rc.privileged_tun {
            let pid = std::fs::read_to_string(paths::clash_dir().join("tun.pid"))
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok());
            (true, true, pid, rc.mixed_port, rc.controller_port)
        } else {
            *guard = None;
            (false, false, None, cfg.core.mixed_port, cfg.core.controller_port)
        }
    } else {
        (false, false, None, cfg.core.mixed_port, cfg.core.controller_port)
    };
    CoreStatusView {
        installed: bin.is_some(),
        bundled,
        running,
        privileged_tun: priv_tun,
        binary_path: bin
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| managed_binary_path().to_string_lossy().to_string()),
        sha256,
        version,
        pid,
        mixed_port: mp,
        controller_port: cp,
        auto_port_fallback: cfg.core.auto_port_fallback,
        auto_start: cfg.core.auto_start,
        active_subscription_id: cfg.core.active_subscription_id.clone(),
        enable_tun: cfg.core.enable_tun,
        tun_stack: cfg.core.tun_stack.clone(),
        dns_leak_guard: cfg.core.dns_leak_guard,
        enable_ipv6: cfg.core.enable_ipv6,
        allow_lan: cfg.core.allow_lan,
        sniffer_enabled: cfg.core.sniffer_enabled,
        unified_delay: cfg.core.unified_delay,
        warnings: dns_leak_warnings(cfg),
        message: None,
    }
}

pub fn start(cfg: &ClashConfig) -> Result<CoreStatusView> {
    let Some((bin, bundled)) = resolve_binary_with_source(cfg) else {
        return Err(AppError::coded(E8003).with_detail("未检测到内置或导入的 Mihomo 可执行文件"));
    };
    // 用户自定义导入内核若记录了 SHA-256，必须每次从磁盘严格重算比对；
    // 内置 sidecar 按 (path, size, mtime) 缓存摘要，消除重复启动时哈希 67MB 的卡顿
    let effective_sha = if !bundled && !cfg.core.expected_sha256.trim().is_empty() {
        let actual_sha = crate::util::sha256_file_hex(&bin)
            .map_err(|e| AppError::coded(E8003).with_detail(format!("校验内核失败：{e}")))?;
        if !actual_sha.eq_ignore_ascii_case(cfg.core.expected_sha256.trim()) {
            return Err(AppError::coded(E8003).with_detail("内核 SHA-256 与记录不一致，已拒绝启动"));
        }
        cfg.core.expected_sha256.trim().to_string()
    } else if bundled {
        let (h, _) = cached_meta(&bin);
        if h.is_empty() {
            return Err(AppError::coded(E8003).with_detail("校验内置内核失败"));
        }
        h
    } else {
        crate::util::sha256_file_hex(&bin)
            .map_err(|e| AppError::coded(E8003).with_detail(format!("校验内核失败：{e}")))?
    };

    let sub_id = cfg
        .core
        .active_subscription_id
        .as_deref()
        .filter(|s| !s.is_empty() && subscription::profile_file_path(s).exists())
        .or_else(|| {
            cfg.subscriptions
                .iter()
                .find(|s| subscription::profile_file_path(&s.id).exists())
                .map(|s| s.id.as_str())
        });

    // 若已在运行先停掉旧进程，避免端口自占
    stop();

    let mixed_port = pick_port(cfg.core.mixed_port, cfg.core.auto_port_fallback)?;
    let controller_port = pick_port(cfg.core.controller_port, cfg.core.auto_port_fallback)?;
    // 确保本机内核有独立随机 Secret（存系统凭据库）
    let secret = match secrets::get(LOCAL_SECRET_REF)? {
        Some(s) if !s.is_empty() => s,
        _ => {
            let gen = uuid::Uuid::new_v4().simple().to_string();
            secrets::set(LOCAL_SECRET_REF, &gen)?;
            gen
        }
    };

    let extra_rules = if cfg.gfwlist.enabled && cfg.gfwlist.inject_to_core {
        super::gfwlist::load_cache()
            .map(|c| super::gfwlist::build_clash_rules(&c, &cfg.gfwlist.target_group))
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let compose_opt = subscription::RuntimeComposeOptions {
        mixed_port,
        controller_port,
        secret: Some(&secret),
        enable_tun: cfg.core.enable_tun,
        tun_stack: &cfg.core.tun_stack,
        dns_leak_guard: cfg.core.dns_leak_guard,
        enable_ipv6: cfg.core.enable_ipv6,
        allow_lan: cfg.core.allow_lan,
        sniffer_enabled: cfg.core.sniffer_enabled,
        unified_delay: cfg.core.unified_delay,
        extra_rules,
    };

    // 开箱即用：无已同步订阅时自动合成最小安全默认配置（DIRECT + 可视化覆写 + GFWList）
    let runtime_cfg = match sub_id {
        Some(id) => subscription::compose_runtime_config(id, &cfg.overrides, &compose_opt)?,
        None => subscription::compose_default_runtime_config(&cfg.overrides, &compose_opt)?,
    };
    verify_config_with_core(&bin, &runtime_cfg)?;

    let need_priv_tun = cfg.core.enable_tun && !crate::os::privilege::is_elevated();
    if need_priv_tun {
        crate::elevation::run_elevated(
            "clash_tun_start",
            serde_json::json!({
                "binary_path": bin.to_string_lossy().to_string(),
                "expected_sha256": effective_sha,
                "config_path": runtime_cfg.to_string_lossy().to_string(),
                "clash_dir": paths::clash_dir().to_string_lossy().to_string(),
            }),
            crate::elevation::TASK_TIMEOUT,
        )?;
        let mut guard = proc_slot().lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(RunningCore {
            child: None,
            privileged_tun: true,
            mixed_port,
            controller_port,
        });
    } else {
        let mut cmd = Command::new(&bin);
        cmd.arg("-d")
            .arg(paths::clash_dir())
            .arg("-f")
            .arg(&runtime_cfg)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(target_os = "windows")]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let child = cmd
            .spawn()
            .map_err(|e| AppError::coded(E8004).with_detail(format!("启动 Mihomo 失败：{e}")))?;
        #[cfg(target_os = "windows")]
        job_guard::assign_child(child.as_raw_handle() as crate::os::winapi::HANDLE);
        let mut guard = proc_slot().lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(RunningCore {
            child: Some(child),
            privileged_tun: cfg.core.enable_tun,
            mixed_port,
            controller_port,
        });
    }

    // 轮询 `/version` 等待就绪（最长 5s）
    let client = ControllerClient::new(format!("http://127.0.0.1:{controller_port}"), Some(secret));
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut ready = false;
    while Instant::now() < deadline {
        if client.version().is_ok() {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    if !ready {
        stop();
        return Err(AppError::coded(E8004).with_detail("Mihomo 启动后 5 秒内未响应 Controller"));
    }
    log::info!(
        target: "clash",
        "本机 Mihomo 内核已就绪（mixed={mixed_port}, controller={controller_port}, tun={}, bundled={bundled}, sub={}）",
        cfg.core.enable_tun,
        sub_id.unwrap_or("default")
    );
    Ok(status(cfg))
}

/// 停止非提权的内置子进程（退出应用时调用，避免遗留孤儿进程占端口）
pub fn stop_if_child() {
    let has_child = proc_slot()
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|rc| rc.child.is_some() && !rc.privileged_tun))
        .unwrap_or(false);
    if has_child {
        stop();
    }
}

pub fn stop() {
    let taken = {
        let mut guard = proc_slot().lock().unwrap_or_else(|e| e.into_inner());
        guard.take()
    };
    if let Some(mut rc) = taken {
        if let Some(ref mut child) = rc.child {
            let _ = child.kill();
            let _ = child.wait();
            if rc.privileged_tun {
                let _ = crate::os::dns_client::flush();
            }
            log::info!(target: "clash", "已停止本机 Mihomo 内核");
        } else if rc.privileged_tun {
            stop_privileged_tun();
        }
        return;
    }
    // 兜底回收：应用重启/崩溃后 `proc_slot()` 为空，但上一会话的提权 TUN 进程 PID 仍留在 `tun.pid`。
    // 不清理会导致旧进程一直占着 7897/9097 与 Meta 虚拟网卡。
    if paths::clash_dir().join("tun.pid").is_file() {
        stop_privileged_tun();
    }
}

fn stop_privileged_tun() {
    let _ = crate::elevation::run_elevated(
        "clash_tun_stop",
        serde_json::json!({
            "clash_dir": paths::clash_dir().to_string_lossy().to_string(),
        }),
        crate::elevation::TASK_TIMEOUT,
    );
    log::info!(target: "clash", "已停止提权 TUN Mihomo 内核并刷新 DNS 缓存");
}
