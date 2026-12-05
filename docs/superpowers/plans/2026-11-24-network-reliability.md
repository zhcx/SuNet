# SuNet Network Reliability Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking. The user has authorized inline execution; do not create git commits unless explicitly requested later.

**Goal:** Harden SuNet's elevated netopt boundary, fix transaction and DNS recovery defects, make proxy activation protocol-aware and reliable, improve Windows/macOS netopt behavior, and enforce regression coverage in CI.

**Architecture:** Keep the existing Tauri 2/Rust/TypeScript architecture. Execute embedded netopt Python sources from memory through a fixed bootstrap, pass only business parameters through elevation, resolve DNS targets before snapshots, preserve partial progress, and use protocol-level proxy probes with rollback.

**Tech Stack:** Rust, Tauri 2, serde/serde_json, Python 3 standard library, TypeScript, Vite, Node test runner, Playwright Core, GitHub Actions.

---

## File Structure

- `src-tauri/src/netopt.rs`: trusted interpreter selection, in-memory Python bootstrap, strict payload parsing, plan fingerprint, netopt result mapping.
- `src-tauri/resources/netopt/netopt.py`: plan fingerprint verification and deterministic commit flow.
- `src-tauri/resources/netopt/netopt_core.py`: stop-on-error, reverse rollback, snapshot helpers.
- `src-tauri/resources/netopt/backend_macos.py`: complete proxy state, bypass correction, IPv6 restore.
- `src-tauri/resources/netopt/backend_windows.py`: IPv4/IPv6 default-route interface selection.
- `src-tauri/src/task_runner.rs`: preserve DNS partial success in `TaskOutput`.
- `src-tauri/src/apply.rs`: resolve DNS aliases before snapshot, use resolved target for all writes, include DNS in global restore.
- `src-tauri/src/main.rs`: detect old session marker before writing the new one.
- `src-tauri/src/state.rs`: testable marker transition helper.
- `src-tauri/src/probe.rs`: protocol-level HTTP/HTTPS/SOCKS proxy checks.
- `src-tauri/src/os/mod.rs`: optional PAC-disable field compatible with existing helper payloads.
- `src-tauri/src/os/windows/system_proxy.rs`: honor PAC-disable request and verify PAC state.
- `src-tauri/src/os/macos/system_proxy.rs`: honor PAC-disable request across active services.
- `src-tauri/src/cmd/proxy.rs`: carry PAC decision through proxy commands.
- `src/tabs/proxy.ts`: protocol preflight result/PAC confirmation/draft persistence.
- `src/quick.ts`: use the same PAC and error semantics.
- `src/api.ts`: typed PAC option and netopt confirmation token.
- `src/netopt.ts`: plan-change reconfirmation and rollback entry.
- `tests/proxy-endpoints.test.mjs`: pure frontend proxy helpers.
- `tests/ui/smoke.test.mjs`: PAC, probe failure, and netopt reconfirmation UI flows.
- `src-tauri/resources/netopt/tests/test_netopt.py`: Python regression tests.
- `.github/workflows/release.yml`: run Rust, Python, frontend, and UI tests before release.
- `package-lock.json`: synchronize root version to 0.0.7.
- `HANDOFF.md`: document new security invariants, behavior, counts, and verification.

---

### Task 1: Strict netopt payload and in-memory execution

**Files:**
- Modify: `src-tauri/src/netopt.rs`
- Modify: `src-tauri/src/cmd/netopt.rs`
- Test: `src-tauri/src/netopt.rs` `#[cfg(test)] mod tests`

- [ ] **Step 1: Add failing payload tests**

Add tests proving payloads containing executable paths or unknown keys are rejected, while business-only payloads are accepted:

```rust
#[test]
fn elevated_payload_rejects_executable_paths_and_unknown_fields() {
    let bad = serde_json::json!({
        "python": "C:\\evil\\python.exe",
        "script": "C:\\evil\\netopt\\netopt.py",
        "only": "dns"
    });
    assert!(Invocation::from_payload(&bad, true).is_err());

    let unknown = serde_json::json!({ "only": "dns", "extra": true });
    assert!(Invocation::from_payload(&unknown, true).is_err());

    let good = serde_json::json!({ "only": "dns", "home": "C:\\Users\\me" });
    assert!(Invocation::from_payload(&good, true).is_ok());
}
```

- [ ] **Step 2: Run the focused Rust tests**

Run: `cargo test --locked --manifest-path src-tauri/Cargo.toml netopt::tests -- --nocapture`

Expected: FAIL because `from_payload` still accepts `python`/`script` and has no elevated-mode parameter.

- [ ] **Step 3: Replace path payloads with a strict business payload**

Define:

```rust
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct ElevatedRequest {
    #[serde(default)]
    pub only: Option<String>,
    #[serde(default)]
    pub home: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
    #[serde(default)]
    pub plan_fingerprint: Option<String>,
}
```

Change `Invocation::from_payload` to accept `elevated: bool`, parse `ElevatedRequest`, normalize `only`/`to`, and reject all executable/script fields. Keep a separate non-elevated constructor for local audit; it may select a user Python but still executes embedded sources.

- [ ] **Step 4: Add the fixed in-memory bootstrap**

Add a constant bootstrap equivalent to:

```python
import json, sys, types
bundle = json.load(sys.stdin)
for name, source in bundle["sources"].items():
    module = types.ModuleType(name)
    module.__file__ = "<su-net-embedded:" + name + ">"
    sys.modules[name] = module
    exec(compile(source, module.__file__, "exec"), module.__dict__)
sys.argv = ["netopt.py"] + bundle["args"]
exec(compile(bundle["sources"]["netopt.py"], "<su-net-embedded:netopt.py>", "exec"),
     {"__name__": "__main__", "__file__": "<su-net-embedded:netopt.py>"})
```

Serialize the five `SCRIPTS` entries plus CLI args to stdin. Set `PYTHONIOENCODING=utf-8` and `PYTHONUTF8=1`; never write `.py` files or pass a script path.

- [ ] **Step 5: Feed stdin without deadlocking**

Change `run_capture` to accept an optional input buffer. Spawn stdout/stderr readers before waiting, write stdin on a scoped thread, and close it. Keep the existing timeout and child termination behavior.

- [ ] **Step 6: Update netopt commands and elevated tasks**

In `cmd/netopt.rs`, build payloads with only `only`, `home`, `to`, and `plan_fingerprint`. In `apply_elevated`/`rollback_elevated`, call `Invocation::from_payload(data, true)`.

- [ ] **Step 7: Run focused tests**

Run: `cargo test --locked --manifest-path src-tauri/Cargo.toml netopt::tests -- --nocapture`

Expected: PASS; payload tests reject path injection.

---

### Task 2: Trusted interpreter selection

**Files:**
- Modify: `src-tauri/src/netopt.rs`
- Test: `src-tauri/src/netopt.rs`

- [ ] **Step 1: Add path-policy tests**

```rust
#[test]
fn elevated_python_rejects_user_and_windowsapps_paths() {
    #[cfg(target_os = "windows")]
    {
        assert!(!trusted_elevated_python_path(Path::new(r"C:\Users\me\AppData\Local\Python\python.exe")));
        assert!(!trusted_elevated_python_path(Path::new(r"C:\Users\me\AppData\Local\Microsoft\WindowsApps\python.exe")));
    }
}
```

- [ ] **Step 2: Run the focused test**

Run: `cargo test --locked --manifest-path src-tauri/Cargo.toml trusted_elevated_python_path -- --nocapture`

Expected: FAIL because the helper does not exist.

- [ ] **Step 3: Implement trust modes**

Add `find_python(TrustMode::Audit)` and `find_python(TrustMode::Elevated)`. Audit mode keeps `SUNET_PYTHON`; elevated mode ignores it. Elevated candidates must be absolute, canonical, non-reparse where applicable, and located under approved OS/admin-owned roots.

Windows approved roots come from `ProgramFiles`, `ProgramFiles(x86)`, and `SystemRoot`; reject `WindowsApps` and user profiles. macOS approved roots include `/usr/bin`, `/Library/Developer/CommandLineTools`, `/Applications/Xcode.app`, and root-owned `/opt/homebrew`; reject symlinked final executables and user-owned paths.

- [ ] **Step 4: Probe version safely**

Keep `-V`, require `Python 3`, and set `CREATE_NO_WINDOW` on Windows. Elevated failure returns `E7001` with guidance instead of falling back to `PATH`.

- [ ] **Step 5: Run focused tests**

Run: `cargo test --locked --manifest-path src-tauri/Cargo.toml netopt::tests -- --nocapture`

Expected: PASS.

---

### Task 3: Crash marker ordering

**Files:**
- Modify: `src-tauri/src/main.rs:116-144`
- Modify: `src-tauri/src/state.rs:167-219`
- Test: `src-tauri/src/state.rs`

- [ ] **Step 1: Add a pure marker-transition test**

```rust
#[test]
fn startup_preserves_previous_dirty_marker() {
    let previous = SessionMarker { pid: 123, started_at: "old".into(), dirty: true };
    let current = SessionMarker { pid: 456, started_at: "new".into(), dirty: false };
    assert!(startup_crash_info(&previous, &current).is_some());
    assert!(startup_crash_info(&previous, &SessionMarker { pid: 123, ..current.clone() }).is_none());
}
```

- [ ] **Step 2: Run the focused test**

Run: `cargo test --locked --manifest-path src-tauri/Cargo.toml startup_preserves_previous_dirty_marker -- --nocapture`

Expected: FAIL because the helper does not exist.

- [ ] **Step 3: Extract marker decision logic**

Add `startup_crash_info(previous: &SessionMarker, current_pid: u32) -> Option<CrashInfo>` in `state.rs`. `detect_crash_recovery` reads the marker and delegates to it.

- [ ] **Step 4: Fix startup order**

In `run_gui`, call `detect_crash_recovery()` before `write_session_marker(false)`:

```rust
let _ = paths::ensure_dirs();
let crash = state::detect_crash_recovery();
state::write_session_marker(false);
```

Remove the later duplicate call.

- [ ] **Step 5: Run focused tests**

Run: `cargo test --locked --manifest-path src-tauri/Cargo.toml startup_preserves_previous_dirty_marker -- --nocapture`

Expected: PASS.

---

### Task 4: Preserve DNS partial success

**Files:**
- Modify: `src-tauri/src/task_runner.rs:387-447`
- Test: `src-tauri/src/task_runner.rs`

- [ ] **Step 1: Extract a testable family executor**

Define a helper that accepts closures instead of calling platform APIs directly:

```rust
fn set_dns_families(
    alias: &str,
    v4: Option<&Vec<String>>,
    v6: Option<&Vec<String>>,
    mut set: impl FnMut(&str, AddressFamily, &Vec<String>) -> Result<()>,
) -> (Vec<ApplyStep>, Option<AppError>)
```

- [ ] **Step 2: Add the regression test**

```rust
#[test]
fn dns_partial_success_keeps_ipv4_step() {
    let (steps, error) = set_dns_families(
        "Ethernet",
        Some(&vec!["1.1.1.1".into()]),
        Some(&vec!["2606:4700:4700::1111".into()]),
        |_, family, _| if family == AddressFamily::V4 { Ok(()) } else { Err(AppError::internal("v6 failed")) },
    );
    assert!(error.is_some());
    assert_eq!(steps.len(), 2);
    assert!(steps[0].applied && steps[0].message.contains("IPv4"));
    assert!(!steps[1].applied && steps[1].message.contains("v6 failed"));
}
```

- [ ] **Step 3: Run the focused test**

Run: `cargo test --locked --manifest-path src-tauri/Cargo.toml dns_partial_success_keeps_ipv4_step -- --nocapture`

Expected: FAIL because `dns_set` discards accumulated steps.

- [ ] **Step 4: Return both success and failure**

Refactor `dns_set` to call `set_dns_families`, construct `TaskOutput { ok: error.is_none(), steps, error, .. }`, and preserve all accumulated steps. The parent `step_privileged_layers` already derives applied layers from `applied=true` steps.

- [ ] **Step 5: Run focused tests**

Run: `cargo test --locked --manifest-path src-tauri/Cargo.toml dns_partial_success_keeps_ipv4_step -- --nocapture`

Expected: PASS.

---

### Task 5: Resolve DNS aliases before snapshots

**Files:**
- Modify: `src-tauri/src/apply.rs:277-312,1040-1118,1120-1141`
- Test: `src-tauri/src/apply.rs`

- [ ] **Step 1: Add a target-normalization test**

Extract `resolve_targets(targets: &ApplyTargets) -> Result<ApplyTargets>` and test:

```rust
#[test]
fn explicit_alias_is_preserved_for_snapshot_and_write() {
    let targets = ApplyTargets { dns: Some(DnsTarget { alias: "Wi-Fi".into(), v4: Some(vec!["1.1.1.1".into()]), v6: None }), ..Default::default() };
    let resolved = resolve_targets(&targets).unwrap();
    assert_eq!(resolved.dns.unwrap().alias, "Wi-Fi");
}
```

- [ ] **Step 2: Run the focused test**

Run: `cargo test --locked --manifest-path src-tauri/Cargo.toml explicit_alias_is_preserved_for_snapshot_and_write -- --nocapture`

Expected: FAIL because normalization is not extracted.

- [ ] **Step 3: Normalize once before pruning and backup**

At the start of `apply`, after cloning config and before `prune_satisfied`, call `resolve_targets`. It calls `resolve_dns_alias` for any DNS target and replaces the alias. Remove later alias resolution from privileged operation assembly.

- [ ] **Step 4: Fail closed when snapshot misses the target**

Before `backup::take`, verify the requested resolved alias appears in `snap.dns`; otherwise return `E4003`/`E4001` and do not write DNS.

- [ ] **Step 5: Run focused tests and apply tests**

Run: `cargo test --locked --manifest-path src-tauri/Cargo.toml apply::tests -- --nocapture`

Expected: PASS; empty-alias auto-restore uses the selected interface and snapshots that same interface.

---

### Task 6: Global restore includes DNS automatic mode

**Files:**
- Modify: `src-tauri/src/apply.rs:1276-1296`
- Test: `src-tauri/src/apply.rs`

- [ ] **Step 1: Extract and test target construction**

```rust
#[test]
fn global_restore_targets_include_dns_auto() {
    let cfg = Config::default();
    let targets = global_restore_targets(&cfg).unwrap();
    assert_eq!(targets.hosts, Some(vec![]));
    assert!(!targets.proxy.unwrap().enable);
    let dns = targets.dns.unwrap();
    assert_eq!(dns.v4, Some(vec![]));
    assert_eq!(dns.v6, Some(vec![]));
}
```

Use the active profile alias when present; otherwise leave it empty so `resolve_dns_alias` selects the current interface for an automatic-only target.

- [ ] **Step 2: Run the focused test**

Run: `cargo test --locked --manifest-path src-tauri/Cargo.toml global_restore_targets_include_dns_auto -- --nocapture`

Expected: FAIL because `dns` is currently `None`.

- [ ] **Step 3: Implement `global_restore_targets`**

Return hosts clear, proxy off, and `DnsTarget { alias, v4: Some(vec![]), v6: Some(vec![]) }`. `global_restore` uses this helper and clears `active_profile_id` only after `report.ok`.

- [ ] **Step 4: Run focused tests**

Run: `cargo test --locked --manifest-path src-tauri/Cargo.toml global_restore_targets_include_dns_auto -- --nocapture`

Expected: PASS.

---

### Task 7: Protocol-level proxy probes

**Files:**
- Modify: `src-tauri/src/probe.rs`
- Modify: `src-tauri/src/apply.rs:791-832,838-905`
- Test: `src-tauri/src/probe.rs`

- [ ] **Step 1: Add local fake-server tests**

Implement tests using `TcpListener`:

```rust
#[test]
fn http_proxy_probe_accepts_any_http_response() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 2048];
        let _ = stream.read(&mut buf);
        stream.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n").unwrap();
    });
    assert!(http_proxy_probe(addr.ip().to_string().as_str(), addr.port(), Duration::from_secs(1)));
}
```

Add equivalent CONNECT and SOCKS5 handshake tests, plus a wrong-protocol test where an HTTP-only server receives a SOCKS greeting and must fail.

- [ ] **Step 2: Run the focused tests**

Run: `cargo test --locked --manifest-path src-tauri/Cargo.toml probe::tests -- --nocapture`

Expected: FAIL because protocol probes do not exist.

- [ ] **Step 3: Implement bounded protocol probes**

Add `ProxyProtocol { Http, Https, Socks }`, `probe_proxy_protocol(protocol, host, port, timeout)`, and `probe_endpoints_protocol` using `std::thread::scope` for concurrency. Parse complete status lines with a size cap; do not treat a bare TCP connection as success.

HTTP sends an absolute-form request to `http://example.com/`; HTTPS sends `CONNECT example.com:443`; SOCKS5 performs greeting `05 01 00`, expects `05 00`, then sends CONNECT and expects `05 00`.

- [ ] **Step 4: Use protocol probes in `prepare_proxy`**

Keep each endpoint's protocol label and call the matching probe. Return `E3001` with protocol-specific details on failure. Preserve deterministic HTTP → HTTPS → SOCKS error priority.

- [ ] **Step 5: Add post-write verification**

After proxy write and read-back, rerun protocol probes. On failure set `E3002`, push a soft verify step, and let the existing transaction rollback run. Manual proxy commands use `strict_verify=true`; profile switches keep strict verification.

- [ ] **Step 6: Run focused tests**

Run: `cargo test --locked --manifest-path src-tauri/Cargo.toml probe::tests -- --nocapture`

Expected: PASS.

---

### Task 8: PAC conflict handling and proxy UX

**Files:**
- Modify: `src-tauri/src/os/mod.rs`
- Modify: `src-tauri/src/os/windows/system_proxy.rs`
- Modify: `src-tauri/src/os/macos/system_proxy.rs`
- Modify: `src-tauri/src/apply.rs`
- Modify: `src-tauri/src/cmd/proxy.rs`
- Modify: `src/api.ts`
- Modify: `src/tabs/proxy.ts`
- Modify: `src/quick.ts`
- Test: `tests/ui/smoke.test.mjs`

- [ ] **Step 1: Add PAC payload compatibility tests**

In `os/mod.rs`, deserialize old `{enable,server,bypass}` and new `{...,disable_pac:true}` payloads. Assert old payloads default `disable_pac=false` and serialized key remains `server`.

- [ ] **Step 2: Add optional PAC control**

Add `#[serde(default)] pub disable_pac: bool` to `ManualProxy`. Windows `write_manual` removes `AutoConfigURL` when true. macOS writes PAC off across active services when true. Verification already rejects `pac_present`; retain that behavior.

- [ ] **Step 3: Surface PAC before enabling**

In `proxy_set`, when `cfg.enable && current.pac_present && !cfg.disable_pac`, return a new `E3005` result with a step explaining that PAC overrides manual proxy. Do not write.

- [ ] **Step 4: Add explicit UI confirmation**

`tabs/proxy.ts` detects `E3005`, shows a danger confirmation “停用 PAC 并启用手动代理”, then retries with `disable_pac:true`. Cancel leaves the system unchanged. `quick.ts` uses the same confirmation semantics.

- [ ] **Step 5: Persist form drafts safely**

Load/save `sunet.proxyDraft.v1` from `localStorage`; validate parsed shape and ignore malformed data. Keep current in-memory draft as fallback. Add a “清除草稿” action only when a stored draft exists.

- [ ] **Step 6: Add UI regression tests**

Extend `openApp` mock with `pac_present` and configurable `proxyResult`. Add tests that PAC conflict does not call `proxy_set` until confirmation and that the retry sends `disable_pac:true`.

- [ ] **Step 7: Run frontend and UI tests**

Run: `npm run check && npm test && npm run test:ui`

Expected: PASS.

---

### Task 9: Freeze netopt plans and add rollback

**Files:**
- Modify: `src-tauri/resources/netopt/netopt_core.py`
- Modify: `src-tauri/resources/netopt/netopt.py`
- Modify: `src-tauri/src/netopt.rs`
- Modify: `src-tauri/src/cmd/netopt.rs`
- Modify: `src/api.ts`
- Modify: `src/netopt.ts`
- Modify: `src/quick.ts`
- Create: `src-tauri/resources/netopt/tests/test_netopt.py`

- [ ] **Step 1: Write failing Python tests**

```python
import unittest
from netopt_core import plan_fingerprint, execute, rollback_executed

class NetoptTransactionTests(unittest.TestCase):
    def test_fingerprint_changes_with_argv(self):
        a = [{"desc": "x", "argv": ["a", "1"], "needs_admin": False}]
        b = [{"desc": "x", "argv": ["a", "2"], "needs_admin": False}]
        self.assertNotEqual(plan_fingerprint(a), plan_fingerprint(b))

    def test_execute_stops_and_rolls_back_in_reverse(self):
        calls = []
        plan = [
            {"desc": "first", "argv": ["first"], "needs_admin": False, "undo": ["undo-first"]},
            {"desc": "second", "argv": ["second"], "needs_admin": False, "undo": ["undo-second"]},
        ]
        records = execute(None, [{"id": "dns", "plan": plan}], True, True,
                          runner=lambda argv, timeout: calls.append(argv) or ((0, "", "") if argv[0] != "second" else (1, "", "fail")))
        self.assertEqual(calls, ["first", "second", "undo-first"])
        self.assertEqual(records[-1]["result"], "rolled_back")
```

- [ ] **Step 2: Run Python tests**

Run: `python -m unittest discover -s src-tauri/resources/netopt/tests -v`

Expected: FAIL because fingerprint/rollback-aware execute do not exist.

- [ ] **Step 3: Implement canonical fingerprint and stop/rollback**

`plan_fingerprint` hashes canonical JSON of ordered `{section,desc,argv,needs_admin,restorable}` items with SHA-256. `execute` stops at first error, then invokes `undo` for prior successful items in reverse order. Items without undo are recorded as `not_restorable`; snapshot fallback may restore the whole section.

- [ ] **Step 4: Verify fingerprint inside one audit pass**

Add `--expect-plan` to `netopt.py`. After `core.audit` and before `save_snapshot`/`execute`, compare the fingerprint. On mismatch emit `error="plan_changed"`, `exit_code=EXIT_USAGE`, and no actions. On match, execute the already-audited sections without a second plan generation.

- [ ] **Step 5: Pass fingerprint from UI audit to optimize**

Add `plan_fingerprint` to `NetoptView`, `api.netoptOptimize(only, fingerprint)`, and both main/quick confirm flows. A stale audit returns `E4005`; UI reruns audit and requires a new confirmation.

- [ ] **Step 6: Add visible rollback controls**

In `src/netopt.ts`, add “回滚最近一次” and “回滚到基线” buttons calling `api.netoptRollback`. Show results with `ui.showReport`. Keep destructive confirmation text.

- [ ] **Step 7: Run Python and frontend tests**

Run: `python -m unittest discover -s src-tauri/resources/netopt/tests -v && npm run check && npm test`

Expected: PASS.

---

### Task 10: Windows/macOS netopt adaptation

**Files:**
- Modify: `src-tauri/resources/netopt/backend_macos.py`
- Modify: `src-tauri/resources/netopt/backend_windows.py`
- Modify: `src-tauri/resources/netopt/netopt_core.py`
- Modify: `src-tauri/src/cmd/netopt.rs`
- Test: `src-tauri/resources/netopt/tests/test_netopt.py`

- [ ] **Step 1: Add parser tests**

Test macOS proxy state with HTTP-only, HTTPS-only, SOCKS-only, mixed, PAC, WPAD, and multiple services. Test Windows default-route selection with IPv4-only, IPv6-only, multiple routes, and no route.

- [ ] **Step 2: Run Python tests**

Run: `python -m unittest discover -s src-tauri/resources/netopt/tests -v`

Expected: FAIL for incomplete macOS proxy state and IPv4-only Windows selection.

- [ ] **Step 3: Fix macOS proxy model**

Read all active network services and aggregate protocol enable/host/port, PAC URL/enable, WPAD, and bypass domains. Replace invalid `169.254/16` with valid platform tokens. Generate per-service plans and snapshots; restore all three protocols and PAC/WPAD.

- [ ] **Step 4: Add macOS IPv6 restore**

Store device, address, and prefix length. Add `restore_ipv6` using `ifconfig <device> inet6 <address> prefixlen <prefixlen>`. Mark deletion operations restorable only when this data exists.

- [ ] **Step 5: Fix Windows interface selection**

Query `Get-NetRoute -DestinationPrefix 0.0.0.0/0` and `::/0`, select the lowest administrative-distance operational route, and return ambiguity diagnostics instead of silently taking the first IPv4 gateway. Keep DNS writes tied to the selected interface index.

- [ ] **Step 6: Avoid unnecessary elevation**

Expose `View::needs_admin` from plan items. `netopt_optimize` executes locally only when no plan item requires admin; otherwise use the elevated path. Update UI copy to say “需要管理员授权” only when true.

- [ ] **Step 7: Run Python tests**

Run: `python -m unittest discover -s src-tauri/resources/netopt/tests -v`

Expected: PASS.

---

### Task 11: CI, lockfile, and handoff synchronization

**Files:**
- Modify: `.github/workflows/release.yml:156-167`
- Modify: `package.json`
- Modify: `package-lock.json`
- Modify: `HANDOFF.md`
- Modify: `README.md` only if behavior descriptions become stale

- [ ] **Step 1: Add Python and frontend test commands**

Add `"test:py": "python -m unittest discover -s src-tauri/resources/netopt/tests -v"` to `package.json`. In each release matrix job after `npm ci`, run:

```yaml
- name: Python netopt 单元测试
  run: npm run test:py

- name: 前端类型检查
  run: npm run check

- name: 前端单元测试
  run: npm test

- name: 安装 Playwright Chromium
  run: npx playwright install chromium

- name: 前端 UI 测试
  run: npm run test:ui
  env:
    SUNET_TEST_BROWSER: chromium
```

- [ ] **Step 2: Synchronize the lockfile**

Run: `npm install --package-lock-only --ignore-scripts --no-audit --no-fund`

Verify both root `package.json` and `packages[""].version` are `0.0.7`.

- [ ] **Step 3: Update HANDOFF**

Update command/test counts from actual output, the netopt memory-execution security invariant, DNS snapshot ordering, partial-success semantics, global DNS restore, proxy protocol checks/PAC behavior, platform verification records, CI commands, and known limitations.

- [ ] **Step 4: Run the complete local verification suite**

Run:

```bash
npm install --package-lock-only --ignore-scripts --no-audit --no-fund
npm run check
npm test
npm run test:ui
python -m unittest discover -s src-tauri/resources/netopt/tests -v
cargo test --locked --manifest-path src-tauri/Cargo.toml
npm run build
```

Expected: all commands pass. If Cargo cannot fetch dependencies, record the exact network error and do not claim Rust tests passed.

- [ ] **Step 5: Review the final diff**

Run: `git status --short && git diff --check && git diff --stat`

Expected: no whitespace errors; only files in this plan are changed; no generated `dist` or local cache files are included.

---

## Execution Checkpoints

1. Tasks 1-2: netopt payload cannot select executable code; Rust netopt tests pass.
2. Tasks 3-6: startup/DNS/global-restore regressions pass.
3. Tasks 7-8: protocol probes and PAC flow pass Rust/frontend/UI tests.
4. Tasks 9-10: Python plan/rollback/platform tests pass; UI reconfirmation works.
5. Task 11: full suite passes, CI includes all layers, lockfile and HANDOFF match reality.

No task is complete until its listed verification command passes or an external blocker is explicitly reported.
