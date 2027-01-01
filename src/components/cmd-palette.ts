// 全局命令面板（Ctrl/Cmd + K）：键盘直达页面、方案、Clash 模式、测速与四层域名透视

import { icon } from "../icons";
import { esc } from "../ui";

export interface PaletteAction {
  id: string;
  label: string;
  hint?: string;
  keywords?: string;
  run: () => void | Promise<void>;
}

let overlay: HTMLElement | null = null;
let selectedIdx = 0;

export function closeCommandPalette(): void {
  overlay?.remove();
  overlay = null;
  selectedIdx = 0;
}

export function openCommandPalette(
  actions: PaletteAction[],
  onTraceDomain?: (domain: string) => void | Promise<void>,
): void {
  if (overlay) {
    closeCommandPalette();
    return;
  }
  const el = document.createElement("div");
  el.className = "cmd-overlay";
  el.innerHTML = `
    <div class="cmd-dialog" role="dialog" aria-modal="true" aria-label="全局命令面板">
      <div class="cmd-input-wrap">
        <span class="i faint">${icon.search(16)}</span>
        <input type="text" class="cmd-input" placeholder="输入命令、方案、节点，或直接输入域名（如 github.com）回车诊断…" autofocus />
      </div>
      <div class="cmd-list" role="listbox"></div>
      <div class="cmd-foot faint">↑↓ 选择 · Enter 执行 · Esc 关闭</div>
    </div>
  `;
  document.body.appendChild(el);
  overlay = el;

  const input = el.querySelector<HTMLInputElement>(".cmd-input")!;
  const listEl = el.querySelector<HTMLElement>(".cmd-list")!;
  let visible: PaletteAction[] = [];

  const buildItems = (query: string): PaletteAction[] => {
    const q = query.trim().toLowerCase();
    const base = q
      ? actions.filter((a) =>
          `${a.label} ${a.hint ?? ""} ${a.keywords ?? ""}`.toLowerCase().includes(q),
        )
      : actions;
    // 用户输入类似域名时，仅在 Clash 模块启用时置顶提供「四层分流透视」直达项
    const looksLikeDomain =
      !!onTraceDomain &&
      q.length >= 3 &&
      !q.includes(" ") &&
      (q.includes(".") || q === "localhost");
    if (looksLikeDomain && onTraceDomain) {
      const domain = query.trim();
      return [
        {
          id: `trace:${domain}`,
          label: `诊断域名「${domain}」`,
          hint: "四层透视：hosts → DNS → 系统代理 → Clash 规则",
          run: () => onTraceDomain(domain),
        },
        ...base,
      ];
    }
    return base;
  };

  const renderList = () => {
    visible = buildItems(input.value).slice(0, 60);
    if (selectedIdx >= visible.length) selectedIdx = Math.max(0, visible.length - 1);
    if (!visible.length) {
      listEl.innerHTML = `<div class="cmd-empty muted">没有匹配的命令</div>`;
      return;
    }
    // pi-lens-ignore: no-inner-html-js -- 所有动态字段经 esc 转义
    listEl.innerHTML = visible
      .map(
        (a, i) => `
        <button type="button" class="cmd-item ${i === selectedIdx ? "active" : ""}" data-idx="${i}" role="option" aria-selected="${i === selectedIdx}">
          <span class="cmd-label">${esc(a.label)}</span>
          ${a.hint ? `<span class="cmd-hint faint">${esc(a.hint)}</span>` : ""}
        </button>`,
      )
      .join("");
    listEl.querySelectorAll<HTMLButtonElement>(".cmd-item").forEach((btn) => {
      btn.addEventListener("click", () => {
        const idx = Number(btn.dataset.idx);
        const item = visible[idx];
        closeCommandPalette();
        if (item) void item.run();
      });
    });
    const activeEl = listEl.querySelector<HTMLElement>(".cmd-item.active");
    activeEl?.scrollIntoView({ block: "nearest" });
  };

  input.addEventListener("input", () => {
    selectedIdx = 0;
    renderList();
  });

  input.addEventListener("keydown", (e) => {
    if (e.key === "Escape") {
      e.preventDefault();
      closeCommandPalette();
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      if (visible.length) {
        selectedIdx = (selectedIdx + 1) % visible.length;
        renderList();
      }
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      if (visible.length) {
        selectedIdx = (selectedIdx - 1 + visible.length) % visible.length;
        renderList();
      }
    } else if (e.key === "Enter") {
      e.preventDefault();
      const item = visible[selectedIdx];
      closeCommandPalette();
      if (item) void item.run();
    }
  });

  el.addEventListener("click", (e) => {
    if (e.target === el) closeCommandPalette();
  });

  renderList();
  input.focus();
}
