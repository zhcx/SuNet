//! hosts 文件读写的平台细节（macOS）
//!
//! 与 Windows 的差异：
//!   - 路径固定为 `/etc/hosts`（`/etc` 本身是 `/private/etc` 的符号链接，等价）
//!   - 没有 `ReplaceFileW`，用"同目录临时文件 + rename"实现原子替换
//!   - 换行必须是 `\n`（`\r` 会被解析成主机名的一部分，静默失效）
//!   - 写完必须把属主/权限修回 `root:wheel 0644`（否则 umask 077 之类的环境
//!     会生成 0600 的 /etc/hosts，导致非 root 进程读不到）
//!   - 所有这些都需要 root ⇒ 由提权任务（helper/osascript）执行

use crate::error::{AppError, Result, E2001};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const HOSTS_PATH: &str = "/etc/hosts";

pub fn hosts_path() -> PathBuf {
    PathBuf::from(HOSTS_PATH)
}

/// 原子替换：同目录写临时文件 → `rename` → 修正属主与权限
///
/// 返回 `Ok(true)` 表示走了"回退写入"路径；macOS 只有一种写路径，恒为 `false`
/// （保留该返回值是为了与 Windows 版保持同签名）。
pub fn replace_atomic(path: &Path, bytes: &[u8]) -> Result<bool> {
    let dir = path
        .parent()
        .ok_or_else(|| AppError::coded(E2001).with_detail("hosts 路径没有父目录"))?;
    // 唯一临时名（不用固定 hosts.tmp.<pid>，防两次并发/残留冲突）
    let tmp = dir.join(format!("hosts.tmp.{}", uuid::Uuid::new_v4()));
    // 先记录原文件属主/权限，替换后按原样还原（保留原有权限和属主信息）
    let original = std::fs::metadata(path).ok().map(|m| {
        use std::os::unix::fs::MetadataExt;
        (m.uid(), m.gid(), m.mode() & 0o777)
    });

    let write_tmp = || -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()
    };
    write_tmp().map_err(|e| {
        AppError::sys(
            AppError::io_kind(&e),
            E2001,
            format!("写临时文件 {} 失败：{e}（需要管理员权限）", tmp.display()),
        )
    })?;

    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(AppError::sys(
            AppError::io_kind(&e),
            E2001,
            format!("替换 {} 失败：{e}（需要管理员权限）", path.display()),
        ));
    }

    // 权限修复失败必须向上报错，不得在失败时仍返回成功
    fix_ownership(path, original)?;
    Ok(false)
}

/// 把 hosts 的属主与权限还原为原文件值（缺省 root:wheel 0644）。
///
/// chown / chmod 失败必须返回错误（不再只 warn）；最后回读 metadata 校验一致，
/// 不一致报 VerificationFailed。`original = (uid, gid, mode)`。
fn fix_ownership(path: &Path, original: Option<(u32, u32, u32)>) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    let (uid, gid, mode) = original.unwrap_or((0, 0, 0o644));
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|_| {
        AppError::sys(
            crate::error::SysErrorKind::WriteFailed,
            E2001,
            "hosts 路径含 NUL 字节",
        )
    })?;
    unsafe {
        if libc::chown(c.as_ptr(), uid, gid) != 0 {
            return Err(AppError::sys(
                crate::error::SysErrorKind::PermissionDenied,
                E2001,
                format!(
                    "chown({}) 失败（errno {}）",
                    path.display(),
                    *libc::__error()
                ),
            ));
        }
        if libc::chmod(c.as_ptr(), mode as libc::mode_t) != 0 {
            return Err(AppError::sys(
                crate::error::SysErrorKind::PermissionDenied,
                E2001,
                format!(
                    "chmod({}) 失败（errno {}）",
                    path.display(),
                    *libc::__error()
                ),
            ));
        }
    }
    // 回读验证
    let m = std::fs::metadata(path).map_err(|e| {
        AppError::sys(
            AppError::io_kind(&e),
            E2001,
            format!("回读 {} 元数据失败：{e}", path.display()),
        )
    })?;
    if m.uid() != uid || m.gid() != gid || (m.mode() & 0o777) != mode {
        return Err(AppError::sys(
            crate::error::SysErrorKind::VerificationFailed,
            E2001,
            format!(
                "hosts 属主/权限回读不一致：期望 {}:{} {:o}，实际 {}:{} {:o}",
                uid,
                gid,
                mode,
                m.uid(),
                m.gid(),
                m.mode() & 0o777
            ),
        ));
    }
    Ok(())
}
