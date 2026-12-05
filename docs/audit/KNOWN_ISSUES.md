# KNOWN_ISSUES — SuNet 已知问题清单（截至 2026-12-05）

> 仅列**当前仍存在**或**无法在本轮验证**的项。已修复项见 SECURITY_REPORT / 各阶段报告。

## A. 代码层面遗留（低危，不阻断发布）

| ID | 严重度 | 问题 | 位置 | 影响 | 建议 |
| --- | --- | --- | --- | --- | --- |
| N1 | 低 | `ApplyPlan.strict_verify` 为死字段，未参与回滚判定 | `src-tauri/src/apply.rs:102` | 外网连通校验失败不会触发回滚 | 后续接入或移除字段 |
| N10 | 低 | 少量 `.catch(() => undefined)` 静默吞错 | `src/quick.ts:74,230,702,749,762,771`、`src/settings.ts:280-281`、`src/tabs/proxy.ts:386` | 非关键路径错误被吞，排障困难 | 补日志/用户提示 |
| N12 | 低 | `snapshot_usable()` 无已应用记录时回退 `true` | `src-tauri/src/apply.rs:679-684` | 极端情况可能放过陈旧还原点 | 结合 generation 加固 |

## B. 未验证（NOT RUN / 无环境）

| ID | 项 | 状态 | 说明 |
| --- | --- | --- | --- |
| K1 | macOS 全部实机功能（DNS/多服务代理/VPN/Hosts 权限/Helper 安装升级/IPC/提权/回滚） | NOT RUN | 无 macOS 设备；代码仅 `cargo fmt` 语法解析 |
| K2 | Windows 真实系统写入（DNS/代理/Hosts/UAC/Silent Elevation/跨进程 IPC/netopt 真机） | NOT RUN | 验收机不改真实网络；仅单元/组件测试 |
| K3 | `cargo audit` | NOT RUN | 环境未安装；需另行执行 |
| K4 | GitHub Actions 真实端到端发布 | NOT RUN | 仅静态校验 YAML/权限/SHA；未创建真实 Release |
| K5 | macOS Developer ID 签名 / 公证 / stapling / Gatekeeper | NOT CONFIGURED | 无 Apple 证书；当前 ad-hoc 签名 |

## C. 覆盖不足（测试空缺，风险中-低）

| ID | 项 | 说明 |
| --- | --- | --- |
| K6 | 订阅网络**超时注入**测试 | 超时逻辑存在，无注入用例 |
| K7 | 订阅**并发压测** | 有 freshness 单测与锁，真实并发未压测 |
| K8 | DNS 探测**伪造报文**注入 | 已校验 tid/QR/来源/rcode，无对抗性伪造测试 |
| K9 | Hosts 写入**进程中断**注入 | 有原子写单测，无中途崩溃注入 |
| K10 | 订阅 HTTP `Content-Type` 强校验 | 当前未强制校验类型（影响低） |

## D. 已知设计取舍（非缺陷）

- 前端大列表用「分页/显示更多」而非真正虚拟滚动（极端数万条建议后续虚拟化）。
- UI 测试依赖宿主浏览器（Windows 用 msedge/chrome）。
- `cargo clippy` 存量 22 条告警（winapi 缩写、MSRV、dead_code 等）保留未清零，避免误伤发布；新增代码无新增告警。

## E. 发布阻断项（必须解决才能公开发布）

1. **macOS 正式签名与公证缺失**（K5）。
2. **macOS 全量实机验证缺失**（K1）。
3. **真实系统写入与回滚未在受控环境复验**（K2）。

> 以上三项未完成前，仅建议 Windows 内部测试分发，不进行面向公众的正式发布。
