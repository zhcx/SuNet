// 任务栏快捷小窗（托盘左键弹出，label = quick）
//
// 设计原则（参考 Surge / Stash / Clash Verge Rev / macOS Control Center）：
//   · 顶部单行整合品牌 + 当前生效状态胶囊，不浪费独立一行
//   · 主操作卡片（系统代理）为唯一强调焦点的 hero 卡片，开关清晰、地址留白明确
//   · Clash 控制卡片保持中性克制表面：单行标题、出站模式 + 实时双线速率曲线、
//     视觉上明确区分的接管方式条、可展开带延迟/搜索/置顶/测速的节点抽屉
//   · hosts / DNS 收敛为紧凑等高双列指标卡，仅在需要操作时高亮动作
//   · 日常方案切换置前，低频危险操作（清除代理）收敛为底端轻量操作行（保留内联确认与撤销）
//   · 正常状态下无需滚动即可一屏尽览所有日常控件

import { listen } from "@tauri-apps/api/event";
import {
  api,
  describeSystemProxy,
  errText,
  formatBytesRate,
  isSunetPacUrl,
  proxyEndpoints,
  type AppStateView,
  type ClashMode,
  type ClashOverview,
  type ClashRoutingMode,
  type ClashTraffic,
  type ProfileBrief,
  type ProxyGroupView,
  type ProxyNodeView,
} from "./api";
import { initAccent, initTheme, onThemeChange, cycleTheme, currentMode } from "./theme";
import { icon, type IconName } from "./icons";
import { buildTerminalProxyCmd } from "./proxy-env";
import * as ui from "./ui";
import * as os from "./platform";

const ic = (name: IconName, size = 16) => `<span class="i">${icon[name](size)}</span>`;
const esc = ui.esc;

const SPARK_MAX_SAMPLES = 24;
const SPARK_W = 52;
const SPARK_H = 22;

let state: AppStateView | null = null;
let clashOverview: ClashOverview | null = null;
let clashTraffic: ClashTraffic = { up: 0, down: 0 };
const trafficHistory: { up: number[]; down: number[] } = { up: [], down: [] };
let busy = false;
let refreshing = false;

/** 节点抽屉 UI 状态（内存保持，不被后台刷新/流量更新打断） */
let nodeDrawerOpen = false;
let nodeSearchQuery = "";
let selectedGroupName = "";
let sortNodesByDelay = false;
let testingGroup = false;

/** 本会话内已手动忽略的快捷面板提示 key（条件变化时 key 改变，新告警仍会出现） */
const DISMISSED_NOTES_KEY = "sunet:quick:dismissed-notes";
const dismissedNotes = loadDismissedNotes();

function loadDismissedNotes(): Set<string> {
  try {
    const raw = window.sessionStorage.getItem(DISMISSED_NOTES_KEY);
    if (!raw) return new Set();
    const arr = JSON.parse(raw);
    return Array.isArray(arr) ? new Set(arr.filter((x) => typeof x === "string")) : new Set();
  } catch {
    return new Set();
  }
}

function saveDismissedNotes(): void {
  try {
    window.sessionStorage.setItem(DISMISSED_NOTES_KEY, JSON.stringify(Array.from(dismissedNotes)));
  } catch {
    /* ignore storage errors */
  }
}

function dismissNote(key: string): void {
  dismissedNotes.add(key);
  saveDismissedNotes();
}

/** 面板本次显示的时刻：blur 收起要忽略弹出瞬间的加载/激活抖动 */
let shownAt = Date.now();

function pushTrafficSample(t: ClashTraffic): void {
  clashTraffic = { up: Math.max(0, t.up || 0), down: Math.max(0, t.down || 0) };
  trafficHistory.up.push(clashTraffic.up);
  trafficHistory.down.push(clashTraffic.down);
  if (trafficHistory.up.length > SPARK_MAX_SAMPLES) trafficHistory.up.shift();
  if (trafficHistory.down.length > SPARK_MAX_SAMPLES) trafficHistory.down.shift();
}

function buildSparkPaths(): { downLine: string; downArea: string; upLine: string; idle: boolean } {
  const n = Math.max(trafficHistory.down.length, trafficHistory.up.length);
  const peak = Math.max(1024, ...trafficHistory.down, ...trafficHistory.up);
  const idle = Math.max(0, ...trafficHistory.down, ...trafficHistory.up) < 1;
  const padY = 2.5;
  const usableH = SPARK_H - padY * 2;
  const toPts = (arr: number[]): [number, number][] => {
    if (arr.length === 0) return [[0, SPARK_H - padY], [SPARK_W, SPARK_H - padY]];
    if (arr.length === 1) {
      const y = Number((SPARK_H - padY - (arr[0] / peak) * usableH).toFixed(1));
      return [[0, y], [SPARK_W, y]];
    }
    const denom = Math.max(1, arr.length - 1);
    return arr.map((v, i) => {
      const x = (i / denom) * SPARK_W;
      const y = SPARK_H - padY - Math.min(1, v / peak) * usableH;
      return [Number(x.toFixed(1)), Number(y.toFixed(1))];
    });
  };
  const downPts = toPts(trafficHistory.down);
  const upPts = toPts(trafficHistory.up);
  const fmt = (pts: [number, number][]) => pts.map(([x, y]) => `${x},${y}`).join(" ");
  const downLine = fmt(downPts);
  const upLine = fmt(upPts);
  const firstX = downPts[0][0];
  const lastX = downPts[downPts.length - 1][0];
  const downArea = `${firstX},${SPARK_H} ${downLine} ${lastX},${SPARK_H}`;
  // Suppress unused variable lint if n changes later
  void n;
  return { downLine, downArea, upLine, idle };
}

function sparkSvgInner(): string {
  const { downLine, downArea, upLine, idle } = buildSparkPaths();
  return `<polygon class="spark-area${idle ? " is-idle" : ""}" points="${downArea}"/>` +
    `<polyline class="spark-up${idle ? " is-idle" : ""}" points="${upLine}"/>` +
    `<polyline class="spark-down${idle ? " is-idle" : ""}" points="${downLine}"/>`;
}

function updateTrafficDom(): void {
  const upEl = document.getElementById("q-cl-up");
  const downEl = document.getElementById("q-cl-down");
  const sparkEl = document.getElementById("q-cl-spark");
  if (upEl) upEl.textContent = formatBytesRate(clashTraffic.up);
  if (downEl) downEl.textContent = formatBytesRate(clashTraffic.down);
  if (sparkEl) {
    // pi-lens-ignore: no-inner-html-js -- 纯数值 SVG 几何路径，无任何外部字符串
    sparkEl.innerHTML = sparkSvgInner();
  }
}

export async function bootQuick(): Promise<void> {
  os.markPlatform();
  document.documentElement.dataset.win = "quick";
  initAccent();
  initTheme();
  onThemeChange(() => void refresh());

  await listen<{ level: string; title: string; body: string }>("sunet://notify", (ev) => {
    const p = ev.payload;
    if (p.level === "info") return;
    ui.toast((p.level as "warn" | "error") ?? "warn", p.title, p.body);
  });
  await listen("sunet://report", () => void refresh());
  await listen("sunet://refresh", () => void refresh());
  await listen("sunet://quick-shown", () => {
    shownAt = Date.now();
    void refresh();
    if (state?.clash_enabled) {
      void api.clashStreamTraffic(true).catch(() => undefined);
    }
  });
  await listen<ClashTraffic>("sunet://clash-traffic", (ev) => {
    pushTrafficSample(ev.payload);
    updateTrafficDom();
  });
  await listen("sunet://clash-health", () => {
    if (!shouldSkipBackgroundRender()) void refresh();
  });
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "visible") {
      shownAt = Date.now();
      if (state?.clash_enabled) {
        void api.clashStreamTraffic(true).catch(() => undefined);
      }
    } else {
      void api.clashStreamTraffic(false).catch(() => undefined);
    }
  });

  window.addEventListener("blur", () => {
    if (busy) return;
    if (Date.now() - shownAt < 1000) return;
    void api.quickHide();
  });

  document.addEventListener("keydown", (e) => {
    if (e.key !== "Escape") return;
    // 层级退出：先关闭内联确认条 -> 节点抽屉 -> toast -> 最后才收起整个快捷面板
    const activeConfirm = document.querySelector(".inline-confirm");
    if (activeConfirm) {
      activeConfirm.remove();
      fitHeight();
      return;
    }
    if (nodeDrawerOpen) {
      nodeDrawerOpen = false;
      nodeSearchQuery = "";
      render();
      return;
    }
    const activeToast = document.querySelector(".toast");
    if (activeToast) {
      activeToast.remove();
      return;
    }
    void api.quickHide();
  });

  await api.quickSetPinned(false).catch(() => undefined);
  await refresh();

  // 网卡 DNS 首次采集走后台 PowerShell（约 1 秒），补一次延迟刷新
  window.setTimeout(() => {
    if (!shouldSkipBackgroundRender()) void refresh();
  }, 1600);
}

function shouldSkipBackgroundRender(): boolean {
  return !!document.querySelector(".inline-confirm") || nodeDrawerOpen;
}

let clashRefreshSeq = 0;

async function refresh(force = false): Promise<void> {
  if (refreshing && !force) return;
  refreshing = true;
  try {
    state = await api.getAppState();
  } catch (e) {
    renderFatal(errText(e));
    refreshing = false;
    return;
  }
  refreshing = false;
  ui.setElevated(state.prand.is_elevated);
  if (!state.clash_enabled) {
    clashOverview = null;
    nodeDrawerOpen = false;
    nodeSearchQuery = "";
    selectedGroupName = "";
    trafficHistory.up.length = 0;
    trafficHistory.down.length = 0;
    void api.clashStreamTraffic(false).catch(() => undefined);
  }
  // 零等待秒开：拿到本地状态立刻首帧渲染
  if (!shouldSkipBackgroundRender() || force) render();

  if (state.clash_enabled) {
    const seq = ++clashRefreshSeq;
    void api
      .clashOverview()
      .then((ov) => {
        if (seq !== clashRefreshSeq) return;
        clashOverview = ov;
        pushTrafficSample({ up: ov.up_bytes_per_sec, down: ov.down_bytes_per_sec });
        if (!shouldSkipBackgroundRender() || force) render();
        else updateTrafficDom();
      })
      .catch(() => {
        if (seq !== clashRefreshSeq) return;
        clashOverview = null;
        nodeDrawerOpen = false;
        if (!shouldSkipBackgroundRender() || force) render();
      });
  }
}

function renderFatal(msg: string): void {
  const app = document.getElementById("app")!;
  // pi-lens-ignore: no-inner-html-js -- 动态内容均经 esc/ui.esc 转义后拼接（项目统一模板写法）
  app.innerHTML = `
    <div class="flyout">
      <div class="flyout-head" data-tauri-drag-region="deep">
        <span class="flyout-title">${ic("zap", 14)}速网</span>
        <span class="spacer"></span>
        <button class="icon-btn sm" id="q-close" title="收起">${ic("close", 14)}</button>
      </div>
      <div class="flyout-body">
        <div class="flyout-note danger">
          <span class="grow">${esc(msg)}</span>
          <button type="button" class="sm" id="q-fatal-retry">重试</button>
          <button type="button" class="icon-btn sm note-close" id="q-fatal-dismiss" title="关闭" aria-label="关闭">${ic("close", 12)}</button>
        </div>
      </div>
    </div>`;
  document.getElementById("q-close")?.addEventListener("click", () => void api.quickHide());
  document.getElementById("q-fatal-retry")?.addEventListener("click", () => void refresh(true));
  document.getElementById("q-fatal-dismiss")?.addEventListener("click", () => void api.quickHide());
}

// ---------------------------------------------------------------------------
// 视图模型
// ---------------------------------------------------------------------------

interface View {
  ro: boolean;
  proxyOn: boolean;
  hostsOn: boolean;
  hostsNeedsWrite: boolean;
  dnsManual: boolean;
  active?: ProfileBrief;
}

function view(): View {
  const s = state!;
  const active = s.profiles.find((p) => p.id === s.active_profile_id);
  const pxSummary = describeSystemProxy(s.proxy, s.clash_proxy_link);
  return {
    ro: !!s.read_only,
    proxyOn: pxSummary.active,
    hostsOn: s.hosts.block_present && s.hosts.enabled_entries > 0,
    hostsNeedsWrite: !s.hosts.block_present || s.hosts_pending,
    dnsManual: !s.tray.dns_v4.includes("自动") || !s.tray.dns_v6.includes("自动"),
    active,
  };
}

/** 生效状态标题：Clash 接管系统代理时优先直接展示 Clash 实例与分流模式，避免误显为「默认 · 直连」 */
function effectiveHeadline(v: View): string {
  const cl = state!.clash_proxy_link;
  if (cl && (!v.active || v.active.is_builtin)) {
    return `${cl.instance_name} · ${cl.mode_label}`;
  }
  if (v.active) return v.active.name;
  return v.proxyOn || v.hostsOn || v.dnsManual ? "自定义设置" : "默认 · 直连";
}

function delayTone(n: ProxyNodeView | undefined): { cls: string; label: string } {
  if (!n) return { cls: "none", label: "—" };
  if (n.timed_out) return { cls: "dead", label: "超时" };
  if (typeof n.delay_ms === "number" && n.delay_ms > 0) {
    const cls = n.delay_ms < 120 ? "good" : n.delay_ms < 300 ? "mid" : "slow";
    return { cls, label: `${n.delay_ms} ms` };
  }
  return { cls: "none", label: "—" };
}

function getSelectableGroups(ov: ClashOverview | null): ProxyGroupView[] {
  if (!ov) return [];
  const selectors = ov.groups.filter((g) => g.type === "Selector");
  return selectors.length ? selectors : ov.groups;
}

function resolvePrimaryGroup(ov: ClashOverview | null): ProxyGroupView | undefined {
  if (!ov || !ov.groups.length) return undefined;
  if (selectedGroupName) {
    const picked = ov.groups.find((g) => g.name === selectedGroupName);
    if (picked) return picked;
  }
  return (
    ov.groups.find((g) => g.pinned && g.type === "Selector") ??
    ov.groups.find((g) => g.type === "Selector") ??
    ov.groups[0]
  );
}

// ---------------------------------------------------------------------------
// 渲染
// ---------------------------------------------------------------------------

function render(): void {
  if (!state) return;
  const v = view();
  const s = state;
  const headline = effectiveHeadline(v);
  const anyActive = v.proxyOn || v.hostsOn || v.dnsManual;

  const metaBadges: string[] = [];
  if (s.prand.is_elevated) metaBadges.push(`<span class="badge ok plain">已提权</span>`);
  else if (os.IS_MACOS && s.prand.helper_installed)
    metaBadges.push(`<span class="badge ok plain" title="${os.HELPER_TITLE}">已授权</span>`);
  if (s.runtime.dirty) metaBadges.push(`<span class="badge warn plain">已改系统配置</span>`);
  if (s.runtime.lock_contended) metaBadges.push(`<span class="badge warn plain">另一进程写入中</span>`);
  if (v.ro) metaBadges.push(`<span class="badge err plain">只读</span>`);

  // pi-lens-ignore: no-inner-html-js -- 动态内容均经 esc/ui.esc 转义后拼接（项目统一模板写法）
  document.getElementById("app")!.innerHTML = `
  <div class="flyout">
    <header class="flyout-head" data-tauri-drag-region="deep">
      <span class="flyout-title">
        <span class="dot ${anyActive ? "on" : ""}"></span>速网
      </span>
      <span class="head-sep" aria-hidden="true"></span>
      <div class="flyout-status" title="${esc(headline)}">
        <span class="q-status-pill ${v.proxyOn ? "is-on" : ""}">${esc(headline)}</span>
      </div>
      <span class="spacer"></span>
      <div class="head-actions">
        <button type="button" class="icon-btn sm" id="q-theme" title="主题：${themeLabel()}" aria-label="切换主题">${themeIcon()}</button>
        <button type="button" class="icon-btn sm" id="q-refresh" title="刷新状态" aria-label="刷新状态">${ic("refresh", 13)}</button>
        <button type="button" class="icon-btn sm" id="q-close" title="收起（Esc）" aria-label="收起">${ic("close", 14)}</button>
      </div>
    </header>

    ${metaBadges.length ? `<div class="flyout-meta">${metaBadges.join("")}</div>` : ""}

    <div class="flyout-body">
      ${notes()}
      ${undoStrip()}
      ${tileProxy(v)}
      ${tileClash()}
      <div class="tiles">${tileHosts(v)}${tileDns(v)}</div>
      <div class="q-profiles">
        <div class="flyout-section">
          ${ic("profile", 12)}<span>快速切换方案</span>
          <span class="spacer"></span>
          ${v.ro ? "" : `<button type="button" class="link sm" id="q-new">+ 新建</button>`}
        </div>
        <div class="chip-row">${chips(v)}</div>
      </div>
      ${tileClear(v)}
    </div>

    <footer class="flyout-foot">
      <button type="button" class="sm ghost q-foot-btn" id="q-settings">${ic("gear", 13)}设置</button>
      <span class="spacer"></span>
      <button type="button" class="sm q-foot-main" id="q-open">打开主窗口${ic("external", 12)}</button>
    </footer>
  </div>`;

  bind();
  if (nodeDrawerOpen) {
    const searchEl = document.getElementById("q-cl-node-search") as HTMLInputElement | null;
    if (searchEl) {
      searchEl.focus();
      const len = searchEl.value.length;
      searchEl.setSelectionRange(len, len);
    }
  }
  fitHeight();
}

/** 上一次已生效的面板高度：避免高度没变时反复发窗口 resize IPC */
let lastFitHeight = 0;

/** 飞行面板贴内容：量出自然高度交给主进程调整窗口（底边不动） */
function fitHeight(): void {
  const head = document.querySelector(".flyout-head") as HTMLElement | null;
  const meta = document.querySelector(".flyout-meta") as HTMLElement | null;
  const foot = document.querySelector(".flyout-foot") as HTMLElement | null;
  const body = document.querySelector(".flyout-body") as HTMLElement | null;
  if (!head || !foot || !body) return;

  const kids = Array.from(body.children) as HTMLElement[];
  const cs = getComputedStyle(body);
  const gap = parseFloat(cs.rowGap || "0") || 0;
  const content =
    kids.reduce((sum, el) => sum + el.getBoundingClientRect().height, 0) +
    gap * Math.max(0, kids.length - 1) +
    (parseFloat(cs.paddingTop) || 0) +
    (parseFloat(cs.paddingBottom) || 0);

  const natural = Math.ceil(
    head.getBoundingClientRect().height +
      (meta ? meta.getBoundingClientRect().height : 0) +
      foot.getBoundingClientRect().height +
      content +
      2,
  );
  if (natural === lastFitHeight) return;
  void api
    .quickFit(natural)
    .then(() => {
      lastFitHeight = natural;
    })
    .catch(() => undefined);
}

function themeLabel(): string {
  const m = currentMode();
  return m === "light" ? "浅色" : m === "dark" ? "深色" : "跟随系统";
}

function themeIcon(): string {
  const m = currentMode();
  return m === "light" ? ic("sun", 13) : m === "dark" ? ic("moon", 13) : ic("auto", 13);
}

function noteCloseBtn(key: string, label = "忽略此提示"): string {
  return `<button type="button" class="icon-btn sm note-close" data-dismiss-note="${esc(key)}" title="${esc(label)}" aria-label="${esc(label)}">${ic("close", 12)}</button>`;
}

function notes(): string {
  const s = state!;
  const out: string[] = [];
  if (s.read_only) {
    const key = `ro:${s.read_only.code}:${s.read_only.message}`;
    if (!dismissedNotes.has(key)) {
      out.push(`<div class="flyout-note danger" data-note-key="${esc(key)}">
        <span class="grow">只读模式 ${esc(s.read_only.code)}：${esc(s.read_only.message)}</span>
        ${noteCloseBtn(key)}
      </div>`);
    }
  }
  if (s.runtime.crash_recovery) {
    const cr = s.runtime.crash_recovery;
    const key = `crash:${cr.detected_at}:${cr.snapshot_id ?? ""}`;
    if (!dismissedNotes.has(key)) {
      out.push(`<div class="flyout-note warn" data-note-key="${esc(key)}">
        <span class="grow">上次异常退出，有未回滚的变更</span>
        <button type="button" class="sm" id="q-crash">处理</button>
        ${noteCloseBtn(key)}
      </div>`);
    }
  }
  if (s.proxy.pac_present) {
    const pacUrl = s.proxy.autoconfig_url ?? "";
    const isOurs = isSunetPacUrl(pacUrl) || !!s.clash_proxy_link?.is_pac;
    if (!isOurs) {
      const key = `pac:${pacUrl}`;
      if (!dismissedNotes.has(key)) {
        out.push(`<div class="flyout-note warn" data-note-key="${esc(key)}">
          <span class="grow">系统存在外部 PAC（AutoConfigURL），手动代理不生效</span>
          <button type="button" class="sm" id="q-pac">详情</button>
          ${noteCloseBtn(key)}
        </div>`);
      }
    }
  }
  return out.join("");
}

function proxyRows(v: View): { label: string; addr: string }[] {
  if (!v.proxyOn) return [];
  const live = proxyEndpoints(state!.proxy);
  if (live.length) return live;
  const main = state!.proxy.server.trim();
  if (main) return [{ label: "", addr: main }];
  if (!v.active) return [];
  const ep = (host: string, port: number) =>
    host.trim() && port > 0 ? `${host.trim()}:${port}` : "";
  return [
    { label: "HTTP", addr: ep(v.active.proxy_host, v.active.proxy_port) },
    { label: "HTTPS", addr: ep(v.active.proxy_https_host, v.active.proxy_https_port) },
    { label: "SOCKS", addr: ep(v.active.proxy_socks_host, v.active.proxy_socks_port) },
  ].filter((r) => r.addr !== "");
}

/** 唯一强调焦点：系统代理主控卡片 */
function tileProxy(v: View): string {
  const cl = state!.clash_proxy_link;
  const rows = cl ? [] : proxyRows(v);
  const modeTag = cl
    ? cl.is_pac
      ? "GFWList"
      : cl.routing_mode === "rule_port"
        ? "规则"
        : "混合"
    : "";
  const stateLine = cl
    ? `<div class="hero-subline">
        <span class="q-proto-pill">${esc(modeTag)}</span>
        <span class="hero-endpoint">${esc(cl.endpoint)}</span>
        <span class="hero-origin" title="${esc(`由 Clash「${cl.instance_name}」联动（${cl.mode_label}）`)}">${esc(
          state!.clash_enabled
            ? cl.is_pac
              ? "PAC 分流"
              : cl.routing_mode === "rule_port"
                ? "分流端口"
                : "HTTP/SOCKS"
            : `Clash「${cl.instance_name}」`,
        )}</span>
      </div>`
    : rows.length
      ? `<div class="hero-endpoints">${rows
          .map(
            (r) =>
              `<div class="hero-subline">${
                r.label ? `<span class="q-proto-pill">${esc(r.label)}</span>` : ""
              }<span class="hero-endpoint">${esc(r.addr)}</span></div>`,
          )
          .join("")}</div>`
      : `<div class="tile-state hero-off-text">${
          state!.proxy.pac_present
            ? isSunetPacUrl(state!.proxy.autoconfig_url)
              ? "当前由 SuNet GFWList 分流 PAC 接管"
              : "外部 PAC 接管中，手动代理未生效"
            : "已关闭 · 应用直连，不经过代理"
        }</div>`;

  return `<section class="tile wide hero-proxy ${v.proxyOn ? "on" : ""}" aria-label="系统代理">
    <div class="tile-top">
      <span class="tile-icon hero-icon">${ic(cl ? "zap" : "proxy", 15)}</span>
      <div class="hero-title-wrap">
        <div class="hero-title-row">
          <span class="tile-name hero-name">系统代理</span>
          ${cl ? `<span class="q-link-chip">已联动</span>` : v.proxyOn ? `<span class="q-live-label">运行中</span>` : ""}
        </div>
        ${stateLine}
      </div>
      <label class="switch switch-lg hero-switch" title="${esc(os.PROXY_SWITCH_NOTICE)}">
        <input type="checkbox" id="q-proxy" ${v.proxyOn ? "checked" : ""} ${
          v.ro ? "disabled" : ""
        } />
        <span class="track"></span>
      </label>
    </div>
  </section>`;
}

/** 节点列表行 HTML（抽离以便搜索时原地更新，不打断中文输入法组合与输入框焦点） */
function nodeListRowsHtml(activeGroup: ProxyGroupView): string {
  const q = nodeSearchQuery.trim().toLowerCase();
  let list = activeGroup.nodes.slice();
  if (q) {
    list = list.filter((n) => n.name.toLowerCase().includes(q) || n.type.toLowerCase().includes(q));
  }
  list.sort((a, b) => {
    // 置顶星标永远靠前，其余可选按延迟排序
    if (a.pinned !== b.pinned) return a.pinned ? -1 : 1;
    if (sortNodesByDelay) {
      const da = a.delay_ms && !a.timed_out ? a.delay_ms : 999999;
      const db = b.delay_ms && !b.timed_out ? b.delay_ms : 999999;
      if (da !== db) return da - db;
    }
    return 0;
  });

  if (!list.length) {
    return `<div class="cl-node-empty">未找到匹配节点</div>`;
  }
  return list
    .map((n) => {
      const isCurrent = n.name === activeGroup.now;
      const d = delayTone(n);
      return `<button type="button" class="cl-node-item ${isCurrent ? "active" : ""}" data-pick-group="${esc(activeGroup.name)}" data-pick-node="${esc(n.name)}" title="${esc(`${n.name} · ${n.type}`)}">
        <span class="cl-node-dot ${d.cls}" aria-hidden="true"></span>
        ${n.pinned ? `<span class="cl-node-star" aria-label="置顶">${ic("starFill", 10)}</span>` : ""}
        <span class="cl-node-item-name">${esc(n.name)}</span>
        <span class="cl-node-type">${esc(n.type)}</span>
        <span class="cl-node-delay ${d.cls}">${esc(d.label)}</span>
        ${isCurrent ? `<span class="cl-node-check" aria-hidden="true">${ic("check", 12)}</span>` : `<span class="cl-node-check-ph"></span>`}
      </button>`;
    })
    .join("");
}

/** 节点抽屉列表 HTML（支持搜索、多组切换、置顶优先与延迟排序） */
function nodeDrawerHtml(ov: ClashOverview, activeGroup: ProxyGroupView): string {
  const selectable = getSelectableGroups(ov);
  const groupTabs =
    selectable.length > 1
      ? `<div class="cl-group-tabs" role="tablist" aria-label="策略组">${selectable
          .map(
            (g) =>
              `<button type="button" class="cl-group-tab ${g.name === activeGroup.name ? "active" : ""}" data-select-group="${esc(g.name)}" title="${esc(g.name)}">${esc(g.name)}</button>`,
          )
          .join("")}</div>`
      : "";

  return `<div class="cl-node-drawer" role="region" aria-label="选择代理节点">
    ${groupTabs}
    <div class="cl-drawer-toolbar">
      ${
        activeGroup.nodes.length > 6
          ? `<div class="cl-search-wrap">
              ${ic("search", 12)}
              <input type="text" id="q-cl-node-search" value="${esc(nodeSearchQuery)}" placeholder="搜索节点或协议…" autocomplete="off" spellcheck="false" />
            </div>`
          : `<span class="cl-drawer-count">${activeGroup.nodes.length} 个节点</span>`
      }
      <button type="button" class="cl-drawer-chip ${sortNodesByDelay ? "active" : ""}" id="q-cl-sort-delay" title="按延迟从低到高排序">延迟</button>
      <button type="button" class="cl-drawer-chip" id="q-cl-test-group" data-group="${esc(activeGroup.name)}" title="测试当前策略组所有节点延迟" ${testingGroup ? "disabled" : ""}>${ic("gauge", 11)}${testingGroup ? "测速中" : "测速"}</button>
    </div>
    <div class="cl-node-list" id="q-cl-node-list">${nodeListRowsHtml(activeGroup)}</div>
  </div>`;
}

/** Clash 控制中心卡片（仅在模块启用且有实例时出现） */
function tileClash(): string {
  if (!state?.clash_enabled) return "";
  const ov = clashOverview;
  const health = state.clash_health;
  const online = ov ? ov.status === "online" : health?.status === "online";
  const statusText = online ? "在线" : ov?.status === "auth_error" ? "Secret 错" : "离线";
  const name = ov?.instance.name ?? health?.instance_name ?? "Clash";
  const mode: ClashMode = ov?.mode ?? (health?.mode as ClashMode) ?? "rule";
  const routeMode: ClashRoutingMode = ov?.instance.routing_mode ?? "mixed";
  const primaryGroup = resolvePrimaryGroup(ov);
  const currentNode = primaryGroup?.nodes.find((n) => n.name === primaryGroup.now);
  const nodeDelay = delayTone(currentNode);
  const selectableGroups = getSelectableGroups(ov);
  const hasPrevProxy = !!state.clash_prev_proxy_label;

  const currentGroupLabel =
    selectableGroups.length > 1
      ? `${primaryGroup?.name ?? "节点"}`
      : "节点";
  return `<section class="tile wide cl-quick-tile ${online ? "is-online" : "is-offline"}" aria-label="Clash 控制">
    <div class="cl-head-row">
      <span class="cl-status-dot ${online ? "ok" : "err"}" title="${esc(statusText)}" aria-hidden="true"></span>
      <span class="cl-inst-name" title="${esc(name)}">${esc(name)}</span>
      <span class="cl-status-text ${online ? "ok" : "err"}">${esc(statusText)}</span>
      <span class="spacer"></span>
      <div class="cl-head-actions">
        ${
          ov
            ? `<button type="button" class="icon-btn sm cl-act-ic" id="q-cl-copy" title="${
                os.IS_MACOS ? "复制终端代理命令（Shell）" : "复制终端代理命令（PowerShell）"
              }" aria-label="复制终端代理命令">${ic("terminal", 12)}</button>`
            : ""
        }
        ${
          hasPrevProxy
            ? `<button type="button" class="cl-mini-btn" id="q-cl-prev" title="恢复：${esc(state.clash_prev_proxy_label!)}">原代理</button>`
            : ""
        }
        <button type="button" class="cl-mini-btn" id="q-cl-open" title="打开 Clash 控制中心">详情</button>
      </div>
    </div>

    <div class="cl-telemetry-row">
      <div class="segmented cl-mode-seg" role="group" aria-label="出站模式">
        ${(["rule", "global", "direct"] as ClashMode[])
          .map(
            (m) =>
              `<button type="button" class="q-cl-mode" data-mode="${m}" aria-pressed="${mode === m}" ${online ? "" : "disabled"}>${
                m === "global" ? "全局" : m === "direct" ? "直连" : "规则"
              }</button>`,
          )
          .join("")}
      </div>
      <span class="spacer"></span>
      <div class="cl-rate-box" aria-label="实时速率">
        <svg id="q-cl-spark" class="cl-spark" width="${SPARK_W}" height="${SPARK_H}" viewBox="0 0 ${SPARK_W} ${SPARK_H}" preserveAspectRatio="none" aria-hidden="true">${sparkSvgInner()}</svg>
        <div id="q-cl-rate" class="cl-rate-nums">
          <span class="cl-rate-line up"><i>↑</i><span id="q-cl-up">${esc(formatBytesRate(clashTraffic.up))}</span></span>
          <span class="cl-rate-line down"><i>↓</i><span id="q-cl-down">${esc(formatBytesRate(clashTraffic.down))}</span></span>
        </div>
      </div>
    </div>

    ${
      ov
        ? `<div class="cl-route-row">
            <span class="cl-row-label">接管</span>
            <div class="cl-route-pills" role="group" aria-label="系统代理接管方式">
              ${(
                [
                  ["mixed", "混合", ov.instance.mixed_port ? String(ov.instance.mixed_port) : ""],
                  ["rule_port", "规则", ov.instance.rule_port ? String(ov.instance.rule_port) : "端口"],
                  ["gfwlist_pac", "GFWList", ""],
                ] as [ClashRoutingMode, string, string][]
              )
                .map(
                  ([r, label, sub]) =>
                    `<button type="button" class="q-cl-route" data-route="${r}" aria-pressed="${routeMode === r}" title="${esc(
                      r === "mixed"
                        ? "使用混合端口接管全部系统代理流量"
                        : r === "rule_port"
                          ? `使用规则端口${sub && sub !== "端口" ? ` ${sub}` : ""} 接管`
                          : "使用 SuNet 内置 GFWList PAC 按域名分流",
                    )}"><span>${esc(label)}</span>${
                      sub && r === "rule_port" ? `<small class="cl-port-sub">${esc(sub)}</small>` : ""
                    }</button>`,
                )
                .join("")}
            </div>
          </div>`
        : ""
    }

    ${
      online && primaryGroup
        ? `<div class="cl-node-row">
            <span class="cl-row-label" title="${esc(currentGroupLabel)}">节点</span>
            <button type="button" class="cl-node-trigger ${nodeDrawerOpen ? "open" : ""}" id="q-cl-node-trigger" aria-expanded="${nodeDrawerOpen}" title="${esc(`${primaryGroup.name} · ${primaryGroup.now || "未选择"}（点击切换节点或策略组）`)}">
              <span class="cl-node-dot ${nodeDelay.cls}" aria-hidden="true"></span>
              <span class="cl-node-current">${esc(primaryGroup.now || "选择节点")}</span>
              ${nodeDelay.label !== "—" ? `<span class="cl-node-ms ${nodeDelay.cls}">${esc(nodeDelay.label)}</span>` : ""}
              <span class="cl-node-caret ${nodeDrawerOpen ? "open" : ""}" aria-hidden="true">${ic("chevron", 11)}</span>
            </button>
            ${
              primaryGroup.type === "Selector"
                ? `<button type="button" class="sm cl-best-btn" id="q-cl-best" data-group="${esc(primaryGroup.name)}" title="测速并切换最低延迟节点">${ic("zap", 11)}最优</button>`
                : ""
            }
          </div>
          ${nodeDrawerOpen && ov ? nodeDrawerHtml(ov, primaryGroup) : ""}`
        : !online
          ? `<div class="cl-offline-row">
              <span class="cl-offline-msg">${
                ov?.status === "auth_error"
                  ? "控制器 Secret 验证失败，请检查实例配置"
                  : "连接不可用，可一键切回直连避免断网"
              }</span>
              <button type="button" class="sm danger" id="q-cl-rescue">切直连</button>
            </div>`
          : `<div class="cl-loading-row">正在同步策略组与节点…</div>`
    }
  </section>`;
}

function tileHosts(v: View): string {
  const h = state!.hosts;
  const val = !h.block_present ? "未写入" : `${h.enabled_entries} 条`;
  const sub = !h.block_present
    ? "托管区块未启用"
    : state!.hosts_pending
      ? "有草稿待写入"
      : "已同步到系统";
  return `<div class="tile q-metric-tile ${v.hostsOn ? "is-set" : ""}">
    <div class="tile-top">
      <span class="tile-icon">${ic("hosts", 13)}</span>
      <span class="tile-name">hosts</span>
      <span class="spacer"></span>
      ${
        v.hostsNeedsWrite
          ? `<button type="button" class="q-tile-cta primary" id="q-hosts-apply" ${v.ro ? "disabled" : ""}>写入</button>`
          : `<button type="button" class="q-tile-cta" id="q-hosts-go">查看</button>`
      }
    </div>
    <div class="q-metric-body">
      <span class="q-metric-val">${esc(val)}</span>
      <span class="q-metric-sub">${esc(sub)}</span>
    </div>
    ${
      state!.hosts_pending && h.block_present
        ? `<button type="button" class="link q-inline-diff" id="q-hosts-go2">查看草稿对比</button>`
        : ""
    }
  </div>`;
}

function formatDnsRow(raw: string, fallbackFam: string): { fam: string; val: string } {
  const s = raw.replace(/^DNS\s*/i, "").trim();
  const autoMatch = s.match(/^(?:自动\((v[46])\)|(IPv[46])\s*自动获取)$/i);
  if (autoMatch) {
    const fam = (autoMatch[1] || autoMatch[2].replace("IP", "")).toLowerCase();
    return { fam, val: "自动" };
  }
  const manualMatch = s.match(/^手动\((v[46])\)\s*(.*)$/i);
  if (manualMatch) {
    return { fam: manualMatch[1].toLowerCase(), val: manualMatch[2] || "手动" };
  }
  return { fam: fallbackFam, val: s };
}

function tileDns(v: View): string {
  const d4 = formatDnsRow(state!.tray.dns_v4, "v4");
  const d6 = formatDnsRow(state!.tray.dns_v6, "v6");
  return `<div class="tile q-metric-tile ${v.dnsManual ? "is-set" : ""}">
    <div class="tile-top">
      <span class="tile-icon">${ic("dns", 13)}</span>
      <span class="tile-name">DNS</span>
      <span class="spacer"></span>
      <button type="button" class="q-tile-cta" id="q-dns-go">${v.dnsManual ? "调整" : "配置"}</button>
    </div>
    <div class="tile-state q-dns-lines">
      <div class="q-dns-line" title="${esc(`${d4.fam} ${d4.val}`)}"><span class="q-dns-fam">${esc(d4.fam)}</span><span class="q-dns-val">${esc(d4.val).replace(/\//g, "/<wbr>")}</span></div>
      <div class="q-dns-line" title="${esc(`${d6.fam} ${d6.val}`)}"><span class="q-dns-fam">${esc(d6.fam)}</span><span class="q-dns-val">${esc(d6.val).replace(/\//g, "/<wbr>")}</span></div>
      ${
        v.dnsManual && !v.ro
          ? `<button type="button" class="link q-dns-reset-link" id="q-dns-reset" title="把 IPv4/IPv6 都交回自动获取">还原自动</button>`
          : ""
      }
    </div>
  </div>`;
}

function tileClear(v: View): string {
  return `<div class="q-clear-strip">
    <span class="q-clear-ic" aria-hidden="true">${ic("power", 12)}</span>
    <span class="q-clear-label">清除代理设置</span>
    <span class="q-clear-hint" title="同时删除 PAC，不区分代理来源；5 秒内可撤销">含 PAC · 5s 可撤销</span>
    <span class="spacer"></span>
    <button type="button" class="sm q-clear-btn" id="q-clear" ${v.ro ? "disabled" : ""}>清除</button>
  </div>`;
}

function undoStrip(): string {
  if (!state?.can_undo_clear) {
    dismissedNotes.delete("undo");
    saveDismissedNotes();
    return "";
  }
  if (dismissedNotes.has("undo")) return "";
  return `<div class="flyout-note warn" data-note-key="undo">
    <span class="grow">刚刚清除了系统代理</span>
    <button type="button" class="sm" id="q-undo">${ic("undo", 13)}撤销</button>
    ${noteCloseBtn("undo", "关闭提示")}
  </div>`;
}

function chips(v: View): string {
  const s = state!;
  return s.profiles
    .map(
      (p) => `<button type="button" class="chip ${p.id === s.active_profile_id ? "active" : ""}"
        data-profile="${esc(p.id)}" title="${esc(p.name)}" ${v.ro ? "disabled" : ""}>${
          p.id === s.active_profile_id ? `<span class="chip-dot" aria-hidden="true"></span>` : ""
        }${esc(p.name)}</button>`,
    )
    .join("");
}

// ---------------------------------------------------------------------------
// 交互
// ---------------------------------------------------------------------------

/** 内联确认条：贴在 body 顶部（小窗里居中弹层会很挤） */
function inlineConfirm(
  text: string,
  confirmLabel: string,
  onOk: () => void | Promise<void>,
  danger = false,
): void {
  const holder = document.querySelector(".flyout-body") as HTMLElement;
  holder.querySelectorAll(".inline-confirm").forEach((n) => n.remove());
  const strip = document.createElement("div");
  strip.className = `inline-confirm ${danger ? "danger" : ""}`;
  // pi-lens-ignore: no-inner-html-js -- 动态内容均经 esc/ui.esc 转义后拼接（项目统一模板写法）
  strip.innerHTML = `
    <span class="grow">${esc(text)}</span>
    <div class="inline-actions">
      <button type="button" class="sm" id="ic-cancel">取消</button>
      <button type="button" class="sm ${danger ? "danger" : "primary"}" id="ic-ok">${esc(
        confirmLabel,
      )}</button>
    </div>`;
  holder.prepend(strip);
  fitHeight();
  strip.querySelector("#ic-cancel")?.addEventListener("click", () => {
    strip.remove();
    fitHeight();
  });
  strip.querySelector("#ic-ok")?.addEventListener("click", async () => {
    strip.remove();
    fitHeight();
    await onOk();
  });
}

/** 操作期间的临时提示（例如探测失败），贴在 body 顶部 */
function flash(text: string, danger = false, retry?: () => void): void {
  const holder = document.querySelector(".flyout-body") as HTMLElement;
  holder.querySelectorAll(".inline-confirm").forEach((n) => n.remove());
  const strip = document.createElement("div");
  strip.className = `inline-confirm ${danger ? "danger" : "warn"}`;
  // pi-lens-ignore: no-inner-html-js -- 动态内容均经 esc/ui.esc 转义后拼接（项目统一模板写法）
  strip.innerHTML = `<span class="grow">${esc(text)}</span>
    <div class="inline-actions">
      ${retry ? `<button type="button" class="sm danger" id="fc-retry">仍然开启</button>` : ""}
      <button type="button" class="sm" id="fc-close">知道了</button>
    </div>`;
  holder.prepend(strip);
  fitHeight();
  strip.querySelector("#fc-close")?.addEventListener("click", () => {
    strip.remove();
    fitHeight();
  });
  strip.querySelector("#fc-retry")?.addEventListener("click", () => {
    strip.remove();
    fitHeight();
    retry?.();
  });
}

function bind(): void {
  const $ = (sel: string) => document.querySelector(sel) as HTMLButtonElement | null;

  $("#q-close")?.addEventListener("click", () => void api.quickHide());
  $("#q-open")?.addEventListener("click", () => void api.quickOpenMain(null));
  $("#q-settings")?.addEventListener("click", () => void api.quickOpenMain("settings"));
  $("#q-refresh")?.addEventListener("click", (e) => {
    const btn = e.currentTarget as HTMLButtonElement;
    btn.classList.add("is-spinning");
    void refresh(true).finally(() => {
      window.setTimeout(() => btn.classList.remove("is-spinning"), 260);
    });
  });
  $("#q-theme")?.addEventListener("click", () => {
    cycleTheme();
    render();
  });

  // ---- Clash 控制 ----
  $("#q-cl-open")?.addEventListener("click", () => void api.quickOpenMain("clash"));
  $("#q-cl-prev")?.addEventListener("click", (e) => {
    const btn = e.currentTarget as HTMLButtonElement;
    void run(btn, async () => {
      const r = await api.clashRestorePrevProxy();
      if (r.ok) ui.toast("info", "已恢复原系统代理", r.message);
      else ui.showReport(r, "恢复原代理失败");
    });
  });
  $("#q-cl-copy")?.addEventListener("click", async () => {
    const inst = clashOverview?.instance;
    if (!inst) return;
    const shell = os.IS_MACOS ? "bash" : "powershell";
    const cmd = buildTerminalProxyCmd(
      {
        host: inst.host,
        httpPort: inst.mixed_port || inst.http_port || 0,
        socksPort: inst.mixed_port || inst.socks_port || 0,
      },
      shell,
    );
    if (!cmd) return;
    try {
      await navigator.clipboard.writeText(cmd);
      ui.toast("info", "已复制终端代理命令", cmd);
    } catch {
      ui.toast("warn", "复制失败", cmd);
    }
  });
  document.querySelectorAll<HTMLButtonElement>(".q-cl-mode").forEach((btn) => {
    btn.addEventListener("click", () => {
      const mode = btn.dataset.mode as ClashMode;
      void run(btn, async () => {
        await api.clashSetMode(mode);
        ui.toast(
          "info",
          "出站模式已切换",
          mode === "global" ? "全局" : mode === "direct" ? "直连" : "规则",
        );
      });
    });
  });
  document.querySelectorAll<HTMLButtonElement>(".q-cl-route").forEach((btn) => {
    btn.addEventListener("click", () => {
      const route = btn.dataset.route as ClashRoutingMode;
      void run(btn, async () => {
        const r = await api.clashSetRoutingMode(route);
        if (r.ok) ui.toast("info", "接管方式已切换", r.message);
        else ui.showReport(r, "切换接管方式失败");
      });
    });
  });
  $("#q-cl-node-trigger")?.addEventListener("click", () => {
    nodeDrawerOpen = !nodeDrawerOpen;
    if (!nodeDrawerOpen) nodeSearchQuery = "";
    render();
  });
  document.querySelectorAll<HTMLButtonElement>(".cl-group-tab").forEach((btn) => {
    btn.addEventListener("click", () => {
      selectedGroupName = btn.dataset.selectGroup ?? "";
      nodeSearchQuery = "";
      render();
    });
  });
  const searchEl = document.getElementById("q-cl-node-search") as HTMLInputElement | null;
  searchEl?.addEventListener("input", () => {
    nodeSearchQuery = searchEl.value;
    updateNodeListInPlace();
  });
  searchEl?.addEventListener("keydown", (ev) => {
    if (ev.key === "Enter" && !ev.isComposing) {
      ev.preventDefault();
      const first = document.querySelector(".cl-node-item") as HTMLButtonElement | null;
      first?.click();
    }
  });
  $("#q-cl-sort-delay")?.addEventListener("click", () => {
    sortNodesByDelay = !sortNodesByDelay;
    render();
  });
  $("#q-cl-test-group")?.addEventListener("click", (e) => {
    const group = (e.currentTarget as HTMLButtonElement).dataset.group;
    if (!group || testingGroup) return;
    testingGroup = true;
    render();
    void api
      .clashTestGroup(group)
      .then((results) => {
        const map = new Map(results.map((r) => [r.name, r]));
        const g = clashOverview?.groups.find((x) => x.name === group);
        if (g) {
          for (const n of g.nodes) {
            const res = map.get(n.name);
            if (!res) continue;
            n.delay_ms = res.ok && res.delay_ms ? res.delay_ms : null;
            n.timed_out = !res.ok || !res.delay_ms;
          }
        }
      })
      .catch((err) => {
        ui.toast("warn", "测速失败", errText(err));
      })
      .finally(() => {
        testingGroup = false;
        render();
      });
  });
  bindNodeItemClicks();
  $("#q-cl-best")?.addEventListener("click", (e) => {
    const btn = e.currentTarget as HTMLButtonElement;
    const group = btn.dataset.group!;
    void run(btn, async () => {
      const best = await api.clashSelectBest(group);
      ui.toast("info", `${group} 最优节点`, `${best.selected}（${best.delay_ms} ms）`);
    });
  });
  $("#q-cl-rescue")?.addEventListener("click", (e) => {
    const btn = e.currentTarget as HTMLButtonElement;
    void run(btn, async () => {
      const r = await api.clashSyncSystemProxy(false);
      if (r.ok) ui.toast("info", "已切回系统直连", r.message);
      else ui.showReport(r, "切回直连失败");
    });
  });

  // ---- 跳转 ----
  $("#q-dns-go")?.addEventListener("click", () => void api.quickOpenMain("dns"));
  $("#q-hosts-go")?.addEventListener("click", () => void api.quickOpenMain("hosts"));
  $("#q-hosts-go2")?.addEventListener("click", () => void api.quickOpenMain("hosts"));
  $("#q-crash")?.addEventListener("click", () => void api.quickOpenMain("profiles"));
  $("#q-pac")?.addEventListener("click", () => void api.quickOpenMain("proxy"));
  $("#q-new")?.addEventListener("click", () => void api.quickOpenMain("profiles"));
  document.querySelectorAll<HTMLButtonElement>("[data-dismiss-note]").forEach((btn) => {
    btn.addEventListener("click", () => {
      const key = btn.dataset.dismissNote;
      if (!key) return;
      dismissNote(key);
      btn.closest(".flyout-note")?.remove();
      fitHeight();
    });
  });

  // ---- 代理开关 ----
  $("#q-proxy")?.addEventListener("change", (e) => {
    const box = e.target as HTMLInputElement;
    const wantOn = box.checked;
    if (!wantOn) {
      void run(box, async () => {
        const isClashLinked = !!state?.clash_proxy_link || isSunetPacUrl(state?.proxy.autoconfig_url);
        const r = isClashLinked
          ? await api.clashSyncSystemProxy(false)
          : await api.proxySet(
              { enable: false, host: "", port: 0, bypass: "", force: false },
              false,
            );
        if (r.ok) ui.toast("info", "系统代理已关闭", r.message);
        else flash(r.message, true);
      });
      return;
    }
    const cfg = activeProxy();
    if (!cfg) {
      box.checked = false;
      flash("当前方案里没有代理地址，请先到「代理」页填写", true);
      void api.quickOpenMain("proxy");
      return;
    }
    const probe = state!.settings.proxy_probe_before_enable;
    const request = { ...cfg, enable: true as const, force: false };
    void run(box, async () => api.proxySet(request, probe)).then((r) => {
      if (!r) return;
      if (r.ok) {
        ui.toast("info", "系统代理已开启", "Chromium 系应用通常无需重启");
      } else if (r.steps.some((step) => step.message.includes("[E3005]"))) {
        inlineConfirm(
          `${r.message}。停用 PAC 会改变原有分流，可能影响公司 VPN / 企业网关。`,
          "停用 PAC 并开启",
          () =>
            run(null, async () => {
              const r2 = await api.proxySet({ ...request, disable_pac: true }, probe);
              if (r2.ok) ui.toast("info", "系统代理已开启", "PAC 已停用");
              else ui.showReport(r2, "开启代理失败");
            }),
          true,
        );
      } else if (r.steps.some((step) => step.message.includes("[E3001]"))) {
        flash(r.message, true, () => {
          void run(null, async () => {
            const r2 = await api.proxySet({ ...request, force: true }, false);
            if (r2.ok) ui.toast("info", "系统代理已开启", "已跳过连通性自检");
            else ui.showReport(r2, "开启代理失败");
          });
        });
      } else {
        flash(r.message, true);
      }
    });
  });

  // ---- hosts 写入 ----
  $("#q-hosts-apply")?.addEventListener("click", (e) => {
    const btn = e.currentTarget as HTMLButtonElement;
    inlineConfirm(`写入系统 hosts 需要一次管理员授权（${os.AUTH_HINT}）`, "继续", () =>
      run(btn, async () => {
        const r = await api.hostsApply();
        if (r.ok) ui.toast("info", "hosts 已写入", r.message);
        else ui.showReport(r, "hosts 写入失败");
      }),
    );
  });

  // ---- DNS 还原为自动 ----
  $("#q-dns-reset")?.addEventListener("click", (e) => {
    const btn = e.currentTarget as HTMLButtonElement;
    inlineConfirm("把 IPv4 / IPv6 DNS 都交回自动获取？需要一次管理员授权", "还原", () =>
      run(btn, async () => {
        const alias = activeAlias();
        if (!alias) {
          flash("没有可操作的网卡，请到 DNS 页选择", true);
          return;
        }
        const r = await api.dnsReset(alias, null);
        if (r.ok) ui.toast("info", "DNS 已还原为自动获取", r.message);
        else ui.showReport(r, "DNS 还原失败");
      }),
    );
  });

  // ---- 彻底清除 ----
  $("#q-clear")?.addEventListener("click", () => {
    inlineConfirm(
      "彻底清除系统代理设置（含 PAC），不区分来源，5 秒内可撤销",
      "清除",
      () =>
        run(null, async () => {
          await api.proxyClear();
        }),
      true,
    );
  });

  $("#q-undo")?.addEventListener("click", (e) => {
    void run(e.currentTarget as HTMLButtonElement, async () => {
      await api.proxyUndoClear();
      ui.toast("info", "已撤销", "系统代理配置已原样写回");
    });
  });

  // ---- 方案切换 ----
  document.querySelectorAll<HTMLButtonElement>("[data-profile]").forEach((btn) => {
    btn.addEventListener("click", () => {
      const id = btn.dataset.profile!;
      const p = state?.profiles.find((x) => x.id === id);
      if (!p || id === state?.active_profile_id) return;
      const go = () =>
        run(btn, async () => {
          const r = await api.profileApply(id);
          if (r.ok) ui.toast("info", "切换完成", r.message);
          else ui.showReport(r, "切换失败");
        });
      if (profileNeedsPrompt(p)) {
        inlineConfirm(`切换到「${p.name}」？需要一次管理员授权（${os.AUTH_HINT}）`, "切换", go);
      } else {
        void go();
      }
    });
  });
}

function bindNodeItemClicks(): void {
  document.querySelectorAll<HTMLButtonElement>(".cl-node-item").forEach((btn) => {
    btn.addEventListener("click", () => {
      const group = btn.dataset.pickGroup!;
      const node = btn.dataset.pickNode!;
      nodeDrawerOpen = false;
      nodeSearchQuery = "";
      const g = clashOverview?.groups.find((x) => x.name === group);
      if (g) g.now = node;
      render();
      void run(null, async () => {
        await api.clashSelectProxy(group, node);
        ui.toast("info", `${group} 已切换`, node);
      });
    });
  });
}

function updateNodeListInPlace(): void {
  const listEl = document.getElementById("q-cl-node-list");
  const primaryGroup = resolvePrimaryGroup(clashOverview);
  if (!listEl || !primaryGroup) return;
  // pi-lens-ignore: no-inner-html-js -- nodeListRowsHtml 内部所有动态字段均经过 esc() 转义
  listEl.innerHTML = nodeListRowsHtml(primaryGroup);
  bindNodeItemClicks();
  fitHeight();
}

function activeProfile(): ProfileBrief | undefined {
  return state?.profiles.find((x) => x.id === state?.active_profile_id);
}

function profileNeedsPrompt(p: ProfileBrief): boolean {
  return p.needs_elevation;
}

function activeProxy(): {
  host: string;
  port: number;
  https?: { host: string; port: number };
  socks?: { host: string; port: number };
  bypass: string;
} | null {
  const p = activeProfile();
  if (!p) return null;
  const ep = (host: string, port: number) =>
    host.trim() && port > 0 ? { host: host.trim(), port } : undefined;
  const https = ep(p.proxy_https_host, p.proxy_https_port);
  const socks = ep(p.proxy_socks_host, p.proxy_socks_port);
  const http = p.proxy_host.trim() && p.proxy_port > 0;
  if (!http && !https && !socks) return null;
  return {
    host: p.proxy_host.trim(),
    port: p.proxy_port,
    https,
    socks,
    bypass: p.proxy_bypass,
  };
}

function activeAlias(): string | null {
  const p = activeProfile();
  return p && p.dns_alias.trim() ? p.dns_alias : null;
}

async function run<T>(el: HTMLElement | null, fn: () => Promise<T>): Promise<T | undefined> {
  if (busy) {
    flash("上一步操作还在执行，请稍候…");
    return undefined;
  }
  busy = true;
  await api.quickSetPinned(true).catch(() => undefined);
  try {
    const result = el instanceof HTMLButtonElement ? await ui.withBusy(el, fn) : await fn();
    return result;
  } catch (e) {
    flash(errText(e), true);
    return undefined;
  } finally {
    busy = false;
    await api.quickSetPinned(false).catch(() => undefined);
    await refresh(true);
  }
}
