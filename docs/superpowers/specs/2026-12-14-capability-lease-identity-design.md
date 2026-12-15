# 同 ID 换装时的租约隔离 / Lease isolation across same-ID replacement

设计基线为 Aleph `226947e2de34125cbf28a218137e26725cd75d9d`，参考 pi `8d91521bf51a18cb362bfc651ea483bcc92a6914`。本文描述目标和验收方法，实施报告另记实测结果。

These revisions identify the Aleph baseline and the pi reference. This design defines the contract. The run report will record measurements.

## 目标与范围 / Intent and scope

模型决定如何推理和恢复。Harness 驱动回合，Core 管理记忆、上下文、工具和权限。Zahir 提供作用域视图和租约校验。每个来源负责装配、发布和退役自己的实现。复用现有安装、卸载、替换和启停入口。保留需要重启的回执、原有协议和权限边界。此次不新增统一管理界面、插件协议、注册表或模型决策逻辑。

The model chooses how to reason and recover. The Harness runs turns. Core owns memory, context, tools and access control. Zahir provides scoped views and lease validation. Sources publish and retire implementations through their existing controls. Preserve restart receipts, wire formats and permissions. This work adds no management UI, plugin protocol, registry or model decisions.

## 方案 / Approaches

| 方案 / Approach | 取舍 / Trade-off |
| --- | --- |
| 用户选择按来源绑定，统一验收 / Selected by the user, bind at each source and test one contract | 复用注册令牌、所有者代次和捕获的对象。每条调用路径须证明隔离。 / Reuse registration tokens, owner generations and captured objects. Each path must prove isolation. |
| 统一可执行租约类型 / One executable lease type | 编译器能约束更多调用点，代价是迁移同步、异步、流式和延迟启动路径，发现类资源仍须单独处理。 / Stronger static checks require migrating sync, async, streaming and lazy paths. Discovery still needs separate handling. |

pi 的 `packages/agent/src/agent-loop.ts` 在 `prepareToolCall` 查找工具并保存对象，随后调用 `prepared.tool.execute`。`packages/coding-agent/src/core/agent-session.ts` 的 `reload` 拒绝在流式响应或压缩中重载，再使旧 runner 失效。Aleph 沿用捕获对象的做法，保留已有的并发替换能力。

pi captures a tool during preparation and executes that object. Its session rejects reload while streaming or compacting and invalidates the previous runner. Aleph can retain the captured object while supporting concurrent replacement.

## 调用契约 / Call contract

**以首次捕获执行绑定为界。** [调度器](../../../src/tools/scoped/mod.rs) 查询并发声明只用于分组。排队本身不持有执行租约。若替换发生在首次捕获之前，只有原来源、声明契约、可见性、权限和最终输入的并发约束都允许时，才可首次绑定 B。若已经持有 A 的执行绑定，排队、审批和延迟轮询均不能将它换成 B。保留现有 Harness 调度方式。

**The first execution binding fixes the identity.** Scheduling reads a concurrency claim for grouping. Queueing alone holds no execution lease. A first capture after replacement can select B only if the source, declared contract, visibility, permissions and final concurrency checks allow it. A queued call already bound to A cannot switch to B. Keep the existing Harness scheduling model.

[调度与派发测试](../../../src/tools/scoped/tests.rs) 已分别覆盖同来源替换后首次捕获、调度后扩大并发声明、审批中替换。补测先分组再换装、并发声明不变且未捕获执行租约的组合，断言 A 执行零次、B 执行一次。声明扩大或已持有旧绑定时，两者均执行零次。

Existing tests separately cover initial capture after a same-source swap, a wider claim after scheduling and a swap during approval. Add the combined case with unchanged claims and no execution lease at the swap. Assert zero executions on A and one on B. A wider claim or a retired execution binding must yield zero on both.

1. 同一作用域中，A 和 B 可以有完全相同的公开 ID、描述符、版本和初始 Provider 代次。实例身份来自来源持有的注册或绑定。状态刷新可以保留未变化的绑定。卸载再装、回退和 A → B → A 必须使被移除的旧租约持续失效。
   Within one scope, A and B can share all public metadata and initial provider generations. The source identifies the registration. Unchanged bindings may survive refresh. Removal, rollback by reinstall and A → B → A can never revive a retired lease.
2. 以来源提交替换和实际执行准入的先后为准。替换先完成时，持有 A 的未准入调用必须失败，A、B 均无新增执行。包括等待审批、排队和延迟轮询的调用。冷启动只允许同一次声明在同一所有者代次内转为就绪。旧请求不得按名称重新解析后重试 B。
   Order replacement publication against execution admission at the source. If replacement wins, calls already bound to A fail before admission without invoking either instance. Cold activation may bind only the same declaration and owner generation. Never retry a stale request against B by name.
3. 已准入 A 的调用只能使用 A。沿用来源的完成、取消和结果交付规则。保留工具返回前的撤权复验、日志与输出扣留语义。已执行的副作用不得在 B 上重放。不得跨外部 I/O 持有注册表写锁。
   An admitted call stays on A. Preserve cancellation, completion and delivery rules, including tool revalidation, journaling and withheld output. Never replay an effect on B. Keep registry write locks out of external I/O.
4. 替换成功后的独立新请求按原选择规则重新解析并校验。允许调用 B 时必须命中 B 一次。卸载空窗和撤权期间不得调用。失败的原子发布保留原绑定，迟到的旧清理不得撤掉 B。其他作用域和未变更项不受影响。
   Resolve independent new requests under existing selection and authorization rules. An allowed single call reaches B exactly once. An absent or revoked binding cannot execute. Failed atomic publication preserves the original binding. Late cleanup cannot retire B. Preserve other scopes and unchanged entries.

## 核查与改动边界 / Coverage and change boundaries

先从 [CapabilityKind](../../../src/capability/descriptor.rs) 和实际生产注册点逐项登记来源、消费者、准入点和测试。按调用路径归类，同一后端的不同入口分别核对。仅发现的条目验证可见性和撤回，仅通知的条目核对订阅和退役。没有运行时入口的枚举值标明依据。保留需要重启的来源，核实其回执与进程边界。

Inventory every kind against production registrations, consumers, admission points and tests. Trace distinct callers even when they share a backend. Check discovery and withdrawal for metadata, subscription retirement for notifications, and restart receipts for startup bindings. Document unused kinds with source evidence.

| 核查入口 / Entry | 关键证据 / Evidence |
| --- | --- |
| [Tool](../../../src/tools/scoped/dispatch.rs)、插件、审批与回放 / Plugins, approvals and replay | 替换与卸载重装分测。核对处理器、冷启动、依赖资源及交付。 / Separate direct swaps from reinstall. Check handlers, activation, dependencies and delivery. |
| [Terminal、UI](../../../src/capability/special.rs)、Task、Agent、Skill | 核对命令、应答、路由、缓存和跨作用域撤回。 / Check commands, responses, routing, caches and scoped withdrawal. |
| [受管资源](../../../src/capability/resource_set.rs)、Memory、LLM、Embedding、Generation、Fetch | 检查真实传输绑定、默认选择、别名、迟到结果和流。 / Check transport bindings, defaults, aliases, late output and streams. |
| [MCP](../../../src/mcp/sampling_bridge.rs)、Search、Channel、Gateway | 核对连接与子项、采样、后台探测、旧实例派发和网络开关。 / Check connection and item identities, sampling, probes, retired dispatch and network toggles. |

首个待验证问题是 MCP 采样。启动代码将 `default_provider()` 返回的实例装入一次性槽，`serve_sampling` 持续读取该实例。先复现实例轮换后的独立新请求。若失败，优先让槽保存现有 [DefaultProviderHandle](../../../src/providers/default_handle.rs)，每次独立请求只取一次当前实例，保留其准入检查。维持公开注册接口的兼容性和缺省拒绝。禁止把旧实例的失败转换成透明重试。该假设尚未实测。

Start with MCP sampling. Startup installs the result of `default_provider()` once. `serve_sampling` reads that instance. Reproduce a fresh request after rotation. If it fails, prefer holding the existing default resolver and capturing one provider per request. Preserve provider admission, compatibility for public registration and denial when missing. An old call cannot retry through the resolver. This is an untested hypothesis.

## 实施顺序与验收 / Sequence and acceptance

以下验证方法由设计者提出。实现者可选择最小夹具、局部类型、同步原语与分析器。改动范围由复现结果决定。每一项都要记录提交、命令、负载、失败数和原始证据位置。

The following methods are design proposals. The builder selects fixtures, local types, synchronization and profilers. Reproductions determine changes. Record commits, commands, workload, failures and evidence paths for each step.

1. 冻结来源清单和基线。复用现有夹具，用信号控制准入与替换顺序。分别计数 A 和 B 收到的请求、执行和交付。给未覆盖的路径补测试。用已知失效的对照验证测试能检出错派。先接通已有模块，再删除被取代的路径。正确性改动须有失败复现。纯性能改动须有独立剖析与等价负载复测。删除冗余实现须核对消费者和行为。
   Freeze the inventory and baseline. Use deterministic barriers and separate counters for receipt, execution and delivery. Fill gaps and check that the tests detect deliberate misrouting in a control. Wire existing components first and remove superseded paths. Reproduce failures before fixing them. Profile and retest optimizations under equivalent load. Check callers and behavior before deleting redundant implementations.
2. 分来源提交并验证。复跑相关 Rust 测试和 [仓库门禁](../../../.github/workflows/repo-contracts.yml)。将可重复的回归接入已有自动检查。保留 Harness 文件清单、行数和后端依赖检查。对照实际代码校订 [定位表](../../reference/FEATURE_LOCATOR.md) 和对应 reference 文档，区分历史方案与已落地行为。
   Verify each source separately. Run the relevant Rust tests and repository checks. Automate reproducible regressions and preserve the Harness checks. Reconcile the locator and affected reference pages with live code and label historical proposals.
3. 在隔离目录启动同一 Core，网络关闭时先验证 Desktop IPC，经 IPC 启用 `gateway:network`。配对 WebSocket 后并发运行两路请求，覆盖替换期间及确认后的首次读取。关闭网络后再次验证 IPC。复用 [双通道驱动](../../../qa/zahir_provider_dual.py) 和 [启动流程](../../../qa/auto_mode_dual.py)。断言两端各自的预期结果，并核对服务端执行记录。内部租约用 Rust 测试覆盖，保持协议不变。
   Start one isolated Core with networking off. Confirm Desktop IPC before enabling `gateway:network` over IPC. Pair WebSocket and drive both transports concurrently during and after replacement. Disable networking and verify IPC again. Compare each response with expected state and server execution records. Exercise internal leases in Rust without changing the wire protocol.
4. 对每条改动的执行路径，用等价本地后端比较成功调用的端到端延迟。将替换提交到首次成功调用的延迟、拒绝耗时和吞吐量单列。相同构建参数、输入和并发，至少五对交替运行，每侧每轮预热五次、采样三十次。报告每轮 p50、p95、中位数及范围。独立采样定位瓶颈。错误、缺失工作、噪声覆盖差值或无法确认瓶颈时，不宣称提速。
   Compare end-to-end successful calls on each changed path using equivalent local backends. Separate replacement-to-first-success, rejection time and throughput. Match build settings, inputs and concurrency. Run at least five alternating pairs with five warmups and thirty samples per side per round. Report per-round p50 and p95, medians and ranges. Profile separately. Errors, skipped work, noise or an unknown limiter preclude a speed claim.
5. 目标是同等成功工作量的中位延迟降至基线的 1%，生产代码行数降至一半。按基线先冻结涉及的生产模块清单，计入新增、删除和移出的实现。生产文件全文计行，单列测试、文档、生成物和 Harness 原有预算。若某场景基线无法成功执行，报告功能恢复，另选双方均成功的等价路径计时。对未达标项如实报告差距，撤回无收益的纯优化，保留验证过的正确性修复。
   The targets are 1% of baseline median latency for equivalent successful work and half the production lines. Freeze the module list before changes. Count whole production files, including additions, deletions and moved logic. Report test files, docs, generated files and the Harness budget separately. Report restored functionality separately when the baseline fails. Time only equivalent successful paths. Report shortfalls, discard unhelpful optimizations and retain verified correctness fixes.
