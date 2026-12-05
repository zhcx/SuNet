# SuNet 依赖/调用链地图（阶段 0）

- 生成时间：2026-12-05
- 说明：只读梳理。行号基于当前工作区（含 48 文件未提交改动）。`【已确认】` 表示已按源码核对；`【待实测】` 为静态无法定论。

---

## 0. 总体分层

```
前端 (src/*.ts)  ──invoke()──►  Tauri 命令层 (src-tauri/src/cmd/*.rs)
                                       │
                                       ▼
                         事务编排 apply.rs（快照 backup → 逐层执行 → 回读 verify → 逆序 rollback）
                          │            │             │
         config/state/paths │  critsec.rs（跨进程锁） │ ipc.rs（提权载荷）
                          ▼            ▼             ▼
                 权限/提权层 elevation.rs / elevation_task.rs / helper/*
                                       │
                                       ▼
                          task_runner.rs（提权子进程任务白名单分发）
                                       │
                                       ▼
                平台抽象 os/{windows,macos}/*（同名同签名）
                                       │
                                       ▼
                       系统 API（注册表 / netsh / hosts / networksetup / scutil / launchd …）

旁路：subscribe.rs（订阅拉取→变更→确认→写 hosts）；netopt.rs → 内嵌 Python（netopt_core + backend_{windows,macos}）
```

平台分叉机制：`os/mod.rs:12-33` 用 `#[cfg(target_os)]` 分别 `pub use windows::{...}` / `macos::{...}`；上层只依赖 `crate::os::*`。平台无关的 `dns_presets`、`hosts_file`、`proxy_addr`、`proxy_restore`、`proxy_snapshot` 放在 `os/` 根部共用。

---

## 1. DNS 配置调用链【已确认】

```
src/tabs/dns.ts
  → src/api.ts（invoke 封装）
  → cmd/dns.rs:107 dns_set(alias, v4, v6, ...)      [也含 dns_reset:149 / dns_flush:179]
  → 构造 ApplyTargets { dns: Some(DnsTarget), strict_verify:false }   (apply.rs:92-98)
  → apply::apply(state, targets, reason)            (apply.rs:280)
      → backup::take(...)                           (apply.rs:311，失败即 ? 中止)
      → step_privileged_layers / 逐层执行
          → elevation::run_elevated("dns_set", {alias,v4,v6}, DNS_TASK_TIMEOUT)
  → [提权子进程] SuNet.exe --task dns_set
      → task_runner::execute("dns_set", data)       (task_runner.rs:131 → :157)
      → os::windows::dns_client::*（netsh / 注册表 NameServer）  或  os::macos::dns_client::write_dns（networksetup -setdnsservers）
      → 写后按地址族回读校验，不一致报 E4003
  → 父进程读取 out.ok，组装 ApplyStep；失败进入 rollback（逆序 dns→hosts→proxy）
```

要点：DNS 写入必须提权；Windows 用 `netioapi/GetAdaptersAddresses` + 注册表读取、`netsh` 写入；macOS 用 `networksetup`。

---

## 2. Proxy 配置调用链【已确认】

```
src/tabs/proxy.ts
  → src/api.ts
  → cmd/proxy.rs:118 proxy_set(...)          [proxy_clear:202 / proxy_undo_clear:250]
  → 构造 ApplyTargets { proxy: Some(ProxyTarget), strict_verify }
  → apply::apply → proxy_plan 生成（地址解析全部前置，禁止边写边解析）
      → Windows：本进程写 HKCU（WinINET，无需 UAC）  proxy_ops::write_manual (proxy_ops.rs:35)
      → macOS：需 root → run_elevated("proxy_write") → task_runner → os::macos::system_proxy 逐服务写入
  → 回读校验 verify_manual_proxy_protocols (apply.rs:870)，仅对 enabled 手动代理做协议级复检
  → proxy_step 报告层 (apply.rs:1018)：写 verified 文案
```

要点：Windows 代理不提权（HKCU）；macOS 代理需 root。回读按协议语义比对；`Disabled/Restore` 路径无协议复检（见审计）。

---

## 3. Hosts 调用链【已确认】

```
src/tabs/hosts.ts
  → src/api.ts
  → cmd/hosts.rs:212 hosts_apply(entries)    [upsert:83 / delete:124 / clear:149 / batch_block:173 / import:251]
  → ApplyTargets { hosts: Some(Vec<HostsEntry>) }
  → apply::apply → step_privileged_layers
      → run_elevated("hosts_apply", {entries})
  → [子进程] task_runner::execute("hosts_apply")  (:152)
      → os::hosts_file（仅合并托管区块 # >>> SuNet BEGIN…END，区块外逐字节保留）
      → os::windows::hosts_io::replace_atomic（ReplaceFileW，失败回退 fallback_write）
        或 os::macos::hosts_io::replace_atomic（rename + fix_ownership 0644/root:wheel）
      → 回读字节比对，不一致报 E2004
```

---

## 4. 提权链（通用）【已确认】

```
触发方（cmd / apply / tray）
  → elevation::run_elevated(task, payload, timeout)   (elevation.rs)
      → ipc::write_payload（写 task-<uuid>.json 载荷文件）
      → Windows 实时通道：ShellExecuteExW(runas) 启动 `SuNet.exe --task <t> --in <in> --out <out>`（触发 UAC）
         Windows 静默通道：elevation_task::trigger → schtasks /Run /TN SuNet-SilentElevation
                             → worker_main() (elevation_task.rs:262) 读 IPC 最新载荷 → task_runner::execute
      → macOS：helper/client.rs 连 `/var/run/sunet-helper.sock`（常驻 root daemon）
               helper/daemon.rs handle(): peer_uid → peer_allowed(uid==0 或 console 属主) → task_runner::execute
               或 osascript 回退（无超时，同步阻塞）
  → 子进程 task_runner::run_and_exit → execute(task, data)  (task_runner.rs:83/131)
      仅接受 KNOWN_TASKS 白名单（task_runner.rs:20-40），载荷 task 名须与命令行一致
  → 结果写 out 文件 → 父进程 ipc 读取 → 依 out.ok / out.failure 判定成功或回滚
```

提权任务白名单（`task_runner.rs:20-40`）：
`hosts_apply, hosts_restore, dns_set, dns_reset, dns_flush, proxy_write, proxy_restore, proxy_clear, probe, netopt_apply, netopt_rollback, autostart_set, batch（禁嵌套）, silent_install, silent_uninstall`

关键约束：`main()` 第一行 `--task` 分流（`main.rs:54`）→ 提权子进程不进 Tauri、不建托盘、不加载 WebView2。

---

## 5. netopt 调用链【已确认】

```
src/netopt.ts / src/netopt-summary.ts
  → src/api.ts
  → cmd/netopt.rs netopt_audit / netopt_optimize / netopt_rollback
  → netopt.rs（NetoptRequest::from_payload，#[serde(deny_unknown_fields)] netopt.rs:243）
      ├ 普通：find_python() (netopt.rs:99) → 本机 python -I（隔离模式）执行
      └ 提权：run_elevated("netopt_apply", payload) → task_runner → netopt::apply_elevated (netopt.rs:709)
              elevated 解释器走 elevated_python_candidates() + is_trusted_elevated_python()（netopt.rs:134-214）
  → Python：netopt.py → netopt_core.py → backend_windows.py / backend_macos.py（netsh / 防火墙 / IPv6 前缀）
  → finish(cmd, stdin, timeout)  (netopt.rs:455) 解析 JSON {result, extra}
  → ApplyStep.verified = matches!(result, "applied"|"rolled_back")  (netopt.rs:749)（语义为「命令成功」非「回读复检」）
```

要点：Python 源码由 Rust `include_str!` 内嵌，stdin 传入，`-I` 隔离；提权侧忽略 `SUNET_PYTHON` 并自选受信任解释器（Windows 需补属主/目录校验，见审计）。

---

## 6. 订阅调用链【已确认】

```
src/tabs/profiles.ts / settings
  → src/api.ts
  → cmd/profile.rs：sources_list / sources_save / sources_sync / sources_sync_all / sources_commit / sources_discard / sources_staged
  → subscribe.rs
      sync (subscribe.rs:293)
        → fetch(url) (subscribe.rs:60)  reqwest blocking，https 强校验、重定向逐跳复检、超大响应拒绝
        → parse_content (subscribe.rs:128)  special_address_reason 校验特殊地址
        → compute_change (subscribe.rs:219) 生成 StagedChange{added,changed,removed,sensitive_added,risky_count,first_import}
        → needs_confirm (subscribe.rs:279)  判据：first_import/old_total==0 或 touched*100/base>20
             ├ 需要确认 → 暂存（staged）→ 用户 commit (subscribe.rs:451，含 include_sensitive 过滤/提权) / discard (522)
             └ 不需要确认 → write_entries (subscribe.rs:534, include_sensitive=false)  直接写 hosts
      sync_all_if_due (subscribe.rs:582)  启动时按 interval 判断（当前命中首个 due 即 return）
```

要点：`needs_confirm` 当前**未纳入** `sensitive_added`（见审计 A/C）。

---

## 7. Tauri 命令注册表（67 个，`main.rs:395-471`）【已确认】

| 模块 | 命令 |
|---|---|
| system/状态 | get_app_state, settings_save, autostart_set, shortcut_check, shortcut_set, shortcut_status, shortcut_capture, logs_recent, system_dirs, system_open_dir, logs_export, window_hide, window_minimize, window_show, quick_hide, quick_show, quick_fit, quick_open_main, quick_set_pinned, mark_notifications_read, first_run_finish, silent_elevation_status, silent_elevation_install, silent_elevation_uninstall |
| hosts | hosts_list, hosts_upsert, hosts_delete, hosts_clear, hosts_batch_block, hosts_preview, hosts_apply, hosts_import, hosts_resolve |
| proxy | proxy_get, proxy_set, proxy_clear, proxy_undo_clear |
| dns | dns_interfaces, dns_get, dns_set, dns_reset, dns_flush, dns_presets, dns_doh_reference, dns_custom_save, dns_custom_delete, dns_v6_ready, dns_test |
| netopt | netopt_audit, netopt_optimize, netopt_rollback |
| profile/事务/订阅 | profile_list, profile_save, profile_delete, profile_apply, rollback, global_restore, snapshots_list, snapshots_diff, sources_list, sources_save, sources_delete, sources_sync, sources_sync_all, sources_commit, sources_discard, sources_staged |

---

## 8. 模块依赖关系（谁依赖谁）【已确认】

- **cmd/*** → 只调用 `apply` / `subscribe` / `netopt` / `os` / `state` / `config`，不直接持有系统写逻辑。
- **apply.rs** → 依赖 `backup`（快照）、`critsec`（跨进程锁）、`elevation`（提权）、`ipc`、`os::{hosts_file,dns_client,system_proxy}`、`state`、`config`、`proxy_ops`。
- **task_runner.rs** → 依赖 `ipc`、`os::*`、`netopt`、`proxy_ops`、`os::windows::autostart`；为提权子进程唯一入口。
- **elevation.rs / elevation_task.rs / helper/*** → 依赖 `ipc`、`task_runner::execute`、`critsec`。
- **subscribe.rs** → 依赖 `reqwest`、`config`、`os::hosts_file`（写 hosts）、`apply`（如需接管）。
- **netopt.rs** → 依赖 `elevation`、`task_runner`（提权侧）、内嵌 Python 资源。
- **os/windows vs os/macos** → 互不引用，签名由 `os/mod.rs` 对齐；`os::proxy_restore`、`os::proxy_snapshot`、`os::proxy_addr` 为跨平台共用纯逻辑。
- **前端** → 仅经 `api.ts` 调命令；`ui.ts` 负责转义渲染；`theme/tokens` 管样式；`platform.ts` 判平台。

---

## 9. CI/CD 依赖【已确认】

`release.yml`：`prepare-release`（建草稿 Release，同 tag 先转草稿删旧资产）→ `build` 矩阵（Windows nsis/msi、macOS aarch64/x86_64 dmg；**每个 build job 在 upload 前**依次执行 `cargo test --locked` → `npm run test:py` → `npm run check` → `npm test` → `playwright install chromium` → `npm run test:ui`）→ `publish`（`gh release edit --draft=false`）→ README 同步。`permissions: contents: write`；按 tag 并发；job 超时 20/90/10/20 分钟。
