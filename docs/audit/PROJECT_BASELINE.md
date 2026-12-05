# SuNet 项目基线报告（阶段 0）

- 生成时间：2026-12-05（Asia/Shanghai）
- 执行方式：**只读检查**。本阶段未修改任何业务源码，未执行 git 写操作（无 add/commit/push/stash/reset）。
- 代码基线：`main` @ `c90c2de`（Release v0.0.7）
- 远程：`origin` 经宿主代理指向 `github.com/zhcx/SuNet`（本地 HEAD 与 `origin/main` 一致，无待拉取提交）

---

## 1. Git 状态【已确认】

### 1.1 分支
```
* main
  remotes/origin/HEAD -> origin/main
  remotes/origin/fix/macos-traffic-light-and-proxy
  remotes/origin/fix/proxy-switch-stability
  remotes/origin/main
```
当前分支：`main`（跟踪 `origin/main`，`## main...origin/main`，无 ahead/behind 提示）。

### 1.2 未提交修改
- **存在，规模较大**：`48 files changed, 2669 insertions(+), 865 deletions(-)`。
- 覆盖：`apply.rs / backup.rs / config.rs / critsec.rs / elevation*.rs / ipc.rs / migrate.rs / netopt.rs / subscribe.rs / task_runner.rs / tray.rs`、全部 `cmd/*.rs`、`os/windows/*`、`os/macos/*`、`resources/netopt/*.py`、`api.ts / netopt.ts / quick.ts / tabs/proxy.ts`、`HANDOFF.md`、`.github/workflows/release.yml`、`package*.json`、`tests/ui/smoke.test.mjs`。
- 性质：即 2026-11-24/25「网络可靠性修复」成果，尚未提交。

### 1.3 暂存文件
- **无**（`git diff --cached` 为空）。

### 1.4 未跟踪文件（7 个）
```
docs/superpowers/plans/2026-11-24-network-reliability.md
docs/superpowers/specs/2026-11-24-network-reliability-design.md
scripts/test-netopt.mjs
src-tauri/resources/netopt/tests/__init__.py
src-tauri/resources/netopt/tests/test_netopt.py
src/netopt-summary.ts
tests/netopt.test.mjs
```

### 1.5 最近提交
```
c90c2de release: v0.0.7（macOS 代理冲突修复 + hosts 写入/待写入修复 + 内置订阅源）
97c1d13 docs: 同步 README 版本与平台对照表（v0.0.6）
1e15ce2 release: v0.0.6（网络优化 Windows 适配）
acc69fc merge: 网络优化（内嵌 netopt）与 DNS 状态同步
e5179b3 feat: 内嵌 netopt 一键优化网络，修复切换 DNS 后状态不同步
89b102b docs: 同步 README 版本与平台对照表（v0.0.5）
eed2667 release: v0.0.5
10a123a merge: 代理切换稳定性（还原点时效 / 写入顺序 / IPv6 一致性 / macOS 兼容性）
```

### 1.6 当前工作区是否适合开始修复
**结论：需先处置未提交改动后再进入阶段 1。**
- 工作区叠加了一整轮未提交修复（48 文件），若直接在其上改动，会令「本轮修复 diff」与「历史修复 diff」混在一起，难以回滚与审计。
- 建议二选一的处理方式（最终由用户决定，本阶段不做）：① 将该轮修复整理为独立 git commit 固化基线（不 push）；② 另存分支/暂存后再从干净基线开始。
- 在用户确认前，任何修改都不得覆盖这些未提交内容。

---

## 2. 项目结构与技术栈

### 2.1 目录结构【已确认】
```
SuNet/
├─ src/                      前端（原生 TS + Vite，无 UI 框架）
│  ├─ api.ts  ui.ts  theme.ts  icons.ts  platform.ts
│  ├─ main.ts  quick.ts  quick-main.ts  settings.ts  netopt.ts  netopt-summary.ts
│  ├─ tabs/{dns,hosts,profiles,proxy,logs}.ts
│  └─ app.css  tokens.css
├─ src-tauri/
│  ├─ src/                   Rust（56 个 .rs，约 21043 行）
│  │  ├─ main.rs            入口：--task 分流 / 托盘 / 窗口 / generate_handler(67)
│  │  ├─ apply.rs           事务式应用（快照→逐层执行/回读→逆序回滚）
│  │  ├─ task_runner.rs     提权子进程任务白名单分发
│  │  ├─ elevation*.rs      Windows UAC / 静默计划任务；helper 客户端
│  │  ├─ helper/            macOS 常驻 root 助手（daemon/client/install/mod）
│  │  ├─ ipc.rs             载荷文件传递（写盘→读盘）
│  │  ├─ critsec.rs         跨进程临界区（Win 命名互斥体 / macOS flock）
│  │  ├─ backup.rs  config.rs  migrate.rs  state.rs  paths.rs  util.rs  logging.rs  notify.rs
│  │  ├─ subscribe.rs       订阅拉取/解析/变更/确认/提交
│  │  ├─ netopt.rs          netopt 编排（内嵌 Python，提权解释器白名单）
│  │  ├─ probe.rs  proxy_ops.rs  tray.rs  error.rs
│  │  ├─ cmd/{dns,proxy,hosts,profile,netopt,system}.rs   Tauri 命令层
│  │  └─ os/                平台抽象：windows/* 与 macos/* 同名同签名
│  ├─ resources/netopt/     内嵌 Python（netopt.py / netopt_core.py / backend_windows.py / backend_macos.py / tests/）
│  ├─ capabilities/default.json
│  ├─ tauri.conf.json / tauri.macos.conf.json
│  ├─ Cargo.toml
│  └─ （无 src-tauri/tests 目录）
├─ tests/                   前端/UI 测试（Node --test；tests/ui/*.test.mjs）
├─ scripts/test-netopt.mjs
├─ .github/workflows/release.yml
├─ package.json / package-lock.json
├─ HANDOFF.md / SuNet-设计方案.md / README.md / CHANGELOG.md
```

### 2.2 技术栈【已确认】
- **Rust**：edition 2021，`rust-version = 1.77.2`；`tauri 2.12`、`tauri-plugin-single-instance`、`global-shortcut`、`serde`、`uuid`、`anyhow`、`thiserror 2`、`chrono`、`regex`、`encoding_rs`、`reqwest 0.12 (blocking/native-tls/gzip)`、`zip 2`；`windows`(winreg 0.55)、`unix`(libc 0.2)。release：`panic=abort, lto, strip, opt-level=s`。
- **前端**：TypeScript（strict + noUnusedLocals）+ Vite 7；`@tauri-apps/api 2.12.1`；双入口 `index.html` + `quick.html`；dev 端口 `5180` strictPort；target `chrome110`。
- **Tauri**：`productName SuNet`、`id com.sunet.desktop`、version `0.0.7`；窗口 `main + quick`（`decorations:false`）；CSP `default-src 'self'; script-src 'self'`；capabilities 仅 `core:default` + `core:window:allow-start-dragging`。
- **Python**：内嵌 netopt，由 Rust `include_str!` 内嵌并在内存执行，非用户目录释放。

### 2.3 代码规模【已确认】
| 层 | 规模 |
|---|---|
| Rust（`src-tauri/src`） | 56 个 `.rs`，约 21,043 行 |
| 前端（`src`） | 18 个文件（`.ts/.css`），约 7,710 行 |
| Tauri 命令 | 67 个（`generate_handler!` 注册） |
| 错误码 | 29 个（E1001–E0000，`error.rs`） |
| Python netopt | 5 文件（含 tests） |

---

## 3. 构建与配置要点【已确认】
- `Cargo.lock` 与 `package-lock.json` 均存在且版本一致（均 `0.0.7`）。
- `package.json` scripts：`dev / build / check(tsc) / test(node --test) / test:py / test:ui / tauri`。
- 发布工作流 `release.yml`：`prepare-release`（草稿）→ `build` 矩阵（Windows nsis/msi、macOS aarch64/x86_64 dmg，上传前跑全量测试）→ `publish`（`--draft=false`）；`permissions: contents: write`。
- CI/CD 覆盖：Rust 测试、Python 测试、TS 检查、前端单测、Playwright UI（Chromium），全部在 build job 内 upload 前执行。

---

## 4. 测试基线与可执行环境

> 本机为 **Windows 10/11**；以下结果为本机实测。

| 检查 | 命令 | 本机结果 | 可执行环境 |
|---|---|---|---|
| Rust 单测 | `cargo test --locked` | ✅ 全绿（119 passed, 0 failed） | Windows/macOS 均可（平台分叉代码各跑各的） |
| Rust 格式 | `cargo fmt --check` | ✅ exit 0 | 跨平台 |
| Rust 静态 | `cargo clippy` | ❌ **clippy 组件未安装，无法执行** | 需先 `rustup component add clippy` |
| Rust 编译 | `cargo build` | ⚠️ 成功，6 条 dead_code 警告（`elevated`/`INTERNET_PROBE_TIMEOUT`/`strict_verify`/`find_python`/`probe_internet`/`probe_proxy`） | 跨平台 |
| TS 类型 | `npm run check` | ✅ 干净 | 跨平台 |
| 前端单测 | `npm test` | ✅ 7 passed | 跨平台 |
| Python 单测 | `npm run test:py` | ✅ 27 passed | 跨平台（需本机 Python 3） |
| UI 回归 | `npm run test:ui` | ✅ 14 passed（约 32s，Playwright/Chromium） | 需浏览器；CI 用 Chromium |

**必须按平台分开验证、不可在本机代替的项**：
- macOS 平台层（`os/macos/*`：system_proxy / dns_client / hosts_io / privilege / dock / 网络服务识别）——本机无法执行其真实语义。
- macOS 提权 helper（launchd 常驻 root）与 `signingIdentity/notarization`——须 macOS 真机。
- Windows 提权 / UAC / 静默计划任务——本机可执行但属真实系统写入，需隔离环境谨慎验证。
- netopt 真机提权与回滚（netsh/防火墙/IPv6）——须管理员环境真机。

---

## 5. 工具链与已知限制

1. **clippy 未安装**：与任务「工程质量标准 §四.1（cargo clippy）」存在硬差距，需安装后方可执行门禁。
2. **6 条 dead_code 警告**：在 `clippy -D warnings`（或 `cargo build` 加 `-D warnings`）下会失败，需清理或显式 `#[allow]` 并说明原因。
3. **macOS 全平台层从未真机运行**（HANDOFF §6.1）——不得声称「跨平台测试通过」。
4. **netopt 真机提权/回滚未实测**。
5. **工作区全部为未提交状态**——本报告中「已见修复实现」仅代表代码存在，不代表已交付。

---

## 6. 阶段 0 结论

- 仓库结构、Git 状态、构建配置、测试体系已核实并定位到文件。基线可复现，功能测试全绿（`clippy` 除外）。
- 存在一个必须先决的问题：**48 文件未提交改动的归属**。
- **阶段 0 建议判定：通过（附 clippy 缺口与未提交改动两项前置事项）。**
