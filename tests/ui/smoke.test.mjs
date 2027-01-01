import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { createServer } from "vite";
import { chromium } from "playwright-core";

let server;
let browser;
before(async () => {
  server = await createServer({ server: { host: "127.0.0.1", port: 5181, strictPort: true } });
  await server.listen();
  browser = await chromium.launch({
    headless: true,
    channel: process.env.SUNET_TEST_BROWSER || (process.env.CI ? "chromium" : (process.platform === "win32" ? "msedge" : "chrome")),
  });
});
after(async () => {
  await browser?.close();
  await server?.close();
});

// 只模拟应用命令的边界；渲染、事件绑定、标签切换和表单提交均运行真实前端。
// 不接触用户配置、系统代理、hosts 或 DNS。
async function openApp(t, path = "/") {
  const page = await browser.newPage({ viewport: { width: 900, height: 640 } });
  t.after(() => page.close());
  const errors = [];
  page.on("pageerror", (e) => errors.push(e.message));
  t.after(() => assert.deepEqual(errors, [], "no unhandled page errors"));
  await page.addInitScript(() => {
    const proxy = { enable: true, server: "socks=127.0.0.1:1080", bypass: "localhost;127.*;<local>", pac_present: false };
    const profile = {
      id: "builtin-direct", name: "默认 · 直连", is_builtin: true, note: "默认直连",
      hosts: { enabled: true, entry_ids: [], source_ids: [] },
      proxy: { enabled: false, host: "", port: 0, bypass: "localhost", https_host: "", https_port: 0, socks_host: "", socks_port: 0 },
      dns: { enabled: true, mode: "dhcp", interface_alias: "", v4: [], v6: [], enable_v4: true, enable_v6: false },
    };
    const stats = { path: "C:\\Windows\\System32\\drivers\\etc\\hosts", exists: true, block_present: false, total_entries: 0, enabled_entries: 0 };
    const settings = { hosts_backup_keep: 20, log_keep_days: 7, shortcuts: { clear_proxy: { binding: "Ctrl+Alt+S" } }, proxy_probe_before_enable: true };
    const state = { initialized: true, version: "test", proxy, hosts: stats, settings, profiles: [profile], prand: { is_elevated: false }, runtime: { lock_contended: false }, tray: { dns_v4: "IPv4 自动获取", dns_v6: "IPv6 自动获取" } };
    if (location.search.includes("crash=1")) {
      state.crash_recovery = { marker: "pid=20840 启动于 2027-01-01T08:52:43", snapshot_id: "snap-1" };
    }
    if (location.pathname.endsWith("/quick.html")) {
      Object.assign(profile.proxy, { enabled: true, host: "127.0.0.1", port: 7890 });
      state.active_profile_id = profile.id;
      state.profiles = [{
        id: profile.id, name: profile.name, is_builtin: true,
        proxy_enabled: true, proxy_host: "127.0.0.1", proxy_port: 7890, proxy_bypass: "localhost",
        proxy_https_host: "", proxy_https_port: 0, proxy_socks_host: "", proxy_socks_port: 0,
        dns_enabled: true, dns_alias: "", needs_elevation: false,
      }];
      proxy.enable = false;
    }
    window.__test = {
      proxy, profile, state, calls: [], delayHosts: false, proxyResult: null,
      clashInstances: [],
      clashGroups: [
        {
          name: "Proxy", type: "Selector", now: "HK-01", pinned: true,
          nodes: [
            { name: "HK-01", type: "Trojan", udp: true, delay_ms: 42, timed_out: false, pinned: true },
            { name: "JP-Tokyo", type: "VLESS", udp: true, delay_ms: 68, timed_out: false, pinned: false },
            { name: "US-Timeout", type: "Shadowsocks", udp: false, delay_ms: null, timed_out: true, pinned: false },
          ],
        },
      ],
      clashMode: "rule",
      clashPac: { running: false, url: null, target_endpoint: "", proxy_domain_count: 0, whitelist_domain_count: 0 },
      clashGfw: {
        config: {
          enabled: true,
          url: "https://cdn.jsdelivr.net/gh/gfwlist/gfwlist@master/gfwlist.txt",
          mirror: "https://raw.githubusercontent.com/gfwlist/gfwlist/master/gfwlist.txt",
          allow_insecure_http_lan: false,
          target_group: "PROXY",
          inject_to_core: false,
          last_sync: null,
          last_status: "never",
          last_message: null,
          proxy_count: 0,
          whitelist_count: 0,
        },
        presets: [
          {
            id: "gfwlist-official",
            name: "GFWList 官方规则（jsDelivr 加速）",
            url: "https://cdn.jsdelivr.net/gh/gfwlist/gfwlist@master/gfwlist.txt",
            mirror: "https://raw.githubusercontent.com/gfwlist/gfwlist/master/gfwlist.txt",
            note: "标准 Base64 AutoProxy 格式",
          },
        ],
        cache_exists: false,
        sample_proxy: [],
        sample_whitelist: [],
      },
    };
    let callback = 0;
    const listeners = {};
    window.__test.emit = (ev, payload) => {
      for (const fn of listeners[ev] || []) fn({ event: ev, payload });
    };
    window.__TAURI_INTERNALS__ = {
      transformCallback(fn) {
        const id = ++callback;
        window.__test._cb = window.__test._cb || {};
        window.__test._cb[id] = fn;
        return id;
      },
      unregisterCallback(id) {
        if (window.__test._cb) delete window.__test._cb[id];
      },
      async invoke(cmd, args) {
        window.__test.calls.push({ cmd, args });
        if (cmd === "plugin:event|listen") {
          const cb = window.__test._cb && window.__test._cb[args.handler];
          if (cb) {
            listeners[args.event] = listeners[args.event] || [];
            listeners[args.event].push(cb);
          }
          return args.handler;
        }
        if (cmd === "plugin:event|unlisten") return null;
        // 对首屏关键只读命令在进入分发前统一施加 60ms 延迟并记录区间，验证并发拉取
        const timedReadCmds = ["clash_list_instances", "clash_overview", "clash_pac_status", "clash_get_probe_config", "clash_providers_list"];
        if (timedReadCmds.includes(cmd)) {
          const t0 = performance.now();
          await new Promise((r) => setTimeout(r, 60));
          const t1 = performance.now();
          (window.__test.ipcTimeline = window.__test.ipcTimeline || []).push({ cmd, start: t0, end: t1 });
        }
        if (cmd === "get_app_state") {
          if (window.__test.delayState) await new Promise((resolve) => setTimeout(resolve, 120));
          return state;
        }
        if (cmd === "profile_list") return [profile];
        if (cmd === "proxy_get") return { state: proxy, can_undo: false, probe_before_enable: true, scope: [] };
        if (cmd === "hosts_list") {
          if (window.__test.delayHosts) await new Promise((resolve) => setTimeout(resolve, 300));
          const entries = window.__test.hostsEntries || [];
          const stats2 = { ...stats, total_entries: entries.length, enabled_entries: entries.filter((e) => e.enabled).length };
          return { entries, stats: stats2, duplicates: [], pending: false, preview: "" };
        }
        if (cmd === "sources_list") return [{ id: "test-sub", name: "测试订阅", url: "https://example.com/hosts", interval_hours: 24 }];
        if (cmd === "shortcut_status") return { binding: "Ctrl+Alt+S", enabled: true, registered: true, reserved_combinations: [] };
        if (cmd === "profile_save") { Object.assign(profile, args.profile); return [profile]; }
        if (cmd === "proxy_set") return window.__test.proxyResult || { ok: true, steps: [], message: "切换完成" };
        if (cmd === "logs_recent") return Array.from({ length: 100 }, (_, i) => ({ ts: `12:00:${i}`, level: "info", target: "test", message: `日志 ${i}` }));
        if (cmd === "clash_list_instances") return window.__test.clashInstances;
        if (cmd === "clash_save_instance") {
          const inp = args.input;
          const id = inp.id || `clash-${window.__test.clashInstances.length + 1}`;
          const inst = {
            id, name: inp.name, kind: inp.kind || "remote", host: inp.host,
            mixed_port: inp.mixed_port || 7890, http_port: inp.http_port || 0, socks_port: inp.socks_port || 0,
            rule_port: inp.rule_port || 0, routing_mode: inp.routing_mode || "mixed",
            controller_url: inp.controller_url, has_secret: !!inp.secret,
            allow_insecure_http_lan: !!inp.allow_insecure_http_lan,
            sync_system_proxy: !!inp.sync_system_proxy, bypass: inp.bypass || "",
            pinned_groups: [], pinned_nodes: [], is_active: true,
          };
          const idx = window.__test.clashInstances.findIndex((x) => x.id === id);
          if (idx >= 0) window.__test.clashInstances[idx] = inst;
          else window.__test.clashInstances.push(inst);
          state.clash_has_instance = true;
          state.clash_module_enabled = true;
          state.clash_enabled = true;
          state.clash_health = { instance_id: id, instance_name: inst.name, status: "online", mode: window.__test.clashMode };
          return inst;
        }
        if (cmd === "clash_overview") {
          const inst = window.__test.clashInstances[0];
          const ovStatus = window.__test.clashOverviewStatus || "online";
          return {
            instance: inst,
            status: ovStatus,
            version: ovStatus === "online" ? { version: "v1.19.0", meta: true } : null,
            mode: window.__test.clashMode,
            groups: ovStatus === "online" ? window.__test.clashGroups : [],
            up_bytes_per_sec: ovStatus === "online" ? 1200 : 0,
            down_bytes_per_sec: ovStatus === "online" ? 54000 : 0,
            message: ovStatus === "online" ? null : window.__test.clashOverviewMsg || null,
            prev_proxy_label: window.__test.clashPrevProxyLabel || null,
          };
        }
        if (cmd === "clash_restore_prev_proxy") {
          window.__test.clashPrevProxyLabel = null;
          state.clash_prev_proxy_label = null;
          return { ok: true, steps: [], rolled_back: false, recovery_required: false, message: "已恢复原系统代理 10.0.0.10:20173", prompted: false };
        }
        if (cmd === "clash_core_start") {
          window.__test.clashOverviewStatus = "online";
          window.__test.clashOverviewMsg = null;
          const inst = window.__test.clashInstances[0];
          if (inst) {
            state.clash_health = { instance_id: inst.id, instance_name: inst.name, status: "online", mode: window.__test.clashMode };
          }
          return {
            installed: true, bundled: true, running: true, pid: 4321, binary_path: "mihomo.exe",
            sha256: "a".repeat(64), version: "Mihomo Meta v1.19.36",
            mixed_port: 7897, controller_port: 9097, auto_port_fallback: true, auto_start: true,
            active_subscription_id: null, enable_tun: false, tun_stack: "mixed", dns_leak_guard: true, warnings: [],
          };
        }
        if (cmd === "clash_select_proxy") {
          const g = window.__test.clashGroups.find((x) => x.name === args.group);
          if (g) g.now = args.name;
          return null;
        }
        if (cmd === "clash_set_mode") { window.__test.clashMode = args.mode; return null; }
        if (cmd === "clash_trace_domain") {
          return {
            domain: args.domain, final_delay_ms: 42, available_groups: ["Proxy"],
            layers: [
              { layer: "hosts", title: "Hosts", status: "skip", summary: "未命中托管 hosts" },
              { layer: "dns", title: "系统 DNS", status: "ok", summary: "自动获取" },
              { layer: "proxy", title: "系统代理", status: "proxy", summary: "走系统代理" },
              { layer: "clash", title: "Clash 规则", status: "proxy", summary: "MATCH → Proxy → HK-01" },
            ],
            suggestions: [],
          };
        }
        if (cmd === "clash_connections") {
          window.__test.connPollCount = (window.__test.connPollCount || 0) + 1;
          const n = window.__test.connPollCount;
          return {
            download_total: 10240 + n * 3072, upload_total: 2048 + n * 1024,
            connections: [{
              id: "c1", host: "api.github.com", destination_ip: "140.82.114.6", destination_port: "443",
              network: "tcp", process: "git.exe", rule: "DOMAIN-SUFFIX", rule_payload: "github.com",
              chains: ["HK-01", "Proxy"], upload: 512 + n * 1024, download: 4096 + n * 3072, start: "",
            }],
          };
        }
        if (cmd === "clash_overrides_get") {
          return {
            overrides: {
              direct_domains: [], proxy_rules: [], rule_packs: [], custom_groups: [],
              bypass_tailscale: true, bypass_private_ipv6: true, merge_yaml: "",
            },
            rule_pack_catalog: [
              { id: "ai_core", name: "AI 核心服务", default_target: "自动选择", domain_count: 15, sample: ["openai.com"], note: "OpenAI / Claude / Gemini" },
              { id: "adblock", name: "常见广告拦截", default_target: "REJECT", domain_count: 8, sample: ["doubleclick.net"], note: "广告联盟与追踪" },
            ],
            yaml_snippet: "# preview", rule_count: 0,
          };
        }
        if (cmd === "clash_overrides_save") {
          const ov = args.overrides;
          const cnt = (ov.direct_domains || []).length + (ov.proxy_rules || []).length + ((ov.rule_packs || []).some((p) => p.enabled) ? 15 : 0);
          return [{
            overrides: ov,
            rule_pack_catalog: [
              { id: "ai_core", name: "AI 核心服务", default_target: "自动选择", domain_count: 15, sample: ["openai.com"], note: "OpenAI / Claude / Gemini" },
              { id: "adblock", name: "常见广告拦截", default_target: "REJECT", domain_count: 8, sample: ["doubleclick.net"], note: "广告联盟与追踪" },
            ],
            yaml_snippet: `prepend-rules:\n  - 'DOMAIN-SUFFIX,openai.com,AI 专线'\n`,
            rule_count: cnt,
          }, !!args.reloadCore];
        }
        if (cmd === "clash_providers_list") {
          return window.__test.clashProviders || { proxy_providers: [], rule_providers: [] };
        }
        if (cmd === "clash_provider_update") return null;
        if (cmd === "clash_set_module_enabled") {
          state.clash_module_enabled = !!args.enabled;
          state.clash_enabled = !!args.enabled && window.__test.clashInstances.length > 0;
          return state.clash_module_enabled;
        }
        if (cmd === "clash_subs_list") return [];
        if (cmd === "clash_core_status") {
          return {
            installed: true, bundled: true, running: false, pid: null, binary_path: "mihomo.exe",
            sha256: "a".repeat(64), version: "Mihomo Meta v1.19.36",
            mixed_port: 7897, controller_port: 9097, auto_port_fallback: true, auto_start: true,
            active_subscription_id: null, enable_tun: false, tun_stack: "mixed", dns_leak_guard: true,
            enable_ipv6: false, allow_lan: false, sniffer_enabled: true, unified_delay: true, warnings: [],
          };
        }
        if (cmd === "clash_scene_list") return [[], false];
        if (cmd === "clash_geo_assets_status") {
          return [
            { id: "geoip_metadb", file_name: "geoip.metadb", label: "GeoIP MetaDB（IP 分流库）", exists: true, size_bytes: 8595934, updated_at: "2027-01-01 10:00" },
            { id: "geosite_dat", file_name: "geosite.dat", label: "GeoSite（域名规则库）", exists: false, size_bytes: 0, updated_at: null },
          ];
        }
        if (cmd === "clash_core_check_update") {
          return {
            current_version: "Mihomo Meta v1.19.36", latest_version: "v1.19.37", has_update: true,
            asset_name: "mihomo-windows-amd64-compatible-v1.19.37.zip",
            download_url: "https://github.com/MetaCubeX/mihomo/releases/download/v1.19.37/mihomo-windows-amd64-compatible-v1.19.37.zip",
            asset_size: 20 * 1024 * 1024, expected_sha256: null, message: "发现新版本 v1.19.37（当前 Mihomo Meta v1.19.36）",
          };
        }
        if (cmd === "clash_geo_update") {
          return {
            ok: true, method: "direct", updated: ["geoip.metadb"], failed: [],
            message: "已更新 1 个 Geo 数据库：geoip.metadb",
            assets: [
              { id: "geoip_metadb", file_name: "geoip.metadb", label: "GeoIP MetaDB（IP 分流库）", exists: true, size_bytes: 8600000, updated_at: "2027-01-01 11:15" },
            ],
          };
        }
        if (cmd === "clash_get_probe_config") {
          return (
            window.__test.clashProbe || {
              test_url: "http://www.gstatic.com/generate_204",
              concurrency: 6,
              timeout_ms: 3000,
              watch_interval_sec: 20,
              fail_threshold: 3,
              auto_fallback: "prompt",
              auto_select_enabled: false,
              auto_select_interval_sec: 300,
              auto_select_tolerance_ms: 50,
            }
          );
        }
        if (cmd === "clash_save_probe_config") {
          window.__test.clashProbe = args.probe;
          return args.probe;
        }
        if (cmd === "clash_auto_select_now") {
          const g = window.__test.clashGroups[0];
          if (g) g.now = "JP-Tokyo";
          return { group: g ? g.name : "Proxy", selected: "JP-Tokyo", delay_ms: 38 };
        }
        if (cmd === "clash_pac_status") return window.__test.clashPac;
        if (cmd === "clash_gfwlist_status") return window.__test.clashGfw;
        if (cmd === "clash_gfwlist_save") {
          window.__test.clashGfw.config = args.config;
          return args.config;
        }
        if (cmd === "clash_gfwlist_sync") {
          window.__test.clashGfw.config.last_status = "ok";
          window.__test.clashGfw.config.proxy_count = 3200;
          window.__test.clashGfw.config.whitelist_count = 45;
          window.__test.clashGfw.config.last_message = "同步成功：3200 条代理域名 / 45 条直连白名单";
          window.__test.clashGfw.cache_exists = true;
          window.__test.clashGfw.sample_proxy = ["google.com", "github.com"];
          return {
            config: window.__test.clashGfw.config, ok: true, used_url: window.__test.clashGfw.config.url,
            proxy_count: 3200, whitelist_count: 45, message: "同步成功：3200 条代理域名 / 45 条直连白名单",
          };
        }
        if (cmd === "clash_gfwlist_export_yaml") return "rules:\n  - 'DOMAIN-SUFFIX,google.com,PROXY'\n";
        if (cmd === "clash_set_routing_mode") {
          const inst = window.__test.clashInstances[0];
          if (inst) inst.routing_mode = args.mode;
          if (args.mode === "gfwlist_pac") {
            const p = (inst && (inst.rule_port || inst.mixed_port)) || 7890;
            window.__test.clashPac = {
              running: true, url: "http://127.0.0.1:54321/sunet-gfwlist.pac",
              target_endpoint: `${inst ? inst.host : "127.0.0.1"}:${p}`,
              proxy_domain_count: window.__test.clashGfw.config.proxy_count,
              whitelist_domain_count: window.__test.clashGfw.config.whitelist_count,
            };
          } else {
            window.__test.clashPac = { running: false, url: null, target_endpoint: "", proxy_domain_count: 0, whitelist_domain_count: 0 };
          }
          return { ok: true, steps: [], rolled_back: false, recovery_required: false, message: `已切换为 ${args.mode}`, prompted: false };
        }
        if (cmd === "clash_test_nodes") {
          const names = args.names || [];
          const results = names.map((n, i) => {
            const custom = window.__test.customNodeDelays && window.__test.customNodeDelays[n];
            const ms = custom !== undefined ? custom : (n.includes("Timeout") ? null : 32 + (i % 5) * 19);
            return { name: n, delay_ms: ms, ok: ms != null, message: ms != null ? "" : "timeout" };
          });
          const delayMs = window.__test.speedTestDelay ?? 40;
          if (results.length > 1) {
            const mid = Math.max(1, Math.floor(results.length / 2));
            window.__test.emit("sunet://clash-delay-batch", results.slice(0, mid));
            await new Promise((r) => setTimeout(r, delayMs));
            window.__test.emit("sunet://clash-delay-batch", results.slice(mid));
            await new Promise((r) => setTimeout(r, 15));
          } else {
            await new Promise((r) => setTimeout(r, delayMs));
          }
          return results;
        }
        if (cmd === "clash_test_delay") {
          const ms = window.__test.customNodeDelays?.[args.name] ?? 51;
          return { name: args.name, delay_ms: ms, ok: true, message: "" };
        }
        if (cmd === "clash_pin_group") {
          const g = window.__test.clashGroups.find((x) => x.name === args.group);
          if (g) g.pinned = !g.pinned;
          return window.__test.clashGroups.filter((x) => x.pinned).map((x) => x.name);
        }
        if (cmd === "clash_pin_node") {
          for (const g of window.__test.clashGroups) {
            for (const n of g.nodes) if (n.name === args.node || n.name === args.name) n.pinned = !n.pinned;
          }
          const set = new Set();
          for (const g of window.__test.clashGroups) for (const n of g.nodes) if (n.pinned) set.add(n.name);
          return Array.from(set);
        }
        if (cmd === "clash_select_best") {
          const g = window.__test.clashGroups.find((x) => x.name === args.group);
          if (g) g.now = "JP-Tokyo";
          return { group: args.group, selected: "JP-Tokyo", delay_ms: 45 };
        }
        if (cmd === "clash_match_rule") {
          const raw = args.query || "";
          const host = raw.replace(/^https?:\/\//, "").split("/")[0].split(":")[0].toLowerCase();
          const isBaidu = host.includes("baidu");
          return {
            query: raw, normalized_host: host, is_ip: /^\d+\.\d+\.\d+\.\d+$/.test(host), port: null,
            process: args.process || "", matched: true, matched_index: isBaidu ? 2 : 5,
            type: "DomainSuffix", payload: isBaidu ? "baidu.com" : "google.com",
            target: isBaidu ? "DIRECT" : "Proxy",
            uncertain: isBaidu ? [] : [{ index: 2, type: "GEOSITE", payload: "geolocation-!cn", proxy: "Proxy", reason: "GEOSITE 离线无法精确展开" }],
            rule_total: 42, elapsed_us: 210,
          };
        }
        return [];
      },
    };
  });
  await page.goto(`http://127.0.0.1:5181${path}`);
  if (path === "/quick.html") await page.waitForSelector("#q-proxy");
  else await page.waitForSelector("#pf-list button");
  return page;
}

async function proxyTab(page) {
  await page.getByRole("tab", { name: "代理", exact: true }).click();
  await page.waitForSelector("#px-host");
}

test("window stays within viewport with long proxy status and minimum size", async (t) => {
  const page = await openApp(t);
  await page.evaluate(() => {
    window.__test.proxy.server = `http=${"very-long-hostname.".repeat(12)}:7890;https=localhost:7891;socks=localhost:1080`;
  });
  await page.click("#pf-refresh");
  for (const [width, height] of [[900, 640], [760, 540]]) {
    await page.setViewportSize({ width, height });
    const size = await page.evaluate(() => {
      const root = document.documentElement;
      const view = document.querySelector("#view");
      const footer = document.querySelector(".statusbar").getBoundingClientRect();
      return { sw: root.scrollWidth, cw: root.clientWidth, sh: root.scrollHeight, ch: root.clientHeight, viewSw: view.scrollWidth, viewCw: view.clientWidth, footerBottom: footer.bottom };
    });
    assert.equal(size.sw, size.cw);
    assert.equal(size.sh, size.ch);
    assert.equal(size.viewSw, size.viewCw);
    assert.ok(size.footerBottom <= height);
  }
});

test("crash recovery banner spans full width without squeezing sidebar or view", async (t) => {
  const page = await openApp(t, "/?crash=1");
  await page.waitForSelector(".banner.warn .grow");
  for (const [width, height] of [[900, 640], [760, 540], [1200, 760]]) {
    await page.setViewportSize({ width, height });
    await page.waitForTimeout(80);
    const m = await page.evaluate(() => {
      const banner = document.querySelector(".banner.warn").getBoundingClientRect();
      const grow = document.querySelector(".banner.warn .grow").getBoundingClientRect();
      const view = document.querySelector("#view").getBoundingClientRect();
      const tabs = Array.from(document.querySelectorAll("#tabs button[data-tab]")).map((b) => b.getBoundingClientRect());
      const foot = document.querySelector(".statusbar").getBoundingClientRect();
      return {
        bannerLeft: banner.left, bannerWidth: banner.width, growHeight: grow.height,
        viewWidth: view.width, viewHeight: view.height,
        minTabHeight: Math.min(...tabs.map((r) => r.height)),
        lastTabBottom: Math.max(...tabs.map((r) => r.bottom)),
        footTop: foot.top, innerWidth: window.innerWidth,
      };
    });
    assert.ok(Math.abs(m.bannerLeft) < 1, `banner starts at window left (${width}): ${m.bannerLeft}`);
    assert.ok(m.bannerWidth >= m.innerWidth - 2, `banner spans full window width (${width}): ${m.bannerWidth}`);
    assert.ok(m.growHeight < 64, `banner text not squeezed into vertical single-char column: growHeight=${m.growHeight}`);
    assert.ok(m.viewHeight > 200 && m.viewWidth > 400, `main view keeps usable size (${width}): ${m.viewWidth}x${m.viewHeight}`);
    assert.ok(m.minTabHeight >= 28, `sidebar tab buttons visible (${width}): ${m.minTabHeight}`);
    assert.ok(m.lastTabBottom < m.footTop, `last sidebar tab above statusbar (${width}): ${m.lastTabBottom} vs ${m.footTop}`);
  }
  // 关闭横幅后恢复完整工作区
  await page.click(".banner.warn button.ghost");
  await page.waitForTimeout(80);
  const afterClose = await page.evaluate(() => document.querySelector("#view").getBoundingClientRect().height);
  assert.ok(afterClose > 450, `view expands after banner dismissed: ${afterClose}`);
});

test("legacy SOCKS switches to HTTP without scheme text or stale SOCKS payload", async (t) => {
  const page = await openApp(t);
  await proxyTab(page);
  assert.equal(await page.locator("#px-host").inputValue(), "");
  assert.equal(await page.locator("#px-socks-host").inputValue(), "127.0.0.1");
  await page.locator("#px-socks-host").fill("");
  await page.locator("#px-socks-port").fill("");
  await page.locator("#px-host").fill("127.0.0.1");
  await page.locator("#px-port").fill("7890");
  await page.click("#px-enable");
  await page.waitForFunction(() => window.__test.calls.some((c) => c.cmd === "proxy_set"));
  const { cfg } = await page.evaluate(() => window.__test.calls.find((c) => c.cmd === "proxy_set").args);
  assert.equal(cfg.host, "127.0.0.1");
  assert.equal(cfg.port, 7890);
  assert.equal(cfg.socks, undefined);
  await page.getByRole("tab", { name: "方案", exact: true }).click();
  await proxyTab(page);
  assert.equal(await page.locator("#px-port").inputValue(), "7890", "draft survives navigation");
});

test("default profile can select subscription while network controls stay protected", async (t) => {
  const page = await openApp(t);
  await page.locator("[data-act=edit]").click();
  await page.waitForSelector("#pe-save");
  assert.equal(await page.locator("#pe-name").isDisabled(), true);
  assert.equal(await page.locator("#pe-proxy-host").isVisible(), false);
  assert.equal(await page.locator("#pe-dns-mode").isVisible(), false);
  await page.locator("#pe-sources input").check();
  await page.click("#pe-save");
  await page.waitForFunction(() => window.__test.calls.some((c) => c.cmd === "profile_save"));
  assert.deepEqual(await page.evaluate(() => window.__test.profile.hosts.source_ids), ["test-sub"]);
});

test("slow previous tab cannot overwrite current selection", async (t) => {
  const page = await openApp(t);
  await page.evaluate(() => { window.__test.delayHosts = true; });
  await page.getByRole("tab", { name: "Hosts", exact: true }).click();
  await proxyTab(page);
  await page.waitForTimeout(400);
  assert.equal(await page.locator("#px-host").count(), 1);
  assert.equal(await page.getByRole("tab", { name: "代理", exact: true }).getAttribute("aria-selected"), "true");
});

test("validation failure remains visible after refresh without force-enable prompt", async (t) => {
  const page = await openApp(t);
  await proxyTab(page);
  await page.evaluate(() => {
    window.__test.proxyResult = { ok: false, steps: [{ kind: "proxy", applied: false, verified: false, message: "[E4002] 地址格式非法" }], message: "失败已回滚" };
  });
  await page.click("#px-enable");
  await page.waitForFunction(() => window.__test.calls.filter((c) => c.cmd === "proxy_get").length >= 3);
  assert.equal(await page.locator("#px-report").isVisible(), true);
  assert.match(await page.locator("#px-report").innerText(), /E4002/);
  assert.equal(await page.getByRole("button", { name: "仍然开启", exact: true }).count(), 0);
});

test("proxy draft survives reload and can be cleared back to system values", async (t) => {
  const page = await openApp(t);
  await proxyTab(page);
  await page.locator("#px-host").fill("draft.example");
  await page.locator("#px-port").fill("7890");
  await page.waitForFunction(() => JSON.parse(localStorage.getItem("sunet.proxyDraft.v1") || "{}").host === "draft.example");
  await page.reload();
  await page.waitForSelector("#pf-list button");
  await proxyTab(page);
  assert.equal(await page.locator("#px-host").inputValue(), "draft.example");
  await page.click("#px-clear-draft");
  await page.waitForFunction(() => document.querySelector("#px-host")?.value === "");
  assert.equal(await page.locator("#px-host").inputValue(), "");
  assert.equal(await page.evaluate(() => localStorage.getItem("sunet.proxyDraft.v1")), null);
});

test("PAC conflict requires explicit confirmation before retrying with disable_pac", async (t) => {
  const page = await openApp(t);
  await proxyTab(page);
  await page.evaluate(() => {
    window.__test.proxyResult = { ok: false, steps: [{ kind: "proxy", applied: false, verified: false, message: "[E3005] PAC 正在覆盖手动代理" }], message: "需要明确停用 PAC" };
  });
  await page.click("#px-enable");
  await page.getByRole("button", { name: "停用 PAC 并开启", exact: true }).waitFor();
  assert.equal(await page.evaluate(() => window.__test.calls.filter((c) => c.cmd === "proxy_set").length), 1);
  await page.getByRole("button", { name: "取消", exact: true }).click();
  assert.equal(await page.evaluate(() => window.__test.calls.filter((c) => c.cmd === "proxy_set").length), 1);

  await page.click("#px-enable");
  await page.getByRole("button", { name: "停用 PAC 并开启", exact: true }).waitFor();
  await page.evaluate(() => {
    window.__test.proxyResult = { ok: true, steps: [], message: "已停用 PAC 并开启代理" };
  });
  await page.getByRole("button", { name: "停用 PAC 并开启", exact: true }).click();
  await page.waitForFunction(() => window.__test.calls.filter((c) => c.cmd === "proxy_set").length === 3);
  const calls = await page.evaluate(() => window.__test.calls.filter((c) => c.cmd === "proxy_set"));
  assert.notEqual(calls[0].args.cfg.disable_pac, true);
  assert.notEqual(calls[1].args.cfg.disable_pac, true);
  assert.equal(calls[2].args.cfg.disable_pac, true);
});

test("quick panel keeps PAC confirmation inline and only retries after approval", async (t) => {
  const page = await openApp(t, "/quick.html");
  await page.evaluate(() => {
    window.__test.proxyResult = { ok: false, steps: [{ kind: "proxy", applied: false, verified: false, message: "[E3005] PAC 正在覆盖手动代理" }], message: "需要明确停用 PAC" };
  });
  await page.locator("#q-proxy").evaluate((box) => {
    box.checked = true;
    box.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await page.getByRole("button", { name: "停用 PAC 并开启", exact: true }).waitFor();
  assert.equal(await page.evaluate(() => window.__test.calls.filter((c) => c.cmd === "proxy_set").length), 1);
  await page.evaluate(() => {
    window.__test.proxyResult = { ok: true, steps: [], message: "已开启" };
  });
  await page.getByRole("button", { name: "停用 PAC 并开启", exact: true }).click();
  await page.waitForFunction(() => window.__test.calls.filter((c) => c.cmd === "proxy_set").length === 2);
  const retry = await page.evaluate(() => window.__test.calls.filter((c) => c.cmd === "proxy_set")[1]);
  assert.equal(retry.args.cfg.disable_pac, true);
  assert.equal(retry.args.cfg.host, "127.0.0.1");
});

test("quick window notes can be dismissed and stay ignored across refresh", async (t) => {
  const page = await openApp(t, "/quick.html");
  await page.evaluate(() => {
    window.__test.state.read_only = { code: "E9001", message: "只读测试" };
    window.__test.state.runtime.crash_recovery = {
      detected_at: "2027-01-01T00:00:00Z",
      marker: "crash",
      snapshot_id: "snap-1",
    };
    window.__test.proxy.pac_present = true;
    window.__test.proxy.autoconfig_url = "https://corp.example.com/proxy.pac";
    window.__test.state.can_undo_clear = true;
    window.__test.emit("sunet://refresh", null);
  });
  await page.waitForFunction(() => document.querySelectorAll(".flyout-note").length === 4);
  assert.equal(await page.locator("#q-netopt").count(), 0);
  // 逐条忽略：每一条提示都有关闭按钮且立即移除
  for (let remaining = 4; remaining >= 1; remaining--) {
    await page.locator(".flyout-note .note-close").first().click();
    assert.equal(await page.locator(".flyout-note").count(), remaining - 1);
  }
  // 触发后台刷新后不应重新弹出已忽略的同一批提示
  await page.evaluate(() => window.__test.emit("sunet://refresh", null));
  await page.waitForTimeout(150);
  assert.equal(await page.locator(".flyout-note").count(), 0);
});

test("quick window Escape dismisses inline confirm before hiding window", async (t) => {
  const page = await openApp(t, "/quick.html");
  await page.click("#q-clear");
  await page.locator(".inline-confirm").waitFor();
  await page.keyboard.press("Escape");
  assert.equal(await page.locator(".inline-confirm").count(), 0);
  assert.equal(await page.evaluate(() => window.__test.calls.filter((c) => c.cmd === "quick_hide").length), 0);
  await page.keyboard.press("Escape");
  await page.waitForFunction(() => window.__test.calls.some((c) => c.cmd === "quick_hide"));
});

test("quick window inline node drawer switches nodes, preserves search focus, and closes on Escape", async (t) => {
  const page = await openApp(t, "/quick.html");
  await page.evaluate(() => {
    window.__test.clashInstances = [{
      id: "nas-1", name: "家里 NAS", kind: "remote", host: "192.168.1.50",
      mixed_port: 7890, http_port: 0, socks_port: 0, rule_port: 7891, routing_mode: "mixed",
      controller_url: "http://192.168.1.50:9090", has_secret: true, allow_insecure_http_lan: true,
      sync_system_proxy: true, bypass: "", pinned_groups: ["Proxy"], pinned_nodes: ["HK-01"], is_active: true,
    }];
    window.__test.clashGroups = [{
      name: "Proxy", type: "Selector", now: "HK-01", pinned: true,
      nodes: [
        { name: "HK-01", type: "Trojan", udp: true, delay_ms: 42, timed_out: false, pinned: true },
        { name: "JP-Tokyo", type: "VLESS", udp: true, delay_ms: 68, timed_out: false, pinned: false },
        { name: "SG-01", type: "VLESS", udp: true, delay_ms: 51, timed_out: false, pinned: false },
        { name: "TW-01", type: "Trojan", udp: true, delay_ms: 75, timed_out: false, pinned: false },
        { name: "US-01", type: "AnyTLS", udp: true, delay_ms: 158, timed_out: false, pinned: false },
        { name: "DE-01", type: "Shadowsocks", udp: true, delay_ms: 280, timed_out: false, pinned: false },
        { name: "UK-Timeout", type: "Hysteria2", udp: true, delay_ms: null, timed_out: true, pinned: false },
      ],
    }];
    window.__test.state.clash_has_instance = true;
    window.__test.state.clash_module_enabled = true;
    window.__test.state.clash_enabled = true;
    window.__test.state.clash_health = { instance_id: "nas-1", instance_name: "家里 NAS", status: "online", mode: "rule" };
    window.__test.emit("sunet://quick-shown", null);
  });
  await page.waitForSelector("#q-cl-node-trigger");
  await page.click("#q-cl-node-trigger");
  await page.waitForSelector("#q-cl-node-search");
  // 原地过滤：输入框不能丢失焦点，且列表只保留匹配项
  await page.locator("#q-cl-node-search").fill("jp");
  assert.equal(await page.evaluate(() => document.activeElement?.id), "q-cl-node-search");
  assert.equal(await page.locator(".cl-node-item").count(), 1);
  // Escape 先收起节点抽屉，不直接隐藏快捷窗口
  await page.keyboard.press("Escape");
  assert.equal(await page.locator(".cl-node-drawer").count(), 0);
  assert.equal(await page.evaluate(() => window.__test.calls.filter((c) => c.cmd === "quick_hide").length), 0);
  // 再次展开并点击切换节点
  await page.click("#q-cl-node-trigger");
  await page.locator('.cl-node-item[data-pick-node="JP-Tokyo"]').click();
  await page.waitForFunction(() =>
    window.__test.calls.some((c) => c.cmd === "clash_select_proxy" && c.args.name === "JP-Tokyo"),
  );
  assert.equal(await page.locator(".cl-node-drawer").count(), 0);
  assert.match(await page.locator("#q-cl-node-trigger").innerText(), /JP-Tokyo/);
});

test("clash-linked GFWList PAC displays as active Clash system proxy across views", async (t) => {
  const page = await openApp(t);
  await page.evaluate(() => {
    window.__test.state.clash_enabled = true;
    window.__test.state.clash_module_enabled = true;
    window.__test.proxy.enable = false;
    window.__test.proxy.pac_present = true;
    window.__test.proxy.autoconfig_url = "http://127.0.0.1:51788/sunet-gfwlist.pac";
    window.__test.state.clash_proxy_link = {
      instance_id: "local-mihomo",
      instance_name: "内置 Mihomo",
      routing_mode: "gfwlist_pac",
      mode_label: "GFWList 分流",
      endpoint: "127.0.0.1:7897",
      is_pac: true,
    };
    window.__test.emit("sunet://report", { ok: true, steps: [], rolled_back: false, recovery_required: false, message: "ok", prompted: false });
  });
  await page.waitForFunction(() =>
    (document.querySelector("#status-proxy")?.textContent || "").includes("Clash · GFWList"),
  );
  assert.match(await page.locator("#status-proxy").getAttribute("class"), /\bon\b/);

  // 方案总览页：不再误显「默认 · 直连」或「PAC 接管中」
  await page.waitForFunction(() =>
    (document.querySelector("#view")?.textContent || "").includes("Clash「内置 Mihomo」（GFWList 分流）"),
  );
  assert.equal(await page.locator("#pf-proxy-switch").isChecked(), true);

  // 系统代理页：显示 Clash 接管横幅与运行中状态
  await page.getByRole("tab", { name: "代理", exact: true }).click();
  await page.waitForFunction(() =>
    (document.querySelector("#px-state")?.textContent || "").includes("Clash「内置 Mihomo」"),
  );
  assert.match(await page.locator("#px-pac").innerText(), /SuNet GFWList 分流 PAC/);

  // 快捷面板：头条、开关与卡片都明确归属 Clash，且不弹多余 PAC 警告
  const quick = await openApp(t, "/quick.html");
  await quick.evaluate(() => {
    window.__test.state.clash_enabled = true;
    window.__test.state.clash_module_enabled = true;
    window.__test.proxy.enable = false;
    window.__test.proxy.pac_present = true;
    window.__test.proxy.autoconfig_url = "http://127.0.0.1:51788/sunet-gfwlist.pac";
    window.__test.state.clash_proxy_link = {
      instance_id: "local-mihomo",
      instance_name: "内置 Mihomo",
      routing_mode: "gfwlist_pac",
      mode_label: "GFWList 分流",
      endpoint: "127.0.0.1:7897",
      is_pac: true,
    };
    window.__test.emit("sunet://refresh", null);
  });
  await quick.waitForFunction(() =>
    (document.querySelector(".flyout-status")?.textContent || "").includes("内置 Mihomo · GFWList 分流"),
  );
  assert.equal(await quick.locator("#q-proxy").isChecked(), true);
  assert.equal(await quick.locator(".flyout-note").count(), 0);
});

test("logs scroll to latest rows after tab mounts", async (t) => {
  const page = await openApp(t);
  await page.getByRole("tab", { name: "日志", exact: true }).click();
  await page.waitForFunction(() => {
    const logs = document.querySelector("#lg-view");
    return logs && logs.scrollHeight > logs.clientHeight && logs.scrollTop > 0;
  });
});

// ---------------- 阶段 5：状态一致性 / 交互 / 安全 ----------------

async function hostsTab(page) {
  await page.getByRole("tab", { name: "Hosts", exact: true }).click();
  await page.waitForSelector("#hs-ip");
}

test("hosts form draft and focus survive a background deep refresh", async (t) => {
  const page = await openApp(t);
  await hostsTab(page);
  await page.locator("#hs-ip").fill("10.0.0.9");
  await page.locator("#hs-host").fill("draft.example.com");
  await page.locator("#hs-comment").fill("keep me");
  await page.locator("#hs-host").focus();
  const before = await page.evaluate(() => ({ id: document.activeElement && document.activeElement.id }));
  assert.equal(before.id, "hs-host");
  await page.evaluate(() => window.__sunetRefresh(true));
  await page.waitForTimeout(30);
  assert.equal(await page.locator("#hs-ip").inputValue(), "10.0.0.9");
  assert.equal(await page.locator("#hs-host").inputValue(), "draft.example.com");
  assert.equal(await page.locator("#hs-comment").inputValue(), "keep me");
  assert.equal(await page.evaluate(() => document.activeElement && document.activeElement.id), "hs-host");
});

test("concurrent refresh requests coalesce into bounded get_app_state calls", async (t) => {
  const page = await openApp(t);
  await hostsTab(page);
  await page.waitForTimeout(20);
  const before = await page.evaluate(() => window.__test.calls.filter((c) => c.cmd === "get_app_state").length);
  await page.evaluate(async () => {
    const jobs = [];
    for (let i = 0; i < 6; i++) jobs.push(window.__sunetRefresh(true));
    await Promise.all(jobs);
  });
  const after = await page.evaluate(() => window.__test.calls.filter((c) => c.cmd === "get_app_state").length);
  const delta = after - before;
  assert.ok(delta >= 1 && delta <= 2, `6 并发刷新只应触发 1–2 次 get_app_state，实际 ${delta}`);
});

test("large hosts list is windowed and can reveal more rows", async (t) => {
  const page = await openApp(t);
  await page.evaluate(() => {
    window.__test.hostsEntries = Array.from({ length: 1200 }, (_, i) => ({
      id: `h${i}`, ip: "0.0.0.0", hostname: `h${i}.example.com`, enabled: true, comment: "", origin: "manual",
    }));
  });
  await hostsTab(page);
  await page.waitForSelector("#hs-tbody tr");
  const rows = await page.locator("#hs-tbody tr").count();
  assert.ok(rows <= 301, `大列表应只渲染约 300 行，实际 ${rows}`);
  const more = page.getByRole("button", { name: /显示更多/ });
  assert.equal(await more.count(), 1);
  await more.click();
  const rows2 = await page.locator("#hs-tbody tr").count();
  assert.ok(rows2 > rows, `点击显示更多后行数应增加，${rows} -> ${rows2}`);
});

test("rapid double click on add submits only once", async (t) => {
  const page = await openApp(t);
  await hostsTab(page);
  await page.locator("#hs-ip").fill("1.2.3.4");
  await page.locator("#hs-host").fill("once.example.com");
  await page.evaluate(() => {
    const b = document.querySelector("#hs-add");
    b.click();
    b.click();
  });
  await page.waitForTimeout(60);
  const n = await page.evaluate(() => window.__test.calls.filter((c) => c.cmd === "hosts_upsert").length);
  assert.equal(n, 1, "连点两次「添加」只应提交一次");
});

test("hosts content is escaped and never executed as HTML", async (t) => {
  const page = await openApp(t);
  await page.evaluate(() => {
    window.__test.hostsEntries = [{
      id: "x1", ip: "1.1.1.1",
      hostname: "<img src=x onerror=window.__xss=1>",
      enabled: true,
      comment: "<script>window.__xss=2</script>",
      origin: "manual",
    }];
  });
  await hostsTab(page);
  await page.waitForSelector("#hs-tbody tr");
  await page.waitForTimeout(80);
  assert.equal(await page.evaluate(() => window.__xss), undefined, "恶意 HTML 不应被执行");
  const text = await page.locator("#hs-tbody").innerText();
  assert.ok(text.includes("<img src=x onerror=window.__xss=1>"), "应把尖括号按文本显示");
});

test("clash empty state buttons open and collapse editor, core, and trace panels", async (t) => {
  const page = await openApp(t);
  await page.getByRole("tab", { name: "Clash", exact: true }).click();
  await page.waitForSelector("#cl-add-first");

  // 打开添加表单并点击「收起」必须关闭表单
  await page.click("#cl-add-first");
  await page.waitForSelector(".cl-editor");
  await page.click("#cl-ed-cancel");
  await page.waitForFunction(() => !document.querySelector(".cl-editor"));

  // 再次点主按钮展开再点一次切换收起
  await page.click("#cl-add-first");
  await page.waitForSelector(".cl-editor");
  await page.click("#cl-add-first");
  await page.waitForFunction(() => !document.querySelector(".cl-editor"));

  // 空态打开与收起「订阅/本机内核」
  await page.click("#cl-open-core-empty");
  await page.waitForSelector("#cl-tools-card");
  await page.click("#cl-open-core-empty");
  await page.waitForFunction(() => !document.querySelector("#cl-tools-card"));

  // 空态打开「四层域名诊断」并执行诊断
  await page.click("#cl-open-trace-empty");
  await page.waitForSelector("#cl-trace-input");
  await page.locator("#cl-trace-input").fill("github.com");
  await page.click("#cl-trace-run");
  await page.waitForSelector(".cl-trace-layer");
  assert.equal(await page.locator(".cl-trace-layer").count(), 4);
});

test("clash full workflow: save instance, search/clear/select nodes, edit collapse, and switch all subtabs", async (t) => {
  const page = await openApp(t);
  await page.getByRole("tab", { name: "Clash", exact: true }).click();
  await page.waitForSelector("#cl-add-first");

  // 保存 NAS 实例后自动收起编辑器并显示 Hero + 策略组
  await page.click("#cl-add-first");
  await page.waitForSelector("#cl-ed-host");
  await page.locator("#cl-ed-host").fill("192.168.1.50");
  await page.locator("#cl-ed-ctrl").fill("http://192.168.1.50:9090");
  await page.click("#cl-ed-save");
  await page.waitForSelector(".cl-hero");
  assert.equal(await page.locator(".cl-editor").count(), 0);
  assert.equal(await page.locator(".cl-node").count(), 3);

  // 搜索节点：清空按钮动态出现，不丢输入焦点，点清空恢复全部节点
  const search = page.locator("#cl-node-search");
  const clearBtn = page.locator("#cl-node-search-clear");
  assert.equal(await clearBtn.isVisible(), false);
  await search.fill("JP");
  assert.equal(await clearBtn.isVisible(), true);
  assert.equal(await page.locator(".cl-node:visible").count(), 1);
  await clearBtn.click();
  assert.equal(await clearBtn.isVisible(), false);
  assert.equal(await page.locator(".cl-node:visible").count(), 3);

  // 乐观切换节点
  await page.locator('.cl-node[data-node="JP-Tokyo"]').click();
  await page.waitForFunction(() =>
    document.querySelector('.cl-node[data-node="JP-Tokyo"]')?.classList.contains("active"),
  );
  assert.ok(
    await page.evaluate(() => window.__test.calls.some((c) => c.cmd === "clash_select_proxy" && c.args.name === "JP-Tokyo")),
  );

  // 编辑实例 → 点「收起」必须收起编辑器
  await page.click("#cl-edit-active");
  await page.waitForSelector(".cl-editor");
  await page.click("#cl-ed-cancel");
  await page.waitForFunction(() => !document.querySelector(".cl-editor"));

  // 切换全部 5 个子视图，确认都能正常渲染
  await page.locator('.cl-subtab-btn[data-subtab="connections"]').click();
  await page.waitForSelector(".cl-conn-trace");
  // 点击连接表中的域名直接跳转四层诊断
  await page.locator(".cl-conn-trace").first().click();
  await page.waitForSelector(".cl-trace-layer");
  assert.equal(await page.locator("#cl-trace-input").inputValue(), "api.github.com");

  await page.locator('.cl-subtab-btn[data-subtab="overrides"]').click();
  await page.waitForSelector("#cl-ov-save");
  await page.locator('.cl-subtab-btn[data-subtab="core"]').click();
  await page.waitForSelector("#cl-core-save");
  await page.locator('.cl-subtab-btn[data-subtab="groups"]').click();
  await page.waitForSelector("#cl-groups-wrap");
});

test("command palette trigger opens palette and traces domain on Clash tab", async (t) => {
  const page = await openApp(t);
  await page.click("#btn-cmd-palette");
  await page.waitForSelector(".cmd-input");
  await page.locator(".cmd-input").fill("example.org");
  await page.locator(".cmd-input").press("Enter");
  await page.waitForSelector(".cl-trace-layer");
  assert.equal(await page.locator("#cl-trace-input").inputValue(), "example.org");
});

test("clash rule-port routing mode and GFWList subscription workflow", async (t) => {
  const page = await openApp(t);
  await page.getByRole("tab", { name: "Clash", exact: true }).click();
  await page.waitForSelector("#cl-add-first");

  // 添加带专用规则端口的 NAS 实例
  await page.click("#cl-add-first");
  await page.waitForSelector("#cl-ed-rule-port");
  await page.locator("#cl-ed-host").fill("192.168.1.50");
  await page.locator("#cl-ed-ctrl").fill("http://192.168.1.50:9090");
  await page.locator("#cl-ed-rule-port").fill("7891");
  await page.locator("#cl-ed-routing-mode").selectOption("rule_port");
  await page.click("#cl-ed-save");
  await page.waitForSelector(".cl-hero");

  // Hero 区应显示规则端口 :7891 且处于选中态
  assert.equal(await page.locator('.cl-route-btn[data-route="rule_port"]').getAttribute("aria-pressed"), "true");
  assert.ok((await page.locator('.cl-route-btn[data-route="rule_port"]').innerText()).includes("7891"));

  // 前往「订阅与内核」同步 GFWList
  await page.locator('.cl-subtab-btn[data-subtab="core"]').click();
  await page.waitForSelector("#cl-gfw-sync");
  await page.click("#cl-gfw-sync");
  await page.waitForFunction(() => document.querySelector("#cl-gfw-card")?.innerText.includes("3200"));

  // 一键启用规则端口 + GFWList 分流（PAC）
  await page.click("#cl-gfw-apply-pac");
  await page.waitForFunction(() => document.querySelector("#cl-gfw-card")?.innerText.includes("PAC 运行中"));
  assert.equal(await page.locator('.cl-route-btn[data-route="gfwlist_pac"]').getAttribute("aria-pressed"), "true");
  assert.ok((await page.locator(".cl-hero").innerText()).includes("192.168.1.50:7891"));
});

test("clash auto-select button, periodic toggle, and uniform button heights", async (t) => {
  const page = await openApp(t);
  await page.getByRole("tab", { name: "Clash", exact: true }).click();
  await page.waitForSelector("#cl-add-first");
  await page.click("#cl-add-first");
  await page.locator("#cl-ed-host").fill("192.168.1.50");
  await page.locator("#cl-ed-ctrl").fill("http://192.168.1.50:9090");
  await page.click("#cl-ed-save");
  await page.waitForSelector("#cl-auto-select-now");

  // 检查 Clash 页工具栏所有按钮高度统一（28px）
  const heights = await page.evaluate(() => {
    const btns = Array.from(
      document.querySelectorAll(".cl-scope .cl-hero button, .cl-scope .cl-filter-bar button:not(#cl-node-search-clear), .cl-scope .cl-group-head .actions button"),
    );
    return btns.map((b) => Math.round(b.getBoundingClientRect().height));
  });
  assert.ok(heights.length >= 10);
  for (const h of heights) {
    assert.ok(h === 28 || h === 22, `Clash 按钮/分段项高度不统一：${h}px`);
  }

  // 一键自动选择最快服务器 + 定期优选开关
  await page.click("#cl-auto-select-now");
  await page.waitForFunction(() =>
    document.querySelector('.cl-node[data-node="JP-Tokyo"]')?.classList.contains("active"),
  );
  await page.click("#cl-auto-select-toggle");
  await page.waitForFunction(() =>
    document.querySelector("#cl-auto-select-toggle")?.getAttribute("aria-pressed") === "true",
  );
  assert.ok((await page.locator("#cl-auto-select-toggle").innerText()).includes("开"));
});

test("clash local built-in offline card, starting transition, and sunet://refresh auto-update", async (t) => {
  const page = await openApp(t);
  await page.evaluate(() => {
    window.__test.clashInstances = [{
      id: "local-mihomo",
      name: "内置 Mihomo（本机）",
      kind: "local",
      host: "127.0.0.1",
      mixed_port: 7897,
      http_port: 0,
      socks_port: 0,
      rule_port: 7897,
      routing_mode: "rule_port",
      controller_url: "http://127.0.0.1:9097",
      has_secret: true,
      allow_insecure_http_lan: true,
      sync_system_proxy: true,
      bypass: "",
      pinned_groups: [],
      pinned_nodes: [],
      is_active: true,
    }];
    window.__test.clashOverviewStatus = "offline";
    window.__test.clashOverviewMsg = "自动启动失败：端口被占用";
    window.__test.state.clash_has_instance = true;
    window.__test.state.clash_health = {
      instance_id: "local-mihomo",
      instance_name: "内置 Mihomo（本机）",
      status: "offline",
      mode: "rule",
      message: "自动启动失败：端口被占用",
    };
  });

  await page.getByRole("tab", { name: "Clash", exact: true }).click();
  await page.waitForSelector("#cl-local-start-offline");
  const offlineText = await page.locator("#cl-groups-wrap").innerText();
  assert.match(offlineText, /内置 Mihomo 尚未启动/);
  assert.match(offlineText, /端口被占用/);
  assert.doesNotMatch(offlineText, /请确认 NAS/);

  // 后台进入 starting 状态时应显示「启动中…」
  await page.evaluate(() => {
    window.__test.state.clash_health.status = "starting";
    window.__test.emit("sunet://refresh", null);
  });
  await page.waitForFunction(() =>
    document.querySelector("#cl-groups-wrap")?.innerText.includes("正在启动"),
  );
  assert.match(await page.locator("#cl-status-slot").innerText(), /启动中/);

  // 后台启动完成发出 sunet://refresh 时，无需手动刷新即可自动切到在线策略组
  await page.evaluate(() => {
    window.__test.clashOverviewStatus = "online";
    window.__test.clashOverviewMsg = null;
    window.__test.state.clash_health.status = "online";
    window.__test.emit("sunet://refresh", null);
  });
  await page.waitForSelector(".cl-node");
  assert.equal(await page.locator(".cl-node").count(), 3);

  // 再次进入离线后，点击卡片内「立即启动内置 Mihomo」应调用 clash_core_start 并恢复在线
  await page.evaluate(() => {
    window.__test.clashOverviewStatus = "offline";
    window.__test.clashOverviewMsg = null;
    window.__test.state.clash_health.status = "offline";
    window.__test.emit("sunet://refresh", null);
  });
  await page.waitForSelector("#cl-local-start-offline");
  await page.click("#cl-local-start-offline");
  await page.waitForSelector(".cl-node");
  assert.ok(await page.evaluate(() => window.__test.calls.some((c) => c.cmd === "clash_core_start")));
});

test("quick window hides all Clash UI and skips Clash RPCs when Clash module is disabled", async (t) => {
  const page = await openApp(t, "/quick.html");
  // 默认 clash_enabled 为 false，即使存在实例也不应显示 Clash 卡片或发起概览/流量流请求
  await page.waitForTimeout(150);
  assert.equal(await page.locator(".cl-quick-tile").count(), 0);
  assert.equal(
    await page.evaluate(() => window.__test.calls.some((c) => c.cmd === "clash_overview" || (c.cmd === "clash_stream_traffic" && c.args.enabled === true))),
    false,
  );

  // 启用 Clash 模块且有实例后，快捷窗口应立刻渲染 Clash 控制卡片
  await page.evaluate(() => {
    window.__test.clashInstances = [{
      id: "nas-1", name: "家里 NAS", kind: "remote", host: "192.168.1.50",
      mixed_port: 7890, http_port: 0, socks_port: 0, rule_port: 7891, routing_mode: "rule_port",
      controller_url: "http://192.168.1.50:9090", has_secret: true, allow_insecure_http_lan: true,
      sync_system_proxy: true, bypass: "", pinned_groups: [], pinned_nodes: [], is_active: true,
    }];
    window.__test.state.clash_has_instance = true;
    window.__test.state.clash_module_enabled = true;
    window.__test.state.clash_enabled = true;
    window.__test.state.clash_health = { instance_id: "nas-1", instance_name: "家里 NAS", status: "online", mode: "rule" };
    window.__test.emit("sunet://quick-shown", null);
  });
  await page.waitForSelector(".cl-quick-tile");
  assert.match(await page.locator(".cl-quick-tile").innerText(), /家里 NAS/);

  // 停用 Clash 模块后，快捷窗口必须立刻移除 Clash 卡片
  await page.evaluate(() => {
    window.__test.state.clash_module_enabled = false;
    window.__test.state.clash_enabled = false;
    window.__test.emit("sunet://refresh", null);
  });
  await page.waitForFunction(() => !document.querySelector(".cl-quick-tile"));
});

test("clash region pills, providers bar, rule packs, custom groups, and module toggle work", async (t) => {
  const page = await openApp(t);
  await page.evaluate(() => {
    window.__test.clashProviders = {
      proxy_providers: [{ name: "Airport-Pool", kind: "proxy", vehicle_type: "HTTP", count: 12, updated_at: "" }],
      rule_providers: [{ name: "openai-rules", kind: "rule", vehicle_type: "HTTP", count: 35, updated_at: "" }],
    };
  });
  await page.getByRole("tab", { name: "Clash", exact: true }).click();
  await page.waitForSelector("#cl-add-first");
  await page.click("#cl-add-first");
  await page.locator("#cl-ed-host").fill("192.168.1.50");
  await page.locator("#cl-ed-ctrl").fill("http://192.168.1.50:9090");
  await page.click("#cl-ed-save");
  await page.waitForSelector("#cl-region-bar");

  // 地区筛选胶囊 + 延迟统计 + Provider 栏
  assert.match(await page.locator("#cl-region-bar").innerText(), /香港/);
  assert.match(await page.locator("#cl-region-bar").innerText(), /可用 2/);
  assert.match(await page.locator("#cl-providers-bar").innerText(), /Airport-Pool/);
  await page.locator('.cl-region-pill[data-region="jp"]').click();
  assert.equal(await page.locator(".cl-node:visible").count(), 1);
  await page.locator('.cl-region-pill[data-region="all"]').click();
  assert.equal(await page.locator(".cl-node:visible").count(), 3);

  // 覆写与日志：一键启用 AI 规则包 + 添加自定义策略组 + 保存并热重载
  await page.locator('.cl-subtab-btn[data-subtab="overrides"]').click();
  await page.waitForSelector(".cl-pack-chk");
  await page.locator('.cl-pack-chk[data-pack-id="ai_core"]').check();
  await page.locator('.cl-cg-preset[data-name="AI 专线"]').click();
  await page.waitForSelector(".cl-cg-row");
  await page.click("#cl-ov-save-reload");
  await page.waitForFunction(() =>
    document.querySelector("#cl-ov-yaml")?.textContent.includes("openai.com"),
  );
  const saveCall = await page.evaluate(() => window.__test.calls.find((c) => c.cmd === "clash_overrides_save"));
  assert.equal(saveCall.args.reloadCore, true);
  assert.equal(saveCall.args.overrides.custom_groups[0].name, "AI 专线");

  // 模块总开关可一键停用（停用后自动离开 Clash 页并隐藏侧栏入口）
  await page.locator("#cl-module-toggle").click();
  await page.waitForFunction(() =>
    window.__test.calls.some((c) => c.cmd === "clash_set_module_enabled" && c.args.enabled === false),
  );
  await page.waitForFunction(() => document.querySelector('#tabs button[data-tab="clash"]')?.hidden === true);
});

test("accent palette picker and proxy Tools command preview work", async (t) => {
  const page = await openApp(t);
  // 打开设置切换强调色板
  await page.click("#btn-settings");
  await page.waitForSelector(".accent-swatch");
  await page.locator('.accent-swatch[data-accent-id="emerald"]').click();
  assert.equal(await page.evaluate(() => document.documentElement.getAttribute("data-accent")), "emerald");
  assert.equal(await page.evaluate(() => localStorage.getItem("sunet.accent")), "emerald");
  await page.keyboard.press("Escape");

  // 打开 Clash 空态工具箱，点击 Git 卡片生成预览命令
  await page.getByRole("tab", { name: "Clash", exact: true }).click();
  await page.waitForSelector("#cl-open-core-empty");
  await page.click("#cl-open-core-empty");
  await page.waitForSelector('.cl-tool-btn[data-tool="git"]');
  await page.locator('.cl-tool-btn[data-tool="git"]').click();
  await page.waitForFunction(() =>
    document.querySelector("#cl-tool-preview")?.textContent.includes("git config --global http.proxy"),
  );
});

test("clash restore previous system proxy button works in main tab and quick panel", async (t) => {
  const page = await openApp(t);
  await page.evaluate(() => {
    window.__test.clashPrevProxyLabel = "原代理 10.0.0.10:20173";
    window.__test.state.clash_prev_proxy_label = "原代理 10.0.0.10:20173";
  });
  await page.getByRole("tab", { name: "Clash", exact: true }).click();
  await page.waitForSelector("#cl-add-first");
  await page.click("#cl-add-first");
  await page.locator("#cl-ed-host").fill("127.0.0.1");
  await page.locator("#cl-ed-ctrl").fill("http://127.0.0.1:9097");
  await page.click("#cl-ed-save");
  await page.waitForSelector("#cl-restore-prev");
  assert.match(await page.locator("#cl-restore-prev").getAttribute("title"), /10\.0\.0\.10:20173/);
  await page.click("#cl-restore-prev");
  await page.waitForFunction(() =>
    window.__test.calls.some((c) => c.cmd === "clash_restore_prev_proxy"),
  );
});

async function openClashWithSavedInstance(page) {
  await page.evaluate(() => {
    const inst = {
      id: "nas-1", name: "NAS 测试机", kind: "remote", host: "192.168.1.50",
      mixed_port: 7890, http_port: 0, socks_port: 0, rule_port: 0, routing_mode: "mixed",
      controller_url: "http://192.168.1.50:9090", has_secret: false,
      allow_insecure_http_lan: true, sync_system_proxy: false, bypass: "",
      pinned_groups: ["Proxy"], pinned_nodes: ["HK-01"], is_active: true,
    };
    window.__test.clashInstances = [inst];
    window.__test.clashGroups = [
      {
        name: "Proxy", type: "Selector", now: "HK-01", pinned: true,
        nodes: [
          { name: "HK-01", type: "Trojan", udp: true, delay_ms: 42, timed_out: false, pinned: true },
          { name: "JP-Tokyo", type: "VLESS", udp: true, delay_ms: 68, timed_out: false, pinned: false },
          { name: "US-Timeout", type: "Shadowsocks", udp: false, delay_ms: null, timed_out: true, pinned: false },
        ],
      },
    ];
  });
  await page.getByRole("tab", { name: "Clash", exact: true }).click();
  await page.waitForSelector(".cl-hero");
  await page.waitForSelector('.cl-node[data-node="JP-Tokyo"]');
}

test("clash first paint fetches independent endpoints concurrently and calls overview once", async (t) => {
  const page = await openApp(t);
  await openClashWithSavedInstance(page);
  await page.waitForTimeout(250);

  const stats = await page.evaluate(() => {
    const timeline = window.__test.ipcTimeline || [];
    const overviewCalls = window.__test.calls.filter((c) => c.cmd === "clash_overview").length;
    const listCalls = window.__test.calls.filter((c) => c.cmd === "clash_list_instances").length;
    return { timeline, overviewCalls, listCalls };
  });
  assert.ok(stats.overviewCalls === 1, `expected 1 overview call on first paint, got ${stats.overviewCalls}`);
  assert.ok(stats.listCalls === 1, `expected 1 list_instances call on first paint, got ${stats.listCalls}`);
  assert.ok(stats.timeline.length >= 5, `expected >=5 timed requests, got ${stats.timeline.length}`);

  // 若并发执行，这些各耗时 60ms 的请求时间区间必然大量重叠；串行执行则总跨度 >= 5*60=300ms
  const minStart = Math.min(...stats.timeline.map((x) => x.start));
  const maxEnd = Math.max(...stats.timeline.map((x) => x.end));
  const span = maxEnd - minStart;
  assert.ok(span < 200, `expected overlapping concurrent requests (span < 200ms), got span=${Math.round(span)}ms`);
});

test("clash search/fold/group speedtest keep node DOM identity and input focus without rebuilding", async (t) => {
  const page = await openApp(t);
  await openClashWithSavedInstance(page);

  // 保存原 DOM 节点引用到 window，验证过滤/测速后引用完全不变
  await page.evaluate(() => {
    window.__nodeRefs = Array.from(document.querySelectorAll(".cl-node[data-node]"));
    window.__cardRef = document.querySelector('.cl-group[data-group="Proxy"]');
  });

  // 搜索时输入框焦点保持、节点 DOM 引用保留，仅可见性变化
  const search = page.locator("#cl-node-search");
  await search.click();
  await search.fill("JP");
  const focusKept = await page.evaluate(() => document.activeElement && document.activeElement.id === "cl-node-search");
  assert.equal(focusKept, true);
  const refsSameAfterFilter = await page.evaluate(() => {
    const now = Array.from(document.querySelectorAll(".cl-node[data-node]"));
    return window.__nodeRefs.length === now.length && window.__nodeRefs.every((el) => now.includes(el));
  });
  assert.equal(refsSameAfterFilter, true);
  assert.equal(await page.locator(".cl-node:visible").count(), 1);
  await search.fill("");
  assert.equal(await page.locator(".cl-node:visible").count(), 3);

  // 折叠只切换 class，组卡片与内部节点引用不变，且节点容器真正隐藏
  await page.locator('.cl-fold-group[data-group="Proxy"]').click();
  assert.equal(await page.locator(".cl-nodes").first().isVisible(), false);
  await page.locator('.cl-fold-group[data-group="Proxy"]').click();
  assert.equal(await page.locator(".cl-nodes").first().isVisible(), true);
  const cardSame = await page.evaluate(() => window.__cardRef === document.querySelector('.cl-group[data-group="Proxy"]'));
  assert.equal(cardSame, true);

  // 点组内测速走 clash_test_nodes 流式推送，进度可见，结束后按钮复原且节点 DOM 引用不变
  await page.evaluate(() => { window.__test.speedTestDelay = 180; });
  await page.locator('.cl-test-group[data-group="Proxy"]').click();
  await page.waitForFunction(() => {
    const btn = document.querySelector('.cl-test-group[data-group="Proxy"]');
    return btn && btn.disabled && /\d+\/\d+/.test(btn.textContent || "");
  });
  // 流式中途 JP-Tokyo 延迟已被批次推送原地刷新
  await page.waitForFunction(() => {
    const b = document.querySelector('.cl-delay-btn[data-test-node="JP-Tokyo"]');
    return b && b.textContent.includes("ms");
  }, null, { timeout: 2000 });
  await page.waitForFunction(() => {
    const btn = document.querySelector('.cl-test-group[data-group="Proxy"]');
    return btn && !btn.disabled && btn.textContent.trim() === "测速";
  });

  const afterTest = await page.evaluate(() => {
    const nodeCalls = window.__test.calls.filter((c) => c.cmd === "clash_test_nodes").length;
    const groupCalls = window.__test.calls.filter((c) => c.cmd === "clash_test_group").length;
    const now = Array.from(document.querySelectorAll(".cl-node[data-node]"));
    const sameNodes = window.__nodeRefs.length === now.length && window.__nodeRefs.every((el) => now.includes(el));
    return { nodeCalls, groupCalls, sameNodes };
  });
  assert.equal(afterTest.nodeCalls, 1);
  assert.equal(afterTest.groupCalls, 0);
  assert.equal(afterTest.sameNodes, true);

  // 切换「稳定优选」排序按钮：节点 DOM 元素仍复用，只重排顺序
  await page.evaluate(() => {
    for (const n of window.__nodeRefs) n.history_ms = [30, 32, 28];
  });
  await page.locator('.cl-sort-btn[data-sort="stable"]').click();
  const stableOrder = await page.locator(".cl-node:visible").evaluateAll((els) => els.map((e) => e.dataset.node));
  assert.equal(stableOrder.length, 3);
  const refsKeptAfterSort = await page.evaluate(() => {
    const now = Array.from(document.querySelectorAll(".cl-node[data-node]"));
    return window.__nodeRefs.every((el) => now.includes(el));
  });
  assert.equal(refsKeptAfterSort, true);
});

test("clash rule preview offline check jumps to trace and connections refresh updates rows in place", async (t) => {
  const page = await openApp(t);
  await openClashWithSavedInstance(page);

  // 规则速查：命中目标 + 前置不确定规则提示 + 一键四层对照
  await page.locator('.cl-subtab-btn[data-subtab="rules"]').click();
  await page.waitForSelector("#cl-rule-run");
  await page.locator("#cl-rule-query").fill("https://www.google.com:443/search");
  await page.click("#cl-rule-run");
  await page.waitForSelector(".cl-rule-result-box");
  assert.match(await page.locator(".cl-rule-result-box").innerText(), /Proxy/);
  assert.equal(await page.locator(".cl-rule-uncertain").isVisible(), true);
  await page.locator('.cl-rule-verify[data-host]').first().click();
  await page.waitForSelector(".cl-trace-layer");
  assert.equal(await page.locator("#cl-trace-input").inputValue(), "www.google.com");

  // 连接页：开启自动刷新后每 1.5s 轮询，行级原地更新保留 <tr> DOM 引用且速率差分生效
  await page.locator('.cl-subtab-btn[data-subtab="connections"]').click();
  await page.waitForSelector("tr.cl-conn-row[data-rk], .cl-conn-table tbody tr[data-rk]");
  const pollBefore = await page.evaluate(() => window.__test.connPollCount || 0);
  await page.evaluate(() => { window.__connTr = document.querySelector(".cl-conn-table tbody tr[data-rk]"); });
  await page.waitForTimeout(1800);
  const connResult = await page.evaluate(() => ({
    polls: window.__test.connPollCount || 0,
    sameTr: window.__connTr === document.querySelector(".cl-conn-table tbody tr[data-rk]"),
    summary: document.querySelector("#cl-conn-summary")?.textContent || "",
    hasRateCell: !!document.querySelector(".cl-conn-table tbody tr[data-rk]"),
  }));
  assert.ok(connResult.polls > pollBefore, `expected auto poll (${pollBefore} -> ${connResult.polls})`);
  assert.equal(connResult.sameTr, true, "connection <tr> element must be reused across polls");
  assert.match(connResult.summary, /实时/);
});

test("clash underline subnav reuses SWR cache, reorders core cards, and skips banner pseudo-nodes", async (t) => {
  const page = await openApp(t);
  await page.evaluate(() => {
    window.__test.clashInstances = [{
      id: "nas-1", name: "测试节点机", kind: "remote", host: "192.168.1.50",
      mixed_port: 7890, http_port: 0, socks_port: 0, rule_port: 0, routing_mode: "mixed",
      controller_url: "http://192.168.1.50:9090", has_secret: false,
      allow_insecure_http_lan: true, sync_system_proxy: false, bypass: "",
      pinned_groups: ["Proxy"], pinned_nodes: ["HK-01"], is_active: true,
    }];
    window.__test.clashGroups = [{
      name: "Proxy", type: "Selector", now: "HK-01", pinned: true,
      nodes: [
        { name: "剩余流量：88 GB", type: "Shadowsocks", udp: false, delay_ms: null, timed_out: true, pinned: false },
        { name: "HK-01", type: "Trojan", udp: true, delay_ms: 42, timed_out: false, pinned: true },
        { name: "JP-Tokyo", type: "VLESS", udp: true, delay_ms: 68, timed_out: false, pinned: false },
      ],
    }];
  });
  await page.getByRole("tab", { name: "Clash", exact: true }).click();
  await page.waitForSelector("#cl-exit-strip");

  // 子导航必须独立位于 .cl-hero 外，呈现下划线标签栏
  const subnavLayout = await page.evaluate(() => ({
    inHero: !!document.querySelector(".cl-hero .cl-subnav"),
    outsideHero: !!document.querySelector(".cl-subnav .cl-subtab-btn"),
    navNodeCount: document.querySelector("#cl-nav-node-count")?.textContent?.trim(),
    regionAllText: document.querySelector('.cl-region-pill[data-region="all"]')?.textContent?.trim(),
    visibleNodes: Array.from(document.querySelectorAll(".cl-node")).filter((el) => !el.hidden).map((el) => el.dataset.node),
  }));
  assert.equal(subnavLayout.inHero, false, ".cl-subnav must sit outside .cl-hero");
  assert.equal(subnavLayout.outsideHero, true);
  assert.equal(subnavLayout.navNodeCount, "2", "banner pseudo-node excluded from badge");
  assert.equal(subnavLayout.regionAllText, "全部 (2)", "region count matches filtered real nodes");
  assert.deepEqual(subnavLayout.visibleNodes, ["HK-01", "JP-Tokyo"]);

  // 全部测速自动跳过「剩余流量」假节点
  await page.click("#cl-test-all");
  await page.waitForFunction(() => window.__test.calls.some((c) => c.cmd === "clash_test_nodes"));
  const tested = await page.evaluate(() => window.__test.calls.find((c) => c.cmd === "clash_test_nodes").args.names);
  assert.deepEqual(tested.sort(), ["HK-01", "JP-Tokyo"]);

  // 切换到「订阅与内核」必须复用 SWR 缓存（不再额外发 clash_overview），且内置内核卡片排在订阅与工具箱之前
  const ovBefore = await page.evaluate(() => window.__test.calls.filter((c) => c.cmd === "clash_overview").length);
  await page.locator('.cl-subtab-btn[data-subtab="core"]').click();
  await page.waitForSelector("#cl-core-save");
  const coreCheck = await page.evaluate(() => ({
    ovAfter: window.__test.calls.filter((c) => c.cmd === "clash_overview").length,
    headings: Array.from(document.querySelectorAll("#view .card h2")).map((el) => el.textContent?.trim() || ""),
  }));
  assert.equal(coreCheck.ovAfter, ovBefore, "switching to core subtab must reuse SWR overview cache");
  assert.match(coreCheck.headings[0] ?? "", /内置 Mihomo 内核/, "core card must come first");
  assert.match(coreCheck.headings[1] ?? "", /Clash 订阅管理/, "subscription card must come second");
  assert.match(coreCheck.headings[2] ?? "", /GeoIP \/ GeoSite 规则库在线更新/, "geo updater card must follow subscriptions");
  assert.match(coreCheck.headings[coreCheck.headings.length - 1] ?? "", /代理快捷工具箱/, "toolbox card must come last");
  assert.equal(await page.locator("#cl-geo-card").isVisible(), true);
  await page.click("#cl-core-check-update");
  await page.waitForSelector("#cl-core-online-update");
  assert.match(await page.locator("#cl-core-online-update").innerText(), /v1\.19\.37/);
  await page.click("#cl-geo-update-all");
  await page.waitForFunction(() => window.__test.calls.some((c) => c.cmd === "clash_geo_update"));
  await page.getByRole("tab", { name: "方案", exact: true }).click();
  await page.waitForSelector("#pf-refresh");
  assert.equal(await page.locator("#pf-panel").count(), 0, "快捷面板 button must be removed from profiles page");
});

test("settings Clash switch completely hides sidebar tab, footer pill, command palette entries, and leaves Clash view", async (t) => {
  const page = await openApp(t);
  await page.evaluate(() => {
    window.__test.clashInstances = [{
      id: "nas-1", name: "测试节点机", kind: "remote", host: "192.168.1.50",
      mixed_port: 7890, http_port: 0, socks_port: 0, rule_port: 0, routing_mode: "mixed",
      controller_url: "http://192.168.1.50:9090", has_secret: false,
      allow_insecure_http_lan: true, sync_system_proxy: false, bypass: "",
      pinned_groups: [], pinned_nodes: [], is_active: true,
    }];
    window.__test.state.clash_module_enabled = true;
    window.__test.state.clash_enabled = true;
    window.__test.state.clash_has_instance = true;
    window.__test.state.clash_health = { instance_id: "nas-1", instance_name: "测试节点机", status: "online", mode: "rule" };
  });
  await page.evaluate(() => window.__sunetRefresh(false));
  await page.waitForSelector('#tabs button[data-tab="clash"]:not([hidden])');
  await page.waitForSelector("#status-clash:not([hidden])");

  // 进入 Clash 标签页后再去设置里关闭 Clash 模块
  await page.getByRole("tab", { name: "Clash", exact: true }).click();
  await page.waitForSelector(".cl-hero");
  await page.click("#btn-settings");
  await page.waitForSelector("#set-clash-enabled");
  assert.equal(await page.locator("#set-clash-enabled").isChecked(), true);

  await page.locator("#set-clash-enabled").evaluate((box) => {
    box.checked = false;
    box.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await page.waitForFunction(() => document.querySelector('#tabs button[data-tab="clash"]')?.hidden === true);
  assert.equal(await page.locator('#tabs button[data-tab="clash"]').isVisible(), false);
  assert.equal(await page.locator("#status-clash").isVisible(), false);
  assert.equal(await page.locator("#view").getAttribute("data-tab"), "profiles", "active view must leave disabled Clash tab");

  // 关闭设置弹层后打开命令面板，应完全不含 Clash 入口与域名诊断
  await page.keyboard.press("Escape");
  await page.click("#btn-cmd-palette");
  await page.waitForSelector(".cmd-input");
  const listText = await page.locator(".cmd-list").innerText();
  assert.doesNotMatch(listText, /Clash/);
  await page.locator(".cmd-input").fill("example.org");
  const domainText = await page.locator(".cmd-list").innerText();
  assert.doesNotMatch(domainText, /诊断域名/);
  await page.keyboard.press("Escape");

  // 重新开启 Clash 模块，侧栏入口立即恢复
  await page.click("#btn-settings");
  await page.waitForSelector("#set-clash-enabled");
  await page.locator("#set-clash-enabled").evaluate((box) => {
    box.checked = true;
    box.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await page.waitForFunction(() => document.querySelector('#tabs button[data-tab="clash"]')?.hidden === false);
  assert.equal(await page.locator('#tabs button[data-tab="clash"]').isVisible(), true);
});
