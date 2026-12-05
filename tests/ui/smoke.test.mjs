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
    const netoptView = {
      available: true, version: "test", generated_at: "2026-11-24T00:00:00Z", mode: "audit",
      summary: { ok: 1, warn: 1, fail: 0, unsupported: 0 },
      sections: [{
        id: "dns", title: "DNS", supported: true, status: "warn",
        findings: [{ code: "dns_slow", level: "warn", message: "DNS 待优化" }],
        plan: [{ desc: "更新 DNS", argv: ["netsh"], needs_admin: false, restorable: true }],
      }],
      exit_code: 0, plan_fingerprint: "a".repeat(64), needs_admin: false,
    };
    window.__test = {
      proxy, profile, state, calls: [], delayHosts: false, delayNetopt: false, proxyResult: null,
      netoptView, netoptAudits: [], netoptOptimizeResult: null, netoptRollbackResult: null,
    };
    let callback = 0;
    window.__TAURI_INTERNALS__ = {
      transformCallback() { return ++callback; }, unregisterCallback() {},
      async invoke(cmd, args) {
        window.__test.calls.push({ cmd, args });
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
        if (cmd === "shortcut_status") return {};
        if (cmd === "profile_save") { Object.assign(profile, args.profile); return [profile]; }
        if (cmd === "proxy_set") return window.__test.proxyResult || { ok: true, steps: [], message: "切换完成" };
        if (cmd === "netopt_audit") {
          window.__test.netoptAudits.push(window.__test.netoptView.plan_fingerprint);
          if (window.__test.delayNetopt) await new Promise((resolve) => setTimeout(resolve, 1000));
          return window.__test.netoptView;
        }
        if (cmd === "netopt_optimize") return window.__test.netoptOptimizeResult || { ok: true, steps: [], rolled_back: false, recovery_required: false, message: "优化完成", prompted: false };
        if (cmd === "netopt_rollback") return window.__test.netoptRollbackResult || { ok: true, steps: [], rolled_back: true, recovery_required: false, message: "回滚完成", prompted: false };
        if (cmd === "logs_recent") return Array.from({ length: 100 }, (_, i) => ({ ts: `12:00:${i}`, level: "info", target: "test", message: `日志 ${i}` }));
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

test("netopt confirms the audited fingerprint without unnecessary elevation", async (t) => {
  const page = await openApp(t);
  await page.click("#btn-netopt");
  const modal = page.locator(".modal").filter({ hasText: "网络优化" });
  await modal.getByRole("button", { name: "一键优化", exact: true }).waitFor();
  assert.match(await modal.innerText(), /将以普通权限本地执行/);
  assert.doesNotMatch(await modal.innerText(), /需要一次管理员授权/);
  await modal.getByRole("button", { name: "一键优化", exact: true }).click();
  await page.waitForFunction(() => window.__test.calls.some((c) => c.cmd === "netopt_optimize"));
  const call = await page.evaluate(() => window.__test.calls.find((c) => c.cmd === "netopt_optimize"));
  assert.equal(call.args.fingerprint, "a".repeat(64));
  assert.equal(call.args.only, null);
});

test("netopt plan drift requires a fresh audit and new confirmation", async (t) => {
  const page = await openApp(t);
  await page.evaluate(() => {
    window.__test.netoptOptimizeResult = {
      ok: false, steps: [{ kind: "netopt", applied: false, verified: false, message: "[E4005] 网络优化计划已变化" }],
      rolled_back: false, recovery_required: false, message: "计划已变化，未执行任何写入", prompted: false,
    };
  });
  await page.click("#btn-netopt");
  await page.getByRole("button", { name: "一键优化", exact: true }).waitFor();
  await page.evaluate(() => {
    window.__test.netoptView = { ...window.__test.netoptView, plan_fingerprint: "b".repeat(64) };
  });
  await page.getByRole("button", { name: "一键优化", exact: true }).click();
  await page.waitForFunction(() => window.__test.netoptAudits.length === 2);
  assert.deepEqual(await page.evaluate(() => window.__test.netoptAudits), ["a".repeat(64), "b".repeat(64)]);
  assert.equal(await page.evaluate(() => window.__test.calls.filter((c) => c.cmd === "netopt_optimize").length), 1);
  await page.getByRole("button", { name: "一键优化", exact: true }).click();
  await page.waitForFunction(() => window.__test.calls.filter((c) => c.cmd === "netopt_optimize").length === 2);
  const fingerprints = await page.evaluate(() => window.__test.calls.filter((c) => c.cmd === "netopt_optimize").map((c) => c.args.fingerprint));
  assert.deepEqual(fingerprints, ["a".repeat(64), "b".repeat(64)]);
});

test("netopt rollback controls require confirmation and preserve their targets", async (t) => {
  const page = await openApp(t);
  await page.click("#btn-netopt");
  await page.getByRole("button", { name: "回滚最近一次", exact: true }).click();
  await page.getByRole("button", { name: "确认回滚", exact: true }).click();
  await page.waitForFunction(() => window.__test.calls.some((c) => c.cmd === "netopt_rollback"));
  assert.equal(await page.evaluate(() => window.__test.calls.find((c) => c.cmd === "netopt_rollback").args.to), "latest");
  await page.getByRole("button", { name: "关闭", exact: true }).click();

  await page.click("#btn-netopt");
  await page.getByRole("button", { name: "回滚到基线", exact: true }).click();
  await page.getByRole("button", { name: "确认回滚", exact: true }).click();
  await page.waitForFunction(() => window.__test.calls.filter((c) => c.cmd === "netopt_rollback").length === 2);
  assert.equal(await page.evaluate(() => window.__test.calls.filter((c) => c.cmd === "netopt_rollback")[1].args.to), "baseline");
});

test("quick netopt carries fingerprint and only re-audits after user request", async (t) => {
  const page = await openApp(t, "/quick.html");
  await page.click("#q-netopt");
  await page.locator("#ic-ok").waitFor();
  assert.match(await page.locator(".inline-confirm").innerText(), /将以普通权限本地执行/);
  await page.click("#ic-ok");
  await page.waitForFunction(() => window.__test.calls.some((c) => c.cmd === "netopt_optimize"));
  assert.equal(await page.evaluate(() => window.__test.calls.find((c) => c.cmd === "netopt_optimize").args.fingerprint), "a".repeat(64));
  await page.evaluate(() => {
    window.__test.netoptOptimizeResult = { ok: false, steps: [], rolled_back: false, recovery_required: false, message: "[E4005] 网络优化计划已变化", prompted: false };
  });
  await page.click("#q-netopt");
  await page.click("#ic-ok");
  await page.locator("#ic-ok").filter({ hasText: "重新巡检" }).waitFor();
  assert.equal(await page.evaluate(() => window.__test.netoptAudits.length), 2);
  await page.locator("#ic-ok").filter({ hasText: "重新巡检" }).click();
  await page.waitForFunction(() => window.__test.netoptAudits.length === 3);
});

test("quick delayed refresh does not erase a pending netopt confirmation", async (t) => {
  const page = await openApp(t, "/quick.html");
  await page.evaluate(() => { window.__test.delayNetopt = true; });
  await page.click("#q-netopt");
  await page.locator("#ic-ok").waitFor();
  await page.waitForTimeout(800); // 跨过 bootQuick 的 1600ms 延迟刷新
  assert.equal(await page.locator(".inline-confirm").count(), 1);
  assert.match(await page.locator(".inline-confirm").innerText(), /将以普通权限本地执行/);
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
