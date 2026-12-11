# Hook runtime convergence / Hook 运行时收敛

2026-12-10 · Baseline / 基线 `4352331923` · Branch / 分支 `codex/hook-runtime-convergence`

## Intent / 目标

Restore production delivery for accepted Hook registrations, then reduce the work Aleph performs at each dispatch. Keep configuration, ordering, consent and mutation semantics compatible. Use runnable tests and paired measurements to evaluate the 100× latency and 50% source-size goals. Report scope, measurements and limits for each result.

先让生产入口兑现已接受的 Hook 注册，再降低单次派发成本。保留既有配置、顺序、同意和改写语义。用可运行测试和配对基准检验 100 倍延迟改善与代码减半的目标，并说明每项结果的测量范围与约束。

## Approaches / 方案

| Approach / 方案 | Trade-off / 取舍 |
| --- | --- |
| **Runtime first, capability second / 先运行时、后 Capability** | Use the existing registry, dispatchers and consent path to establish a measured production baseline and compatibility contract. Then use that contract to validate a typed Capability integration separately. The user selected this route. / 先基于现有注册表、派发和同意路径建立可测量的生产实现与兼容契约，再据此单独验证类型化 Capability 接线。用户已选定。 |
| Runtime and typed Capability together / 同批完成运行时与类型化 Capability | Expose the typed surface earlier. Dispatcher, bootstrap, loading, scope and revocation changes would land together, making semantic and performance differences harder to attribute. / 更早提供类型化接口，同时改变派发、启动、加载、作用域和撤销路径，增加行为与性能差异的归因成本。 |

## Evidence / 现有证据

| Source / 来源 | Finding / 结论 |
| --- | --- |
| [Claude Code Hook reference](https://code.claude.com/docs/en/hooks) · v2.1.341 | Event-specific input and outcome rules, with parallel execution of matching hooks at most events. Aleph retains the registration alias in command inputs and its own ordered rewrite chain. / 输入和退出效果由事件定义，大部分事件并行执行匹配的 Hook。Aleph 保留命令输入中的注册别名和既有顺序改写链。 |
| [DeepSeek Harness Claude Code bridge](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/experimental/hooks-claude-code/src/index.ts) | The bridge maps a shared output codec to typed interception points and runs actions in config order. `updatedInput` is parsed and reported as unsupported. Aleph already reapplies the permission gates after a rewrite. / 此桥把共享输出协议映射到类型化拦截点，按配置顺序运行。桥会解析 `updatedInput` 并提示暂不支持。Aleph 已将改写后的输入重新送过授权。 |
| [Hermes Agent plugin dispatcher](https://github.com/NousResearch/hermes-agent/blob/3455c36b82cdd74ecbeaad52f2e1e4f081d38806/hermes_cli/plugins_dispatch.py) | Policy and observer callbacks have distinct failure behavior. Preserve Aleph's separate tool, observer and Stop failure policies. / 策略回调与观察回调有不同失败语义。保留 Aleph 的工具拦截、观察和 Stop 处理策略。 |
| Aleph executor / Aleph 执行器 | `HookExecutor` derives `Clone` over the full registration and matcher collections. `hook_executor_for_memo` clones it per tool phase even when the registered events are unrelated. Interceptors scan and sort at dispatch; observers scan before launching. / `HookExecutor` 派生的 `Clone` 复制注册集合和 matcher。工具每个阶段绑定 memo 时复制执行器，即使注册事件与该阶段无关。interceptor 派发时扫描和排序，observer 启动前扫描。 |
| Aleph delivery / Aleph 派发 | `BeforeAgentStart`, `UserPromptSubmit` and `BeforeToolCall` load observer registrations and have zero observer dispatch sites. Their interceptor calls satisfy the event-only census. / 三个事件接受 observer 注册，生产 observer 入口均为零，现有 interceptor 调用已满足按事件检查的 census。 |
| Aleph baseline / Aleph 基线 | `aleph-slot-api` `hook_compat` 20/20. Core hook tests returned 215 passes and 3 failures at both one and four test threads. The census and alias tests miss four live observer events. Both outbound-message tags reach `fire_global_observer` through the `event` binding in `src/gateway/channel_registry.rs::observe_message_delivery`. The Gateway tags reach that dispatcher through callbacks in `src/bin/aleph-server/commands/start/mod.rs`. The startup ownership guard still expects the removed `bundled_content_only` argument. / 槽位兼容测试 20/20。核心 Hook 单测用 1 和 4 线程各跑一次，均为 215 通过、3 失败。census 与别名检查漏识别四个在线 observer 事件。发送前后两个消息事件经 `src/gateway/channel_registry.rs::observe_message_delivery` 的 `event` 变量进入 `fire_global_observer`，Gateway 两个事件通过 `src/bin/aleph-server/commands/start/mod.rs` 的回调进入同一派发器。启动所有权守卫仍要求已删除的参数 `bundled_content_only`。 |

The specified `/Volumes/TBU4/Github` volume was unavailable. The comparison uses pinned public source and official Claude Code behavior docs. The Hermes row uses `NousResearch/hermes-agent` as a substitute for the local `hermes-harness` checkout. AST graph refreshes covered 81 Aleph files and public reference hook source. / 指定卷当前不可访问。对照采用固定版本公开源码与 Claude Code 官方行为文档，Hermes 用上述公开项目替代本地 `hermes-harness` 检出。已刷新 Aleph 81 个文件和公开参考 Hook 源码的 AST 图谱。

## First stage / 第一批

**Delivery / 接线.** Use the same awaited observer-then-interceptor sequence already used by `SessionStart`, post-tool phases and `BeforeCompaction`. Each new observer receives the event context before any interceptor rewrite. `BeforeToolCall` stays inside the existing pre-tool Hook seam after the current approval gates. The observer receives the original approved input, contributes no decision or rewrite, and retains action-level consent and plugin ownership checks. If the interception later denies the operation, the observer has recorded the occurrence of the pre-tool event. Observer-only events continue to use the observer dispatcher. Keep the unconditional event wait and the existing timeout model for observer actions, including their effect on the latency of a configured observer.

复用 `SessionStart`、工具后置阶段和 `BeforeCompaction` 已有的调用顺序，先等待 observer，再执行 interceptor。新接通的 observer 读取改写前上下文。`BeforeToolCall` 走现有工具授权之后的 Hook 入口，observer 读取该入口收到的原始已授权输入，继续逐动作检查 consent 和插件所有权，输出不会参与拦截决策或改写。如果 interceptor 随后拒绝工具调用，observer 已观察到前置事件。仅观察事件继续走原有派发器。observer 保留现有等待和动作超时语义，配置了 observer 的入口会承担相应等待时间。

**Publication and dispatch / 发布与派发.** `HookRegistry` stays the source of published registrations. Store immutable config, matcher and registration metadata together behind a shared handle. Build per-event observer and interceptor slices at construction and registry publication. Interceptors use stable effective priority and registration order, observers retain traversal order and parallel execution. Publish index and registrations together in the same generation. Preserve the legacy standalone constructor and mutators by rebuilding their private projection when edited. A memo sink belongs to the invocation handle. Check phase presence before constructing unused memo or event context where it is safe to do so. Matcher checks and visibility remain at dispatch, and ownership is rechecked before each action. Keep snapshot timing and the current transition barrier. Existing run snapshots retain their registration generation and consult live plugin authority. Retain ownership-denial rows and rejected rows with their current distinct behavior.

`HookRegistry` 继续持有发布权威。配置、matcher 与注册元数据放进同一个共享不可变结构。构造与发布时生成按事件分组的两类索引，interceptor 使用稳定的有效优先级和注册顺序，observer 保留遍历顺序及并行执行。索引和注册数据同代发布。独立构造器与已有变更接口更新自己的投影。memo sink 绑定调用句柄，能安全早退的位置先检查事件阶段，再构造 memo 和上下文。匹配和可见性在派发时完成，每个动作前重新核查所有权。保留现有快照时机和发布屏障，在途 run 持有注册代并查询实时插件权限。所有权拒绝行与规则淘汰行继续按各自现有语义处理。

**Permanent guards / 永久校验.** Derive expected pairs from `HookEvent::ALL` and `supports_interceptor`. Enhance the existing producer guard to check observer coverage for every event and interceptor coverage for each interceptor-capable event. Prefer explicit event literals at the actual observer adapter boundary for outbound message and gateway lifecycle paths. Keep outbound metadata and startup readiness/stop sequencing, including the injected lifecycle callbacks used by tests. Avoid general call-graph inference. A fixture that deletes only one dispatcher kind must fail even while the other kind still fires. Repair the ownership guard to check the actual shared authority passed along the two startup paths without matching the full constructor argument list. Keep or add a test that proves a stale plugin plan cannot run its next action after revocation.

从 `HookEvent::ALL` 与 `supports_interceptor` 推导应有的事件及类型组合。原有 producer 守卫检查每个事件的 observer 覆盖，以及支持拦截的事件的 interceptor 覆盖。对发消息和 Gateway 生命周期，优先在实际 observer 适配边界显式传入事件，保留消息元数据、readiness/stop 顺序，以及测试注入的回调。删除某个事件的一种派发必须使夹具变红，即使另一种仍能触发。启动所有权守卫核对两条启动路径转发的同一权威，降低对完整构造参数列表的依赖。用可运行测试保证捕获旧代后插件撤销会阻止下一个动作。

**Compatibility / 兼容.** Keep user and plugin config formats, event aliases, output caps, command and HTTP consent, project visibility, lazy activation, hot reload and management routes. Preserve tool fingerprint reauthorization on rewrite, cancellation, failure disposition and Stop veto limit. Keep `hooks.list` as file view and `hooks.registry` as runtime inventory. Use `FEATURE_LOCATOR.md`, `EXTENSION_SYSTEM.md` and the subsystem route to document the actual phase and wait behavior. Update the inventory count to 24 and link the owning definition in `aleph-slot-api`. Describe which management views are available through the CLI, RPC and `hooks_manage`. Inventory eligibility, consent state and source-level producer coverage answer different questions, so document them individually. Describe deferred typed Capability support.

保留用户和插件配置格式、事件别名、输出预算、命令和 HTTP 同意、项目可见性、惰性启动、热重载与管理入口。保留工具改写后的指纹重授权、取消、失败处理，以及 Stop veto 上限。`hooks.list` 仍为文件视图，`hooks.registry` 仍为运行时注册清单。校准 `FEATURE_LOCATOR.md`、`EXTENSION_SYSTEM.md` 和子系统路由，说明真实的阶段和等待语义，将事件数更新为 24 并链接 `aleph-slot-api` 中的定义。写明 CLI、RPC 和 `hooks_manage` 对应的管理视图，并分别解释清单可达性、consent 状态和源码生产者覆盖。说明待接入的类型化 Capability。

## Verification / 验收

| Check / 检查 | Pass condition and evidence / 验收与证据 |
| --- | --- |
| Normal entry points / 真实入口 | Cover the three restored observers with registered actions and observed side effects or audit records, before provider/tool execution. Verify an observer cannot rewrite or deny. Exercise tool rewrite plus renewed approval, project scope and consent at their existing boundaries. / 从真实入口观察三个补接事件的动作或审计副作用，验证 observer 无法改写或拒绝，工具改写后重授权、项目隔离和 consent 生效。 |
| Event and authority guards / 事件与权威检查 | Test the positive matrix, a missing-kind fixture, production gateway startup/stop and send sites, starter authority, in-flight revocation, same-priority order and registration reload. Run hook module, socket/CLI-facing tests where relevant, `hook_compat`, shared Hook wire tests and `modularization_contracts`. Compare failures with the frozen baseline. / 覆盖正例矩阵、缺失单类入口的反例、Gateway 启停与发消息、启动权威、在途撤销、同优先级顺序和重载。运行 Hook 模块与相关 RPC/CLI 测试、兼容与 wire 测试及模块化契约。对照冻结基线排查差异。 |
| Performance / 性能 | Use the same runnable fixture against baseline and candidate. Measure handle clone/memo preparation, no-match and matched in-process dispatch, publication, and command execution separately. Include 0, 1, 16, 128 and 1024 registrations with sparse and dense sets, check the result of executed actions, and include mixed events. Use identical host/build settings, alternate A/B for at least five runs per case, retain timings and report P50, P95, range and ratios. / 基线与候选运行同一夹具，分别计量句柄复制和 memo 准备、不匹配与进程内命中派发、发布更新及命令执行。覆盖 0、1、16、128、1024 条、稀疏和密集分布及混合事件，并校验动作结果。同机同构建，至少交替五轮，保存时间样本并报告 P50、P95、区间及倍率。 |
| Source size and gates / 代码量与门禁 | Report physical production lines for `src/extension/hooks` and the union of all production files changed, plus a separate test/document diff. List removed runtime paths and explain any growth. Check formatting and Clippy in the affected targets and retain command output summaries. / 报告 `src/extension/hooks` 与所有触及生产文件的物理代码行数，单列测试和文档，列出删除的运行时路径并解释新增量。检查相关目标格式与 Clippy，保留命令和结果摘要。 |

## Second stage / 第二批

Use the first stage's compatibility and lifecycle evidence to design the production integration of the existing `aleph-slot-api::Hook`, `HookDescriptor` and `shared/protocol::hook::HookEnvelope`. The same source revision must govern discovery, dispatch authorization and revocation. Identify event-to-envelope mappings with real producers before advertising a capability and validate the smallest end-to-end slice before expanding. The second stage will specify the adapter, caller eligibility and migration cases once the first-stage evidence is available.

以第一批的兼容和生命周期证据为基础，设计现有 `aleph-slot-api::Hook`、`HookDescriptor` 与 `shared/protocol::hook::HookEnvelope` 的生产接线。发现、调用授权和撤销读取同一来源修订。只发布已经核实有生产者和 envelope 映射的事件，跑通最小端到端切片再扩大。第一批出结果后明确第二批的适配器、调用资格和迁移用例。
