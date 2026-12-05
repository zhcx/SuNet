"""Windows 后端：PowerShell / netsh / 注册表。

约定与另两个平台一致。Windows 的 DNS 按"接口索引"生效，
所以先定位默认路由所在接口，再对该接口读写。
"""

from __future__ import annotations

import fnmatch
import json

from netopt_core import dns_probe, dns_probe_many, finding, op, run, section, status_from

PS = ["powershell", "-NoProfile", "-NonInteractive", "-Command"]
PROXY_KEY = r"HKCU:\Software\Microsoft\Windows\CurrentVersion\Internet Settings"

# PowerShell 5.1 的 stdout 编码跟随控制台代码页（中文系统是 GBK），
# 而 SuNet 按 UTF-8 解码；界面拿到的是 "以太网" 这类中文，一旦编码对不上
# 整个 JSON 解析就失败。显式切成 UTF-8，不依赖用户控制台的代码页。
PS_UTF8 = "[Console]::OutputEncoding=[Text.Encoding]::UTF8; "

# 改完 WinINET 设置后必须通知系统（InternetSetOption 39 / 37），否则 Chromium
# 等应用会继续用启动时缓存的那份配置，表现为"改了没生效"。
# Add-Type 在受限环境可能编译失败，所以整段 try/catch：通知失败不影响设置本身。
_NOTIFY = (
    "$sig='[DllImport(\"wininet.dll\",SetLastError=true)] public static extern "
    "bool InternetSetOption(IntPtr h,int o,IntPtr b,int l);';"
    "try{Add-Type -MemberDefinition $sig -Name WinInet -Namespace Native;"
    "[void][Native.WinInet]::InternetSetOption([IntPtr]::Zero,39,[IntPtr]::Zero,0);"
    "[void][Native.WinInet]::InternetSetOption([IntPtr]::Zero,37,[IntPtr]::Zero,0)}catch{}"
)


def _ps_quote(value):
    """PowerShell 单引号字符串转义：单引号写两遍。"""
    return str(value).replace("'", "''")


def _bypassed(patterns, item):
    """绕过列表是否已覆盖该地址。

    Windows 的 ProxyOverride 支持通配（默认配置就是 `localhost;127.*;<local>`）：
    按字符串相等判断会把 `127.*` 误报成"缺少 127.0.0.1"，于是每次一键优化都
    白弹一次 UAC 去加一条重复项。
    """
    return any(fnmatch.fnmatch(item, p) for p in patterns)


def _as_bool(value):
    """Get-NetFirewallProfile 的 Enabled 在 PowerShell 5.1 的 JSON 里是 1/0。"""
    if isinstance(value, bool):
        return value
    if isinstance(value, (int, float)):
        return value != 0
    return str(value).strip().lower() in ("true", "1", "on", "enabled")


def _override_argv(values):
    """写 ProxyOverride 的 argv（同时发 WinINET 设置变更通知）。"""
    script = "Set-ItemProperty '%s' -Name ProxyOverride -Value '%s';%s" % (
        PROXY_KEY, _ps_quote(";".join(values)), _NOTIFY)
    return PS + [script]


class Backend:
    id = "windows"
    # capabilities 用：stub 仍保留（能给出一句具体原因），但不算"已实现"
    UNIMPLEMENTED = ("ipv6", "power")

    def __init__(self, config=None, runner=None):
        self.config = config or {}
        self.runner = runner or run
        self.route_info = self._default_routes()
        self.iface = self.route_info.get("selected")

    # ------------------------------------------------------------ 辅助
    def _ps(self, script, timeout=20):
        return self.runner(PS + [PS_UTF8 + script], timeout=timeout)

    def _default_iface(self):
        """兼容旧调用方；返回本次巡检已选出的接口。"""
        return self.route_info.get("selected")

    @staticmethod
    def _route_key(route):
        def number(key, default=0):
            try:
                return int(route.get(key, default))
            except (TypeError, ValueError):
                return default
        # 管理距离优先，其后是路由/接口度量之和；完全相同的度量以索引等
        # 字段排序，避免依赖 Get-NetRoute 的枚举顺序。
        route_metric = number("RouteMetric")
        interface_metric = number("InterfaceMetric")
        return (number("AdministrativeDistance"), number("AdminDistance"),
                route_metric + interface_metric, route_metric, interface_metric,
                number("InterfaceIndex"), str(route.get("DestinationPrefix", "")),
                str(route.get("NextHop", "")))

    def _default_routes(self):
        script = (
            "$r = @(Get-NetRoute -DestinationPrefix @('0.0.0.0/0','::/0') -ErrorAction Stop | "
            "Where-Object { $_.State -eq 'Alive' } | Select-Object State,DestinationPrefix,NextHop,"
            "InterfaceIndex,InterfaceAlias,RouteMetric,InterfaceMetric,PolicyStore,"
            "@{Name='AdministrativeDistance';Expression={if ($null -ne $_.AdministrativeDistance)"
            "{$_.AdministrativeDistance} elseif ($null -ne $_.AdminDistance) {$_.AdminDistance} else {0}}}; "
            "ConvertTo-Json -InputObject $r -Compress"
        )
        rc, out, err = self.runner(PS + [PS_UTF8 + script], timeout=20)
        routes = []
        if rc != 0:
            return {"diagnostic": "route_query_failed", "routes": [], "selected": None,
                    "error": err or rc}
        if out:
            try:
                decoded = json.loads(out)
                candidates = decoded if isinstance(decoded, list) else [decoded]
                for route in candidates:
                    if not isinstance(route, dict) or route.get("DestinationPrefix") not in ("0.0.0.0/0", "::/0"):
                        continue
                    if route.get("State") not in (None, "Alive"):
                        continue
                    routes.append(route)
            except ValueError:
                return {"diagnostic": "route_query_failed", "routes": [], "selected": None,
                        "error": "默认路由 JSON 解析失败"}
        # PowerShell 对空数组可能不输出任何文本；rc=0 + 空 stdout 是无路由。

        selected = None
        if routes:
            winner = min(routes, key=self._route_key)
            selected = {"alias": winner.get("InterfaceAlias"), "index": winner.get("InterfaceIndex"),
                        "gw": winner.get("NextHop"),
                        "address_family": "IPv6" if winner.get("DestinationPrefix") == "::/0" else "IPv4",
                        "administrative_distance": winner.get("AdministrativeDistance", 0),
                        "route_metric": winner.get("RouteMetric", 0)}
        families = {r["DestinationPrefix"] for r in routes}
        if not routes:
            diagnostic = "no_default_route"
        elif len(routes) == 1 and families == {"0.0.0.0/0"}:
            diagnostic = "ipv4_only"
        elif len(routes) == 1 and families == {"::/0"}:
            diagnostic = "ipv6_only"
        elif len(routes) == 2 and len(families) == 2 and len({r.get("InterfaceIndex") for r in routes}) == 1:
            diagnostic = "dual_stack"
        else:
            diagnostic = "multiple_default_routes"
        return {"diagnostic": diagnostic, "route_count": len(routes),
                "routes": routes, "selected": selected}

    def _dns_servers(self):
        if not self.iface:
            return []
        family = self.iface.get("address_family", "IPv4")
        script = ("(Get-DnsClientServerAddress -InterfaceIndex %d -AddressFamily %s)"
                  ".ServerAddresses -join ','") % (self.iface["index"], family)
        rc, out, _ = self._ps(script)
        if rc != 0 or not out:
            return []
        return [s for s in out.split(",") if s.strip()]

    # ------------------------------------------------------------ DNS
    def audit_dns(self):
        route = self.route_info.get("selected")
        diagnostic = self.route_info.get("diagnostic", "no_default_route")
        if not self.iface:
            reason = {"no_default_route": "未找到 IPv4 或 IPv6 默认路由",
                      "route_query_failed": "读取默认路由失败"}.get(diagnostic, "无法确定默认路由接口")
            return section("dns", supported=False, reason=reason,
                           current={"route": self.route_info},
                           findings=[finding("route." + diagnostic, "fail", reason)])
        servers = self._dns_servers()
        source = "manual" if servers else "dhcp"

        measured, findings = [], []
        route_messages = {
            "ipv4_only": "仅有 IPv4 默认路由，已选择接口 %d" % self.iface["index"],
            "ipv6_only": "仅有 IPv6 默认路由，已选择接口 %d" % self.iface["index"],
            "dual_stack": "IPv4/IPv6 默认路由位于同一接口 %d" % self.iface["index"],
            "multiple_default_routes": "存在多条默认路由，按管理距离和度量选择接口 %d，请检查 VPN/多网卡"
                                       % self.iface["index"],
        }
        findings.append(finding("route." + diagnostic,
                                "warn" if diagnostic == "multiple_default_routes" else "info",
                                route_messages.get(diagnostic, diagnostic)))
        measured = dns_probe_many(servers[:4])
        for m in measured:
            srv, alive, rtt, detail = m["server"], m["alive"], m["rtt_ms"], m["detail"]
            if not alive:
                findings.append(finding("dns.unreachable", "fail",
                                        "%s 无响应（%s）" % (srv, detail), server=srv))
            elif rtt and rtt > 150:
                findings.append(finding("dns.slow", "warn",
                                        "%s 响应 %.0fms，偏慢" % (srv, rtt), server=srv))

        reachable = [m["server"] for m in measured if m["alive"]]
        dead = [m["server"] for m in measured if not m["alive"]]
        target = self.config.get("dns") or (reachable if dead and reachable else None)

        plan = []
        if target and target != servers:
            arr = ",".join("'%s'" % t for t in target)
            index = self.iface["index"]
            command = "Set-DnsClientServerAddress -InterfaceIndex %d -ServerAddresses @(%s)" % (index, arr)
            if servers:
                undo_arr = ",".join("'%s'" % s for s in servers)
                undo = ("Set-DnsClientServerAddress -InterfaceIndex %d -ServerAddresses @(%s)"
                        % (index, undo_arr))
            else:
                undo = "Set-DnsClientServerAddress -InterfaceIndex %d -ResetServerAddresses" % index
            plan.append(op("设置接口 %d 的 DNS 为 %s" % (index, ", ".join(target)),
                           PS + [command], undo=PS + [undo]))
        elif dead and not reachable and not target:
            findings.append(finding("dns.no_fallback", "warn", "全部解析器失效且未提供替代，可用 --dns 指定"))
        if len(servers) == 1:
            findings.append(finding("dns.single", "warn", "只有一台解析器，故障时无备份"))

        status = status_from(findings)
        return section("dns", status=status, current={
            "servers": servers, "source": source, "interface": route,
            "route": self.route_info, "measured": measured,
        }, recommended={"servers": target or reachable}, findings=findings, plan=plan)

    def restore_dns(self, data):
        iface = data.get("interface") or self.iface
        if not iface:
            return []
        index = iface["index"]
        servers = data.get("servers") or []
        if not servers:
            return [op("恢复为自动获取 DNS",
                       PS + ["Set-DnsClientServerAddress -InterfaceIndex %d -ResetServerAddresses"
                             % index])]
        arr = ",".join("'%s'" % s for s in servers)
        return [op("恢复 DNS 为 %s" % ", ".join(servers),
                   PS + ["Set-DnsClientServerAddress -InterfaceIndex %d -ServerAddresses @(%s)"
                         % (index, arr)])]

    # ------------------------------------------------------------ 代理
    def audit_proxy(self):
        script = ("$k = Get-ItemProperty '%s'; "
                  "[pscustomobject]@{ enable=$k.ProxyEnable; server=$k.ProxyServer; "
                  "override=$k.ProxyOverride } | ConvertTo-Json -Compress") % PROXY_KEY
        rc, out, _ = self._ps(script)
        if rc != 0 or not out.startswith("{"):
            return section("proxy", supported=False, reason="读取 WinINET 代理设置失败")
        try:
            data = json.loads(out)
        except ValueError:
            return section("proxy", supported=False, reason="解析代理设置失败")

        enabled = bool(data.get("enable"))
        server = (data.get("server") or "").strip()
        override = [x for x in (data.get("override") or "").split(";") if x]
        findings, plan = [], []

        want = ["localhost", "127.0.0.1", "<local>"]
        missing = [w for w in want if not _bypassed(override, w)]
        if enabled and missing:
            findings.append(finding("proxy.bypass_incomplete", "warn",
                                    "绕过列表缺少 %s" % ", ".join(missing), missing=missing))
            merged = override + missing
            # HKCU 是当前用户自己的注册表，不需要管理员权限
            plan.append(op("补全代理绕过列表", _override_argv(merged), needs_admin=False,
                           undo=_override_argv(override)))
        if not enabled:
            findings.append(finding("proxy.disabled", "info", "WinINET 代理未启用"))

        status = status_from(findings)
        return section("proxy", status=status, current={
            "enabled": enabled, "server": server, "bypass": override,
        }, recommended={"bypass": want}, findings=findings, plan=plan)

    def restore_proxy(self, data):
        override = data.get("bypass") or []
        return [op("恢复代理绕过列表", _override_argv(override), needs_admin=False)]

    # ------------------------------------------------------------ 防火墙
    def audit_firewall(self):
        # 不用 netsh 的文本输出：它是本地化的（中文系统输出「状态 启用」），
        # 而且中文按 OEM 代码页写管道。Get-NetFirewallProfile 直接给布尔值。
        rc, out, _ = self._ps(
            "ConvertTo-Json -InputObject @(Get-NetFirewallProfile | "
            "Select-Object Name, Enabled) -Compress")
        if rc != 0 or not out.startswith("["):
            return section("firewall", supported=False, reason="读取防火墙状态失败")
        try:
            profiles = json.loads(out)
        except ValueError:
            return section("firewall", supported=False, reason="解析防火墙状态失败")
        if isinstance(profiles, dict):
            profiles = [profiles]
        states = [(p.get("Name"), _as_bool(p.get("Enabled")))
                  for p in profiles if isinstance(p, dict) and p.get("Name")]
        if not states:
            return section("firewall", supported=False, reason="读取防火墙状态失败")
        enabled = all(state for _, state in states)
        findings, plan = [], []
        for name, state in states:
            if not state:
                findings.append(finding("firewall.disabled", "warn",
                                        "防火墙配置文件 %s 处于关闭状态" % name,
                                        profile=name))
                # 逐 profile 修改与回退，不能把原本开启的 profile 一并关掉。
                plan.append(op("启用防火墙配置文件 %s" % name,
                               ["netsh", "advfirewall", "set", "profile", name, "state", "on"],
                               undo=["netsh", "advfirewall", "set", "profile", name,
                                     "state", "off"]))
        return section("firewall", status=status_from(findings),
                       current={"enabled": enabled,
                                "profiles": [{"name": name, "enabled": state}
                                             for name, state in states]},
                       findings=findings, plan=plan)

    def restore_firewall(self, data):
        ops = []
        profiles = data.get("profiles") or []
        if isinstance(profiles, dict):
            profiles = [{"name": name, "enabled": state}
                        for name, state in profiles.items()]
        for profile in profiles:
            name = profile.get("name")
            if not name:
                continue
            state = "on" if _as_bool(profile.get("enabled")) else "off"
            ops.append(op("恢复防火墙配置文件 %s 为 %s" % (name, state),
                          ["netsh", "advfirewall", "set", "profile", name, "state", state],
                          restorable=False))
        return ops

    # ------------------------------------------------------------ 未实现项
    def audit_ipv6(self):
        return section("ipv6", supported=False,
                       reason="Windows 逐接口 IPv6 地址管理与探测尚未实现")

    def audit_power(self):
        return section("power", supported=False,
                       reason="Windows 的待机策略与网络唤醒不通过该工具调整")
