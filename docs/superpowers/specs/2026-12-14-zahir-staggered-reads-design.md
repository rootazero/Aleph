# Zahir 错峰发现设计 / Staggered discovery design

2026-12-14 · `4a9b4a10b51ac1e68391167c2d0d5efee90b3e96` · 待批准 / Awaiting approval

## 决策 / Decision

建议保留 A 作为对照，先试 B，随后独立筛选 C、D。E 需要单独批准实服判据。当前只提交调查材料。每个实验都从 A 起步，不叠加改动。任何路线未达门槛均保留 A。详细数据见[原版实测](../runs/2026-12-14-zahir-staggered-reads.md)。

Keep A as the control. Screen B first, then C and D independently. E needs a separate decision on the live metric. Only the investigation is ready for review. Start each experiment at A. Default to A if none qualify. See the [baseline results](../runs/2026-12-14-zahir-staggered-reads.md).

目标是缩短 Search 更新时一次合法发现的 p95 和 p99，同时保留完整结果与写入语义。千行三读同步起跑时，6,000 次读全旧。错峰时 2,282 次读到新批。按新旧批各半重算，错峰 p95 低于同步全旧，p99 默认更高、额外挂载舍入后相同。同步缺少新批，无法等权比较。按请求扣除取锁区间后，两种挂载均未达到双尾减半。独立两写两读实服诊断有两次早期取锁与写锁重叠。一写三读实服仅最长早期取锁和最终取锁可核对，均未发现交集，其他取锁无法排除。当前证据不支持改变发布结构、锁顺序或调度。

Reduce p95 and p99 for one authorized discovery during Search updates. Keep complete results and write semantics. All 6,000 simultaneous reads saw the previous batch. Of the staggered reads, 2,282 saw the new batch. Equal batch weights yield lower p95, higher default p99 and equal rounded extra p99 against the all-old sync group. Sync lacks new reads for a matched comparison. Neither mount halved both tails after per-request acquisition deductions. Two early acquisitions overlapped writer holds with two live writers and two readers. For one live writer and three readers, only the longest early and the final acquisition had boundaries. Neither showed an intersection. Other attempts remain unresolved. Keep publication, lock order and scheduling unchanged.

## 方案 / Approaches

| 版本 / Arm | 改动与验证 / Change and check | 风险与停止条件 / Risk and stop condition |
|---|---|---|
| A | 冻结实现，保持 `describe_owned_consistent` → `wire_descriptor` → `encode_descriptions`。Keep the frozen implementation. | 无新增状态。若收益不稳定，选择 A。No added state. Keep on inconclusive evidence. |
| B | `src/gateway/handlers/capabilities.rs` 直接把每行放进最终 `Vec<Value>`。用同一个行构造函数处理 special、独立状态与 owned 资源，去掉仅用于再次拆开的 `CapabilityDescription` 暂存。Build final rows once for every source and remove the intermediate staging vector in this handler. | 保持装配顺序、错误返回、所有字段和剩余调用方。Rust 可能已复用原分配，不预设收益。Preserve order, errors, fields and other callers. The allocator may already reuse storage. |
| C | 仅在 `wire_descriptor` 把 kind 和 lifetime 的 Debug 格式化替换为穷尽匹配的静态拼写，再构造 JSON 字符串。Only replace the two Debug format operations with exhaustive spellings. | 锁定 12 种 kind 和 5 种 lifetime 的现有拼写，不加通配分支。若新增重复映射成本过高即放弃。Check all spellings against existing Debug output. Reject maintenance duplication without a clear return. |
| D | 审计 `ResourceDescription` 消费者。若全部只需 ID、kind、schema 引用信息、revision、lifetime、facets，将内部发现行的描述符缩到这些字段。保留 contract、source、status 和完整排序键。Project only consumed fields into the existing internal row after all checks. Keep the contract, source, status and sort keys. | 任一使用方需要完整描述符、必须新增第二条查询路径或把 JSON 工作移入锁内即停止。Stop if a caller needs the full descriptor, a second query path or in-lock JSON work. |
| E | `src/gateway/server/connection/dispatch.rs` 在中间件返回后，消费成功响应，把现有 result 和 id 移入含 traceparent 的顶层对象。错误及非标准组合仍走当前路径。Move an owned success result and id into the traced envelope after middleware. Keep the existing fallback for errors and irregular responses. | 影响共享 WebSocket 路径。内部 `to_vec` 完全不经过这里。单独实服验收，不能用内部结果保留 E。Shared WebSocket boundary. Internal timing bypasses it. Require a distinct live decision. |

B 优先，因为触及一个装配点，删除中间表示，容易逐字节对照。不能把 46% 的响应准备全部算给 B。E 针对重复构造。优化离线夹具中，固定千行成功载荷的 `to_value` 产生 42,009 次分配调用。该对照省略 traceparent，也没有测 E。若只批准内部主测，E 留作后续。写侧预检复用须另案验证凭据、策略、授权、持久化漂移和失败恢复。

Try B first for its local scope, removable intermediate representation and direct byte comparison. The 46% preparation share covers far more than B. E targets a repeated conversion. In the optimized offline fixture, `to_value` on the fixed thousand-row success payload made 42,009 allocation calls. The control omitted traceparent and did not measure E. Defer E unless the live experiment is approved. Preflight reuse needs a separate design covering credentials, policy, authorization, persistence drift and recovery.

## 不变量 / Invariants

Core 独占状态与授权。不得新增宿主缓存、权限捷径、订阅、线程或依赖。保留签发树、OwnerRef、生命周期、可见性、两类 nonce、令牌与租约检查、过期过滤、预检、回滚、耗尽、错误优先级与通知。保持每次提交完整，不能用 cursor 代替目录版本。保留 Channel 发布目标、同一截止时间、状态合并前后重验和重试。保留 `provider_status` 来源优先级、schema、指纹、facets、特殊项顺序、成员与操作员差异和 `computer_use_provider`。

Core owns state and authority. Add no host cache, permission shortcut, subscription, thread or dependency. Preserve issuer identity, OwnerRef, lifetime, visibility, both nonces, token and lease checks, expiry, preflight, rollback, exhaustion, error precedence and notifications. Verify each complete commit independently of the special cursor. Keep Channel targets, one deadline, rechecks around status merging and retries. Keep status precedence, schemas, fingerprints, facets, special order, role differences and the computer-use field.

对 A 做差分测试。覆盖空结果、错误、混合资源与特殊项、撤回、权限变更、交错重发和跨实例。固定 request id 和 trace 上下文后逐字节对照，复核完整有序 ID、版本向量、摘要与 cursor。E 另验缺失和 null id、各类 id、无 result、有 error.data、voice 字节预算、traceparent、序列化失败语义和其他 RPC。先以变异证明门禁会失败。独立复查跨 Facade 租约与刷新失败记录，保持其基线差异可见，禁止借实验改变契约。

Use differential tests against A for empty and mixed replies, errors, specials, withdrawals, authorization changes, overlapping updates and instance boundaries. Fix the request id and trace context. Compare bytes, ordered IDs, version vectors, digest and cursor. E must cover absent, null and typed IDs, absent result, error data, voice byte budgets, trace propagation, serialization failures and adjacent RPCs. Prove rejection with mutations first. Track foreign lease acceptance and failed refresh separately. Leave those contracts intact.

补充的六读实服诊断记录到 11 次早期取锁与写锁重叠。独立 Channel 对照中，60 个正式变更窗口有 9 个包含两次匿名提交，严格回放拒绝该组。B、C、D 不改变发布或重试。审批后的差分测试须保留严格拒绝反例，逐次记录提交来源与映射版本，才能判断新增差异。原始匿名事件不支持归因到单条配置请求。

Six-reader live diagnostics found 11 overlaps at early acquisitions. Strict replay rejected the separate Channel series because 9 of 60 measured windows contained two anonymous commits. B, C and D leave publication and retries unchanged. Retain the rejection case and capture source and mapping revisions per attempt before attributing differences. Anonymous events alone cannot identify the originating mutation.

## 构建与身份核对 / Build and identity checks

唯一生产输入为本页起点的 Git 导出加一份已批准的独立 diff。按版本重建干净的普通、诊断和实服源码目录，固定两个 gitlink。先比较完整源码清单与 A 的差异，再加测试入口和诊断补丁。禁止从活动工作树与旧 catalog 副本混取文件。存储每层 diff、各文件散列、rustc 参数和二进制散列。去掉测试和诊断层后，差异必须逐字节还原批准的生产 diff。最终保留版本再次核对。测试工具放独立提交，交付可重建的最小生成器、回放与反例。冻结记录的 SHA-256 见实测报告。

Export the stated commit with its two gitlinks and exactly one approved production diff per arm. Produce clean plain, diagnostic and server trees. Check the complete source manifest against A before adding the test entry point and instrumentation. Never mix the live checkout and stale catalog copies. Record each diff, file hashes, compiler arguments and executable hashes. Removing test and diagnostic layers must recover exactly the production diff. Repeat at retention. Deliver a minimal reproducible generator, replay and counterexamples in a separate tooling commit. The report identifies the frozen records by SHA-256.

允许按版本改诊断锚点。逐点断言命中数并用缺失和重复锚点反例验收。B 合并阶段后只比较共同的装配外边界，旧分项标未知。E 移除的步骤标缺席。禁止用插桩解释无法对齐的差额。使用稳定的 Operator 可见域，内部无成员 scope，实服为授权操作员。记录身份类别和可见行集，不记录凭据。Member 和受限查询独立回归。仅比较同一夹具的 A 与候选。

Adapt diagnostic anchors per arm. Assert exact counts and reject missing or duplicate anchors. For B, compare only the common outer assembly interval and mark obsolete splits unknown. Mark removed work absent for E. Exclude unmatched intervals from attribution. Keep operator visibility, with no member scope internally and an authorized operator in live QA. Record role class and visible rows without credentials. Regress member and restricted queries separately. Compare only within matched fixtures.

C 仍分配持有字符串，只检验格式化 CPU 是否减少。D 仅在 Facade 最终授权后投影，保留 ID 两部分和实例代次，不跨 await 携带未授权数据。B 在 `describe_owned_consistent` 成功返回后才装配 owned 行。E 仅改 `process_request_with_context` 的公共成功出口，保留 id 缺失时的 null、原键序和 traceparent 同级位置，保留原 `to_value` 失败返回 null 和编码失败返回空串的语义。若不能保持逐字节一致就撤回。

C still allocates an owned string. Test only the formatting work. D projects inside the Facade after final authorization. Retain both ID parts and instance generation. Carry no unauthorized data across an await. B assembles owned rows only after successful consistent discovery. E changes the shared success exit in `process_request_with_context` only. Preserve a null absent id, key order, traceparent position, null on value failure and empty string on encoding failure. Reject any byte drift.

## 取舍规则 / Selection rules

沿用 `protocol.md` 和 `supplement.md`，校准、种子、排除和停止规则不改。两种挂载各自以千行全量更新一写三读自然错峰为主测，从调用 `describe_mounted` 前至 `to_vec` 返回，含编码，不含 E 的分发阶段。同步、无写、平衡新旧批、计划起点与实际起点分别报告。每臂各建同参数优化版和独立诊断版。先完成全部构建。每格预热 5 次，主测每进程 100 轮，交替反序。先筛 5 对，每个主指标至少胜 4 对才继续。正式 20 对及新进程 5 对分别至少胜 16 与 4 对。1% 内平，进程配对比值中位改善至少为 10% 和两倍 A/A 噪声中的较大值，配对重采样 95% 上界小于 1。当前双尾门槛按表中原值计算，默认约 12% 和 10%，额外约 19.7% 和 33.0%。写 p95、CPU、RSS、同步和相邻查询的中位回退不超过 5%。任何错误或完整性退化淘汰。每臂先保存 diff、二进制哈希、原始数据和失败再撤回。若多个通过，按最弱主指标改善、复杂度、影响范围依次选择一个。

Reuse the frozen protocol and supplement. Keep calibration, seed, exclusion and stop rules. Use staggered 1,000-row full changes with one writer and three readers per mount. Time from immediately before `describe_mounted` through the return of `to_vec`, excluding E’s dispatch work. Report simultaneous, idle, balanced batches and planned versus actual clocks separately. Finish matching optimized and diagnostic builds before timing. Use 5 warmups, 100 primary rounds per process and alternating order. Require 4 wins in 5 screening pairs on each primary metric, then 16 of 20 and 4 of 5 fresh pairs. Ties within 1%. Require a median reduction at least as large as 10% and twice the A/A floor, with paired bootstrap 95% upper ratio below 1. Use unrounded table values. Allow at most 5% median regression on writer p95, CPU, RSS, simultaneous and adjacent paths. Reject any correctness regression. Save each diff, hashes, data and failures before withdrawal. Break ties by weakest primary improvement, complexity and scope.

四项必须同时通过。沿用本轮 `tables-2/pairs.tsv` 中 `stagger` 的 D 行作为下限，禁止用新 A/A 降低门槛。重测若噪声更大，按更严值。微测只解释机制，不能代替五对初筛。与同批现编 A 比较，原版固定载荷仅用于回放。差分测试与最小变异样本随相应候选入仓，结果续写原版报告。保留版本按任务说明第十五节重跑原版全部门禁，独立记录旧夹具错误。

Pass all four metrics together. Freeze the staggered D rows in `tables-2/pairs.tsv` as lower bounds. A new A/A can raise the floor only. Microbenchmarks explain mechanisms and cannot replace five screening pairs. Compare to a freshly compiled matching A. Use historical payloads for replay only. Commit differential tests and minimal mutants with the corresponding arm. Append results to the baseline report. Rerun all section 15 gates for a retained arm and record legacy fixture errors separately.

C 保持 A 的 `Ui` 拼写。`UI` 是常量别名。`policy.rs` 继续使用现有 Debug，不改变策略匹配。枚举差分同时核对策略和线上拼写。D 不删除任何协议字段。历史夹具仅作只读输入。B、C、D 的审批范围不含 E 或写侧。实测未过门槛时保留 A 是有效结果。

Keep A’s `Ui` spelling. `UI` is an alias. Leave policy Debug matching unchanged and check both paths against all variants. D preserves every wire field. Treat historical fixtures as read-only inputs. Approval for B, C and D excludes E and write changes. Retaining A is a valid outcome.

E 的独立建议是先单独冻结优化实服的两种挂载、连接布局及相邻 RPC，重新校准并做 A/A。使用客户端实际发起至解析完成和同一优化服务端的无内部插桩外部测量，采用相同统计门槛。若不能证明两种真实挂载等价于约定条件，停止 E。内部主指标和实服结果分表，禁止更换本轮判据。构建脚本和测试组织留给实施者。所有生产实验须经批准。

For E, first freeze both live mount fixtures, connections and adjacent RPCs. Recalibrate and run A/A on an optimized live server. Apply the same statistical gates to uninstrumented client start through parse completion. Stop E if either fixture cannot reproduce its intended mount. Report live results separately and retain the original internal criteria. The builder chooses scripts and test organization. All production experiments require approval.
