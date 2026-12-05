# 阶段 5 前端报告：状态管理、渲染与交互优化

> 日期：2026-12-05　平台：Windows（本机实测）　范围：`src/main.ts`、`src/tabs/hosts.ts`、`tests/ui/smoke.test.mjs`

## 1. 目标与结论

提高前端状态一致性、渲染效率与操作可靠性，同时**不删除任何已经有效的保护机制**。本轮完成后：

- `npm run check` 通过（tsc 干净）
- `npm test` 通过（7/7）
- `npm run test:ui` 通过（**19/19**，原 14 + 新增 5）
- 现有交互不回退（全部原有用例继续通过）

## 2. 保留的既有机制（未改动）

- `refreshState` 的 `refreshing` 单飞 + `refreshQueuedDeep` 合并补跑。
- `renderGeneration` 异步刷新代际保护（慢旧请求不能覆盖新标签页）。
- 同页刷新保留 `scrollTop`；`renderTabs` 只构建一次（`tabsBuilt`）。
- 各标签页已有的草稿保存：代理页 localStorage `sunet.proxyDraft.v1`、DNS 页模块级 `draft`、方案编辑弹窗局部 `draft`。
- `ui.esc` / `textContent` 的安全渲染；`ui.withBusy` 的按钮忙碌态。
- `openModal` 关闭时摘除 document 级 keydown，避免监听残留。

未整体拆分 `AppState`：当前规模（单窗口 + 5 标签）下，拆分多个 store 会引入跨 store 同步与更多一致性问题，收益低于风险；改为在**渲染与请求边界**做收敛（单飞刷新、代际保护、增量更新、统一焦点恢复），达到“避免重复拉取 / 局部操作不触发全局刷新 / 旧请求不覆盖新状态 / 并发不竞争写入”的目标。

## 3. 具体改动

### 3.1 `src/main.ts`

1. **`TabUpdate` 增量更新钩子**：`TABS` 增加可选 `update(root, ctx)`。同一标签页后台刷新时，若该页实现 `update` 并返回 `true`，就在**现有 DOM 上打补丁**，不再 `replaceChildren` 整块重建——大列表不重排，输入焦点与草稿天然保留；返回 `false` 则回退整块渲染。
2. **焦点/光标恢复**：新增 `captureFocus(view)` / `restoreFocus(snap)`。整块重渲（切页或未实现 update 的页）时，按元素 `id` 恢复 `activeElement` 与 `selectionStart/End`；**只恢复焦点与光标，不改写输入值**，因此不会破坏“清除代理草稿”等既有语义。
3. **测试钩子**：仅当 `window.__test` 存在时暴露 `window.__sunetRefresh(deep)`，用于验证并发合并与后台刷新保焦点；生产环境不生效。

### 3.2 `src/tabs/hosts.ts`

1. **新增区草稿**：模块级 `draft { ip, host, comment, resolve }`，注入输入框 `value` 并在 `input` 事件实时写回；添加成功后清空。跨后台刷新/切页回来都能还原（此前任何 `ctx.refresh(true)` 都会清空）。
2. **`updateHosts(root, ctx)` 增量更新**：仅刷新状态行（`#hs-status`）与表格；用 `signatureOf(entries)` 判断条目是否变化，变化才重建 `tbody`；**不触碰新增/编辑输入框**，故保住正在输入的内容与焦点。
3. **大列表窗口化**：`drawRows` 由 `renderTable(root, view, ctx, reset)` 驱动，`ROW_CAP=300` 先渲染前 300 条，其余用「显示更多（还有 N 条）」按钮每次再放 300 条，避免一次性构建上千 `<tr>` 的卡顿。
4. **防重复提交**：新增 `guard(btn, fn)`——同一按钮在异步操作完成前忽略后续点击，结束时**恢复原 `disabled` 状态**（只读页按钮本来 disabled，不会被误解锁）。已用于「添加 / 批量屏蔽 / 清空 / 导入 / 写入系统 hosts」。

### 3.3 `tests/ui/smoke.test.mjs`

- 测试桩扩展：`get_app_state` 支持 `__test.delayState`；`hosts_list` 返回 `__test.hostsEntries` 并按条目数计算 `stats`。
- 新增 5 个用例：表单草稿/焦点跨后台刷新、并发刷新合并（6 并发 → 1–2 次 `get_app_state`）、大列表窗口化与「显示更多」、连点添加只提交一次、Hosts 内容 XSS 转义不执行。

## 4. 测试结果（Windows 本机实测）

| 命令 | 结果 |
| --- | --- |
| `npm run check` | 通过（tsc exit 0） |
| `npm test` | 7 passed / 0 failed |
| `npm run test:ui` | **19 passed / 0 failed**（新增 5） |

## 5. Tauri 异步调用语义（本轮明确）

- **不能假设 `AbortController` 能取消已发起的 `invoke`**：Tauri 命令一旦调用即执行，前端无法中途取消。
- 可“取消/忽略”的只是**结果的应用**：用 `renderGeneration` 代际号丢弃过期渲染结果；在业务层用请求状态位（如代理页 `enabling`、按钮 `guard` 的 `dataset.busy`）避免重复提交。
- 必须**等待完成**的操作：`hostsApply` / `proxySet` / `dnsApply` / `netoptOptimize` / `netoptRollback` 等系统写入，均在 await 后才刷新与提示；期间按钮置忙，防重复。

## 6. 前端安全

- 复核所有动态 HTML 注入点（Hosts 内容、订阅内容、配置名称、域名、日志、错误消息）：表格单元格、状态、诊断结果、订阅列表均经 `ui.esc` 或 `textContent`。
- 新增回归用例：将 `<img onerror>` 与 `<script>` 作为 Hosts 主机名/注释写入，断言 `window.__xss` 未被赋值且尖括号按文本显示。

## 7. 剩余风险 / 未覆盖

1. **虚拟滚动未做**：大列表采用“分页/显示更多”而非真正虚拟滚动；极端超大列表（数万条）仍建议后续上虚拟滚动。
2. **焦点恢复依赖稳定 `id`**：动态生成且无 id 的控件无法回填焦点（当前业务表单均有 id）。
3. **并发压力**：并发刷新合并有单测覆盖，但真实多来源事件风暴未做压测。
4. 除 Hosts 外的标签页仍整块重渲（靠草稿 + 焦点恢复兜底），未全部改为增量更新。
5. UI 测试依赖宿主浏览器（Windows 用 msedge/chrome），未在 CI 的 headless chromium 之外环境验证。

## 8. 变更文件清单

- `src/main.ts`
- `src/tabs/hosts.ts`
- `tests/ui/smoke.test.mjs`

（另：`docs/audit/REPAIR_PLAN.md` 追加本阶段执行状态。）
