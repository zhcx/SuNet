import assert from "node:assert/strict";
import { test } from "node:test";
import {
  buildSparklinePaths,
  buildTerminalProxyCmd,
  buildToolCommand,
  detectNodeRegions,
  filterAndSortNodes,
  matchNodeRegion,
} from "../src/proxy-env.ts";

test("buildTerminalProxyCmd formats PowerShell, Bash, CMD and IPv6 hosts", () => {
  assert.equal(
    buildTerminalProxyCmd({ host: "192.168.1.50", httpPort: 7890, socksPort: 7890 }, "powershell"),
    '$env:HTTP_PROXY="http://192.168.1.50:7890"; $env:HTTPS_PROXY="http://192.168.1.50:7890"; $env:ALL_PROXY="socks5://192.168.1.50:7890"',
  );
  assert.equal(
    buildTerminalProxyCmd({ host: "192.168.1.50", httpPort: 7890, socksPort: 7891 }, "bash"),
    "export http_proxy=http://192.168.1.50:7890 https_proxy=http://192.168.1.50:7890 && export all_proxy=socks5://192.168.1.50:7891",
  );
  assert.equal(
    buildTerminalProxyCmd({ host: "fd00::50", httpPort: 7890 }, "cmd"),
    "set HTTP_PROXY=http://[fd00::50]:7890 && set HTTPS_PROXY=http://[fd00::50]:7890 && set ALL_PROXY=http://[fd00::50]:7890",
  );
  assert.equal(buildTerminalProxyCmd({ host: "", httpPort: 7890 }, "bash"), "");
});

test("buildSparklinePaths produces valid SVG paths for zero and active series", () => {
  const flat = buildSparklinePaths([0, 0, 0], [0, 0, 0], 100, 30);
  assert.ok(flat.downLine.startsWith("M0,"));
  assert.ok(flat.downArea.endsWith("L100,30 L0,30 Z"));
  assert.equal(flat.maxBps, 1024);

  const active = buildSparklinePaths([0, 5000, 10000], [1000, 2000, 500], 100, 30);
  assert.equal(active.maxBps, 10000);
  assert.ok(active.upLine.startsWith("M0,"));
});

test("filterAndSortNodes respects query, hideTimeout, pinned priority, and delay sort", () => {
  const nodes = [
    { name: "US-01", delay_ms: 210, timed_out: false, pinned: false },
    { name: "JP-Tokyo", delay_ms: 45, timed_out: false, pinned: false },
    { name: "HK-Timeout", delay_ms: null, timed_out: true, pinned: false },
    { name: "SG-Pinned", delay_ms: 120, timed_out: false, pinned: true },
  ];

  const byDelay = filterAndSortNodes(nodes, {
    query: "",
    hideTimeout: true,
    sort: "delay",
    activeName: "US-01",
  });
  assert.deepEqual(
    byDelay.map((n) => n.name),
    ["SG-Pinned", "JP-Tokyo", "US-01"],
  );

  // Active timed-out node must still stay visible even with hideTimeout=true
  const keepActive = filterAndSortNodes(nodes, {
    query: "hk",
    hideTimeout: true,
    sort: "default",
    activeName: "HK-Timeout",
  });
  assert.deepEqual(
    keepActive.map((n) => n.name),
    ["HK-Timeout"],
  );
});

test("matchNodeRegion and detectNodeRegions classify emoji, Chinese, and English labels", () => {
  assert.equal(matchNodeRegion("🇭🇰 香港 01"), "hk");
  assert.equal(matchNodeRegion("JP-Tokyo-02"), "jp");
  assert.equal(matchNodeRegion("🇺🇸 美国硅谷"), "us");
  assert.equal(matchNodeRegion("Custom-Relay"), "other");
  assert.deepEqual(
    detectNodeRegions(["🇭🇰 香港 01", "HK-02", "JP-Tokyo", "Custom"]),
    [
      { id: "hk", label: "香港", count: 2 },
      { id: "jp", label: "日本", count: 1 },
      { id: "other", label: "其他", count: 1 },
    ],
  );
});

test("buildToolCommand generates Git, npm, pip, and curl proxy commands", () => {
  const input = { host: "127.0.0.1", httpPort: 7897, socksPort: 7897 };
  assert.match(buildToolCommand(input, "git"), /git config --global http\.proxy http:\/\/127\.0\.0\.1:7897/);
  assert.match(buildToolCommand(input, "npm"), /npm config set proxy http:\/\/127\.0\.0\.1:7897/);
  assert.match(buildToolCommand(input, "pip"), /pip install --proxy http:\/\/127\.0\.0\.1:7897/);
  assert.match(buildToolCommand(input, "curl"), /curl -I -x http:\/\/127\.0\.0\.1:7897/);
  assert.equal(buildToolCommand({ host: "", httpPort: 7897 }, "git"), "");
});
