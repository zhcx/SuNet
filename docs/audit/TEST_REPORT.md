# TEST_REPORT — SuNet 阶段 7 全量回归

- 日期：2026-12-05
- 环境：Windows 11 本机；Node `v26.13.1`、npm `11.20.0`、Rust/cargo `1.100.0`
- 原则：只记录**实际执行**的结果；未执行的标 **NOT RUN**，不以推断代替。

## 1. 质量门（逐项退出码）

| # | 命令 | 退出码 | 结果 |
| --- | --- | --- | --- |
| 1 | `cargo fmt --check` | 0 | 通过（无格式差异） |
| 2 | `cargo test --locked` | 0 | **144 passed / 0 failed** |
| 3 | `cargo clippy --locked --all-targets` | 0 | 通过；bin 22 告警、test 24（21 重复）——均为基线存量，无新增 |
| 4 | `npm ci` | 0 | 安装成功（严格按 lockfile） |
| 5 | `npm run check`（tsc） | 0 | 干净 |
| 6 | `npm test` | 0 | **7 passed / 0 failed** |
| 7 | `npm run test:py` | 0 | **Ran 32 tests OK** |
| 8 | `npm run test:ui` | 0 | **19 passed / 0 failed** |
| 9 | `npm audit --omit=dev` | 0 | **found 0 vulnerabilities** |
| 10 | `cargo audit` | — | **NOT RUN**（未安装 `cargo audit`；不伪称已执行） |

原始日志：`/tmp/sunet_gate.log`（本机）。

## 2. 测试套件统计

| 套件 | 数量 | 备注 |
| --- | --- | --- |
| Rust 单元/集成（`cargo test --locked`） | 144 | 新增 25：txn/proxy_multi/backup/dns 三态/hosts 原子写/订阅确认/快照/脚本哈希等 |
| Python netopt（`test_netopt.py`） | 32 | 新增 5：快照校验、空回滚拒绝、回滚错误、批量探测、可信命令 |
| 前端单测（`npm test`） | 7 | — |
| UI 回归（Playwright，`test:ui`） | 19 | 新增 5：草稿+焦点跨刷新、并发合并、大列表窗口化、连点去重、XSS 转义 |

## 3. 故障注入覆盖矩阵

> 「自动化」= 有单元/组件测试覆盖（模拟注入）；「真实」= 在真实系统/真机注入。本轮无真机，真实列一律 NOT RUN。

| 注入场景 | 自动化 | 真实 | 证据/说明 |
| --- | --- | --- | --- |
| DNS 修改中途失败（IPv4 成功、IPv6 失败） | PASS | NOT RUN | `dns_partial_success_final_state_only_v4_changed`、`set_dns_families` 逐族记录、回滚逆序 |
| Proxy 修改中途失败（多服务首个成功、次个失败） | PASS | NOT RUN | `proxy_multi::first_service_succeeds_second_fails_keeps_record`、`restore_reverse_restores_all_and_untouched` |
| Hosts 写入中断 | PARTIAL | NOT RUN | `replace_atomic_roundtrip_in_temp_dir` 覆盖成功路径；**无进程中断注入** |
| Snapshot 读取失败 | PASS | NOT RUN | `capture_dns_aborts_on_unreadable_interface`、`capture_proxy_absent_when_not_included` |
| Rollback 失败 | PASS | NOT RUN | `txn::outcome_four_quadrants`、`test_rollback_error_result_is_not_success` |
| Helper 被终止 | — | NOT RUN | macOS；无设备 |
| IPC 超时 | PARTIAL | NOT RUN | daemon/ipc 有超时与长度上限逻辑；跨进程超时未真实注入 |
| Python 脚本被替换 | PASS | NOT RUN | `validate_script`/manifest/tamper 测试（`test_validate_script_*`） |
| 网络请求超时 | NOT RUN | NOT RUN | 订阅超时逻辑存在（20s 总超时/1 次重试）；**无超时注入测试** |
| 订阅数据并发覆盖 | PARTIAL | NOT RUN | `staged_freshness_and_fingerprint`、`subscribe_lock`；真实并发压测未做 |

## 4. 数据完整性检查（代码审查 + 单测）

| 项 | 结论 | 依据 |
| --- | --- | --- |
| 用户原有 DNS 未丢失 | 设计保证 | 快照 `capture_dns` 读失败即 E4003 中止；回滚逐网卡逆序恢复并回读 |
| 用户原有代理配置未丢失 | 设计保证 | `proxy_existed` 真实记录；未采集代理的快照绝不 `hard_clear`；`Restore` 用 `same_proxy_state` 完整比对 |
| Hosts 原内容与权限未被破坏 | 设计保证 | Windows `ReplaceFileW`/`MoveFileExW` 保 ACL；macOS `fix_ownership` 回读校验；托管区块只改管理段 |
| 订阅旧数据未被静默覆盖 | 设计保证 | `base_hash`/`staged_is_fresh` 过期拒绝；敏感增改删强制确认；`subscribe_lock` 串行 |
| 快照未被意外覆盖 | 设计保证 | 唯一 ID + 排他 `os.link` 原子写 + SHA-256 校验；损坏快照拒绝加载 |
| 回滚失败不显示成功 | 设计保证 | `TxnOutcome` 四结局；空回滚列表判失败；`rollback_error` 上报 Rust |

> 上述为**代码与单测层面**的保证；**真实系统破坏性注入 NOT RUN**，需在隔离测试机复验。

## 5. 平台测试情况

- **Windows**：仅自动化（单元/组件/UI）在本机执行并通过；真实 DNS/代理/Hosts/UAC/IPC/netopt 写入 **NOT RUN**（验收机不改真实网络）。
- **macOS**：**全部 NOT RUN**（无设备）；代码仅 `cargo fmt` 语法解析。

## 6. 结论

自动化质量门全绿（除 `cargo audit` 未运行）。自动化覆盖了事务回滚、快照完整性、订阅确认、脚本可信等关键路径；但**真实系统级与 macOS 实机验证仍缺位**，发布前必须补齐。
