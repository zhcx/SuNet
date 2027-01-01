# SuNet 交接文档（HANDOFF）

> 给下一个接手的人 / agent。设计依据是仓库根目录的 `SuNet-设计方案.md`，
> 本文只写**设计方案没写、但改代码时必须知道**的事：现状、硬约束、踩过的坑、怎么验证。
>
> 阅读顺序建议：`SuNet-设计方案.md`（为什么这么做）→ `README.md`（用户视角与偏差表）→ **本文**（怎么改、怎么验）→ 代码。

---

## 0. 三十秒上手

```bash
npm install
npm run tauri -- dev            # 开发（先起 vite:5180，再起 Tauri）
npm run tauri -- build          # 生产包（真正内嵌前端资源的构建，见 §4.8）
npm run check                   # 前端类型检查
npm test                        # 前端纯逻辑单测
npm run test:py                 # netopt Python 单测（自动选择 py/python3/python）
npx playwright-core install chromium
npm run test:ui                 # 真实浏览器 UI 回归（本地默认 Edge/Chrome，CI 用 Chromium）
cd src-tauri && cargo test --locked
                                # 2026-11-25 Windows 实测 119 passed；平台专属测试只编译当前平台那份

# macOS（本机 = Apple Silicon + Xcode Command Line Tools ⇒ 本地就能出包）
npm run tauri -- build -- --target aarch64-apple-darwin --bundles dmg   # Apple Silicon
npm run tauri -- build -- --target x86_64-apple-darwin --bundles dmg    # Intel
# 注：dmg 的 bundle_dmg.sh 偶发失败（2026-10-10 首次 build 挂在 dmg 步、单独重跑 `--bundles dmg` 即成功）；
#     .app 在 dmg 之前就产好了 —— 失败时 target/release/bundle/macos/SuNet.app 仍然可用

# 发布：打 tag 即出包（Windows NSIS+MSI、macOS 两种架构各一份 dmg，同一个 Release）
git tag v0.0.1 && git push origin v0.0.1
```

当前状态：**功能完整、可运行，自动化回归通过**（范围见 §5.1、§9 与 **§10**），未做代码签名与自动更新。已提交基线为 **v0.1.0**（`373e2b4`，2026-12-31），**当前工作区有未提交的 Clash 策略组体验 / 并发测速 / 规则速查 / 连接页实时速率改动，并已产出 `SuNet_0.1.0` 安装包**（详见文末 **§10. 2027-01-01 接力快照**，接手前请先读 §10；§9 保留 v0.0.9 时期的历史记录）。

> **2026-12-31 接力速读**：已完成内置 Mihomo `v1.19.36` 托管、订阅/规则包/自定义策略组、GFWList 规则端口 PAC 分流、快捷窗口按模块开关显隐、Material You 5 色板 UI、覆盖安装文件锁修复、4 空格缩进与 DNS/假节点/探测超时修复，以及 Clash ↔ 原系统代理一键「恢复原代理」。实测 `cargo test` **177 passed**、`npm test` **12 passed**、`npm run test:ui` **29 passed**，并已产出最新 `SuNet_0.0.9_x64-setup.exe` / `.msi`。**所有改动仍在本地工作区未提交/推送**，完整清单、踩坑与待办见 **§9**。

> **2027-01-01 接力速读**：在 v0.1.0 基线上完成 Clash 体验专项 —— 策略组置顶/折叠/组测速、逐节点并发测速 + `sunet://clash-delay-batch` 实时推送 + 搜索/折叠/测速全程 DOM 原地更新、延迟历史抖动 ±ms 与「稳定优选」排序、离线规则速查（如实标注无法展开的前置规则并提供四层实测对照）、连接页 1.5s 轮询与实时速率。实测 `cargo test` **184 passed**、`npm test` **15 passed**、`npm run test:ui` **33 passed**、`npm run tauri build` 成功产出 `SuNet_0.1.0_x64-setup.exe` / `.msi`。**改动仍未提交/推送**，详见 **§10**。

> **2026-11-25 网络可靠性与安全专项**：netopt 改为 Rust 内嵌源码 + stdin 内存加载，提权载荷不再接受解释器或脚本路径；代理增加 HTTP / HTTPS CONNECT / SOCKS5 协议探测、PAC 冲突确认与写后复检；DNS 部分成功、空 alias、崩溃标记和全局还原均已修复；netopt 增加计划指纹、免提权执行、失败即停 / 逆序回滚及 Windows / macOS 适配。完整设计与验收口径见 `docs/superpowers/specs/2026-11-24-network-reliability-design.md`，关键约束见 §4.22。
> 2026-10-07 大修：快捷面板按钮全死的根因是 `bind()` 用 `getElementById("#…")`（永远 null），已改为 `querySelector`；DNS 网卡枚举从 PowerShell 换成 `GetAdaptersAddresses` FFI（3s → ~8ms）；全局热键语义改为「默认直连 ↔ 上一个方案」。细节见 §4.10–§4.12。
> 2026-10-07 热键专项：快捷键从「手打文本框」改为**按键捕获控件**（新增 `shortcut_capture` 命令，录制时临时让出全局热键），统一三套互不相认的键名表并新增 `E5004`，修掉「改绑后旧组合残留」「自我占用误判 E5001」「保存回写旧 binding」「连按 N 次 = N 次同向切换」四个不稳定根因；主界面不再显示「未启用任何方案」。细节见 §4.16。
> 2026-10-07 热键专项（续）：热键切换方案后**主窗口与快捷面板仍显示旧方案**（代理实际已清）——热键路径是唯一不推 `sunet://report` 的切换入口，前端因此收不到刷新信号；另加「快捷面板每次唤出即重拉状态」。版本号 `1.0.0` → **`0.0.1`**（package.json / tauri.conf.json / Cargo.toml，展示处由 `CARGO_PKG_VERSION` 自动跟随）。细节见 §4.17。
> 2026-10-07 无边框：主界面隐藏 Windows 标题栏，改为自绘顶栏（右上角 `−` 最小化 / `×` 隐藏到托盘，新增 `window_minimize` 命令）；踩到 tao「首帧 `WM_NCCALCSIZE` 走 DefWindowProc → 残留系统标题栏」的坑，用 `force_frame_recalc`（`SetWindowPos(SWP_FRAMECHANGED)`）修掉。细节见 §4.18；macOS 侧不用这套补丁（改用原生的 `titleBarStyle: "Overlay"`）。
> 2026-10-07 macOS：新增 `src-tauri/src/os/macos/*`（7 文件）与常驻提权助手 `src-tauri/src/helper/*`（unix socket + root LaunchDaemon）；
> 共用层按平台分叉（新增 `proxy_ops.rs`、`proxy_write_needs_root()`、`flush_needs_root()`、`critsec.rs` 的 flock 分支）；
> 前端新增 `src/platform.ts`（唯一平台真源，给 `<html>` 打 `data-os`）；**版本号保持 `0.0.1`**（macOS 支持并入同一版本，与 Release tag 对齐）；CI 加 macOS job。
> Windows 侧逻辑未变。细节见 §4.19 与 §6.4。
> 2026-10-08 首启与托盘口径：首启不再弹「保存原始设置」引导（默认基线 = 不写 hosts / 不开代理 / 不改 DNS）；托盘 tooltip、托盘菜单项与快捷面板徽标统一为 `effective_headline`（无活动方案时按真实生效状态显示「自定义设置」或「默认 · 直连」）。细节见 §4.16.2 与设计方案 §15.1。
> 2026-10-08 权限与性能专项：
> · **权限** —— `is_elevated()` 进程内 memoize；提权子进程 `SW_HIDE`（不再闪窗）；`apply()` 增加 **no-op 剪枝**（`prune_satisfied`）：已经是目标状态的 hosts / DNS 层不再下发，于是切到「默认 · 直连」或任何已达成方案时**不会再白弹 UAC**。
> · **性能** —— 托盘主题轮询 1s→5s（macOS 的 `taskbar_is_light()` 每秒会 fork 一个 `defaults` 进程）；`notify::send` 只有非 Info 才刷新托盘；`get_app_state` 的代理状态只读一次；Windows 网卡枚举加 2s 缓存（写后失效，与 macOS 对齐）；主窗口标签栏只构建一次、方案下拉仅在集合变化时重建、同页刷新不再闪「加载中…」并保住滚动位置；快捷面板高度未变不再发 resize IPC；`ui.openModal` 关闭时移除 Esc 监听（修掉监听累积泄漏）。
> · **UI** —— `.chip*` 的飞行面板样式收敛到 `.flyout` 作用域（原先未限定，会按源码顺序全局覆盖主窗口的方案 chip 样式）。
> 2026-10-08 三项推进（提权合并 / 静默提权 / 深刷新合并）：
> · **合并提权**：`apply()` 把 hosts + DNS 合并进**同一个提权子进程**（新任务 `batch`，见 `task_runner.rs`）—— Windows 上「切一次方案弹两次 UAC」变成一次。顺序调整为 **proxy → hosts+DNS**，于是回滚逆序 = dns → hosts → proxy，正好符合"先恢复解析层、再恢复传输层"的文档口径（旧顺序 hosts→proxy→dns 的逆序与口径相悖）；代理失败时也就不用回滚任何提权层了。新增 `elevation::run_elevated_raw`：批处理要靠子进程上报的**部分步骤**决定回滚哪些层，所以不能把 `!ok` 直接转成 `Err`。回滚路径仍逐层调用（失败路径，暂未合并）。
> · **静默提权通道（Windows，默认关）**：新增 `src-tauri/src/elevation_task.rs` —— 用户显式安装后注册一个 `RL HIGHEST` 的计划任务 `SuNet-SilentElevation`（动作是 `SuNet.exe --silent-worker`），此后的写入只需 `schtasks /Run` 触发，**不再弹 UAC**；工作进程读走 `SuNet/ipc` 里 60 秒内新写下的载荷（仍要过 `verify_payload_file` 的属主/形状/非符号链接校验与任务白名单），做完即退、不常驻、不建托盘。任何一步失败都自动回退 `runas`。**安全边界（已在模块头写清）**：它等价于"一次授权、长期有效"，任何以该用户身份运行的代码都能触发 → 因此**默认关闭**、必须在「设置 → 提权」里显式安装；卸载后立即恢复逐次 UAC。
> · **深刷新合并**：`main.ts` 的 `refreshState` 把同一时间窗内的多次刷新合并成一次（一次操作原本会连着触发 2–3 遍整页重渲），期间提出的 deep 请求补跑一次；DNS 预设搜索加 120ms 防抖。
> 2026-10-08 macOS 同步（静默提权做成两平台统一）：
> · 上面那条「静默提权通道」不再只有 Windows 有实现 —— `elevation_task.rs` 现在是三个实现：`imp`（Windows，计划任务）、**`macos_impl`（macOS，映射到常驻 root 助手）**、`unsupported`（兜底）。`noun()/detail()` 由后端按平台给文案，前端不做平台判断，于是「设置 → 提权」的按钮在两个平台都可用：Windows 显示「安装静默提权通道」，macOS 显示「安装免密提权助手」。
> · **补上的真实缺口**：macOS 的常驻助手此前**只有命令行入口**（`SuNet --helper-install` / `--helper-uninstall` / `--helper-status`，见 `main.rs` 的 `helper_entry`），界面上装不了。现在 `elevation::run_self_command_elevated(&["--helper-install"])` 用 `osascript ... with administrator privileges` 跑这条自身子命令（不改 `--task` 协议、不接受任意命令、不计 timeout），设置页可一键安装/卸载。
> · 其余两项（`batch` 合并提权、刷新合并、no-op 剪枝、memoize、主题轮询降频等）本来就写在共享代码里，macOS 同样生效；`batch` 在 macOS 上可用是因为 helper 守护进程也是调 `task_runner::execute`（见 `helper/daemon.rs`），无需另做适配。
> 2026-10-08 开机自启修复（用户实测截图报出）：
> · **症状**：开「开机自启动」必报「创建计划任务失败（退出码 1）」。
> · **根因**：`platform_autostart`（Windows）在**主进程**（asInvoker）里直接调 `schtasks /Create`，而任务库 `C:\Windows\System32\Tasks` 只有管理员可写。用未提权 shell 跑同样参数复现：`exit=1` + `ERROR: Access is denied.`。
> · **修法**：新增提权任务 `autostart_set`，实现抽到 `os/windows/autostart.rs::apply()`；`cmd/system.rs` 的 `platform_autostart` 改为 `elevation::run_elevated("autostart_set", …)`（装过静默通道则静默，否则一次 UAC）。macOS 侧本来就是 LaunchAgent，不需要提权，未动。
> · **顺带修掉乱码**：schtasks / netsh 的输出按 **OEM 代码页**（简中 = 936）编码，代码却用 `from_utf8_lossy`，中文系统上界面上只能看到一片方块、真正的报错全丢。新增 `winapi::decode_console_output` 并替换三处调用点（自启、静默通道、netsh DNS 写入）。
> · **发布流程加固**：`prepare-release` 在同 tag 重发时会先清掉旧资产再刷新说明（否则 tauri-action 上传同名资产会撞名字），参考 zeditor 的同类步骤。
> 2026-10-10 macOS 实测修复（用户报告，四项）：
> · **左上角 logo 与系统交通灯重合 = 首帧问题**：`data-os` 由 `src/platform.ts`（deferred 模块）打上，**晚于首次绘制** —— 而主窗口在 `setup()` 里就 `show()` 出来了，于是会先画一帧"没给交通灯留白"的顶栏再跳到正确位置。改为首帧脚本 `public/os-mark.js`（两个 HTML 的 `<head>` 以**经典脚本**引入；**不能内联** —— 生产 CSP 是 `script-src 'self'`，内联会被拦，`devCsp` 里的 `'unsafe-inline'` 会掩盖这个坑）在首帧前打标，`platform.ts` 优先读该属性、缺失才回退 UA，顶栏安全区 78 → 88px（覆盖 AppKit 把按钮弹回默认位置的那一帧，见 tao 的 `reapply_traffic_light_inset`）。
> · **一次方案切换要输两次密码 = 代理没并入提权批处理**：macOS 的系统代理写入（`networksetup`）要 root，此前 `step_proxy` 独占一次提权，与 hosts / DNS 的 `batch` 合计两次授权。现在代理层拆成 **准备（父进程：校验 / 前置探测 / 快照）→ 写入（`ProxyWrite::needs_root()` 决定本进程还是批处理）→ 收尾（父进程：回读校验 + 报告文案）**，macOS 上代理作为 `batch` 的第一个子任务（复用 `proxy_write` / `proxy_restore`）→ 一次切换只弹一次授权框。Windows 路径**完全不变**（代理不需要提权，仍在本进程写）。顺带把「组装子任务」的 `privileged_ops()` 抽出来并补了 4 条单测（顺序 = 代理 → hosts → DNS；`proxy` 传 `None` 时不含代理；名字都在 `task_runner::KNOWN_TASKS` 白名单里）。
> · **macOS 一开代理就断网 = 三个协议被当成一个**：macOS 的 HTTP / HTTPS / SOCKS 是三个独立开关，`os/macos/system_proxy.rs` 原先三项都写同一个 `host:port` —— 只支持 HTTP 的代理端口收到 SOCKS 请求，其它程序就走不动了。改为**只写 HTTP**（`-setwebproxy`；CFNetwork 没有 Secure Web Proxy 时 HTTPS 也走 HTTP 代理），启用时顺手关掉旧版本留下的 HTTPS / SOCKS 残留、关闭时三项全关；命令表收敛成 `Proto`（get/set/state 三个命令 + 标签）+ `MANUAL_PROTO` / `MANUAL_CLEAR` / `MANUAL_OFF` 三个常量，补了 3 条 macOS 专属单测（只写 HTTP、三个协议命令互不相同、还原点逐协议）。**还原点也改成逐协议**（`proxy_prev.json` 加 `fmt=2`，旧格式整份丢弃）：合并成一个值时"切回原状态"会把本来没开的协议一起打开，是同一个故障的另一副面孔；另外 `snapshot_services` 不再覆盖已存在的还原点（与 app 层 `ensure_proxy_snapshot` 同一约定）。
> · **输过密码后主动提示怎么免掉它**：`ApplyReport` 新增 `prompted`（提权层在走 `runas` / `osascript` 时打标记，事务开始先清零，只统计本次），`cmd/profile.rs` 的 `hint_no_password()` 在切换 / 还原确实弹过框、而免密通道还没装（或装了没跑起来）时提示一次并给「去设置」入口（`elevation_task::no_password_hint()`：macOS 给出安装/放行指引，Windows 返回 `None`——静默通道的安全边界要求显式开启，不主动引导）。每个会话只提示一次。

> · **macOS：HTTP / HTTPS / SOCKS 三个代理协议可以分别配置**（2026-10-10，用户要求「在 macOS 版本上添加修改 http 代理、https 代理和 socks 代理的功能」）：系统代理页与方案编辑器在 macOS 上给出三组「地址 + 端口」——HTTP 必填，HTTPS / SOCKS **留空即关闭该协议**（只填一半会被拦下）。这是把「只写 HTTP」那条修复（见下条）从硬编码改成用户可控：不再有任何协议被静默写成一个落点，默认仍然只填 HTTP。写入路径按 `Proto` 逐项开关（`ManualPlan` 三个落点，`Some` → 写 + 开、`None` → 关），回读用 `scutil --proxy` 的逐协议字段（`ProxyState` 新增 `http_proxy` / `https_proxy` / `socks_proxy`，`serde(default)` 保证旧还原点还能读），校验改成先逐项 validate 再逐项 probe。提权载荷是 `{enable, server, https, socks, bypass}` —— **`server` 恒指 HTTP 落点**，旧助手（升级 app 不重装）只认这三个键 ⇒ 退化成旧的「只写 HTTP + 清另两项」+ 回读校验报「代理已写入但回读校验不通过」；到「设置 → 提权」重装一次即可。托盘 / 快捷面板 / 方案开关三个入口都会带上另外两个协议（`ProfileBrief` 与 `ProfileProxy` 各加四个字段），不然一键开代理会把用户配好的 HTTPS / SOCKS 关掉。Windows 不看这两项（WinINET 只有一个 `ProxyServer` 值，`prepare_proxy` 里有平台闸门，不会去校验 / 探测无关端口）。
> · **本机出包 + 助手同步（2026-10-10 深夜）**：`npm run tauri -- build` 在本机（macOS 27.0.1 / Apple Silicon）跑通 —— release 编译 1m17s、`cargo test` **73 项全过**，产物 `target/release/bundle/macos/SuNet.app`（exe 哈希 `07bf7313…`）覆盖安装到 `/Applications/SuNet.app`（版本仍是 `0.0.2`，用户选择不 bump），并出了 `SuNet_0.0.2_aarch64.dmg`（2.7 MB，ad-hoc 签名）。**同时把免密助手换成了新二进制**：旧助手与安装当时的 app 同哈希（`22b5d3ea…`，即「只写 HTTP」那版），而助手的**载荷语义随版本走、二进制不随 app 更新自动换** —— 不换就会踩到「HTTPS / SOCKS 被旧助手静默忽略」。更新命令见 §6.4 第 7 条。
> · **macOS 菜单栏图标改模板图 + 快捷面板不再"凭空"弹出（2026-10-10 深夜，用户报告）**：① 图标此前按主题在两版 png 之间切（`defaults read -g AppleInterfaceStyle`）—— 深浅混搭的菜单栏上必然猜错（糊在上面看不清）。改为**模板图**：新增 `src-tauri/icons/tray-template.png`（纯黑 + alpha，中间那条 66% alpha；按仓库根的 `icons/tray.svg` 几何生成），`TrayIconBuilder::icon_as_template(cfg!(target_os = "macos"))` 交给系统上色（浅色菜单栏画深色、深色菜单栏画白色），macOS 版 `taskbar_is_light()` 与每 5 秒的主题轮询整段删掉（`main.rs` 的维护线程里主题块与 `last_light` / `ticks` 一起 `#[cfg(target_os = "windows")]`，`refresh_icon_theme` 只剩 Windows 实现）。② 面板定位原先用**光标位置**当中心（图标越靠屏幕右缘越明显 —— clamp 一推面板就不在图标下方了），从主窗口 / 热键唤出时更直接锚在**工作区右下角**（Windows 任务栏的假设；macOS 菜单栏在右上角 ⇒ 面板弹到屏幕最底下）。现在用 `TrayIconEvent::Click` 事件里的 **`rect`（托盘图标外框）**当锚点，菜单 / 热键唤出则现查 `TrayIcon::rect()`；退化链 = 事件 rect → `TrayIcon::rect()` → 点击点 → 光标点 → 屏幕角落（macOS 取右上、其他取右下）；水平方向优先居中于图标、被屏幕夹住时改成与图标同侧对齐，垂直方向贴图标上下沿留 8pt，并记一条 `log::debug!(target:"tray", "快捷面板定位：图标 […] 工作区 […] 尺寸 …")` 供复现。注意 `rect` 在 Windows 上可能查不到（`Shell_NotifyIconGetRect` 失败给全 0 框）⇒ `Anchor::from_rect` 对宽或高 ≤ 0 一律返回 None。
> · **切换方案报 `[E0000] … (os error 2)` = 免密助手与我们不共享家目录（2026-10-10 深夜，用户报告）**：常驻助手由 launchd 以 **root** 拉起（`HOME=/var/root`，也可能没有 `HOME` ⇒ 退到 `/tmp`），而代理「写前还原点」按 `paths::appdata_dir()`（`$HOME/Library/Application Support/SuNet/proxy_prev.json`）定位 —— root 名下从来没这个目录，于是**每次带代理层的切换都在写还原点那一步 ENOENT**；接着 `std::fs::write(...)?` 又把裸 `io::Error` 抛成**不带路径**的 E0000，界面上只剩一句「内部错误」（`/var/log/sunet-helper.log` 只记「执行任务 batch（uid Some(501)）」，也没线索）。修法：① `task_runner::execute` 开头 `let _ = crate::paths::ensure_dirs();`（幂等；`ensure_dirs` 此前只在 `run_gui()` 里调过，提权侧从来没有）；② `snapshot_services` 写前 `create_dir_all(parent)`、写 / 读失败都用 `E3003` + **路径**入 detail。本机复现/验证（**不需要 root**）：`HOME=/tmp/sunet-probe /Applications/SuNet.app/Contents/MacOS/SuNet --task batch --in … --out …`，载荷放 `$HOME/Library/Caches/SuNet/ipc/task-<uuid>.in.json`，内容 `{"version":1,"task":"batch","created_at":"…","data":{"ops":[{"task":"proxy_write","data":{"enable":true,"server":"","socks":"10.0.0.10:20172","bypass":"localhost;127.*;<local>"}}]}}` —— 目录不存在时逐字复现用户那句 E0000（步骤 kind = `proxy`、`applied:false`），`mkdir` 出 `$HOME/Library/Application Support/SuNet` 后同一载荷 `ok:true` 并落下 `proxy_prev.json`，因果链闭合。⚠️ 这一步以普通用户身份也会**真的改系统代理**（管理员账号跑 `networksetup` 不需要 root），验证完必须 `networksetup -setwebproxystate/-setsecurewebproxystate/-setsocksfirewallproxystate <服务> off` 并用 `scutil --proxy` 确认三项为 0（详见 §4.21）。

> · **Windows：HTTP / HTTPS / SOCKS 三个代理协议也可以分别配置（2026-10-12，用户要求「设置 windows 系统代理支持 socks」）**：把 macOS 的逐协议代理（见上条）在 Windows 上补齐 —— 系统代理页与方案编辑器两平台同构，`prepare_proxy` 的平台闸门删掉（三协议在 Windows 上同样校验 + 探测）。落点仍然是 WinINET 那一个 `ProxyServer` 值，但按**逐协议分段语法**编码：只有 HTTP → 裸 `host:port`（与 0.0.3 前逐字一致，旧版还原 / 第三方工具都认）；出现 HTTPS / SOCKS 任一 → `http=…;https=…;socks=…`，**`socks=` 就是 Windows 系统代理设置里 SOCKS 一项的原生段名**（`socks5=` 是第三方变体，回读时一并按 SOCKS 收；`socks=` 段在 Chromium 侧按 SOCKS4 握手，代理软件的混合端口普遍兼容）。**分段必须带齐所有非空协议的 scheme 前缀**：Chromium 一旦看到 `scheme=` 就只按分段解析，裸 `host:port` 段会被整体忽略（`join_server` / `split_server` 互为逆运算，5 条新单测覆盖）。回读（`read()`）把 `ProxyServer` 解析成 `ProxyState` 的 `http_proxy` / `https_proxy` / `socks_proxy` 三个字段（`serde(default)` + `skip_serializing_if`，与 macOS 同形 ⇒ 两边共用同一份 `proxy_snapshot.json` 旧文件照常读）；**`server` 字段保留原始串**（Windows 的 `restore()` 原样写回注册表，与 macOS 的逐协议还原不同路），主落点语义由 `endpoints()` / `parse_server`（HTTP → HTTPS → SOCKS 取第一个）承担。`verify_manual` 从"看开关"升级为逐协议比对。托盘 `proxy_label` 与前端 `proxyEndpoints` 早就按逐协议字段渲染，Windows 的 `ProxyState` 一旦填上这三个字段即自动生效，无需改动。**与 macOS 旧助手同款的兼容性注意**：装过的 Windows 静默通道 worker 是安装那一刻的二进制 —— 旧 worker 反序列化 `ManualProxy` 时忽略 `https` / `socks` 键，退化为「只写 HTTP」；装了静默通道的用户要重装一次（设置 → 提权）。Windows 实测 `cargo test` 73 项全过；**真机开关 / 还原 / Chromium 实际走 `socks=` 段的行为未实测**（本机为开发环境，未做系统代理写入演练）。
> · **修掉 `elevation_task.rs` 的 `health()` 重复定义（2026-10-12）**：`19df502` 起该函数在 Windows 平台层定义了两次，Windows 侧 `cargo check` 直接编译失败（macOS 编译的是 `macos_impl` 分支所以没炸）。删掉重复块，语义不变。

> · **快捷面板「点到别处就收起」在 Windows 上从未生效 + 托盘一串功能静默失效（2026-10-12，用户要求「点击快捷小窗以外的位置则直接关闭小窗」）**：`on_window_event` 里明明写着 `Focused(false) → hide`，实测却从不触发。**根因是 `try_state` 类型不匹配**：main.rs `.manage()` 的是 `SharedState`（= `Arc<AppState>`），而 tray.rs 里十几处写的是 `app.try_state::<AppState>()` —— tauri 按 `TypeId` 严格查找，裸 `AppState` 查不到 `Arc<AppState>`，**全部返回 None**，`unwrap_or(false)` 把错误吞得无声无息。受害的不止失焦收起：`quick_focus_seen`（失焦收起的前置门，恒 false ⇒ 永不收起）、`is_quick_pinned`（面板操作中防收起，恒 false ⇒ 保护失效）、**`tray_toggle_proxy`（托盘代理开关拿到 None 直接 `return Ok(())` —— 静默无操作）**、菜单「自启动」读取（恒走 `unwrap_or(true)` 翻转错值）、`show_window`/`toggle_quick` 的 `clear_warn_unread`。**平台无关**：macOS 的 tray.rs 是同一份代码，同样中招。修复 = 全部改 `try_state::<SharedState>()`。
> · **修完类型才暴露的第二层 bug：启动竞态把刚弹出的面板藏掉**。旧「曾获得焦点」门的写入依赖 `Focused(true)` 先于竞态 `Focused(false)` 到达，实测序列是 `true → false(1ms) → true` —— 修好写入后，竞态 false 到达时 seen 已为 true，面板在弹出瞬间就被收掉（表现为「面板闪一下就没了」）。另外 show 返回后的 `set_quick_focus_seen(false)` 重置会把 `ShowWindow` 同步消息重入里写入的 true 擦掉。改为**三重判定**：`!pinned && focus_seen && 距显示 > 600ms` 才收（`quick_shown_at` 时间宽限），重置移到 `show()` **之前**。
> · **第三层：WebView2 会吞掉 tao 的焦点事件**。WebView2 初始化把键盘焦点移进自己的子窗口，顶层收到 WM_KILLFOCUS（tao 记下 focused=false），之后用户真把面板切到后台时 `active_focus_changed` 判定「状态没变」**不再发 `Focused(false)`** —— Rust 侧收不到收起信号。兜底 = **前端 `window.blur` 监听**（浏览器标准语义，WebView2 可靠触发）调 `quickHide()`，1000ms 内的 blur（加载/激活抖动）忽略；后端在 show 时发 `sunet://quick-shown` 事件重置前端计时，前端再以 `visibilitychange` 兜底重置。**toggle_quick 同时认得「刚被失焦收起」**（`quick_blur_hidden_at`，400ms 窗口）：点托盘收面板不会「关了又开」。
> · **自动化验证**（本机 Windows，debug 构建 + vite dev + PowerShell P/Invoke 脚本模拟鼠标）：冷启动 `--panel` → 点击面板中心激活 → 点击面板外 → 面板隐藏，**连续两轮 PASS**；`cargo test` 73 项全过、`npm run check` / `npm run build` 零错误。⚠️ 测试期间以 `--panel` 反复启停 debug 实例，用户屏幕上闪现过的「快捷小窗 404」是 dev 模式未连上 vite 的错误页，安装版无此问题。**release 打包冒烟又揪出两层时序问题**（debug 慢启动下竞态被 vite 加载延迟掩盖，release 内嵌页面秒开才暴露）：① 前台拉锯 —— 面板激活后又被系统短暂抢走再抢回来，成对的 true/false 使宽限过期，拉锯稳定后的第一次失焦误收 ⇒ 宽限起点改为**最后一次激活**（`Focused(true)` 时刷新）；② WebView2 加载完成把键盘焦点移进子窗口，顶层收一轮 WM_KILLFOCUS（tao 报 `Focused(false)`）而**前台仍是面板** ⇒ 收起判定加 `GetForegroundWindow() == quick_hwnd` 前台核对，前台没变就不收（`winapi.rs` 补了 `GetForegroundWindow` FFI）。release 冒烟：timeline 连续 9s 可见 × 2 轮全过。

> 2026-10-21 macOS 兼容性收尾（`fix/proxy-switch-stability` 支线，真机复验）：
> · **PAC 地址读丢**：`networksetup -getautoproxyurl` 的键是 `URL:` 而不是 `Server:`，此前复用逐协议解析器只能得到 `enabled=true, server=""` ⇒ `autoconfig_url` 恒为 `None`、`pac_present` 恒为 false；还原时反而会把用户原有的 PAC **关掉**，「被 PAC 接管」的报告与还原点时效判定也一起失效。已改为独立解析（区分 `URL: (null)` 与真实地址）并补单测。
> · **写入顺序**：逐协议此前按 HTTP → HTTPS → SOCKS 一趟走完，注释写着「先开要开的、后关不要的」但实现是先关再开（HTTP→HTTPS 切换时中间一段系统里没有代理）。改为两趟：先全部打开，最后关闭。还原改为 **PAC 先于手动代理**（PAC 优先级更高），与 Windows 同序。
> · **平台层还原点也会陈旧**：macOS 的代理写 / 还原全在 root helper 里，读不到用户家目录的 `proxy_last_applied.json`。平台层现在写自己那份（与 `proxy_prev.json` 同目录、同身份），用共用的 `proxy_snapshot::same_state` 判旧还原点是否仍成立；关闭、彻底清除、还原后丢弃。注意 `take_snapshot()` 读取即删除文件，所以还原路径不需要额外 `drop_snapshot`。
> · **root 家目录**：launchd 不给 `HOME` 时旧代码退回 `/tmp`。**2026-10-21 实测确认** `/tmp/Library/Application Support/SuNet/proxy_prev.json` 存在（root 属主）——`/tmp` 会被清理、与文档路径不符、且 1777 下可被别的本地用户抢占。改用 `getpwuid_r(geteuid())` ⇒ `/var/root/Library/Application Support/SuNet/`；旧文件不会自动迁移，可手工删除。
> · **通知类型错配**：`notify::send` 查裸 `AppState`，而 `main.rs` manage 的是 `SharedState` ⇒ `mark_warn_unread()` 从不执行、托盘「⚠」前缀永不出现（与 2026-10-12 tray.rs 同一根因）。已改 `try_state::<SharedState>()`。
> · **免密通道下不再多问一次**：`ProfileBrief.needs_elevation` 现在算的是「这次切换**会不会真的弹框**」：`elevation_task::usable()` 为真（装了 helper / 计划任务）或已是管理员时不弹确认。
> · **真机验证边界**：本机安装的助手仍是 **2026-10-10 的旧二进制**（未随 app 更新），所以新平台逻辑（`proxy_last_applied.json`、陈旧还原点重写、PAC 解析、写入顺序）只经过单测；验证只走到旧 helper 的写入。系统代理在验证中被临时改写，结束后已按预先抓取的逐服务快照用 `networksetup` 恢复，`diff` 完全一致。要完整复验需重新构建并 `--helper-install` 换掉助手（见 §6.4 第 7 条）。
> · `cargo test` **107 项全过**（macOS 27.0.1 / Apple Silicon，2026-10-21）；`npm run check` / `npm run test` / `npm run build` 通过；`test:ui` 因本机未装 Chrome 未跑。

| 事实 | 值 |
|---|---|
| 后端 | Rust 56 文件 / 约 20 965 行（`src-tauri/src`）；Tauri 2.12.1 + tauri-build 2.7.1 |
| 前端 | 原生 TS + Vite 7（**无 UI 框架**）18 文件 / 约 7 724 行（`src` 下 TS + CSS） |
| Tauri 命令 | **67 个** `#[tauri::command]`，全部在 `src-tauri/src/main.rs` 的 `invoke_handler` 注册 |
| 错误码 | 29 个（`src-tauri/src/error.rs`，含中文文案表与退出码映射） |
| 配置 schema | `schema_version = 2`（迁移表在 `migrate.rs`；本轮未改 schema） |
| 单测 | **Rust 119 / 前端 7 / Python 27 / UI 14**（2026-11-25 Windows 实跑；Python 平台命令由 mock 覆盖，UI 只模拟 Tauri 边界，不碰系统设置） |
| 前端产物 | index.html + quick.html 双入口；2026-11-25 构建约 102 KB JS / 28 KB CSS（gzip 约 34 KB / 6 KB） |
| 生产包体积 | Windows：`SuNet.exe` 6.2 MB（不含 WebView2，用系统自带）；NSIS 安装包 `SuNet_<版本>_x64-setup.exe` 约 2.2 MB（`target/release/bundle/nsis/`），MSI 在 `bundle/msi/`。macOS：`SuNet_<版本>_aarch64.dmg` / `SuNet_<版本>_x86_64.dmg`（ad-hoc 签名，未公证；此前 universal 包约 5.8 MB） |
| 发布流水线 | `.github/workflows/release.yml`：tag `v*` → `prepare-release`（草稿 Release）→ `build` matrix（Windows nsis+msi；macOS aarch64 / x86_64 各一份 dmg）→ `publish` → `readme`。每个 build job 在上传前依次跑 `cargo test --locked`、`npm run test:py`、`npm run check`、`npm test`、安装 Chromium、`npm run test:ui`；所有平台成功后才把草稿改为正式发布，失败不会公开半成品版本 |

---

## 1. 本机环境相关事实（换机器前先确认）

| 项 | 值 / 说明 |
|---|---|
| **dev 端口** | **5180**（`vite.config.ts` 与 `tauri.conf.json` 的 `devUrl` 必须一致）。**不要改回 5173**：本机上 5173 常被另一个前端项目占用，`strictPort` 会让 vite 直接退出，webview 会连到**别人的页面**，表现为"进程正常但界面空白" |
| 配置目录 | `%APPDATA%\SuNet\`（`config.json` / `logs/` / `snapshots/` / `staging/` / `session.marker` / `proxy_snapshot.json`） |
| IPC 目录 | `%LOCALAPPDATA%\SuNet\ipc\`（提权任务载荷，`task-<uuid>.in.json` / `.out.json`，用完即删） |
| hosts | `C:\Windows\System32\drivers\etc\hosts`，备份写在**同目录** `hosts.bak.<时间戳>` |
| 显示环境 | 3840×2160 @150%；面板几何分析依赖 `Monitor::work_area()`（物理像素） |
| WebView2 | 已装 154.x；缺 WebView2 时 Tauri 会在建窗阶段报错退出 |
| 配置目录（macOS） | `~/Library/Application Support/SuNet/`（同一批文件；日志落在 `~/Library/Logs/SuNet/`，IPC 载荷在 `~/Library/Caches/SuNet/ipc/`） |
| hosts（macOS） | `/etc/hosts`（root 写：同目录 `.tmp` → `sync_all` → `rename` → `chown 0:0` + `chmod 0644`） |
| 提权助手（macOS） | `--helper-install`（需 root）装到 `/Library/PrivilegedHelperTools/com.sunet.helper` + `/Library/LaunchDaemons/com.sunet.helper.plist`；socket `/var/run/sunet-helper.sock`（0666，按 peer uid 校验调用方）；日志 `/var/log/sunet-helper.log` |
| 出包（本机） | 2026-10-10 起开发机是 **macOS 27.0.1 / Apple Silicon**：`npm run tauri -- build` 本地可跑（release 1m17s、`cargo test` 73 项），产物 `.app`（`target/release/bundle/macos/`）+ `SuNet_<版本>_aarch64.dmg`（2.7 MB，ad-hoc 签名）。`bundle_dmg.sh` **偶发失败**，重跑 `--bundles dmg` 即成功，`.app` 不受影响。历史上的 Intel 机器没有 `cc`（`failed to find tool "cc"`）⇒ 那时 macOS 侧只能靠 CI（见 §5.1 注） |

---

## 2. 代码地图：要改 X 就去 Y

| 要改什么 | 去哪个文件 |
|---|---|
| hosts 解析/渲染/编码/回读校验（平台无关） | `src-tauri/src/os/hosts_file.rs`（**最核心**，改动必跑单测） |
| hosts 落盘（平台相关） | `src-tauri/src/os/{windows,macos}/hosts_io.rs`（Windows=临时文件 + `ReplaceFileW` 回退；macOS=同目录 `.tmp` + `rename` + `chown/chmod`） |
| 系统代理（读 + 平台实现） | `src-tauri/src/os/{windows,macos}/system_proxy.rs`（Windows=注册表 `Internet Settings` + `InternetSetOptionW`；macOS=`networksetup` × 活动服务 + `scutil --proxy`） |
| 系统代理（**写**，唯一出口） | `src-tauri/src/proxy_ops.rs`：按 `system_proxy::proxy_write_needs_root()` 决定进程内直写（Windows）还是提权任务（macOS 的 `proxy_write` / `proxy_restore` / `proxy_clear`） |
| DNS 网卡枚举 / 分族设置 / 回读 | `src-tauri/src/os/{windows,macos}/dns_client.rs`（Windows=GetAdaptersAddresses FFI + netsh 分族，FFI 声明在 `os/windows/winapi.rs`；macOS=`networksetup` 服务顺序 + `ifconfig`，2s 缓存 + `invalidate_cache()`） |
| 提权助手（macOS） | `src-tauri/src/helper/{mod,client,daemon,install}.rs`（unix socket 协议、peer uid 校验、LaunchDaemon 安装/卸载/状态） |
| 内置 DNS 清单 / 敏感域名表 | `src-tauri/src/os/dns_presets.rs`（编译进二进制，**不进配置文件**） |
| 事务：快照→执行→回滚 | `src-tauri/src/apply.rs`（切换引擎，改动前先读 §3 的不变量） |
| 快照存储 / 差异对比 | `src-tauri/src/backup.rs` |
| 提权调用 / IPC 载荷 / 子进程任务表 | `elevation.rs`（Windows=`ShellExecuteExW` runas；macOS=常驻助手 → `osascript` 回退）/ `ipc.rs` / `task_runner.rs` |
| 跨进程锁 | `critsec.rs`（Windows=命名互斥体；macOS=`flock(/tmp/sunet-critsec.lock)`，都是 10s 超时） |
| 配置结构 / 默认值 / 方案模型 | `config.rs`（加字段务必带 `#[serde(default)]`） |
| 配置迁移 | `migrate.rs`（纯函数 + 单测，只增不减） |
| 订阅拉取与校验 | `subscribe.rs` |
| 日志 / 脱敏规则 | `logging.rs` |
| 托盘 / 快捷面板行为 / 状态聚合 | `tray.rs` |
| netopt 巡检 / 提权信任 / 计划指纹 | `src-tauri/src/netopt.rs` + `src-tauri/resources/netopt/*.py`；主窗口 `src/netopt.ts`，纯展示逻辑 `src/netopt-summary.ts` |
| Tauri 命令层 | `src-tauri/src/cmd/{hosts,proxy,dns,profile,system,netopt}.rs` |
| 命令注册 / 窗口事件 / 启动分流 | `src-tauri/src/main.rs` |
| 主窗口界面 | `src/main.ts` + `src/tabs/*.ts` |
| **快捷面板界面** | `src/quick.ts` + `quick.html`（独立入口，不是主界面压缩版） |
| 设计令牌（颜色/尺寸/字体） | `src/tokens.css`（**所有颜色只准引用变量**） |
| 组件样式 | `src/app.css` |
| 图标 | `src/icons.ts`（内联 SVG，`svg(name,size)`） |
| 弹层/提示/忙碌态 | `src/ui.ts` |
| **平台判定与文案/键名差异（前端）** | 首帧脚本 `public/os-mark.js`（在 `<head>` 里给 `<html>` 打 `data-os`）＋ `src/platform.ts`（`IS_MACOS` / `AUTH_*` / `MOD_GLYPH` / `markPlatform()` 兜底）＋ `src/app.css` 末尾的 `[data-os="macos"]` 段 |
| **Clash 离线规则速查** | `src-tauri/src/clash/rule_match.rs`（`RuleMatchPreview` / `UncertainRule`）＋ `src-tauri/src/cmd/clash.rs::clash_match_rule`；不发网络请求，前置不可展开规则如实列 `uncertain` |
| **Clash 连接速率与历史/稳定分纯函数** | `src/clash-live.ts`（`ConnectionRateTracker`，零外部 import）与 `src/proxy-env.ts`（`computeHistoryStats` / `stableNodeScore`）；两者均可被 `node --experimental-strip-types` 直接单测 |

---

## 3. 不能破坏的不变量（硬约束）

这些是设计文档的拓扑骨架，改动前先想清楚，别顺手"优化"掉：

1. **`main()` 第一行必须是 `--task` 分流**。提权子进程不进 Tauri setup、不建托盘、**不加载 WebView2**、干完就退。这是模型 C 的核心安全边界。
2. **hosts/DNS 必须提权；代理是否提权按平台分叉**（Windows 代理写 HKCU，不需要提权；macOS 写网络服务代理需要 root，所以代理写统一走 `proxy_ops.rs` → 提权任务）。别为了"省一次 UAC"把 hosts 写进主进程——主进程是普通权限。
3. **提权只走平台提权通道**：Windows = `ShellExecuteExW` + `runas`（`CreateProcess` 不触发 UAC，会返回 740）；macOS = 常驻助手（root LaunchDaemon + unix socket，按 peer uid 校验）或 `osascript … with administrator privileges`。
4. **任何写入都必须回读校验**，不一致就报失败（`E2004` / `E4003`）。"调用没抛异常就当成功"是禁止的。
5. **hosts 只动托管区块**（`# >>> SuNet BEGIN … # <<< SuNet END`）：区块外内容逐字节保留；条目为空时**整块删除**而不是写空区块。
6. **回滚必须逆序**：当前落地顺序为 proxy → hosts → DNS，因此回滚为 **DNS → hosts → proxy**（先恢复解析层，再恢复传输层）。回滚失败必须 `recovery_required=true` 并落到界面上，不许吞。
7. **跨进程锁 + 进程内锁双层**：跨进程冲突靠 `with_critical_section`（Windows 命名互斥体 + 10s 超时 + `WAIT_ABANDONED` 接管；macOS `flock` 同语义），进程内靠 `AppState.apply_lock`。
8. **通知只对"用户没预期到的结果"**：在界面上刚点的成功操作不弹气泡；失败/后台发生的事/带撤销窗口的操作才提示。降级链：前端横幅 → 托盘 tooltip `⚠` 前缀 → 日志。
9. **窗口 / 托盘 / 热键 / 提权全部由 Rust 驱动**，前端只调自研命令。capabilities 只开放 `core:default` + `core:window:allow-start-dragging`（面板拖动）。**不要给前端开放更多窗口权限**。
10. **日志默认脱敏**（代理主机名打码、内网地址、用户目录、订阅 URL query）。协议内容不落盘。
11. **危险操作二次确认，且默认焦点不在危险按钮上**（`ui.confirmModal` 已实现：焦点给"取消"，可要求输入指定词）。
12. **加 Tauri 命令必须同时改两处**：命令函数（`cmd/*.rs` 加 `#[tauri::command]`）+ `main.rs` 的 `generate_handler![]` 列表。漏了会在运行时报 "command not found"。
13. **快捷面板是独立 UI**：不要往面板里塞主窗口的标签页/表格/字段网格（用户明确要求过）。它只有瓦片 + chip + 内联确认条。
14. **字体统一微软雅黑**：`--font` 全软件共用；等宽内容走 `--mono`（带雅黑兜底）。新增样式不要写死 `font-family`。

---

## 4. 已踩过的坑（**别再犯**，每条都是实测踩出来的）

### 4.1 dev 端口被占 → 加载到别人的页面
`strictPort` 下 vite 直接退出，webview 连到占用 5173 的其他项目，界面空白但进程一切正常。
现状：dev 端口 5180；且启动 4 秒后会打印两个窗口的**真实 URL / 可见性 / 标题**（`boot` target，info 级）。

### 4.2 窗口 `url` 带查询串会丢
`"url": "index.html?win=quick"` 实测窗口停在 `about:blank`。Tauri 把非 URL 形式的 `url` 当**路径**处理，查询串在部分路径下丢失。
现状：面板用**独立 HTML 入口** `quick.html`（`vite.config.ts` 里配了双入口）。

### 4.3 面板"一闪就没"
`show()` 之后系统会立刻投递一次失焦事件，无条件收起 = 点托盘看不到任何东西。
现状：必须**真正获得过焦点**（`RuntimeStatus.quick_focus_seen`）之后才允许失焦收起。

### 4.4 用"试获取互斥体"探测冲突 → 假警告
`WaitForSingleObject(handle, 0)` 本身会**获取所有权**，两个窗口并发查状态时互相把对方看成"正在写入"。
现状：`critsec::is_contended()` 改为进程内 `AtomicBool` 忙标记；跨进程冲突交给真实等待报错。

### 4.5 「设了 `hidden` 还是显示」
作者样式里的 `display: inline-flex` 会盖掉 `[hidden]` 的 UA 规则 `display:none`。
现状：`app.css` 顶部有全局兜底 `[hidden] { display: none !important; }`。**不要删**，它同时管着空状态、冲突提示、结果卡片。

### 4.6 配置带 BOM → 进只读模式
用户用记事本 / PowerShell 保存 `config.json` 会写入 UTF-8 BOM，`serde_json` 直接报错 → 程序只读启动。
现状：`config::load` 先按字节读，用 `hosts_file::decode`（UTF-8/BOM/UTF-16LE/GBK）解码，再喂给 serde。

### 4.7 `body.scrollHeight` 量不出"自然高度"
`.flyout-body` 是 `flex:1`，内容不足时 `scrollHeight` 返回**被拉伸后**的高度，面板缩不下去。
现状：改为**累加子元素 offsetHeight** + gap + padding，再回调 `quick_fit` 调窗口尺寸。

### 4.8 `cargo build --release` ≠ 生产构建
Tauri 靠 CLI 设的环境变量决定用 `devUrl` 还是内嵌 `frontendDist`；直接 `cargo build --release` 出来的二进制仍然连 dev server（可用 `Select-String` 检查二进制是否含 `localhost:5180` / `assets/main-` 来辨别）。
现状：**出包一律 `npm run tauri -- build`**。

### 4.9 其它已修的问题
- 脚本安全校验曾把**多行 PowerShell 脚本**当控制字符拒掉（会让网卡枚举整体失效）→ 现在只拒 NUL，注入防线是 argv 形式 + 值校验 + `quote_ps`。
- 托盘/菜单写操作在 worker 线程直接调用 → 统一 `run_on_main_thread`。
- `parse_render_idempotent`：托管区块内**原样保留行文本**，不重新排版，否则 100 次切换会漂移。

### 4.10 快捷面板"所有按钮无反应"——真凶是 `getElementById("#…")`
`quick.ts` 的 `bind()` 曾把选择器（`"#q-close"`）直接传给 `document.getElementById`，
后者只接受**裸 id**，永远返回 null，`?.` 又把错误吞掉 —— 结果 12 个按钮**一个监听器都没挂上**，
界面照常渲染、点击却全部无效（2026-10-07 实测定位，已改为 `querySelector`）。
**教训**：整页 `innerHTML` 重渲 + 逐个 `addEventListener` 的组合对这类静默错误零免疫；
排查手法见 §5.7。

### 4.11 PowerShell 每次冷启动约 3 秒，枚举类调用必须走 FFI
`powershell.exe`（加载 NetAdapter/DnsClient 模块）在本机实测 **约 3.0–3.1s/次**（不是交接初期估计的 0.5–1.5s）。
网卡枚举曾遍布状态聚合、DNS 页、写入前白名单校验、主窗口每次打开的 first_run_report，
是"整个软件反应极慢"的主因。现状：枚举走 `GetAdaptersAddresses`（纯内存读，毫秒级）；
`first_run_report` 已于 2026-10-08 随首启引导一并删除，主窗口打开不再做任何枚举；
`Set-DnsClientServerAddress` **已被弃用**（见 §4.14），写入/还原走 netsh 分族命令。

### 4.14 DNS 写入路径：Set-DnsClientServerAddress 没有 -AddressFamily（2026-10-07 实测踩出）
切换方案时 DNS 步骤报 `[E0000] 找不到与参数名称"AddressFamily"匹配的参数`：
`Set-DnsClientServerAddress` 的参数表里**从来没有** `-AddressFamily`，且
`-ResetServerAddresses` 只能两族一起还原，表达不了 §4.3 的"仅还原 IPv4/IPv6"。
修复：写入/还原改走 **netsh 分族命令**（`interface {ipv4|ipv6} set dnsservers / add dnsservers index=N / source=dhcp`），
argv 直传（别名来自枚举白名单），写后仍按注册表回读校验（netsh 写的就是同一对 NameServer 值）。
验证手法（不需要提权）：非提权跑同一条 netsh，**"请求的操作需要提升" = 参数解析通过**；
真实失败（坏网卡名/坏地址）返回 exit=1 且带错误文本。
注意 netsh 的子命令名是 `dnsservers`（`show dns` 是另一组名字），写命令前先 `netsh interface ipv4 set dnsservers /?` 核对。

### 4.15 空网卡方案与"当前正在使用"判定（2026-10-07）
内置直连的 `interface_alias` 是空的，apply 的 DNS 步骤曾直接报 E4001"未选择网卡"。
现在的语义（用户确认的需求）：**方案未指定网卡 = 自动选择当前正在使用的网卡**；
仅当"要写手动 DNS 地址却没指定网卡"时才报错（提示去编辑方案）。
"当前正在使用"的判定：`GetBestInterface(223.5.5.5)` 查路由表（纯本地查询、不发包、毫秒级），
拿承载默认流量的 ifIndex 对回 GAA 枚举结果 —— **不要用启发式**：
Hyper-V 的 vEthernet 报 IfType=6（会被 if_type∈{6,71} 的物理近似误判）且有内部网关，
按"物理+Up+网关"选会错落到虚拟网卡上（实测踩过）。离线兜底链：物理+Up+网关 > 物理+Up > Up > 第一个。
前端 `DnsInterfaceView.is_in_use` 供 DNS 页与方案编辑器做默认选中与"（当前使用）"标注。

### 4.12 诊断"点击无反应"时的三个假象
- **CDP `el.click()` 不等于真实输入**：合成点击绕过 OS 命中测试，输入管线坏了它照样"通过"。
  真实验证要用 `SendInput`/`mouse_event` 发真实鼠标事件（§5.7）。
- **Git Bash 的 `cat` 看 UTF-8 中文是乱码**：那只是 GBK 控制台显示假象（config.json 实际是干净 UTF-8）。
  判断文件编码要用 node / `Get-Content -Encoding UTF8`，别信终端回显。
- `document.visibilityState` 对隐藏的 Tauri 窗口**仍报 "visible"**；判断窗口可见性要用 Win32
  `IsWindowVisible`（按 PID 枚举）。另外 PowerShell 里 `WindowFromPoint` 的 POINT 传参不可靠，别用它做命中诊断。

### 4.13 订阅"解析 0 条 + 待确认清单找不到"（2026-10-07，双重坑）
- **`char::is_control()` 包含 `\t`**：传统 hosts 用 TAB 分隔 IP 与域名，
  `parse_content` 的控制字符检查曾把 TAB 分隔的整份订阅 100% 拒成"含控制字符的行"
  （实测：SteamHostSync 33 行全拒 → 解析 0 条 → 空清单被暂存还要求用户确认）。
  现已排除 `\t`。**教训**：hosts 解析的单测必须覆盖 TAB 分隔样本，不能只测空格。
- **首次导入解析出 0 条时按失败处理**（`sync()` 里的防线）：错误页 / 全非法内容不应
  暂存一个"空变更"让用户确认 —— 那个确认界面里什么都没有。
- **确认清单的可达性**：diff 卡曾只在"刚点完同步"的那一次渲染里出现，刷新/重启后
  只剩一行"有待确认的变更"文字。现在 `renderSources` 每次渲染都拉 `sources_staged`
  自动列出所有待确认清单，通知里的「查看变更」也正确跳到 Hosts 页（曾落到没有订阅 UI 的方案页）。

### 4.16 全局热键：从「手打文本框」到「按键捕获」+ 四个不稳定根因（2026-10-07）

需求原话是「快捷键设置完全靠输入，而且切换的稳定性极差」。查下来是**四个独立缺陷叠加**，
每一个都会单独表现为「热键不好使」：

1. **三套互不相认的键名表**。界面只有自由文本框；`cmd/system.rs` 自研的 `key_to_vk` 只认
   字母/数字/F1–F24 和少数命名键；插件 `global-hotkey` 另有一套（`MINUS`/`NUMPAD5`/`BRACKETLEFT`/`ARROWUP`…）。
   后果：`Ctrl+Minus` 这类组合「检测可用性」报无法解析、「应用」却成功。
   现在 `system.rs` 的 `mods_of` / `key_of` 是**唯一真源**，同时收 `KeyboardEvent.code`（`KeyS`/`Digit1`/`ArrowUp`）、
   插件名与字符写法，输出统一规范名（`HotkeySpec::text()`，修饰键固定 Ctrl→Alt→Shift→Super 序）。
   新增 `E5004`（无法识别的组合）；`cargo test` 里的 `capture_output_round_trips` 就是「录制控件输出 → 后端必须认得」的契约测试。
2. **改绑后旧组合还在**。旧代码 `register_shortcut` 里 `unregister(shortcut)` 释放的是**新**组合
   （插件按组合存注册表），旧组合一直留在系统热键表里 → 新旧同时触发。
   现在一律 `release_all_shortcuts()`（本程序只有这一个全局热键，整表释放才可靠）。
3. **自我占用误判 E5001**。`is_hotkey_available` 用 `RegisterHotKey(hWnd=NULL, PROBE_ID, …)` 试探，
   分不出「别人占用」与「自己占用」，于是同一组合再应用一次就报「已被其他程序占用」。
   实测证据（`%APPDATA%\SuNet\logs\sunet-2026-10-07.log` 13:34:47）：
   `[WARN] hotkey: 全局热键注册失败：[E5001] …（Ctrl+Alt+S 已被其他程序占用）` 紧接着
   `[INFO] hotkey: 全局热键注册成功：Ctrl+Alt+S`。
   现在 `shortcut_check` 返回 `ShortcutProbe { binding, is_current, available }`，
   `shortcut_set` 先判「目标 == 当前正在生效的组合」直接短路确认（`probe_available` 的注释里写明了这个前提）。
4. **连按 N 次 = N 次同向切换**。`hotkey_toggle_direct` 每次按键都 spawn 一个新线程，`apply_profile` 内部
   用**阻塞** Mutex 串行化 → 连按不报错只排队，且每个线程在**排队前**就读了 `cfg_clone()`，
   于是一串按键全部算出同一个目标、逐个重复 apply（含 hosts/DNS 时连弹 N 次 UAC、写 N 份快照）。
   实测证据（同一日志 13:35:05–13:35:27）：`已切换到默认直连` 之后连续 **6 次**
   `已切换回「Github」`，并产生 2 份同因快照。
   现在 `cmd/profile.rs` 加了 `ToggleGate`（`AtomicBool` + `compare_exchange`），**在热键回调线程上抢闸门**，
   抢不到就直接丢弃本次按键（`log::debug!(target: "hotkey", …)`）。切换是幂等的反向操作，排队毫无意义。

### 4.16.1 前端：按键捕获控件（`src/settings.ts`）
- 点方框 → 捕获阶段监听 `document` 的 `keydown`，**必须 `preventDefault() + stopImmediatePropagation()`**：
  `ui.openModal` 在 `document` 上挂了 Escape 关闭监听，不吃掉事件就会「按 Esc 想取消录制，结果弹层关了」。
- 录制期间**临时让出全局热键**（`shortcut_capture(on)`）：全局注册是系统级的，否则按到当前生效的组合
  会真的切一次方案（含 hosts/DNS 还会弹 UAC）。让出/收回必须**串行**（`queueCapture` 里的 promise 链）：
  并发 `await` 会让「收回」先落地、「让出」后落地，热键就永久失效了。
- **监听泄漏会让整个界面键盘全死**：监听挂在 `document` 上，若弹层被关掉时没摘，之后每次按键都被
  `preventDefault` 吃掉。所以除了点遮罩（`.backdrop` 上的 `pointerdown`）停止录制，
  事件里还有 `abandonIfClosed()` 自查 `boxHotkey.isConnected`，不依赖调用方「记得清理」。
- **`applied` vs `pending`**：`applied` = 真实生效值，**只有它**写进「保存」的载荷；`pending` = 刚录制的候选，
  只有它发给 `shortcut_set`。旧代码保存时展开 `...s` 但没覆盖 `shortcuts`，而 `settings_save` 是
  **整体替换** `c.settings` —— 「先点应用、再点保存」会把刚改好的热键写回旧值（改绑静默回滚）。
- 界面显示的键帽只是展示（`GLYPH` 把 `Minus` 显示成 `-`、`ArrowUp` 显示成 `↑`），**配置里存的永远是规范名**。

### 4.16.2 不再显示「未启用任何方案」（2026-10-08 全量统一）
`active_profile_id` 为 `None` 时，顶部下拉与方案页显示内置「默认 · 直连」
（`main.ts::renderHeader` 删掉了空 value 选项 —— 它还会让 `select.value=""` 把「切换」按钮永久置灰）。
托盘侧原先还残留「未启用任何方案」：tooltip 与托盘菜单项（`tray.rs`）、快捷面板状态徽标
（`quick.ts`）。2026-10-08 起三处统一为同一口径 `effective_headline`：
1. 有活动方案 → 方案名；
2. 没有活动方案，但三层里有实际生效的（代理开着 / 有托管 hosts 条目 / DNS 手动）→ 「自定义设置」；
3. 都没有 → 「默认 · 直连」。

用户手动开启设置（托盘开关代理、直接应用 hosts/DNS）后，不再被错误提示成"未启用方案"。

### 4.17 热键切换后界面不刷新（2026-10-07 用户实测报出）
现象：按热键切到内置「默认 · 直连」，**代理确实被清掉了，但主窗口顶部下拉与快捷面板仍显示切换前的方案**。

根因是**前端没有第二个状态来源**，所有刷新都挂在事件上：
`src/main.ts:325 listen("sunet://report") → refreshState(true)`、`src/quick.ts:35 listen("sunet://report") → refresh()`。
发出该事件的只有 `cmd::emit_report`，而它被 `profile_apply`（`cmd/profile.rs:99`）、`dns_*`、`hosts_*`、`proxy_*` 调用 ——
**`hotkey_toggle_direct` 是唯一一个改了状态却不推报告的入口**（它只 `notify::send`，前台只弹一条 toast）。
于是配置里的 `active_profile_id` 已经变了，两个窗口却谁都不知道。

修两处：
1. `cmd/profile.rs` 的 `Ok(ToggleDirect::Switched { .. })` 分支开头加 `crate::cmd::emit_report(&a, &message);`
   → 主窗口 `refreshState(true)`、快捷面板 `refresh()` 都会跟上（含失败/回滚的报告也一并可见）。
2. `cmd/mod.rs` 新增轻量事件 `EVENT_REFRESH = "sunet://refresh"` + `emit_refresh()`；
   `tray::show_quick_anchored` 在 `win.show()` 之后调一次，`quick.ts` 里 `listen("sunet://refresh", refresh)`。
   原因是**快捷面板是常驻窗口**（失焦只 `hide()` 不重建，见 `main.rs` 的 `WindowEvent::Focused(false)`），
   WebView 不会自己重拉状态 —— 凡是不推报告的状态变更（`profile_delete`、`settings_save`、自启开关…）
   都会在面板上留下陈旧显示。

### 4.18 无边框窗口在 Windows 上「首帧残留系统标题栏」（2026-10-07 实测踩出）

目标：主界面不要系统标题栏，只留自绘顶栏。`tauri.conf.json` 里 main 窗口改成 `"decorations": false, "shadow": true` 之后，**窗口顶端仍然有一条系统标题栏**（速网 SuNet + − □ ✕），其下才是自绘顶栏。

根因在 tao 0.37.1：tao **不**删除窗口样式里的 `WS_CAPTION`（`platform_impl/windows/window_state.rs:238` 的 `to_window_styles()` 无条件 `|= WS_CAPTION | WS_CLIPSIBLINGS | WS_SYSMENU`，`resizable` 再加 `WS_SIZEBOX`），去标题栏完全依赖 `WM_NCCALCSIZE` 的返回值：
`event_loop.rs:2074` `if wparam == WPARAM(0) || window_flags.contains(MARKER_DECORATIONS) { DefWindowProc }` —— 只有 `wParam = TRUE` 时才走自绘分支（返回 0 = 整窗都算客户区）。
而 `CreateWindowExW` 之后系统第一次计算用的是 `wParam = FALSE`，于是落到 DefWindowProc 默认分支，按样式算出非客户区 → 系统**真把标题栏画出来**（实测非客户区顶边 45px，正好一条标题栏）。
之后任何一次移动/缩放/最大化都会重新触发带 `wParam = TRUE` 的计算，标题栏随即消失 —— 快捷面板每次唤出都要重新定位，所以从没出现过这个现象，只有主窗口暴露。

修法（已落盘）：`src-tauri/src/main.rs` 的 `.setup` 里、窗口显示之前，对 `main` / `quick` 各调一次 `os::winapi::force_frame_recalc(hwnd)`
（新增于 `src-tauri/src/os/winapi.rs`：声明 `SetWindowPos` + 常量 `SWP_NOSIZE|SWP_NOMOVE|SWP_NOZORDER|SWP_NOACTIVATE|SWP_FRAMECHANGED`，语义就是"再触发一次框架重算"）。
另新增 `window_minimize` 命令（`cmd/system.rs` + `api.ts` 的 `windowMinimize()`），`×` 沿用原 `window_hide`（隐藏到托盘，进程继续跑）。

**判据（重要）**：不要用 `PrintWindow`！它会凭样式里的 `WS_CAPTION` **凭空虚画**出一条标题栏，在已修好的窗口上照样画出白条。可靠判据是非客户区几何：
`GetWindowRect` 与 `ClientToScreen(0,0)` 之差 —— `T=45` 有系统标题栏，`T=0` 才是真无标题栏（修复后本机实测 `NC(L=11 T=0 R=11 B=11)`，修复前同一流程是 `T=45`）。
探针脚本：`%TEMP%\sunet-launch-measure.ps1 -Exe <exe> -Label <标签>`（杀进程→启动→量 insets→ShowWindow→再量→截图）。两个坑：PowerShell 必须先 `SetProcessDpiAwareness(2)`；C# 动态类里的静态方法**不能叫 `Main`**（被当成入口点，编译直接失败）。

顺带事实：无边框窗口在 tao 里缩放与拖动是两条路 —— 顶边由 tao 的 `WM_NCHITTEST` 分支自己处理，左右/底边/角落交给 DefWindowProc；客户区一律 `HTCLIENT`，所以自绘顶栏的拖动只能靠前端 `data-tauri-drag-region="deep"`（tauri `drag.js`：deep 让整棵子树都算拖动区，但 `a/button/input/[tabindex≠-1]` 等可交互元素除外；双击该区域触发 `plugin:window|internal_toggle_maximize`，在 `core:default` 默认权限集内，不必加 capability）。
修复后实测：`top+3 → HTTOP`、`top+20 → HTCLIENT`、`left/right/bottom → HTLEFT/HTRIGHT/HTBOTTOM`、右下角 → `HTBOTTOMRIGHT`。

### 4.19 macOS 平台层：三处"看着能共用、其实不能"（2026-10-07）

1. **代理写入在 macOS 需要 root，Windows 不需要**。原来 `apply.rs` 直接调 `system_proxy::restore` / `hard_clear`，搬到 macOS 就是"回滚时静默失败"——最危险的那种 bug。现在代理写统一走 `proxy_ops.rs`，由 `proxy_write_needs_root()` 决定进程内直写还是提权任务（`proxy_write` / `proxy_restore` / `proxy_clear`）。
2. **跨进程锁不能用数据目录里的文件**：助手以 root 运行、`HOME=/var/root`，锁文件放 `~/Library/…` 等于两个进程锁的不是同一个文件 → 改用 `/tmp/sunet-critsec.lock`（`flock` + 10s 超时，语义与命名互斥体对齐）。
3. **提权子进程的 argv 不要经 shell**：`networksetup` 的服务名含空格（`iPhone USB`），macOS 侧的外部命令全部走 `Command::new(路径).args([...])` 直传；只有 `osascript` 那条必须拼字符串，用 POSIX 单引号转义（`sh_quote`）后再嵌进 AppleScript。

### 4.20 macOS 交通灯留位：要量，别照着"设计稿尺寸"算（2026-10-10）

- **交通灯不是三个 12px 方块 + 8px 间隙**。本机 AppKit 实测（macOS 27.0.1 / build 26A434）：按钮 **14×14**、间距 **S = mini.x − close.x = 23pt**、`close.x = 9` ⇒ 三灯占 **9..69pt**；配 `trafficLightPosition.x = 14` 时占 14..74pt。tao 的 `inset_traffic_lights`（`tao-0.37.1/src/platform_impl/macos/view.rs`）**直接沿用这个 S**，不是自己按 8px 排的。CSS 的 `[data-os="macos"] .topbar{padding-left}`（现 100px）要按这个右缘 + 呼吸位来留。
- **`trafficLightPosition.x` 建议就填系统默认值**（本机 9）：tao 只在 `draw_rect` 与退出全屏时打补丁，AppKit 先把按钮弹回默认位置 —— 配置值 = 默认值就没有那一帧跳动。
- **留位解决"压住"，解决不了"看着像冲突"**：24×24 的深色实心方块 logo 紧挨着三盏玻璃圆钮，两者还都是"三个一组"，间距再准也像撞在一起。中间试过一版**直接不渲染该方块**（`[data-os="macos"] .logo{display:none}`），实际用下来用户还是要求把 logo 放回去（它是产品标识）—— 所以最终的做法是保留 logo、把安全区从 88px 放宽到 **100px**（三灯 9..69pt + 31pt 呼吸位）。规律：**这类"看着像冲突"的问题，改间距比删元素更符合用户预期**，而间距要按实测值（不是设计稿尺寸）留。
- **量几何的手段（无屏幕录制 / 无辅助功能权限时）**：`screencapture` 要「屏幕录制」（否则 `could not create image from rect`）、`osascript` + System Events 要「辅助功能」（否则 `-1719 osascript 不允许辅助访问`）。可行的是 `clang -fobjc-arc -framework AppKit` 编个几十行的 ObjC 程序（见 §0 同日条目），建**离屏窗口**直接打印 `standardWindowButton:` 的 frame —— 不需要任何系统权限。

---

### 4.21 提权进程的家目录不是我们的家目录（2026-10-10，用户报 `[E0000] … os error 2`）

- **症状**：切换方案（含代理层的方案）报 `[E0000] 内部错误（No such file or directory (os error 2)）`；应用日志只有一行 `elevation: helper 任务 batch：ok=false`，`/var/log/sunet-helper.log` 一个字都不多（它只记「执行任务 batch（uid Some(501)）」）。**系统代理其实没被改动**（失败发生在写 `networksetup` 之前），所以重试即可。
- **根因**：常驻助手由 launchd 以 root 拉起 ⇒ `HOME=/var/root`（launchd 也可能不给 `HOME`，`paths::home_dir()` 那时退回 `/tmp`），而 `paths::appdata_dir()` / `logs_dir()` / `ipc_dir()` 全是相对 `$HOME` 拼的 —— root 名下 `Library/Application Support/SuNet` 从来不存在，于是 `os/macos/system_proxy.rs` 的 `snapshot_services()` 末尾那句 `std::fs::write(snapshot_path(), …)?` 直接 ENOENT。旧代码把裸 `io::Error` 一路抛成 `AppError::internal`（`error.rs` 的 `From<io::Error>`）⇒ 界面上只有一句「内部错误」，**没路径、没文件名**，日志侧也查不到。
- **为什么一直没暴露**：`paths::ensure_dirs()` 只在 `run_gui()` 里调过一次（`main.rs`），提权侧入口（`task_runner::run_and_exit` / `helper/daemon.rs` 的 `execute`）从来没调过；而 macOS 侧**所有**代理写 / 还原 / 清除都要提权（`proxy_write_needs_root() == true`）⇒「先写还原点」是每次切换的必经之路，只是必须由**根身份**去写才会踩到。物证：用户侧 `~/Library/Application Support/SuNet/` 里**从来没有 `proxy_prev.json`**。
- **修法**：① 提权任务入口补一句 `let _ = crate::paths::ensure_dirs();`（`task_runner::execute` 开头；幂等，Windows 侧无副作用）；② `snapshot_services` 自己 `create_dir_all(parent)`，写 / 读失败都用 `E3003` 并把**路径**写进 detail。**不要**把还原点改到用户家目录：读（`proxy_restore`）与写（`proxy_write`）都在根身份下，换成用户目录反而要额外处理「哪个用户 + 属主」的问题。
- **复现与验证（不需要 root，命令见 §0 同日条目）**：`HOME=<不存在 / 没有 Library/Application Support/SuNet 的目录> /Applications/SuNet.app/Contents/MacOS/SuNet --task batch --in … --out …`，载荷必须放在 `$HOME/Library/Caches/SuNet/ipc/task-<uuid>.in.json`（文件名形状与 `SuNet/ipc` 末两段都要过 `verify_payload_file`）。⚠️ 以普通用户身份跑 `networksetup` **真的会改系统代理**（管理员账号不需要 root —— 这也是「免密助手其实不是必需」的原因），验证完务必关掉：`networksetup -setwebproxystate/-setsecurewebproxystate/-setsocksfirewallproxystate <服务> off`，再用 `scutil --proxy` 确认三项为 `0`。

### 4.22 网络可靠性与 netopt 安全约束（2026-11-25）

这轮改动不是“多加几个判断”，而是收紧了**执行边界与事务真实性**。后续改动必须保留以下约束：

1. **netopt 源码只来自二进制**：`src-tauri/src/netopt.rs` 用 `include_str!` 内嵌五份 Python 源码，经 stdin 交给固定启动器，以 `-I` 隔离模式在内存中安装模块。嵌入入口不得把可写 CWD 重新插入 `sys.path`。不得恢复“释放到用户目录再执行 `.py`”的旧路径。
2. **提权载荷是白名单，不是通用参数袋**：只允许 `only` / `home` / `to` / `plan_fingerprint`；`python`、`script` 与未知字段一律拒绝。提权侧自行选择受信任解释器，忽略 `SUNET_PYTHON`，不回退裸 `PATH` 命令。普通只读巡检仍允许用户 Python。
3. **解释器信任按平台检查**：Windows 只从系统 / Program Files 的 Python 目录选择，拒绝 WindowsApps 与 reparse point；macOS 拒绝符号链接、用户属主和 group/other 可写文件，校验 canonical path。找不到时返回 `E7001`，不得执行载荷指定的路径。
4. **确认与执行必须是同一份计划**：预览时计算规范化 SHA-256 指纹；`apply --commit` 在 Rust 与 Python 两侧都强制要求指纹，缺失时零快照、零写入。执行时重新巡检并先比对，再对同一份 `sections` 做快照和写入。漂移返回 `E4005`，不写任何配置，前端必须重新巡检并重新确认。`needs_admin=false` 的计划直接普通权限执行，不再无谓弹授权框。
5. **netopt 失败即停、逆序回滚**：已执行且 `restorable=true` 的操作按逆序恢复；显式回滚也按快照 section 的逆序生成操作，生成异常必须作为 `not_restorable` 上报，不能静默空成功。`not_restorable` 与 `rollback_error` 必须作为独立结果暴露。回滚不完整时 `recovery_required=true`，主窗口提供“回滚最近一次 / 回滚到基线”，不能伪报成功。
6. **崩溃标记先读后写**：启动时先读取旧 `session.marker`，再写本次标记；新标记不能覆盖上一次“未正常结束”的恢复提示。
7. **DNS 部分成功必须保留**：IPv4 成功、IPv6 失败时返回两条真实步骤，IPv4 保持 `applied=true`，父事务据此回滚实际写入的层；IPv4 本身失败时首错即停，不再尝试 IPv6。空 alias 在快照前解析为当前在用网卡；手动 DNS 却无法确定网卡时直接失败。全局还原显式包含 DNS 自动获取。
8. **代理探测是协议级，不只是 TCP 端口开放**：HTTP 发代理请求、HTTPS 发 CONNECT 并要求 200、SOCKS5 完成握手与 CONNECT；各协议独立超时并并发执行。开启、关闭、快照还原都执行写后回读/复检，失败按接管前快照回滚；回滚后还要验证快照语义。代理快照读取失败必须中止，不能当成“原配置不存在”。
9. **PAC 优先级必须显式处理**：PAC 覆盖手动代理时返回 `E3005`，不假成功。只有用户确认“停用 PAC 并开启”才带 `disable_pac:true` 重试；全局还原也显式停用 PAC/WPAD。旧 helper 忽略新字段时由写后校验捕获并回滚。仅探测失败（`E3001`）才提供“仍然开启”，且仍执行写后回读。
10. **平台适配口径**：Windows netopt 同时检查 IPv4 / IPv6 默认路由，按 distance / metric 选择并绑定接口 index，多路由与无路由给诊断；防火墙逐 profile 快照、修改与恢复，不能把原本开启的 profile 一并关闭；只补 HKCU bypass 不提权。macOS netopt 覆盖所有活动网络服务的 HTTP / HTTPS / SOCKS / PAC / WPAD / bypass，逐服务快照恢复；IPv6 删除必须有对应恢复命令，否则标为不可恢复。macOS `/tmp` 临界区锁使用 `O_NOFOLLOW + fstat`，符号链接必须拒绝而非退化为进程内锁。
11. **回归分层**：Rust 测事务与 IPC，Python 测计划 / 回滚 / 平台解析，前端纯函数测摘要与 `E4005`，Playwright 用真实页面 + mock Tauri 边界测确认、重试、重巡检和回滚。UI 测试不会读写本机 hosts / DNS / 代理。
12. **发布闸门**：每个平台先通过 Rust / Python / 前端 / UI 全部测试，再构建并上传到草稿 Release；所有平台成功后才正式发布。同 tag 重跑时必须先转草稿再删旧资产，避免测试前出现无资产的公开版本。

---

## 5. 怎么证明改动是对的

### 5.1 已实测通过（可作为回归基线）

| 项 | 判据 |
|---|---|
| 本轮完整自动化回归（2026-11-25 Windows） | `cargo test --locked` **119 passed**；`npm run test:py` **27 passed**；`npm test` **7 passed**；`npm run test:ui` **14 passed**（本机 Edge）；`npm run check` / `npm run build` 通过 |
| CI Chromium 路径 | `npx playwright-core install --dry-run chromium` 已验证锁定 1.62.1 的安装入口；实际下载被 CDN 以 `server closed connection` 中断，因此 **CI=1 的 Chromium UI 实跑未完成**，需在 CI 或网络可用环境复核 |
| 历史单测基线 | macOS 2026-10-21：`cargo test` **107 passed**；更早 Windows 55 / macOS 73。平台专属测试只编译当前平台那份，数量不必相同 |
| 前端 | `npm run check` 零错误；`npm run build` 双入口产物 |
| 后端 | `cargo build --locked` 成功；2026-11-25 Windows 实测有 6 个 `dead_code` 警告（1 个未读字段、1 个未读常量、4 个未使用函数），测试与构建均无错误 |
| IPC 延迟 | CDP 实测 `get_app_state` ≈ 2–6ms；`dns_interfaces`（FFI）≈ 8ms；主窗口五个标签页切换全部 ≈ 110ms（DNS 页曾 3080ms） |
| 面板按钮 | CDP `DOMDebugger.getEventListeners` 确认每个按钮都有 click 监听；`SendInput` 真实点击关闭按钮后窗口 `IsWindowVisible=false`；点主题按钮 `data-theme` 变化；点方案 chip 出现内联确认条 |
| 启动三态 | 裸启（主窗显示）/ `--minimized`（只托盘）/ `--panel`（只面板）：进程存活、托盘建成、日志写入 |
| 页面归属 | 日志 `窗口 main：url=… 可见=… 标题=…` 与 `窗口 quick：…` 应为本项目页面（dev 是 `localhost:5180/…`，生产是 `tauri.localhost/…`） |
| 前端 ↔ 后端 | 日志出现 `ipc: get_app_state`（debug 级）即证明 JS 与 IPC 通 |
| 快捷面板 | DOM 自检 `tiles=4 / chips=2 / tabs=0 / cards=0`；高度自适应日志 `面板高度自适应 → N`；几何日志底边固定在工作区上方 |
| 主窗口 | DOM 自检 `tabs=5 / cards=3 / layers=3` |
| 字体 | `getComputedStyle(document.body).fontFamily` 以 `"Microsoft YaHei UI"` 开头 |
| 热键 | 启动日志 `全局热键注册成功：Ctrl+Alt+S`（真实注册，不是配置回显）。**语义（2026-10-07 起）**：按一下切到内置「默认 · 直连」，再按一下切回 `previous_profile_id` 记住的方案；托盘菜单的「清除代理设置」仍是原语义 |
| 无边框窗口（Windows） | 首帧即 `decorations:false` 生效：`NC(L=11 T=0 R=11 B=11)`（脚本 `%TEMP%\sunet-launch-measure.ps1`）；`WM_NCHITTEST`：`top+3→HTTOP`、`left/right/bottom→HTLEFT/HTRIGHT/HTBOTTOM`、右下角→`HTBOTTOMRIGHT`、客户区→`HTCLIENT`（2026-10-07 在 release 包上复核） |
| 单实例 | 第二个实例立即退出码 0 退出，首实例存活 |
| 提权通道 | 手工造载荷 + `--task probe` 端到端（见 §5.3） |
| 配置容错 | 故意带 BOM 保存后仍能加载（`只读=false`） |
| macOS 平台层语法 | `rustfmt --edition 2021 --check src/os/macos/*.rs src/helper/*.rs` 无语法错误（**只是语法**，不是编译，更不是实测） |
| macOS 平台层编译 + 单测 | CI 的 `macos-latest` job（Actions run **37639760440**，tag `v0.0.1` → commit `91bd35d`）：`cargo test` → **59 passed / 0 failed**、`npm run check` 零错误、`--target universal-apple-darwin --bundles dmg` 构建成功（`SuNet_0.0.1_universal.dmg` 5 821 694 B）。**这只证明能编译 + 单测通过，不等于真机跑通**（见 §6.4） |
| CI 抓到的两个 macOS 专属 bug（已修） | ① 编译错误 4 处：`src-tauri/src/helper/install.rs:57/60/70` 少了 `?`（`paths::exe_path()` 返回 `io::Result<PathBuf>`）；`src-tauri/src/os/macos/dns_client.rs:384` 的 `write_dns` 尾表达式返回 `Result<String>` 而签名是 `Result<()>`（补 `?` + `Ok(())`）；另加测试闭包 `_up` 未用参数。<br>② 单测 `os::macos::dns_client::tests::parse_order_extracts_service_and_device` 失败：`parse_service_order` 原本用 `strip_prefix('(')` + `strip_suffix(')')`，要求**整行**被括号包住，而 `networksetup -listnetworkserviceorder` 的服务行是 `(1) Wi-Fi`（括号只占行首一段，后面还有名字）→ 解析出 0 个服务。已改为「取第一个 `)` 之前的为序号/硬件端口、之后的为名字」，并在本机用独立 harness 调真实函数复验（含 `*停用` 与 `USB 10/100/1000 LAN` 这类带斜杠的名字） |

### 5.2 启动冒烟 + 日志判读（最常用）

```powershell
# 起 dev server（或跳过，用生产包）
Start-Process npm.cmd -ArgumentList "run","dev" -WorkingDirectory "d:/Documents/Code/SuNet" -WindowStyle Hidden

$log = Join-Path $env:APPDATA "SuNet\logs"
Get-Process SuNet -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
$p = Start-Process -FilePath ".\src-tauri\target\debug\SuNet.exe" -ArgumentList "--panel" -PassThru
Start-Sleep -Seconds 12
$f = Get-ChildItem $log -Filter *.log | Sort-Object LastWriteTime -Descending | Select-Object -First 1
Get-Content $f.FullName -Encoding UTF8 -Tail 10      # ← 必须 -Encoding UTF8，否则中文乱码
Stop-Process -Id $p.Id -Force
```

想看 debug 级日志（`ipc:` / `tray:` / `panel:`）就临时把 `config.json` 的 `settings.log_level` 改成 `debug`，
**验完改回 `info`**。

### 5.3 提权任务通道手工验证（不需要真点 UAC）

```powershell
$ipc = Join-Path $env:LOCALAPPDATA "SuNet\ipc"; New-Item -ItemType Directory -Force -Path $ipc | Out-Null
$id = [guid]::NewGuid().ToString()
$in  = Join-Path $ipc "task-$id.in.json"; $out = Join-Path $ipc "task-$id.out.json"
$json = '{"version":1,"task":"probe","created_at":"2026-10-06T00:00:00+08:00","data":{}}'
[System.IO.File]::WriteAllText($in, $json, (New-Object System.Text.UTF8Encoding $false))   # 不要 BOM
& ".\src-tauri\target\debug\SuNet.exe" --task probe --in $in --out $out
"exit=$LASTEXITCODE"; Get-Content $out -Raw; "载荷已删=$( -not (Test-Path $in) )"
```
期望：`exit=0`、结果 JSON `ok:true`、载荷文件被删除。可换 `task` 为 `hosts_apply` / `dns_flush` 等验证其它分支
（`hosts_apply` 的 `data.entries` 传 `HostsEntry` 数组）。

### 5.4 DOM 探针法（**验证前端逻辑最有效的手段**）

无法开 DevTools 时，用 `eval` 把结果编码进 URL，再用 `window.url()`（已验证可靠的观察通道）读回来。
临时加在 `main.rs` 启动后的后台线程里：

```rust
let _ = w.eval(
    "location.replace('http://localhost:5180/?w=' + \
     (location.pathname.indexOf('quick')>=0?'quick':'main') + \
     '&tiles=' + document.querySelectorAll('.tile').length + \
     '&font=' + encodeURIComponent(getComputedStyle(document.body).fontFamily.slice(0,26)) + \
     '&lock=' + encodeURIComponent(getComputedStyle(document.getElementById('status-lock')||document.body).display))",
);
// 3 秒后再 log 一次 w.url() 即可读到结果
```
注意：`__TAURI_INTERNALS__` 在任何页面都存在，**所以"eval 能执行"不等于"加载的是我们的页面"**——
要靠 `w.url()` 与页面里的 DOM 一起判断。**验证完记得删掉探针代码。**

### 5.5 截图核对（UI 改动必做）

```powershell
# 1) 从日志取几何（debug 级）：窗口 quick 几何：x=… y=… w=… h=…
# 2) 抓屏（必须先 SetProcessDPIAware，否则坐标会按 DPI 缩放错位）
Add-Type -TypeDefinition 'using System.Runtime.InteropServices; public class D{ [DllImport("user32.dll")] public static extern bool SetProcessDPIAware(); }'
[D]::SetProcessDPIAware() | Out-Null
Add-Type -AssemblyName System.Drawing
$bmp = New-Object System.Drawing.Bitmap($w,$h); $g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($x,$y,0,0,(New-Object System.Drawing.Size($w,$h)))
$bmp.Save("d:\Documents\Code\SuNet\tmp-shot.png", [System.Drawing.Imaging.ImageFormat]::Png)
```
坑：`CopyFromScreen` 抓的是**合成后屏幕**，被遮挡时抓到的是别的窗口。
面板是 `alwaysOnTop` 所以直接可抓；主窗口需要先置顶（`SetWindowPos(hwnd, -1, …)`）或干脆用 DOM 探针代替。
**抓完记得删掉 png。**

### 5.6 生产版验证（必走 CLI）

```bash
npm run tauri -- build --no-bundle
# 判据（二进制里应含内嵌资源、且运行后 URL 是 tauri.localhost）
$b=[IO.File]::ReadAllBytes("d:\...\target\release\SuNet.exe"); $t=[Text.Encoding]::ASCII.GetString($b)
$t.Contains("assets/main-") -and $t.Contains("quick.html")     # True
# 运行 release --panel 后日志应显示 url=http://tauri.localhost/quick.html
```

### 5.7 真实输入与监听器验收（"点击无反应"类 bug 的标准流程，2026-10-07 实战沉淀）

```text
① 页面收到事件了吗？  CDP 注入 document 捕获阶段监听器 → SendInput 真实点击 → 读记录。
     收到了 → 输入管线没问题，查按钮监听器/处理逻辑；
     没收到 → 查窗口命中（不要用 PowerShell 的 WindowFromPoint，POINT 传参不可靠）。
② 按钮有监听器吗？    CDP：Runtime.evaluate 拿 objectId → DOMDebugger.getEventListeners。
③ 处理器发出 IPC 吗？ monkeypatch window.__TAURI_INTERNALS__.invoke 记录调用（api/core 每次调用
     都现读该属性，补丁有效），再真实点击，读记录；同时挂 window error / unhandledrejection 收异常。
④ 窗口真的变了吗？    用 Win32 IsWindowVisible（按 PID 枚举）判断，别信 visibilityState。
真实鼠标点击：SetProcessDPIAware 后 SetCursorPos(物理坐标) + mouse_event(LEFTDOWN/LEFTUP)。
物理坐标 = (window.screenX + rect.左) × devicePixelRatio（CSS px → 物理 px）。
```

---

## 6. 待办与已知缺口

### 6.1 尚未实机验证（需要交互式点击 / 真提权环境，**优先级最高**）
1. 真实 UAC 授权后的 hosts / DNS 写入全链路。
2. `ReplaceFileW` 被杀软占用时的回退路径（`E2001` → 截断写入 → 回读校验）。
3. 代理开关是否对已运行的 Chromium 系应用即时生效（依赖 `InternetSetOptionW`）。
4. 反复切换 100 次后 hosts 是否膨胀（逻辑上已保证：内容相同直接跳过写入，但值得实测）。
5. 快捷面板在**上/下/左/右**四类任务栏下的贴边效果（当前只在"底部任务栏 + 150% 缩放"下验证过）。
6. 面板拖动（`data-tauri-drag-region` + `allow-start-dragging`）与失焦收起的实际手感。
7. 设计文档 §16.3 的实机验收矩阵：标准用户账户 / 域环境 / 多网卡 / 中文输入法吞键。
8. **按键捕获控件的真实按键录制**（§4.16.1）：点方框 → 按 `Ctrl+Alt+Q` → 点「应用」→ 再按热键应只切一次；
   以及「录制中按到当前生效组合不会触发切换」「Esc 能取消录制且弹层不关」。
   注意：`ToggleGate`（§4.16 第 4 条）需要**快速连按热键**才能验证 —— 日志中应只出现一次切换。
9. **热键切换后两个窗口的显示是否跟上**（§4.17）：按热键切直连后，主窗口顶部下拉应变成
   「默认 · 直连（内置）」，快捷面板的方案 chip 同步变化；再唤出面板不应看到旧方案。
   （此条用户已在 0.0.1 实测报出过一次，修复后需复验。）

10. **无边框自绘顶栏的实际手感**（§4.18）：拖顶栏移动窗口、双击顶栏最大化/还原、点 `−` 最小化、点 `×` 隐藏到托盘。
    （几何与命中测试已实测通过，缺的是真实鼠标拖拽/双击这一步。）
11. **macOS 全套**（§6.4）：整个平台层从没在真机上跑过，按 §6.4 的实测清单逐条来。
12. **macOS 代理关闭后的还原**：`scutil --proxy` 是否回到原值；有侧车文件（`proxy_prev.json`）应优先吃侧车，没有时把传入快照写到所有活动服务——两条路径都要看。
13. **macOS 提权助手的边界**：`--helper-install` 是否被 BTM 拦、卸载是否干净（plist / 二进制 / socket 三样）、SSH 登录（非 console 用户）时 peer uid 校验是否按预期拒绝。
14. **netopt 真机提权与回滚**：受信任解释器选择、UAC / 助手执行、指纹漂移零写入、计划失败逆序回滚、最近一次 / 基线恢复均需在真实系统上复核；当前自动化测试未修改系统。
15. **代理协议探测真机兼容**：用只支持 HTTP、只支持 CONNECT、SOCKS5 与非代理监听端口分别验证成功 / 失败；检查代理软件重启后的 PAC 停用与写后复检。未实测 Chromium 已运行进程是否全部即时刷新。
16. **macOS netopt 多服务与 IPv6 恢复**：Python mock 已覆盖多协议 / PAC / WPAD / 逐服务快照和 IPv6 undo，但尚未在真实 `networksetup` / `scutil` / `ifconfig` 环境执行；旧免密助手升级后需重新安装以匹配新载荷。
17. **DNS 部分失败与空 alias 真机路径**：本地 Rust 测试验证 IPv4 成功 / IPv6 失败仍保留步骤、空 alias 先解析后快照；仍需在多网卡、VPN、无 IPv6 通路和组策略环境验证回滚与错误提示。
18. **CI Chromium UI 实跑**：本机 Edge 的 14 项已通过，但 Playwright CDN 下载 Chromium 时连接中断，尚未验证 `CI=1 npm run test:ui`；发布 CI 会实际执行该步骤。

### 6.2 未实现（设计方案里标为 v2 或"不做"）
WinHTTP 代理、PAC 编辑器 / 自动代理模式配置、TUN/虚拟网卡、hosts 通配符规则、系统 DoH 写入（只提供端点参考表与测速）、
自动更新下载器与"检查更新"跳转（`config.channels` 已留占位，加通道不需要再做迁移）。

### 6.3 可优化点（按性价比排序）
1. **面板圆角**：当前是无边框不透明窗口，四角是直角（Win11 飞行面板通常圆角）。想做就开 `transparent: true` + 内层圆角卡片，但 WebView2 透明窗口有观感风险（黑角/闪烁），**改前先截图对比**。
2. ~~安装包（NSIS）尚未产出~~ → **已产出**（2026-10-07）：`npm run tauri -- build`，产物 `src-tauri/target/release/bundle/nsis/SuNet_<版本>_x64-setup.exe`（约 2.2 MiB，LZMA 压缩后）。NSIS 工具链缓存在 `%LOCALAPPDATA%\tauri\NSIS`，离线重打包不用再下载。安装包未签名，首次运行会有 SmartScreen 提示（"仍要运行"）。
3. `cmd/system.rs` 864 行偏大，`first_run_*` 与 `logs_export` 可拆出去。
4. ~~DNS 走 PowerShell~~ → **读路径已完成**：枚举换 `GetAdaptersAddresses` FFI（2026-10-07）。剩余的写入路径也已离开 PowerShell：netsh 每次约 0.1–0.3s，仅在真实写入时发生。
5. 面板目前每次操作后整页重绘（`render()` 重写 innerHTML）。对 372px 小窗足够快，但要加动画就得改成局部更新。

### 6.4 macOS（**已实现，未真机验证**）

平台层按 §2 的映射写完了：`src-tauri/src/os/macos/*`（`net.rs` / `dns_client.rs` / `system_proxy.rs` / `hosts_io.rs` / `fs_security.rs` / `privilege.rs` / `mod.rs`）+ `src-tauri/src/helper/*`（常驻提权助手）。共用层只动三处：代理写抽成 `proxy_ops.rs`、`critsec.rs` 分平台、`Cargo.toml` 把 `winreg` 挪进 `[target.'cfg(windows)'.dependencies]` 并加 `libc`。Windows 侧行为不变（`cargo test` 55 项仍全绿）。

| 能力 | Windows（已实测） | macOS（已实现，**未真机验证**） |
|---|---|---|
| 系统代理 | 注册表 `Internet Settings` + `InternetSetOptionW` 通知；**HTTP / HTTPS / SOCKS 逐协议**（2026-10-12）：只有 HTTP → 裸 `host:port`，配了 HTTPS / SOCKS → `ProxyServer` 分段 `http=…;https=…;socks=…`（`socks=` 是系统代理对 SOCKS 的原生段名）；回读解析成逐协议字段，`server` 保留原始串供快照还原 | **HTTP / HTTPS / SOCKS 三个协议各自独立**（2026-10-10；同一端口搪给三个协议会让只支持 HTTP 的代理端口收到 SOCKS 而断网，所以默认仍只填 HTTP，见顶上那条）× 全部活动服务；读回 `scutil --proxy`（`http_proxy` / `https_proxy` / `socks_proxy` 逐协议）；还原点 `~/Library/Application Support/SuNet/proxy_prev.json` 逐协议记录（`fmt=2`，旧格式整份丢弃） |
| DNS | `GetAdaptersAddresses` 枚举（~8ms）+ `netsh` 分族写 | `networksetup -listnetworkserviceorder` + `-listallhardwareports` + `ifconfig`（2s 缓存）；`-setdnsservers` 分族写、写后回读校验；刷缓存 `dscacheutil -flushcache` + `killall -HUP mDNSResponder`（走提权任务 `dns_flush`） |
| hosts | `…\drivers\etc\hosts` + `ReplaceFileW` | `/etc/hosts` + 同目录 `.tmp` → `rename` → `chown 0:0` / `chmod 0644` |
| 提权 | `ShellExecuteExW` runas + `--task` 子进程 IPC | ① 常驻助手：root LaunchDaemon（`launchctl bootstrap system`）+ `/var/run/sunet-helper.sock`，按 peer uid（root 或 console 用户）校验，`--helper-install` 装一次免密码；② 回退 `osascript … with administrator privileges`，弹一次系统授权框（这条路径**没有超时**——等用户输密码不算卡死；取消按 `-128` 或 "User canceled" 判 `E1001`）。一次方案切换最多弹**一次**（代理与 hosts / DNS 同批，见顶上 2026-10-10 那条） |
| 自启动 | 计划任务（`/RL LIMITED` `/SC ONLOGON`） | `~/Library/LaunchAgents/com.sunet.desktop.autostart.plist` + `launchctl bootstrap gui/<uid>` |
| 全局热键 | `global-shortcut`，展示 `Ctrl+Alt+S` | 同一个插件；⌘ 在录制里规范名为 `Super`（后端 `mods_of` → `MOD_WIN`，插件认识 `Super`），展示层由 `platform.ts` 的 `MOD_GLYPH` 渲染成 ⌃⌥⇧⌘ |
| 窗口外观 | 无边框自绘顶栏（§4.18） | 原生交通灯：`tauri.macos.conf.json` 的 `titleBarStyle: "Overlay"` + `hiddenTitle` + `trafficLightPosition {x:9,y:18}`（x = 本机 AppKit 默认值，见 §4.20）；CSS 隐藏自绘 `−` / `×`（方块 logo **保留**，那是产品标识），`.topbar` 左内边距 **100px**（三灯 9..69pt + 31pt 呼吸位）。`data-os` 由首帧脚本 `public/os-mark.js`（两个 HTML 的 `<head>` 经典脚本引入）在**首帧前**打上（`src/platform.ts` 只做兜底重写） |
| 托盘 / 快捷面板 | 图标按任务栏明暗在两版 png 间切（`taskbar_is_light()` 读注册表，每 5 秒轮询）；面板锚点 = 光标点 → clamp 到工作区 | 图标 = `icons/tray-template.png` + `icon_as_template`（系统按菜单栏材质上色，**不猜主题**，也没有轮询）；面板锚点 = `TrayIconEvent::Click.rect` / `TrayIcon::rect()`（退化链：图标外框 → 图标点 → 光标点 → 角落；macOS 角落取**右上**、其他取右下）；水平居中于图标、被夹住时改成与图标同侧对齐，垂直贴图标上下沿留 8pt |
| 签名 | 未签名（SmartScreen） | `signingIdentity: "-"`（ad-hoc；没有开发者证书，因此不签名不公证 → 首次打开要在系统设置里放行） |
| 界面文案 | UAC / 计划任务 / WinINET | 系统授权框 / 登录项 / 网络服务代理（`src/platform.ts` 按 `navigator.userAgent` 切） |

**已知未验证点（按风险排序）**

> 2026-10-10 起开发机就是 macOS 27.0.1（Apple Silicon），下面这些点改为在本机逐条实测；本小节标题与下表里遗留的「未真机验证」字样是当时（Windows 开发机）的历史判断。

1. `osascript` 提权路径的取消/失败判定，以及"取消后不留半套配置"（靠 `apply.rs` 的回滚）。
2. 常驻助手的安装/鉴权/卸载：BTM 是否拦 `bootstrap system`、socket peer uid 校验、卸载残留。
3. `pick_in_use()` 的服务选择：只有 Wi-Fi、或 Wi-Fi + 有线同时在用时，写到的服务是否是用户实际在用的那个。
4. 按架构构建的 dmg 产物（`--target aarch64-apple-darwin` / `x86_64-apple-darwin`）、ad-hoc 签名后的 Gatekeeper 提示。
5. 前端 `data-os="macos"` 的样式/文案分支是否完整（自绘按钮隐藏、顶栏留白、授权文案）。用户两次实测反馈过"左上角与交通灯冲突"：第一次（2026-10-10）按「首帧打标 + 安全区 88px」修；第二次按量出来的真实几何（14×14 / 间距 23pt / `close.x=9`）重新核对，中间一版去掉了方块 logo，用户又要求放回来 —— 最终 = **保留 logo + 安全区 100px + x 改为系统默认 9**（§4.20），观感仍以用户过目为准。
6. **提权助手路径下的「写前还原点」**（§4.21）：修复前 root 身份写 `proxy_prev.json` 一律 ENOENT（已用普通用户身份在旧二进制上复现，逐字命中用户的 `[E0000]`）；修复后**必须在真正走助手的路径上验证一次**（GUI 里切换带代理层的方案），并确认 root 的 appdata 里真的出现了这份还原点：`sudo ls -l "/var/root/Library/Application Support/SuNet/proxy_prev.json"`。
   ✅ 2026-10-11 已在**助手路径**上验证：直接以控制台用户身份连 `/var/run/sunet-helper.sock` 发 `proxy_write` → `proxy_restore`（见 §6.5），root 身份落盘无 ENOENT，写入与还原都成功；GUI 点击那条路径仍未实跑。

**本机验证边界**：2026-10-10 起开发机就是 **macOS 27.0.1 / Apple Silicon** ⇒ macOS 侧**现在能本地验证**：`cargo test` 107 项（2026-10-21）、`npm run tauri -- build` 出 `.app` / `.dmg`、回读可以直接看 `scutil --proxy`（不必依赖截图，见 §4.20 的离屏量法）。反过来 **Windows 侧只能靠 CI**（本机既跑不了 Windows 那份 `cargo test`，也没法在 Windows 上冒烟）。历史注（Intel iMac、无 `cc`）：`cargo check --target aarch64-apple-darwin` 曾死在 `objc2-exception-helper` 的 build script（`failed to find tool "cc"`），那时只能由 CI 回答「macOS 能不能编译」（CI 当年答：能编译、59 项单测、dmg 能出，见 §5.1）。

**Mac 实测清单（拿到 mac 后按顺序跑）**
1. `npm ci` → `npm run tauri -- build -- --target aarch64-apple-darwin --bundles dmg`（Intel 机器换 `x86_64-apple-darwin`）→ 装 dmg（首次要在「系统设置 → 隐私与安全性」放行）。
2. `cd src-tauri && cargo test` → 预期 **107 项**（2026-10-21 本机实测；Windows 专属测试不参与编译）。
3. 启动三态冒烟：裸启 / `--minimized` / `--panel`；日志无 error；托盘菜单与 ⌘ 组合热键可用。
4. hosts：写入 → `cat /etc/hosts` 看托管区块 → 还原 → 区块消失；`ls -l /etc/hosts` 应为 `root wheel` `0644`。
5. 代理：HTTP / HTTPS / SOCKS 各填一个落点后开启，用 `scutil --proxy` 核对 `HTTPEnable` / `HTTPSEnable` / `SOCKSEnable` 与端口逐项对上（**留空的协议必须是 0**）；关闭后回到原值（逐协议还原点 `proxy_prev.json`）。顺手验证 §4.21：走**助手**（GUI 切换）时提权身份也要能落盘 —— `sudo ls -l "/var/root/Library/Application Support/SuNet/proxy_prev.json"` 应存在（用户身份跑复现命令则是 `~/Library/Application Support/SuNet/proxy_prev.json`）。
6. DNS：`networksetup -getdnsservers Wi-Fi` 前后对比；切"自动(DHCP)"后应落回 `aren't any DNS Servers`；刷缓存无报错。
7. 提权助手：`sudo /Applications/SuNet.app/Contents/MacOS/SuNet --helper-install` → `--helper-status`；之后写 hosts **不该**再弹授权框。
   **升级 app 后助手仍是旧二进制**（`helper/install.rs` 拷贝的是安装当时的 exe，而载荷语义随版本走），更新办法一条命令、一次密码：
   `osascript -e 'do shell script "/Applications/SuNet.app/Contents/MacOS/SuNet --helper-install" with administrator privileges'`
   （UI 在「已安装且运行中」时只给「卸载」，走界面要授权两次）。核对两者是否同一份：
   `shasum -a256 /Library/PrivilegedHelperTools/com.sunet.helper /Applications/SuNet.app/Contents/MacOS/SuNet`。
8. 无助手路径：`--helper-uninstall` 后再写 hosts，应弹一次系统授权框；**取消**时应报 E1001 且配置回到操作前。
9. 外观：无残留 Windows 标题栏、无重复的最小化/关闭按钮、交通灯不被顶栏内容压住、快捷面板贴边正常；macOS 顶栏**保留方块 logo**（§4.20），品牌方块距三灯右缘 ≥31pt（`.topbar` 左内边距 100px）。托盘侧另看两点：菜单栏图标是**模板图**（浅色 / 深色菜单栏下都该看得清，不再是糊在上面的一坨）；快捷面板弹出后应**水平居中于菜单栏图标**、贴着菜单栏下沿（而不是跑到屏幕右下角或跟着鼠标飘），主窗口 / 热键唤出也应贴图标（§6.4「托盘 / 快捷面板」行）。
10. 自启：开关各一次，检查 `~/Library/LaunchAgents/com.sunet.desktop.autostart.plist` 与 `launchctl list | grep sunet`。

---

## 6.5 macOS 三协议代理：真机验证记录（2026-10-11）

**方法**：不必点 GUI —— 以控制台用户身份直连常驻助手 socket 就能走**真实 root 提权路径**（`helper/client.rs` 的线上格式：一行 JSON `{"task":"...","payload":{...}}\n`，回一行 `TaskOutput`；`daemon.rs` 用 `LOCAL_PEERCRED` 放行 root / console 用户）。脚本与逐字输出留在 `/tmp/sunet-verify/`。系统原配置是真实公司代理（HTTP `10.0.0.10:20173` + SOCKS `10.0.0.10:20172`、HTTPS 关但预填同地址、Thunderbolt Bridge 另有一条关着的预填 PAC URL），每轮写入后立即还原并与写入前的逐服务快照 `diff`。

**通过项**
1. 三协议同时写入三个不同落点（HTTP 18080 / HTTPS 18443 / SOCKS 18108）→ `scutil --proxy` 里 `HTTPEnable/HTTPSEnable/SOCKSEnable` 全为 1 且端口逐项对上；`networksetup -get{web,secureweb,socksfirewall}proxy` 逐服务一致（Wi-Fi 与 Thunderbolt Bridge 两个服务都写了）。
2. 只填 HTTP、HTTPS/SOCKS 传 `null` → 两者 `HTTPSEnable:0` / `SOCKSEnable:0`（留空即关闭，不会误开）。
3. 还原：HTTP / SOCKS / 例外列表 / PAC / 服务逐项回到写入前的值（用**新留**的还原点时 diff 完全一致）。
4. 手动写入不动 PAC（与 Windows 同语义）：Thunderbolt Bridge 上那条关着的预填 PAC URL 写入前后原样保留。
5. `§4.21` 的 ENOENT 修复在 root 身份下成立：写还原点、读还原点都成功。

**实测踩出的三个问题（按严重度）**
1. 🔴 **陈旧还原点会胜出**：`system_proxy.rs::snapshot_services` 的策略是「`proxy_prev.json` 已存在就不再留」（本意：接管期间重复写，不把还原点覆盖成接管后的状态）。实测第一轮「写入 → 还原」用的是**上一次会话**遗留的全关还原点，结果把用户原本开着的公司代理整个关掉（开关全关、server 停在测试地址上）。该策略依赖 app 层保证「只有接管期间才留文件」；一旦 app 崩溃/被杀，或有人绕过 app 直接调 helper，还原就会错到很久以前的状态。建议：还原点带时间戳/会话标识，超期或与当前状态差异过大时拒绝套用并降级为「按传入 state 还原」。
2. 🟡 **关闭状态的协议不回写地址**：`write_protocol` 对 `want.enable=false` 的协议只 `set_*proxystate off`，不回写 server。于是「关着但预填了地址」的 HTTPS（本机实测场景：`Enabled: No` + `Server: 10.0.0.10:20173`）在被写过一次后再还原，地址残留成写入时的测试地址。生效行为无变化（开关是 off），但用户的预填值丢了。建议：还原点里带 server 时，关闭协议前先把 server 写回去再关（`set_*proxy` 会顺带打开，需紧跟一次 off）。
3. 🟢 **装机助手与 app 不是同一份构建**：`shasum -a256` 显示 `/Library/PrivilegedHelperTools/com.sunet.helper`（Oct 10 23:43，6103952 B）≠ `/Applications/SuNet.app/Contents/MacOS/SuNet`（Oct 11 13:55，6103968 B，v0.0.2）；即助手装于三协议提交（`19df502`，Oct 11 13:41）之前。**但它实测能正确处理 `https`/`socks` 载荷**（第 1 条验证即由它执行），推测装的是当时未提交的开发构建。按 §6.4 第 7 条重装一次即可让两者一致。

**副作用说明**：验证期间系统代理被临时改写（含一次未按预期还原、由手工 `networksetup` 命令补回），结束后已与写入前快照逐项 `diff` 一致；`scutil --proxy` 多出 `ProxyAutoConfigEnable:0` / `ProxyAutoDiscoveryEnable:0` 两个显式 0（语义与基线相同）。

**仍未验证**：GUI 点击路径、`osascript` 回退路径、WPAD 自动发现（`-setproxyautodiscovery` 目前不在读/清/还原覆盖范围内）。

**2026-10-21 复验（`fix/proxy-switch-stability` 支线）**：本机安装的助手仍是 2026-10-10 的旧二进制（未随 app 更新），因此只验证了旧助手路径：`proxy_write` 仍能写入；但发现 root 身份把 `proxy_prev.json` 落在了 **`/tmp/Library/Application Support/SuNet/proxy_prev.json`**（`HOME` 缺失时旧代码的 `/tmp` 兜底，实测文件存在、属主 root）——这正是 §4.21 里「也可能没有 `HOME`」那一支。代码已改用 `getpwuid_r` 取真实家目录；旧文件不会自动迁移，可手工删除。验证期间系统代理被临时改写，结束后已按预先抓取的逐服务快照用 `networksetup` 恢复，`before/after` 文本 `diff` 完全一致。新平台逻辑（`proxy_last_applied.json`、陈旧还原点重写、PAC 解析、写入顺序）均只经过单测，**尚未在换上新助手二进制后走 socket 复验** —— 重装助手见 §6.4 第 7 条。

---

## 7. 约定（写代码时请遵守）

- **注释写"为什么"**，用中文。读代码的人需要知道"这里为什么不那么做"，不是"这行在赋值"。
- **错误必须有码**：新增错误先加到 `error.rs`（常量 + `text()` 中文文案 + 需要时 `exit_code()` 映射），再在业务里 `AppError::coded(EXXXX).with_detail(...)`。前端靠 `code` 做分支，别只靠 message。
- **日志 target** 沿用：`hosts` / `proxy` / `dns` / `ipc` / `elevation` / `task` / `tray` / `panel` / `subscribe` / `recovery` / `exit` / `boot`。
- **配置新增字段一律 `#[serde(default)]`**，并在 `migrate.rs` 里为老版本补默认；**禁止删除用户数据**（迁移只增不减）。
- **前端颜色只准用 `tokens.css` 的变量**；间距用 `--sp-*`，圆角用 `--r-*`。写死十六进制 = 深色模式下必然出问题。
- **面板与主窗口共用** `api.ts / ui.ts / theme.ts / icons.ts / tokens.css`，但**外壳各自独立**。
- 改动 hosts / 事务 / 提权三者任一，**必须**跑 `cargo test` 并补一条单测。
- **平台分叉原则**：能共用就共用（`ipc.rs` / `hosts_file.rs` / `apply.rs` / `cmd/*`），平台差异收敛到 `os/<plat>/*` 与 `proxy_ops.rs` 这类小函数（`proxy_write_needs_root()` / `flush_needs_root()` / `privilege::detect()`）。**前端不许自己判断平台**——一律走 `src/platform.ts`，样式则用 `<html data-os>` + CSS。
- 提交前自检：`cargo fmt --check` + `cargo test --locked` + `npm run test:py` + `npm run check` + `npm test` + `npm run build`；涉及 UI 再跑 `npm run test:ui` 并截图看一眼。真实系统写入另走启动冒烟与 §6.1 清单。

---

## 8. 常用改动 recipe

**加一个 Tauri 命令**
1. `cmd/<域>.rs` 写函数，标 `#[tauri::command]`，参数用 snake_case（前端传 camelCase，Tauri 自动转换）。
2. `main.rs` 的 `generate_handler![]` 里加一行。
3. `src/api.ts` 加类型化封装（`call<T>("命令名", { 参数 })`）——**前端只通过 api.ts 调命令**。
4. 需要提权就内部走 `elevation::run_elevated("task_name", payload, timeout)`，并在 `task_runner.rs` 的 `KNOWN_TASKS` 与 `execute()` 函数表里登记。

**加一个内置 DNS 预设**
在 `os/dns_presets.rs` 的 `P` 数组加一项（`id` 唯一、`region`、`v4`/`v6` 成对、可选 `doh`/`dot`）。
单测 `all_addresses_parse` / `preset_ids_unique` 会自动校验地址合法性与 id 唯一性。

**加一个设置项**
`config.rs::Settings` 加字段（带默认）→ `src/settings.ts` 加控件 → 需要立即生效就在 `settings_save` 里处理（如日志级别）→ 记到 README 的偏差表（如果与设计文档不同）。

**改快捷面板布局**
只动 `src/quick.ts`（渲染 + 绑定）与 `app.css` 的 `.flyout-* / .tile*` 段。保持"瓦片 + 内联确认条"的语言，
不要引入主窗口的 `.card` / `.tabs` / `.field-grid`。改完用 §5.4 探针确认 `tiles/chips` 数量，并截图。

**改 macOS 平台层**
1. 先确定改动属于哪一层：读/写系统状态 → `os/macos/*`；"要不要提权" → `proxy_ops.rs` / `flush_needs_root()`；任务形状 → `task_runner.rs` 的 `KNOWN_TASKS` + `execute()` 分支。
2. 外部命令一律 `Command::new(绝对路径).args([...])` 直传（服务名含空格，别拼 shell）；要 root 的写操作走提权任务。
3. 写完必须**回读校验**（`set` 里做完 `networksetup` 再 `read_dns` 对比，不一致报 `E4001` / `E4003`）。
4. 本地只能验语法（`rustfmt --check`）与 Windows 不回归；**真正的编译与验证在 CI 的 `macos-latest`**。
5. 真机验证按 §6.4 的实测清单走，改完把结论补回 §6.4 与 §5.1。

**接入真机提权测试**
把 `SuNet.exe` 复制到 `C:\Program Files\SuNet\`（避免从 `\\?\` 或用户目录启动），
用**标准用户**账户登录，点主窗口「三层总览 → hosts → 写入」，观察：UAC 出现 → 授权 → 日志 `提权任务 hosts_apply：退出码 0` → hosts 文件回读一致。

---

## 9. 2026-12-30 ~ 2026-12-31 接力快照（Clash / 内置 Mihomo / GFWList / UI 升级）

> 本节记录 `fd30b78`（`v0.0.9`）之后尚未提交到 Git 的全部改动、已验证基线、踩坑根因与下一步待办，供新会话 / 其他 agent 直接接力。

### 9.1 仓库与产物状态

- **分支与基线提交**：`main` @ `fd30b78`（`chore(release): v0.0.9（NAS 远端代理优化 + 修复 Release 复用标签 404）`）。
- **未提交状态**：`32` 个已跟踪文件修改（`+4079 / -283`），外加下列新增未跟踪文件/目录；**未执行 `git commit` / `git push`（未经用户明确要求不要提交或推送）**。
  - 新增后端：`src-tauri/src/clash/{mod,controller,gfwlist,manager,overrides,pac_server,secrets,subscription,supervisor,trace,watcher}.rs`、`src-tauri/src/cmd/clash.rs`
  - 新增打包/脚本：`src-tauri/nsis/hooks.nsh`、`scripts/fetch-mihomo.mjs`
  - 新增前端/测试：`src/tabs/clash.ts`、`src/components/cmd-palette.ts`、`src/proxy-env.ts`、`tests/proxy-env.test.mjs`
  - 修改核心文件：`.github/workflows/release.yml`、`.gitignore`、`index.html`、`src-tauri/tauri.conf.json`、`src-tauri/src/{apply,config,error,main,migrate,netopt,paths,probe,state,task_runner,tray,util}.rs`、`src-tauri/src/cmd/{mod,proxy,system}.rs`、`src-tauri/src/os/{macos/system_proxy,windows/system_proxy,windows/winapi}.rs`、`src/{api,icons,main,quick,settings,theme}.ts`、`src/{app,tokens}.css`、`src/tabs/hosts.ts`、`tests/ui/smoke.test.mjs`
- **内置 Mihomo sidecar**（已加入 `.gitignore`，CI 由 `node scripts/fetch-mihomo.mjs ${{ matrix.target }}` 拉取）：
  - `src-tauri/binaries/mihomo-x86_64-pc-windows-msvc.exe`（`67,561,984` B，`v1.19.36`）
  - 对应 `mihomo-x86_64-pc-windows-msvc.exe.meta.json`：`archiveSha256 = db4f54de11ebc2e8dcfeb1fe5bee722a4cdcafe66c5f79fc652a55ad98911609`，`binarySha256 = b52a72e207ada0074425e75e7bdf8c0cfdf30d5db507a6d9bc52acd7efa1a74b`
  - `scripts/fetch-mihomo.mjs` 下载回退链：`fetch → curl（支持 HTTPS_PROXY/HTTP_PROXY）→ gh release download`，严格校验压缩包 SHA-256。
- **最新本地安装包**（`2026-12-30 22:26` 构建完成，`makensis` 与 WiX 零错误）：
  - NSIS：`src-tauri/target/release/bundle/nsis/SuNet_0.0.9_x64-setup.exe`（`20,372,945` B / `19.43 MiB`）
  - MSI：`src-tauri/target/release/bundle/msi/SuNet_0.0.9_x64_en-US.msi`（`28,471,296` B / `27.15 MiB`）
  - （目录内另有历史 `0.0.7`、`0.0.8` 产物，非本次构建）

### 9.2 本轮已落地能力地图

1. **Clash / Mihomo 控制中心（NAS 远端 + 本机内置双引擎）**
   - `controller.rs`：并发 `/version`、`/configs`、`/proxies`（`std::thread::scope`）；`AllNodes` 虚拟汇总组「全部服务器」；Proxy/Rule Providers 查询与一键更新（`PUT /providers/{proxies|rules}/{name}`）；`secrets.rs` 仅存系统凭据库（Credential Manager / Keychain），绝不落盘明文。
   - `supervisor.rs`：自动发现主程序同级内置 `mihomo[.exe]`（缓存 `path / sha256 / version`）；启动前执行 `-t` 预校验；支持端口冲突自动避让、`enable_ipv6` / `allow_lan` / `sniffer_enabled` / `unified_delay` / `TUN`（按需提权 + SHA-256 校验）/ `dns_leak_guard`；Windows 下通过 `job_guard` 绑定 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`。
   - `subscription.rs`：去除 UTF-8 BOM、Base64 YAML 解码、同时解析 flow 与 block 写法节点、自动合成「自动选择」（`url-test`）/「全部服务器」（`select`）/「节点选择」、自动改写附加规则中不存在的目标组名、**自动保留订阅自带 `dns:`（含 `proxy-server-nameserver`）**、**自动对齐 0/2/4 空格列表缩进**、**过滤机场状态提示假节点**。
   - `overrides.rs`：置顶直连域名、自定义分流规则、6 组一键分类规则包（AI 核心服务 / 国际流媒体 / 开发者加速 / 通讯与社交 / 常见广告拦截 / 国内常用直连）、自定义策略组（支持 `|` 关键词筛选与 `dialer_proxy` 二级中转参考）、保存并热重载内核。
   - `gfwlist.rs` + `pac_server.rs`：零依赖 Base64/AutoProxy 解析器与 O(标签深度) 哈希表 PAC 生成器，仅监听 `127.0.0.1:0/sunet-gfwlist.pac`；支持「混合端口 / 规则端口 / GFWList 分流（PAC）」三模式切换与一键导出 YAML。
   - `trace.rs` + `watcher.rs`：四层域名透视（hosts → 系统 DNS → 系统代理/绕过 → Clash 规则与出口节点）+ 一键纠偏；后台轻量 TCP 探活防抖告警（本机 `Local` 实例离线不弹「NAS 离线」误报）+ 定期自动优选。
   - 前端 `src/tabs/clash.ts`：极简一键粘贴导入订阅、7 张代理快捷工具箱卡片（PowerShell / Bash / CMD / Git / npm / pip / curl）、双线 SVG 流量波形图、乐观切换、地区筛选胶囊与延迟分布统计、2 秒连接自动刷新并点击直达四层诊断；`src/components/cmd-palette.ts` 全局 `Ctrl/Cmd+K` 命令面板支持直达节点与域名诊断。
2. **Clash 模块总开关与跨表面门控**
   - `ClashConfig.enabled: Option<bool>`：新装默认 `Some(false)`，旧配置缺失该字段时反序列化为 `None` 并按 `!instances.is_empty()` 推断。
   - `cmd/system.rs` 暴露 `clash_module_enabled` 与 `clash_enabled`（模块启用且存在实例）。
   - **未启用时**：`src/quick.ts`（快捷小窗）不渲染 Clash 卡片、不拉 `clashOverview`、不订阅 `/traffic`；`tray.rs` 不显示 Clash 摘要；`main.ts` 底栏 `#status-clash` 与命令面板 Clash 项均隐藏；`auto_start_builtin_core` 与 `watcher.rs` 不启动/不探活。
   - 停用（`clash_set_module_enabled(false)`）保留全部实例、订阅与覆写配置，并停止内置内核与 SuNet 回环 PAC。
3. **整体 UI 升级与文案清理**
   - `src/tokens.css` / `src/app.css` / `src/theme.ts` / `src/settings.ts`：Material You 色调表面层次、连续圆角、胶囊导航标签页与分段控制器；默认强调色 **晴空蓝**，支持 5 套动态强调色板（晴空蓝 / 琥珀金 / 翡翠绿 / 星云紫 / 珊瑚粉），`localStorage` 持久化并经 `storage` 事件跨窗口同步。
   - `.cl-scope` 统一 Clash 工具栏按钮高度 `28px` / 分段子项 `22px`（Playwright 断言锁定）。
   - **已彻底清理** `src/`、`src-tauri/src/`、`tests/` 内所有 `FlClash` / `flclash.is/tools` / `ClashMate` 字样。
4. **Clash ↔ 原系统代理一键切换**
   - Clash 接管系统代理前自动保存非 Clash 的原有系统代理至 `ClashConfig.pre_clash_proxy`（切换 Clash 内部分流模式不覆盖原快照）。
   - `cmd/clash.rs` 新增 `clash_restore_prev_proxy`；Clash 顶栏新增 **「恢复原代理」**、快捷小窗新增 **「原代理」**（无快照时回退重放已启用代理的当前方案）。

### 9.3 已修复的关键 Bug 与根因（后续改动切勿回退）

| 症状 | 根因 | 修复位置与机制 |
|---|---|---|
| 覆盖安装提示 `mihomo.exe` 正在使用 | 子进程未绑定回收机制，且 NSIS 安装前未结束旧进程 | `supervisor.rs::job_guard`（Windows `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`）+ `nsis/hooks.nsh`（`PREINSTALL`/`PREUNINSTALL` 仅按 `$INSTDIR` 绝对路径前缀结束 `SuNet.exe`/`mihomo.exe`，绝不误杀其他代理软件内核，并等待最多 3s 句柄释放）+ `main.rs` 退出调 `stop_if_child()` |
| 重装后 UI 一直显示「mihomo 未启动」 | `src/main.ts` 缺失 `sunet://refresh` 监听；`auto_start_builtin_core` 未发 `sunet://clash-health`；离线卡片误显示 NAS 文案 | `main.ts` 补齐 `sunet://refresh` 监听；`cmd/clash.rs` 统一 `emit_clash_health`（`starting → online/offline`）；`clash.ts` 的 `updateClash` 在任意状态跃迁时重绘，本机离线显示专属启动卡片 |
| 内置 Mihomo 启动报 `yaml: line 213: did not find expected '-' indicator` 且无法查看节点 | 真实订阅（如 `XSUS`，76 节点 / 9550 规则）`rules:` 用 **4 空格缩进**，运行时合成固定注入 **2 空格** | `subscription.rs::scan_rules_indent()` 自动对齐 0/2/4 空格缩进；已用内置 `mihomo -t` 实测该真实订阅 **20ms 通过** |
| 旧版升级后 `启用模块` 未自动勾选 | `ClashConfig` struct 级 `#[serde(default)]` 在缺失 `enabled` 时调用 `ClashConfig::default()` 的 `Some(false)` | 字段级 `#[serde(default = "option_none")]`；新装 `Some(false)`，旧配置缺失为 `None` → 推断 `true` |
| 全部节点 503/504 且联动代理报 `E3001` | `dns_leak_guard` 抹掉订阅自带 `dns:`（含 `proxy-server-nameserver`），并注入国内易被阻断的 `1.1.1.1` / `dns.google` DoH `fallback`；机场提示假节点排在首位；本机回环握手超时 800ms 过短 | `subscription.rs` 优先保留订阅自带 `dns:`（仅同步 `ipv6`），缺失时才合成国内 DoH + `proxy-server-nameserver`（无海外 fallback）；`is_info_banner_node()` 过滤「剩余流量/距离下次重置/套餐到期」等假节点；`probe.rs` 在 TCP 连通后给予上游握手至少 `2.5s`（dead port 仍 800ms 快速失败）。实测 `🇭🇰 香港 01` = 239ms、`🇯🇵 日本 01` = 299ms、`curl example.com` = 200 OK |
| 取消 Clash 联动报错 `[E3002]`/`[E3004]`，随后切回 `Speed` 失败 | `apply.rs::prepare_proxy()` 在关闭代理时调用 `ManualProxy::off()` 丢弃了 `disable_pac`，导致 SuNet 本地回环 `AutoConfigURL` 残留；`Speed` 切换与 `proxy_set` 未自动清理自身 PAC 且 `proxy_snapshot` 被回环 PAC 污染 | `apply.rs`（开/关双分支）与 `cmd/proxy.rs`、`clash_core_stop` 自动停止并清除 SuNet 自身回环 PAC（严格限定 `pac_server::is_sunet_pac_url`，绝不动第三方 VPN PAC）；`ensure_proxy_snapshot` 与关闭分支跳过 SuNet 回环 PAC |
| 其他小缺陷 | `updateClash` 吞掉折叠/切子视图点击；错误弹窗 `[E8005] [E8005]` 重复前缀；`settings.ts` 热键为空时 `.split` 抛异常 | `clash.ts` 渲染指纹 + `needsFullRender`；`api.ts::errText` 去重；`settings.ts::renderKeys` 空值保护 |

### 9.4 硬性约束与安全边界（接力必读）

- **CSP 严格不变**：`connect-src ipc: http://ipc.localhost`，所有外部 HTTP/流请求必须在 Rust 端（Controller 客户端显式 `.no_proxy()`）执行。
- **零新增 Cargo 依赖**：目前所有新增模块（Base64/AutoProxy/YAML 轻量扫描/PAC HTTP 服务/Job Object）均为零依赖实现。
- **Secret 隔离**：绝不把 Clash Secret 写入 `config.json`、前端回传或日志；订阅 URL 查询参数必须经 `logging::redact_url` 脱敏。
- **不误伤用户环境**：
  - 安装/卸载绝不结束 `$INSTDIR` 之外的 `mihomo.exe`。
  - 清除 PAC 仅在 `pac_server::is_sunet_pac_url(url)` 为真时执行，第三方 VPN PAC 仍走 `E3005` 明确确认。
  - 用户本机环境目前使用 LAN NAS 代理（`Speed` 方案：`10.0.0.10:20173` / SOCKS `20172`）；另用户本机 `%AppData%\SuNet\config.json` 中 `clash.core.auto_start` 保存为 `false`（如需开机自启内置内核需由用户在 UI 勾选或显式改配置）。
- **样式与安全**：`src/app.css` 只引用 `src/tokens.css` 变量；动态 HTML 一律 `ui.esc(...)`；`npm run test:ui` 强制校验 900×640 与 760×540 无溢出、以及 `.cl-scope` 按钮高度 `28px` / `22px`。
- **Git 纪律**：未经用户明确要求，不要执行 `git commit`、`git tag` 或 `git push`。

### 9.5 最新已验证基线

- `cargo test --manifest-path src-tauri/Cargo.toml -- --test-threads=4`：**177 passed, 0 failed**（5 个既有 `dead_code` 警告：`netopt.rs` 2 个、`probe.rs` 3 个；无新增警告）
- `npm run check`（`tsc --noEmit`）：**0 错误**
- `npm test`：**12 passed, 0 failed**
- `npm run build`：`vite build` **638ms 通过**
- `npm run test:ui`（Playwright Edge headless）：**29 passed, 0 failed**
- `npm run tauri build -- --bundles nsis,msi`：**成功（5m 08s）**，`release` 构建 7 个既有 `dead_code` 警告，无错误
- 真实订阅实测：`mihomo-x86_64-pc-windows-msvc.exe -t` 对 `XSUS`（76 节点 / 9550 规则）**20ms 通过**
- `hooks.nsh` PowerShell 路径筛选命令实测：`EXIT=0`，无报错，仅命中 `C:\Program Files\SuNet\SuNet.exe`

### 9.6 建议的下一步 / 未验证项

1. **真机全链路回归（Windows）**：覆盖安装最新 `SuNet_0.0.9_x64-setup.exe` 后，实测：
   - 升级时无 `mihomo.exe` 文件锁报错；
   - 启动内置 Mihomo → 策略组看到真实延迟（默认不再是「剩余流量」假节点）→ 联动系统代理（混合端口 / 规则端口 / GFWList 分流）→ 点 **「恢复原代理」** 回到 `10.0.0.10:20173` → 再切 `Speed` / `默认 · 直连` 均无 `E3002`/`E3004`/`E3005`；
   - 停用「启用 Clash 模块」后验证快捷小窗、托盘 tooltip、底栏均完全隐藏 Clash 信息。
2. **可选优化（待用户提出再做）**：
   - 在已有订阅自带的 `proxy-groups:`（非 SuNet 合成组）里，是否需要提供「隐藏机场提示假节点（剩余流量/到期）」的展示过滤开关（当前仅在合成组中过滤，原订阅组内仍保留以免破坏原始配置）。
   - `config.json` 若用户期望打开软件即启动内置 Mihomo，提示其在「订阅与内核」勾选 **「打开软件自动启动」** 并保存。
   - **macOS 交叉/CI 验证**：本地为 Windows，`.github/workflows/release.yml` 已加入 `node scripts/fetch-mihomo.mjs ${{ matrix.target }}` 步骤，尚未在 `macos-latest` 实跑带 sidecar 的打包与 `pac_server` / `set_pac_url` 真机验证；发版前建议先确认 macOS `mihomo` 权限（`chmod +x`）与 `scripts/fetch-mihomo.mjs` 校验。
   - **发版收尾**（仅在用户明确要求提交/发版时执行）：先跑 `cargo fmt --check` + `npm run test:py`，决定是否 bump 版本号（如 `v0.0.10` 或 `v0.1.0`）并同步 `package.json` / `package-lock.json` / `src-tauri/tauri.conf.json` / `src-tauri/Cargo.toml`、`CHANGELOG.md`、`README.md`，再提交打 tag 触发 Release Workflow。
   - 另：`src-tauri/src/netopt.rs` 与 `src-tauri/src/probe.rs` 存在既有 `dead_code` 警告（非本轮引入），可按需清理但勿混入无关功能提交。

### 9.7 2026-12-31 晚 macOS 补完（本机 macOS arm64）

- 新增 `proxy_ops::set_pac_url(url: Option<&str>)` 与提权任务 `proxy_pac_set`：macOS 的 `networksetup -setautoproxyurl` 需要 root，原先 GUI 进程直接调用会失败（GFWList PAC 分流在 macOS 不可用）。`task_runner::KNOWN_TASKS` 加白名单项，入参只接受 `pac_server::is_sunet_pac_url` 的回环 PAC 地址或 null（其它 E1004）；4 处调用改为 `proxy_ops::set_pac_url`（`clash/manager.rs`、`cmd/clash.rs` ×2、`main.rs`）。Windows 仍进程内写注册表。
- 验证：`cargo test --locked` **190 passed / 0 failed**（原 189 + 新增 `proxy_pac_set_rejects_arbitrary_url`）；`npm run check` 0 错误；`npm test` 12 passed；`npm run test:ui` 29 passed；`npm run tauri -- build --target aarch64-apple-darwin --bundles dmg` 成功（2m25s）→ `src-tauri/target/aarch64-apple-darwin/release/bundle/dmg/SuNet_0.0.9_aarch64.dmg`（24.65 MiB，ad-hoc 签名），挂载确认包内 `Contents/MacOS/SuNet`（7.37 MB）与 `Contents/MacOS/mihomo`（62.3 MB）齐全。
- 坑：`npm run tauri -- build -- --target ...` 会把 `--` 传给 cargo 报 `unexpected argument '--bundles'`；正确写法是 `npm run tauri -- build --target aarch64-apple-darwin --bundles dmg`。
- 仍未做：macOS 上提权弹窗（osascript / helper）与 PAC 生效的真机交互实测（需人工点击）。

---

## 10. 2027-01-01 接力快照（Clash 策略组体验 / 并发测速 / 规则速查 / 连接页实时速率）

> 本节记录 `373e2b4`（`v0.1.0`，2026-12-31）之后尚未提交到 Git 的全部改动、验证基线与待办，供新会话 / 其他 agent 直接接力。§9 保留 2026-12-30 ~ 12-31 的历史快照。

### 10.1 仓库与产物状态

- **分支与基线提交**：`main` @ `373e2b4`（`fix(ci): macOS Intel job 迁移到 macos-15-intel 专用池`）；`package.json` / `src-tauri/tauri.conf.json` / `Cargo.toml` 版本均为 `0.1.0`。
- **未提交状态**：`19` 个已跟踪文件修改 + `4` 个未跟踪文件；**未执行 `git commit` / `git tag` / `git push`（未经用户明确要求不要提交或推送）**。
  - 新增：`src-tauri/src/clash/rule_match.rs`、`src/clash-live.ts`、`tests/clash-live.test.mjs`；工作区另有未跟踪的 `src/workbench.css`（本轮未改动）。
  - 修改后端：`src-tauri/src/clash/{controller,manager,mod,trace}.rs`、`src-tauri/src/cmd/clash.rs`、`src-tauri/src/{config,main}.rs`。
  - 修改前端：`src/tabs/clash.ts`、`src/tabs/proxy.ts`、`src/main.ts`、`src/api.ts`、`src/proxy-env.ts`、`src/settings.ts`、`src/theme.ts`、`src/app.css`、`src/tokens.css`、`index.html`、`quick.html`。
  - 修改测试：`tests/ui/smoke.test.mjs`。
- **最新本地安装包**（`2027-01-01 10:38` 构建完成，WiX 与 `makensis` 零错误）：
  - NSIS：`src-tauri/target/release/bundle/nsis/SuNet_0.1.0_x64-setup.exe`（`20,394,145` B / `19.45 MiB`）
  - MSI：`src-tauri/target/release/bundle/msi/SuNet_0.1.0_x64_en-US.msi`（`28,504,064` B / `27.18 MiB`）
  - 主程序：`src-tauri/target/release/SuNet.exe`（`8,054,784` B）。目录内尚有当日 09:58 的旧 `0.1.0` 产物，已被本次覆盖。
  - 内置 sidecar：`src-tauri/binaries/mihomo-x86_64-pc-windows-msvc.exe`（`67,561,984` B，`v1.19.36`，见 §9.1）。

### 10.2 本轮落地能力地图

1. **策略组置顶、折叠与分组测速**
   - 组头「☆ 置顶 / ★ 已置顶」与节点星标，复用既有命令 `clash_pin_group` / `clash_pin_node` 持久化到实例配置；置顶组排在前面。
   - 点击组标题或折叠箭头收起/展开组内节点；顺手修掉原 CSS 只有箭头旋转、没有真正隐藏 `.cl-nodes` 的问题（新增 `.cl-group.collapsed .cl-nodes { display:none; }`）。
   - 组测速与「全部测速」统一走新增 `clash_test_nodes`，按 `clash_get_probe_config.concurrency`（默认 16，`clamp(1,32)`）逐节点并发测延迟，不再按整组串行等待、不阻塞 UI。
2. **测速实时推送与局部 DOM 更新**
   - 后端测速结果经节流器以 `sunet://clash-delay-batch` 分批推给前端（约 `120ms` 一批 + 结束尾批）；`src/main.ts` 监听并按 `activeTab === "clash"` 调 `applyClashDelayBatch`，界面边测边刷新延迟、徽标与汇总，并弹出完成摘要（如「2/3 个节点可用」）。
   - `src/tabs/clash.ts` 用一次性事件委托（`#cl-groups-wrap` / `#cl-region-wrap` / `#cl-providers-wrap`）＋ `filterGroupsDomInPlace` 原地更新节点：搜索、清空、折叠、置顶、隐藏超时、地区胶囊、排序、组测速全程不重建节点 DOM，输入框焦点、光标位置与已有节点元素引用保持不变。
3. **延迟历史、抖动与「稳定优选」**
   - `controller.rs` 解析 mihomo `/proxies` 的 `history` 数组为 `ProxyNodeView.history_ms`，**保留超时 `0` 值**（供丢包率与稳定分使用）；新增单测 `parses_history_ms_for_groups_and_virtual_all_group`。前端测速时也把新样本追加到本地历史。
   - `src/proxy-env.ts` 的 `computeHistoryStats` / `stableNodeScore` 计算均值、标准差抖动（`±ms`）、样本数与超时丢包率；节点徽标与组头显示抖动（悬停查看均值/抖动/样本数/丢包率）；排序新增「稳定优选」，综合均值、抖动与超时惩罚，偶发抖动可容忍、高丢包受罚。
4. **规则速查（离线）**
   - `src-tauri/src/clash/rule_match.rs` + `clash_match_rule` 命令：按当前配置规则列表自上而下在本地模拟匹配，**不代发任何网络请求**；支持域名 / URL（解析端口）/ IP，可选进程名，毫秒级返回 `RuleMatchPreview`。
   - 对命中位置之前无法离线精确展开的规则（GEOSITE / 未展开规则集 / 需 DNS 解析的 IP 规则），逐条列入 `uncertain`，UI 明确提示「内核实际结果可能受这些前置规则影响」，不做虚假保证；结果卡片附「四层实测对照」入口，点击带域名跳「四层诊断」自动实测。
5. **连接页实时速率**
   - 挂载期间每 `1.5s` 轮询 `clash_connections`，`src/clash-live.ts::ConnectionRateTracker` 按连接 id 差分相邻两次字节快照得到上下行速率（B/s → KB/s → MB/s），并按 host / process 聚合。
   - `applyConnDomInPlace` 按连接 id 复用已有 `<tr>` 原地更新数值，不整表重建、不闪屏；关闭连接按钮事件委托只绑一次；切子标签或离开 Clash 页清轮询定时器。

### 10.3 关键实现细节与不能回退的修复

| 点 | 位置与机制 |
|---|---|
| 新增命令 | `clash_test_nodes`、`clash_match_rule` 在 `src-tauri/src/cmd/clash.rs` 标注 `#[tauri::command]`，并注册到 `src-tauri/src/main.rs::generate_handler![]`；前端只经 `src/api.ts` 调用（§3 第 12 条、§8） |
| `sunet://clash-delay-batch` | 仅由 `clash_test_nodes` 的节流器发出；`src/main.ts` 监听后调用 `applyClashDelayBatch`，注意 `activeTab === "clash"` 门控 |
| 超时样本追加 | `computeHistoryStats` 中「上次成功、当前超时」必须追加 `0`；判重用 `raw[raw.length - 1] !== 0`，**不能写 `!raw.includes(0)`**，否则历史里曾出现 0 就永远丢掉新超时 |
| 纯函数拆分 | Node `node --experimental-strip-types` 不能解析 extensionless TS import，且 `tsconfig.json` 未开 `allowImportingTsExtensions` ⇒ 把 `computeHistoryStats` / `stableNodeScore` 放 `src/proxy-env.ts`，`ConnectionRateTracker` 放零外部 import 的 `src/clash-live.ts`，`tests/clash-live.test.mjs` 直接 import `.ts` |
| UI 测试 mock 延迟 | `tests/ui/smoke.test.mjs` 中首屏 60ms 延迟与 `ipcTimeline` 记录必须放在 `invoke` 分发入口最前，不能放在具体命令分支之后（否则早期 `clash_*` mock 提前 return 导致 timeline 为 0）；DOM 引用断言用集合包含而非同下标（搜索会重排顺序但元素引用不变） |
| 样式红线 | 新增 CSS 全部引用 `src/tokens.css` 变量，`git diff` 新增行零硬编码颜色；动态 HTML 继续 `ui.esc(...)`；CSP 与窗口权限（§3 第 9 条）未变 |

### 10.4 最新已验证基线（2027-01-01）

- `npx tsc --noEmit`：**0 错误**
- `npm test`：**15 passed, 0 failed**（新增 `tests/clash-live.test.mjs` 覆盖历史统计、抖动/丢包、稳定分排序与速率差分）
- `npm run test:ui`：**33 passed, 0 failed**（新增 3 项：首屏各接口并发且 `clash_overview` 只调 1 次；搜索/折叠/测速全程 DOM 元素引用不变；规则速查不确定性提示 + 跳四层诊断 + 连接页 1.5s 轮询复用 `<tr>`）
- `cd src-tauri && cargo test`：**184 passed, 0 failed**（5 条既有 `dead_code` 警告，无新增）
- `npm run build`：598ms 通过；`npm run tauri build`：**成功（release 4m29s，8 条既有 `dead_code` 警告：netopt.rs 2 + probe.rs 6）**
- 截图目视核对：`%TEMP%\sunet-clash-groups.png`（置顶/折叠/抖动徽标/完成摘要）与 `%TEMP%\sunet-clash-rules.png`（规则速查命中与黄色不确定性提示）

### 10.5 未验证项与下一步

1. **真机内核联调（Windows）**：安装 `SuNet_0.1.0_x64-setup.exe`，在真实 mihomo 内核上核对 `clash_test_nodes` 并发/节流推送、延迟历史 `history_ms` 解析、规则速查 `uncertain` 提示与内核实际分流是否一致、连接页速率与内核 `/traffic` 是否吻合。当前所有新后端命令与事件仅经过单测与 UI 边界 mock，未做真机端到端实测。
2. **提交前自检**：`cargo fmt --check` + `npm run test:py` 本轮未跑（如需提交或发版补跑）；同时核对 `src/workbench.css` 这一未跟踪文件的归属与用途。
3. **Git 纪律**：未经用户明确要求，不要执行 `git commit`、`git tag` 或 `git push`。

### 10.6 2027-01-01 macOS 支线同步（本机 macOS arm64）

- `src-tauri/src/os/macos/dns_client.rs` 对齐 Windows 侧 TUN 虚拟网卡防护（同款 `is_virtual_tunnel`）：
  - `enumerate()` 的 `default_route_device()` 结果先过滤 `is_virtual_device` —— TUN `auto-route` 后 `route -n get default` 指到 `utun*`，不滤会让所有服务 `has_default_gateway=false`，`pick_in_use` 退化成 `is_physical+is_up` 的平手。
  - `pick_in_use()` 先排除虚拟隧道（`is_virtual_device(guid)` / `is_virtual_tunnel(alias, description)`）；`is_physical` 也排除按名字命中的虚拟隧道服务。
  - 新增 `is_virtual_tunnel()` 与单测 `pick_in_use_skips_virtual_tunnel_services`（`cargo test` 198 → **199 passed**）。
- 验证：`cargo test --locked` 199 passed；`npm run tauri -- build --target aarch64-apple-darwin --bundles dmg` 成功（`SuNet_0.1.0_aarch64.dmg`，24.71 MiB）。
- 仍未做：macOS 真机 TUN 联调（需人工过提权弹窗）。

### 10.7 2027-01-01 Windows：Geo / 内核在线更新可靠性优化（用户反馈「geoip 更新经常无法使用」）

根因与修复（`src-tauri/src/clash/updater.rs`，175 insertions；`src-tauri/src/cmd/clash.rs` 11 处）：

1. **下载源单一且顺序不利**：原 GEO_SPECS 只有 GitHub 直连 + fastly/cdn jsDelivr，国内直连 GitHub Releases 常失败。现扩为 5 源并重排：fastly → testingcf → cdn → gcore jsDelivr → GitHub 直连（四个 jsDelivr 节点 2027-01-01 实测均可达，geoip.metadb 8.6MB 约 2-4s；gh-proxy.com / ghfast.top 实测不可达，未纳入）。
2. **无本地代理兜底**：`update_geo_assets` 与 `download_and_install_core` 新增 `local_proxy: Option<u16>` 参数——直连全失败后，自动经 `http://127.0.0.1:{运行中实例 mixed_port}` 出网重试（cmd 层用 `manager::resolve_instance(&s, None).ok().map(|i| i.mixed_port).filter(|p| *p > 0)` 取值）。内核只要能出网，更新就能成功。
3. **超时过短**：dl_client 总超时 90s → 300s（geoip.metadb 大文件在国内网络易超时）。
4. **无内容合法性校验**：新增 `GEO_MIN_BYTES = 256 * 1024`，下载内容小于下限（疑似镜像错误页 HTML）直接丢弃重试下一源。
5. **Windows 原子替换易被运行中内核锁文件卡死**：`replace_atomic` rename 失败时退化为就地覆写拷贝（`std::fs::copy`）兜底。
6. **错误信息只有最后一个源**：逐源收集错误（`host_of` + `brief_err` 截断 96 字符），失败报告列出每个源的失败原因。

新增单测 `geo_specs_use_multi_source_https_and_host_of_works`；**验证基线：`cargo test --locked` 175 passed（Windows），clippy 对改动文件零告警**（5 条非 dead_code 告警均在 apply.rs / backup.rs / rule_match.rs，属遗留）。未做：真机端到端更新实测（需装包后在真实内核环境点「全部在线更新」）；Git 未提交。
