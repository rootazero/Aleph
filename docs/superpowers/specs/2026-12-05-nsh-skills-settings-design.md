# NSH Panel Skills 设置恢复设计 / NSH Panel Skills settings restoration

## 目标与范围 / Goal and scope

以 `4cc118298` 的 Skills 设置页为基准，让管理员在原生 NSH Panel 内浏览已安装技能、判断就绪状态并完成配置。设置左栏、右栏和页签继承共享 Panel 样式及实时主题、字体和语言偏好。Rust Core 决定目录、授权、配置持久化及凭据使用，Panel 把 Gateway 响应呈现为可操作的界面。

Use the Skills settings at `4cc118298` as the baseline so that administrators can browse installed skills, see their readiness, and configure them in the native NSH Panel. The settings sidebar, content pane, and tabs inherit shared Panel styling and live theme, font, and language preferences. Rust Core owns the catalog, authorization, persistence, and credential use. The Panel presents Gateway responses as actionable UI.

交付范围是「设置 → Skills」、它使用的共享 UI 接入点、Gateway 连线、对应验证与参考文档。Desktop 走原生 NSH 与 Gateway Desktop IPC，Web 入口复用同一 Skills 组件并保留现有设置路由。

The delivery covers Settings → Skills, its integration with shared UI, its Gateway wiring, verification, and reference documentation. Desktop uses native NSH and Gateway Desktop IPC. Web reuses the Skills component and retains its existing settings routes.

## 方案 / Approaches

| 方案 / Approach | 取舍 / Trade-off |
| --- | --- |
| A · 复用共享设置框架与现有 Gateway 契约，已选 / Reuse the shared settings shell and existing Gateway contracts, selected | 可直接验证功能恢复及请求去重，继续使用 Capability 修订检查和现有 RPC 的兼容行为。/ Directly verifies restored features and fewer requests while preserving revision checks and existing RPC compatibility. |
| B · 由 Core 提供聚合设置投影 / Add an aggregate settings projection in Core | 有机会减少目录和激活信息的读取次数，需要同时演进 Gateway 契约、客户端兼容和测试。仅当相同夹具的测试定位到跨接口读取成本时再评估。/ May reduce reads for status and activation. It requires Gateway contract, client compatibility, and test changes. Revisit if measurements on the same fixture attribute material cost to those reads. |

## 参考实现映射 / Reference mapping

| 来源 / Source | 采用的设计 / Application |
| --- | --- |
| `4cc118298:interfaces/webchat/src/platform/wide/views/settings/skills.rs` 及历史中英文资源 / historical English and Chinese resources | 还原标题和副标题、主要和次要动作、四个计数页签、来源分组、状态徽标、空态和详情中的管理操作。/ Restore the heading and description, primary and secondary actions, four counted tabs, source groups, status badges, empty states, and detail management actions. |
| `noop/app/ui/settings.tsx`、`noop/app/ui/theme.ts` | 用共享分组、行、选择控件和语义颜色构建设置页，映射至 Aleph 的 NSH 设置外壳与 `panelLook.tsx`。/ Use shared groups, rows, choices, and semantic colors through Aleph’s NSH settings shell and `panelLook.tsx`. |
| `nsh/examples/tasks`、`nsh/examples/gallery/demos`、`nsh.dev/apps` 本地同源材料 / local site sources | 用 NSH 原生控件和已有导航实现窄栏返回、按钮和链接。/ Use NSH native controls and existing navigation for narrow layouts, buttons, and links. |
| NSH ADR 001–009、NSH 协议、Aleph 子系统路由 / NSH protocol and Aleph subsystem routing | 通过共享响应式状态更新界面，RPC 用标准 SDK，沿用连接、授权、能力与幂等契约。/ Update views through shared reactive state and use the standard SDK for connection, authorization, Capability, and idempotency semantics. [NSH protocol](../../research/NSH_PROTOCOL_V1.md) · [Subsystem routing](../../reference/SUBSYSTEM_ROUTING.md) |

## 页面与交互 / Page and interaction

- 宽屏使用共用设置左栏和右栏，窄屏复用设置返回路径。Skills 页头把刷新设为次要动作、添加技能设为主要动作，详情和添加流程提供返回或取消。直接进入 Skills 保留已有桌面菜单和 Web 书签路径。/ Use the shared settings sidebar and content pane on wide screens and the settings back path on narrow screens. Place Refresh and Add Skill in the header as secondary and primary actions. Details and the add flow offer back or cancel. Keep the existing desktop navigation and Web bookmark routes.
- 恢复「全部」「就绪」「待配置」「已禁用」及数量。一个只读派生结果生成分类、计数和分组，保持目录返回的技能标识和来源。按历史顺序展示 Official、Aleph、Agents、Claude、Workspace，再显示稳定排序的插件与其他来源。已禁用优先于待配置，待配置依据 Core 的 `eligible` 和缺失项。激活开关显示 Capability 的配置值，状态徽标体现 Core 的技能状态；`disabled` 作用域有单独说明。/ Restore All, Ready, Needs Setup, and Disabled with counts. Derive classification, counts, and groups from one read-only projection of the returned IDs and sources. Show Official, Aleph, Agents, Claude, and Workspace in historical order, followed by consistently ordered plugins and other sources. Classify disabled before setup needs, and derive setup needs from Core eligibility and missing requirements. Show configured activation in the toggle and Core skill status in the badge, with separate feedback for the disabled scope.
- 技能行显示图标、名称、简介、状态和启停入口。详情显示适用的调用提示、主页、缺失命令／环境变量／配置／系统、可执行的依赖安装、API Key、作用域和删除。按 Core 已有规则为 `global`、`workspace` 来源提供删除确认，其余来源保留可读的来源说明。表单沿用共享文本、按钮、字段和焦点反馈。导航、状态、无结果、表单和可操作错误提示跟随中英文偏好，标识符与来源实际名称保留。主页沿用 NSH `openUrl` 的 HTTP(S) 权限及应用的 URL 校验。/ Skill rows show the icon, name, description, status, and activation control. Details show applicable invocation hints, homepage, missing requirements, supported dependency installs, API key, scope, and removal. Offer removal confirmation for `global` and `workspace` sources under the existing Core rules. Show readable provenance for other sources. Reuse shared text, button, field, and focus styles. Localize navigation, status, empty states, forms, and actionable errors in English and Chinese while displaying original identifiers and source names. Open homepages through the NSH HTTP(S) `openUrl` grant and application URL validation.

## 读取、写入与并发 / Reads, writes, and concurrency

目前 `Settings.tsx` 在挂载 Skills 时即初始化共享 Capability 模型，模型会立即列出能力，而 Core 的 `activation_entries()` 使用显式访问。Skills 页应先拿到可管理的目录快照，再启动共享模型以读取和写入激活。延迟初始化的范围限定在 Skills 页。

Today `Settings.tsx` initializes the shared Capability model as soon as Skills mounts. The model immediately lists capabilities, and Core uses explicit access in `activation_entries()`. On the Skills page, obtain a manageable catalog snapshot before starting that model for activation reads and writes. Scope deferred initialization to the Skills page.

1. 打开页面先用 `skills.status` 被动观察。目录处于 dormant 或早期 Gateway 需要显式装载时，提供目录加载动作；页头刷新走 `skills.refresh`。将目录的空、未启动、禁用、不可用和读取失败分别映射为界面状态，已加载目录在刷新期间保留。按现有 SDK 连接生命周期丢弃过期响应。/ Open with the passive `skills.status` read. Offer a catalog load action for a dormant provider or when an older Gateway needs explicit loading. Use `skills.refresh` for the header refresh. Show distinct empty, dormant, disabled, unavailable, and read-error states, retaining the last loaded catalog during refresh. Discard stale responses using the SDK connection lifecycle.
2. 通过共享 Capability 模型匹配 Core 认可的 `skill:<id>` 条目，用 `capabilities.settings.set` 提交该条目的修订号，以回执和被动状态协调开关与状态徽标。修订冲突显示当前权威值并允许重试。只有 `capabilities.settings.list` 明确返回方法不支持时，才沿用 `skills.update` 启停兼容路径。现代 Gateway 缺少可编辑条目时，保持可读状态并显示适当反馈。现有 Capability 分组和列表加载策略需检查，避免页面被动读取间接启动 Skills 提供者。/ Match the Core-authorized `skill:<id>` row through the shared Capability model. Submit its revision through `capabilities.settings.set` and reconcile the toggle and badge from the receipt and passive status. On conflict, show the current authoritative state and allow retry. Use the legacy `skills.update` activation path only when `capabilities.settings.list` reports method unsupported. If a modern Gateway lacks an editable row, keep the status readable with appropriate feedback. Check the shared Capability list loading behavior so passive navigation preserves Skills provider laziness.
3. 作用域、凭据使用 `skills.update`，依赖安装用 `skills.install_dep`。适用时消费目标匹配且字段完整的 Core 回执；旧响应不足以确认时，使用一次 `skills.status` 验证。安装与删除可能改变目录成员或覆盖源，成功后取得一份完整权威目录。每次写入沿用 SDK 的连接绑定与幂等机制。凭据用遮蔽输入，短期保存在当前表单，成功、取消或详情关闭后清空；持久状态仅保留 `api_key_set`。依赖安装以 `result.success` 判定结果。/ Use `skills.update` for scope and credentials and `skills.install_dep` for dependency installation. Use a complete Core receipt for the matching target when available. Where legacy responses cannot confirm a change, read `skills.status` once. Installation and removal may change membership or precedence, so read one complete authoritative catalog afterward. Reuse SDK connection binding and idempotency for writes. Keep the masked credential in the current form only, clear it after success, cancellation, or detail closure, and retain only `api_key_set` in persisted view state. Use `result.success` for the dependency outcome.
4. 合并忙碌期间的 `tools.changed`（`scope=skills`）与重连读回，确保外部变更及不同来源的覆盖可见。同一写入的回执、目录读取和变更事件应避免造成重复全量读取；只有能用权威快照确认已覆盖的事件才可合并省去。状态、选择和反馈按技能 ID 与当前连接核对。写入失败保留最后确认值，目录更新移除当前条目时回列表并显示对应反馈。/ Coalesce `tools.changed` (`scope=skills`) and reconnect reads while requests are in flight so external changes and source precedence remain visible. Avoid duplicate catalog reads across a write receipt, its readback, and change events. Skip an event-triggered read only when an authoritative snapshot is known to cover the event. Check status, selection, and feedback against skill ID and current connection. A write failure keeps the last confirmed value. If a catalog update removes the selected row, return to the list with feedback.

## 实施顺序和验收 / Build order and acceptance

先用设置组件和现有 SDK 连通浏览、筛选、详情和管理，再恢复凭据、依赖和空态交互；将旧流程的重复读取、旧回执处理及硬编码英文归并到同一套逻辑。控件抽取、解析函数放置、请求协调的具体实现、夹具路径及样本量由实施计划按现有源码确定。

Connect browse, filter, details, and management through existing settings components and SDK first. Restore credentials, dependencies, and empty states. Consolidate redundant reads, legacy receipt handling, and hardcoded English in the replaced flow. The implementation plan will choose small component boundaries, parser placement, request coordination, fixture paths, and sample sizes based on existing code.

| 验证 / Verification | 通过条件 / Passing condition |
| --- | --- |
| `nsh check`、原生 NSH headless / native NSH headless | 覆盖四状态与计数、来源顺序、空目录、缺失项、作用域、凭据成功及失败、依赖失败、删除保护、取消、Capability 修订冲突、旧 API 回退和重连。断言请求次数，防止无关事件或旧响应覆盖已确认状态。/ Cover the four states and counts, group order, empty catalog, missing requirements, scope, credential success and failure, dependency failure, removal guards, cancellation, revision conflicts, legacy fallback, and reconnect. Assert request counts and prevent unrelated events or stale responses from overwriting confirmed state. |
| 原生窗口和真实 Desktop IPC / Native window and real Desktop IPC | 在隔离 Gateway 与数据目录中使用真实注册方法，核对现代启停回执、重读及持久化。用 NSH 窗口核对宽窄导航、左栏和右栏、四种主题、中英文和字体比例。保留复现命令及可用的视觉证据。/ Check modern activation receipts, readback, and persistence with registered methods on an isolated Gateway and data directory. Verify wide and narrow navigation, both panes, four themes, English and Chinese, and font scale in the NSH window. Record commands and available visual evidence. |
| 兼容入口 / Compatibility entry point | 复用 `qa/nsh_s2_shell/run.py --skill-settings` 检查现有 Web 书签、实际方法调用与 TOML 持久化。/ Reuse `qa/nsh_s2_shell/run.py --skill-settings` for Web bookmarks, real method calls, and TOML persistence. |
| 前后实测 / Before-and-after measurement | 用相同机器、技能夹具、数据目录状态与采样方式，对基线 `f9e798497` 和候选版本记录 RPC 次数、打开目录与写后确认时延、修改路径代码行数。报告样本数、冷热条件、统计值及测量口径，区分 NSH 测试运行器启动与交互时延。100 倍提速和代码减半以实测报告达成情况。/ Compare `f9e798497` and the candidate on the same host, skill fixtures, data state, and sampling method. Record RPC counts, catalog-open and write-confirmation latency, and source lines on the changed paths. Report samples, cold and warm conditions, statistics, and counting rules. Measure NSH runner startup separately from interaction latency. Report progress against the 100× speed and halved-code aspirations from measurements. |

验证失败时优先用结构或类型消除错误，再考虑自动化验证。结果写入双语验收记录，并在 `FEATURE_LOCATOR.md`、`DESKTOP_SHELL.md`、`SKILLS_CAPABILITY.md` 校对入口、职责和验证路径。所有写入及提交位于 `.worktrees/nsh-restore-panel-skills` 的 `nsh/restore-panel-skills` 分支。

When verification finds a failure, prefer eliminating it through structure or types, then consider automated checks. Record results in a bilingual verification receipt and update the entry points, responsibilities, and checks in `FEATURE_LOCATOR.md`, `DESKTOP_SHELL.md`, and `SKILLS_CAPABILITY.md`. All writes and commits take place on `nsh/restore-panel-skills` under `.worktrees/nsh-restore-panel-skills`.
