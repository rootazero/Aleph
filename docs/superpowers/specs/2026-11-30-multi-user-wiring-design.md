# 多用户授权与房间连线 / Multi-user authority and room wiring

**2026-11-30 · 设计草案 / Design draft**

## 范围 / Scope

让频道入站、设备兑换和用户停用在生产入口应用同一套当前主体状态，让现有群组绑定正确反映房间名册变化。新建 `thread` 绑定返回明确错误，存量绑定继续支持查看和解绑。Core 保持权限与持久化权威，Panel 通过现有项目 RPC 调用。本轮沿用既有 Capability、用户、配对和房间模型。

Apply current principal state across production channel ingress, device exchange, and user deactivation. Keep group bindings aligned with room roster changes. Return a clear error for new `thread` bindings and retain listing and removal for saved bindings. Core owns authorization and persistence. Panel calls the existing project RPCs. The work reuses the existing Capability, user, pairing, and room models.

## 架构映射 / Architecture mapping

| 维度 / Area | qm `144fd5d54` | Aleph 与实施决策 / Aleph decision |
| --- | --- | --- |
| 频道授权与归属 / Channel grants and ownership | `0ef4014d3` 把 persona 固定在已有频道 grant 上，移除 grant 同步解除固定。 / Persona pins are tied to channel grants. | 复用 `PairingStore` 上已有的 sender → user 关系，从同一份配对记录取得许可与归属。保留频道配置对执行 tier 的既有定义。 / Use the same pairing record for admission and attribution. Preserve configured execution tiers. |
| 运行时主体检查 / Runtime principal checks | `e628d56b6` 按 actor authority 约束 stop、goal、swarm。 / Runtime operations are scoped to actor authority. | 复用用户状态和房间名册，验证授权在入口和实际投递时生效。 / Reuse user status and room membership at admission and delivery. |
| 撤权回执 / Revocation receipts | `89e806814` 用同一 offboarding 计划生成预览和执行结果，并逐项记录失败。 / Offboarding reports the outcome of individual operations. | 沿用 `users.get` 预览、`users.update` 回执与审计，清理失败时保留失败或未知信息，访问判断继续由当前主体状态决定。 / Keep existing previews, receipts, and audit. Preserve failure or unknown outcomes while access follows current principal state. |
| 房间事件 / Room events | `01d1a4ac7` 保持跨 scope 结果的来源和归属。 / Cross-scope results retain provenance. | 复用 `ScopeAttribution`、`projects::roster` 和 `CapabilityEventAudience`。群组会话以房间为共享范围，每条消息保留作者。 / Reuse typed attribution, the roster, and capability audiences. The room owns shared visibility and each message retains its author. |

先打通现有授权路径，再改正创建入口。配对库和用户库的协调采用现有用户锁与实时检查，保留各自的存储边界。这个选择仍需要为两库清理失败保留可诊断回执。完整线程支持需要各频道的线程标识、路由键和旧会话迁移，留给独立设计。

Wire existing authority before changing creation affordances. The existing user lock and live checks coordinate distinct pairing and user stores. Cleanup across stores still needs diagnosable receipts. Full thread support needs a separate design for channel thread identities, routing keys, and conversation migration.

## 频道身份和停用 / Channel identity and deactivation

1. 把配对查询的缺席与失败分别表达为成功空值与错误。对依赖历史配对放行的入站，从同一条记录确认审批及主体，旧记录中空主体仍按既有兼容语义处理。其他入站继续走明确配置的开放、允许列表或群组政策，已查到的绑定主体仍参与作用域和作者归属。查询错误停止该次入站。将解析结果送入现有执行上下文，指令和模型执行都使用同一授权事实。
2. 让 `handle_approve` 在绑定用户时复用 `users.update` 的每用户协调边界，覆盖活跃状态检查与配对写入。入站消费绑定时检查同一 `SecurityStore` 的实时用户状态，非活跃、缺席或查询失败均拒绝。授权点完成后已经开始的执行沿用现有生命周期机制。停用清扫跨库，回执仍如实反映结果。保持既有 reactivation 行为，已撤销配对由管理员重新授权。
3. 保留 Config、Paired、Open 原有的渠道执行约束。替换执行器内基于空值重推身份的旧路径。配对管理和鉴权测试使用成功空主体、有效主体、停用主体、存储错误各自的明确预期。

1. Represent absence and store failure separately. When admission relies on pairing, derive approval and attribution from one record. Legacy rows with a null principal keep their compatibility semantics. Configured open, allowlist, and group policies remain in force, and a resolved binding supplies scope and authorship. Lookup failure stops the turn. Carry the resolved authorization facts to both command and model execution.
2. Reuse the existing per-user coordination shared with `users.update` around the bound approval's active-state check and pairing write. Check the bound principal against live `SecurityStore` state at channel admission. Inactive principals, missing users, and lookup errors deny admission. Work already admitted follows the existing lifecycle mechanism. Preserve truthful cleanup receipts and current reactivation semantics. A revoked pairing requires a new approval.
3. Preserve the channel's existing Config, Paired, and Open execution constraints. Remove the executor's superseded nullable identity lookup when the resolved admission context takes over. Cover legacy, active, inactive, and store-error outcomes separately.

## 设备票据 / Device tickets

复用 `SecurityStore` 已有的兑换事务，让 WebSocket 和 `web_v1` 使用同一条持久化管线。票据检查、目标设备类型检查、活跃主体检查、设备写入、token 签发和票据消费是一笔事务，任一步失败则整体回滚。WebSocket 保留调用方传入的设备 ID 与名称及现有 Panel 重配对规则。`web_v1` 继续只接收绑定用户的票据并由服务端生成设备 ID。旧式未绑定票据沿用现有有效归属规则，优先保留设备已有的主体，确实未绑定时使用 `u-owner`。事务内用最终有效主体检查活跃状态。复用现有 token TTL、撤权规则和错误语义，连接时继续按设备和用户的实时状态鉴权。删除被统一事务替换的分段写入路径。

Reuse the existing `SecurityStore` exchange transaction as the persistence path for WebSocket and `web_v1`. The transaction covers ticket validity, device type, active principal, device persistence, token issuance, and ticket consumption. Any failure rolls back the entire exchange. WebSocket keeps supplied device IDs and names and the existing Panel re-pairing rules. `web_v1` continues to require a user-bound ticket and generate the device ID. For legacy unbound tickets, retain the existing device's principal when present and use `u-owner` for an unbound device. Check the effective principal inside the transaction. Keep current token TTL, revocation behavior, and error semantics. Connections still validate current device and user status. Remove the superseded split-write path.

## 房间绑定与事件 / Room bindings and events

Core 在 `projects.channel.bind` 的持久化和通知之前验证当前可路由的绑定类型。Panel 创建表单只提供可用类型，其他创建入口提交同一 Core 检查。保留共享协议的 `BindingPeerKind::Thread`、旧记录展示及解绑能力。群组入站继续走 `src/projects/binding.rs` 的键归一化与现有房间认领路径。群策略只允许处理该频道消息。对 `BoundConversation`，现有 `scope_for_session` 只为通过名册可见性检查的已归属主体提升到房间作用域。已归属的非成员保留个人作用域，无归属消息保留 `None`，身份解析不会为其生成房间作者或补 owner 归属。会话和事件授权继续读取名册与当前会话归属。`projects.changed` 的定向名册刷新与房间内容事件的受众语义分别按现有契约验证。

Validate binding kinds supported by production routing in Core before `projects.channel.bind` persists or publishes changes. Panel offers the supported kinds for creation, and other clients submit to the same Core check. Keep `BindingPeerKind::Thread` in the wire contract and retain display and removal of stored thread bindings. Group ingress continues to use existing key normalization and room claims. Group policy admits the channel message. For a `BoundConversation`, the existing `scope_for_session` promotes a resolved principal to room scope only when the roster admits them. An attributed non-member keeps their personal scope and an unattributed message keeps `None`. Identity resolution assigns neither a room author nor an owner attribution to an unattributed message. Session and event authorization continue to read the roster and current session attribution. Verify targeted `projects.changed` roster updates and room content delivery under their existing audience contracts.

## 验收 / Acceptance

- 通过频道正常入口确认绑定主体的 scope、作者和房间可见性。用测试替身覆盖配对读取失败、用户状态读取失败以及停用绑定，检查请求不会交给指令或模型处理。验证旧配对和现有配置策略，覆盖绑定群组中尚无 Aleph 归属的发送者，以及已归属的非成员。 / Verify bound scope, authorship, and room visibility through normal channel ingress. Use test doubles for pairing read errors, user-state read errors, and inactive bindings and assert that neither command nor model execution receives the request. Cover legacy pairings and configured policies, including an unattributed sender and an attributed non-member in a bound group.
- 验证审批与停用完成后的持久状态及停用回执。设备兑换覆盖两类入口的正常结果、同一票据一次成功、签发失败回滚、现有设备冲突、旧未绑定票据及当前用户状态。用受控测试替身验证错误边界。 / Verify persisted approval and deactivation outcomes and deactivation receipts. Cover successful exchange at both entry points, one success per ticket, token write rollback, existing-device conflicts, legacy unbound tickets, and current user status. Use controlled test doubles for error boundaries.
- 通过 `qa/rooms_channel_bind` 的真实 Gateway 验证群组入站。移除成员后，被移除者收到定向刷新，随后失去房间会话列表和内容投递。留任成员继续访问，与房间无关的用户仍被隔离。通过 RPC 验证新线程绑定返回错误且无写入，存量线程记录可列出及解绑。 / Use `qa/rooms_channel_bind` with a real Gateway for group ingress. A removed member receives the targeted refresh and loses both room session listing and subsequent content delivery. A remaining member retains access and an unrelated user stays isolated. Verify that a new thread binding returns an error without persisting and that existing thread bindings can be listed and removed.
- 验证 Rust 定向测试、共享 Panel 构建或检查，以及新分支二进制的适用 QA。校对 `FEATURE_LOCATOR.md`、`SECURITY.md` 和受影响的参考文档，并标明代码和真实 QA 分别验证的契约。 / Run targeted Rust tests, build or check the shared Panel, and run applicable QA against the branch binary. Reconcile `FEATURE_LOCATOR.md`, `SECURITY.md`, and affected references with current implementation and QA evidence.
