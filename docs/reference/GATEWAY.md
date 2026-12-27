# Gateway System

> WebSocket control plane, JSON-RPC protocol, and multi-channel messaging

---

## Overview

The Gateway is Aleph's control plane, providing:
- WebSocket server for real-time communication
- JSON-RPC 2.0 protocol for structured requests
- Multi-interface message routing (Telegram, Discord, iMessage, CLI)
- Event distribution and streaming
- Session management and persistence

**Location**: `src/gateway/`

---

## Architecture

```
┌─────────────────────────────────────────────────────────────────┐
│                        Gateway Server                            │
│                  ws://127.0.0.1:18790/ws                        │
├─────────────────────────────────────────────────────────────────┤
│                                                                  │
│  ┌──────────────┐     ┌──────────────┐     ┌──────────────┐    │
│  │   Inbound    │     │   Handler    │     │   Outbound   │    │
│  │   Router     │ ──▶ │   Registry   │ ──▶ │   Emitter    │    │
│  │              │     │              │     │              │    │
│  │ • Parse req  │     │ • Route      │     │ • Stream     │    │
│  │ • Validate   │     │ • Execute    │     │ • Events     │    │
│  └──────────────┘     └──────────────┘     └──────────────┘    │
│                                                                  │
│  ┌──────────────┐     ┌──────────────┐     ┌──────────────┐    │
│  │   Session    │     │    Event     │     │  Interface   │    │
│  │   Manager    │     │     Bus      │     │   Registry   │    │
│  │              │     │              │     │              │    │
│  │ • SQLite     │     │ • Pub/Sub    │     │ • Telegram   │    │
│  │ • Compaction │     │ • Topics     │     │ • Discord    │    │
│  │ • History    │     │ • Subscribe  │     │ • iMessage   │    │
│  └──────────────┘     └──────────────┘     └──────────────┘    │
│                                                                  │
└─────────────────────────────────────────────────────────────────┘
```

---

## JSON-RPC Protocol

### RPC 与事件源码检查 / RPC and event source checks

[RPC 注册](../../src/gateway/method_census.rs)和[事件生产点](../../src/gateway/source_census.rs)各自按需扫描 `src` 与 `shared/protocol/src`。固定检出在一次测试进程内只共享读取完整且非空的结果。读取失败时本次调用仍得到已发现的项，下次调用重扫。修改源码后重新启动测试。显式传入的源码独立处理。

RPC and event tests independently share a nonempty inventory only after both trees have been read successfully. A partial scan returns its findings to the current caller and the next call retries. Start a fresh test process after editing the checkout. Explicit inputs bypass sharing.

- `cargo test --locked -p alephcore --lib -- method_census source_census`
- `cargo test --locked -p alephcore --features test-helpers --test gateway_method_census`

### Message Format

**Request (Client → Gateway)**:
```json
{
  "jsonrpc": "2.0",
  "id": "uuid-xxx",
  "method": "agent.run",
  "params": {
    "message": "Hello",
    "session_key": "agent:main:main"
  }
}
```

**Response (Gateway → Client)**:
```json
{
  "jsonrpc": "2.0",
  "id": "uuid-xxx",
  "result": {
    "run_id": "run-123",
    "status": "running"
  }
}
```

**Event (Gateway → Client)**:
```json
{
  "jsonrpc": "2.0",
  "method": "event",
  "params": {
    "topic": "stream.chunk",
    "data": {
      "run_id": "run-123",
      "content": "Hello! How can I help you?"
    }
  }
}
```

---

## RPC Methods

### 单个 PR 委托管理

[隔离启动](CAPABILITY_SETTINGS.md#单个-pr-委托的隔离开关)成功后，[Gateway](../../src/gateway/handlers/mod.rs) 注册 `pr.delegation.manage`，`panel.capabilities.snapshot` 才提供 `pr_delegation_available: true`。方法只接受个人作用域内经验证的本人管理连接（配对用户或本地桌面所有者）。[Core](../../src/tasks/pr_delegation/control.rs) 从连接取身份，拒绝未配对的回环连接、模型回合和工具代办。仅有管理员可见权也不能替他人确认。

请求按 [Operation](../../shared/protocol/src/pr_delegation.rs) 传 `version: 1` 和 `action`。未知版本、动作或字段返回 `INVALID_PARAMS`。JSON-RPC 成功返回后仍须检查 `Reply.result`，值为 `error` 时读取 `reason`。

| 操作 | 参数与约束 |
|---|---|
| `list`、`get` | 列本人记录，`include_presets: true` 才返回可选来源、账户和目的地组合。用 `delegation_id` 取详情。权限不足时可隐藏详情，按钮以 `available_actions` 为准。 |
| `preview_create` → `confirm_create` | 预览传 `operation_id` 和 `draft`。核对绑定、间隔、剩余预算、收件人和截止时间后，在同一连接用原操作号和 `handle` 确认。预览最长有效五分钟，断线失效。 |
| `preview_resume` → `confirm_resume` | 同样分两步，两次均带 `delegation_id` 和当前 `control_version`，核对原智能体和恢复后的绑定。 |
| `pause`、`revoke` | 各用新 `operation_id`、`delegation_id` 和当前 `control_version`。后台读取不递增控制版本，控制冲突时先刷新。 |
| `lookup` | 回包丢失时按原 `operation_id` 查回结果，刷新记录再操作。查不到时不能假定写入失败。 |

`pr.delegation.changed` 只向本人提示刷新，对外数据为空对象。[Panel](../../interfaces/panel/modules/PrDelegations.tsx) 重取列表和详情。退出时 [Gateway](../../src/bin/aleph-server/commands/start/builder/startup_resources.rs) 在关闭 MCP 前[卸载控制能力、停止调度、结算尝试](../../src/tasks/pr_delegation/bootstrap.rs)。未结算项按[重启规则](SESSION_WAKEUPS.md#单个-pr-委托的等待与停止)处理。

### Agent Methods

| Method | Description | Parameters |
|--------|-------------|------------|
| `agent.run` | Start agent execution | `message`, `session_key`, `thinking?`, `model?` |
| `agent.status` | Get run status | `run_id` |
| `agent.cancel` | Cancel running agent | `run_id` |
| `agent.abort` | Force abort | `run_id` |
| `agent.resume` | Re-trigger this session's interrupted run (see [On-demand resume](#on-demand-resume)) | `session_key` |

#### On-demand resume

`ResumeCoordinator` scans for interrupted runs once, at boot. That covers the
case it was built for and nothing else: a run interrupted while the daemon kept
running, or a candidate skipped after a transient store error, had no second
trigger and no way for anyone to ask for one. `agent.resume` and
`POST /v1/admin/resume` (which `aleph-server resume <session-key>` calls) are
that ask.

Both land in `handlers::resume::resume_named_session` →
`ResumeCoordinator::resume_session` → `resume_from_markers`, which the boot
scan also calls. Every judgement — recency filter, crash-loop cap,
crash-boundary repair, concurrency permit — is made once. **Change a resume
criterion in `resume_from_markers` or you have built a second, weaker resume
wearing the same word.**

Four things worth knowing before touching it:

- **`resume_session` deliberately ignores `[resume] enabled`.** That switch
  governs whether the daemon resumes things nobody asked it to. An operator
  naming a session has already made the decision it exists to defer, and
  silently ignoring an explicit request is the kind of no-op that reads as a
  broken feature. Consequently `set_global_resume_coordinator` must be called
  **outside** the `enabled` branch at boot — a handle installed under a
  narrower condition than its consumers fails closed on exactly the
  deployments that need the manual verb most, and its only symptom is a
  rejection.
- **Visibility is `KeyChecked`, and it is worth different amounts per
  transport.** Over JSON-RPC the caller identity is scoped around
  `process_request`, so `visibility::session_visible` compares against a real
  actor and an invisible session gets the byte-identical `not_found` a missing
  one gets. Over `/v1/admin` there is no such scope, `visible_owner_filter()`
  is `None`, and the gate admits everything — which is the trust model working
  (that route is bearer-authenticated with the operator's shared token, and an
  operator sees every session). The check lives in the shared body so this
  reasoning is stated once rather than re-derived per transport.
- **Lane is `Execute`, set explicitly.** `agent.resume` starts agent
  execution; it just takes its input from the session log instead of the
  request. The `.resume` suffix matches no heuristic token, so without the
  `lane.rs::override_for` entry it defaults to `Mutate` and a burst of resumes
  competes on the generic mutation lane instead of the run-concurrency budget.
- **The CLI is IPC-only, with no local fallback.** Resuming means re-entering
  the harness with the session's provider, tools and workspace. A `LockOrIpc`
  local half would either do nothing or stand a second runtime beside the
  singleton, so `aleph-server resume` uses `run_no_lock` + `forward_to_server`
  and says so when no server is running.

- **One resume per session at a time.** `repair_boundary`
  (`src/session/boundary_repair.rs` since round-2; the coordinator keeps only
  the `in_flight` slot) is a read-then-append, so two concurrent resumes of one
  session both compute the same repair set and both append it — leaving one
  `call_id` answered by **two synthetic `ToolError`s**. What that costs is worth
  stating exactly, because this page said the wrong thing about it until
  2026-09-02: since `harness::agent::prompt` learned to downgrade an
  orphaned/duplicate `tool_result` to a plain user note (7929bbda6) it is **no
  longer a provider rejection**. The model reads the same "outcome unknown"
  sentence twice, the second time as prose that no longer references the call it
  answers — duplicated text it must reconcile, not an API error that bricks
  every later turn. The boot scan never
  exposed this on its own: through round-2 it walked sessions in a sequential
  loop, and since round-3 (T15) `launch_resume` spawns one `JoinSet` task per
  candidate under `[resume] max_concurrent` permits
  (`resume_coordinator.rs:1070-1121`, permits from `:997`, default 2 at
  `config/types/resume.rs:46-48`) — but every task claims a **different**
  session, so the fan-out cannot collide with itself. Before T15 the knob
  bounded only `retrigger` and the scan was serial, so the permit pool was never
  contended; now one permit spans a candidate's boundary repair AND re-trigger
  and is shared with the on-demand face (`resume_session` takes the same
  permit). The on-demand face is what can collide with the boot scan, which is
  spawned while the gateway is already serving requests.
  `ResumeCoordinator.in_flight` claims the session before anything reads the
  log; a collision returns `busy` rather than proceeding (line numbers measured
  at `dded43c7f`). `already_resuming` is checked **first** when deriving the status
  word, because a busy report has every other counter at zero and would
  otherwise render as `no_runs` — telling the operator a session has no history
  at the moment it is being resumed.
  What the fan-out still costs is latency, not correctness: each candidate
  task holds its permit across the whole re-triggered run, `launch.settle()`
  joins every task, and boot's late `reinject_survivors` pass (busy-queue
  survivors whose session the scan visits) and the §8.2(b) lost-input notices
  (`adjudicate_orphaned_tasks`, run from `settle`) only start after that join
  — so a survivor for a session the scan merely skipped, or a user whose
  message was lost pre-seed, waits for the **slowest resumed run** to finish
  (`src/bin/aleph-server/commands/start/mod.rs` argues why the order must hold; FOLLOW-UP F27 is the
  per-session release).

Status vocabulary (same on both surfaces): `resumed` · `already_resuming` ·
`already_finished`
(scanned, newest marker was a `RunFinished`) · `no_runs` (the session has no
run markers at all — an answer, not a failure) · `abandoned` (too old, or the
crash-loop cap tripped) · `not_resumed` (interrupted, but the boundary repair
or the re-trigger failed; the server log has the reason).

**Crash-boundary wording is part of this contract.** A dangling
`ToolCallRequested` is answered by `boundary_repair_text(tool, provenance,
denied, parked, degrade)`, which has **four arms because there are four true
sentences** (the fourth, `parked`, since round-3 — see below), all sharing one closing instruction (`VERIFY_CLOSE`, a constant, so
the sentences cannot drift apart on the one point that tells the model what to
*do*):

- `OUTCOME UNKNOWN — the server restarted after this <tool> call was dispatched
  but before its result was recorded` (`DanglingProvenance::ThisRestart`);
- the same verdict with the other lead, `an earlier run in this session ended
  without recording the result` (`EarlierRun`) — the attribution matters because
  saying "the server restarted" about a dangle left by an interrupted earlier
  run is false about *when*;
- `NOT EXECUTED — this <tool> call was denied by the approval gate and did not
  run` (`denied`), which explicitly lists what has therefore **not** happened;
- `NOT EXECUTED — this <tool> call never ran: … while it was still waiting for
  <reason>` (`parked: Some(ParkReason)`, round-3 §6.1): the gate wrote a
  `ToolCallParked { reason }` intent stamp BEFORE it parked (Normal durability —
  losing it reads as "outcome unknown", the safe direction), and nothing answered
  the gate before the log ends. `Approval` / `PreHook` say "never ran"; the
  `Clarification` body does not, because the question WAS delivered and only
  the answer is missing. `denied` wins over `parked` (the reducer never sets
  both). A parked call is only TOLD to the model — no approval or clarification
  is re-delivered (U4). Full text: FEATURE_LOCATOR §4.13a ㉑.

None of the four says the call *failed*: the rational response to a failed call
is to issue it again. The first two say its side effects may already have
landed; the last two say they cannot exist.

**Why there is a third arm — the two-item enumeration above it was not enough.**
`ToolCallRequested` is persisted immediately before dispatch, and the two things
that can still stop a call after that point (a guardrail `Block`, an approval
denial) each write their own answer event — from which this page used to
conclude that "requested, never answered" *always* means the call reached or
passed the dispatch line. That inference holds only while those answer events
are guaranteed to be on disk. A statically denied call is answered in the same
turn and never dangles, but the window between a denial and its receipt is a
crash window like any other, and a call that crashed inside it **never ran**.
Telling that call "this may have completed and its side effects have already
landed" is a fabrication, and the model's likely reaction is to go hunting for
state that does not exist — which is why `denied` is a field on
`session::reduction::DanglingCall` rather than a detail of the approval path.
Real-machine stage: `qa/resume_boundary/run.sh denied`.

Deliberately **not** a safety-level classifier: `ToolSafetyLevel` exists and
could sort read-only calls from destructive ones, but deciding "is this safe to
redo?" from a tool name and its arguments is the reasoning R7 reserves for the
model. State the fact; let it judge.

### Session Methods

| Method | Description | Parameters |
|--------|-------------|------------|
| `sessions.list` | List visible sessions with optional viewer activity / 可见会话及个人任务状态 | `agent_id?`, `owned_only?` |
| `sessions.history` | Get message history / 查看消息 | `session_key`, `limit?` |
| `chat.history` | Rejoin a conversation and read its current outcome / 恢复会话并读取本轮结果 | `session_key` |
| `sessions.acknowledge` | Confirm a result visible to the verified viewer / 确认当前账号已看到结果 | `session_key`, `result` |
| `session.compact` | Summarize older turns and drop them from the live context (`context::compact::manual`; soft-retires the event log, deletes nothing) | `session_key`, `instructions?` |
| `sessions.delete` | Delete session / 删除会话 | `session_key` |

#### Chat activity and read receipts / 对话状态与已读

[Core](../../src/gateway/handlers/session/db_handlers/activity.rs) 在列表行的 `activity.kind` 中返回 `waiting`、`running`、`queued`、`failed` 或 `completed`。可处理的提问或审批优先。后两种附带 `result`，字段 `generation`、`run_id` 和 `seq` 均为字符串。取消、已读或无法判断时省略标记。旧客户端仍可使用 `gateway.metrics.run_concurrency` 的 `running_sessions`。该快照与 `stream.running_set_changed` 的 `registrations` 按可见会话键提供运行 ID 和阶段。

Core selects one optional activity per row. Actionable questions and approvals take precedence over running and queued work. Only unread failures and completions carry an exact result reference. Its generation, run ID and sequence are strings. Cancellation, read results and unknown states have no badge. Metrics retain the legacy running keys. Metrics and stream snapshots include registrations keyed by visible session with run ID and phase.

当前会话隐藏图标。前台显示历史尾页中 `outcome` 对应的正文或失败提示后，Panel 原样回传 `result`。Core 从 Desktop IPC 或已配对连接确定账号，在[同一事务](../../src/session/store/activity.rs)中核对最新有效结果。重复或已过期返回 `{"changed":false}`。成功变更才向同账号仍有权访问的连接发送 `stream.session_receipt_changed`，客户端据会话键重读。升级前已完成的轮次默认静默。

Selecting a conversation hides its badge. Panel sends the exact reference only after the matching reply or failure from the latest history page appears in the foreground. Core derives the account from Desktop IPC or a paired connection and checks the live result in the receipt transaction. Stale or duplicate requests return `{"changed":false}`. A change tells authorized connections for that account to reload by session key. Migration silences already finished turns.

只有 Core 从事件日志核实本轮完成或失败且没有正文（含恢复器单独记录的放弃），历史才带有 `outcome_without_reply: true`。此时 Panel 显示并测量结果提示。存在回复但尚未同步到历史页时，Panel 保留未读。普通回复与[直接命令](../../src/gateway/execution_engine/fast_path.rs)都用历史中的运行 ID 匹配，屏幕外或其他轮次的文字不能确认当前结果。

Core sets `outcome_without_reply: true` only when the log confirms completion or failure without text, including standalone abandonment. Panel then measures the outcome notice. A response pending projection stays unread. Ordinary replies and direct command responses match by the run ID stored in history. Offscreen text and text from other turns cannot confirm a result.

### Config Methods

| Method | Description | Parameters |
|--------|-------------|------------|
| `config.get` | Get current config | - |
| `config.patch` | Partial update | `patch` (JSON Merge Patch) |
| `config.apply` | Full replace | `config` |
| `config.reload` | Reload from file | - |

### Event Methods

| Method | Description | Parameters |
|--------|-------------|------------|
| `events.subscribe` | Subscribe to topics | `topics` (globs, or `{topic, where}` objects), `except?` (`aleph_protocol::TopicCarveOut`) |
| `events.unsubscribe` | Remove the entries of these topics carrying exactly this carve-out | `topics`, `except?` |
| `events.list` | List subscriptions | - |

All three answer with `aleph_protocol::SubscriptionList`: `subscribed` (one pattern per entry) and `entries` (`SubscriptionEntry`: `topic`, `where`, `except`); subscribe / unsubscribe add `changed`.

### Memory Methods

`aleph memory delete <id> --desktop-ipc <endpoint>` 通过指定的桌面 IPC 建立绑定身份。不能同时指定 `--server`。仅提供 WebSocket 地址不会自动改连本机。Core 拒绝未绑定请求，对不可见和不存在的记录返回相同结果。发送后若未收到确认，请先在同一实例核对记录，CLI 不自动重试。

The explicit Desktop IPC endpoint binds the caller. It conflicts with `--server`. A WebSocket target never redirects to the local instance. Core rejects unbound requests and treats invisible and missing records alike. If the reply is lost after sending, the CLI reports an unknown outcome without retrying. Check the same instance before acting again.

| Method | Description | Parameters |
|--------|-------------|------------|
| `memory.store` | Store fact | `content`, `metadata?` |
| `memory.search` | Search facts | `query`, `limit?` |
| `memory.delete` | 删除当前主体可见的原始会话记录 / Delete a visible raw conversation record | `id`, `idempotency_key` (client) |
| `memory.stats` | Get statistics | - |
| `memory.reembed` | 校验运行中的服务商并启动重嵌入，返回任务 ID / Validate the live provider and start re-embedding, returning a task ID | `target_dim?`, `expected_provider_id?` |
| `memory.reembed.status` | 查询运行中或最新结束的任务 / Read the active or latest finished migration | `task_id?` |
| `memory.reembed.cancel` | 请求取消正在运行的指定任务 / Request cancellation of the specified active migration | `task_id?` |

迁移方法仅供管理员，通过 Web 和 Desktop IPC 共用的 v1 方法表准入。状态返回 `idle`、`not_found`、`running`（含 `cancelling` 和已知进度）或 `finished`（含 `outcome`）。省略状态查询的 ID 时优先返回运行中的任务。取消回执表示 Core 已收到取消请求，终态确认实际结果。旧客户端可继续省略取消的 ID。状态保存在当前 Gateway 进程中，内存能力重新开放后仍可查询，进程重启后重新开始。 / Migration methods are administrator-only on both v1 transports. A status read returns `idle`, `not_found`, `running` with `cancelling` and known progress, or `finished` with `outcome`. Unscoped reads prefer the active migration. A cancellation receipt acknowledges the request and the terminal outcome reports the result. Legacy clients may omit the cancellation ID. Snapshots survive Memory service reopenings within one Gateway process and reset on process restart. [Handlers / 处理器](../../src/gateway/handlers/memory/mod.rs) · [V1 allowlist / V1 准入表](../../src/gateway/server/connection/mod.rs)

### Browser Methods (CDP)

| Method | Description | Parameters |
|--------|-------------|------------|
| `browser.navigate` | Go to URL | `url` |
| `browser.click` | Click element | `selector` |
| `browser.type` | Type text | `selector`, `text` |
| `browser.screenshot` | Take screenshot | `selector?` |
| `browser.evaluate` | Run JavaScript | `script` |

### Other Methods

| Domain | Methods |
|--------|---------|
| `acp.sessions.*` | `list`, `cancel`, `shutdown` — Admin-class lifecycle control over pooled ACP client sessions; see below |
| `connect` | LAN-trust handshake (no auth; always `operator`) |
| `pairing.*` | `list`, `approve`, `reject` — **channel** sender approval (iMessage/Telegram unknown senders), not device auth |
| `interface.*` | `status`, `config` |
| `mcp.*` | `list`, `list_pending_approvals`, `respond_approval`, `cancel_approval` — persistent server CRUD is `mcp_config.*`; the eleven lifecycle / aggregation verbs (`add`…`restart`, `tools`/`resources`/`prompts`) were cut 2026-09-20 (zero clients) |
| `plugins.*` | `install`, `uninstall`, `list`, `enable`, `disable` |
| `skills.*` | `list`, `install`, `activate` |
| `runs.*` | `list`, `status`, `wait`, `queue` |
| `clarification.*` | `pending`, `resolve` — value-free shared question views and optional request/question identity guards; see below |
| `trace.*` | `by_runs`, `tool_output` — recorded loop replay and masked byte-paged tool output |
| `models.*` | `list`, `config` |
| `generation.*` | `image`, `video` |
| `cron.*` | `list`, `add`, `remove`, `run` |
| `projects.*` | rooms: `list`, `get`, `create`, `add`, `create_blank`, `rename`, `archive`, `member_*`, `bind_workspace`, `room_session`, `workspace.list/read` plus `channel.bind` / `channel.unbind` / `channel.list` |

`projects.create_blank` 支持 `require_allowed_root: true`。Core 先核对调用者的目录选择权限，再用 `fs.list_dir` 的根目录模型检查父目录及新目标，最后创建并登记项目。已有客户端省略此字段时沿用原调用约定。 / `projects.create_blank` accepts `require_allowed_root: true`. Core checks the caller's directory-selection permission, applies the `fs.list_dir` root model to the parent and new target, then creates and registers the project. Existing clients can omit the field to retain the original method behavior. [Core project handler](../../src/gateway/handlers/projects.rs)

### Clarification identity and recovery（2026-10-15）

公开形状集中在 `shared/protocol/src/clarification.rs`。注册生成 `request_id`，并原样出现在 `AskUser`、pending 与 `ClarificationEnded`；pending 还携带关联 `run_id`，客户端取消后台请求时必须使用这个 run，不得猜当前屏幕上的 run。旧帧省略新增身份字段仍可解码。

`clarification.resolve` 支持可选 `expected_request_id` 与 `expected_question_id`。Core `ClarificationManager::resolve_many_expected` 在推进问题游标的同一把写锁内检查身份；旧问题的迟到回复不会消费其替代请求。调用方必须读取 `resolved`、`stale` 和 `pending_questions`：`resolved: true` 只说明本次答案已接受，未必代表多题请求结束。传输失败、身份过期或遗漏后继帧时，应保留输入并用 `clarification.pending` 恢复公开状态。选项内部 value 仅留在 Core，不通过 pending/事件发给 TUI。

English: Registration identity is shared across event, pending snapshot and completion. Guarded resolution compares request and cursor under the same lock as mutation. An accepted answer can leave more questions; clients recover through pending snapshots and retain drafts on uncertain transport outcomes.

`trace.tool_output` 返回 `ToolOutputPage { tool_call_id, text, offset, total_bytes, truncated, source }`。offset 是实际 UTF-8 页起点，下一页用 `offset + text.len()`，不能按字符计数。`source: expired` 表示持久化原文已过期，`truncated: true` 不应触发无限加载。正文脱敏归 Gateway，客户端只消费 RPC，不读取服务器路径。

### ACP session methods (2026-11-28)

`acp.sessions.list` / `acp.sessions.cancel` / `acp.sessions.shutdown` 是 **Admin 类**方法（授权分类见 `src/gateway/method_census.rs`），实现位于 `src/gateway/handlers/acp_config.rs`。它们只控制 Aleph 侧自己拥有的 ACP 客户端会话生命周期，不改变对端 harness 的协议语义。

- `acp.sessions.list`：返回会话快照，每条含 harness、cwd、可选 session name、远端 ACP session ID、存活状态与会话状态；**可选 `load_error`** 字段只在恢复失败时出现，说明上次 `session/load` 的失败原因（此时远端 ID 仍保留，可重试同一条恢复路径）。
- `acp.sessions.cancel`：按 harness / cwd / session name 向当前子进程发送协作取消通知。此调用绕开 prompt 锁。`cancelled: true` 表示通知已发送，`cancelled: false` 表示子进程尚无远端 ID。没有活动实例时返回错误。
- `acp.sessions.shutdown`：显式关闭并清除该会话的关联记录——包括只有落盘记录、没有活进程的条目；重复调用是幂等的。harness 更新/禁用/注销同样会清除该 harness 的关联，而被拒绝的配置变更保留关联。服务停止则相反：保留可恢复 ID，并经共享启动资源排空写入者后退出。

`acp.sessions.changed` 是**重读信号**，不是数据通道：它由已提交的内存状态变更发出，客户端据此重新 `acp.sessions.list`；落盘的 `acp_sessions.json` 才是重启后恢复的来源。

English: these three methods are Admin-class and control only the ACP client sessions Aleph owns. `list` returns snapshots that carry the optional `load_error` field when a restore failed, keeping the remote ID for a retry of the same `session/load` path; `cancel` bypasses the prompt lock and returns `cancelled: true` when it sends a cooperative notification or `cancelled: false` when the child has no remote ID. It returns an error when there is no active owner. `shutdown` clears the association, including disk-only records, and is idempotent, while a server stop instead retains recoverable IDs and drains the persistence writer through the shared startup resources. `acp.sessions.changed` is a refetch signal: clients re-read `acp.sessions.list` and the persisted `acp_sessions.json` file remains the source after a restart.

---

## Event Topics

Subscribe to events using glob patterns:

| Pattern | Events |
|---------|--------|
| `stream.*` | All streaming events |
| `stream.chunk` | Text chunks |
| `stream.agent_trace` | Structured loop-originated execution trace; best-effort (a lagging drain drops frames), and since 2026-09-23 `seq`-ordered with the run's other `stream.*` frames → [TRANSCRIPT_RENDERING §7](TRANSCRIPT_RENDERING.md) |
| `stream.tool_start` | Tool execution start |
| `stream.tool_end` | Tool execution end |
| `agent.*` | Agent lifecycle events |
| `agent.started` | Run started |
| `agent.completed` | Run completed |
| `agent.error` | Run error |
| `session.*` | Session events |
| `acp.sessions.changed` | Refetch signal for ACP client session state; clients re-read `acp.sessions.list` |
| `config.*` | Configuration changes |

---

## Interfaces

**Location**: `src/gateway/interfaces/`

### Interface Trait

```rust
#[async_trait]
pub trait Interface: Send + Sync {
    fn name(&self) -> &str;

    async fn start(&self) -> Result<()>;
    async fn stop(&self) -> Result<()>;

    async fn send_message(
        &self,
        target: &InterfaceTarget,
        message: &str,
    ) -> Result<()>;

    fn is_running(&self) -> bool;
}
```

### Available Interfaces

| Interface | Feature Flag | Description |
|-----------|--------------|-------------|
| CLI | `cli` | Command-line interface |
| Telegram | `telegram` | Telegram Bot API |
| Discord | `discord` | Discord Bot |
| iMessage | always compiled | Apple iMessage — two transports: **Local** (chat.db poll + AppleScript, macOS-only) and **BlueBubbles** (REST + webhook, any OS). See `src/gateway/interfaces/imessage/`. |
| WebChat | `gateway` | Built-in web chat |

### Factory registration is what makes a channel configurable

`handlers::channel::create_channel_from_config` resolves a configured
`[channels.<id>]` entry through the factory table populated by
`src/gateway/interfaces/mod.rs::register_channel_plugins`. It returns `None` for
an unregistered type; `initialize_channels` logs the failure and continues.
**A `ChannelFactory` that is not registered in `interfaces::register_channel_plugins`
is therefore unreachable, however complete it is.**

The table landed 2026-04-05. Channels added after it registered themselves in the
same commit; the ten that predate it (Slack, Discord, Matrix, Mattermost, Signal,
IRC, Nostr, XMPP, Email, Webhook) were never back-filled and were silently
unconfigurable until 2026-07-26. `imessage` and `cli` are deliberately absent —
iMessage is constructed directly in `initialize_channels`, which `continue`s before
consulting the table, and CLI is not a configurable channel type.

New adapters must be added to `register_channel_plugins` by hand.
`the_factory_table_matches_the_configurable_channel_set` pins the current set against
regression, but it cannot enumerate `impl ChannelFactory`, so it will not catch a
*future* adapter that forgets to register — adding the name to that list is the
same manual step as the registration.

### Channel Capability / 频道 Capability

Desktop IPC 和 Gateway `/ws` 都可用 `capabilities.describe` 读取分组目录。Desktop IPC 还接通了 `channels.status` 和 `channel.send`，这两项沿用管理员授权。三项方法均未加入 Web v1 共用方法表。 / Desktop IPC and Gateway `/ws` both support grouped discovery via `capabilities.describe`. Desktop IPC also mounts the existing admin operations `channels.status` and `channel.send`. All three stay outside the shared Web v1 method list.

Operators can filter `capabilities.describe` by namespace. In `aleph/gateway` the `channels` service advertises operations, settings and pairing (contract version 1). `aleph/gateway/channel-types` lists configurable platforms, including platforms with dedicated startup paths. Both remain discoverable without instances. A type does not indicate a running transport.

操作员可按命名空间过滤 `capabilities.describe`。`aleph/gateway` 下的 `channels` 服务列出操作、设置和配对方法（契约版本 1）。`aleph/gateway/channel-types` 列出可配置平台，包含有专用启动路径的平台。零实例时两者均可发现。平台可配置不代表已启动。

Operator `capabilities.describe` matches an exact namespace. Every result includes `descriptor.namespace`, including the aggregate Channel service. Query `aleph/gateway` for the Channel service, which is present even with zero instances. Query `aleph/gateway/channels` for independently registered `ChannelInstance` Resources. Each instance reports `provider_status.channel_id`, `platform` and current `state`. The Capability ID uses a stable digest of the channel key; use the reported `channel_id` with `channels.status`, `channel.start`, `channel.stop` and `channel.send`. Core checks access at each operation. `channels.list` also reports the instance inventory. Agents use `channel_directory` for supported directory reads and `channel_message` for writes.

操作员用 `capabilities.describe` 按命名空间精确查询。所有结果都返回 `descriptor.namespace`，包括聚合频道服务。`aleph/gateway` 下的频道服务挂载后始终可发现。`aleph/gateway/channels` 下每个频道独立注册为 `ChannelInstance` Resource，并返回 `provider_status.channel_id`、`platform` 和当前 `state`。Capability ID 取自频道键的稳定摘要。调用 `channels.status`、`channel.start`、`channel.stop` 和 `channel.send` 时使用返回的 `channel_id`，Core 在各入口校验权限。`channels.list` 也提供实例目录。Agent 通过 `channel_directory` 查询支持的目录，通过 `channel_message` 执行写入。 [Core declaration](../../src/gateway/channel_registry/capability.rs) · [Architecture and ownership](ARCHITECTURE.md#channel-resource-and-ownership--channel-resource-与所有权)

[Channel 往返夹具](../../qa/channels/measure_channel_discovery.py)覆盖 0、1、16、128 个实例。[第四轮报告](../superpowers/runs/2026-12-13-zahir-replacement-write-lock.md)将真实服务器的授权、签名回调和往返延迟与进程内千行替换分开记录。 / The Channel round-trip fixture covers 0, 1, 16 and 128 instances. The fourth report separates live authorization, signed callbacks and client latency from the in-process thousand-row replacement workload.

挂载后，实例创建、启停和删除成功返回时，Core 已确认相应版本或更新版本的完整发布。操作员通过 [capabilities.describe](../../src/gateway/handlers/capabilities.rs) 查询包含实例的范围时，如遇新写入，Core 会丢弃不完整的结果并重新核对授权。发布等待共用一次 5 秒预算。发布失败、等待超时或原挂载丢失时，发现返回 `SERVICE_UNAVAILABLE`。成员查询和排除实例的范围跳过该等待。写入报错后应先核对已保存配置和当前实例，持久化可能已经完成。

Once mounted, successful instance creation, start, stop and deletion acknowledge a complete publication at or beyond the recorded revision. For operator [discovery](../../src/gateway/handlers/capabilities.rs) that includes instances, Core discards an incomplete result on a concurrent write and checks authorization again. One five-second budget covers publication waits. Failed publication, timeout or loss of the original mount returns `SERVICE_UNAVAILABLE` on discovery. Member requests and scopes excluding instances skip this wait. After a failed write, check the saved configuration and live instance before retrying because persistence may have completed.

Legacy 频道一旦开始调用适配器，取消等待的 RPC 只会结束该调用方的等待。Core 保留操作记录，直到适配器操作结束。[关停流程](../../src/gateway/channel_registry.rs) 先关闭启动和重启准入，等待已准入的操作结束，再停止各频道。关停期间仍允许停止。

Once a Legacy adapter operation begins, cancelling the waiting RPC ends the caller's wait. Core retains the reservation until the operation finishes. [Shutdown](../../src/gateway/channel_registry.rs) closes admission for starts and restarts, drains admitted drivers and then stops the channels. Stops remain available during shutdown.

### Cold declarations / 冷声明

A JSON boolean `enabled: false` (TOML `enabled = false`) leaves the declaration in
`Config`. At boot, `initialize_channels` skips vault hydration and keeps the
transport inactive, including iMessage/BlueBubbles, Feishu and Generic Webhook.
Bound instances can retain a registration with a disabled lifecycle. `channel.create` saves
before construction and returns `disabled` for cold declarations. It stages supported
credentials outside the config, then commits them together to the vault only after
config persistence succeeds. Unsupported nested credentials and vault write failures
are errors, not plaintext fallbacks. If vault commit and config rollback both fail,
the remaining declaration stays cold and contains no newly supplied credentials.
An omitted flag retains that adapter's existing default.

`channels.list` and `channels.status` report an uninstantiated disabled declaration
with no runtime capabilities. If a runtime exists under the same ID, its live
status wins, and the list summary counts the ID once. An explicitly disabled
declaration must be enabled before `channel.start` accepts it. For an enabled
config-only ID, start validates the latest config and policy, requires a factory
that returns the same ID, and publishes policy before opening ingress. The inbound router and system continuations read the
same policy projection. Send and stop still require a runtime; delete can remove
a cold declaration.

显式 `enabled = false` 的声明留在 `Config`。启动跳过 vault 凭据解析，保持传输停用，
覆盖 iMessage/BlueBubbles、飞书和 Generic Webhook。Bound 实例可保留停用的注册记录。
`channel.create` 先保存，再返回 `disabled`，
仅在配置落盘后，才将本次明确提供且受支持的凭证一次写入 vault。不支持的嵌套凭证或
vault 写入失败会报错，不回退到明文。如果 vault 提交与配置回滚都失败，留下的声明
仍处于冷态，不含新提交的凭证。省略 `enabled` 保留适配器原有默认行为。
`channels.list` / `channels.status` 显示冷声明且不声明运行能力；同 ID 有运行实例时
以实时状态为准，只计一次。显式停用的声明需要先启用才能调用 `channel.start`。
对已启用且仅有配置的 ID，启动会校验最新配置与策略、要求工厂返回同一 ID，并在开放入站前发布策略。
入站与系统续跑读取同一策略投影。发送和停止仍需运行实例，删除可只移除冷声明。

### Self-healing needs intent, not just status

`ChannelHealthMonitor` sweeps for wedged channels and restarts them in place.
Its predicate reads **two** facts, because one is not enough:

- `ChannelRegistry`'s `DesiredChannelState` — `Running` after a successful
  `start_channel` / `restart_channel`, `Stopped` after `stop_channel` or before
  any start. Only the layer that serves start/stop knows this.
- The live `ChannelStatus`, plus staleness.

`ChannelStatus::Disconnected` means three unrelated things — never started,
stopped on purpose, transport died — so a status-only predicate must either
resurrect channels the operator stopped or never rescue a dead socket. The old
predicate chose the latter (`status == Error` alone) and was consequently a
**no-op for exactly the long-lived socket channels the monitor was written
for**: `discord`, `irc` and `xmpp` all write `Disconnected` when their
connection task exits, and Discord assigned `Error` and then unconditionally
overwrote it on the next line. Registered, budgeted, tested, never fired.

The predicate is now "supposed to be running AND down AND stale", where down
covers `Error`, `Disconnected` and a hung `Connecting`. `Connected`-but-silent
is still excluded — a quiet Slack workspace is not a broken one, and Aleph has
no separate transport-liveness signal to tell them apart (openclaw restarts on
`stale-socket` only because it tracks `lastTransportActivityAt`). `Disabled` is
excluded as configuration. Mapped from openclaw's `isManagedAccount` +
`lifecycle` in `gateway/channel-health-policy.ts`.

**XMPP transport lifetime / XMPP 连接生命周期.** Reads with no new `>` still
count toward the input limit, but cannot complete a stanza, so they skip the
XML scan. When the receive loop exits for a reconnect, it releases both halves
of the old TCP connection before waiting. The input limit and reconnect schedule
are unchanged. / 未读到新的 `>` 时，数据仍计入输入上限，但不会完成 stanza，因此跳过 XML 扫描。接收循环退出并准备重连时，先释放旧 TCP 的读写两端，再等待下次尝试。输入上限和重连间隔不变。

**Adapter rule**: do not unconditionally overwrite `status` on a connection
task's exit path. That one line erases the failure the line above just
recorded, blinding both `channels.list` and the monitor.

### Addressing: channel vs conversation

Three different things get called "channel". Keep them apart when reading an error:

| Term | Type | Example | Where it comes from |
|------|------|---------|---------------------|
| **channel** — the transport | `ChannelId` | `"slack"` | `[channels.*]` config, registered into `ChannelRegistry` |
| **conversation** — the room | `ConversationId` | `"C0A1B2C3"` | opaque platform handle |
| **capability** — what this transport can do | `ChannelCapabilities` | `reactions: true` | the adapter's own `capabilities()` |

`OutboundMessage` needs a `ConversationId`, and until 2026-07-26 the only source of
one was an *inbound* message — so the agent could only ever reply where it had been
spoken to. `Channel::list_conversations(query, limit) -> ConversationPage` closes
that: it is the trait's only read, and it reads **routing metadata only** (name, id,
`is_member`), never message content. That line is deliberate — content fetched by a
*pull* would arrive with none of the access control that `inbound_router::check_permission`
(dm/group policy, pairing, allowlists) applies to *pushed* messages.

`ConversationPage` is `{ conversations, warnings }` rather than a bare `Vec` because a
roster lookup has a real **partial** outcome: an app granted `channels:read` but not
`users:read` can list every channel and no people. A bare `Vec` can only say "no match",
which would have the model report that a person does not exist when the truth is that it
was never allowed to look. Slack therefore fails the call only when **both** sweeps fail;
one failing degrades and names the reason. The same field carries page-cap truncation, so
"we stopped looking" is never mistaken for "not in the roster".

Model-facing, this is the read-only `channel_directory` tool feeding `channel_message`.
They are two tools on purpose: `ToolFacts::idempotent` is keyed on the tool **name**
(`registry_adapter::READ_ONLY_TOOLS`), so folding a lookup into non-idempotent
`channel_message` would gate it under the `Ask` exec tier — and a tier never widens,
so there would be no way back.

Slack implements it in `src/gateway/interfaces/slack/directory.rs::ConversationDirectory`
(`conversations.list` + `users.list`, cursor-paginated, 15-minute TTL cache, hard page
cap). The cap is not cosmetic: `ChannelRegistry` holds the channel's **read guard**
across the adapter call, so an unbounded sweep would block the write lock that
`stop_channel` / `restart_channel` need.

### A conversation can be bound to a project room

`projects.channel.bind` points a room at a channel group. The table keys the
binding by `(channel_id, peer_kind, peer_id)`, so the room survives an
`agent_switch` that creates a new session key for the same group. Creation
accepts `group`. Existing `thread` rows can still be listed and removed.
/ 房间按频道群组的会话键绑定，切换 Agent 生成新会话键后仍沿用绑定。新建仅接受
`group`，历史 `thread` 仍可列出和解绑。

An attributed sender on the current room roster runs under the room scope.
The memory partition, `<room_context>` roster, speaker label, and bound
workspace follow. Binding also moves existing conversation sessions into the
room so roster members can see them in `sessions.list`.

Three things a reader would otherwise have to infer:

- **The mechanism does not know which channel it is.** `conversation_of` reads
  the binding key off any `SessionKey::Group`, so a Telegram group, a Feishu
  group and a `webhook` conversation are the same case. Components are
  normalized once, at `bind_conversation`, through
  `binding::normalize_component` — and the comparison side must use the
  normalized `ChannelBinding` rather than the raw request params, which is
  enforced by `rescope_existing_transcript` taking `&ChannelBinding` and never
  seeing `ChannelBindParams` at all. A signature says "this mistake cannot be
  made without changing the signature"; a test only says it was not made.
- **`bind`/`unbind` are admin-gated; `list` is not.** The two writers sit in
  `method_admin::ADMIN_METHODS` because **their exposure runs outward**: after
  binding, a roster member speaking in the group makes the agent answer out of
  the room's shared memory, notes and workspace, and that answer is delivered
  to the whole conversation — including people the roster does not control. No
  per-caller filter can express that, which is why the decision belongs to an
  operator rather than to a room owner who may be an ordinary member. `list`
  stays open and is narrowed to the roster by `gate_project`.
- **Current roster controls room scope and delivery.** `scope_for_session`
  preserves personal scope for an attributed sender outside the roster and
  leaves an unattributed sender without an explicit stamp. Session lists and
  room-content events also check the current roster. `projects.changed` still
  reaches the affected member on removal so their client can refresh.
  / 当前名册决定入站消息能否采用房间作用域，以及房间会话和内容事件的可见性。
  移除成员时，`projects.changed` 仍会提醒对方刷新。

**The receipt is three-valued and the third value is load-bearing.** `bind`
answers `Moved` / `NothingToMove` / `Unknown`. An `Err` from the session store
must **not** fold into `NothingToMove`: that would be a confident factual claim
about a conversation whose store just failed. The bind has already committed by
the time the scan runs, so the error must not fail the RPC either — hence
`Unknown` plus a named `warn!`. An `Err` after some rows already moved is also
`Unknown`, not `Moved`, because `Moved` asserts the whole transcript is in the
room. How the scan can come back short in each backend is enumerated in
`rescope_existing_transcript`'s doc and recorded as known gap #6 in
[SECURITY.md](SECURITY.md).

The gateway-owned mapping must win over producer metadata on **every** reader's
path, not just the one you are looking at — `src/gateway/CLAUDE.md` 地雷 Q is
the full account, and it exists because the fourth of five readers re-derived
the answer from raw metadata and dropped the room at the harness spawn.
Real-machine coverage: `qa/rooms_channel_bind/run.sh`.

### Capability flags are promises

Each `ChannelCapabilities` bool claims the matching optional `Channel` method works.
An adapter that sets one **must** override that method: the default bodies now return
`ChannelError::UnsupportedFeature` naming the adapter, where they used to return
`Ok(())` and let the caller report a success that never happened. Six shipped adapters
were in exactly that state — `msteams.reactions` and `whatsapp.deletion` made
`channel_message` answer `delivered: true` for a no-op. Pinned by
`declared_but_unimplemented_optional_methods_fail_loudly` in `channel.rs`.

### Interface Configuration

```json5
{
  "interfaces": {
    "telegram": {
      "token": "BOT_TOKEN",
      "allowFrom": ["+1234567890"],
      "groups": {
        "*": { "requireMention": true }
      }
    },
    "discord": {
      "token": "BOT_TOKEN",
      "guilds": ["guild-id-1"]
    }
  }
}
```

---

## Durable Outbound Delivery Queue

**Location**: `src/gateway/delivery_queue.rs` (store + drain loop),
`src/gateway/channel_registry.rs` (enqueue-on-failure + accessors),
`src/builtin_tools/channel_outbox.rs` (operator/model surface).
**Config**: `[gateway.delivery_queue]`. **Opt-out**: no store attached ⇒
byte-identical pre-queue behaviour.

`ChannelRegistry::send` retries only `RateLimited`, in memory, for a bounded
window. Every other *definitely-not-delivered* failure — above all
`NotConnected` while a channel reconnects — used to drop the message, and
nothing survived a restart. For an assistant whose core promise is proactive
push (R5), a lost Daemon notification is a silent correctness failure.

### The three-way outcome, not two

Delivery has three endings, and the queue used to model two:

| Ending | Classifier | Action |
|---|---|---|
| Reported, definitely not delivered (`NotConnected` / `RateLimited`) | `should_enqueue` | persist, retry with backoff |
| Reported, may already be on the wire (`SendFailed` / `Internal`) | `terminal_reason` → `Ambiguous` | never retried; dead-lettered for inspection |
| **Not reported at all — the process vanished mid-send** | in-flight stamp | never retried; dead-lettered as `UnknownOutcome` |

The third row is why `mark_inflight` stamps a row *before* the send crosses the
transport boundary and `reconcile_inflight` runs once per process (from
`spawn_drain`, at the moment it wins the drainer slot). Without it, a daemon
that exits between a successful send and `mark_delivered` leaves a pending,
already-due row that the next boot replays — a duplicate. Mapped from
openclaw's `markDeliveryPlatformSendAttemptStarted` /
`needsUnknownSendReconciliation`; Aleph skips its multi-process lease because
the single-drainer invariant (`try_claim_drainer`) makes it unnecessary.

### Ordering is per conversation

`drain_once` groups a claimed batch by `(channel, conversation)`, preserves
claim order, and stops a conversation at its first non-success. Grouping alone
is not enough across ticks: the failed head backs off into the future while its
followers stay due, so the next tick would claim a follower, never see the
head, and deliver it first — permanently reordering the chat. The head's
backoff is therefore carried to the rest of its conversation
(`defer_conversation`, over an indexed `conversation_id` column backfilled at
open). Different conversations never block each other.

That covered only the *queued* half. A live `send` that succeeded while an
older message for the same conversation was still serving out a backoff arrived
first — permanently, and up to `max_backoff` early. `send` now flushes that
conversation's backlog ahead of itself (`flush_conversation`), which keeps the
return contract byte-for-byte: the caller still gets a real `SendResult` or the
exact error it would have got before. The rejected alternative was admitting
live sends into the queue, which changes what every caller observes (a queued
message has no `SendResult`) and converts a reordering bug into head-of-line
*unavailability* — one wedged record would hold up its conversation until it
dead-lettered, roughly 45 minutes at the default curve.

Three constraints make the flush safe:

| Constraint | Why |
|---|---|
| `claim_conversation` ignores `next_attempt_at` | the record a live send overtakes is precisely the one sitting in the future |
| `AttemptMode::Inline` never settles a *transient* failure (`clear_inflight` only, `attempts` / `next_attempt_at` untouched) | an opportunistic probe must not spend the backlog's retry budget — ten user messages would otherwise burn the head's ten attempts and dead-letter it far ahead of the configured curve. Ambiguous *terminal* failures are still settled: handing a possibly-on-the-wire send back for another attempt is how at-most-once dies |
| `drain_gate` serializes flush against the drain loop; `try_lock`, never blocking | both claims are unleased SELECTs — this is exactly the "a second drainer is introduced" case `claim_due` warns about. A process-local mutex suffices because the single-drainer invariant already is process-local. Standing down when the drainer holds it beats blocking a user-facing send behind a whole tick |

Bounded by `inline_flush_max` (default 8, `0` disables; deliberately not floored
at 1). A backlog deeper than the cap is flushed up to the cap and the overtake
is logged, not silently accepted.

### Dead letters carry their own replay-safety

`redrive_dead_letters` used to rest on "every dead letter is duplicate-safe by
construction", which was true only while exhausted transient retries were the
sole producer. With terminal failures and interrupted attempts also landing
there, safety is per record — and it is **two questions, not one**:

- `DeadLetterReason::replay_safe` — "can replaying this double-send?" It is the
  operator-facing duplication flag, and `PayloadTooLarge` is **safe** by it: the
  row is written by `DeliveryStore::enqueue` *before* any transport call, so
  nothing was ever attempted.
- `DeadLetterReason::redrivable` — "will redrive actually move it?" Strictly
  narrower, and projected into SQL by `redrivable_tokens()`. `PayloadTooLarge`
  is **not** redrivable: a redrive re-inserts the row without re-running the cap
  check, so it would land a record the limit rejects.

The two were one boolean until 2026-08-29, and the cost was a message that
provably never left the process being reported to the user as "the outcome of
the last attempt is unknown" — the one refusal whose remedy (raise
`max_payload_bytes`) has nothing to do with duplicates.

⚠️ `redrivable` is spelled as its **own** exhaustive `matches!`, not as
`replay_safe() && !PayloadTooLarge`. The derived form made
`every_dead_letter_reason_answers_both_questions_consistently` — whose stated job
is to check `redrivable ⇒ replay_safe` for every variant including future ones —
true by construction, so it could not go red for any input.

Redrive therefore reports **three** counters, because the operator's next action
differs for each: `moved`, `skipped_capacity` (live queue full — retry later),
`skipped_unsafe` (may already have been delivered — ask the user), and
`skipped_over_cap` (raise the cap). The `channel_outbox` tool renders all of
them; when it read only `skipped_unsafe`, `moved + skipped_capacity +
skipped_unsafe` silently stopped adding up to the number of dead letters.

Redrive also respects the live-queue bound by **moving fewer records**, never
by evicting live ones. The previous implementation moved everything then
trimmed by oldest `created_at` — and since redriven rows carry `created_at =
now`, the rows evicted were the genuinely-older *pending* deliveries.

### Bounds

- `max_queue_len` — row count, oldest-first eviction, both tables.
- `max_payload_bytes` — serialized size. `OutboundMessage` carries
  `Attachment`s that may hold inline `data: Vec<u8>`, so a row-count cap alone
  lets a few media pushes to a wedged channel grow `delivery.db` without bound.
  Over-cap payloads are dead-lettered (`PayloadTooLarge`), not silently dropped.

### A durable row must not outlive its media

Every local `Attachment.path` Aleph produces points **inside the OS temp
directory** — `media::cache` refuses to attach a local path from anywhere else
(arbitrary-file exfiltration guard) and TTS writes there too. So the one thing
this queue exists to promise, "it survives a restart", was false for any row
carrying media: a path attachment serializes to a couple of hundred bytes,
sails past `max_payload_bytes`, and replays as a message whose media is gone.
The byte cap cannot see this — it is measuring the reference, not the file.

`take_media_custody` (called from `maybe_enqueue`, the single admission
chokepoint, and only on the failure path) inlines the bytes into
`Attachment.data` — the branch every adapter already prefers over `path`.
Custody lives **in the row**, not in a spool directory: the row stays
self-contained, so eviction, dead-lettering, redrive and the byte cap keep
working unchanged and there is no second lifecycle to garbage-collect. openclaw
needs its `delivery-queue-media-spool.ts` (stage table, `.part` publishes, 24h
orphan grace, prune sweep) because it is queue-first — every message goes
through the queue, so the copy must be cheap and out of band. Aleph queues only
on failure, so it can afford the simplest shape. Do not port the spool.

Both refusals leave the attachment exactly as the caller wrote it, so a queued
row is never *less* deliverable than before: an unreadable file (already gone,
permissions) has nothing to inline, and bytes that would push the payload over
`max_payload_bytes` are better queued as a path that *might* still be there
than dead-lettered on the spot. Both are logged. The path's file name moves
into `filename` on the way in, because inline bytes carry no name of their own.

### Surfaces

- `channels.list` → `delivery_queue`: counts only (depth, due, oldest age,
  per-channel, dead-lettered, dead-lettered-replayable). Panel reads this.
- `channel_outbox` tool → `status` / `dead_letters` / `redrive`. This is the
  **only** production consumer of `recent_dead_letters` / `redrive_dead_letters`;
  the `channels.dead_letters` / `channels.redrive_dead_letters` RPCs were
  removed as orphans and must not be revived — no client ever called them, and
  the consumer that exists is the model (R8).

---

## Busy Input & Wait Lane

**Location**: `src/gateway/busy_queue/` (lane + delivery loop + config)

Exactly one run may be in flight per session (`execution_engine::SessionRunRegistry`).
A message that arrives while its session is busy is routed by the originating
channel's declared `BusyInputMode`:

| Mode | Behaviour |
|---|---|
| `Steer` (default) | Injected into the live event log; the running loop consumes it at its next turn boundary. |
| `Interrupt` | Cancels the session's run **and its delegated child runs**, then the message restarts as a fresh run via the lane. |
| `Queue` | Leaves the running task alone; the message waits in the lane. |

Anything that cannot be delivered inline joins its session's **FIFO wait lane**.
All three surfaces share the one lane — the inbound router (channels) and both
`aleph-server` RPC handlers (`agent.run`, `chat.send`, via
`busy_queue::spawn_queued_run`) call `busy_queue::register` on the arrival path
and `busy_queue::deliver_with_ticket` inside the spawned delivery task.

Invariants worth preserving:

- **Ticket is taken synchronously on the arrival path**, before the delivery task
  is spawned. Registering inside the task makes lane order follow task
  scheduling instead of arrival order.
- **The lane is a waiting room, not a run registry.** `deliver_with_ticket`
  holds its ticket across the whole `attempt()`, and `attempt()` *is* the agent
  run — so `SessionRunRegistry::try_claim` calls `busy_queue::mark_admitted` to
  withdraw the ticket the moment the run is admitted (the exact mirror of
  `release` → `notify_slot_free`). Without it the running message sits at the
  head of its own lane for the run's entire lifetime, every follow-up parks
  behind the very run it wants to change, and `Steer` / `Interrupt` — which only
  mean anything *while* a sibling runs — silently degrade to `Queue`. The same
  root cause made `/stop` count the message it was stopping among the "queued
  messages dropped" and inflated `busy_queue.total_waiting` by one per busy
  session. FIFO constrains only the messages that are still waiting.
- **Waiters do not poll.** They park on a per-session `Notify` fired by
  `SessionRunRegistry::release` (the authoritative slot-free edge),
  `mark_admitted` (the symmetric "the lane just got shorter" edge), and ticket
  departures. `busy_queue_wake_fallback_secs` is a missed-signal safety net, not
  the delivery latency.
- **`TicketGuard` is the only way in or out.** Its `Drop` is load-bearing: a
  panic while holding the front ticket would otherwise wedge the lane until
  daemon restart.
- **A stale or unknown ticket fails open** — the engine's gate is the real
  authority, so the worst case is one redundant delivery attempt.
- **Report a failure once.** `DeliveryOutcome::Executed(_)` means the run's own
  emitter already sent a `RunError`; only the never-ran outcomes are the
  caller's to report.

**待发队列 / Pending Chat follow-ups.** Panel 同时读取 `stream.run_queued` 与 `chat.history.pending`，重连后从历史重建显示。Core 在同一步骤接纳运行并移出待发条目。`queue_controls` 由真实执行引擎和已配对账号或同用户 Desktop IPC 决定。待发内容与 `owned` 标记按当前调用者投影。`queue_mode: "queue"` 等候当前运行结束。`queue_mode: "force_insert"` 在同会话验证 `interrupt_run_id`，将调用者的待发草稿与当前草稿按顺序合并，并保留其他发送者的条目。 / Panel combines `stream.run_queued` with `chat.history.pending` and restores the waiting display after reconnect. Core admits a run and removes its pending entry in the same step. `queue_controls` reflects live execution and an authorized paired account or same-user Desktop IPC. Core projects draft bodies and `owned` for the requesting account. Explicit `queue` waits for the active run to finish. `force_insert` validates the exact `interrupt_run_id` in the same session, combines the caller's pending drafts in order with its new draft and preserves other senders' entries. [队列实现 / Queue implementation](../../src/gateway/busy_queue/spawn.rs) · [会话闸门 / Session gate](../../src/gateway/execution_engine/gate.rs)

`ahead` 来自 `TicketGuard::ahead()`，计数排除已取消的条目。条目退出队列后，读出的 `0` 仍可能出现在迟到的事件里。Panel 在收到运行接纳或运行错误事件后移出对应的待发条目。 / `TicketGuard::ahead()` counts waiting entries ahead of the ticket and excludes cancelled entries. A late event may carry `0` after its ticket leaves the lane. Panel removes the matching pending item on run acceptance or a run error.

**A send folded into a running run (2026-11-26).** Under the default
`BusyInputMode::Steer`, a `chat.send` that arrives while the session already
has a run is injected into that run and never gets a run of its own
(`GateOutcome::HandledInline { joined_run_id }`,
`src/gateway/execution_engine/gate.rs`). Its returned id would otherwise see no
frame at all, so the engine emits `StreamEvent::RunJoined { run_id,
session_key, joined_run_id }` (`stream.run_joined`, topic `run.joined`) and
returns. Clients release the folded id and follow `joined_run_id` at once.
Stop targets the run that is answering, and that run's terminal frame settles
the conversation. The shared NSH transcript handler `follow_joined_run` also
keeps an early handoff outside the early-frame byte and age limits.

**Why position is self-reported by the waiter, not broadcast or polled.** The
production point is the wait loop itself: `report(ahead)` is called from
`deliver_with_ticket`, immediately before it parks — not from inside the
"not front" branch. That distinction is deliberate: a front ticket refused
for steering backpressure (`attempt()` returning `AgentBusy` at
`max_pending_steering`) is waiting too, and it is the one wait that otherwise
has no representation anywhere; reporting only from the not-front branch would
miss it. Two alternatives were rejected. The lane broadcasting positions to
every waiter would require the process-global lane table
(`static LANES: OnceLock<Mutex<HashMap<..>>>`) to hold emitters — a
responsibility that table does not have today and should not gain. The client
polling `chat.pending` would reintroduce a poll this gateway already removed
once, when Round-5 of the busy-input work converted queue visibility from
polling to event-driven delivery; bringing it back would undo that round.
`report` is `async` and awaited inline rather than a callback that spawns:
`ahead` only decreases, and spawning would abandon that ordering, letting two
rapid updates land inverted and flicker the number a user is reading.
Reporting is deduplicated — `report` fires only when `ahead` actually changes
— so an idle session that is never made to wait sees none of this: it takes
the front of its lane on the first attempt and the function returns before the
report point is ever reached.

Stopping has two granularities: `/stop` purges the whole session lane
(`busy_queue::purge`, wired only in `command_handler::handle_stop` — the
`Interrupt` mode depends on the lane to restart its own message, so
`cancel_session` must not purge), while `chat.abort` reaches a single queued
message by `run_id` (`busy_queue::cancel_queued_run`, wired in
`AgentRunManager::cancel_run` — a queued run has no `active_runs` entry, so the
engine's own cancel cannot see it).

Knobs live in `[execution]`: `busy_queue_max_per_session` (32),
`busy_queue_max_wait_secs` (1800), `busy_queue_wake_fallback_secs` (30),
`max_pending_steering` (16). Backlog is observable via
`gateway.metrics.run_concurrency` → `busy_queue`.

### A side question gets its own lane, and the arrival layers must agree

`/btw <question>` runs as an ordinary turn on a session **derived** from the
conversation it was typed in, so that it can be answered while the main run
keeps going. That promise is entirely a routing property, and routing it is not
one chokepoint — it is **one writer plus one query**, because the lane is
claimed before the engine is ever entered.

**The writer** is `execution_engine::stamp_btw`
(`execution_engine/slash_command.rs:67`) — parser-free, idempotent, and the only
thing that ever sets `btw::BTW_METADATA_KEY`. It runs at three places, all of
them *before* the busy lane: the inbound router's execute path
(`inbound_router/executor.rs:451`), inside `stamp_slash_mode`
(`slash_command.rs:98`, whose first statement it is) which the `agent.run` and
`chat.send` run-start handlers call before `busy_queue::spawn_queued_run`
(`src/bin/aleph-server/commands/start/mod.rs`; the guard
`every_run_start_handler_stamps_the_slash_mode_before_the_busy_lane` is phrased
over that file's handlers and inherits nothing outside it), and as the first
statement of `ExecutionEngine::execute` (`execution_engine/execute.rs:375`).

*Stamped after the lane gate, every `/btw` sent during a run is folded into that
run as steering text* — `steering::carries_more_than_text` reads the same key to
decide that a message must be redelivered as its own run rather than injected
into a running sibling.

**The query** is `btw::execution_session(addressed_to, metadata)`
(`gateway/btw/mod.rs:142`), deliberately a query and not a mutation, because two
layers that are not adjacent both need the answer:

- `busy_queue::register_run` (`busy_queue/mod.rs:238`) keys the lane on it, so a
  side question waits in its own lane rather than behind the very run it is
  asking about;
- `ExecutionEngine::execute`'s `redirect_to_side_session`
  (`execute.rs:98`, called at `:381`) moves the request onto the derived key
  **before `admit_run`** (`:458`), so the engine's per-session slot claim and the
  busy-input policy both see the side session.

Asking twice is free; *writing* twice would derive the side key of the side key
and land the run where neither layer named. The idempotence is
`btw::is_side_key` (`btw/mod.rs:203`), and it is load-bearing beyond the two
arrival layers: `steering::build_steering_rescue_request` re-enters `execute()`
with the metadata *and* the already-derived key cloned, so a completed side
question with an unanswered steering burst is a third ask.

Channels reach that path through an explicit claim at
`inbound_router/mod.rs:872`, placed **above** the unified slash interception and
keeping both things the turn needs — the `/btw` prefix (so `stamp_btw` fires) and
the conversation's own session key (so `execution_session` has something to
derive from). It has to be a claim rather than a fall-through because both paths
below it are wrong in their own way: the unified interception routes anything the
shared `CommandParser` resolves into the engine's slash fast path, which
dispatches on the raw `ToolRegistry` and never builds the `ScopedToolService` the
read-only ceiling lives in; and anything it does *not* resolve reaches
`try_send_unknown_command_help`, which answers "did you mean …?" and returns
without running the agent — `suggest_commands("btw", 3)` returns
`["session_new"]` today (alias `new`, edit distance 2), so the fall-through is
broken now, not latently.

`/stop` in the main conversation reaches the side question too:
`ExecutionEngine::cancel_session` (`execution_engine/engine.rs:549`) walks
`btw::side_session_of` (`:557`), which returns `None` for an already-derived key
so the walk is one level deep by construction. Full account, including the
read-only ceiling and the retirement surfaces, in
[FEATURE_LOCATOR §4.14](FEATURE_LOCATOR.md#414-btw-侧问派生的只读侧会话-side-questions--2026-08-20).

## Many clients, one thread

A session key names a **conversation**, not a viewer. Any number of clients can
be watching the same one — two Panel tabs, a Panel and the TUI, every member of
a project room, plus whatever channel or cron job started the turn. There is no
`attach` verb and deliberately none: delivery is `topic + per-connection
visibility projection`, and an attachment table would be a second source of
truth for a question `event_visibility` already answers. What that model owes
its clients instead is two things, both of which were missing until 2026-08-10
(full account in [FEATURE_LOCATOR §6.9](FEATURE_LOCATOR.md#69-多端共享一条线程--重连与崩溃后的状态重建-multi-client-thread-sharing--post-reconnect-state-rebuild)):

- **Every frame must carry enough identity to be routed by a client that did
  not start the run.** `RunAccepted` has always carried `session_key`; what was
  missing was a client using it instead of guessing "the conversation in front
  of the user". A frame that names a session no local view is showing must be
  **dropped**, never redirected.
- **A cache of that projection needs a verb that invalidates it, and that verb
  needs a caller.** `session_admits` caches the `(owner_user_id, scope_id)`
  pair per session key — fill-on-miss, process-lifetime, bounded FIFO, no TTL,
  one `Arc` shared by every connection. Caching the **pair of facts** rather
  than a per-caller verdict is deliberate (a cached verdict has nothing to
  invalidate, and P2's "removing a member takes effect immediately" would
  quietly become a lie). But exactly one verb rewrites that pair —
  `SessionStore::rescope_attribution`, the single exception to spec §10's
  scope immutability, used by `projects.channel.bind` — and until 2026-09-03
  `EventVisibilityIndex::forget_session` had **zero callers**, so after a bind
  the live frames of the newly-shared conversation were refused to every other
  member of the roster, permanently, while both halves looked implemented. The
  invalidation now runs inside the bind's rescope loop, **after** each write and
  for **every** key moved; three mutations (drop it, move it above the write,
  apply it to the first key only) each redden exactly one test, so the ordering
  and the "every key" are falsified rather than argued. The corresponding team-removal path
  was CUT rather than wired — a zero-consumer channel is cheaper to delete than
  to connect. ⚠️ Still open: nothing in source forces a future second writer of
  that pair to call it.
- **A client joining mid-turn needs a pointer to the turn in flight.**
  `chat.history` answers it: the response carries `active_run` — the run id
  currently claiming this session's slot in the `SessionRunRegistry`, or `null`.
  It rides on that response rather than a method of its own so the transcript
  and the live pointer are one snapshot, and so it inherits the visibility gate
  `handle_history` has already passed instead of opening a second one. Sourced
  through `ExecutionAdapter::active_run_for_session` (default `None`), because
  the registry is the only table that sees runs from *every* interface —
  `AgentRunManager::active_runs` holds Panel-started runs only.

**Turn-end announcements go out on both terminal arms.** `SessionUpdated` is
what every other surface re-hydrates on, and a run that failed, timed out or
was cancelled still moved the transcript (the harness appends the user message
*before* dispatch). `ExecutionEngine::announce_turn_end` is the single
derivation both arms of `execute()` call; a source-level guard pins that the
failure path is one of them.

## Session Routing

**Location**: `src/routing/session_key.rs`

### Session Key Variants

| Variant | Format | Use Case |
|---------|--------|----------|
| **Main** | `agent:main:main` | Cross-channel shared session |
| **DirectMessage** | `agent:main:peer:user123` (PerPeer) / `agent:main:telegram:dm:user123` (PerChannelPeer) | Per-user DM. PerPeer stores no channel; `agent:main:dm:user123` is only a parse alias, folded into `peer:` on startup (2026-11-26) |
| **Group** | `agent:main:discord:group:guild-id` | Group/channel chat |
| **Task** | `agent:main:cron:daily-summary` | Cron jobs, webhooks |
| **Subagent** | `subagent:agent:main:translator` | Sub-agent delegation |
| **Ephemeral** | `agent:main:ephemeral:uuid` | Temporary, no persistence |

### DM Scope Strategies

```rust
pub enum DmScope {
    Main,           // All DMs share main session
    PerPeer,        // Isolated per user (default)
    PerChannelPeer, // Isolated per channel + user
}
```

---

## Session Manager

**Location**: `src/gateway/session_manager/` (a directory, not the single
`session_manager.rs` this line used to name).

### Storage Schema

Abridged from `src/gateway/session_manager/mod.rs`; that file is the source, this is the
shape. There is no `messages TEXT` JSON column and no `session_metadata`
table — both were in this document long after they stopped existing.

```sql
CREATE TABLE sessions (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    key            TEXT UNIQUE NOT NULL,
    agent_id       TEXT NOT NULL,
    session_type   TEXT NOT NULL,
    created_at     INTEGER NOT NULL,
    last_active_at INTEGER NOT NULL,
    message_count  INTEGER DEFAULT 0,
    total_tokens   INTEGER DEFAULT 0,
    state          TEXT DEFAULT 'created',
    metadata       TEXT,      -- JSON: identity_meta, knobs, owner/scope
    label          TEXT,
    model          TEXT,
    model_provider TEXT
    -- plus auto_reset_at, input_tokens, output_tokens
);

CREATE TABLE messages (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    session_key TEXT NOT NULL,
    role        TEXT NOT NULL,
    content     TEXT NOT NULL,
    timestamp   INTEGER NOT NULL,
    metadata    TEXT,
    source_seq  INTEGER,      -- the `session_events.seq` this row came from
    FOREIGN KEY (session_key) REFERENCES sessions(key) ON DELETE CASCADE
);
```

### `messages` is a projection, not a source

The SSOT is `session_events` ([SESSION_SERVICE.md](SESSION_SERVICE.md)).
`MessageProjector` (`src/gateway/session_projector.rs`) is, since 2026-09-13,
the table's **only production writer** — pinned by
`session_projector::tests::the_projector_is_the_only_production_writer_of_the_messages_table`
— and it is asynchronous: an append lands in the log first and reaches the
transcript on a per-session drain. The two direct writers that used to bypass
the log (`AgentInstance::add_message`, the boot orphan notice) are gone (T17,
T16); rows they left carry a NULL `source_seq`, which `map_message_row`
(`src/gateway/session_manager/ops/crud.rs`) reads back as "not event-sourced,
leave it alone", keeping them out of the projection's seq-set arithmetic.

The projection is **self-healing, never lossy**. Back-pressure or a stopped
drain records the event's `seq` in `missed` (the payload is already durable in
the SSOT) and a later heal re-reads it; a heal is a **seq-set difference**
against the rows the transcript already has, so a hole *below* the newest row
is filled too — before 2026-09-02 a watermark suppressed everything at or
under `max(seq)` and those holes were permanent. `missed` is process memory,
so a crash between an append and its drain is repaired at the NEXT boot:
`ProjectionReconciler` repairs every session in the activity window
(`[resume] max_age_secs`) plus every session whose markers read as
interrupted, and the `core/projection-holes` doctor check does the unbounded
sweep for anything older. `RunMeta` is stamped onto the last assistant row
**in the run's seq range** (not by position) and bills usage once, so a replay
cannot charge a run twice.

⚠️ One consequence is recorded and unfixed: a healed row is a fresh INSERT, so
its `AUTOINCREMENT id` sorts it at the **tail** of the transcript rather than
at its `seq` position — and `id` is the authoritative transcript order
([FEATURE_LOCATOR](FEATURE_LOCATOR.md) §6.9 round-8 · 附录 D.4.38).

### Compaction

When session exceeds token threshold:

1. Extract key facts from old messages
2. Store facts in memory system
3. Replace old messages with summary
4. Update token count

---

## Security

**Network boundary + Gateway token**: the trust boundary is the network
boundary, gated by a Gateway-token login wall. The default bind is
`127.0.0.1` (loopback only); loopback is the zero-config operator and needs
no token. Set `[gateway] host = "0.0.0.0"` to open the LAN — a remote device
can then reach the socket but is **walled until it presents a valid
credential** at `connect`. Authorization is resolved by
`connect::resolve_connect_auth` in priority order: (1) loopback ⇒ operator;
(2) a valid **device token** (`aleph-dt-*`, long-lived, bound to a paired
device, SHA-256-hashed at rest); (3) a valid **bootstrap ticket**
(`aleph-bt-*`, 5-min single-use, exchanged for a fresh device token during
onboarding); (4) the legacy shared **Gateway token** (`aleph-<uuid>`,
`SharedTokenManager`, HMAC-hashed, constant-time verified). A valid
credential = full operator authority (identical to local); a missing/invalid
one is walled — the WS dispatch refuses every method but `connect`.
Revocation has three granularities, all effective immediately rather than at
the next handshake: token rotation (`gateway.token.rotate`, which also
force-closes live remote sockets), per-device revoke (`gateway.devices.revoke`,
which drops that device's live sessions to the login wall and then closes their
sockets with WS 4001 `device_revoked`), and — since 2026-09-03 —
`gateway.ticket.revoke` for a still-redeemable **bootstrap ticket**, listed by
`gateway.ticket.list` and addressed by a non-secret `ticket_id` the listing
returns instead of the code. That third one exists because rotation does not
reach it: an unredeemed ticket is not a remote yet, so "revoke all remotes"
left it fully redeemable, and minting had two faces while cancelling had none.
Client: `aleph-server pair --list` / `--revoke` (no Panel face yet). The WS
Origin check (`src/gateway/origin_policy.rs`) additionally blocks public web
pages from cross-origin-driving the local daemon. See
[SECURITY.md#auth-ux](SECURITY.md#auth-ux) for the full model.

### Connect handshake

The first frame on a `/ws` connection must be `connect`. Loopback carries no
credential (zero-config operator). A remote connection presents one of
`device_token`, `bootstrap_ticket`, or `token` (the legacy shared Gateway
token) in `connect` params; `resolve_connect_auth`
(`src/gateway/handlers/connect.rs`) stamps the resolved role (`operator` when
authorized, else `guest`) onto the connection state, and the response echoes
`role` / `authorized` / `needs_token`. A bootstrap-ticket exchange also
returns a freshly minted `device_token` the client persists for subsequent
reconnects. A rejected remote `connect` is recorded in the security audit log
(`AuditEventType::AuthFailure`, bounded by the `Auth`-scope rate limiter).

```json
{
  "method": "connect",
  "params": {
    "minProtocol": 1,
    "maxProtocol": 1,
    "client": {
      "id": "macos-app",
      "version": "1.0.0",
      "platform": "macos"
    },
    "device_token": "aleph-dt-…",
    "bootstrap_ticket": "aleph-bt-…"
  }
}
```

> Loopback clients omit the credential fields entirely. A remote client sends
> `bootstrap_ticket` on first pairing (receiving a `device_token` back), then
> `device_token` on every reconnect. `token` (the legacy shared Gateway token)
> is accepted as a fallback.
>
> `device_id` is **client-asserted** and the `devices` table is one namespace
> shared with cluster nodes, so the exchange refuses a `device_id` that already
> names a non-Panel device (and `cluster::admit_node` refuses the mirror case).
> Without that guard one ticket buys an operator token the Panel roster cannot
> see and no revoke path can reach.

---

## Hot Reload

**Location**: `src/gateway/hot_reload.rs`

Configuration changes are detected via file watcher:

```
~/.aleph/config.json modified
    │
    ▼
┌─────────────────────────────────┐
│ Debounce (500ms)                │
└─────────────────────────────────┘
    │
    ▼
┌─────────────────────────────────┐
│ Parse new config                │
│ Validate against schema         │
└─────────────────────────────────┘
    │
    ▼
┌─────────────────────────────────┐
│ Apply changes                   │
│ • Restart affected interfaces    │
│ • Update routing rules          │
│ • Emit config.changed event     │
└─────────────────────────────────┘
```

### Stage E code-loading boundary / Stage E 代码加载边界

Gateway hot reload and plugin WASM code loading are separate boundaries. Stage E proves only the existing Extension lifecycle’s bounded Extism path: cold discovery/projection does not read guest bytes or create an instance; explicit activation reads and executes a real guest; replacement rejects stale bindings and drops the exact old `LoadedWasmPlugin` after retained `Arc` holders are released. It does not make built-in Gateway channels dynamically loadable, and it does not measure Extism engine-wide JIT, OS mappings, thread shutdown or RSS reclamation.

Gateway hot reload 与 plugin WASM code loading 是两个边界。Stage E 只证明既有 Extension lifecycle 的有界 Extism 路径：cold discovery/projection 不读取 guest bytes、不创建 instance；显式激活读取并执行真实 guest；替换拒绝 stale binding，并在释放 retained `Arc` holders 后 drop 具体旧 `LoadedWasmPlugin`。它不会让内置 Gateway channel 变成动态加载，也不测量 Extism engine-wide JIT、OS mapping、线程退出或 RSS 回收。

---

## HTTP Server

**Location**: `src/gateway/server/mod.rs`

Alongside WebSocket, Gateway serves:
- Static files (WebChat UI)
- Liveness probe (`/health`) and readiness probe (`/ready`)
- Metrics endpoint (`/metrics`) — Prometheus text exposition (v0.0.4) of
  request-lifecycle counters, connection gauges, rate-limiter pressure, and a
  request-duration histogram (`aleph_gateway_request_duration_ms`, fed by the
  per-request `elapsed_ms` the metrics middleware already measures); exports
  only aggregate counts (no payloads/secrets), unauthenticated like the probes.
  Implemented in `src/gateway/server/metrics_endpoint.rs` +
  `src/gateway/middleware/latency.rs`.
- MCP server face (`POST/GET/DELETE /mcp`, Streamable HTTP) — Aleph as an MCP
  *server* for dsh / pi-mcp-adapter / Claude Code: `src/tools/registry.rs` + `src/tools/server/mod.rs`
  over the same scoped dispatch a chat turn uses, whitelist from
  `[mcp_server].expose`, loopback free / remote bearer (device or gateway
  token), the `notifications/tools/list_changed` JSON-RPC notification on plugin
  transitions. Implemented
  in `src/gateway/mcp_face/`; real-machine `qa/mcp_face/run.sh`.

Abuse protection at WS upgrade: besides the global `max_connections` cap, a
per-IP concurrent-connection cap (`gateway.max_connections_per_ip`, default 64,
`0` disables, loopback exempt) bounds slot-exhaustion — a remote peer
opening many idle sockets.

### Serving lifecycle / 监听生命周期

| 启动方式 / Startup | 省略 `gateway.network_enabled` / Unset | `true` | `false` |
| --- | --- | --- | --- |
| `aleph-server start`（旧 HTTP 壳同默认 / legacy HTTP shell default） | 网络 / Network | 网络 / Network | 启动报错，提示本地恢复 / Startup fails with local recovery instructions |
| `--desktop-ipc <socket>` 或 / or `--desktop-ipc-auto` | 双监听 / Dual | 双监听 / Dual | 私有 IPC / Private IPC |
| 原生 / Native Local（macOS、Linux） | 私有 IPC / Private IPC | 双监听 / Dual | 私有 IPC / Private IPC |
| 带私有端点的 / With a private endpoint, `--desktop-ipc-only` | 私有 IPC / Private IPC | 私有 IPC / Private IPC | 私有 IPC / Private IPC |

Core 经授权 IPC 持续提供聊天、会话与计划任务。Web、Remote、入站 Webhook、新建配对票据、CLI 网络调用及节点登记需要实际 HTTP 或 WebSocket 监听。`ChannelRegistry` 持有已有 Channel 的生命周期。原生 Local 和其他常规桌面 IPC 启动可在同一 Core 中启停 TCP/TLS。端口冲突时 IPC 仍可用。操作员可释放端口后从「设置 → 网络」用当前 revision 重试。仅网络启动按启动配置绑定，关网后可通过本机配置中的 `[gateway] network_enabled = true` 恢复。Windows Local 仍受发行门槛约束。

Core keeps chat, sessions and scheduled work available over authorized IPC. Web, Remote, inbound webhooks, new pairing tickets, network CLI calls and node enrollment require an active HTTP or WebSocket listener. `ChannelRegistry` owns existing channel lifetimes. Native Local and other normal Desktop IPC launches can start and stop TCP/TLS within the same Core. IPC stays available during a bind conflict. After freeing the port, retry in Settings → Network with the current revision. A network-only launch binds from its startup configuration. To recover it after disabling networking, set `[gateway] network_enabled = true` in local configuration. Windows Local remains subject to its release gate. [能力设置 / Capability settings](CAPABILITY_SETTINGS.md#gateway-network-access--gateway-网络接入)

原生 Local 自动生成私有端点。`status --json` 校验写入者的进程启动时间。网络监听绑定后原子发布含实际地址的 v1 发现文件，并注册 mDNS。停用时收回网络发现，改为保留同一 IPC 身份的 v2 文件。`aleph-server stop` 核验进程身份后停止实例。

Native Local allocates its private endpoint automatically. `status --json` verifies the writer's process start time. A successful network bind atomically publishes v1 discovery with the bound address and registers mDNS. Disabling networking withdraws network discovery and publishes v2 with the same IPC identity. `aleph-server stop` verifies process identity before stopping the instance.

Core 就绪与桌面 IPC 一起建立。每代网络监听单独控制新请求准入、排空和撤回。停用时停止新连接，给已接收的 HTTP 请求最多 3 秒排空，并使用 WebSocket 关闭码 1001 结束本代连接。远端发出的停用请求先收到 RPC 回执。网络切换期间 `GatewayStart`、`GatewayStop`、Cron 与 heartbeat 继续沿 Core 进程生命周期运行。

Core readiness follows Desktop IPC. Each network generation owns its admission, draining and withdrawal. Disabling ingress stops new connections, gives accepted HTTP requests up to three seconds to drain, and closes that generation's WebSockets with code 1001. A remote caller receives the disable RPC response before its connection closes. `GatewayStart`, `GatewayStop`, Cron and heartbeat follow the Core process lifecycle across network transitions.

网络监听器发送的 `gateway.network.changed` 是全局刷新通知，载荷为 `null`。Panel 收到后按当前身份重新读取设置，读取仍需操作员权限。 / The listener broadcasts `gateway.network.changed` with a `null` payload. Panel refreshes settings under the current identity. Reading those settings still requires operator access.

[Core lifecycle](../../src/gateway/server/mod.rs) · [Network listener](../../src/gateway/server/network_listener.rs) · [Live process replay](../../qa/gateway_network_live.py)

### Panel recovery / Panel 恢复

NSH Web connects through `/v1/ws` with `system.hello`. On paired origins it uses a `/v1/session` credential. Literal HTTP loopback has its own local admission. The browser transport handles `events_overflow` as a disconnect so the Panel can restore its application subscriptions and refresh its selected session from Core.

NSH Web 通过 `/v1/ws` 与 `system.hello` 建连。已配对的来源使用 `/v1/session` 凭据，明文 literal loopback 则走本地准入。浏览器传输层把 `events_overflow` 作为断线处理，Panel 可重新订阅应用事件并从 Core 刷新选中的会话。

The selected session waits for its own `stream.*` subscription acknowledgement, then reloads its current history window from Core. Epoch, selection, and window guards fence the writeback. The reload reconciles later run routes and peer messages by durable identity where available. If a terminal event crosses the history or trace read, the Panel retries once while the same connection, selection, and history window remain current. It merges the live terminal reply with durable text, trace steps, and matching local attachments. An attachment receipt belongs to the first valid persisted user seed for its run, including when that seed later leaves the active prompt. The feed is live delivery. Recovery reads current snapshots and durable history.

选中会话先等待自身的 `stream.*` 订阅确认，再从 Core 重读当前历史窗口。结果写回受连接代次、会话选择和窗口约束。重读时优先使用持久身份对账后续 run 路由和其他客户端的消息。终态事件与历史或 trace 读取交错时，若连接、会话选择和历史窗口仍有效，Panel 补读一次，并将实时终态回复与持久正文、trace 步骤及匹配的本地附件合并。附件回执归属于该 run 的首个有效持久化用户 seed，之后该 seed 退出活跃 prompt 也保留归属。事件流提供实时投递，恢复依赖当前快照和持久历史。

For a Think reply, `chat.history.source_seq` and `TextEmitted.assistant_source_seq` identify the same persisted assistant event when both values are available. The Panel uses that identity to place the replayed step in history and preserves separate steps that happen to have identical text. It keeps failed previews and errors with the failed reply and places a locally retained attachment row before the earliest matched reply for its run. Scratchpad completions carry an optional run-scoped `scratchpad_completion_seq` shared by live and persisted trace across provider retries. The Panel uses it to display one archive for the same completion and keeps distinct completions separate. Older records without correlation fields are retained independently and may show duplicates.

Think 回复成功写入持久事件后，`chat.history.source_seq` 与 `TextEmitted.assistant_source_seq` 可指向同一条 assistant 事件。Panel 据此将回放步骤放回历史中的对应位置，并保留正文相同的独立步骤。失败回复保留已收到的正文和错误，本地保留的附件行排在该 run 最早匹配的回复前。scratchpad 完成事件可携带 run 范围内的 `scratchpad_completion_seq`，实时和持久 trace 共享该序号，provider 重试也沿用同一序号空间。Panel 据此对同一次完成只显示一张归档卡，独立完成各自保留。旧记录缺少关联字段时仍独立保留，可能重复显示。

[NSH Web transport](../../interfaces/panel/web/host.js) · [Shared transcript reconciler](../../shared/ui_logic/src/transcript/chat_panel.rs) · [Session projection](../../src/gateway/session_projector.rs) · [Scratchpad trace identity](../../src/gateway/execution_engine/agent_trace_emit_sink.rs)

### `[gateway.rate_limit]` — the per-principal ceilings, from the operator's side

The rate limiter has keyed off the **principal** rather than the socket since
2026-08-21 (`rate_limit_identity()`: loopback ⇒ `127.0.0.1`, authenticated ⇒
`user:<id>`), and until 2026-09-03 every production construction site still
passed `RateLimitConfig::default()` — no config section, no setter, so an
operator could neither read the ceilings nor change them, while the defaults'
own comment recorded that those numbers had already needed changing once.

`[gateway.rate_limit]` now carries a window (`max_requests` +
`window_secs`) per scope plus `lockout_secs`. Three properties are load-bearing:

- **The numbers live in exactly one place.** The TOML schema's fields are all
  optional and its `Default` does **not** replay the table — an omitted key
  falls through to `RateLimitConfig::default()`, which stays the only statement
  of what the defaults are. Replaying them in the schema would be a second
  spelling that drifts silently.
- **`lockout_secs = 0` disables the lockout.** The runtime carries
  `Option<u64>` and TOML has no null, so without this spelling an operator could
  only lengthen auth's five-minute lockout, never remove it.
- **Restart-only, and it says so in its own doc.** The section is not
  `ConfigPatcher`-reachable. Placing it under `[policies]` would make it
  live-appliable and is the recorded alternative — a design change, not an
  extension.

Two limits carried deliberately. There is **no read face**: an operator can set
the ceilings but still cannot ask a running server what they are. And there is
**no separate webhook-auth window**: the former webhook-auth scope never had a
producer — the webhook receiver authenticates by HMAC signature and never
classified its attempts into a rate-limit scope — so it was removed instead of
being left as a second spelling of `auth`. `[gateway.rate_limit.auth]` is the
handshake window (`connect`: 10 attempts/min, 5-minute lockout), enforced per
client IP by the WebSocket dispatch loop; the shared-bucket layer keeps the
handshake in the lockout-free default bucket so one token-guessing client
cannot lock every remote Panel out of the handshake.

### Reverse proxies (opt-in `X-Forwarded-For` resolution)

The IP-keyed abuse protections (per-IP connection cap, rate limiter, `Auth`-scope
lockout) key off the **raw socket peer address** by default. `X-Forwarded-For`
honoring is opt-in via `[gateway.trusted_proxy] enabled = true` and the
companion `trusted_ips` allowlist in `src/gateway/trusted_proxy.rs`.

**Operators must NEVER include `127.0.0.1` / `::1` in `trusted_ips`.** The
loopback check is the zero-config-operator grant, and an XFF forwarded from
a loopback peer must not be allowed to satisfy it — a malicious client on
the loopback interface would otherwise be indistinguishable from the
operator. When `enabled = false` (the default) the resolver is a no-op and
every per-IP check sees the raw peer.

**Two identities, and they answer different questions.** `ResolvedClient`
carries `ip` *and* `local`:

- `ip` is the **bucketing / audit** identity: which per-IP bucket a connection
  belongs to for the connection cap, the rate limiter and the security audit
  log.
- `local` is the **authority** bit — `peer.is_loopback() && !via a trusted proxy
  hop` — and it is what every privilege decision reads: the insecure-transport
  gate, the per-IP exemption, `ChannelClass`, `SurfaceKind`, the three
  connect-auth call sites, the rotation kick, and `ConnectionState::new`'s
  initial `caller_role`.

⚠️ Until 2026-08-29 there was only `ip`, and `resolve_client` fell back to the
peer address when `X-Forwarded-For` was **absent**. In the deployment this
section documents — Aleph on `127.0.0.1`, a same-host proxy, `trusted_ips`
defaulting to loopback — that fallback address *is* loopback. A reverse-proxy
config that simply omits `proxy_set_header X-Forwarded-For` (nginx does not add
it unless told to) therefore handed **every internet client, presenting no
credential at all**, the zero-config operator grant. `local` is a parameter
everywhere it is consumed rather than a predicate each site re-derives, so a
consumer that forgets it is a compile error; the tenth consumer,
`ConnectionState::new`, was missed by the first pass precisely because it
re-derived instead of reading.

The trade-off: when the gateway is fronted by a reverse proxy, every client
collapses to the proxy's socket address, so the per-IP protections bound the
*proxy* rather than individual clients. Terminate client-identity trust
upstream (the proxy) if you need per-client limits, and treat the Gateway
token as the transport auth.

### Gateway 凭据授权 / Gateway credential authorization

`aleph/gateway/authorization` 是 Core 发布的 Capability。操作者通过 `capabilities.describe` 查找兼容 RPC。目录公开方法名和契约版本。`gateway.token.current` 与 `gateway.token.rotate` 的授权回执沿用旧版 Token 字段。`gateway:network` 管理 TCP/TLS 准入和发现，凭据与浏览器会话的生命周期由 Core 授权服务持有。

`aleph/gateway/authorization` is a Core Capability. Operators discover its compatibility RPCs through `capabilities.describe`. The catalog exposes method names and the contract version. Authorized responses from `gateway.token.current` and `gateway.token.rotate` retain the legacy token field. `gateway:network` manages TCP/TLS ingress and discovery. Core authorization owns Gateway credentials and browser sessions.

| 入口 / Entry point | 凭据与身份 / Credentials and identity | 失效与回执 / Invalidation and receipt |
|---|---|---|
| `/ws` → `connect` | Literal loopback 沿用本机放行。远程可提交设备 Token、bootstrap 票据或旧共享 Token，显式无效设备凭据沿用拒绝规则。Core 在握手完成前复验设备和共享凭据。 / Literal loopback retains its local grant. Remote peers present a device token, bootstrap ticket or legacy shared token. Explicit invalid device credentials retain their denial semantics. Core rechecks device and shared credentials before stamping the handshake. | 设备撤销和用户停用撤回已绑定身份。共享 Token 轮换撤回远端共享资格，并触发现有 Panel 设备批量撤销。 / Revocation and user deactivation withdraw bound device grants. Shared-token rotation withdraws remote shared grants and revokes paired Panel devices. |
| `/v1/session` → `/v1/ws` | TLS 上兑换票据或设备凭据，取得绑定来源、设备和用户的 `Secure`、`HttpOnly`、`SameSite=Strict` Cookie。Remote Panel 浏览器和 iOS `WKWebView` 使用此入口。 / Exchange a ticket or device credential over TLS for a `Secure`, `HttpOnly`, `SameSite=Strict` Cookie scoped to origin, device and user. The Remote Panel browser and iOS `WKWebView` use this path. | Cookie 可在同一 Core 的网络重绑后接续。重连重新检查设备、用户和角色。失效凭据返回 401。 / A Cookie can reconnect after a network rebind on the same Core. Reconnect checks current device, user and role. Invalid credentials receive 401. |
| `gateway.{ticket,devices,token}.*` | 兼容操作者 RPC 复用凭据和设备存储。签发票据读取实际监听地址，配对 URL 继续按可达接口投影。 / Compatible operator RPCs use the same credential and device stores. Ticket issuance reads the live listener address and projects URLs for reachable interfaces. | IPC 可以离线查询和撤销。轮换报告撤销失败，并保留幂等回执以便请求方重试。 / IPC supports offline listing and revocation. Rotation reports revocation failures and keeps the idempotent receipt for retries. |
| `/tabs/*`、附件和 `/mcp` / Panel assets, attachments and `/mcp` | 各 HTTP 路由解析 Bearer，再用 Core 权威检查设备或共享凭据。路由执行自己的来源、传输、资源和方法权限。 / HTTP routes parse Bearer credentials and use Core to check device or shared credentials. Each route enforces its own origin, transport, resource and method gates. | 后续 HTTP 请求重新校验凭据。 / Later HTTP requests revalidate credentials. |
| Desktop IPC | OS 对端身份映射本机所有者，Core 方法表执行 ACL。 / OS peer identity maps to the local owner and the Core method table enforces its ACL. | 网络关闭和 Gateway Token 轮换后，已建立的私有 IPC 仍可使用。 / Established private IPC remains available after network disable and Gateway-token rotation. |
| 下载能力、入站 Webhook、Cluster / Scoped downloads, incoming Webhooks and Cluster | 下载能力使用会话或 Canvas 范围，入站 Webhook 由 provider 验签，Cluster 使用节点注册和设备记录。 / Download capabilities have session or Canvas scope, incoming Webhooks use provider signature checks, and Cluster uses node enrollment and device records. | 每种专用凭据沿自己的授权和撤销路径处理。 / Each dedicated credential follows its own authorization and revocation contract. |

Classic `/ws` 在 literal loopback 拒绝显式无效设备凭据。在 LAN 或 Remote 上，若同时提供仍有效的旧共享 Token，兼容握手可以使用共享 Token 授权。`/v1/session` 按请求中选择的凭据类型兑换，失效时返回 401。离线 `aleph-server pair` 通过 Core 授权服务操作同一安全存储。启动时的共享 Token 初始化与只读 `bootstrap-token` 使用 Gateway 的 `SharedTokenManager`，供本机进程读取兼容值。

Classic `/ws` refuses explicitly invalid device credentials on literal loopback. On LAN or Remote, a simultaneously presented valid legacy shared token can still authorize the compatibility handshake. `/v1/session` exchanges the selected credential type and returns 401 when it is invalid. Offline `aleph-server pair` uses the Core authorization service and the same security store. Shared-token startup provisioning and the read-only `bootstrap-token` command use Gateway's `SharedTokenManager` for local access to the compatibility value.

### 方法权限 / Method-level authorization

远端连接通过 `connect` 建立连接身份，Core 按设备绑定用户的当前角色执行方法权限。共享 Token 获取旧版操作者权限。Channel 工具调用还经过 `ScopedToolService` 使用的 `src/gateway/method_authz.rs` 分类器，按该 Channel 的角色限制配置类工具。

Remote connections establish identity through `connect`. Core authorizes methods using the current role of the device-bound user. Shared-token connections retain the legacy operator grant. Channel tool dispatch also uses the classifier in `src/gateway/method_authz.rs` through `ScopedToolService` to enforce that channel's role against configuration tools.

### Distributed-trace correlation

Each JSON-RPC request resolves a [W3C `traceparent`](https://www.w3.org/TR/trace-context/):
an inbound `params.traceparent` is honoured (its trace id adopted), otherwise a
fresh 128-bit root trace is minted. The dispatch chokepoint opens a `tracing`
span carrying `trace_id`/`span_id`, and the response echoes a `traceparent`
naming the server's span as the parent so a multi-hop call graph stitches
together. This is a lightweight propagation layer (`src/gateway/trace_context.rs`),
**not** an OpenTelemetry integration — the OTel SDK would violate core
minimalism (R3) for what is, given Aleph's own trace persistence and `tracing`
logging, a correlation feature.

> Note: the JSON-RPC middleware chain is built once at server construction and
> cloned per connection. Building it per-connection previously reinstalled the
> global request-state registry on every connect, zeroing the `/metrics`
> request-lifecycle counters and undercounting in-flight requests.

### Channel webhook ingestion / 通道 Webhook 入站

Production Generic Webhook uses configured instance IDs in the Bound Channel path. Start mounts the admitted generation on the shared Core listener. Core checks the request HMAC and rechecks admission when the parsed message returns from the private provider. Stop or delete unmounts first, drains admitted work and confirms child exit. Admin sends, agent replies and proactive deliveries use the same generation fence. If a callback may have reached its destination, the Gateway reports `error.data.delivery_outcome = "indeterminate"`. Historical queue rows addressed only by channel ID are ineligible for Bound delivery.

生产 Generic Webhook 使用配置中的实例 ID，走 Bound Channel 路径。启动成功后，共享 Core listener 挂载已准入的 generation。Core 验证请求 HMAC，收到 Provider 解析结果后再次校验准入。停止或删除先卸载路由，再排空已准入工作并确认子进程退出。管理员发送、Agent 回复和主动送达共用 generation 边界。回调可能已经到达时，Gateway 返回 `error.data.delivery_outcome = "indeterminate"`。仅以 channel ID 寻址的历史队列行无法向 Bound 实例派发。

The shared mount table also serves existing adapters that provide their own in-process webhooks. / 共享挂载表也服务提供进程内 webhook 的既有 adapter。

Channels that receive over HTTP POST (`generic webhook`, and future ones)
return a handler from `Channel::webhook_handler()`. `build_router()` registers
**one constant route** — `POST /webhook/{*rest}` — whose state is the shared
`WebhookMountTable`. `ChannelRegistry` owns that table and is its only writer.

- **Mounting follows the registry, not boot.** `start_channel` /
  `restart_channel` mount; `stop_channel` / `unregister` / `register` /
  `create_channel` unmount. So `channel.stop` and `channel.delete` really do
  remove the endpoint (404, not 503), and a channel created at runtime is
  reachable without restarting the daemon. The earlier version built the route
  table once at boot: `stop` returned `"stopped"` while the endpoint kept
  answering 200 and driving agent runs, because the route held its own
  `Arc<Handler>` clone. The forwarder never exiting has a separate,
  mount-independent cause: the forwarder task captures a `channel_arc` clone
  by move and holds it for its entire — infinite — lifetime
  (`channel_registry.rs` `start_message_forwarder`). That keeps the channel
  instance alive, which keeps `ChannelState`'s original `Sender` alive, so
  `RecvError::Closed` is structurally unreachable for any started channel,
  whether or not a mount exists.
- **⚠️ `restart_channel` does not go through `stop_channel`/`start_channel`.**
  It calls `channel.stop()` + `channel.start()` directly, so it carries its own
  mount refresh. A hook set that only covers start/stop leaves the pre-restart
  handler clone in the table forever.
- **`path` must be under `/webhook/`**, enforced by
  `WebhookChannelConfig::validate()` and again by `WebhookMountTable::mount()`
  (one predicate, `is_mountable_path`). Because operator-writable paths never
  enter axum's route table, a bad path can no longer panic `Router::merge` at
  boot, and can no longer shadow a Panel SPA path (`path = "/settings"` used to
  turn `GET /settings` into 405). `RESERVED_ROUTE_PREFIXES` existed only to
  guard that boot panic and was withdrawn with it.
- **⚠️ matchit does not panic on `/webhook/foo` next to `/webhook/{*rest}`** —
  the more specific static route just wins. A future gateway route under this
  prefix would therefore *silently* steal a channel's webhook path. The guard
  is a source scan in `server/mod.rs`'s own tests
  (`build_router_registers_no_second_route_under_the_webhook_prefix`); axum
  cannot be asked what is in its route table.
- **Two channels, one path** → the lower `channel_id` keeps the route, warned
  with both ids. Deterministic on purpose: `start_all` iterates a HashMap, so
  arrival order would make route ownership a per-boot coin flip. The loser is
  only warned — it still reports `Connected` in `channels.list` while being
  deaf, and the `channel.start` RPC still answers `{"status":"started"}`:
  `mount()`'s refusal `bool` is discarded at both call sites, so the operator
  sees the `warn!` naming both ids but the RPC caller is told nothing. For
  that one case this is a small step backwards from the deleted
  `"restart_required"` receipt. Recorded limit, not a fix — threading the
  refusal into the receipt changes an RPC response shape and needs its own
  round.
- **One port.** Webhook traffic rides the gateway's own listener, so it
  inherits `[gateway] host`, TLS, and `SecurityHeadersLayer`. `WebhookReceiver`
  deliberately owns no listener — the version that bound `0.0.0.0` itself would
  have opened a LAN surface regardless of the configured host.
- **Auth is per-handler HMAC**, not the login wall — an external platform
  cannot present a device token. Same posture as `/health`, `/metrics`, `/a2a`:
  no transport-level auth, no rate limiter (that lives in `MiddlewareChain`,
  on the JSON-RPC/WS path only). The signature also binds no timestamp or
  nonce (unlike Stripe/GitHub's `t=…,v1=…`), so replay protection is
  incidental — it comes only from inbound dedup at
  `src/gateway/inbound_router/dedup.rs`, whose window is **5 minutes**; a
  captured signed request replayed after that re-triggers an agent run. This
  is posture, not a known gap requiring action.
- **Check order is deliberate**: lookup → 404, signature → 403, channel status
  → 503, then parse and forward. Signature comes *before* status so an
  unauthenticated caller learns only whether a mount exists at that path,
  never the mounted channel's status.
  The status check is depth only, for a channel that moved itself to
  `Error`/`Connecting` without any RPC; `try_read` fails **open** on
  contention, because a momentary write-lock holder is not evidence the
  channel is down.
- ⚠️ The sink is the channel's **own** `ChannelState::sender()`, not the
  registry's. Going direct to the registry bypasses
  `start_message_forwarder`, the only place inbound traffic stamps
  `health.record_event()` — the channel would receive while health monitoring
  reported it dead.

---

### MCP 面（`src/gateway/mcp_face/`，2026-09-20）

Aleph 对外**是一个 MCP server**：dsh 一行 `cordis.yml`、pi 一行 `pi-mcp-adapter` 配置、Claude Code 一行
`.mcp.json`（`type: http`）都能挂上，零专属代码。**客户端侧的接法只写一份**：`packages/pi-aleph/README.md`——
一个 JS-free 的 pi 包（`package.json#pi = { skills, mcp }` + `mcp.json` + `(removed or relocated; skills are now under ~/.aleph/skills/)`），README 同时给出
pi（经 pi-mcp-adapter）、Claude Code `.mcp.json`（`type: http`）与 dsh `cordis.yml` 的三行配置；本节不抄那三行。设计母本：spec
`docs/superpowers/specs/2026-09-20-plugin-scope-and-cc-compat-design.md` §3.7。它是一张**接口脸**（R4：
纯 I/O），把 `src/tools/server/mod.rs` 翻成 Aleph 自己的工具调用路径；**wire 类型复用 `src/mcp/{jsonrpc,protocol,types}.rs`，
信封复用网关自己的 `protocol::JsonRpc{Request,Response}`（客户端侧的 `src/mcp/jsonrpc.rs` 的 id 是 `u64`，回不了字符串 id），不复制**（CLAUDE.md 禁用清单 2026-09-20 那一行）。

| 项 | 决定 |
|---|---|
| 传输 | **只做 Streamable HTTP**，挂网关已有 HTTP 监听的 `/mcp`：`POST /mcp`（JSON-RPC，一请求一响应；通知 → `202`）+ `GET /mcp`（SSE 通知流）+ `DELETE /mcp`（结束 session）+ `Mcp-Session-Id` 头。**stdio 刻意不做**——宿主 spawn 第二个 `aleph-server` 会撞单例 flock（PROCESS_MANAGEMENT.md）；legacy SSE 传输 dsh 不支持 |
| 协议版本 | 协商：客户端提出的版本在支持集内则接受，否则回**最新**（`2025-11-25`）由客户端决定。支持集 `SUPPORTED_PROTOCOL_VERSIONS = ["2025-11-25", "2025-06-18", "2025-03-26"]`（最老的一个就是客户端栈自己的 `MCP_LEGACY_PROTOCOL_VERSION`；pi-mcp-adapter 默认 `2025-03-26`）。`src/mcp/modern/` 的 `2026-07-28` 是**无握手、无 session** 的方言（`server/discover` + 每请求 `_meta`），这一面**不说它**——`server/discover` 答 `-32601`，adapter 的 `auto` 探测会退回 `initialize` |
| 能力 | 只宣告 `tools: { listChanged: true }` + 短 `instructions`；prompts / resources / sampling / elicitation / roots / tasks **不做**（YAGNI） |
| 认证与护栏 | **复用 `connect` 那一份**（上文「Connect handshake」），逐请求判：loopback 免凭据；远程须 `Authorization: Bearer <token>`（device token / 共享 token），dsh 与 adapter 都是静态 `headers`——无凭据或坏凭据 → **401**（`WWW-Authenticate: Bearer realm="aleph"`）。`/ws` 的三道护栏原样复用：明文远程且未放行 → **426**；Origin 不允许 → **403**；`local` 位来自 `trusted_proxy::resolve_client`，**不是** `ip.is_loopback()`。远程 `POST /mcp` 另有一个私有限流桶：`MCP_REMOTE_POSTS_PER_MINUTE = 120`，超出 → **429** + `Retry-After`，loopback 免（形状同 artifact 路由的桶） |
| 暴露 | `[mcp_server] enabled = true / expose = ["…"]`（`McpServerConfig`）。`expose` 是白名单，**默认集合＝按谓词从工具目录挑出的无副作用工具，再按名字减去 `DEFAULT_EXPOSE_EXCLUDES`**（`tool_usage` / `config_audit` / `node_list` / `user_profile`，每条带理由）——结果是 **36 个名字**，由 P6.1 的逐名测试钉住（数字带谓词：`3ddc1f2e7` 的工具目录；目录变了先红的是那条测试，不是这句）；`bash` / 文件写 / 浏览器须显式加入。启动时校验 `expose ⊆ 工具目录`（守卫 G5：写一个不存在的工具名 → 红 + boot warn）。**`expose` 改动即时生效**（`mcp_server.expose` 在 `LIVE_SUBSECTIONS` 里，面上一份 `ArcSwap<BTreeSet<String>>`），重跑 G5 校验后唤醒已连接的 SSE 订阅，按各自授权目录判定是否通知 / revalidation wakes active SSE subscriptions to compare their authorized catalogs；**`enabled` 仍是 `Restart`**——开关这张脸要重启 |
| 会话 / principal | 每个 MCP session ↔ 一个 Aleph 会话；principal `McpClient { client_name }`（来自 `initialize.clientInfo.name`）。调用走**同一条** scoped dispatch（审批门 + spend ledger + hooks）——不是第二条执行路径 |
| 审批 | 「有没有 operator 能答」是**连接表**上的事实：`McpFace` 每次调用问 `OperatorPresence` 探针（`GatewayServer::operator_presence_probe()`），派发时 `unattended = !present`——无 operator 界面时 confirm 门**立刻** fail-closed，结果 `isError: true`，文本末尾附 `MCP_APPROVAL_HINT`（告诉对端模型卡本会去哪、怎么开）。⚠️ 这一步**不是** `OperatorApprovalRequester` 的「零订阅者即拒绝」——boot 给事件总线挂了内部消费者，那条臂在真服务器上**永远不触发**（FL 附录 D.0.199）。**有 operator 在线时**：卡按现有审批流升起，**没有死线**（2026-08-28 裁定），MCP 客户端那边等的是它自己的超时（dsh 60 s / adapter 30 s）；客户端放弃后卡**仍挂在 Panel 上**——用户裁定接受这个形状（U-d），「handler future 掉落时收回卡」记为 follow-up，未建 |
| 错误形状 | 工具执行错误 → `isError: true` 的结果（**不是**协议错误）；不在 `expose` → tool not found；body 不是 JSON-RPC → 400 + JSON-RPC error body；非 `initialize` 请求缺 session 头 → 400；未知 / 过期 session → 404 |
| 通知 / Notifications | `ExtensionManager` 更新插件运行时视图后推进工具可见性 revision。SSE 在读取初始目录前订阅该 revision、canonical Tool 发布和 `expose` 变更。每次唤醒后被动读取同一调用者与会话的授权目录，目录变化才发送一条 `notifications/tools/list_changed`。多个信号指向同一目录时只通知一次。会话结束或事件流被替换时取消订阅。 / `ExtensionManager` advances its tool visibility revision after updating the plugin runtime view. SSE subscribes to that revision, canonical Tool publications, and `expose` changes before taking its initial snapshot. Each wake passively compares the authorized catalog for the same caller and session and emits one `notifications/tools/list_changed` for a changed catalog. Signals that resolve to the same catalog produce a single notification. Ending the session or replacing its event stream cancels the subscription. [插件发布来源 / Plugin publication](../../src/extension/mod.rs) · [SSE catalog](../../src/gateway/mcp_face/mod.rs) |
| 名字 | Aleph 工具名已是 `[a-z0-9_]`，满足 dsh 的 64 字符规则（dsh 侧展示为 `mcp__<server>__<tool>`）；P6 逐名验证无超长名 |

**有 operator 在线时的审批卡是「挂着的」，这是接受下来的形状（用户裁定 2026-09-20，U-d）。** 一个需要确认的
`src/tools/server/mod.rs` 在 Panel 上升起一张没有死线的卡（2026-08-28 裁定：审批不超时）；MCP 客户端那边等的是**它自己的**超时
（dsh 60 s、pi-mcp-adapter 30 s），到点后客户端把这次调用当失败，而卡**仍挂在 Panel 上**——operator 点批准时，那个
`src/tools/server/mod.rs` 的 handler future 早已被丢弃，批准落在一个没有人在等的动作上。两种后果都比它们的替代品便宜：立刻拒绝
会把每一个 attended 调用变成 unattended（那正是 `deny` 阶段要证的另一臂），给卡加死线会推翻 08-28 的裁定。
「handler future 掉落时收回卡」记为 follow-up，未建；在那之前，Panel 上一张来自 `McpClient` 的旧卡读作
「对端已经放弃了」，不是「还在等」。

真机：`qa/mcp_face/run.sh {handshake,tools,auth,list_changed,deny}`——每阶段证明什么见
[`qa/README.md`](../../qa/README.md)。



### Feishu provider / 飞书 Provider

`ChannelRegistry` 将 Feishu 注册为 Bound `Channel` 实例。停用时通过原有设置接口和 `channels.status` 查询配置和状态。启用后，Core 校验制品清单、目标平台与摘要，并启动独立 Provider。Webhook 沿用配置的监听地址和路径，由子进程验签、解密并接收事件。WebSocket 使用平台二进制协议。普通回复、附件上传与 CardKit 流式更新由该子进程执行。 [Gateway adapter](../../src/gateway/interfaces/feishu/bound.rs) · [IPC](../../crates/aleph-feishu-provider-ipc/src/lib.rs) · [Provider](../../crates/aleph-feishu-provider/src/main.rs)

`ChannelRegistry` registers Feishu as a Bound `Channel` instance. Its configuration and status remain readable through the existing settings and `channels.status` when stopped. On enablement, Core verifies the manifest, target, and digest before starting the companion. The companion binds the configured Webhook address and path, verifies and decrypts incoming callbacks, or connects using the platform's binary WebSocket protocol. It also owns ordinary replies, attachment uploads, and CardKit streaming. [Gateway adapter](../../src/gateway/interfaces/feishu/bound.rs) · [IPC](../../crates/aleph-feishu-provider-ipc/src/lib.rs) · [Provider](../../crates/aleph-feishu-provider/src/main.rs)

Core 在确认入站事件前完成授权并写入有界 Router 队列。回执为缓冲事件和运行中的回复保留原始代次。兼容的同账号替换可继续已接纳的 Core 工作；平台回复仍绑定原代次。停用、撤权和不兼容配置收紧准入，停止流程回收旧进程及监听。普通消息只有在确认未发送且目的地证明仍有效时才可重试。旧队列中的未证实目的地和可能已发生的写入可在 `channel_outbox.dead_letters` 查看。卡片结算分别记录正文和清理结果。`channels.status` 的 `provider_activation` 随当前配置与 Provider 代次报告 `incumbent_retained`（保留原实例）、`fallback_active`（已就绪的回退实例）或 `failed`，并给出失败阶段、原因及可验证制品。 [Ingress](../../src/gateway/channel_registry/binding/ingress.rs) · [Delivery](../../src/gateway/delivery_queue.rs) · [CardKit](../../crates/aleph-feishu-provider/src/card_stream.rs)

Core authorizes and enqueues inbound events in the bounded Router inbox before acknowledgment. The receipt preserves the original generation for buffered events and replies. Compatible same-account replacements can continue admitted Core work, with Feishu replies fenced to their original generation. Disablement, withdrawal, and incompatible intent restrict admission. Stop reclaims the old process and listener. Ordinary delivery may retry when the effect is definitely unsent and the destination authority is current. Inspect unproved legacy destinations and possible effects through `channel_outbox.dead_letters`. Card settlement reports text and cleanup separately. `channels.status` ties `provider_activation` to current saved intent and provider generation. It reports `incumbent_retained`, `fallback_active`, or `failed`, with the failure phase, reason, and any verified artifact identity. [Ingress](../../src/gateway/channel_registry/binding/ingress.rs) · [Delivery](../../src/gateway/delivery_queue.rs) · [CardKit](../../crates/aleph-feishu-provider/src/card_stream.rs)

### Source-owned Bound lifecycle evidence / Source-owned Bound 生命周期证据（Stage B，2026-10-27）

The bounded Stage B slice uses `ChannelRegistry` as the sole Gateway association and publication authority for source-private Generic Webhook/loopback Bound channels. Retirement, replacement, and unregister install an entry-local fence, perform real drain/stop/forwarder/task cleanup outside the source gate, then perform one checked publication or removal commit. Old completion is validated against the original source, ownership binding, provider generation, and original entry/ticket before it can be accepted; retirement makes it `DiscardedStale`.

受限 Stage B 切片使用 `ChannelRegistry` 作为 source-private Generic Webhook/loopback Bound channel 唯一的 Gateway association 与 publication authority。retirement、replacement 和 unregister 先安装 entry-local fence，在 source gate 外执行真实 drain/stop/forwarder/task cleanup，再以一次 checked publication 或 removal commit 完成。旧 completion 必须依次通过 original source、ownership binding、provider generation、original entry/ticket 校验；retirement 后结果为 `DiscardedStale`。

This evidence covers the test composition only. It does not establish production Bound mount or ingress, Feishu/R2 integration, Zahir routing, all-channel compatibility, crash recovery, durable replay, or external exactly-once effects. See the bilingual run record at [`docs/superpowers/runs/2026-10-27-gateway-bound-retirement-run.md`](../superpowers/runs/2026-10-27-gateway-bound-retirement-run.md).

该证据仅覆盖测试组合，不代表 production Bound mount/ingress、Feishu/R2 integration、Zahir routing、全通道 compatibility、crash recovery、durable replay 或 external exactly-once effects 已完成。详见双语 run record：[`docs/superpowers/runs/2026-10-27-gateway-bound-retirement-run.md`](../superpowers/runs/2026-10-27-gateway-bound-retirement-run.md)。

### Runtime Capability reads / 运行时能力读取

Panel advertises Teams when both `teams.list` and `teams.list_tasks` have real handlers. Both RPC names stay dispatchable, including through their existing fallback when a store is absent. The Tool subscription and projection cut use the Tool registry's own captured revision. Special invalidation and Memory Resource changes continue on their respective paths. `capabilities.describe` returns mounted, visible Special descriptors and schemas from one registry capture with that capture's cursor. The read keeps the facade's owner and scope checks.

`teams.list` 和 `teams.list_tasks` 均挂载真实处理器后，Panel 才宣告 Teams 可用。两个 RPC 名称都可分派，缺少存储时仍提供原有占位响应。Tool 订阅与投影使用 Tool registry 自身捕获的 revision。Special 失效和 Memory Resource 变更沿各自既有路径处理。`capabilities.describe` 从同一份捕获返回已挂载且可见的 Special 描述和 schema，并返回该捕获对应的 cursor。读取沿用 facade 的 owner 和 scope 判据。

[RPC registration](../../src/gateway/handlers/mod.rs) · [Discovery handler](../../src/gateway/handlers/capabilities.rs) · [Capability facade](../../src/capability/zahir_facade.rs) · [Tool projection host](../../src/capability/projection_host.rs)

### Dashboard diagnostics / 仪表盘诊断

Desktop IPC 与 Web 的 Protocol v1 方法表向 operator 开放 `trace.list` 和 `trace.get`。`trace.list` 返回全实例持久追踪摘要，包含任务 ID、最近事件时间、步骤数及可用的 Prompt 预览。请求后续页时，将响应的 `next_cursor`（`last_timestamp`、`task_id`）原样传入 `before`。`trace.get` 按 `task_id` 读取回放。Core 对两种方法执行 operator 授权，并在读取包含调用者凭普通资源权限无法访问的内容时记录 `ScopedContentRead`（审计库中的 `scoped_content_read`）。实时 `stream.agent_trace` 按事件接收者权限投影。 / The shared Desktop IPC and Web Protocol v1 table exposes `trace.list` and `trace.get` to operators. The instance-wide persisted directory returns the task ID, latest event time, step count and available prompt preview. To request the next page, pass the response's `next_cursor` (`last_timestamp`, `task_id`) unchanged as `before`. `trace.get` reads replay by `task_id`. Core checks the operator role and records `ScopedContentRead` (`scoped_content_read` in the audit database) when the response includes content outside the caller's ordinary resource visibility. Live `stream.agent_trace` uses recipient-specific event admission.

子代理目录依照 `subagent.tree` 的 Core 投影显示获准节点。`run.subagent_tree` 触发快照刷新。用户明确打开子会话转录时，`chat.history` 按会话重新授权读取。 / The Subagents directory displays nodes admitted by Core through `subagent.tree`. `run.subagent_tree` triggers a snapshot refresh. When the user explicitly opens a child transcript, `chat.history` authorizes the read for the child session.

[V1 方法表 / V1 method table](../../src/gateway/server/connection/mod.rs) · [追踪处理器 / Trace handlers](../../src/gateway/handlers/trace_replay.rs) · [Panel 诊断页 / Panel diagnostics](FEATURE_LOCATOR.md#nsh-概览--nsh-overview)

### Teams workspace / 团队工作台

`teams.chat.send` 通过来源与访问校验后，收到完整的 `/workflow run report` 或 `/swarm "核对冲突"` 时返回 `orchestration`，其中包含 `kind`、`request_id` 和 `run_id`。断线重试应复用原 `request_id`。普通回复使用 `teams.chat.cancel`。[群聊入口](../../src/gateway/handlers/teams/canvas.rs)与[普通广播](../../src/teams/broadcast/mod.rs)共用[项目会话选择](../../src/teams/room_session.rs)，项目归属与本次发言人分别核验。旧个人记录保持私有。

[运行处理器](../../src/gateway/handlers/coordination.rs)为 `workflow`、`swarm` 分别提供 `pending`、`confirm`、`list_runs`、`status` 和 `control`。团队请求携带 `team_id`。个人审核需匹配来源会话、任务和尝试，不能用团队操作替代。`chat.send` 与 `teams.chat.send` 通过[澄清处理器](../../src/gateway/handlers/coordination/answer.rs)核对已发布的问题。定向回答携带 `reply_to_task_id`，选择已有选项时还带 `reply_choice_index`，重试复用 `request_id` 和原回答。客户端校验 `workflow_answer` 中的运行和任务编号。命令受理、任务完成、通知发布应分别核验，见[运行记录](../superpowers/runs/2026-12-16-workflow-execution.md)。

Desktop IPC 和 Web 共用 V1 方法表。目录与生命周期使用 `teams.list_templates`、`teams.create_from_template`、`teams.disband` 和 `teams.delete`。模板创建接收 `{template, team_name, goal?, idempotency_key}` 并返回 `{team_id}`，沿用固定 `team_from_template` Capability 的授权、策略和执行记录。模型供应商尚未配置时，工具仍使用已初始化的团队与任务存储。 / Desktop IPC and Web share the V1 method table. The directory and lifecycle use `teams.list_templates`, `teams.create_from_template`, `teams.disband` and `teams.delete`. Template creation accepts `{template, team_name, goal?, idempotency_key}` and returns `{team_id}` through the fixed Capability's authorization, policy and execution journal. The tool uses the initialized team and task stores before a model provider is configured.

任务写入使用 `teams.update_task`、`teams.task.{pause,resume,retry,skip}` 与 `teams.workflow.{approve_step,reject_step}`。Panel 写入附带 V1 幂等键。Web Gateway 可通过 `gateway.require_idempotency_key` 强制校验。回放以 `teams.task.journal.list` 标记列表行，以 `teams.task.trace` 读取选中任务的活动、产物和退出日志，Core 检查资源可见性。V1 `team.changed` 仅提示客户端重新读取已授权团队目录，事件载荷为空。任务事件 `team.<id>.task.*` 仍按团队接收权限准入。 / Task writes use `teams.update_task`, `teams.task.{pause,resume,retry,skip}` and `teams.workflow.{approve_step,reject_step}`. The Panel supplies V1 idempotency keys for writes. The Web Gateway can require them through `gateway.require_idempotency_key`. Replay marks list rows with `teams.task.journal.list` and reads the selected task's activity, artifacts, and exit journal with `teams.task.trace`, under Core resource authorization. V1 `team.changed` carries an empty payload and prompts clients to refresh their authorized directory. Task events under `team.<id>.task.*` are admitted using team access.

Panel 首次进入看板、计划或回放时可从 `teams.list` 返回的目录选中首个团队。Core 仍按连接主体决定目录及各次任务读取的可见性。计划和回放刷新后按任务 ID 更新详情，并清理由 Core 返回为不可见或已移除的结果。模板目标留空时，Panel 省略 `goal`，由 Core 应用模板的默认目标。 / On first entry to Kanban, Plan or Replay, the Panel can select the first team returned by `teams.list`. Core determines visibility for the connection principal on the directory and each task read. Plan and Replay reconcile detail by task ID after refresh and clear entries that Core reports as unavailable or removed. When the template goal field is blank, the Panel omits `goal` so Core applies the template default.

`teams.create_from_roster` 接收 `{leader_id, member_ids, team_name?, idempotency_key}` 并返回 `{team_id}`。Core 校验连接主体、Capability 和各 Agent 的运行准入，原子写入团队和成员，再广播 `team.changed`。空组名启用首条消息自动命名。 / `teams.create_from_roster` accepts `{leader_id, member_ids, team_name?, idempotency_key}` and returns `{team_id}`. Core checks the connected principal, the capability, and run admission for every agent. It commits the team and memberships before broadcasting `team.changed`. A blank name enables first-message naming.

`teams.chat.thread` 返回已授权团队的任务和持久化交付物。Chat 右栏和独立工作区共用这个只读方法。 / `teams.chat.thread` returns tasks and committed deliverables for an authorized team. The Chat right pane and the standalone workspace share this read method.

#### 团队群聊收发与回放

- [发送与取消](../../src/gateway/handlers/teams/canvas.rs)按 `team_id` 保存发言。多位真人已经发言时，没有提及成员或全体的普通消息只记录并广播给人类参与者，返回 `observed: true` 和 `run_id: null`。触发成员回复时，`teams.chat.send` 返回本轮广播的 `run_id`。`teams.chat.cancel` 用它停止这轮回复。任务暂停和步骤审核使用各自的任务接口。
- [聊天记录](../../src/gateway/handlers/teams/tasks.rs)经 `teams.chat.history` 返回最近至多 200 条可见发言，保留普通消息和无指定收件人的记录，按时间从早到晚排列。`teams.chat.thread` 提供任务和交付物，两个读取接口用途不同。
- [V1 事件投递](../../src/gateway/server/connection/mod.rs)允许团队的消息、系统通知、广播状态和指定任务事件，过滤 `activity`。[群聊窗口](../../interfaces/panel/modules/chat/TeamConversation.tsx)收到 `message`、`system` 或广播结束事件时重新读取历史。仅发布实时事件无法保证窗口显示或回放该内容。

[V1 admission](../../src/gateway/server/connection/mod.rs) · [Team creation Capability adapter](../../src/gateway/handlers/tools_invoke.rs) · [Team thread](../../src/gateway/handlers/teams/tasks.rs) · [Task observation](../../src/gateway/handlers/observation.rs)

`teams.task.pause`、`teams.task.resume` 和 `team_task_control` 使用协调任务库中的同一状态转换。Core 先校验任务可达性，再基于当前存储状态提交。任务调度领取也验证当前状态。暂停已暂停任务返回成功。恢复旧评审挂起任务时沿用持久标记回到 `waiting_review`，普通恢复返回 `pending`。看板继续派生依赖阻塞状态。 / `teams.task.pause`, `teams.task.resume`, and `team_task_control` share the coordination store's transition. Core checks task reachability, then commits against the current task. Dispatcher claim also checks current state. Repeating pause succeeds. A legacy review marker restores `waiting_review`. Ordinary resume returns `pending`, and the board still derives blocked states from dependencies. [Core transition](../../src/tasks/coordination/store/crud.rs)

Gateway 的步骤批准和拒绝继续使用原来的请求字段及团队可达性校验。Core 解析对应的已结束尝试或成员显式提交的尝试，并与任务状态一起提交评审判决。若快照已过期，RPC 返回可识别的冲突，评论和事件仅来自成功提交。 / The step approval and rejection methods take the existing request fields and enforce team reachability. Core resolves the finished attempt or explicit member submission and commits its verdict with the task transition. A stale review returns a conflict, and comments and events follow a committed review. [Gateway review](../../src/gateway/handlers/teams/workflow.rs) · [Core review](../../src/tasks/coordination/store/runs.rs)

### Persona Roundtable / Persona 圆桌

`group_chat.start` 使用 preset 或 inline Persona 创建独立会话。`group_chat.continue`、`mention`、`end` 和 `history` 按圆桌会话 ID 寻址，`list` 按调用者可见性过滤。服务构建环境默认 Provider 后才挂载真实执行器和渠道 `/groupchat`。若执行器不可用，RPC 返回服务不可用。执行器有 StateDatabase 时写入会话和轮次记录。`history` 只读活动会话。`end` 或重启后，数据库仍可保留记录，RPC 返回会话不存在。团队聊天使用 `teams.chat.*` 和 Team ID。 / `group_chat.start` creates a separate session from a preset or inline Persona. `group_chat.continue`, `mention`, `end`, and `history` address the roundtable session ID. `list` filters by caller visibility. Boot mounts the real executor and the channel `/groupchat` path after creating the default provider from the environment. RPC reports unavailable when the executor is absent. A configured StateDatabase records session and turn rows. `history` reads active sessions. After `end` or a restart, the database may still hold the records, and the RPC returns session not found. Team Chat uses `teams.chat.*` and a Team ID. [Roundtable handlers](../../src/gateway/handlers/group_chat.rs) · [Channel path](../../src/gateway/inbound_router/group_chat_handler.rs) · [Owner checks](../../src/gateway/method_visibility.rs)

RPC 启动时默认使用 `rpc:direct`。渠道 `/groupchat` 使用其渠道和会话地址查找活动圆桌。 / By default RPC starts sessions at `rpc:direct`. The channel `/groupchat` path looks up its active roundtable by channel and conversation. [Gateway handlers](../../src/gateway/handlers/group_chat.rs) · [Channel QA](../../qa/team_coordination/persona_webhook.py)

<a id="session-checklist"></a>
### 会话任务清单 / Session checklist

成员和操作员可用 `capabilities.describe` 查询命名空间 `aleph/chat` 中的 `aleph/chat/plan`。发现资源不授予会话访问权。只有绑定会话的授权运行能调用 `scratchpad` 写入。桌面 Panel 使用 Desktop IPC。Web 与远程客户端通过独立启用的 Gateway 连接到同一个 Core。两条通道都按会话权限交付。

Members and operators can discover `aleph/chat/plan` with `capabilities.describe` in namespace `aleph/chat`. Discovery grants no session access. Only an authorized run bound to the session can write via `scratchpad`. The local Panel uses Desktop IPC. Web and remote clients use the independently enabled Gateway. Both paths serve the same Core and enforce session access.

先订阅 `chat.plan.changed`，再用 `chat.history` 读取 `plan` 和 `plan_stamp`。经典连接通过 `events.subscribe` 订阅。下面是一次提交后的事件正文示例，省略传输封装。

Subscribe to `chat.plan.changed` before reading `plan` and `plan_stamp` from `chat.history`. Classic connections subscribe via `events.subscribe`. A committed event payload without transport framing looks like this.

```json
{
  "session_key": "agent:demo:main:s1",
  "plan_stamp": {"instance_id": "core-a", "revision": "7"},
  "plan": {
    "items": [
      {"number": 1, "text": "Read inputs", "status": "completed"},
      {"number": 2, "text": "Verify results", "status": "in_progress"}
    ],
    "complete": false
  }
}
```

同会话、同 Core 实例内按十进制无符号整数比较 `revision`。拒绝旧快照。清空时事件和历史明确发送 `plan: null`，终态为兼容旧客户端保留空清单。重连、丢帧或实例变化时重新读取历史。旧服务没有版本时沿用工具回执和终态。显示编号从 1 开始。工具 `item_index` 仍按存储顺序从 0 开始，不能用显示编号减一替代。

Compare the decimal string `revision` numerically only within one session and Core instance. Ignore stale snapshots. On clear, events and history carry `plan: null` and the terminal summary retains an empty list for legacy clients. Refresh history after reconnect, frame loss or an instance change. Legacy servers fall back to tool receipts and terminal summaries. Display numbers start at one. Tool `item_index` uses zero-based storage order, which can differ from display order.

大回执转存后，工具结束帧可能只有转存提示，终态也可能没有清单字段。缺失字段不能当作清空。用 [载荷检查 / Payload check](../../qa/session_plan/payload.py) 分开核对结束帧、转存文件、订阅事件和历史响应的字节数。

When a large tool receipt is offloaded, the end frame may carry only a reference and the terminal summary may omit the checklist. Missing fields do not signal a clear. The payload check measures the end frame, offloaded file, subscribed event and history response separately.

[协议 / Protocol](../../shared/protocol/src/plan.rs) · [双通道验证 / Dual transport QA](../../qa/session_plan/live.py)

### Chat queued drafts / Chat 排队草稿

`chat.queue.withdraw` 接收 `session_key`、`run_id`、`action` 和幂等键。只有条目仍在等待且归当前主体时，`remove` 才会移除，`edit` 才会保留完整草稿并撤回。`chat.history.recoverable_drafts` 列出当前主体的待领取项。`chat.queue.recovery.read` 按偏移返回 Base64 分段，每段解码后最多 48 KiB。Panel 将完整草稿放回输入框后调用 `chat.queue.recovery.ack`。待领取条目在同一个 Core 进程内可以重连读取。 / `chat.queue.withdraw` takes `session_key`, `run_id`, `action`, and an idempotency key. `remove` withdraws a waiting entry that belongs to the caller. `edit` saves the full draft before withdrawing it. `chat.history.recoverable_drafts` lists recoveries for the caller. `chat.queue.recovery.read` returns Base64 chunks by byte offset with at most 48 KiB of decoded bytes each. Panel calls `chat.queue.recovery.ack` after restoring the complete draft. Pending recoveries survive reconnects to the same Core process. [Queue recovery](../../src/gateway/busy_queue/recovery.rs) · [Chat handlers](../../src/gateway/handlers/chat.rs)

### Current source-owned Generic Gateway capability read/lease slice / 当前源所有 Generic Gateway capability read/lease 切片（2026-10-30）

The current source-private Bound slice adds an asynchronous read model over the existing `ChannelRegistry` authority. `describe_bound_capabilities`, `list_bound_capabilities`, and `project_bound_capabilities` derive a single source publication cut from existing bound entries; `resolve_bound_capability` captures source evidence, validates provider and ownership outside source locks, and revalidates the source cut before returning the existing `BoundChannelCapture` as a read lease. The implementation is in `src/gateway/channel_registry/capability.rs` and does not introduce a second registry, descriptor catalog, capture authority, `CapabilityBackend`, or universal `ZahirFacade` mount.

当前 source-private Bound 切片在既有 `ChannelRegistry` authority 之上提供异步 read model。`describe_bound_capabilities`、`list_bound_capabilities`、`project_bound_capabilities` 从既有 bound entry 读取同一 source publication cut；`resolve_bound_capability` 先捕获 source evidence，在释放 source lock 后校验 provider 与 ownership，再复验 source cut，最后返回现有 `BoundChannelCapture` 作为 read lease。实现位于 `src/gateway/channel_registry/capability.rs`，没有新增第二 registry、descriptor catalog、capture authority、`CapabilityBackend` 或 universal `ZahirFacade` mount。

`ChannelRegistry` 的 `source_revision` 与 descriptor revision 独立，并使用 checked publication fencing；source-wide publication synchronization covers legacy and Bound publication paths. Replacement/unregister commit sections check source/entry identity、retirement marker、active work 与 publication revision；provider instance/generation、descriptor fingerprint 与 ownership binding 则由 capability resolution 和 execution admission 分别校验。较低层的 `validate_bound_capture` 拒绝 future source revision claim；`resolve_bound_capability` 还会在自身 source cut 变化时 fail-closed，而通过 `validate_bound_capture` 检查的当前 capture 可以跨越无关后续 source publication 保持有效。The read surface is no-start/no-auth/no-network: it does not start providers or channels, refresh tokens, bind listeners, spawn tasks/drivers, or mount webhooks. Cold and disabled declarations remain readable; execution still requires the existing provider and ownership admission fences.

`ChannelRegistry` 的 `source_revision` 与 descriptor revision 相互独立，并通过 checked publication fencing 保护；source-wide publication synchronization 覆盖 legacy 与 Bound publication path。Replacement/unregister commit section 校验 source/entry identity、retirement marker、active work 与 publication revision；provider instance/generation、descriptor fingerprint 与 ownership binding 则由 capability resolution 与 execution admission 分别校验。较低层的 `validate_bound_capture` 拒绝 future source revision claim；`resolve_bound_capability` 还会在自身 source cut 变化时 fail-closed，而通过 `validate_bound_capture` 检查的当前 capture 可以跨越无关后续 source publication 保持有效。该 read surface 满足 no-start/no-auth/no-network：不启动 provider/channel、不刷新 token、不绑定 listener、不 spawn task/driver、不 mount webhook。Cold 与 Disabled declaration 仍可读取；执行仍必须通过既有 provider 与 ownership admission fence。

This slice does not establish production Bound ingress/runtime, Feishu/R2 integration, Zahir routing, subscriptions, durable or crash recovery, external exactly-once effects, all-channel compatibility, Terminal/Memory/Sandbox migration, EffectClaim production, Safe Replay, a universal scheduler, or remaining capability kinds. `ChannelRegistry` remains the only `WebhookMountTable` writer and Gateway lifecycle authority; production mount/ingress and Feishu B8.2 gates remain deferred.

本切片不证明 production Bound ingress/runtime、Feishu/R2 integration、Zahir routing、subscription、durable/crash recovery、external exactly-once effects、all-channel compatibility、Terminal/Memory/Sandbox migration、EffectClaim production、Safe Replay、universal scheduler 或其余 capability kind。`ChannelRegistry` 仍是唯一 `WebhookMountTable` writer 与 Gateway lifecycle authority；production mount/ingress 与 Feishu B8.2 gates 仍 deferred。

### Terminal source-owned lifecycle / Terminal 源所有生命周期（2026-10-31）

The existing `PtyManager` is the only Terminal session/owner-retention/event-bus authority. It owns one side-effect-free `ProviderHandle` and one joinable flush driver. `GatewayServer` receives the existing shared application Config; a disabled or unwired router leaves the manager uninitialized. Enabled activation captures a checked generation, owns its driver handle and only then publishes `Ready`. Repeated activation reuses that generation and bus; replacing a live bus requires stop.

现有 `PtyManager` 是唯一 Terminal session/owner-retention/event-bus authority，持有一个无副作用 `ProviderHandle` 和一个可 join 的 flush driver。`GatewayServer` 接收现有 shared application Config；disabled 或未接线的 router 不初始化 manager。Enabled activation 捕获 checked generation、拥有 driver handle 后才发布 `Ready`。重复激活复用同一 generation 与 bus；替换 live bus 必须先 stop。

Stop transitions to `Stopping` before session cleanup, retains failed sessions in the canonical map, signals the driver and awaits the retained handle. Successful cleanup/join permits `Stopped`; failures remain `Failed` with `TerminalResidual`. Session cleanup observes a successful kill request or successful waiter-confirmed child exit; it does not join descendant processes or reader threads. Cancelling a stop future retains the handle. `LifecycleSnapshot::driver_active` denotes retained driver ownership, including pending cleanup, not OS-thread liveness. Normal daemon shutdown awaits this boundary; forced shutdown attempts it with a one-second timeout and logs remaining evidence. That timeout cannot preempt synchronous native I/O or mutex waits.

Stop 在 session cleanup 前转换为 `Stopping`，失败 session 保留在 canonical map，随后 signal driver 并等待保留的 handle。仅成功 cleanup/join 才允许 `Stopped`；失败保持 `Failed` 与 `TerminalResidual`。Session cleanup 观察的是 kill 请求成功或 waiter 成功确认 child 退出，不包含 descendant process 或 reader thread join。取消 stop future 不丢 handle。`LifecycleSnapshot::driver_active` 表示保留的 driver 所有权，含 pending cleanup，不表示 OS-thread liveness。正常 daemon shutdown 等待此边界；forced shutdown 尝试一秒并记录剩余证据，该 timeout 不能抢占同步 native I/O 或 mutex wait。

The shared async `apply_live_sections` receives an optional reference to the existing Gateway bus. Production supplies it through `ConfigPatcher::with_event_bus` and explicit reload registration before sharing those entry points. Patch, shared-patcher self_config update/rollback, rollback and explicit RPC reload use this executor; dedicated execution/search callers await it with `None` and their original exact targets. Cold enable requires explicit bus context and can start the first driver without restart. Repeated Ready enable reuses the same bus/generation; Stopping→enable first completes the retained stop. Disable reports Terminal live only after checked source cleanup and stored-driver join. Missing enable context, failure or a five-second local async wait timeout remain non-live; cancellation preserves source ownership. This budget does not bound Config lock acquisition or synchronous native work.

共享异步 `apply_live_sections` 接收既有 Gateway bus 的 optional 引用。生产通过 `ConfigPatcher::with_event_bus` 和显式 reload 注册传入，随后才共享入口。Patch、共享 patcher 的 self_config update/rollback、rollback 与显式 RPC reload 共用执行器；execution/search 专用入口以 `None` 和原精确 target await。Cold enable 必须有显式 bus context，可在不重启时启动首个 driver；Ready 重复 enable 复用 bus/generation，Stopping→enable 先完成 retained stop。Disable 仅在 checked source cleanup 与 stored-driver join 完成后报告 Terminal live。enable 缺 context、失败或五秒局部异步等待超时保持 non-live，取消保留 source 所有权；该预算不限制 Config 锁等待或同步 native 工作。

Persisted success remains distinct from live application. Patcher/rollback and reload apply the latest shared Config under a read guard held through completion; reload releases its installation write guard first. Identical patch/self_config updates perform no write, backup, mtime change or lifecycle retry and fabricate no live result. After an incomplete persisted disable, explicit `config.reload` finishes the retained join through the real handler. File-watcher updates remain outside this path. No enabled cache, bus singleton or detached cleanup driver is added.

持久化成功与 live application 分开报告。Patcher/rollback 与 reload 在最新 shared Config 的 read guard 下完成应用；reload 先释放安装配置的 write guard。相同 patch/self_config 不写文件、不备份、不改变 mtime、不重试 lifecycle，也不伪造 live 结果。持久化 disable 未完成时，显式 `config.reload` 经真实 handler 完成 retained join。文件 watcher 仍不在此路径；没有 enabled cache、bus singleton 或 detached cleanup driver。

Spawn/input/resize/attach/close capture the current Ready generation; the source admission gate serializes their effects with stop. Flush and final-exit publication/removal check their original generation. Screen/exit topic payloads carry `provider_generation`; WebSocket forwarding rejects queued stale or missing generations before visibility lookup and after asynchronous filtering. The existing `created_by`/`owner_admits` predicate and retained owner stamps still govern owner visibility. The existing process journal remains the durable PTY fact source.

Spawn/input/resize/attach/close 捕获当前 Ready generation，source admission gate 将其 effect 与 stop 串行化。Flush 与 final-exit publication/removal 校验原 generation。Screen/exit topic payload 携带 `provider_generation`，WebSocket forwarding 在 visibility lookup 前和异步过滤后拒绝排队的旧代或缺失 generation 事件。既有 `created_by`/`owner_admits` 与 retained owner stamp 继续决定 owner visibility；现有 process journal 仍是 durable PTY fact source。

Evidence and exclusions are recorded in [Terminal lifecycle run](../superpowers/runs/2026-10-31-terminal-lifecycle-run.md) and [explicit live-config run](../superpowers/runs/2026-10-31-terminal-live-config-run.md). This does not establish Terminal Zahir/BackendLease/MCP/ACP integration, durable Capability recovery, native unload, OS process/reader-thread/RSS reclamation, process isolation, external delivery or exactly-once effects; other providers and harness remain outside this slice.

证据与排除见上述 run record。本切片不证明 Terminal Zahir/BackendLease/MCP/ACP integration、durable Capability recovery、native unload、OS process/reader-thread/RSS reclamation、process isolation、external delivery 或 exactly-once effects；其余 provider 与 harness 不在范围内。

- [Architecture](ARCHITECTURE.md) - System overview
- [Agent System](AGENT_SYSTEM.md) - Agent loop
- [Security](SECURITY.md) - Exec approval system
