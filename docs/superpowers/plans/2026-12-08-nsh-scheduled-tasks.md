# NSH Scheduled Tasks 实施计划 / NSH Scheduled Tasks Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**目标 / Goal** 恢复 Dashboard 的 Scheduled Tasks 交互与运行诊断。 / Restore Scheduled Tasks interactions and execution diagnostics in Dashboard.

**架构 / Architecture** 共用 Panel 内容区、任务列表与详情布局。三个页签通过连接绑定的 SDK 读写各自的 Core 状态。 / Share Panel chrome and the task list/detail layout. Each tab reads and writes its own Core state through the connection-bound SDK.

**技术 / Tech Stack** NSH TSX、Panel SDK、Rust Gateway Protocol v1、NSH test runner、Playwright、Linux native NSH。

**设计 / Spec** [Scheduled Tasks restoration](../specs/2026-12-08-nsh-scheduled-tasks-design.md)

## 全局约束 / Global Constraints

- 历史基线 `4cc118298`，NSH 对照 `9790458dbcd7`，写入工作树 `.worktrees/nsh-scheduled-tasks`。 / Historical baseline `4cc118298`, NSH comparison `9790458dbcd7`, writable worktree `.worktrees/nsh-scheduled-tasks`.
- Rust Core 管理调度、校验、权限、持久化和触发结果。 / Rust Core owns scheduling, validation, authorization, persistence, and trigger outcomes.
- 三个页签用同一套宽窄布局。窄屏返回保留选择，尺寸切换保留草稿。页签切换沿用卸载语义。 / All three tabs share both layouts. Compact Back retains the selection and resizing preserves the draft. Keep tab unmount semantics.
- 文档中英双语，代码注释英文。快捷预设先进入草稿。一次性选择器显示 UTC，并接受显式偏移量。 / Bilingual docs, English comments. Presets open drafts. The one-time picker shows UTC and accepts explicit offsets.

## 审阅重点 / Review Focus

| 输入或故障 / Input or failure | 回归断言 / Regression assertion |
| --- | --- |
| 浏览器历史切换旧书签 / Browser history changes legacy bookmarks | `expect(scheduledNavSelected).toBe(true)`，Heartbeat 书签直接打开对应页签。 / The Heartbeat bookmark selects its tab. |
| 选中 A 时迟到的请求在 B 之后完成 / An earlier request for A settles after B | `expect(visibleTask).toBe("B")`，历史只能呈现 B。 / History displays B only. |
| 写入确认后暂时无法读回 / A write is acknowledged and readback fails | `expect(mutationCalls).toBe(1)`，显示已写入及刷新提示，刷新不重发写入。 / Show acknowledgement and recover by reading only. |
| 事件在编辑过程中重复到达 / Repeated invalidations arrive while editing | `expect(readsWhileEditing).toBe(0)`，结束编辑后回读。 / Read after closing the editor. |
| 一次性旧任务含秒和毫秒或显式偏移量 / A stored one-time schedule has subminute precision or an explicit offset | `expect(nameOnlyUpdate).toEqual({ id, name })`，改选时间才发新的 epoch 毫秒。 / Only a deliberate time change sends a new epoch value. |

### Task 1: 共用导航与工作区 / Share navigation and the workspace

**Files** `interfaces/panel/modules/Overview.tsx`, `interfaces/panel/modules/ScheduledTaskWorkspace.tsx`, `interfaces/panel/modules/{ScheduledJobs,Heartbeat,SessionWakeups}.tsx`, `interfaces/panel/App.test.tsx`.

**Interfaces** `ScheduledTaskWorkspace(props: { detailOpen: boolean; onBack: () => void; list: JSX.Element; detail: JSX.Element })` owns viewport placement and independent scrolling. Dashboard route values stay `jobs`, `tasks`, and `heartbeat`. `Tasks` derives the entry tab from a route accessor.

- [ ] 扩充 Dashboard 入口测试，验证 `tasks`、`jobs`、`heartbeat` 的高亮和初始页签，验证 390 宽打开任务、返回、再进入及 1100 宽同屏。 / Extend the Dashboard entry test to check the three route selections and initial tabs, plus compact open, Back, and reentry and wide simultaneous panes.
- [ ] 运行相应 `nsh test interfaces/panel/App.test.tsx --filter 'Scheduled Tasks'`，确认基线缺口。 / Confirm the missing behavior on the baseline.
- [ ] 在 `Overview.tsx` 归一化选中判断，并从这三条路由挂同一个 Tasks。共享工作区使用 `horizontalSizeClass`、Panel 导航行和现有反馈样式。各子页打开详情或新建时设置详情可见，返回关闭该可见状态并保留 ID。切换尺寸期间保留表单挂载。 / Normalize the Dashboard selection and mount the same Tasks for the three routes. Use `horizontalSizeClass`, Panel navigation rows, and existing feedback. Enter detail on open or create, keep the ID on Back, and keep the form mounted across resize.
- [ ] 运行新增入口测试及既有 Dashboard 路由、Heartbeat、Session Wakeups 和 Agent 快捷入口测试。 / Run the new entry test and existing routing, Heartbeat, Session Wakeups, and agent entry tests.
- [ ] 提交与共用导航和布局有关的文件。 / Commit the shared navigation and layout.

### Task 2: 接通快照、通知和写入反馈 / Wire snapshots, events, and mutation feedback

**Files** `interfaces/panel/modules/{ScheduledJobs,Heartbeat,SessionWakeups}.tsx`, `interfaces/panel/App.test.tsx`, `src/gateway/server/connection/mod.rs`, existing Gateway Protocol v1 test module.

**Interfaces** `readScheduledJobs(sdk: PanelSdk): Promise<Job[]>` and `readScheduledRuns(sdk: PanelSdk, jobId: string, limit?: number): Promise<ScheduledRun[]>` remain usable by the Home summary. `load(jobId: string | null, refreshInventory: boolean)` separates opening a known job from resnapshot. `heartbeat.task.changed` is admitted as the existing typed event. No emitted fields change.

- [ ] 增补回归，断言 Cron Refresh 重新调用 `cron.list` 和所选 `cron.runs`，Heartbeat 外部事件更新列表，编辑期间不读取，允许操作结束后读取。加入已确认写入后回读失败、选择交错、读权限撤销和断线样本。 / Add regressions for a complete Cron refresh, external Heartbeat invalidation, deferred refresh during editing, acknowledged writes with failed readback, interleaved selections, withdrawn reads, and reconnect.
- [ ] 在 Gateway 现有测试确认 `heartbeat.task.changed` 进入 v1 白名单，并验证原有可见性和写入限制。 / Exercise the existing Protocol v1 event gate and unchanged visibility and write admission.
- [ ] 先运行过滤测试确认失败。 / Run the focused tests and reproduce the gaps.
- [ ] 从单份库存按 ID 读取选择。统一入口处理显式刷新、事件、连接告警和缺口。分离写入确认与读回错误。用请求序号和当前 SDK 防止旧响应落入新选择。只在多个调用方的状态和输入相同时抽取函数。 / Resolve the selection from the current inventory. Use the snapshot entry point for explicit refresh, events and live connection gaps. Keep mutation acknowledgements separate from read errors, and gate responses by request sequence and SDK. Extract shared logic where inputs and transitions coincide.
- [ ] 运行调度 Panel 过滤测试与实际 Gateway `v1` 过滤测试。确认 Session Wakeups 既有幂等和权限路径。 / Run the targeted schedule and Gateway v1 tests, including the Wakeups idempotency and scope regressions.
- [ ] 提交快照与 Gateway 接线。 / Commit snapshot and Gateway wiring.

### Task 3: 恢复编辑器和运行诊断 / Restore editors and execution diagnostics

**Files** `interfaces/panel/modules/{ScheduledJobs,ScheduledJobEditor,Heartbeat,HeartbeatEditor}.tsx`, `interfaces/panel/{App.test.tsx,modules/ScheduledTasksFieldAudit.test.tsx}`.

**Interfaces** `ScheduledJobEditor` accepts a typed optional draft using the existing schedule union, job name and prompt. `ScheduledRun` projects `error_reason`, duration, timing, trigger, and delivery from `cron.runs`. Heartbeat run evidence comes from existing history fields.

- [ ] 增补快捷预设、日期时间编辑和运行诊断测试。断言预设展开和选中均不调用 `cron.create`，预设值为 `0 0 9 * * *`、`3600000`、`0 0 10 * * MON`、`300000`。选择一次性时间后断言 Unix 毫秒，单改名称只发送 `{ id, name }`。模拟 `error_reason`、超时、跳过、三种投递结果、运行中及停驻恢复读回。Heartbeat 测试覆盖间隔、下次运行、L1/L2 和投递。 / Add tests covering preset values and delayed persistence, one-time timestamp editing and field preservation, distinct run outcomes, parked recovery, and Heartbeat status and run phases.
- [ ] 运行调度控件和字段测试，复现基线缺失。 / Run the targeted editor and field tests to reproduce the missing behavior.
- [ ] 复用调度编辑器草稿、Agent 与频道控件。以 NSH DatePicker 的日期时间模式连接经过校验的 UTC 时刻。定期更新当前时间以呈现逾期。以 Core 状态呈现运行中、停驻、最近执行及失败详情。恢复停驻使用 `cron.toggle` 与 `enabled: true`。双语补齐相关控件。 / Reuse the editor draft, agent and channel controls. Connect NSH DatePicker date/time mode to a validated UTC instant. Update the clock to display overdue state. Present running, parked, previous run, and failure state from Core. Resume via `cron.toggle` with `enabled: true`. Localize the affected controls.
- [ ] 跑通调度生命周期与字段审核。 / Pass lifecycle and field tests.
- [ ] 提交控件与诊断。 / Commit controls and diagnostics.

### Task 4: 端到端验证、对照测量与导航文档 / Verify, measure, and update navigation docs

**Files** `docs/reference/{FEATURE_LOCATOR,SUBSYSTEM_ROUTING}.md`, `docs/superpowers/runs/2026-12-08-nsh-scheduled-tasks-verification.md`. Use existing `qa/nsh_panel_gateway.py`, `qa/nsh_panel_driver.js`, `qa/nsh_s2_shell`, and `qa/nsh_desktop_ipc_smoke.py` as fixture and transport entry points. Keep raw evidence in the isolated worktree under `.superpowers/scheduled-tasks-recon/`.

- [ ] 运行 `just panel-tsx-test`、调度和 Gateway Rust 测试以及 `git diff --check`。用真实 Chromium 宽窄屏和 Linux 原生 NSH 驱动复现三类生命周期、路由、权限和写入读回。 / Run the standard suites and use live Core for wide and compact Chromium and Linux native lifecycles, routing, authorization, and confirmed reads.
- [ ] 在相同环境交替用基线与候选包打开列表、打开详情、刷新和保存。记录确认内容的时间、RPC 数、样本量、范围、中位数与失败。量化生产改行与作用域总行数，独立统计测试文档。 / Alternate baseline and candidate packages on the same setup. Record time to confirmed content, RPC counts, samples, ranges, medians, and failures. Count production lines separately from test and documentation.
- [ ] 将已验证的界面、路由、Core 接线及验证入口写入 reference。双语记录测量及受限情况。 / Update references with verified behavior and add a bilingual verification report with measured limits.
- [ ] 让独立审阅者核对分支 diff、恢复清单、错误路径与验证结果。修复确认的问题后提交文档与验证记录。 / Independently review the branch diff, parity inventory, failure paths, and evidence. Resolve confirmed findings, then commit the references and verification record.
