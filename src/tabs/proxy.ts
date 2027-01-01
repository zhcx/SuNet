// 代理标签页（设计方案 §3）

import {
  api,
  errText,
  isSunetPacUrl,
  paintProxyEndpoints,
  proxyEndpoints,
  type ProxyView,
} from "../api";
import type { TabCtx } from "../main";
import * as ui from "../ui";
import * as os from "../platform";

export async function renderProxy(root: HTMLElement, ctx: TabCtx): Promise<void> {
  const view: ProxyView = await api.proxyGet();
  const st = view.state;
  const last = readLastForm();
  // 逐协议落点：三个协议都**可选**（留空 = 关闭该协议，两平台三个开关互相独立），至少要填一个
  const splitEp = (v?: string | null) => {
    if (!v) return { host: "", port: "" };
    const s = v.trim();
    if (!s) return { host: "", port: "" };
    if (s.startsWith("[")) {
      const end = s.indexOf("]");
      if (end > 0) {
        const host = s.slice(0, end + 1);
        const tail = s.slice(end + 1).trim();
        const port = tail.startsWith(":") ? tail.slice(1).trim() : "";
        return { host, port };
      }
      return { host: s, port: "" };
    }
    // Bare IPv6 address (contains multiple colons without brackets) has no port suffix.
    const first = s.indexOf(":");
    const last = s.lastIndexOf(":");
    if (first === -1) return { host: s, port: "" };
    if (first !== last) return { host: s, port: "" };
    return { host: s.slice(0, last), port: s.slice(last + 1) };
  };
  // 兼容旧版只记录原始 ProxyServer 的状态；先按协议解析，再拆地址与端口。
  // SOCKS / HTTPS 的落点不能回填到 HTTP，也不能把 socks= 前缀当成主机名。
  const endpoints = proxyEndpoints(st);
  const http0 = splitEp(endpoints.find((e) => e.label === "HTTP")?.addr);
  const https0 = splitEp(endpoints.find((e) => e.label === "HTTPS")?.addr);
  const socks0 = splitEp(endpoints.find((e) => e.label === "SOCKS")?.addr);
  const host = last.host ?? http0.host;
  const port = last.port ?? http0.port;
  const httpsHost = last.https_host ?? https0.host;
  const httpsPort = last.https_port ?? https0.port;
  const socksHost = last.socks_host ?? socks0.host;
  const socksPort = last.socks_port ?? socks0.port;
  const bypass = last.bypass ?? st.bypass;
  const readonly = !!ctx.state.read_only;

  const cl = ctx.state.clash_proxy_link;

  // pi-lens-ignore: no-inner-html-js -- 动态内容均经 esc/ui.esc 转义后拼接（项目统一模板写法）
  root.innerHTML = `
    <div class="card">
      <h2>${os.PROXY_TITLE}</h2>
      <p class="hint">${os.PROXY_HINT}</p>

      ${
        cl
          ? `<div class="banner info" style="margin-bottom:12px">
              <span class="grow">当前系统代理已由 Clash「<b>${ui.esc(cl.instance_name)}</b>」（${ui.esc(cl.mode_label)} → <code>${ui.esc(cl.endpoint)}</code>）联动接管。</span>
              <button type="button" class="sm" id="px-go-clash">前往 Clash 页</button>
            </div>`
          : ""
      }

      <div class="row-between" style="margin-bottom:12px">
        <div>
          <div class="kv"><span class="k">当前状态</span><span id="px-state"></span></div>
          <div class="kv"><span class="k">落点</span><span id="px-eps"></span></div>
          <div class="kv"><span class="k">PAC</span><span id="px-pac"></span></div>
        </div>
        <div class="actions">
          <button id="px-undo" class="ghost" ${view.can_undo ? "" : "disabled"}>撤销上次清除</button>
        </div>
      </div>

      <div class="field-grid">
        <span>HTTP 代理</span>
        <div class="proxy-addr-row">
          <input type="text" id="px-host" value="${ui.esc(host)}" placeholder="留空 = 不启用；IPv6 写 ::1 或 [::1]" />
          <input type="number" id="px-port" min="1" max="65535" value="${ui.esc(port)}" placeholder="7890" />
          <button type="button" class="sm" id="px-sync-http" title="适合 NAS 混合端口：把 HTTP 的地址和端口同步到 HTTPS 与 SOCKS">同步到 HTTPS/SOCKS</button>
        </div>
        <span>HTTPS 代理</span>
        <div class="proxy-addr-row">
          <input type="text" id="px-https-host" value="${ui.esc(httpsHost)}" placeholder="留空 = 不启用" />
          <input type="number" id="px-https-port" min="1" max="65535" value="${ui.esc(httpsPort)}" placeholder="7891" />
        </div>
        <span>SOCKS 代理</span>
        <div class="proxy-addr-row">
          <input type="text" id="px-socks-host" value="${ui.esc(socksHost)}" placeholder="留空 = 不启用" />
          <input type="number" id="px-socks-port" min="1" max="65535" value="${ui.esc(socksPort)}" placeholder="1080" />
        </div>
        <span>绕过列表</span>
        <input type="text" id="px-bypass" value="${ui.esc(bypass)}" />
      </div>

      <div style="margin:12px 0">
        <label class="switch"><input type="checkbox" id="px-probe" ${view.probe_before_enable ? "checked" : ""} /><span class="track"></span>
          <span>开启前做协议级连通性自检（并发检查 HTTP / HTTPS CONNECT / SOCKS5，失败会拒绝开启并说明原因）</span></label>
      </div>

      <div class="actions">
        <button class="primary" id="px-enable" ${readonly ? "disabled" : ""}>开启代理</button>
        <button id="px-disable" ${readonly ? "disabled" : ""}>关闭代理（按接管前快照还原）</button>
        <button class="danger" id="px-clear" ${readonly ? "disabled" : ""}>清除代理设置（彻底清零）</button>
        ${hasStoredDraft() ? '<button class="ghost" id="px-clear-draft">清除草稿</button>' : ""}
      </div>
      <p class="hint" style="margin-top:10px">
        「清除代理设置」会同时删除 <code>AutoConfigURL</code>（PAC），
        不区分代理来源 —— 公司 VPN / 企业网关写入的代理配置也会一起被抹掉。
        因此它自带 5 秒撤销窗口，主界面也保留常驻的「撤销上次清除」入口。
      </p>
    </div>

    <div class="card" id="px-report" hidden>
      <h2>上次操作结果</h2>
      <div id="px-report-body"></div>
    </div>

    <div class="card">
      <h2>生效范围与盲区</h2>
      <p class="hint">这张表决定了"开了代理为什么有些程序没走"。工具只承诺它承诺的事。</p>
      <table>
        <thead><tr><th style="width:60%">应用</th><th>是否跟随系统代理</th></tr></thead>
        <tbody>
          ${view.scope
            .map(
              ([app, follows]) =>
                `<tr><td>${ui.esc(app)}</td><td class="${follows.startsWith("不跟随") ? "faint" : ""}">${ui.esc(follows)}</td></tr>`,
            )
            .join("")}
        </tbody>
      </table>
      <details class="help">
        <summary>为什么有的程序不跟随？</summary>
        <div style="margin-top:6px">
          ${os.PROXY_SCOPE_WHY}
        </div>
      </details>
    </div>
  `;

  const stateEl = root.querySelector("#px-state")!;
  const epsEl = root.querySelector("#px-eps")!;
  const pacEl = root.querySelector("#px-pac")!;
  const renderState = (s: ProxyView) => {
    const link = ctx.state.clash_proxy_link;
    const isOurPac = s.state.pac_present && (!!link?.is_pac || isSunetPacUrl(s.state.autoconfig_url));
    if (link) {
      stateEl.textContent = link.is_pac
        ? `已开启（Clash「${link.instance_name}」· ${link.mode_label}）`
        : `已开启（Clash「${link.instance_name}」· ${link.mode_label} · ${proxyEndpoints(s.state).length} 个协议）`;
      (stateEl as HTMLElement).className = "ok-text";
    } else if (isOurPac) {
      stateEl.textContent = "已开启（SuNet GFWList 分流 PAC）";
      (stateEl as HTMLElement).className = "ok-text";
    } else if (s.state.pac_present) {
      stateEl.textContent = "外部 PAC 接管中（手动代理不生效）";
      (stateEl as HTMLElement).className = "warn-text";
    } else {
      stateEl.textContent = s.state.enable
        ? `已开启（${proxyEndpoints(s.state).length} 个协议）`
        : "已关闭";
      (stateEl as HTMLElement).className = s.state.enable ? "ok-text" : "muted";
    }
    // 落点逐协议列出：macOS 三个开关互相独立，只报一个地址会让人以为只走了一个代理
    if (link?.is_pac) {
      epsEl.textContent = `${link.endpoint}（GFWList PAC 分流）`;
    } else {
      paintProxyEndpoints(epsEl, s.state);
    }
    if (isOurPac) {
      pacEl.textContent = "SuNet GFWList 分流 PAC（运行中）";
      (pacEl as HTMLElement).className = "ok-text";
    } else if (s.state.pac_present) {
      pacEl.textContent = "存在外部 PAC（优先级高于手动代理，会使「关闭代理」失效）";
      (pacEl as HTMLElement).className = "warn-text";
    } else {
      pacEl.textContent = "无";
      (pacEl as HTMLElement).className = "muted";
    }
  };
  renderState(view);
  root.querySelector("#px-go-clash")?.addEventListener("click", () => ctx.navigate("clash"));

  const showReport = (report: import("../api").ApplyReport) => {
    lastReport = report;
    const box = root.querySelector("#px-report") as HTMLElement;
    const body = root.querySelector("#px-report-body") as HTMLElement;
    box.hidden = false;
  // pi-lens-ignore: no-inner-html-js -- 动态内容均经 esc/ui.esc 转义后拼接（项目统一模板写法）
    body.innerHTML = `<div class="muted" style="margin-bottom:8px">${ui.esc(
      report.message,
    )}</div>${ui.stepsHtml(report.steps)}`;
  };
  if (lastReport) showReport(lastReport);

  // 地址与端口都为空 = 该协议不启用（读不到元素时兜底为 undefined）
  const ep = (hSel: string, pSel: string) => {
    const h = (root.querySelector(hSel) as HTMLInputElement | null)?.value.trim() ?? "";
    const p = Number((root.querySelector(pSel) as HTMLInputElement | null)?.value || 0);
    return h || p ? { host: h, port: p } : undefined;
  };
  const val = (sel: string) => (root.querySelector(sel) as HTMLInputElement | null)?.value ?? "";

  const config = () => {
    // HTTP 也是可选的：留空 = 关闭该协议（macOS 三个开关互相独立）
    const http = ep("#px-host", "#px-port");
    return {
      enable: true,
      host: http?.host ?? "",
      port: http?.port ?? 0,
      https: ep("#px-https-host", "#px-https-port"),
      socks: ep("#px-socks-host", "#px-socks-port"),
      bypass: val("#px-bypass").trim(),
      force: false,
    };
  };

  const saveForm = () => {
    writeLastForm({
      host: val("#px-host"),
      port: val("#px-port"),
      https_host: val("#px-https-host"),
      https_port: val("#px-https-port"),
      socks_host: val("#px-socks-host"),
      socks_port: val("#px-socks-port"),
      bypass: val("#px-bypass"),
    });
  };

  root.querySelectorAll<HTMLInputElement>(".field-grid input").forEach((input) => {
    input.addEventListener("input", saveForm);
  });
  root.querySelector("#px-sync-http")?.addEventListener("click", () => {
    const h = val("#px-host").trim();
    const p = val("#px-port").trim();
    if (!h || !p) {
      ui.toast("warn", "请先填写 HTTP 代理的地址与端口", "再点击「同 HTTP」同步到 HTTPS / SOCKS");
      return;
    }
    const setVal = (sel: string, v: string) => {
      const el = root.querySelector<HTMLInputElement>(sel);
      if (el) el.value = v;
    };
    setVal("#px-https-host", h);
    setVal("#px-https-port", p);
    setVal("#px-socks-host", h);
    setVal("#px-socks-port", p);
    saveForm();
    ui.toast("info", "已同步混合端口", `HTTPS 与 SOCKS 已设为 ${h}:${p}`);
  });
  root.querySelector("#px-clear-draft")?.addEventListener("click", () => {
    clearStoredDraft();
    ui.toast("info", "已清除代理草稿", "下次打开将按系统当前状态回填");
    void ctx.refresh(true);
  });

  root.querySelector("#px-enable")?.addEventListener("click", async () => {
    if (enabling) return;
    const cfg = config();
    saveForm();
    // HTTP 也是可选的：留空 = 关闭该协议（两平台的三个协议互相独立）
    const http = cfg.host || cfg.port ? { host: cfg.host, port: cfg.port } : undefined;
    const pairs: Array<[string, { host: string; port: number } | undefined]> = [
      ["HTTP", http],
      ["HTTPS", cfg.https],
      ["SOCKS", cfg.socks],
    ];
    // 逐协议成对校验：只填一半会让"这个协议到底开不开"变得含糊
    const half = pairs.find(([, e]) => e && (!e.host || !e.port));
    if (half) {
      ui.toast("error", `${half[0]} 代理的地址与端口要成对填写`, "整套留空表示关闭该协议");
      return;
    }
    if (!pairs.some(([, e]) => e)) {
      ui.toast(
        "error",
        "至少填写一个代理协议",
        "HTTP / HTTPS / SOCKS 三个都留空 = 不开代理",
      );
      return;
    }
    const probe = (root.querySelector("#px-probe") as HTMLInputElement).checked;
    enabling = true;
    const button = root.querySelector<HTMLButtonElement>("#px-enable")!;
    button.disabled = true;
    button.textContent = "正在应用…";
    try {
      // 只有真会弹授权框的平台才提前说明（macOS 的 networksetup 需要 root）；
      // Windows 写 HKCU 全程静默，多一个"需要管理员权限"的弹层只会让人以为要输密码。
      const okElev = await ui.elevationNotice(
        "即将开启系统代理",
        os.PROXY_NEEDS_ADMIN && ctx.state.settings.confirm_elevation_notice,
      );
      if (!okElev) return;
      patchSettings(ctx, { proxy_probe_before_enable: probe });
      const r = await api.proxySet(cfg, probe);
      showReport(r);
      if (!r.ok && r.steps.some((step) => step.message.includes("[E3001]"))) {
        // 探测失败：给出"仍然开启"的明确出口（高级用户，明确知情）
        const reason = r.steps.map((s) => s.message).join("\n");
        const force = await ui.confirmModal({
          title: "开启失败",
          body: `${reason}\n\n仍然开启的话，所有遵循系统代理的应用都会无法联网。`,
          confirmText: "仍然开启",
          danger: true,
        });
        if (force) {
          const r2 = await api.proxySet({ ...cfg, force: true }, false);
          showReport(r2);
        }
      } else if (!r.ok && r.steps.some((step) => step.message.includes("[E3005]"))) {
        // PAC 优先级高于手动代理；未经明确确认不得静默删除企业配置。
        const disablePac = await ui.confirmModal({
          title: "PAC 正在覆盖手动代理",
          body: `${r.message}\n\n停用后，原本由 PAC 分流的网站会改为遵循这里填写的手动代理；公司 VPN / 企业网关配置可能受影响。`,
          confirmText: "停用 PAC 并开启",
          danger: true,
        });
        if (disablePac) {
          const r2 = await api.proxySet({ ...cfg, disable_pac: true }, probe);
          showReport(r2);
          if (r2.ok) ui.toast("info", "代理已开启", "PAC 已停用，Chromium 系应用通常无需重启即生效");
        }
      } else if (r.ok) {
        ui.toast("info", "代理已开启", "Chromium 系应用通常无需重启即生效");
      }
      await ctx.refresh(true);
    } catch (e) {
      ui.toast("error", "开启失败", errText(e));
    } finally {
      enabling = false;
      button.disabled = readonly;
      button.textContent = "开启代理";
    }
  });

  root.querySelector("#px-disable")?.addEventListener("click", async () => {
    try {
      const r = await api.proxySet(
        { enable: false, host: "", port: 0, bypass: "", force: false },
        false,
      );
      showReport(r);
      await ctx.refresh(true);
    } catch (e) {
      ui.toast("error", "关闭失败", errText(e));
    }
  });

  root.querySelector("#px-clear")?.addEventListener("click", async () => {
    const yes = await ui.confirmModal({
      title: "彻底清除系统代理设置？",
      body: os.IS_MACOS
        ? "将执行：关闭 HTTP / HTTPS / SOCKS 三个代理开关，并关闭自动代理（PAC）。\n\n这个操作不区分代理来源，公司 VPN / 企业网关的代理配置也会被一起抹掉。清除后 5 秒内可撤销。"
        : "将执行：ProxyEnable=0、删除 AutoConfigURL、清空 ProxyServer，保留绕过列表。\n\n这个操作不区分代理来源，公司 VPN / 企业网关的代理配置也会被一起抹掉。清除后 5 秒内可撤销。",
      confirmText: "清除",
      danger: true,
    });
    if (!yes) return;
    try {
      await api.proxyClear();
      ui.toast(
        "warn",
        "已清除系统代理设置",
        "5 秒内可撤销",
        [{ label: "撤销", run: () => void undo() }],
        6000,
      );
      await ctx.refresh(true);
      setTimeout(() => void ctx.refresh(false), 5500);
    } catch (e) {
      ui.toast("error", "清除失败", errText(e));
    }
  });

  const undo = async () => {
    try {
      await api.proxyUndoClear();
      ui.toast("info", "已撤销", "系统代理配置已原样写回");
      await ctx.refresh(true);
    } catch (e) {
      ui.toast("error", "撤销失败", errText(e));
    }
  };
  root.querySelector("#px-undo")?.addEventListener("click", () => void undo());
}

// 表单在标签页切换后保留草稿（避免反复输入）
const DRAFT_KEY = "sunet.proxyDraft.v1";
type ProxyDraft = {
  host?: string;
  port?: string;
  https_host?: string;
  https_port?: string;
  socks_host?: string;
  socks_port?: string;
  bypass?: string;
};
let draft: ProxyDraft = {};
let enabling = false;
let lastReport: import("../api").ApplyReport | null = null;

function readLastForm(): ProxyDraft {
  try {
    const raw = localStorage.getItem(DRAFT_KEY);
    if (!raw) return draft;
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return draft;
    const valid = Object.fromEntries(
      Object.entries(parsed).filter(
        ([key, value]) =>
          [
            "host",
            "port",
            "https_host",
            "https_port",
            "socks_host",
            "socks_port",
            "bypass",
          ].includes(key) && typeof value === "string",
      ),
    ) as ProxyDraft;
    draft = valid;
  } catch {
    // 隐私模式 / 损坏的存储内容不影响表单使用，退回内存草稿。
  }
  return draft;
}

function hasStoredDraft(): boolean {
  return Object.values(readLastForm()).some((v) => v !== "");
}

function writeLastForm(v: ProxyDraft) {
  draft = v;
  try {
    localStorage.setItem(DRAFT_KEY, JSON.stringify(v));
  } catch {
    // 存储不可用时保留当前页面内的草稿。
  }
}

function clearStoredDraft() {
  draft = {};
  try {
    localStorage.removeItem(DRAFT_KEY);
  } catch {
    // 内存草稿已清空，存储失败无需打断界面。
  }
}

function patchSettings(ctx: TabCtx, patch: Record<string, unknown>): void {
  void api
    .settingsSave({ ...ctx.state.settings, ...patch } as never)
    .catch(() => undefined);
}
