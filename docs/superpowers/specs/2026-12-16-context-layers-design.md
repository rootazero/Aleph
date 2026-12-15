# 可重建的会话上下文 / Rebuildable session context

2026-12-16 · `feat/context-layers` · `02cd0daac0` · 设计待批准 / Draft for approval

## 目标与决定 / Intent and decisions

长任务中的 Agent 可以响应“在合适的节点压缩上下文”，先结束手头步骤，再折叠已完成的工作，展示进度，在同一运行内继续。每次模型请求都使用当时有效的视图。用户选定架构 B 和超窗策略 A。下文其余具体规则是设计提案。

An agent asked to compress at a suitable point finishes its current step, folds completed work, reports progress and continues the same run. Every model request uses the effective view. The user selected architecture B and overflow policy A. Remaining details are proposed design decisions.

## 方案 / Approaches

| 方案 / Option | 取舍 / Trade-off |
|---|---|
| A 扩展整段摘要 / Extend prefix compaction | 改动小，但软退休使原文回退和局部折叠复杂。Small change, difficult raw fallback and selective folding after retirement. |
| **B 可重建视图 / Rebuildable view** | **选定。Core 保证原文、边界与事务，插件提供算法。代价是版本校验与旧记录兼容。Selected for Core guarantees over history, boundaries and commits with replaceable algorithms. Requires version checks and legacy reads.** |
| C 插件持有引擎 / Plugin-owned engine | 自由度最大，卸载后恢复及授权一致性难以保证。Maximum flexibility, weak recovery and authorization guarantees across unloads. |

超窗另选 A 原文滑动窗口，既能继续工作，又遵守关闭压缩的意图。严格全发会阻塞，紧急摘要违反关闭语义。

Overflow A uses a sliding window of original messages. Strict replay would block and emergency summarization would override the off switch.

## 依据与范围 / Evidence and scope

| 本地参考 / Local reference | 对应设计 / Adaptation |
|---|---|
| context-mode `e7a45fc1` `src/core/tools/execute.ts` | 大输出先保存、索引，再选片段 / Store and index before excerpting large outputs. |
| billion-context `935d3ae32` `kernel/src/{compress,rebuild}.ts` | 可验证范围、多级折叠、原文恢复 / Verifiable ranges, nested folds and recovery. |
| claude-mem `19472b6ab` `src/server/generation/ProviderObservationGenerator.ts` | 区分原始事件和派生观察 / Separate source events from derived observations. |
| hindsight `bef849030` `hindsight-api-slim/hindsight_api/engine/{query_analyzer,search/fusion}.py` | 时间和来源参与检索，复用现有融合 / Preserve time and provenance for retrieval, reuse rank fusion. |
| hermes-agent `b071c23b08a` `agent/context_compressor.py` | 先处理工具输出，保护首尾与任务状态 / Reduce tool output first, protect boundaries and task state. |
| Pi `8d91521bf` `packages/coding-agent/src/core/agent-session.ts` | 区分完成和中断，进度事件与续跑分离 / Distinguish completion from interruption, separate progress from continuation. |

本次覆盖 Raw、即时视图、做梦与笔记间的连线。保留现有实时提炼和混合检索。独立引入时间解析模型、替换检索引擎、复制参考项目界面均不在范围内。参考项目性能数字不作为 Aleph 的实测值。

Scope covers the connections between Raw, the live view, dreaming and notes. Keep existing real-time distillation and hybrid retrieval. Separate date models, replacement retrieval engines and replica interfaces are out of scope. Reference performance claims do not measure Aleph.

## 三层数据契约 / Three data contracts

1. **L0 Raw**。以 Core 的 Session 事件和受控原文对象为权威，按会话和稳定序号排序。RawMemoryStore 通过来源引用衔接原有处理队列，处理完成和临时索引清理不删除会话原文。保存已获准持久化的用户与助手消息、工具调用参数和结果、附件引用及顺序。工具输出在 `src/tools/scoped/dispatch.rs` 的模型裁剪前捕获，复用外置存储并绑定调用 ID、内容摘要及会话权限。写入失败显式报错，保留已执行回执，禁止重做副作用或以片段冒充原文。继续执行脱敏、用户删除、编辑分支、权限和留存规则。禁止额外收集凭据、隐藏推理或已删除内容。

   Core session events and controlled source objects form the ordered raw authority. Link the existing RawMemoryStore processing queue to sources. Queue completion and index eviction preserve source data. Capture permitted user and assistant messages, calls, results and attachment references before model-facing reduction. Scope offloaded bodies by session, call and digest. Surface write failure, preserve execution receipts and never repeat effects or claim excerpts are originals. Respect redaction, deletion, branch edits, access and retention. Do not add secret or hidden reasoning capture.

2. **L1 即时视图 / Live view**。复用 `src/context/fabric/runtime.rs`、`src/context/compact/folds.rs` 和 `src/session/events.rs`。每个折叠有稳定 ID、会话与分支、原始序号范围、来源校验值、子折叠引用、摘要、生成者身份与版本、触发原因及计量。派生记录独立于原文，按原位置替换，任何原文最多出现一次。仅允许互斥区间或完整包含既有折叠的父区间，禁止交叉、环与重复覆盖。恢复可逐级展开或直达分页原文。摘要作为历史数据处理，不能升级指令权限。

   Extend Fabric, the fold registry and session events. Bind each fold to an ID, session, branch, original sequence span, source digest, child references, summary, producer identity/version, trigger and measurements. Project in place exactly once. Allow disjoint spans or whole-child nesting. Reject crossing, cycles and duplicate coverage. Support one-level expansion and direct paged source reads. Summaries remain historical data with no elevation of authority.

3. **L2 Notes**。复用 `src/memory/compression/service.rs`、`src/memory/dreaming/` 与 notes 来源链。实时提炼和做梦从获准的 Raw 与已有笔记取材，按来源去重、保留时间和事实出处。L1 摘要、进度和同一事件的重放不成为新的用户事实。L1 关闭不改变记忆模式。笔记召回单独计量，不替代缺失原文。

   Use existing ingestion, dreaming and note provenance. Deduplicate authorized raw evidence and notes by source and preserve time and attribution. Fold summaries, progress and replays cannot become new user evidence. Memory mode remains independent. Budget recalled notes separately and never substitute them for missing originals.

## 每次请求与插件 / Every request and plugin selection

- Core 在 `src/harness/agent/think.rs` 装配请求时固定会话分支、权限、消息高水位和视图版本。控制流和执行去重仍读真实事件。将 `src/harness/agent/prompt.rs`、工具入境、预算预检、手动压缩、溢出救援和子运行接入同一策略。预留系统指令、工具定义、输出与必要任务状态，按实际提供商消息格式复核预算。不得通过其他路径偷偷再次压缩。
- 默认启用内置实现。显式关闭跳过全部 L1 处理，包括旧摘要、自动截断摘要和插件。仅停用内置实现时可选已授权社区实现。保留现有 Replace、Compose、Interceptor 顺序和授权，先解析有效替换者，允许时才回退内置。没有成功的实现则从 L0 重建，撤销授权后丢弃迟到结果。取消不触发回退调用。切换实现时隔离缓存，旧生成者的折叠仍可追溯，未经重新验证不复用。
- 原文模式能放下时发送全部有效历史。超窗时保留必要目标、最新修正、未完成调用及最近能容纳的连续完整交互组，调用与结果不得分拆。显示省略范围并支持授权分页取回。单个必需组仍超窗时给出明确容量错误与恢复入口，保留待办和回执，禁止静默丢弃、隐式摘要或无限重试。手动请求遇到关闭状态返回明确原因，不改变开关。

Core snapshots branch, authorization, high-water mark and revision per request. Execution and deduplication consume actual events. Share one policy across prompt assembly, admission, preflight, manual operations, overflow rescue and child runs. Reserve instructions, tool schemas, output and required task state. Check the final provider payload. Prevent secondary compression paths.

Default to built-in processing. Global off bypasses all L1 operations, including prior folds and plugins. Disabling only the built-in permits an authorized replacement. Preserve Fabric modes and grants. Resolve replacement first, allow native fallback only when enabled, then rebuild from raw if none succeeds. Discard revoked results. Cancellation never starts fallback. Isolate caches across producers and validate old folds before reuse.

Send all eligible history when it fits. Otherwise pin required goals, latest corrections and outstanding calls, then fit the newest contiguous complete interaction groups. Keep calls and results paired. Report omitted ranges with authorized pagination. If a mandatory group alone exceeds capacity, expose a recoverable capacity error and preserve work and receipts. No hidden summary, silent loss or retry loop. Manual compression while off explains the state without changing it.

## Agent 选择时机与续跑 / Agent timing and continuation

1. 通过已有运行中消息通道接收用户要求，模型判断时机。暴露压力、可折叠范围、保护原因和版本。百分比来自实际用量或标注为估算，用户举例的 68% 不硬编码。状态、压缩、展开、搜索、检查均通过 Capability 发现。沿用 `session_compact`、`session_decompress`、`ctx_search`、`/compact`、`/compress` 与 `session.compact` 的兼容入口，扩展范围与检查能力，避免同义工具重复注册。
2. 在一次工具组全部结果落盘后、下一次模型请求前允许提交。运行保持打开，保护运行标记、未完成调用、正在等待的审批、当前目标、最新用户约束、活跃附件与近期交互。允许折叠同一运行内更早的已闭合组。自动预算和模型主动请求共用同一提交路径。无收益或无合格区间时报告跳过，继续原任务。
3. 在事务外计算候选，提交时复核权限、开关、分支、范围指纹和版本。新增用户指令先纳入下一请求，过期方案重算。复用 `emit_batch` 原子提交全部范围和计量，新折叠不执行 `Retire::Through`。用请求 ID 去重，取消、冲突或故障不留下半份视图。提交成功后重建下一次请求，沿用同一 run 和工具回执。崩溃恢复从持久记录重放，禁止重复调用工具。已完成回答不因压缩再发一次，溢出重试沿用既有次数上限并要求预算有改善。
4. 通过现有工具和运行事件传递排队、执行、成功、跳过、失败或取消，关联 session、run 与请求 ID。Panel 合并同一操作，展示真实用量、节省、降级原因与继续状态。Desktop IPC 在网络关闭时可用。Gateway 启用后向有权订阅者传递同一结果，重连读取已提交状态。关闭 Gateway 不影响 IPC。进度不泄露摘要正文。

The model interprets steering and chooses a boundary using pressure, eligible ranges, protection reasons and revision. Label estimates, avoid hard-coded percentages and expose status, compression, expansion, search and inspection through Capability. Preserve existing tool, slash and RPC clients.

Commit between a durable tool batch and the next inference. Protect run markers, pending calls, approvals, current goals, latest constraints, active attachments and recent exchanges. Earlier completed groups in the open run are eligible. Automatic and agent-triggered folds share one commit path. Skip unprofitable or empty selections without ending the task.

Compute outside the transaction. Recheck grants, switch, branch, source fingerprints and revision at commit. Include new steering before inference and recompute stale proposals. Commit all spans and measurements atomically via `emit_batch` without retiring sources. Deduplicate by request ID. Cancellation, conflicts and faults leave no partial view. Resume the same run with durable receipts. Rebuild after crashes without replaying effects. Never repeat a completed answer. Bound overflow retries and require budget improvement.

Use existing tool and run events keyed by session, run and request for queued, running, committed, skipped, failed and cancelled states. Panel groups operations and shows usage, savings, fallback and continuation without summary bodies. Desktop IPC works offline. Authorized Gateway subscribers see the same committed state across reconnects. Network shutdown preserves IPC.

## 独立审阅后的边界 / Boundaries after builder review

- **提交顺序**。把运行中的压缩调用识别为控制操作。在保持调用顺序的前提下拆分工具批次，先结算前一组普通调用，再执行压缩。提交只依赖之前的普通组，排除压缩调用自身及后续调用，保护整条未闭合的助手消息和关联结果。提交后写入压缩工具的最终回执，再继续后续调用，全部配对后才能再次推理。`session_compact` 仍返回最终结果与实际节省量。排队仅是进度事件。崩溃时按调用 ID 查询已提交结果，避免重复折叠。
- **工具副作用**。遵循 [ExecutionJournal](../../reference/TOOL_SYSTEM.md) 的准入与结算。已完成的动作不重放。外部效果已发生但回执缺失时显示结果未知，等待核验，不自动重试。无法对任意外部系统承诺崩溃窗口内的恰好一次交付。
- **原文超窗**。已完成且有可用原文引用的超大工具组可以整体移出窗口。保留可分页的授权引用和省略提示，不添加概括。未闭合组、缺少可恢复来源的必需结果与当前用户要求不可静默移除。只有必需部分仍超窗才报告容量错误。
- **展开与记忆**。沿用 `session_decompress` 的只读语义，按层查看或分页取原文不修改持久视图。L0 留存不授予新的长期记忆权限。延续 `src/memory/compression/service.rs` 的来源过滤，工具遥测仍排除。新增的工具参数、完整结果和附件正文不因归档自动交给提炼或做梦模型。继续处理原先已授权的来源。

Treat compression as an ordered control operation. Settle preceding ordinary tools, commit without waiting for the compression call itself or later calls, record its final receipt, then run remaining calls. Protect the entire open assistant exchange until all results are paired before inference. Queue state is progress only. Return final savings and recover committed results by call ID.

Follow ExecutionJournal admission and settlement. Unknown outcomes require verification without automatic retry. Arbitrary external effects cannot have a crash-proof exactly-once guarantee. Completed oversized tool groups with recoverable sources can leave the raw window as a unit with authorized paging pointers and an omission notice. Preserve mandatory input and incomplete groups. Read-only expansion leaves the durable view intact. Archiving grants no new ingestion rights. Keep existing source filters, excluding tool telemetry and preventing automatic ingestion of newly archived arguments, bodies or attachments.

## 兼容、清理与验收 / Compatibility, cleanup and acceptance

- 旧 `CompactionPerformed` 和 `FoldRecorded` 按既有归属及 `src/session/store.rs` 的恢复证据读取。仅恢复有压缩见证且仍有权限的历史，严禁全量解退休。删除、回滚、编辑和缺失外置对象分别测试。原文不可得时显示缺口，不声称完整或重新引入旧摘要。只读兼容旧数据，避免破坏性迁移。
- 先刻画基线，再依次连通存储与投影、插件策略、运行中折叠、双通道和做梦来源。等价测试通过后收拢 `manual.rs`、`directive.rs`、`rescue.rs` 和旧 session compactor 中重复的选择、回退及退休写入。保留其他调用方需要的兼容行为。
- 用固定历史对比实际提供商请求，覆盖开关切换、插件替换和卸载、超时、失败、长工具结果、嵌套恢复、并发、撤权、取消、重启和跨会话隔离。验证保留原文逐字一致、关闭时零摘要调用、每个副作用恰好一次、已完成工作不重做、做梦来源无重复。重放用户中途要求压缩并继续的场景，包含单次长运行。离线 IPC 启动后同时运行 IPC 和配对 Web，断网后 IPC 继续。检查 Panel 桌面和窄屏进度及失败恢复。
- 同一模型配置与历史在基线和改后记录请求字节、token、缓存命中、压缩耗时、装配延迟分位数及峰值内存，分开冷启动与热路径。用单作业限内存编译。核对 [功能定位](../../reference/FEATURE_LOCATOR.md)、[插件](../../reference/CONTEXT_PLUGINS.md)、[预算](../../reference/AGENT_LOOP_CONTEXT_BUDGET.md)、[记忆](../../reference/MEMORY_SYSTEM.md)。交付报告列出未测项和实际差异。

Read legacy events through existing ownership and verified recovery. Never revive arbitrary retired rows. Test deletion, rollback, edits and missing objects. Report gaps and avoid destructive migration. Characterize the baseline, connect existing storage, projection, Fabric, run handling, transports and provenance before removing redundant selection, fallback and retirement paths under compatibility tests.

Compare captured provider requests across switches, replacement, unload, timeouts, faults, large outputs, nesting, races, revocation, cancellation, restart and isolation. Verify verbatim retained sources, zero summarization when off, exactly-once effects in continuation scenarios and deduplicated dream sources. Exercise steering during one long run, offline IPC, concurrent paired Web, network shutdown and Panel recovery at desktop and narrow widths. Benchmark identical fixtures for bytes, tokens, cache hits, compression duration, assembly latency percentiles and peak memory, separating cold and warm runs. Limit build memory and concurrency. Reconcile the linked references and disclose untested cases.

## 实施者选择 / Builder discretion

具体 Rust 类型、索引结构、兼容别名、事件字段与预算参数留给实施者，优先复用现有契约，以基准和故障测试决定。变更授权边界、破坏性迁移或更改三层语义需重新确认。

Choose Rust types, indexes, aliases, event fields and budget parameters using existing contracts, measurements and failure tests. Revisit authorization changes, destructive migration or altered layer semantics with the user.
