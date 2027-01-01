// 速网 SuNet 前端入口：外壳、路由、状态栏、事件桥

import { listen } from "@tauri-apps/api/event";
import { api, errText, proxyEndpoints, type AppStateView, type Settings } from "./api";
import * as ui from "./ui";
import { initAccent, initTheme, onThemeChange } from "./theme";
import { icon } from "./icons";
import { renderHosts, updateHosts } from "./tabs/hosts";
import { renderProxy } from "./tabs/proxy";
import {
  applyClashDelayBatch,
  appendClashLogDom,
  copyClashTerminalEnv,
  getCachedClashOverview,
  invalidateClashView,
  primeClashView,
  renderClash,
  setPendingTraceDomain,
  stopClashTimers,
  updateClash,
  updateClashTrafficDom,
} from "./tabs/clash";
import { openCommandPalette, type PaletteAction } from "./components/cmd-palette";
import { renderDns } from "./tabs/dns";
import { renderProfiles } from "./tabs/profiles";
import { renderLogs } from "./tabs/logs";
import { openSettingsModal } from "./settings";
import { openOptimizeModal } from "./netopt";
import * as os from "./platform";

// 主窗口入口；快捷面板走 src/quick-main.ts（独立 HTML 入口）

export interface TabCtx {
  state: AppStateView;
  /** 重新拉取全局状态；deep=true 时同时重绘当前标签页 */
  refresh: (deep?: boolean) => Promise<void>;
  openSettings: () => void;
  navigate: (tab: string) => void;
}

export type TabRender = (root: HTMLElement, ctx: TabCtx) => Promise<void> | void;
/**
 * 可选的“增量更新”钩子：同一标签页在后台刷新时，若该页提供 update，
 * 就地在既有 DOM 上打补丁并返回 true（成功接管），从而避免整块 innerHTML
 * 重建——既省掉大列表的重排，也天然保住输入焦点与未提交草稿。
 * 返回 false 表示结构已不适用，交回主流程做整块重渲。
 */
export type TabUpdate = (root: HTMLElement, ctx: TabCtx) => Promise<boolean> | boolean;

/**
 * 可选的首帧同步占位/缓存渲染钩子：切到该标签页且尚未完成异步拉取时，
 * 立即同步画出真实工作台骨架或缓存视图，彻底消除「加载中…」空白停顿。
 */
export type TabPrime = (ctx: TabCtx) => string | null;

type TabIcon = keyof typeof icon;

const TABS: {
  id: string;
  label: string;
  icon: TabIcon;
  render: TabRender;
  update?: TabUpdate;
  prime?: TabPrime;
}[] = [
  { id: "profiles", label: "方案", icon: "profile", render: renderProfiles },
  {
    id: "clash",
    label: "Clash",
    icon: "zap",
    render: renderClash,
    update: updateClash,
    prime: primeClashView,
  },
  { id: "hosts", label: "Hosts", icon: "hosts", render: renderHosts, update: updateHosts },
  { id: "proxy", label: "代理", icon: "proxy", render: renderProxy },
  { id: "dns", label: "DNS", icon: "dns", render: renderDns },
  { id: "logs", label: "日志", icon: "logs", render: renderLogs },
];

const ic = (name: TabIcon, size = 15) => `<span class="i">${icon[name](size)}</span>`;

let state: AppStateView | null = null;
let activeTab = "profiles";

function h(id: string): HTMLElement {
  return document.getElementById(id) as HTMLElement;
}

/**
 * 正在进行的刷新。一次操作往往会连着触发好几路刷新（`sunet://report` 事件、
 * 命令返回后的显式 ctx.refresh、托盘动作……），每路都整页重渲是纯浪费；
 * 这里把同一时间窗内的刷新合并成一次，期间提出的 deep 请求补跑一次。
 */
let refreshing: Promise<void> | null = null;
let refreshQueuedDeep = false;

function isClashVisible(): boolean {
  // 真实后端始终返回 boolean；仅当显式为 false 时完全隐藏 Clash 模块（兼容旧极简 mock）
  return state?.clash_module_enabled !== false;
}

const openSettings = () =>
  void openSettingsModal(async (enabled) => {
    if (!enabled && activeTab === "clash") {
      stopClashTimers();
      void api.clashStreamTraffic(false).catch(() => undefined);
      void api.clashStreamLogs(false).catch(() => undefined);
      activeTab = "profiles";
    }
    await refreshState(true);
  });

async function refreshState(deep = false): Promise<void> {
  if (refreshing) {
    refreshQueuedDeep = refreshQueuedDeep || deep;
    return refreshing;
  }
  refreshing = (async () => {
    let forcedLeaveClash = false;
    try {
      state = await api.getAppState();
      if (state.clash_module_enabled === false && activeTab === "clash") {
        stopClashTimers();
        void api.clashStreamTraffic(false).catch(() => undefined);
        void api.clashStreamLogs(false).catch(() => undefined);
        activeTab = "profiles";
        forcedLeaveClash = true;
      }
      ui.setElevated(state.prand.is_elevated);
      renderHeader();
      renderTabs();
      renderFooter();
      if (deep || forcedLeaveClash) await renderActiveTab();
    } catch (e) {
      ui.toast("error", "无法读取程序状态", errText(e));
    }
  })();
  try {
    await refreshing;
  } finally {
    refreshing = null;
  }
  // 刷新期间又被要求刷新过 → 合并成一次补跑（只补一次，不会自增）
  if (refreshQueuedDeep) {
    refreshQueuedDeep = false;
    await refreshState(true);
  }
}

function renderHeader(): void {
  if (!state) return;
  const badge = h("priv-badge");
  if (state.read_only) {
    badge.className = "badge err";
    badge.textContent = `只读模式 ${state.read_only.code}`;
    badge.title = state.read_only.message;
  } else if (state.prand.is_elevated) {
    badge.className = "badge ok";
    badge.textContent = "已提权";
    badge.title = os.ELEVATED_TITLE;
  } else {
    badge.className = "badge plain";
    badge.textContent = "普通权限";
    badge.title = os.NORMAL_TITLE;
  }

  const cmdIcon = document.getElementById("cmd-trigger-icon");
  if (cmdIcon && !cmdIcon.firstChild) cmdIcon.innerHTML = icon.search(13);
  const cmdKbd = document.getElementById("cmd-trigger-kbd");
  if (cmdKbd) cmdKbd.textContent = os.IS_MACOS ? "⌘K" : "Ctrl K";

  const themeBtn = h("btn-theme");
  const settingsBtn = h("btn-settings");
  const minBtn = h("btn-min");
  const hideBtn = h("btn-hide");
  settingsBtn.innerHTML = ic("gear");
  settingsBtn.setAttribute("aria-label", "设置");
  // 主窗口是无边框窗口（tauri.conf.json `decorations: false`），系统标题栏的
  // 最小化/关闭按钮也随之消失，所以这两个按钮由界面自己承担：
  //   − 最小化（真正 minimize）  × 关闭窗口 = 隐藏到托盘（保留原有语义）
  minBtn.innerHTML = ic("minus");
  minBtn.setAttribute("aria-label", "最小化");
  hideBtn.innerHTML = ic("close");
  hideBtn.setAttribute("aria-label", "关闭窗口（隐藏到托盘）");
  themeBtn.setAttribute("aria-label", "切换主题");

  const select = h("active-profile") as HTMLSelectElement;
  const prev = select.value;
  // 只在「方案集合真的变了」时重建 <option>：状态刷新很频繁，每次都重建会把用户
  // 正展开的下拉关掉、滚动位置也重置。
  const sig = state.profiles
    .map((p) => `${p.id}\u0000${p.name}\u0000${p.is_builtin ? 1 : 0}`)
    .join("\u0001");
  if (select.dataset.sig !== sig) {
    select.innerHTML = "";
    // 不再放「未启用任何方案」这种空选项：没有活动方案时直接显示内置直连（它才是真实状态），
    // 而且空选项会让 select.value="" 把下面的「切换」按钮永久置灰。
    for (const p of state.profiles) {
      const o = document.createElement("option");
      o.value = p.id;
      o.textContent = p.is_builtin ? `${p.name}（内置）` : p.name;
      select.appendChild(o);
    }
    select.dataset.sig = sig;
  }
  const wanted = state.active_profile_id ?? prev;
  const fallback = state.profiles.find((p) => p.is_builtin)?.id ?? state.profiles[0]?.id ?? "";
  select.value = state.profiles.some((p) => p.id === wanted) ? wanted : fallback;
  h("btn-apply-profile").toggleAttribute("disabled", !select.value || !!state.read_only);
}

function renderFooter(): void {
  if (!state) return;
  const t = state.tray;
  const hostsOn = state.hosts.block_present && state.hosts.enabled_entries > 0;
  const proxyOn = state.proxy.enable && !state.proxy.pac_present;

  const clashStatus = document.getElementById("status-clash");
  if (clashStatus) {
    if (state.clash_enabled) {
      const ch = state.clash_health;
      const online = ch?.status === "online";
      const modeText =
        ch?.mode === "global" ? "全局" : ch?.mode === "direct" ? "直连" : "规则";
      clashStatus.hidden = false;
      clashStatus.innerHTML = ic("zap", 14);
      clashStatus.append(
        document.createTextNode(
          online
            ? `${ch?.instance_name || "Clash"} · ${modeText}`
            : ch?.status === "auth_error"
              ? "Clash 密钥错"
              : ch?.status === "offline"
                ? "Clash 离线"
                : "Clash 就绪",
        ),
      );
      clashStatus.className = `status-item ${online ? "on" : ch?.status === "offline" || ch?.status === "auth_error" ? "err" : ""}`;
      clashStatus.onclick = () => void navigate("clash");
    } else {
      clashStatus.hidden = true;
    }
  }

  const hosts = h("status-hosts");
  hosts.innerHTML = `${ic("hosts", 14)}hosts ${state.hosts.enabled_entries}${
    state.hosts.block_present ? "" : "（未写入）"
  }`;
  hosts.className = `status-item ${hostsOn ? "on" : "faint"}`;
  hosts.onclick = () => void navigate("hosts");

  const proxy = h("status-proxy");
  const endpoints = proxyEndpoints(state.proxy);
  const summary = endpoints.length === 1 && endpoints[0].addr.length <= 48
    ? `${endpoints[0].label} ${endpoints[0].addr}`
    : endpoints.map((e) => e.label).join(" / ") || "已开启";
  // 底栏只给摘要，完整地址放在提示和代理页，不能由原始分段串撑高整栏。
  proxy.innerHTML = ic("proxy", 14);
  proxy.append(document.createTextNode(proxyOn ? `代理 ${summary}` : state.proxy.pac_present ? "代理 PAC 接管" : "代理 关闭"));
  proxy.title = proxyOn
    ? endpoints.map((e) => `${e.label} ${e.addr}`).join("\n")
    : "去代理页";
  proxy.className = `status-item ${proxyOn ? "on" : state.proxy.pac_present ? "warn" : "faint"}`;
  proxy.onclick = () => void navigate("proxy");

  const dns = h("status-dns");
  dns.innerHTML = `${ic("dns", 14)}${t.dns_v4} · ${t.dns_v6}`;
  dns.className = "status-item";
  dns.onclick = () => void navigate("dns");

  const lock = h("status-lock");
  lock.hidden = !state.runtime.lock_contended;
  lock.innerHTML = `${ic("warn", 14)}另一个 SuNet 进程正在写入 hosts/DNS`;

  const restore = h("btn-global-restore") as HTMLButtonElement;
  restore.disabled = !!state.read_only;
}

let renderGeneration = 0;

/** 记录当前焦点元素（仅限 view 内、带 id 的控件），用于整块重渲后回填焦点。 */
interface FocusSnapshot {
  id: string;
  start: number | null;
  end: number | null;
}

function captureFocus(view: HTMLElement): FocusSnapshot | null {
  const el = document.activeElement as HTMLElement | null;
  if (!el || !el.id || !view.contains(el)) return null;
  const input = el as HTMLInputElement;
  const hasSel = typeof input.selectionStart === "number";
  return {
    id: el.id,
    start: hasSel ? input.selectionStart : null,
    end: hasSel ? input.selectionEnd : null,
  };
}

function restoreFocus(snap: FocusSnapshot | null): void {
  if (!snap) return;
  const el = document.getElementById(snap.id) as HTMLElement | null;
  if (!el || !document.contains(el)) return;
  try {
    el.focus({ preventScroll: true });
  } catch {
    el.focus();
  }
  if (snap.start != null && "setSelectionRange" in el) {
    try {
      (el as HTMLInputElement).setSelectionRange(snap.start, snap.end ?? snap.start);
    } catch {
      /* 部分控件（number 等）不支持选区，忽略 */
    }
  }
}

async function renderActiveTab(): Promise<void> {
  const generation = ++renderGeneration;
  // 启动初期的竞态：状态还没回来时点标签，不能再静默吞掉（否则表现为"点了没反应"），
  // 等一次状态刷新后继续渲染
  if (!state) {
    await refreshState();
    if (!state || generation !== renderGeneration) return;
  }
  const view = h("view");
  const tab = TABS.find((t) => t.id === activeTab) ?? TABS[0];
  const sameTab = view.dataset.tab === activeTab;
  const ctx: TabCtx = {
    state,
    refresh: refreshState,
    openSettings,
    navigate: (t) => navigate(t),
  };
  // 同标签页的后台刷新：若该页支持增量更新，就在既有 DOM 上打补丁并直接返回。
  // 不整块 replaceChildren，大列表不重排，输入焦点与草稿也不会丢。
  if (sameTab && tab.update) {
    const mounted = view.firstElementChild as HTMLElement | null;
    if (mounted) {
      let handled = false;
      try {
        handled = await tab.update(mounted, ctx);
      } catch {
        handled = false;
      }
      if (generation !== renderGeneration) return;
      if (handled) {
        renderTabs();
        return;
      }
    }
  }
  // 只有「真的换页」才显示占位符：支持 prime 的页面（如 Clash）立即画出工作台骨架/缓存，
  // 避免用户面对空白「加载中…」；deep 刷新同一页时保留现有内容防止闪屏。
  if (!sameTab) {
    view.dataset.tab = activeTab;
    const primed = tab.prime ? tab.prime(ctx) : null;
    // pi-lens-ignore: no-inner-html-js -- prime 内部所有动态字段均经 ui.esc 转义
    view.innerHTML = primed ?? `<div class="empty">加载中…</div>`;
  }
  // 同页刷新要保住滚动位置：后台刷新不该把用户正在看的地方弹回顶部
  const keepScroll = sameTab ? view.scrollTop : 0;
  const focus = captureFocus(view);
  // 每次先在独立容器渲染。较慢的旧请求只能改它自己的容器，不能覆盖后来选中的标签页。
  const content = document.createElement("div");
  try {
    await tab.render(content, ctx);
  } catch (e) {
    content.innerHTML = `<div class="card"><h2>加载失败</h2><div class="error-text">${ui.esc(
      errText(e),
    )}</div></div>`;
  }
  if (generation !== renderGeneration) return;
  view.replaceChildren(content);
  if (keepScroll && view.scrollTop !== keepScroll) {
    // 临时关掉平滑滚动，否则恢复位置会被动画成"自己滑一下"
    const prev = view.style.scrollBehavior;
    view.style.scrollBehavior = "auto";
    view.scrollTop = keepScroll;
    view.style.scrollBehavior = prev;
  }
  // 整块重渲无法避免时（其他标签页），至少把焦点和光标位置还回去。
  restoreFocus(focus);
  renderTabs();
}

let tabsBuilt = false;

// 侧栏分组（纯展示，不改变 TABS 的渲染顺序与 id）
const TAB_GROUPS: { label: string; ids: string[] }[] = [
  { label: "工作台", ids: ["profiles", "clash"] },
  { label: "系统", ids: ["hosts", "proxy", "dns"] },
  { label: "观测", ids: ["logs"] },
];

function renderTabs(): void {
  const nav = h("tabs");
  // 标签栏内容是静态的：只构建一次，之后仅切换 active 状态。
  // 之前每次 deep 刷新都 ui.clear + 重建 5 个按钮并重新绑定事件，纯浪费。
  if (!tabsBuilt) {
    ui.clear(nav);
    const grouped = new Set(TAB_GROUPS.flatMap((g) => g.ids));
    const buildBtn = (id: string): HTMLButtonElement | null => {
      const t = TABS.find((x) => x.id === id);
      if (!t) return null;
      const btn = document.createElement("button");
      btn.dataset.tab = t.id;
      btn.innerHTML = `${ic(t.icon)}<span>${t.label}</span>`;
      btn.setAttribute("role", "tab");
      btn.addEventListener("click", () => navigate(t.id));
      return btn;
    };
    for (const g of TAB_GROUPS) {
      const group = document.createElement("div");
      group.className = "nav-group";
      const title = document.createElement("div");
      title.className = "nav-group-title";
      title.textContent = g.label;
      group.appendChild(title);
      for (const id of g.ids) {
        const btn = buildBtn(id);
        if (btn) group.appendChild(btn);
      }
      nav.appendChild(group);
    }
    // 兜底：未归类的标签直接追加，避免以后新增标签页时从侧栏消失
    for (const t of TABS) {
      if (grouped.has(t.id)) continue;
      const btn = buildBtn(t.id);
      if (btn) nav.appendChild(btn);
    }
    tabsBuilt = true;
  }
  const clashVisible = isClashVisible();
  for (const btn of Array.from(nav.querySelectorAll<HTMLButtonElement>("button[data-tab]"))) {
    const isClashBtn = btn.dataset.tab === "clash";
    btn.hidden = isClashBtn && !clashVisible;
    const on = btn.dataset.tab === activeTab;
    btn.className = on ? "active" : "";
    btn.setAttribute("aria-selected", String(on));
  }
}

async function navigate(tab: string): Promise<void> {
  if (!TABS.some((t) => t.id === tab)) return;
  if (tab === "clash" && !isClashVisible()) {
    ui.toast("info", "Clash 模块已关闭", "如需使用，请在「设置 → 代理与 Clash 模块」中重新开启", [
      { label: "去设置", run: openSettings },
    ]);
    return;
  }
  const prev = activeTab;
  activeTab = tab;
  if (prev === "clash" && tab !== "clash") {
    stopClashTimers();
    void api.clashStreamTraffic(false).catch(() => undefined);
    void api.clashStreamLogs(false).catch(() => undefined);
  } else if (
    prev !== "clash" &&
    tab === "clash" &&
    state?.clash_has_instance &&
    state?.clash_health?.status === "online"
  ) {
    void api.clashStreamTraffic(true).catch(() => undefined);
  }
  renderTabs();
  await renderActiveTab();
}

// ---------------- 首次运行（§15.1） ----------------

/**
 * 首次运行只做一件事：把「已完成引导」标记写回配置。
 *
 * 不再弹「把当前系统状态存成方案」的引导：默认基线就是干净的直连状态
 * （不写 hosts、不开系统代理、不改 DNS），需要什么由用户主动开启。
 * 也不再枚举网卡（旧的 first_run_report 是首屏变慢的主因之一，已随引导一并移除）。
 */
async function maybeFirstRun(): Promise<void> {
  if (state?.initialized) return;
  try {
    await api.firstRunFinish();
  } catch (e) {
    // 标记失败（例如配置只读）不该挡住启动，下次启动再试
    console.warn("首次运行标记失败：", errText(e));
  }
}

// ---------------- 崩溃恢复提示（§6.3） ----------------

async function maybeCrashRecovery(): Promise<void> {
  if (!state?.crash_recovery) return;
  const c = state.crash_recovery;
  ui.banner(
    "warn",
    `上次异常退出（${c.marker}），已检测到未保存的网络配置变更。速网不会自动改动你的系统状态，请选择处理方式。`,
    [
      {
        label: "查看差异",
        run: async () => {
          if (!c.snapshot_id) {
            ui.toast("warn", "没有可用快照");
            return;
          }
          try {
            const d = await api.snapshotsDiff(c.snapshot_id);
            const lines = d.identical
              ? ["当前状态与快照一致，无需处理。"]
              : d.items.map((i) => `${i.kind} · ${i.field}：${i.before} → ${i.after}`);
            ui.banner("info", lines.join("\n"), [], true);
          } catch (e) {
            ui.toast("error", "读取差异失败", errText(e));
          }
        },
      },
      {
        label: "还原到快照",
        run: async () => {
          const yes = await ui.confirmModal({
            title: "还原到崩溃前快照？",
            body: "将按快照逐字节还原 hosts，并把代理与 DNS 恢复到该时刻的状态。",
            confirmText: "还原",
            danger: true,
          });
          if (!yes) return;
          try {
            const r = await api.rollback(c.snapshot_id ?? null);
            ui.showReport(r, "还原结果");
            await refreshState(true);
          } catch (e) {
            ui.toast("error", "还原失败", errText(e));
          }
        },
      },
      { label: "忽略", run: () => void api.markNotificationsRead() },
    ],
    true,
  );
}

// ---------------- 启动 ----------------

async function boot(): Promise<void> {
  os.markPlatform();
  initAccent();
  initTheme();
  onThemeChange(() => void api.markNotificationsRead());

  h("btn-apply-profile").addEventListener("click", async () => {
    const select = h("active-profile") as HTMLSelectElement;
    if (!select.value) return;
    await applyProfile(select.value);
  });
  h("btn-min").addEventListener("click", () => void api.windowMinimize());
  h("btn-hide").addEventListener("click", () => void api.windowHide());
  h("btn-settings").addEventListener("click", openSettings);
  h("btn-global-restore").addEventListener("click", () => void globalRestore());
  // 一键优化网络：弹层里先巡检，再由用户确认执行（见 src/netopt.ts）
  h("btn-netopt").addEventListener("click", () =>
    void openOptimizeModal(() => refreshState(true)),
  );

  await listen<{ level: string; title: string; body: string; sticky?: boolean; actions: { label: string; action: string; args?: unknown }[] }>(
    "sunet://notify",
    (ev) => {
      const p = ev.payload;
      const actions = (p.actions ?? []).map((a) => ({
        label: a.label,
        run: () => runNotifyAction(a.action, a.args),
      }));
      // sticky（如免密助手引导）不该几秒就消失：拉长停留，用户处理或手动关掉
      ui.toast(
        (p.level as "info" | "warn" | "error") ?? "info",
        p.title,
        p.body,
        actions,
        p.sticky ? 30000 : 0,
      );
    },
  );
  await listen<import("./api").ApplyReport>("sunet://report", () => {
    void refreshState(true);
  });
  await listen("sunet://refresh", () => {
    void refreshState(activeTab === "clash");
  });
  await listen<import("./api").ClashTraffic>("sunet://clash-traffic", (ev) => {
    if (activeTab === "clash") {
      updateClashTrafficDom(h("view"), ev.payload);
    }
  });
  await listen<import("./api").ClashLogLine>("sunet://clash-log", (ev) => {
    if (activeTab === "clash") {
      appendClashLogDom(h("view"), ev.payload);
    }
  });
  await listen<import("./api").DelayResult[]>("sunet://clash-delay-batch", (ev) => {
    if (activeTab === "clash") {
      applyClashDelayBatch(h("view"), ev.payload);
    }
  });
  await listen<{ status?: string }>("sunet://clash-health", (ev) => {
    if (activeTab === "clash") {
      void api.clashStreamTraffic(ev.payload?.status === "online").catch(() => undefined);
    }
    void refreshState(activeTab === "clash");
  });

  const openPalette = () => {
    const cachedOv = state?.clash_enabled ? getCachedClashOverview() : null;
    const nodeActions: PaletteAction[] = [];
    if (cachedOv && cachedOv.status === "online") {
      for (const g of cachedOv.groups) {
        if (g.type !== "Selector") continue;
        for (const n of g.nodes) {
          nodeActions.push({
            id: `node:${g.name}:${n.name}`,
            label: `切节点 [${g.name}] → ${n.name}`,
            hint: n.name === g.now ? "当前" : n.delay_ms ? `${n.delay_ms} ms` : g.type,
            keywords: `${g.name} ${n.name} ${n.type} node proxy clash`,
            run: () =>
              api
                .clashSelectProxy(g.name, n.name, cachedOv.instance.id)
                .then(() => {
                  g.now = n.name;
                  invalidateClashView();
                  ui.toast("info", `${g.name} 已切换`, n.name);
                  void refreshState(activeTab === "clash");
                })
                .catch((err) => ui.toast("error", "切换节点失败", errText(err))),
          });
        }
      }
    }
    const actions: PaletteAction[] = [
      ...TABS.filter((t) => t.id !== "clash" || isClashVisible()).map((t) => ({
        id: `tab:${t.id}`,
        label: `打开「${t.label}」`,
        hint: "标签页",
        keywords: t.id,
        run: () => navigate(t.id),
      })),
      {
        id: "open:settings",
        label: "打开设置",
        hint: "偏好与权限",
        keywords: "settings",
        run: openSettings,
      },
      ...(state?.profiles ?? []).map((p) => ({
        id: `profile:${p.id}`,
        label: `切换方案「${p.name}」`,
        hint: p.is_builtin ? "内置" : "方案",
        run: () => applyProfile(p.id),
      })),
      ...(state?.clash_enabled
        ? ([
            ...(cachedOv
              ? [
                  {
                    id: "clash:copy-env",
                    label: "复制终端代理命令（PowerShell / Shell）",
                    hint: `${cachedOv.instance.host}:${cachedOv.instance.mixed_port || cachedOv.instance.http_port || cachedOv.instance.socks_port}`,
                    keywords: "export env terminal curl git npm powershell",
                    run: () => copyClashTerminalEnv(cachedOv.instance),
                  },
                ]
              : []),
            {
              id: "clash:rule",
              label: "Clash：切换为规则模式",
              hint: "rule",
              run: () =>
                api
                  .clashSetMode("rule")
                  .then(() => {
                    invalidateClashView();
                    return refreshState(true);
                  })
                  .catch((err) => ui.toast("error", "切换失败", errText(err))),
            },
            {
              id: "clash:global",
              label: "Clash：切换为全局模式",
              hint: "global",
              run: () =>
                api
                  .clashSetMode("global")
                  .then(() => {
                    invalidateClashView();
                    return refreshState(true);
                  })
                  .catch((err) => ui.toast("error", "切换失败", errText(err))),
            },
            {
              id: "clash:direct",
              label: "Clash：切换为直连模式",
              hint: "direct",
              run: () =>
                api
                  .clashSetMode("direct")
                  .then(() => {
                    invalidateClashView();
                    return refreshState(true);
                  })
                  .catch((err) => ui.toast("error", "切换失败", errText(err))),
            },
            {
              id: "clash:rescue",
              label: "断网自救：关闭系统代理（切回直连）",
              hint: "proxy off",
              run: () =>
                api
                  .clashSyncSystemProxy(false)
                  .then(() => refreshState(true))
                  .catch((err) => ui.toast("error", "操作失败", errText(err))),
            },
          ] as PaletteAction[])
        : []),
      ...nodeActions,
    ];
    openCommandPalette(
      actions,
      isClashVisible()
        ? async (domain) => {
            setPendingTraceDomain(domain);
            await navigate("clash");
          }
        : undefined,
    );
  };

  document.getElementById("btn-cmd-palette")?.addEventListener("click", openPalette);

  // 全局命令面板：Ctrl/Cmd + K（仅主窗口内）
  document.addEventListener("keydown", (e) => {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
      e.preventDefault();
      openPalette();
    }
  });
  // 快捷面板用 sunet://navigate 把用户带到对应位置；settings 是唯一的非标签页目标
  await listen<string>("sunet://navigate", (ev) => {
    if (ev.payload === "settings") {
      openSettings();
      return;
    }
    void navigate(ev.payload);
  });

  renderTabs();
  await refreshState();
  // 首次运行只写一个「已完成引导」标记（不弹向导、不枚举网卡），然后照常渲染界面
  await maybeFirstRun();
  await renderActiveTab();
  await maybeCrashRecovery();
  // 订阅到期的同步与热键状态在启动后 2 秒内自查一次
  setTimeout(async () => {
    try {
      const sc = await api.shortcutStatus();
      if (sc.enabled && !sc.registered) {
        ui.banner(
          "error",
          `全局热键 ${sc.binding} 未生效：${sc.error ? `${sc.error.code} ${sc.error.message}` : "注册失败"}。功能仍可通过托盘菜单与主界面使用。`,
          [{ label: "去设置", run: openSettings }],
        );
      }
    } catch {
      /* 忽略：状态查询失败不影响主流程 */
    }
  }, 2000);
}

export async function applyProfile(id: string): Promise<void> {
  const s = state;
  const name = s?.profiles.find((p) => p.id === id)?.name ?? id;
  // 提权说明只在"确实需要提权"时出现，且用户可关闭（§1.4.4 ③）
  const ok = await ui.elevationNotice(
    `即将切换方案「${name}」（可能包含 hosts 与 DNS 变更）`,
    !!s && !s.prand.is_elevated && s.settings.confirm_elevation_notice,
  );
  if (!ok) return;
  ui.toast("info", "正在切换…", os.SWITCH_TOAST_HINT);
  try {
    const r = await api.profileApply(id);
    if (r.ok) {
      ui.toast("info", "切换完成", r.message);
    } else {
      ui.showReport(r, "切换失败");
    }
    await refreshState(true);
  } catch (e) {
    ui.toast("error", "切换失败", errText(e));
    await refreshState(true);
  }
}

async function globalRestore(): Promise<void> {
  const yes = await ui.confirmModal({
    title: "全局还原？",
    body: "将清除 SuNet 的托管 hosts 区块、关闭系统代理、把当前方案的 DNS 切回自动获取。\n你自己的 hosts 内容（区块外）不会被改动。",
    confirmText: "执行全局还原",
    danger: true,
  });
  if (!yes) return;
  try {
    const r = await api.globalRestore();
    ui.showReport(r, "全局还原结果");
    await refreshState(true);
  } catch (e) {
    ui.toast("error", "全局还原失败", errText(e));
  }
}

function runNotifyAction(action: string, args?: unknown): void {
  const [cmd, arg] = action.split(":");
  switch (cmd) {
    case "open":
      if (arg === "settings") openSettings();
      else void navigate(arg);
      break;
    case "silent":
      // 免密提示横幅里的直达安装（后端附带的 args = 触发时的通道健康度，
      // missing → 首装文案；stalled/outdated → 重装，装完未跑再引导去系统设置放行）
      if (arg === "install")
        void installSilentFromNotify(args === "stalled" || args === "outdated");
      break;
    case "proxy":
      if (arg === "undo_clear") {
        void api
          .proxyUndoClear()
          .then(() => refreshState(true))
          .catch((e) => ui.toast("error", "撤销失败", errText(e)));
      }
      break;
    case "system":
      if (arg === "open_backup") void api.systemOpenDir("backup");
      break;
    case "sources":
      // 订阅同步的「查看变更」：确认清单在 Hosts 页的订阅卡片下方，
      // 打开页面时会自动列出所有待确认的暂存变更
      if (arg === "show_diff") void navigate("hosts");
      break;
    default:
      void navigate("profiles");
  }
}

/** 免密提示横幅的直达安装：不复用设置弹层，装完就地反馈结果 */
async function installSilentFromNotify(reinstall: boolean): Promise<void> {
  const toast = ui.toast("info", reinstall ? "正在重新安装免密提权助手…" : "正在安装免密提权助手…", "macOS 可能弹出一次系统授权框，请输入密码确认");
  try {
    const v = reinstall
      ? await api.silentElevationUninstall().then(() => api.silentElevationInstall())
      : await api.silentElevationInstall();
    if (v.installed && !v.running) {
      ui.toast(
        "warn",
        "助手已安装但未运行",
        "可能被系统拦在后台：请在「系统设置 → 通用 → 登录项与扩展」中允许，稍后重试切换。",
      );
    } else {
      ui.toast("info", "免密提权助手已就绪", "之后切换方案不再需要输密码");
    }
  } catch (e) {
    ui.toast("error", "安装失败", errText(e));
  } finally {
    void toast;
  }
}

window.addEventListener("unhandledrejection", (e) => {
  ui.toast("error", "未处理的错误", String((e as PromiseRejectionEvent).reason));
});

// 供设置弹层读取当前 settings
export function currentSettings(): Settings | null {
  return state?.settings ?? null;
}

// 仅测试环境：暴露一次手动刷新入口，便于验证「后台刷新保住焦点/草稿」与并发合并。
// 生产环境 window.__test 不存在，此分支不生效。
if ((window as any).__test) {
  (window as any).__sunetRefresh = (deep?: boolean) => refreshState(deep);
}

// 主窗口入口。快捷面板是独立入口 quick.html（见 src/quick-main.ts）
void boot();
