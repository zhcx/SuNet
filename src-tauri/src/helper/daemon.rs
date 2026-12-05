//! helper 服务端：常驻 root 守护进程（macOS）
//!
//! 由 LaunchDaemon 拉起（`SuNet --helper-daemon`），只做四件事：
//! 校验连接者身份 → 限制请求大小/时长 → 校验任务白名单 → 调用 `task_runner::execute` 回写结果。
//! 它不持有任何 UI 状态，也不接受任意命令，只是把既有的任务执行器搬到 root 上下文。

use crate::error::{AppError, E1002, E1004};
use crate::ipc::TaskOutput;
use serde::Deserialize;
use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// 单连接读取上限（1 MiB）、单任务执行上限、并发连接上限。
const MAX_REQ: u64 = 1024 * 1024;
const TASK_EXEC_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_CONCURRENT: usize = 16;

#[derive(Deserialize)]
struct Request {
    task: String,
    payload: Value,
}

/// 守护进程主循环；返回值即进程退出码
pub fn daemon_main() -> i32 {
    if !crate::os::privilege::is_elevated() {
        eprintln!("[sunet-helper] 必须以 root 运行（当前 euid != 0），退出");
        return 2;
    }
    // 清掉上次退出留下的 socket
    let _ = std::fs::remove_file(crate::helper::SOCKET_PATH);
    let listener = match UnixListener::bind(crate::helper::SOCKET_PATH) {
        Ok(l) => l,
        Err(e) => {
            eprintln!(
                "[sunet-helper] bind {} 失败：{e}",
                crate::helper::SOCKET_PATH
            );
            return 1;
        }
    };
    // 0666 只是为了让非 root 的控制台用户能连上；真正的授权在 peer_allowed()
    if let Err(e) = std::fs::set_permissions(
        crate::helper::SOCKET_PATH,
        std::fs::Permissions::from_mode(0o666),
    ) {
        eprintln!("[sunet-helper] chmod socket 失败：{e}");
    }
    eprintln!(
        "[sunet-helper] 已就绪：{}（只接受 root 与控制台用户的连接）",
        crate::helper::SOCKET_PATH
    );

    // 并发上限：每个连接一个线程，但最多 MAX_CONCURRENT 个同时处理，
    // 防止同一控制台用户的进程开大量连接把 helper 拖死（审计项 3：资源耗尽）。
    let active = Arc::new(AtomicUsize::new(0));
    for conn in listener.incoming() {
        match conn {
            Ok(stream) => {
                if active.fetch_add(1, Ordering::SeqCst) >= MAX_CONCURRENT {
                    active.fetch_sub(1, Ordering::SeqCst);
                    eprintln!("[sunet-helper] 并发连接过多，拒绝新连接");
                    let mut s = stream;
                    let out = TaskOutput::fail(
                        AppError::coded(E1002).with_detail("helper 繁忙，请稍后重试"),
                    );
                    let _ = write_line(&mut s, &out);
                    continue;
                }
                let counter = Arc::clone(&active);
                std::thread::spawn(move || {
                    handle(stream);
                    counter.fetch_sub(1, Ordering::SeqCst);
                });
            }
            Err(e) => eprintln!("[sunet-helper] accept 失败：{e}"),
        }
    }
    0
}

fn handle(mut stream: UnixStream) {
    let uid = peer_uid(&stream);
    if !peer_allowed(uid) {
        eprintln!("[sunet-helper] 拒绝来自 uid {uid:?} 的连接");
        let out = TaskOutput::fail(
            AppError::coded(E1002).with_detail("helper 拒绝了该用户的连接（仅限控制台用户）"),
        );
        let _ = write_line(&mut stream, &out);
        return;
    }

    // 防御：限制单次请求大小与读写时长，避免同用户进程用超长行/挂起连接耗尽 helper。
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let mut line = String::new();
    let read = {
        let mut reader = BufReader::new((&stream).take(MAX_REQ));
        reader.read_line(&mut line)
    };
    match read {
        Ok(0) => return,
        Ok(_) => {
            if !line.ends_with('\n') {
                eprintln!("[sunet-helper] 请求过长或未以换行结束，拒绝");
                let out =
                    TaskOutput::fail(AppError::coded(E1004).with_detail("helper 请求过长或被截断"));
                let _ = write_line(&mut stream, &out);
                return;
            }
        }
        Err(e) => {
            eprintln!("[sunet-helper] 读请求失败：{e}");
            return;
        }
    }

    let out = match serde_json::from_str::<Request>(line.trim_end()) {
        Ok(req) => {
            // 任务白名单：只接受 task_runner 里明确列出的任务，拒绝任意命令。
            if !crate::task_runner::KNOWN_TASKS.contains(&req.task.as_str()) {
                eprintln!("[sunet-helper] 拒绝未知任务 {}", req.task);
                TaskOutput::fail(
                    AppError::coded(E1004)
                        .with_detail(format!("helper 拒绝未知任务：{}", req.task)),
                )
            } else {
                eprintln!("[sunet-helper] 执行任务 {}（uid {uid:?}）", req.task);
                run_with_timeout(req)
            }
        }
        Err(e) => TaskOutput::fail(
            AppError::coded(E1004).with_detail(format!("helper 请求格式非法：{e}")),
        ),
    };
    if let Err(e) = write_line(&mut stream, &out) {
        eprintln!("[sunet-helper] 回写结果失败：{e}");
    }
}

/// 在独立线程里执行任务并限制等待时长，避免单个任务卡死整个连接处理。
fn run_with_timeout(req: Request) -> TaskOutput {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let out = crate::task_runner::execute(&req.task, &req.payload);
        let _ = tx.send(out);
    });
    match rx.recv_timeout(TASK_EXEC_TIMEOUT) {
        Ok(out) => out,
        Err(_) => TaskOutput::fail(
            AppError::coded(E1002).with_detail("helper 任务执行超时（已停止等待）"),
        ),
    }
}

fn write_line(stream: &mut UnixStream, out: &TaskOutput) -> std::io::Result<()> {
    let mut body = serde_json::to_string(out)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    body.push('\n');
    stream.write_all(body.as_bytes())?;
    stream.flush()
}

/// 取对端 uid（macOS: `LOCAL_PEERCRED`）
fn peer_uid(stream: &UnixStream) -> Option<u32> {
    let fd = stream.as_raw_fd();
    let mut cred: libc::xucred = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<libc::xucred>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_LOCAL,
            libc::LOCAL_PEERCRED,
            &mut cred as *mut libc::xucred as *mut libc::c_void,
            &mut len,
        )
    };
    if rc == 0 {
        Some(cred.cr_uid)
    } else {
        None
    }
}

/// 只允许 root 与控制台用户；取不到凭据一律拒绝。
///
/// 能力边界（如实记录）：socket 0666 仅表示「同一 console UID 的任意进程都能连接」，
/// 这不构成跨用户提权——它授予的能力与用户本人已拥有的权限相同（改 DNS/代理/hosts），
/// 且 helper 只会执行 `KNOWN_TASKS` 白名单内的任务，不会因连接而获得超出用户的额外能力。
fn peer_allowed(uid: Option<u32>) -> bool {
    match uid {
        Some(0) => true,
        Some(u) => crate::os::macos::net::console_uid() == Some(u),
        None => false,
    }
}
