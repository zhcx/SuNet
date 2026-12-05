import assert from "node:assert/strict";
import { test } from "node:test";
import { isPlanChanged, planPreview, summarize } from "../src/netopt-summary.ts";

const view = (overrides = {}) => ({
  summary: { ok: 2, warn: 1, fail: 1, unsupported: 1 },
  sections: [
    {
      id: "dns",
      title: "DNS",
      status: "warn",
      supported: true,
      findings: [{ level: "warn", message: "DNS 待优化" }],
      plan: [{ desc: "更新 DNS", restorable: true }],
    },
    {
      id: "proxy",
      title: "代理",
      status: "fail",
      supported: true,
      findings: [{ level: "fail", message: "代理异常" }],
      plan: [{ desc: "关闭 Wake on Demand", restorable: false }],
    },
  ],
  plan_fingerprint: "a".repeat(64),
  needs_admin: true,
  ...overrides,
});

test("summary keeps actionable and non-restorable plans", () => {
  const summary = summarize(view());
  assert.equal(summary.headline, "1 项注意 · 1 项故障 · 1 项不支持");
  assert.equal(summary.actionable, true);
  assert.deepEqual(summary.plans, ["更新 DNS", "关闭 Wake on Demand"]);
  assert.deepEqual(summary.unrestorable, ["关闭 Wake on Demand"]);
});

test("preview clearly warns about irreversible operations", () => {
  assert.equal(
    planPreview(summarize(view()), 3),
    "更新 DNS；关闭 Wake on Demand（1 项无法自动回滚）",
  );
  assert.equal(planPreview(summarize(view({ sections: [] }))), "没有需要改动的项");
});

test("plan drift is recognized in report and individual steps", () => {
  assert.equal(isPlanChanged({ ok: false, message: "[E4005] 网络优化计划已变化", steps: [] }), true);
  assert.equal(isPlanChanged({ ok: false, message: "执行失败", steps: [{ message: "[E4005] 计划变化" }] }), true);
  assert.equal(isPlanChanged({ ok: false, message: "[E0000] 内部错误", steps: [] }), false);
});
