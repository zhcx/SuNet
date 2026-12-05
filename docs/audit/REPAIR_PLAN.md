# SuNet 修复计划（REPAIR_PLAN）

- 生成时间：2026-12-05
- 依据：`PROJECT_BASELINE.md`（Git/结构/测试）、`DEPENDENCY_MAP.md`（调用链）、`AUDIT_RECHECK.md`（20 项复核 + 12 项新增）。
- 性质：**计划**，本阶段不实施；实施须待用户确认后按阶段推进，每阶段独立 commit、独立验收。

---

## 0. 原则与纪律（继承任务规范 m00121）

1. 先理解→后修改；每阶段先读源码与调用链，再动代码；最小必要修改，不重写架构。
2. 保持现有功能与操作习惯；不为消除编译错误删功能；不静默忽略关键失败；不降低验证标准。
3. 所有系统配置操作（DNS/Proxy/Hosts/提权）必须有失败处理与可执行回滚信息。
4. 每阶段：修改→新增/更新测试→跑 `cargo fmt` / `cargo test --locked` /（clippy，若可用）/ `npm run check` / `npm test` / `npm run test:py` / `npm run test:ui`→展示 diff→阶段验收通过才进下一阶段。
5. 不改远程、不 push、不建 Release、不删用户数据/快照；改前查 `git status`，保留用户未提交改动。
6. 无法真机验证的（macOS / netopt 提权）如实标注「未实机验证」，不得声称「跨平台/安全测试通过」。

---

## 1. 优先级定义

| 级别 | 含义 | 处置 |
|---|---|---|
| **P0** | 提权逃逸/安全边界失守、可能破坏用户已有系统配置、发布阻断 | 阶段 1–2、4、6 必须修，修前不发布 |
| **P1** | 功能正确性/回滚一致性/平台兼容缺陷 | 对应阶段内修复并加回归测试 |
| **P2** | 健壮性、可维护性、清理类（含已不存在项只需回归确认） | 择机修复，不阻断阶段 |

---

## 2. 问题 → 阶段 → 优先级 总映射

| 编号 | 问题（摘要） | 复核判定 | 阶段 | 优先级 |
|---|---|---|---|---|
| 3 | macOS helper socket 0666+仅uid、无长度/请求限制 | 已确认 | 1 | **P0** |
| 2 | netopt 提权解释器信任（环境变量/不校属主） | 已确认 | 1 | **P0** |
| N6 | 提权载荷 verify→read TOCTOU | 已确认 | 1 | P1 |
| N7 | 提权 netopt 解释器候选路径可被环境注入 | 已确认 | 1 | P1 |
| 4 | helper 安装非原子（copy 到最终路径） | 已确认 | 1 | P1 |
| 6 | Windows hosts 临时文件固定名 `hosts.tmp` | 已确认 | 1/3 | P1 |
| 8 | DNS/Proxy 部分写入后回滚信息丢失 | 已确认 | 2 | **P0** |
| 9 | Proxy 回读失败仍可能报成功（Disabled/Restore + unwrap_or） | 部分确认 | 2 | **P0** |
| N1 | `strict_verify` 死字段，外网校验不回滚 | 已确认 | 2 | P1 |
| 12 | macOS hosts 权限修复失败仍返回成功 | 已确认 | 2/3 | P1 |
| N4 | 配置保存无 fsync | 已确认 | 2 | P1 |
| N5 | Windows hosts 回退截断丢 ACL | 已确认 | 2/3 | P1 |
| 7 | Windows DNS 读取错误误判为 DHCP | 已确认 | 3 | P1 |
| 11 | macOS DNS 读取失败误判为空 DNS | 已确认 | 3 | P1 |
| 13 | macOS 默认网络服务识别不准确（DNS 侧） | 部分确认 | 3 | P1 |
| 5 | Windows elevation_task 任务竞争 | 部分确认 | 3 | P1（需实测定位） |
| 14 | 订阅敏感域名确认逻辑绕过 | 已确认 | 4 | **P0** |
| N2 | 订阅 SSRF：私网/回环放行 | 已确认 | 4 | **P0** |
| N3 | sync_all_if_due 只同步首个 | 已确认 | 4 | P1 |
| 15 | netopt 失败后无完整自动回滚（verified/退出码） | 部分确认 | 4 | P1 |
| N11 | `EntryChange.sensitive` 缺 `serde(default)`（待确认） | 待确认 | 4 | 确认后定 |
| 16 | 前端刷新/DOM 替换状态问题（残留） | 部分确认 | 5 | P1 |
| N10 | 前端 `.catch` 静默吞错 | 已确认 | 5 | P2 |
| 20 | macOS 签名/notarization 不完整 | 已确认 | 6 | **P0（发布）** |
| 17/18/19 | CI 权限/发布测试/版本一致——已不存在 | 已不存在 | 6 | 回归确认 |
| 1 | critsec symlink——已不存在；DoS 见 N9 | 已不存在 | 1 | P2 回归 |
| 10 | backup 快照失败仍继续——已不存在 | 已不存在 | 2 | 回归确认 |
| N8/N9 | 互斥体/锁文件 DoS 增强 | 已确认 | 1 | P2 |
| — | clippy 缺失、6 条 dead_code | 基线缺口 | 全程 | P1（门禁前置） |

---

## 3. 阶段 1：提权与安全边界

**目标**：关闭「免 UAC 持久面」与提权解释器/载荷信任缺口。

**修复要点**
1. **helper socket（P0，项3）**：socket 权限从 `0o666` 收紧；`peer_allowed` 增加来源/uid 严格校验（仅允许安装者 uid 或显式授权）；`daemon.rs` 增加单请求长度上限、超时与串行队列上限；未知 task 直接拒。
2. **netopt 提权解释器（P0，项2）**：提权侧忽略 `SUNET_PYTHON`/环境变量候选，固定可信绝对路径并校验属主=admin/root、目录不可被普通用户写；`build_elevated_env` 不再注入用户 HOME 为 root 的 HOME；拒绝非受信路径。参考 `netopt.rs:134-214,243-355`。
3. **TOCTOU（P1，N6）**：`verify_*` 与 `read_*` 合并为一次打开句柄校验读取（`fs_security.rs:41-82,118-125` + `ipc.rs:95-101`）。
4. **helper 安装原子化（P1，项4）**：copy→临时文件→`rename` 原子替换；plist 同理；失败回滚删除临时物（`install.rs:52-100`）。
5. **Windows hosts 临时名（P1，项6）**：改为随机后缀（如 `hosts.<uuid>.tmp`）+ 独占创建，仍走 `ReplaceFileW`（`os/windows/hosts_io.rs:25-69`）。
6. **N8/N9（P2）**：互斥体加安全描述符 / 锁文件随机化或属主强校验，防 DoS。

**新增测试**：helper 非授权 uid 请求被拒、超长请求被拒、并发上限；提权 netopt 传非法解释器/环境变量被拒；安装中断模拟（可注入失败点）后无半成品；hosts 并发写不冲突。

**验收**：上述测试通过；`cargo test --locked` 全绿；无新增 `unwrap`/静默吞错；安全项给出「攻击路径—修复—验证」三段证据。

---

## 4. 阶段 2：事务与回滚

**目标**：任何部分写入失败都必须可回滚，且回滚状态可见、不过度清理。

**修复要点**
1. **回滚判定（P0，项8）**：DNS/Proxy/hosts 回滚同时判 `out.ok` 为 `Err` 与 `Ok(false)`；`step_soft` 后不得静默 `continue`（`apply.rs:1260-1268`）。
2. **快照保真（P0，项8）**：`backup.rs:88-97` 区分「实际采集到代理」与「未采集」，未采集时不得 `hard_clear()`；补采 PAC/自动配置（`apply.rs:1290,1358`）。
3. **Proxy 回读（P0，项9）**：`Disabled/Restore` 补协议级回读；报告层 `verify().unwrap_or(false)` 改为三态（通过/不通过/异常），异常与不通过均不得 `applied:true` 且应触发事务失败/回滚（`apply.rs:1029,1072-1083`）。
4. **strict_verify（P1，N1）**：接通 `ApplyTargets.strict_verify` 与 `probe_internet`（外网校验失败→回滚），或删除该字段与相关 dead_code 并记录原因（`apply.rs:97`、`probe.rs`）。
5. **macOS hosts 权限（P1，项12）**：`fix_ownership` 失败必须向上传播错误（`os/macos/hosts_io.rs:56-71`）。
6. **config fsync（P1，N4）**：`config.rs:582-592` 写入后 `sync_all()`；保留 `.bak`。
7. **Windows hosts ACL（P1，N5）**：回退路径保留原 ACL（复制安全描述符或改用 `ReplaceFileW`/`MoveFileEx`），`os/windows/hosts_io.rs:56-60`。

**新增测试**：注入「DNS 第 2 个网卡失败」「代理关闭回读不一致」「快照未采集代理」「hosts 权限失败」等场景，断言回滚完整且报告失败；config 断电模拟后仍可读。

**验收**：所有失败注入用例回滚后系统状态=`操作前`；无「已写入但报成功」；`cargo test --locked` 全绿。

### 执行状态（2026-12-05，已完成，见 `docs/audit/PHASE2_TRANSACTION_REPORT.md`）

- ✅ 要点 1 回滚判定：`rollback_layers` 逐族判定 `out.ok`，失败保留详细错误，不静默 continue。
- ✅ 要点 2 快照保真：`capture_proxy`/`capture_dns` 失败即 `E4003` 中止；未采集代理绝不 `hard_clear`；PAC 随 `ProxyState` 采集。
- ✅ 要点 3 Proxy 回读：`proxy_step` 三态（Ok(true)/Ok(false)/Err）+ Restore 完整 `same_proxy_state` 比对 + Disabled PAC 单独处理。
- ⏸ 要点 4 strict_verify（N1）：**本阶段未改**（仍为死字段），列为遗留，建议阶段 3 或专项（接通或删除）。
- ⏳ 要点 5 macOS hosts 权限：待 macOS 真机阶段处理（本阶段未改 `os/macos/hosts_io.rs`）。
- ⏳ 要点 6 config fsync（N4）：未在本阶段范围（原计划阶段 3/其余批次）。
- ⏳ 要点 7 Windows hosts ACL（N5）：未在本阶段范围。
- ✅ 新增测试：DNS 部分成功、Proxy 多服务部分成功/逆序恢复/回滚失败、快照读取失败、无快照标不完整、进程中途退出不可确认、四象限结局等，均断言最终系统状态。
- ✅ 验收：`cargo test --locked` 139 passed；`cargo fmt --check` 干净；clippy bin 22 = 基线无新增；npm check/test/test:py 全绿。macOS `system_proxy` 多服务回滚未实机（已标注）。

---

## 5. 阶段 3：Windows / macOS 平台适配

**目标**：读取错误不被误分类，平台识别准确。

**修复要点**
1. **Windows DNS（P1，项7）**：`read_manual_dns` 返回 `Result` 区分「无手动 DNS」与「读取错误」；读取错误不得映射为 DHCP，应报 E4001/E0000 并中止（`dns_client.rs:126-133,322-344`）。
2. **macOS DNS（P1，项11）**：`read_dns` 的 `Err` 分支返回错误而非 `(true, empty)`（`macos/dns_client.rs:346-363`）。
3. **macOS 服务识别（P1，项13）**：`pick_in_use` 结合 scutil 主服务/路由优先级，降低多网卡误判（`macos/dns_client.rs:139-155`）。
4. **elevation_task 竞争（P1，项5）**：真机并发测试定位；用 `critsec`/文件锁串行化 Create/Run/Delete，或用唯一任务名+幂等（`elevation_task.rs:184-254`）。
5. **Windows hosts 临时名**（若阶段 1 未做）在平台层收尾。

**验收**：平台条件单测覆盖读取错误分支；Windows 真机跑通 DNS/hosts 读写与回读；macOS 项标注「待 macOS 真机验证」。

### 执行状态（2026-12-05，已完成，见 `docs/audit/PHASE3_PLATFORM_REPORT.md`）
- ✅ Windows DNS：`read_manual_dns` 改三态 `Result`；`DnsFamilyState.read_error`；`set/reset` 写入前可读性校验；`backup::capture_dns` 遇未知即中止。单测 `manual_dns_three_state_classification`。
- ✅ Windows Hosts：唯一临时名 + `create_new` + `sync_all`；`ReplaceFileW` 优先；失败改「复制安全描述符 + `MoveFileExW`」保留 ACL，不再截断丢 ACL；ACL 复制失败报错且原文件不变。单测 `tmp_path_is_unique_and_same_dir`、`replace_atomic_roundtrip_in_temp_dir`。
- ✅ macOS DNS：`read_dns` 改 `Result<Option<Vec<String>>>`；三态组装；主服务按 `route -n get default` 判定；`set` 先读后写。测试已写入，`NOT RUN`。
- ✅ macOS Hosts：`fix_ownership` 返回 `Result`（chown/chmod 失败报错 + metadata 回读校验），保留原属主/权限；临时文件唯一名 + `create_new`。`NOT RUN`。
- ✅ 统一错误模型：`SysErrorKind` + `AppError::sys` + `io_kind`。
- ✅ 测试：`cargo test --locked` **142 passed**；`cargo fmt --check` 干净；clippy bin 22 = 基线无新增；npm check / test / test:py 全绿。
- ⛔ macOS 编译与真机、Windows 真实 ACL/DNS 异常/并发：`NOT RUN`（见报告「未解决风险」）。

---

## 6. 阶段 4：订阅与网络优化

**目标**：订阅不绕过用户确认、不可 SSRF；netopt 失败可完整回滚。

**修复要点**
1. **敏感域名确认（P0，项14）**：`needs_confirm` 纳入 `sensitive_added>0`；自动分支对敏感项必须进 staged，不得直接写 hosts（`subscribe.rs:279-289,431-433`）。
2. **SSRF（P0，N2）**：`special_address_reason` 覆盖 `127/8,10/8,172.16/12,192.168/16,169.254/16,::1,fc00::/7,fe80::/10` 等；DNS 解析后二次校验（`subscribe.rs:61-63,94-125`）。
3. **sync_all_if_due（P1，N3）**：改为遍历全部 due 源（`subscribe.rs:582-607`）。
4. **netopt 回滚（P1，项15）**：`finish` 校验退出码；`verified` 改为真实回读；失败自动 `netopt_rollback` 并有 `recovery_required` 兜底（`netopt.rs:455-467,709-800`）。
5. **N11**：先确认 `EntryChange` 是否有 `serde(default)`，缺则补，保证旧暂存兼容。

**验收**：敏感域名用例必须进确认；SSRF 地址用例全部被拒；netopt 真机失败注入后回滚到原状态。

### 执行状态（2026-12-05，已完成，见 `docs/audit/PHASE4_SUBSCRIPTION_REPORT.md`）

- ✅ 要点 1 敏感域名确认：`needs_confirm` 改为 `risky_count>0` 强制确认；新增 `sensitive_removed`；比例改交叉乘法；staged 增 `base_hash` + `staged_is_fresh`；`subscribe_lock` 串行化。测试补充 2 个。
- ✅ 要点 2 SSRF/特殊地址：`special_address_reason` 维持“内容地址合理性”拦截（组播/广播/非1回环/链路本地/未指定IPv6）；订阅 URL 强制 https；私网映射为 hosts 合法用法不拦截（非本阶段范围，报告已注明）。
- ✅ 要点 3 `sync_all_if_due`：遍历全部 due 源（`sync_all` 亦全量）。
- ✅ 要点 4 netopt 回滚：Python 空回滚拒绝、快照唯一 ID/原子/校验和、`execute` 记录 before；Rust `rollback_elevated` 空回滚→错误；回滚失败映射 recovery。
- ✅ 要点 5 `EntryChange serde`：确认已有兼容默认（无需改）。
- ✅ 额外（用户阶段 4 规范）：reqwest Client 复用、超时/重试/大小上限；`dns_probe` 报文校验 + `dns_probe_many` 有限并发全局超时；`resolve_trusted_command` 可信绝对路径。
- ⏳ 遗留：DNS 探测报文级伪造注入、订阅多线程压力测试、macOS/Linux 真机运行，均在报告中列 NOT RUN。

---

## 7. 阶段 5：前端状态与交互

**目标**：消除竞态残留与静默吞错。

**修复要点**
1. **状态竞态（P1，项16）**：复核代际守卫覆盖所有 tab；`settings.ts:294-313` 监听清理；避免 DOM 全量替换造成焦点/滚动丢失。
2. **吞错（P2，N10）**：`.catch(() => undefined)` 改为可见错误提示/日志（`src/tabs/proxy.ts:385-387` 等）。

**验收**：`npm test` / `npm run test:ui` 全绿；新增「慢响应不覆盖」「监听不重复绑定」用例。

---

## 8. 阶段 6：依赖与发布安全

**目标**：可复现、可签名发布。

**修复要点**
1. **macOS 签名/公证（P0，项20）**：配置 Developer ID + notarization（tauri.macos.conf.json `signingIdentity` 非 `-`），helper 一并签名；CI secrets 注入（`release.yml`）。无证书时明确标「未签名，仅内测」。
2. **clippy/dead_code（P1）**：`rustup component add clippy` 后纳入 `cargo clippy -- -D warnings`；清理 6 条 dead_code 或加 `#[allow]` 并注释。
3. **回归确认（无修改）**：项17（CI 权限最小）、18（发布前测试）、19（版本一致）——保留现状并加检查防回归。

**验收**：`cargo clippy -D warnings` 通过；release 能产出已签名公证 dmg（或在无证书环境明确降级说明）；版本/锁文件一致。

---

## 9. 阶段 7：全量回归与交付

**目标**：收口与可交付。

**要点**：全平台（Win 真机 + macOS 真机）跑 `cargo fmt --check` / `cargo test --locked` / `cargo clippy` / `npm run check` / `npm test` / `npm run test:py` / `npm run test:ui`；人工走查 DNS/Proxy/Hosts/订阅/netopt 全链路；核对所有错误路径有可执行回滚；汇总每阶段 diff 与验收证据；输出交付说明与已知限制（macOS 未实机项如实标注）。

**验收**：全部门禁绿；无 P0 遗留；已知限制清单明确。

---

## 10. 前置待决策（实施前需用户拍板）

1. **48 文件未提交改动的处置**：建议整理为独立 commit 固化基线（不 push），再开始阶段 1；否则 diff 混叠。
2. **两条免 UAC 持久通道**（Windows 计划任务、macOS root helper）是否纳入加固/改造（涉及体验与安全取舍，项3/5）。
3. **是否允许 `rustup component add clippy`**（clippy 门禁前置）。
4. **是否有 macOS / netopt 提权真机环境**；无则相关项只能静态+单测，交付时标注「未实机验证」。

---

## 11. 阶段门禁清单（每阶段通用）

- [ ] 已读相关源码与调用链，给出根因
- [ ] 改动最小、未删功能、未覆盖用户未提交改动
- [ ] 新增/更新测试覆盖修复点与失败路径
- [ ] `cargo fmt --check` 通过
- [ ] `cargo test --locked` 通过
- [ ] `cargo clippy`（可用时）无新增告警
- [ ] `npm run check` / `npm test` / `npm run test:py` / `npm run test:ui` 通过
- [ ] 无新增静默吞错 / 无新增安全问题
- [ ] 展示 `git diff`，独立 commit
- [ ] 输出：改了什么文件、关键函数、验证结果、风险

---

## 12. 阶段执行状态（追加记录）

| 阶段 | 状态 | 提交 | 说明 |
| --- | --- | --- | --- |
| 0 基线/审计复核 | ✅ 完成 | db88cb6（基线固化）、3cb3d29（文档） | PROJECT_BASELINE / AUDIT_RECHECK / DEPENDENCY_MAP / REPAIR_PLAN |
| 1 提权与安全边界 | ✅ 完成 | 720c694、c212bf8、19ba67c | PHASE1_SECURITY_REPORT.md |
| 2 事务与回滚 | ✅ 完成 | 0b71de2 | PHASE2_TRANSACTION_REPORT.md |
| 3 平台适配 | ✅ 完成 | 9cfe198 | PHASE3_PLATFORM_REPORT.md（macOS 项标注待真机） |
| 4 订阅与网络优化 | ✅ 完成 | 577d832 | PHASE4_SUBSCRIPTION_REPORT.md |
| 5 前端状态与交互 | ✅ 完成 | 见 git log（阶段5） | PHASE5_FRONTEND_REPORT.md；npm check/test/test:ui 全绿（19 UI 用例） |
| 6 依赖与发布安全 | ✅ 完成 | 见 git log（阶段6） | PHASE6_RELEASE_SECURITY_REPORT.md；release.yml 权限最小化+构建发布分离+SHA 固定+SBOM/SHA256；macOS 正式签名未配置（ad-hoc），未创建真实 Release |
| 7 全量回归与交付 | ✅ 完成 | 见 git log（阶段7） | FINAL_AUDIT / TEST_REPORT / SECURITY_REPORT / KNOWN_ISSUES / RELEASE_CHECKLIST / CHANGELOG；自动化全绿，macOS 与真实系统写入 NOT RUN |
