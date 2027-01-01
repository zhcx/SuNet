// 任务栏快捷小窗（托盘左键弹出，label = quick）
//
// 设计目标：**不打开主窗口就能完成日常操作**，所以它是一套独立的"瓦片"界面，
// 不是主界面的压缩版：
//   · 顶部只留一行状态（方案 / 权限 / 脏标记），不摆标签页
//   · 主体是 4 块可点瓦片：代理（大号开关）、hosts、DNS、清除代理
//   · 方案切换做成一行 chip，点一下即切
//   · 一切需要提权或破坏性的动作走**内联确认条**，不用居中弹层（小窗放不下）
//
// 交互原则：能在面板里一步做完的，绝不把用户丢回主窗口；
// 但需要"看到细节"的操作（编辑条目、选服务商、看快照）一律跳主窗口对应标签页。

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
} from "./api";
import { initAccent, initTheme, onThemeChange, cycleTheme, currentMode } from "./theme";
import { icon, type IconName } from "./icons";
import { buildTerminalProxyCmd } from "./proxy-env";
import * as ui from "./ui";
import * as os from "./platform";

const ic = (name: IconName, size = 16) => `<span class="i">${icon[name](size)}</span>`;
const esc = ui.esc;

let state: AppStateView | null = null;
let clashOverview: ClashOverview | null = null;
let clashTraffic: ClashTraffic = { up: 0, down: 0 };
let busy = false;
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

export async function bootQuick(): Promise<void> {
  os.markPlatform();
  document.documentElement.dataset.win = "quick";
  initAccent();
  initTheme();
  onThemeChange(() => void refresh());

  await listen<{ level: string; title: string; body: string }>("sunet://notify", (ev) => {
    const p = ev.payload;
    if (p.level === "info") return; // 面板里只留需要用户知道的（§5.4.4 通知策略）
    ui.toast((p.level as "warn" | "error") ?? "warn", p.title, p.body);
  });
  await listen("sunet://report", () => void refresh());
  // 面板被反复唤出（失焦只隐藏），每次弹出都重新拉状态，
  // 否则设置改动、方案删除、主窗口里的操作都可能在面板上留下陈旧显示。
  await listen("sunet://refresh", () => void refresh());
  // 每次弹出都重置失焦宽限计时：后端 show 时会发 quick-shown；
  // 这里再以 WebView 的可见性变化兜底（事件可能在页面就绪前发出而丢失）。
  // 同时顺手重拉一次状态：面板是常驻窗口，停在隐藏状态时不会自己更新，
  // 只有靠这两条事件把「切换过 DNS / 方案」的结果带到界面上。
  await listen("sunet://quick-shown", () => {
    shownAt = Date.now();
    void refresh();
    if (state?.clash_enabled) {
      void api.clashStreamTraffic(true).catch(() => undefined);
    }
  });
  await listen<ClashTraffic>("sunet://clash-traffic", (ev) => {
    clashTraffic = ev.payload;
    const rateEl = document.getElementById("q-cl-rate");
    if (rateEl) {
      rateEl.textContent = `↑${formatBytesRate(ev.payload.up)} ↓${formatBytesRate(ev.payload.down)}`;
    }
  });
  await listen("sunet://clash-health", () => {
    if (!document.querySelector(".inline-confirm")) void refresh();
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

  // 点到面板以外就收起（浮窗的标准交互）：
  // 顶层窗口的失焦事件在 WebView2 里会丢（tao 的激活/键盘焦点状态机被
  // WebView2 抢焦点打乱），浏览器标准的 window blur 是可靠信号。
  // 刚弹出的 ~1 秒里有加载/激活抖动引起的 blur，按时间阈值忽略。
  window.addEventListener("blur", () => {
    // 操作进行中不收：授权框（macOS 的管理员密码框 / Windows 的 UAC）必然抢焦点，
    // 而这正是用户要"看着结果"的时候。后端那条 Focused(false) 有 quick_pinned 闸，
    // 这里是前端这条独立信号的同义闸（busy 与 pinned 在同一处置位/复位）。
    if (busy) return;
    if (Date.now() - shownAt < 1000) return;
    void api.quickHide();
  });

  document.addEventListener("keydown", (e) => {
    if (e.key !== "Escape") return;
    // 先关闭顶部临时提示 / 内联确认条或 toast，再按一次 Esc 才收起整个快捷面板
    const activeConfirm = document.querySelector(".inline-confirm");
    if (activeConfirm) {
      activeConfirm.remove();
      fitHeight();
      return;
    }
    const activeToast = document.querySelector(".toast");
    if (activeToast) {
      activeToast.remove();
      return;
    }
    void api.quickHide();
  });

  // 新开的面板不该继承上一次操作遗留的"钉住"状态；同时这也是面板就绪的信号
  await api.quickSetPinned(false).catch(() => undefined);
  await refresh();

  // 网卡 DNS 状态的首次采集要走 PowerShell（约 1 秒，主进程后台线程在做），
  // 面板可能先于它渲染完，所以补一次延迟刷新，避免 DNS 瓦片长期显示默认值
  window.setTimeout(() => {
    // 巡检确认条与首次 DNS 后台采集可能重叠；重绘会清掉用户尚未确认的计划。
    if (!document.querySelector(".inline-confirm")) void refresh();
  }, 1600);
}

let clashRefreshSeq = 0;

async function refresh(): Promise<void> {
  try {
    state = await api.getAppState();
  } catch (e) {
    renderFatal(errText(e));
    return;
  }
  ui.setElevated(state.prand.is_elevated);
  if (!state.clash_enabled) {
    clashOverview = null;
    void api.clashStreamTraffic(false).catch(() => undefined);
  }
  // 零等待秒开：拿到本地状态立刻首帧渲染，绝不被远端 NAS 探测卡住弹出速度
  if (!document.querySelector(".inline-confirm")) render();

  if (state.clash_enabled) {
    const seq = ++clashRefreshSeq;
    void api
      .clashOverview()
      .then((ov) => {
        if (seq !== clashRefreshSeq) return;
        clashOverview = ov;
        clashTraffic = { up: ov.up_bytes_per_sec, down: ov.down_bytes_per_sec };
        if (!document.querySelector(".inline-confirm")) render();
      })
      .catch(() => {
        if (seq !== clashRefreshSeq) return;
        clashOverview = null;
        if (!document.querySelector(".inline-confirm")) render();
      });
  }
}

function renderFatal(msg: string): void {
  const app = document.getElementById("app")!;
  // pi-lens-ignore: no-inner-html-js -- 动态内容均经 esc/ui.esc 转义后拼接（项目统一模板写法）
  app.innerHTML = `
    <div class="flyout">
      <div class="flyout-head" data-tauri-drag-region="deep">
        <span class="flyout-title">${ic("zap", 15)}速网</span>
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
  document.getElementById("q-fatal-retry")?.addEventListener("click", () => void refresh());
  document.getElementById("q-fatal-dismiss")?.addEventListener("click", () => void api.quickHide());
}

// ---------------------------------------------------------------------------
// 渲染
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

function render(): void {
  if (!state) return;
  const v = view();
  const s = state;

  // pi-lens-ignore: no-inner-html-js -- 动态内容均经 esc/ui.esc 转义后拼接（项目统一模板写法）
  document.getElementById("app")!.innerHTML = `
  <div class="flyout">
    <div class="flyout-head" data-tauri-drag-region="deep">
      <span class="flyout-title">
        <span class="dot ${v.proxyOn || v.hostsOn || v.dnsManual ? "on" : ""}"></span>速网
      </span>
      <span class="spacer"></span>
      <button class="icon-btn sm" id="q-theme" title="主题：${themeLabel()}">${themeIcon()}</button>
      <button class="icon-btn sm" id="q-main" title="打开主窗口">${ic("external", 14)}</button>
      <button class="icon-btn sm" id="q-close" title="收起（Esc）">${ic("close", 14)}</button>
    </div>

    <div class="flyout-status">
      <span class="badge plain">${esc(effectiveHeadline(v))}</span>
      ${s.prand.is_elevated ? `<span class="badge ok plain">已提权</span>` : ""}
      ${s.runtime.dirty ? `<span class="badge warn plain">已改系统配置</span>` : ""}
      ${s.runtime.lock_contended ? `<span class="badge warn plain">另一进程写入中</span>` : ""}
      ${v.ro ? `<span class="badge err plain">只读</span>` : ""}
    </div>

    <div class="flyout-body">
      ${notes()}
      ${tileClash()}
      ${tileProxy(v)}
      <div class="tiles">${tileHosts(v)}${tileDns(v)}</div>
      ${tileClear(v)}
      ${undoStrip()}
      <div class="flyout-section">${ic("profile", 13)}快速切换方案<span class="spacer"></span>${
        v.ro ? "" : `<button class="link sm" id="q-new">新建</button>`
      }</div>
      <div class="chip-row">${chips(v)}</div>
    </div>

    <div class="flyout-foot">
      <button class="sm" id="q-settings">${ic("gear", 14)}设置</button>
      <span class="spacer"></span>
      <button class="sm primary" id="q-open">主窗口</button>
    </div>
  </div>`;

  bind();
  fitHeight();
}

/** 上一次已生效的面板高度：用来避免高度没变时反复发窗口 resize IPC */
let lastFitHeight = 0;

/** 飞行面板贴内容：量出自然高度交给主进程调整窗口（底边不动） */
function fitHeight(): void {
  const head = document.querySelector(".flyout-head") as HTMLElement | null;
  const status = document.querySelector(".flyout-status") as HTMLElement | null;
  const foot = document.querySelector(".flyout-foot") as HTMLElement | null;
  const body = document.querySelector(".flyout-body") as HTMLElement | null;
  if (!head || !status || !foot || !body) return;

  // 不能用 body.scrollHeight：body 是 flex:1，内容不足时它会被拉到容器高度
  const kids = Array.from(body.children) as HTMLElement[];
  const cs = getComputedStyle(body);
  const gap = parseFloat(cs.rowGap || "0") || 0;
  const content =
    kids.reduce((sum, el) => sum + el.offsetHeight, 0) +
    gap * Math.max(0, kids.length - 1) +
    (parseFloat(cs.paddingTop) || 0) +
    (parseFloat(cs.paddingBottom) || 0);

  const natural = Math.ceil(
    head.offsetHeight + status.offsetHeight + foot.offsetHeight + content + 2,
  );
  // 高度没变就不再发 IPC（每次操作结束都会走到这里）；只有真正生效才记下来，
  // 失败时保留旧值以便下次重试。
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
  return m === "light" ? ic("sun", 14) : m === "dark" ? ic("moon", 14) : ic("auto", 14);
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
    // SuNet 自身的 Clash GFWList PAC 已在 Clash / 系统代理瓦片上清晰展示，不再弹冗余提示；
    // 只有外部/第三方 PAC 才在这里提醒（且仍可一键忽略）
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

/**
 * 代理瓦片要显示的落点清单：逐协议各一行。
 *
 * macOS 的 HTTP / HTTPS / SOCKS 是**三个互相独立的开关**，可以同时开着且各指一个
 * 地址（`scutil --proxy` 里三个 `*Enable` 都是 1）。以前这里只显示 `server`（HTTP →
 * HTTPS → SOCKS 里第一个开着的），另两个开着的协议在面板上完全看不见 —— 用户以为
 * 只走了一个代理，其实系统里还挂着两个。
 *
 * 开着时一律以**系统回读**为准（真实生效的才是该显示的）；只有回读拿不到逐协议
 * 信息时（老快照）才退回主落点。
 */
function proxyRows(v: View): { label: string; addr: string }[] {
  if (!v.proxyOn) return [];

  // 开着时以系统回读为准（真实生效的才是该显示的）；`proxyEndpoints` 负责逐协议过滤，
  // 回读拿不到逐协议信息时（老快照）它自己会退回主落点。
  const live = proxyEndpoints(state!.proxy);
  if (live.length) return live;

  // 没有逐协议信息：退回主落点（老快照）
  const main = state!.proxy.server.trim();
  if (main) return [{ label: "", addr: main }];

  // 主落点也空：用方案里配好的其它协议顶上（HTTP 留空时常见）
  if (!v.active) return [];
  const ep = (host: string, port: number) =>
    host.trim() && port > 0 ? `${host.trim()}:${port}` : "";
  return [
    { label: "HTTP", addr: ep(v.active.proxy_host, v.active.proxy_port) },
    { label: "HTTPS", addr: ep(v.active.proxy_https_host, v.active.proxy_https_port) },
    { label: "SOCKS", addr: ep(v.active.proxy_socks_host, v.active.proxy_socks_port) },
  ].filter((r) => r.addr !== "");
}

/** Clash / NAS 远端控制卡片（仅在 Clash 模块已启用且配置了实例时出现，未启用时零显示） */
function tileClash(): string {
  if (!state?.clash_enabled) return "";
  const ov = clashOverview;
  const health = state.clash_health;
  const online = ov ? ov.status === "online" : health?.status === "online";
  const name = ov?.instance.name ?? health?.instance_name ?? "Clash";
  const mode: ClashMode = (ov?.mode ?? (health?.mode as ClashMode) ?? "rule");
  const routeMode: ClashRoutingMode = ov?.instance.routing_mode ?? "mixed";
  const primaryGroup =
    ov?.groups.find((g) => g.pinned && g.type === "Selector") ??
    ov?.groups.find((g) => g.type === "Selector") ??
    ov?.groups[0];

  const linkedHere =
    !!state.clash_proxy_link &&
    (!ov || state.clash_proxy_link.instance_id === ov.instance.id);
  return `<div class="tile wide cl-quick-tile ${online ? "on" : ""}">
    <div class="tile-top">
      <span class="tile-icon">${ic("zap", 15)}</span>
      <span class="tile-name">${esc(name)}</span>
      <span class="badge plain ${online ? "ok" : "err"}" style="font-size:10.5px">${online ? "在线" : ov?.status === "auth_error" ? "Secret错" : "离线"}</span>
      ${linkedHere ? `<span class="badge ok plain" style="font-size:10.5px">已联动</span>` : ""}
      <span class="tile-top-actions">
        ${
          ov
            ? `<button class="icon-btn sm" id="q-cl-copy" title="${os.IS_MACOS ? "复制终端代理命令（Shell）" : "复制终端代理命令（PowerShell / Shell）"}">${ic("terminal", 13)}</button>`
            : ""
        }
        ${
          state.clash_prev_proxy_label
            ? `<button class="sm ghost" id="q-cl-prev" title="恢复：${esc(state.clash_prev_proxy_label)}">原代理</button>`
            : ""
        }
        <button class="sm ghost" id="q-cl-open" title="打开 Clash 控制中心">详情</button>
      </span>
    </div>
    <div class="cl-quick-row">
      <div class="segmented" role="group" aria-label="Clash 模式">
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
      <span id="q-cl-rate" class="faint" style="font-family:var(--mono);font-size:11px">↑${esc(formatBytesRate(clashTraffic.up))} ↓${esc(formatBytesRate(clashTraffic.down))}</span>
    </div>
    ${
      ov
        ? `<div class="cl-quick-row">
            <div class="segmented" role="group" aria-label="分流模式" style="width:100%;display:flex">
              ${(
                [
                  ["mixed", "混合"],
                  ["rule_port", ov.instance.rule_port ? `规则:${ov.instance.rule_port}` : "规则端口"],
                  ["gfwlist_pac", "GFWList"],
                ] as [ClashRoutingMode, string][]
              )
                .map(
                  ([r, label]) =>
                    `<button type="button" class="q-cl-route" data-route="${r}" aria-pressed="${routeMode === r}" style="flex:1;font-size:11px">${esc(label)}</button>`,
                )
                .join("")}
            </div>
          </div>`
        : ""
    }
    ${
      online && primaryGroup
        ? `<div class="cl-quick-row">
            <span class="faint" style="font-size:11.5px;white-space:nowrap">${esc(primaryGroup.name)}</span>
            <select id="q-cl-node" data-group="${esc(primaryGroup.name)}" style="flex:1;min-width:0;height:24px;font-size:11.5px">
              ${primaryGroup.nodes
                .map(
                  (n) =>
                    `<option value="${esc(n.name)}" ${n.name === primaryGroup.now ? "selected" : ""}>${esc(n.name)}${
                      n.delay_ms ? ` (${n.delay_ms}ms)` : n.timed_out ? " (超时)" : ""
                    }</option>`,
                )
                .join("")}
            </select>
            ${
              primaryGroup.type === "Selector"
                ? `<button class="sm" id="q-cl-best" data-group="${esc(primaryGroup.name)}" title="测速并切换最低延迟节点">最优</button>`
                : ""
            }
          </div>`
        : !online
          ? `<div class="cl-quick-row">
              <span class="muted" style="font-size:11.5px">连接不可用，可一键切回系统直连避免断网</span>
              <span class="spacer"></span>
              <button class="sm danger" id="q-cl-rescue">切直连</button>
            </div>`
          : ""
    }
  </div>`;
}

/** 代理瓦片：面板里的头号操作，用大号开关 + 一个通栏 */
function tileProxy(v: View): string {
  const cl = state!.clash_proxy_link;
  const rows = cl ? [] : proxyRows(v);
  const stateText = cl
    ? `由 Clash「${esc(cl.instance_name)}」联动（${esc(cl.mode_label)}）`
    : v.proxyOn
      ? "所有遵循系统代理的应用都会走它"
      : state!.proxy.pac_present
        ? isSunetPacUrl(state!.proxy.autoconfig_url)
          ? "当前由 SuNet GFWList 分流 PAC 接管"
          : "当前由外部 PAC 接管（手动代理不生效）"
        : "应用直连，不经过代理";
  return `<div class="tile wide ${v.proxyOn ? "on" : ""}">
    <div class="tile-top">
      <span class="tile-icon">${ic("proxy", 15)}</span>
      <span class="tile-name">系统代理</span>
      ${cl ? `<span class="badge ok plain" style="font-size:10.5px">Clash 联动</span>` : ""}
      <span class="spacer"></span>
      <label class="switch switch-lg" title="${os.PROXY_SWITCH_NOTICE}">
        <input type="checkbox" id="q-proxy" ${v.proxyOn ? "checked" : ""} ${
          v.ro ? "disabled" : ""
        } />
        <span class="track"></span>
      </label>
    </div>
    ${
      cl
        ? `<div class="tile-addr"><span class="proto-tag">${esc(
            cl.is_pac ? "GFWList" : cl.routing_mode === "rule_port" ? "规则" : "混合",
          )}</span>${esc(cl.endpoint)}</div>
          <div class="tile-state">${stateText}</div>`
        : rows.length
          ? rows
              .map(
                (r) =>
                  `<div class="tile-addr">${
                    r.label ? `<span class="proto-tag">${esc(r.label)}</span>` : ""
                  }${esc(r.addr)}</div>`,
              )
              .join("")
          : `<div class="tile-state">${stateText}</div>`
    }
  </div>`;
}

function tileHosts(v: View): string {
  const h = state!.hosts;
  const text = !h.block_present
    ? "托管区块未写入"
    : `已写入 ${h.enabled_entries} 条${state!.hosts_pending ? "（有草稿未写入）" : ""}`;
  return `<div class="tile ${v.hostsOn ? "on" : ""}">
    <div class="tile-top">
      <span class="tile-icon">${ic("hosts", 15)}</span>
      <span class="tile-name">hosts</span>
    </div>
    <div class="tile-state">${text}</div>
    <div class="tile-actions">
      ${
        v.hostsNeedsWrite
          ? `<button class="sm primary" id="q-hosts-apply" ${v.ro ? "disabled" : ""}>写入</button>`
          : `<button class="sm" id="q-hosts-go">查看</button>`
      }
      ${state!.hosts_pending && h.block_present ? `<button class="sm" id="q-hosts-go2">对比</button>` : ""}
    </div>
  </div>`;
}

function tileDns(v: View): string {
  const short = (x: string) => x.replace(/^DNS\s*/, "");
  return `<div class="tile ${v.dnsManual ? "on" : ""}">
    <div class="tile-top">
      <span class="tile-icon">${ic("dns", 15)}</span>
      <span class="tile-name">DNS</span>
    </div>
    <div class="tile-state">
      <div>${esc(short(state!.tray.dns_v4))}</div>
      <div>${esc(short(state!.tray.dns_v6))}</div>
    </div>
    <div class="tile-actions">
      ${
        v.dnsManual && !v.ro
          ? `<button class="sm" id="q-dns-reset" title="把 IPv4/IPv6 都交回自动获取">还原自动</button>`
          : ""
      }
      <button class="sm" id="q-dns-go">${v.dnsManual ? "调整" : "配置"}</button>
    </div>
  </div>`;
}

function tileClear(v: View): string {
  return `<div class="tile wide">
    <div class="tile-top">
      <span class="tile-icon">${ic("power", 15)}</span>
      <span class="tile-name">清除代理设置</span>
      <span class="spacer"></span>
      <button class="sm danger" id="q-clear" ${v.ro ? "disabled" : ""}>清除</button>
    </div>
    <div class="tile-state">
      ${ic("warn", 12)} 同时删除 PAC，不区分代理来源；5 秒内可撤销
    </div>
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
  const chips = s.profiles
    .map(
      (p) => `<button class="chip ${p.id === s.active_profile_id ? "active" : ""}"
        data-profile="${esc(p.id)}" title="${esc(p.name)}" ${v.ro ? "disabled" : ""}>${esc(
          p.name,
        )}</button>`,
    )
    .join("");
  return `${chips}<button class="chip add" id="q-new2" title="在主窗口新建方案" ${
    v.ro ? "disabled" : ""
  }>＋</button>`;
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
  // 注意：这里的调用点传的是 "#q-close" 这类选择器，
  // 之前写成 getElementById（只接受裸 id）会永远拿到 null —— 整个面板的按钮
  // 看起来"点了没反应"，实际上是一个监听器都没挂上（实测踩过，别改回去）
  const $ = (sel: string) => document.querySelector(sel) as HTMLButtonElement | null;

  $("#q-close")?.addEventListener("click", () => void api.quickHide());
  $("#q-main")?.addEventListener("click", () => void api.quickOpenMain(null));
  $("#q-open")?.addEventListener("click", () => void api.quickOpenMain(null));
  $("#q-settings")?.addEventListener("click", () => void api.quickOpenMain("settings"));
  $("#q-theme")?.addEventListener("click", () => {
    cycleTheme();
    render();
  });

  // 细节类操作一律跳主窗口对应页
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
        ui.toast("info", "Clash 模式已切换", mode === "global" ? "全局" : mode === "direct" ? "直连" : "规则");
      });
    });
  });
  document.querySelectorAll<HTMLButtonElement>(".q-cl-route").forEach((btn) => {
    btn.addEventListener("click", () => {
      const route = btn.dataset.route as ClashRoutingMode;
      void run(btn, async () => {
        const r = await api.clashSetRoutingMode(route);
        if (r.ok) ui.toast("info", "分流模式已切换", r.message);
        else ui.showReport(r, "切换分流模式失败");
      });
    });
  });
  document.getElementById("q-cl-node")?.addEventListener("change", (e) => {
    const sel = e.currentTarget as HTMLSelectElement;
    const group = sel.dataset.group!;
    void run(null, async () => {
      await api.clashSelectProxy(group, sel.value);
      ui.toast("info", `${group} 已切换`, sel.value);
    });
  });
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
  $("#q-dns-go")?.addEventListener("click", () => void api.quickOpenMain("dns"));
  $("#q-hosts-go")?.addEventListener("click", () => void api.quickOpenMain("hosts"));
  $("#q-hosts-go2")?.addEventListener("click", () => void api.quickOpenMain("hosts"));
  $("#q-crash")?.addEventListener("click", () => void api.quickOpenMain("profiles"));
  $("#q-pac")?.addEventListener("click", () => void api.quickOpenMain("proxy"));
  $("#q-new")?.addEventListener("click", () => void api.quickOpenMain("profiles"));
  $("#q-new2")?.addEventListener("click", () => void api.quickOpenMain("profiles"));
  document.querySelectorAll<HTMLButtonElement>("[data-dismiss-note]").forEach((btn) => {
    btn.addEventListener("click", () => {
      const key = btn.dataset.dismissNote;
      if (!key) return;
      dismissNote(key);
      btn.closest(".flyout-note")?.remove();
      fitHeight();
    });
  });

  // ---- 代理开关：一步到位，不需要提权，因此不预先确认 ----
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
        // PAC 覆盖手动代理：先说明影响，用户确认后才把 disable_pac 发下去。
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
        // 探测失败时不闷掉：给"仍然开启"的明确出口（高级用户，明确知情）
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

  // ---- hosts 写入：需要一次管理员授权 ----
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

  // ---- DNS 还原为自动：需要一次管理员授权 ----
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

  // ---- 彻底清除：破坏性，必须确认 ----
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

  // ---- 方案切换：点一下即切；确实会弹授权框时才先确认 ----
  document.querySelectorAll<HTMLButtonElement>("[data-profile]").forEach((btn) => {
    btn.addEventListener("click", () => {
      const id = btn.dataset.profile!;
      const p = state?.profiles.find((x) => x.id === id);
      if (!p) return;
      if (id === state?.active_profile_id) return;
      const go = () =>
        run(btn, async () => {
          const r = await api.profileApply(id);
          if (r.ok) ui.toast("info", "切换完成", r.message);
          else ui.showReport(r, "切换失败");
        });
      // 面板里的 chip 点一下就切，是它存在的意义。只有这次切换**真的会弹授权框**
      // 时才多问一句 —— 否则每次切方案都要在浮窗里点两下，与"一步到位"相悖；
      // 反过来，会弹 UAC / 系统授权框却不给预期，是更糟的体验。判据与后端一致：
      // 只有要改 hosts（或 macOS 的代理）时才提权，已是管理员则全程静默。
      if (profileNeedsPrompt(p)) {
        inlineConfirm(`切换到「${p.name}」？需要一次管理员授权（${os.AUTH_HINT}）`, "切换", go);
      } else {
        void go();
      }
    });
  });
}

function activeProfile(): ProfileBrief | undefined {
  return state?.profiles.find((x) => x.id === state?.active_profile_id);
}

/**
 * 切到这个方案会不会弹管理员授权框 —— 直接读后端算好的 `needs_elevation`。
 *
 * 不在前端重算：判据（hosts / DNS 恒提权、代理仅 macOS 提权、已提权则都不弹）
 * 必须与 `apply` 的落点一致，两边各写一份迟早分叉；前端手里的 `ProfileBrief`
 * 本来也没有足够信息判断。
 */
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
  // 逐协议落点：方案编辑器里填了就发（两平台都逐协议配置，写入形式由后端按平台解释）
  const ep = (host: string, port: number) =>
    host.trim() && port > 0 ? { host: host.trim(), port } : undefined;
  const https = ep(p.proxy_https_host, p.proxy_https_port);
  const socks = ep(p.proxy_socks_host, p.proxy_socks_port);
  // 三个协议都可留空（macOS 三个独立开关）：HTTP 没配但 HTTPS / SOCKS 配了也算配好了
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

/** 还原 DNS 需要一个网卡；面板不摆选择器，用当前方案里记的那个 */
function activeAlias(): string | null {
  const p = activeProfile();
  return p && p.dns_alias.trim() ? p.dns_alias : null;
}

async function run<T>(el: HTMLElement | null, fn: () => Promise<T>): Promise<T | undefined> {
  // 静默吞掉点击 = 用户以为按钮坏了（实测反馈"所有按钮无反应"）；
  // 操作确实要串行，但必须给出可见反馈
  if (busy) {
    flash("上一步操作还在执行，请稍候…");
    return undefined;
  }
  busy = true;
  // 执行期间钉住面板：授权框会抢焦点，不钉住的话面板会在用户点「是 / 好」的瞬间消失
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
    await refresh();
  }
}
