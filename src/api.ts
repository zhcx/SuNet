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

/** 系统代理当前是否由某个 Clash 实例（混合 / 规则 / SuNet GFWList PAC）联动接管 */
export interface ClashProxyLink {
  instance_id: string;
  instance_name: string;
  routing_mode: ClashRoutingMode;
  mode_label: string;
  endpoint: string;
  is_pac: boolean;
}

export function isSunetPacUrl(url: string | null | undefined): boolean {
  const u = (url ?? "").trim().toLowerCase();
  return u.startsWith("http://127.0.0.1:") && u.includes("/sunet-gfwlist.pac");
}

export interface SystemProxySummary {
  /** 是否处于真实生效状态（含 Clash GFWList PAC） */
  active: boolean;
  /** 是否由 Clash 联动接管 */
  byClash: boolean;
  /** 是否为外部/第三方 PAC */
  externalPac: boolean;
  /** 底栏短文本 */
  barText: string;
  /** hover 提示 */
  title: string;
  /** 样式状态 */
  tone: "on" | "warn" | "faint";
}

/** 统一描述当前系统代理归属与状态，供底栏、快捷小窗、方案总览与代理页共用 */
export function describeSystemProxy(
  st: ProxyState,
  link?: ClashProxyLink | null,
): SystemProxySummary {
  if (link) {
    const shortMode =
      link.routing_mode === "gfwlist_pac"
        ? "GFWList"
        : link.routing_mode === "rule_port"
          ? "规则"
          : "混合";
    return {
      active: true,
      byClash: true,
      externalPac: false,
      barText: link.is_pac
        ? `代理 Clash · ${shortMode}`
        : `代理 Clash · ${shortMode} ${link.endpoint}`,
      title: `由 Clash「${link.instance_name}」联动接管（${link.mode_label} → ${link.endpoint}）`,
      tone: "on",
    };
  }
  if (st.pac_present) {
    if (isSunetPacUrl(st.autoconfig_url)) {
      return {
        active: true,
        byClash: true,
        externalPac: false,
        barText: "代理 GFWList PAC",
        title: "SuNet GFWList 分流 PAC 接管中",
        tone: "on",
      };
    }
    return {
      active: false,
      byClash: false,
      externalPac: true,
      barText: "代理 外部 PAC 接管",
      title: st.autoconfig_url ? `外部 PAC：${st.autoconfig_url}` : "外部 PAC 接管中，手动代理不生效",
      tone: "warn",
    };
  }
  if (st.enable) {
    const endpoints = proxyEndpoints(st);
    const summary =
      endpoints.length === 1 && endpoints[0].addr.length <= 48
        ? `${endpoints[0].label} ${endpoints[0].addr}`
        : endpoints.map((e) => e.label).join(" / ") || "已开启";
    return {
      active: true,
      byClash: false,
      externalPac: false,
      barText: `代理 ${summary}`,
      title: endpoints.map((e) => `${e.label} ${e.addr}`).join("\n") || "系统代理已开启",
      tone: "on",
    };
  }
  return {
    active: false,
    byClash: false,
    externalPac: false,
    barText: "代理 关闭",
    title: "去代理页",
    tone: "faint",
  };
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
  /** macOS：常驻授权 helper 已安装（改网络配置不再弹授权框）；Windows 恒为 false */
  helper_installed: boolean;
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
  /** Clash 模块总开关是否已启用 */
  clash_module_enabled?: boolean;
  /** 快捷窗口 / 托盘是否应显示 Clash 相关信息（模块已启用且已有实例） */
  clash_enabled?: boolean;
  clash_has_instance?: boolean;
  clash_prev_proxy_label?: string | null;
  clash_proxy_link?: ClashProxyLink | null;
  clash_health?: ClashHealthSnapshot;
}

// ---------------- Clash / Mihomo（P0：NAS / 远端控制中心） ----------------

export type ClashMode = "rule" | "global" | "direct";

export interface ClashHealthSnapshot {
  instance_id?: string | null;
  instance_name?: string | null;
  /** unknown | online | offline | auth_error */
  status: string;
  mode?: string | null;
  version?: string | null;
  fail_count: number;
  last_checked_at?: string | null;
  message?: string | null;
  up_bytes_per_sec: number;
  down_bytes_per_sec: number;
}

export interface ClashVersion {
  version: string;
  meta: boolean;
  premium: boolean;
}

export interface ClashTraffic {
  up: number;
  down: number;
}

export interface ProxyNodeView {
  name: string;
  type: string;
  delay_ms?: number | null;
  timed_out: boolean;
  pinned: boolean;
  udp: boolean;
  history_ms?: number[];
}

export interface ProxyGroupView {
  name: string;
  type: string;
  now: string;
  pinned: boolean;
  nodes: ProxyNodeView[];
}

export type ClashRoutingMode = "mixed" | "rule_port" | "gfwlist_pac";

export interface ClashInstanceView {
  id: string;
  name: string;
  kind: "remote" | "local";
  host: string;
  mixed_port: number;
  http_port: number;
  socks_port: number;
  rule_port: number;
  routing_mode: ClashRoutingMode;
  controller_url: string;
  has_secret: boolean;
  allow_insecure_http_lan: boolean;
  sync_system_proxy: boolean;
  bypass: string;
  pinned_groups: string[];
  pinned_nodes: string[];
  is_active: boolean;
}

export interface SaveClashInstanceInput {
  id?: string;
  name: string;
  kind?: "remote" | "local";
  host: string;
  mixed_port?: number;
  http_port?: number;
  socks_port?: number;
  rule_port?: number;
  routing_mode?: ClashRoutingMode;
  controller_url: string;
  /** undefined = 保留旧 Secret；"" = 清除；非空 = 更新 */
  secret?: string | null;
  allow_insecure_http_lan?: boolean;
  sync_system_proxy?: boolean;
  bypass?: string;
  set_active?: boolean;
}

export interface ClashOverview {
  instance: ClashInstanceView;
  status: "online" | "offline" | "auth_error";
  version?: ClashVersion | null;
  mode: ClashMode;
  groups: ProxyGroupView[];
  up_bytes_per_sec: number;
  down_bytes_per_sec: number;
  message?: string | null;
  prev_proxy_label?: string | null;
}

export interface DiscoveredPort {
  port: number;
  role: string;
  ok: boolean;
  needs_secret: boolean;
  note: string;
}

export interface DiscoverResult {
  host: string;
  suggested_mixed_port: number;
  suggested_http_port: number;
  suggested_socks_port: number;
  suggested_controller_url?: string | null;
  controller_needs_secret: boolean;
  ports: DiscoveredPort[];
}

export interface DelayResult {
  name: string;
  delay_ms?: number | null;
  ok: boolean;
  message: string;
}

export interface BestNodeResult {
  group: string;
  selected: string;
  delay_ms: number;
}

export interface ClashProbeConfig {
  test_url: string;
  concurrency: number;
  timeout_ms: number;
  watch_interval_sec: number;
  fail_threshold: number;
  auto_fallback: string;
  auto_select_enabled: boolean;
  auto_select_interval_sec: number;
  auto_select_tolerance_ms: number;
}

export interface ClashRuleItem {
  type: string;
  payload: string;
  proxy: string;
}

export interface RuleMatchUncertain {
  index: number;
  type: string;
  payload: string;
  proxy: string;
  reason: string;
}

export interface RuleMatchPreview {
  query: string;
  normalized_host: string;
  is_ip: boolean;
  port?: number | null;
  process: string;
  matched: boolean;
  matched_index?: number | null;
  type: string;
  payload: string;
  target: string;
  uncertain: RuleMatchUncertain[];
  rule_total: number;
  elapsed_us: number;
}

export interface ClashConnectionItem {
  id: string;
  host: string;
  destination_ip: string;
  destination_port: string;
  network: string;
  process: string;
  rule: string;
  rule_payload: string;
  chains: string[];
  upload: number;
  download: number;
  start: string;
}

export interface ClashConnectionsSnapshot {
  upload_total: number;
  download_total: number;
  connections: ClashConnectionItem[];
}

export interface ClashLogLine {
  type: string;
  payload: string;
}

export interface TraceLayerView {
  layer: string;
  title: string;
  status: string;
  summary: string;
  detail?: string | null;
}

export interface TraceReport {
  domain: string;
  hosts_hit?: string | null;
  resolved_ips: string[];
  dns_latency_ms?: number | null;
  bypassed: boolean;
  matched_rule?: ClashRuleItem | null;
  policy_chain: string[];
  final_delay_ms?: number | null;
  layers: TraceLayerView[];
  suggestions: string[];
  available_groups: string[];
}

export interface ClashProxyRule {
  domain: string;
  target: string;
}

export interface ClashRulePackBinding {
  id: string;
  enabled: boolean;
  target: string;
}

export interface ClashCustomGroup {
  name: string;
  kind: "select" | "url-test" | "fallback" | "load-balance";
  filter: string;
  interval_sec: number;
  dialer_proxy: string;
}

export interface RulePackMeta {
  id: string;
  name: string;
  default_target: string;
  domain_count: number;
  sample: string[];
  note: string;
}

export interface ClashProviderItem {
  name: string;
  kind: "proxy" | "rule";
  vehicle_type: string;
  count: number;
  updated_at: string;
}

export interface ClashProvidersSnapshot {
  proxy_providers: ClashProviderItem[];
  rule_providers: ClashProviderItem[];
}

export interface ClashOverrides {
  direct_domains: string[];
  proxy_rules: ClashProxyRule[];
  rule_packs: ClashRulePackBinding[];
  custom_groups: ClashCustomGroup[];
  bypass_tailscale: boolean;
  bypass_private_ipv6: boolean;
  merge_yaml: string;
}

export interface OverridesView {
  overrides: ClashOverrides;
  rule_pack_catalog: RulePackMeta[];
  yaml_snippet: string;
  rule_count: number;
}

export interface ClashUserInfo {
  upload: number;
  download: number;
  total: number;
  expire: number;
}

export interface ClashSubscription {
  id: string;
  name: string;
  url: string;
  mirror: string;
  interval_hours: number;
  allow_insecure_http_lan: boolean;
  last_sync?: string | null;
  last_status: string;
  last_message?: string | null;
  userinfo?: ClashUserInfo | null;
  proxy_count: number;
  rule_count: number;
  warnings: string[];
}

export interface ClashSyncReport {
  subscription: ClashSubscription;
  ok: boolean;
  used_url: string;
  prev_proxy_count: number;
  prev_rule_count: number;
  message: string;
}

export interface SubSnapshotItem {
  id: string;
  file_name: string;
  bytes: number;
  created_at: string;
}

export interface CoreStatusView {
  installed: boolean;
  bundled: boolean;
  running: boolean;
  privileged_tun: boolean;
  binary_path: string;
  sha256: string;
  version: string;
  pid?: number | null;
  mixed_port: number;
  controller_port: number;
  auto_port_fallback: boolean;
  auto_start: boolean;
  active_subscription_id?: string | null;
  enable_tun: boolean;
  tun_stack: string;
  dns_leak_guard: boolean;
  enable_ipv6: boolean;
  allow_lan: boolean;
  sniffer_enabled: boolean;
  unified_delay: boolean;
  warnings: string[];
  message?: string | null;
}

export interface ClashCoreConfig {
  binary_path: string;
  expected_sha256: string;
  version: string;
  mixed_port: number;
  controller_port: number;
  auto_port_fallback: boolean;
  auto_start: boolean;
  active_subscription_id?: string | null;
  enable_tun: boolean;
  tun_stack: string;
  dns_leak_guard: boolean;
  enable_ipv6: boolean;
  allow_lan: boolean;
  sniffer_enabled: boolean;
  unified_delay: boolean;
}

export interface ClashSceneRule {
  id: string;
  name: string;
  enabled: boolean;
  trigger: "nas_offline" | "nas_online";
  action: "direct_system" | "switch_instance" | "apply_profile";
  target_id: string;
}

export interface GfwListConfig {
  enabled: boolean;
  url: string;
  mirror: string;
  allow_insecure_http_lan: boolean;
  target_group: string;
  inject_to_core: boolean;
  last_sync?: string | null;
  last_status: string;
  last_message?: string | null;
  proxy_count: number;
  whitelist_count: number;
}

export interface GfwListPreset {
  id: string;
  name: string;
  url: string;
  mirror: string;
  note: string;
}

export interface GfwListStatusView {
  config: GfwListConfig;
  presets: GfwListPreset[];
  cache_exists: boolean;
  sample_proxy: string[];
  sample_whitelist: string[];
}

export interface GfwListSyncReport {
  config: GfwListConfig;
  ok: boolean;
  used_url: string;
  proxy_count: number;
  whitelist_count: number;
  message: string;
}

export interface PacServerStatus {
  running: boolean;
  url?: string | null;
  target_endpoint: string;
  proxy_domain_count: number;
  whitelist_domain_count: number;
}

export interface GeoAssetItem {
  id: string;
  file_name: string;
  label: string;
  exists: boolean;
  size_bytes: number;
  updated_at?: string | null;
}

export interface CoreUpdateCheck {
  current_version: string;
  latest_version: string;
  has_update: boolean;
  asset_name: string;
  download_url: string;
  asset_size: number;
  expected_sha256?: string | null;
  message: string;
}

export interface GeoUpdateReport {
  ok: boolean;
  method: string;
  updated: string[];
  failed: string[];
  message: string;
  assets: GeoAssetItem[];
}

export interface CoreUpdateResult {
  ok: boolean;
  version: string;
  sha256: string;
  restarted: boolean;
  message: string;
}

export function formatBytes(bytes: number): string {
  if (!bytes || bytes < 1024) return `${Math.max(0, Math.round(bytes || 0))} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

export function formatBytesRate(bytes: number): string {
  return `${formatBytes(bytes)}/s`;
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

  // clash / mihomo（P0：NAS / 远端控制中心）
  clashListInstances: () => call<ClashInstanceView[]>("clash_list_instances"),
  clashSaveInstance: (input: SaveClashInstanceInput) =>
    call<ClashInstanceView>("clash_save_instance", { input }),
  clashDeleteInstance: (id: string) => call<void>("clash_delete_instance", { id }),
  clashActivateInstance: (id: string) =>
    call<ClashInstanceView>("clash_activate_instance", { id }),
  clashDiscover: (host: string) => call<DiscoverResult>("clash_discover", { host }),
  clashOverview: (instanceId?: string | null) =>
    call<ClashOverview>("clash_overview", { instanceId: instanceId ?? null }),
  clashSetMode: (mode: ClashMode, instanceId?: string | null) =>
    call<void>("clash_set_mode", { instanceId: instanceId ?? null, mode }),
  clashSelectProxy: (group: string, name: string, instanceId?: string | null) =>
    call<void>("clash_select_proxy", { instanceId: instanceId ?? null, group, name }),
  clashTestDelay: (name: string, instanceId?: string | null) =>
    call<DelayResult>("clash_test_delay", { instanceId: instanceId ?? null, name }),
  clashTestGroup: (group: string, instanceId?: string | null) =>
    call<DelayResult[]>("clash_test_group", { instanceId: instanceId ?? null, group }),
  clashTestNodes: (names: string[], instanceId?: string | null) =>
    call<DelayResult[]>("clash_test_nodes", { instanceId: instanceId ?? null, names }),
  clashMatchRule: (query: string, process?: string, instanceId?: string | null) =>
    call<RuleMatchPreview>("clash_match_rule", {
      instanceId: instanceId ?? null,
      query,
      process: process ?? null,
    }),
  clashSelectBest: (group: string, instanceId?: string | null) =>
    call<BestNodeResult>("clash_select_best", { instanceId: instanceId ?? null, group }),
  clashCloseConnections: (instanceId?: string | null) =>
    call<void>("clash_close_connections", { instanceId: instanceId ?? null }),
  clashCloseConnection: (id: string, instanceId?: string | null) =>
    call<void>("clash_close_connection", { instanceId: instanceId ?? null, id }),
  clashConnections: (instanceId?: string | null) =>
    call<ClashConnectionsSnapshot>("clash_connections", { instanceId: instanceId ?? null }),
  clashRules: (instanceId?: string | null) =>
    call<ClashRuleItem[]>("clash_rules", { instanceId: instanceId ?? null }),
  clashTraceDomain: (domain: string, instanceId?: string | null) =>
    call<TraceReport>("clash_trace_domain", { domain, instanceId: instanceId ?? null }),
  clashOverridesGet: () => call<OverridesView>("clash_overrides_get"),
  clashOverridesSave: (overrides: ClashOverrides, reloadCore = false) =>
    call<[OverridesView, boolean]>("clash_overrides_save", { overrides, reloadCore }),
  clashOverrideQuickAdd: (domain: string, target: string) =>
    call<OverridesView>("clash_override_quick_add", { domain, target }),
  clashProvidersList: (instanceId?: string | null) =>
    call<ClashProvidersSnapshot>("clash_providers_list", { instanceId: instanceId ?? null }),
  clashProviderUpdate: (kind: "proxy" | "rule", name: string, instanceId?: string | null) =>
    call<void>("clash_provider_update", { instanceId: instanceId ?? null, kind, name }),
  clashSetModuleEnabled: (enabled: boolean) =>
    call<boolean>("clash_set_module_enabled", { enabled }),
  clashBypassAdd: (domain: string) => call<ApplyReport>("clash_bypass_add", { domain }),
  clashStreamLogs: (enabled: boolean, level?: string) =>
    call<void>("clash_stream_logs", { enabled, level: level ?? "info" }),
  clashSubsList: () => call<ClashSubscription[]>("clash_subs_list"),
  clashSubsSave: (sub: ClashSubscription) => call<ClashSubscription>("clash_subs_save", { sub }),
  clashSubsDelete: (id: string) => call<void>("clash_subs_delete", { id }),
  clashSubsSync: (id: string) => call<ClashSyncReport>("clash_subs_sync", { id }),
  clashSubsSnapshots: (id: string) => call<SubSnapshotItem[]>("clash_subs_snapshots", { id }),
  clashSubsRestore: (id: string, snapId: string) =>
    call<ClashSubscription>("clash_subs_restore", { id, snapId }),
  clashCoreStatus: () => call<CoreStatusView>("clash_core_status"),
  clashCoreImport: (path: string) => call<CoreStatusView>("clash_core_import", { path }),
  clashCoreSaveConfig: (core: ClashCoreConfig) =>
    call<CoreStatusView>("clash_core_save_config", { core }),
  clashCoreStart: () => call<CoreStatusView>("clash_core_start"),
  clashCoreStop: () => call<CoreStatusView>("clash_core_stop"),
  clashGeoAssetsStatus: () => call<GeoAssetItem[]>("clash_geo_assets_status"),
  clashGeoUpdate: (targetId?: string | null) =>
    call<GeoUpdateReport>("clash_geo_update", { targetId: targetId ?? null }),
  clashCoreCheckUpdate: () => call<CoreUpdateCheck>("clash_core_check_update"),
  clashCoreOnlineUpdate: () => call<CoreUpdateResult>("clash_core_online_update"),
  clashSceneList: () => call<[ClashSceneRule[], boolean]>("clash_scene_list"),
  clashSceneSave: (rule: ClashSceneRule) => call<ClashSceneRule[]>("clash_scene_save", { rule }),
  clashSceneDelete: (id: string) => call<ClashSceneRule[]>("clash_scene_delete", { id }),
  clashSceneSetPaused: (paused: boolean) => call<boolean>("clash_scene_set_paused", { paused }),
  clashPinGroup: (group: string, instanceId?: string | null) =>
    call<string[]>("clash_pin_group", { instanceId: instanceId ?? null, group }),
  clashPinNode: (node: string, instanceId?: string | null) =>
    call<string[]>("clash_pin_node", { instanceId: instanceId ?? null, node }),
  clashGetProbeConfig: () => call<ClashProbeConfig>("clash_get_probe_config"),
  clashSaveProbeConfig: (probe: ClashProbeConfig) =>
    call<ClashProbeConfig>("clash_save_probe_config", { probe }),
  clashAutoSelectNow: (instanceId?: string | null) =>
    call<BestNodeResult | null>("clash_auto_select_now", { instanceId: instanceId ?? null }),
  clashSyncSystemProxy: (enable: boolean, instanceId?: string | null) =>
    call<ApplyReport>("clash_sync_system_proxy", { instanceId: instanceId ?? null, enable }),
  clashRestorePrevProxy: () => call<ApplyReport>("clash_restore_prev_proxy"),
  clashSetRoutingMode: (mode: ClashRoutingMode, instanceId?: string | null) =>
    call<ApplyReport>("clash_set_routing_mode", { instanceId: instanceId ?? null, mode }),
  clashGfwlistStatus: () => call<GfwListStatusView>("clash_gfwlist_status"),
  clashGfwlistSave: (config: GfwListConfig) => call<GfwListConfig>("clash_gfwlist_save", { config }),
  clashGfwlistSync: () => call<GfwListSyncReport>("clash_gfwlist_sync"),
  clashGfwlistExportYaml: () => call<string>("clash_gfwlist_export_yaml"),
  clashPacStatus: () => call<PacServerStatus>("clash_pac_status"),
  clashStreamTraffic: (enabled: boolean) =>
    call<void>("clash_stream_traffic", { enabled }),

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
    return e.detail ? `${e.message}（${e.detail}）` : e.message;
  }
  return String(e);
}
