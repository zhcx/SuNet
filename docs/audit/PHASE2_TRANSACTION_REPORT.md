# 阶段 2 报告：系统配置事务与回滚机制重构

> 仓库：`D:\Projects\SuNet`（分支 `main`）
> 范围：`apply.rs`、`backup.rs`、`task_runner.rs`、`dns_client.rs`、`system_proxy.rs`、`hosts_io.rs`（含 macOS `system_proxy.rs`）
> 原则：不改变现有功能与操作习惯；建立统一事务模型；修复快照、DNS/Proxy 回滚、Proxy 回读缺陷；补充故障注入测试；回滚验证不完整不进入阶段 3。

---

## 一、事务状态模型

新增 `src-tauri/src/txn.rs`，在**不破坏**原有 `ApplyReport` / `ApplyStep` / `Snapshot` / `RollbackReport` 结构的前提下，附加统一事务痕迹。

### 1.1 状态机

七个状态：`Prepared → Applying → Verifying → Committed`，异常分支 `RollingBack → RolledBack | RollbackFailed`。

```
Prepared ──▶ Applying ──▶ Verifying ──▶ Committed
                 │              │
                 └──────┬───────┘
                        ▼
                   RollingBack ──▶ RolledBack
                        │
                        └────────▶ RollbackFailed
```

### 1.2 每个操作记录（`TxnOp`）

| 字段 | 含义 |
| --- | --- |
| `op_id` | 操作 ID（稳定，可追踪到具体对象） |
| `kind` | 操作类型（`proxy` / `hosts` / `dns`） |
| `target` | 目标系统对象（如 `dns:Wi-Fi`、`proxy:系统代理`） |
| `before` | 操作前快照（JSON，读不到则为 `null`） |
| `before_complete` | 操作前状态是否**完整可读**（`false` 时禁止据此写入） |
| `attempted` | 是否已尝试写入 |
| `changed` | 已成功修改的具体对象列表 |
| `write_result` | 写入结果（Ok / 错误） |
| `verify_result` | 回读验证结果（`verified: true/false` + message） |
| `rollback_result` | 回滚结果（Ok / 错误） |

`build_txn_ops()` 依据真实快照与每层 `ApplyStep` 生成，**不编造**：写失败/未覆盖的对象不会被标成「已修改」。

### 1.3 四象限结局（禁止「无错误=成功」）

`TxnOutcome`：`Success` / `FailedFullyRestored` / `FailedPartiallyRestored` / `FailedStateUnknown`，由
`derive(ok, rolled_back, recovery_required)` 判定：

- `ok` → `Success`
- `!ok && !rolled_back` → `FailedStateUnknown`（未尝试回滚 / 不可确认）
- `!ok && rolled_back && !recovery_required` → `FailedFullyRestored`
- `!ok && rolled_back && recovery_required` → `FailedPartiallyRestored`

回滚不再用「空列表 `all()`」表示成功；只有真正的回读一致才算完全恢复。

---

## 二、快照机制修复（`backup.rs`）

1. **先解析真实目标，再采快照**：`apply()` 先 `resolve_targets()` 得到真实 DNS alias，再 `backup::take()`。
2. **快照失败不再降级**：抽出的 `capture_proxy()` / `capture_dns()` 任一目标读取失败直接返回 `E4003` 中止，**不**把失败转成 `None` 继续。
3. **区分语义**：`include_*` 为假 → 明确 `(None,false)`（该层未纳入）；纳入但读失败 → 中止（区别于「不存在」）。
4. **快照与实际修改对象一一对应**：`take()` 的 `dns_aliases` 取自已解析目标；`hosts`/`proxy` 按 `include_*` 与真实状态采集。
5. **未知状态禁止 `hard_clear`**：回滚时只有 `snap.proxy.is_some()` 才执行 proxy 还原，否则绝不 `hard_clear`（修复 `proxy_existed` 恒真清用户代理问题），并将其标为 `recovery_required`。
6. 特别测试：`capture_dns_aborts_on_unreadable_interface`（读取失败即中止）、`capture_proxy_absent_when_not_included`、`capture_dns_empty_targets_is_ok`。

---

## 三、DNS 部分成功回滚（`task_runner.rs` / `apply.rs`）

- `set_dns_families()` 逐族（先 IPv4 后 IPv6）记录 `ApplyStep{applied,verified}`；第一项成功、第二项失败时**保留第一项记录**，并返回首个错误。
- `dns_set` 成功/失败均把逐族结果写入 `TaskOutput.extra.families`（结构化），不再只回一个总 `ok`。
- `rollback_layers()` 的 DNS 分支：逐网卡、逐族分别下发还原，逐条判定 `out.ok`（**不再只判 `is_err`**），逆序（先 v6 后 v4）。
- 测试：`dns_partial_success_final_state_only_v4_changed`（验证最终系统状态仅 IPv4 被改）、`dns_set_requires_alias`。

## 四、Proxy 部分成功回滚

- 新增 `src-tauri/src/proxy_multi.rs`：`run_services()` 逐服务执行，首错即停但保留前面已成功记录；`restore_applied_reverse()` 按逆序恢复全部已修改服务，未修改的不动。
- macOS `system_proxy.rs`：`write_manual` 先逐服务 `read_service` 保存 `before_states`，失败时 `restore_applied_reverse` 逆序写回并返回 `E3002`（携带回滚数量）；`restore` 的 `take_snapshot` 分支改为逆序（`prev.iter().rev()`）逐服务 `write_service_full`；fallback 分支同样逐服务记录、失败逆序恢复。
- 测试：`first_service_succeeds_second_fails_keeps_record`、`restore_reverse_restores_all_and_untouched`、`restore_failure_is_reported`（均断言最终系统状态，而非只看返回值）。

## 五、Proxy 回读验证（`apply.rs::proxy_step`）

1. `Enabled`：`system_proxy::verify(true)` 三态处理——`Ok(true)` 通过、`Ok(false)` 判定不一致、`Err` 记为读取错误；**回读失败不再报告 `ok=true`**。
2. `Restore`：用 `ProxyWrite::Restore(snap)` + `same_proxy_state` 对完整代理状态（enable/server/bypass/pac/各协议）比对，而非仅 `verify(enable)`。
3. `Disabled` 的 PAC 语义单独处理：`step_soft` 记录 PAC，`verify(false)` 单独回读。
4. 区分「验证失败」（读到但不等）与「读取错误」（读不到，`E3004`）。

## 六、统一回滚策略（`apply.rs::rollback_layers`）

1. 任意关键层失败即停止后续写入，进入 `rollback_layers`。
2. 记录全部已尝试 / 已成功修改对象（`ApplyStep` + `TxnOp.changed`）。
3. 逆序回滚：`dns → proxy → hosts`，DNS 内部族级逆序（v6 → v4）。
4. 回滚失败保留详细错误（`step_soft(..., ok=false)`），不吞错。
5. **不再用日志代替错误状态**：每步回滚结果写入 `steps`。
6. 不再用空列表 `all()` 表示成功。
7. 回滚后**重新读取系统状态**：DNS `get`、hosts `read_raw`、proxy `read` 与期望比对；不一致或读不到 → `recovery = true`。
8. 最终四结局见 §1.3。

## 七、故障注入测试（已验证「最终系统状态」）

| 场景 | 测试 |
| --- | --- |
| DNS IPv4 成功、IPv6 失败 | `dns_partial_success_final_state_only_v4_changed`、`dns_set_family_order_and_partial_keep` |
| Proxy 第一 service 成功、第二失败 | `proxy_multi::tests::first_service_succeeds_second_fails_keeps_record` |
| 回滚逆序恢复全部 | `proxy_multi::tests::restore_reverse_restores_all_and_untouched` |
| 回滚本身失败需报告 | `proxy_multi::tests::restore_failure_is_reported` |
| 快照读取失败即中止 | `backup::tests::capture_dns_aborts_on_unreadable_interface` |
| 快照未纳入 ≠ 读取失败 | `backup::tests::capture_proxy_absent_when_not_included` |
| 无快照必须标 before_complete=false | `apply::tests::build_txn_ops_marks_incomplete_snapshot` |
| 进程写入中途退出 → 不可确认 | `txn::tests::mid_write_crash_is_unknown_not_success` |
| 四象限结局 | `txn::tests::outcome_four_quadrants` |
| 状态机合法路径 | `txn::tests::state_machine_allows_expected_paths` |
| 回滚回读比较语义（DHCP/手动） | `apply::tests::dns_family_matches_semantics` |

> 说明：系统命令执行失败、权限不足、真实回读不一致依赖真实系统/提权环境，当前以「注入返回 Err / 只读比较函数」的单元测试覆盖判定逻辑；真实系统级失败注入需在提权实机（Windows 管理员 / macOS 真机）执行，见 §九。

---

## 八、修改文件与 diff 概述

| 文件 | 变更 |
| --- | --- |
| `src-tauri/src/txn.rs`（新增） | 事务状态机、TxnOp、四象限结局、4 单测 |
| `src-tauri/src/proxy_multi.rs`（新增） | 多服务部分成功/逆序恢复、3 单测 |
| `src-tauri/src/apply.rs` | ApplyReport 增 `txn`；`build_txn_ops`、`dns_family_matches`；`rollback_layers` 重写（逐族判定/逆序/回读确认）；`proxy_step` 重写（三态+PAC+Restore 完整比对）；新增 2 单测 |
| `src-tauri/src/backup.rs` | `capture_proxy`/`capture_dns` 失败中止；3 单测 |
| `src-tauri/src/task_runner.rs` | `dns_set` 结构化逐族结果；1 单测 |
| `src-tauri/src/os/macos/system_proxy.rs` | 多服务部分成功逆序回滚（待 macOS 真机验证） |
| `src-tauri/src/cmd/netopt.rs` / `cmd/proxy.rs` | 补 `txn: Default::default()` |
| `src-tauri/src/main.rs` | 声明 `mod txn; mod proxy_multi;` |

统计：7 文件修改 + 2 新增文件，`+540 / -94`（不含新文件行数）。

## 九、验证与未验证项

**已在本机（Windows）验证**
- `cargo fmt --check` ✅
- `cargo test --locked` ✅ **139 passed / 0 failed**
- `cargo clippy --locked --all-targets`：bin 22 告警 = 基线（无新增；新增文件的 `#![allow(dead_code)]` 用于 Windows 未调用但由测试/macOS 使用的 API）
- `npm run check`（tsc）✅；`npm test` ✅ 0 fail；`npm run test:py` ✅ 27 passed

**未验证（需对应平台）**
- macOS `system_proxy.rs` 多服务回滚：本会话为 Windows，仅通过 `cargo fmt` 解析，**未编译、未真机运行**——待 macOS 真机验证。
- 真实提权环境下的系统级故障注入（权限不足 / 回读不一致 / 回滚失败）：待 Windows 管理员 / macOS 真机。

## 十、遗留 / 后续

- `apply.rs` 的 `strict_verify` 字段仍为死字段（历史审计 N1），阶段 2 未纳入语义改造；建议阶段 3 或专项处理（或删除字段，避免误导）。
- `backup.rs:295` 的 `sort_by_key` 为基线既有 clippy 建议，未在本次范围内改动。
- 阶段 2 未进入阶段 3；按流程在此停止，等确认。
