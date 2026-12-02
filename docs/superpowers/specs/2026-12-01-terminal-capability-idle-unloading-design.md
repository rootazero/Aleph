# Terminal Capability 空闲卸载 / Terminal Capability idle unloading

## 目标 / Intent

让启用的 Terminal 在无人使用时回到 Cold，释放原生 companion 的进程和内存。下一次经过授权的 Spawn 按需启动。运维可查询真实 provider 状态，读请求本身不启动进程，也不重新协调版本。

An enabled Terminal returns to Cold when it has no work, releasing the native companion process and memory. The next authorized Spawn activates it on demand. Operators can query provider state without activating it or reconciling its revision.

## 现状与选型 / Baseline and approaches

Gateway 与 Agent tool 已共用生产 `TerminalCapabilitySource`。Core 持有会话归属、准入和 generation。原生 PTY 与 VT 在 `aleph-terminal-provider` 运行，受现有握手、可替换版本和原生清理回执约束。已验证 Core 的 Cargo 依赖图没有 `portable-pty`。最后一个会话回收后，启用的 companion 仍保持 Ready。

Gateway and the Agent tool already share one production `TerminalCapabilitySource`. Core owns session admission and generation. The external companion owns native PTY and VT, with a versioned handshake, replacement and native cleanup evidence. Today it stays Ready after the final session is retired.

| 方案 / Approach | 取舍 / Trade-off |
| --- | --- |
| **已选 / Selected** · 空闲卸载与只读状态 / Idle unloading and read-only status | 回收已退出会话的进程资源，保留后台会话。需要协调冷启动、未完成的请求、停用和版本替换。 / Reclaims the idle process while preserving background sessions. Requires coordination with startup, in-flight work, disable and replacement. |
| 手动停用与只读状态 / Manual disable and read-only status | 生命周期简单，空载进程会驻留到运维采取动作。 / Simpler lifecycle, with the idle process resident until an operator intervenes. |

pi p2 将附着和宿主寿命分开，p3 在异步创建前预留会话资源。Chord 对旧协议的兼容或拒绝是显式契约，pi durable 区分执行前和执行结果未知。Cordis 将查找、就绪和销毁分开，并限定旧发布实例的撤销权限。DeepSeek Harness 的 PTY 清理契约要求异步调用一并结算。Aleph 分别复用自己的 session ownership、generation fencing、候选握手和 cleanup receipt 表达这些边界。

pi separates attachment from host lifetime and reserves before asynchronous open. Chord makes protocol compatibility explicit, and pi durable distinguishes an operation that never executed from an unknown outcome. Cordis separates lookup, readiness and disposal, and fences cleanup to the original publication. DeepSeek Harness requires PTY termination to settle asynchronous operations. Aleph uses its existing ownership, generation fencing, candidate handshake and cleanup receipts at those boundaries.

## 生命周期 / Lifecycle

- `policies.terminal.idle_timeout_seconds` 默认 `60`，范围 `0–86400`，`0` 关闭自动卸载。旧配置缺省字段时采用默认值。patch 和 reload 在原有配置更新顺序内应用 timeout。值发生变化时，已空闲 generation 从应用时起按新值计时，有工作时从其后一次结算开始计时。仅修改 timeout 的 patch 不创建 provider revision intent 或取消候选。 / `policies.terminal.idle_timeout_seconds` defaults to `60`, accepts `0–86400`, and `0` disables unloading. Missing values use the default. Apply the timeout within the existing configuration update ordering. A changed value restarts the interval for an idle generation; a busy generation starts it after work settles. A timeout-only patch creates no provider revision intent and does not cancel a candidate.
- 空闲指当前 Ready generation 没有待创建、已发布或待清理的会话，也没有仍在结算的 Spawn 或会话操作。会话归属以 `PtyManager` 的现有完整记录为准。打开的后台会话即使没有 Panel 连接、没有新输出也会阻止卸载。Spawn 和会话操作在准入时取得 generation 绑定的工作占用，持有到实际结算，包括 provider 回包后的检查。Ready 发布时也评估空闲，覆盖启动等待已取消以及候选已经接管的情况。 / Idle requires no pending, published or retiring session and no unresolved Spawn or session operation for the Ready generation. Use all existing `PtyManager` records. A background session keeps the companion alive while detached or quiet. Acquire generation-bound work reservations at admission and hold them through settlement, including post-reply checks. Evaluate idleness on Ready publication too, including after a startup waiter cancels or a candidate takes over.
- 启动、待结算请求和空闲到期共用准入顺序。计时最多一份且与 generation 绑定。到期取得现有 reconcile gate 后，重新验证当前 generation、配置和工作量，再决定是否关闭准入。协调持有锁、有候选或者 revision intent 尚未成功协调时保留旧进程。候选预检失败时，旧进程继续服务，待后续协调完成后再恢复空闲卸载，以免下一次 Spawn 尝试冷启动已经拒绝的版本。未固定版本时，冷启动沿用现有安装默认版本解析与校验。 / Startup, in-flight work and idle expiry share an admission order. At most one deadline is armed per generation. Expiry acquires the existing reconcile gate and rechecks current generation, configuration and work before fencing admission. A running reconciliation, a candidate or an unsettled revision intent keeps the incumbent alive. After a failed candidate preflight, idle unloading resumes when a later reconciliation settles the intent, so the next Spawn cannot cold-start the rejected revision. An unpinned cold start uses the existing installed-default resolution and validation.
- 已准入的 Spawn 取消空闲计时。若空闲停机先取得准入边界，新 Spawn 可取消地等待该次清理，最多 `10` 秒，超时返回该 generation 的 `Unavailable`。已确认清理后重新检查当前配置、intent 和 generation，继续按需启动并沿用独立的 `5` 秒启动等待。停用、替换、故障回收保持现有准入及错误语义。 / An admitted Spawn suppresses idle retirement. If idle retirement fences admission first, a new Spawn can cancel its wait for that cleanup or wait up to `10` seconds. Expiry returns `Unavailable` for the retiring generation. After confirmed cleanup, recheck the current configuration, intent and generation and start on demand under the separate existing `5`-second startup wait. Disable, replacement and fault reclamation keep their current admission and error behavior.
- 回收沿用 `Ready → Stopping → Stopped → Cold` 和现有原生清理回执。清理未确认时保留失败状态和已知证据，阻止重启。配置停用和更换候选沿用现有 intent 优先级。 / Reuse `Ready → Stopping → Stopped → Cold` and native cleanup receipts. Unconfirmed cleanup leaves failure evidence and blocks restart. Disable and candidate replacement keep their existing intent ordering.

## 连线与状态 / Wiring and status

保留 `TerminalCapabilitySource` 作为 Gateway 与 Agent 的共同入口。将空闲决策接到 Core 已有的 Spawn、会话结算及 provider 清理链路。`config.get` 的完整响应使用现有 `terminal_provider` 投影字段 `state`、`generation`、`desired_revision`、`active_revision`，与 `config.reload` 共用同一投影。按 section 获取配置继续使用现有响应结构。完整查询沿用 `config.get` 现有授权。状态查询、Capability 查找及 `pty.list` 都保持冷态。移除被共用投影或新信号路径替代的重复代码。

Keep the shared production source for Gateway and Agent. Connect idle decisions to Core's existing Spawn, session settlement and cleanup paths. Add `terminal_provider` to the full `config.get` response using the same projection as `config.reload`: `state`, `generation`, `desired_revision` and `active_revision`. Section reads keep their current response shape. `config.get` retains its existing authorization. Status, discovery and `pty.list` stay read-only and cold. Consolidate any superseded status or signaling code.

现有 PTY wire 协议、会话 ID、所有者可见性、背压和 Panel 的重新 attach 合同继续适用。存活会话的跨进程迁移和命令自动重放属于其他交付。 / Existing PTY wire, session identity, owner visibility, backpressure and Panel reattach contracts apply. Live PTY migration and command replay are separate projects.

## 实施次序与验收 / Delivery and acceptance

1. 先连线配置与只读状态投影，补现有配置兼容和权限边界的回归验证。 / Wire configuration and the read-only projection first, and verify configuration compatibility and authorization.
2. 复用生产 manager、provider settlement 与清理回执实现空闲卸载。验证失败的 Spawn、自然退出、显式 Close、短时竞争、停用、替换与未确认清理。 / Add idle unloading through the production manager, settlement and cleanup paths. Cover failed Spawn, natural exit, explicit Close, deadline races, disable, replacement and unconfirmed cleanup.
3. 使用 Rust 测试和本机真实 Gateway 验证冷启动、未连接的后台会话、最后一个会话关闭后的 companion PID 退出、状态转 Cold、只读查询不拉起进程，以及下一次 Spawn 进入新 generation。核对 `FEATURE_LOCATOR.md` 与 Terminal 现行参考文档，确认生产路径后提交。 / Use Rust tests and a real local Gateway to verify cold startup, detached live sessions, process exit after the final close, Cold state, read-only observations and a new generation on the next Spawn. Correct `FEATURE_LOCATOR.md` and the Terminal reference against the production paths and commit.
