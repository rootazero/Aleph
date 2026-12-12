# 模式声明与按轮执行 / Mode profiles and per-turn execution

设计已批准，基线 `ef5a27fed3`。实现与验证范围见[验收回执](../runs/2026-12-12-mode-profiles.md)。[当前模式](../../reference/MODE_SYSTEM.md) · [功能定位 §5.16](../../reference/FEATURE_LOCATOR.md#516-会话模式--session-modes) · [上轮实测](../runs/2026-12-12-auto-mode-routing.md)

Approved design against `ef5a27fed3`. See the [verification report](../runs/2026-12-12-mode-profiles.md) for the delivered behavior, measurements and limits.

## 目标与现状 / Intent and current behavior

用户希望默认 Auto 能根据交付目标选择 Chat、Code、Design 或 Work，也能手动指定。四种流程共用 Zahir 和薄 Harness。Work 专注办公。Chat 提供基础对话和澄清。用户已选择声明驱动的共用执行器，并明确无新用户输入的任务优先采用自身声明，其次继承父轮，最后使用 Chat，保留任务或成员的工具配置。

Users can leave Auto selected or pin a workflow. The primary outcome determines the mode. The selected design uses profiles and a shared executor. Unattended tasks prefer their own declaration, then the parent turn, then Chat. They retain their task or member tool configuration.

[ModeChoice](../../../src/config/types/policies/session_mode.rs) 已默认 Auto。[ModeHost](../../../src/capability/mode.rs) 已提供 `mode.route`、已安装模式的用途和指令，以及租约复验。[按轮决策](../../../src/gateway/execution_engine/turn_mode.rs) 已支持手选、历史、超时和回退。当前 Work 的路由用途是办公，执行提示却包括一般研究、频道和媒体。独立后台任务、[原生批处理](../../../src/gateway/execution_engine/run_loop/inner.rs) 和[团队](../../../src/teams/run_mode.rs) 还会借用 Work 保留工具。Chat 会延后展示团队所需的 `task_create` 等工具。必须先分开任务用途与工具呈现。

Auto already exists. Routing describes Work as office work, while its execution prompt also covers general research, channels, and media. Background runs, native batches, and teams use Work to preserve tools. Chat defers tools such as `task_create`. Task purpose and tool presentation need separate representations.

## 选择与依据 / Approaches

| 方案 / Approach | 收益与代价 / Trade-off |
| --- | --- |
| 用户选择的声明驱动共用执行器 / Selected shared executor with profiles | 从同一份声明产生路由用途、执行指引、工具呈现与交付要求。复用现有执行和恢复路径，步骤顺序由模型判断。 / One profile supplies routing purpose, guidance, tool presentation, and delivery criteria. The model chooses the steps in the existing loop. |
| 各自实现执行器 / Separate executors | 可强制阶段转换。每个执行器都要处理取消、恢复和扩展契约。四个场景目前都能用已有工具和模型完成。 / Enforces stages at the cost of additional cancellation, recovery, and extension contracts. |
| 只改提示和回退 / Prompt and fallback edits | 改动小，但路由声明、任务工具与执行提示仍可独立漂移。 / Smaller diff, with independent definitions that can drift again. |

| 参考仓库与证据 / Reference and evidence | 采用的约束 / Application |
| --- | --- |
| Cordis `62a4329` · `packages/core/tests/service-dispose.spec.ts:420` | 替换服务时保护在用的绑定。复用 Zahir 的所有权和租约。 / Keep one binding per active decision through existing Zahir ownership and leases. |
| pi `8d91521bf` · `packages/durable/src/harness/generation.ts:574` · `packages/coding-agent/test/suite/virtual-models.test.ts:80` | 借鉴恢复记录与虚拟选择的分离。Aleph 在同轮重试时沿用执行模式。 / Separate the user's choice from the recorded outcome. Aleph reuses the same mode on turn recovery. |
| deepseek-harness `da0d984253` · `packages/core/tools/src/index.ts:482` · `packages/plan/plan-mode/tests/integration.spec.ts:119` | 工具按作用域解析，模式指引独立于授权。 / Resolve tools by scope and keep authorization independent of workflow guidance. |

## 执行契约 / Execution contract

保留 `ModeChoice::Auto` 和 `Fixed(SessionMode)`。`SessionMode` 只有四个可执行值。每个内置模式在 Rust 中声明一次稳定 ID、公开用途、主流程与子任务指引、工具呈现策略、交付要求。模式目录、选择校验、路由候选和提示装配都从已安装的声明读取。只把 ID 和公开用途提供给路由模型。复用 `ProjectionHost::modes()` 和现有安装、替换、移除接口。现有宿主的用途和附加指令覆盖仍有效，工具策略由受信任的内置类型限定。保留历史 ID 与协议拼写。

Keep `ModeChoice::Auto` and `Fixed(SessionMode)`. Each of the four built-ins declares its ID, public purpose, primary and delegated guidance, presentation policy, and delivery criteria once in Rust. Derive discovery, validation, candidates, and prompt assembly from installed profiles. Expose only IDs and purposes to the router. Keep the existing host API for purpose and instruction overrides. Trusted built-ins own tool policy. Preserve wire IDs.

| 模式 / Mode | 行为与交付 / Behavior and delivery |
| --- | --- |
| Chat | 回答、解释、讨论或澄清。允许按需发现工具。无明确交付目标时优先澄清。 / Answer, explain, discuss, or clarify. Discover tools on demand. |
| Code | 读懂工程，按请求实现、调试或审查，报告改动、验证与未验证处。沿用现有开发工具和可选 Worker。 / Inspect the project, implement, debug, or review as requested. Report changes and verification limits. Keep existing development tools and optional workers. |
| Design | 明确视觉需求，生成或调整原型，复用预览、元素反馈与交付能力。 / Establish a visual brief, build or revise the prototype, and use existing preview, element feedback, and delivery tools. |
| Work | 制作或整理文档、表格、周报、排期和办公通信。核对来源与缺项，按要求返回内容或交付文件。 / Prepare office documents, spreadsheets, reports, schedules, and correspondence. Check sources and gaps. Return requested text or files. |

按主要交付目标区分“解释周报指标”“写周报”“开发周报生成器”“设计周报页面原型”。流程指引不强制创建文件、调用工具或自行外发。保留现有专业工具与交付入口。模式不授予任何权限。

Distinguish explaining a report metric, writing a report, coding a report generator, and designing a report prototype. Guidance never requires an unnecessary file, tool call, or external send. Existing specialized capabilities remain available under Core authorization.

## 选择、继承和恢复 / Selection, inheritance, and recovery

下表按优先级应用。每次运行只生成一个带来源的决策。用户偏好与执行结果分开存储。

Apply the first matching rule. A decision records its origin. Keep the selected preference separate from the outcome.

| 入口 / Entry | 规则 / Rule |
| --- | --- |
| 同轮恢复、重试或合入的补充输入 / Resume, retry, or merged follow-up | 复用运行记录中的具体模式，不再路由。旧快照缺值时用 Chat。 / Reuse the recorded mode without routing. Legacy snapshots with no mode use Chat. |
| 独立后台、团队、批处理、委托 / Unattended, team, batch, or delegated run | 受信任任务声明优先，其次用已确认的父轮执行模式，否则用 Chat。无模型路由。保留成员、任务或父轮工具配置。 / Use a trusted task declaration, else the resolved parent mode, else Chat. Keep the task, member, or inherited tool configuration. Skip inference. |
| 直达工具与本地命令 / Direct tools and local commands | 保持原权限检查和不路由行为。需要记录模式的直达工具使用固定选择或 Chat。 / Preserve permission checks and skip routing. Record a fixed mode or Chat for direct tools. |
| 新用户轮次 / New user turn | 本次显式选择优先，其次会话，再次全局，缺省 Auto。保留已保存的固定选择。排队消息成为新轮次时再决策。 / Prefer the request, session, then global setting. Default to Auto. Honor saved fixed choices. Decide queued input when its own turn starts. |

只有新用户轮次的 Auto 才调用 `mode.route`，每轮最多一次。延续现有可见历史、记忆开关、附件类别、提供商代次、五秒上限与剩余时间约束。无文本、无法判断、超时、路由不可用或非法结果时使用 Chat 并记录原因。取消或总预算到期终止运行。明确选定、继承或恢复的模式已卸载时返回可见错误。需要 Chat 时若其不可用同样报错。任何情况都不借 Work 兜底。

Only Auto on a new user turn may invoke `mode.route`, at most once. Preserve history visibility, memory settings, attachment categories, provider generation, and the lesser of five seconds and the remaining budget. Empty text, uncertain intent, route timeout, unavailability, or invalid output falls back to Chat with a reason. Cancellation and exhausted turn budgets stop execution. Missing required profiles fail visibly, including a missing Chat fallback.

## 实现边界与设计建议 / Implementation boundaries and proposed choices

以下由设计者提出，供审阅。 / The following choices are proposed for review.

1. 让 Core 从同一租约快照取得本轮声明与工具呈现，复验路由器和所选模式，再交给现有执行循环。固定选择也走同一声明解析。轮内不混用替换前后的声明。恢复时按[运行快照](../../../src/session/events.rs) 的 ID 重新验证当前可用性，沿用原决策，重新取得有效声明。持久化记录不保存可执行租约或私有提示。

   Resolve the profile and presentation from one lease snapshot. Validate the router and selected mode before execution. Use the same profile resolution for fixed choices. An active turn retains its profile. Recovery revalidates the recorded ID and loads its current profile. Persist neither live leases nor private instructions.

2. 把工具呈现建模为使用模式配置或保留调用方配置。任务无论选到哪个模式都保留已授权工具配置、现有通用延后规则和 `tool_search`。子代理沿用父轮工具视图。禁止从未受信任的客户端元数据推导任务身份、父轮或权限。保持团队排队和禁止用户在团队会话改模式的约束。

   Represent presentation as applying the profile or preserving the caller's configured tools. Preserve existing shared deferrals and discovery. Children retain the parent view. Derive task identity and parentage from trusted Core paths. Preserve team queuing and rejection of user overrides in team sessions.

3. 在[定时任务](../../../src/tasks/cron/config.rs)和[团队协调任务](../../../src/tasks/coordination/mod.rs)的原有创建、更新、存储与派发路径支持可选的具体模式。定时任务在现有 SQLite 的任务 JSON 中保存 `execution_mode`。团队任务使用 `CoordTask.metadata.execution_mode`。创建时缺省表示未声明。更新时省略保持原值，`null` 清除。Core 在 RPC 和工具共用的写入边界验证具体 ID 和可用性，拒绝 `auto` 和未知值，派发时重新校验。个人偏好和旧团队的系统 Work 标记都不构成声明。保留历史运行快照及个人固定选择。

   Store an optional `execution_mode` in the existing cron job JSON or `CoordTask.metadata.execution_mode`. Omission on create means no declaration. On update, omission preserves the value and `null` clears it. Validate installed concrete IDs at the shared write boundary for tools and RPCs. Reject `auto` and unknown values. Check availability again at dispatch. Ignore personal preferences and old team stamps as task declarations. Preserve historical runs and personal choices.

4. 任务来源只反映在运行记录中。团队会话保持只读选择。Core 用 `fixed_mode` 返回当前受控模式，优先使用匹配的活动运行或最近运行的实际模式，尚无运行时使用 Chat。旧记录按原模式展示。禁止把其他运行的结果显示为本轮。保留 Panel、TUI 的锁定行为，改正固定 Work 的提示。此变更限于 Aleph 原生执行。外部 ACP 会话继续由外部执行器控制，对明确指定 Aleph 模式的外部目标，在派发前报告不支持，避免静默忽略。

   Keep task outcomes separate from preferences. Team sessions remain locked. Project the active or latest matching mode through `fixed_mode`, defaulting to Chat before any run. Preserve historical modes and prevent stale results from crossing run IDs. Keep Panel and TUI locks. External ACP sessions retain their own executors. Reject explicit Aleph mode declarations for those targets before dispatch.

无需新增用户可选模式、远程安装 API、第二套注册表、确定性意图分类器或独立的 Harness。具体 Rust 类型名、文件拆分和测试夹具由实现者选择。

No additional user-facing modes, remote installation API, second registry, deterministic intent classifier, or separate Harness. The builder owns Rust names, file layout, and fixtures.

## 已确认的调度边界 / Confirmed scheduling decisions

- **仅明确委托才继承。** 子代理、直接委托和同一循环的批次沿用父轮已解析的模式。Core 在交接时绑定父轮结果，跨重启的循环随已有循环状态保存该 ID，供[重建批次请求](../../../src/looping/runtime.rs)读取。旧状态缺值时用 Chat。仅在某次对话中创建、排期或入队不产生父子关系。Code 对话中创建的独立周报任务须声明 Work 才按办公流程执行。

  **Only explicit delegation inherits.** Bind the resolved parent ID at handoff to children, direct delegates, and batches of the same loop. Persist the ID with durable loop state for request reconstruction. Use Chat for legacy missing values. Creating, scheduling, or queuing a detached job during a conversation creates no parent link.

- **新运行读取新声明。** 同一运行的重试和恢复保留原模式。团队调度器重派、崩溃后的新运行或下一次定时触发读取最新声明，即使带入上次未完成的内容。按[调度器归属](../../../src/gateway/resume_coordinator.rs)判定恢复路径。已经开始的运行不受后续编辑影响。

  **New runs read current declarations.** Retain the mode for retries and recovery of the same run. A scheduler creating a new run after failure, restart, or a new firing reads the current declaration, even when carrying forward unfinished output. Edits never change a running turn.

- **工作流 Agent 步骤可以声明模式。** [步骤定义](../../../src/workflow/def.rs)支持可选 `execution_mode`。与模型、推理深度独立校验。[编译器](../../../src/workflow/compile.rs)把它写入生成的协调任务，后续使用同一派发逻辑。澄清和聚合步骤拒绝此字段。现有未声明模式的工作流仍可加载。

  **Workflow agent steps can declare a mode.** Validate optional `execution_mode` separately from model and thinking settings. Lower it to the generated coordination task. Reject it on clarify and collect steps. Existing workflows load without the field.

## 验收与证据 / Acceptance and evidence

- 先用基线测试重现后台、团队、批处理强制 Work 与办公提示不一致。通过可穷举的类型和行为测试覆盖声明、继承、缺省、清空、恢复、并发替换、卸载、无效输入、权限拒绝、取消和上下文隔离。对比最终提示、首轮可见工具、实际调用和历史回读。团队保留 `task_create` 等协议工具，未授权工具仍不可执行。

  Reproduce the Work defaults and inconsistent guidance first. Test declaration, inheritance, absence, clearing, recovery, replacement, removal, malformed input, denial, cancellation, and history isolation. Inspect final prompts, visible tools, calls, and history. Team protocol tools remain available within existing grants.

- 复用 [Gateway 回放](../../../qa/auto_mode_gateway.py)、[双通道验证](../../../qa/auto_mode_dual.py)和[分类样本](../../../qa/auto_mode_cases.jsonl)。增补相同主题不同交付物、追问、换题及非办公任务。验证符合条件的用户 Auto 至多一次路由，其余入口零次。脚本化模型只证明连线。真实模型独立记录混淆矩阵、回退和用量，未测部分明确标注。使用 DeepSeek 时仅选 Flash 系列。

  Reuse the linked Gateway, transport, and classification fixtures. Add matched topics with different outcomes, follow-ups, switches, and non-office tasks. Count router calls. Scripted responses prove wiring only. Report real model confusion, fallbacks, and usage separately. Identify unmeasured cases. Use only Flash variants for DeepSeek.

- 在同一机器、构建参数、样本和模型条件下对比基线与候选。分别报告样本数、路由和端到端首响的中位数与 p95、工具 schema 字节、生产代码行数。生产行按两版变动文件并集与全仓相同范围统计，排除测试与生成文件，单列删除和新增。逐项报告百倍提速和代码减半目标是否达到。禁止用减少模型调用的样本冒充同路径加速。更新 [FEATURE_LOCATOR §5.16](../../reference/FEATURE_LOCATOR.md#516-会话模式--session-modes)、模式参考和受影响的子系统入口。

  Compare the baseline and candidate on the same host, build settings, samples, and model. Report counts, median and p95 routing and first-response times, schema bytes, and production lines. Use the union of changed files and matching repository scopes. Separate additions and deletions. Exclude tests and generated code. Evaluate 100× speed and half-size targets independently. Separate avoided calls from same-path speedups. Update the locator, mode reference, and affected subsystem entries.
