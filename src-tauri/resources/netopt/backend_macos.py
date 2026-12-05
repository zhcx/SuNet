"""macOS 后端：networksetup / scutil / ifconfig / socketfilterfw / pmset。

只负责"读状态、出计划、给回退命令"，不直接执行——执行统一在 core。
"""

from __future__ import annotations

import re

from netopt_core import dns_probe, dns_probe_many, finding, log, op, run, section, status_from


class Backend:
    id = "macos"
    PROTOCOLS = {
        "http": ("-getwebproxy", "-setwebproxy", "-setwebproxystate"),
        "https": ("-getsecurewebproxy", "-setsecurewebproxy", "-setsecurewebproxystate"),
        "socks": ("-getsocksfirewallproxy", "-setsocksfirewallproxy", "-setsocksfirewallproxystate"),
    }
    BYPASS_BASE = ["localhost", "127.0.0.1", "*.local", "169.254.0.0/16"]

    def __init__(self, config=None, runner=None):
        self.config = config or {}
        self.runner = runner or run
        self.services = self._active_services()
        self.device = self._primary_device()
        self.service = self._service_for(self.device) if self.device else None
        if not self.service:
            self.service = next((s["name"] for s in self.services if s.get("device")), None)
        self.gateway = self.config.get("gateway") or self._gateway()

    # ------------------------------------------------------------ 探测辅助
    def _primary_device(self):
        rc, out, _ = self._sh(["route", "-n", "get", "default"])
        for line in out.splitlines():
            if line.strip().startswith("interface:"):
                return line.split(":", 1)[1].strip()
        return None

    def _gateway(self):
        rc, out, _ = self._sh(["route", "-n", "get", "default"])
        for line in out.splitlines():
            if line.strip().startswith("gateway:"):
                return line.split(":", 1)[1].strip()
        return None

    def _active_services(self):
        """按网络服务顺序读取所有未禁用服务及其设备。"""
        _, order, _ = self._sh(["networksetup", "-listnetworkserviceorder"])
        _, listed, _ = self._sh(["networksetup", "-listallnetworkservices"])
        disabled = {line.strip()[1:].strip() for line in listed.splitlines()
                    if line.strip().startswith("*")}
        ordered, devices = [], {}
        current = None
        for line in order.splitlines():
            line = line.strip()
            match = re.match(r"^\(\d+\)\s*(.+?)(?:\s+\(Hardware Port:.*)?$", line)
            if match:
                current = match.group(1).strip()
                ordered.append(current)
                if "Device:" in line:
                    value = line.split("Device:", 1)[1].rstrip(")").strip()
                    devices[current] = [v.strip() for v in value.split(",") if v.strip()]
            elif current and "Device:" in line:
                value = line.split("Device:", 1)[1].rstrip(")").strip()
                devices[current] = [v.strip() for v in value.split(",") if v.strip()]
        for line in listed.splitlines():
            name = line.strip()
            if name and not name.startswith("*") and not name.lower().startswith("an asterisk"):
                if name not in ordered and name not in disabled:
                    ordered.append(name)
        return [{"name": name, "device": (devices.get(name) or [None])[0]}
                for name in ordered if name not in disabled]

    def _service_for(self, device):
        return next((s["name"] for s in self.services if device in (s.get("device"),)), None)

    def _sh(self, argv, timeout=15):
        return self.runner(argv, timeout=timeout)

    # ------------------------------------------------------------ DNS
    def _dns_servers(self):
        rc, out, _ = self._sh(["networksetup", "-getdnsservers", self.service])
        if "aren't any" in out.lower():
            return [], "dhcp"
        return [l.strip() for l in out.splitlines() if l.strip()], "manual"

    def audit_dns(self):
        if not self.service:
            return section("dns", supported=False, reason="未找到活动网络服务")
        servers, source = self._dns_servers()
        findings, measured = [], []

        measured = dns_probe_many(servers[:4])
        for m in measured:
            srv, alive, rtt, detail = m["server"], m["alive"], m["rtt_ms"], m["detail"]
            if not alive:
                findings.append(finding(
                    "dns.unreachable", "fail",
                    "%s 无响应（%s），解析会在这里空等超时" % (srv, detail), server=srv))
            elif rtt and rtt > 150:
                findings.append(finding(
                    "dns.slow", "warn",
                    "%s 响应 %.0fms，偏慢" % (srv, rtt)))

        reachable = [m["server"] for m in measured if m["alive"]]
        dead = [m["server"] for m in measured if not m["alive"]]

        if not servers:
            findings.append(finding("dns.none", "warn", "由 DHCP/路由通告下发解析器，本机未显式配置"))
        elif len(servers) == 1:
            findings.append(finding("dns.single", "warn", "只有一台解析器，故障时无备份"))
        if dead and not reachable:
            findings.append(finding("dns.all_down", "fail", "所有解析器均无响应"))

        target = self.config.get("dns")
        if target is None:
            target = reachable if (dead and reachable) else None

        plan = []
        if target and target != servers:
            plan.append(op(
                "为 %s 设置 DNS 为 %s" % (self.service, ", ".join(target)),
                ["networksetup", "-setdnsservers", self.service] + list(target),
                undo=["networksetup", "-setdnsservers", self.service] + (servers or ["Empty"]),
            ))
        elif not reachable and not dead:
            pass
        elif dead and not reachable and not target:
            findings.append(finding(
                "dns.no_fallback", "warn",
                "全部解析器失效且未提供替代，可用 --dns 指定"))

        status = status_from(findings)
        return section("dns", status=status, current={
            "service": self.service, "device": self.device,
            "servers": servers, "source": source, "measured": measured,
        }, recommended={"servers": target or reachable}, findings=findings, plan=plan)

    def restore_dns(self, data):
        service = data.get("service") or self.service
        servers = data.get("servers") or []
        if not servers:
            return [op("清空 DNS（回到 DHCP）",
                       ["networksetup", "-setdnsservers", service, "Empty"])]
        return [op("恢复 DNS 为 %s" % ", ".join(servers),
                   ["networksetup", "-setdnsservers", service] + list(servers))]

    # ------------------------------------------------------------ IPv6
    def _global_v6(self):
        rc, out, _ = self._sh(["ifconfig", self.device])
        addresses = []
        for address, prefixlen in re.findall(
                r"inet6\s+([0-9a-fA-F:.]+)(?:\s+prefixlen\s+(\d+))?", out):
            if address.lower().startswith("fe80") or address == "::1":
                continue
            addresses.append({"device": self.device, "address": address,
                              "prefixlen": int(prefixlen) if prefixlen else None})
        return addresses

    def audit_ipv6(self):
        if not self.device:
            return section("ipv6", supported=False, reason="未找到活动网卡")
        addrs = self._global_v6()
        if not addrs:
            return section("ipv6", status="warn", current={"device": self.device, "addresses": []},
                           findings=[finding("ipv6.none", "warn", "未获取到全局 IPv6 地址")])

        prefixes = {}
        for entry in addrs:
            address = entry["address"]
            prefixes.setdefault(":".join(address.split(":")[:4]), []).append(entry)

        target = self.config.get("ipv6_probe", "2606:4700:4700::1111")
        state, findings, plan = {}, [], []
        for pfx, group in prefixes.items():
            alive = False
            for entry in group[:2]:
                address = entry["address"]
                rc, out, _ = self._sh(["ping6", "-c", "1", "-S", address, target], timeout=4)
                if rc == 0 and "1 packets received" in out:
                    alive = True
                    break
            state[pfx] = {"addresses": group, "reachable": alive}

        dead = [p for p, v in state.items() if not v["reachable"]]
        alive_cnt = len(state) - len(dead)

        if alive_cnt == 0:
            findings.append(finding(
                "ipv6.all_unreachable", "fail",
                "所有 IPv6 前缀均不可达，判定为出口故障，不建议删地址"))
        elif dead:
            for p in dead:
                findings.append(finding(
                    "ipv6.stale_prefix", "warn",
                    "前缀 %s::/64 已失效但仍挂着地址，应用选中它必然失败" % p, prefix=p))
                for entry in state[p]["addresses"]:
                    complete = (entry.get("device") and entry.get("address")
                                and isinstance(entry.get("prefixlen"), int))
                    undo = (["ifconfig", entry["device"], "inet6", entry["address"],
                             "prefixlen", str(entry["prefixlen"])] if complete else None)
                    plan.append(op("删除失效地址 %s" % entry["address"],
                                   ["ifconfig", self.device, "inet6", entry["address"], "delete"],
                                   undo=undo))

        status = "fail" if alive_cnt == 0 else ("warn" if dead else "ok")
        return section("ipv6", status=status, current={
            "device": self.device, "addresses": addrs, "prefixes": state, "probe_target": target,
        }, findings=findings, plan=plan)

    def restore_ipv6(self, data):
        ops = []
        for entry in data.get("addresses") or []:
            if not isinstance(entry, dict):
                continue
            device, address, prefixlen = (entry.get("device"), entry.get("address"),
                                          entry.get("prefixlen"))
            if not device or not address or not isinstance(prefixlen, int):
                log("IPv6 快照缺少 device/address/prefixlen，跳过不可恢复项：%r" % entry)
                continue
            ops.append(op("恢复 IPv6 地址 %s" % address,
                          ["ifconfig", device, "inet6", address, "prefixlen", str(prefixlen)]))
        return ops

    # ------------------------------------------------------------ 代理
    @staticmethod
    def _fields(out):
        fields = {}
        for line in out.splitlines():
            if ":" in line:
                key, value = line.split(":", 1)
                fields[key.strip().lower()] = value.strip()
        return fields

    @staticmethod
    def _enabled(value):
        return str(value or "").strip().lower() in ("1", "yes", "true", "on")

    def _proxy_state(self, service):
        state = {"service": service}
        for protocol, (getter, _setter, _state) in self.PROTOCOLS.items():
            rc, out, err = self._sh(["networksetup", getter, service])
            fields = self._fields(out)
            try:
                port = int(fields.get("port") or 0) or None
            except ValueError:
                port = None
            state.update({
                protocol + "_enabled": self._enabled(fields.get("enabled")),
                protocol + "_host": fields.get("server") or None,
                protocol + "_port": port,
            })
            if rc != 0:
                state.setdefault("errors", []).append("%s: %s" % (protocol, err or rc))
        rc, out, err = self._sh(["networksetup", "-getautoproxyurl", service])
        fields = self._fields(out)
        state.update({"pac_url": fields.get("url") or None,
                      "pac_enabled": self._enabled(fields.get("enabled"))})
        if rc != 0:
            state.setdefault("errors", []).append("PAC: %s" % (err or rc))
        rc, out, err = self._sh(["networksetup", "-getproxyautodiscovery", service])
        state["wpad_enabled"] = self._enabled(self._fields(out).get("enabled"))
        if rc != 0:
            state.setdefault("errors", []).append("WPAD: %s" % (err or rc))
        rc, out, err = self._sh(["networksetup", "-getproxybypassdomains", service])
        state["bypass"] = ([] if "aren't any" in out.lower()
                           else [line.strip() for line in out.splitlines() if line.strip()])
        if rc != 0:
            state.setdefault("errors", []).append("bypass: %s" % (err or rc))
        return state

    def _bypass(self):
        if not self.service:
            return []
        return self._proxy_state(self.service)["bypass"]

    @staticmethod
    def _repair_bypass(bypass):
        # networksetup 不接受 169.254/16；使用完整 CIDR 网络地址。
        return ["169.254.0.0/16" if token.strip() == "169.254/16" else token
                for token in bypass]

    def audit_proxy(self):
        if not self.services:
            return section("proxy", supported=False, reason="未找到活动网络服务")
        states = [self._proxy_state(service["name"]) for service in self.services]
        findings, plan = [], []
        for state in states:
            service = state["service"]
            for error in state.get("errors", []):
                findings.append(finding("proxy.read_error", "fail",
                                        "%s 读取代理失败：%s" % (service, error), service=service))
            manual = any(state[p + "_enabled"] for p in self.PROTOCOLS)
            automatic = state["pac_enabled"] or state["wpad_enabled"]
            if manual and automatic:
                findings.append(finding("proxy.auto_conflict", "warn",
                                        "%s 同时启用手动代理和 PAC/WPAD" % service, service=service))
            bypass = self._repair_bypass(state["bypass"])
            want = list(self.BYPASS_BASE)
            if self.gateway:
                want.append(self.gateway)
            for protocol in self.PROTOCOLS:
                if state.get(protocol + "_host"):
                    want.append(state[protocol + "_host"])
            missing = [token for token in want if token not in bypass]
            invalid = "169.254/16" in state["bypass"]
            if missing or invalid:
                merged = bypass + [token for token in missing if token not in bypass]
                if manual or invalid:
                    findings.append(finding(
                        "proxy.bypass_incomplete", "warn",
                        "%s 绕过列表缺少 %s" % (service, ", ".join(missing or ["有效链路本地 CIDR"])),
                        service=service, missing=missing))
                    plan.append(op("为 %s 补全代理绕过列表" % service,
                                   ["networksetup", "-setproxybypassdomains", service] + merged,
                                   undo=["networksetup", "-setproxybypassdomains", service]
                                        + (self._repair_bypass(state["bypass"]) or ["Empty"])))
        all_direct = (not any(state.get("errors") for state in states)
                      and not any(any(s[p + "_enabled"] for p in self.PROTOCOLS)
                                  or s["pac_enabled"] or s["wpad_enabled"] for s in states))
        if all_direct:
            findings.append(finding("proxy.disabled", "info", "所有活动服务均未启用手动代理、PAC 或 WPAD，全部直连"))

        # 保留旧的汇总键，同时提供逐服务完整状态供快照和界面使用。
        current = {"services": states, "service_count": len(states), "all_direct": all_direct}
        for protocol in self.PROTOCOLS:
            enabled = [s for s in states if s[protocol + "_enabled"]]
            selected = (enabled or states)[0]
            current.update({protocol + "_enabled": bool(enabled),
                            protocol + "_host": selected.get(protocol + "_host"),
                            protocol + "_port": selected.get(protocol + "_port")})
        primary = next((s for s in states if s["service"] == self.service), states[0])
        current.update({"pac_url": primary["pac_url"], "pac_enabled": any(s["pac_enabled"] for s in states),
                        "wpad_enabled": any(s["wpad_enabled"] for s in states),
                        "bypass": primary["bypass"]})
        recommended = {"bypass": self.BYPASS_BASE + ([self.gateway] if self.gateway else [])}
        return section("proxy", status=status_from(findings), current=current,
                       recommended=recommended, findings=findings, plan=plan)

    def _restore_protocol(self, service, state, protocol):
        _getter, setter, state_setter = self.PROTOCOLS[protocol]
        enabled = bool(state.get(protocol + "_enabled"))
        host, port = state.get(protocol + "_host"), state.get(protocol + "_port")
        ops = []
        if host and port:
            ops.append(op("恢复 %s %s 代理地址" % (service, protocol.upper()),
                          ["networksetup", setter, service, host, str(port)]))
        elif enabled:
            log("%s %s 代理已启用但快照缺少完整地址，无法自动恢复" % (service, protocol))
        if not enabled or (host and port):
            value = "on" if enabled else "off"
            ops.append(op("恢复 %s %s 代理开关为 %s" % (service, protocol.upper(), value),
                          ["networksetup", state_setter, service, value]))
        return ops

    def restore_proxy(self, data):
        states = data.get("services")
        if states is None:
            states = [{"service": data.get("service") or self.service, **data}]
        ops = []
        for state in states:
            service = state.get("service") or self.service
            if not service:
                continue
            for protocol in self.PROTOCOLS:
                ops.extend(self._restore_protocol(service, state, protocol))
            if state.get("pac_url"):
                ops.append(op("恢复 %s PAC URL" % service,
                              ["networksetup", "-setautoproxyurl", service, state["pac_url"]]))
            if state.get("pac_enabled") and not state.get("pac_url"):
                log("%s PAC 已启用但快照缺少 URL，无法自动恢复" % service)
            elif "pac_enabled" in state:
                value = "1" if state["pac_enabled"] else "0"
                ops.append(op("恢复 %s PAC 开关为 %s" % (service, value),
                              ["networksetup", "-setautoproxyurlenable", service, value]))
            if "wpad_enabled" in state:
                value = "on" if state["wpad_enabled"] else "off"
                ops.append(op("恢复 %s WPAD 开关为 %s" % (service, value),
                              ["networksetup", "-setproxyautodiscovery", service, value]))
            if "bypass" in state:
                ops.append(op("恢复 %s 代理绕过列表" % service,
                              ["networksetup", "-setproxybypassdomains", service]
                                  + (self._repair_bypass(state["bypass"]) or ["Empty"])))
        return ops

    # ------------------------------------------------------------ 防火墙
    def audit_firewall(self):
        binary = "/usr/libexec/ApplicationFirewall/socketfilterfw"
        rc, out, _ = self._sh([binary, "--getglobalstate"])
        enabled = "enabled" in out
        rc2, out2, _ = self._sh([binary, "--getstealthmode"])
        stealth = "on" in out2.lower()
        findings, plan = [], []
        if not enabled:
            findings.append(finding("firewall.disabled", "warn", "应用层防火墙未启用"))
            plan.append(op("启用防火墙", [binary, "--setglobalstate", "on"],
                           undo=[binary, "--setglobalstate", "off"]))
        if not stealth:
            findings.append(finding("firewall.stealth_off", "info", "隐身模式未开启"))
            plan.append(op("开启隐身模式", [binary, "--setstealthmode", "on"],
                           undo=[binary, "--setstealthmode", "off"]))
        status = status_from(findings)
        return section("firewall", status=status, current={"enabled": enabled, "stealth": stealth},
                       findings=findings, plan=plan)

    def restore_firewall(self, data):
        binary = "/usr/libexec/ApplicationFirewall/socketfilterfw"
        state = "on" if data.get("enabled") else "off"
        ops = [op("恢复防火墙状态为 %s" % state, [binary, "--setglobalstate", state])]
        if "stealth" in data:
            stealth = "on" if data["stealth"] else "off"
            ops.append(op("恢复隐身模式为 %s" % stealth, [binary, "--setstealthmode", stealth]))
        return ops

    # ------------------------------------------------------------ 电源
    def audit_power(self):
        rc, out, _ = self._sh(["pmset", "-g", "custom"])
        block = out.split("Battery Power:")[-1].split("AC Power:")[0] if "Battery Power:" in out else out
        m = re.search(r"powernap\s+(\d)", block)
        battery_powernap = int(m.group(1)) if m else None
        findings, plan = [], []
        if battery_powernap == 1:
            findings.append(finding(
                "power.powernap_on", "warn",
                "电池供电下 Power Nap 开启，睡眠中会周期性唤醒并重建网络栈"))
            plan.append(op("电池下关闭 Power Nap", ["pmset", "-b", "powernap", "0"],
                           undo=["pmset", "-b", "powernap", "1"]))
        return section("power", status=status_from(findings),
                       current={"powernap_battery": battery_powernap}, findings=findings, plan=plan)

    def restore_power(self, data):
        val = data.get("powernap_battery")
        if val in (0, 1):
            return [op("恢复 Power Nap 为 %d" % val, ["pmset", "-b", "powernap", str(val)])]
        return []
