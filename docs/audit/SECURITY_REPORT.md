# SECURITY_REPORT — SuNet 安全修复汇总（阶段 1–6）

- 日期：2026-12-05
- 范围：提权、安全边界、IPC、可信执行、事务与数据完整性、订阅安全、发布安全
- 依据：各阶段报告与 `AUDIT_RECHECK.md`；结论均附 `file:line` 线索（详见阶段报告）

## 1. P0（提权 / 任意执行 / TOCTOU / 数据覆盖）— 12 项已修复

| 问题 | 修复要点 | 代码位置 |
| --- | --- | --- |
| netopt 提权执行不可信解释器 | 提权侧校验解释器属主为受信 SID（SYSTEM/Administrators/TrustedInstaller），非受信拒绝 | `src-tauri/src/netopt.rs`（`TRUSTED_PYTHON_SIDS`、`is_trusted_elevated_python`） |
| netopt 载荷注入 HOME 提权加载用户目录 | `sanitize_home`：绝对路径、非符号链接、Windows 必须等于 USERPROFILE、macOS 非 root 所有且在 /Users | `src-tauri/src/netopt.rs` |
| netopt 脚本被替换 | 全 5 模块 SHA-256 manifest + `validate_script` + `ensure_scripts` | `src-tauri/src/netopt.rs`、`resources/netopt/*.py` |
| macOS helper socket 请求无限制（0o666/单线程/无白名单） | 每连接线程 + 并发上限 16 + 1MiB 上限 + 10s 读写超时 + 任务白名单 + 120s 执行时限 + 孤儿清理 | `helper/daemon.rs` |
| helper 安装非原子 | 临时文件→完整性校验→fsync→原子 rename→launchctl print 复核→失败回滚 `.old`；chmod 失败报错 | `helper/install.rs` |
| Windows 提权载荷 verify→read TOCTOU | `read_verified_payload`：独占打开 + 句柄级 reparse/属主校验 + 同句柄读取 | `os/windows/fs_security.rs`、`ipc.rs` |
| Windows hosts 临时文件固定名/回退丢 ACL | 唯一 `hosts.<uuid>.tmp` + `create_new`；ReplaceFileW 优先，失败改 SetSecurityInfo+MoveFileExW 保 ACL | `os/windows/hosts_io.rs`、`winapi.rs` |
| Windows 命名互斥体无安全描述符 | 受限 SDDL `SecurityAttributes`（SY/BA/OW） | `critsec.rs` |
| macOS critsec 锁文件在 /tmp 且无条件改权限 | 移至 `/var/run`，fstat 校验普通文件/单链接/属主，仅 root 补 0666 | `critsec.rs` |
| 订阅敏感域名绕过确认 | `risky_count>0` 强制确认 + `sensitive_removed` + 交叉乘法比例 + 指纹/版本校验 + `subscribe_lock` | `subscribe.rs` |
| Windows 提权任务竞争（mtime 猜任务） | Job ID 状态机：pending/claim 独占认领、同句柄校验、过期清理 | `elevation_task.rs` |
| macOS Hosts 权限修复失败仍成功 | `fix_ownership` 返回 Result + 回读校验 | `os/macos/hosts_io.rs` |

## 2. P1（事务/回滚/平台/订阅/错误模型）— 12/14 修复，2 项低危遗留

已修复要点：
- **统一事务模型**：七态 `TxnState` + 四结局 `TxnOutcome`，每操作记录 before/before_complete/attempted/changed/write/verify/rollback（`txn.rs`）。
- **DNS/Proxy 部分成功回滚**：DNS 逐网卡逐族逆序、逐条判 `out.ok`；Proxy 多服务逆序恢复并保留前成功记录（`apply.rs`、`proxy_multi.rs`）。
- **Proxy 回读验证**：Enabled/Restore 完整比对，回读失败不再报成功，PAC 语义单独处理。
- **快照保真**：`capture_proxy`/`capture_dns` 读失败即中止，不降级空快照。
- **DNS 三态识别**：DHCP/Static/Unknown，读取失败不误判 DHCP（`os/windows/dns_client.rs`）。
- **统一错误模型**：`SysErrorKind`（PermissionDenied/NotFound/Unsupported/ReadFailed/WriteFailed/VerificationFailed/RollbackFailed）+ `AppError.kind`。
- **订阅 SSRF 加固**：仅 https、拒绝私网/回环/链路本地等特殊地址。
- **netopt 自动回滚/快照完整性**：空回滚判失败、快照 SHA-256 校验、排他原子写、损坏快照拒绝。
- **DNS 探测校验**：transaction ID / QR / question 数 / 响应来源 / rcode 校验，有限并发 + 全局超时。
- **系统命令可信路径**：powershell/networksetup/route 绝对路径解析，拒绝用户可写目录。
- **sync_all_if_due**：修复只同步首个到期源。

遗留（低危，不阻断）：
- **N1** `strict_verify` 死字段（`apply.rs:102`，无读取点）。
- **N12** `snapshot_usable` 无记录时回退 `true`（`apply.rs:679-684`）。

## 3. P2（文档/CI/体验）— 5/6 修复

- CI 权限最小化、构建/发布分离、Action 固定 SHA、测试补齐、SBOM/SHA256（见 PHASE6）。
- 前端增量更新、焦点/草稿保留、大列表窗口化、防重复提交、XSS 回归（见 PHASE5）。
- 遗留：**N10** 少量 `.catch(() => undefined)` 静默吞错（`quick.ts`/`settings.ts`/`proxy.ts`）。

## 4. 发布安全（阶段 6）

- 工作流默认 `contents: read`；仅 `publish`/`readme` 为 `contents: write`；`build` 只读并仅上传 artifact。
- 所有第三方 Action 固定 40 位 commit SHA；tag 输入校验；无 `pull_request` 触发。
- Release 附 `SHA256SUMS.txt`；上传 CycloneDX SBOM、cargo 依赖清单、构建环境记录。
- macOS 正式签名/公证**未配置**（`signingIdentity: "-"` 为 ad-hoc）——**发布阻断项**，已预留 secrets 驱动。

## 5. 剩余安全风险

1. **macOS 全链路未实机**：helper/提权/多服务代理/netopt 的实际安全性未验证。
2. **macOS 正式签名/公证缺失**：公开分发不可用。
3. `cargo audit` 未执行；npm 生产依赖 0 漏洞。
4. 订阅 DNS 探测报文**伪造注入**、订阅**并发压力**测试未做；HTTP `Content-Type` 未强校验（影响低）。
5. 真实系统破坏性注入未在验收机执行。

## 6. 结论

P0 已全部修复；P1 核心事务/回滚/平台问题已修复，仅 2 项低危遗留；P2 仅 1 项低危遗留。**从代码安全角度可以进入受控发布流程，但 macOS 正式分发必须先解决签名/公证与实机验证。**
