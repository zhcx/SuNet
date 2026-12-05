//! Windows 平台的 hosts 落盘实现（平台层）
//!
//! 只有两件事属于平台相关：路径、原子替换那一步。
//! 文本处理（区块解析/渲染/校验/备份/回读校验）都在平台无关的
//! `crate::os::hosts_file` 里，macOS 复用同一套逻辑。
//!
//! 要点：
//!   1. 临时文件必须与目标**同目录同卷**，否则 ReplaceFileW/rename 不具原子性
//!   2. `ReplaceFileW` 保留目标原有的 ACL 与文件属性（这是选它而不是
//!      直接覆盖的原因：hosts 在 Windows 上带继承 ACL，重写会破坏）
//!   3. `ReplaceFileW` 失败时**不截断覆盖**（会丢 ACL）：先把原文件安全描述符
//!      复制到临时文件，再 `MoveFileExW(REPLACE_EXISTING)` 替换；ACL 复制失败
//!      则放弃写入并报错，原文件保持不变。`used_fallback` 表示是否走了该回退

use crate::error::{AppError, Result, E2001};
use crate::os::winapi::{wide, MoveFileExW, ReplaceFileW, REPLACEFILE_IGNORE_MERGE_ERRORS};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Windows hosts 路径（`%SystemRoot%\System32\drivers\etc\hosts` 的固定约定）
pub fn hosts_path() -> PathBuf {
    PathBuf::from(r"C:\Windows\System32\drivers\etc\hosts")
}

/// 同目录临时文件路径
///
/// 用随机名（而非固定 `hosts.tmp`）：固定名可被低权限进程提前放置符号链接，
/// 诱使提权写入跟随链接写到别处（审计项 6 / N 系列）。随机名 + `create_new`
/// 让“抢占同名文件”不可行。
fn tmp_path_for(path: &Path) -> PathBuf {
    path.parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."))
        .join(format!("hosts.{}.tmp", uuid::Uuid::new_v4()))
}

/// 写临时文件 → 原子替换 → 清理。返回**是否走了 MoveFileEx 回退路径**。
///
/// 阶段 3 加固：
///   - 临时文件唯一名 + `create_new`（防抢占/符号链接）
///   - 写入后 `flush` + `sync_all`（落盘再替换）
///   - 首选 `ReplaceFileW`（天然保留目标 ACL/属性，原子）
///   - 失败时**不再截断覆盖**（那会丢 ACL）：先复制原文件安全描述符到临时文件，
///     再用 `MoveFileExW(REPLACE_EXISTING)` 替换；ACL 复制失败则放弃写入并报错，
///     原文件保持不变
pub fn replace_atomic(path: &Path, bytes: &[u8]) -> Result<bool> {
    let tmp_path = tmp_path_for(path);
    {
        // create_new：文件已存在（例如被抢占/残留）直接失败，绝不跟随既有链接写入
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .map_err(|e| {
                AppError::sys(
                    AppError::io_kind(&e),
                    E2001,
                    format!("创建临时文件失败: {e}"),
                )
            })?;
        // 防御：新文件不应是重解析点
        if let Ok(meta) = f.metadata() {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & crate::os::winapi::FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                let _ = std::fs::remove_file(&tmp_path);
                return Err(AppError::sys(
                    crate::error::SysErrorKind::WriteFailed,
                    E2001,
                    "临时文件被设置为重解析点，已拒绝写入".to_string(),
                ));
            }
        }
        f.write_all(bytes).map_err(|e| {
            AppError::sys(
                AppError::io_kind(&e),
                E2001,
                format!("写入临时文件失败: {e}"),
            )
        })?;
        f.flush().map_err(|e| {
            AppError::sys(
                crate::error::SysErrorKind::WriteFailed,
                E2001,
                format!("刷新临时文件失败: {e}"),
            )
        })?;
        f.sync_all().map_err(|e| {
            AppError::sys(
                crate::error::SysErrorKind::WriteFailed,
                E2001,
                format!("同步临时文件失败: {e}"),
            )
        })?;
    }

    if !path.exists() {
        std::fs::rename(&tmp_path, path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp_path);
            AppError::sys(
                AppError::io_kind(&e),
                E2001,
                format!("重命名临时文件失败: {e}"),
            )
        })?;
        return Ok(false);
    }

    // 1) 首选：ReplaceFileW —— 保留目标原有 ACL 与文件属性（原子）
    let replaced = unsafe {
        let target = wide(&path.to_string_lossy());
        let replacement = wide(&tmp_path.to_string_lossy());
        ReplaceFileW(
            target.as_ptr(),
            replacement.as_ptr(),
            std::ptr::null(),
            REPLACEFILE_IGNORE_MERGE_ERRORS,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if replaced != 0 {
        let _ = std::fs::remove_file(&tmp_path);
        return Ok(false);
    }
    let err1 = crate::os::winapi::last_error_text();
    log::warn!(target: "hosts", "ReplaceFileW 失败（{err1}），尝试 MoveFileEx 保留 ACL 回退");

    // 2) 回退：先把原文件安全描述符复制到临时文件，再 MoveFileEx 替换，避免丢 ACL
    if let Err(e) = copy_security_descriptor(path, &tmp_path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(AppError::sys(
            crate::error::SysErrorKind::PermissionDenied,
            E2001,
            format!(
                "ReplaceFileW 失败（{err1}）且无法保留原文件 ACL（{e}），已放弃写入以保护原文件"
            ),
        ));
    }
    let moved = unsafe {
        MoveFileExW(
            wide(&tmp_path.to_string_lossy()).as_ptr(),
            wide(&path.to_string_lossy()).as_ptr(),
            crate::os::winapi::MOVEFILE_REPLACE_EXISTING
                | crate::os::winapi::MOVEFILE_WRITE_THROUGH,
        )
    };
    if moved == 0 {
        let err2 = crate::os::winapi::last_error_text();
        let _ = std::fs::remove_file(&tmp_path);
        return Err(AppError::sys(
            crate::error::SysErrorKind::WriteFailed,
            E2001,
            format!(
                "原子替换失败：ReplaceFileW（{err1}）与 MoveFileEx（{err2}）均失败；原文件保持不变"
            ),
        ));
    }
    let _ = std::fs::remove_file(&tmp_path);
    Ok(true)
}

/// 把 `src` 的安全描述符（属主/组/DACL）复制到 `dst`（已存在文件）。
/// 用于 MoveFileEx 回退路径，确保替换后 ACL 与原文件一致。
fn copy_security_descriptor(src: &Path, dst: &Path) -> Result<()> {
    use crate::os::winapi;
    use std::os::raw::c_void;
    unsafe {
        let share = winapi::FILE_SHARE_READ | winapi::FILE_SHARE_WRITE;
        let sh = winapi::CreateFileW(
            wide(&src.to_string_lossy()).as_ptr(),
            winapi::READ_CONTROL,
            share,
            std::ptr::null(),
            winapi::OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        );
        if sh == winapi::INVALID_HANDLE_VALUE {
            return Err(AppError::sys(
                crate::error::SysErrorKind::PermissionDenied,
                E2001,
                format!("打开原文件读取 ACL 失败: {}", winapi::last_error_text()),
            ));
        }
        let mut owner: *mut c_void = std::ptr::null_mut();
        let mut group: *mut c_void = std::ptr::null_mut();
        let mut dacl: *mut c_void = std::ptr::null_mut();
        let mut sacl: *mut c_void = std::ptr::null_mut();
        let mut sd: *mut c_void = std::ptr::null_mut();
        let info = winapi::OWNER_SECURITY_INFORMATION
            | winapi::GROUP_SECURITY_INFORMATION
            | winapi::DACL_SECURITY_INFORMATION;
        let r = winapi::GetSecurityInfo(
            sh,
            winapi::SE_FILE_OBJECT,
            info,
            &mut owner,
            &mut group,
            &mut dacl,
            &mut sacl,
            &mut sd,
        );
        winapi::CloseHandle(sh);
        if r != winapi::ERROR_SUCCESS {
            return Err(AppError::sys(
                crate::error::SysErrorKind::PermissionDenied,
                E2001,
                format!("读取原文件安全描述符失败（code {r}）"),
            ));
        }
        let dh = winapi::CreateFileW(
            wide(&dst.to_string_lossy()).as_ptr(),
            winapi::WRITE_DAC | winapi::WRITE_OWNER,
            share,
            std::ptr::null(),
            winapi::OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        );
        if dh == winapi::INVALID_HANDLE_VALUE {
            winapi::LocalFree(sd);
            return Err(AppError::sys(
                crate::error::SysErrorKind::PermissionDenied,
                E2001,
                format!("打开临时文件写 ACL 失败: {}", winapi::last_error_text()),
            ));
        }
        let r2 = winapi::SetSecurityInfo(
            dh,
            winapi::SE_FILE_OBJECT,
            info,
            owner,
            group,
            dacl,
            std::ptr::null_mut(),
        );
        winapi::CloseHandle(dh);
        winapi::LocalFree(sd);
        if r2 != winapi::ERROR_SUCCESS {
            return Err(AppError::sys(
                crate::error::SysErrorKind::PermissionDenied,
                E2001,
                format!("设置临时文件 ACL 失败（code {r2}）"),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tmp_path_is_unique_and_same_dir() {
        let target = std::path::Path::new("C:/Windows/System32/drivers/etc/hosts");
        let a = tmp_path_for(target);
        let b = tmp_path_for(target);
        assert_ne!(a, b, "每次生成的临时文件名必须唯一，避免多进程共享");
        assert_eq!(a.parent(), target.parent());
        assert_eq!(b.parent(), target.parent());
        assert!(a.to_string_lossy().contains("hosts."));
    }

    /// 用普通临时目录验证写入/替换主路径（无需管理员，可真实执行）。
    #[test]
    fn replace_atomic_roundtrip_in_temp_dir() {
        let dir = std::env::temp_dir().join(format!("sunet-hosts-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("hosts");
        std::fs::write(&f, b"127.0.0.1 original\n").unwrap();
        let _used_fallback = replace_atomic(&f, b"127.0.0.1 replaced\n").unwrap();
        let got = std::fs::read(&f).unwrap();
        assert_eq!(got, b"127.0.0.1 replaced\n");
        // 清理（可能存在残留 tmp）
        let _ = std::fs::remove_dir_all(&dir);
    }
}
