//! 安装 / 卸载常驻 helper（macOS）
//!
//! 由应用侧通过 `osascript ... with administrator privileges` 调用
//! `SuNet --helper-install`（一次性输密码），之后切换方案不再需要授权。
//!
//! 安装动作（对齐 Apple 的 PrivilegedHelperTools 惯例）：
//!   1. 把当前可执行文件拷到 `/Library/PrivilegedHelperTools/com.sunet.helper`（root:wheel 0755）
//!   2. 写 `/Library/LaunchDaemons/com.sunet.helper.plist`（root:wheel 0644）
//!   3. 初始化跨进程锁文件 `/var/run/sunet-critsec.lock`（root:wheel 0666）
//!   4. `launchctl bootout`（清理旧实例）→ `launchctl bootstrap system <plist>`
//!   5. `launchctl print` 确认服务状态，等 socket 出现
//!
//! 任何一步失败都回滚到安装前的旧版本（`.old` 备份），不会留下半装状态。

use crate::error::{AppError, Result};
use crate::os::macos::net;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

/// LaunchDaemon plist 内容
pub fn plist_xml() -> String {
    let label = crate::helper::LABEL;
    let bin = crate::helper::HELPER_BIN;
    let log = crate::helper::LOG_PATH;
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{label}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{bin}</string>
    <string>--helper-daemon</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>ProcessType</key>
  <string>Background</string>
  <key>StandardOutPath</key>
  <string>{log}</string>
  <key>StandardErrorPath</key>
  <string>{log}</string>
</dict>
</plist>
"#
    )
}

/// 安装（需要 root）
pub fn install() -> Result<String> {
    if !crate::os::privilege::is_elevated() {
        return Err(AppError::internal("安装 helper 需要管理员权限"));
    }
    let src = crate::paths::exe_path()?;
    if !src.is_file() {
        return Err(AppError::internal(format!(
            "找不到可执行文件：{}",
            src.display()
        )));
    }
    // 马上会覆盖 helper 二进制：清掉版本比对缓存，装完 is_current() 会重新比对
    crate::helper::invalidate_current_cache();

    let bin = Path::new(crate::helper::HELPER_BIN);
    if let Some(dir) = bin.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| AppError::internal(format!("创建 {} 失败：{e}", dir.display())))?;
        set_owner_mode(dir, 0o755)?;
    }

    // 先在临时文件里准备好新二进制：拷贝 → 内容完整性校验 → fsync → 设属主/权限。
    let tmp_bin = bin.with_extension("new");
    let _ = std::fs::remove_file(&tmp_bin);
    std::fs::copy(&src, &tmp_bin)
        .map_err(|e| AppError::internal(format!("拷贝 helper 到临时文件失败：{e}")))?;
    let src_bytes = std::fs::read(&src)
        .map_err(|e| AppError::internal(format!("读取源可执行文件失败：{e}")))?;
    let tmp_bytes = std::fs::read(&tmp_bin)
        .map_err(|e| AppError::internal(format!("读取临时 helper 失败：{e}")))?;
    if src_bytes != tmp_bytes {
        let _ = std::fs::remove_file(&tmp_bin);
        return Err(AppError::internal(
            "helper 拷贝完整性校验失败（内容不一致）",
        ));
    }
    fsync_file(&tmp_bin)?;
    set_owner_mode(&tmp_bin, 0o755)?;

    let plist = Path::new(crate::helper::PLIST_PATH);
    if let Some(dir) = plist.parent() {
        std::fs::create_dir_all(dir).ok();
    }
    let tmp_plist = plist.with_extension("plist.new");
    let _ = std::fs::remove_file(&tmp_plist);
    {
        let mut f = std::fs::File::create(&tmp_plist)
            .map_err(|e| AppError::internal(format!("写临时 plist 失败：{e}")))?;
        f.write_all(plist_xml().as_bytes())
            .map_err(|e| AppError::internal(format!("写临时 plist 失败：{e}")))?;
        f.sync_all()
            .map_err(|e| AppError::internal(format!("同步临时 plist 失败：{e}")))?;
    }
    set_owner_mode(&tmp_plist, 0o644)?;

    // 准备回滚：把旧版本挪到 .old 备份，失败时可原样恢复。
    let old_bin = bin.with_extension("old");
    let old_plist = plist.with_extension("plist.old");
    let had_bin = bin.exists();
    let had_plist = plist.exists();
    if had_bin {
        let _ = std::fs::remove_file(&old_bin);
        std::fs::rename(bin, &old_bin)
            .map_err(|e| AppError::internal(format!("备份旧 helper 失败：{e}")))?;
    }
    if had_plist {
        let _ = std::fs::remove_file(&old_plist);
        std::fs::rename(plist, &old_plist)
            .map_err(|e| AppError::internal(format!("备份旧 plist 失败：{e}")))?;
    }

    // 落位（原子 rename）
    let place = (|| -> Result<()> {
        std::fs::rename(&tmp_bin, bin)
            .map_err(|e| AppError::internal(format!("原子替换 helper 失败：{e}")))?;
        std::fs::rename(&tmp_plist, plist)
            .map_err(|e| AppError::internal(format!("原子替换 plist 失败：{e}")))?;
        Ok(())
    })();
    if let Err(e) = place {
        restore(&old_bin, &old_plist, bin, plist, had_bin, had_plist);
        let _ = std::fs::remove_file(&tmp_bin);
        let _ = std::fs::remove_file(&tmp_plist);
        return Err(e);
    }

    // 初始化跨进程锁文件（root 控制目录，0666，普通用户进程才能打开）
    if let Err(e) = ensure_critsec_lock() {
        restore(&old_bin, &old_plist, bin, plist, had_bin, had_plist);
        return Err(e);
    }

    // 清理旧实例：bootout 目标可能不存在，失败忽略
    let _ = net::try_run(
        net::LAUNCHCTL,
        &[
            "bootout".to_string(),
            format!("system/{}", crate::helper::LABEL),
        ],
    );
    let _ = net::try_run(
        net::LAUNCHCTL,
        &[
            "bootout".to_string(),
            "system".to_string(),
            crate::helper::PLIST_PATH.to_string(),
        ],
    );

    let (ok, out, err) = net::try_run(
        net::LAUNCHCTL,
        &[
            "bootstrap".to_string(),
            "system".to_string(),
            crate::helper::PLIST_PATH.to_string(),
        ],
    )?;
    if !ok {
        let detail = if err.trim().is_empty() {
            out.trim().to_string()
        } else {
            err.trim().to_string()
        };
        restore(&old_bin, &old_plist, bin, plist, had_bin, had_plist);
        return Err(AppError::internal(format!(
            "launchctl bootstrap 失败：{detail}"
        )));
    }

    // 状态检查：bootstrap 成功不代表服务真的在跑，用 `launchctl print` 复核。
    match net::try_run(
        net::LAUNCHCTL,
        &[
            "print".to_string(),
            format!("system/{}", crate::helper::LABEL),
        ],
    ) {
        Ok((true, _, _)) => {}
        Ok((false, _, perr)) => {
            let _ = net::try_run(
                net::LAUNCHCTL,
                &[
                    "bootout".to_string(),
                    format!("system/{}", crate::helper::LABEL),
                ],
            );
            restore(&old_bin, &old_plist, bin, plist, had_bin, had_plist);
            return Err(AppError::internal(format!(
                "launchctl print 显示 helper 未运行：{}",
                perr.trim()
            )));
        }
        Err(e) => {
            restore(&old_bin, &old_plist, bin, plist, had_bin, had_plist);
            return Err(e);
        }
    }

    // 成功：清理备份，等 socket 出现（最多 5 秒）
    let _ = std::fs::remove_file(&old_bin);
    let _ = std::fs::remove_file(&old_plist);
    for _ in 0..50 {
        if crate::helper::available() {
            return Ok("常驻 helper 已安装并运行，之后切换方案不再需要管理员授权".to_string());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok("helper 已安装，但 socket 未在 5 秒内出现：可能被 macOS 的\
后台任务管理（BTM）拦截，请在「系统设置 → 通用 → 登录项与扩展」中允许；\
在此期间应用仍可用逐次授权的回退通道"
        .to_string())
}

/// 卸载（需要 root）
pub fn uninstall() -> Result<String> {
    if !crate::os::privilege::is_elevated() {
        return Err(AppError::internal("卸载 helper 需要管理员权限"));
    }
    crate::helper::invalidate_current_cache();
    let mut notes = Vec::new();
    if let Ok((ok, _, err)) = net::try_run(
        net::LAUNCHCTL,
        &[
            "bootout".to_string(),
            format!("system/{}", crate::helper::LABEL),
        ],
    ) {
        if !ok {
            notes.push(format!("bootout 返回非零（可忽略）：{}", err.trim()));
        }
    }
    let _ = net::try_run(
        net::LAUNCHCTL,
        &[
            "bootout".to_string(),
            "system".to_string(),
            crate::helper::PLIST_PATH.to_string(),
        ],
    );
    for p in [
        crate::helper::PLIST_PATH,
        crate::helper::HELPER_BIN,
        crate::helper::SOCKET_PATH,
    ] {
        match std::fs::remove_file(p) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => notes.push(format!("删除 {p} 失败：{e}")),
        }
    }
    Ok(if notes.is_empty() {
        "常驻 helper 已卸载".to_string()
    } else {
        format!("常驻 helper 已卸载；{}", notes.join("；"))
    })
}

/// 状态文本（给设置界面/日志用）
pub fn status() -> String {
    let installed = crate::helper::installed();
    let running = crate::helper::available();
    format!(
        "helper：{}；socket：{}",
        if installed { "已安装" } else { "未安装" },
        if running { "在运行" } else { "未运行" }
    )
}

/// 恢复旧版本（失败路径统一调用）
fn restore(
    old_bin: &Path,
    old_plist: &Path,
    bin: &Path,
    plist: &Path,
    had_bin: bool,
    had_plist: bool,
) {
    let _ = std::fs::remove_file(bin);
    let _ = std::fs::remove_file(plist);
    if had_bin {
        let _ = std::fs::rename(old_bin, bin);
    }
    if had_plist {
        let _ = std::fs::rename(old_plist, plist);
    }
}

/// 初始化跨进程锁文件：位于 root 控制的 /var/run，root:wheel 0666，
/// 供普通用户进程与 root helper 打开同一把 flock。
fn ensure_critsec_lock() -> Result<()> {
    let path = "/var/run/sunet-critsec.lock";
    let c = std::ffi::CString::new(path).map_err(|_| AppError::internal("锁路径含非法字符"))?;
    let fd = unsafe {
        libc::open(
            c.as_ptr(),
            libc::O_RDWR | libc::O_CREAT | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            0o666 as libc::c_uint,
        )
    };
    if fd < 0 {
        return Err(AppError::internal(format!(
            "创建跨进程锁文件失败：{}",
            std::io::Error::last_os_error()
        )));
    }
    let rc = unsafe { libc::fchmod(fd, 0o666 as libc::mode_t) };
    unsafe { libc::close(fd) };
    if rc != 0 {
        return Err(AppError::internal(format!(
            "设置跨进程锁文件权限失败：{}",
            std::io::Error::last_os_error()
        )));
    }
    Ok(())
}

fn fsync_file(path: &Path) -> Result<()> {
    let f = std::fs::File::open(path)
        .map_err(|e| AppError::internal(format!("打开 {} 失败：{e}", path.display())))?;
    f.sync_all()
        .map_err(|e| AppError::internal(format!("fsync {} 失败：{e}", path.display())))
}

fn set_owner_mode(path: &Path, mode: u32) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| AppError::internal("路径含非法字符"))?;
    // 权限/属主设置失败必须返回错误（审计项：安装失败要能中止并回滚，不能只 warn）
    let rc = unsafe { libc::chown(c.as_ptr(), 0, 0) }; // root:wheel（wheel gid = 0）
    if rc != 0 {
        return Err(AppError::internal(format!(
            "chown({}, root:wheel) 失败：{}",
            path.display(),
            std::io::Error::last_os_error()
        )));
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).map_err(|e| {
        AppError::internal(format!("chmod({}, {mode:o}) 失败：{e}", path.display()))
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::plist_xml;

    /// 回归：plist 必须是合法 XML。曾经用原始字符串写 `\t` 缩进，
    /// 原始字符串不解析转义，`\t` 变成字面反斜杠+t，导致 launchd
    /// 报 “Invalid property list”，`launchctl bootstrap` 返回 5（I/O error）。
    #[test]
    fn plist_xml_is_well_formed() {
        let xml = plist_xml();
        assert!(xml.starts_with("<?xml "), "应以 XML 声明开头");
        assert!(
            !xml.contains('\\'),
            "plist 中不应出现反斜杠（原始字符串未解析转义会写坏 XML）"
        );
        assert!(xml.contains("<key>Label</key>"));
        assert!(xml.contains(&format!("<string>{}</string>", crate::helper::LABEL)));
        assert!(xml.contains("<string>--helper-daemon</string>"));
        assert!(xml.trim_end().ends_with("</plist>"));
    }

    /// macOS 上用系统 plutil 做权威校验，确保 launchd 能解析。
    #[cfg(target_os = "macos")]
    #[test]
    fn plist_xml_passes_plutil() {
        use std::io::Write;
        let path =
            std::env::temp_dir().join(format!("sunet-plist-test-{}.plist", std::process::id()));
        {
            let mut f = std::fs::File::create(&path).unwrap();
            f.write_all(plist_xml().as_bytes()).unwrap();
        }
        let out = std::process::Command::new("/usr/bin/plutil")
            .args(["-lint", path.to_str().unwrap()])
            .output()
            .expect("运行 plutil 失败");
        let _ = std::fs::remove_file(&path);
        assert!(
            out.status.success(),
            "plutil -lint 失败：{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
