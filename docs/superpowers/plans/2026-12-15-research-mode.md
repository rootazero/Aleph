# Research Mode Implementation Plan / 研究模式实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让用户在同一对话完成可核查、可调整的研究并按需实测。 / Deliver cited, editable research with optional confirmed experiments in the conversation.

**Architecture:** Rust Core 按研究保存批准、证据和版本。Zahir 暴露能力，现有回合负责执行，共享 Panel 回读状态。 / Rust Core owns consent, evidence and study revisions. Zahir exposes capabilities. Existing turns execute work and the shared Panel reads it back.

**Tech Stack:** Rust, Tokio, SQLite, NSH TSX, Desktop IPC, Gateway WebSocket, Python.

**Spec:** [已批准的双语设计 / Approved design](../specs/2026-12-15-research-mode-design.md) · `9c6c5297ae`

## Global Constraints / 全局约束

- 所有开发在 `.worktrees/` 下的研究分支，集成到 `feat/research-mode`。保留 main。基线 `2fade89bb831f4e6e19912d30029a12a11dcc42e`。 / Use isolated study worktrees. Integrate on the research branch only. Preserve main.
- 复用 [模式系统](../../reference/MODE_SYSTEM.md)、[路由](../../reference/SUBSYSTEM_ROUTING.md)、[架构红线](../../reference/REDLINES.md)。Core 独占授权与数据。模型决定查证策略。Harness 不增加研究策略或预算。 / Reuse existing profile, execution and capability contracts. Core enforces authority. The model decides research strategy. Keep the Harness budget unchanged.
- 未配置仍选 Auto。保留 Chat、Work、Code、Design、既有任务声明、团队锁定和恢复语义。默认最多一项研究在会话中派发。 / Preserve Auto, existing modes, task precedence, team locks and resume. Allow one dispatching study per session.
- 无确认不执行实验，默认一组基线和候选。私有衍生查询逐项确认，可批量。普通导出、分享和分支只带占位。 / Require plan consent for one default pair. Confirm exact private queries individually or in batches. Use placeholders for ordinary transfers.
- Desktop IPC 在网络关闭时启动。配对 Web 与 IPC 共享同一 Core。禁止用端口就绪替代 IPC 验证。 / Start with networking disabled. Verify native IPC independently and exercise paired Web concurrently against the same Core.
- 英文代码注释，中英双语文档。只选择 Flash 系列 DeepSeek。按相同工作量检验 100× 提速和 50% 代码目标，保留不达标结果。 / Use English comments, bilingual docs, and only Flash variants of DeepSeek. Report actual matched performance and size, including missed targets.

## Review Focus / 审查重点

1. 客户端超时后重发旧命令，换了用户或载荷时不得重放成功。 / Retry after actor or payload changes must fail. T3.
2. 两个问题共用一条来源，其中一个换版时不能误伤另一个。 / Editing one question must preserve independent uses of a shared source. T2.
3. 公开检索失败后，备用服务不能获得仅批准给主服务的词。 / Do not transfer consent to a fallback provider. T6.
4. 实验启动后崩溃，恢复不重复已经产生的效果。 / An interrupted measurement must not run twice. T7.
5. 旧会话的迟到通知与新会话同版本，不能替换新视图。 / A matching revision from another conversation must not repaint the pane. T10.

## 分工与检查方式 / Ownership and verification

主线先固定基线并交付 T1。之后由独立工作树并行做 T2 和 T5，主线推进 T3 的存储部分。T4 确定协议后并行做 T6、T7、T10，主线做 T8、T9。共享派发和注册入口由主线统一接入。T11 在集成后执行，T12 汇总。每项独立复核后再接入。没有独立交付物时不派工。

Capture the baseline before T1. Isolate T2 and T5 while the lead works on T3 storage. After T4 fixes the wire contract, run T6, T7 and T10 independently while the lead integrates T8 and T9. The lead owns shared dispatch and registration edits. Review each deliverable before integration. T11 and T12 verify the combined tree. Keep one writer per worktree.

并行只覆盖能独立验证的部分。T3 存储先用事务夹具，合入 T2 后接依赖传播。T5 先用固定工具结果验证解析器，等 T4 后接模型入口。T6 需要 T5 的来源类型。T7 只依赖 T3 和 T4。T8 在 T5、T6、T7 合入后统一接入派发。T9 可先用固定快照验证报告，待 T8 后测试真实报告流。T10 以 T4 线协议夹具开发，T11 对照真实服务。主线独占共享模块声明，子工作树的临时测试注册不重复合入。

Only independently testable parts overlap. T3 starts with transaction fixtures and consumes the T2 graph before integration. T5 starts with observed results and waits for T4 before exposing agent contributions. T6 requires T5 source types. T7 needs only T3 and T4. T8 connects dispatch after T5, T6 and T7 land. T9 can use snapshots before T8 and then exercises real reports. T10 uses T4 wire fixtures until T11 verifies the service. The lead owns shared module declarations and drops duplicate temporary test registrations.

以下为拟新增接口。每项路径相对仓库。测试断言使用该项夹具。先运行对应命令观察指定失败，修改后用同一命令复测。命令必须选中测试，零项不计通过。每项只暂存已核对的相关路径，执行 `git diff --cached --check`，再用所列提交命令。原始记录放在工作树内 `.superpowers/research/`。

Interfaces below are proposed. Paths are repository relative. Assertions use the named fixture of each task. Run the test before and after implementation. Require positive test counts. Stage only reviewed paths, check the staged diff, and commit using the indicated subject. Retain raw evidence in the task worktree.

---

### T1 · 模式目录和路由 / Profile and routing

**Files / 文件** `src/config/types/policies/session_mode.rs` · `src/config/types/tools.rs` · `src/builtin_tools/sessions/set_mode_tool.rs` · `src/capability/mode/tests.rs` · `src/gateway/execution_engine/turn_mode/tests.rs` · `src/gateway/handlers/commands.rs` · `src/gateway/handlers/config.rs` · `interfaces/tui/src/tui/commands.rs` · `qa/auto_mode_cases.jsonl`

**Interfaces / 接口** 扩展 / Extend `SessionMode::ALL` and `SessionMode::profile(self) -> &'static ModeProfile` with `Research`, ID `research`. Reuse `ModeHost::installed_modes(&self) -> Vec<SessionMode>`.

- [ ] 1. 写失败用例 / Add `research_catalog_round_trip` · `assert_eq!(SessionMode::from_id("research").map(|m| m.id()), Some("research"));`
- [ ] 2. 复现 / Run `cargo test --locked -p alephcore --lib research_catalog_round_trip` → None 与 Some 不符 / ID missing.
- [ ] 3. 先在隔离基线树构建服务器并保存 T11 输入。添加用途、主轮及委派提示、常驻检索和读取、按需发现开发工具。复用目录生成别名。增加中英文边界、显式模式撤销、团队锁、任务和恢复用例。工具描述与目录一致。 / Freeze the baseline binary first. Add purpose, primary and delegated prompts. Keep search and reads visible, defer development tools, inherit aliases from the catalog. Cover bilingual boundaries, revocation, team locks, tasks and recovery. Align tool help with the catalog.
- [ ] 4. 复测 / Repeat `cargo test --locked -p alephcore --lib research_catalog_round_trip` → 通过，再跑 / Pass, then run `cargo test --locked -p alephcore --lib mode` and `cargo test --locked -p aleph-tui --lib mode`. Check six choices and five concrete profiles.
- [ ] 5. 提交 / Commit `git commit -m "feat: route research through the installed mode catalog"`

### T2 · 证据依赖与五版实测 / Dependencies and five measured variants

**Files / 文件** `src/lib.rs` · `src/research/mod.rs` · `src/research/evidence.rs` · `src/research/evidence/tests.rs` · `src/research/evidence/bench.rs` (仅测试构建 / test builds only)

**Interfaces / 接口** 定义 / Define `EvidenceGraph`, `Change`, `FindingId`, `ResearchError` and `EvidenceGraph::affected(&self, change: &Change) -> Result<BTreeSet<FindingId>, ResearchError>`. T3 persists the canonical edges.

- [ ] 1. 写失败用例 / Add `shared_source_keeps_other_question` · `assert_eq!(graph.affected(&edit_q1).unwrap(), BTreeSet::from([f1, synthesis]));`
- [ ] 2. 复现 / Run `cargo test --locked -p alephcore --lib shared_source_keeps_other_question` → 无依赖传播 / Missing graph.
- [ ] 3. 用全量重扫作独立对照，另测按轮传播、临时反向索引、持久反向索引和 SQLite 递归查询。相同种子覆盖链、扇出、菱形、多版本及孤点。拒绝环和跨研究引用。换问题只影响该问题，换来源影响所有依赖，恢复不得自动洗掉待复核。 / Compare full rescan, iterative propagation, transient and maintained reverse indexes, and recursive SQL on identical seeded chains, fans, diamonds, revisions and isolated nodes. Reject cycles and foreign IDs. Invalidate transitively, preserving stale status on restoration.
- [ ] 4. 复测 / Repeat `cargo test --locked -p alephcore --lib shared_source_keeps_other_question` → 结果集完全相同 / All sets match. Run `cargo test --locked -p alephcore --release --lib research_invalidation_bench -- --ignored --nocapture --test-threads=1` via a test-only module. Compare 32, 256, 2048 findings, 5 warmups and 30 alternating samples per shape. Record p50, p95, writes, peak memory and lines. Keep the winner, correctness fixture and reproducible comparison under QA only.
- [ ] 5. 提交 / Commit `git commit -m "feat: invalidate only findings dependent on changed evidence"`

### T3 · 研究记录与事务 / Durable studies and transactions

**Files / 文件** `src/research/mod.rs` · `src/research/store.rs` · `src/research/store/tests.rs` · `src/research/state.rs` · `src/gateway/handlers/session/db_handlers/modify.rs`

**Interfaces / 接口** T2 → `StudyKey { scope, session, study_id }`, `StudySnapshot`, `Update { expected_revision, command_id, action }`, `StudyStore::apply(&self, actor: &Actor, key: &StudyKey, update: Update) -> Result<StudySnapshot, ResearchError>` and `StudyStore::purge_session(&self, scope: &ScopeId, session: &str) -> Result<(), ResearchError>`.

- [ ] 1. 写失败用例 / Add `retry_binds_actor_and_payload` · `assert!(matches!(retry_with_changed_payload(), Err(ResearchError::CommandConflict)));`
- [ ] 2. 复现 / Run `cargo test --locked -p alephcore --lib research::store` → 未实现去重 / No durable deduplication.
- [ ] 3. 使用已有 SQLite 打开约定和单事务。保留研究版本、代次、来源版本、证据、预算、回执及报告。先授权再按主体和请求摘要检查重试，随后比较预期版本。按原 run ID 去重首发，限制单会话派发，禁止版本溢出。重置和删除清理，失败可重试。 / Use one SQLite transaction. Bind idempotency to actor and payload after authorization and before revision checks. Deduplicate creation by run. Enforce one dispatching study, checked increments, state transitions, and retryable reset and deletion. Persist versions, evidence, budgets, receipts and reports.
- [ ] 4. 复测 / Repeat `cargo test --locked -p alephcore --lib research::store` → 同请求只写一次，变更载荷、主体和旧版本拒绝 / Identical retry writes once. Changed payload, foreign actor, stale edit, overflow and concurrent starts fail. Reopen, purge and replay tests pass.
- [ ] 5. 提交 / Commit `git commit -m "feat: persist scoped research studies and revisioned commands"`

### T4 · 能力、用户操作与通知 / Capability and control contract

**Files / 文件** `src/capability/mod.rs` · `src/capability/research.rs` · `src/capability/projection_host.rs` · `src/gateway/handlers/mod.rs` · `src/gateway/handlers/research.rs` · `src/gateway/event_emitter/mod.rs` · `src/gateway/event_emitter/research.rs` · `src/gateway/method_census.rs` · `src/gateway/method_visibility.rs` · `src/gateway/method_admin.rs` · `src/bin/aleph-server/commands/start/builder/handlers/session.rs` · `src/bin/aleph-server/commands/start/mod.rs`

**Interfaces / 接口** T3 → `ResearchService::apply(&self, actor: &Actor, key: &StudyKey, update: Update) -> Result<StudySnapshot, ResearchError>`. `research.list {session_key}` → `{items}`. `research.get {session_key, study_id}` and `research.update {session_key, study_id, expected_revision, command_id, action}` → `{study_id, revision, run_id, state, questions, sources, findings, decisions, reports, budget}`. `research.changed {session_key, study_id, revision}`.

- [ ] 1. 写失败用例 / Add `research_revocation_blocks_read_and_write` · `assert_eq!(after_revoke.successful_calls(), 0);`
- [ ] 2. 复现 / Run `cargo test --locked -p alephcore --lib research_revocation` → 缺少能力 / No mounted resource. Add the competing-client fixture with distinct command IDs and `expected_revision = "9007199254740993"`. Only one write can commit.
- [ ] 3. 按现有 ProjectionHost 挂载读取、命令、贡献及订阅能力。RPC 从连接提取主体。用户操作为 pause、resume、stop、add_question、edit_question、remove_question、add_source、exclude_source、restore_source、decide_query、confirm_experiment、export_report。模型只允许贡献问题、主张和证据关联。检查会话归属与代次。提交后才发最小通知，冲突携带当前版本。`action` 使用带 `kind` 的枚举，`revision` 和 `expected_revision` 以十进制字符串传输，避免 JS 精度损失。 / Mount read, command, contribution and event contracts under existing ownership. Derive actor from connection. Enforce user-only operations, check leases and scope, notify only after commit. Return current revision on conflict. Use a `kind` tag for actions and decimal strings for revisions to preserve integer precision in JavaScript.
- [ ] 4. 复测 / Repeat `cargo test --locked -p alephcore --lib research_revocation` → 撤销、跨会话、变更主体、模型代签均拒绝 / Reject stale leases, foreign sessions, changed actors and model approvals. Run `python3 scripts/capability_wiring_audit.py` and `python3 scripts/event_wire_audit.py` against baseline. Check both server registrations.
- [ ] 5. 提交 / Commit `git commit -m "feat: project research controls and revision events through Zahir"`

### T5 · 可信出处与模型贡献 / Source capture and model contributions

**Files / 文件** `src/research/capture.rs` · `src/research/capture/tests.rs` · `src/builtin_tools/research.rs` · `src/builtin_tools/mod.rs` · `src/executor/builtin_registry/definitions.rs` · `src/executor/builtin_registry/groups.rs` · `src/executor/builtin_registry/registry/struct_def.rs` · `src/executor/builtin_registry/registry/tool_registry_impl.rs` · `src/executor/builtin_registry/builder/constructor/mod.rs` · `src/executor/builtin_registry/builder/optional_tools.rs`

**Interfaces / 接口** T1 → `ObservedSource`, `SourceVersion`, `EvidenceRef`, `capture(call: &ToolExecutionKey, source: ObservedSource) -> Result<EvidenceRef, ResearchError>`. Integrate T2–T4 via `research_contribute` with typed question, claim, support and counterevidence inputs.

- [ ] 1. 写失败用例 / Add `research_capture_rejects_snippet_as_fact` · `assert!(!snippet.can_support_verified_fact());`
- [ ] 2. 复现 / Run `cargo test --locked -p alephcore --lib research::capture` → 无证据类型 / Missing typed evidence.
- [ ] 3. 先独立实现结果解析，等 T4 后接入。只从真实调用接收搜索、网页、本地读取、附件和实验结果。提取版本、获取时间、调用 ID、定位和有界摘录，大结果保留原引用。模型只能引用已记录的 ID。主线在 T8 接入原始结果，检查代理角色和作用域。 / Build parsers independently. Bind observed data to call, version, locator, timestamp and bounded excerpt before truncation. Store original handles for large results. Let models link existing IDs only. Wire live observations in T8.
- [ ] 4. 复测 / Repeat `cargo test --locked -p alephcore --lib research::capture` → 覆盖小结果、重复网址换版、失效引用、捏造摘录、反证和其他会话 / Pass small output, changed URL content, stale refs, invented quotes, counterevidence and cross-session cases. Verify registration and actual dispatch in T8.
- [ ] 5. 提交 / Commit `git commit -m "feat: bind research evidence to observed tool results"`

### T6 · 私有查询与来源限制 / Private queries and source constraints

**Files / 文件** `src/research/egress.rs` · `src/research/egress/tests.rs` · `src/search/registry.rs` · `src/builtin_tools/search.rs` · `src/builtin_tools/web_fetch/mod.rs` · `src/agents/subagent_spawner/mod.rs`

**Interfaces / 接口** T4–T5 → `OutboundQuery { destination, terms, scope_revision }`, `authorize_query(study: &StudySnapshot, query: &OutboundQuery) -> Result<QueryPermit, ResearchError>`. Store consent through `decide_query` only.

- [ ] 1. 写失败用例 / Add `private_fallback_needs_own_consent` · `assert_eq!(fallback.received_queries(), Vec::<String>::new());`
- [ ] 2. 复现 / Run `cargo test --locked -p alephcore --lib research::egress` → 备用服务可见未确认词 / No per-destination consent.
- [ ] 3. 给仅公开资料的检索保留隔离输入。混合、未知和子任务默认继承更严格范围。每个供应商在派发前按确切词、目的地、范围版本判断。编辑后重检。抓取、重定向、委派、外部工具及日志执行同一范围。拒绝后仅用许可材料。 / Isolate public inputs. Carry private exposure through child calls. Check exact terms, destination and scope revision at each actual provider. Recheck edits and redirects. Restrict alternative outbound calls and logs. Continue with permitted inputs after refusal.
- [ ] 4. 复测 / Repeat `cargo test --locked -p alephcore --lib research::egress` → 两台本地记录服务核实批准、拒绝、改写、切换供应商、批量及仅本地 / Confirm exact request bodies with two local recording providers across consent, refusal, rewrite, fallback, batching and offline-only cases. No private sentinel in logs.
- [ ] 5. 提交 / Commit `git commit -m "feat: enforce user consent for private research queries"`

### T7 · 实验与总预算 / Experiments and shared limits

**Files / 文件** `src/research/experiment.rs` · `src/research/experiment/tests.rs` · `src/research/budget.rs` · `src/session/tool_execution.rs` · `src/gateway/handlers/exec_approvals.rs`

**Interfaces / 接口** T3–T4 → `reserve(key: &StudyKey, attempt: &Attempt) -> Result<Reservation, ResearchError>` on `StudyStore`. `ExperimentPlan` binds workspace revision, actor, inputs, commands, metric direction, repetitions, bounds and plan revision. `ExperimentReceipt` links actual settlement and raw artifacts.

- [ ] 1. 写失败用例 / Add `interrupted_measurement_is_not_reissued` · `assert_eq!(count_invocations_after_recovery(), 1);`
- [ ] 2. 复现 / Run `cargo test --locked -p alephcore --lib research::experiment` → 缺确认或重复执行 / No confirmed-attempt ledger.
- [ ] 3. 自然语言只提案。用户通过 confirm_experiment 批准该版本，工具另行审批。Core 预留查询、抓取、并发、实验、时间和用量，子任务共享，取更严上限。对无上限配置采用有限初值，T11 记录校准依据。失去工作区、授权或预算时停发。执行本地确定性对照，保留原始样本、失败、退出状态与复现信息。 / Confirm only via the user action. Apply existing execution approvals separately. Reserve all counters atomically across children. Enforce finite limits, calibrate in T11, and stop on unknown limits or revocation. Compare one local baseline and candidate by default. Keep samples, errors, environment and exit status.
- [ ] 4. 复测 / Repeat `cargo test --locked -p alephcore --lib research::experiment` → 无批准执行零次，改版失效，重启不重跑，模拟和失败不得胜出 / Assert zero unapproved calls, invalidate changed plans, prevent duplicate effects after restart, test concurrent budget exhaustion and reject simulated or failed winners.
- [ ] 5. 提交 / Commit `git commit -m "feat: bind research experiments to confirmed plans and budgets"`

### T8 · 运行、暂停和恢复 / Run lifecycle and recovery

**Files / 文件** `src/research/runtime.rs` · `src/research/runtime/tests.rs` · `src/gateway/execution_engine/run_loop/inner.rs` · `src/gateway/execution_engine/run_loop/mod.rs` · `src/gateway/resume_coordinator.rs` · `src/tools/turn_context.rs` · `src/tools/scoped/mod.rs` · `src/tools/scoped/dispatch.rs` · `src/orchestrator/harness_bridge/prompt_build.rs`

**Interfaces / 接口** T1–T7 → `ResearchRun { key, generation, run_id }`, `ResearchService::begin(&self, actor: &Actor, request: StudyRequest) -> Result<ResearchRun, ResearchError>`. `StudyRequest` distinguishes new, explicit follow-up and authorized resume. 原子复用旧请求，不让模型选择主体 / Derive the actor from the authenticated run and reuse duplicate admissions atomically. Match `(generation, question_revision, call_id)` on settlement.

- [ ] 1. 写失败用例 / Add `research_late_result_only_settles` · `assert_eq!(after_pause.current_findings(), before_pause.current_findings());`
- [ ] 2. 复现 / Run `cargo test --locked -p alephcore --lib research::runtime` → 无代次隔离 / No settlement fence.
- [ ] 3. 主线在工具准备前建立研究上下文，按 run ID 接回既有研究。将约束和缺口注入现有提示层。接入 T5 捕获、T6 外发和 T7 预留，先封闭旧代再取消。等待在途结算，重启核对账本，显式继续生成新代次。普通轮次不占预算。保留队列、引导、强插语义。 / Bind after mode selection and before tool preparation. Reuse prompt layers. Wire observations, egress checks and reservations. Fence before cancel, wait for settlement, reconcile after reboot and issue a new generation on explicit resume. Preserve queue, steer and interrupt behavior.
- [ ] 4. 复测 / Repeat `cargo test --locked -p alephcore --lib research::runtime` → 回放并发读取、暂停时改问题、强插、任务声明、切换模式、拒绝授权和崩溃 / Replay parallel reads, edits, interrupt, task modes, mode switches, refusal and crashes. Verify automatic research entry, explicit history continuation, offline startup, and no study creation during other modes. Run `cargo test --locked -p alephcore --lib research` and `cargo test --locked -p alephcore --lib turn_mode`.
- [ ] 5. 提交 / Commit `git commit -m "feat: run interruptible research through existing agent turns"`

### T9 · 报告、引用与隐私 / Reports, citations and privacy

**Files / 文件** `src/research/report.rs` · `src/research/report/tests.rs` · `src/builtin_tools/artifact_publish.rs` · `src/artifacts/store.rs` · `src/gateway/handlers/artifacts.rs` · `src/gateway/server/artifact_route.rs` · `src/export/session_html.rs` · `src/agents/subagent_spawner/fork.rs`

**Interfaces / 接口** T3–T5 → `render_report(study: &StudySnapshot, audience: Audience) -> Result<ReportVersion, ResearchError>`. `Audience` distinguishes authorized original session, ordinary transfer and explicit report export.

- [ ] 1. 写失败用例 / Add `private_summary_never_leaves_with_session` · `assert!(!ordinary_export.contains(PRIVATE_SENTINEL));`
- [ ] 2. 复现 / Run `cargo test --locked -p alephcore --lib research::report` → 缺衍生可见性 / No inherited visibility.
- [ ] 3. 按结论列出证据定位、反证、推断、缺口和复现实验。来源变更标旧版过期。发布失败可重试。私有内容及衍生信息只在授权原会话回读，普通消息、共享、附件、分支、历史和导出投影采用占位，通用产物读取及下载复查。单独导出逐项复验，权限丧失即拒绝。 / Render citations, disputes, inference, gaps and reproducibility. Mark old versions stale. Support retry. Keep private data in scoped reads. Redact transferred text, history, links, forks and attachments. Recheck every item before explicit export.
- [ ] 4. 复测 / Repeat `cargo test --locked -p alephcore --lib research::report` → HTML、Markdown、附件、旧链接、撤销和单独导出均符合权限 / Test both export formats, attachment paths, stale links, revocation and explicit export. `cargo test --locked -p alephcore --lib artifacts` preserves ordinary files.
- [ ] 5. 提交 / Commit `git commit -m "feat: deliver versioned findings and scoped research reports"`

### T10 · 共享右栏与用户确认 / Shared Panel and user decisions

**Files / 文件** `interfaces/panel/modules/Chat.tsx` · `interfaces/panel/modules/chat/sessionModes.ts` · `interfaces/panel/modules/chat/sessionModes.test.ts` · `interfaces/panel/modules/chat/ResearchPane.tsx` · `interfaces/panel/modules/chat/research.ts` · `interfaces/panel/modules/chat/ResearchPane.test.tsx` · `interfaces/panel/App.test.tsx` · `interfaces/panel/shell/sdk.ts` · `interfaces/tui/src/tui/commands.rs` · `interfaces/panel/modules/chat/modeCommands.ts`

**Interfaces / 接口** T4 → `acceptResearchUpdate(active: ResearchIdentity, update: ResearchIdentity): boolean`, `ResearchPane(props: ResearchPaneProps)` and Core-backed controls. Identity includes connection generation, session, study, revision and active run. Accept history only through an explicit history selection.

- [ ] 1. 写失败用例 / Add `late_other_session_same_revision` · `expect(acceptResearchUpdate(active, otherSession)).toBe(false);`
- [ ] 2. 复现 / Run `nsh test interfaces/panel/modules/chat/ResearchPane.test.tsx` → 缺匹配规则 / Missing identity check.
- [ ] 3. 在现有 WorkspacePane 内呈现问题、来源、结论。自动路由只匹配本轮，尊重手动关闭和已占用工作区。提供编辑、增删、暂停、复核、实验计划和外发词确认、报告导出。服务端版本变化后回读，断线和冲突保留草稿。复用现有中英文字串和紧凑布局。TUI 支持模式与可读摘要。 / Build A + E in the existing workspace. Honor manual dismissal, current run and occupied panes. Support edits, pause, evidence review, both consent flows, and export. Refetch on gaps, preserve drafts, localize and support compact layouts. Keep TUI commands and readable summaries.
- [ ] 4. 复测 / Repeat `nsh test interfaces/panel/modules/chat/ResearchPane.test.tsx` → 同版本异会话、断线、重连、无权限、空态、焦点和键盘通过 / Pass stale identities, gaps, reconnect, denial, empty states, focus and keyboard. Run `nsh test interfaces/panel`, `nsh check interfaces/panel` and `node --test interfaces/panel/web/host.test.mjs`.
- [ ] 5. 提交 / Commit `git commit -m "feat: inspect and steer research in the shared workspace"`

### T11 · 真实双通道与性能对照 / Dual transport and measurements

**Files / 文件** `qa/research_dual.py` · `qa/test_research_dual.py` · `qa/research_bench.py` · `qa/auto_mode_dual.py` · `qa/mode_profiles_bench.py` · `qa/mode_profiles_size.py`

**Interfaces / 接口** T1–T10 → `python3 qa/research_dual.py "$AFTER" "$OUT/dual"` and `python3 qa/research_bench.py "$BEFORE" "$AFTER" "$OUT/bench"`. Reuse `qa/auto_mode_dual.py` and the native endpoint fixture. Inputs are absolute binary and evidence paths.

- [ ] 1. 写失败用例 / Add `test_one_commit_for_two_writers` · `self.assertEqual((accepted, conflicts, notifications), (1, 1, 1))`
- [ ] 2. 复现 / Run `python3 -B -m unittest discover -s qa -p test_research_dual.py` → 模拟双写应被断言捕获 / A double-accept fixture must fail.
- [ ] 3. 同配置构建两端，私有 HOME 和 ALEPH_HOME。启动网络关闭的 Core，原生 IPC 配对 Web，双方同时修改，轮换先后，断开重连，关网后继续 IPC。真实 Panel 验证键盘、390 和 1360 像素、两语及切换。脚本模型跑可控路径，真实模型数据单列。 / Match toolchain and inputs. Start offline, enable networking through IPC, pair Web, race clients, reconnect, disable networking and continue IPC. Exercise both real Panel hosts, keyboard, locales and sizes. Separate scripted coverage from real-model results.
- [ ] 4. 复测 / Repeat `python3 -B -m unittest discover -s qa -p test_research_dual.py` → 单测通过并执行两条接口命令 / Pass fixtures and both entry commands. Also run `python3 qa/auto_mode_dual.py "$AFTER" "$OUT/auto"` and `python3 qa/mode_profiles_size.py 2fade89bb8 HEAD`. Verify the current four-mode baseline with the same replay fixture. Do not use the legacy Work-only `--baseline` switch. Require zero disclosure, duplicate effects and cross-session writes. Retain all timings and failures.
- [ ] 5. 提交 / Commit `git commit -m "test: verify research across native IPC and paired Web"`

### T12 · 清理、参考文档与证据 / Cleanup, references and evidence

**Files / 文件** `docs/reference/FEATURE_LOCATOR.md` · `docs/reference/MODE_SYSTEM.md` · `docs/reference/SUBSYSTEM_ROUTING.md` · `docs/superpowers/runs/2026-12-15-research-mode.md` · `qa/test_research_docs.py`

**Interfaces / 接口** T11 → 双语功能定位和可复现实测报告 / Bilingual locator, verified references and reproduction log tied to the exact product commit.

- [ ] 1. 写失败用例 / Add `test_research_entry_matches_catalog` · `self.assertIn("/research", session_modes_section)`
- [ ] 2. 复现 / Run `python3 -B -m unittest discover -s qa -p test_research_docs.py` → 缺新模式入口 / Missing profile entry.
- [ ] 3. 清理临时代码和旧名单，保留模板及其他模式。校准第 3.18 和 5.16 节、会话模式、子系统验证入口和新增链接。记录样本、环境、工具链、提交、预算和原始证据路径。 / Remove obsolete lists and prototypes from production. Preserve existing profiles and templates. Update sections 3.18 and 5.16, mode semantics and verification routes. Record commits, samples, limits, raw evidence and environment.
- [ ] 4. 复测 / Repeat `python3 -B -m unittest discover -s qa -p test_research_docs.py` → 链接与命令核对通过 / Verify anchors and aliases. Compare `python3 scripts/doc_wiring_audit.py` under matched conditions. Run `cargo test --locked -p alephcore --lib`, `cargo test --locked -p aleph-tui --lib`, `cargo test --locked -p aleph-protocol --lib` and `git diff --check 2fade89bb8 HEAD`. Review all changes and confirm a clean branch.
- [ ] 5. 提交 / Commit `git commit -m "docs: verify research mode behavior and measurement results"`

## 对照与交付 / Matched comparisons and delivery

- T1 与 T11 分别用基线和候选工作树的 `cargo build --locked -p alephcore --bin aleph-server`。分别保存二进制和校验值。固定依赖、子模块状态、工作负载、模型应答及编译配置。使用含 websockets 的 Python 环境。 / Use the same build command in both trees. Preserve each binary and digest. Match dependencies, submodule state, workload, model responses and build settings. Use Python with websockets.
- T11 先用两端各自的 `python3 qa/mode_profiles_bench.py "$BINARY" "$OUT/$VARIANT"` 获取旧路径指标。每轮交替顺序，至少 5 对冷启动和 30 对热样本。计时区间分别为提交到路由、到首个有效结果、检索派发到返回、通知到面板可见。单列新增研究的资源用量。 / Alternate run order. Collect at least five cold pairs and thirty warm pairs. Measure routing, first useful result, retrieval and notification-to-paint separately. Report new research costs separately.
- T12 同表展示样本数、p50、最近秩 p95、错误率、相同范围生产代码行数、增量及产物字节数。两端计时统一使用单调时钟，零样本或失败样本不可当作加速。 / Report counts, medians, nearest-rank p95, failures, matched production lines, added lines and bytes. Use monotonic timing. Empty and failed runs establish no speedup.
- 提交前对照设计逐项验收。未执行的外部模型与平台明确标出。记录分支、提交与工作树状态。 / Reconcile results with the approved design. Name untested external models and platforms. Record branch, commits and worktree status.
