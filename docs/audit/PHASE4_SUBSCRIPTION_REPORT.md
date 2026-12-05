# 阶段 4：SuNet 订阅系统与网络优化模块修复报告

- 日期：2026-12-05
- 范围：`src-tauri/src/subscribe.rs`、`src-tauri/src/config.rs`、`src-tauri/src/state.rs`、`src-tauri/src/netopt.rs`、`src-tauri/resources/netopt/{netopt.py,netopt_core.py,backend_*.py}`、`src-tauri/resources/netopt/tests/test_netopt.py`
- 提交：见本阶段独立 commit（不 push）
- 环境：本会话在 Windows 实测；macOS/Linux 后端代码仅静态审查与单元测试，未真机运行（标注 NOT RUN）。

---

## 一、订阅敏感域名确认逻辑（subscribe.rs / config.rs / state.rs）

| 要求 | 实现 |
|---|---|
| risky_count>0 必须人工确认 | `needs_confirm` 改为 `if risky_count > 0 { return true }`，不再依赖比例 |
| 敏感新增/修改/删除都检查 | `compute_change` 新增 `sensitive_removed`（删除命中敏感清单）；`sensitive_added` 保留；`changed.sensitive` 保留；三者共同计入 `risky_count` |
| 普通变更不得掩盖少量敏感变更 | 同上，`risky_count>0` 优先于比例判断 |
| 修整数除法比例偏差 + 安全交叉乘法 | 旧 `touched*100/base > 20`（整数除法截断）改为 `touched*100 > 20*base`（`base=max(old_total,1)`），全整数交叉乘法无溢出风险（usize 数量上限 5000） |
| staged 建立 base_hash/generation | `StagedChange` 新增 `base_hash`；`compute_change` 写入 `entries_fingerprint(old)`（FNV-1a 64 位、与顺序无关的稳定指纹） |
| commit 前校验当前数据版本 | `commit` 取 staged 后调用 `staged_is_fresh(&staged, &entries)`；不一致返回 E6002「待确认的订阅变更已过期…请重新同步」 |
| 避免旧 staged 覆盖新 entries | 同上，过期 staged 直接拒绝提交；同步确认分支覆盖写入最新 staged |
| 并发同步明确冲突处理 | `AppState` 新增 `subscribe_lock: Mutex<()>`，`sync`/`commit` 全程持锁（读取不阻断，写入串行） |
| 未确认不得提交敏感变更 | `commit(include_sensitive=false)` 时跳过 `changed.sensitive`、敏感 added、敏感 removed 的写入（`sensitive_removed` 对应删除项同样受控） |

关键函数：`compute_change`、`needs_confirm`、`entries_fingerprint`、`staged_is_fresh`、`sync`、`commit`、`AppState::lock_subscribe`。

## 二、订阅网络请求

- **客户端复用**：新增 `static SHARED_CLIENT: OnceLock<Client>`，整个进程（含一次 `sync_all` 生命周期）复用一个 reqwest Client，不再每个源重建连接池。
- **超时**：连接超时 10s、总超时 20s。
- **TLS**：`https_only(true)`；仅接受 `https://`（`fetch` 前置校验，原有 `http_url_rejected` 测试覆盖）。
- **重试**：`fetch_once` + 一次重试（共 2 次），超时/连接错误才重试，不无限重试。
- **大小限制**：`content_length` 预检 + `take(8MB+1)` 读体 + 二次长度判定，超限返回 E6003。
- **状态码**：非 2xx 直接 E6001（含 HTTP 状态码）。
- **异常内容**：解析拒绝非法行并计数；首次导入解析出 0 条按失败处理，绝不暂存空变更。
- **内容类型**：为避免误伤以 `application/octet-stream` 提供的合法 hosts 清单，未强制校验 Content-Type，改以「大小 + 可解析条目数 + 首次导入非空」作为内容可信度防线。

## 三、netopt 自动回滚（netopt_core.py / netopt.py / netopt.rs）

- **任意操作失败即停并回滚**：`execute` 在首个 `rc!=0` 时 `rollback_executed(completed)` 逆序回退此前成功项并返回（原有能力，保留）。
- **空回滚不得认定为成功（§三.4）**：
  - Python `netopt.py` rollback 分支：`ops` 为空或 `records` 为空 → `exit_code=EXIT_FAIL` 且 `error` 说明「拒绝将空回滚视为成功」。
  - Rust `netopt.rs::rollback_elevated`：`actions.is_empty()` → 返回 `Err`（原为 `applied:true`）。
- **回滚失败向 Rust 返回**：`rollback_executed` 记录 `rollback_error`/`not_restorable`；`netopt.rs` 映射为 `recovery_required`，不静默。
- **快照唯一 ID**：`save_snapshot` 使用「微秒时间 + `os.urandom(8).hex()`」文件名，并写入 `id` 字段。
- **原子写**：`_atomic_write_json(exclusive=...)`；快照用 `os.link` 排他落位（目标已存在则失败，绝不覆盖），临时文件 fsync 后落位并清理。
- **完整性校验**：快照新增 `checksum`（SHA-256 规范 JSON），`load_snapshot` 校验失败抛 `ValueError`，`netopt.py` 捕获为「快照损坏」并 EXIT_FAIL。
- **防覆盖/损坏**：文件名冲突直接 `RuntimeError`；`baseline.json` 首次写入用 exclusive + FileExistsError 容错。
- **记录前后状态**：`execute` 的每条记录新增 `phase:"apply"` 与 `before`（该子系统执行前状态）；快照保存每节 `current`（before）。
- **与 Rust 事务机制一致**：Rust 侧 `apply_document`/`rollback_elevated` 已把 Python 结果映射为 `TaskOutput.steps/rolled_back/recovery_required`，与阶段 2 事务四结局对齐。

## 四、DNS 探测性能（netopt_core.py / backend_*.py）

- **报文校验**：`dns_probe` 校验响应 transaction ID 与请求一致、QR 位为响应、question 数≥1、响应来源等于目标服务器；`rcode` 仅 0(NOERROR)/3(NXDOMAIN) 判存活，其余错误响应不算正常响应。
- **有限并发 + 全局超时**：新增 `dns_probe_many(servers, timeout, max_workers=4, overall_timeout)`，`ThreadPoolExecutor` 并发上限默认 4，全局超时（默认 timeout+2s），超时未完成项按失败计入并取消，不阻塞整体。
- **顺序与隔离**：返回与输入等长、顺序一致；单点异常（含超时）只影响自身，不拖垮整批。
- **接入**：Windows/macOS/Linux 三后端 DNS 探测循环改为 `dns_probe_many(servers[:4])`。
- 结果缓存：本阶段未引入跨次缓存（避免缓存的“已死服务器仍显示存活”误导），如需可后续以短 TTL 增加。

## 五、命令路径安全

- 新增 `resolve_trusted_command(cmd)`：绝对/含分隔符路径校验非用户可写；否则仅在可信系统目录（Windows `SystemRoot\System32`、`System32\WindowsPowerShell\v1.0`；macOS `/usr/bin,/bin,/usr/sbin,/sbin,/usr/local/bin,/usr/local/sbin`）解析；`_is_user_writable` 覆盖 HOME/TEMP/TMP/TMPDIR。
- `run(argv)` 统一经 `resolve_trusted_command` 解析 `argv[0]`；提权模式下若无法解析到可信路径，直接返回 126「拒绝在提权模式下从不可信路径解析命令」。
- `powershell`/`networksetup`/`route` 均走该解析；macOS 后端固定绝对路径。

---

## 测试与验证（Windows 本机实测）

| 门禁 | 结果 |
|---|---|
| `cargo fmt --check` | 通过 |
| `cargo test --locked` | **144 passed / 0 failed**（基线 142 + 新增 2 个订阅测试） |
| `cargo clippy --locked --all-targets` | 改动文件无新增告警（仅剩基线类告警） |
| `npm run check`（tsc） | 通过 |
| `npm test` | 7 passed |
| `npm run test:py` | **32 passed**（基线 27 + 新增 5） |
| `npm run test:ui` | 14 passed |

新增测试：
- Rust `subscribe::tests::small_sensitive_change_forces_confirm`：少量敏感变更强制确认、删除敏感记录。
- Rust `subscribe::tests::staged_freshness_and_fingerprint`：指纹顺序无关、base_hash 语义、staged 过期判定、旧数据兼容。
- Python `Phase4SecurityTests`：快照唯一 ID/校验和/篡改检测、空回滚拒绝、回滚错误非成功、DNS 批量探测顺序与异常隔离、可信命令绝对路径。

对应阶段验收测试项：
- 敏感域名变更 ✔（small_sensitive_change_forces_confirm）
- 订阅并发同步 ✔（subscribe_lock 串行化 + staged 过期拒绝；并发压力为逻辑级验证）
- staged 过期 ✔（staged_freshness_and_fingerprint + commit 拒绝）
- 网络超时 / 错误 HTTP 响应 ✔（fetch 超时与状态码分支；http_url_rejected 覆盖 scheme）
- netopt 中途失败 ✔（execute 首错回滚，既有 TransactionTests）
- netopt 回滚失败 / 空回滚 ✔（rollback_error 记录 + 空回滚拒绝）
- DNS 探测超时 ✔（dns_probe_many 全局超时）
- 快照损坏 ✔（tamper/checksum 检测）

## 已知限制（NOT RUN / 未覆盖）

1. macOS/Linux 后端 DNS 探测改动仅静态审查与跨平台单测，**未在真机运行**。
2. DNS 探测的报文校验（tid/来源/结构）以真实网络路径运行，单测用 `dns_probe_many` 注入验证隔离性；未伪造 UDP 报文做端到端注入测试。
3. 订阅并发为互斥锁 + 版本指纹的逻辑级验证，未做多线程真机压力测试。
4. Content-Type 未强制校验（见第二节说明）。
5. `special_address_reason` 仍只拦截组播/广播/非 1 回环/链路本地/未指定 IPv6；内网私网地址映射属 hosts 合法用法，未拦截（非本阶段 SSRF 范围）。
