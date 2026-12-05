# 历史审计问题复核（AUDIT_RECHECK）

- 生成时间：2026-12-05
- 方法：逐条回读源码定位实现，标注 `已确认 / 部分确认 / 未确认 / 已不存在`，并给出 `file:line` 与关键依据。**不为迎合历史结论而强行认定问题存在**；已修复/已改变设计的如实判为「已不存在」。
- 前提：结论基于**当前工作区**（含 48 文件未提交改动）；「已不存在」= 工作区代码已修复，但尚未提交交付。

## 复核汇总

| 判定 | 数量 | 编号 |
|---|---|---|
| 已确认 | 10 | 2,3,4,6,7,8,11,12,14,20 |
| 部分确认 | 5 | 5,9,13,15,16 |
| 未确认 | 0 | — |
| 已不存在 | 5 | 1,10,17,18,19 |

---

## 逐条复核（20 项）

### 1. critsec.rs 锁文件 symlink 风险 —— **已不存在（symlink 跟随）**
- macOS 侧已用 `O_NOFOLLOW` 打开 `/tmp/sunet-critsec.lock`，并用 `fstat` 校验打开后确为普通文件（`src-tauri/src/critsec.rs:86`、`:109-127`、`:92`），预置符号链接会 `ELOOP` 被拒。Windows 侧使用命名互斥体、无文件（`critsec.rs:18,44-46`）。
- 结论：**符号链接跟随风险已消除**。但「他人预建/占用同名文件导致 DoS」属另一类风险，见新增发现 N9（low）。

### 2. netopt.rs Python 脚本与解释器信任问题 —— **已确认（中）**
- 提权侧解释器 `elevated_python_candidates()` 依赖环境变量/固定路径，`is_trusted_elevated_python()` 只做路径存在与「非临时目录」判断，**未校验属主/目录 ACL**（`src-tauri/src/netopt.rs:134-214`）。
- 且 `SUNET_HOME`/`HOME` 可经载荷注入，提权 Python 以 root/管理员身份加载用户可写目录内容（`netopt.rs:243-355`，`cmd/netopt.rs:74-79`，`build_elevated_env(HOME)`）。
- 影响：本地提权（root/SYSTEM 执行被控解释器或脚本）。脚本本身 `include_str!` 内嵌、`-I` 隔离，注入面主要在解释器与 HOME。

### 3. macOS helper socket 请求限制不足 —— **已确认（中）**
- socket 权限 `0o666`（`src-tauri/src/helper/daemon.rs:41-46`）；授权仅 `peer_allowed(uid==0 或 console 属主 uid)`（`daemon.rs:130-136`），不校验 peer 应用来源；单线程 `handle()` 逐请求处理、无长度上限/超时/任务白名单=直接 `task_runner::execute`（`daemon.rs:52-101`）。
- 影响：本机任意同 uid 进程可驱动常驻 root 助手做任意白名单系统操作（免 UAC 的持久面）。

### 4. helper 安装非原子 —— **已确认（低-中）**
- `std::fs::copy(&src, bin)` 直接写入最终 `/Library/PrivilegedHelperTools/...`（`src-tauri/src/helper/install.rs:72-75`），`plist` 亦直接 `std::fs::write`（`:82`），无「临时文件+rename」原子替换、无回滚。
- 影响：安装中断可能留下半写二进制；失败仅报错，已写路径不回滚。

### 5. Windows elevation_task 的任务竞争 —— **部分确认（需实测）**
- 流程为 `schtasks /Create /RL HIGHEST` → `schtasks /Run` → `/Delete`（`src-tauri/src/elevation_task.rs:184-254`），另有 `existed` 查询（`:198`）。
- 静态未见针对「两实例并发 Create/Run」或「任务被外部替换」的显式互斥；`critsec` 全局锁只在写入侧，不覆盖计划任务生命周期。竞争窗口需真机并发实测确认。

### 6. Windows Hosts 临时文件固定名称 —— **已确认（低-中）**
- `tmp_path_for()` 固定返回同目录 `hosts.tmp`（`src-tauri/src/os/windows/hosts_io.rs:25-31`），随后 `File::create` → `ReplaceFileW`（`:34-69`）。
- 影响：名称可预测，若被预置/占用可导致写失败或竞态；全局 `critsec` 锁缓解跨进程并发，但同名固定文件仍非随机。

### 7. Windows DNS 读取错误被误判为 DHCP —— **已确认（中）**
- `read_manual_dns()` 两处 `.ok()?` 吞掉注册表打开/取值错误，返回 `None`（`src-tauri/src/os/windows/dns_client.rs:126-133`）；调用侧把 `None` 一律映射为 `is_dhcp:true` 且 servers 取 GAA 的 DHCP 值（`:322-344`）。
- 影响：真实读取失败（权限/键损坏）被当成「DHCP」，界面与回读判据随之失真。

### 8. DNS/Proxy 部分写入后回滚信息丢失 —— **已确认（中）**
- DNS 回滚仅判 `out.ok.is_err()`，不判 `out.ok == false`（`src-tauri/src/apply.rs:1260-1268`，`step_soft` 后仍 `continue`）。
- 代理快照 `proxy_existed` 恒为 `true`（`src-tauri/src/backup.rs:88-97`），使未实际采集代理的快照在还原时走 `hard_clear()`（`apply.rs:1358`，`proxy_ops::hard_clear` 删 HKCU\...\Connections + WinHTTP，`proxy_ops.rs:55`），抹掉用户原有代理；且不采集 PAC/自动配置（`apply.rs:1290`）。
- 影响：部分写入失败后回滚可能漏判或过度清理。

### 9. Proxy 回读验证失败仍可能报告成功 —— **部分确认（中-高）**
- enabled 手动代理：Verify 阶段有门禁，回读不一致报 `E3002` 并置 failure 触发回滚（`src-tauri/src/apply.rs:441-466`）。
- **残留**：`ProxyWrite::Disabled / Restore` 路径不做协议级复检；报告层用 `plan.write.verify().unwrap_or(false)` 吞掉 verify 错误，`ApplyStep.applied` 仍为 `true`（`apply.rs:1029,1072-1083`），顶层事务不判失败。
- 影响：关闭/还原代理的回读失败可能只显示「回读校验不通过」文案，而整体仍报成功。

### 10. backup.rs 快照失败仍继续事务 —— **已不存在**
- 主事务 `let snap = backup::take(...)?;`（`src-tauri/src/apply.rs:311`），快照失败以 `?` 直接中止，回滚前不会继续执行写入。
- 结论：该历史问题在工作区已修复（快照失败即中止）。

### 11. macOS DNS 读取失败误判为空 DNS —— **已确认（中）**
- `read_dns()` 的 `Err(e)` 分支仅 `log::debug!` 后返回 `(true, Vec::new())`（`src-tauri/src/os/macos/dns_client.rs:360-363`），即「读取失败」被记为 `is_dhcp:true` 且为空列表。
- 影响：读取故障与「DHCP/无 DNS」不可区分，可能误导回读与界面。

### 12. macOS Hosts 权限修复失败仍返回成功 —— **已确认（低-中）**
- `fix_ownership()` 失败仅 `warn!`，函数整体返回 `Ok`（`src-tauri/src/os/macos/hosts_io.rs:56-71`）；调用方继续当成写入成功。
- 影响：hosts 内容已改、属主/权限未修正时仍报成功，可能留下错误权限。

### 13. macOS 默认网络服务识别不准确 —— **部分确认（低-中）**
- 代理写入已改为遍历**全部**活动服务（`-listallnetworkservices`，`src-tauri/src/os/macos/system_proxy.rs:352-369,570-598`），消除了「只认默认服务」的问题。
- 但 DNS 接口选取仍依赖 `pick_in_use()` 启发式评分（`src-tauri/src/os/macos/dns_client.rs:139-155`），存在多网卡/虚拟网卡边界误判。
- 结论：proxy 侧已解决，DNS 侧仍部分成立。

### 14. 订阅敏感域名确认逻辑绕过 —— **已确认（中）**
- `needs_confirm()` 判据仅 `first_import || old_total==0 || touched*100/base>20`，**不含** `sensitive_added`（`src-tauri/src/subscribe.rs:279-289`）。
- 自动分支直接把全量条目（含敏感域名）写入 hosts，`include_sensitive=false` 仅表示「不额外提权」，并未过滤敏感项（`subscribe.rs:431-433`，`write_entries`）。
- 影响：少量敏感域名新增可绕过用户确认直接落盘。

### 15. netopt 失败后没有完整自动回滚 —— **部分确认（中）**
- 现有 `netopt_apply`/`netopt_rollback` 任务与「审计→确认→应用→回读→失败→回滚」编排（`src-tauri/src/netopt.rs:709-800`），并有 `recovery_required` 语义。
- 但：`verified` 由 `matches!(result,"applied"|"rolled_back")` 推定（`netopt.rs:749`），语义为「命令成功」非「回读复检通过」；`finish()` 不校验子进程退出码（`netopt.rs:455-467`，无 `.status()?.success()`）；完整自动回滚未真机验证。
- 结论：有回滚骨架，「完整自动回滚」部分成立、需真机与退出码/回读强化。

### 16. 前端刷新和 DOM 替换造成状态问题 —— **部分确认（低-中）**
- 主要竞态（「慢响应覆盖新选择」）已用「代际快照守卫 + 写操作串行队列」修复，`tests/ui/smoke.test.mjs` 中 `slow previous tab cannot overwrite current selection` 通过。
- 残留：多处 `.catch(() => undefined)` 静默吞错（`src/tabs/proxy.ts:385-387` 等），settings 热键监听存在残留（`src/settings.ts:294-313`）。
- 结论：核心状态问题大体修复，个别吞错/监听残留仍成立。

### 17. GitHub Actions 权限过大 —— **已不存在**
- `release.yml:38-39` 仅 `permissions: contents: write`，无 `id-token`/`actions: write`/`pull_request_target`；发布需 `contents:write` 上传资产，属最小必要。

### 18. 发布测试缺失 —— **已不存在**
- `release.yml` 的 `build` job 在 upload 前**依次执行**：`cargo test --locked` → `npm run test:py` → `npm run check` → `npm test` → `playwright install chromium` → `npm run test:ui`；测试失败即不出包。已修复。

### 19. package.json 与 package-lock.json 版本不一致 —— **已不存在**
- 二者均为 `"version": "0.0.7"`（本次核对一致）。

### 20. macOS 签名和 notarization 不完整 —— **已确认（中-高，发布阻断）**
- `src-tauri/tauri.macos.conf.json:44` `"signingIdentity": "-"`（ad-hoc 签名，非 Developer ID），无 notarization 配置。
- 影响：macOS 分发无法通过 Gatekeeper/公证，且 dmg 内 helper 也需相应签名。属发布阻断项。

---

## 本轮新增/深化发现（不在上述 20 项内）

| 编号 | 严重度 | 问题 | 证据 |
|---|---|---|---|
| N1 | 中 | `strict_verify` 为死字段：外网连通校验实际不会回滚 | `apply.rs:97` 定义、全仓无读取点；`probe.rs`/`INTERNET_PROBE_TIMEOUT` 均 dead_code（cargo build 警告） |
| N2 | 中 | 订阅 SSRF 防护只拦 0.0.0.0/8、224/4、240/4；`127.0.0.0/8`、`10/8`、`172.16/12`、`192.168/16`、`169.254/16`、`::1` 放行 | `subscribe.rs:61-63`（仅拒非 https）、`:94-125`（special_address_reason 缺口） |
| N3 | 中 | `sync_all_if_due` 命中首个 due 即 `return true`，其余到期源不刷新 | `subscribe.rs:582-607` |
| N4 | 中 | 配置保存无 fsync（断电可能截断） | `config.rs:582-592`，同目录 `config.rs.tmp` |
| N5 | 中 | Windows hosts 回退路径 `OpenOptions truncate(true)` 丢原 ACL | `os/windows/hosts_io.rs:56-60` |
| N6 | 中 | 提权载荷 verify→read TOCTOU（Windows/macOS 共用） | `fs_security.rs:118-125,41-82` + `ipc.rs:95-101` |
| N7 | 低-中 | 提权 netopt 忽略 `SUNET_PYTHON` 却仍信环境变量候选路径 | `netopt.rs:134-214`、`:243-355` |
| N8 | 低 | Windows 命名互斥体 `Local\SunetCriticalSection` 无安全描述符，他人可预建同名句柄干扰 | `critsec.rs:18,44-46` |
| N9 | 低 | macOS `/tmp/sunet-critsec.lock` 可被他人预建/占用致 DoS（symlink 已由 O_NOFOLLOW 挡） | `critsec.rs:82-127` |
| N10 | 低 | 前端多处 `.catch(() => undefined)` 静默吞错 | `src/tabs/proxy.ts:385-387` 等 |
| N11 | 待确认 | `EntryChange.sensitive` 若缺 `serde(default)`，旧暂存文件反序列化失败 | 需读 `subscribe.rs` EntryChange 定义确认 |
| N12 | 待确认 | `snapshot_usable` 读取快照失败时回退 `true`（可能放过过期还原点） | `apply.rs:650-656` 需再核 |

> 说明：N11/N12 标记「待确认」，阶段 1 开工前补读定义确认，不先下结论。

---

## 复核结论
- 20 项中 **10 项已确认、5 项部分确认、5 项已不存在、0 项未确认**。历史审计总体成立，但已有相当一部分（快照中止、CI 权限/测试、版本一致性、symlink）在工作区被修复——不得再按「全部存在」处理。
- 新增 12 条深化项中 N1/N2/N3/N4/N5/N6 与安全/数据一致性直接相关，应并入阶段 1–2。
