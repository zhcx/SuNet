// Clash / Mihomo 控制中心
// 子视图：策略组 | 四层诊断 | 实时连接 | 覆写与日志 | 订阅与内核
// 性能策略：
//   - 节点切换 / 模式切换 / 单节点测速 / 搜索筛选 / 排序 / 连接筛选均就地增量更新，零整页闪屏
//   - 实时流量 60 秒双线 SVG 波形图原地 patch path，不触发布局重排
//   - 导出 updateClash 供 main.ts 增量刷新使用

import {
  api,
  errText,
  formatBytes,
  formatBytesRate,
  type ClashConnectionsSnapshot,
  type ClashCustomGroup,
  type ClashInstanceView,
  type ClashLogLine,
  type ClashMode,
  type ClashOverview,
  type ClashProbeConfig,
  type ClashProvidersSnapshot,
  type ClashRoutingMode,
  type ClashRulePackBinding,
  type ClashSceneRule,
  type ClashSubscription,
  type ClashTraffic,
  type CoreStatusView,
  type GfwListStatusView,
  type OverridesView,
  type PacServerStatus,
  type ProxyGroupView,
  type SubSnapshotItem,
  type TraceReport,
} from "../api";
import { icon } from "../icons";
import type { TabCtx } from "../main";
import * as os from "../platform";
import {
  buildSparklinePaths,
  buildTerminalProxyCmd,
  buildToolCommand,
  detectNodeRegions,
  filterAndSortNodes,
  matchNodeRegion,
  PROXY_TOOL_DEFS,
  type NodeSortMode,
  type ProxyToolKind,
  type ShellKind,
} from "../proxy-env";
import * as ui from "../ui";

type ClashSubTab = "groups" | "trace" | "connections" | "overrides" | "core";

let subTab: ClashSubTab = "groups";
let editingOpen = false;
let editingId = "";
let hideTimeoutNodes = false;
let nodeQuery = "";
let nodeRegion = "all";
let nodeSort: NodeSortMode = "default";
const collapsedGroups = new Set<string>();
let preferredShell: ShellKind = os.IS_MACOS ? "bash" : "powershell";

let liveOverview: ClashOverview | null = null;
let liveProviders: ClashProvidersSnapshot | null = null;
let editingCustomGroups: ClashCustomGroup[] = [];
let lastToolCmd = "";
let lastTraffic: ClashTraffic = { up: 0, down: 0 };
const SPARK_POINTS = 48;
const trafficDownHistory: number[] = new Array(SPARK_POINTS).fill(0);
const trafficUpHistory: number[] = new Array(SPARK_POINTS).fill(0);

// 四层诊断状态
let traceInput = "";
let lastTrace: TraceReport | null = null;

// 连接视图状态
let connQuery = "";
let connAgg: "list" | "host" | "process" = "list";
let connAutoRefresh = false;
let connTimer: number | null = null;
let lastConns: ClashConnectionsSnapshot | null = null;

// 覆写与日志状态
let logLevel = "info";
const liveLogs: ClashLogLine[] = [];
const MAX_LOGS = 200;

// 订阅 / 内核 / 场景状态
let snapOpenSubId = "";
let snapList: SubSnapshotItem[] = [];
let probeCfg: ClashProbeConfig | null = null;

// 渲染状态指纹：确保任何视图结构变化或显式交互都走完整重渲，绝不被 updateClash 吞掉
let needsFullRender = false;
let renderedSubTab: ClashSubTab = "groups";
let renderedEditingOpen = false;
let renderedEditingId = "";
let renderedReadOnly = false;
let renderedStatus = "";

/** 标记 Clash 页下次刷新必须完整重渲（供 main.ts 命令面板等外部入口调用） */
export function invalidateClashView(): void {
  needsFullRender = true;
}

function requestFullRender(ctx: TabCtx): Promise<void> {
  needsFullRender = true;
  return ctx.refresh(true);
}

/** 供命令面板读取最近一次缓存的 Clash 策略组与节点，实现 Ctrl+K 直达任意节点 */
export function getCachedClashOverview(): ClashOverview | null {
  return liveOverview;
}

/** 离开 Clash 页时立即停止连接自动刷新定时器，零后台浪费 */
export function stopClashTimers(): void {
  if (connTimer != null) {
    window.clearInterval(connTimer);
    connTimer = null;
  }
}

/** 外部入口（例如 Ctrl/Cmd+K 命令面板输入域名）直接跳转到四层诊断并执行 */
export function setPendingTraceDomain(domain: string): void {
  traceInput = domain.trim();
  subTab = "trace";
  needsFullRender = true;
}

export function isClashLogStreamingWanted(): boolean {
  return subTab === "overrides";
}

/** 辅助：从当前实例生成终端代理命令并写入剪贴板 */
export async function copyClashTerminalEnv(
  inst: Pick<ClashInstanceView, "host" | "mixed_port" | "http_port" | "socks_port">,
  shell: ShellKind = preferredShell,
): Promise<void> {
  const httpPort = inst.mixed_port || inst.http_port || 0;
  const socksPort = inst.mixed_port || inst.socks_port || 0;
  const cmd = buildTerminalProxyCmd({ host: inst.host, httpPort, socksPort }, shell);
  if (!cmd) {
    ui.toast("warn", "当前实例未配置代理端口", "请先填写 Mixed / HTTP / SOCKS 端口");
    return;
  }
  try {
    await navigator.clipboard.writeText(cmd);
    const label =
      shell === "powershell" ? "PowerShell" : shell === "cmd" ? "CMD" : "Bash / Zsh";
    ui.toast("info", `已复制 ${label} 终端代理命令`, cmd);
  } catch {
    ui.toast("warn", "剪贴板写入失败", cmd);
  }
}

/** 由 main.ts 在收到 sunet://clash-traffic 时原地刷新速率与双线波形图，零重绘 */
export function updateClashTrafficDom(root: HTMLElement | null, t: ClashTraffic): void {
  lastTraffic = t;
  trafficDownHistory.push(t.down);
  trafficUpHistory.push(t.up);
  if (trafficDownHistory.length > SPARK_POINTS) trafficDownHistory.shift();
  if (trafficUpHistory.length > SPARK_POINTS) trafficUpHistory.shift();
  if (!root) return;
  const upEl = root.querySelector("#cl-up");
  const downEl = root.querySelector("#cl-down");
  if (upEl) upEl.textContent = formatBytesRate(t.up);
  if (downEl) downEl.textContent = formatBytesRate(t.down);

  const paths = buildSparklinePaths(trafficDownHistory, trafficUpHistory, 168, 34);
  root.querySelector("#cl-spark-down")?.setAttribute("d", paths.downLine);
  root.querySelector("#cl-spark-down-area")?.setAttribute("d", paths.downArea);
  root.querySelector("#cl-spark-up")?.setAttribute("d", paths.upLine);
}

/** 由 main.ts 在收到 sunet://clash-log 时原地追加脱敏日志行 */
export function appendClashLogDom(root: HTMLElement | null, line: ClashLogLine): void {
  liveLogs.push(line);
  if (liveLogs.length > MAX_LOGS) liveLogs.shift();
  const box = root?.querySelector("#cl-logs-box") as HTMLElement | null;
  if (!box) return;
  const row = document.createElement("div");
  row.className = `cl-log-row ${line.type}`;
  const lvl = document.createElement("span");
  lvl.className = "cl-log-lvl";
  lvl.textContent = line.type.toUpperCase();
  const msg = document.createElement("span");
  msg.className = "cl-log-msg";
  msg.textContent = line.payload;
  row.append(lvl, msg);
  box.appendChild(row);
  while (box.children.length > MAX_LOGS) {
    box.firstElementChild?.remove();
  }
  box.scrollTop = box.scrollHeight;
}

/** 增量刷新钩子：仅在纯后台健康检查且视图结构未变化时原地补丁，避免吞掉按钮交互重渲 */
export async function updateClash(root: HTMLElement, ctx: TabCtx): Promise<boolean> {
  if (needsFullRender) {
    needsFullRender = false;
    return false;
  }
  const hasEditor = !!root.querySelector(".cl-editor");
  const hasHero = !!root.querySelector(".cl-hero");
  const curHealthStatus = ctx.state.clash_health?.status ?? "";
  if (
    hasEditor !== editingOpen ||
    renderedEditingOpen !== editingOpen ||
    renderedEditingId !== editingId ||
    renderedSubTab !== subTab ||
    hasHero !== !!ctx.state.clash_has_instance ||
    renderedReadOnly !== !!ctx.state.read_only ||
    // 健康状态发生跃迁（例如 offline → starting → online）必须重渲同步提示卡片与全部策略组
    (curHealthStatus && renderedStatus && curHealthStatus !== renderedStatus)
  ) {
    return false;
  }
  if (!hasHero) return true;

  const health = ctx.state.clash_health;
  if (health) {
    const statusSlot = root.querySelector("#cl-status-slot");
    if (statusSlot) {
      // pi-lens-ignore: no-inner-html-js -- statusBadge 内部仅返回静态受控标签
      statusSlot.innerHTML = statusBadge(health.status);
    }
    const online = health.status === "online";
    if (health.mode) {
      if (liveOverview) liveOverview.mode = health.mode as ClashMode;
      root.querySelectorAll<HTMLButtonElement>(".cl-mode-btn").forEach((b) => {
        b.setAttribute("aria-pressed", String(b.dataset.mode === health.mode));
        b.disabled = !online;
      });
    }
  }
  return true;
}

function delayBadge(
  ms?: number | null,
  timedOut?: boolean,
  clickableNode?: string,
): string {
  const inner = timedOut
    ? `<span class="cl-dot"></span>超时`
    : ms == null || ms <= 0
      ? `测速`
      : `<span class="cl-dot"></span>${ms} ms`;
  const cls = timedOut
    ? "bad"
    : ms == null || ms <= 0
      ? "none"
      : ms < 150
        ? "ok"
        : ms < 400
          ? "warn"
          : "bad";
  if (clickableNode) {
    return `<button type="button" class="cl-delay ${cls} cl-delay-btn" data-test-node="${ui.esc(clickableNode)}" title="点击单独测试该节点延迟">${inner}</button>`;
  }
  return `<span class="cl-delay ${cls}">${inner}</span>`;
}

function statusBadge(status?: string): string {
  if (status === "online") {
    return `<span class="badge ok cl-live-badge"><span class="pulse-dot"></span>在线</span>`;
  }
  if (status === "starting") return `<span class="badge info">启动中…</span>`;
  if (status === "auth_error") return `<span class="badge err">Secret 错误</span>`;
  if (status === "offline") return `<span class="badge err">离线</span>`;
  return `<span class="badge plain">未检测</span>`;
}

function modeLabel(m: ClashMode): string {
  return m === "global" ? "全局" : m === "direct" ? "直连" : "规则";
}

function layerBadge(status: string): string {
  switch (status) {
    case "proxy":
      return `<span class="badge plain ok">走代理</span>`;
    case "direct":
      return `<span class="badge plain">直连</span>`;
    case "hit":
      return `<span class="badge plain ok">命中</span>`;
    case "ok":
      return `<span class="badge plain ok">正常</span>`;
    case "warn":
      return `<span class="badge plain warn">注意</span>`;
    default:
      return `<span class="badge plain">跳过</span>`;
  }
}

function sparklineSvgHtml(): string {
  const paths = buildSparklinePaths(trafficDownHistory, trafficUpHistory, 168, 34);
  return `
    <div class="cl-spark-card" title="最近 48 秒实时上下行速率波形">
      <svg class="cl-spark-svg" viewBox="0 0 168 34" preserveAspectRatio="none" aria-hidden="true">
        <path id="cl-spark-down-area" class="cl-spark-area" d="${paths.downArea}"></path>
        <path id="cl-spark-down" class="cl-spark-line down" d="${paths.downLine}"></path>
        <path id="cl-spark-up" class="cl-spark-line up" d="${paths.upLine}"></path>
      </svg>
      <div class="cl-rates">
        <span class="cl-rate-item down"><span class="cl-rate-dot"></span>↓ <b id="cl-down">${ui.esc(formatBytesRate(lastTraffic.down))}</b></span>
        <span class="cl-rate-item up"><span class="cl-rate-dot"></span>↑ <b id="cl-up">${ui.esc(formatBytesRate(lastTraffic.up))}</b></span>
      </div>
    </div>
  `;
}

function editorHtml(inst?: ClashInstanceView): string {
  const isNew = !inst;
  const name = inst?.name ?? "家里 NAS（OpenClash）";
  const host = inst?.host ?? "";
  const mixedPort = inst?.mixed_port ? String(inst.mixed_port) : "7890";
  const httpPort = inst?.http_port ? String(inst.http_port) : "";
  const socksPort = inst?.socks_port ? String(inst.socks_port) : "";
  const rulePort = inst?.rule_port ? String(inst.rule_port) : "";
  const routingMode: ClashRoutingMode = inst?.routing_mode ?? "mixed";
  const ctrlUrl = inst?.controller_url ?? "";
  const allowLan = inst ? inst.allow_insecure_http_lan : true;
  const syncSys = inst ? inst.sync_system_proxy : true;
  const bypass = inst?.bypass ?? "";
  const secretPlaceholder = inst?.has_secret
    ? "已安全保存在系统凭据库（留空保持不变）"
    : "无 Secret 可留空；填入后存至系统凭据库";

  return `
    <div class="card cl-editor">
      <div class="row-between" style="margin-bottom:10px;align-items:center">
        <h2 style="margin:0">${isNew ? "添加 NAS / 远端 Clash 实例" : `编辑实例：${ui.esc(inst!.name)}`}</h2>
        <button type="button" id="cl-ed-cancel">收起</button>
      </div>
      <div class="field-grid">
        <span>实例名称</span>
        <input type="text" id="cl-ed-name" value="${ui.esc(name)}" placeholder="例如：家里 NAS OpenClash" />
        <span>代理主机</span>
        <div style="display:flex;gap:8px;align-items:center">
          <input type="text" id="cl-ed-host" value="${ui.esc(host)}" placeholder="192.168.1.50 或 nas.local" style="flex:1;min-width:0" />
          <button type="button" id="cl-ed-discover" title="并发探测常见 Clash 端口与 External Controller">自动发现</button>
        </div>
        <span>Mixed 端口</span>
        <div style="display:flex;gap:8px;align-items:center;flex-wrap:wrap">
          <input type="number" id="cl-ed-mixed" min="0" max="65535" value="${ui.esc(mixedPort)}" placeholder="7890" style="width:110px" />
          <span class="faint" style="font-size:12px">HTTP</span>
          <input type="number" id="cl-ed-http" min="0" max="65535" value="${ui.esc(httpPort)}" placeholder="可选" style="width:90px" />
          <span class="faint" style="font-size:12px">SOCKS</span>
          <input type="number" id="cl-ed-socks" min="0" max="65535" value="${ui.esc(socksPort)}" placeholder="可选" style="width:90px" />
        </div>
        <span>规则分流端口</span>
        <div style="display:flex;gap:8px;align-items:center;flex-wrap:wrap">
          <input type="number" id="cl-ed-rule-port" min="0" max="65535" value="${ui.esc(rulePort)}" placeholder="留空复用 Mixed" style="width:130px" />
          <select id="cl-ed-routing-mode" style="height:28px;font-size:12.5px">
            <option value="mixed" ${routingMode === "mixed" ? "selected" : ""}>混合端口代理</option>
            <option value="rule_port" ${routingMode === "rule_port" ? "selected" : ""}>规则端口分流</option>
            <option value="gfwlist_pac" ${routingMode === "gfwlist_pac" ? "selected" : ""}>规则端口 + GFWList 分流（PAC）</option>
          </select>
        </div>
        <span>Controller 地址</span>
        <input type="text" id="cl-ed-ctrl" value="${ui.esc(ctrlUrl)}" placeholder="http://192.168.1.50:9090" />
        <span>Secret 密钥</span>
        <input type="password" id="cl-ed-secret" value="" placeholder="${ui.esc(secretPlaceholder)}" autocomplete="off" />
        <span>绕过列表</span>
        <input type="text" id="cl-ed-bypass" value="${ui.esc(bypass)}" placeholder="留空使用默认绕过列表（自动保护 NAS 自身直连）" />
      </div>
      <div id="cl-ed-discover-out" class="hint" style="margin-top:8px"></div>
      <div style="display:flex;gap:16px;flex-wrap:wrap;margin:10px 0">
        <label class="row"><input type="checkbox" id="cl-ed-allow-lan" ${allowLan ? "checked" : ""} /> 允许局域网明文 HTTP 连接 Controller</label>
        <label class="row"><input type="checkbox" id="cl-ed-sync" ${syncSys ? "checked" : ""} /> 联动本机系统代理</label>
      </div>
      <div class="actions">
        <button type="button" class="primary" id="cl-ed-save">保存并启用</button>
        ${!isNew ? `<button type="button" class="danger" id="cl-ed-delete">删除实例</button>` : ""}
      </div>
    </div>
  `;
}

function groupCardHtml(g: ProxyGroupView): string {
  const regionFiltered =
    nodeRegion === "all"
      ? g.nodes
      : g.nodes.filter((n) => matchNodeRegion(n.name) === nodeRegion);
  const nodes = filterAndSortNodes(regionFiltered, {
    query: nodeQuery,
    hideTimeout: hideTimeoutNodes,
    sort: nodeSort,
    activeName: g.now,
  });
  const isAllNodes = g.type === "AllNodes";
  const selectable =
    isAllNodes || g.type === "Selector" || g.type === "Fallback" || g.type === "URLTest";
  const nowNode = g.nodes.find((n) => n.name === g.now);
  const collapsed = collapsedGroups.has(g.name);
  const availCount = g.nodes.filter((n) => n.delay_ms != null && n.delay_ms > 0).length;
  const typeLabel =
    g.type === "AllNodes"
      ? "全部节点"
      : g.type === "URLTest"
        ? "自动测速"
        : g.type === "Selector"
          ? "手动/可选"
          : g.type;

  return `
    <div class="card cl-group ${collapsed ? "collapsed" : ""}" data-group="${ui.esc(g.name)}">
      <div class="row-between cl-group-head" style="gap:8px;flex-wrap:wrap">
        <div style="display:flex;align-items:center;gap:8px;min-width:0;flex-wrap:wrap">
          <button type="button" class="icon-btn cl-fold-group" data-group="${ui.esc(g.name)}" title="${collapsed ? "展开策略组" : "折叠策略组"}" aria-expanded="${!collapsed}">${icon.chevron(14)}</button>
          <strong style="font-size:14px">${ui.esc(g.name)}</strong>
          <span class="badge plain ${g.type === "URLTest" ? "ok" : g.type === "AllNodes" ? "info" : ""}">${ui.esc(typeLabel)}</span>
          <span class="faint" style="font-size:11.5px;font-family:var(--mono)">${nodes.length}/${g.nodes.length}${availCount ? ` · ${availCount} 可用` : ""}</span>
          ${g.now ? `<span class="cl-now-pill" title="当前选中节点">当前：<b class="cl-group-now">${ui.esc(g.now)}</b></span>` : ""}
          ${nowNode ? `<span class="cl-group-now-delay">${delayBadge(nowNode.delay_ms, nowNode.timed_out)}</span>` : ""}
        </div>
        <div class="actions">
          <button type="button" class="cl-pin-group" data-group="${ui.esc(g.name)}" aria-pressed="${g.pinned}" title="置顶到 Clash 页与快捷小窗"><span class="cl-btn-ic">${g.pinned ? icon.starFill(13) : icon.star(13)}</span>${g.pinned ? "已置顶" : "置顶"}</button>
          <button type="button" class="cl-test-group" data-group="${ui.esc(g.name)}"><span class="cl-btn-ic">${icon.gauge(13)}</span>测速</button>
          ${
            g.type === "Selector" || isAllNodes
              ? `<button type="button" class="cl-best-group" data-group="${ui.esc(g.name)}" title="测速并自动切换到最低延迟可用节点"><span class="cl-btn-ic">${icon.zap(13)}</span>选最优</button>`
              : ""
          }
        </div>
      </div>
      ${
        collapsed
          ? ""
          : `<div class="cl-nodes">
        ${
          nodes.length
            ? nodes
                .map((n) => {
                  const active = n.name === g.now;
                  return `
                    <div class="cl-node ${active ? "active" : ""} ${n.pinned ? "pinned" : ""}" data-group="${ui.esc(g.name)}" data-node="${ui.esc(n.name)}" data-selectable="${selectable ? "1" : "0"}" ${selectable ? 'role="button" tabindex="0"' : ""}>
                      <div class="cl-node-top">
                        <span class="cl-node-name" title="${ui.esc(n.name)}">${active ? `<span class="cl-active-mark" aria-hidden="true">●</span>` : ""}${ui.esc(n.name)}</span>
                        <button type="button" class="cl-node-star" data-pin-node="${ui.esc(n.name)}" title="收藏置顶">${n.pinned ? icon.starFill(12) : icon.star(12)}</button>
                      </div>
                      <div class="cl-node-meta">
                        <span class="faint cl-node-proto">${ui.esc(n.type)}${n.udp ? " · UDP" : ""}</span>
                        ${delayBadge(n.delay_ms, n.timed_out, n.name)}
                      </div>
                    </div>`;
                })
                .join("")
            : `<div class="muted" style="font-size:12.5px;padding:6px 2px">（当前筛选下无匹配节点）</div>`
        }
      </div>`
      }
    </div>
  `;
}

function groupsListHtml(overview: ClashOverview | null, healthStatus?: string): string {
  if (overview?.status !== "online") {
    if (editingOpen) return "";
    const isLocal = overview?.instance.kind === "local";
    if (isLocal && healthStatus === "starting") {
      return `<div class="card">
        <h2 style="margin:0 0 6px">内置 Mihomo 正在启动…</h2>
        <div class="muted" style="font-size:13px">正在校验配置并启动内置内核，完成后将自动刷新策略组与全部服务器。</div>
      </div>`;
    }
    if (isLocal) {
      return `<div class="card">
        <h2 style="margin:0 0 6px">内置 Mihomo 尚未启动</h2>
        <div class="muted" style="font-size:13px;margin-bottom:10px">${
          overview?.message
            ? ui.esc(overview.message)
            : "点击下方按钮即可立即启动内置内核；也可在「订阅与内核」中开启「打开软件自动启动」。"
        }</div>
        <div class="actions">
          <button type="button" class="primary" id="cl-local-start-offline"><span class="cl-btn-ic">${icon.zap(13)}</span>立即启动内置 Mihomo</button>
          <button type="button" id="cl-local-open-core">打开订阅与内核</button>
        </div>
      </div>`;
    }
    return `<div class="card"><div class="muted">无法加载策略组。请确认 NAS 上 Mihomo External Controller 已开启，或点击「编辑」检查地址与 Secret。</div></div>`;
  }
  if (!overview.groups.length) {
    return `<div class="card"><div class="muted">Controller 已连接，但未返回任何策略组。</div></div>`;
  }
  const q = nodeQuery.trim().toLowerCase();
  const visibleGroups =
    q || nodeRegion !== "all"
      ? overview.groups.filter((g) => {
          const regionMatch =
            nodeRegion === "all" || g.nodes.some((n) => matchNodeRegion(n.name) === nodeRegion);
          if (!regionMatch) return false;
          if (!q) return true;
          return (
            g.name.toLowerCase().includes(q) ||
            g.nodes.some((n) => n.name.toLowerCase().includes(q))
          );
        })
      : overview.groups;
  if (!visibleGroups.length) {
    return `<div class="card"><div class="empty">当前筛选条件下没有匹配的节点或策略组</div></div>`;
  }
  return visibleGroups.map(groupCardHtml).join("");
}

function regionBarHtml(overview: ClashOverview | null): string {
  if (overview?.status !== "online" || !overview.groups.length) return "";
  const seen = new Set<string>();
  let okFast = 0;
  let okSlow = 0;
  let bad = 0;
  for (const g of overview.groups) {
    for (const n of g.nodes) {
      if (seen.has(n.name)) continue;
      seen.add(n.name);
      if (n.delay_ms != null && n.delay_ms > 0) {
        if (n.delay_ms < 150) okFast += 1;
        else okSlow += 1;
      } else if (n.timed_out) {
        bad += 1;
      }
    }
  }
  const regions = detectNodeRegions(Array.from(seen));
  const summary =
    okFast + okSlow + bad > 0
      ? `可用 ${okFast + okSlow}（<150ms: ${okFast} · ≥150ms: ${okSlow}）· 超时 ${bad}`
      : "";
  if (!regions.length && !summary) return "";
  return `
    <div class="cl-region-bar" id="cl-region-bar">
      ${
        regions.length
          ? `<button type="button" class="cl-region-pill" data-region="all" aria-pressed="${nodeRegion === "all"}">全部 (${seen.size})</button>
             ${regions
               .map(
                 (r) =>
                   `<button type="button" class="cl-region-pill" data-region="${ui.esc(r.id)}" aria-pressed="${nodeRegion === r.id}">${ui.esc(r.label)} (${r.count})</button>`,
               )
               .join("")}`
          : ""
      }
      ${summary ? `<span class="cl-delay-summary">${ui.esc(summary)}</span>` : ""}
    </div>
  `;
}

function providersBarHtml(p: ClashProvidersSnapshot | null): string {
  if (!p || (!p.proxy_providers.length && !p.rule_providers.length)) return "";
  const all = [...p.proxy_providers, ...p.rule_providers];
  return `
    <div class="cl-provider-grid" id="cl-providers-bar">
      ${all
        .map(
          (item) => `
        <div class="cl-provider-item">
          <div style="min-width:0">
            <div style="font-size:12.5px;font-weight:600;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${ui.esc(item.name)}</div>
            <div class="faint" style="font-size:11px;font-family:var(--mono)">${item.kind === "rule" ? "规则集" : "节点集"} · ${item.count} 条 · ${ui.esc(item.vehicle_type)}</div>
          </div>
          <button type="button" class="cl-prov-update" data-prov-kind="${ui.esc(item.kind)}" data-prov-name="${ui.esc(item.name)}">更新</button>
        </div>`,
        )
        .join("")}
    </div>
  `;
}

function traceViewHtml(readonly: boolean): string {
  const t = lastTrace;
  const groups = t?.available_groups ?? [];
  return `
    <div class="card">
      <h2>「为什么这个域名走这里？」四层分流透视</h2>
      <p class="hint">一次性串联 <b>hosts → 系统 DNS → 系统代理/绕过 → Clash 规则与出口节点</b>，并支持一键纠偏。</p>
      <div style="display:flex;gap:8px;margin-top:8px">
        <input type="text" id="cl-trace-input" value="${ui.esc(traceInput)}" placeholder="输入域名或 URL，例如 github.com 或 https://nas.local:5000" style="flex:1" />
        <button class="primary" id="cl-trace-run">开始诊断</button>
      </div>
    </div>
    ${
      t
        ? `
      <div class="card">
        <div class="row-between" style="flex-wrap:wrap;gap:8px;margin-bottom:12px">
          <div style="display:flex;align-items:center;gap:8px">
            <strong style="font-family:var(--mono)">${ui.esc(t.domain)}</strong>
            ${t.final_delay_ms ? delayBadge(t.final_delay_ms, false) : ""}
          </div>
          <div class="actions">
            <button type="button" id="cl-fix-bypass" ${readonly ? "disabled" : ""} title="写入当前系统代理绕过列表，立即直连">加入系统绕过</button>
            <button type="button" id="cl-fix-direct" ${readonly ? "disabled" : ""} title="加入 SuNet 可视化置顶直连规则">置顶直连规则</button>
            ${
              groups.length
                ? `<select id="cl-fix-group">
                    ${groups.map((g) => `<option value="${ui.esc(g)}">${ui.esc(g)}</option>`).join("")}
                  </select>
                  <button type="button" class="primary" id="cl-fix-proxy" ${readonly ? "disabled" : ""}>置顶走此组</button>`
                : ""
            }
          </div>
        </div>
        <div class="cl-trace-layers">
          ${t.layers
            .map(
              (l, idx) => `
              <div class="cl-trace-layer st-${ui.esc(l.status)}">
                <div class="cl-trace-head">
                  <span style="display:inline-flex;align-items:center;gap:6px">
                    <span class="cl-trace-step">0${idx + 1}</span>
                    <strong>${ui.esc(l.title)}</strong>
                  </span>
                  ${layerBadge(l.status)}
                </div>
                <div class="cl-trace-summary">${ui.esc(l.summary)}</div>
                ${l.detail ? `<div class="faint" style="font-size:12px">${ui.esc(l.detail)}</div>` : ""}
              </div>`,
            )
            .join("")}
        </div>
        ${
          t.suggestions.length
            ? `<div class="hint" style="margin-top:10px">${t.suggestions.map((s) => `· ${ui.esc(s)}`).join("<br/>")}</div>`
            : ""
        }
      </div>`
        : ""
    }
  `;
}

function connectionsTableHtml(): { summary: string; body: string } {
  const snap = lastConns;
  const q = connQuery.trim().toLowerCase();
  const filtered = (snap?.connections ?? []).filter((c) => {
    if (!q) return true;
    return `${c.host} ${c.process} ${c.rule} ${c.rule_payload} ${c.chains.join(" ")}`
      .toLowerCase()
      .includes(q);
  });

  const summary = snap
    ? `共 ${filtered.length} 条 · ↑${formatBytes(snap.upload_total)} ↓${formatBytes(snap.download_total)}`
    : "";

  let body = "";
  if (!snap) {
    body = `<div class="muted">暂无连接快照，点击「刷新连接」获取。</div>`;
  } else if (connAgg === "list") {
    body = filtered.length
      ? `<div class="table-wrap plain"><table>
          <thead><tr><th>目标（点击透视）</th><th>进程</th><th>规则</th><th>策略链</th><th>流量 ↑/↓</th><th style="width:60px"></th></tr></thead>
          <tbody>
            ${filtered
              .slice(0, 150)
              .map(
                (c) => `<tr>
                  <td style="font-family:var(--mono);font-size:12px">
                    ${
                      c.host
                        ? `<button type="button" class="link cl-conn-trace" data-host="${ui.esc(c.host)}" title="四层分流诊断：${ui.esc(c.host)}">${ui.esc(c.host)}${c.destination_port ? `:${ui.esc(c.destination_port)}` : ""}</button>`
                        : "—"
                    }
                  </td>
                  <td class="faint">${ui.esc(c.process || "—")}</td>
                  <td class="faint" style="font-size:12px">${ui.esc(c.rule)}${c.rule_payload ? `:${ui.esc(c.rule_payload)}` : ""}</td>
                  <td style="font-size:12px">${ui.esc(c.chains.slice().reverse().join(" → "))}</td>
                  <td style="font-family:var(--mono);font-size:11.5px">${ui.esc(formatBytes(c.upload))} / ${ui.esc(formatBytes(c.download))}</td>
                  <td><button class="ghost sm cl-close-one" data-conn-id="${ui.esc(c.id)}">断开</button></td>
                </tr>`,
              )
              .join("")}
          </tbody>
        </table></div>`
      : `<div class="muted">当前筛选下没有活跃连接。</div>`;
  } else {
    const map = new Map<string, { count: number; up: number; down: number }>();
    for (const c of filtered) {
      const key = connAgg === "process" ? c.process || "（未知进程）" : c.host || "（未知目标）";
      const cur = map.get(key) ?? { count: 0, up: 0, down: 0 };
      cur.count += 1;
      cur.up += c.upload;
      cur.down += c.download;
      map.set(key, cur);
    }
    const rows = Array.from(map.entries()).sort((a, b) => b[1].down + b[1].up - (a[1].down + a[1].up));
    body = rows.length
      ? `<div class="table-wrap plain"><table>
          <thead><tr><th>${connAgg === "process" ? "进程" : "目标（点击透视）"}</th><th>连接数</th><th>上传</th><th>下载</th><th>合计</th></tr></thead>
          <tbody>
            ${rows
              .slice(0, 100)
              .map(
                ([k, v]) => `<tr>
                  <td style="font-family:var(--mono);font-size:12px">
                    ${
                      connAgg === "host" && !k.startsWith("（")
                        ? `<button type="button" class="link cl-conn-trace" data-host="${ui.esc(k)}">${ui.esc(k)}</button>`
                        : ui.esc(k)
                    }
                  </td>
                  <td>${v.count}</td>
                  <td style="font-family:var(--mono);font-size:12px">${ui.esc(formatBytes(v.up))}</td>
                  <td style="font-family:var(--mono);font-size:12px">${ui.esc(formatBytes(v.down))}</td>
                  <td style="font-family:var(--mono);font-size:12px"><b>${ui.esc(formatBytes(v.up + v.down))}</b></td>
                </tr>`,
              )
              .join("")}
          </tbody>
        </table></div>`
      : `<div class="muted">暂无可聚合的连接。</div>`;
  }
  return { summary, body };
}

function connectionsViewHtml(): string {
  const { summary, body } = connectionsTableHtml();
  return `
    <div class="card">
      <div class="row-between" style="flex-wrap:wrap;gap:8px;margin-bottom:10px">
        <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap">
          <input type="text" id="cl-conn-search" value="${ui.esc(connQuery)}" placeholder="搜索域名 / 进程 / 规则 / 策略…" style="width:230px" />
          <div class="segmented" role="group" aria-label="连接聚合维度">
            <button type="button" class="cl-conn-agg" data-agg="list" aria-pressed="${connAgg === "list"}">明细</button>
            <button type="button" class="cl-conn-agg" data-agg="host" aria-pressed="${connAgg === "host"}">按域名</button>
            <button type="button" class="cl-conn-agg" data-agg="process" aria-pressed="${connAgg === "process"}">按进程</button>
          </div>
          <label class="row" style="font-size:12px">
            <input type="checkbox" id="cl-conn-auto" ${connAutoRefresh ? "checked" : ""} /> 2秒自动刷新
          </label>
        </div>
        <div class="actions">
          <span id="cl-conn-summary" class="faint" style="font-family:var(--mono);font-size:12px">${ui.esc(summary)}</span>
          <button type="button" id="cl-conn-refresh">刷新连接</button>
          <button type="button" class="danger" id="cl-conn-close-all">全部断开</button>
        </div>
      </div>
      <div id="cl-conn-body">${body}</div>
    </div>
  `;
}

function customGroupsRowsHtml(): string {
  if (!editingCustomGroups.length) {
    return `<div class="faint" style="font-size:12px">暂无自定义策略组。可点击上方快捷模板一键创建，或手动输入关键词筛选（支持 <code>|</code> 分隔，如 <code>港|HK</code>）。</div>`;
  }
  return editingCustomGroups
    .map(
      (g, i) => `
    <div class="cl-cg-row" data-cg-idx="${i}">
      <input type="text" class="cl-cg-name" data-cg-idx="${i}" value="${ui.esc(g.name)}" placeholder="策略组名" style="width:110px" />
      <select class="cl-cg-kind" data-cg-idx="${i}" style="height:26px;font-size:12px">
        ${(["url-test", "select", "fallback", "load-balance"] as const)
          .map(
            (k) => `<option value="${k}" ${g.kind === k ? "selected" : ""}>${k}</option>`,
          )
          .join("")}
      </select>
      <input type="text" class="cl-cg-filter" data-cg-idx="${i}" value="${ui.esc(g.filter)}" placeholder="关键词（如 港|HK|日本|JP）" style="flex:1;min-width:130px" />
      <input type="text" class="cl-cg-dialer" data-cg-idx="${i}" value="${ui.esc(g.dialer_proxy)}" placeholder="二级中转(可选)" style="width:115px" />
      <button type="button" class="danger cl-cg-del" data-cg-idx="${i}">删除</button>
    </div>`,
    )
    .join("");
}

function overridesViewHtml(ov: OverridesView | null, readonly: boolean): string {
  const o = ov?.overrides;
  const directText = (o?.direct_domains ?? []).join("\n");
  const proxyText = (o?.proxy_rules ?? []).map((r) => `${r.domain} => ${r.target}`).join("\n");
  const catalog = ov?.rule_pack_catalog ?? [];
  const bindMap = new Map<string, ClashRulePackBinding>(
    (o?.rule_packs ?? []).map((b) => [b.id, b]),
  );
  return `
    <div class="card">
      <div class="row-between" style="margin-bottom:8px;flex-wrap:wrap;gap:8px">
        <h2 style="margin:0">可视化分流工坊（告别手写 YAML）</h2>
        <span class="badge plain">已生成 ${ov?.rule_count ?? 0} 条置顶规则</span>
      </div>

      <div style="font-size:12.5px;font-weight:600;margin:6px 0 4px">一键分类规则包</div>
      <div class="cl-pack-grid">
        ${catalog
          .map((meta) => {
            const b = bindMap.get(meta.id);
            const on = !!b?.enabled;
            const target = b?.target || meta.default_target;
            return `
            <div class="cl-pack-card ${on ? "enabled" : ""}">
              <div class="row-between" style="gap:6px">
                <label class="row" style="font-size:12.5px;font-weight:600">
                  <input type="checkbox" class="cl-pack-chk" data-pack-id="${ui.esc(meta.id)}" ${on ? "checked" : ""} />
                  ${ui.esc(meta.name)}
                </label>
                <span class="faint" style="font-size:11px;font-family:var(--mono)">${meta.domain_count} 域</span>
              </div>
              <div class="faint" style="font-size:11.5px">${ui.esc(meta.note)}</div>
              <div style="display:flex;align-items:center;gap:6px">
                <span class="faint" style="font-size:11.5px;white-space:nowrap">走策略</span>
                <input type="text" class="cl-pack-target" data-pack-id="${ui.esc(meta.id)}" value="${ui.esc(target)}" placeholder="${ui.esc(meta.default_target)}" style="flex:1;min-width:0;height:24px;font-size:12px" />
              </div>
            </div>`;
          })
          .join("")}
      </div>

      <div class="row-between" style="margin:10px 0 4px;flex-wrap:wrap;gap:6px">
        <span style="font-size:12.5px;font-weight:600">自定义策略组（自动筛选节点 &amp; 支持二级中转参考）</span>
        <div class="actions">
          <button type="button" class="cl-cg-preset" data-name="香港优选" data-kind="url-test" data-filter="港|HK|Hong Kong">+ 香港优选</button>
          <button type="button" class="cl-cg-preset" data-name="日本优选" data-kind="url-test" data-filter="日|JP|Japan|Tokyo">+ 日本优选</button>
          <button type="button" class="cl-cg-preset" data-name="美国优选" data-kind="url-test" data-filter="美|US|America">+ 美国优选</button>
          <button type="button" class="cl-cg-preset" data-name="AI 专线" data-kind="select" data-filter="美|US|日|JP|狮|SG">+ AI 专线</button>
          <button type="button" id="cl-cg-add">+ 空组</button>
        </div>
      </div>
      <div class="cl-cg-list" id="cl-cg-list">${customGroupsRowsHtml()}</div>

      <div class="field-grid" style="margin-top:12px">
        <span>置顶直连域名</span>
        <textarea id="cl-ov-direct" rows="3" placeholder="每行一个域名（如 nas.home、company.internal），将生成 DOMAIN-SUFFIX,...,DIRECT">${ui.esc(directText)}</textarea>
        <span>自定义分流规则</span>
        <textarea id="cl-ov-proxy" rows="3" placeholder="每行一条：域名 => 策略组（例如 github.com => 开发加速）">${ui.esc(proxyText)}</textarea>
        <span>高级 YAML 补充</span>
        <textarea id="cl-ov-merge" rows="3" placeholder="可选：补充其它 Mihomo 覆写字段">${ui.esc(o?.merge_yaml ?? "")}</textarea>
      </div>
      <div style="display:flex;gap:16px;flex-wrap:wrap;margin:10px 0">
        <label class="row"><input type="checkbox" id="cl-ov-ts" ${o?.bypass_tailscale !== false ? "checked" : ""} /> 自动直连 Tailscale / CGNAT（100.64.0.0/10）</label>
        <label class="row"><input type="checkbox" id="cl-ov-v6" ${o?.bypass_private_ipv6 !== false ? "checked" : ""} /> 自动直连 IPv6 私有与链路本地段（fc00::/7、fe80::/10）</label>
      </div>
      <div class="actions">
        <button type="button" class="primary" id="cl-ov-save-reload" ${readonly ? "disabled" : ""}>保存并热重载内核</button>
        <button type="button" id="cl-ov-save" ${readonly ? "disabled" : ""}>仅保存覆写</button>
        <button type="button" id="cl-ov-copy">复制完整 YAML 片段</button>
      </div>
      <pre class="cl-yaml-pre" id="cl-ov-yaml">${ui.esc(ov?.yaml_snippet ?? "")}</pre>
    </div>

    <div class="card">
      <div class="row-between" style="margin-bottom:8px;flex-wrap:wrap;gap:8px">
        <h2 style="margin:0">Clash 实时日志（已脱敏）</h2>
        <div class="actions">
          <select id="cl-log-level">
            ${["debug", "info", "warning", "error"]
              .map((l) => `<option value="${l}" ${l === logLevel ? "selected" : ""}>${l}</option>`)
              .join("")}
          </select>
          <button type="button" id="cl-log-clear">清空</button>
        </div>
      </div>
      <div class="cl-logs-box" id="cl-logs-box">
        ${liveLogs
          .map(
            (l) =>
              `<div class="cl-log-row ${ui.esc(l.type)}"><span class="cl-log-lvl">${ui.esc(l.type.toUpperCase())}</span><span class="cl-log-msg">${ui.esc(l.payload)}</span></div>`,
          )
          .join("")}
      </div>
    </div>
  `;
}

function userinfoHtml(sub: ClashSubscription): string {
  const u = sub.userinfo;
  if (!u || !u.total) return "";
  const used = u.upload + u.download;
  const pct = Math.min(100, Math.round((used / u.total) * 100));
  const expText =
    u.expire > 0
      ? (() => {
          const days = Math.ceil((u.expire * 1000 - Date.now()) / 86_400_000);
          return days >= 0 ? `剩余 ${days} 天` : `已过期 ${Math.abs(days)} 天`;
        })()
      : "长期有效";
  return `
    <div class="cl-progress-wrap">
      <div class="cl-progress"><div class="cl-progress-bar ${pct >= 90 ? "bad" : pct >= 70 ? "warn" : ""}" style="width:${pct}%"></div></div>
      <span class="faint" style="font-size:11.5px;font-family:var(--mono)">${ui.esc(formatBytes(used))} / ${ui.esc(formatBytes(u.total))}（${pct}%）· ${ui.esc(expText)}</span>
    </div>
  `;
}

function gfwlistCardHtml(gfw: GfwListStatusView | null, pac: PacServerStatus | null, readonly: boolean): string {
  const cfg = gfw?.config;
  const presets = gfw?.presets ?? [];
  const statusCls =
    cfg?.last_status === "ok" ? "ok" : cfg?.last_status === "failed" ? "err" : "";
  const statusTxt =
    cfg?.last_status === "ok"
      ? `已同步（${cfg.proxy_count} 代理 / ${cfg.whitelist_count} 白名单）`
      : cfg?.last_status === "failed"
        ? "上次同步失败（已保留旧规则）"
        : "尚未同步";
  return `
    <div class="card" id="cl-gfw-card">
      <div class="row-between" style="margin-bottom:8px;flex-wrap:wrap;gap:8px">
        <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap">
          <h2 style="margin:0">GFWList 规则订阅（用于规则端口分流）</h2>
          <span class="badge plain ${statusCls}">${ui.esc(statusTxt)}</span>
          ${
            pac?.running
              ? `<span class="badge ok plain">PAC 运行中 → ${ui.esc(pac.target_endpoint)}</span>`
              : ""
          }
        </div>
      </div>
      <p class="hint" style="margin-bottom:10px">支持标准 Base64 AutoProxy 格式与纯文本域名列表。同步后可驱动「<b>规则端口 + GFWList 分流</b>」本地回环 PAC（国内与内网直连，命中名单走规则端口），也可一键导出为 Clash YAML 规则或注入本机内核。</p>
      <div class="field-grid">
        <span>预设订阅源</span>
        <select id="cl-gfw-preset">
          <option value="">自定义地址</option>
          ${presets
            .map(
              (p) =>
                `<option value="${ui.esc(p.id)}" data-url="${ui.esc(p.url)}" data-mirror="${ui.esc(p.mirror)}" ${cfg?.url === p.url ? "selected" : ""}>${ui.esc(p.name)}</option>`,
            )
            .join("")}
        </select>
        <span>主订阅地址</span>
        <input type="text" id="cl-gfw-url" value="${ui.esc(cfg?.url ?? "https://cdn.jsdelivr.net/gh/gfwlist/gfwlist@master/gfwlist.txt")}" placeholder="https://.../gfwlist.txt（公网强制 HTTPS）" />
        <span>备用镜像</span>
        <input type="text" id="cl-gfw-mirror" value="${ui.esc(cfg?.mirror ?? "")}" placeholder="可选：主源不可达时自动切换" />
        <span>目标策略组</span>
        <div style="display:flex;gap:12px;align-items:center;flex-wrap:wrap">
          <input type="text" id="cl-gfw-target" value="${ui.esc(cfg?.target_group ?? "PROXY")}" placeholder="PROXY" style="width:140px" />
          <label class="row" style="font-size:12.5px"><input type="checkbox" id="cl-gfw-inject" ${cfg?.inject_to_core ? "checked" : ""} /> 注入本机 Mihomo 内核规则</label>
          <label class="row" style="font-size:12.5px"><input type="checkbox" id="cl-gfw-enabled" ${cfg?.enabled !== false ? "checked" : ""} /> 启用</label>
        </div>
      </div>
      ${cfg?.last_message ? `<div class="faint" style="font-size:12px;margin-top:8px">${ui.esc(cfg.last_message)}</div>` : ""}
      ${
        gfw?.sample_proxy?.length
          ? `<div class="faint" style="font-size:11.5px;margin-top:6px;font-family:var(--mono)">示例域名：${ui.esc(gfw.sample_proxy.slice(0, 8).join(" · "))}</div>`
          : ""
      }
      <div class="actions" style="margin-top:10px">
        <button type="button" id="cl-gfw-save" ${readonly ? "disabled" : ""}>保存设置</button>
        <button type="button" class="primary" id="cl-gfw-sync">立即同步 GFWList</button>
        <button type="button" id="cl-gfw-apply-pac" ${readonly ? "disabled" : ""}>启用规则端口分流</button>
        <button type="button" id="cl-gfw-export">复制 Clash YAML 规则</button>
      </div>
    </div>
  `;
}

function proxyToolsCardHtml(active?: ClashInstanceView): string {
  const host = active?.host || "127.0.0.1";
  const httpPort = active ? active.mixed_port || active.http_port || 7897 : 7897;
  const socksPort = active ? active.mixed_port || active.socks_port || 7897 : 7897;
  return `
    <div class="card" id="cl-tools-card">
      <div class="row-between" style="flex-wrap:wrap;gap:8px;margin-bottom:4px">
        <h2 style="margin:0">代理快捷工具箱（一键复制命令）</h2>
        <span class="badge plain">${ui.esc(host)}:${httpPort}</span>
      </div>
      <p class="hint" style="margin-bottom:6px">点击任意卡片即可复制对应开发工具的代理环境变量或配置命令。</p>
      <div class="cl-tools-grid">
        ${PROXY_TOOL_DEFS.map(
          (t) =>
            `<button type="button" class="cl-tool-btn" data-tool="${ui.esc(t.id)}" data-host="${ui.esc(host)}" data-http="${httpPort}" data-socks="${socksPort}"><span>${ui.esc(t.label)}</span><span class="faint" style="font-size:11px">复制</span></button>`,
        ).join("")}
      </div>
      ${lastToolCmd ? `<pre class="cl-tool-preview" id="cl-tool-preview">${ui.esc(lastToolCmd)}</pre>` : `<pre class="cl-tool-preview" id="cl-tool-preview" hidden></pre>`}
    </div>
  `;
}

function coreViewHtml(
  subs: ClashSubscription[],
  gfw: GfwListStatusView | null,
  pac: PacServerStatus | null,
  core: CoreStatusView | null,
  scenes: ClashSceneRule[],
  scenePaused: boolean,
  instances: ClashInstanceView[],
  readonly: boolean,
  active?: ClashInstanceView,
): string {
  return `
    ${proxyToolsCardHtml(active)}
    ${gfwlistCardHtml(gfw, pac, readonly)}
    <div class="card">
      <h2>Clash 订阅管理（一键粘贴导入 + 快照回退）</h2>
      <div class="cl-quick-import" style="margin-bottom:10px">
        <input type="text" id="cl-qi-url" placeholder="极简导入：直接粘贴 Clash 订阅链接（https://...），自动命名、同步并启用" />
        <button type="button" class="primary" id="cl-qi-go" ${readonly ? "disabled" : ""}>一键导入并启用</button>
      </div>
      <details class="help" style="margin-bottom:10px">
        <summary>高级：手动填写名称与备用镜像</summary>
        <div class="field-grid" style="margin-top:8px">
          <span>订阅名称</span>
          <input type="text" id="cl-sub-name" placeholder="例如：主力机场" />
          <span>订阅地址</span>
          <input type="text" id="cl-sub-url" placeholder="https://...（公网强制 HTTPS）" />
          <span>备用镜像</span>
          <input type="text" id="cl-sub-mirror" placeholder="可选：主源失败自动切换" />
        </div>
        <div class="actions" style="margin-top:8px">
          <button type="button" id="cl-sub-add" ${readonly ? "disabled" : ""}>添加订阅</button>
        </div>
      </details>
      ${
        subs.length
          ? subs
              .map(
                (s) => `
            <div class="cl-sub-item">
              <div class="row-between" style="flex-wrap:wrap;gap:8px">
                <div style="display:flex;align-items:center;gap:8px">
                  <strong>${ui.esc(s.name)}</strong>
                  <span class="badge plain ${s.last_status === "ok" ? "ok" : s.last_status === "failed" ? "err" : ""}">${ui.esc(s.last_status === "ok" ? "已同步" : s.last_status === "failed" ? "失败" : "未同步")}</span>
                  <span class="faint" style="font-size:12px">${s.proxy_count} 节点 · ${s.rule_count} 规则</span>
                </div>
                <div class="actions">
                  <button type="button" class="cl-sub-sync" data-sub-id="${ui.esc(s.id)}">立即同步</button>
                  <button type="button" class="cl-sub-snaps" data-sub-id="${ui.esc(s.id)}">快照</button>
                  <button type="button" class="danger cl-sub-del" data-sub-id="${ui.esc(s.id)}" ${readonly ? "disabled" : ""}>删除</button>
                </div>
              </div>
              ${userinfoHtml(s)}
              ${s.last_message ? `<div class="faint" style="font-size:12px">${ui.esc(s.last_message)}</div>` : ""}
              ${
                s.warnings.length
                  ? `<div class="warn-text" style="font-size:12px">${s.warnings.map((w) => `⚠ ${ui.esc(w)}`).join("<br/>")}</div>`
                  : ""
              }
              ${
                snapOpenSubId === s.id
                  ? `<div class="cl-snaps-box">
                      ${
                        snapList.length
                          ? snapList
                              .map(
                                (sn) => `<div class="row-between" style="font-size:12px;padding:3px 0">
                                  <span style="font-family:var(--mono)">${ui.esc(sn.created_at)}（${ui.esc(formatBytes(sn.bytes))}）</span>
                                  <button class="ghost sm cl-snap-restore" data-sub-id="${ui.esc(s.id)}" data-snap-id="${ui.esc(sn.id)}">回退到此版</button>
                                </div>`,
                              )
                              .join("")
                          : `<span class="faint" style="font-size:12px">暂无历史快照（下次更新时自动保留旧版）。</span>`
                      }
                    </div>`
                  : ""
              }
            </div>`,
              )
              .join("")
          : `<div class="muted" style="font-size:12.5px">尚未添加 Clash 订阅。</div>`
      }
    </div>

    <div class="card">
      <div class="row-between" style="margin-bottom:8px;flex-wrap:wrap;gap:8px">
        <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap">
          <h2 style="margin:0">内置 Mihomo 内核托管</h2>
          ${core?.bundled ? `<span class="badge plain ok">内置</span>` : ""}
        </div>
        <span class="badge ${core?.running ? "ok" : core?.installed ? "ok" : "warn"}">${
          core?.running
            ? `运行中 PID ${core.pid}`
            : core?.bundled
              ? "内置已就绪（开箱即用）"
              : core?.installed
                ? "已就绪"
                : "未检测到内核"
        }</span>
      </div>
      <div class="field-grid">
        <span>绑定订阅</span>
        <select id="cl-core-sub">
          <option value="">默认直连模式（无订阅也可直接启动）</option>
          ${subs.map((s) => `<option value="${ui.esc(s.id)}" ${core?.active_subscription_id === s.id ? "selected" : ""}>${ui.esc(s.name)}</option>`).join("")}
        </select>
        <span>本机端口</span>
        <div style="display:flex;gap:8px;align-items:center;flex-wrap:wrap">
          <span class="faint" style="font-size:12px">Mixed</span>
          <input type="number" id="cl-core-mixed" value="${core?.mixed_port ?? 7897}" style="width:90px" />
          <span class="faint" style="font-size:12px">Controller</span>
          <input type="number" id="cl-core-ctrl" value="${core?.controller_port ?? 9097}" style="width:90px" />
          <label class="row" style="font-size:12px"><input type="checkbox" id="cl-core-fallback" ${core?.auto_port_fallback !== false ? "checked" : ""} /> 冲突自动换端口</label>
          <label class="row" style="font-size:12px"><input type="checkbox" id="cl-core-autostart" ${core?.auto_start !== false ? "checked" : ""} /> 打开软件自动启动</label>
        </div>
        <span>安全 TUN</span>
        <div style="display:flex;gap:12px;align-items:center;flex-wrap:wrap">
          <label class="row" style="font-size:12.5px"><input type="checkbox" id="cl-core-tun" ${core?.enable_tun ? "checked" : ""} /> 启用 TUN（按需提权 + SHA-256 强制校验）</label>
          <select id="cl-core-tun-stack" style="height:26px;font-size:12px">
            ${["mixed", "system", "gvisor"]
              .map((s) => `<option value="${s}" ${(core?.tun_stack ?? "mixed") === s ? "selected" : ""}>stack: ${s}</option>`)
              .join("")}
          </select>
          <label class="row" style="font-size:12.5px"><input type="checkbox" id="cl-core-dns-guard" ${core?.dns_leak_guard !== false ? "checked" : ""} /> DNS 防泄漏 &amp; Fake-IP 内网过滤</label>
        </div>
        <span>高级内核特性</span>
        <div style="display:flex;gap:14px;align-items:center;flex-wrap:wrap">
          <label class="row" style="font-size:12.5px"><input type="checkbox" id="cl-core-ipv6" ${core?.enable_ipv6 ? "checked" : ""} /> IPv6 双栈路由与 DNS</label>
          <label class="row" style="font-size:12.5px"><input type="checkbox" id="cl-core-sniffer" ${core?.sniffer_enabled !== false ? "checked" : ""} /> 域名嗅探（Sniffer）</label>
          <label class="row" style="font-size:12.5px"><input type="checkbox" id="cl-core-unified" ${core?.unified_delay !== false ? "checked" : ""} /> 统一延迟 &amp; TCP 并发</label>
          <label class="row" style="font-size:12.5px"><input type="checkbox" id="cl-core-allow-lan" ${core?.allow_lan ? "checked" : ""} /> 允许局域网设备连接代理</label>
        </div>
      </div>
      <details class="help" style="margin-top:8px">
        <summary>高级：替换为自定义 Mihomo 二进制</summary>
        <div style="display:flex;gap:8px;margin-top:6px">
          <input type="text" id="cl-core-import-path" placeholder="输入本地 mihomo / mihomo.exe 的绝对路径" style="flex:1" />
          <button type="button" id="cl-core-import-btn" ${readonly ? "disabled" : ""}>导入并校验</button>
        </div>
      </details>
      ${
        core?.warnings?.length
          ? `<div class="warn-text" style="font-size:12px;margin-top:8px">${core.warnings.map((w) => `⚠ ${ui.esc(w)}`).join("<br/>")}</div>`
          : ""
      }
      ${
        core?.sha256
          ? `<div class="faint" style="font-family:var(--mono);font-size:11.5px;margin-top:8px">SHA-256: ${ui.esc(core.sha256.slice(0, 24))}… · ${ui.esc(core.version)}</div>`
          : ""
      }
      <div class="actions" style="margin-top:10px">
        <button type="button" id="cl-core-save" ${readonly ? "disabled" : ""}>保存端口设置</button>
        ${
          core?.running
            ? `<button type="button" class="danger" id="cl-core-stop">停止内置内核</button>`
            : `<button type="button" class="primary" id="cl-core-start" ${readonly || !core?.installed ? "disabled" : ""}>启动内置内核</button>`
        }
      </div>
    </div>

    <div class="card">
      <div class="row-between" style="margin-bottom:8px;flex-wrap:wrap;gap:8px">
        <h2 style="margin:0">场景自动切换（防抖）</h2>
        <label class="row" style="font-size:12.5px">
          <input type="checkbox" id="cl-scene-pause" ${scenePaused ? "checked" : ""} /> 本会话暂停自动切换
        </label>
      </div>
      <div style="display:flex;gap:8px;flex-wrap:wrap;margin-bottom:10px">
        <input type="text" id="cl-scene-name" placeholder="规则名，如：NAS 离线自动直连" style="width:180px" />
        <select id="cl-scene-trigger">
          <option value="nas_offline">当 NAS 离线</option>
          <option value="nas_online">当 NAS 恢复在线</option>
        </select>
        <select id="cl-scene-action">
          <option value="direct_system">切回系统直连</option>
          <option value="switch_instance">切换到指定实例</option>
          <option value="apply_profile">切换到指定方案</option>
        </select>
        <input type="text" id="cl-scene-target" placeholder="实例或方案 ID（直连可留空）" list="cl-scene-targets" style="width:160px" />
        <datalist id="cl-scene-targets">
          ${instances.map((i) => `<option value="${ui.esc(i.id)}">${ui.esc(i.name)}</option>`).join("")}
        </datalist>
        <button type="button" class="primary" id="cl-scene-add" ${readonly ? "disabled" : ""}>添加规则</button>
      </div>
      ${
        scenes.length
          ? scenes
              .map(
                (r) => `<div class="row-between" style="padding:6px 0;border-top:1px solid var(--border);font-size:12.5px">
                  <div>
                    <strong>${ui.esc(r.name)}</strong>
                    <span class="faint"> · ${r.trigger === "nas_online" ? "NAS 恢复在线" : "NAS 离线"} → ${
                      r.action === "direct_system"
                        ? "系统直连"
                        : r.action === "switch_instance"
                          ? `切换实例 ${ui.esc(r.target_id)}`
                          : `切换方案 ${ui.esc(r.target_id)}`
                    }</span>
                  </div>
                  <button type="button" class="danger cl-scene-del" data-scene-id="${ui.esc(r.id)}" ${readonly ? "disabled" : ""}>删除</button>
                </div>`,
              )
              .join("")
          : `<div class="muted" style="font-size:12.5px">暂无场景规则。默认在 NAS 离线时仅推送告警通知。</div>`
      }
    </div>
  `;
}

export async function renderClash(root: HTMLElement, ctx: TabCtx): Promise<void> {
  needsFullRender = false;
  stopClashTimers();
  const instances = await api.clashListInstances();
  const active = instances.find((i) => i.is_active) ?? instances[0];
  let overview: ClashOverview | null = null;
  let ovView: OverridesView | null = null;
  let subs: ClashSubscription[] = [];
  let gfwStatus: GfwListStatusView | null = null;
  let pacStatus: PacServerStatus | null = null;
  let coreStatus: CoreStatusView | null = null;
  let sceneRules: ClashSceneRule[] = [];
  let scenePaused = false;

  if (active && !editingOpen) {
    try {
      overview = await api.clashOverview(active.id);
      liveOverview = overview;
      lastTraffic = {
        up: overview.up_bytes_per_sec,
        down: overview.down_bytes_per_sec,
      };
    } catch (e) {
      overview = {
        instance: active,
        status: "offline",
        version: null,
        mode: "rule",
        groups: [],
        up_bytes_per_sec: 0,
        down_bytes_per_sec: 0,
        message: errText(e),
      };
    }
  } else if (active && liveOverview && liveOverview.instance.id === active.id) {
    overview = liveOverview;
  }

  if (subTab === "trace" && traceInput && (!lastTrace || lastTrace.domain !== traceInput)) {
    try {
      lastTrace = await api.clashTraceDomain(traceInput, active?.id ?? null);
    } catch (e) {
      ui.toast("error", "诊断失败", errText(e));
    }
  }
  if (subTab === "connections" && active && overview?.status === "online") {
    try {
      lastConns = await api.clashConnections(active.id);
    } catch {
      lastConns = null;
    }
  }
  if (subTab === "overrides") {
    try {
      ovView = await api.clashOverridesGet();
      editingCustomGroups = (ovView.overrides.custom_groups ?? []).map((g) => ({ ...g }));
    } catch {
      ovView = null;
      editingCustomGroups = [];
    }
  }
  if (subTab === "groups" && active && overview?.status === "online") {
    liveProviders = await api.clashProvidersList(active.id).catch(() => null);
  } else if (subTab === "groups") {
    liveProviders = null;
  }
  try {
    [pacStatus, probeCfg] = await Promise.all([
      api.clashPacStatus().catch(() => null),
      api.clashGetProbeConfig().catch(() => null),
    ]);
  } catch {
    /* 保持默认值 */
  }
  if (subTab === "core") {
    try {
      [subs, gfwStatus, coreStatus] = await Promise.all([
        api.clashSubsList(),
        api.clashGfwlistStatus(),
        api.clashCoreStatus(),
      ]);
      const [rules, paused] = await api.clashSceneList();
      sceneRules = rules;
      scenePaused = paused;
    } catch {
      /* 忽略部分读取失败，保留空态 */
    }
  }

  // 控制日志流只在「覆写与日志」子视图激活时运行，离开立即释放
  void api.clashStreamLogs(subTab === "overrides" && !!active, logLevel).catch(() => undefined);

  const editingInst = editingId ? instances.find((i) => i.id === editingId) : undefined;
  const readonly = !!ctx.state.read_only;
  const effectiveHealth =
    overview?.status === "online"
      ? "online"
      : ctx.state.clash_health?.status === "starting"
        ? "starting"
        : overview?.status ?? "";
  renderedSubTab = subTab;
  renderedEditingOpen = editingOpen;
  renderedEditingId = editingId;
  renderedReadOnly = readonly;
  renderedStatus = effectiveHealth;

  // pi-lens-ignore: no-inner-html-js -- 所有动态字段均经 ui.esc 转义
  root.innerHTML = `<div class="cl-scope">
    ${
      !instances.length
        ? `
      <div class="card cl-hero-empty">
        <div class="row-between" style="flex-wrap:wrap;gap:8px;margin-bottom:6px">
          <h2 style="margin:0">Clash / Mihomo 控制中心</h2>
          <span class="badge ${ctx.state.clash_module_enabled ? "ok" : "plain"}">${ctx.state.clash_module_enabled ? "模块已启用" : "模块未启用（快捷窗口已隐藏 Clash）"}</span>
        </div>
        <p class="hint">已内置 Mihomo 内核，可一键启动开箱即用；也支持直连 NAS / 软路由上的 OpenClash / Mihomo External Controller，统一管理模式、策略组、并发测速、自动优选、AI/流媒体规则包、自定义策略组、GFWList 规则端口分流与四层域名透视。</p>
        <p class="hint">Secret 密钥仅存放在操作系统凭据库（Windows Credential Manager / macOS Keychain），绝不写入明文配置或日志。</p>
        ${
          subTab !== "core"
            ? `<div class="cl-quick-import">
                <input type="text" id="cl-qi-url" placeholder="极简开箱：粘贴 Clash/Mihomo 订阅链接（https://...），一键完成导入、同步与启动" />
                <button type="button" class="primary" id="cl-qi-go" ${readonly ? "disabled" : ""}>一键导入并启用</button>
              </div>`
            : ""
        }
        <div class="actions" style="margin-top:12px">
          <button type="button" id="cl-start-builtin-empty" ${readonly || ctx.state.clash_health?.status === "starting" ? "disabled" : ""}><span class="cl-btn-ic">${icon.zap(13)}</span>${ctx.state.clash_health?.status === "starting" ? "内置 Mihomo 启动中…" : "先启动内置 Mihomo"}</button>
          <button type="button" id="cl-add-first" ${readonly ? "disabled" : ""}>${editingOpen ? "收起添加表单" : "添加 NAS / 远端实例"}</button>
          <button type="button" id="cl-open-core-empty" aria-pressed="${subTab === "core"}">${subTab === "core" ? "收起订阅 / 内置内核" : "配置订阅 / 内置内核"}</button>
          <button type="button" id="cl-open-trace-empty" aria-pressed="${subTab === "trace"}">${subTab === "trace" ? "收起四层域名诊断" : "四层域名诊断"}</button>
        </div>
      </div>
      ${editingOpen ? editorHtml(undefined) : ""}
      ${subTab === "trace" ? traceViewHtml(readonly) : subTab === "core" ? coreViewHtml(subs, gfwStatus, pacStatus, coreStatus, sceneRules, scenePaused, instances, readonly, active) : ""}
    `
        : `
      <div class="card cl-hero">
        <div class="cl-hero-row">
          <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap">
            <select id="cl-inst-select" aria-label="选择 Clash 实例" style="min-width:190px">
              ${instances
                .map(
                  (i) =>
                    `<option value="${ui.esc(i.id)}" ${i.id === active?.id ? "selected" : ""}>${ui.esc(i.name)} (${ui.esc(i.host)})</option>`,
                )
                .join("")}
            </select>
            <span id="cl-status-slot">${statusBadge(effectiveHealth)}</span>
            ${overview?.version?.version ? `<span class="badge plain">${ui.esc(overview.version.version)}</span>` : ""}
            <label class="cl-module-toggle" title="关闭后快捷窗口与托盘隐藏所有 Clash 信息，并停止内置内核（保留配置）">
              <input type="checkbox" id="cl-module-toggle" ${ctx.state.clash_module_enabled ? "checked" : ""} ${readonly ? "disabled" : ""} /> 启用模块
            </label>
          </div>
          <div class="actions" style="align-items:center">
            ${sparklineSvgHtml()}
            <div class="segmented" role="group" aria-label="Clash 模式">
              ${(["rule", "global", "direct"] as ClashMode[])
                .map(
                  (m) =>
                    `<button type="button" class="cl-mode-btn" data-mode="${m}" aria-pressed="${overview?.mode === m}" ${overview?.status !== "online" ? "disabled" : ""}>${modeLabel(m)}</button>`,
                )
                .join("")}
            </div>
          </div>
        </div>

        <div class="cl-hero-row">
          <div class="segmented" role="group" aria-label="Clash 子视图">
            ${(
              [
                ["groups", "策略组"],
                ["trace", "四层诊断"],
                ["connections", "连接"],
                ["overrides", "覆写与日志"],
                ["core", "订阅与内核"],
              ] as [ClashSubTab, string][]
            )
              .map(
                ([id, label]) =>
                  `<button type="button" class="cl-subtab-btn" data-subtab="${id}" aria-pressed="${subTab === id}">${label}</button>`,
              )
              .join("")}
          </div>
          <div class="actions">
            <button type="button" id="cl-refresh" title="重新拉取状态"><span class="cl-btn-ic">${icon.refresh(13)}</span>刷新</button>
            <button type="button" id="cl-edit-active" ${readonly ? "disabled" : ""}>编辑</button>
            <button type="button" id="cl-add-new" ${readonly ? "disabled" : ""}><span class="cl-btn-ic">${icon.plus(13)}</span>实例</button>
          </div>
        </div>

        <div class="cl-hero-row">
          <div class="segmented" role="group" aria-label="分流模式" title="切换系统代理联动模式：混合端口 / 规则端口 / 规则端口 + GFWList 本地 PAC 分流">
            <button type="button" class="cl-route-btn" data-route="mixed" aria-pressed="${(active?.routing_mode ?? "mixed") === "mixed"}" ${readonly ? "disabled" : ""}>混合端口</button>
            <button type="button" class="cl-route-btn" data-route="rule_port" aria-pressed="${active?.routing_mode === "rule_port"}" ${readonly ? "disabled" : ""}>规则端口${active?.rule_port ? ` :${active.rule_port}` : ""}</button>
            <button type="button" class="cl-route-btn" data-route="gfwlist_pac" aria-pressed="${active?.routing_mode === "gfwlist_pac"}" ${readonly ? "disabled" : ""}>GFWList 分流</button>
          </div>
          <div class="actions">
            <button type="button" class="primary" id="cl-sync-proxy" ${readonly ? "disabled" : ""}>联动系统代理</button>
            ${
              overview?.prev_proxy_label || ctx.state.clash_prev_proxy_label
                ? `<button type="button" id="cl-restore-prev" ${readonly ? "disabled" : ""} title="一键切回 Clash 接管前的系统代理：${ui.esc(overview?.prev_proxy_label ?? ctx.state.clash_prev_proxy_label ?? "")}">恢复原代理</button>`
                : ""
            }
            <button type="button" id="cl-direct-sys" ${readonly ? "disabled" : ""}>切回直连</button>
            <div class="cl-env-split">
              <button type="button" id="cl-copy-env" title="复制终端代理环境变量（curl / git / npm / cargo 立即生效）"><span class="cl-btn-ic">${icon.terminal(13)}</span>终端代理</button>
              <select id="cl-env-shell" aria-label="终端类型" title="切换复制命令的终端语法">
                <option value="powershell" ${preferredShell === "powershell" ? "selected" : ""}>PS</option>
                <option value="bash" ${preferredShell === "bash" ? "selected" : ""}>Sh</option>
                <option value="cmd" ${preferredShell === "cmd" ? "selected" : ""}>CMD</option>
              </select>
            </div>
            <button type="button" id="cl-close-conns" ${overview?.status !== "online" ? "disabled" : ""} title="断开旧连接使新规则立即生效">断旧连接</button>
          </div>
        </div>
        ${
          pacStatus?.running
            ? `<div class="hint ok-text" style="margin-top:8px;font-family:var(--mono);font-size:11.5px">PAC 分流服务运行中：${ui.esc(pacStatus.url ?? "")} → ${ui.esc(pacStatus.target_endpoint)}（${pacStatus.proxy_domain_count} 代理域名 / ${pacStatus.whitelist_domain_count} 白名单）</div>`
            : ""
        }
        ${
          overview?.message
            ? `<div class="hint error-text" style="margin-top:8px">${ui.esc(overview.message)}</div>`
            : ""
        }
      </div>

      ${editingOpen ? editorHtml(editingInst) : ""}

      ${
        subTab === "groups"
          ? `
            <div class="cl-filter-bar">
              <div class="cl-search-wrap">
                <span class="i faint">${icon.search(14)}</span>
                <input type="text" id="cl-node-search" value="${ui.esc(nodeQuery)}" placeholder="搜索服务器 / 地区 / 策略组…" />
                <button type="button" class="icon-btn" id="cl-node-search-clear" title="清空搜索" ${nodeQuery ? "" : "hidden"}>${icon.close(12)}</button>
              </div>
              <div class="segmented" role="group" aria-label="节点排序">
                <button type="button" class="cl-sort-btn" data-sort="default" aria-pressed="${nodeSort === "default"}">默认</button>
                <button type="button" class="cl-sort-btn" data-sort="delay" aria-pressed="${nodeSort === "delay"}">按延迟</button>
                <button type="button" class="cl-sort-btn" data-sort="name" aria-pressed="${nodeSort === "name"}">按名称</button>
              </div>
              <label class="row" style="font-size:12.5px">
                <input type="checkbox" id="cl-hide-timeout" ${hideTimeoutNodes ? "checked" : ""} /> 隐藏超时
              </label>
              <button type="button" id="cl-test-all" ${overview?.status !== "online" ? "disabled" : ""} title="并发测试所有策略组延迟"><span class="cl-btn-ic">${icon.gauge(13)}</span>全部测速</button>
              <button type="button" id="cl-auto-select-now" ${overview?.status !== "online" ? "disabled" : ""} title="自动测速并立即切换到延迟最低的服务器"><span class="cl-btn-ic">${icon.zap(13)}</span>自动选择</button>
              <button type="button" class="cl-auto-btn" id="cl-auto-select-toggle" aria-pressed="${!!probeCfg?.auto_select_enabled}" ${readonly ? "disabled" : ""} title="每 5 分钟后台自动测速，当前节点变慢或超时自动切换到最快服务器">定期优选：${probeCfg?.auto_select_enabled ? "开" : "关"}</button>
            </div>
            <div id="cl-region-wrap">${regionBarHtml(overview)}</div>
            <div id="cl-providers-wrap">${providersBarHtml(liveProviders)}</div>
            <div id="cl-groups-wrap">${groupsListHtml(overview, effectiveHealth)}</div>
          `
          : subTab === "trace"
            ? traceViewHtml(readonly)
            : subTab === "connections"
              ? connectionsViewHtml()
              : subTab === "overrides"
                ? overridesViewHtml(ovView, readonly)
                : coreViewHtml(subs, gfwStatus, pacStatus, coreStatus, sceneRules, scenePaused, instances, readonly, active)
      }
    `
    }
  </div>`;

  // ---------- 策略组就地重绘与事件绑定（零 IPC、零闪屏） ----------

  const bindGroupsDom = () => {
    const wrap = root.querySelector<HTMLElement>("#cl-groups-wrap");
    if (!wrap) return;

    wrap.querySelector("#cl-local-start-offline")?.addEventListener("click", async (e) => {
      const btn = e.currentTarget as HTMLButtonElement;
      if (btn.disabled) return;
      btn.disabled = true;
      btn.textContent = "启动中…";
      try {
        const view = await api.clashCoreStart();
        ui.toast("info", "内置 Mihomo 已启动", `PID ${view.pid} · Mixed ${view.mixed_port}`);
        await requestFullRender(ctx);
      } catch (err) {
        ui.toast("error", "启动内置内核失败", errText(err));
        btn.disabled = false;
        btn.innerHTML = `<span class="cl-btn-ic">${icon.zap(13)}</span>立即启动内置 Mihomo`;
      }
    });
    wrap.querySelector("#cl-local-open-core")?.addEventListener("click", () => {
      subTab = "core";
      void requestFullRender(ctx);
    });

    wrap.querySelectorAll<HTMLButtonElement>(".cl-fold-group").forEach((btn) => {
      btn.addEventListener("click", () => {
        const g = btn.dataset.group!;
        if (collapsedGroups.has(g)) collapsedGroups.delete(g);
        else collapsedGroups.add(g);
        rerenderGroupsOnly();
      });
    });

    wrap.querySelectorAll<HTMLButtonElement>(".cl-pin-group").forEach((btn) => {
      btn.addEventListener("click", async () => {
        if (!active || !overview) return;
        const gName = btn.dataset.group!;
        try {
          const pinned = await api.clashPinGroup(gName, active.id);
          const pinSet = new Set(pinned);
          for (const g of overview.groups) g.pinned = pinSet.has(g.name);
          overview.groups.sort((a, b) => Number(b.pinned) - Number(a.pinned));
          rerenderGroupsOnly();
        } catch (err) {
          ui.toast("error", "置顶失败", errText(err));
        }
      });
    });

    wrap.querySelectorAll<HTMLButtonElement>(".cl-test-group").forEach((btn) => {
      btn.addEventListener("click", async () => {
        if (!active || !overview) return;
        const gName = btn.dataset.group!;
        btn.disabled = true;
        btn.textContent = "测速中…";
        try {
          const res = await api.clashTestGroup(gName, active.id);
          applyDelaysToOverview(overview, res);
          const okCount = res.filter((r) => r.ok).length;
          ui.toast("info", `${gName} 测速完成`, `${okCount}/${res.length} 个节点可用`);
          rerenderGroupsOnly();
        } catch (err) {
          ui.toast("error", "测速失败", errText(err));
          btn.disabled = false;
          btn.textContent = "测速";
        }
      });
    });

    wrap.querySelectorAll<HTMLButtonElement>(".cl-best-group").forEach((btn) => {
      btn.addEventListener("click", async () => {
        if (!active || !overview) return;
        const gName = btn.dataset.group!;
        btn.disabled = true;
        btn.textContent = "优选中…";
        try {
          const best = await api.clashSelectBest(gName, active.id);
          const grp = overview.groups.find((x) => x.name === gName);
          if (grp) {
            grp.now = best.selected;
            const node = grp.nodes.find((n) => n.name === best.selected);
            if (node) {
              node.delay_ms = best.delay_ms;
              node.timed_out = false;
            }
          }
          ui.toast("info", `${gName} 已切换最优节点`, `${best.selected}（${best.delay_ms} ms）`);
          rerenderGroupsOnly();
        } catch (err) {
          ui.toast("error", "优选失败", errText(err));
          btn.disabled = false;
          btn.innerHTML = `<span class="cl-btn-ic">${icon.zap(13)}</span>选最优`;
        }
      });
    });

    wrap.querySelectorAll<HTMLButtonElement>(".cl-node-star").forEach((btn) => {
      btn.addEventListener("click", async (e) => {
        e.stopPropagation();
        if (!active || !overview) return;
        try {
          const pinned = await api.clashPinNode(btn.dataset.pinNode!, active.id);
          const pinSet = new Set(pinned);
          for (const g of overview.groups) {
            for (const n of g.nodes) n.pinned = pinSet.has(n.name);
            g.nodes.sort((a, b) => Number(b.pinned) - Number(a.pinned));
          }
          rerenderGroupsOnly();
        } catch (err) {
          ui.toast("error", "收藏失败", errText(err));
        }
      });
    });

    // 单节点点击延迟徽章 → 原地单节点测速
    wrap.querySelectorAll<HTMLButtonElement>(".cl-delay-btn").forEach((btn) => {
      btn.addEventListener("click", async (e) => {
        e.stopPropagation();
        if (!active || !overview) return;
        const nodeName = btn.dataset.testNode!;
        btn.disabled = true;
        btn.textContent = "…";
        try {
          const r = await api.clashTestDelay(nodeName, active.id);
          applyDelaysToOverview(overview, [r]);
          rerenderGroupsOnly();
        } catch (err) {
          ui.toast("error", "测速失败", errText(err));
          rerenderGroupsOnly();
        }
      });
    });

    // 节点乐观切换：<5ms 即时高亮，失败再回滚（非可选组不触发）
    wrap.querySelectorAll<HTMLElement>(".cl-node").forEach((el) => {
      if (el.dataset.selectable !== "1") return;
      const pick = async () => {
        if (!active || !overview) return;
        const groupName = el.dataset.group!;
        const nodeName = el.dataset.node!;
        const grp = overview.groups.find((x) => x.name === groupName);
        // 若用户在只读汇总视图「全部服务器」中点击节点，自动找到包含它的主 Selector 组执行切换
        const targetGrp =
          grp?.type === "AllNodes"
            ? overview.groups.find(
                (x) =>
                  x.type === "Selector" &&
                  x.name !== "GLOBAL" &&
                  x.nodes.some((n) => n.name === nodeName),
              ) ?? overview.groups.find((x) => x.name === "GLOBAL")
            : grp;
        if (!targetGrp) return;
        const prevNow = targetGrp.now ?? "";
        if (prevNow === nodeName) return;
        targetGrp.now = nodeName;
        rerenderGroupsOnly();
        try {
          await api.clashSelectProxy(targetGrp.name, nodeName, active.id);
          ui.toast("info", `${targetGrp.name} 已切换`, nodeName);
        } catch (err) {
          targetGrp.now = prevNow;
          rerenderGroupsOnly();
          ui.toast("error", "切换节点失败", errText(err));
        }
      };
      el.addEventListener("click", () => void pick());
      el.addEventListener("keydown", (e) => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          void pick();
        }
      });
    });
  };

  const bindRegionBar = () => {
    root.querySelectorAll<HTMLButtonElement>(".cl-region-pill").forEach((btn) => {
      btn.addEventListener("click", () => {
        nodeRegion = btn.dataset.region ?? "all";
        rerenderGroupsOnly();
      });
    });
  };

  const bindProvidersBar = () => {
    root.querySelectorAll<HTMLButtonElement>(".cl-prov-update").forEach((btn) => {
      btn.addEventListener("click", async () => {
        if (!active) return;
        const kind = (btn.dataset.provKind === "rule" ? "rule" : "proxy") as "proxy" | "rule";
        const name = btn.dataset.provName!;
        btn.disabled = true;
        btn.textContent = "更新中…";
        try {
          await api.clashProviderUpdate(kind, name, active.id);
          ui.toast("info", "Provider 已更新", name);
          await requestFullRender(ctx);
        } catch (err) {
          ui.toast("error", "更新失败", errText(err));
          btn.disabled = false;
          btn.textContent = "更新";
        }
      });
    });
  };

  const rerenderGroupsOnly = () => {
    const wrap = root.querySelector<HTMLElement>("#cl-groups-wrap");
    if (!wrap) return;
    const regionWrap = root.querySelector<HTMLElement>("#cl-region-wrap");
    if (regionWrap) {
      // pi-lens-ignore: no-inner-html-js -- 所有动态字段经 ui.esc 转义
      regionWrap.innerHTML = regionBarHtml(overview);
      bindRegionBar();
    }
    // pi-lens-ignore: no-inner-html-js -- 所有动态字段经 ui.esc 转义
    wrap.innerHTML = groupsListHtml(overview, effectiveHealth);
    bindGroupsDom();
  };

  const applyDelaysToOverview = (
    ov: ClashOverview,
    results: { name: string; delay_ms?: number | null; ok: boolean }[],
  ) => {
    const map = new Map(results.map((r) => [r.name, r]));
    for (const g of ov.groups) {
      for (const n of g.nodes) {
        const hit = map.get(n.name);
        if (!hit) continue;
        n.delay_ms = hit.ok && hit.delay_ms ? hit.delay_ms : null;
        n.timed_out = !hit.ok;
      }
    }
  };

  bindGroupsDom();
  bindRegionBar();
  bindProvidersBar();

  root.querySelector("#cl-module-toggle")?.addEventListener("change", async (e) => {
    const box = e.currentTarget as HTMLInputElement;
    const enable = box.checked;
    try {
      await api.clashSetModuleEnabled(enable);
      ui.toast(
        "info",
        enable ? "Clash 模块已启用" : "Clash 模块已停用",
        enable ? "快捷窗口与托盘将显示 Clash 控制信息" : "已停止内置内核，快捷窗口不再显示 Clash 信息",
      );
      await requestFullRender(ctx);
    } catch (err) {
      ui.toast("error", "切换模块状态失败", errText(err));
      box.checked = !enable;
    }
  });

  // ---------- 策略组筛选 / 排序 / 全部测速 / 自动选择 ----------

  const searchClearBtn = root.querySelector<HTMLButtonElement>("#cl-node-search-clear");
  root.querySelector("#cl-node-search")?.addEventListener("input", (e) => {
    nodeQuery = (e.currentTarget as HTMLInputElement).value;
    if (searchClearBtn) searchClearBtn.hidden = !nodeQuery;
    rerenderGroupsOnly();
  });
  searchClearBtn?.addEventListener("click", () => {
    nodeQuery = "";
    searchClearBtn.hidden = true;
    const inp = root.querySelector<HTMLInputElement>("#cl-node-search");
    if (inp) {
      inp.value = "";
      inp.focus();
    }
    rerenderGroupsOnly();
  });
  root.querySelectorAll<HTMLButtonElement>(".cl-sort-btn").forEach((btn) => {
    btn.addEventListener("click", () => {
      nodeSort = btn.dataset.sort as NodeSortMode;
      root.querySelectorAll<HTMLButtonElement>(".cl-sort-btn").forEach((b) => {
        b.setAttribute("aria-pressed", String(b === btn));
      });
      rerenderGroupsOnly();
    });
  });
  root.querySelector("#cl-hide-timeout")?.addEventListener("change", (e) => {
    hideTimeoutNodes = (e.currentTarget as HTMLInputElement).checked;
    rerenderGroupsOnly();
  });
  root.querySelector("#cl-test-all")?.addEventListener("click", async (e) => {
    if (!active || !overview || !overview.groups.length) return;
    const btn = e.currentTarget as HTMLButtonElement;
    btn.disabled = true;
    btn.textContent = "全部测速中…";
    try {
      const targets = overview.groups.filter(
        (g) => g.type === "Selector" || g.type === "URLTest" || g.type === "Fallback",
      );
      let okTotal = 0;
      let total = 0;
      await Promise.all(
        targets.map(async (g) => {
          try {
            const res = await api.clashTestGroup(g.name, active.id);
            applyDelaysToOverview(overview!, res);
            okTotal += res.filter((r) => r.ok).length;
            total += res.length;
            rerenderGroupsOnly();
          } catch {
            /* 单个组失败不阻断其它组 */
          }
        }),
      );
      ui.toast("info", "全部测速完成", `${okTotal}/${total} 个节点可用`);
    } finally {
      btn.disabled = false;
      btn.innerHTML = `<span class="cl-btn-ic">${icon.gauge(13)}</span>全部测速`;
    }
  });

  // 一键自动测速并切换到延迟最低服务器
  root.querySelector("#cl-auto-select-now")?.addEventListener("click", async (e) => {
    if (!active || !overview) return;
    const btn = e.currentTarget as HTMLButtonElement;
    if (btn.disabled) return;
    btn.disabled = true;
    btn.textContent = "优选中…";
    try {
      const res = await api.clashAutoSelectNow(active.id);
      if (res) {
        ui.toast(
          "info",
          "已按测速自动选择最快服务器",
          res.delay_ms > 0
            ? `[${res.group}] → ${res.selected}（${res.delay_ms} ms）`
            : `[${res.group}] → ${res.selected}`,
        );
      } else {
        ui.toast("info", "当前已是最快节点");
      }
      await requestFullRender(ctx);
    } catch (err) {
      ui.toast("error", "自动选择失败", errText(err));
      btn.disabled = false;
      btn.innerHTML = `<span class="cl-btn-ic">${icon.zap(13)}</span>自动选择`;
    }
  });

  // 定期自动测速优选开关
  root.querySelector("#cl-auto-select-toggle")?.addEventListener("click", async (e) => {
    const btn = e.currentTarget as HTMLButtonElement;
    const nextEnabled = !probeCfg?.auto_select_enabled;
    const nextCfg: ClashProbeConfig = {
      test_url: probeCfg?.test_url ?? "http://www.gstatic.com/generate_204",
      concurrency: probeCfg?.concurrency ?? 6,
      timeout_ms: probeCfg?.timeout_ms ?? 3000,
      watch_interval_sec: probeCfg?.watch_interval_sec ?? 20,
      fail_threshold: probeCfg?.fail_threshold ?? 3,
      auto_fallback: probeCfg?.auto_fallback ?? "prompt",
      auto_select_enabled: nextEnabled,
      auto_select_interval_sec: probeCfg?.auto_select_interval_sec ?? 300,
      auto_select_tolerance_ms: probeCfg?.auto_select_tolerance_ms ?? 50,
    };
    try {
      probeCfg = await api.clashSaveProbeConfig(nextCfg);
      btn.setAttribute("aria-pressed", String(probeCfg.auto_select_enabled));
      btn.textContent = `定期优选：${probeCfg.auto_select_enabled ? "开" : "关"}`;
      ui.toast(
        "info",
        probeCfg.auto_select_enabled ? "已开启定期自动优选" : "已关闭定期自动优选",
        probeCfg.auto_select_enabled
          ? `每 ${Math.round(probeCfg.auto_select_interval_sec / 60)} 分钟自动测速并优选最快服务器`
          : "仅在手动点击「自动选择」时测速切换",
      );
    } catch (err) {
      ui.toast("error", "保存设置失败", errText(err));
    }
  });

  // ---------- 顶部工具栏事件 ----------

  const openEditor = (id: string) => {
    editingId = id;
    editingOpen = true;
    void requestFullRender(ctx);
  };

  root.querySelector("#cl-start-builtin-empty")?.addEventListener("click", async (e) => {
    const btn = e.currentTarget as HTMLButtonElement;
    if (btn.disabled) return;
    btn.disabled = true;
    btn.textContent = "启动中…";
    try {
      const view = await api.clashCoreStart();
      ui.toast("info", "内置 Mihomo 已启动", `PID ${view.pid} · Mixed ${view.mixed_port}`);
      await requestFullRender(ctx);
    } catch (err) {
      ui.toast("error", "启动内置内核失败", errText(err));
      btn.disabled = false;
      btn.innerHTML = `<span class="cl-btn-ic">${icon.zap(13)}</span>启动内置 Mihomo`;
    }
  });
  root.querySelector("#cl-add-first")?.addEventListener("click", () => {
    if (editingOpen && !editingId) {
      editingOpen = false;
      void requestFullRender(ctx);
    } else {
      openEditor("");
    }
  });
  root.querySelector("#cl-open-trace-empty")?.addEventListener("click", () => {
    editingOpen = false;
    subTab = subTab === "trace" ? "groups" : "trace";
    void requestFullRender(ctx);
  });
  root.querySelector("#cl-open-core-empty")?.addEventListener("click", () => {
    editingOpen = false;
    subTab = subTab === "core" ? "groups" : "core";
    void requestFullRender(ctx);
  });
  root.querySelector("#cl-add-new")?.addEventListener("click", () => openEditor(""));
  root.querySelector("#cl-edit-active")?.addEventListener("click", () => {
    if (active) openEditor(active.id);
  });
  root.querySelector("#cl-ed-cancel")?.addEventListener("click", () => {
    editingOpen = false;
    editingId = "";
    void requestFullRender(ctx);
  });

  root.querySelectorAll<HTMLButtonElement>(".cl-subtab-btn").forEach((btn) => {
    btn.addEventListener("click", () => {
      subTab = btn.dataset.subtab as ClashSubTab;
      void requestFullRender(ctx);
    });
  });

  root.querySelector("#cl-env-shell")?.addEventListener("change", (e) => {
    preferredShell = (e.currentTarget as HTMLSelectElement).value as ShellKind;
  });
  root.querySelector("#cl-copy-env")?.addEventListener("click", () => {
    if (active) void copyClashTerminalEnv(active, preferredShell);
  });

  // 自动发现 NAS 端口
  root.querySelector("#cl-ed-discover")?.addEventListener("click", async (e) => {
    const btn = e.currentTarget as HTMLButtonElement;
    const host = root.querySelector<HTMLInputElement>("#cl-ed-host")?.value.trim() ?? "";
    const outEl = root.querySelector<HTMLElement>("#cl-ed-discover-out");
    if (!host) {
      ui.toast("warn", "请先填写代理主机地址", "例如 192.168.1.50 或 nas.local");
      return;
    }
    btn.disabled = true;
    btn.textContent = "探测中…";
    try {
      const res = await api.clashDiscover(host);
      const setVal = (sel: string, v: string) => {
        const el = root.querySelector<HTMLInputElement>(sel);
        if (el) el.value = v;
      };
      if (res.suggested_mixed_port) setVal("#cl-ed-mixed", String(res.suggested_mixed_port));
      if (res.suggested_http_port) setVal("#cl-ed-http", String(res.suggested_http_port));
      if (res.suggested_socks_port) setVal("#cl-ed-socks", String(res.suggested_socks_port));
      if (res.suggested_controller_url) setVal("#cl-ed-ctrl", res.suggested_controller_url);
      const found = res.ports.filter((p) => p.ok);
      if (outEl) {
        outEl.textContent = found.length
          ? `发现可用端口：${found.map((p) => `${p.port}(${p.role}${p.needs_secret ? "·需Secret" : ""})`).join("、")}`
          : "未探测到常见端口（7890-7893 / 9090-9091），请手动填写。";
      }
      if (res.controller_needs_secret) {
        ui.toast("info", "Controller 需要 Secret", "已填入地址，请在 Secret 框中输入密钥");
      }
    } catch (err) {
      ui.toast("error", "自动发现失败", errText(err));
    } finally {
      btn.disabled = false;
      btn.textContent = "自动发现";
    }
  });

  // 保存实例
  root.querySelector("#cl-ed-save")?.addEventListener("click", async (e) => {
    const btn = e.currentTarget as HTMLButtonElement;
    if (btn.disabled) return;
    const val = (sel: string) => root.querySelector<HTMLInputElement>(sel)?.value ?? "";
    const secretRaw = val("#cl-ed-secret");
    const secretParam = editingInst && secretRaw === "" ? undefined : secretRaw;
    btn.disabled = true;
    btn.textContent = "保存中…";
    try {
      await api.clashSaveInstance({
        id: editingId || undefined,
        name: val("#cl-ed-name").trim(),
        kind: "remote",
        host: val("#cl-ed-host").trim(),
        mixed_port: Number(val("#cl-ed-mixed") || 0),
        http_port: Number(val("#cl-ed-http") || 0),
        socks_port: Number(val("#cl-ed-socks") || 0),
        rule_port: Number(val("#cl-ed-rule-port") || 0),
        routing_mode: (root.querySelector<HTMLSelectElement>("#cl-ed-routing-mode")?.value ?? "mixed") as ClashRoutingMode,
        controller_url: val("#cl-ed-ctrl").trim(),
        secret: secretParam,
        allow_insecure_http_lan: !!root.querySelector<HTMLInputElement>("#cl-ed-allow-lan")?.checked,
        sync_system_proxy: !!root.querySelector<HTMLInputElement>("#cl-ed-sync")?.checked,
        bypass: val("#cl-ed-bypass").trim(),
        set_active: true,
      });
      editingOpen = false;
      editingId = "";
      liveOverview = null;
      ui.toast("info", "实例已保存", "Secret 已安全写入系统凭据库");
      await requestFullRender(ctx);
    } catch (err) {
      ui.toast("error", "保存失败", errText(err));
      btn.disabled = false;
      btn.textContent = "保存并启用";
    }
  });

  // 删除实例
  root.querySelector("#cl-ed-delete")?.addEventListener("click", async () => {
    if (!editingInst) return;
    const yes = await ui.confirmModal({
      title: `删除实例「${editingInst.name}」？`,
      body: "将同时从系统凭据库清除对应的 Secret。",
      confirmText: "删除",
      danger: true,
    });
    if (!yes) return;
    try {
      await api.clashDeleteInstance(editingInst.id);
      editingOpen = false;
      editingId = "";
      liveOverview = null;
      await requestFullRender(ctx);
    } catch (err) {
      ui.toast("error", "删除失败", errText(err));
    }
  });

  // 切换实例
  root.querySelector("#cl-inst-select")?.addEventListener("change", async (e) => {
    const id = (e.currentTarget as HTMLSelectElement).value;
    try {
      await api.clashActivateInstance(id);
      liveOverview = null;
      lastConns = null;
      await requestFullRender(ctx);
    } catch (err) {
      ui.toast("error", "切换实例失败", errText(err));
    }
  });

  // 乐观切换模式（零闪屏）
  root.querySelectorAll<HTMLButtonElement>(".cl-mode-btn").forEach((btn) => {
    btn.addEventListener("click", async () => {
      if (!active || !overview) return;
      const mode = btn.dataset.mode as ClashMode;
      const prevMode = overview.mode;
      if (prevMode === mode) return;
      overview.mode = mode;
      root.querySelectorAll<HTMLButtonElement>(".cl-mode-btn").forEach((b) => {
        b.setAttribute("aria-pressed", String(b.dataset.mode === mode));
      });
      try {
        await api.clashSetMode(mode, active.id);
        ui.toast("info", `已切换为${modeLabel(mode)}模式`, active.name);
        void ctx.refresh(false);
      } catch (err) {
        overview.mode = prevMode;
        root.querySelectorAll<HTMLButtonElement>(".cl-mode-btn").forEach((b) => {
          b.setAttribute("aria-pressed", String(b.dataset.mode === prevMode));
        });
        ui.toast("error", "切换模式失败", errText(err));
      }
    });
  });

  root.querySelector("#cl-refresh")?.addEventListener("click", () => void requestFullRender(ctx));

  // 分流模式切换（混合端口 / 规则端口 / GFWList PAC）
  root.querySelectorAll<HTMLButtonElement>(".cl-route-btn").forEach((btn) => {
    btn.addEventListener("click", async () => {
      if (!active) return;
      const route = btn.dataset.route as ClashRoutingMode;
      btn.disabled = true;
      try {
        const r = await api.clashSetRoutingMode(route, active.id);
        active.routing_mode = route;
        if (r.ok) ui.toast("info", "分流模式已切换", r.message);
        else ui.showReport(r, "切换分流模式失败");
        await requestFullRender(ctx);
      } catch (err) {
        ui.toast("error", "切换分流模式失败", errText(err));
        btn.disabled = false;
      }
    });
  });

  // GFWList 订阅卡片事件
  root.querySelector("#cl-gfw-preset")?.addEventListener("change", (e) => {
    const sel = e.currentTarget as HTMLSelectElement;
    const opt = sel.selectedOptions[0];
    const url = opt?.dataset.url ?? "";
    const mirror = opt?.dataset.mirror ?? "";
    if (!url) return;
    const urlEl = root.querySelector<HTMLInputElement>("#cl-gfw-url");
    const mirEl = root.querySelector<HTMLInputElement>("#cl-gfw-mirror");
    if (urlEl) urlEl.value = url;
    if (mirEl) mirEl.value = mirror;
  });
  const readGfwInput = () => ({
    enabled: !!root.querySelector<HTMLInputElement>("#cl-gfw-enabled")?.checked,
    url: root.querySelector<HTMLInputElement>("#cl-gfw-url")?.value.trim() ?? "",
    mirror: root.querySelector<HTMLInputElement>("#cl-gfw-mirror")?.value.trim() ?? "",
    allow_insecure_http_lan: false,
    target_group: root.querySelector<HTMLInputElement>("#cl-gfw-target")?.value.trim() || "PROXY",
    inject_to_core: !!root.querySelector<HTMLInputElement>("#cl-gfw-inject")?.checked,
    last_sync: gfwStatus?.config.last_sync ?? null,
    last_status: gfwStatus?.config.last_status ?? "never",
    last_message: gfwStatus?.config.last_message ?? null,
    proxy_count: gfwStatus?.config.proxy_count ?? 0,
    whitelist_count: gfwStatus?.config.whitelist_count ?? 0,
  });
  root.querySelector("#cl-gfw-save")?.addEventListener("click", async () => {
    try {
      await api.clashGfwlistSave(readGfwInput());
      ui.toast("info", "GFWList 设置已保存");
      await requestFullRender(ctx);
    } catch (err) {
      ui.toast("error", "保存失败", errText(err));
    }
  });
  root.querySelector("#cl-gfw-sync")?.addEventListener("click", async (e) => {
    const btn = e.currentTarget as HTMLButtonElement;
    if (btn.disabled) return;
    btn.disabled = true;
    btn.textContent = "同步中…";
    try {
      if (!readonly) {
        await api.clashGfwlistSave(readGfwInput());
      }
      const rep = await api.clashGfwlistSync();
      ui.toast(
        rep.ok ? "info" : "error",
        rep.ok ? "GFWList 同步完成" : "GFWList 同步失败",
        rep.message,
      );
      await requestFullRender(ctx);
    } catch (err) {
      ui.toast("error", "GFWList 同步失败", errText(err));
      btn.disabled = false;
      btn.textContent = "立即同步 GFWList";
    }
  });
  root.querySelector("#cl-gfw-apply-pac")?.addEventListener("click", async () => {
    if (!active) {
      ui.toast("warn", "请先添加 NAS / 远端实例", "规则端口分流需要指定代理主机与端口");
      return;
    }
    try {
      const r = await api.clashSetRoutingMode("gfwlist_pac", active.id);
      if (r.ok) ui.toast("info", "已启用规则端口 + GFWList 分流", r.message);
      else ui.showReport(r, "启用失败");
      await requestFullRender(ctx);
    } catch (err) {
      ui.toast("error", "启用失败", errText(err));
    }
  });
  root.querySelector("#cl-gfw-export")?.addEventListener("click", async () => {
    try {
      const yaml = await api.clashGfwlistExportYaml();
      await navigator.clipboard.writeText(yaml);
      ui.toast("info", "已复制 GFWList Clash YAML 规则", "可粘贴到 NAS OpenClash 规则覆写中");
    } catch (err) {
      ui.toast("error", "导出失败", errText(err));
    }
  });

  root.querySelector("#cl-sync-proxy")?.addEventListener("click", async () => {
    if (!active) return;
    try {
      const r = await api.clashSyncSystemProxy(true, active.id);
      if (r.ok) {
        ui.toast(
          "info",
          "已联动系统代理",
          `${active.host}:${active.mixed_port || active.http_port || active.socks_port}`,
        );
      } else {
        ui.showReport(r, "联动系统代理失败");
      }
      await ctx.refresh(false);
    } catch (err) {
      ui.toast("error", "联动失败", errText(err));
    }
  });

  root.querySelector("#cl-restore-prev")?.addEventListener("click", async () => {
    try {
      const r = await api.clashRestorePrevProxy();
      if (r.ok) ui.toast("info", "已恢复原系统代理", r.message);
      else ui.showReport(r, "恢复原代理失败");
      await requestFullRender(ctx);
    } catch (err) {
      ui.toast("error", "恢复原代理失败", errText(err));
    }
  });

  root.querySelector("#cl-direct-sys")?.addEventListener("click", async () => {
    try {
      const r = await api.clashSyncSystemProxy(false, active?.id ?? null);
      if (r.ok) ui.toast("info", "已切回系统直连", r.message);
      else ui.showReport(r, "切回直连失败");
      await ctx.refresh(false);
    } catch (err) {
      ui.toast("error", "操作失败", errText(err));
    }
  });

  root.querySelector("#cl-close-conns")?.addEventListener("click", async () => {
    if (!active) return;
    try {
      await api.clashCloseConnections(active.id);
      ui.toast("info", "已断开全部旧连接", "新请求将立即按最新策略与节点路由");
    } catch (err) {
      ui.toast("error", "断开连接失败", errText(err));
    }
  });

  // ---------- 四层诊断 ----------
  const runTrace = async () => {
    const raw = root.querySelector<HTMLInputElement>("#cl-trace-input")?.value.trim() ?? "";
    if (!raw) {
      ui.toast("warn", "请输入要诊断的域名", "例如 github.com");
      return;
    }
    traceInput = raw;
    const btn = root.querySelector<HTMLButtonElement>("#cl-trace-run");
    if (btn) {
      btn.disabled = true;
      btn.textContent = "诊断中…";
    }
    try {
      lastTrace = await api.clashTraceDomain(raw, active?.id ?? null);
      await requestFullRender(ctx);
    } catch (err) {
      ui.toast("error", "诊断失败", errText(err));
      if (btn) {
        btn.disabled = false;
        btn.textContent = "开始诊断";
      }
    }
  };
  root.querySelector("#cl-trace-run")?.addEventListener("click", () => void runTrace());
  root.querySelector("#cl-trace-input")?.addEventListener("keydown", (e) => {
    if ((e as KeyboardEvent).key === "Enter") void runTrace();
  });
  root.querySelector("#cl-fix-bypass")?.addEventListener("click", async () => {
    if (!lastTrace) return;
    try {
      const r = await api.clashBypassAdd(lastTrace.domain);
      if (r.ok) {
        ui.toast("info", "已加入系统绕过列表", `${lastTrace.domain} 将直接连接`);
        lastTrace = await api.clashTraceDomain(lastTrace.domain, active?.id ?? null);
        await requestFullRender(ctx);
      } else {
        ui.showReport(r, "添加绕过失败");
      }
    } catch (err) {
      ui.toast("error", "操作失败", errText(err));
    }
  });
  root.querySelector("#cl-fix-direct")?.addEventListener("click", async () => {
    if (!lastTrace) return;
    try {
      await api.clashOverrideQuickAdd(lastTrace.domain, "DIRECT");
      ui.toast("info", "已加入置顶直连规则", "可前往「覆写与日志」复制 YAML 片段到 NAS");
    } catch (err) {
      ui.toast("error", "操作失败", errText(err));
    }
  });
  root.querySelector("#cl-fix-proxy")?.addEventListener("click", async () => {
    if (!lastTrace) return;
    const target = root.querySelector<HTMLSelectElement>("#cl-fix-group")?.value ?? "";
    if (!target) return;
    try {
      await api.clashOverrideQuickAdd(lastTrace.domain, target);
      ui.toast("info", "已加入置顶分流规则", `${lastTrace.domain} → ${target}`);
    } catch (err) {
      ui.toast("error", "操作失败", errText(err));
    }
  });

  // ---------- 实时连接（原地更新，不丢搜索焦点 + 点击域名直达四层诊断） ----------

  const bindConnRows = () => {
    const bodyEl = root.querySelector<HTMLElement>("#cl-conn-body");
    if (!bodyEl) return;
    bodyEl.querySelectorAll<HTMLButtonElement>(".cl-close-one").forEach((btn) => {
      btn.addEventListener("click", async () => {
        if (!active) return;
        const cid = btn.dataset.connId!;
        try {
          await api.clashCloseConnection(cid, active.id);
          if (lastConns) {
            lastConns.connections = lastConns.connections.filter((c) => c.id !== cid);
          }
          rerenderConnectionsOnly();
        } catch (err) {
          ui.toast("error", "断开失败", errText(err));
        }
      });
    });
    bodyEl.querySelectorAll<HTMLButtonElement>(".cl-conn-trace").forEach((btn) => {
      btn.addEventListener("click", () => {
        const host = btn.dataset.host!;
        setPendingTraceDomain(host);
        void requestFullRender(ctx);
      });
    });
  };

  const rerenderConnectionsOnly = () => {
    const bodyEl = root.querySelector<HTMLElement>("#cl-conn-body");
    const sumEl = root.querySelector<HTMLElement>("#cl-conn-summary");
    if (!bodyEl) return;
    const { summary, body } = connectionsTableHtml();
    if (sumEl) sumEl.textContent = summary;
    // pi-lens-ignore: no-inner-html-js -- 所有动态字段经 ui.esc 转义
    bodyEl.innerHTML = body;
    bindConnRows();
  };

  const pullConnectionsInPlace = async () => {
    if (!active || !document.contains(root) || subTab !== "connections") {
      stopClashTimers();
      return;
    }
    try {
      lastConns = await api.clashConnections(active.id);
      rerenderConnectionsOnly();
    } catch {
      /* 忽略瞬态拉取失败 */
    }
  };

  bindConnRows();
  if (subTab === "connections" && connAutoRefresh && active) {
    connTimer = window.setInterval(() => void pullConnectionsInPlace(), 2000);
  }

  root.querySelector("#cl-conn-search")?.addEventListener("input", (e) => {
    connQuery = (e.currentTarget as HTMLInputElement).value;
    rerenderConnectionsOnly();
  });
  root.querySelectorAll<HTMLButtonElement>(".cl-conn-agg").forEach((btn) => {
    btn.addEventListener("click", () => {
      connAgg = btn.dataset.agg as "list" | "host" | "process";
      root.querySelectorAll<HTMLButtonElement>(".cl-conn-agg").forEach((b) => {
        b.setAttribute("aria-pressed", String(b === btn));
      });
      rerenderConnectionsOnly();
    });
  });
  root.querySelector("#cl-conn-auto")?.addEventListener("change", (e) => {
    connAutoRefresh = (e.currentTarget as HTMLInputElement).checked;
    stopClashTimers();
    if (connAutoRefresh && active) {
      connTimer = window.setInterval(() => void pullConnectionsInPlace(), 2000);
    }
  });
  root.querySelector("#cl-conn-refresh")?.addEventListener("click", () => void pullConnectionsInPlace());
  root.querySelector("#cl-conn-close-all")?.addEventListener("click", async () => {
    if (!active) return;
    try {
      await api.clashCloseConnections(active.id);
      lastConns = { download_total: 0, upload_total: 0, connections: [] };
      rerenderConnectionsOnly();
    } catch (err) {
      ui.toast("error", "断开失败", errText(err));
    }
  });

  // ---------- 覆写与日志（分类规则包 + 自定义策略组 + 热重载） ----------
  const syncCgFromDom = () => {
    root.querySelectorAll<HTMLElement>(".cl-cg-row").forEach((row) => {
      const idx = Number(row.dataset.cgIdx);
      const item = editingCustomGroups[idx];
      if (!item) return;
      item.name = row.querySelector<HTMLInputElement>(".cl-cg-name")?.value ?? item.name;
      item.kind = (row.querySelector<HTMLSelectElement>(".cl-cg-kind")?.value ??
        item.kind) as ClashCustomGroup["kind"];
      item.filter = row.querySelector<HTMLInputElement>(".cl-cg-filter")?.value ?? item.filter;
      item.dialer_proxy =
        row.querySelector<HTMLInputElement>(".cl-cg-dialer")?.value ?? item.dialer_proxy;
    });
  };
  const rerenderCustomGroups = () => {
    const list = root.querySelector<HTMLElement>("#cl-cg-list");
    if (!list) return;
    // pi-lens-ignore: no-inner-html-js -- 所有动态字段经 ui.esc 转义
    list.innerHTML = customGroupsRowsHtml();
    list.querySelectorAll<HTMLButtonElement>(".cl-cg-del").forEach((btn) => {
      btn.addEventListener("click", () => {
        syncCgFromDom();
        const idx = Number(btn.dataset.cgIdx);
        editingCustomGroups.splice(idx, 1);
        rerenderCustomGroups();
      });
    });
  };
  root.querySelectorAll<HTMLInputElement>(".cl-pack-chk").forEach((chk) => {
    chk.addEventListener("change", () => {
      chk.closest(".cl-pack-card")?.classList.toggle("enabled", chk.checked);
    });
  });
  root.querySelectorAll<HTMLButtonElement>(".cl-cg-preset").forEach((btn) => {
    btn.addEventListener("click", () => {
      syncCgFromDom();
      const name = btn.dataset.name ?? "";
      if (!editingCustomGroups.some((g) => g.name === name)) {
        editingCustomGroups.push({
          name,
          kind: (btn.dataset.kind ?? "url-test") as ClashCustomGroup["kind"],
          filter: btn.dataset.filter ?? "",
          interval_sec: 300,
          dialer_proxy: "",
        });
      }
      rerenderCustomGroups();
    });
  });
  root.querySelector("#cl-cg-add")?.addEventListener("click", () => {
    syncCgFromDom();
    editingCustomGroups.push({
      name: "",
      kind: "url-test",
      filter: "",
      interval_sec: 300,
      dialer_proxy: "",
    });
    rerenderCustomGroups();
  });
  root.querySelectorAll<HTMLButtonElement>(".cl-cg-del").forEach((btn) => {
    btn.addEventListener("click", () => {
      syncCgFromDom();
      editingCustomGroups.splice(Number(btn.dataset.cgIdx), 1);
      rerenderCustomGroups();
    });
  });

  const saveOverrides = async (reloadCore: boolean) => {
    syncCgFromDom();
    const direct_domains = (root.querySelector<HTMLTextAreaElement>("#cl-ov-direct")?.value ?? "")
      .split(/\r?\n/)
      .map((s) => s.trim())
      .filter(Boolean);
    const proxy_rules = (root.querySelector<HTMLTextAreaElement>("#cl-ov-proxy")?.value ?? "")
      .split(/\r?\n/)
      .map((s) => s.trim())
      .filter(Boolean)
      .map((line) => {
        const [domain, target] = line.split("=>").map((x) => x.trim());
        return { domain: domain ?? "", target: target ?? "" };
      });
    const rule_packs: ClashRulePackBinding[] = [];
    root.querySelectorAll<HTMLInputElement>(".cl-pack-chk").forEach((chk) => {
      const id = chk.dataset.packId!;
      const target =
        root.querySelector<HTMLInputElement>(`.cl-pack-target[data-pack-id="${id}"]`)?.value.trim() ??
        "";
      rule_packs.push({ id, enabled: chk.checked, target });
    });
    const merge_yaml = root.querySelector<HTMLTextAreaElement>("#cl-ov-merge")?.value ?? "";
    const bypass_tailscale = !!root.querySelector<HTMLInputElement>("#cl-ov-ts")?.checked;
    const bypass_private_ipv6 = !!root.querySelector<HTMLInputElement>("#cl-ov-v6")?.checked;
    try {
      const [saved, reloaded] = await api.clashOverridesSave(
        {
          direct_domains,
          proxy_rules,
          rule_packs,
          custom_groups: editingCustomGroups,
          bypass_tailscale,
          bypass_private_ipv6,
          merge_yaml,
        },
        reloadCore,
      );
      editingCustomGroups = (saved.overrides.custom_groups ?? []).map((g) => ({ ...g }));
      const pre = root.querySelector("#cl-ov-yaml");
      if (pre) pre.textContent = saved.yaml_snippet;
      ui.toast(
        "info",
        reloaded ? "覆写已保存并热重载内核" : "覆写规则已保存",
        `共生成 ${saved.rule_count} 条置顶规则${saved.overrides.custom_groups.length ? ` · ${saved.overrides.custom_groups.length} 个自定义组` : ""}`,
      );
    } catch (err) {
      ui.toast("error", "保存失败", errText(err));
    }
  };
  root.querySelector("#cl-ov-save")?.addEventListener("click", () => void saveOverrides(false));
  root.querySelector("#cl-ov-save-reload")?.addEventListener("click", () => void saveOverrides(true));
  root.querySelector("#cl-ov-copy")?.addEventListener("click", async () => {
    const text = root.querySelector("#cl-ov-yaml")?.textContent ?? "";
    try {
      await navigator.clipboard.writeText(text);
      ui.toast("info", "已复制 YAML 片段", "可直接粘贴到 OpenClash / Mihomo 自定义覆写中");
    } catch {
      ui.toast("warn", "复制失败", "请手动选中下方 YAML 片段复制");
    }
  });
  root.querySelector("#cl-log-level")?.addEventListener("change", (e) => {
    logLevel = (e.currentTarget as HTMLSelectElement).value;
    void api.clashStreamLogs(true, logLevel).catch(() => undefined);
  });
  root.querySelector("#cl-log-clear")?.addEventListener("click", () => {
    liveLogs.length = 0;
    const box = root.querySelector("#cl-logs-box");
    if (box) box.replaceChildren();
  });

  // ---------- 极简一键导入订阅 + 代理工具箱命令复制 ----------
  root.querySelector("#cl-qi-go")?.addEventListener("click", async (e) => {
    const btn = e.currentTarget as HTMLButtonElement;
    const url = root.querySelector<HTMLInputElement>("#cl-qi-url")?.value.trim() ?? "";
    if (!url) {
      ui.toast("warn", "请先粘贴订阅链接", "支持标准 Clash / Mihomo YAML 订阅地址");
      return;
    }
    let autoName = "我的订阅";
    try {
      autoName = new URL(url).hostname || "我的订阅";
    } catch {
      /* 保留默认名，由后端校验 URL */
    }
    btn.disabled = true;
    btn.textContent = "导入中…";
    try {
      const saved = await api.clashSubsSave({
        id: "",
        name: autoName,
        url,
        mirror: "",
        interval_hours: 24,
        allow_insecure_http_lan: false,
        last_status: "never",
        proxy_count: 0,
        rule_count: 0,
        warnings: [],
      });
      const rep = await api.clashSubsSync(saved.id);
      if (rep.ok) {
        subTab = "groups";
        ui.toast("info", "一键导入成功", rep.message);
      } else {
        ui.toast("error", "订阅同步失败", rep.message);
      }
      await requestFullRender(ctx);
    } catch (err) {
      ui.toast("error", "导入失败", errText(err));
      btn.disabled = false;
      btn.textContent = "一键导入并启用";
    }
  });
  root.querySelectorAll<HTMLButtonElement>(".cl-tool-btn").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const tool = btn.dataset.tool as ProxyToolKind;
      const host = btn.dataset.host ?? "127.0.0.1";
      const httpPort = Number(btn.dataset.http || 7897);
      const socksPort = Number(btn.dataset.socks || 7897);
      const cmd = buildToolCommand({ host, httpPort, socksPort }, tool);
      lastToolCmd = cmd;
      const pre = root.querySelector<HTMLElement>("#cl-tool-preview");
      if (pre) {
        pre.hidden = false;
        pre.textContent = cmd;
      }
      try {
        await navigator.clipboard.writeText(cmd);
        ui.toast("info", "命令已复制", cmd);
      } catch {
        ui.toast("warn", "请手动复制下方预览命令", cmd);
      }
    });
  });

  // ---------- 订阅 / 本机内核 / 场景自动化 ----------
  root.querySelector("#cl-sub-add")?.addEventListener("click", async () => {
    const val = (sel: string) => root.querySelector<HTMLInputElement>(sel)?.value.trim() ?? "";
    try {
      await api.clashSubsSave({
        id: "",
        name: val("#cl-sub-name"),
        url: val("#cl-sub-url"),
        mirror: val("#cl-sub-mirror"),
        interval_hours: 24,
        allow_insecure_http_lan: false,
        last_status: "never",
        proxy_count: 0,
        rule_count: 0,
        warnings: [],
      });
      ui.toast("info", "订阅已添加", "点击「立即同步」拉取配置");
      await requestFullRender(ctx);
    } catch (err) {
      ui.toast("error", "添加订阅失败", errText(err));
    }
  });
  root.querySelectorAll<HTMLButtonElement>(".cl-sub-sync").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const id = btn.dataset.subId!;
      btn.disabled = true;
      btn.textContent = "同步中…";
      try {
        const rep = await api.clashSubsSync(id);
        ui.toast(rep.ok ? "info" : "error", rep.ok ? "订阅同步完成" : "订阅同步失败", rep.message);
        await requestFullRender(ctx);
      } catch (err) {
        ui.toast("error", "同步失败", errText(err));
        btn.disabled = false;
        btn.textContent = "立即同步";
      }
    });
  });
  root.querySelectorAll<HTMLButtonElement>(".cl-sub-snaps").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const id = btn.dataset.subId!;
      if (snapOpenSubId === id) {
        snapOpenSubId = "";
        snapList = [];
      } else {
        snapOpenSubId = id;
        snapList = await api.clashSubsSnapshots(id).catch(() => []);
      }
      await requestFullRender(ctx);
    });
  });
  root.querySelectorAll<HTMLButtonElement>(".cl-snap-restore").forEach((btn) => {
    btn.addEventListener("click", async () => {
      try {
        await api.clashSubsRestore(btn.dataset.subId!, btn.dataset.snapId!);
        ui.toast("info", "已回退订阅快照", btn.dataset.snapId!);
        await requestFullRender(ctx);
      } catch (err) {
        ui.toast("error", "回退失败", errText(err));
      }
    });
  });
  root.querySelectorAll<HTMLButtonElement>(".cl-sub-del").forEach((btn) => {
    btn.addEventListener("click", async () => {
      try {
        await api.clashSubsDelete(btn.dataset.subId!);
        await requestFullRender(ctx);
      } catch (err) {
        ui.toast("error", "删除失败", errText(err));
      }
    });
  });
  root.querySelector("#cl-core-import-btn")?.addEventListener("click", async () => {
    const path = root.querySelector<HTMLInputElement>("#cl-core-import-path")?.value.trim() ?? "";
    if (!path) {
      ui.toast("warn", "请输入内核文件路径", "例如 C:\\Tools\\mihomo.exe");
      return;
    }
    try {
      const view = await api.clashCoreImport(path);
      ui.toast("info", "内核已导入并记录 SHA-256", view.version || view.binary_path);
      await requestFullRender(ctx);
    } catch (err) {
      ui.toast("error", "导入失败", errText(err));
    }
  });
  root.querySelector("#cl-core-save")?.addEventListener("click", async () => {
    try {
      await api.clashCoreSaveConfig({
        binary_path: coreStatus?.binary_path ?? "",
        expected_sha256: coreStatus?.sha256 ?? "",
        version: coreStatus?.version ?? "",
        mixed_port: Number(root.querySelector<HTMLInputElement>("#cl-core-mixed")?.value || 7897),
        controller_port: Number(root.querySelector<HTMLInputElement>("#cl-core-ctrl")?.value || 9097),
        auto_port_fallback: !!root.querySelector<HTMLInputElement>("#cl-core-fallback")?.checked,
        auto_start: !!root.querySelector<HTMLInputElement>("#cl-core-autostart")?.checked,
        active_subscription_id: root.querySelector<HTMLSelectElement>("#cl-core-sub")?.value || null,
        enable_tun: !!root.querySelector<HTMLInputElement>("#cl-core-tun")?.checked,
        tun_stack: root.querySelector<HTMLSelectElement>("#cl-core-tun-stack")?.value || "mixed",
        dns_leak_guard: !!root.querySelector<HTMLInputElement>("#cl-core-dns-guard")?.checked,
        enable_ipv6: !!root.querySelector<HTMLInputElement>("#cl-core-ipv6")?.checked,
        allow_lan: !!root.querySelector<HTMLInputElement>("#cl-core-allow-lan")?.checked,
        sniffer_enabled: !!root.querySelector<HTMLInputElement>("#cl-core-sniffer")?.checked,
        unified_delay: !!root.querySelector<HTMLInputElement>("#cl-core-unified")?.checked,
      });
      ui.toast("info", "本机内核设置已保存");
      await requestFullRender(ctx);
    } catch (err) {
      ui.toast("error", "保存失败", errText(err));
    }
  });
  root.querySelector("#cl-core-start")?.addEventListener("click", async (e) => {
    const btn = e.currentTarget as HTMLButtonElement;
    if (btn.disabled) return;
    btn.disabled = true;
    btn.textContent = "启动中…";
    try {
      const view = await api.clashCoreStart();
      ui.toast("info", "本机 Mihomo 已启动", `PID ${view.pid} · Mixed ${view.mixed_port}`);
      await requestFullRender(ctx);
    } catch (err) {
      ui.toast("error", "启动失败", errText(err));
      btn.disabled = false;
      btn.textContent = "启动内置内核";
    }
  });
  root.querySelector("#cl-core-stop")?.addEventListener("click", async (e) => {
    const btn = e.currentTarget as HTMLButtonElement;
    if (btn.disabled) return;
    btn.disabled = true;
    btn.textContent = "停止中…";
    try {
      await api.clashCoreStop();
      ui.toast("info", "本机 Mihomo 已停止");
      await requestFullRender(ctx);
    } catch (err) {
      ui.toast("error", "停止失败", errText(err));
      btn.disabled = false;
      btn.textContent = "停止内置内核";
    }
  });
  root.querySelector("#cl-scene-pause")?.addEventListener("change", async (e) => {
    const paused = (e.currentTarget as HTMLInputElement).checked;
    try {
      await api.clashSceneSetPaused(paused);
      ui.toast("info", paused ? "已暂停本会话自动切换" : "已恢复自动场景切换");
    } catch (err) {
      ui.toast("error", "操作失败", errText(err));
    }
  });
  root.querySelector("#cl-scene-add")?.addEventListener("click", async () => {
    try {
      await api.clashSceneSave({
        id: "",
        name: root.querySelector<HTMLInputElement>("#cl-scene-name")?.value.trim() ?? "",
        enabled: true,
        trigger: (root.querySelector<HTMLSelectElement>("#cl-scene-trigger")?.value ?? "nas_offline") as "nas_offline" | "nas_online",
        action: (root.querySelector<HTMLSelectElement>("#cl-scene-action")?.value ?? "direct_system") as "direct_system" | "switch_instance" | "apply_profile",
        target_id: root.querySelector<HTMLInputElement>("#cl-scene-target")?.value.trim() ?? "",
      });
      await requestFullRender(ctx);
    } catch (err) {
      ui.toast("error", "添加场景规则失败", errText(err));
    }
  });
  root.querySelectorAll<HTMLButtonElement>(".cl-scene-del").forEach((btn) => {
    btn.addEventListener("click", async () => {
      try {
        await api.clashSceneDelete(btn.dataset.sceneId!);
        await requestFullRender(ctx);
      } catch (err) {
        ui.toast("error", "删除失败", errText(err));
      }
    });
  });
}
