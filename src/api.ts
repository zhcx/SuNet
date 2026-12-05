// 与 Rust 命令层一一对应的类型化封装（设计方案 §8）

import { invoke } from "@tauri-apps/api/core";

export interface CodedError {
  code: string;
  message: string;
  detail?: string;
}

export class ApiError extends Error {
  code: string;
  detail?: string;
  constructor(e: CodedError) {
    super(`[${e.code}] ${e.message}`);
    this.code = e.code;
    this.detail = e.detail;
  }
}

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(cmd, args);
  } catch (e) {
    if (e && typeof e === "object" && "code" in e) {
      throw new ApiError(e as CodedError);
    }
    throw new ApiError({ code: "E0000", message: String(e) });
  }
}

// ---------------- 类型 ----------------

export interface HostsEntry {
  id: string;
  ip: string;
  hostname: string;
  enabled: boolean;
  comment: string;
  origin: string;
}

export interface HostsStats {
  path: string;
  exists: boolean;
  block_present: boolean;
  total_entries: number;
  enabled_entries: number;
  file_lines: number;
}

export interface HostsView {
  entries: HostsEntry[];
  stats: HostsStats;
  duplicates: string[];
  pending: boolean;
  preview: string;
}

export interface ProxyState {
  enable: boolean;
  /** 主落点（HTTP → HTTPS → SOCKS 里第一个开着的）：托盘 / 快捷面板这类只显示一个地址的地方用它 */
  server: string;
  bypass: string;
  autoconfig_url?: string | null;
  pac_present: boolean;
  /** 逐协议落点（`host:port`）：Windows 从 `ProxyServer` 分段解析而来（裸 `host:port` 记为 HTTP），
   * macOS 从各服务的逐协议开关回读；未开启 / 未回读时为 null */
  http_proxy?: string | null;
  https_proxy?: string | null;
  socks_proxy?: string | null;
}

/** 一个代理落点（逐协议代理用；地址与端口必须成对） */
export interface ProxyEndpoint {
  host: string;
  port: number;
}

/**
 * 开着的协议 → `{label, addr}`，顺序固定 HTTP → HTTPS → SOCKS（与系统设置一致）。
 *
 * macOS 的三个协议是互相独立的开关，可以同时开着且各指一个地址；界面要**逐项**
 * 显示，否则用户会以为只走了一个代理（旧版只显示 `server`，另两个完全不可见）。
 *
 * 老快照没有这三个字段 —— 退回主落点、不加标签。
 * 快捷面板、主窗口系统代理页、方案总览页三处共用，口径必须一致。
 */
export function proxyEndpoints(st: ProxyState): { label: string; addr: string }[] {
  const live = (
    [
      ["HTTP", st.http_proxy],
      ["HTTPS", st.https_proxy],
      ["SOCKS", st.socks_proxy],
    ] as [string, string | null | undefined][]
  )
    .filter((e): e is [string, string] => typeof e[1] === "string" && e[1].trim() !== "")
    .map(([label, addr]) => ({ label, addr: addr.trim() }));
  if (live.length) return live;
  const main = (st.server || "").trim();
  if (!main) return [];
  // 旧版只有原始 ProxyServer；先分协议再拆地址，避免把 socks= 当成主机名。
  if (!main.includes("=")) return [{ label: "HTTP", addr: main }];
  const segments = new Map<string, string>();
  for (const segment of main.split(";")) {
    const i = segment.indexOf("=");
    if (i < 0) continue;
    const scheme = segment.slice(0, i).trim().toLowerCase();
    const label = ({ http: "HTTP", https: "HTTPS", socks: "SOCKS", socks5: "SOCKS" } as Record<string, string>)[scheme];
    const addr = segment.slice(i + 1).trim();
    if (label && addr) segments.set(label, addr);
  }
  return ["HTTP", "HTTPS", "SOCKS"]
    .filter((label) => segments.has(label))
    .map((label) => ({ label, addr: segments.get(label)! }));
}

/** 往一个容器里写逐协议落点（每协议一行，协议名当标签）。
 *
 * 用 DOM 拼而不是 `innerHTML` —— 地址是系统回读的外部字符串，不该走 HTML 注入路径。
 */
export function paintProxyEndpoints(box: Element, st: ProxyState): void {
  const eps = proxyEndpoints(st);
  box.replaceChildren();
  if (!eps.length) {
    const none = document.createElement("span");
    none.className = "muted";
    none.textContent = "未设置地址";
    box.appendChild(none);
    return;
  }
  for (const r of eps) {
    const line = document.createElement("div");
    if (r.label) {
      const tag = document.createElement("span");
      tag.className = "proto-tag";
      tag.textContent = r.label;
      line.appendChild(tag);
    }
    line.appendChild(document.createTextNode(r.addr));
    box.appendChild(line);
  }
}

export interface ProxySetConfig {
  enable: boolean;
  host?: string;
  port?: number;
  bypass?: string;
  https?: { host: string; port: number } | null;
  socks?: { host: string; port: number } | null;
  force?: boolean;
  disable_pac?: boolean;
}

export interface ProxyView {
  state: ProxyState;
  can_undo: boolean;
  undo_deadline_ms: number;
  probe_before_enable: boolean;
  scope: [string, string][];
}

export interface ApplyStep {
  kind: string;
  applied: boolean;
  verified: boolean;
  message: string;
}

export interface ApplyReport {
  ok: boolean;
  steps: ApplyStep[];
  rolled_back: boolean;
  recovery_required: boolean;
  snapshot_id?: string | null;
  message: string;
  /** 这次操作弹了系统授权框 / UAC（用户输了密码） */
  prompted: boolean;
}

export interface ClearReport {
  before: ProxyState;
  ok: boolean;
  undone: boolean;
}

export interface DnsFamilyState {
  is_dhcp: boolean;
  servers: string[];
}

export interface DnsState {
  interface_alias: string;
  interface_guid: string;
  v4: DnsFamilyState;
  v6: DnsFamilyState;
}

export interface DnsInterfaceView {
  alias: string;
  description: string;
  guid: string;
  status: string;
  is_physical: boolean;
  /** 当前正在使用（物理 + 已连接 + 有默认网关） */
  is_in_use: boolean;
  has_v6_global: boolean;
  v4_summary: string;
  v6_summary: string;
}

export interface DnsPreset {
  id: string;
  name: string;
  region: "system" | "domestic" | "global";
  features: string[];
  v4: string[];
  v6: string[];
  doh?: string | null;
  dot?: string | null;
  note: string;
  is_custom: boolean;
  is_favorite: boolean;
}

export interface DohReference {
  name: string;
  doh: string;
  dot: string;
}

export interface DnsTestResult {
  server: string;
  family: string;
  ok: boolean;
  latency_ms: number;
  message: string;
}

// ---------------- 网络优化（内嵌 netopt） ----------------

/** netopt 的发现项；`code` 是稳定的机器可读标识，`message` 只用于展示 */
export interface NetoptFinding {
  code: string;
  level: "info" | "warn" | "fail";
  message: string;
  server?: string | null;
}

/** 一条待执行的变更（`argv` 是即将执行的命令数组，界面只展示 desc） */
export interface NetoptPlanItem {
  desc: string;
  argv: string[];
  needs_admin: boolean;
  /** 是否有可执行的 undo；false 时界面必须明确提示无法自动回滚 */
  restorable: boolean;
}

export interface NetoptSection {
  id: string;
  title: string;
  supported: boolean;
  status: "ok" | "warn" | "fail" | "unsupported";
  findings: NetoptFinding[];
  plan: NetoptPlanItem[];
  unsupported_reason?: string | null;
}

export interface NetoptSummary {
  ok: number;
  warn: number;
  fail: number;
  unsupported: number;
}

/**
 * 巡检结果。`available === false` 时 `error` 一定非空 —— 界面据此给出可见原因
 * （最常见的是本机没有 Python 3），而不是让入口点了没反应。
 */
export interface NetoptView {
  available: boolean;
  version: string;
  generated_at: string;
  mode: string;
  summary: NetoptSummary;
  sections: NetoptSection[];
  exit_code: number;
  /** 本次巡检计划的规范化 SHA-256；执行时必须原样带回 */
  plan_fingerprint: string;
  /** 是否存在需要管理员权限的计划项 */
  needs_admin: boolean;
  python?: string | null;
  error?: string | null;
}

export interface ProfileHosts {
  enabled: boolean;
  entry_ids: string[];
  source_ids: string[];
}

export interface ProfileProxy {
  enabled: boolean;
  host: string;
  port: number;
  bypass: string;
  /** HTTPS 代理（macOS 逐协议；Windows 用不上，界面不显示） */
  https_host: string;
  https_port: number;
  /** SOCKS 代理 */
  socks_host: string;
  socks_port: number;
}

export interface ProfileDns {
  enabled: boolean;
  mode: string;
  interface_alias: string;
  preset_id?: string | null;
  v4: string[];
  v6: string[];
  enable_v4: boolean;
  enable_v6: boolean;
}

export interface Profile {
  id: string;
  name: string;
  is_builtin: boolean;
  note: string;
  hosts: ProfileHosts;
  proxy: ProfileProxy;
  dns: ProfileDns;
}

export interface SnapshotMeta {
  id: string;
  created_at: string;
  reason: string;
  hosts_bytes: number;
  hosts_existed: boolean;
  proxy_state: string;
  dns_count: number;
  active_profile_id?: string | null;
  restored: boolean;
}

export interface DiffItem {
  kind: string;
  field: string;
  before: string;
  after: string;
}

export interface DiffReport {
  snapshot_id: string;
  created_at: string;
  reason: string;
  items: DiffItem[];
  identical: boolean;
}

export interface ShortcutBinding {
  enabled: boolean;
  binding: string;
}

export interface Settings {
  start_minimized: boolean;
  autostart: { enabled: boolean; method: string };
  on_exit: string;
  proxy_probe_before_enable: boolean;
  confirm_elevation_notice: boolean;
  restore_on_launch: boolean;
  language: string;
  theme: string;
  hosts_backup_keep: number;
  log_keep_days: number;
  log_level: string;
  log_redact: boolean;
  shortcuts: { clear_proxy: ShortcutBinding };
  /** 静默提权通道（Windows，默认关）：安装后 hosts / DNS 写入不再弹 UAC */
  silent_elevation: boolean;
}

export interface SilentElevationStatus {
  supported: boolean;
  enabled: boolean;
  installed: boolean;
  /** macOS：装好了且守护进程在跑；装了未跑 = 被 BTM 拦截。Windows 恒等于 installed */
  running: boolean;
  /** macOS：已安装但版本比当前应用旧（升级后未重装助手）。此字段为真时 running=false */
  outdated: boolean;
  /** 界面上这条通道叫什么（「静默提权通道」/「免密提权助手」） */
  noun: string;
  /** 状态说明；平台差异由后端收口，前端不判断平台 */
  detail: string;
}

export interface PrivilegeState {
  is_elevated: boolean;
  can_write_proxy: boolean;
  can_write_hosts: boolean;
  can_write_dns: boolean;
}

export interface RuntimeStatus {
  dirty: boolean;
  warn_unread: boolean;
  shortcut_registered: boolean;
  shortcut_error?: CodedError | null;
  shortcut_binding: string;
  crash_recovery?: CrashInfo | null;
  lock_contended: boolean;
}

export interface CrashInfo {
  detected_at: string;
  marker: string;
  snapshot_id?: string | null;
}

export interface TrayStatus {
  profile_name?: string | null;
  hosts_count: number;
  proxy: string;
  dns_v4: string;
  dns_v6: string;
  dirty: boolean;
  warn_unread: boolean;
  autostart_enabled: boolean;
  proxy_on: boolean;
}

export interface ProfileBrief {
  id: string;
  name: string;
  is_builtin: boolean;
  proxy_enabled: boolean;
  proxy_host: string;
  proxy_port: number;
  proxy_bypass: string;
  /** 逐协议落点：快捷开关一键开代理时得把它们一起发下去（macOS） */
  proxy_https_host: string;
  proxy_https_port: number;
  proxy_socks_host: string;
  proxy_socks_port: number;
  dns_enabled: boolean;
  dns_alias: string;
  /** 切到这个方案会不会弹管理员授权框（与后端同口径，快捷面板据此决定要不要先问一句） */
  needs_elevation: boolean;
}

export interface AppStateView {
  version: string;
  initialized: boolean;
  read_only?: CodedError | null;
  prand: PrivilegeState;
  proxy: ProxyState;
  hosts: HostsStats;
  hosts_pending: boolean;
  settings: Settings;
  profiles: ProfileBrief[];
  active_profile_id?: string | null;
  active_profile_name?: string | null;
  autostart_enabled: boolean;
  runtime: RuntimeStatus;
  crash_recovery?: CrashInfo | null;
  tray: TrayStatus;
  can_undo_clear: boolean;
}

export interface Source {
  id: string;
  name: string;
  url: string;
  mirror: string;
  interval_hours: number;
  enabled: boolean;
  last_sync?: string | null;
  last_status: string;
}

export interface EntryChange {
  before: HostsEntry;
  after: HostsEntry;
  sensitive: boolean;
}

export interface StagedChange {
  created_at: string;
  added: HostsEntry[];
  changed: EntryChange[];
  removed: HostsEntry[];
  total_after: number;
  risky_count: number;
  first_import: boolean;
  sensitive_added: string[];
}

export interface SyncResult {
  source_id: string;
  name: string;
  ok: boolean;
  used_url: string;
  http_status: number;
  parsed: number;
  rejected_lines: number;
  rejected_sample: string[];
  needs_confirm: boolean;
  pending?: StagedChange | null;
  message: string;
  last_sync?: string | null;
}

export interface StagedView {
  source_id: string;
  entries_count: number;
  staged?: StagedChange | null;
  last_sync?: string | null;
}

export interface LogRecord {
  ts: string;
  level: string;
  target: string;
  message: string;
}

export interface ShortcutProbe {
  /** 后端收敛后的规范形态，例如 Ctrl+Alt+KeyS → Ctrl+Alt+S */
  binding: string;
  /** 该组合就是当前正在生效的热键 */
  is_current: boolean;
  available: boolean;
}

export interface ShortcutStatus {
  binding: string;
  enabled: boolean;
  registered: boolean;
  error?: CodedError | null;
  reserved_combinations: string[];
}

export interface DirInfo {
  config_dir: string;
  logs_dir: string;
  snapshots_dir: string;
  backup_dir: string;
  hosts_path: string;
}

export interface ResolveResult {
  host: string;
  source: string;
  addresses: string[];
  hosts_hit?: string | null;
  ping_ok: boolean;
  message: string;
}

// ---------------- 命令 ----------------

export const api = {
  getAppState: () => call<AppStateView>("get_app_state"),
  settingsSave: (settings: Settings) => call<Settings>("settings_save", { settings }),

  // hosts
  hostsList: () => call<HostsView>("hosts_list"),
  hostsUpsert: (entry: HostsEntry) => call<HostsView>("hosts_upsert", { entry }),
  hostsDelete: (id: string) => call<HostsView>("hosts_delete", { id }),
  hostsClear: () => call<HostsView>("hosts_clear"),
  hostsBatchBlock: (domains: string[]) => call<HostsView>("hosts_batch_block", { domains }),
  hostsPreview: (entries: HostsEntry[]) => call<string>("hosts_preview", { entries }),
  hostsApply: () => call<ApplyReport>("hosts_apply"),
  hostsImport: () => call<HostsView>("hosts_import"),
  hostsResolve: (host: string) => call<ResolveResult>("hosts_resolve", { host }),

  // proxy
  proxyGet: () => call<ProxyView>("proxy_get"),
  proxySet: (cfg: ProxySetConfig, probe: boolean) =>
    call<ApplyReport>("proxy_set", { cfg, probe }),
  proxyClear: () => call<ClearReport>("proxy_clear"),
  proxyUndoClear: () => call<boolean>("proxy_undo_clear"),

  // dns
  dnsInterfaces: () => call<DnsInterfaceView[]>("dns_interfaces"),
  dnsGet: (alias: string) => call<DnsState>("dns_get", { alias }),
  dnsSet: (req: { alias: string; v4?: string[] | null; v6?: string[] | null }) =>
    call<ApplyReport>("dns_set", { req }),
  dnsReset: (alias: string, family?: string | null) =>
    call<ApplyReport>("dns_reset", { alias, family: family ?? null }),
  dnsFlush: () => call<void>("dns_flush"),
  dnsPresets: (query = "") => call<DnsPreset[]>("dns_presets", { query }),
  dnsDohReference: () => call<DohReference[]>("dns_doh_reference"),
  dnsCustomSave: (preset: DnsPreset) => call<DnsPreset[]>("dns_custom_save", { preset }),
  dnsCustomDelete: (id: string) => call<DnsPreset[]>("dns_custom_delete", { id }),
  dnsV6Ready: (alias: string) => call<boolean>("dns_v6_ready", { alias }),
  dnsTest: (servers: string[]) => call<DnsTestResult[]>("dns_test", { servers }),

  // 网络优化（内嵌 netopt）
  netoptAudit: (only?: string | null) =>
    call<NetoptView>("netopt_audit", { only: only ?? null }),
  /** [需提权] 按巡检建议执行修复；没有可执行项时不会要求授权 */
  netoptOptimize: (only: string | null, fingerprint: string) =>
    call<ApplyReport>("netopt_optimize", { only, fingerprint }),
  netoptRollback: (to: "latest" | "baseline" = "latest") =>
    call<ApplyReport>("netopt_rollback", { to }),

  // profile / 事务
  profileList: () => call<Profile[]>("profile_list"),
  profileSave: (profile: Profile) => call<Profile[]>("profile_save", { profile }),
  profileDelete: (id: string) => call<Profile[]>("profile_delete", { id }),
  profileApply: (id: string) => call<ApplyReport>("profile_apply", { id }),
  rollback: (snapshotId?: string | null) =>
    call<ApplyReport>("rollback", { snapshotId: snapshotId ?? null }),
  globalRestore: () => call<ApplyReport>("global_restore"),
  snapshotsList: () => call<SnapshotMeta[]>("snapshots_list"),
  snapshotsDiff: (id: string) => call<DiffReport>("snapshots_diff", { id }),

  // 订阅
  sourcesList: () => call<Source[]>("sources_list"),
  sourcesSave: (source: Source) => call<Source[]>("sources_save", { source }),
  sourcesDelete: (id: string) => call<Source[]>("sources_delete", { id }),
  sourcesSync: (id: string) => call<SyncResult>("sources_sync", { id }),
  sourcesSyncAll: () => call<SyncResult[]>("sources_sync_all"),
  sourcesCommit: (id: string, includeSensitive: boolean) =>
    call<number>("sources_commit", { id, includeSensitive }),
  sourcesDiscard: (id: string) => call<void>("sources_discard", { id }),
  sourcesStaged: () => call<StagedView[]>("sources_staged"),

  // 系统
  autostartSet: (enable: boolean) => call<void>("autostart_set", { enable }),
  shortcutCheck: (binding: string) => call<ShortcutProbe>("shortcut_check", { binding }),
  shortcutSet: (binding: string) => call<ShortcutStatus>("shortcut_set", { binding }),
  shortcutStatus: () => call<ShortcutStatus>("shortcut_status"),
  /** 录制按键期间临时让出 / 收回全局热键（见 settings.ts 的按键捕获控件） */
  shortcutCapture: (on: boolean) => call<void>("shortcut_capture", { on }),
  logsRecent: (limit = 300) => call<LogRecord[]>("logs_recent", { limit }),
  systemDirs: () => call<DirInfo>("system_dirs"),
  systemOpenDir: (kind: string) => call<void>("system_open_dir", { kind }),
  logsExport: () => call<string>("logs_export"),
  windowHide: () => call<void>("window_hide"),
  windowMinimize: () => call<void>("window_minimize"),
  windowShow: () => call<void>("window_show"),
  quickHide: () => call<void>("quick_hide"),
  quickShow: () => call<void>("quick_show"),
  quickFit: (height: number) => call<void>("quick_fit", { height }),
  quickOpenMain: (tab?: string | null) => call<void>("quick_open_main", { tab: tab ?? null }),
  quickSetPinned: (pinned: boolean) => call<void>("quick_set_pinned", { pinned }),
  markNotificationsRead: () => call<void>("mark_notifications_read"),
  /** 首次运行收尾：只写「已完成引导」标记，不再抓取/保存原始设置 */
  firstRunFinish: () => call<void>("first_run_finish"),
  silentElevationStatus: () => call<SilentElevationStatus>("silent_elevation_status"),
  silentElevationInstall: () => call<SilentElevationStatus>("silent_elevation_install"),
  silentElevationUninstall: () => call<SilentElevationStatus>("silent_elevation_uninstall"),
};

export function errText(e: unknown): string {
  if (e instanceof ApiError) {
    return e.detail ? `[${e.code}] ${e.message}（${e.detail}）` : `[${e.code}] ${e.message}`;
  }
  return String(e);
}
