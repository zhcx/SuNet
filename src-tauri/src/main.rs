// 速网 SuNet · 网络配置切换器
//
// 核心安全边界（设计方案 §1.4.9，任何实现改动不得破坏）：
//   未安装为服务、无常驻提权进程、提权子进程不加载 WebView2
// 分流放在 main() 的第一行 —— 提权子进程不进 Tauri setup、不建托盘、干完就退。

#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

mod apply;
mod backup;
mod clash;
mod cmd;
mod config;
mod critsec;
mod elevation;
mod elevation_task;
mod error;
#[cfg(target_os = "macos")]
mod helper;
mod ipc;
mod logging;
mod migrate;
mod netopt;
mod notify;
mod os;
mod paths;
mod probe;
mod proxy_multi;
mod proxy_ops;
mod state;
mod subscribe;
mod task_runner;
mod tray;
mod txn;
mod util;

use std::sync::Arc;
use tauri::{AppHandle, Manager};
use tauri_plugin_global_shortcut::ShortcutState;

fn main() {
    // ⓪ helper 管理入口（macOS）：安装 / 卸载 / 以守护进程身份运行。
    //    必须排在任务分流之前：这些入口由 launchd 或 osascript 直接调用。
    #[cfg(target_os = "macos")]
    if let Some(code) = helper_entry() {
        std::process::exit(code);
    }
    // ⓪.5 静默提权工作进程（Windows）：由计划任务以最高权限拉起，
    //      读走 ipc 目录里刚写下的载荷、执行、写回结果，做完即退（不常驻）。
    if std::env::args().any(|a| a == "--silent-worker") {
        std::process::exit(elevation_task::worker_main());
    }
    // ① 提权子进程分流（必须在最前面）
    if let Some(args) = task_runner::parse_task_arg() {
        std::process::exit(task_runner::run_and_exit(args));
    }
    run_gui();
}

/// macOS helper 相关命令行入口；返回 `Some(退出码)` 表示已处理完，不再进 GUI
#[cfg(target_os = "macos")]
fn helper_entry() -> Option<i32> {
    let args: Vec<String> = std::env::args().collect();
    let has = |flag: &str| args.iter().any(|a| a == flag);
    if has("--helper-daemon") {
        return Some(helper::daemon::daemon_main());
    }
    if has("--helper-install") {
        return Some(report(helper::install::install()));
    }
    if has("--helper-uninstall") {
        return Some(report(helper::install::uninstall()));
    }
    if has("--helper-status") {
        println!("{}", helper::install::status());
        return Some(0);
    }
    None
}

#[cfg(target_os = "macos")]
fn report(r: error::Result<String>) -> i32 {
    match r {
        Ok(msg) => {
            println!("{msg}");
            0
        }
        Err(e) => {
            eprintln!("错误：{e}");
            e.exit_code()
        }
    }
}

pub fn quit_app(app: &AppHandle) {
    let Some(state) = app.try_state::<state::SharedState>() else {
        app.exit(0);
        return;
    };
    let cfg = state.cfg_clone().unwrap_or_default();
    let dirty = state.runtime.lock().map(|r| r.dirty).unwrap_or(false);
    let need_restore = match cfg.settings.on_exit.as_str() {
        "always_restore" => true,
        "restore_if_changed" => dirty,
        _ => false, // keep（默认）：开了代理就是想一直在用，退出应用不等于关代理
    };
    if need_restore {
        clash::pac_server::stop();
        clash::supervisor::stop();
        let s = state.inner().clone();
        match apply::restore_from_snapshot(&s, None) {
            Ok(r) => log::info!(target: "exit", "退出时还原：{}", r.message),
            Err(e) => log::warn!(target: "exit", "退出时还原失败：{e}"),
        }
    } else {
        clash::supervisor::stop_if_child();
        if clash::pac_server::status().running {
            clash::pac_server::stop();
            if let Ok(cur) = os::system_proxy::read() {
                if cur
                    .autoconfig_url
                    .as_deref()
                    .is_some_and(clash::pac_server::is_sunet_pac_url)
                {
                    let _ = proxy_ops::set_pac_url(None);
                }
            }
        }
    }
    state::clear_session_marker();
    log::info!(target: "exit", "SuNet 正常退出（on_exit={}）", cfg.settings.on_exit);
    app.exit(0);
}

fn run_gui() {
    let _ = paths::ensure_dirs();
    // 必须在写入本次启动标记前读取旧标记，否则会把上次崩溃状态覆盖掉。
    let crash = state::detect_crash_recovery();
    state::write_session_marker(false);

    let (cfg, read_only) = match config::load() {
        config::LoadOutcome::Ready(c) => (c, None),
        config::LoadOutcome::ReadOnly(c, e) => (c, Some(e)),
    };
    // 静默提权通道的开关随配置同步：elevation 在写入热路径上，不该反复去读配置
    elevation_task::set_enabled(cfg.settings.silent_elevation);

    logging::init(
        &paths::logs_dir(),
        logging::parse_level(&cfg.settings.log_level),
        cfg.settings.log_redact,
        cfg.settings.log_keep_days,
    );
    log::info!(
        target: "boot",
        "SuNet {} 启动（提权={}，只读={}）",
        env!("CARGO_PKG_VERSION"),
        os::privilege::is_elevated(),
        read_only.is_some()
    );
    if let Some(err) = read_only.as_ref() {
        log::error!(target: "boot", "配置只读模式：{err}");
    }

    // --minimized（自启路径）优先；用户设置 start_minimized 仅在已完成首次运行后生效，
    // 免得第一次双击图标什么都没有发生
    let minimized = std::env::args().any(|a| a == "--minimized")
        || (cfg.settings.start_minimized && cfg.initialized);
    let restore_flag = std::env::args().any(|a| a == "--restore");
    // --panel：直接弹出快捷面板（可做成桌面快捷方式，跳过主窗口）
    let panel_only = std::env::args().any(|a| a == "--panel");

    let app_state = Arc::new(state::AppState::new(cfg, read_only));
    if let Some(c) = crash {
        if let Ok(mut rt) = app_state.runtime.lock() {
            rt.crash_recovery = Some(c);
        }
    }

    tauri::Builder::default()
        // 多实例防护：第二次启动把参数转发给已有实例并唤起窗口（§5.3）
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            log::info!(target: "boot", "检测到第二实例启动，参数：{argv:?}");
            tray::show_window(app, None);
            if argv.iter().any(|a| a == "--restore") {
                let a = app.clone();
                std::thread::spawn(move || {
                    let _ = cmd::profile::do_restore_on_launch(&a);
                });
            }
        }))
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _shortcut, event| {
                    // WM_HOTKEY 在按下与释放时各投递一次，必须过滤，
                    // 否则一次按键会执行两遍（§5.5.5）
                    if event.state() != ShortcutState::Pressed {
                        return;
                    }
                    // 热键语义（2026-10 调整）：不是清代理，而是
                    // 「默认直连 ↔ 上一个方案」来回切；通知反馈结果
                    cmd::profile::hotkey_toggle_direct(app);
                })
                .build(),
        )
        .manage(app_state)
        .setup(move |app| {
            let handle = app.handle().clone();
            tray::build(&handle)?;

            let st = handle.state::<state::SharedState>();
            let cfg = st.cfg_clone().unwrap_or_default();

            // 无边框窗口的第一帧修正（详见 os::winapi::force_frame_recalc）：
            // 系统在窗口刚创建时会按 WS_CAPTION 画一条真标题栏，必须主动触发
            // 一次框架重算，否则主窗口在首次移动/缩放前都会顶着系统标题栏。
            // macOS 用 titleBarStyle=Overlay（见 tauri.macos.conf.json），无此问题。
            #[cfg(target_os = "windows")]
            for label in ["main", "quick"] {
                if let Some(w) = handle.get_webview_window(label) {
                    if let Ok(h) = w.hwnd() {
                        os::winapi::force_frame_recalc(h.0);
                    }
                }
            }

            // 主窗口：--minimized（自启路径）时不显示，直接常驻托盘
            if let Some(win) = handle.get_webview_window("main") {
                if minimized || panel_only {
                    let _ = win.hide();
                    // macOS：没有窗口就不留 Dock 图标（自启 / --panel 起就只见菜单栏图标）
                    os::dock::hide(&handle);
                } else {
                    // macOS：Dock 图标先回来再显示窗口（UIElement → Foreground 是异步的）
                    os::dock::show(&handle);
                    let _ = win.show();
                    let _ = win.set_focus();
                }
            }
            // --panel：冷启动直接给快捷面板（贴在屏幕右下角）
            if panel_only {
                tray::show_quick_anchored(&handle);
            }
            for label in ["main", "quick"] {
                if handle.get_webview_window(label).is_none() {
                    log::warn!(target: "boot", "配置里缺少窗口 {label}");
                }
            }
            // 启动后核对两个窗口是否真的落在了自己的页面上。
            // 这条日志很值钱：dev 模式下 webview 连的是外部 dev server，
            // 如果端口被别的项目占用，界面会加载成别人的页面而进程一切正常。
            {
                let h = handle.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(4));
                    for label in ["main", "quick"] {
                        if let Some(w) = h.get_webview_window(label) {
                            let url = w
                                .url()
                                .map(|u| u.to_string())
                                .unwrap_or_else(|e| format!("<{e}>"));
                            log::info!(
                                target: "boot",
                                "窗口 {label}：url={url} 可见={} 标题={}",
                                w.is_visible().unwrap_or(false),
                                w.title().unwrap_or_default()
                            );
                            // 记下窗口真实几何（物理像素）：贴边定位与截图核对都要用
                            if let (Ok(p), Ok(sz)) = (w.outer_position(), w.outer_size()) {
                                log::debug!(
                                    target: "boot",
                                    "窗口 {label} 几何：x={} y={} w={} h={}",
                                    p.x,
                                    p.y,
                                    sz.width,
                                    sz.height
                                );
                            }
                        }
                    }
                });
            }

            // 全局热键：注册失败必须如实报告，而不是静默失败（§5.5.3）
            let sc = cfg.settings.shortcuts.clear_proxy.clone();
            if sc.enabled {
                if let Err(e) = cmd::system::register_shortcut(&handle, &sc.binding) {
                    log::warn!(target: "hotkey", "启动时注册热键失败：{e}");
                    let h = handle.clone();
                    let binding = sc.binding.clone();
                    std::thread::spawn(move || {
                        // 等窗口就绪后再提示，避免登录瞬间抢焦点
                        std::thread::sleep(std::time::Duration::from_secs(3));
                        notify::send(
                            &h,
                            notify::Level::Warn,
                            "全局热键未能注册",
                            &format!("{binding}：{e}"),
                            vec![notify::action("去设置", "open:settings")],
                            false,
                        );
                    });
                }
            }

            // 后台维护线程：撤销窗口超时 + 托盘主题变化重绘图标
            {
                let h = handle.clone();
                std::thread::spawn(move || {
                    // 主题跟随只有 Windows 需要：macOS 的菜单栏图标是模板图，系统按
                    // 明暗自己上色。旧代码在 macOS 上每 5 秒 fork 一次 `defaults`
                    // 读 AppleInterfaceStyle，纯属空转（探针还只认 `defaults` 一套外观，
                    // 深浅混搭的菜单栏必然猜错），整段省掉。
                    #[cfg(target_os = "windows")]
                    let mut last_light = tray::taskbar_is_light();
                    #[cfg(target_os = "windows")]
                    let mut ticks: u64 = 0;
                    loop {
                        std::thread::sleep(std::time::Duration::from_secs(1));
                        if let Some(s) = h.try_state::<state::SharedState>() {
                            apply::expire_clear_undo(&s);
                        }
                        // 主题检查放慢到 5 秒：注册表读没必要每秒一次，
                        // 用户切深浅色后最多晚 5 秒跟随。
                        #[cfg(target_os = "windows")]
                        {
                            ticks += 1;
                            if ticks % 5 == 0 {
                                let now_light = tray::taskbar_is_light();
                                if now_light != last_light {
                                    last_light = now_light;
                                    tray::refresh_icon_theme(&h);
                                    tray::refresh(&h);
                                }
                            }
                        }
                        if h.get_webview_window("main").is_none() {
                            break;
                        }
                    }
                });
            }

            // 预热：读取当前网卡 DNS，写入托盘 tooltip 缓存（不阻塞启动）
            {
                let h = handle.clone();
                std::thread::spawn(move || {
                    if let Ok(list) = os::dns_client::list_interfaces() {
                        if let Some(first) = os::dns_client::pick_in_use(&list) {
                            tray::remember_dns(&h, &first.alias);
                        }
                    }
                    tray::refresh(&h);
                });
            }

            // 后台轻量 NAS / 远端 Clash TCP 探活（仅在配置了实例且间隔 > 0 时探测）
            clash::watcher::spawn(handle.clone());

            // 开机自动恢复上次方案（需要提权，所以放在登录后按需弹一次 UAC，§5.2）
            if restore_flag || cfg.settings.restore_on_launch {
                let h = handle.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(5));
                    let _ = cmd::profile::do_restore_on_launch(&h);
                });
            }

            // 后台自动启动内置 Mihomo（开箱即用；不阻塞窗口首帧；不影响已在用 NAS 远端实例的用户）
            {
                let h = handle.clone();
                std::thread::spawn(move || {
                    cmd::clash::auto_start_builtin_core(&h);
                });
            }

            Ok(())
        })
        .on_window_event(|window, event| match event {
            // 点关闭按钮 → 隐藏到托盘（不是退出）
            tauri::WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                let _ = window.hide();
                cmd::clash::release_owner(window.app_handle(), window.label());
                if window.label() == "quick" {
                    tray::set_quick_pinned(window.app_handle(), false);
                    return;
                }
                // 剩下的就是主窗口：藏到托盘之后 Dock 里不再留图标
                // （macOS 切到 UIElement，仅菜单栏保留图标；Windows 上是空实现）
                os::dock::hide(window.app_handle());
                if let Some(s) = window.app_handle().try_state::<state::SharedState>() {
                    s.clear_warn_unread();
                }
            }
            tauri::WindowEvent::Focused(true) if window.label() == "quick" => {
                // 激活同时刷新宽限起点：前台拉锯（面板激活后又被系统短暂抢走、
                // 再抢回来）会产生成对的 true/false，宽限从**最后一次**激活算起，
                // 拉锯稳定后面板才进入"可收起"状态
                tray::set_quick_focus_seen(window.app_handle(), true);
                tray::refresh_quick_grace(window.app_handle());
            }
            // 快捷面板：点到别处就收起。收起需要同时满足（三种例外都不收）：
            //   1. 正在执行操作（UAC 授权框会抢焦点，收起来用户就看不到结果了）
            //   2. 刚弹出不久 —— 显示瞬间的激活抖动也会投递一次失焦，按时间阈值忽略，
            //      否则面板会在弹出的瞬间消失（表现为"点托盘没反应"）
            //   3. 显示以来从未真正激活过 —— 冷启动 / 后台弹出时 SetForegroundWindow
            //      可能被前台锁定拒绝，面板看得见却没焦点，之后任何失焦（WebView2
            //      就绪、别的窗口激活）都不该把它收掉；点面板内部激活后再点外面才收
            tauri::WindowEvent::Focused(false) if window.label() == "quick" => {
                let app = window.app_handle();
                if !tray::is_quick_pinned(app)
                    && tray::quick_focus_seen(app)
                    && !tray::quick_blur_within_grace(app)
                    && !tray::quick_still_foreground(window)
                {
                    let _ = window.hide();
                    tray::set_quick_blur_hidden_now(app);
                }
            }
            _ => {}
        })
        .invoke_handler(tauri::generate_handler![
            // 状态
            cmd::system::get_app_state,
            cmd::system::settings_save,
            // hosts
            cmd::hosts::hosts_list,
            cmd::hosts::hosts_upsert,
            cmd::hosts::hosts_delete,
            cmd::hosts::hosts_clear,
            cmd::hosts::hosts_batch_block,
            cmd::hosts::hosts_preview,
            cmd::hosts::hosts_apply,
            cmd::hosts::hosts_import,
            cmd::hosts::hosts_resolve,
            // proxy
            cmd::proxy::proxy_get,
            cmd::proxy::proxy_set,
            cmd::proxy::proxy_clear,
            cmd::proxy::proxy_undo_clear,
            // clash / mihomo（P0：NAS / 远端控制中心）
            cmd::clash::clash_list_instances,
            cmd::clash::clash_save_instance,
            cmd::clash::clash_delete_instance,
            cmd::clash::clash_activate_instance,
            cmd::clash::clash_discover,
            cmd::clash::clash_overview,
            cmd::clash::clash_set_mode,
            cmd::clash::clash_select_proxy,
            cmd::clash::clash_test_delay,
            cmd::clash::clash_test_group,
            cmd::clash::clash_test_nodes,
            cmd::clash::clash_match_rule,
            cmd::clash::clash_select_best,
            cmd::clash::clash_close_connections,
            cmd::clash::clash_close_connection,
            cmd::clash::clash_connections,
            cmd::clash::clash_rules,
            cmd::clash::clash_trace_domain,
            cmd::clash::clash_overrides_get,
            cmd::clash::clash_overrides_save,
            cmd::clash::clash_override_quick_add,
            cmd::clash::clash_providers_list,
            cmd::clash::clash_provider_update,
            cmd::clash::clash_set_module_enabled,
            cmd::clash::clash_bypass_add,
            cmd::clash::clash_stream_logs,
            cmd::clash::clash_subs_list,
            cmd::clash::clash_subs_save,
            cmd::clash::clash_subs_delete,
            cmd::clash::clash_subs_sync,
            cmd::clash::clash_subs_snapshots,
            cmd::clash::clash_subs_restore,
            cmd::clash::clash_core_status,
            cmd::clash::clash_core_import,
            cmd::clash::clash_core_save_config,
            cmd::clash::clash_core_start,
            cmd::clash::clash_core_stop,
            cmd::clash::clash_geo_assets_status,
            cmd::clash::clash_geo_update,
            cmd::clash::clash_core_check_update,
            cmd::clash::clash_core_online_update,
            cmd::clash::clash_scene_list,
            cmd::clash::clash_scene_save,
            cmd::clash::clash_scene_delete,
            cmd::clash::clash_scene_set_paused,
            cmd::clash::clash_pin_group,
            cmd::clash::clash_pin_node,
            cmd::clash::clash_get_probe_config,
            cmd::clash::clash_save_probe_config,
            cmd::clash::clash_auto_select_now,
            cmd::clash::clash_sync_system_proxy,
            cmd::clash::clash_restore_prev_proxy,
            cmd::clash::clash_set_routing_mode,
            cmd::clash::clash_gfwlist_status,
            cmd::clash::clash_gfwlist_save,
            cmd::clash::clash_gfwlist_sync,
            cmd::clash::clash_gfwlist_export_yaml,
            cmd::clash::clash_pac_status,
            cmd::clash::clash_stream_traffic,
            // dns
            cmd::dns::dns_interfaces,
            cmd::dns::dns_get,
            cmd::dns::dns_set,
            cmd::dns::dns_reset,
            cmd::dns::dns_flush,
            cmd::dns::dns_presets,
            cmd::dns::dns_doh_reference,
            cmd::dns::dns_custom_save,
            cmd::dns::dns_custom_delete,
            cmd::dns::dns_v6_ready,
            cmd::dns::dns_test,
            // 网络优化（内嵌 netopt）
            cmd::netopt::netopt_audit,
            cmd::netopt::netopt_optimize,
            cmd::netopt::netopt_rollback,
            // profile / 事务 / 快照
            cmd::profile::profile_list,
            cmd::profile::profile_save,
            cmd::profile::profile_delete,
            cmd::profile::profile_apply,
            cmd::profile::rollback,
            cmd::profile::global_restore,
            cmd::profile::snapshots_list,
            cmd::profile::snapshots_diff,
            // 订阅
            cmd::profile::sources_list,
            cmd::profile::sources_save,
            cmd::profile::sources_delete,
            cmd::profile::sources_sync,
            cmd::profile::sources_sync_all,
            cmd::profile::sources_commit,
            cmd::profile::sources_discard,
            cmd::profile::sources_staged,
            // 系统
            cmd::system::autostart_set,
            cmd::system::shortcut_check,
            cmd::system::shortcut_set,
            cmd::system::shortcut_status,
            cmd::system::shortcut_capture,
            cmd::system::logs_recent,
            cmd::system::system_dirs,
            cmd::system::system_open_dir,
            cmd::system::logs_export,
            cmd::system::window_hide,
            cmd::system::window_minimize,
            cmd::system::window_show,
            cmd::system::quick_hide,
            cmd::system::quick_show,
            cmd::system::quick_fit,
            cmd::system::quick_open_main,
            cmd::system::quick_set_pinned,
            cmd::system::mark_notifications_read,
            cmd::system::first_run_finish,
            cmd::system::silent_elevation_status,
            cmd::system::silent_elevation_install,
            cmd::system::silent_elevation_uninstall,
        ])
        .run(tauri::generate_context!())
        .expect("SuNet 启动失败");
}
