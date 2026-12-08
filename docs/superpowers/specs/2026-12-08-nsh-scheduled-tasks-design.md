# NSH Scheduled Tasks 工作台恢复设计 / NSH Scheduled Tasks workbench restoration

基于当前 NSH `9790458dbcd7` 与 Capability 重构前 Tauri `4cc118298`。目标是恢复 Dashboard → Scheduled Tasks 的历史布局、设置和操作，补齐现有 NSH 的状态与执行反馈。桌面和 Web 使用同一套 TSX。 / Restore the Dashboard → Scheduled Tasks layout, settings, and actions. Close gaps in status and execution feedback. Desktop and Web use the same TSX.

## 设计选择 / Approach

| 方案 / Approach | 取舍 / Trade-off |
| --- | --- |
| 已选。共用任务列表与详情布局 / Selected. Share the task list and detail layout | 复用 Panel 的页签、导航行、控件与无障碍语义。三个子页各自读取与修改 Core 数据。 / Share Panel tabs, navigation rows, controls, and accessibility semantics. Each tab reads and mutates its own Core data. |
| 各子页独立组织布局 / Give each tab its own layout | 布局首轮改动较少。三个页面各自处理选择、滚动与窄窗返回。 / Smaller initial layout change. Each tab handles selection, scrolling, and compact back navigation. |

在宽窗的 Dashboard 左栏选中 Scheduled Tasks。右侧依次显示页签栏、当前页签的任务列表和详情。任务列表与详情独立滚动。窄窗先显示列表。打开任务或新建后显示详情和返回任务列表的操作。返回保留选中 ID。调整宽度保留选择与详情草稿。页签切换和离开 Dashboard 沿用现有卸载语义。 / The wide Dashboard sidebar highlights Scheduled Tasks. The main area shows the tabs above a task list and a detail pane, with independent scrolling. Compact windows show the list first and open the detail or create view with a Back action. Returning retains the selected ID. Resizing retains the selection and draft. Switching tabs or leaving Dashboard follows the current unmount behavior.

```text
Wide      [ Dashboard sidebar ][ Cron · Session Wakeups · Heartbeat               ]
          [ Scheduled Tasks ✓  ][ new / refresh / tasks ][ details / edit / history ]

Compact   [ Back to Dashboard menu ]  →  [ tabs · new / refresh / tasks ]
                                              ↓ open task
                                         [ Back to task list · details / history ]
```

同一条 Scheduled Tasks 左栏导航覆盖 `/dashboard/tasks` 与旧 `/dashboard/cron`。两条入口按当前 NSH 习惯进入 Cron 页签。`/dashboard/heartbeat` 直接打开 Heartbeat，并高亮 Scheduled Tasks。Agent 入口仍只将预选 Agent 带入第一次新建。 / The single Scheduled Tasks navigation row covers `/dashboard/tasks` and the older `/dashboard/cron`. Both open the Cron tab, following current NSH behavior. `/dashboard/heartbeat` opens the Heartbeat tab and highlights Scheduled Tasks. The agent shortcut preselects an agent for its first new draft.

## 历史与参考项目 / Historical and reference projects

| 来源 / Source | 应用到 Aleph / Application to Aleph |
| --- | --- |
| Tauri `4cc118298` | `app.rs` 的 Dashboard 路由和 Settings 路由提供入口证据。`views/tasks.rs` 和 `views/cron/` 提供管理页布局、操作及历史字段。`views/dashboard_cron.rs` 提供独立的首页摘要。 / Dashboard and Settings routing establish reachability. The Tasks and Cron views establish the management layout, actions, and history fields. The home widget is a separate summary. [Dashboard routes](https://github.com/rootazero/Aleph/blob/4cc118298/interfaces/webchat/src/app.rs#L724) · [Tasks view](https://github.com/rootazero/Aleph/blob/4cc118298/interfaces/webchat/src/platform/wide/views/tasks.rs#L98) |
| NSH Tasks、Gallery SplitView、DatePicker / NSH Tasks, Gallery SplitView and DatePicker | 共享布局使用现有 Panel 元件及视口尺寸类。紧凑模式以任务 ID 管理目录与详情。一次性计划使用 NSH 日期和时间控件。 / Use existing Panel components and viewport size classes. Key compact navigation by task ID. Use the NSH date-and-time control for one-time schedules. [NSH Tasks](https://github.com/longbridge/nsh/tree/575f6d804/examples/tasks) · [Gallery](https://nsh.dev/gallery/) |
| Noop TaskHistory、Routines / Noop TaskHistory and Routines | 行内状态清楚显示，并在详情呈现真实失败与变更确认。投递归类和调度继续来自 Aleph Core。 / Show status in the list and expose confirmed changes and recorded failures in the detail. Aleph Core remains the source for delivery classification and scheduling. [Noop TaskHistory](https://github.com/huacnlee/noop/blob/74a2b35/app/App.tsx#L1730) · [Noop Routines](https://github.com/huacnlee/noop/blob/74a2b35/app/App.tsx#L3400) |
| NSH App Stories、Aleph ADR 和 Protocol v1 / NSH App Stories, Aleph ADR, and Protocol v1 | Reminder 的单操作反馈适合作为快捷入口参考。Aleph 用连接绑定的 Panel SDK 读写状态，Web 与原生端共用页面。 / Reminder illustrates feedback for a single action. Aleph uses the connection-scoped SDK for reads and writes and shares the UI across Web and Desktop. [Reminder](https://nsh.dev/apps/reminder/) · [NSH ADR](../../research/NSH_ADR-001~009.md) · [Protocol v1](../../research/NSH_PROTOCOL_V1.md) · [NSH feasibility report](../../research/2026-11-28-nsh-panel-wasm-replacement-feasibility.md) |

## 控件与状态 / Controls and state

| 子页 / Tab | 列表与详情 / List and details | 操作与编辑 / Actions and editor |
| --- | --- | --- |
| Cron | 名称、调度摘要、下次与上次运行、启用、运行中、停驻、逾期及连续失败。详情显示最近运行的时间、状态、耗时、投递和结构化失败。清楚区分成功、失败、超时、跳过及无记录。 / Show the name, schedule, next and previous runs, enabled, running, parked, overdue, and consecutive failures. Detail shows run time, status, duration, delivery, and structured failure. Distinguish success, failure, timeout, skip, and empty history. | 恢复每天 9 点摘要、每小时检查、周一复盘、每五分钟监控。预设先打开预填草稿，用户保存后才创建。已有三种调度、Agent、只读来源频道、提示词、时区、标签、执行会话、故障告警和一次性运行设置。补上一次性日期时间选择器，保留旧时间值的精度。提供更新、启停、恢复停驻、立即运行、确认删除和刷新。 / Restore the daily 9am digest, hourly check, Monday review, and five-minute monitor. Open a prefilled draft and create on Save. Retain all three schedule kinds, agent, read-only source channel, prompt, timezone, tags, session target, failure alert, and one-time settings. Add a date-and-time picker and preserve untouched timestamp precision. Support edit, enable, disable, resume parked, run now, confirmed delete, and refresh. |
| Heartbeat | 名称、Agent、检查间隔、下一次到期、启用、执行中及近次失败。历史显示 L1、L2、触发来源、时间、耗时、投递和错误。 / Show the name, agent, interval, next due time, enabled state, running, and recent failure. History shows L1, L2, trigger source, times, durations, delivery, and errors. | 以现有编辑器管理名称、Agent、间隔、探针工具和触发条件。保留新建、更新、启停、立即唤醒、确认删除和刷新。恢复 Core 变更驱动的刷新。 / Use the existing editor for name, agent, interval, probe tool, and trigger. Retain create, edit, enable, disable, wake, confirmed delete, and refresh. Refresh on Core change notifications. |
| Session Wakeups | 沿用会话名称、计划、状态、投递、下次与上次唤醒及最近结果。用同一套任务列表、详情和返回操作。 / Keep session names, schedule, status, delivery, next and previous wakeups, and latest outcome. Use the shared task list, details, and Back action. | 保留新建、编辑、暂停、恢复、停止、刷新和打开会话。每项操作仍通过现有作用域与幂等请求。 / Retain create, edit, pause, resume, stop, refresh, and open session through the existing scoped and idempotent requests. |

页面放置、反馈文案和精确间距沿用共享 Panel 组件。中英文都可操作，图标颜色之外有可读状态。预设沿用历史调度表达式。Cron 时区留空时显示 Core 的 UTC 默认值，用户可改填 IANA 时区。一次性计划的选择器用 UTC，保留现有显式偏移量输入和读回校验。手动触发显示 Core 已确认的排队或运行状态。 / Use shared Panel components for placement, feedback, and spacing. Support both languages and readable status beside color. Presets keep the historical schedule expressions. Show Core's UTC default when a Cron timezone is blank and allow an explicit IANA timezone. The one-time picker uses UTC and retains the existing explicit offset input and readback check. Manual triggers show the acknowledged queue or run state.

## Core 契约与并发 / Core contract and concurrency

- 每个子页维护一份来自 Core 的列表，当前选择记录 ID，详情和编辑草稿只记录各自需要的数据。刷新按 ID 对齐选择。任务被移除或权限撤销后清理失效详情。 / Each tab keeps one Core inventory and a selected ID. Detail and drafts keep their own required fields. Refresh reconciles by ID. Removal or withdrawal of access clears stale detail.
- `cron.list`、`cron.runs`、`cron.create/update/toggle/run/delete` 继续走当前连接的 Panel SDK。列表包含 Cron 当前详情所需字段。手动刷新同时更新列表与所选历史。`cron.toggle` 的 `enabled: true` 恢复停驻任务，读回确认 `parked` 已清除。 / Cron uses the current connection's SDK. The list carries the fields needed for the current detail. Manual refresh updates the list and selected history. `cron.toggle` with `enabled: true` resumes a parked job, followed by confirmation that `parked` cleared.
- Heartbeat 使用 `heartbeat.list/get/runs/create/update/toggle/wake/delete`。让现有 `heartbeat.task.changed` 通过 Protocol v1 的事件名单，沿用 Core 事件可见性检查。Wakeups 继续使用 `loop.list`、`loop.wakeup.manage` 和 `loop.wakeup.changed`。 / Heartbeat uses the existing RPC family. Admit `heartbeat.task.changed` through the Protocol v1 event list and keep Core's event visibility check. Wakeups keeps its current methods and event topic.
- 事件触发回读。合并加载、写入或编辑期间的通知，在相关操作结束后读取最新状态。连接重建和消息缺口重新取得快照。慢请求使用连接与请求顺序检查，阻止覆盖新选择。Core 确认写入后若回读失败，保留确认结果并提供刷新。 / Events invalidate the snapshot. Coalesce notifications during reads, writes, and edits and refresh after the operation. Resnapshot after reconnect and event gaps. Scope late replies by connection and request order. If a confirmed mutation cannot be read back, keep its acknowledgement and offer Refresh.
- Rust Core 管理调度、校验、权限、持久化和触发结果。现行管理员限制、session 作用域和 Core 运行时准入仍覆盖原生与 Web。 / Rust Core owns scheduling, validation, authorization, persistence, and trigger outcomes. Existing administrator restrictions, session scope, and Core admission apply to Desktop and Web.

## 实现边界 / Implementation boundaries

先连接路由、共享版式、状态和现有事件，再恢复缺失控件。替换三个子页重复的布局与无效的 Cron 刷新分支。只有在同一输入和状态规则至少有两个实际调用方时再抽取共用逻辑。首页的任务摘要保持独立。 / Wire routing, shared layout, state, and existing events first. Then restore missing controls. Replace repeated layout code and the incomplete Cron refresh path. Extract shared logic only where real callers have the same inputs and rules. Dashboard Home keeps its existing summary.

## 验收 / Verification

- 用 NSH 驱动检查两个尺寸、英文与中文、三条入口、Agent 预选、全部控件及核心生命周期。回归覆盖选择切换竞态、通知合并、重连、删除、停驻恢复、读取与写入拒绝、写入成功后读回失败，以及一次性时间原值。 / Drive both sizes, both languages, three bookmarks, agent preselection, controls, and lifecycles with NSH. Cover selection races, event coalescing, reconnect, removal, parked recovery, read and write refusal, acknowledged writes with failed readback, and unchanged one-time schedule values.
- 使用当前 Core 运行真实浏览器和本机 NSH 路径。用隔离数据核对请求、服务端状态和界面。角色测试核对 Cron 和 Heartbeat 现有读取、写入和通知权限。 / Run the real browser and native NSH paths against current Core. Verify requests, server state, and UI using isolated data. Exercise existing read, write, and event admission for Cron and Heartbeat.
- 同一设备和数据下交替测量基线与改动版。统计进入列表、打开任务、可确认的刷新与写入的请求数及端到端耗时，列出样本量、中位数、范围和失败。衡量新增功能与被替换代码的生产行数，单独计测试和文档。 / Alternate baseline and candidate on the same machine and data. Count requests and time opening the list or detail, refreshing confirmed content, and saving. Report sample count, median, range, and failures. Report production line counts for the changed scope, with test and documentation lines counted separately.
- 通过 `just panel-tsx-test`、相关 Rust Gateway 测试和 `git diff --check`。按当前实现校对 `FEATURE_LOCATOR.md` 及对应 reference 入口。 / Run `just panel-tsx-test`, relevant Rust Gateway tests, and `git diff --check`. Update `FEATURE_LOCATOR.md` and the relevant reference entry from the verified implementation.
