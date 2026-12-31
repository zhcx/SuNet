// 纯函数工具：终端代理环境变量生成、SVG 流量波形图路径、Clash 节点筛选排序
// 不依赖 DOM / Tauri API，可直接由 node --experimental-strip-types 单元测试覆盖。

export type ShellKind = "powershell" | "bash" | "cmd";

export interface TerminalProxyInput {
  host: string;
  httpPort?: number;
  socksPort?: number;
}

/** 格式化主机（IPv6 自动加方括号） */
function fmtHost(host: string): string {
  const h = host.trim().replace(/^\[|\]$/g, "");
  return h.includes(":") ? `[${h}]` : h;
}

/** 生成开发者终端一键代理命令（PowerShell / Bash&Zsh / CMD） */
export function buildTerminalProxyCmd(
  input: TerminalProxyInput,
  shell: ShellKind,
): string {
  const host = fmtHost(input.host);
  const http = input.httpPort && input.httpPort > 0 ? `http://${host}:${input.httpPort}` : "";
  const socks =
    input.socksPort && input.socksPort > 0 ? `socks5://${host}:${input.socksPort}` : "";
  const all = socks || http;
  if (!host || (!http && !socks)) return "";

  if (shell === "powershell") {
    const parts: string[] = [];
    if (http) {
      parts.push(`$env:HTTP_PROXY="${http}"`);
      parts.push(`$env:HTTPS_PROXY="${http}"`);
    }
    if (all) parts.push(`$env:ALL_PROXY="${all}"`);
    return parts.join("; ");
  }
  if (shell === "cmd") {
    const parts: string[] = [];
    if (http) {
      parts.push(`set HTTP_PROXY=${http}`);
      parts.push(`set HTTPS_PROXY=${http}`);
    }
    if (all) parts.push(`set ALL_PROXY=${all}`);
    return parts.join(" && ");
  }
  // bash / zsh
  const parts: string[] = [];
  if (http) {
    parts.push(`export http_proxy=${http} https_proxy=${http}`);
  }
  if (all) parts.push(`export all_proxy=${all}`);
  return parts.join(" && ");
}

export type ProxyToolKind = ShellKind | "git" | "npm" | "pip" | "curl";

export const PROXY_TOOL_DEFS: readonly { id: ProxyToolKind; label: string }[] = [
  { id: "powershell", label: "PowerShell" },
  { id: "bash", label: "Bash / Zsh" },
  { id: "cmd", label: "CMD" },
  { id: "git", label: "Git" },
  { id: "npm", label: "npm / pnpm" },
  { id: "pip", label: "pip" },
  { id: "curl", label: "curl 测试" },
];

/** 一键生成终端与常用开发工具的代理命令 */
export function buildToolCommand(input: TerminalProxyInput, tool: ProxyToolKind): string {
  if (tool === "powershell" || tool === "bash" || tool === "cmd") {
    return buildTerminalProxyCmd(input, tool);
  }
  const host = fmtHost(input.host);
  const http = input.httpPort && input.httpPort > 0 ? `http://${host}:${input.httpPort}` : "";
  const socks =
    input.socksPort && input.socksPort > 0 ? `socks5h://${host}:${input.socksPort}` : "";
  const primary = http || socks;
  if (!host || !primary) return "";
  switch (tool) {
    case "git":
      return `git config --global http.proxy ${primary} && git config --global https.proxy ${primary}`;
    case "npm":
      return `npm config set proxy ${primary} && npm config set https-proxy ${primary}`;
    case "pip":
      return `pip install --proxy ${primary} <package>`;
    case "curl":
      return `curl -I -x ${primary} https://www.google.com`;
  }
}

/** 生成双线 SVG 流量波形图路径（零依赖，O(N)） */
export function buildSparklinePaths(
  down: readonly number[],
  up: readonly number[],
  width = 160,
  height = 34,
): { downLine: string; downArea: string; upLine: string; maxBps: number } {
  const n = Math.max(down.length, up.length, 2);
  let maxBps = 1024; // 至少 1 KB/s，避免极小噪声把波形拉满
  for (let i = 0; i < down.length; i++) if (down[i] > maxBps) maxBps = down[i];
  for (let i = 0; i < up.length; i++) if (up[i] > maxBps) maxBps = up[i];

  const padY = 3;
  const usableH = Math.max(1, height - padY * 2);
  const stepX = width / (n - 1);

  const toCoords = (series: readonly number[]): [number, number][] => {
    const out: [number, number][] = [];
    const offset = n - series.length;
    for (let i = 0; i < n; i++) {
      const val = i < offset ? 0 : Math.max(0, series[i - offset] ?? 0);
      const x = +(i * stepX).toFixed(1);
      const y = +(height - padY - (val / maxBps) * usableH).toFixed(1);
      out.push([x, y]);
    }
    return out;
  };

  const toLine = (pts: [number, number][]) =>
    pts.map(([x, y], i) => `${i === 0 ? "M" : "L"}${x},${y}`).join(" ");

  const downPts = toCoords(down);
  const upPts = toCoords(up);
  const downLine = toLine(downPts);
  const downArea = `${downLine} L${width},${height} L0,${height} Z`;
  const upLine = toLine(upPts);
  return { downLine, downArea, upLine, maxBps };
}

export type NodeSortMode = "default" | "delay" | "name";

export interface SortableNode {
  name: string;
  pinned?: boolean;
  delay_ms?: number | null;
  timed_out?: boolean;
}

/** 对策略组节点按筛选词、隐藏超时和排序模式返回新数组（保持收藏置顶优先） */
export function filterAndSortNodes<T extends SortableNode>(
  nodes: readonly T[],
  opts: { query: string; hideTimeout: boolean; sort: NodeSortMode; activeName?: string },
): T[] {
  const q = opts.query.trim().toLowerCase();
  const filtered = nodes.filter((n) => {
    if (opts.hideTimeout && n.timed_out && n.name !== opts.activeName) return false;
    if (q && !n.name.toLowerCase().includes(q)) return false;
    return true;
  });
  if (opts.sort === "default") return filtered;

  return filtered.slice().sort((a, b) => {
    if (Boolean(a.pinned) !== Boolean(b.pinned)) return a.pinned ? -1 : 1;
    if (opts.sort === "name") {
      return a.name.localeCompare(b.name, "zh-CN");
    }
    // delay 升序：有效延迟优先，未测速次之，超时垫底
    const rank = (x: SortableNode) => {
      if (x.delay_ms != null && x.delay_ms > 0) return x.delay_ms;
      if (x.timed_out) return 1_000_000;
      return 500_000;
    };
    const d = rank(a) - rank(b);
    return d !== 0 ? d : a.name.localeCompare(b.name, "zh-CN");
  });
}

export interface NodeRegionBucket {
  id: string;
  label: string;
  count: number;
}

const REGION_RULES: readonly { id: string; label: string; pattern: RegExp }[] = [
  { id: "hk", label: "香港", pattern: /香港|🇭🇰|\bhk\b|hong\s*kong/i },
  { id: "tw", label: "台湾", pattern: /台湾|台灣|🇹🇼|\btw\b|taiwan/i },
  { id: "jp", label: "日本", pattern: /日本|东京|大阪|🇯🇵|\bjp\b|japan|tokyo|osaka/i },
  { id: "sg", label: "新加坡", pattern: /新加坡|狮城|🇸🇬|\bsg\b|singapore/i },
  { id: "us", label: "美国", pattern: /美国|洛杉矶|硅谷|西雅图|🇺🇸|\bus\b|united\s*states|america/i },
  { id: "kr", label: "韩国", pattern: /韩国|首尔|🇰🇷|\bkr\b|korea|seoul/i },
  { id: "eu", label: "欧洲", pattern: /英国|德国|法国|荷兰|🇬🇧|🇩🇪|🇫🇷|🇳🇱|\buk\b|\bde\b|\bfr\b|\bnl\b|london|frankfurt/i },
];

export function matchNodeRegion(name: string): string {
  for (const r of REGION_RULES) {
    if (r.pattern.test(name)) return r.id;
  }
  return "other";
}

/** 统计策略组内实际出现的地区标签（用于一键地区筛选胶囊，避免空分类） */
export function detectNodeRegions(names: readonly string[]): NodeRegionBucket[] {
  const counts = new Map<string, number>();
  for (const name of names) {
    const id = matchNodeRegion(name);
    counts.set(id, (counts.get(id) ?? 0) + 1);
  }
  const out: NodeRegionBucket[] = [];
  for (const r of REGION_RULES) {
    const c = counts.get(r.id) ?? 0;
    if (c > 0) out.push({ id: r.id, label: r.label, count: c });
  }
  const other = counts.get("other") ?? 0;
  if (other > 0 && out.length > 0) {
    out.push({ id: "other", label: "其他", count: other });
  }
  return out;
}
