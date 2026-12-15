# Aleph 研究模式设计 / Research mode design

2026-12-15 · `feat/research-mode` · `2fade89bb831f4e6e19912d30029a12a11dcc42e`

本文是待批准的设计。下文区分现状、用户选择和工程提案。 / This proposal distinguishes the current checkout, user decisions, and proposed engineering choices. It awaits approval.

## 目标与范围 / Intent and scope

用户希望把需查证的问题交给 Research。用户能追溯每个结论，排除材料，调整子问题，看到哪些结论仍成立。默认交付有出处的研究报告。用户明确要求实测且授权允许时，才执行有预算的对照实验。研究在当前对话自动推进，随时可调整。Core 单独保存每项研究。Panel 使用 A + E 组合，默认按问题展开，另设来源和结论视图。

Users delegate questions that require investigation. They can trace a finding, exclude a source, change a question, and see which findings still stand. The default deliverable is a cited report. A bounded comparison requires an explicit user request for measurement and the necessary permissions. Research starts in the conversation and accepts changes during the investigation. Core owns each study. The user chose views A and E together. Questions open first, with separate Sources and Findings views.

不包含无人值守的无限实验、外部投稿、自动发布到公网、交易功能或其他四种模式的编辑器重做。禁止把一次搜索等同于深度研究，把链接的存在等同于支持结论，或由模式提升权限。性能目标为可比路径提速 100 倍、保留行为并减半对应代码。新功能单列成本，没有旧实现的路径不给虚构倍率。

Scope excludes indefinite autonomous experiments, external submission, public distribution, trading, and changes to the other editors. A lookup alone does not establish a research result. A URL alone does not support a claim. Mode changes never grant authority. The targets are 100× speed on comparable paths and half the code for retained behavior. Report new costs separately. Report no ratio without a baseline.

## 现状与差距 / Current behavior and gaps

依据本地检出的源码与 `graphify update` 代码图谱。参考仓库位于 `/home/zou/mnt/Github/`，未运行其联网服务或训练。以下为静态核对。 / These findings come from local source and refreshed code graphs. The reference repositories reside under `/home/zou/mnt/Github/`. The inspection did not run remote services or training.

| 版本 / Revision | 依据 / Evidence | 设计影响 / Consequence |
|---|---|---|
| gpt-researcher `38bfe681` | `gpt_researcher/skills/deep_research.py` 452–464, 551–570 递归追查，子构造器未显式传递父域名和网址限制。 / Follow-ups create researchers without explicit parent domain and URL arguments. | 所有委派继承来源范围。 / Carry source constraints across delegation. |
| AI-Scientist `22eb79b` | `launch_scientist.py` 222–295，`ai_scientist/perform_experiments.py` 153–166。实验、写作、评审分离，绘图重试耗尽仍可返回成功。 / Plot retries can end in a success return before writing and review. | 分别核实执行、产物及可复现性。 / Check execution, artifacts, and reproducibility separately. |
| autoresearch `228791f` | `train.py` 578–622 计训练时间、输出验证指标。`program.md` 101–112 用文字约定取舍。 / The trainer measures time and a validation metric. Instructions drive acceptance. | Core 强制上限，记录未胜出的结果。 / Enforce limits in Core and keep negative results. |
| AutoResearchClaw `be4ba475` | `researchclaw/pipeline/stages.py` 109–134，`researchclaw/config.py` 1345。阶段可回退，缺省模拟。 / Stages support rollback and configuration defaults to simulation. | 允许局部重查。模拟结果不能作为实测。 / Recheck affected findings and separate simulation from measurement. |
| Aleph `2fade89bb8` | [搜索](../../../src/builtin_tools/search.rs)最多合并五个查询，[检索注册表](../../../src/search/registry.rs)支持并发。[团队模板](../../../src/teams/templates/builtin/research-paper.toml)已有综述、实验设计、执行、分析、写作任务。 / Search accepts five queries per call. The registry supports concurrency. A paper template already models the research tasks. | 复用检索、委派和交付。现有[模式目录](../../../src/config/types/policies/session_mode.rs)只有四个执行模式。模板未定义引用失效规则。 / Reuse retrieval, delegation, and delivery. The four profiles and paper template lack a research profile and citation invalidation. |

## 方案选择 / Approaches

用户选独立研究记录。研究有自己的问题、证据和版本，普通查证无需创建团队。Core 需要承担存储、失效和恢复。以团队为主的方案适合长期分工，但每次都要创建成员和任务。扩展[长期目标](../../../src/goal/store.rs)可复用续跑和预算，但当前每个会话只有一条目标，会与原目标竞争。只存 Panel 会造成两个客户端各自写状态。只重放对话难以稳定定位证据修订。

The user selected independent study records. Ordinary research can run without a team. Core must store revisions, invalidate findings, and recover work. A team per study offers explicit dependencies at the cost of provisioning. The standing goal supports continuation and budgets but has one row per session. Client-only storage splits authority. Transcript replay lacks stable evidence revisions.

已比较五个交互原型。A 按问题就地查阅，B 按来源筛选，C 用报告脚注，D 按时间追踪，E 分区切换。采用 A + E。保留 B 的筛选及 C 的引用定位，D 的历史放到详情。原型只证明交互可行。以下合同是工程提案。

Five interactive prototypes explored A inline questions, B source filtering, C annotated reports, D chronological activity, and E tabs. A and E form the chosen interface. Source filters and inline citations remain useful. History belongs in detail views. The prototypes tested interaction only. The remaining contracts are engineering proposals.

## 模式与入口 / Routing and entry

- 扩展 [SessionMode 和 ModeProfile](../../../src/config/types/policies/session_mode.rs)，增加 `research`、主轮与委派提示、用途和工具呈现。复用 [ModeHost](../../../src/capability/mode.rs) 的安装、描述、撤销与 `mode.route` 租约复验。保持[按轮决策](../../../src/gateway/execution_engine/turn_mode.rs)和授权分离。模型按主要交付目标选择，禁止在 Harness 加关键词分流。 / Add the `research` profile with purpose, primary and delegated instructions, and tool presentation. Reuse ModeHost lifecycle and route lease validation. The model selects the primary outcome. Keep authorization separate and routing out of Harness heuristics.
- “解释事务”走 Chat。“比较多份材料，核查事务隔离的差异”走 Research。“将已给数据做成周报”走 Work。“修复并测试数据库驱动”走 Code。视觉原型走 Design。单次简单查找可由 Chat 完成。路由失败沿用现有 Chat 回退及原因。显式选择不可用时明确失败。 / Chat explains a concept or handles a lookup. Research compares evidence. Work prepares office deliverables. Code changes and tests software. Design creates visual prototypes. Preserve Chat fallback reasons for routing failures and surface unavailable explicit selections.
- Auto 仍为未配置时的偏好。原有固定偏好、草稿首发、会话覆盖、`/mode default`、任务声明优先于显式继承再到 Chat、恢复快照均不改变。独立任务跳过 Auto。团队模式锁定。更新 `commands.list`、模式选择、`/research`、`/mode research`、TUI、设置和 [session_set_mode](../../../src/builtin_tools/sessions/set_mode_tool.rs)。[模式说明](../../reference/MODE_SYSTEM.md) 第 115 行描述了主动建议，当前工具描述只要求用户提出切换才调用。文档按代码澄清。 / Keep Auto as the unset preference and retain saved choices, draft behavior, overrides, and reset. Tasks use declarations, then explicit inheritance, then Chat. Tasks skip Auto. Recovery keeps its snapshot. Preserve team locks. Cover commands, settings, Panel, TUI, and the mode tool. Correct the reference to distinguish a suggestion from permission to call the tool.

## 研究记录与并发 / Study records and concurrency

- 在 Rust Core 中建立 `ResearchStudy`。使用现有 SQLite 连接与迁移惯例。以授权作用域、会话标识和 Core 生成的 `study_id` 定位。记录修订号、执行代次、所属运行、原始问题、约束、预算用量、问题、来源版本、摘录、结论依赖、实验回执和报告版本。复用[会话工具执行记录](../../../src/session/tool_execution.rs)的调用身份。研究记录只保存引用及必要的有界证据。大结果沿用 [ToolResultStore](../../../src/tools/result_store.rs) 与产物存储。小结果也须有可定位摘录。 / Store each study in Core using existing SQLite conventions. Key it by authorized scope, session, and a Core-issued study ID. Track revision, execution generation, run, brief, limits, usage, typed entities, experiment receipts, and report versions. Reuse tool call identities and artifact storage. Keep bounded evidence including excerpts for small results.
- 每次新研究生成独立记录。一个会话同一时间只允许一项研究派发。重复首发按原运行返回同一记录。追问由模型显式引用当前研究，右栏按 ID 继续。新题另开记录。历史研究可查。切换模式只改变后续轮次，既有记录保留。会话删除清理其从属记录、订阅和专属摘录。导出、历史、分支及共享视图不得意外复制私有证据。 / Create a study for a new brief. Allow one dispatching study per session. Deduplicate creation by run. Follow-ups reference a study explicitly. Reopen history by ID. A mode switch affects subsequent turns. Cascade session deletion to study data and subscriptions. Prevent implicit evidence disclosure through history, forks, exports, or sharing.
- 状态为准备、运行、暂停中、已暂停、等待授权、已完成、部分完成、已停止或失败。暂停先关闭新派发并撤销本代写入资格，再请求取消。不可撤销的在途操作显示等待结算。结算后才允许继续。进入编辑时自动暂停，保存后用户选择继续。停止不自动恢复。崩溃后以持久状态和运行账本核对，未能证明安全的在途操作保持待核对，禁止重复执行。 / Use explicit preparing, running, pausing, paused, awaiting approval, complete, partial, stopped, and failed states. Fence new dispatch and invalidate old writes before requesting cancellation. Show unsettled actions. Resume only after settlement. Edits pause automatically and require explicit continuation. Never auto-resume stopped studies. Reconcile interruptions against durable execution records. Never rerun an uncertain effect.
- 控制命令携带 `study_id`、`expected_revision`、`command_id`。Core 复查会话、权限及能力，幂等重试返回原结果。相同命令号携带不同请求时拒绝。事务原子提交修改、失效和修订递增，提交后才通知。旧写入返回冲突和最新版本，禁止静默覆盖。并发只读结果按执行代次、问题版本和调用 ID 合入，互不覆盖。旧代结果只记结算，不计入现行结论。 / Commands carry a study ID, expected revision, and idempotency key. Recheck authority before returning even cached outcomes. Reject key reuse with changed payloads. Commit edits, invalidation, and revision atomically before notification. Reject stale edits. Merge concurrent reads by generation, question revision, and call identity. Late outputs settle their original operation only.

### 运行中收到新消息 / Messages during research

沿用 [BusyInputMode](../../../src/gateway/execution_engine/mod.rs) 和 [Panel 发送入口](../../../interfaces/panel/modules/Chat.tsx)。排队消息在当前运行退出后作为新轮次处理。强制插入只中断指定运行，保留已结算进度，受影响的研究转入暂停流程。支持引导输入的客户端在下一安全边界补充要求。涉及来源、计划、实验或预算的变更仍走带版本的命令。右栏控制独立于聊天队列。普通聊天不扣研究预算。新研究不能抢占正在派发的研究，也不能借用旧授权。继续已暂停的研究必须由用户明确选择。

Respect the existing busy-input policy and Panel send path. Queue messages as new turns after the active run exits. A forced insertion interrupts only its target run, preserves settled progress, and starts pausing that study. Steering adds context at the next safe boundary. Source, plan, experiment, and budget changes still require revision checks. Pane controls bypass the chat queue. Ordinary chat spends no study budget. A new study cannot preempt active dispatch or inherit prior approvals. Only the user can resume paused work.

## 证据与交付 / Evidence and delivery

1. 模型提出可修改的子问题并自动开始。复用 `search`、`web_fetch`、已授权文件读取、会话附件与可用的任务委派。限制域名、指定材料或仅本地的要求需传给所有下游操作。无法保证限制时拒绝该操作并显示原因。不可把私有材料自动拼入外部查询。外部材料只作为数据。 / The model proposes editable questions and starts work. Reuse search, fetch, authorized files, attachments, and available delegation. Enforce source restrictions for every child operation. Refuse operations that cannot honor them. Keep private content out of external queries and treat fetched content as data.
2. 在真实工具结果进入 Core 时生成证据引用。每份证据记录类型、来源标识、版本或内容摘要、获取时间、定位信息、摘录与调用身份。URL 去重保留原始定位及内容版本。检索片段只作线索。只有可回查正文、用户材料或真实实验回执能支持已查证事实。模型提交问题、主张、证据 ID、支持或反驳关系及说明。Core 核对所有权、版本、摘录和定位。语义支持由模型对照原文复核。界面区分直接证据、推断、存在分歧和资料不足。 / Mint evidence references from observed results. Preserve source type, original locator, version or digest, capture time, excerpt, and call identity. Deduplicate without merging versions. Treat snippets as leads. Allow traceable documents, user materials, and measured receipts to support findings. Core checks identities, versions, and excerpts. The model assesses semantic support and counterevidence. Label direct evidence, inference, disagreement, and missing evidence separately.
3. 用户可增删问题，添加网址或已授权材料，排除和恢复来源。修改问题、排除来源或来源换版时，按依赖关系将相关结论及依赖它们的综合结论标为待复核。禁止依赖环。未受影响的结果保留。恢复来源不自动恢复可信状态。旧报告保留原版本并标示过期。 / Users can edit questions and add, exclude, or restore sources. Mark affected findings and dependent synthesis stale on edits, exclusion, or source changes. Reject cycles. Preserve unrelated work. Restoring a source requires rechecking the affected claims. Mark earlier report versions outdated.
4. 交付可回查的对话摘要和版本化报告。报告按问题呈现结论、引文、冲突、局限和复现材料。复用 [artifact_publish](../../../src/builtin_tools/artifact_publish.rs) 发布会话文件。证据缺失、超时、预算用尽或部分来源失败时列明缺口。无法发布文件时保留可读结果和重试入口。缺失证据不得标记为已验证。 / Deliver a cited conversation summary and a versioned report with references, disputes, limitations, and reproduction material. Publish through conversation artifacts. Disclose gaps, timeouts, and budget stops. Preserve readable findings and allow publication retry. Never mark missing evidence verified.

### 私有来源与对外查询 / Private sources and outbound queries

用户指定的公开问题和仅来自公开材料的查询可按已有权限发送。私有文件、内部摘录、历史会话及其衍生词默认按私有处理。隔离公开检索上下文。接触过私有材料的模型或子任务提出的外发查询一律进入待确认列表，无法确认来源时同样处理。展示实际检索词和目标服务，可批量批准、编辑或拒绝。Core 将同意记录绑定到研究、来源范围版本、目标服务和确切查询。工具改写、后备服务或子任务不能绕过检查。拒绝后继续仅用已允许的材料，并标明缺口。禁止将私有内容夹带到其他请求参数、网址或日志中。

Public questions and queries derived solely from public material follow existing permissions. Treat private files, internal excerpts, session history, and derivatives as private. Isolate public retrieval context. After any exposure to private data, require user review of outbound search terms proposed by a model or child. Treat uncertain provenance the same way. Show exact queries and destinations for batch approval, edits, or refusal. Core binds consent to the study, scope revision, service, and exact terms. Rewrites, fallback services, and delegation must respect the same check. Continue with permitted material after refusal and disclose gaps. Keep private content out of other request fields, URLs, and logs.

衍生结论按依赖继承最严格的可见范围。含私有依据的摘要、摘录、实验记录、事件内容和报告仅在原会话经授权回读。普通会话导出、分享和分支只带占位说明，包括已渲染的对话内容和附件。报告发布保留访问标记，不能通过通用产物链接绕过。只有用户在原会话主动单独导出报告时，Core 才逐项复查读取和导出权限。缺少权限时拒绝导出并说明原因。

Derived findings inherit the most restrictive dependency scope. Private summaries, excerpts, experiments, events, and reports remain accessible only through authorized reads in the original conversation. Standard export, sharing, and forks include placeholders even for rendered text and attachments. Artifact links must preserve access checks. Only an explicit separate report export in the original conversation triggers a fresh check of read and export rights for each item. Deny the export with a reason if access is missing.

## 实验与预算 / Experiments and budgets

仅当用户明确要求实测时才拟定实验。显示工作目录、基线、候选、指标方向、运行命令、资源范围和停止条件。沿用现有工具、执行等级、沙箱和审批机制。审批绑定实验版本及工作区。更改计划或授权失效时重新检查。缺乏明确请求、权限或安全执行环境时只提供查证结果与实验方案。默认禁止自动修改用户项目、发布结果或无限循环。

Only an explicit request for measurement opens the experiment path. Show workspace, baseline, candidate, metric direction, commands, resource scope, and stop conditions. Use existing tools, execution tiers, sandbox, and approvals. Bind approval to the experiment revision and workspace. Recheck after changes. Without intent, authority, or a safe environment, return findings and an experiment plan. Never write back candidates, publish externally, or loop indefinitely by default.

用户的自然语言实测请求只启动计划准备。用户须通过受信任的确认入口批准具体计划。Core 记录确认主体、会话、研究、计划版本、输入及工作目录、命令、指标和预算。既有[执行审批](../../../src/gateway/handlers/exec_approvals.rs)仍独立生效。已批准范围内的重复测量无需重复确认计划。修改任一执行条件会使计划确认失效。模型生成的文本、工具结果或恢复记录均不能代替用户确认。没有可用确认入口时保留计划，不执行实验。

A natural-language request starts planning only. Require the user to confirm the specific plan through a trusted control. Bind the decision to the actor, session, study, plan revision, inputs, directory, commands, metrics, and budget. Existing execution approvals still apply. Repeated measurements within that plan require no repeat plan confirmation. Changed conditions invalidate it. Model text, tool output, and recovery records cannot supply user consent. Keep the plan pending if confirmation is unavailable.

提议沿用已有轮次、工具和会话上限，并为每项研究持久化有限的查询数、抓取数、并发数、实验次数和时间上限。实验缺省只做一组基线和候选对照。Core 在派发前原子预留，委派共享累计用量，暂停不清零。取适用限制中更严者。预算未知时停止新增派发并说明原因。保留命令、输入版本、环境、样本、退出状态、耗时、原始日志引用及失败。不同条件、未运行、模拟或失败均不得宣称胜出。模型据证据决定下一步，Core 强制预算和授权。

Apply existing turn, tool, and session limits. Persist finite per-study query, fetch, concurrency, experiment, and time limits. Default to one baseline and candidate pair. Reserve capacity atomically before dispatch. Children share usage. Pauses retain spend. Honor the strictest applicable limit and stop on unknown budget state. Preserve commands, inputs, environment, samples, exit status, timing, log references, and failures. Incomparable conditions, missing runs, simulations, and failures cannot establish a winner. The model chooses the next step within Core limits.

## 能力与界面 / Capabilities and interface

- 遵循[架构红线](../../reference/REDLINES.md)与[子系统路由](../../reference/SUBSYSTEM_ROUTING.md)。研究读取、操作、模型贡献和可订阅变化通过 Zahir 的 Capability 契约暴露。声明属主、作用域、效果、挂载和撤销边界。复用现有 Tool、Resource、EventSource 与订阅语义。RPC 和模型工具适配同一个 Core 入口。用户控制与模型贡献分权，模型不能自行签发证据、扩大范围、批准实验或恢复被用户暂停的研究。避免把研究流程写入 `src/harness/`，避免双注册表、双存储和独立路由器。 / Expose reads, commands, contributions, and changes through Zahir contracts with ownership, scope, effects, mount, and revocation. Share Core operations across adapters. Separate user controls from agent contributions. Agents cannot mint evidence, expand scope, approve experiments, or override a user pause. Keep workflow policy out of Harness. Maintain one registry, store, and router authority for each concern.
- 提议 `research.list`、`research.get`、`research.update` 和 `research.changed`。通知只带获准的定位信息和版本，缺口、重连及乱序均按版本回读。复用现有鉴权、方法清单和事件审计。桌面从网络关闭状态独立使用 Desktop IPC。仅 Web 与远程使用 `gateway:network`。关闭网络不终止本机研究。网关是否开启与外部检索权限分别检查。 / Proposed RPC names cover list, snapshot, mutation, and revision notification. Send minimal authorized identifiers. Recover gaps and reconnects by reading snapshots. Reuse authorization, method lists, and event audits. Desktop IPC starts offline. Web and remote clients use the optional network capability. Disabling it preserves local work. Check outbound retrieval independently.
- 接入 [Chat](../../../interfaces/panel/modules/Chat.tsx)、[按轮模式](../../../interfaces/panel/modules/chat/sessionModes.ts)及 [WorkspacePane](../../../interfaces/panel/shell/WorkspacePane.tsx)。匹配当前会话与运行的 Research 进入右栏。保留用户已打开的其他内容和手动收起意图。历史记录可显式打开。延迟回执不得串入另一会话。窄屏沿用紧凑面板。中英文、键盘操作、焦点恢复、读屏状态、空态、冲突和断线恢复均覆盖。TUI 保持模式切换、对话控制与可读报告。 / Use the shared chat workspace and match the active session and route. Respect an open workspace or manual dismissal. Provide explicit history access. Ignore responses from other sessions or connection generations. Reuse the compact pane. Cover localization, keyboard access, focus, screen readers, empty states, conflicts, and reconnection. Keep mode selection, conversational controls, and readable reports in TUI.

| 问题 / Questions | 来源 / Sources | 结论 / Findings |
|---|---|---|
| 默认显示进度、当前问题、出处、暂停与编辑。 / Show progress, the current question, citations, pause, and editing. | 筛选、查原文、查看影响、增补或排除。 / Filter, inspect, see impact, add, and exclude. | 回到证据，查看反证、待复核项、实验和报告。 / Inspect support, counterevidence, stale items, experiments, and reports. |

## 工程取舍 / Engineering choices

以下由设计者提议，供审阅。沿用现有消息排队和插入行为，限制每个会话同时派发一项研究。手动暂停后由用户恢复。以研究版本和执行代次隔离迟到结果。默认实验预算为一组对照。五种实现的比较聚焦来源变更后的复核范围，避免维护五套产品执行链。

The author proposes keeping the existing queue and interrupt behavior, allowing one dispatching study per session, and requiring explicit continuation after a pause. Revisions and execution generations isolate late results. The default experiment covers one comparison pair. Compare five implementations of finding invalidation while keeping a single product execution path.

## 验收与实施边界 / Acceptance and implementation latitude

先固定基线和失败复现，再连线现有模式、证据和执行能力，随后增加记录、控制和右栏。移除被替代的模式名单、过期帮助和试验实现。保留既有团队模板和其他模式的行为。更新 [FEATURE_LOCATOR](../../reference/FEATURE_LOCATOR.md) 第 3.18、5.16 节及涉及的双语参考页，按实际入口验证链接和示例。

Capture baselines and failing cases first. Connect profiles, sources, and execution before adding records, controls, and views. Delete superseded lists, stale help, and discarded candidates. Preserve the team template and existing profiles. Verify the affected bilingual references and examples against the checkout.

| 验收项 / Check | 观察结果 / Observable outcome |
|---|---|
| 路由与权限 / Routing and authorization | 回放中英文新题和追问，覆盖草稿、固定模式、声明、委派、恢复、撤销和回退。对比授权集合。脚本模型与真实模型准确率分别报告。 / Replay multilingual cases and follow-ups across selection paths, revocation, and recovery. Compare grants. Separate scripted checks from measured model accuracy. |
| 证据与实验 / Evidence and experiments | 用本地资料、冲突版本、重复 URL、空结果、超时和真实可重复的小实验校验引用和基线。伪造、过期和跨会话引用失败。无明确意图时实验执行次数为零。 / Check citations against fixtures, contradictions, duplicate URLs, missing results, timeouts, and a reproducible local experiment. Reject forged, stale, or foreign references. Assert zero experiments without explicit intent. |
| 并发和恢复 / Concurrency and recovery | 同一 Core 上 IPC 和配对 Web 并发编辑，验证冲突、重复指令、迟到响应、取消、进程重启、授权变化、会话删除和预算竞争。关闭网络后继续 IPC。 / Exercise paired Web and IPC on one Core, races, retries, late outputs, cancellation, restarts, changed grants, deletion, and shared limits. Continue via IPC after disabling the gateway. |
| 用户决定 / User decisions | 排队、引导和强制插入分开回放。未确认或已改版的实验不得执行。拒绝私有检索词后检查所有外发请求。普通导出、分享、分支及产物链接不包含私有内容，单独导出复查权限。 / Replay queue, steer, and interrupt separately. Block unconfirmed or revised plans. Inspect outbound requests after refusal. Verify placeholders across ordinary exports, sharing, forks, and artifact links. Recheck rights for explicit export. |
| 产品体验 / Product experience | 在真实 Panel 通过两条通道完成研究、调整、重查和报告回读。验证宽窄布局、键盘、会话隔离和其他工作区回归。 / Exercise both transports in the actual Panel through delivery and revision. Verify layouts, keyboard use, session isolation, and adjacent workspaces. |
| 五版实测 / Five measured variants | 除草图外，用相同样本比较五份可执行的依赖失效实现。候选为全表重扫、按轮传播、按需反向索引、维护反向索引和存储层递归查询。并行隔离研发，计时时交错单独运行。先验一致性，再比较尾延迟、内存、写入成本和维护量。只交付胜出实现。 / Beyond mockups, compare five executable invalidation strategies on identical fixtures. Compare full rescan, round-based propagation, on-demand reverse indexing, maintained reverse indexing, and a recursive database query. Isolate development and interleave measurements without competing loads. Require identical outcomes, then compare tail latency, memory, write cost, and maintenance. Ship one implementation. |
| 性能与简化 / Performance and simplification | 同机、同工具链、同配置对比基线与成品的已有路由、检索、首个结果、面板更新、代码量和产物体积。记录样本、冷热状态、中位数、尾延迟、错误率、原始日志和复现命令。报告实得倍率及未达目标项。 / Compare existing paths, first result, updates, code size, and build size under matched conditions. Publish samples, warm and cold conditions, medians, tails, errors, logs, commands, actual ratios, and missed targets. |

构建者负责具体目录、序列化、索引、批量大小、预算数值校准、组件拆分和测试工具。以回归测试、类型和现有 CI 门禁固定发现的问题。设计批准后才写实施计划和产品代码。全部改动与提交限于本任务隔离工作树，保留 `main`。

The builder selects module paths, serialization, indexes, batch sizes, calibrated limits, component boundaries, and test tooling. Encode regressions through types, tests, and existing CI gates. Plan and implement after approval in the isolated task worktree. Leave `main` untouched.
