//! 提权子进程的任务分派（设计方案 §1.4.4 ①）
//!
//! 硬性约束：子进程**不进 Tauri setup**、不创建窗口、不注册托盘、不加载 WebView2。
//! 分流放在 `main()` 的第一次判断里，这是模型 C 的核心安全边界（§10 提权面）。
//!
//! 载荷是纯数据（JSON），这里只按 `task` 名分派到一张固定函数表，
//! 不做任何动态派发、不执行表达式。

use crate::error::{AppError, Result, E1004};
use crate::ipc::{ApplyStep, Payload, TaskOutput};
use crate::os::dns_client::{self, AddressFamily};
use crate::os::hosts_file::{self, HostsEntry};
use crate::os::system_proxy::{self, ProxyState};
use serde_json::Value;

/// 任务白名单：载荷校验与批处理都用它。
///
/// 对 crate 内可见，是为了让 `apply.rs` 的单测能断言"组装出来的子任务名一定在白名单里"
/// —— 名字写错时整批会被子进程按 E1004 拒掉，这种错误不该等到运行时才发现。
pub(crate) const KNOWN_TASKS: &[&str] = &[
    "hosts_apply",
    "hosts_restore",
    "dns_set",
    "dns_reset",
    "dns_flush",
    "proxy_write",
    "proxy_restore",
    "proxy_clear",
    "proxy_pac_set",
    "probe",
    // 登录自启计划任务（任务库只有管理员可写 → 只能在提权进程里做）
    "autostart_set",
    // 批处理外壳：内部只允许上面这些子任务，且不允许嵌套自己
    "batch",
    // 静默提权通道的安装 / 卸载（仅 Windows 有效；必须在提权进程里执行）
    "silent_install",
    "silent_uninstall",
    // 本机 Mihomo TUN 按需提权启停（P3：强制校验 SHA-256 + 固定参数 + 退出 flush DNS）
    "clash_tun_start",
    "clash_tun_stop",
];

pub struct TaskArgs {
    pub task: String,
    pub in_path: String,
    pub out_path: String,
}

/// main() 第一行调用：解析 --task 参数，命中则说明自己是提权子进程
pub fn parse_task_arg() -> Option<TaskArgs> {
    let args: Vec<String> = std::env::args().collect();
    let mut task = None;
    let mut in_path = None;
    let mut out_path = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--task" if i + 1 < args.len() => {
                task = Some(args[i + 1].clone());
                i += 2;
            }
            "--in" if i + 1 < args.len() => {
                in_path = Some(args[i + 1].clone());
                i += 2;
            }
            "--out" if i + 1 < args.len() => {
                out_path = Some(args[i + 1].clone());
                i += 2;
            }
            _ => i += 1,
        }
    }
    match (task, in_path, out_path) {
        (Some(task), Some(in_path), Some(out_path)) => Some(TaskArgs {
            task,
            in_path,
            out_path,
        }),
        _ => None,
    }
}

/// 提权子进程主流程：执行 → 写结果文件 → 返回退出码
pub fn run_and_exit(args: TaskArgs) -> i32 {
    // 子进程也要记日志（写到提权身份对应的 %APPDATA%，父进程只记载荷/结果路径）
    crate::logging::init(&crate::paths::logs_dir(), log::LevelFilter::Info, true, 7);
    let exe = std::env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    log::info!(
        target: "task",
        "提权子进程启动：task={} exe={exe} in={} out={}",
        args.task,
        crate::paths::ipc_dir().display(),
        args.out_path
    );

    let result: Result<TaskOutput> = (|| {
        if !KNOWN_TASKS.contains(&args.task.as_str()) {
            return Err(AppError::coded(E1004).with_detail(format!("未知任务名：{}", args.task)));
        }
        let payload: Payload = crate::ipc::read_payload(&args.in_path)?;
        if payload.task != args.task {
            return Err(AppError::coded(E1004).with_detail("载荷中的任务名与命令行不一致"));
        }
        Ok(execute(&payload.task, &payload.data))
    })();

    let (output, exit_code) = match result {
        Ok(out) => {
            let code = if out.ok {
                0
            } else {
                out.error.as_ref().map(|e| e.exit_code()).unwrap_or(6)
            };
            (out, code)
        }
        Err(err) => {
            let code = err.exit_code();
            (TaskOutput::fail(err), code)
        }
    };

    if let Err(e) = crate::ipc::write_output(&args.out_path, &output) {
        log::error!(target: "task", "写出结果文件失败：{e}");
    }
    log::info!(target: "task", "提权子进程退出：task={} code={exit_code}", args.task);
    exit_code
}

/// 固定函数表分派（不做动态求值）
pub fn execute(task: &str, data: &Value) -> TaskOutput {
    // 提权身份不一定跟我们住同一个家目录：macOS 的常驻 helper 由 launchd 以 root 拉起，
    // HOME 是 `/var/root`（launchd 也可能干脆不给 HOME，此时 `paths::home_dir()` 退回
    // `/tmp`），而日志、代用还原点都按 `paths::appdata_dir()` / `logs_dir()` / `ipc_dir()`
    // 定位 —— 这些目录在 root 家目录下并不存在，第一次写就是 ENOENT，用户看到的是
    // 「[E0000] 内部错误（No such file or directory (os error 2)）」，指不出是哪里。
    // 这里按当前身份把目录补齐（幂等，代价可忽）。
    let _ = crate::paths::ensure_dirs();
    match task {
        // 批处理：一次提权跑多个子任务（见 batch 的说明）
        "batch" => batch(data),
        "probe" => TaskOutput::ok().with_step(ApplyStep {
            kind: "probe".into(),
            applied: true,
            verified: true,
            message: format!(
                "提权任务通道正常：已提权={}，用户={}",
                crate::os::privilege::is_elevated(),
                crate::os::fs_security::current_user_sid().unwrap_or_else(|| "未知".into())
            ),
        }),
        "hosts_apply" => hosts_apply(data),
        "hosts_restore" => hosts_restore(data),
        "dns_set" => dns_set(data),
        "dns_reset" => dns_reset(data),
        "dns_flush" => {
            let r = crate::critsec::with_critical_section(dns_client::flush);
            match r {
                Ok(_) => TaskOutput::ok().with_step(ok_step("dns", "DNS 缓存已刷新")),
                Err(e) => TaskOutput::fail(e),
            }
        }
        // ── 代理写任务（macOS 专用路径：networksetup 需要 root）──
        // Windows 不会走到这里（proxy_write_needs_root() = false，进程内直接写）
        "proxy_write" => proxy_write(data),
        "proxy_restore" => proxy_restore(data),
        "proxy_clear" => proxy_clear(),
        "proxy_pac_set" => proxy_pac_set(data),
        // ── 登录自启的计划任务（任务库只有管理员可写）──
        "autostart_set" => autostart_set(data),
        // ── 静默提权通道（Windows 计划任务）的安装 / 卸载 ──
        // 装/删一个 `RL HIGHEST` 的计划任务本身就需要管理员，所以只能在提权进程里做。
        "silent_install" | "silent_uninstall" => silent_channel(task == "silent_install"),
        // ── 本机 Mihomo TUN 模式按需提权启停（严格白名单校验 SHA-256 + 固定参数）──
        "clash_tun_start" => clash_tun_start(data),
        "clash_tun_stop" => clash_tun_stop(data),
        other => {
            TaskOutput::fail(AppError::coded(E1004).with_detail(format!("未知任务名：{other}")))
        }
    }
}

/// autostart_set：创建 / 删除「登录时静默启动」的计划任务（载荷 `{ enable: bool }`）。
///
/// 必须在提权进程里执行：任务库 `C:\Windows\System32\Tasks` 只有管理员可写，
/// 主进程是 asInvoker，直接调 `schtasks /Create` 必定被拒（实测退出码 1）。
#[cfg(target_os = "windows")]
fn autostart_set(data: &Value) -> TaskOutput {
    let enable = data["enable"].as_bool().unwrap_or(false);
    match crate::os::autostart::apply(enable) {
        Ok(()) => TaskOutput::ok().with_step(ok_step(
            "autostart",
            if enable {
                "已创建登录自启计划任务（SuNet）"
            } else {
                "已删除登录自启计划任务"
            },
        )),
        Err(e) => {
            let mut out = TaskOutput::fail(e.clone());
            out.steps.push(bad_step("autostart", e.to_string()));
            out
        }
    }
}

/// 非 Windows 不会走到这里（macOS 的自启用 LaunchAgent，在命令层直接处理）
#[cfg(not(target_os = "windows"))]
fn autostart_set(_data: &Value) -> TaskOutput {
    TaskOutput::fail(AppError::coded(E1004).with_detail("该任务仅 Windows 可用"))
}

/// 严格校验并启动本机 Mihomo TUN 进程（绝不接受任意命令行或未校验二进制）
fn clash_tun_start(data: &Value) -> TaskOutput {
    use std::path::Path;
    use std::process::{Command, Stdio};

    let Some(bin_s) = data["binary_path"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return TaskOutput::fail(AppError::coded(E1004).with_detail("缺少 binary_path"));
    };
    let Some(expected_sha) = data["expected_sha256"].as_str().map(str::trim) else {
        return TaskOutput::fail(
            AppError::coded(E1004).with_detail("TUN 启动必须提供 expected_sha256"),
        );
    };
    if expected_sha.len() != 64 || !expected_sha.chars().all(|c| c.is_ascii_hexdigit()) {
        return TaskOutput::fail(AppError::coded(E1004).with_detail("expected_sha256 格式非法"));
    }
    let Some(cfg_s) = data["config_path"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return TaskOutput::fail(AppError::coded(E1004).with_detail("缺少 config_path"));
    };
    let Some(dir_s) = data["clash_dir"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return TaskOutput::fail(AppError::coded(E1004).with_detail("缺少 clash_dir"));
    };
    let bin = Path::new(bin_s);
    let cfg = Path::new(cfg_s);
    let clash_dir = Path::new(dir_s);
    let fname = bin.file_name().and_then(|s| s.to_str()).unwrap_or("");
    if !matches!(fname, "mihomo" | "mihomo.exe") {
        return TaskOutput::fail(AppError::coded(E1004).with_detail(format!(
            "仅允许受控内核文件名（mihomo/mihomo.exe），拒绝：{fname}"
        )));
    }
    if cfg.file_name().and_then(|s| s.to_str()) != Some("runtime-config.yaml") {
        return TaskOutput::fail(
            AppError::coded(E1004).with_detail("config_path 必须为 runtime-config.yaml"),
        );
    }
    if !bin.exists() || !cfg.exists() || !clash_dir.is_dir() {
        return TaskOutput::fail(
            AppError::coded(crate::error::E8003).with_detail("内核或配置文件不存在"),
        );
    }
    let actual_sha = match crate::util::sha256_file_hex(bin) {
        Ok(h) => h,
        Err(e) => {
            return TaskOutput::fail(
                AppError::coded(crate::error::E8003).with_detail(format!("校验 SHA-256 失败：{e}")),
            );
        }
    };
    if !actual_sha.eq_ignore_ascii_case(expected_sha) {
        return TaskOutput::fail(
            AppError::coded(crate::error::E8003)
                .with_detail("内核 SHA-256 校验不匹配，拒绝提权执行"),
        );
    }

    let mut cmd = Command::new(bin);
    cmd.arg("-d")
        .arg(clash_dir)
        .arg("-f")
        .arg(cfg)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    match cmd.spawn() {
        Ok(child) => {
            let pid = child.id();
            let _ = std::fs::write(clash_dir.join("tun.pid"), pid.to_string());
            TaskOutput::ok().with_step(ok_step(
                "clash_tun",
                format!("已启动提权 Mihomo TUN（PID {pid}）"),
            ))
        }
        Err(e) => TaskOutput::fail(
            AppError::coded(crate::error::E8004).with_detail(format!("启动 TUN 内核失败：{e}")),
        ),
    }
}

/// 停止记录在 `tun.pid` 中的提权 Mihomo TUN 进程并刷新 DNS 缓存（避免残留 Fake-IP）
fn clash_tun_stop(data: &Value) -> TaskOutput {
    let Some(dir_s) = data["clash_dir"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return TaskOutput::fail(AppError::coded(E1004).with_detail("缺少 clash_dir"));
    };
    let pid_file = std::path::Path::new(dir_s).join("tun.pid");
    if let Ok(text) = std::fs::read_to_string(&pid_file) {
        if let Ok(pid) = text.trim().parse::<u32>() {
            #[cfg(target_os = "windows")]
            {
                use std::os::windows::process::CommandExt;
                let _ = std::process::Command::new("taskkill")
                    .args(["/PID", &pid.to_string(), "/F", "/T"])
                    .creation_flags(0x0800_0000)
                    .output();
            }
            #[cfg(unix)]
            stop_unix_tun_pid(pid);
        }
        let _ = std::fs::remove_file(&pid_file);
    }
    let _ = crate::critsec::with_critical_section(dns_client::flush);
    TaskOutput::ok().with_step(ok_step("clash_tun", "已停止 TUN 内核并刷新 DNS 缓存"))
}

#[cfg(unix)]
fn is_mihomo_comm(comm_output: &str) -> bool {
    let trimmed = comm_output.trim();
    if trimmed.is_empty() {
        return false;
    }
    std::path::Path::new(trimmed)
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|name| name == "mihomo")
}

/// 停止记录在 `tun.pid` 中的 Unix Mihomo 进程：
///   1) 先校验 PID 确实对应 `mihomo` 可执行文件，防止 PID 复用或被篡改导致 root 误杀任意进程；
///   2) 发送 SIGTERM 后短轮询等待退出，超时再补 SIGKILL，避免重启时端口/`utun*` 仍被占用。
#[cfg(unix)]
fn stop_unix_tun_pid(pid: u32) {
    if pid == 0 || pid > i32::MAX as u32 {
        return;
    }
    let cpid = pid as libc::pid_t;
    let alive = unsafe { libc::kill(cpid, 0) } == 0;
    if !alive {
        return;
    }
    let ps_ok = std::process::Command::new("/bin/ps")
        .args(["-o", "comm=", "-p", &pid.to_string()])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .is_some_and(|o| is_mihomo_comm(&String::from_utf8_lossy(&o.stdout)));
    if !ps_ok {
        log::warn!(
            target: "task",
            "tun.pid 记录的 PID {pid} 不是 mihomo 进程（可能已退出或 PID 被复用），跳过发送信号"
        );
        return;
    }
    unsafe {
        libc::kill(cpid, libc::SIGTERM);
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(2000);
    while std::time::Instant::now() < deadline {
        if unsafe { libc::kill(cpid, 0) } != 0 {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    unsafe {
        libc::kill(cpid, libc::SIGKILL);
    }
    let kill_deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
    while std::time::Instant::now() < kill_deadline {
        if unsafe { libc::kill(cpid, 0) } != 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// 静默提权通道（Windows 计划任务）的安装 / 卸载。
///
/// 装上之后，hosts / DNS 的写入不再需要逐次 UAC（见 `elevation_task.rs`）。
/// 非 Windows 平台没有这条通道，`elevation_task::install` 会返回「仅 Windows 可用」。
fn silent_channel(install: bool) -> TaskOutput {
    let r = if install {
        crate::elevation_task::install()
    } else {
        crate::elevation_task::uninstall()
    };
    match r {
        Ok(msg) => TaskOutput::ok().with_step(ok_step("elevation", msg)),
        Err(e) => {
            let mut out = TaskOutput::fail(e.clone());
            out.steps.push(bad_step("elevation", e.to_string()));
            out
        }
    }
}

/// batch：把一串子任务按顺序放进**同一个提权进程**里执行。
///
/// 动机：一次方案切换要写 hosts 与 DNS 两层，而两层都必须提权 —— 原先各起一个提权
/// 进程，Windows 上就是连着弹两次 UAC。合并后只起一次；子任务顺序与父进程原先的
/// 逐层调用顺序完全一致，失败即停（与父进程 short-circuit 的语义一致），已完成
/// 的步骤照实上报，父进程据此判断哪些层已落地、要回滚哪些层。
///
/// 安全约束：子任务仍然只能来自 [`KNOWN_TASKS`] 白名单，且**禁止嵌套 batch** ——
/// 否则一个载荷就能把子进程拖进自增递归。
fn batch(data: &Value) -> TaskOutput {
    let Some(ops) = data["ops"].as_array() else {
        return TaskOutput::fail(AppError::coded(E1004).with_detail("缺少 ops 数组"));
    };
    if ops.is_empty() {
        return TaskOutput::fail(AppError::coded(E1004).with_detail("ops 为空"));
    }

    let mut out = TaskOutput::ok();
    for op in ops {
        let name = match op["task"].as_str() {
            Some(n) => n,
            None => {
                return TaskOutput::fail(AppError::coded(E1004).with_detail("op 缺少 task 字段"))
            }
        };
        if name == "batch" || !KNOWN_TASKS.contains(&name) {
            return TaskOutput::fail(
                AppError::coded(E1004).with_detail(format!("batch 不接受子任务：{name}")),
            );
        }
        let sub = op.get("data").cloned().unwrap_or(Value::Null);
        let TaskOutput {
            ok,
            steps: sub_steps,
            extra,
            error,
            ..
        } = execute(name, &sub);
        if !extra.is_null() {
            out.extra = extra;
        }
        let reported = sub_steps.len();
        out.steps.extend(sub_steps);
        if !ok {
            // 失败即停：后面的层一步都不执行，父进程按已上报的步骤决定回滚。
            //
            // 个别子任务在「载荷本身不合法」时会直接失败、一条步骤都不上报
            // （例如 proxy_restore 的 state 解析失败）—— 这里补一条，
            // 保证每次失败都能在报告里看到，也让「已上报步骤数」这个信号可靠：
            // 父进程正是靠它反推哪些层已经落地。
            if reported == 0 {
                let why = error
                    .as_ref()
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "未知错误".to_string());
                out.steps
                    .push(bad_step("batch", format!("子任务 {name} 失败：{why}")));
            }
            out.ok = false;
            out.error = error;
            break;
        }
    }
    out
}

fn ok_step(kind: &str, msg: impl Into<String>) -> ApplyStep {
    ApplyStep {
        kind: kind.to_string(),
        applied: true,
        verified: true,
        message: msg.into(),
    }
}

fn bad_step(kind: &str, msg: impl Into<String>) -> ApplyStep {
    ApplyStep {
        kind: kind.to_string(),
        applied: false,
        verified: false,
        message: msg.into(),
    }
}

fn hosts_apply(data: &Value) -> TaskOutput {
    let entries: Vec<HostsEntry> = match serde_json::from_value(data["entries"].clone()) {
        Ok(v) => v,
        Err(e) => {
            return TaskOutput::fail(
                AppError::coded(E1004).with_detail(format!("entries 字段解析失败：{e}")),
            )
        }
    };
    // 锁包住「读—改—写」全过程
    let r = crate::critsec::with_critical_section(|| hosts_file::apply(&entries));
    match r {
        Ok(rep) => TaskOutput {
            ok: true,
            steps: vec![ok_step(
                "hosts",
                format!(
                    "写入 {} 条（启用 {}），{} 字节，耗时 {}ms{}",
                    rep.total_entries,
                    rep.enabled_entries,
                    rep.bytes,
                    rep.elapsed_ms,
                    if rep.used_fallback {
                        "，走了回退路径"
                    } else {
                        ""
                    }
                ),
            )],
            rolled_back: false,
            recovery_required: false,
            extra: serde_json::to_value(&rep).unwrap_or(Value::Null),
            error: None,
        },
        Err(e) => {
            let mut out = TaskOutput::fail(e.clone());
            out.steps.push(bad_step("hosts", e.to_string()));
            out
        }
    }
}

fn hosts_restore(data: &Value) -> TaskOutput {
    let hex = data["raw_hex"].as_str().unwrap_or("");
    let bytes = match crate::util::decode_hex(hex) {
        Some(b) => b,
        None => {
            return TaskOutput::fail(
                AppError::coded(E1004).with_detail("raw_hex 字段不是合法十六进制"),
            )
        }
    };
    let r = crate::critsec::with_critical_section(|| hosts_file::restore_raw(&bytes));
    match r {
        Ok(_) => TaskOutput::ok().with_step(ok_step("hosts", "hosts 已逐字节还原")),
        Err(e) => {
            let mut out = TaskOutput::fail(e.clone());
            out.steps.push(bad_step("hosts", e.to_string()));
            out
        }
    }
}

fn dns_set(data: &Value) -> TaskOutput {
    let alias = match data["alias"].as_str() {
        Some(a) => a.to_string(),
        None => return TaskOutput::fail(AppError::coded(E1004).with_detail("缺少 alias")),
    };
    let v4: Option<Vec<String>> = data
        .get("v4")
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    let v6: Option<Vec<String>> = data
        .get("v6")
        .and_then(|v| serde_json::from_value(v.clone()).ok());

    match crate::critsec::with_critical_section(|| {
        Ok(set_dns_families(
            &alias,
            v4.as_ref(),
            v6.as_ref(),
            |alias, family, list| dns_client::set(alias, family, list),
        ))
    }) {
        Ok((steps, error)) => {
            // 把逐协议族的成败结构化带出，父事务据此逐对象记录，而不是只看整体 ok。
            let families: Vec<serde_json::Value> = steps
                .iter()
                .map(|s| {
                    serde_json::json!({
                        "applied": s.applied,
                        "verified": s.verified,
                        "message": s.message,
                    })
                })
                .collect();
            TaskOutput {
                ok: error.is_none(),
                steps,
                rolled_back: false,
                recovery_required: error.is_some(),
                extra: serde_json::json!({ "families": families }),
                error,
            }
        }
        Err(e) => {
            let mut out = TaskOutput::fail(e.clone());
            out.steps.push(bad_step("dns", e.to_string()));
            out
        }
    }
}

/// 逐协议族执行 DNS，并保留所有已完成的步骤；部分失败时父事务仍可准确回滚。
fn set_dns_families(
    alias: &str,
    v4: Option<&Vec<String>>,
    v6: Option<&Vec<String>>,
    mut set: impl FnMut(&str, AddressFamily, &Vec<String>) -> Result<()>,
) -> (Vec<ApplyStep>, Option<AppError>) {
    let mut steps = Vec::new();
    let mut first_error = None;
    for (family, list) in [(AddressFamily::V4, v4), (AddressFamily::V6, v6)] {
        let Some(list) = list else { continue };
        let result = set(alias, family, list);
        let message = match &result {
            Ok(_) if list.is_empty() => format!("{} 已还原为自动获取", family.label()),
            Ok(_) => format!("{} → {}", family.label(), list.join(", ")),
            Err(e) => e.to_string(),
        };
        match result {
            Ok(_) => steps.push(ok_step("dns", message)),
            Err(e) => {
                steps.push(bad_step("dns", message));
                first_error = Some(e);
                // 与批次任务一致：首错即停，避免 IPv4 已失败时再改 IPv6，
                // 制造更大的部分写入面。已成功的 IPv4 步骤仍交给父事务回滚。
                break;
            }
        }
    }
    (steps, first_error)
}

fn dns_reset(data: &Value) -> TaskOutput {
    let alias = match data["alias"].as_str() {
        Some(a) => a.to_string(),
        None => return TaskOutput::fail(AppError::coded(E1004).with_detail("缺少 alias")),
    };
    let family = match data.get("family").and_then(|v| v.as_str()) {
        Some("v4") | Some("V4") => Some(AddressFamily::V4),
        Some("v6") | Some("V6") => Some(AddressFamily::V6),
        _ => None,
    };
    let r = crate::critsec::with_critical_section(|| dns_client::reset(&alias, family));
    match r {
        Ok(_) => TaskOutput::ok().with_step(ok_step(
            "dns",
            match family {
                Some(f) => format!("{} 已还原为自动获取", f.label()),
                None => "IPv4 / IPv6 均已还原为自动获取".to_string(),
            },
        )),
        Err(e) => {
            let mut out = TaskOutput::fail(e.clone());
            out.steps.push(bad_step("dns", e.to_string()));
            out
        }
    }
}

/// proxy_write：写入手动代理（逐协议；`enable=false` 即关闭全部协议）
///
/// 载荷：`{ enable: bool, server: "host:port", https: "host:port"|null,
/// socks: "host:port"|null, bypass: String }`。
///
/// 直接用 [`crate::os::ManualProxy`] 反序列化（键名与它一一对应）。
/// `https` / `socks` 缺失或为 null 都当"关闭该协议"——旧版 GUI 只发前三个键，
/// 于是旧界面的行为（只写 HTTP）在这儿自然保持（见 `os::ManualProxy` 的说明）。
fn proxy_write(data: &Value) -> TaskOutput {
    let p: crate::os::ManualProxy = match serde_json::from_value(data.clone()) {
        Ok(p) => p,
        Err(e) => {
            let mut out = TaskOutput::fail(crate::error::AppError::new(
                crate::error::E1004,
                format!("代理载荷解析失败：{e}"),
            ));
            out.steps
                .push(bad_step("proxy", format!("代理载荷解析失败：{e}")));
            return out;
        }
    };
    let enable = p.enable;
    let r = crate::critsec::with_critical_section(|| system_proxy::write_manual(&p));
    match r {
        Ok(_) => TaskOutput::ok().with_step(ok_step(
            "proxy",
            if enable {
                "系统代理已启用（回读校验由调用方完成）".to_string()
            } else {
                "手动代理已关闭".to_string()
            },
        )),
        Err(e) => {
            let mut out = TaskOutput::fail(e.clone());
            out.steps.push(bad_step("proxy", e.to_string()));
            out
        }
    }
}

/// proxy_restore：按操作前的快照原样还原（含 PAC）
///
/// 载荷：`{ state: ProxyState }`
fn proxy_restore(data: &Value) -> TaskOutput {
    let state: ProxyState = match serde_json::from_value(data["state"].clone()) {
        Ok(s) => s,
        Err(e) => {
            return TaskOutput::fail(
                AppError::coded(E1004).with_detail(format!("state 字段解析失败：{e}")),
            )
        }
    };
    let r = crate::critsec::with_critical_section(|| system_proxy::restore(&state));
    match r {
        Ok(_) => TaskOutput::ok().with_step(ok_step("proxy", "系统代理已按快照还原")),
        Err(e) => {
            let mut out = TaskOutput::fail(e.clone());
            out.steps.push(bad_step("proxy", e.to_string()));
            out
        }
    }
}

/// proxy_clear：彻底清空代理配置（保留绕过列表）
fn proxy_clear() -> TaskOutput {
    let r = crate::critsec::with_critical_section(system_proxy::hard_clear);
    match r {
        Ok(_) => TaskOutput::ok().with_step(ok_step("proxy", "系统代理配置已清空")),
        Err(e) => {
            let mut out = TaskOutput::fail(e.clone());
            out.steps.push(bad_step("proxy", e.to_string()));
            out
        }
    }
}

/// proxy_pac_set：设置 / 清除系统 PAC（AutoConfigURL）。
///
/// 载荷：`{ url: "http://127.0.0.1:<port>/sunet-gfwlist.pac" | null }`。
/// 仅接受 SuNet 自己的回环 PAC 地址（或 null）—— 提权任务不能被当成写任意 PAC 的通道。
fn proxy_pac_set(data: &Value) -> TaskOutput {
    let url = match data.get("url") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if crate::clash::pac_server::is_sunet_pac_url(s) => Some(s.as_str()),
        _ => {
            return TaskOutput::fail(
                AppError::coded(E1004).with_detail("url 必须是 SuNet 回环 PAC 地址或 null"),
            )
        }
    };
    let r = crate::critsec::with_critical_section(|| system_proxy::set_pac_url(url));
    match r {
        Ok(_) => TaskOutput::ok().with_step(ok_step(
            "proxy",
            if url.is_some() {
                "系统 PAC 已设置为 SuNet 回环 PAC"
            } else {
                "系统 PAC 已清除"
            }
            .to_string(),
        )),
        Err(e) => {
            let mut out = TaskOutput::fail(e.clone());
            out.steps.push(bad_step("proxy", e.to_string()));
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_roundtrip() {
        let data = vec![0u8, 1, 15, 16, 255, 128];
        let hex = crate::util::encode_hex(&data);
        assert_eq!(hex, "00010f10ff80");
        assert_eq!(crate::util::decode_hex(&hex).unwrap(), data);
    }

    #[test]
    fn unknown_task_rejected() {
        let out = execute("rm_rf", &serde_json::json!({}));
        assert!(!out.ok);
        assert_eq!(out.error.unwrap().code, E1004);
    }

    #[test]
    fn dns_set_requires_alias() {
        let out = execute("dns_set", &serde_json::json!({ "v4": [] }));
        assert!(!out.ok);
    }

    #[test]
    fn dns_partial_success_keeps_ipv4_step() {
        let (steps, error) = set_dns_families(
            "Ethernet",
            Some(&vec!["1.1.1.1".into()]),
            Some(&vec!["2606:4700:4700::1111".into()]),
            |_, family, _| {
                if family == AddressFamily::V4 {
                    Ok(())
                } else {
                    Err(AppError::internal("v6 failed"))
                }
            },
        );
        assert!(error.is_some());
        assert_eq!(steps.len(), 2);
        assert!(steps[0].applied && steps[0].message.contains("IPv4"));
        assert!(!steps[1].applied && steps[1].message.contains("v6 failed"));
    }

    /// 故障注入（DNS）：IPv4 成功、IPv6 失败 —— 不止看返回值，还要验证“最终系统状态”
    /// 确实只改了 IPv4，IPv6 保持原样（未被误写）。
    #[test]
    fn dns_partial_success_final_state_only_v4_changed() {
        use std::cell::RefCell;
        use std::collections::BTreeMap;
        let fake: RefCell<BTreeMap<&'static str, Vec<String>>> = RefCell::new(BTreeMap::new());
        let v4 = vec!["1.1.1.1".to_string()];
        let v6 = vec!["2606:4700:4700::1111".to_string()];
        let (steps, error) =
            set_dns_families("Ethernet", Some(&v4), Some(&v6), |_, family, list| {
                if family == AddressFamily::V6 {
                    return Err(AppError::internal("v6 failed"));
                }
                fake.borrow_mut().insert(family.label(), list.clone());
                Ok(())
            });
        assert!(error.is_some());
        assert_eq!(steps.len(), 2);
        assert!(steps[0].applied && steps[0].message.contains("IPv4"));
        assert!(!steps[1].applied);
        // 验证最终系统状态：IPv4 已改成新值，IPv6 根本没被写
        assert_eq!(fake.borrow().get("IPv4"), Some(&v4));
        assert!(fake.borrow().get("IPv6").is_none());
    }

    #[test]
    fn dns_ipv4_failure_stops_before_ipv6() {
        let mut seen = Vec::new();
        let (steps, error) = set_dns_families(
            "Ethernet",
            Some(&vec!["1.1.1.1".into()]),
            Some(&vec!["2606:4700:4700::1111".into()]),
            |_, family, _| {
                seen.push(family);
                Err(AppError::internal("v4 failed"))
            },
        );
        assert!(error.is_some());
        assert_eq!(seen, vec![AddressFamily::V4]);
        assert_eq!(steps.len(), 1);
        assert!(!steps[0].applied && steps[0].message.contains("v4 failed"));
    }

    #[test]
    fn hosts_apply_requires_entries_field() {
        let out = execute("hosts_apply", &serde_json::json!({ "entries": "nope" }));
        assert!(!out.ok);
        assert_eq!(out.error.unwrap().code, E1004);
    }

    #[test]
    fn proxy_restore_rejects_bad_state() {
        // 载荷不合法时必须在碰系统配置之前就报错
        let out = execute("proxy_restore", &serde_json::json!({ "state": 42 }));
        assert!(!out.ok);
        assert_eq!(out.error.unwrap().code, E1004);
    }

    #[test]
    fn proxy_tasks_are_whitelisted() {
        for t in ["proxy_write", "proxy_restore", "proxy_clear", "proxy_pac_set"] {
            assert!(KNOWN_TASKS.contains(&t), "{t} 不在白名单里");
        }
    }

    #[test]
    fn proxy_pac_set_rejects_arbitrary_url() {
        // 只允许 SuNet 自己的回环 PAC 地址；其它 URL 必须在碰系统配置前被拒
        let out = execute(
            "proxy_pac_set",
            &serde_json::json!({ "url": "http://evil.example/proxy.pac" }),
        );
        assert!(!out.ok);
        assert_eq!(out.error.unwrap().code, E1004);
    }

    /// 批处理：失败即停，且已完成的步骤必须上报（父进程靠它决定回滚哪些层）。
    /// 这里刻意用「载荷非法因而在碰系统之前就失败」的子任务，避免测试动真实系统配置。
    #[test]
    fn batch_stops_at_first_failure_and_reports_steps() {
        let out = execute(
            "batch",
            &serde_json::json!({
                "ops": [
                    { "task": "proxy_restore", "data": { "state": 42 } },
                    { "task": "proxy_restore", "data": { "state": 43 } }
                ]
            }),
        );
        assert!(!out.ok);
        assert_eq!(
            out.steps.len(),
            1,
            "第一个子任务失败后必须停止（第二个不得执行）"
        );
        assert_eq!(
            out.steps[0].kind, "batch",
            "子任务未上报步骤时要补一条失败步骤"
        );
        assert_eq!(out.error.unwrap().code, E1004);
    }

    /// 嵌套 batch 与白名单外的子任务都必须被拒（否则载荷能把子进程拖进自增递归）
    #[test]
    fn batch_rejects_nesting_and_unknown_tasks() {
        let nested = execute(
            "batch",
            &serde_json::json!({ "ops": [ { "task": "batch" } ] }),
        );
        assert!(!nested.ok);
        assert_eq!(nested.error.unwrap().code, E1004);

        let unknown = execute(
            "batch",
            &serde_json::json!({ "ops": [ { "task": "rm_rf" } ] }),
        );
        assert!(!unknown.ok);
        assert_eq!(unknown.error.unwrap().code, E1004);

        let empty = execute("batch", &serde_json::json!({ "ops": [] }));
        assert!(!empty.ok);
    }

    #[test]
    fn clash_tun_start_rejects_missing_sha_and_bad_binary_name() {
        assert!(KNOWN_TASKS.contains(&"clash_tun_start"));
        assert!(KNOWN_TASKS.contains(&"clash_tun_stop"));
        let bad_sha = execute(
            "clash_tun_start",
            &serde_json::json!({
                "binary_path": "mihomo.exe",
                "expected_sha256": "short",
                "config_path": "runtime-config.yaml",
                "clash_dir": "."
            }),
        );
        assert!(!bad_sha.ok);
        assert_eq!(bad_sha.error.unwrap().code, E1004);

        let bad_name = execute(
            "clash_tun_start",
            &serde_json::json!({
                "binary_path": "cmd.exe",
                "expected_sha256": "a".repeat(64),
                "config_path": "runtime-config.yaml",
                "clash_dir": "."
            }),
        );
        assert!(!bad_name.ok);
        assert_eq!(bad_name.error.unwrap().code, E1004);
    }

    #[cfg(unix)]
    #[test]
    fn unix_tun_pid_verification_matches_only_mihomo_binary() {
        assert!(is_mihomo_comm("mihomo\n"));
        assert!(is_mihomo_comm("/Applications/SuNet.app/Contents/MacOS/mihomo\n"));
        assert!(is_mihomo_comm("/Users/dev/Library/Application Support/SuNet/clash/core/mihomo\n"));
        assert!(!is_mihomo_comm(""));
        assert!(!is_mihomo_comm("/usr/bin/ssh\n"));
        assert!(!is_mihomo_comm("/tmp/mihomo-fake\n"));
        assert!(!is_mihomo_comm("/bin/sh -c mihomo\n"));
    }
}
