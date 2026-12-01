# Durable tool execution and session recovery / 工具执行持久化与会话恢复实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement the checked steps. Use isolated writers and delegate only independent deliverables, specialist work, or independent reviews.

**Goal / 目标** — Rebuild tool status, model history and UI from the session event stream and persist intent and receipt on either side of invocation. / 从会话事件重建工具状态、模型历史和 UI，在调用前后分别提交意图和回执。

**Architecture / 架构** — Session storage admits conditional transitions and the invocation owner records facts at the handler boundary. Harness and UI consume committed deliverables in request order. Standalone operations use isolated service-owned session keys. / 会话存储裁定条件转移，执行方在 handler 边界写入事实。Harness 和 UI 按请求顺序消费已提交结果。独立操作使用服务端管理的隔离会话键。

**Tech Stack / 技术栈** — Rust, Tokio, serde, SQLite WAL, Leptos/WASM, shared protocol and UI logic.

**Spec / 规格** — [Durable tool execution and session recovery](../specs/2026-11-30-durable-tool-session-recovery-design.md).

## Global constraints / 全局约束

- Reuse the actor, the WAL barrier, existing Capability fences, the recovery reducer and the shared transcript reducer. Keep authorization in Core and preserve the Harness file budget. / 复用 actor、WAL 屏障、Capability 栅栏、恢复归约器和共享会话渲染归约器。Core 保持授权权威。
- Original tool IDs and public RPC shapes remain stable. Distinguish physical attempts and omit private input from generic events, projections and tracing. / 保留模型调用 ID 与公开 RPC 形状，区分物理执行尝试，通用事件、投影和追踪不得记录私密输入。
- Preserve legacy unknown-outcome behavior and existing Safe Replay eligibility. A lost receipt never authorizes a fresh physical attempt. / 保留旧日志的未知语义与现有 Safe Replay 资格。回执丢失不授予重新执行许可。
- Build and edit in the isolated branch. Run `python qa/browser_live/check_memory.py` before Cargo commands and the reference document gate before final commit. / 在隔离分支构建与编辑。Cargo 前检查内存，最终提交前执行文档门。

## Review focus / 审阅重点

1. Unknown COMMIT acknowledgement or two contenders for the same invocation. The acknowledgement is reconciled by durable key and only one contender owns execution. Task 1.
2. Private or rewritten input and a capability revoked during the admission wait. The persisted evidence is safe and a stale lease cannot cross the boundary. Task 2.
3. Cancelled waiter with a live owner and faster later sibling. The owner writes its receipt independently, while the model sees its original tool message order. Task 2.
4. Standalone RPC with absent journal, a lost response, or two callers with the same role. The invocation fails closed on missing journal, and internal status access is principal-scoped. Task 3.
5. Receipt without presentation, legacy partial log, and hydrate without traces. Recovery distinguishes evidence and produces one authorized row per call across pagination and notifications. Tasks 1 and 4.

## Task 1 — Persist and reduce invocation facts / 提交与归约调用事实

**Files** — `src/session/tool_execution.rs`, `src/session/{mod,events,service,actor,in_process,store,reduction,boundary_repair}.rs` and neutral arms in exhaustive matches.

**Contract** — `ToolExecutionKey { turn_id: TurnId, call_id: String }` keys a logical call within a `SessionId`. A producer atomically pairs `ToolCallRequested` with `ToolExecutionTracked`, which carries an optional parent key. `ToolExecutionAdmitted` carries a UUID attempt, canonical target identity, input evidence and available generation. `ToolExecutionSettled` carries that attempt and an observed settlement category. Existing `ToolResult` and `ToolError` are deliverables. Add `SessionService::commit_tool_execution(&self, session: &SessionId, event: SessionEvent) -> Result<ToolExecutionCommit, SessionError>` with commit versus already recorded disposition. Only fresh admission or reconciliation of this owner's exact attempt grants execution. Delivery remains associated with the logical call.

- [ ] Add tests covering two contenders, duplicate identical settlement, inconsistent receipt, Barrier classification, legacy decoding, and the reducer states tracked only, admitted only, settled without deliverable, and conflicting. Run `cargo test -p alephcore --lib session::tool_execution` with an expected red run before the implementation.
- [ ] Route conditional commits through the existing actor and validate durable rows inside the same SQLite write transaction. Reconcile unknown acknowledgements by matching exact durable facts. Keep raw receipt payloads and sensitive inputs out of the generic event surface. Use the same evidence fold for live validation and crash classification.
- [ ] Extend `boundary_repair` to synthesize at most one durable deliverable per model-visible request when an observed receipt has no presentation, with explicit text for proven unadmitted, unknown, and observed settlement. Preserve legacy and replay paths. Run `cargo test -p alephcore --lib session::` and commit the storage and fold together.

## Task 2 — Attach the agent production boundary / 连线 Agent 生产执行边界

**Files** — `src/tools/scoped/{dispatch,mod}.rs`, `src/tools/dispatch_verdict.rs`, `src/harness/agent/{act,think}.rs`, the existing tool service trait and the runner wiring where the boundary context is built.

**Contract** — Pass the actual `SessionService`, `SessionId` and `ToolExecutionKey` to scoped dispatch. Copy the context into each canonical execution owner. Commit one identifiable admission and one observed receipt around each authorized physical handler invocation, including memory-owned dispatch and independently admitted child calls. Use the existing gates when dispatch has resumed after the admission write. Result persistence faults are execution continuity faults.

- [ ] Extend dispatch and Harness tests with a rejected commit before entry, post-commit stale lease, waiter exit, real failing receipt, a rewritten input, a secret-bearing private invocation, and two physically overlapping siblings. Check handler counts and inspect the persisted rows as well as model messages.
- [ ] Thread the boundary through the existing dispatch paths, including before activation where it constitutes a separately authorized effect. Commit execution settlement inside the owner before output authorization and post-hooks. Allocate child identities at independently admitted child dispatch and carry parent correlation.
- [ ] Commit deliverables when each sibling finishes. Assemble model messages in original call order. Remove converted paths' late effective-input capture and best-effort delivery writes. Derive the same order from the session projection after restart. Run `cargo test -p alephcore --lib tools::scoped` and the relevant Harness tests, then commit.

## Task 3 — Attach other production ingress / 连线其他生产入口

**Files** — `src/gateway/execution_engine/{slash_command,fast_path,shell_effect}.rs`, `src/gateway/handlers/tools_invoke.rs`, `src/gateway/mcp_face/mod.rs`, `src/routing/session_key.rs`, and the existing diagnostic/recovery readers.

**Contract** — Use Task 1 for standalone tools and Task 2's boundary for dispatch that already routes through scoped handler ownership. Keep external tool callers' existing authorization, schemas and outputs. Use an internal, server-generated operation scope even where a role cannot identify a returning caller.

- [ ] Inventory actual handler, child, shell launch/input/control and task endpoints from production call sites. Record their authorization, handler boundary, durable owner and receipt sites. Add tests exercising the slash missing-service path, raw registry execution, MCP scope or standalone recovery isolation, and authorization change where the shell path crosses an independent effect boundary.
- [ ] Refuse slash execution without the service and preserve its atomic fast-path open and close. Wrap standalone RPC and MCP requests in service-owned operations with principal visibility, a generated key and a persisted completion. Use the existing shell effect authority where it already owns the action, and correlate its evidence with the enclosing tool when present. Exclude operation keys from public chat enumeration, prompt history and automatic chat scans. Use authenticated owner metadata for recovery/diagnostics and dedicated private scope for callers with no stable principal.
- [ ] Run targeted gateway handler tests and the actual binary compile with `cargo check -p alephcore --bin aleph-server`. Commit the closed ingress paths.

## Task 4 — Recover the model and UI from durable state / 从耐久状态恢复模型与 UI

**Files** — `src/session/projection.rs`, `src/gateway/{session_projector,handlers/chat}.rs`, `shared/protocol/src/session_thread.rs`, the existing reducer in `shared/ui_logic/src/` and `interfaces/webchat/src/components/chat_sidebar.rs`.

**Contract** — History supplies a typed, authorized projection of call status keyed to the original call in its run. Rendering deduplicates that identity across live events, trace enrichment and paginated history. Restore prior model tool messages from committed deliverables ordered by the requests.

- [ ] Add a history regression with trace absent, multi-page hydration with a repeated call update, a private input, and a disconnected viewer denied by the transcript gate. Add a model test where replies arrive in the reverse order of their requests and one was synthesized on restart.
- [ ] Reuse the authorized history path and shared reducer to apply durable status. Treat trace payloads as optional enrichment. Use the current projection checkpoint/heal to catch up after downtime and consume the same durable ordering in the model projection. Remove trace-only status reconstruction on converted history paths.
- [ ] Run the relevant `cargo test -p alephcore --lib gateway::` targets and `cargo test -p shared-ui-logic`, then verify Panel history with `cargo test -p aleph-panel --lib chat_sidebar`. Commit the projections.

## Task 5 — Exercise restart and reconcile references / 实测重启并校对参考文档

**Files** — `qa/resume_boundary/run.sh` and its existing fixture, `docs/reference/{FEATURE_LOCATOR,ARCHITECTURE,TOOL_SYSTEM}.md` plus affected current-state references identified by the production census.

- [ ] Extend the real `kill -9` fixture at admission, handler settlement and projection catch-up boundaries. Check exact invocation counts, redaction, classification of legacy and new rows, faster sibling durability and model/Panel deduplication. Run the fixture phases against the built server and record exit status and assertions.
- [ ] Update bilingual reference text to match the production census and test evidence. Keep dated historical accounts intact. Run `python qa/browser_live/check_docs.py --self-test`, `python qa/browser_live/check_docs.py`, `git diff --check`, and the applicable subsystem checks in `docs/reference/DEVELOPMENT.md`.
- [ ] Have a fresh reviewer inspect actual owner lifetime, retry, authorization and transcript paths. Resolve confirmed gaps, rerun affected checks and commit the documented evidence on the isolated branch.
