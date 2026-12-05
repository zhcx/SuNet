# FINAL_AUDIT — SuNet 全项目最终质量验收

- 项目：速网 SuNet（Rust + Tauri 2 + TypeScript + Python；Windows / macOS）
- 验收日期：2026-12-05
- 基线提交：`db88cb6` → 最终：`e87e294`（本地 `main`，**未 push**）
- 验收环境：**Windows 本机（Windows 11 + Node 26 + Rust 1.100）**；**无 macOS 真机**，macOS 项一律 NOT RUN
- 说明：本阶段只做回归与修复，不做计划外大规模重构。

## 1. 结论（发布建议）

- **代码质量门（自动化）全部通过**：cargo fmt / cargo test（144）/ cargo clippy / npm ci / npm run check / npm test（7）/ npm run test:ui（19）/ Python（32）/ npm audit（0 漏洞）——退出码均为 0。
- **Windows 自动化与单元级验证通过**；**Windows 真实系统写入类操作（改 DNS/代理/Hosts、UAC、Silent Elevation、跨进程 IPC、netopt 真机）本轮 NOT RUN**（避免在验收机上改动真实网络配置）。
- **macOS 全部实机项 NOT RUN**（无设备）。
- **不建议立即正式公开发布**。建议：
  1. Windows 可先做**内部测试分发**；
  2. 公开发布前必须补齐：macOS 真机全量验证 + Apple Developer ID 签名与公证（发布阻断项）+ `cargo audit`；
  3. 三项遗留低危问题（N1/N10/N12）不阻断发布，但应排期清理。

## 2. 修复问题数量与分级

- 问题总数：**32 项** = 历史审计 20 项 + 本轮新增 12 项（N1–N12）。
- 代码层面已处置：**29 项**（其中 5 项历史问题在阶段 0 之前已在工作区修复，24 项由阶段 1–6 修复）。
- 明确遗留：**3 项**（N1 strict_verify 死字段、N10 少量 `.catch` 静默吞错、N12 `snapshot_usable` 回退 true），均为**低危、不阻断**。
- 发布阻断（非代码可解）：**macOS 正式签名/公证未配置**（历史项 20）；**macOS 实机验证 NOT RUN**。

| 级别 | 范围 | 总数 | 已修复 | 遗留 | 说明 |
| --- | --- | --- | --- | --- | --- |
| P0 | 提权、任意代码/路径执行、TOCTOU、快照覆盖、数据丢失、敏感订阅绕过 | 12 | 12 | 0 | 阶段 1–4 修复 |
| P1 | 事务/回滚、平台适配、订阅确认、错误模型、DNS 探测 | 14 | 12 | 2（N1、N12） | 低危遗留 |
| P2 | 文档、CI/发布、版本一致、前端体验与吞错 | 6 | 5 | 1（N10） | 低危遗留 |
| 合计 | — | 32 | 29 | 3 | — |

> 分级为按影响面归类，逐条证据见 `docs/audit/AUDIT_RECHECK.md` 及各阶段报告。

## 3. 修改文件统计

- 阶段 0 基线固化起至最终：**47 个文件变更，+4980 / −581**（含文档）。
- 9 个提交（`db88cb6..e87e294`）：

| 提交 | 说明 | 文件 | 变更 |
| --- | --- | --- | --- |
| `3cb3d29` | 阶段0 文档 | 4 | +663 |
| `720c694` | 提权/安全边界首批加固 | 9 | +223/−15 |
| `c212bf8` | 提权/安全边界/IPC/可信执行（规范二） | 5 | +703/−74 |
| `19ba67c` | 阶段1 报告 | 1 | +104 |
| `0b71de2` | 阶段2 事务/快照/回滚 | 11 | +1138/−94 |
| `9cfe198` | 阶段3 平台适配与统一错误模型 | 11 | +835/−130 |
| `577d832` | 阶段4 订阅/网络/netopt/DNS/命令路径 | 12 | +574/−64 |
| `6536cdc` | 阶段5 前端状态与交互 | 5 | +487/−106 |
| `e87e294` | 阶段6 发布流水线安全 | 3 | +276/−121 |

主要代码文件：`src-tauri/src/{txn.rs, proxy_multi.rs, apply.rs, backup.rs, subscribe.rs, netopt.rs, elevation_task.rs, critsec.rs, ipc.rs, error.rs}`、`os/windows/{dns_client.rs, hosts_io.rs, fs_security.rs, winapi.rs, system_proxy.rs}`、`os/macos/{dns_client.rs, hosts_io.rs, system_proxy.rs, net.rs, fs_security.rs}`、`helper/{daemon.rs, install.rs}`、`src/main.ts`、`src/tabs/hosts.ts`、`.github/workflows/release.yml`、`resources/netopt/*.py`。

## 4. 新增测试数量

| 套件 | 基线 | 现在 | 新增 |
| --- | --- | --- | --- |
| Rust `cargo test` | 119 | **144** | +25 |
| Python（netopt） | 27 | **32** | +5 |
| 前端单测 `npm test` | 7 | **7** | 0 |
| UI 回归 `test:ui` | 14 | **19** | +5 |
| 合计 | 167 | **202** | **+35** |

## 5. 平台验证

### Windows 10/11
| 项 | 状态 |
| --- | --- |
| DNS 设置与恢复（IPv4/IPv6、DHCP/静态） | 单元/三态分类测试 PASS；**真实注册表写入 NOT RUN** |
| 系统代理 | 单元测试 PASS；**真实 HKCU/WinHTTP 写入 NOT RUN** |
| Hosts 读写（原子替换保 ACL） | 原子替换单测 PASS；**真实 hosts 写入 NOT RUN** |
| 管理员权限 / Silent Elevation | Job-ID 状态机单测 PASS；**真实 UAC / 计划任务 NOT RUN** |
| IPC 并发 | 独占认领单测 PASS；**跨进程并发 NOT RUN** |
| 失败回滚 | 事务/回滚单测 PASS；**真实系统回滚 NOT RUN** |
| 网络优化（netopt） | Python 单测 PASS；**真实提权执行 NOT RUN** |

### macOS
| 项 | 状态 |
| --- | --- |
| DNS 设置与恢复 / Wi-Fi / Ethernet / 多服务 / VPN / IPv4-IPv6 | **NOT RUN**（无设备） |
| 系统代理（多 Network Service） | **NOT RUN** |
| Hosts 权限修复 | **NOT RUN** |
| Helper 安装 / 升级 / IPC / 提权 / 回滚 | **NOT RUN** |
| 正式签名 / 公证 / Gatekeeper | **NOT CONFIGURED**（无 Apple 证书） |

> 所有 macOS 代码改动仅经 `cargo fmt` 语法解析，未类型检查、未运行；不得视为 PASS。

## 6. 未解决问题（3 项，均低危）

1. **N1**：`ApplyPlan.strict_verify` 仍为无读取点的字段，外网连通校验不参与回滚判定（`src-tauri/src/apply.rs:102` 定义，无读取点）。
2. **N10**：`src/quick.ts`、`src/settings.ts`、`src/tabs/proxy.ts` 仍存在 `.catch(() => undefined)` 静默吞错（少量，非关键路径）。
3. **N12**：`snapshot_usable()` 在「无已应用代理记录」时回退 `true`（`src-tauri/src/apply.rs:679-684`），极端情况下可能放过陈旧还原点。

## 7. 已知风险

- **macOS 未实机**：helper/签名/多服务代理/netopt 全链路风险未知。
- **正式签名缺失**：macOS 公开分发无法通过 Gatekeeper。
- **未跑 `cargo audit`**（环境未装）；npm 生产依赖 audit 为 0 漏洞。
- **真实系统写入未在验收机执行**：所有系统级写入的正确性依赖代码审查 + 单元测试，需在受控测试机/真机复验。
- CI 流水线未在 GitHub 托管 runner 真实执行（仅静态校验 YAML/SHA/权限）。

## 8. 相关报告

`PROJECT_BASELINE.md`、`AUDIT_RECHECK.md`、`DEPENDENCY_MAP.md`、`REPAIR_PLAN.md`、`PHASE1_SECURITY_REPORT.md` ~ `PHASE6_RELEASE_SECURITY_REPORT.md`、`TEST_REPORT.md`、`SECURITY_REPORT.md`、`KNOWN_ISSUES.md`、`RELEASE_CHECKLIST.md`（均在 `docs/audit/`）。
