# Tool System

> Current-state cross-subsystem map: [`FEATURE_LOCATOR.md`](FEATURE_LOCATOR.md#current-state--当前现状). This document owns callable Tool dispatch and its raw compatibility boundary; it does not imply that deferred Capability kinds are mounted through the Tool registry. / 当前现状跨子系统地图：[`FEATURE_LOCATOR.md`](FEATURE_LOCATOR.md#current-state--当前现状)。本文档拥有 callable Tool dispatch 与 raw compatibility 边界；这不表示 deferred Capability kinds 已通过 Tool registry mount。

> AlephTool trait, built-in tools, and tool development guide

---

## ToolService — production stack

Harness consumers depend on `Arc<dyn ToolService>` exclusively:

```rust
pub trait ToolService: Send + Sync + 'static {
    async fn execute(&self, name: &str, input: Value) -> Result<ToolOutput, ToolError>;
    async fn list(&self) -> Vec<ToolDefinition>;
    async fn describe(&self, name: &str) -> Option<ToolDefinition>;
    fn dispatcher_schema(&self) -> Arc<[crate::dispatcher::ToolDefinition]>;
}
```

Production harness impl: **`ScopedToolService`** (`src/tools/scoped/`). For agent
turns, the Gateway builds one per request via
`gateway::execution_engine::tool_service_builder::build_request_tool_service`
and supplies it as `FlowRequest::tool_service` so each turn sees an
allow-listed view over the shared `LoopToolRegistry`.

`ScopedToolService` carries the HITL seams natively:
- `with_confirmation(requester)` — gates `requires_confirmation`
  tools through `ApprovalRequester` (wired at boot to
  `ChannelApprovalBridgeAdapter`).
- `with_turn_context(TurnContext)` — scopes the `TURN_CONTEXT` task-local for
  every tool call so HITL tools (`ask_user`, sandbox escalations, channel
  approval) can route back to the originating channel.

Tool authors implement `AlephTool` (typed) or `LoopTool` (untyped via
`RegistryToolAdapter`). The harness fallback `AgentHarnessRunner.tool_service`
is `NullToolService` (`src/tools/null.rs`) — production never reaches it
because Gateway always supplies the per-request override; a `NotFound` from
that service signals upstream wiring regression.

The pre-`ScopedToolService` Phase 2 decorator chain (`facade.rs` /
`dispatch.rs` / `registry.rs` / `middleware/` / `handlers/`, ~2700 lines) was
deleted in 2026-05-20; it was unreachable because agent-turn requests
overrode it. This is not a claim that all RPC dispatch is scoped. See
`docs/superpowers/specs/2026-05-19-hitl-loop-closure-design.md` §8.

---

## Shell 主动授权

`src/gateway/execution_engine/shell_native.rs` 根据当前入口、操作员绑定和宿主目录筛选 `bash.native_action`。模型只能原样选择已发布目标，不能附带命令或输入。多台设备匹配时由请求人选定。Windows 安装支持发布时固定的 Git for Windows，先查库存，缺失才申请。GitHub 登录和 SSH 连接检查另有[平台前提](WINDOWS_RUNTIME.md#本机-shell-授权--local-shell-consent)。`shell_access` 的静态配置查询不会建立 SSH 连接。`needs_operator` 等待可信设备，`outcome_unknown` 只读核验。取消或失联不构成完成证据。

## Startup capability restrictions / 启动期 Capability 限制

`policies.capability_constraints` is a typed, startup-applied map keyed by a
fully qualified capability ID. The final `/` separates namespace and name;
segments must be nonempty and contain no whitespace/control characters. A
well-formed target may arrive after startup. Empty defaults are omitted from
serialized config. Both the parent section and every child need **Restart**;
editing the file does not modify an already compiled Policy runtime.

`policies.capability_constraints` 为按完整 Capability ID 索引的类型化启动配置。
末尾 `/` 分隔 namespace 与 name，各段非空且不含空白/控制字符；合法但尚未出现
的目标保留为 pending。空默认值不写入配置。父节与叶字段均需 **Restart**，写盘
不会改变已经编译的运行时规则。

```toml
[policies.capability_constraints."aleph/tools/example".time]
start_hour = 9
end_hour = 17

[policies.capability_constraints."aleph/tools/example".resource]
unit = "active_calls"
max_active = 2

[policies.capability_constraints."aleph/tools/example".required_conditions]
provider_ready = true
```

- Time uses the existing **UTC**, inclusive-start/exclusive-end evaluator:
  `9..17` admits 09:00 but not 17:00; `22..6` crosses midnight. Hours must satisfy
  `start_hour < 24`, `end_hour <= 24`, and differ. No local timezone conversion.
- `max_active` must be positive. `active_calls` counts other operations on the
  same source attachment, excluding the candidate. The non-Clone RAII guard
  stays with the actual operation until completion, not just the waiting caller.
  The strict-below check is **not a process-wide atomic semaphore**.
- `pty_sessions` reads the real source-owned session count: spawn allocates;
  input/attach/resize use existing resources; close releases. Existing/Release
  skip only the resource predicate, never time, required facts, lease, or lifecycle.
  Provider stop/revoke remains an unconditional cleanup path.
- Required facts are read live after approval, outside ownership/registry locks.
  Unknown readers/units are rejected at attachment; missing/false facts, reader
  failure, stale captures, and configured targets without attachments deny.
  Independent live surfaces behind one Tool ingress do not replace each other's
  readers or reset their in-flight counts.

时间使用既有 **UTC** 半开窗口，支持跨午夜，不转换成本地时区。资源上限必须为正；
`active_calls` 只统计同一 source attachment 的其他实际操作，不含候选操作，且不是
全局原子信号量。guard 必须随实际操作存活。`pty_sessions` 使用真实 session 数，
spawn 分配，input/attach/resize 复用，close 回收；复用/回收仅跳过资源谓词，其他
限制仍有效。stop/revoke 的清理不走分配闸。facts 由真实 owner 在审批后提供，缺失、
失败、旧 capture、无 attachment 或不支持的 reader/unit 均拒绝；同入口多个 surface
不互相覆盖 reader 或计数。

The trusted ingress supplies the real caller actor and separate authenticated
principal. Runtime admission does not equate that actor with the captured
capability owner: a legal Session/Run may call a Runtime-owned Tool. Existing
`Policy::resolve` owner checks and owning-ingress authorization remain unchanged;
never rewrite the caller as the owner to satisfy a gate. Task 2 must separately
prove unauthorized callers have zero effect at the actual ingress.
可信入口提供真实 actor，用户 principal 独立保存。合法 Session/Run 可以调用
Runtime-owned Tool，附加 runtime 限制不比较 actor 与 captured owner 是否相同。
原 `Policy::resolve` 和入口授权完全保留，不得把调用者改写成 owner 来过闸；Task 2
仍须在真实入口证明未授权调用零 effect，不能用「不同 actor 被拒」代替。

These APIs add restrictions to existing permission, visibility, provider and
lease gates; they do not grant authority. This Task 1 foundation does **not**
claim the production dispatch/PTY/Panel ingress wiring is complete. / 这些 API
只增加限制，不替代或授予既有权限；Task 1 基础设施不表示生产派发、PTY 或 Panel
入口已经接线完成。

---

## Thought translation / 思考译写

The current Panel requests one settled, readable provider thought block by
`session_key`, `run_id`, and its opaque `block_id`. Core resolves the original
through owner-scoped replay. The destination includes the label shown in the
reader and an opaque revision for the active recipient. Core checks that revision
before sending and checks authorization again before delivering queued output.
`thought_translate_machine` and `thought_translate_ai` are canonical Tool
Capabilities. The translation route uses the scoped dispatch admission for the
exact captured handler and input. The machine binding names a ready MCP tool that
accepts `{"text":"…","target_language":"zh"}` (or `en`) and returns a single MCP
text content block containing `{"text":"…"}`. Core validates that envelope before
sending the text to the reader. The AI binding names an enabled
`provider/model` and makes a tools-disabled translation call. Operators set
`machine_tool` and `ai_model` independently under `[thought_translation]`.

当前 Panel 按 `session_key`、`run_id` 和不透明 `block_id` 请求一条已落定且可读的
模型思考。Core 通过所有者范围内的回放读取原文。目标包含阅读器显示的名称和
当前接收方的不透明版本。Core 在派发前核对版本，在交付排队译文前再次验证权限。
两个引擎走规范 Tool Capability，派发凭证绑定实际捕获的处理器及输入。机器引擎接收
`text` 与 `target_language`，以单条 MCP 文本块返回含 `text` 的 JSON。Core 校验该
结构后将译文送至阅读器。AI 引擎调用指定的 `provider/model` 并关闭工具。
运维在 `[thought_translation]` 分别配置 `machine_tool` 和 `ai_model`。

The gateway binds translation updates to the initiating connection and keeps
translation output in memory. See [the gateway registration and bounds](../../src/gateway/handlers/thought_translation.rs)
and [the scoped capability dispatch](../../src/tools/scoped/ephemeral.rs).
网关按触发请求的连接交付译文，结果只保存在内存中。

## Durable execution boundary / 持久执行边界

[`ExecutionJournal`](../../src/tools/execution_journal.rs) carries the existing session service and the `(turn_id, call_id)` key. A tracked call owns a conditional admission and settlement. Scoped handlers and the slash fast path write their receipts inside the invocation owner, including tasks that can outlive a waiting caller. A tracked key grants at most one handler attempt. If the waiter times out while the owner is still active, its delivery reports an unknown outcome, and the owner's eventual receipt remains authoritative. A journal failure propagates as a storage failure and blocks normal delivery. Tracked dispatch bypasses the legacy transparent rebind retry. An independently dispatched child opens its own tracked call with parent correlation. [Dispatch implementation](../../src/tools/scoped/dispatch.rs)

`ExecutionJournal` 持有既有会话服务和 `(turn_id, call_id)` 键。每次受跟踪调用通过条件写入提交准入与结算。Scoped handler 和 slash 快速路径在执行方内部写回执，覆盖等待方退出后仍执行的任务。每个受跟踪调用键只准入一次。等待方超时时交付未知结果，执行方后续写入的回执仍是结算权威。日志写入失败按存储错误传播并阻止正常交付。受跟踪派发绕开旧版透明重绑重试。独立调度的子调用另开调用记录并关联父调用。 [派发实现](../../src/tools/scoped/dispatch.rs)

The slash fast path opens and closes its run through atomic batches. Standalone `tools.invoke`, MCP `tools/call`, and Gateway Terminal calls use server-generated operation keys in the same store. A verified user can read their own status through the internal read API. Unbound operations are server-only. Operation records stay outside chat, prompt and automatic chat resumption, and their raw arguments and results stay out of the operation journal. Terminal retains the existing handler lease and `PtyManager` ownership. The paired shell launch records a child attempt around its sandbox launch, and background shell processes keep their own process journal. [Standalone status reader](../../src/session/tool_execution.rs) · [Terminal runtime](TERMINAL_RUNTIME.md)

[中断工具的效果核对](WORK_CONTINUITY.md)沿用原操作键和审批。已确认效果只补回执，未知效果保持暂停。只有证实未生效或有效的同键幂等保证才允许在当前授权内重试。

Slash 快速路径以原子批处理开启和关闭运行。独立 `tools.invoke`、MCP `tools/call` 与 Gateway Terminal 调用在同一个存储内使用服务端分配的操作键。已验证用户可通过内部读取接口获取自己的状态。无绑定主体的操作只允许服务器读取。操作记录避开聊天、模型 prompt 和聊天自动续跑，操作日志也避开原始参数和结果。Terminal 继续使用现有 handler 租约和 `PtyManager` 所有权。配对 Shell 在 sandbox 启动前后记录子尝试，后台 Shell 进程继续用自身的进程日志。 [独立状态读取](../../src/session/tool_execution.rs) · [Terminal 运行时](TERMINAL_RUNTIME.md)

`aleph-server doctor --tool-operation <key> --json` reads status from the local sessions database using server authority. The debug trace at operation creation records the key for correlation. / `aleph-server doctor --tool-operation <key> --json` 使用服务器权限从本地会话数据库读取状态。创建操作时输出的 debug 日志可用于取得关联键。

Native team task controls commit their state transitions through `CoordTaskStore` before returning. The dispatcher reads that persisted task state, and any tool a scheduled run invokes gets the session journal described above. Paired shell input records a child receipt from the pipe effect owner, with an unknown outcome when complete delivery cannot be established. / 团队任务控制通过 `CoordTaskStore` 提交状态转移后返回。调度器以已提交的任务状态为准，后续运行调用工具时走上述会话日志。配对 Shell 的输入由管道执行方提交子调用回执，无法确认完整交付时记录未知结果。 [Team task control](../../src/gateway/handlers/teams/workflow.rs) · [Paired shell effect](../../src/gateway/execution_engine/shell_effect.rs)

## Session wakeup controls / 会话唤醒控制

`/loop` 和 Agent 的 `loop` 工具调用已挂载的会话唤醒 Task Capability。Panel 的 `loop.wakeup.manage` 进入同一处理器。Gateway 核对会话归属、创建者权限与实例后提交。协调任务触发器通过专用 EventSource 获取授权快照。 / The slash command, Agent tool and Panel control share the mounted session wakeup Task Capability. Gateway checks the conversation owner, creator authority and loop instance before committing. A dedicated EventSource provides the authorized task snapshot. [Session wakeups / 会话唤醒](SESSION_WAKEUPS.md)

## 单个 PR 委托工具

[隔离构建启用委托](CAPABILITY_SETTINGS.md#单个-pr-委托的隔离开关)后，`pr_delegation` 与[本人管理方法](GATEWAY.md#单个-pr-委托管理)共用 `pr_delegation_control` Task Capability。[工具入口](../../src/tasks/pr_delegation/control.rs)只允许在本人交互会话中调用，拒绝无人值守回合。`action` 有两种取值。

- `draft` 按 [Draft](../../shared/protocol/src/pr_delegation.rs) 检查 `draft` 的必填字段、正整数 PR 号、未来截止时间和正整数读取上限。Core 用当前对话覆盖 `session`，返回草案及工作台入口。此时尚未创建委托，也不会开始读取。
- `get` 按 `delegation_id` 核对本人、原会话、智能体实例和交接版本，只返回脱敏状态，不返回详情或管理按钮。

创建、恢复、暂停和撤销由本人在工作台操作。要获取 PR 最新结果，另走[主动只读查询](MCP_CAPABILITY.md#出站工具验证)，单独计量。读取委托状态不会触发新的 PR 检查。

## `tools.invoke` compatibility boundary / 兼容调用边界

Ordinary `tools.invoke` calls still dispatch through raw `ToolRegistry`, even
when boot supplies the canonical `ToolHandlerRegistry`. This is a **hard-floor
contract, not the unified scoped gate**. It reuses existing predicates to refuse:

1. Dangerous tools, static or registered confirmation declarations, and
   `ExecTier::Auto::asks_for_arguments` risks (no approval card is available).
2. Continuation-driven tools whose post-run hook this RPC cannot drive.
3. Operator-only tools for non-operators.
4. Tools outside the explicit member allowlist for non-operators.
5. Tools outside the selected agent's allowlist (production supplies agents).

`ALEPH_GATEWAY_TOOLS_ALLOW` remains an exact-name, operator-configured override
for the first two floors only; it does not bypass operator/member/agent checks.
PTY interaction stays on the dedicated `pty.*` capability surface; this raw
invocation boundary does not provide a second terminal route.

The paired desktop CLI uses the typed `capabilities.desktop.*` Gateway surface.
It binds verified operator identity and a server-owned desktop session to the
canonical `ScopedToolService` call. Native reference mutations use the existing
Panel approval and expose a session receipt by request ID. / 配对桌面 CLI 使用类型化
`capabilities.desktop.*` Gateway 入口。服务端校验运维身份，并将桌面会话绑定到规范
`ScopedToolService` 调用。原生引用动作沿用 Panel 审批，按请求 ID 查询会话回执。
[Desktop Bridge / 桌面 Bridge](DESKTOP_BRIDGE.md#paired-desktop-cli--配对桌面-cli)

普通 RPC 没有真实 session、有效 exec tier、合并后的 global/agent/channel
`tool_permissions` 或可路由的 approval context，也不经过 agent-loop hooks / ledger。
因此保留 raw compatibility 的明确下限，不构造第二个 PermissionManager，也不把
临时 session 或默认配置伪装成完整上下文。完整 scoped 接入必须先补齐这些上下文；
当前下限会拒绝已知的审批风险，但不等价于执行全部用户策略。

---

## B4 canonical plugin dispatch / 规范插件派发

B4 (`d53821d7f`) seals the canonical plugin path. `ScopedToolService` captures
`CanonicalEntryLease`; existing permission, visibility, trust, confirmation,
actor, retry, Layer2, and before/after gates lead to an exact `DispatchVerdict`.
`PluginActivationAuthority` derives only from the task-local sealed verdict plus
registry-owned `ReadySnapshot` publication, not from discovery or caller claims.

`PluginCanonicalHandler` and `ExtensionManager::call_plugin_tool_with_authority`
revalidate provider generation, owner generation, mount identity, binding,
descriptor, caller, input, and publication before/after waits and immediately
before guest admission. Stale, replaced, or ownerless compatibility paths fail
closed. Direct mounted-only RPC and the raw `tools.invoke` boundary above retain
separate semantics; Cold tool-only WASM gains no activation proxy at discovery
time. B5 (2026-10-23) adds the explicit enable-driven activation path without
changing the callable authority; B6 now adds the real boot activation pass and full Tool/Plugin lifecycle acceptance; see the B6 addendum below.

B4（`d53821d7f`）封闭 canonical plugin 派发链：`ScopedToolService` 捕获
`CanonicalEntryLease`，既有 permission、visibility、trust、confirmation、actor、
retry、Layer2 与 before/after gates 形成精确 `DispatchVerdict`。
`PluginActivationAuthority` 只从 task-local sealed verdict 与 registry-owned
`ReadySnapshot` publication 派生，发现结果或调用者声明不授予该 authority。

`PluginCanonicalHandler` 与 `ExtensionManager::call_plugin_tool_with_authority`
在等待前后及 guest admission 紧前复检 provider generation、owner generation、
mount identity、binding、descriptor、caller、input 与 publication。陈旧、被替换或
无 owner 的兼容路径 fail-closed。direct mounted-only RPC 与上方 raw `tools.invoke`
边界仍保持独立语义；Cold tool-only WASM 在 discovery 期不获 activation proxy。B5
（2026-10-23）补上显式 enable 驱动的激活路径，且不改变 callable 权威；B6
现在补上真实 boot activation pass 与 Tool/Plugin lifecycle 验收；详见下方 B6
addendum。

## B5 plugin activation lifecycle / 插件激活生命周期

B5 (2026-10-23) wires exactly one thing: the explicit activation of eligible tool-only WASM through the existing plugin-control path. Discovery declares `Cold` and nothing else — no VM, no published tool surface, no registry revision change. The single production entry is `ExtensionManager::set_plugin_enabled(id, true)` → `reconcile_plugin_control_locked` (under `load_guard`) → capture the exact `RuntimeOwner` incarnation → release the guard → `RuntimeOwner::activate_owner` → re-acquire the guard → re-verify current owner (`Arc::ptr_eq`), provider `Ready`, registry row `Loaded`, identity and receipt present, scope still held. Only then does the outcome become `Mounted`; anything else is `Failed` at the Reconcile phase.

The process-global manager Arc installs a `Weak` activation context in `init_extension_manager` only; the retained activation task never strongly holds the manager, and an unattached context fails closed. `ToolHandlerRegistry` remains the sole callable authority, with the existing exact receipt / revision / generation fencing on Ready publication, revoke, and replacement. Disable revokes publication, drains and joins in-flight guest calls, then unloads and disposes the scope; stale owner, provider generation, mount identity, and lease all fail closed. Zahir observers subscribe before the snapshot, treat the snapshot as their anchor, receive live broadcast only, and resync through `Invalidated` on lag — there is no durable registry replay, and `SessionEventStore` remains the only session durability source.

Historical B5 validation: `cargo fmt --all --check` passed; `cargo check -p alephcore -p aleph-slot-api --all-targets` passed; targeted lib tests passed — extension lifecycle 57, tool registry 53, Zahir facade 23, session 352; `cargo test -p alephcore --lib` passed with 21488 passed, 0 failed, 20 ignored; `cargo clippy --workspace --all-targets` passed with warnings (a large `Result` `Err` variant at `src/extension/plugin_ops.rs:877` plus two pre-existing registry test lints). Historical B5 deferred scope: boot auto-activation, MCP lazy semantics, EffectClaim producer, automatic Safe Replay, universal durable scheduler, remaining capability kinds, durable external-effect exactly-once, and `src/harness/`.

B5（2026-10-23）只接一件事：eligible tool-only WASM 的**显式**激活，走既有 plugin control 路径。discovery 只声明 `Cold`：不启动 VM、不发布 tool surface、registry revision 不变。唯一生产入口是 `ExtensionManager::set_plugin_enabled(id, true)` → `reconcile_plugin_control_locked`（在 `load_guard` 内）→ 捕获 exact `RuntimeOwner` incarnation → 释放 guard → `RuntimeOwner::activate_owner` → 重新取回 guard → 复检 current owner（`Arc::ptr_eq`）、provider `Ready`、registry row `Loaded`、identity 与 receipt 齐备、scope 仍持有；全部成立才是 `Mounted`，否则 `Failed`（Reconcile 阶段）。

进程级 manager Arc 只在 `init_extension_manager` 装 `Weak` 激活上下文；retained activation task 不强持 manager；未 attach 一律 fail-closed。`ToolHandlerRegistry` 仍是唯一 callable authority，Ready publication / revoke / replacement 沿用既有 exact receipt / revision / generation fencing。disable ⇒ revoke publication ⇒ drain/join 在途 guest 调用 ⇒ unload/dispose scope；陈旧 owner、provider generation、mount identity、lease 一律 fail-closed。Zahir observer 先 subscribe 再取 snapshot，snapshot 是锚点，broadcast 只是 live notification，lag 时以 `Invalidated` 触发 resync；**没有** durable registry replay，durable recovery 只认 `SessionEventStore`（session durability）。

B5 历史基线验证：`cargo fmt --all --check` 通过；`cargo check -p alephcore -p aleph-slot-api --all-targets` 通过；定向 lib 测试通过——extension lifecycle 57、tool registry 53、Zahir facade 23、session 352；`cargo test -p alephcore --lib` 通过：21488 passed / 0 failed / 20 ignored；`cargo clippy --workspace --all-targets` 通过但带 warnings（`src/extension/plugin_ops.rs:877` 的 large `Result` `Err` 变体，另有两处既有 registry 测试 lint）。deferred：boot 期 auto-activation、MCP lazy semantics、`EffectClaim` producer、automatic Safe Replay、universal durable scheduler、其余 Capability kinds、durable external-effect exactly-once、`src/harness/`。

### B6 Tool/Plugin boot activation / B6 Tool/Plugin 启动激活

B6 keeps B5 discovery Cold and connects enabled, eligible tool-only WASM to the real `ExtensionManager::ensure_loaded` path. Discovery runs under `load_guard` with `loaded` unpublished; the exact Cold owners are captured, activation runs outside that guard, and a final guard-held proof settles each owner before `cache_state.loaded=true`. `boot_guard` serializes the whole pass. Boot and explicit enable share `owner_activation_proof`, which verifies the current owner incarnation, provider `Ready`, row `Loaded`, mount identity, batch receipt, and effect scope. An unattached activation context fails closed and leaves the provider `Failed`; one plugin failure does not abort other plugin activations.

Public `load_all` and `reload` remain discovery/mount primitives and do not implicitly activate Cold owners; they are serialized against the boot pass. Read-side catalog, describe, resolve, `plugins.list`, observer, and doctor paths have no activation entry. D-C therefore keeps Cold observable on those discovery-only paths, after an unattached-context failure, and during explicit control races. B6 verified the Tool/Plugin slice. Stage H makes the boundary explicit: `ensure_discovered()` is declaration-only discovery; `ensure_loaded()` and explicit enable/reload/control remain activation boundaries. Startup catalog and agent-run paths are activation boundaries only when they invoke the existing load/activation path, while scoped `describe`, `resolve`, and hosted Tool views read published provider state. The full failure matrix is represented by the existing B5 lifecycle tests plus real WASM boot tests for single and concurrent `ensure_loaded`. B6 left channel, terminal, memory, MCP, replay, scheduler, EffectClaim, and other Capability kinds outside its verification scope. B8.2 recorded the historical Feishu gate. [Current capability wiring](FEATURE_LOCATOR.md#capability-module-map--capability-模块现状)

B6（Tool/Plugin 启动激活）保持 B5 的 Cold discovery 语义，把 enabled 且 eligible 的 tool-only WASM 接入真实 `ExtensionManager::ensure_loaded`。discovery 在 `load_guard` 内执行但不发布 `loaded`；捕获 exact Cold owner 后释放 guard，在 guard 外激活，再重新取 guard 用 proof settle 每个 owner，最后才写入 `cache_state.loaded=true`。`boot_guard` 串行化整个 pass。boot 与显式 enable 共用 `owner_activation_proof`，统一检查 current owner incarnation、provider `Ready`、row `Loaded`、mount identity、batch receipt 与 effect scope。未 attach activation context 时 fail-closed，provider 进入 `Failed`；单个插件失败不会阻断其他插件。

public `load_all` 与 `reload` 仍是 discovery/mount 原语，不隐式激活 Cold，并与 boot pass 互斥。catalog、describe、resolve、`plugins.list`、observer、doctor 等读侧没有 activation 入口。D-C 因此保留这些 discovery-only 路径、未 attach 失败和显式 control 竞态中的 Cold 可见性。B6 只证明 Tool/Plugin slice。Stage H 进一步明确：`ensure_discovered()` 只做 declaration-only discovery；`ensure_loaded()` 与显式 enable/reload/control 仍是 activation boundary。startup catalog 与 agent-run 路径只有在调用既有 load/activation 路径时才是 activation boundary，而 `describe`、`resolve` 和实时 Tool 视图读取 Provider 发布状态。B5 lifecycle tests 与单次/并发 `ensure_loaded` 的真实 WASM boot tests 覆盖 failure matrix。B6 的验收范围限于 Tool/Plugin，B8.2 保留当时的 Feishu 复闸记录。[当前能力接线](FEATURE_LOCATOR.md#capability-module-map--capability-模块现状)

`Current closure (2026-11-03):` the dated B5/B6 paragraphs above remain historical evidence for their explicit-control and boot behavior. Current declaration discovery publishes metadata-only Cold entries in the existing canonical registry; an exact permitted canonical Tool call may activate the retained owner through single-flight activation and re-enter the Ready handler after identity/generation checks. Catalog, scoped `describe` and `resolve`, hosted Tool views, observer, and doctor read published provider state. Transport compatibility remains mounted-only. No other Capability kind is implied by this closure.

`当前闭合（2026-11-03）：` 上方 B5/B6 日期段落仍是显式 control 与 boot 行为的历史证据。当前 declaration discovery 会在既有 canonical registry 中发布只含 metadata 的 Cold entry；只有通过权限与 scope 的 exact canonical Tool call 才可能经 single-flight 激活 retained owner，并在 identity/generation 校验后重新进入 Ready handler。catalog、作用域 `describe` 与 `resolve`、实时 Tool 视图、observer、doctor 等读侧读取 Provider 发布状态，transport compatibility 仍保持 mounted-only。本闭合不表示其他 Capability kind 已接入。

### B8.2 current Feishu lifecycle re-gate / B8.2 当前 Feishu 生命周期复闸（2026-10-25）

The current code exposes a Gateway Feishu **provider lifecycle slice**, not a Tool and not a Zahir Capability. `ChannelRegistry` owns instances, desired intent, lifecycle serialization, replacement preflight, and webhook mounts (`src/gateway/channel_registry.rs`). Disabled boot records `Stopped` and is excluded from `start_all`; `create_channel` derives intent from `ChannelConfig.enabled`; restart records `Running` only after a complete stop/start/mount refresh.

`FeishuChannel` uses the shared `ProviderHandle` for state/generation admission. `api_handle` is only a derived cache fenced by provider instance and generation (`src/gateway/interfaces/feishu/mod.rs`; `src/gateway/interfaces/feishu/api_handle.rs`). Every retained HTTP call holds the shared API read guard through token acquisition; webhook admission uses the same guard and returns `503` after revocation (`src/gateway/interfaces/feishu/api.rs`; `src/gateway/interfaces/feishu/feishu_inbound/webhook_server.rs`). Stop retains serve/join/refresh/WS residuals and does not claim complete accepted-handler ownership/join.

The source-backed route is boot builder → `ChannelRegistry::register_for_boot` → `start_all` → `FeishuChannel::start` → runtime → `api_handle::publish` → `ProviderHandle::with_ready_commit`; outbound calls pass `admit_call` → `ProviderHandle::acquire_call` → `FeishuApi::admit`, while inbound webhook/WS forwarding uses the same admission fence. B8.2-A/B/C/D are all **NO-GO / deferred**: no Feishu descriptor/kind adapter, Feishu `BackendLease` route, Feishu callable resolve path, Feishu Capability observer, or durable provider lifecycle producer exists. Tool `ProjectionHost`/`ZahirFacade` production wiring is Tool-only evidence. Webhook remains Gateway-owned external effect; EffectClaim producer, Safe Replay, scheduler, and external exactly-once remain deferred. Current focused validation and the exact failure matrix are in `docs/research/aleph_modularization_phase2b_b8_2_closeout.md`; production Feishu → Zahir mount is prohibited.

### B7 historical Feishu provider vertical slice / B7 历史 Feishu provider 垂直切片

> Historical B7 baseline only. B8.2 above is current; the validation text below is not current B8.2 evidence.

B7 (2026-10-24, uncommitted) reuses the frozen provider lifecycle contract for exactly one Gateway provider: the Feishu channel (`src/gateway/interfaces/feishu/**`, plus `src/gateway/inbound_router/executor.rs`). `src/gateway/channel_registry.rs::ChannelRegistry` stays the only Gateway lifecycle authority; the channel-internal `ProviderHandle` is an admission fence over `ProviderState`/generation, and `src/gateway/interfaces/feishu/api_handle.rs` is a generation-fenced derived cache, not an authority. Every outbound action and every outbound HTTP call is admitted against the current generation (the API read guard spans the whole call including the token await, so `drain()` really waits for in-flight calls); inbound webhook and WS forwarding are admitted too (unadmitted webhook ⇒ `503`); the read side never starts or authenticates anything (the old "rebuild config + second `TokenManager`" fallback in `try_create_feishu_emitter` is gone).

Static in-process boundary (D-B): B7 proves authority and runtime-effect revocation, not hot unload or "code not mapped". B7 is **not** a unified Gateway, **not** a live Zahir facade, **not** EffectClaim producers / automatic Safe Replay / universal durable scheduler / durable external-effect exactly-once / MCP lazy, and **not** the remaining Gateway channels / terminal / memory providers. Known residuals: stop now signals the webhook server and awaits Axum's graceful-shutdown serve future, so Axum waits for the response tails visible to that future; FeishuChannel still does not directly own each accepted handler task, so this is not an independent per-handler ownership/join proof. A serve or join error is retained as the webhook shutdown residual and blocks an unproven restart/disposal. `FeishuApi::admit_inbound()` forms the enqueue quiescence point via the existing calls read guard: after a revoke, newly arriving inbound is fail-closed, while already-admitted sends can still be waited on by `drain()`. Also, `qa/channels` needs a bare-environment Python `websockets` package that is not installed by default. Validation in the B7 implementation round: cargo fmt/test/check/clippy/build passed (only pre-existing clippy warnings) and `qa/channels/run.sh all` returned rc=0 (phase 1 reachability 18/18, phase 2 Lark failure paths 6/6, phase 3 approval 9/9). Full historical details are in `docs/reference/FEATURE_LOCATOR.md` §3.5g-historical; current B8.2 status is in `docs/research/aleph_modularization_phase2b_b8_2_closeout.md`.

B7（2026-10-24，未提交）把已冻结的 provider lifecycle contract 复用到**一条** Gateway provider：Feishu channel（`src/gateway/interfaces/feishu/**`，外加 `src/gateway/inbound_router/executor.rs`）。`src/gateway/channel_registry.rs::ChannelRegistry` 仍是唯一的 Gateway lifecycle authority；channel 内部 `ProviderHandle` 只是 `ProviderState`/generation 上的 admission fence；`src/gateway/interfaces/feishu/api_handle.rs` 是 generation-fenced 的 derived cache，不是权威。channel 的每个 outbound 动作与 `FeishuApi` 的每个出站 HTTP 调用都按当前 generation 准入（API read guard 覆盖整段调用、含 token await，故 `drain()` 真能等住在途调用）；入站 webhook 与 WS 转发同样准入（未准入的 webhook 请求 `503`）；读侧不启动也不认证（`try_create_feishu_emitter` 里「重建 config + 第二个 `TokenManager`」的旧 fallback 已删除）。

静态 in-process 边界（D-B）：B7 证明的是 authority 与 runtime effect 的撤销，不是热卸载、也不是「代码页未映射」。B7 **不等于** Gateway 已统一、**不等于** Zahir live facade，也**不等于** EffectClaim producer / automatic Safe Replay / universal durable scheduler / durable external-effect exactly-once / MCP lazy，或其余 Gateway channel / terminal / memory provider。已知残余：stop 现在先通知 webhook server，再等待 Axum graceful-shutdown serve future，因此 Axum 会等待该 future 可观察到的 response tail；但 FeishuChannel 仍不直接持有每个 accepted handler task，所以这不是独立的逐 handler ownership/join 证明。serve 或 join 失败会保留为 webhook 关闭残留项，阻止无证据的 restart/disposal。`FeishuApi::admit_inbound()` 以现有 calls read guard 形成入队静止点：revoke 之后新入站的 inbound 是 fail-closed 的，而已准入的 send 仍可被 `drain()` 等待。另外，`qa/channels` 依赖默认未安装的裸环境 Python `websockets` 包。B7 实施轮验证：cargo fmt/test/check/clippy/build 通过（clippy 仅既有 warnings），`qa/channels/run.sh all` rc=0（phase 1 reachability 18/18、phase 2 Lark failure paths 6/6、phase 3 approval 9/9）。完整历史 decisions、残余与验证见 `docs/reference/FEATURE_LOCATOR.md` §3.5g-historical；当前 B8.2 状态见 `docs/research/aleph_modularization_phase2b_b8_2_closeout.md`。

---

### Scoped production replay / 按权限域约束的生产重放

The canonical builtin registry declares `memory_runtime_status` replay-safe with a versioned implementation contract. Before entering the handler, ordinary scoped dispatch records the exact public `{}` input, authorized session owner and scope, and workspace evidence in a V2 attestation. Recovery requires verified workspace evidence for replay and compares it with the reconstructed run. It also checks the current registry, Zahir lease, and Gateway permissions. The current turn policy must allow the tool. Under Ask, `memory_runtime_status` requires an explicit allow. Recovery rechecks owner and permission before answer delivery and can persist a sanitized error when delivery authority is lost. [Architecture](ARCHITECTURE.md#durable-tool-execution-and-recovery--工具执行持久化与恢复)

canonical builtin registry 通过带版本的实现契约声明 `memory_runtime_status` 可安全重放。普通 scoped dispatch 在进入 handler 前签发 V2 凭据，记录精确的公开 `{}` 输入、已授权的会话 owner 和权限域，以及工作区证据。重放要求工作区证据可核实且与重建的回合一致，并检查当前注册表、Zahir lease 与 Gateway 权限。当前轮次策略必须允许该工具。Ask 档要求显式允许 `memory_runtime_status`。恢复流程在交付前复核 owner 和权限，交付授权失效时可提交脱敏错误。 [架构](ARCHITECTURE.md#durable-tool-execution-and-recovery--工具执行持久化与恢复)


## Overview

Aleph's tool system provides:
- Type-safe tool definitions with automatic schema generation
- Built-in tools for common operations
- MCP (Model Context Protocol) integration
- Extension tools via WASM/Node.js plugins

**Location**: `src/tools/`, `src/builtin_tools/`

### Skills and Markdown Tools / 技能与 Markdown 工具

`skill_list`, `skill_read` and the Skills management tools use scoped Skills catalog observations in the Gateway. The Skills provider supplies manifest bytes and resources. Core checks invocation policy and applies inline-command consent. Native Markdown CLI declarations can additionally register Tool handlers through `MarkdownSkillRegistryOwner` after passing the existing compiler and admission checks. Provider retirement withdraws those bindings. / Gateway 的技能列表、读取和管理工具使用作用域内的 Skills 目录。提供者返回清单正文和资源，Core 校验调用策略并执行内联命令的同意流程。原生 Markdown CLI 声明通过既有编译器和准入检查后，可经 `MarkdownSkillRegistryOwner` 注册 Tool handler。提供者退出时撤销这些绑定。 [Skills Capability](SKILLS_CAPABILITY.md)

---

## AlephTool Trait

### Static Dispatch (Compile-time)

```rust
pub trait AlephTool: Clone + Send + Sync + 'static {
    /// Tool name (used in LLM tool_use)
    const NAME: &'static str;

    /// Tool description for LLM
    const DESCRIPTION: &'static str;

    /// Argument type (auto JSON Schema via schemars)
    type Args: Serialize + DeserializeOwned + JsonSchema + Send;

    /// Return type
    type Output: Serialize + Send;

    /// Execute the tool
    async fn call(&self, args: Self::Args) -> Result<Self::Output>;

    /// JSON interface (auto-implemented)
    async fn call_json(&self, args: Value) -> Result<Value> {
        let typed_args: Self::Args = serde_json::from_value(args)?;
        let result = self.call(typed_args).await?;
        Ok(serde_json::to_value(result)?)
    }

    /// Get tool definition (auto-implemented)
    fn definition() -> ToolDefinition {
        ToolDefinition {
            name: Self::NAME.to_string(),
            description: Self::DESCRIPTION.to_string(),
            input_schema: schema_for!(Self::Args),
        }
    }
}
```

### Dynamic Dispatch (Runtime)

```rust
pub trait AlephToolDyn: Send + Sync {
    fn name(&self) -> &str;
    fn definition(&self) -> ToolDefinition;
    fn call(&self, args: Value) -> BoxFuture<'_, Result<Value>>;
}

// Blanket impl: Any AlephTool is also AlephToolDyn
impl<T: AlephTool> AlephToolDyn for T { ... }
```

---

## Built-in Tools

**Location**: `src/builtin_tools/`

### File Operations

[file_read](../../src/builtin_tools/file_ops/read.rs) 生成重复读取提示时，优先取工具准入记录中的实际会话。委派调用缺少准入记录时不沿用父回合的会话键。仅在没有当前 actor 且没有准入记录时才回退到回合会话键。

[读取缓存](../../src/builtin_tools/file_ops/read_cache.rs)按会话、路径、`offset`、`limit` 分开记录。每次仍读取文件，修改时间和本次读取字节的 SHA-256 都相同时才返回未变提示。无法确定会话或指纹时正常渲染窗口。[研究任务](../../src/research/runtime.rs)记录文件版本时，缓存复用同一次读取的摘要。普通读取只在需要缓存指纹时计算摘要。验证时对照 `delegated_reads_use_the_actual_child_session_or_render_in_full` 和 `equal_metadata_cannot_mask_different_bytes`，另见 [Harness 任务验证](../../qa/harness/README.md)。

| Tool | Description | Args |
|------|-------------|------|
| `file_read` | Read file content (windowed: line limit **and** token budget, whichever binds; message reports a resumable `offset`) | `path`, `offset?`, `limit?` |
| `file_write` | Write file | `path`, `content` |
| `file_list` | List directory | `path`, `recursive?` |
| `file_delete` | Delete file/dir | `path` |
| `file_ops` (`mkdir`) | Create directory | `path` |

### Tree Search

**Location**: `src/builtin_tools/file_search/` — `walk.rs` (the one answer to
"which files does this repository consider its own", plus the denylist floor a
byte-reading face must bind), `scan.rs` (pure line matching), `grep.rs`,
`find.rs`.

| Tool | Description | Args |
|------|-------------|------|
| `grep` | Content search across a tree. `.gitignore`-aware, skips `.git` and binaries, capped and pageable. Match lines are 240-char **locators** — follow one with `file_read{offset,limit}` | `pattern`, `path?`, `glob?`, `ignore_case?`, `literal?`, `context?`, `limit?`, `offset?`, `files_only?`, `no_ignore?` |
| `find` | File discovery by glob. Same walk, paths only, sorted and pageable | `pattern`, `path?`, `limit?`, `offset?`, `no_ignore?` |

Three things about this pair are load-bearing:

- **`pattern` is a regex, so several terms are ONE call** (`foo|bar|baz`).
  There is deliberately no `multi_grep`; a second verb would buy per-pattern
  grouping at the price of a second registration surface, ~700 B of description
  billed on every request, and one action answering to two names.
- **They replace `bash`.** A `grep -r` does not read `.gitignore`, so one
  recursive run pours every hit under `node_modules/`, `target/` and `dist/`
  into the context window. `bash`'s own DESCRIPTION says so, and
  `src/tools/scoped/search_steer.rs` repeats it at call time as a non-blocking
  `<system-reminder>` when a shell command duplicates one of them. `rg` and
  `fd` are never steered — they are the sanctioned shell fallback.
- **`file_ops{operation:"search"}` is a different face, not a duplicate.** That
  one is file *management* (returns size/type/extension, feeds
  `organize`/`batch_move`/`stats` over any directory); `find` is code
  *navigation*. What they must not fork on — "which files exist" — is answered
  once, by `walk`.

### Code Execution

| Tool | Description | Args |
|------|-------------|------|
| `bash` | Run the platform shell / 执行平台 Shell | `cmd`, `timeout?`, `background?`, `yield_ms?`; or `process_action`, `process_id?`, `cursor?`, `yield_ms?` (read only) |
| `code_exec` | Execute code snippet | `language`, `code` |
| `python_exec` | Run Python | `code`, `requirements?` |

`bash` 和 `code_exec` 通过 Core 的 Sandbox 准入及策略校验。获准执行时启动或复用已安装的原生 Provider，禁用时返回拒绝。/ Core applies Sandbox admission and policy to `bash` and `code_exec`. Admitted execution starts or reuses the installed native provider. A disabled Sandbox returns a denial. [Sandbox Provider 生命周期 / Sandbox provider lifecycle](SANDBOX.md#provider-lifecycle--provider-生命周期)

Plain `bash` waits for completion (default 60 s, ceiling 170 s). `background: true` starts a managed job with a 3600 s default and a 14400 s ceiling. On launch, `yield_ms` (1–10000) limits the first wait. It returns the final result if the job settles in time, or a `process_id` otherwise. Setting `yield_ms` alone does not opt into the longer background execution budget. Owned worktrees do not support either detached form.

增量读取默认立即返回。`read` 携带 `yield_ms`（1–10000 毫秒）时，如果游标处没有输出、丢失、隐藏或待处理信息，就等待新输出、作业结束或窗口到期。超时不会取消作业。 / `read` returns immediately by default. With `yield_ms` (1–10000 ms), an empty read waits for output, settlement or the deadline. Loss, withheld ranges and pending data return immediately. Expiry leaves the job running.

后续调用复用 `bash`：`list` 查作业，`poll` 看状态或滚动尾巴，`wait` 等完成（默认 60 秒，上限 170 秒），`kill` 请求取消；`read` 在同一会话内用 `next_cursor` 增量读取 stdout/stderr。游标只在本次 daemon 生命周期和原进程有效，终态保留同一滚动窗口直到淘汰。`read` 按源字节报告流各自的 `lost`（已滚出）、`withheld`（不能安全展示）和 `pending`（等待完整行）。保留窗口不是完整 transcript；终态 `poll`/`wait` 仍返回原有最终结果。详见 [Shell 生命周期](PROCESS_MANAGEMENT.md#agent-shell-子进程-agent-shell-children)。

**选择输入方式 / Choosing an input mode**

先查看当前 `bash` 定义。桌面 IPC 和配对 Web 都要通过 Core 的入口与权限校验。个人主会话须有操作员值守，受控输入不接受消息通道覆盖、恢复请求或请求级档位覆盖。`Ask` 下显式允许 Bash 仍须逐次批准启动。详见[审批规则](SECURITY.md#exec-tier-plan--ask--auto--full)。

Check the current `bash` definition first. Desktop IPC and paired Web both require verified ingress and an attended personal main session for controlled input. Channel overlays, resumed requests and request-level tier overrides disqualify the route. An explicit Bash allow still requires one-use launch approval under `Ask`.

**交互式 Git 终端 / Interactive Git terminal**

只有定义中列出 `interactive` 及下列固定命令时才发送此请求。[沙箱协商](SANDBOX.md#shell-safety--shell-安全)决定可用性。可选 `yield_ms` 为 1–10000 毫秒，只控制首次等待。 / Use this request only if the current schema offers `interactive` and the exact command below. [Sandbox negotiation](SANDBOX.md#shell-safety--shell-安全) determines availability. Optional `yield_ms` limits the initial wait to 1–10000 ms.

```json
{"interactive":true,"command":"git --no-replace-objects cat-file --batch-check=%(objecttype)","yield_ms":1000}
```

| 返回状态 / State | 同一 `process_id` 的后续调用 / Next call on the same `process_id` |
|---|---|
| `running` | 用 `process_action: "write_stdin"` 和 `input: ""` 观察，无须 `input_id`。 / Poll with empty input and no `input_id`. |
| `awaiting_input` | `write_stdin` 携带最新 `input_id` 和 `input`。仅接受仓库规定的 40 或 64 位十六进制对象 ID，可分帧输入，以 LF 提交。 / Use the latest `input_id` and `input`. Send the repository’s 40- or 64-digit hexadecimal object ID in one or more frames, ending with LF. |
| `outcome_unknown` | 停止自动重试，核对作业状态。 / Inspect job status before taking further action. Never replay uncertain input. |

每帧最多 4096 个 UTF-8 字节，含可选的末尾 LF。每个非空帧都需要单次批准。`interrupt` 只带 `process_id`。`supports_eof: false` 表示不能调用 `close_stdin`。此模式不接收密码、命令行或下面两种配置的回答格式。 / The 4096-byte UTF-8 frame limit includes an optional final LF. Each nonempty frame needs one-use approval. Send `process_action: "interrupt"` with only `process_id`. With `supports_eof: false`, `close_stdin` is unavailable. Never send credentials, shell commands or answers formatted for either profile below.

**Git 对象类型 / Git object types** — 只有当前工具参数列出 `git_object_type` 时，才以单个字段 `{"stdin_profile":"git_object_type"}` 启动作业。只读查询使用固定 Git 命令。每次 `write_stdin` 必须附上原 `process_id`、最新的 `prompt_id` 和 `answer.line`，内容为仓库要求的 40 或 64 位十六进制完整对象 ID。回复只含类型或 `missing` 以及下一题。每次回答与首次 `close_stdin` 均需要单次审批。断开连接时取消作业，旧问题无法重用。

Both Git modes require a file session store, a workspace with a real `.git` directory and a supported macOS or Linux provider. Core checks the original and live permissions at each effect. A Git job expires after 180 seconds. Each typed answer and the first `close_stdin` require one-use approval. The profile never accepts general terminal input or credentials.

**受控 JSONL / Controlled JSONL** — 仅符合条件的 Linux Panel 会话发布以下参数。启动需 `stdin_profile: "jsonl_inspect"` 与 `background: true` 或 `yield_ms`，工作区和固定消费者由 Core 绑定。`write_stdin` 带 `process_id` 和一个 JSON `record`（含 `null`），单帧最多 4096 字节（含换行），累计最多 16 KiB，并受原生 pipe 与策略预算限制。`close_stdin` 只带 `process_id`，首次关闭与每次写入均需单次操作员审批。`written` 表示字节由管道接收，`read` 返回 jq 已产出的类型和计数。

Only eligible Linux Panel turns advertise this profile. The route requires a verified delegated cgroup and an attended operator. It refuses calls when a configured tool hook or tool-call guardrail would need the record. The same `process_id` is used for input, EOF and the existing lifecycle actions. `already_closed` confirms a prior explicit EOF for a still-authorized caller. Model-visible results contain fixed type/count lines and structural receipts. See [the sandbox prerequisites](SANDBOX.md#execution-pipeline--执行顺序).

`src/tools/protected_input.rs` 统一识别和投影受保护调用。公开参数可含经过校验的操作字段和数字进程 ID，`record` 只经 `ToolService::execute_protected_input` 进入配对 scoped 路由。默认实现拒绝调用。 / The tools layer classifies and projects protected calls. Public arguments may include validated operation fields and a numeric process ID. The record reaches the paired scoped route through `ToolService::execute_protected_input`, which denies by default.

### Web & Search

| Tool | Description | Args |
|------|-------------|------|
| `web_fetch` | Fetch a page and extract its text; with `prompt`, a page too large to return whole comes back as the sections matching it plus a handle to the rest (fetch by intent, see *Result budgets & recovery* below) | `url`, `extract_mode?`, `prompt?` |
| `search` | Search the web | `query` / `queries`, `limit?`, `recency?`, `domains?`, `exclude_domains?`, `full_content?`, `providers?` |

### Browser — 26 tools, two engines, one driver

Every browser tool routes through `ProfileManager::get_backend` (`src/browser/manager.rs`), which
maps a profile's `driver` to a `BrowserBackend`. Since 2026-09-06 the default driver is `cdp`
(`src/browser/cdp_backend/`), which speaks CDP directly through the Aleph-owned client in
`crates/aleph-cdp` and serves **both** engines:

| axis | wire values | what it decides |
|---|---|---|
| `driver` | `cdp` (default) · `managed` · `existing_session` | who drives the browser |
| `engine` | `obscura` (default, `[general.browser] default_engine`) · `chromium` | which process runs |

⚠️ Those are the **exact** strings serde reads and writes (`BrowserDriver::as_wire`,
`Engine::as_str`). `managed` is the playwright-cli driver and `existing_session` the Chrome
DevTools MCP one; the round that introduced this table nearly published them as `managed_cli` and
`chrome_mcp`, which parse as nothing.

The two axes are orthogonal, but only one of them is free. `driver = "managed"` or
`"existing_session"` **is** `engine = "chromium"` — `resolved_engine` does not consult
`default_engine` under those drivers at all, because a profile that names a legacy driver has
already named its engine and a global default must not drag it somewhere it cannot run. An explicit
`engine` on a legacy driver does not silently win either: it is a contradiction, and
`validate_engine_driver` refuses it **by name at load**, not as a silent fallback.

**The model's default observation is not a screenshot.** `browser_snapshot` returns a page-state
tree built by `src/browser/page_state/` from the DOM plus geometry — one builder, both engines —
carrying role, accessible name, states, rect and a generation-stamped `ref` per node. A `ref` dies
two ways and says which (`StaleRef{reason}`, `StaleReason::{Navigated, NodeGone, Unknown}`): the
**document** layer retires the table when the main frame's `loaderId` turns over, and the **node**
layer asks the resolved object `this.isConnected`. Neither covers the other's case, and on the
default engine that is load-bearing rather than belt-and-braces — see
[FEATURE_LOCATOR §3.12](FEATURE_LOCATOR.md) 第八轮 ⑯b. Every DOM-sourced
string in that tree is printed through one helper, `render::quote`, so a page cannot forge a
`[ref=…]` token into the model's view by putting one in a `placeholder`.

**Three tool faces carry the engine:**

| Tool | Argument | Meaning |
|---|---|---|
| `browser_open` | `engine?` | one-shot: which engine to *start* for a cold profile. Refused, by name, if that profile already runs the other one — its cookies live in that process. |
| `browser_session` | `action:"capabilities"` | the per-engine support table, as a tool result: rendered text plus a JSON form, each row stamped with the engine version it was measured on. |
| `browser_session` | `action:"switch_engine", engine, migrate?` | move a live profile to the other engine, carrying cookies, tab URLs + scroll, and per-origin localStorage. Returns the new page tree; every earlier `ref` is dead. |

Engine capabilities are a constant table (`crates/aleph-browser-provider/src/browser/engine/capability.rs`, walked through
`CAP_FIELDS`) of ten rows — `js_dialogs` (`browser_dialog`), `drag` (`browser_drag`), `file_upload`
(`browser_upload`), `pdf` (`browser_pdf`), `insert_text` (`browser_type`),
`effect_probe` (the effect-arrival check behind `browser_click` / `browser_type` /
`browser_fill_form`), `ref_precheck` (the stale-ref check before ref-taking verbs),
`network_interception` (`browser_network` mock actions), `screencast` (`browser_record`) and
`error_events` (`browser_qa` `check_errors`) — and **every row names the `browser_*` verb that
dispatches it**. That rule is what keeps the table a menu rather than a brochure: a row with no verb
behind it advertises a capability no tool can reach (判据 §9), which is why `touch` and
`multi_connection` are not rows; `network_interception` and `screencast` were cut on the same rule
and restored when `browser_network` mocks and `browser_record` arrived to dispatch them.

As measured on obscura v0.2.7 (2026-11-25, receipt
`docs/superpowers/runs/2026-11-24-browser-obscura-v027-receipt.md`), obscura is `Unsupported` for
`js_dialogs`, `file_upload` and `error_events` and `Supported` for the other seven; `drag` there
means pointer-event drags (obscura fires no HTML5 drag events), and `network_interception` holds
because the live owner routes a paused request reported on the page's second session by its
`frameId` (`on_fetch` in `src/browser/live/mod.rs`). Chromium supports every row.

The table reaches the model **as a tool result, not as description bytes** — `browser_session`'s
`DESCRIPTION` carries one sentence pointing at `action:"capabilities"`, and nothing in this tree
generates description text at runtime (`AlephTool::DESCRIPTION` is a `const`). The same table raises
`UnsupportedByEngine{engine, verb}` — the verb is named, so the model knows what it would be
switching for. `qa/browser_dual/run.sh caps` probes every row against the real binaries **by
effect**, which is that table's expiry check rather than a second copy of it.

#### Browser live resources: producer discovery · 生产者发现
<!-- browser-live-docs:begin -->
`browser_open` / `browser_navigate` remain the active agent tools (not removed); they feed `operation_publish` (`src/builtin_tools/browser_tools/operation_publish.rs`) and the explicit `BrowserLiveProducer` seam (`src/builtin_tools/browser_tools/present.rs`), which publishes `PreviewResource` records under the turn context and announces them with the gateway events `browser.live.resource` / `browser.live.closed`. A producer can never publish `Safe`: `Safe` is clamped to `Pending`, `Pending` is kept, `Refused` fails closed (close + revoke). `Safe` is set only by `browser.viewer.resource.decide` (explicit user decision, revision CAS). Contract and status: [BROWSER_LIVE_VIEWER.md](BROWSER_LIVE_VIEWER.md).

browser 工具产出「资源」而非 URL；production 批准路径只有用户决策 CAS。

- **共同边界 / Shared boundary**：Gateway 持有资源和授权，Provider 执行 CDP。Panel/TUI 仅做 I/O。必须显式配置有效的 `[gateway] browser_viewer_origin`。资源初始为 `Pending`，用户经 `browser.viewer.resource.decide` 执行 revision CAS 才能标记 `Safe`。 / The provider owns CDP. Gateway owns the grants. Panel/TUI are I/O only. The default is deny-only. Routes validate the exact binding, owner, generation, and document epoch. [Browser Provider](BROWSER_PROVIDER.md)
<!-- browser-live-docs:end -->

### Generation

| Tool | Description | Args |
|------|-------------|------|
| `image_generate` | Generate image | `prompt`, `provider?`, `size?` |
| `pdf_generate` | Generate PDF | `content`, `template?` |

### Perception

| Tool | Description | Args |
|------|-------------|------|
| `snapshot_capture` | Capture AX tree + optional OCR | `target`, `region?`, `include_ax?`, `include_vision?`, `include_image?` |

### Session Tools

| Tool | Description | Args |
|------|-------------|------|
| `sessions_spawn` | Spawn sub-agent | `model?`, `thinking?`, `prompt` |
| `sessions_send` | Send to sub-agent | `session_key`, `message` |
| `sessions_list` | List sub-agents | - |

### Embedded Terminal

上述 `bash` 作业只接收作业 ID。人工终端的 PTY 会话 ID 不能用于写入这些作业。 / The `bash` jobs above accept job IDs. A human terminal’s PTY session ID cannot address those jobs.

终端是纯 PTY 能力面。`pty.*` RPC 管理会话、输入、尺寸和 attach 快照；`pty.screen` 和 `pty.exit` 是事件主题，不是 RPC。客户端用 `pty.list` 与这两个事件主题维护标签页和画面。PTY 始终独立检查连接权限和会话归属，不走 exec/sandbox 命令策略。不存在 runtime agent 状态表、进程探测、`terminal_sessions_*` 观察工具或 agent panel。详见 [TERMINAL_RUNTIME.md](TERMINAL_RUNTIME.md)。

The embedded terminal is a pure PTY surface. `pty.*` RPCs manage sessions, input, size, and attach snapshots. Clients combine `pty.list` with the `pty.screen` and `pty.exit` event topics to maintain tabs and paint. Connection authorization and PTY ownership are separate from exec/sandbox command policy. The terminal does not detect runtime agents or expose terminal-agent observation tools.

### Memory Tools

| Tool | Description | Args |
|------|-------------|------|
| `memory_store` | Store fact | `content`, `tags?` |
| `memory_search` | Search memory with hybrid retrieval | `query`, `max_results?` |

#### memory_search Tool

**Purpose**: Search personal memory for relevant facts and conversation history with intelligent redundancy elimination.

**Features**:
- Hybrid retrieval: Searches both compressed facts and raw transcripts
- Post-retrieval arbitration: Eliminates redundancy between facts and transcripts
- Priority-based selection: Higher similarity scores selected first
- Token budget management: Fits results within context window
- Importance scoring: Can filter low-value content (when integrated with ValueEstimator)

**Arguments**:
```rust
pub struct MemorySearchArgs {
    /// Search query (natural language)
    pub query: String,
    /// Maximum results to return (default: 10)
    pub max_results: usize,
}
```

**Output**:
```rust
pub struct MemorySearchOutput {
    /// Compressed facts (deduplicated)
    pub facts: Vec<FactResult>,
    /// Raw conversation transcripts (deduplicated)
    pub transcripts: Vec<TranscriptResult>,
    /// Original query
    pub query: String,
    /// Tokens saved through deduplication
    pub tokens_saved: usize,
}
```

**Example Usage**:
```json
{
  "tool": "memory_search",
  "args": {
    "query": "What are my coding preferences?",
    "max_results": 10
  }
}
```

**Architecture**:
```
memory_search(query)
  → Hybrid search (see [Retrieval](memory/RETRIEVAL.md))
    → Facts + raw memories fallback
  → ContextComptroller.arbitrate(results, budget)
    → Detect redundancy via cosine similarity (threshold: 0.95)
    → Remove redundant transcripts when facts exist
    → Sort by similarity score (descending)
    → Trim to fit token budget
  → Return deduplicated results
```

**Configuration**:
- Similarity threshold: 0.95 (configurable via ComptrollerConfig)
- Token estimation: 4 chars per token
- Retention mode: Hybrid (facts prioritized, redundant transcripts removed)
- Max facts: 10 (configurable via FactRetrievalConfig)
- Max raw fallback: 10 (configurable via FactRetrievalConfig)

#### Retrieval tools — three stores, no overlap

Aleph exposes three complementary BM25/hybrid retrieval tools. Each searches a
**different store**, so their descriptions stay sharp to avoid tool-choice confusion:

| Tool | Store | Use when |
|------|-------|----------|
| `ctx_search` | Offloaded tool **output** (FTS5 content index) | A tool result shows `[Full output persisted: … Indexed N sections …]` and you need only the relevant slice instead of re-reading the whole build log / big grep / web fetch. |
| `recall_events` | **This session's** event timeline (`session_events`, BM25) | An earlier tool action, result, or error in *this* session was dropped from context by compaction and you need to recover what already happened. |
| `session_search` | **Past conversations across sessions** (memory summaries + transcripts) | You need facts or decisions from *other* sessions (long-term memory), not the current run. |

Rule of thumb: `ctx_search` = "what did that tool print?", `recall_events` =
"what did I already do this session?", `session_search` = "what happened in past sessions?".

### Meta Tools

| Tool | Description | Args |
|------|-------------|------|
| `skill_read` | Read skill definition | `skill_name` |
| `ask_user` | Ask 1–4 questions, park until answered | `question` + `choices?`, **or** `questions[]` (`id?`/`header?`/`question`/`choices?`/`multi_select?`/`secret?`) |
| `canvas_show` | Display in canvas | `content`, `type` |

`ask_user` 仍由现有工具注册和作用域发现，不另建交互 Capability。它等待的是问题的答案，不是执行授权。两种入参形状不可混用；题目 ID 唯一，空问题和会被文字回复歧义匹配的选项会在挂起之前被拒绝。现役 Panel/TUI 可暂存、复核并一次提交尚未回答的问题，或明确取消并丢弃已记录答案。Channel 保留逐题文字回复。人答复不会自动取得执行授权，也不会扩展工具作用域。应答与兼容协议见 [FEATURE_LOCATOR §5.3](FEATURE_LOCATOR.md#53-llm-与用户互动-llm-user-interaction)。

`ask_user` uses the existing scoped tool registration, not a separate interaction capability. It waits for an answer, not execution authorization. Do not mix the flat and grouped arguments. Empty prompts, duplicate question IDs, and ambiguous option labels fail before the call parks. The current Panel and TUI can review and submit outstanding answers together or explicitly cancel and discard recorded answers. Channel replies stay sequential. Answering does not grant execution or widen tool scope. See [FEATURE_LOCATOR §5.3](FEATURE_LOCATOR.md#53-llm-与用户互动-llm-user-interaction) for the response and compatibility contract.

选项可传字符串，或传带 `label`、可选 `description` 和可选 `preview` 的对象。TSX Panel 按需展开 Markdown 预览。每次调用的预览合计最多占 16 KiB UTF-8，纯空白预览视为省略。

Each choice accepts a string or an object with `label`, optional `description`, and optional `preview`. The TSX Panel expands Markdown previews on demand. Nonblank previews share a 16 KiB UTF-8 limit per call. Whitespace-only previews are omitted.

TSX Panel 通过 `clarification.pending` 恢复当前问卷。快照读取恢复时，Panel 撤下读错提示，继续显示结果未确认的提交或取消，由用户发起下一次写入。

The TSX Panel recovers the current questionnaire through `clarification.pending`. A successful read clears the refresh error and preserves feedback about an unconfirmed submit or cancel. The user initiates any subsequent write.

---

## Tool Definition

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub input_schema: Schema,  // JSON Schema
}

// Sent to LLM as:
{
  "type": "function",
  "function": {
    "name": "file_read",
    "description": "Read content from a file",
    "parameters": {
      "type": "object",
      "properties": {
        "path": { "type": "string", "description": "File path" },
        "encoding": { "type": "string", "default": "utf-8" }
      },
      "required": ["path"]
    }
  }
}
```

---

## Tool Server

Current tool execution goes through `src/tools/service.rs` and `src/tools/scoped/mod.rs`. The sketch below describes the retired server design:

```rust
pub struct ToolServer {
    builtin_tools: HashMap<String, Arc<dyn AlephToolDyn>>,
    mcp_clients: HashMap<String, McpClient>,
    extension_tools: HashMap<String, ExtensionTool>,
}

impl ToolServer {
    pub async fn execute(
        &self,
        tool_name: &str,
        args: Value,
    ) -> Result<ToolResult> {
        // 1. Check builtin tools
        if let Some(tool) = self.builtin_tools.get(tool_name) {
            return tool.call(args).await;
        }

        // 2. Check MCP tools
        if let Some((server, tool)) = self.find_mcp_tool(tool_name) {
            return self.mcp_clients[server].call(tool, args).await;
        }

        // 3. Check extension tools
        if let Some(ext_tool) = self.extension_tools.get(tool_name) {
            return ext_tool.call(args).await;
        }

        Err(Error::ToolNotFound(tool_name))
    }
}
```

---

## MCP Integration / MCP 集成

插件声明 MCP Server 时，Gateway 将其配置装配到精确的插件作用域。出站连接发布目录时，MCP bridge 将已绑定工具登记到 Core Tool Registry。生产来源持有 Capability 契约，Zahir 提供带作用域的描述、解析与租约。Harness 在构造模型请求时按运行上下文筛选工具，`/mcp` 再按客户端授权、可见性和 `expose` 投影工具。两条路径均通过现有 scoped dispatch 重新校验调用资格。

When a plugin declares an MCP server, Gateway mounts the configuration in that plugin's scope. When the outbound connection publishes a catalog, the MCP bridge registers the bound tools in Core's Tool Registry. The production source owns the Capability contract, and Zahir provides scoped description, resolution, and leases. Harness filters the model's tools by run context. `/mcp` projects tools through client authorization, visibility, and `expose`. Both paths recheck admission through scoped dispatch.

[Plugin server identity](../../src/extension/mcp_config/mod.rs) · [Tool bridge](../../src/mcp/tool_bridge.rs) · [Harness Act](../../src/harness/agent/act.rs) · [MCP face](../../src/gateway/mcp_face/mod.rs) · [MCP lifecycle and configuration](MCP_CAPABILITY.md) · [Cross-interface QA](../../qa/mcp_provider/README.md)

---

## Tool Development Guide

### Step 1: Define Arguments

```rust
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MyToolArgs {
    /// Description shown to LLM
    pub required_field: String,

    /// Optional with default
    #[serde(default)]
    pub optional_field: Option<String>,
}
```

### Step 2: Implement Tool

```rust
use crate::tools::AlephTool;

#[derive(Clone)]
pub struct MyTool {
    // Any shared state
}

impl AlephTool for MyTool {
    const NAME: &'static str = "my_tool";
    const DESCRIPTION: &'static str = "Does something useful";

    type Args = MyToolArgs;
    type Output = String;

    async fn call(&self, args: Self::Args) -> Result<Self::Output> {
        // Implementation
        Ok(format!("Processed: {}", args.required_field))
    }
}
```

### Step 3: Register Tool

Registration is **not one place**, and the gap between "the model is told about
this tool" and "a call reaches it" has shipped as a bug four times
(`select_model`, `doctor`, `config_audit`, `plugin_manage` — the last one found
by a real-machine fixture, not by the 16k-test suite, because every in-process
test asked a *registration* surface whether the tool existed and every one of
them correctly said yes).

The sites, in the order a new tool needs them:

| # | File | What it buys |
|---|------|--------------|
| 1 | `src/executor/builtin_registry/definitions.rs` — `BUILTIN_TOOL_DEFINITIONS` | catalog row; the description starts being billed on every request |
| 2 | `definitions.rs` — `create_tool_boxed` | construction for `AlephToolServer` |
| 3 | `src/executor/builtin_registry/registry/tool_registry_impl.rs` — `execute_tool` match arm | **dispatch**; without it every call answers `Unknown tool` |
| 4 | `src/executor/builtin_registry/registry/struct_def.rs` | the instance field |
| 5 | `src/executor/builtin_registry/builder/constructor/mod.rs` | construction + struct init (pass the shared `ToolContext` handle if the tool resolves paths) |
| 6 | `src/executor/builtin_registry/builder/core_tools.rs` — `reg(...)` | registry-map row (`agent_init` completes the model's list from here) |
| 7 | `src/executor/builtin_registry/groups.rs` | Panel display category |
| 8 | `src/config/types/tools.rs` — `default_core_tools()` | schema-resident vs collapsed behind a `get_tool_schema` round-trip |
| 9 | `src/tools/adapters/registry_adapter.rs` — `READ_ONLY_TOOLS` | read-only ⇒ idempotent ⇒ auto-retry ⇒ callable under the `Ask` / `Plan` tiers |
| 10 | [执行日志](../../src/tools/execution_journal.rs) 和 [错误分类](../../src/tools/error_kind.rs) | 新调用重新鉴权。未决操作须有可信的重放依据。失败后由模型选择下一步 |

1–3 and 6 are enforced: `src/executor/builtin_registry/dispatchable.rs` recovers both the
advertised set and the dispatchable set **from the source text** (not from a
list someone maintains) and fails naming the tool that is in one and not the
other. 4–5 are compile errors. 7–10 are silent if missed — a Panel row that
renders as a generic gear, a tool that costs a round-trip to call, a pure read
that the `Ask` tier stops to ask about.

---

## 折叠与延迟发现

- **有名称，缺参数。** [默认配置](../../src/config/types/tools.rs#L265)使用 `default_core_tools()`，关闭描述截断。启用[折叠](../../src/tools/scoped/progressive_disclosure.rs#L94)时，非核心工具保留名称，参数换成开放对象。可用 `get_tool_schema` 按名取完整参数。生效的 `core` 为空或包含 `"*"` 时关闭折叠。
- **首轮无名称。** `[tools] defer_mcp_tools` 默认关闭。[回合入口](../../src/gateway/execution_engine/run_loop/inner.rs#L245)把开关选中的 MCP 名称与呈现策略延迟的名称合并。集合非空才注册 `tool_search`，搜索范围取自折叠前的工具目录。
- **搜索后。** [BM25 排序](../../src/tools/tool_search.rs#L202)按名称和描述检索，返回完整参数。通过取消检查后，仅将实际返回的命中移出本回合的[延迟集合](../../src/tools/scoped/deferred.rs#L101)。集合变化使[目录缓存失效](../../src/tools/scoped/mod.rs#L876)，下一轮仍按 `core` 折叠。新回合重建集合，提升不授予执行权限。见 [MCP 停用对照](MCP_CAPABILITY.md#出站工具验证)。

## Tool Filtering

Current tool availability is enforced by `src/tools/scoped/mod.rs`. The filter sketch and configuration below are historical:

```rust
pub struct ToolFilter {
    /// Whitelist (if set, only these tools available)
    pub allowed: Option<HashSet<String>>,

    /// Blacklist (always excluded)
    pub blocked: HashSet<String>,

    /// Require confirmation for these
    pub require_confirmation: HashSet<String>,
}
```

### Configuration

```json5
{
  "tools": {
    "allowed": ["file_read", "web_fetch", "memory_*"],
    "blocked": ["bash_exec"],
    "requireConfirmation": ["file_write", "file_delete"]
  }
}
```

---

## Tool Result

```rust
#[derive(Debug, Serialize, Deserialize)]
pub struct ToolResult {
    pub success: bool,
    pub output: Value,
    pub error: Option<String>,
    pub duration_ms: u64,
}
```

### Ingress: 结果在进入上下文之前要经过什么

唯一入口 `src/tool_output/ingress.rs::clean_for_ingress`，由
`src/tools/scoped/dispatch.rs::apply_layer_two` 调用一次：

```text
value (serde_json::Value —— 文本字段仍带真换行)
  │
  ├─ hoist_inline_images        图片 → 带外 vision 通道（含 MCP content 块）
  ├─ harvest_outbound_media     _media → 产物库
  ├─ 1. 每工具压缩              无条件，字段级
  ├─ 2. 内容类型清洗            仅在已超预算时，字段级
  └─ 3. 扁平化 → apply_result_budget（persist 原文 / 内联信号 / 截断）
```

**给写新工具或新 adapter 的人的四条硬约束**（每一条都对应一次真实的静默失效）：

1. **不要在交给 dispatcher 之前把自己的结果 `to_string`。** `Value::to_string()`
   转义每一个 `\n` 并把整个结果压成一行，而这条链上的**每一个**清洗器都按行路由——
   log / search / diff / json 四个缩减器、错误蒸馏器、以及 `compressor.rs` 的三个
   DevTools 策略。MCP adapter 曾这么做，结果那四条路全是死的，而且蒸馏器还会拿 JSON
   信封的前 400 字符冒充"关键错误"替换整个结果。
2. **图片要留在结构里、留在 `hoist_inline_images` 认得的位置。**
   支持 `{image_base64, format}`（顶层或 `data` 下）与 MCP 的
   `content[].{type:"image", data, mimeType}`。字符串里的 base64 找不回来，只会被
   当文本计费然后截断成解不开的片段。
3. **要重写文本字段就走 `tool_output::fence::rewrite_interior`**，别整体替换——
   不可信内容围栏是结构不是内容，见 [SECURITY.md](SECURITY.md#content-sanitization)。
4. **任何会丢内容的 stage 都欠调用方一份原文。** `clean_for_ingress` 的
   `apply_result_budget` 落盘的是未截断的工具结果，它决定被丢掉的行还能不能
   靠 `ctx_search` / `read_file` 挖回来。压缩器一度不设它，理由是"压缩产物按构造小于
   预算所以落盘走不到"——真实 `take_snapshot` 压缩后 13 585 token / 8 000 预算，当场
   走到，落盘的是压缩正文，被丢掉的 443 个节点就此不可恢复。**只有"从不删内容"的
   stage 才可以传 `None`**（剥 ANSI 转义是唯一的例子）。

**真机 QA（2026-08-04）**：隔离 `ALEPH_HOME` + 真实 `chrome-devtools-mcp` + 记录请求体的
mock LLM，实测确认 MCP 截图作为可解码 PNG 到达模型、三个工具结果围栏开闭配对、快照压缩
保住全部 660 个控件、落盘的是未压缩原文。**未覆盖**：`metadata.images` 只有 Anthropic
协议消费，OpenAI 系（`openai_chat` / `responses`）的 ToolResult 臂丢弃图片（API 约束，见
FEATURE_LOCATOR §3.14「已定位·未做」）。

详见 [FEATURE_LOCATOR §3.14](FEATURE_LOCATOR.md)。

### Result budgets & recovery · 预算与找回

> Numbers live in the constants named here; this section does not restate them (§1).
> 数值只住在下面点名的常量里，本节不抄数字。

**Three budgets, one source each · 三个预算，各有唯一来源**

| Budget | Owner | What it bounds |
|---|---|---|
| Per result (Layer 2) | `tools::result_processing::DEFAULT_RESULT_BUDGET_TOKENS`, or a tool's `AlephTool::MAX_RESULT_TOKENS` | One result. Over it, the original is offloaded (persisted + indexed) and the model gets the recovery footer. **No builtin declares `MAX_RESULT_TOKENS`** — a larger budget belongs only on output that *is* the window the model chose; a merely large result (a build log, a page) is better offloaded and searched. The registry census `result_budgets_come_from_declarations_and_default_everywhere` pins it. |
| Per turn (Layer 3) | `tools::turn_budget::DEFAULT_MAX_TURN_TOKENS` | All results of one Think→Act turn. Past it, `TurnResultBudget::record` spills **the result it was just handed** (the only one still rewritable) — unless it carries its own call's persist marker (`result_processing::carries_own_persisted_marker`, the derivation Layer 2 uses; a marker line quoted in the payload does not count) or is no larger than the offload floor. It credits what the spill removes at least (everything above the floor or `turn_budget::spill_residue_tokens`), and `result_processing::spill_replacement` leaves no more than that — cutting, with a note, when the write cannot happen. The floor is measured on the store the spill writes through: `runner_impl` and `subagent_spawner` hand the budget the same session-scoped `Arc` they put in `HarnessDeps::result_store` (`TurnResultBudget::with_result_store`). The harness spill (`act.rs`) replaces the result with exactly that `spill_replacement`. |
| Read window | `result_processing::read_backstop_tokens()` (= `MAX_RESULT_BUDGET_TOKENS` clamped by the window ceiling) | The read family (`result_processing::is_read_family`: the builtin `file_read`). **Not offloaded at Layer 2** — it resolves no budget there and is truncated at the read window instead, because an offloaded read hands back a marker to read again. **Layer 3 does not exempt it**: the per-turn budget is the only per-turn bound on reads, and a spilled read is persisted and indexed (a re-read, not a loss). |

Neither layer swaps a result for a footer at least as large as the result: both measure one floor,
`result_processing::offload_floor_tokens` — the call's marker on the store the write goes through, plus the
longest hint line the footer can carry (a preview grown by its scrub can exceed that bound). 两层用同一个地板。

An **empty recovery set** (neither `ctx_search` nor `file_read` callable) means no offload at all — a path the
model has no tool to open is a dead handle. `offload` checks `RecoveryTools::is_empty` for every writer, and
also declines after the write when the footer would name no callable reader (only `ctx_search`, and the index
did not take the blob); the writer cuts head and tail instead and says the rest was not saved.

Context management is on by default (a missing `[context_budget]` is on; `enabled = false` opts out), so a default
install runs these ingress gates **and** a per-run `ContextBudget` behind them (preflight pruning, calibration,
`context.breakdown` `messages`). With `enabled = false` only the two ingress gates remain and no window ceiling is
installed. 默认开启；显式关掉时只剩入口两道闸。

Small-window models (context management on): boot installs a ceiling from `turn_budget::budget_for_window` (window fractions, clamped to
`MAX_RESULT_BUDGET_TOKENS` / `DEFAULT_MAX_TURN_TOKENS`); the per-result ceiling caps **every** per-result budget,
the read window included. `tool_output::scale_to_budget` sizes digests/profiles against
`tool_output::KNOB_REFERENCE_BUDGET_TOKENS` (the budget the knob defaults were sized for), so a smaller budget gets a
proportionately smaller artifact.

**The recovery footer · 找回句柄** — every writer of an offloaded original goes through
`result_processing::recovery_footer_for(store, call_id, tool, full, threshold, RecoveryTools)`: it stores
`tool_output::render::line_preserving(full)` (a one-line JSON envelope becomes real lines, so the index gets real
sections and `file_read` real lines), indexes it for `ctx_search`, and names **only the retrieval tools the model can
call**. Who knows that set:

| Writer | Where the `RecoveryTools` come from |
|---|---|
| Dispatcher, Layer 2 (`scoped/dispatch.rs::apply_layer_two`) | `ScopedToolService::recovery_tools()` — registered + allowed + not hidden — intersected with any outer scope (`dispatch_recovery_tools()`) |
| Harness Layer-3 spill | `ToolService::recovery_tools()` — decorators forward it; `AllowlistToolService` narrows it to the agent's allow set |
| A tool offloading its own output (browser offload, `web_fetch` fetch by intent) | `result_processing::dispatch_recovery_tools()` — a task-local scoped around the tool's execution by the dispatcher and by `AllowlistToolService` (`with_recovery_tools`, which intersects with an outer scope: an inner dispatcher cannot widen a wrapper's narrowing); `RecoveryTools::ALL` only outside a dispatch, where nothing about the gates is known |

A fenced source (external content) gets no "First sections:" preview in its footer — the preview would be untrusted
text outside the fence. `ctx_search` returns whole sections, each scrubbed and fenced on its own
(`ContentSource::OffloadedToolOutput { tool }`), fitted to its budget by measurement.

**`web_fetch` sizing · 定尺** — the content cap is derived from the budget Layer 2 will hold the result to
(`chars_for_result_token_budget(resolve_result_budget(web_fetch, …))`); the policy's `max_content_length` can only
lower it. `fit_to_budget` measures the whole result the way Layer 2 does (flattened JSON: fence, URL, title, focus
marker) and shrinks the cap proportionally, at most `FIT_ATTEMPTS` times, so the result arrives inline instead of
being offloaded again. A result still over after those attempts is bounded by Layer 2.

**Fetch by intent · 按意图取页** (`src/builtin_tools/web_fetch/intent.rs`) — `web_fetch` with a `prompt` on a page
longer than that cap: the page is extracted whole (bounded by `WebFetchTool::INTENT_EXTRACT_MAX_CHARS`);
`index_page` offloads and indexes it **once** through `recovery_footer_for` into the same store `ctx_search`
reads; `sections_for_prompt` BM25-searches **this page's own sections** with the prompt
(`ContentIndex::search_source` — the source restriction is in the query, not a filter over the session's pooled top
hits) and returns them in page order within the cap, fenced, followed by the footer; refitting re-selects
sections only. No match → the page head, and the note says so; a page the index did not take (or an index that
cannot answer) → the page head, and the note says it could not be searched, not that nothing matched. Layer 2
recognises a result carrying the marker of its own call's blob (by the blob's file name, as written or
JSON-escaped) and never persists it again — the blob is named by the call id, so a second write would replace
the page with the sections result. Ingress does not rewrite such a result (a field cut could drop the marker
line); over budget, Layer 2 keeps the footer (marker line and hint) whole and cuts everything else around it,
text after the footer included.

**`browser_exec` steps · 过程内的多次卸载** — each snapshot step a procedure cuts is offloaded under its own key
(`browser_exec-step-N`, for both the blob file and the index source), so a second cut step does not replace the
first step's blob or its sections. Pure retrieval (R7), no second index; prompted
fetches bypass the URL cache (it holds capped pages).

Why and how this round changed them → [FEATURE_LOCATOR §2.21](FEATURE_LOCATOR.md).

---

## Memory System Components (Phase 2)

### TranscriptIndexer

**Purpose**: Near-realtime indexing of conversation transcripts with chunking support.

**Features**:
- Sliding window chunking for long conversations
- Configurable chunk size and overlap
- Sentence-boundary aware splitting
- Token estimation (4 chars per token)

**Configuration**:
```rust
pub struct TranscriptIndexerConfig {
    pub max_tokens_per_chunk: usize,  // Default: 400
    pub overlap_tokens: usize,         // Default: 80
    pub enable_chunking: bool,         // Default: true
}
```

**Usage**:
```rust
let indexer = TranscriptIndexer::new(database);
let chunks = indexer.chunk_text(&long_conversation);
```

No embedder: the indexer writes Markdown-backed raw records with metadata in `raw_memory_index`; recall over them
is the substring transcripts leg of `memory_search`.

### ValueEstimator

**Purpose**: Importance scoring for memory entries to filter low-value content.

**Features**:
- Signal-based detection (8 signal types)
- Score range: 0.0 (low value) to 1.0 (high value)
- Length bonus for longer conversations
- Batch estimation support

**Signals**:
- **Positive**: UserPreference (+0.25), Decision (+0.20), PersonalInfo (+0.30), FactualInfo (+0.15)
- **Negative**: Greeting (-0.30), SmallTalk (-0.20)
- **Neutral**: Question, Answer (combined +0.10)

**Usage**:
```rust
let estimator = ValueEstimator::new();
let score = estimator.estimate(&memory_entry).await?;

if score > 0.7 {
    // High-value content, prioritize for compression
}
```

### ContextComptroller

**Purpose**: Post-retrieval arbitration to eliminate redundancy and manage token budget.

**Features**:
- Redundancy detection via cosine similarity (threshold: 0.95)
- Priority-based selection (similarity score descending)
- Token budget enforcement
- Three retention modes: PreferTranscript, PreferFact, Hybrid

**Configuration**:
```rust
pub struct ComptrollerConfig {
    pub similarity_threshold: f32,     // Default: 0.95
    pub retention_mode: RetentionMode, // Default: Hybrid
}
```

**Usage**:
```rust
let comptroller = ContextComptroller::new(config);
let budget = TokenBudget::new(10000);
let arbitrated = comptroller.arbitrate(retrieval_result, budget);

// arbitrated.facts: Deduplicated facts
// arbitrated.raw_markdown: Deduplicated transcripts
// arbitrated.tokens_saved: Tokens saved through deduplication
```

### CompressionDaemon

**Purpose**: Background scheduler for periodic memory compression.

**Features**:
- Configurable check interval (default: 1 hour)
- Idle detection (default: 5 minutes idle required)
- Activity tracking
- Graceful start/stop
- Error handling and logging

**Configuration**:
```rust
pub struct CompressionDaemonConfig {
    pub check_interval_seconds: u64,   // Default: 3600 (1 hour)
    pub idle_threshold_seconds: u64,   // Default: 300 (5 minutes)
    pub enabled: bool,                  // Default: true
}
```

**Usage**:
```rust
let daemon = Arc::new(CompressionDaemon::new(config, || async {
    compression_service.compress().await
        .map_err(|e| e.to_string())
}));

// Start daemon
let handle = daemon.start();

// Record activity to reset idle timer
daemon.record_activity();

// Stop daemon
daemon.stop();
```

**Integration Example**:
```rust
// Create compression service
let compression_service = Arc::new(CompressionService::new(
    database.clone(),
    provider.clone(),
    embedder.clone(),
    CompressionConfig::default(),
));

// Create daemon with compression callback
let daemon_config = CompressionDaemonConfig::default();
let daemon = Arc::new(CompressionDaemon::new(daemon_config, {
    let service = compression_service.clone();
    move || {
        let service = service.clone();
        async move {
            service.compress().await
                .map(|_| ())
                .map_err(|e| e.to_string())
        }
    }
}));

// Start background compression
daemon.start();
```

---

## See Also

- [Architecture](ARCHITECTURE.md) - System overview
- [Agent System](AGENT_SYSTEM.md) - How tools are invoked
- [Extension System](EXTENSION_SYSTEM.md) - Plugin-based tools
- [Security](SECURITY.md) - Tool execution safety
- [Memory System](MEMORY_SYSTEM.md) - Memory architecture and design
