# NSH Panel 恢复实施计划 / NSH Panel Restoration Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox syntax for tracking.

**目标 / Goal** 让各 Tab 共享历史 Panel 的界面体系，恢复页签布局与会话历史的可用性。 / Restore the historical Panel design across tabs and make tab layout and session history usable.

**架构 / Architecture** Rust 投影派生布局状态，Shell 序列化本地写入。现有授权接口提供归档记录，NSH 原生控件负责呈现。 / Rust projects layout state and Shell serializes local writes. Existing authorized interfaces supply archive records for native NSH controls.

**技术 / Tech Stack** Rust, NSH 0.8.0, QuickJS TSX, authenticated Desktop IPC, macOS AX, Node.

**设计 / Spec** [NSH Panel restoration design](../specs/2026-12-05-nsh-panel-layout-and-history-restoration-design.md).

## 全局约束 / Global Constraints

- 工作树使用 `.worktrees/restore-nsh-panel-settings`。 / Use the isolated worktree.
- 保持 Capability 发现、授权、现存布局格式和身份键。 / Preserve Capability discovery, authorization, the stored layout schema and identity key.
- 桌面使用原生 NSH，共享 Panel 保持现有 Web 和窄屏入口。 / Use native NSH on Desktop and preserve existing shared Web and compact entry points.
- 量化结论使用同口径实测。 / Use reproducible before/after measurements for quantitative claims.

## 审查重点 / Review Focus

- 能力快照在写入未完成时到达，最后一次编辑仍可读回。 / Capability refresh preserves the newest queued layout edit.
- 旧身份的请求和保存回执在重连后返回，新身份状态不被覆盖。 / Late reads and write receipts from old identities cannot overwrite new state.
- 归档快速切换会话和筛选只显示最新范围内的内容。 / Rapid archive selection and filter changes show the latest scoped content.
- 截断文本、未知工具格式及较大或非图片附件仍可正常浏览或保存。 / Truncated text, unknown tool formats, large attachments and non-images retain readable content or file saving.
- 系统与 Gateway 语言不同，直接打开布局或归档页也能读到 Gateway 语言。 / Direct entry honors the Gateway language when it differs from the system locale.

### Task 1: 布局与语言连线 / Layout and locale wiring

文件 / Files `interfaces/panel/src/lib.rs`, `interfaces/panel/shell/{view.ts,Shell.tsx,Settings.tsx,LayoutEditor.tsx,GatewayGeneral.tsx}`, `interfaces/panel/App.test.tsx`.

- [x] 测试 Rust 在边界移动、隐藏及下线项排序时的行为。 / Test Rust boundary moves, hiding and unavailable positions.
- [x] 用桌面宿主返回实际持久化结果，测试失败重连、重试及同一活动项的书签修复。 / Use a durable desktop host receipt and test failed-save reconnect, retry and same-active-tab bookmark repair.
- [x] 通过一次有序索引在 `LayoutEditor` 内派生行信息，仅在编辑器挂载时计算。 / Derive row affordances with one index while `LayoutEditor` is mounted.
- [x] Shell 所有布局写入走同一队列，短路同身份刷新对磁盘的重复读取。使用 `general_config.get` 按身份初始化语言，现有常规页沿用读回与语言写入。 / Serialize all Shell layout writes, reuse in-memory layout on refresh and initialize locale with the existing authorized general-config read.
- [x] 用 Panel 模型测试和 UI 夹具核验，可用设置入口独立于活动 Tab。 / Verify with the model and UI fixture, including access to Settings independently of the active tab.

### Task 2: 会话归档浏览 / Archive navigation

文件 / Files `interfaces/panel/shell/{SessionArchive,SessionArchiveSearch,Settings}.tsx`, `interfaces/panel/App.test.tsx`.

- [x] 更新 `Session history uses scoped summaries, pages, and submitted filters` 测试，首次进入读取一次 summary，选中后宽屏可见列表，窄屏返回保留筛选和页码。 / Assert one initial summary, retained list in wide mode and retained paging and filters after compact Back.
- [x] `SessionArchive` 继续接受 `sdk`、`onChatOpened`，增加 `chinese: () => boolean`。在同一挂载点保留列表、搜索和所选会话，使用 NSH 宽度和原生控件，沿用 `memory.sessions.summary`, `memory.sessions.search_summary` 和 UTC 日期边界。 / Keep one mounted list/search/selection state, use NSH sizing and controls, and retain scoped reads and UTC bounds.
- [x] 校验清除、分页、重新连接、失败重试和过期请求。 / Verify clear, pagination, reconnect, retry and stale requests.

### Task 3: 归档详情 / Archive detail

文件 / Files `interfaces/panel/shell/SessionArchivePreview.tsx`, `interfaces/panel/App.test.tsx`，复用现有归档 DTO 和附件读取。 / Reuse the current archive DTO and authorized attachment reads.

- [x] 覆盖同一会话的转录、工具、附件与迟到响应，测试未知和截断内容使用原文，拒绝读取时保留明确错误。 / Cover all three sections, stale responses, raw fallback and refusals.
- [x] 在 `SessionArchivePreview` 延续 `sdk` 和 `sessionId`，接受语言可访问器。使用 `memory.sessions.preview` 的受限数据，按原格式的角色和工具段落渲染。图片按需通过现有分块协议读取，限制总字节并沿用现有保存能力。 / Render roles and tool entries from bounded previews. Read image chunks on demand with a byte limit and retain existing save actions.
- [ ] 核验 NSH 原生和共享 Web 测试，确认 Tab 顺序、附件拒绝及会话切换状态。 / Verify native NSH and shared Web fixtures, including detail tabs, attachment denial and selection changes.

### Task 4: 统一框架、实测与参考文档 / Shared frame, measurements and references

文件 / Files `interfaces/panel/shell/{Shell,Sidebar,ChatSidebar,SettingsSidebar}.tsx`, `shared/ui_logic/src/prefs/appearance.rs`，各内置 Tab 的入口组件，`qa/nsh_prefs/settings_routes.py`, `docs/reference/{FEATURE_LOCATOR,DESKTOP_SHELL}.md`. / Includes built-in tab entry points.

- [x] 对照历史颜色、层级和控件，复用已有偏好和 NSH base 行为，将跨 Tab 的重复外观集中到共享样式，删除被替换的代码。 / Reuse current preferences and NSH base behavior to consolidate shared styles and remove duplicates.
- [ ] 运行 `nsh test interfaces/panel`, `nsh check interfaces/panel`, `node --test interfaces/panel/web/host.test.mjs`，通过现有 AX 驱动和隔离真实 Gateway 验证布局重启与有数据的归档。 / Run all Panel checks and drive layout persistence and a populated archive over desktop IPC.
- [ ] 固定构建和场景，记录前后首行、详情、布局持久化、RPC、同口径源文件行数和产物字节。校对参考文档，独立检查最终 diff 并提交已验证变更。 / Record before/after timings, RPCs, line counts and bundle sizes using fixed builds and scenarios. Update the reference docs, independently review the final diff and commit the verified changes.

macOS 控制台锁定，真实窗口与端到端性能验收待执行。已完成的自动化和 IPC 验证见回执。 / The macOS console is locked. Real-window and end-to-end performance checks remain pending. The receipt records completed automation and IPC checks. [验收回执 / Verification receipt](../runs/2026-12-05-nsh-panel-settings-verification.md)
