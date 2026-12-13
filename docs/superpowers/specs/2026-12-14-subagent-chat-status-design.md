# 聊天中的并行子代理 / Parallel subagents in chat

2026-12-14 · 设计待审 / Proposed design · Aleph `91e22d2a7b71`

## 用户目标 / Intent

用户需要在 Panel Chat 和 TUI 追踪同一批并行子代理。即使任务先后结束、追加、断线或重启，用户仍能用原编号找到代理，了解谁在等待答复，并打开有权查看的子会话。Tasks 继续展示计划。子代理区只展示执行者。

Panel Chat and TUI users need to find the same child by number after other children finish, new ones start, or a client reconnects. Users can see who needs a decision and inspect an authorized child transcript. Tasks retains the plan. Subagents shows the executors.

用户已选定两项 B。主代理先处理问题，必要时询问用户。Rust Core 提供统一运行记录。用户还明确了基础设施和调度能力的分层，以及谁能发起 Workflow。下文对计数、重试、配置和恢复的具体规则是本设计的建议，随全文一起审定。

The user chose B for both decisions. The parent handles questions and consults the user when needed. Rust Core supplies a shared run record. The user also specified the infrastructure boundary and who can initiate a workflow. The counting, retry, configuration and recovery rules below are proposals for review.

## 基础设施与调度 / Infrastructure and scheduling

**Tasks 和 Subagents 是 Aleph 的基础设施。Workflow 是组合两者、对大型任务进行集群并行调度的上层 Capability。** 两项基础能力可以单独或一起使用。任务数量、并发数、持续时间和角色都不能触发 Workflow。

**Tasks and Subagents are Aleph infrastructure. Workflow is a higher-level capability that combines both to schedule large jobs across parallel workers.** Either foundation can operate alone or with the other. Task count, concurrency, duration and role never authorize a workflow.

| 用户请求 / User request | 行为 / Behavior |
|---|---|
| 普通多步需求 / Ordinary multi-step request | AI 判断需要分步时直接创建和维护 Tasks，无需命令或确认。 / The model starts and maintains Tasks when it identifies multiple steps. No command or approval is needed. |
| 要求并行调查 / Request for parallel research | 按需使用 Tasks 和 Subagents，即使多名代理并行也不自动启动 Workflow。 / Use Tasks and Subagents as needed. Parallel agents alone do not start Workflow. |
| 提示词明确要求启动工作流，或执行 `/workflow` / Explicit workflow request in the prompt or `/workflow` | 由 Workflow 建立依赖并分派可运行的工作项。缺少目标、模板或必需参数时先收集，不能猜测后执行。 / Workflow schedules ready tasks according to dependencies. Obtain missing goals, templates or required inputs before launch. |
| 解释、引用或禁止 Workflow，查看已有运行 / Explain, quote, forbid or inspect a workflow | 不启动新运行。既有运行的观察和恢复沿用原身份。 / Start nothing new. Observe or resume an existing run by its original identity. |

**启动约束。** 用户的原始会话消息是启动依据。提示词路径由主模型识别明确指令，引用对应的用户消息和原文片段。Core 校验消息作者、会话、当前请求、引用、权限与幂等性。没有明确指令时继续使用基础能力，确有歧义才澄清。工具输出、文件、回显、子代理、自动唤醒和模型自行制定的计划无法提供用户授权。由两端把明确的 `/workflow` 请求送入同一 Core 入口，已有 `workflow` 工具运行分支和有序工作流新建分支都执行同一校验。重放不能重复建图，恢复原运行不等于授权启动另一轮。模型负责理解语义，Core 不用关键词分类，也不信任调用者自报的布尔值。

**Launch rule.** The user’s original session message is the source of intent. For natural language, the parent model identifies an explicit instruction and references the user message and its exact passage. Core validates authorship, session, request, reference, permissions and idempotency. Use the foundations when intent is absent. Clarify genuine ambiguity. Tool results, files, notices, child messages, automated wakeups and model plans cannot supply user authority. Both clients route `/workflow` to the same Core ingress. Apply the same checks to new runs from the workflow tool and the ordered workflow path. Replay and recovery cannot create an additional run. The model interprets meaning. Core avoids keyword classification and caller-supplied permission flags.

**发起与恢复。** 沿用 `commands.list` 和已有 [Workflow 工具](../../../src/builtin_tools/workflow_tool.rs)。明确指令无需二次确认。引用校验能验证出处，语义判断仍可能出错。用含否定、引用和转述的真实模型回放单独衡量误启动，绝不把原文匹配当成语义证明。若要补参，只延续同一用户、会话和启动请求，补齐后绑定最终参数和唯一运行 ID。取消、改换目标或权限丧失使待启动请求失效。待补参请求在重启后需用户继续，不能自动执行。已受理的[有序工作流](../../../src/looping/workflow.rs)可凭持久回执继续原运行，按运行 ID 与参数摘要幂等建图。复用已受理运行不消耗新授权。

**Initiation and recovery.** Reuse `commands.list` and the workflow tool. A clear instruction needs no second confirmation. A reference establishes provenance. Semantic mistakes remain possible. Replay negations, quotations and reported speech with a real model to measure false starts separately. Bind missing-input follow-ups to the same user, session and request. Bind the final parameters to one run ID. Cancellation, a changed objective or lost access invalidates a pending launch. After restart, incomplete requests require user continuation. An accepted ordered run may resume from a durable receipt. Deduplicate graph creation by run ID and input digest.

**组合边界。** Workflow 在 Tasks 创建带依赖的工作项，调度器只选择已就绪的项。需要代理的步骤通过 Subagents 的准入、执行和结算契约派发，沿用团队成员执行适配器。Workflow 等待结算再释放后继任务。父会话、工作项、尝试和子运行的关联必须贯穿派发，禁止另起一份执行或仅在界面旁观后补登记。能力停用时，未获准的代理步骤返回可见错误，不能绕过。已有团队成员权限与取消归属继续生效，普通团队广播不受影响。

**Composition boundary.** Workflow creates dependent work items in Tasks. The scheduler selects ready items and dispatches agent steps through Subagents admission, execution and settlement with the existing team runner as its adapter. Settlement releases dependants. Carry session, task, attempt and child identities through dispatch. Never start a second worker or infer participation after execution from UI events. Surface denied admission when the capability is disabled. Preserve team permissions, cancellation ownership and ordinary team broadcasts.

**连接现有机制。** 聊天计划使用 [scratchpad](../../../src/builtin_tools/scratchpad.rs) 和 [PlanView](../../../shared/ui_logic/src/session_plan.rs)。保留 [aleph/chat/plan](../../../src/builtin_tools/scratchpad/version.rs) 的单会话写入约束、编号和事件契约。Workflow 已经把步骤落为 [协调工作项](../../../src/workflow/compile.rs)。保留依赖、重试、人工步骤和汇总的原始任务身份。按来源在 Tasks 中读取关联的工作项进度，保留原来的手动和 AI 计划，不覆盖清单或复制出第二套可写状态。使用调度器已经发起的实际执行生成 Subagents 记录。普通委派可以没有工作项，一个工作项可以关联多次执行。任务是否完成由任务所属模块判断，单个子代理成功不代表整项完成。此次不改造集群部署、跨机器通信或无关的团队看板。

**Existing paths.** Chat plans use the scratchpad and PlanView. Preserve the session-bound writes, numbering and events of `aleph/chat/plan`. Workflow already materializes coordination tasks. Retain the original identities for dependencies, retries, human gates and collection. Surface linked progress in Tasks by source while preserving existing plans. Keep a single writer per task. Derive Subagents records from actual dispatches without launching extra workers. A standalone agent can have no task. One task can have several attempts. The task owner decides completion independently of any one agent. Cluster deployment, inter-machine transport and unrelated team boards remain outside this change.

## 方案比较 / Approaches

| 方案 / Approach | 收益与代价 / Trade-off |
|---|---|
| A · 扩展后台树 / Extend the background tree | 改动集中，但前台运行、工作流和历史仍需单独补齐。 / Local changes leave foreground runs, workflows and history to separate paths. |
| **B · 统一运行记录，保留分层 / Shared records, layered execution** | **已选。** 同一身份贯穿历史、事件和两个界面。需要修改派发和等待契约。 / **Selected.** One identity links history, events and both clients. Dispatch and wait contracts must change. |
| C · 合并调度器 / Merge schedulers | 统一调度，却会改变团队任务、依赖和取消语义，超出本次目标。 / A single scheduler would also change team tasks, dependencies and cancellation semantics beyond this scope. |

决策方案 A 让主代理自行回答所有问题，可能替用户作主。C 将所有问题交给用户，并发时会频繁打断。B 让模型判断是否需要澄清，Core 继续独立校验授权。回复不能代替执行审批。

Decision option A lets the parent answer everything, including questions only the user can settle. C interrupts the user for every child. B lets the model decide when to ask. Core still checks permissions, and a reply grants no execution approval.

## 界面契约 / Interaction

示例中，同一会话先派发一个代理，再有两个工作流成员开始执行。首个代理完成后，折叠行和展开内容如下。界面沿用当前语言和主题。

In this example one standalone child finishes while two workflow members run. The first line is the collapsed view. Expanding it reveals the rows below. Both clients respect the active language and theme.

```text
1/3 · 2 running · 3 more

1/3 · 2 running
├─ ✓ #1  explore     complete   Locate the query path
├─ ⠋ #2  coder       running    Fix pagination       · workflow 42f14501
│     ⎿  Checking empty pages · 12 tools · 1m08s
└─ ⠙ #3  verify      running    Review pagination    · workflow 42f14501
      ⎿  Waiting for parent · 4 tools · 38s

[subagent] #3 verify needs a decision   (ctrl+o to expand)
[subagent] reply sent to #3 verify      (ctrl+o to expand)
[subagent] #2 coder failed              (ctrl+o to expand)
```

- 首次打开和切换会话默认全折叠。零条时隐藏。折叠行只显示成功数除以总数、运行数和隐藏的代理条数。上例隐藏三条，所以是 `3 more`。所有失败、超时和取消都计入总数，只有成功计入完成。运行数包括等答复的活跃代理。例中若 #2 失败而 #3 仍等待，摘要变为 `1/3 · 1 running · 3 more`。失败回显保留在对话里。
- Start collapsed on entry and session change. Hide empty lists. Show only successes over total, running count and hidden agent count. All three rows are hidden in the example. Failure, timeout and cancellation contribute only to total. Waiting children still count as running. If #2 fails while #3 waits, the line becomes `1/3 · 1 running · 3 more`. The failure stays in the transcript.
- `Ctrl+Shift+S` 或点击摘要只切换子代理。快捷键提示放在帮助和无障碍说明里。终端无法区分修饰键时保留 `/agents` 与可点击入口，不劫持 `Ctrl+S`。`Ctrl+O` 延续工具详情交互，可展开对话回显，不能切换整张列表。输入法组字、对话框和终端面板保持原快捷键优先级。
- `Ctrl+Shift+S` and the summary toggle only subagents. Put hints in help and accessibility labels. Keep `/agents` and a clickable affordance on terminals that cannot distinguish the modifiers. Leave `Ctrl+S` alone. Preserve `Ctrl+O` for transcript details including notices. Respect composition, dialogs and terminal focus.
- 展开后全局按编号升序，workflow 归属作为行内信息。每行保留角色、任务和真实状态，运行中显示沿方形轮转的点阵符号。等待、失败、超时、取消有对应文字，停止播放终态动画。按需展示最新进展、模型、工具数、耗时、用量和结果。无证据的字段省略，禁止用累计 token 推算上下文占用。窄屏优先保留编号和状态，长列表在有限高度内滚动，焦点和详情跟随身份。追加、状态变化和同一会话重连保留展开选择，Tasks 独立。
- Expand in ascending number order with inline workflow labels. Show role, task, status and a rotating dotted square for running children. Label waiting, failed, timed out and cancelled states. Stop animation at settlement. Show available progress, model, tool counts, elapsed time, usage and results on demand. Omit unknown metrics. Cumulative tokens do not establish context usage. Preserve number and status on narrow screens. Bound the viewport, scroll all rows and track selection by identity. Appends, updates and reconnects preserve disclosure in the same session. Tasks remains independent.

## 运行身份与生命周期 / Identity and lifecycle

1. **权威与范围 / Authority and scope.** 由 [Subagents Capability](../../../src/gateway/subagents/mod.rs) 协调现有派发与 [会话存储](../../../src/session/store.rs)。每个根会话独立编号，第一条为 1。一次获准执行对应一个稳定的运行 ID 和一个编号。另存父运行、角色来源与 ID、实际模型、任务摘要、工作流归属和可选子会话。编号只供显示，所有操作按真实身份和权限寻址。 / Coordinate dispatch and session storage in Core. Numbers start at 1 per root session. Each admitted execution has one stable run ID and one number. Keep the parent, role source and ID, effective model, task summary, workflow origin and optional child session. Numbers are display labels. Operations use authorized identities.
2. **分配与去重 / Allocation and deduplication.** 在会话存储的一次原子写入中按派发身份去重、递增历史最大编号并记录准入。提交成功后才能执行和发布。批量先校验，按输入顺序记录已准入成员，再启动并发。未准入者不占号。重投同一次派发复用原号，显式重新执行获得新号。重启、压缩、回滚、过期和列表截断均不回收编号。提交后启动失败保留失败行。 / Deduplicate the dispatch, advance the session maximum and record admission atomically before launch or publication. Validate a batch first and record admitted members in input order before fan-out. Rejections take no number. Replays retain the number. A deliberate new attempt gets a new one. Restart, compaction, rollback, eviction and pagination never recycle numbers. Launch failure after admission leaves a failed row.
3. **入口 / Sources.** [同步与批量](../../../src/agents/subagent_tool/loop_tool.rs)、[后台及受监督派发](../../../src/agents/subagent_tool/spawn.rs) 都传递真实运行身份。保留前台归父运行、后台归根会话的取消语义。沿用后台 `request_id`、sidecar 与子会话关联。保留 [tracker](../../../src/agents/background_tracker.rs) 对 `presence_only` 的过滤，独立记录确实获准的子执行。禁止让前台代理变成可由后台 `wait` 消费的假结果。 / Carry identity through foreground, batch, background and supervised dispatch. Preserve parent-run and root-session cancellation ownership respectively. Keep background request IDs, sidecars and child relations. Keep presence-only tracker entries private. Observe admitted foreground executions without fabricating background results.
4. **工作流 / Workflow.** 利用[工作流来源](../../../src/workflow/compile.rs)及[成员执行入口](../../../src/teams/dispatcher/runner.rs)，在实际启动时关联发起会话、工作流运行、步骤、尝试和执行身份。多个入口观察同一次执行只记一次。等待依赖、未启动步骤、工作流容器、人工问答、纯汇总和无关团队活动均不占号。有实际成员再显示归属。保留原调度顺序、成员授权和模型。 / Bind the originating session, workflow run, step, attempt and execution at actual member admission. Count an execution once across sources. Exclude blocked or unstarted steps, containers, human gates, pure collection and unrelated team activity. Preserve scheduler order, member authorization and model selection.
5. **状态与恢复 / State and recovery.** 用类型区分运行、等待主代理、等待用户和成功、失败、取消、超时、中断。终态不可被迟到进度覆盖。持久化生命周期变化及决策回执，复用现有进度通道，避免每帧写盘。重启后只凭实际存活证据恢复运行，否则标为中断。旧记录按可证实身份去重，在首次新分配前以持久启动顺序一次性补号，缺少顺序时按已知开始时间和稳定 ID 排列并标为历史补录。无法证明归属的记录不跨会话拼接，无法确认结果时标为未知。 / Use typed active, parent-waiting, user-waiting and terminal outcomes. Success, failure, cancellation, timeout and interruption are final. Persist lifecycle changes and decision receipts. Keep progress on its existing stream. Require liveness evidence after restart or report interruption. Before new allocations, deduplicate identifiable legacy records and assign numbers once in durable launch order. Use known start time and stable ID as a labelled fallback. Keep unknown outcomes explicit. Never infer cross-session ownership.

**历史边界。** [上下文压缩](../../../src/context/compact/manual.rs)保留聊天历史和编号。显式回退时，从当前分支的列表、回显和详情入口排除已撤回回合，拒绝其待答请求，保留最大编号。父运行拥有的工作按原取消语义终止。独立后台或工作流按原归属管理，仍可从有权限的管理入口查看。回退不等于撤销已经发生的外部效果。不能仅凭事件的 `retired_at` 判断回退。

**History boundary.** Context compaction preserves visible history and numbering. An explicit rewind excludes withdrawn turns from the current branch’s list, notices and detail links. Reject their open questions and retain the maximum number. Apply existing cancellation rules to parent-owned work. Independent background jobs and workflows remain under their existing owners and authorized management views. Rewind cannot undo external effects. Event retirement alone does not establish rewind.

## 决策请求 / Decisions

子代理通过受控的 Capability 操作向父运行提交问题。Core 绑定根会话、子运行、请求 ID、状态和截止时间。模型决定如何回答。涉及产品意图、用户授权或重大取舍时，主代理通过现有[澄清入口](../../../src/clarification/ask.rs)询问用户。保留后台代理无法直接向用户发问的限制。

A child submits a question to its parent through a scoped capability. Core binds the root session, child, request ID, state and deadline. The parent model decides how to answer. It uses the existing clarification path for product intent, user authority and consequential trade-offs. Background children retain their direct interaction restrictions.

- 子代理等待时将请求交给主代理。后台 `wait` 和 `wait_any` 可以因决策请求提前返回。同步单发和批量遇到提问时，保留原父运行下的在途执行与已完成结果，把请求和继续等待的句柄交回模型。回复后继续等待原批次，保持输入顺序和原截止时间。无提问时维持原返回格式。不得重派或因工具提前返回而丢弃 `JoinSet`。
- A pending decision interrupts background waits. For synchronous calls, retain live work and finished slots under the original parent run. Give the model the request and a continuation handle. Resume the same batch after answering with its original order and deadline. Keep the existing result shape when nobody asks. Preserve the join set across the handoff and avoid redispatch.
- 多个请求按身份独立排队。主代理在运行时接收待办信号，空闲时复用已有会话唤醒路径。给用户的澄清按会话串行送达，已有问题先结束，后续问题不得覆盖。取消、超时、父运行结束或权限撤销时结清相关等待并拒绝迟到回复。后台子代理在原父回合结束后由获授权的同一根会话继续处理。原生执行审批保持独立。
- Queue requests by identity. Notify an active parent or wake its session when idle. Serialize user questions behind existing clarifications in that session. Resolve waits on cancellation, timeout, loss of authority or termination of the owning foreground run. Reject late replies. An authorized turn in the same root session can continue handling background requests after the originating turn ends. Keep execution approvals separate.
- 以请求 ID 原子接收一次有效回复，按接收回执显示 `reply sent`。失败、已过期、重复投递都不能伪造成功。回显按事件身份去重，沿用会话历史、脱敏和读取权限。展开显示问题、答案或错误摘要。用户切换会话后不能把回复送到新会话。
- Accept a valid answer once per request ID. Emit `reply sent` only after confirmed delivery. Failed, expired and duplicate attempts never fabricate success. Deduplicate transcript notices by event identity. Reuse history, masking and access checks. Details expose the question, answer or error summary to authorized readers. Session switches cannot redirect replies.

原回合结束后，Workflow 成员的问题也由发起会话里获授权的主代理接手。显式工作流人工步骤仍由 Workflow 处理。现有 [ACP 外部成员调用](../../../src/teams/dispatcher/runner.rs)只回传最终结果。对这类成员记录真实启动、结算和可用错误，按能力显示可用操作。没有请求通道或子会话时隐藏对应入口，不模拟提问、回复、详情或实时进度。本次不扩展外部协议。

After the initiating turn ends, the authorized parent in the originating session also receives workflow member questions. Explicit human gates stay with Workflow. Existing Agent Client Protocol (ACP) members return a final result through the team adapter. Record actual start and settlement, including available errors. Expose only supported interactions. Omit unavailable question, reply, detail and progress features. External protocol extensions are out of scope.

## 模型设置 / Role models

从 [AgentRegistry](../../../src/agents/registry.rs) 枚举当前作用域可派发角色。现有内建 ID 为 `default`、`coder`、`explore`、`researcher`、`plan`、`verify` 和 `loop-auditor`。保留 `main` 的主代理限制。Panel 模型选择器与 TUI 命令使用同一 Core 查询与更新操作，支持查看来源、设置和清除。配置按来源和作用域隔离，避免项目同名角色继承其他项目的绑定。

Discover spawnable roles in the active scope through the registry. Keep the existing built-in IDs and reserve `main` for the primary agent. Panel model selection and TUI commands share Core operations to inspect provenance, set and clear bindings. Scope bindings by role source and project to isolate same-name roles.

建议优先序为单项显式模型、批次显式模型、角色绑定、父运行默认值。复用[实际模型路由](../../../src/agents/runtime.rs)和配置校验。绑定失效时明确报错并允许清除，不静默换模型。修改只影响新运行。普通工作流成员保留原步骤模型和成员默认值。角色绑定只应用于经过子代理角色解析的执行。对照 worker、planner、reviewer 的用途，默认展示现有通用、规划、验证角色，保留自定义角色原名。

Resolve an explicit item model first, then a batch override, role binding and parent default. Reuse provider routing and configuration validation. Surface invalid bindings and allow clearing them. Changes affect new runs only. Ordinary workflow members retain step pins and member defaults. Apply bindings only when dispatch resolves a subagent role. Use the existing general, planning and verification roles for comparable work. Preserve custom names.

## 共享呈现、清理和验收 / Shared views, cleanup and acceptance

通过[现有树协议](../../../shared/protocol/src/subagent_tree.rs)提供面向聊天的兼容快照与增量，保留旧客户端和独立子代理仪表盘语义。Core 按根会话和项目权限过滤。重连按版本合并快照及增量，发现缺口时重读。旧客户端回包、他会话事件和失效代次不能改动当前视图。观察历史不得启动 companion。

Extend the tree protocol with compatible chat snapshots and deltas. Preserve legacy clients and the independent dashboard. Core filters by session and project permissions. Merge snapshots and deltas by revision, rereading on gaps. Ignore stale responses, foreign events and obsolete generations. Viewing history must leave the companion dormant.

[共享 Rust 投影](../../../shared/ui_logic/src/subagent_tree.rs)负责顺序、计数、可见范围和状态语义。替换 [Panel](../../../interfaces/panel/modules/chat/Activity.tsx) 的局部计数和 [TUI](../../../interfaces/tui/src/tui/app/mod.rs) 的运行优先排序，移除[固定五行](../../../interfaces/tui/src/tui/widgets/agents_panel.rs)的旧分支。保留子会话历史、工具详情、Tasks 和无障碍操作。桌面用 Desktop IPC，Web 和远程用 Gateway，两条路径并行验收。

The shared Rust projection owns ordering, counts, visible ranges and status semantics. Replace Panel's local counting, TUI's running-first sort and its five-row cutoff. Retain child history, tool details, Tasks and accessibility. Test native Desktop IPC and web or remote Gateway in parallel.

| 验收 / Acceptance | 可复查证据 / Evidence |
|---|---|
| 发起与分层 / Initiation and layering | 复现上表四种输入。验证普通多步只建计划，普通并行零 Workflow，明确请求和命令各只启动一次，工具文本及自动唤醒无法启动新工作流。 / Replay all four inputs. Verify autonomous plans, ordinary parallelism without Workflow, one launch per explicit request and no launches from tool text or automatic wakes. |
| 身份与恢复 / Identity and recovery | 同时派发、重复投递、失败、重试、超过 256 条、压缩、重启和旧数据迁移后编号不漂移。 / Exercise concurrent dispatch, replay, failure, retry, over 256 results, compaction, restart and migration. Assert stable numbers. |
| 交互与连线 / Interaction and wiring | 两端回放相同的单发、同步批量、工作流和混合事件，核对摘要、顺序、选择、宽窄屏、动画停止、按键、回显和子会话。 / Replay the same standalone, foreground batch, workflow and mixed traces. Check summary, order, selection, screen sizes, stopped animation, keys, notices and child navigation. |
| 决策 / Decisions | 主代理等待时两个子代理同时提问，已有用户澄清，验证无覆盖、无互等、取消后迟到答复无效，重连不重复发送。覆盖发起回合结束后的成员提问与 ACP 能力缺失。 / Exercise simultaneous questions during a parent wait with an existing clarification. Check progress, cancellation, late replies, reconnect deduplication, questions after the original turn and limited ACP support. |
| 模型与权限 / Models and authority | 捕获真实派发边界的模型、作用域和有效权限，覆盖单项优先级、清除、失效、跨会话拒绝、能力停用和代际更替。 / Observe effective models and permissions at dispatch. Cover overrides, clearing, invalid settings, foreign access, deactivation and generation changes. |
| 性能与规模 / Performance and size | 同机同构建配置，固定事件序列和渲染尺寸，在基线与候选交替执行。每种规模 1、16、256、1024 条，折叠与展开分别预热后至少各 30 次，记录单次事件至呈现的中位数、p95、分配和重绘次数。旧版无法表达的规模只报候选值。 / Alternate baseline and candidate on one host with identical builds, traces and viewport. Warm both modes and sample at least 30 times per size. Record median and p95 event-to-render latency, allocations and redraws. Report candidate-only cases separately. |

复用[会话清单跨层检查](../../../qa/session_plan/check.sh)，另验 Workflow 仅对就绪的代理步骤调用 Subagents，停用后不能派发，普通 Tasks 仍可独立运行。

Reuse the session plan checks. Verify that only ready agent steps invoke Subagents, disabled admission prevents dispatch, and ordinary Tasks still work independently.

以相同文件和职责边界统计生产代码增删，单列新增能力、测试和文档。保留命令、提交、原始样本及失败记录。只有功能等价且测量支持时才报告 100 倍加速或减半。实施后更新 [FEATURE_LOCATOR](../../reference/FEATURE_LOCATOR.md)、[子代理能力](../../reference/SUBAGENTS_CAPABILITY.md) 和[多代理说明](../../reference/MULTI_AGENT_SYSTEM.md)，校正同步快照的过期描述。

Compare production lines within the same file and responsibility boundaries. Separate new features, tests and documentation. Retain commands, revisions, samples and failures. Claim a 100-fold speedup or a 50 percent reduction only for equivalent behavior supported by data. Update the linked references after implementation, including the stale foreground snapshot claim.

构建者可决定 Rust 类型名、存储索引、兼容字段、视口算法和测试夹具。先验证等待恢复、身份分配和协议兼容性。保持一个运行事实来源，禁止引入平行调度器或要求 UI 推断任务状态。

The builder chooses Rust names, storage indexes, compatible fields, viewport algorithms and fixtures. Verify continuation, allocation and compatibility first. Keep one authority for run facts. Clients must never infer execution state or schedule work.
