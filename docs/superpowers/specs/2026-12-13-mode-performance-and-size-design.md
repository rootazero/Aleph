# 第二轮模式性能与精简设计 / Round 2 mode performance and simplification

2026-12-13 · [任务与约束 / Assignment](../prompts/2026-12-13-mode-performance-and-size.md) · [模式契约 / Mode contract](../../reference/MODE_SYSTEM.md) · [首轮验收 / Round 1 evidence](../runs/2026-12-12-mode-profiles.md)

## 目标与边界 / Outcomes and scope

用户选择先做 A，实测决定是否进入 B、C。优先缩短 Auto 从发送到首个有效内容块的中位数与 p95，同时减少生产代码和维护路径。保存全部功能、可见错误、诊断、公开接口和历史。挑战目标为同路径耗时比（基线除以候选）至少 100，生产行数比（候选除以基线）至多 0.5。挪动代码、关闭能力、减少应有调用、改变计时边界和微基准均不计入端到端收益。

Start with A and admit B and C on evidence. Reduce median and p95 time from Auto send to first meaningful client content while shrinking production code and maintenance paths. Retain behavior, visible errors, diagnostics, public interfaces and history. Report the 100× latency challenge (baseline divided by candidate) and halving challenge (candidate lines divided by baseline) independently. Exclude relocation, disabled features, omitted calls, timing changes and microbenchmarks from end-to-end gains.

本地起点为 dc13659a00f330c2cd88b5ebfa7c58a1504bd9f4，启动时 main 干净，与当时的 origin/main 相差 0/0。基线、探针、候选分别隔离在 .worktrees/mode2-base、mode2-trace、mode2-perf。仅在 perf/mode2-auto 本地提交，不合并、推送或清理旧工作树。沿用 Core 授权、Zahir 作用域与租约、Capability 动态组合及共享 Harness。

Pin the clean local main revision above, initially zero ahead and behind. Keep baseline, probes and candidate in dedicated worktrees. Commit locally on perf/mode2-auto only. Leave main, remotes and prior worktrees untouched. Retain Core authority, Zahir scopes and leases, dynamic composition through Capability and the shared Harness.

## 起点与反证 / Evidence and falsification

Windows 11 28000，Rust 1.99.1 dev，调试信息和增量编译关闭，Web v1，Python 3.14.7，websockets 17.4，脚本模型。原始夹具预热一次，五组独立进程，每组八轮。未测部署模型或发布版端到端性能。 / Scripted provider on the Windows dev build with debug info and incremental compilation off. One warmup then five independent eight-turn processes with the original fixture. Deployed model and release end-to-end latency remain unmeasured.

| 原始路径 / Original path | n | 中位数 / Median ms | p95 ms |
|---|---:|---:|---:|
| Auto | 30 | 159.50 | 260.83 |
| 新进程首轮 / First | 5 | 260.68 | 390.88 |
| 后续 Auto / Later | 25 | 157.51 | 178.83 |
| 固定 / Fixed | 10 | 160.69 | 177.27 |
| 全部 / All | 40 | 159.775 | 260.68 |
| 路由计时器 / Route timer | 30 | 8 | 12 |

逐轮扣除路由时间也仅得到 151.475 / 250.68 ms，属于算术反证。百倍对应 1.595 / 2.6083 ms。另一批八组 48 轮 Auto 探针记录下列中位数。括号内是父阶段的子区间，确认应答与执行有重叠。 / Subtracting route time per turn gives 151.475 / 250.68 ms as a sensitivity check. The 100× targets are 1.595 / 2.6083 ms. Below are medians from 48 Auto turns across eight separate diagnostic controls. Parentheses denote nested spans. Acknowledgement overlaps execution.

~~~text
chat.send → Web RPC → execute [15.51 ms from RPC]
 → admission, persistence, session, first-turn strategy → loop [17.06]
 → settings, history → mode [5.07]
 → decision [12.17] (context 0.745, model 5.96, lease checks 0.081)
 → tool preparation [39.40] (after second collection through registration 24.17)
 → prompt [9.94] → metadata and byte counts [14.12] → budget estimate [13.76]
 → execution request build [15.92] → send to first text [6.52]
 → Web flush [1.02] → client decode [0.077]
~~~

## 方案与差距 / Approaches and gaps

| 方案 / Approach | 依据与取舍 / Evidence and trade-off |
|---|---|
| A 按需构建与局部精简，已选 / Selected local simplification | 152 份可见工具说明微基准，20 次未优化构建中位数 22.03 ms，已有索引查询 0.135 ms。优化编译为 5.07 / 0.036 ms。避免无搜索轮次建索引，可能延迟首次搜索。 / Microbenchmark on 152 visible tools, 20 measured trials. Build/query medians above show the potential cost shifted to first search. The internal corpus differs. |
| B 共用每轮元数据 / Shared per-turn metadata | 额外序列化八次，48 对首块中位差 +82.57 ms。宽展示 42 对 +49.76 ms，清单也改变。共享有失效风险。 / Eight extra encodes added 82.57 ms across 48 pairs. Wider schemas added 49.76 ms across 42 pairs and changed inventory. Sharing risks stale projections. |
| C 首轮执行顺序 / First-turn scheduling | 同进程第二个新会话 12 对均快，配对中位差 −82.17 ms。多等一秒的六对为 +14.66 ms。重排可能影响取消、恢复和调用次数。 / The second fresh session was faster in all 12 pairs. One second of idle time did not help consistently. Reordering risks cancellation, recovery and call counts. |

参考项目采用隔离图谱加源码核验。 / Source-checked against isolated reference graphs.

| 参考 / Reference | 当前缺口与复用点 / Gap and seam | 验证 / Check |
|---|---|---|
| Cordis 62a4329 service-dispose.spec.ts，作用域替换 / scoped replacement | ModeHost 复验中位数 0.081 ms，保留同代指令和租约 / Retain same-generation instructions and leases | 等待时替换或卸载，旧决定被撤销 / Revoke during model wait |
| pi 8d91521bf virtual-models.test.ts 与 generation.ts，选择和恢复 / selection and recovery | turn_mode 分开偏好、实际模式和恢复来源。旧记录被误呈现为路由回退 / Separate preference, execution and provenance. Legacy display mislabels a fallback | 重试、补充输入和恢复不重路由 / No rerouting on retry, steering or recovery |
| deepseek-harness da0d984253 core/tools 与 plan-mode，投影和授权 / projection and authority | 97–163 件可见工具，复用 ScopedToolService 的展示和实际派发检查 / Retain scoped presentation and dispatch checks | 同一模式下分别允许、拒绝，核实实际执行 / Exercise allowed and denied dispatch in the same mode |

## A 的实现边界 / A implementation boundaries

### 请求内搜索 / Request-local search

在 [工具注册](../../../src/gateway/execution_engine/run_loop/inner.rs) 保持三个视图的原顺序。先为 get_tool_schema 拍快照，再采集含该工具的搜索文档，最后按权限、健康和延迟披露生成模型可见清单。保留请求内文档及原 DeferredTools。在 [ToolSearchTool](../../../src/tools/tool_search.rs) 内将文档所有权与 BM25 派生统计分开，首次通过现有非空校验的查询用同步单次初始化从借用文档建立统计。结果按原文档位置取名称、说明和 Schema，不复制完整目录，不跨请求共享。文档与索引随工具实例销毁。无延迟工具时保持现有注册条件。

Preserve the three views in order. Capture lookup schemas before registering get_tool_schema, collect search documents including lookup, then gate the model view by authority, health and disclosure. Keep documents and DeferredTools local. Separate owned documents from derived BM25 statistics. Initialize the latter once synchronously from borrowed documents after the first valid query. Resolve hits by original document index. Avoid cloning the whole corpus and sharing across requests. Drop both with the tool. Preserve registration conditions when nothing is deferred.

先用计数和输出对照暴露提前构建。覆盖零查询、空白、无命中、中英文、重复词、同分排序、限制、两次查询、并发首查、参数与命中提升。单独测无搜索、首次搜索、连续搜索三条路径，记录从发送至首块、搜索本身、搜索后首个有效答案及总 CPU。若仅移动成本且搜索路径总耗时稳定恶化，撤回或改进后再测。取消或失败不得产生额外派发或提升未返回工具。

First demonstrate eager work with counts and output parity. Cover unused, blank, unmatched, multilingual, repeated terms, ties, limits, repeated and simultaneous first queries, parameters and promotion. Compare no search, first search and repeated search. Time first content, search, useful post-search answer from send and total CPU. Rework or revert a repeatable overall regression on search turns. Cancellation or failure must not add dispatch or promote unreturned tools.

**审阅后确定的提交点 / Promotion boundary.** 以 ToolSearchTool 自身准备成功返回的命中列表为准，沿用 [派发后置钩子](../../../src/tools/scoped/dispatch.rs) 之前的提升时点。构造成功输出后、调用 undefer 前检查取消。此时已观察到取消或错误则不提升，本次只提交自身命中。之后的取消或钩子改写不回滚已提交的提升，不能撤销另一并发搜索的成功结果。提升只改变可见性，实际调用仍须通过当前授权。测试取消与成功交错、共同命中以及钩子改写。

Use the successful hit list prepared by ToolSearchTool itself, preserving promotion before dispatch post-hooks. Prepare the output and check cancellation immediately before undefer. An observed cancellation or error at that boundary promotes nothing. Commit only this search's hits. Later cancellation or hook rewrites do not roll back promotion or undo a successful concurrent search. Disclosure only affects visibility. Dispatch still checks current authority. Test overlapping hits, interleaved cancellation and success, and hook rewrites.

### 预算与偏好 / Budget and preferences

[think](../../../src/harness/agent/think.rs) 与 [context_estimate](../../../src/orchestrator/harness_bridge/context_estimate.rs) 的工具估计共用现有上下文预算层的纯函数。保留逐字段的字符、语言和代码密度判定、比例、向上取整及零值行为。序列化字节和 Token 分开核验。保留字节登记、预算关闭与压缩路径。A 只删同一输入和生命周期内可证明多余的转换。不得用偏好或会话 ID 充当工具视图版本。

Use a pure helper in the existing context budget layer for both tool estimates. Preserve per-field character counting, language and code heuristics, ratio, rounding and zero handling. Check encoded bytes and token totals separately. Retain byte reporting, disabled budgets and compaction. A only removes redundant conversions on identical inputs with the same lifetime. Preferences and session IDs cannot version a tool view.

[偏好选择](../../../src/gateway/execution_engine/turn_mode.rs) 仅在请求和会话值都缺失时读取全局默认值。保留会话读取，避免重复写入。共用 mode、memory、thinking 和 exec tier 的窄读写逻辑，复用 custom_str、knob_to_stamp 和 SessionPatch。保留各自解析、默认、日志、角色上限和 Linux 非字符串权限处理。先测缺失、非法值、读写失败、同值免写、恢复免写、显式 Auto 覆盖固定值和多客户端隔离。不合并为共享可变快照。

Read the global mode default only when request and stored values are absent. Keep the store read to suppress duplicate writes. Share only narrow metadata I/O for mode, memory, thinking and execution tier. Reuse custom_str where applicable, knob_to_stamp and SessionPatch. Preserve parsing, defaults, diagnostics, role ceilings and Linux non-string tier behavior. Test missing or malformed values, read/write failures, unchanged values, resume, explicit Auto over fixed and client isolation. Avoid shared mutable snapshots.

### 恢复与错误 / Recovery and errors

先复现旧记录经 Core 快照到 Panel、TUI 的路径。当前已验证 Panel 格式化函数将 legacy 显示为路由回退。设计选择保留历史 Chat、legacy 来源与公开协议，Core 快照对缺失模式的兼容回填不生成本轮 Auto 路由结果，避免残留旧路由。核查直播事件和历史重载一致，真实超时、无效输出等仍可见。若其他入口直接消费 legacy，同步修正其显示并加回归。无可达审批的恢复另做特征测试，保留既有安全降级，不因恢复 Code 而放宽权限。

Reproduce old history through Core snapshots and both UIs first. The Panel formatter currently treats legacy as fallback. Preserve Chat compatibility, persisted legacy provenance and public wire types. Omit a synthetic route from the snapshot for that turn and avoid stale prior routes. Match live events to reloaded history. Keep actual timeouts and malformed outputs visible. Cover direct legacy consumers if present. Characterize unattended recovery separately and preserve existing restrictions when approvals cannot be delivered.

## B、C 准入与终止 / Entry and stop decisions

以下是本设计选择的验证方法。A 后按相同测量重排剩余成本。若两项同时满足，先 B 再复测 C。两者独立，某项不成立即可跳过。保留当前行为作为对照。 / These are design choices for validation. Rerank remaining costs after A. If both qualify, run B first and remeasure C. Skip either independently and retain the current behavior as control.

- **B** 仅在同一轮同一视图仍有重复序列化或遍历，且单独消融可重复降低对应阶段和首块耗时时保留。以 [metadata_schema](../../../src/tools/scoped/mod.rs) 已有不可变结果为边界，先试同轮复用派生统计。保留健康、权限、插件代次、MCP、延迟提升及 Linux 配对 Shell 的缓存旁路。不同预算比例重新计算，不缓存授权、模型决定或跨用户数据。替换、卸载、失败、取消或双客户端任一失效测试失败即撤回。
- **B** requires duplicate traversal or encoding on the same view in a turn, with repeatable isolated stage and first-content gains. Start with derived statistics on existing immutable metadata. Preserve health, authority, plugin generation, MCP, promotion and Linux paired-shell bypass. Recompute for different budget ratios. Never cache authority, decisions or cross-user data. Revert on any failed replacement, unload, failure, cancellation or client-isolation test.

- **C** 先细分 [execute](../../../src/gateway/execution_engine/execute.rs) 中会话准备结束至策略请求开始的区间。十组首个与第二个新会话中位数为 54.81 与 1.56 ms。分测事件发布、历史、策略存储、任务调度、提供方准备。仅对已定位且相互独立的纯准备工作试验延迟或重排。保持持久化、策略可见性、模型调用顺序和次数、取消优先级、截止时间及错误顺序。计入启动到可用、首轮与后续轮次。若仅转移成本或不能证明独立性，保留现状。
- **C** splits the post-session span before strategy request (54.81 vs 1.56 ms across ten process pairs) into events, history, strategy store, scheduling and provider preparation. Only defer or reorder measured independent pure preparation. Preserve persistence, strategy visibility, model order and counts, cancellation priority, deadlines and error order. Include readiness, first and later turns. Stop if costs merely move or independence cannot be shown.

**审阅后确定的 C 验收口径 / C acceptance decision.** 以实施 C 前的最后一个保留版本为增量对照，同时报告相对原始基线的累计结果。新进程首轮是独立诊断分组。若仅首轮改善，合并 Auto 中位数和 p95 扩样后均无法证实改善，则撤回 C 的调度改动，保留首轮测量结果。对 B 也使用上一保留版本作增量对照，避免将 A 的收益计给 B 或 C。

Compare C with the last retained version immediately before C and report cumulative results against the original baseline. Fresh-process first turns are a diagnostic cohort. If only that cohort improves and neither pooled Auto metric shows a gain after expansion, revert scheduling changes and retain the measurements. Also compare B against its immediate predecessor to avoid crediting A's gains twice.

## 验收与交付 / Acceptance and delivery

- Auto 默认。每个合格新用户轮次至多一次模型路由。保持固定选择、记忆、附件、上下文、取消、超时和四种用途。任务依次取具体声明、显式委派、Chat，不读个人偏好、不路由。新运行看到新声明，重试、同轮恢复和迟到输入保留已解析模式与来源。覆盖 cron、团队队列和锁、工作流 Agent 步骤、循环、子代理和 ACP 拒绝。任务保留配置工具面，交互 Code 需要可执行上下文。审批、沙箱、插件、搜索与工具真实调用独立验收。
- Auto defaults to at most one model decision per eligible new user turn. Preserve fixed choices, memory, attachments, context, cancellation, timeout and four purposes. Tasks use declaration, explicit delegation then Chat without personal reads or routing. New runs see edits. Retries, same-turn recovery and late steering retain mode and origin. Cover cron, team queues and locks, workflow agent steps, loops, subagents and ACP rejection. Retain configured task tools and executable-context checks for interactive Code. Exercise approvals, sandbox, plugins, discovery and actual calls.

- 基线与候选同机同参数，独立 target 和全新目录。Windows 重编前查物理与提交余量，一次一个重构建，CARGO_BUILD_JOBS=1，聚焦测试 RUST_MIN_STACK=134217728。记录哈希。复用 [原基准](../../../qa/mode_profiles_bench.py) 与中断、双会话、cron、分类夹具。双方用现行 Auto、cron 契约。Windows 用 --web，支持时另测 Desktop IPC。只有获授权才另测真实模型，DeepSeek 仅用 Flash。
- Match host and flags, isolate targets and fresh homes. Check Windows physical and commit headroom, serialize builds with one Cargo job and use the stated stack for focused tests. Record hashes. Reuse the original benchmark, interrupts, dual clients, cron and classification fixtures under current contracts. Use Web on Windows and add Desktop IPC where supported. Report authorized live-model data separately. Use only Flash for DeepSeek.

- 每版一次预热、五组正式测试。追加至少八组交替顺序的成对进程，按进程组、会话序号与轮次配对。组内按 run_id 核验首个非空 delta、历史和路由次数。跨进程只比较各自单调时钟的时长。原探针仅限单在途请求，新探针需绑定真实 run_id 或保持串行并断言唯一性。插桩校准 120 对 Auto 中位差 +2.19 ms，组中位差 −7.325 至 +14.58 ms。性能结论以无探针版本为准。
- Warm up once per version and measure five groups, then add at least eight alternating process pairs matched by group, session ordinal and turn. Verify nonempty delta, history and route counts by run ID within runs. Compare only within-process monotonic durations. Bind probes to actual run IDs or assert one outstanding request and one trace. Calibration across 120 Auto pairs gave +2.19 ms median delta with group medians from −7.325 to +14.58 ms. Judge gains on uninstrumented builds.

- 报告合并中位数、最近秩 p95、逐组配对差和波动。以进程对为单位重采样给出 95% 区间，保留组内相关性。对零附近或顺序反转的结果扩到至少 16 个有效对，仍不明确则标为未证实。以候选减对照的配对重采样差值区间上界低于零为改善证据，下界高于零为退化证据。保留性能改动须对应阶段下降、至少一项合并 Auto 指标改善且另一指标无可重复退化。纯精简允许性能无显著变化，但须有净减量和行为等价。保留失败、慢样本及超时，失败对单列，禁止择优重跑。原调查含握手失败、证书缺失、路由计时缺失和两轮超过 2 秒的慢样本。分类准确率与故意注入的回退分列，记录调用、工具、提示与 Schema 字节、CPU 和峰值内存。
- Report pooled medians, nearest-rank p95, per-group deltas and variability. Bootstrap whole matched process pairs for 95% intervals. Expand unclear or order-sensitive results to at least 16 valid pairs, then mark unresolved effects unproven. Use paired bootstrap intervals for candidate minus control. An upper bound below zero supports improvement and a lower bound above zero supports regression. Keep speed changes only with a measured stage reduction, a gain in at least one pooled Auto metric and no reproducible regression on the other. Pure simplification requires net reduction, equivalent behavior and no demonstrated slowdown. Retain failed pairs, slow samples and separate forced timeouts. The investigation included handshake, certificate and missing timer failures plus two turns above two seconds. Separate classification accuracy and injected fallback. Report calls, inventory, prompt and schema bytes, CPU and peak memory.

- 用 [相同解析器](../../../qa/mode_profiles_size.py) 统计本轮文件并集、首轮 ef5a27fed3 至 880f195464 的固定 57 文件（当前 25,557 行）及 Core 加共享协议（559,002 行）。分别列增删、迁移与测试。四类偏好八个方法涉及 173 行，不预记收益。先复现再改动，按首轮报告复跑 Rust、TUI、Panel、Python、能力连线审计及 git diff --check。独立审查完整差异，优先以设计、类型、Lint 或回归测试固化发现。提交可复跑脚本、脱敏逐轮数据、双语结果和校正后的 FEATURE_LOCATOR §5.16 与相关 reference。无净收益时撤销无效实现，保留实验和回归。
- Use the same parser on the changed-file union, the fixed Round 1 union above and Core plus shared protocol. Account separately for additions, removals, moves and tests. The 173 lines in eight preference methods are scope only. Reproduce before changes. Repeat applicable Rust, TUI, Panel, Python, capability wiring and whitespace checks from Round 1. Independently review the entire diff and enforce findings through design, types, lint or regression tests. Commit reproducible scripts, sanitized per-turn data, bilingual results and corrected references including FEATURE_LOCATOR §5.16. Remove ineffective experiments while keeping evidence and useful tests.

具体私有类型、辅助函数签名、探针布点和提交拆分由实施者确定。超出上述边界的协议变化、跨请求共享或调整模型调用语义需要另行设计。 / The builder chooses private types, helper signatures, probe sites and commit boundaries. Protocol changes, cross-request sharing and altered model semantics fall outside this design.
