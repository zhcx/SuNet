// 网络优化（内嵌 netopt）：巡检结果的界面翻译 + 主窗口弹层
//
// 后端只给结构化数据（`sections[].status` / `findings[]` / `plan[]`），文案统一在
// 这里收口：快捷面板与主窗口共用同一套口径，两边各写一份迟早分叉。
//
// 交互遵守 netopt 自身的约定 —— **先把计划摆给用户看，再由用户点确认**，
// 不在后台"顺手"改配置。

import { api, errText, type NetoptSection, type NetoptView } from "./api";
import * as ui from "./ui";
import { isPlanChanged, summarize } from "./netopt-summary";

export { isPlanChanged, planPreview, summarize } from "./netopt-summary";
export type { Issue, OptimizeSummary } from "./netopt-summary";

const STATUS_TEXT: Record<string, string> = {
  ok: "正常",
  warn: "注意",
  fail: "故障",
  unsupported: "不支持",
};

/** `info` 级别的发现不影响状态，也不该占用用户的注意力（见 netopt README） */
const LEVEL_TEXT: Record<string, string> = { warn: "注意", fail: "故障" };

function statusText(status: string): string {
  return STATUS_TEXT[status] ?? status;
}

/** 逐子系统的状态行（主窗口弹层用） */
function sectionRows(v: NetoptView): HTMLElement {
  const ul = document.createElement("ul");
  ul.className = "steps";
  for (const sec of v.sections) {
    ul.appendChild(sectionRow(sec));
  }
  return ul;
}

function sectionRow(sec: NetoptSection): HTMLLIElement {
  const li = document.createElement("li");
  const kind = document.createElement("span");
  kind.className = "kind";
  kind.textContent = sec.id;
  const text = document.createElement("span");
  const suffix = sec.supported
    ? sec.status === "ok"
      ? ""
      : `：${sec.findings
          .filter((f) => LEVEL_TEXT[f.level])
          .map((f) => f.message)
          .join("；")}`
    : `：${sec.unsupported_reason ?? "当前平台未实现"}`;
  text.textContent = `${sec.title} ${statusText(sec.status)}${suffix}`;
  li.append(kind, text);
  return li;
}

/**
 * 主窗口的「优化网络」弹层：先巡检，把结果与计划摆出来，再让用户点确认。
 *
 * @param refresh 优化结束后重拉全局状态（DNS 摘要等会变）
 */
export async function openOptimizeModal(refresh: () => Promise<void>): Promise<void> {
  const { box, close } = ui.openModal("网络优化", "zap");

  const lead = document.createElement("div");
  lead.className = "muted";
  lead.style.whiteSpace = "pre-wrap";
  lead.textContent = "正在巡检 DNS、IPv6、代理与防火墙…";
  box.appendChild(lead);

  const detail = document.createElement("div");
  detail.style.marginTop = "12px";
  box.appendChild(detail);

  const bar = document.createElement("div");
  bar.className = "modal-actions";
  const cancel = document.createElement("button");
  cancel.textContent = "关闭";
  cancel.addEventListener("click", close);
  const latest = document.createElement("button");
  latest.textContent = "回滚最近一次";
  latest.disabled = true;
  const baseline = document.createElement("button");
  baseline.textContent = "回滚到基线";
  baseline.disabled = true;
  const go = document.createElement("button");
  go.className = "primary";
  go.textContent = "一键优化";
  go.disabled = true;
  bar.append(cancel, latest, baseline, go);
  box.appendChild(bar);

  const rollback = async (to: "latest" | "baseline") => {
    const yes = await ui.confirmModal({
      title: to === "baseline" ? "回滚到首次优化前的基线？" : "回滚最近一次网络优化？",
      body: "将按 netopt 快照恢复网络配置。此操作本身也会修改系统设置，执行前会再次进行权限与计划检查。",
      confirmText: "确认回滚",
      danger: true,
    });
    if (!yes) return;
    latest.disabled = true;
    baseline.disabled = true;
    try {
      const r = await api.netoptRollback(to);
      close();
      ui.showReport(r, r.ok ? "网络优化已回滚" : "网络优化回滚结果");
      await refresh();
    } catch (e) {
      ui.toast("error", "回滚失败", errText(e));
      latest.disabled = false;
      baseline.disabled = false;
    }
  };
  latest.addEventListener("click", () => void rollback("latest"));
  baseline.addEventListener("click", () => void rollback("baseline"));

  let view: NetoptView;
  try {
    view = await api.netoptAudit();
  } catch (e) {
    lead.className = "error-text";
    lead.textContent = errText(e);
    return;
  }
  if (!view.available) {
    // 不可用的原因必须原样给出（多半是"没装 Python 3"），而不是让按钮静静地灰着
    lead.className = "error-text";
    lead.textContent = view.error ?? "网络优化组件不可用";
    return;
  }
  latest.disabled = false;
  baseline.disabled = false;
  if (!view.plan_fingerprint) {
    lead.className = "error-text";
    lead.textContent = "巡检结果缺少计划指纹，已拒绝执行；请升级内嵌网络优化组件后重试。";
    return;
  }

  const s = summarize(view);
  lead.textContent = [
    `巡检结果：${s.headline}`,
    s.actionable
      ? `发现 ${s.plans.length} 项可优化，确认后${view.needs_admin ? "需要管理员权限" : "将以普通权限本地执行"}。`
      : "当前配置已符合建议，无需改动。",
  ].join("\n");
  detail.replaceChildren(sectionRows(view));

  if (s.actionable) {
    const plan = document.createElement("div");
    plan.className = "muted";
    plan.style.marginTop = "12px";
    plan.style.whiteSpace = "pre-wrap";
    plan.textContent = [
      "将执行：",
      ...view.sections.flatMap((sec) => sec.plan.map((p) =>
        `· ${p.desc}${p.restorable ? "" : "（无法自动回滚）"}`,
      )),
    ].join("\n");
    detail.appendChild(plan);
  }

  go.disabled = !s.actionable;
  go.addEventListener("click", async () => {
    go.disabled = true;
    go.setAttribute("aria-busy", "true");
    try {
      const r = await api.netoptOptimize(null, view.plan_fingerprint);
      if (isPlanChanged(r)) {
        close();
        ui.toast("warn", "计划已变化", "系统状态已改变，请重新巡检并确认；未执行任何写入");
        await openOptimizeModal(refresh);
        return;
      }
      close();
      ui.showReport(r, r.ok ? "网络优化完成" : "网络优化结果");
      await refresh();
    } catch (e) {
      if (e instanceof Error && e.message.includes("[E4005]")) {
        close();
        ui.toast("warn", "计划已变化", "请重新巡检并确认；未执行任何写入");
        await openOptimizeModal(refresh);
      } else {
        ui.toast("error", "网络优化失败", errText(e));
      }
    } finally {
      go.disabled = false;
      go.removeAttribute("aria-busy");
    }
  });
}
