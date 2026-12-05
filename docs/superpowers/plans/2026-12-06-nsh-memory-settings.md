# NSH Memory Settings Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Restore the historical Memory & Knowledge settings and diagnostic interactions in the shared NSH Panel. / 在共享 NSH Panel 恢复历史记忆设置及诊断交互。

**Architecture:** `Settings` routes to the existing Memory view within the shared shell. A field inventory drives its draft and sparse update, the existing Capability settings model owns activation, and the three diagnostics use their own scoped requests. Gateway continues to own configuration, authorization, and runtime state. / 设置外壳负责路由，字段清单驱动草稿和局部更新。既有 Capability 模型处理启停，三个诊断独立请求。Gateway 持有配置、权限和运行态。

**Tech Stack:** NSH TSX, Panel SDK, Rust Gateway JSON-RPC, NSH headless tests, Node Web host tests.

**Spec:** [2026-12-06-nsh-memory-settings-design.md](../specs/2026-12-06-nsh-memory-settings-design.md)

## Global Constraints / 全局边界

- Work on `fix/nsh-memory-settings` in `.worktrees/nsh-memory-settings`. Use `4cc118298a232ae0f442c85806f3aec70f9b0106` as the historical UI baseline. / 工作留在隔离分支，以此历史提交为界面基准。
- Keep eight groups, 30 supported editable controls, fixed sqlite-vec information, and three independent diagnostic disclosures. Reuse existing Gateway methods, authorization, settings scroll, locale, typography and theme. / 保持八组、30 个控件、只读后端和三个独立诊断区。复用现行 RPC、权限、滚动、语言、字体及主题。
- Code comments in English, user-visible strings and reference changes in Chinese and English. / 注释用英文，界面和参考文档中英双语。

## Review Focus / 审阅重点

- Legacy values and unknown siblings survive unrelated saves. / 更新其他字段保留旧值和未识别的同级字段。
- `f32` readback rounding and a newer value from another client are distinguishable. / 分辨浮点回读舍入和其他客户端的新值。
- Late responses and repeated clicks never clear a newer draft or submit twice. / 迟到结果和重复点击不清除草稿或重复提交。
- Member config denial leaves scoped diagnostics usable. / 受限成员可访问其作用域诊断。
- A visible personal corpus with data works when the default corpus is empty. / 默认语料为空时可查看有数据的个人语料。

## Task 1 — Connect the settings form / 连线配置表单

**Files:** `interfaces/panel/shell/memorySettings.ts`, `interfaces/panel/shell/GatewayMemory.tsx`, `interfaces/panel/shell/Settings.tsx`, `interfaces/panel/shell/CapabilityActivation.tsx`, `interfaces/panel/App.test.tsx`.

**Interfaces:** `GatewayMemory(props: { sdk: PanelSdk; chinese: () => boolean; fontFactor: () => number; capabilityModel: CapabilitySettingsModel | null })`. The field inventory in `memorySettings.ts` owns the explicit field paths and localized labels. `memory_config.get/update` and `CapabilityActivation` keep their existing integration contracts.

- [x] Change the existing Memory fixtures and tests to expect one `memory_config.get` on entry, a single activation path using `capabilities.settings.set`, no memory update for activation, and sparse updates including only the edited fields. Assert a saved float such as `0.35` matches `Math.fround(0.35)` in readback. Add exact invalid-input, double-submit, external-readback mismatch, and stale-connection assertions. / 先改设置测试和 fixture，覆盖上述值和错误路径。
- [x] Run `nsh test interfaces/panel --filter 'Gateway memory'`, recording the expected missing restored controls or differing RPC calls. / 记录预期失败。
- [x] Define the 29 form fields using the spec inventory. Edit the existing Gateway view to load on entry, validate only changed values, serialize save/readback, and retain drafts on error. Move the existing Capability control into Basic Settings. Use the shared locale, controls, and width/font behavior. / 按清单恢复字段、布局和回读流，复用启停。
- [x] Run the filtered tests and `nsh check interfaces/panel`. Include the form and its tests in the integration commit. / 通过定向测试和类型检查，随集成提交收录配置表单。

## Task 2 — Restore scoped diagnostics / 恢复作用域诊断

**Files:** `interfaces/panel/shell/MemoryDiagnostics.tsx`, `interfaces/panel/shell/GatewayMemory.tsx`, `interfaces/panel/App.test.tsx`.

**Interface:** `MemoryDiagnostics(props: { sdk: PanelSdk; chinese: () => boolean })`. Use `query`/`limit: 10` for trace, `limit: 20` and selected `agent_id` for dreaming, `limit: 25` and `include_distilled` for corrections.

- [x] Extend the scoped diagnostics test for admin refusal, three independent disclosures, distinct global daily and scoped run/synthesis results, fallback to a visible corpus, and toggle-refetch with `include_distilled: false`. Include old optional run fields and a delayed response superseded by corpus change. / 扩展现有定向测试，验证独立状态、语料选择、过滤与乱序。
- [x] Replace the shared report state with independent disclosure/request state, render the spec fields and localized empty/error states, and invalidate older responses when a request is superseded. / 恢复三个面板及影响可见性的返回字段。
- [x] Run NSH tests and `nsh check interfaces/panel`. Include the diagnostics and their tests in the integration commit. / 通过验收，随集成提交收录诊断。

## Task 3 — Verify through Gateway and hosts, update references / 联调与文档

**Files:** `src/gateway/server/connection/mod.rs`, `qa/nsh_s2_shell/{run.py,web-panel.cjs}`, `docs/reference/{FEATURE_LOCATOR,MEMORY_SYSTEM}.md`.

- [x] Run `just panel-tsx-test`. / 运行完整 Panel 验证入口。
- [x] Exercise sparse writes and readback across isolated Gateway restart, authenticated member denial and scoped diagnostics. Validate populated and foreign-partition results in Core fixtures and Panel fixtures. / 验证实际 Gateway、授权与重启回读，用 Core 与 Panel fixture 验证含数据及跨分区场景。
- [x] Exercise native and Web hosts. Compare controls, production LOC, request counts and measured timings against the baselines. / 验证两类宿主，以基线对比覆盖、请求和行数，记录实测耗时。
- [x] Review the full diff and update both reference documents for the active settings path, field ownership and supported historical behavior. / 复核变更并校订两份双语参考文档。

### Acceptance results / 验收结果

- Real Chromium exposed the missing v1 registration for `capabilities.settings.list` and `.set`. The shared Desktop IPC and Web v1 method table now mounts both existing methods. The live member session received `-32000` for both settings reads and could invoke all three scoped diagnostics. / Chromium 真实宿主发现 v1 方法表遗漏。桌面 IPC 和 Web v1 现在共用两个既有启停接口。成员会话的两项管理读取返回 `-32000`，三项作用域诊断可发起请求。
- `just panel-tsx-test` passed 293 NSH tests, the TSX type check, and 51 Node tests. The existing Core handler test binary passed 19 tests with one opt-in browser test skipped. Populated and foreign-partition results were tested with fixtures. The real fresh-host data exercised the empty diagnostic states. / NSH 293 项、类型检查、Node 51 项通过。既有 Core 测试二进制通过 19 项，跳过 1 项需单独启用的浏览器测试。含数据及外部分区场景由 fixture 验证，真实新宿主验证诊断空状态。
- macOS covered a 1,200-point light English view and a 690-point dark Chinese view with large text. Five desktop visits and saves measured 330.98 ms and 285.28 ms at the median through the accessibility harness. Chromium covered wide and 390 px layouts and recorded one 46.03 ms click-to-readback save. These timings describe the test paths, including the host automation. / macOS 覆盖 1,200 点浅色英文与 690 点深色中文大字号。通过无障碍工具测量五次进入和保存，分别为 330.98 ms 和 285.28 ms 中位数。Chromium 验证宽屏及 390 px，单次点击到回读耗时 46.03 ms。这些数值包含自动化操作本身。
- Identical loopback Gateway probes took 31 samples per build. The baseline and restored builds respectively measured 0.09/0.28 and 0.27/0.40 ms p50/p95. One four-group write per build measured 27.67 and 5.50 ms. Both persisted across restart, rejected an invalid type atomically, and preserved sibling values. Single write samples do not establish a throughput change. / 两个构建均在环回 Gateway 进行同样的 31 次采样，读取 p50/p95 分别为 0.09/0.28 与 0.27/0.40 ms。单次四组写入分别为 27.67 与 5.50 ms。两组均通过重启回读、非法类型原子拒绝和同级字段保留。写入仅各采样一次。
- The worktree graph refresh completed with 171,172 nodes and 397,459 edges. / 工作树语义图谱刷新完成，得到 171,172 个节点和 397,459 条边。
