import assert from "node:assert/strict";
import { test } from "node:test";
import { ConnectionRateTracker } from "../src/clash-live.ts";
import {
  computeHistoryStats,
  stableNodeScore,
  filterAndSortNodes,
  isBannerNode,
} from "../src/proxy-env.ts";

test("computeHistoryStats computes mean, stddev jitter and timeout loss percent", () => {
  // [100, 120, 140, 0]：均值 120，标准差 sqrt((400+0+400)/3)=sqrt(266.67)=16.33 → 16，丢包 25%
  const st = computeHistoryStats([100, 120, 140, 0], null, true);
  assert.equal(st.samples, 4);
  assert.equal(st.okCount, 3);
  assert.equal(st.timeoutCount, 1);
  assert.equal(st.avgMs, 120);
  assert.equal(st.jitterMs, 16);
  assert.equal(st.lossPct, 25);

  // 历史末尾是上次成功但当前已超时，仍应追加 0 样本
  const nowTimedOut = computeHistoryStats([80, 0, 80], null, true);
  assert.equal(nowTimedOut.samples, 4);
  assert.equal(nowTimedOut.lossPct, 50);

  // 不重复追加与 history 末尾相同的 currentMs
  const same = computeHistoryStats([100, 200], 200, false);
  assert.equal(same.samples, 2);
  assert.equal(same.jitterMs, 50);

  // 空历史与无当前样本返回 null，不编造 0
  const empty = computeHistoryStats(undefined, null, false);
  assert.deepEqual(empty, {
    samples: 0, okCount: 0, timeoutCount: 0, avgMs: null, jitterMs: null, lossPct: null,
  });
});

test("stableNodeScore penalizes jittery and lossy nodes over smooth ones", () => {
  const steady = { name: "steady", delay_ms: 80, timed_out: false, history_ms: [78, 80, 82] };
  const spiky = { name: "spiky", delay_ms: 80, timed_out: false, history_ms: [40, 120, 180, 60] };
  const lossy = { name: "lossy", delay_ms: 80, timed_out: false, history_ms: [80, 0, 80, 0] };
  const dead = { name: "dead", delay_ms: null, timed_out: true, history_ms: [0, 0, 0] };

  assert.ok(stableNodeScore(steady) < stableNodeScore(spiky), "steady must beat jittery");
  assert.ok(stableNodeScore(spiky) < stableNodeScore(lossy), "40% packet loss penalizes more than jitter alone");
  assert.ok(stableNodeScore(lossy) < stableNodeScore(dead), "lossy must beat dead");

  const nodes = [spiky, dead, lossy, steady];
  const sorted = filterAndSortNodes(nodes, { query: "", hideTimeout: false, sort: "stable" });
  assert.deepEqual(sorted.map((n) => n.name), ["steady", "spiky", "lossy", "dead"]);
});

test("ConnectionRateTracker computes per-connection and total delta rates and prunes closed ids", () => {
  const tracker = new ConnectionRateTracker();
  const first = tracker.sample(
    { upload_total: 1000, download_total: 5000, connections: [{ id: "c1", host: "a.com", process: "p.exe", upload: 100, download: 400 }] },
    1000,
  );
  assert.equal(first.hasRates, false);

  const second = tracker.sample(
    {
      upload_total: 2600,
      download_total: 15000,
      connections: [
        { id: "c1", host: "a.com", process: "p.exe", upload: 300, download: 2400 },
        { id: "c2", host: "b.com", process: "q.exe", upload: 50, download: 200 },
      ],
    },
    2000,
  );
  assert.equal(second.hasRates, true);
  assert.equal(second.byId.get("c1").upRate, 200);
  assert.equal(second.byId.get("c1").downRate, 2000);
  assert.equal(second.byId.get("c2").upRate, 0, "new connection has no baseline yet");
  assert.equal(second.totalUpRate, 1600);
  assert.equal(second.totalDownRate, 10000);

  // 关闭 c1 后 nextById 不再包含它，避免 Map 无限增长
  tracker.sample({ upload_total: 2600, download_total: 15000, connections: [] }, 3000);
  tracker.reset();
  const afterReset = tracker.sample(
    { upload_total: 0, download_total: 0, connections: [{ id: "c1", host: "a.com", process: "p.exe", upload: 50, download: 50 }] },
    4000,
  );
  assert.equal(afterReset.hasRates, false);
});

test("isBannerNode detects airport info pseudo-nodes and filterAndSortNodes hides them cleanly", () => {
  assert.equal(isBannerNode("剩余流量：123.4 GB"), true);
  assert.equal(isBannerNode("距离下次重置剩余：12 天"), true);
  assert.equal(isBannerNode("套餐到期：2027-01-01"), true);
  assert.equal(isBannerNode("官网：example.com"), true);
  assert.equal(isBannerNode("Traffic Left: 50GB"), true);
  assert.equal(isBannerNode("🇭🇰 香港 01"), false);
  assert.equal(isBannerNode("JP-Tokyo"), false);

  const nodes = [
    { name: "剩余流量：123 GB", pinned: false, delay_ms: null, timed_out: true },
    { name: "🇭🇰 香港 01", pinned: false, delay_ms: 42, timed_out: false },
    { name: "套餐到期：2027-01-01", pinned: false, delay_ms: null, timed_out: false },
  ];
  assert.deepEqual(
    filterAndSortNodes(nodes, { query: "", hideTimeout: false, hideBanner: true, sort: "default" }).map((n) => n.name),
    ["🇭🇰 香港 01"],
  );
  // 显式搜索或作为当前选中节点时仍保留，避免隐藏用户主动查找的项
  assert.deepEqual(
    filterAndSortNodes(nodes, { query: "流量", hideTimeout: false, hideBanner: true, sort: "default" }).map((n) => n.name),
    ["剩余流量：123 GB"],
  );
  assert.deepEqual(
    filterAndSortNodes(nodes, { query: "", hideTimeout: false, hideBanner: true, sort: "default", activeName: "套餐到期：2027-01-01" }).map((n) => n.name),
    ["🇭🇰 香港 01", "套餐到期：2027-01-01"],
  );
});
