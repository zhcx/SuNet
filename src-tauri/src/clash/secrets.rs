//! Clash Controller Secret 安全存储（系统凭据库封装，零第三方依赖）
//!
//! 安全要求：Secret 绝不写入 `config.json`、快照或日志。
//! - Windows：调用 Win32 `CredWriteW` / `CredReadW` / `CredDeleteW`（Credential Manager）
//! - macOS：通过 `/usr/bin/security -i`（标准输入）读写 Keychain，避免密钥出现在进程 argv 中。

use crate::error::{AppError, Result};

/// 校验凭据引用键名，防止注入异常字符
pub fn validate_ref(secret_ref: &str) -> Result<&str> {
    let s = secret_ref.trim();
    if s.is_empty()
        || s.len() > 128
        || !s
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | '_' | '.'))
    {
        return Err(AppError::internal("非法的凭据引用键名"));
    }
    Ok(s)
}

#[cfg(target_os = "windows")]
mod imp {
    use super::validate_ref;
    use crate::error::{AppError, Result};
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    type BOOL = i32;
    type DWORD = u32;
    type LPWSTR = *mut u16;
    type LPCWSTR = *const u16;

    const CRED_TYPE_GENERIC: DWORD = 1;
    const CRED_PERSIST_LOCAL_MACHINE: DWORD = 2;
    const ERROR_NOT_FOUND: DWORD = 1168;

    #[repr(C)]
    struct FILETIME {
        dw_low_date_time: DWORD,
        dw_high_date_time: DWORD,
    }

    #[repr(C)]
    struct CREDENTIALW {
        flags: DWORD,
        cred_type: DWORD,
        target_name: LPWSTR,
        comment: LPWSTR,
        last_written: FILETIME,
        credential_blob_size: DWORD,
        credential_blob: *mut u8,
        persist: DWORD,
        attribute_count: DWORD,
        attributes: *mut std::ffi::c_void,
        target_alias: LPWSTR,
        user_name: LPWSTR,
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn CredWriteW(credential: *const CREDENTIALW, flags: DWORD) -> BOOL;
        fn CredReadW(
            target_name: LPCWSTR,
            cred_type: DWORD,
            flags: DWORD,
            credential: *mut *mut CREDENTIALW,
        ) -> BOOL;
        fn CredDeleteW(target_name: LPCWSTR, cred_type: DWORD, flags: DWORD) -> BOOL;
        fn CredFree(buffer: *mut std::ffi::c_void);
    }

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    pub fn set(secret_ref: &str, secret: &str) -> Result<()> {
        let key = validate_ref(secret_ref)?;
        if secret.is_empty() {
            return delete(key);
        }
        let mut target = to_wide(key);
        let mut user = to_wide("SuNet");
        let mut blob = secret.as_bytes().to_vec();
        let cred = CREDENTIALW {
            flags: 0,
            cred_type: CRED_TYPE_GENERIC,
            target_name: target.as_mut_ptr(),
            comment: ptr::null_mut(),
            last_written: FILETIME {
                dw_low_date_time: 0,
                dw_high_date_time: 0,
            },
            credential_blob_size: blob.len() as DWORD,
            credential_blob: blob.as_mut_ptr(),
            persist: CRED_PERSIST_LOCAL_MACHINE,
            attribute_count: 0,
            attributes: ptr::null_mut(),
            target_alias: ptr::null_mut(),
            user_name: user.as_mut_ptr(),
        };
        let ok = unsafe { CredWriteW(&cred, 0) };
        // 清零临时明文缓冲
        for b in &mut blob {
            *b = 0;
        }
        if ok == 0 {
            return Err(AppError::internal(format!(
                "写入系统凭据库失败：{}",
                crate::os::winapi::last_error_text()
            )));
        }
        Ok(())
    }

    pub fn get(secret_ref: &str) -> Result<Option<String>> {
        let key = validate_ref(secret_ref)?;
        let target = to_wide(key);
        let mut ptr_cred: *mut CREDENTIALW = ptr::null_mut();
        let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut ptr_cred) };
        if ok == 0 {
            let err = unsafe { crate::os::winapi::GetLastError() };
            if err == ERROR_NOT_FOUND {
                return Ok(None);
            }
            return Err(AppError::internal(format!(
                "读取系统凭据库失败（错误码 {err}）"
            )));
        }
        let out = unsafe {
            let cred = &*ptr_cred;
            if cred.credential_blob.is_null() || cred.credential_blob_size == 0 {
                None
            } else {
                let bytes = std::slice::from_raw_parts(
                    cred.credential_blob,
                    cred.credential_blob_size as usize,
                );
                String::from_utf8(bytes.to_vec()).ok()
            }
        };
        unsafe { CredFree(ptr_cred as *mut std::ffi::c_void) };
        Ok(out)
    }

    pub fn delete(secret_ref: &str) -> Result<()> {
        let key = validate_ref(secret_ref)?;
        let target = to_wide(key);
        let ok = unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) };
        if ok == 0 {
            let err = unsafe { crate::os::winapi::GetLastError() };
            if err != ERROR_NOT_FOUND {
                return Err(AppError::internal(format!(
                    "删除系统凭据失败（错误码 {err}）"
                )));
            }
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::validate_ref;
    use crate::error::{AppError, Result};
    use std::io::Write;
    use std::process::{Command, Stdio};

    const SERVICE: &str = "com.sunet.desktop.clash";

    fn escape_security_arg(s: &str) -> String {
        let mut out = String::with_capacity(s.len() + 2);
        out.push('"');
        for c in s.chars() {
            if matches!(c, '\\' | '"') {
                out.push('\\');
            }
            out.push(c);
        }
        out.push('"');
        out
    }

    pub fn set(secret_ref: &str, secret: &str) -> Result<()> {
        let key = validate_ref(secret_ref)?;
        if secret.is_empty() {
            return delete(key);
        }
        if secret.contains('\n') || secret.contains('\r') {
            return Err(AppError::internal("Secret 不得包含换行符"));
        }
        // 通过 `security -i` 的标准输入传递，避免 Secret 暴露在 `ps` 参数列表中
        let mut child = Command::new("/usr/bin/security")
            .arg("-i")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| AppError::internal(format!("启动 Keychain 工具失败：{e}")))?;
        let line = format!(
            "add-generic-password -U -s {} -a {} -w {}\n",
            escape_security_arg(SERVICE),
            escape_security_arg(key),
            escape_security_arg(secret)
        );
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(line.as_bytes())
                .map_err(|e| AppError::internal(format!("写入 Keychain 命令失败：{e}")))?;
        }
        let out = child
            .wait_with_output()
            .map_err(|e| AppError::internal(format!("等待 Keychain 工具失败：{e}")))?;
        if !out.status.success() {
            return Err(AppError::internal(format!(
                "写入 macOS Keychain 失败：{}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        Ok(())
    }

    pub fn get(secret_ref: &str) -> Result<Option<String>> {
        let key = validate_ref(secret_ref)?;
        let out = Command::new("/usr/bin/security")
            .args([
                "find-generic-password",
                "-s",
                SERVICE,
                "-a",
                key,
                "-w",
            ])
            .output()
            .map_err(|e| AppError::internal(format!("读取 macOS Keychain 失败：{e}")))?;
        if !out.status.success() {
            // 退出码 44 = errSecItemNotFound
            if out.status.code() == Some(44) {
                return Ok(None);
            }
            return Ok(None);
        }
        let s = String::from_utf8_lossy(&out.stdout)
            .trim_end_matches(&['\r', '\n'][..])
            .to_string();
        if s.is_empty() {
            Ok(None)
        } else {
            Ok(Some(s))
        }
    }

    pub fn delete(secret_ref: &str) -> Result<()> {
        let key = validate_ref(secret_ref)?;
        let _ = Command::new("/usr/bin/security")
            .args(["delete-generic-password", "-s", SERVICE, "-a", key])
            .output();
        Ok(())
    }
}

pub fn set(secret_ref: &str, secret: &str) -> Result<()> {
    imp::set(secret_ref, secret)
}

pub fn get(secret_ref: &str) -> Result<Option<String>> {
    if secret_ref.trim().is_empty() {
        return Ok(None);
    }
    imp::get(secret_ref)
}

pub fn delete(secret_ref: &str) -> Result<()> {
    if secret_ref.trim().is_empty() {
        return Ok(());
    }
    imp::delete(secret_ref)
}

pub fn has(secret_ref: &str) -> bool {
    get(secret_ref).ok().flatten().is_some_and(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_ref_rejects_bad_chars() {
        assert!(validate_ref("sunet:clash:nas-home_1").is_ok());
        assert!(validate_ref("").is_err());
        assert!(validate_ref("bad ref with space").is_err());
        assert!(validate_ref("bad;inject").is_err());
        assert!(validate_ref(&"a".repeat(129)).is_err());
    }
}
