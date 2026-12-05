import contextlib
import hashlib
import io
import json
import os
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

import netopt_core as core
import netopt
import backend_macos
import backend_windows


def item(desc, argv, undo=None, admin=False, **extra):
    value = {"desc": desc, "argv": argv, "needs_admin": admin, "undo": undo}
    value.update(extra)
    return value


class FingerprintTests(unittest.TestCase):
    def test_canonical_fields_stability_and_runtime_exclusion(self):
        sections = [{"id": "dns", "current": {"servers": ["1"]}, "plan": [
            item("设置", ["cmd", "中文"], ["undo"], True, measured=[1], result="applied")
        ]}]
        expected_items = [{"section": "dns", "desc": "设置", "argv": ["cmd", "中文"],
                           "needs_admin": True, "restorable": True}]
        expected = hashlib.sha256(json.dumps(expected_items, ensure_ascii=False,
                                             sort_keys=True, separators=(",", ":")).encode()).hexdigest()
        self.assertEqual(core.plan_fingerprint(sections), expected)
        sections[0]["current"] = {"servers": ["9"]}
        sections[0]["plan"][0]["measured"] = [99]
        self.assertEqual(core.plan_fingerprint(sections), expected)
        self.assertEqual(core.plan_fingerprint(expected_items), expected)
        changed_undo = item("设置", ["cmd", "中文"], ["different-undo"], True)
        self.assertEqual(core.plan_fingerprint([{"id": "dns", "plan": [changed_undo]}]), expected)

    def test_each_stable_field_and_order_change_fingerprint(self):
        base = {"section": "dns", "desc": "x", "argv": ["a"],
                "needs_admin": False, "restorable": False}
        fingerprint = core.plan_fingerprint([base])
        for key, value in (("section", "proxy"), ("desc", "y"), ("argv", ["b"]),
                           ("needs_admin", True), ("restorable", True)):
            changed = dict(base)
            changed[key] = value
            self.assertNotEqual(fingerprint, core.plan_fingerprint([changed]), key)
        self.assertNotEqual(fingerprint, core.plan_fingerprint([base, base]))


class TransactionTests(unittest.TestCase):
    def test_first_error_stops_and_rolls_back_in_reverse(self):
        calls = []
        def runner(argv, timeout):
            calls.append(argv[0])
            return (1, "", "boom") if argv[0] == "third" else (0, "", "")
        plan = [item("one", ["one"], ["undo-one"]),
                item("two", ["two"], ["undo-two"]),
                item("third", ["third"], ["undo-three"]),
                item("never", ["never"], ["undo-never"])]
        records = core.execute(None, [{"id": "dns", "plan": plan}], True, True,
                               runner=runner)
        self.assertEqual(calls, ["one", "two", "third", "undo-two", "undo-one"])
        self.assertEqual([r["result"] for r in records],
                         ["applied", "applied", "error", "rolled_back", "rolled_back"])
        self.assertEqual(records[2]["stderr"], "boom")
        self.assertFalse(any(r["argv"] == ["never"] for r in records))

    def test_rollback_order_spans_sections(self):
        calls = []
        def runner(argv, timeout):
            calls.append(argv[0])
            return (1, "", "stop") if argv[0] == "fail" else (0, "", "")
        sections = [{"id": "dns", "plan": [item("dns", ["dns"], ["undo-dns"])]},
                    {"id": "proxy", "plan": [item("proxy", ["proxy"], ["undo-proxy"]),
                                              item("fail", ["fail"], ["undo-fail"])]},
                    {"id": "firewall", "plan": [item("never", ["never"], ["undo-never"])]}]
        records = core.execute(None, sections, True, True, runner=runner)
        self.assertEqual(calls, ["dns", "proxy", "fail", "undo-proxy", "undo-dns"])
        self.assertEqual([r["section"] for r in records[-2:]], ["proxy", "dns"])

    def test_non_restorable_and_failed_rollback_are_explicit(self):
        def runner(argv, timeout):
            if argv[0] == "bad-undo":
                return (2, "", "undo failed")
            if argv[0] == "fail":
                return (1, "", "apply failed")
            return (0, "", "")
        plan = [item("plain", ["plain"]), item("undo", ["undo"], ["bad-undo"]),
                item("fail", ["fail"], ["never"])]
        records = core.execute(None, [{"id": "dns", "plan": plan}], True, True,
                               runner=runner)
        self.assertEqual(records[-2]["result"], "rollback_error")
        self.assertEqual(records[-2]["stderr"], "undo failed")
        self.assertEqual(records[-1]["result"], "not_restorable")
        self.assertEqual(records[-1]["desc"], "plain")
        self.assertFalse(records[0]["restorable"])
        self.assertTrue(records[1]["restorable"])
        self.assertFalse(any("undo-fail" in r["argv"] for r in records))

    def test_runner_exception_is_not_swallowed(self):
        def runner(argv, timeout):
            raise OSError("runner exploded")
        records = core.execute(None, [{"id": "dns", "plan": [item("x", ["x"])]}],
                               True, True, runner=runner)
        self.assertEqual(records[0]["result"], "error")
        self.assertIn("runner exploded", records[0]["stderr"])

    def test_rollback_ops_reverse_sections_and_propagate_generation_errors(self):
        backend = mock.Mock()
        backend.restore_dns.return_value = [item("dns", ["undo-dns"])]
        backend.restore_proxy.return_value = [item("proxy", ["undo-proxy"])]
        snap = {"sections": {"dns": {}, "proxy": {}}}
        self.assertEqual([op["argv"] for op in core.rollback_ops(backend, snap)],
                         [["undo-proxy"], ["undo-dns"]])
        backend.restore_proxy.side_effect = OSError("cannot snapshot")
        with self.assertRaisesRegex(OSError, "cannot snapshot"):
            core.rollback_ops(backend, snap)

    def test_preview_and_admin_skip_do_not_run_commands(self):
        runner = mock.Mock()
        plan = [item("x", ["x"], ["undo"], admin=True)]
        records = core.execute(None, [{"id": "dns", "plan": plan}], False, False,
                               runner=runner)
        self.assertEqual(records[0]["result"], "planned")
        runner.assert_not_called()
        records = core.execute(None, [{"id": "dns", "plan": plan}], True, False,
                               runner=runner)
        self.assertEqual(records[0]["result"], "skipped_need_admin")
        runner.assert_not_called()


class SnapshotAndCliTests(unittest.TestCase):
    def test_snapshot_and_baseline_are_complete_json(self):
        with tempfile.TemporaryDirectory() as directory, mock.patch.object(core, "state_dir", return_value=directory):
            path = core.save_snapshot([{"id": "dns", "current": {"servers": ["1.1.1.1"]}}])
            with open(path, encoding="utf-8") as fh:
                data = json.load(fh)
            self.assertEqual(data["sections"]["dns"]["servers"], ["1.1.1.1"])
            baseline = os.path.join(directory, "snapshots", "baseline.json")
            with open(baseline, encoding="utf-8") as fh:
                self.assertEqual(json.load(fh)["schema"], core.SCHEMA)
            self.assertFalse([f for f in os.listdir(os.path.dirname(path))
                              if f.endswith(".tmp")])

    def test_failed_snapshot_replace_keeps_old_baseline_and_cleans_temp(self):
        with tempfile.TemporaryDirectory() as directory:
            snapshots = os.path.join(directory, "snapshots")
            os.makedirs(snapshots)
            baseline = os.path.join(snapshots, "baseline.json")
            with open(baseline, "w", encoding="utf-8") as fh:
                fh.write('{"old": true}')
            with mock.patch.object(core, "state_dir", return_value=directory), \
                    mock.patch.object(core.os, "link", side_effect=OSError("disk")):
                with self.assertRaises(OSError):
                    core.save_snapshot([{"id": "dns", "current": {}}])
            with open(baseline, encoding="utf-8") as fh:
                self.assertEqual(json.load(fh), {"old": True})
            self.assertFalse([f for f in os.listdir(snapshots) if f.endswith(".tmp")])

    def _run_cli(self, expected=None):
        sections = [{"id": "dns", "status": "ok", "supported": True, "findings": [],
                     "current": {}, "recommended": {}, "plan": [item("x", ["x"])]}]
        backend = mock.Mock(id="fake")
        output = io.StringIO()
        args = ["--json", "apply", "--commit"]
        if expected is not None:
            args += ["--expect-plan", expected]
        with mock.patch.object(core, "load_backend", return_value=backend), \
                mock.patch.object(core, "audit", return_value=sections) as audit, \
                mock.patch.object(core, "is_admin", return_value=True), \
                mock.patch.object(core, "save_snapshot", return_value="snapshot.json") as snapshot, \
                mock.patch.object(core, "execute", return_value=[]) as execute, \
                contextlib.redirect_stdout(output):
            code = netopt.main(args)
        return code, json.loads(output.getvalue()), audit, snapshot, execute

    def test_commit_without_fingerprint_has_no_snapshot_or_writes(self):
        code, doc, audit, snapshot, execute = self._run_cli()
        self.assertEqual(code, core.EXIT_USAGE)
        self.assertEqual(doc["error"], "missing_plan_fingerprint")
        audit.assert_called_once()
        snapshot.assert_not_called()
        execute.assert_not_called()

    def test_embedded_entrypoint_does_not_restore_cwd_to_sys_path(self):
        path = os.path.dirname(netopt.__file__)
        with open(os.path.join(path, "netopt.py"), encoding="utf-8") as fh:
            source = fh.read()
        before = list(sys.path)
        exec(compile(source, "<su-net-embedded:netopt.py>", "exec"),
             {"__name__": "embedded_netopt", "__file__": "<su-net-embedded:netopt.py>"})
        self.assertEqual(sys.path, before)

    def test_rollback_plan_failure_is_renderable_in_text_mode(self):
        output = io.StringIO()
        with mock.patch.object(core, "load_backend", return_value=mock.Mock(id="fake")), \
                mock.patch.object(core, "load_snapshot", return_value=({"sections": {}}, "s.json")), \
                mock.patch.object(core, "rollback_ops", side_effect=OSError("bad snapshot")), \
                contextlib.redirect_stdout(output):
            code = netopt.main(["--text", "rollback", "--commit"])
        self.assertEqual(code, core.EXIT_FAIL)
        self.assertIn("bad snapshot", output.getvalue())

    def test_expect_plan_mismatch_has_no_actions_snapshot_or_writes(self):
        code, doc, audit, snapshot, execute = self._run_cli("0" * 64)
        self.assertEqual(code, core.EXIT_USAGE)
        self.assertEqual(doc["error"], "plan_changed")
        self.assertEqual(doc["actions"], [])
        self.assertNotIn("snapshot", doc)
        audit.assert_called_once()
        snapshot.assert_not_called()
        execute.assert_not_called()

    def test_expect_plan_match_uses_same_sections_once(self):
        expected = core.plan_fingerprint([{"id": "dns", "plan": [item("x", ["x"])]}])
        code, doc, audit, snapshot, execute = self._run_cli(expected)
        self.assertEqual(code, core.EXIT_OK)
        self.assertNotEqual(doc.get("error"), "plan_changed")
        self.assertEqual(audit.call_count, 2)  # 第二次仅用于执行后复检
        snapshot.assert_called_once()
        execute.assert_called_once()
        self.assertIs(snapshot.call_args.args[0], execute.call_args.args[1])


class MacProxyFixture:
    SERVICES = {"Ethernet": "en0", "Wi-Fi": "en1"}
    PROXIES = {
        "Ethernet": {
            "-getwebproxy": "Enabled: Yes\nServer: http.local\nPort: 8080\n",
            "-getsecurewebproxy": "Enabled: No\nServer: \nPort: 0\n",
            "-getsocksfirewallproxy": "Enabled: Yes\nServer: socks.local\nPort: 1080\n",
            "-getautoproxyurl": "URL: http://pac.local/proxy.pac\nEnabled: 1\n",
            "-getproxyautodiscovery": "Enabled: Yes\n",
            "-getproxybypassdomains": "localhost\n169.254/16\n",
        },
        "Wi-Fi": {
            "-getwebproxy": "Enabled: No\nServer: \nPort: 0\n",
            "-getsecurewebproxy": "Enabled: Yes\nServer: secure.local\nPort: 443\n",
            "-getsocksfirewallproxy": "Enabled: No\nServer: \nPort: 0\n",
            "-getautoproxyurl": "URL: \nEnabled: 0\n",
            "-getproxyautodiscovery": "Enabled: No\n",
            "-getproxybypassdomains": "There aren't any bypass domains.\n",
        },
    }

    @classmethod
    def runner(cls, argv, timeout=15):
        if argv[:3] == ["route", "-n", "get"]:
            return 0, "gateway: 192.0.2.1\ninterface: en0\n", ""
        if argv == ["networksetup", "-listnetworkserviceorder"]:
            return 0, ("(1) Ethernet (Hardware Port: Ethernet, Device: en0)\n"
                       "(2) Wi-Fi (Hardware Port: Wi-Fi, Device: en1)\n"), ""
        if argv == ["networksetup", "-listallnetworkservices"]:
            return 0, "An asterisk (*) denotes disabled.\nEthernet\nWi-Fi\n* Disabled\n", ""
        if argv[:2] == ["networksetup", "-getdnsservers"]:
            return 0, "1.1.1.1\n", ""
        if argv[:2] == ["networksetup", "-getproxybypassdomains"]:
            return 0, cls.PROXIES[argv[2]][argv[1]], ""
        if len(argv) == 3 and argv[0] == "networksetup" and argv[1] in cls.PROXIES.get(argv[2], {}):
            return 0, cls.PROXIES[argv[2]][argv[1]], ""
        return 1, "", "unexpected: %r" % (argv,)


class MacBackendTests(unittest.TestCase):
    def make_backend(self, runner=None, proxies=None):
        if proxies is not None:
            old = MacProxyFixture.PROXIES
            MacProxyFixture.PROXIES = proxies
            self.addCleanup(setattr, MacProxyFixture, "PROXIES", old)
        return backend_macos.Backend(runner=runner or MacProxyFixture.runner)

    def test_all_active_services_protocols_pac_wpad_and_bypass(self):
        section = self.make_backend().audit_proxy()
        services = {s["service"]: s for s in section["current"]["services"]}
        self.assertEqual(list(services), ["Ethernet", "Wi-Fi"])
        self.assertTrue(services["Ethernet"]["http_enabled"])
        self.assertEqual(services["Ethernet"]["http_host"], "http.local")
        self.assertEqual(services["Ethernet"]["http_port"], 8080)
        self.assertTrue(services["Ethernet"]["socks_enabled"])
        self.assertTrue(services["Ethernet"]["pac_enabled"])
        self.assertEqual(services["Ethernet"]["pac_url"], "http://pac.local/proxy.pac")
        self.assertTrue(services["Ethernet"]["wpad_enabled"])
        self.assertTrue(services["Wi-Fi"]["https_enabled"])
        self.assertTrue(section["current"]["http_enabled"])
        self.assertTrue(section["current"]["https_enabled"])
        self.assertTrue(section["current"]["socks_enabled"])
        self.assertFalse(section["current"]["all_direct"])
        self.assertNotIn("proxy.disabled", [f["code"] for f in section["findings"]])
        ethernet_ops = [p for p in section["plan"] if "Ethernet" in p["desc"]]
        argv = ethernet_ops[0]["argv"]
        self.assertIn("169.254.0.0/16", argv)
        self.assertNotIn("169.254/16", argv)
        self.assertIn("192.0.2.1", argv)
        self.assertTrue(any("Wi-Fi" in p["desc"] for p in section["plan"]))

    def test_protocol_only_combinations_and_all_direct(self):
        for protocol in ("http", "https", "socks"):
            with self.subTest(protocol=protocol):
                proxies = json.loads(json.dumps(MacProxyFixture.PROXIES))
                for values in proxies.values():
                    values["-getwebproxy"] = "Enabled: No\nServer: \nPort: 0\n"
                    values["-getsecurewebproxy"] = "Enabled: No\nServer: \nPort: 0\n"
                    values["-getsocksfirewallproxy"] = "Enabled: No\nServer: \nPort: 0\n"
                    values["-getautoproxyurl"] = "URL: \nEnabled: 0\n"
                    values["-getproxyautodiscovery"] = "Enabled: No\n"
                getter = {"http": "-getwebproxy", "https": "-getsecurewebproxy",
                          "socks": "-getsocksfirewallproxy"}[protocol]
                proxies["Ethernet"][getter] = "Enabled: Yes\nServer: proxy.local\nPort: 8080\n"
                state = self.make_backend(proxies=proxies).audit_proxy()["current"]
                self.assertTrue(state[protocol + "_enabled"])
                self.assertEqual(sum(bool(state[p + "_enabled"]) for p in ("http", "https", "socks")), 1)
                self.assertFalse(state["all_direct"])

        proxies = json.loads(json.dumps(MacProxyFixture.PROXIES))
        for values in proxies.values():
            for key in ("-getwebproxy", "-getsecurewebproxy", "-getsocksfirewallproxy"):
                values[key] = "Enabled: No\nServer: \nPort: 0\n"
            values["-getautoproxyurl"] = "URL: \nEnabled: 0\n"
            values["-getproxyautodiscovery"] = "Enabled: No\n"
        current = self.make_backend(proxies=proxies).audit_proxy()["current"]
        self.assertTrue(current["all_direct"])
        proxies["Wi-Fi"]["-getproxyautodiscovery"] = "Enabled: Yes\n"
        self.assertFalse(self.make_backend(proxies=proxies).audit_proxy()["current"]["all_direct"])
        proxies["Wi-Fi"]["-getproxyautodiscovery"] = "Enabled: No\n"
        proxies["Ethernet"]["-getautoproxyurl"] = "URL: http://pac.local/proxy.pac\nEnabled: 1\n"
        self.assertFalse(self.make_backend(proxies=proxies).audit_proxy()["current"]["all_direct"])

    def test_restore_proxy_covers_every_service_protocol_and_pac_wpad(self):
        backend = self.make_backend()
        state = backend.audit_proxy()["current"]
        ops = backend.restore_proxy(state)
        for state in state["services"]:
            service = state["service"]
            for protocol in ("http", "https", "socks"):
                value = "on" if state[protocol + "_enabled"] else "off"
                setter = {"http": "-setwebproxystate", "https": "-setsecurewebproxystate",
                          "socks": "-setsocksfirewallproxystate"}[protocol]
                self.assertTrue(any(op["argv"][:4] == ["networksetup", setter, service, value]
                                    for op in ops))
            pac = "1" if state["pac_enabled"] else "0"
            wpad = "on" if state["wpad_enabled"] else "off"
            self.assertTrue(any(op["argv"][:4] == ["networksetup", "-setautoproxyurlenable", service, pac]
                                for op in ops))
            self.assertTrue(any(op["argv"][:4] == ["networksetup", "-setproxyautodiscovery", service, wpad]
                                for op in ops))
            self.assertTrue(any(op["argv"][:3] == ["networksetup", "-setproxybypassdomains", service]
                                for op in ops))

    def test_ipv6_snapshot_restore_and_incomplete_delete(self):
        calls = []
        base = MacProxyFixture.runner
        def runner(argv, timeout=15):
            calls.append(argv)
            if argv[:2] == ["ifconfig", "en0"]:
                return 0, ("inet6 2001:db8::1 prefixlen 64\n"
                           "inet6 2001:db8:1::2 prefixlen 64\n"
                           "inet6 2001:db8:2::3\n"
                           "inet6 fe80::1 prefixlen 64 scopeid 0x1\n"), ""
            if argv[:2] == ["ping6", "-c"]:
                return (0, "1 packets received", "") if "2001:db8::1" in argv else (1, "", "dead")
            return base(argv, timeout)
        section = backend_macos.Backend(runner=runner).audit_ipv6()
        current = section["current"]
        self.assertEqual(current["device"], "en0")
        self.assertEqual(current["addresses"][0],
                         {"device": "en0", "address": "2001:db8::1", "prefixlen": 64})
        plans = {p["desc"].split()[-1]: p for p in section["plan"]}
        self.assertTrue(plans["2001:db8:1::2"]["restorable"])
        self.assertEqual(plans["2001:db8:1::2"]["undo"],
                         ["ifconfig", "en0", "inet6", "2001:db8:1::2", "prefixlen", "64"])
        self.assertFalse(plans["2001:db8:2::3"]["restorable"])
        self.assertIsNone(plans["2001:db8:2::3"]["undo"])
        with contextlib.redirect_stderr(io.StringIO()):
            restored = backend_macos.Backend(runner=runner).restore_ipv6(current)
        self.assertEqual(len(restored), 2)
        self.assertIn(["ifconfig", "en0", "inet6", "2001:db8::1", "prefixlen", "64"],
                      [op["argv"] for op in restored])


def route(prefix, index, alias, admin, metric=10, interface_metric=5, next_hop=None):
    return {"DestinationPrefix": prefix, "InterfaceIndex": index, "InterfaceAlias": alias,
            "AdministrativeDistance": admin, "RouteMetric": metric,
            "InterfaceMetric": interface_metric, "State": "Alive",
            "NextHop": next_hop or ("0.0.0.0" if ":" not in prefix else "::")}


class WindowsBackendTests(unittest.TestCase):
    ROUTES = [
        route("0.0.0.0/0", 12, "Ethernet", 1),
        route("::/0", 12, "Ethernet", 1),
    ]

    def make_backend(self, routes):
        def runner(argv, timeout=20):
            script = argv[-1]
            self.assertIn("Get-NetRoute", script)
            self.assertIn("0.0.0.0/0", script)
            self.assertIn("::/0", script)
            return 0, json.dumps(routes), ""
        return backend_windows.Backend(runner=runner)

    def test_default_route_families_multi_route_and_none_diagnostics(self):
        cases = [
            ("ipv4_only", [self.ROUTES[0]], 12),
            ("ipv6_only", [self.ROUTES[1]], 12),
            ("dual_stack", self.ROUTES, 12),
            ("multiple_default_routes", self.ROUTES + [route("0.0.0.0/0", 20, "VPN", 2)], 12),
            ("no_default_route", [], None),
        ]
        for diagnostic, routes, index in cases:
            with self.subTest(diagnostic=diagnostic):
                backend = self.make_backend(routes)
                self.assertEqual(backend.route_info["diagnostic"], diagnostic)
                if index is None:
                    self.assertIsNone(backend.iface)
                else:
                    self.assertEqual(backend.iface["index"], index)

    def test_lowest_distance_and_stable_tie_breaking(self):
        routes = [route("0.0.0.0/0", 30, "VPN", 50),
                  route("0.0.0.0/0", 20, "Worse metric", 1, 100),
                  route("0.0.0.0/0", 10, "Winner", 1, 20)]
        backend = self.make_backend(routes)
        self.assertEqual(backend.iface["index"], 10)
        self.assertEqual(backend.route_info["diagnostic"], "multiple_default_routes")
        reversed_backend = self.make_backend(list(reversed(routes)))
        self.assertEqual(reversed_backend.iface, backend.iface)

    def test_effective_metric_and_inactive_routes(self):
        routes = [route("0.0.0.0/0", 20, "Lower raw metric", 1, 1, 200),
                  route("0.0.0.0/0", 10, "Lower total metric", 1, 100, 1),
                  dict(route("0.0.0.0/0", 1, "Inactive", 0), State="Down")]
        backend = self.make_backend(routes)
        self.assertEqual(backend.iface["index"], 10)
        self.assertEqual(backend.route_info["route_count"], 2)

    def test_empty_powershell_output_means_no_route(self):
        backend = backend_windows.Backend(runner=lambda argv, timeout: (0, "", ""))
        self.assertEqual(backend.route_info["diagnostic"], "no_default_route")
        self.assertIsNone(backend.iface)

    def test_no_route_dns_diagnostic(self):
        backend = self.make_backend([])
        section = backend.audit_dns()
        self.assertFalse(section["supported"])
        self.assertEqual(section["current"]["route"]["diagnostic"], "no_default_route")
        self.assertEqual(section["findings"][0]["code"], "route.no_default_route")
        self.assertEqual(section["plan"], [])

    def test_dns_commands_are_bound_to_selected_interface_index(self):
        backend = self.make_backend([route("::/0", 42, "IPv6", 1)])
        self.assertEqual(backend.iface["index"], 42)
        script = backend._ps
        def ps_runner(command, timeout=20):
            if "Get-NetRoute" in command:
                return 0, json.dumps([route("::/0", 42, "IPv6", 1)]), ""
            if "Get-DnsClientServerAddress" in command:
                self.assertIn("InterfaceIndex 42", command)
                self.assertIn("AddressFamily IPv6", command)
                return 0, "2606:4700:4700::1111", ""
            return 1, "", "unexpected"
        backend._ps = ps_runner
        with mock.patch.object(backend_windows, "dns_probe", return_value=(True, 10, "ok")):
            section = backend.audit_dns()
        self.assertTrue(section["supported"])
        self.assertEqual(section["current"]["route"]["diagnostic"], "ipv6_only")
        backend.config["dns"] = ["2606:4700:4700::1112"]
        with mock.patch.object(backend_windows, "dns_probe", return_value=(True, 10, "ok")):
            section = backend.audit_dns()
        self.assertIn("InterfaceIndex 42", " ".join(section["plan"][0]["argv"]))

    def test_firewall_mixed_profiles_restore_each_original_state(self):
        def runner(argv, timeout=20):
            script = argv[-1]
            if "Get-NetRoute" in script:
                return 0, json.dumps([self.ROUTES[0]]), ""
            if "Get-NetFirewallProfile" in script:
                return 0, json.dumps([
                    {"Name": "Domain", "Enabled": True},
                    {"Name": "Public", "Enabled": False},
                ]), ""
            return 1, "", "unexpected"
        backend = backend_windows.Backend(runner=runner)
        section = backend.audit_firewall()
        self.assertFalse(section["current"]["enabled"])
        self.assertEqual(len(section["plan"]), 1)
        plan = section["plan"][0]
        self.assertEqual(plan["argv"],
                         ["netsh", "advfirewall", "set", "profile", "Public", "state", "on"])
        self.assertEqual(plan["undo"],
                         ["netsh", "advfirewall", "set", "profile", "Public", "state", "off"])
        restored = backend.restore_firewall(section["current"])
        self.assertEqual([op["argv"] for op in restored], [
            ["netsh", "advfirewall", "set", "profile", "Domain", "state", "on"],
            ["netsh", "advfirewall", "set", "profile", "Public", "state", "off"],
        ])

    def test_proxy_bypass_only_remains_non_admin(self):
        def runner(argv, timeout=20):
            script = argv[-1]
            if "Get-NetRoute" in script:
                return 0, json.dumps([self.ROUTES[0]]), ""
            if "ProxyEnable" in script:
                return 0, json.dumps({"enable": 1, "server": "127.0.0.1:8080",
                                      "override": "localhost"}), ""
            return 1, "", "unexpected"
        backend = backend_windows.Backend(runner=runner)
        section = backend.audit_proxy()
        self.assertEqual(len(section["plan"]), 1)
        self.assertFalse(section["plan"][0]["needs_admin"])
        self.assertTrue(section["plan"][0]["undo"])


class Phase4SecurityTests(unittest.TestCase):
    def test_snapshot_unique_id_checksum_and_tamper_detected(self):
        with tempfile.TemporaryDirectory() as directory:
            with mock.patch.object(core, "state_dir", return_value=directory):
                path = core.save_snapshot([{"id": "dns", "current": {"servers": ["1.1.1.1"]}}])
                with open(path, encoding="utf-8") as fh:
                    data = json.load(fh)
                self.assertTrue(data.get("id"))
                self.assertTrue(data.get("checksum"))
                self.assertEqual(len(data.get("plan_fingerprint", "")), 64)
                data["sections"]["dns"]["servers"] = ["6.6.6.6"]
                with open(path, "w", encoding="utf-8") as fh:
                    json.dump(data, fh)
                with self.assertRaisesRegex(ValueError, "校验失败"):
                    core.load_snapshot("latest")

    def test_empty_rollback_is_rejected(self):
        output = io.StringIO()
        with mock.patch.object(core, "load_backend", return_value=mock.Mock(id="fake")), \
                mock.patch.object(core, "load_snapshot", return_value=({"sections": {}}, "s.json")), \
                mock.patch.object(core, "rollback_ops", return_value=[]), \
                mock.patch.object(core, "execute", return_value=[]), \
                contextlib.redirect_stdout(output):
            code = netopt.main(["--json", "rollback", "--commit"])
        doc = json.loads(output.getvalue())
        self.assertEqual(code, core.EXIT_FAIL)
        self.assertIn("空回滚", doc["error"])

    def test_rollback_error_result_is_not_success(self):
        output = io.StringIO()
        rec = [{"section": "rollback", "desc": "x", "argv": [], "phase": "rollback",
                "restorable": False, "result": "rollback_error", "stderr": "boom"}]
        with mock.patch.object(core, "load_backend", return_value=mock.Mock(id="fake")), \
                mock.patch.object(core, "load_snapshot", return_value=({"sections": {"dns": {}}}, "s.json")), \
                mock.patch.object(core, "rollback_ops", return_value=[{"desc": "x", "argv": ["x"]}]), \
                mock.patch.object(core, "execute", return_value=rec), \
                contextlib.redirect_stdout(output):
            code = netopt.main(["--json", "rollback", "--commit"])
        self.assertEqual(code, core.EXIT_FAIL)

    def test_dns_probe_many_bounded_ordered_and_error_isolated(self):
        servers = ["a", "b", "c"]

        def fake_probe(srv, name="x", timeout=2.0):
            if srv == "b":
                raise OSError("boom")
            return (srv != "c"), 12.0, "ok"

        with mock.patch.object(core, "dns_probe", side_effect=fake_probe):
            out = core.dns_probe_many(servers, max_workers=2)
        self.assertEqual([o["server"] for o in out], ["a", "b", "c"])
        self.assertTrue(out[0]["alive"])
        self.assertFalse(out[1]["alive"])
        self.assertIn("boom", out[1]["detail"])
        self.assertFalse(out[2]["alive"])

    def test_resolve_trusted_command_is_absolute_unwritable(self):
        name = "powershell" if os.name == "nt" else "ls"
        path = core.resolve_trusted_command(name)
        self.assertIsNotNone(path)
        self.assertTrue(os.path.isabs(path))
        self.assertFalse(core._is_user_writable(path))


if __name__ == "__main__":
    unittest.main()
