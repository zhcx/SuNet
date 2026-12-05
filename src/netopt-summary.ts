import type { ApplyReport, NetoptView } from "./api";

export interface Issue {
  section: string;
  level: "warn" | "fail";
  message: string;
}

export interface OptimizeSummary {
  headline: string;
  issues: Issue[];
  plans: string[];
  unrestorable: string[];
  actionable: boolean;
}

/** 把后端巡检结构翻译为快捷面板与主窗口共用的纯展示数据。 */
export function summarize(v: NetoptView): OptimizeSummary {
  const issues: Issue[] = [];
  const plans: string[] = [];
  const unrestorable: string[] = [];
  for (const sec of v.sections) {
    for (const f of sec.findings) {
      if (f.level === "warn" || f.level === "fail") {
        issues.push({ section: sec.title, level: f.level, message: f.message });
      }
    }
    for (const p of sec.plan) {
      plans.push(p.desc);
      if (!p.restorable) unrestorable.push(p.desc);
    }
  }
  const parts: string[] = [];
  if (v.summary.warn) parts.push(`${v.summary.warn} 项注意`);
  if (v.summary.fail) parts.push(`${v.summary.fail} 项故障`);
  if (v.summary.unsupported) parts.push(`${v.summary.unsupported} 项不支持`);
  return {
    headline: parts.length ? parts.join(" · ") : "全部正常",
    issues,
    plans,
    unrestorable,
    actionable: plans.length > 0,
  };
}

export function planPreview(s: OptimizeSummary, limit = 3): string {
  if (!s.plans.length) return "没有需要改动的项";
  const head = s.plans.slice(0, limit).join("；");
  const more = s.plans.length > limit ? `等 ${s.plans.length} 项` : "";
  const warning = s.unrestorable.length ? `（${s.unrestorable.length} 项无法自动回滚）` : "";
  return `${head}${more}${warning}`;
}

/** 父进程预检或提权侧复检发现计划漂移；此时没有任何写入。 */
export function isPlanChanged(report: ApplyReport): boolean {
  return !report.ok && (
    report.message.includes("[E4005]") ||
    report.steps.some((step) => step.message.includes("[E4005]"))
  );
}
