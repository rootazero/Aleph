# NSH 智能体标签页恢复 / Restoring the NSH Agents tab

日期 / Date: 2026-12-06 · 历史基线 / Historical baseline: `4cc118298` · 当前基线 / Current baseline: `673504549d`

## 目标与范围 / Goal and scope

在共享 NSH Panel 中恢复历史桌面智能体页的左侧目录和右侧五页。宽屏同时显示目录和详情，紧凑布局沿用 Panel 的列表到详情流程。智能体的状态、持久化和授权由 Rust Core 管理，Panel 通过现有 SDK 调用已授权的 Capability。会话、调度和工具状态从智能体页进入现有工作区。

Restore the historical desktop Agents directory and its five detail pages in the shared NSH Panel. Wide layouts keep both panes visible. Compact layouts use the Panel’s list-to-detail navigation. Rust Core owns state, persistence, and authorization. The Panel invokes granted capabilities through its SDK. Session, scheduling, and tool status actions open their existing workspaces.

范围以历史智能体标签页和当前 NSH 已有操作为准。团队、Dashboard 和聊天保留各自的工作区。Desktop 使用 NSH 原生运行时，共享 Web Panel 继续使用同一套视图。

The scope covers the historical Agents tab and preserves its current NSH actions. Teams, Dashboard, and Chat retain their workspaces. Desktop uses the native NSH runtime and Web uses the shared Panel views.

## 方案选择 / Approaches

| 方案 / Approach | 影响 / Trade-off |
| --- | --- |
| **恢复双栏并接入现有工作区 / Restore the split view and link existing workspaces** | 用户已选择。现有授权与行为可复用，仅为目的地增加必要的导航上下文。 / Selected by the operator. Reuses existing behavior and authorization, with only the navigation context each destination needs. |
| **集中到智能体标签页 / Consolidate inside Agents** | 会话、调度和工具状态都留在同一标签页，需要增加按智能体限定的视图及其各自的生命周期。 / Keeps all three workflows in one tab and requires agent-scoped views and their lifecycles. |

## 对照与实现依据 / Evidence and design references

| 来源 / Source | 采用的设计 / Design applied |
| --- | --- |
| `4cc118298:interfaces/webchat/src/components/agents_sidebar.rs` 和 `platform/wide/views/agents/` | 目录与详情并存，恢复创建、类型筛选、默认选择、身份编辑、文件、技能、通道和团队。 / Keep the directory and details visible together and restore the historical controls and five pages. |
| Noop `app/ui/sidebar.tsx::SidebarRow` | 一套侧栏行表达选中、悬停和长标题，使用 Aleph `NavigationRow` 表达。 / Use one row primitive for selection, hover, and long labels, implemented with Aleph’s `NavigationRow`. |
| NSH `examples/tasks/pages/TaskList.tsx` 与 `examples/tasks/App.tsx` | 用稳定标识为原生列表项设键，按选择挂载详情，适配紧凑布局。 / Use stable native list keys and mount detail content on selection, with a compact navigation path. |
| NSH App Stories 与 `docs/research/2026-11-28-nsh-panel-wasm-replacement-feasibility.md` | 验证实际应用受众所用的原生交互。Aleph 复用同一份 TSX，采用桌面原生回放和共享 Panel 测试。 / Exercise native interaction in the delivered application. Aleph reuses its TSX views and verifies them through native desktop replay and shared Panel tests. |
| `docs/research/NSH_ADR-001~009.md` 与 `docs/research/NSH_PROTOCOL_V1.md` | 沿用宿主与 Core 分界、结构化 RPC、连接作用域与现有 Capability 权限。 / Keep the host/Core boundary, structured RPC, connection scope, and existing capability permissions. |

## 当前缺口 / Current gaps

| 场景 / Workflow | 历史与当前对照 / Historical and current comparison | 恢复方式 / Restoration |
| --- | --- | --- |
| 目录与生命周期 / Directory and lifecycle | 历史宽屏目录常驻，创建和默认项在目录内。当前 `Agents.tsx` 在目录与详情间切换，`AgentManage.tsx` 承担创建、改名、默认项和删除。 / The historical wide roster was persistent and held create and default controls. The current workspace alternates between roster and details, with a separate management surface. | 将创建与默认项放回目录，删除留在详情标题栏。使用共享布局，保留刷新和错误恢复。 / Return create and default selection to the roster and delete to the detail header. Reuse shared layout and retain retry. |
| 概览 / Overview | 历史在概览内编辑全部设置。当前 `AgentSettings.tsx` 由独立设置页挂载，管理页另有改名入口。 / The historical Overview held all editing. Settings and rename currently live in separate surfaces. | 将字段编辑和权限反馈合并进概览，共用一次详情读取及现有更新能力。 / Consolidate the editor and access feedback into Overview with a shared detail read and the existing update capability. |
| 文件、技能、通道和团队 / Files, Skills, Channels, and Teams | 当前使用对应的历史 RPC，已有文件操作、技能刷新和关系视图。 / The current views use the corresponding historical calls and already support file operations, skill refresh, and relationships. | 保留现有能力，补足固定文件、可见状态和五页布局。 / Preserve current capabilities and complete fixed-file coverage, visible states, and the five-page layout. |
| 会话、调度和工具状态 / Sessions, scheduling, and tool status | Sessions、Dashboard Jobs 和 Trace 已存在，各自通过 Shell 进入。 / Sessions, Dashboard Jobs, and Trace already have Shell entry points. | 复用目的地，传递选中的智能体身份。 / Reuse each destination and hand off the selected agent. |

## 布局与控件 / Layout and controls

| 区域 / Surface | 可见行为 / Behavior |
| --- | --- |
| 左栏 / Directory | 共享 Panel 框架和导航行。新建可展开，含 ID、名称、四种原型 `assistant`、`expert`、`maker`、`companion`、创建、取消和失败反馈。筛选全部、通道、独立。列表显示表情、名称、通道和默认标记，保持选中状态。默认智能体选择器在底部。保留刷新和可重试状态。 / Shared Panel frame and navigation rows. Expandable create form with ID, name, the `assistant`, `expert`, `maker`, and `companion` archetypes, submit, cancel, and error. All, Channel, and Standalone filters. Rows show identity, bindings, and default status. Default selector sits below the roster. Refresh and retry stay available. |
| 详情头 / Detail header | 显示选中身份和默认标记。删除需确认且默认项不可删。五页采用共享 `PanelTabs`。紧凑布局提供返回目录。 / Show identity and default status. Confirm deletion and disable it for the default agent. Use shared `PanelTabs` for the five pages and provide a return action in compact layouts. |
| 概览 / Overview | 同页可编辑表情、名称、描述、主模型与访问控制。ID 只读。显示继承默认模型、当前目录缺失的模型和未知已授权用户。按已编辑字段提交，反馈访问设置是否即时生效。若 Core 已确认写入但回读失败，显示已保存、待确认，并允许重试回读。 / Edit emoji, display name, description, primary model, and access inline. Show the read-only ID, inherited default model, unavailable model selections, and unknown admitted principals. Patch changed fields and report live access application. If Core acknowledged the write and read-back fails, show the pending confirmation and offer a read-back retry. |
| 文件 / Files | 使用现有工作区文件 RPC。可选择、创建和保存 `SOUL.md`、`IDENTITY.md`、`AGENTS.md`、`TOOLS.md`、`HEARTBEAT.md`，并继续显示当前已支持且允许操作的其他文件。展示文件名、字节数、加载失败与保存结果。 / Reuse workspace file RPCs to select, create, and save `SOUL.md`, `IDENTITY.md`, `AGENTS.md`, `TOOLS.md`, and `HEARTBEAT.md`. Keep other files already supported by the view. Show file name, size, load errors, and save outcome. |
| 技能 / Skills | 搜索、逐项启停、保存和现有刷新操作。延用默认启用、以 blacklist 记录禁用的 Core 语义。 / Retain search, toggles, save, and refresh, using Core’s enabled-by-default blacklist semantics. |
| 通道与团队 / Channels and teams | 只读绑定和成员关系列表。团队展示名称、负责人、成员数和状态。空结果、失败、权限不足分别显示。 / Show read-only bindings and memberships. Team rows show status, leader, and member count. Distinguish empty, failed, and permission-denied reads. |

宽屏示意 / Wide layout sketch

```text
┌─ Agents ───────────────┬─ Reviewer ★ ─────────────── Delete ──┐
│ New agent      Refresh │ Overview  Files  Skills  Channels  Teams │
│ All / Channel / Stand. │ Identity · Primary model · Access   │
│ Main ★                 │                                    │
│ Reviewer     [channel] │ Sessions · Scheduled jobs · Tool status │
│ Default agent     ▾    │                                    │
└────────────────────────┴────────────────────────────────────┘
```

## 连线与状态 / Wiring and state

- 复用 `Shell.tsx` 模块入口、`PanelWorkspace`、`PaneFrame`、`NavigationRow`、`PanelTabs` 和共享设置控件。已挂载的智能体工作区负责所选 ID、详情页和目录筛选。宽屏默认显示首个可见智能体，紧凑布局从目录进入详情。调整宽度或刷新成功且当前项仍可见时保留选择。切换智能体、删除或连接变更时清除旧草稿，以连接代次、智能体 ID 和请求校验回包。默认项变更成功后刷新目录标记和删除资格。 / Reuse the Shell entry point, shared frame, navigation rows, tabs, and settings controls. The mounted Agents workspace owns agent selection, page, and directory filter. Wide layouts initially show the first visible agent. Compact layouts enter details from the roster. Keep a visible selection across resize and successful refresh. Clear old drafts after agent changes, deletion, or reconnection. Validate responses against connection generation, agent ID, and request. Refresh badges and delete eligibility after a successful default change.
- `agents.list/get/create/update/delete/set_default`、`agents.files.list/get/set`、`agents.bindings`、`agents.teams`、`skills.status`、`users.list`、`providers.catalog` 已有 UI 调用。保留 `skills.refresh`。编辑走 `PanelSdk` 与现有 Rust Core 处理器。合并独立改名和附加设置页面中的重复身份编辑。 / The current modules already call these operations. Keep `skills.refresh`, route edits through `PanelSdk` and Core, and consolidate the separate rename and extra settings editors into the identity form.
- Shell 将一次性导航参数交给目的工作区。会话复用宽屏会话工作区和紧凑 Sessions，通过调用者作用域内的 `sessions.list { agent_id }` 筛选，保留当前对话。调度打开新建 Cron 任务编辑器，按当前可见目录确认智能体后预选。若智能体已删除或无法确认，说明原因并要求明确选择。Dashboard 的普通入口沿用现有导航。 / Shell passes a one-use intent to the destination. Open the wide Sessions workspace or compact Sessions using the caller-scoped `sessions.list { agent_id }` filter and preserve the current conversation. Open the new Cron job editor and preselect the agent after checking the visible roster. If the agent was deleted or cannot be confirmed, explain why and require an explicit selection. Regular Dashboard navigation keeps its existing behavior.
- 工具状态进入现有 Dashboard Trace，并显示移交的智能体。已有经过授权的任务 ID 时可回放该任务。缺少任务 ID 时显示现有实时流，并提示回放所需的任务 ID。实时流仍按现有 Core 权限推送，界面明确它的作用域。 / Tool status opens the existing Dashboard Trace with the handed-off agent shown as context. When an authorized task ID is available, replay that task. Otherwise, open the live feed and explain that replay needs a task ID. The live feed retains Core’s existing visibility rules and the interface states its scope.
- 复用目的地已有选择逻辑。若验证发现权限表与运行约束不符，在既有 Core Capability 边界内修复，并为同类差异增加自动校验。 / Reuse destination selection logic. If verification uncovers a permissions mismatch, correct it at the existing Core capability boundary and automate a check for recurrence.

## 验收与交付 / Verification and delivery

| 验收阶段 / Stage | 可复核证据 / Reproducible evidence |
| --- | --- |
| 当前基线 / Current baseline | `nsh check interfaces/panel` 退出码 0；`nsh test interfaces/panel/App.test.tsx --filter Agent --jobs 2` 通过 5/5，其中 3 个直接覆盖智能体目录和设置。六个智能体 UI 模块合计 839 行。 / Type check exit 0. Focused run passed 5/5, including 3 direct Agents scenarios. The six Agents UI modules total 839 lines. |
| 共享交互 / Shared behavior | 覆盖宽窄布局、五页与工作区入口、创建、默认项切换、删除、空态及授权拒绝、部分写入和过期结果。通过原生和 Web 的 Shell 入口验证调度预选，再普通访问 Dashboard 检查导航参数已消耗。 / Cover both layouts, the five pages, workspace links, creation, default changes, deletion, empty and denied reads, partial writes, and stale results. Verify the scheduled-job landing through the native and Web Shell paths, then open Dashboard normally to confirm the handoff was consumed. |
| 桌面成品 / Desktop artifact | 复用 `qa/nsh_s2_shell/session_restart.py` 的真实 Gateway、窗口和无障碍回放设施，以隔离状态在原生 NSH Desktop Shell 上验证宽窄布局、创建、回读、撤销及 Core 拒绝动作。记录实际运行平台。 / Reuse the real Gateway, window, and accessibility replay infrastructure in `qa/nsh_s2_shell/session_restart.py`. Run both sizes, create, read-back, reversible actions, and Core-denied actions in the native NSH Desktop Shell against disposable state. Record the platform exercised. |
| 性能与体量 / Performance and size | 在同一平台、视口、目录数据和操作序列下比较当前基线与候选版本的目录筛选、切换详情、开页耗时和读取次数。沿用 `qa/nsh_panel_parity.py` 的采样口径，以智能体场景采集 10 次预热和 30 次测量，报告中位数、P95 和测量范围。分别统计智能体模块和新增共享改动的源码行数。 / Compare filter, selection, and page timings and read counts using the same platform, viewport, roster, and action sequence. Follow the parity harness’s sampling protocol with an Agents scenario that collects 10 warmups and 30 measured runs. Report the median, P95, and measurement scope. Count Agents source lines separately from shared changes. |
| 文档与提交 / Docs and commit | 回放后按最终实现校对 `FEATURE_LOCATOR.md` 和相关 reference，记录恢复覆盖、真实测量与待证项。在 `.worktrees/nsh-agents` 的独立分支提交。 / After replay, update the feature locator and relevant reference docs with verified coverage, measurements, and any open evidence. Commit on the isolated branch under `.worktrees/nsh-agents`. |

验证采用最低成本的永久修复。优先以状态模型消除非法组合，再用类型检查或自动交互回放捕捉回归。性能与代码量按实测报告。

Use the lowest-cost permanent fix for a failed check. First eliminate invalid state combinations, then use type checks or automated interaction replay to prevent recurrence. Report performance and size from measurements.
