# 阶段 1 安全修复报告（提权 · 安全边界 · IPC · 可信执行）

- 项目：SuNet（D:/Projects/SuNet，main，v0.0.7）
- 范围：仅提权、安全边界、IPC、可信执行；不含业务功能重构
- 依据：阶段 0 审计（AUDIT_RECHECK.md）+ 本阶段规范六大项
- 提交：`720c694`（首批：TOCTOU/临时文件/互斥体/helper 基础加固）、`c212bf8`（本阶段规范二轮：全模块完整性、Job 状态机、macOS 锁/helper 安装、解释器与 home 信任链）
- 验证平台：Windows 本机实测通过；macOS 侧仅 `cargo fmt` 语法解析，未编译/未真机（见 §5）

---

## 1. 结论摘要

- 规范要求的 **P0 全部完成**；**P1 全部完成**（无遗留阻断项）。
- 新增/更新安全测试：Rust 单测 `126 passed`（较基线 119 增加 7：Job 状态机 2、netopt 完整性/哈希/home 5）。
- `cargo fmt --check` 通过；`cargo clippy` 仅余基线告警（本次改动文件 0 新增告警）；`cargo test --locked` 通过。
- 前端 `npm run check` 干净、`npm test` 7、`npm run test:py` 27、`npm run test:ui` 14 全通过。

---

## 2. 问题清单与处置（按规范六节）

| 编号 | 级别 | 位置 | 问题 | 处置 | 状态 |
|---|---|---|---|---|---|
| P1-1 | P1 | critsec.rs（macOS） | 锁文件在公共 `/tmp`，无 O_NOFOLLOW，无条件 fchmod 0666，无属主/类型/链接数校验 | 迁至 root 控制 `/var/run`；O_NOFOLLOW + fstat 校验普通文件/单链接/属主；仅 root 补足 0666；非 root 弱权限拒绝 | 已修复 |
| P1-2 | P0 | netopt.rs / helper/daemon.rs | 仅验入口脚本、无全模块完整性；Windows 提权解释器仅查 reparse、不校验属主 | 全 5 模块 SHA-256 清单 + `ensure_scripts()`；Windows 解释器校验属主 ∈ {SYSTEM, Administrators, TrustedInstaller} | 已修复 |
| P1-3 | P0 | netopt.rs | 载荷 `home` 直接写入 HOME/USERPROFILE（root 下 home 注入） | `sanitize_home`：绝对路径、拒符号链接、Windows 须与 USERPROFILE 一致、macOS 须非 root 所有且位于 /Users | 已修复 |
| P1-4 | P1 | helper/daemon.rs（macOS） | 单线程、读无上限、无执行时限、无任务白名单 | 每连接线程 + 并发上限 16；1MiB/10s 读写；`KNOWN_TASKS` 白名单；单任务 120s 超时；同 UID 能力边界注释 | 已修复（代码） |
| P2-1 | P0 | elevation_task.rs | 靠“最新 mtime”猜任务，存在 TOCTOU/竞态/重复执行/崩溃残影歧义 | 引入唯一 Job ID（uuid）+ pending/claim 状态机：`create_new` 原子独占认领，先到先服务，过期清理，防重复执行 | 已修复 |
| P2-2 | P1 | helper/install.rs（macOS） | 无完整性校验/无 fsync；chown 失败仅 warn；launchctl 无状态复核；无失败回滚 | 内容全等校验 + fsync + 原子 rename + `launchctl print` 复核；失败回滚 `.old`；chown 失败返回错误；初始化 `/var/run` 锁文件 | 已修复（代码） |
| N6 | P0 | ipc.rs / fs_security.rs | 提权载荷 verify→read TOCTOU | 合并为同句柄 `read_verified_payload`（独占读 + 句柄级 reparse/属主校验 + 同句柄读取） | 已修复（720c694） |
| N8 | P1 | critsec.rs（Windows） | 命名互斥体默认 DACL 可被低权限抢占/DoS | 受限 SDDL `D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;OW)` | 已修复（720c694） |
| 附加 | P1 | hosts_io.rs（Windows） | 固定 `hosts.tmp` 可被预置/符号链接抢占 | 随机 uuid 临时名 + `create_new` | 已修复（720c694） |
| 附加 | P1 | elevation_task.rs | worker 未再校验提权身份 | `worker_main` 断言 `is_elevated()` | 已修复（720c694） |

> 说明：macOS 专属代码在 Windows 无法编译校验，仅经 `cargo fmt` 语法解析；标注“已修复（代码）”者需 macOS 真机复验（§5）。

---

## 3. 关键修法说明

### 3.1 可信执行（netopt）
- **全模块完整性**：`SCRIPT_MANIFEST` 覆盖 `netopt.py / netopt_core.py / backend_macos.py / backend_linux.py / backend_windows.py` 五个模块的 SHA-256；`bundle()` 执行前调用 `ensure_scripts()`，任一模块哈希不符即 `E7001` 拒绝。手写零依赖 SHA-256（不改 Cargo.toml/lock）。单测 `embedded_manifest_covers_all_modules_and_matches_sources` 保证清单与源码一致。
- **解释器信任链**：Windows 提权模式在“非 reparse”之外，新增句柄属主校验，仅接受系统级 SID；用户可写目录中的 `python.exe` 一律拒绝。macOS 维持 root 属主 + 无 group/other 写位。
- **home 注入**：`sanitize_home` 把载荷 home 限制为用户真实目录；异常值返回 `E1004` 而非静默使用。
- **import 劫持**：既有 `python -I` 隔离模式 + 内嵌源码在内存建立模块，已阻断 PYTHONPATH/当前目录劫持。

### 3.2 IPC 与作业状态机（Windows 静默提权）
- 作业以 `task-<uuid>.pending / .in.json / .claim / .out.json` 表达状态；worker 由 Job ID 显式定位，`try_claim` 以 `create_new(.claim)` 原子独占，杜绝两个 worker 重复执行同一作业；过期（>60s）崩溃残影清理 pending/in/claim；载荷读取仍走同句柄 `read_verified_payload`。
- 单测：`job_id_and_paths_roundtrip`（含非法 uuid 拒绝）、`try_claim_is_exclusive`（第二次认领必失败）。

### 3.3 macOS 临界区与 helper
- **锁文件**：`/var/run/sunet-critsec.lock`（root 控制目录），O_NOFOLLOW + fstat 校验；仅 root 在权限不足时补 0666，非 root 遇到非 root 属主或弱权限直接拒绝而非静默降级。`helper/install` 安装时以 root 初始化该文件。
- **helper 守护**：每连接独立线程 + 并发上限 16；1MiB / 10s 读写；`KNOWN_TASKS` 白名单（拒绝任意命令）；单任务 120s 超时；README 注释如实记录“同 console UID 任意进程可调用，能力等同用户自身，不构成跨用户提权”。
- **安装原子性**：拷贝后逐字节比对 + fsync + 原子 rename；`launchctl print` 复核运行态；任一失败按 `.old` 回滚；chown 失败即返回错误。

---

## 4. 安全测试清单

| 类别 | 测试 | 结果 |
|---|---|---|
| 脚本替换/篡改 | `validate_script_detects_tampering` | 通过 |
| 全模块完整性 | `embedded_manifest_covers_all_modules_and_matches_sources` / `ensure_scripts_passes_for_embedded_sources` | 通过 |
| 哈希正确性 | `sha256_matches_known_vectors` | 通过 |
| home 注入 | `sanitize_home_rejects_relative_and_foreign_paths` | 通过 |
| Windows Job 竞争/防重复 | `try_claim_is_exclusive` | 通过 |
| Job ID 解析 | `job_id_and_paths_roundtrip` | 通过 |
| 载荷结构（未知字段拒绝） | `from_payload_rejects_interpreter_and_script_fields`（既有） | 通过 |
| 全量回归 | `cargo test --locked` | 126 passed / 0 failed |

> 未能自动化：真实符号链接攻击（Windows 建符号链接需开发者模式/管理员，测试环境不稳定）、helper 超长/不完整请求（macOS 二进制，需真机）、安装中断（需 root + 真机）——列为 §5 真机验证项。

---

## 5. 平台验证状态与残余风险

**Windows（本机实测）**
- `cargo fmt --check` OK；`cargo build` OK（6 条基线 dead_code 告警，无新增）；`cargo test --locked` 126 passed；`cargo clippy` 22 bin 告警均为基线项，本次改动文件 0 新增；前端/UI/Python 测试全通过。

**macOS（未实机，仅静态）**
- `critsec.rs`、`helper/daemon.rs`、`helper/install.rs` 及 netopt 的 macOS 分支：仅通过 `cargo fmt` 语法解析，**未编译、未真机运行**。需在真机上验证：
  1. `/var/run/sunet-critsec.lock` 由 helper 首次创建为 root:wheel 0666、普通用户可开；
  2. 符号链接/错误属主/错误权限锁文件被拒；
  3. helper 并发上限、120s 超时、白名单拒绝未知任务；
  4. 安装失败（模拟 bootstrap 失败）能回滚旧版本；
  5. 提权解释器仅接受 root 属主 & 无 group/other 写位。

**残余风险（需后续阶段或真机）**
- 同 console UID 的其他进程仍可调用 helper（能力等同该用户本人，非跨用户提权），已文档化；
- Windows 作业状态机以文件名承载状态，未使用文件锁句柄，极端并发下的极小竞态窗口依赖 `create_new` 原子性（已用独占创建兜底）；
- macOS BTM 可能拦截 LaunchDaemon，安装后 socket 若 5s 内未出现会提示用户手动放行（非安全缺陷）。

---

## 6. 阶段验收自检

- [x] P0 全部完成
- [x] P1 全部完成（无阻断项）
- [x] 安全测试通过（Rust 单测含新增 7 项）
- [x] `cargo test --locked` 通过（126 passed）
- [x] `cargo clippy` 通过（仅基线告警，本阶段改动 0 新增）
- [x] 安全修复报告（本文）

**按规范：不进入阶段 2，先提交阶段验收结果并等待确认。**
