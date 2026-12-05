# 阶段 3 平台适配与可靠性修复报告

- 日期：2026-12-05
- 范围：Windows / macOS 系统 API 调用、DNS 识别、Hosts 写入、权限处理、默认路由判断、统一系统操作错误模型。
- 代码基线：阶段 2 交付提交 `0b71de2` 之上。
- 环境：本会话在 **Windows** 实机；macOS 源码在本机无法编译/运行。

## 结论摘要

- **Windows 侧：已实现并实机验证**（cargo test / fmt / clippy / npm 检查全绿）。
- **macOS 侧：已按同等语义重写源码，但本机无法编译、无法真机运行 —— 一律标记 `NOT RUN`**，需在 macOS 真机复核。
- 统一错误模型：新增 `SysErrorKind` 枚举 + `AppError::sys()`，在平台层用「类别 + 子系统错误码」表达根因。

---

## 一、Windows DNS（`src-tauri/src/os/windows/dns_client.rs`）

### 问题
旧 `read_manual_dns` 返回 `Option<Vec<String>>`：注册表键不存在、无 `NameServer` 值、**权限拒绝、类型错误、其他读取失败**全部被 `.ok()?` 折叠成 `None`，而 `None` 又被 `enumerate_interfaces` 当作「自动获取（DHCP）」。于是：
- 读取失败被误判为 DHCP；
- 写入前的状态判断建立在错误前提上，可能覆盖用户真实配置。

### 修复
1. `read_manual_dns(guid, family) -> Result<Option<Vec<String>>>` 三态：
   - `Ok(Some(list))` = 手动静态；
   - `Ok(None)` = 键不存在 / 无 `NameServer` 值 / 值为空 → 自动获取；
   - `Err` = 权限拒绝（raw 5 / PermissionDenied）、类型错误（raw 13 / InvalidData）及其他读取失败 → 返回 `E4003` + `SysErrorKind::PermissionDenied|ReadFailed`，**绝不当作 DHCP**。
2. `DnsFamilyState` 新增 `read_error: Option<String>`（`#[serde(default, skip_serializing_if)]`，兼容旧快照与前端）：`Some` 表示「未知」。
3. 新增 `parse_manual_list()`、`build_family_state()`，`enumerate_interfaces` 改用三态组装。
4. `set()` / `reset()` 在写入前先 `read_manual_dns(...)?`：读取异常直接中止，不覆盖写入；写后回读也用 `?`，读取失败视为不一致（`E4003`）。
5. `backup.rs::capture_dns`：采集到 `read_error=Some` 视为未知，`E4003` 中止整个事务（回滚不失依据）。

### 测试
- 已执行：`os::windows::dns_client::tests::manual_dns_three_state_classification` —— 覆盖 DHCP / 静态 / 读取异常（未知）/ IPv4 与 IPv6 双栈独立分类；`parse_manual_list` 空串与空白。
- `NOT RUN`（系统级）：真实注册表的「键不存在 / 权限拒绝 / 类型错误」、真实双栈网卡读取（需管理员与本机网络，未在本轮以真实权限构造）。

---

## 二、Windows Hosts（`src-tauri/src/os/windows/hosts_io.rs`）

### 问题
旧实现在 `ReplaceFileW` 失败时回退为**截断覆盖**（`fallback_write`），会丢失目标文件的 ACL/属性；且未显式 `sync_all`。

### 修复
1. 临时文件：随机名 `hosts.<uuid>.tmp` + `create_new`（防抢占/符号链接），并校验非重解析点。
2. 写入后 `flush` + `sync_all`（落盘后再替换）。
3. 首选 `ReplaceFileW`（原子，天然保留目标 ACL/属性）。
4. `ReplaceFileW` 失败时**不再截断覆盖**：先用 `GetSecurityInfo` 读取原文件安全描述符（属主/组/DACL），用 `SetSecurityInfo` 复制到临时文件，再 `MoveFileExW(REPLACE_EXISTING|WRITE_THROUGH)` 替换 → ACL 保留。ACL 复制失败或两次替换均失败：删除临时文件并报错，**原文件保持不变**。
5. `winapi.rs` 新增 `MoveFileExW`、`SetSecurityInfo` 及相关常量（`READ_CONTROL/WRITE_DAC/WRITE_OWNER/DACL|GROUP_SECURITY_INFORMATION/MOVEFILE_*/INVALID_HANDLE_VALUE` 等）。

### 测试
- 已执行：`tmp_path_is_unique_and_same_dir`（唯一名 + 同目录）；`replace_atomic_roundtrip_in_temp_dir`（普通临时目录真实写入并回读内容一致）。
- `NOT RUN`（系统级）：真实 `C:\Windows\System32\drivers\etc\hosts` 的 ACL 不同、文件被占用、并发写入、替换中断、权限不足（需管理员与真实 hosts）。

---

## 三、macOS DNS（`src-tauri/src/os/macos/dns_client.rs`）

### 修复
1. `read_dns(service) -> Result<Option<Vec<String>>>`：`networksetup` 退出码非 0 → `Err`（含 stderr 首行），不再返回 `(true, empty)`；「aren't any DNS Servers」/空输出 → `Ok(None)`；否则 `Ok(Some(list))`。
2. `DnsFamilyState` 同样新增 `read_error`；`build_family_states()` 三态组装，`enumerate()` 改用之。
3. `set()` 先 `read_dns(...)?` 再合并（读取失败即中止，不把失败当 DHCP）；写后回读同样 `?`。
4. **主服务识别**改为按真实默认路由：新增 `default_route_device()`（`/sbin/route -n get default` → `interface:`）与纯函数 `parse_default_route_interface()`；`enumerate` 用默认路由设备匹配 `has_default_gateway`，查不到时退回「第一个未停用服务」。
5. `net.rs` 新增 `ROUTE` 常量。

### 测试（已写入源码，`NOT RUN` — 需 macOS）
- `read_state_three_way_classification`：自动/静态/读取失败三态 + v4/v6 分流。
- `default_route_interface_parsed`：`interface: en0` 解析。
- 真实场景（Wi-Fi / Ethernet / VPN / 多网卡 / IPv4-only / IPv6-only / 双栈 / 读取失败）均为 `NOT RUN`。

---

## 四、macOS Hosts（`src-tauri/src/os/macos/hosts_io.rs`）

### 修复
1. 临时文件改唯一名 `hosts.tmp.<uuid>` + `create_new` + `sync_all`。
2. `fix_ownership` 签名改为 `Result<()>`：**chown 失败、chmod 失败都返回错误**（不再只 `log::warn`）。
3. 替换前记录原文件 `(uid,gid,mode)`，替换后按原值还原（保留原有权限/属主；缺省 `root:wheel 0644`）。
4. 还原后 `metadata` 回读校验 `uid/gid/mode`，不一致报 `SysErrorKind::VerificationFailed`。
5. `rename` 失败删除临时文件并报错（原文件不变）。

### 测试
- `NOT RUN`（需 macOS 真机 + 管理员）：`/etc/hosts` 替换、权限修复失败、回读不一致。

---

## 五、统一系统操作错误模型（`src-tauri/src/error.rs`）

新增：
- `pub enum SysErrorKind { PermissionDenied, NotFound, Unsupported, ReadFailed, WriteFailed, VerificationFailed, RollbackFailed }`
- `AppError` 新增 `kind: Option<String>`（`serde(default)`，向后兼容）。
- `AppError::sys(kind, code, detail)`：detail 前缀 `[类别]`，便于日志/报告检索。
- `AppError::io_kind(&io::Error) -> SysErrorKind`：把 `std::io::Error` 归类。
- 映射到既有错误码（保持前端与退出码兼容）：PermissionDenied→`E1002`，NotFound→`E4001`，ReadFailed/VerificationFailed→`E4003`，WriteFailed→`E2001`（调用方也可显式传子系统码，如 DNS 读用 `E4003`、hosts 用 `E2001`）。

---

## 六、测试结果

| 项目 | 结果 | 说明 |
| --- | --- | --- |
| `cargo test --locked`（Windows） | ✅ 142 passed / 0 failed | 基线 139 + 新增 3（DNS 三态、hosts 临时名、hosts 往返） |
| `cargo fmt --check` | ✅ 干净 | 同时解析了 macOS 源文件（语法级） |
| `cargo clippy --all-targets` | ✅ bin 22 告警 = 基线，无新增 | 24 test（含重复），与基线一致 |
| `npm run check` (tsc) | ✅ 干净 | |
| `npm test` | ✅ 7 passed | |
| `npm run test:py` | ✅ 27 passed | |
| macOS 编译 / 单测 / 真机 | ⛔ `NOT RUN` | 本机非 macOS，无法编译运行 |

---

## 七、平台差异说明

| 维度 | Windows | macOS |
| --- | --- | --- |
| DNS 存储 | 每网卡 + 每协议族两份（`Tcpip` / `Tcpip6` 注册表 `NameServer`） | 每网络服务一份列表（`networksetup -getdnsservers`），无按族 API，按地址形状分流 |
| DHCP 判定 | `NameServer` 键/值缺失或为空 = 自动 | 输出「aren't any DNS Servers」/ 空 = 自动 |
| 默认路由 | `GetBestInterface` 选择在用网卡 | `route -n get default` 取 `interface:` 设备名 |
| Hosts 原子替换 | `ReplaceFileW`（保留 ACL）；失败时 `Get/SetSecurityInfo` + `MoveFileExW` | 同目录 `rename`；权限用 `chown/chmod` 还原并回读 |
| Hosts 权限 | 依赖 ACL（替换保留） | `root:wheel` + 模式（还原原值） |
| 提权 | 计划任务 / `ShellExecuteExW runas` | root helper / `osascript` |

---

## 八、未解决风险

1. **macOS 全量未编译/未真机**：`os/macos/dns_client.rs`、`os/macos/hosts_io.rs`、`os/macos/net.rs` 仅通过 `rustfmt` 语法解析，未通过类型检查与运行；需 macOS 真机 `cargo check/test` 与实机回归。
2. **Windows ACL 保留回退路径未实机**：`copy_security_descriptor` + `MoveFileExW` 分支只在「ReplaceFileW 失败」时触发，单测只覆盖了成功路径；需在真实 hosts（含继承 ACL）与故障注入下验证。
3. **Windows DNS 真实读取异常未构造**：权限拒绝 / 类型错误 / 双栈真实网卡属系统级，未以真实权限验证。
4. **Hosts 并发/占用/中断未实机**：并发写入、文件被安全软件占用、替换中断、权限不足均为 `NOT RUN`。
5. **macOS 默认路由识别未真机**：多网卡/VPN 下 `route -n get default` 与服务映射需实机确认。
6. **错误类别映射为兼容旧码**：`SysErrorKind` 仍落到既有 E 码；若后续前端要按类别分别处理，需要扩展前端与文案（本轮未改前端）。
