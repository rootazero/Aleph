# Bounded production replay design / 有界生产重放设计

Status. Proposed for a later implementation. / 状态为提案，供后续实现。

## Goal / 目标

Recover the real result of one interrupted, audited read-only Tool call when Aleph can prove the exact input and reauthorize the call after a restart. Keep the existing repair messages when that proof is unavailable. The initial pilot has a budget of one recovery attempt per dispatch and covers one explicitly audited built-in Tool.

重启后，如果 Aleph 能证明一条受审计只读 Tool 调用的确切输入，并重新授权该调用，就恢复真实结果。证据不足时沿用边界修复消息。首个试点只启用一个显式审计的内置 Tool，每次原始派发最多有一次恢复尝试。

## Existing contracts / 现有契约

| Contract / 契约 | Evidence and consequence / 证据与影响 |
| --- | --- |
| Original execution / 原执行 | `ToolExecutionAdmitted` carries the physical target and `PublicJson` or `Withheld` input. The journal commits admission before handler entry. Admission without settlement proves that the outcome is unknown. / 准入记录包含物理目标，以及公开输入或保留标记。执行日志在进入 handler 前提交准入。只有准入时，原执行结果未知。 [Journal](../../../src/tools/execution_journal.rs#L318) · [Reducer](../../../src/session/tool_execution.rs#L192) |
| Recovery / 恢复 | The coordinator supplies `effective_input: None`. `DanglingCall.effective_input` represents legacy markers, so its presence does not attest to tracked admission. / 协调器当前传入 `effective_input: None`。`DanglingCall.effective_input` 表示旧格式 marker，不能单独证明受跟踪调用已准入。 [Coordinator](../../../src/gateway/resume_coordinator.rs#L2039) · [Recovery fold](../../../src/session/reduction.rs#L962) |
| Claim and outcome / 预留与结果 | SQLite checks head, retirement generation, request cardinality, and the persistent attempt budget. The outcome transaction checks the claim token and retirement generation before appending a response and closing the claim. The claim does not attest to an effective input. / SQLite 校验日志头、退休代次、请求唯一性和持久化预算。结果事务校验 claim token 和退休代次，再追加响应并结束 claim。claim 本身无法证明输入。 [SQLite store](../../../src/session/store.rs#L1660) |
| Handler entry / Handler 入口 | The mounted adapter checks stored and current `Safe` identity and captures a handler. The scoped verdict matches the call ID, name, identity, input, and ambient actor. The token currently captures the actor from the ambient scope. / 已挂载的 adapter 校验历史与当前 `Safe` 身份并捕获 handler。作用域准入核对调用 ID、名称、身份、输入和当前调用主体。现有 token 从当前作用域捕获主体。 [Replay adapter](../../../src/orchestrator/harness_bridge/replay_adapter.rs#L24) · [Invocation gate](../../../src/tools/dispatch_verdict.rs#L282) |
| Reference / 参考 | Pi Durable commits prepared arguments and the replay policy before invocation. Its restart path requires the stored and current replay contracts. Aleph can apply that ordering to the SQLite journal it already uses. / Pi Durable 在调用前提交准备后的参数和重放策略，重启时校验历史与当前契约。Aleph 可以沿用这一顺序，复用已有 SQLite 执行日志。 [Reference audit](../runs/2026-12-04-zahir-projection-run.md) |

## Approaches / 方案比较

| Approach / 方案 | Trade-off / 取舍 |
| --- | --- |
| Feed an existing JSON field into `ReplayRequest` / 直接把已有 JSON 字段接入 `ReplayRequest` | A small patch, but the field alone cannot prove which handler received the input, whether the input was approved for replay, or who authorized the original call. / 改动小，但字段本身无法证明输入对应的 handler、输入是否获准用于重放，以及谁授权了原调用。 |
| Derive a typed candidate from the journal and bind it to the existing claim / 从执行日志派生类型化候选并绑定到现有 claim | Preserves the session log and current quotas. Costs a versioned opt-in and a transactional check before handler entry. **Proposed.** / 沿用会话日志和已有预算机制。需要版本化的显式启用契约及 handler 入口前的事务校验。**建议采用。** |
| Start with generic `EffectClaim` producers / 先接入通用 `EffectClaim` producer | Could later cover more capability kinds. It would expand the migration into different ownership and external-effect contracts. / 后续可覆盖更多 Capability 类型，但会把本次迁移扩大到不同的所有权和外部副作用契约。 |

## Candidate and entry / 候选与执行入口

1. **Record eligibility at original entry.** Add a versioned, optional replay attestation to the typed admission record with a decode default for old rows. Bind the audited contract, exact scoped authorization reference, and input policy to the target and call key. Reuse the admission's post-guardrail `PublicJson`. A concrete audit must show the selected built-in's entire handler path is read-only, repeatable, uses approved public inputs, and can restore its authorized resource scope. Prove the production registration emits the audited descriptor in a fresh Gateway. / **在原始入口记录资格。** 在类型化准入记录中加入可选、版本化的重放凭据。旧记录缺省为无凭据。把审计契约、准确的作用域授权引用和输入政策绑定到目标与调用键。复用准入记录中经过 guardrail 的 `PublicJson`。审计需覆盖所选内置 Tool 的完整 handler 路径，证明其只读、可重复、仅使用批准的公开输入，且可恢复授权资源作用域。用新启动的 Gateway 证明生产注册实际发布了经审计的描述符。
2. **Derive one candidate from a consistent recovery read.** Require one matching request, tracking marker, and admission for the same session, turn, call, and target, with public input, a supported attestation, and unknown original outcome due to an unretired admission without settlement. Reject contradictions, denied calls, parked calls, child invocations, isolated tool operations, and calls outside the interrupted run. Carry the observed head, retirement generation, and request sequence from the same SQLite read. / **从一致的恢复读取派生候选。** 同一会话、轮次、调用和目标必须各有一条匹配的请求、跟踪 marker 和准入记录。输入必须公开，凭据版本受支持，且原调用因未退休准入缺少结算而结果未知。矛盾、拒绝、挂起、子调用、独立工具操作和本次中断运行之外的调用均进入原修复路径。日志头、退休代次与请求序号从同一次 SQLite 读取取得。
3. **Reauthorize and claim.** Restore the verified actor and authorized project from the resume authority. Require current built-in registration, a ready handler, the same schema and audited `Safe` contract, and a current owner binding in the restored scope. In the immediate claim transaction, compare the observed head and retirement generation and revalidate the exact request and admission before reserving the single attempt. A new read may derive a new candidate after a fence fails. A newly read head alone cannot validate an old candidate. / **重新授权并预留尝试。** 从恢复授权中还原已验证主体及授权项目。要求当前已就绪的内置 handler、相同 schema、相同且受审计的 `Safe` 契约，以及恢复作用域内当前有效的 owner 绑定。在 claim 的即时事务内，比对候选所见的日志头和退休代次，并重新校验准确的请求及准入记录，再预留唯一一次尝试。栅栏失败后可重新读取并派生候选，仅刷新日志头无法验证旧候选。
4. **Execute through the scoped boundary.** Use a single-use permit tied to the committed claim, actor, current owner, exact call, and input. Recheck live authorization and the current binding at the handler boundary. Preserve the crash evidence from the original attempt. An already reserved attempt is spent after a crash, including a crash before handler entry. / **通过作用域边界执行。** 一次性 permit 绑定已提交的 claim、主体、当前 owner、准确调用和输入。在 handler 入口再次校验实时授权和当前绑定。保留原始尝试的崩溃凭据。进程在预留之后崩溃即消耗尝试额度，包括崩溃发生于进入 handler 之前的情况。
5. **Apply delivery policy and commit.** Apply current scoped output policy to both results and errors. An audited read-only handler can still return data the session can no longer display. Use the SQLite outcome transaction to commit the authorized response and terminal claim state together. Re-read the ledger before repair if the claim is lost or the commit outcome is uncertain. / **按交付策略提交。** 对成功结果和错误应用当前作用域的输出策略。经审计的只读 handler 仍可能返回会话已无权展示的数据。通过 SQLite 结果事务同时提交获准交付的响应和终态 claim。claim 丢失或提交结果不确定时，修复前重读执行日志。

The pilot should consider each eligible dangling call even when an earlier call needs ordinary repair. Repair should defer a call with a live claim. After expiry or explicit invalidation, repair may close an unresolved call and fence out late outcomes in the same transaction. The replay and repair transactions must allow only one durable answer per request. The pilot covers public read-only inputs and observable response recovery. External effects, secret or withheld values, and generic Capability replay require a different contract.

试点应逐条判断候选，前一条走普通修复时，仍可检查后续调用。修复应暂缓有存活 claim 的调用。claim 过期或显式失效后，修复可在同一事务内关闭未解决的调用，并阻止迟到的结果写入。重放与修复事务必须保证每次请求只有一条持久响应。试点覆盖公开只读输入及可观察的响应恢复。外部副作用、保密或保留字段以及通用 Capability 重放需要独立契约。

## Activation checks / 启用验证

| Scenario / 场景 | Observable result / 可观察结果 |
| --- | --- |
| Real pilot Gateway restarts after the admitted handler was interrupted / 试点 Gateway 在已准入 handler 被中断后重启 | One authorized invocation receives the persisted post-guardrail input and the transcript gains one real tool response. A second restart cannot invoke it again. / 一次获授权调用收到持久化的 guardrail 后输入，历史中产生一条真实工具响应。再次重启不会重新调用。 |
| No attestation, withheld input, old or conflicting events, settled call, retired call, or unadmitted call / 凭据缺失、输入保留、旧记录或矛盾记录、已结算、已退休或未准入 | No handler invocation and no replay attempt reserved. Existing repair reasons remain visible. / handler 调用数和已预留尝试数均为零，原修复原因可见。 |
| Permission revoked, project changed, owner replaced, handler becomes cold, schema or audit fingerprint changes / 撤销授权、变更项目、替换所有者、handler 变冷、schema 或审计指纹变化 | No invocation crosses the scoped boundary. Changes observable before the claim reserve no attempt. / 调用无法穿过作用域边界。claim 前可观察到的变化不消耗额度。 |
| Current delivery policy withholds or redacts the returned output / 当前交付策略禁止或删减返回内容 | The transcript applies the current policy to responses and errors. / 历史记录对成功响应和错误应用同一当前策略。 |
| Competing workers, race with repair or retirement, crash after claim, or uncertain outcome commit / 恢复进程并发、与修复或退休竞争、预留后崩溃或结果提交不确定 | At most one recovery invocation and one durable answer per request. Verify both the transcript and the claim state after reopening SQLite. / 每次请求最多一次恢复调用和一条持久响应。重新打开 SQLite 后检查历史与 claim 状态。 |

Before activation, capture the audited production registration, execute the restart and race cases through the Gateway with SQLite, and show the actual invocation, response, and attempt counts. This document records the proposed design and source audit. It contains no runtime results for the pilot. / 启用前记录经审计的生产注册，通过 Gateway 与 SQLite 运行重启和竞态用例，并报告实际调用、响应和尝试次数。本文记录设计提案与源码核对，试点运行结果需在实现后补充。
