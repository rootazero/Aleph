# Loop core roadmap / 循环核心分级路线图

**Status / 状态:** G1–G10 已由用户批准（2026-12-01）。Approved. 实施计划按阶段编写：阶段 0–1 见 `docs/superpowers/plans/2026-12-01-loop-core-stage-0-1.md`。
Baseline / 基线 `9eafe4f89`, branch `loop-core`. 参考 pi `8d91521bf`（`packages/agent/src/agent-loop.ts`、`packages/durable`）。
下文问题均来自读源码，尚未用测试复现；每阶段先写失败测试，复现不了的条目撤销并记录。 / Findings come from reading source. Each stage starts with a failing test; a finding that does not reproduce is withdrawn and recorded.

## Intent / 意图

用户没有具体的使用故障，要求对照他人长处、从代码本身找差距来优化 Aleph，并且分级推进、避免顾此失彼。终极目标是 *Everything externally composable is a Capability*；终端、记忆星云图、sandbox、浏览器、computer-use、plugins、skills、MCP 正在其他分支改造。

批准时用户补充了目的：为多线程并行打基础，一个主对话当协调者，把任务拆成多条线程并行跑。据此复查，循环核心对这个目的还欠两件事，即 G9 与 G10。

Goal: every loop rule has one implementation, every tool call gets a definite outcome, and the loop knows no concrete backend.

三条完成判据 / Done means:

1. **一条规则一处实现。** 串行与并行、Continue 与 Done 不再各写一份。
2. **每个调用有确定结局。** 未开始、已结算、结果未知三者互斥，任何退出路径都不留下没有说法的调用。
3. **循环不认识具体后端。** 能力的替换、停用、失效只通过 `ToolService` 及其错误到达循环。

## Goals, non-goals, anti-goals / 目标与边界

- 目标：下述阶段 0–5；`src/harness` 保持 12 文件，`CEILING` 只降不升。
- 非目标：嵌套协调者（子代理今天一律不得再派子代理，保持一层）、提高默认并发数（每会话 4，上限 64，已可配置）、插件树、新 turn/step 事件词表、自动 Safe Replay、Chord 对象层、统一后台任务注册表、错误恢复矩阵（R10 与 FEATURE_LOCATOR §3.1 既有裁决）、EffectClaim producer、事件全量读取的缓存（本机最大会话 1112 事件，Python 解析约 7 ms，不构成问题）。
- 反目标：为了行数好看而压缩代码；把规则藏进新抽象；改变工具授权、审批或 journal 语义；与其他 capability 分支争用同一批文件。

## Approaches / 方案

| 方案 | 取舍 |
|---|---|
| A 只修缺陷 | 风险最低；重复实现仍在，同类问题会再来 |
| **B 修复并在 12 文件内收敛（采用）** | 需要多批验收；不引入新运行模型 |
| C 每个工具调用一个 tokio task 加所有权树 | 最接近 pi durable；要重做 callback 借用、task-local、journal 作用域，收益未证实且可能突破行数红线 |

会话中推荐 B，用户随后要求把它做成从宏观到微观、逐级逐步的方案（2026-12-01）。本文据此按 B 编写；批准本文即确认 B。

从 pi 采用：循环短、策略在边缘；截断响应的工具调用一律失败；意图先提交再执行；中止自上而下、等待自下而上。不采用：所有 hook 化的配置面、durable 任务调度器。Aleph 已有 journal、每会话 actor、资源域并行，不重建。

## Gap table / 差距表

| # | pi | Aleph 现状 | 阶段 |
|---|---|---|---|
| G1 | `length` 停止的消息，全部工具调用返回错误 | `think.rs:938` 重试时丢弃完整的工具调用；重试耗尽后照常执行 | 1 |
| G2 | 已拥有的工作不会比所有者活得更久 | `act.rs` 组内出错时，`?` 丢弃仍在途的同组调用；只为后续组收尾 | 1 |
| G3 | 逐步检查 abort | 取消检查只在多组循环；单组串行没有 | 1 |
| G4 | 一个结束原因 | `hit_limit` 原子量、`TerminateReason`、`LoopTraceSessionOutcome` 三份；`Done` 臂恒为 `Completed` | 1 |
| G5 | 同上 | `think.rs:1340/1344` 设下的原因在 follow-up 后不复位 | 1 |
| G6 | 单一执行路径 | 串行/并行在 done 回调的输出版本、预算、失败记忆时机、名称修复上分歧 | 2 |
| G7 | 两层短循环 | `run_turn_internal` 842 行、`run` 429、`dispatch_group` 386、`act_parallel` 254 | 2、3 |
| G8 | 循环只认工具接口 | harness 六处直接引用 `builtin_tools::bash_jsonl`，`ToolService` 上有 `execute_shell_jsonl` | 0、5 |
| G9 | 工具默认可并行 | `tools/scoped/mod.rs:665`：canonical 工具的调度声明恒为 `Global`，连只读也是；生产绑定了 canonical registry，所以 `act_parallel` 对这些工具走不到。`4c8a1e7de`（2026-10-08）为热替换安全有意如此，两个测试固定了它 | 4 |
| G10 | 中止自上而下、等待自下而上 | `subagent_spawner/mod.rs:966`：子代理超时直接丢弃 future，不发取消，在途调用没有结局 | 1 |

## Stages / 阶段

每阶段独立提交、独立验收；前一阶段未通过不开始下一阶段。

### Stage 0 基线与守卫

- 记录基线测试结果，列出本来就失败的用例。
- 在 `src/harness/tests/budget.rs` 加依赖守卫：harness 生产代码不得引用 `crate::builtin_tools`、`crate::capability`、`crate::gateway`、`crate::extension`。`bash_jsonl` 六处是显式例外清单，只减不增。现状若另有引用，先如实列入清单。守卫只识别路径文本，认不出经由再导出的引用；文中注明这一点。

### Stage 1 正确性

- **G1 截断。** 响应以 `MaxTokens` 停止且带原生工具调用时：不进续写重试，不执行任何调用；落 assistant 消息，每个调用经 `close_unexecuted_tool_uses` 得到“未执行：响应未完整结束”，然后 Continue。续写循环照旧处理纯文本；循环结束后仍为 `MaxTokens` 而文本提升出调用的，按同一规则处理，无须提前检测。该轮不写 `tool_history`、不跑 verifier，因为没有调用执行。
  文案保持中性，不说“超长”：`openai_chat/sse.rs:220-222` 把 `content_filter`、`incomplete` 也映射成 `MaxTokens`。该映射是另一处设计异味，本期不改。
  上界：连续此类轮次超过 `MAX_OUTPUT_TOKENS_RECOVERY_LIMIT` 时以 `MaxOutputTokensExhausted` 结束，任一正常轮次清零。连续失败看门狗是可选配置，公开运行为 `None`，不能当上界。`task10_wiring/extras.rs` 约 1500–1567 行固定 call_count 4 的用例随之有意改变。
- **G2 组内错误。** 出错后停止启动新调用，取消在途同组调用，最多等 5 秒，再返回原始错误。等待期内完成的调用照常持久化与回调；到时仍未完成的丢弃 future。
  “是否开始”不由 harness 另立判断，以 journal 为准：未登记请求的用 `close_unexecuted_tool_uses`；已登记的交给条件修复，由现有 `ToolExecutionState` 区分 Unadmitted（未执行）、Unknown（未知）与 Settled。
  必要性：从源码看，同进程的下一轮提示会丢弃无结局的 `tool_use`（`prompt.rs` 的 `reconstruct_assistant_blocks`），模型看不到它，可能重做有副作用的调用；而 `boundary_repair` 目前只在启动与回收路径被调用。
  接口：`SessionService` 增加“修复本轮指定调用”的方法，默认拒绝，与 `emit_batch` 同形；唯一生产实现是 `InProcessActorSessionService`，内部用 `append_tool_execution_repair` 做事务内复查。只处理本组给定的 call id。因此 `AppendOutcomeUnknown` 之后不会写出第二个答案。修复失败则 fail-soft，由启动修复兜底。
  措辞：`DanglingProvenance` 增加“运行中止”一项，否则 `ThisRestart` 会对模型谎称“服务器重启”。测试：晚到的 receipt 仍被接受，启动修复不重复写。
- **G3 取消。** 串行循环每个调用开始前检查 `run_cancel`（内存读取，零存储成本），剩余调用按未开始收尾。steer 检查维持每组一次，这是既有的刻意取舍。
- **G4/G5 结局，连同 `run()` 出口收敛。** 两者改同一段代码，一起做，也为本阶段腾出行数。
  - `Err` 退出：结局仍由 `Result` 决定（`Cancelled` / `Failed`），保持现状。`Ok` 退出：由 `TerminateReason::is_hit_limit` 推导 trace 结局与 `hit_limit`。
  - “强制停止”是另一个问题，另设穷举判据：`StopHookHalt` 等强制结束挡住 follow-up；`MaxOutputTokensExhausted` 与 `EmptyResponseExhausted` **不挡**，保持今天的行为。
  - `AgentHarness::hit_limit()` 改由这个判据给出，取值集合与今天相同，所以 subagent 的 `hit_limit`、`hit_iteration_limit` 线上含义不变。只改 `subagent_spawner/mod.rs` 的文案，使其按原因措辞。
  - follow-up 继续时用专门的清除方法复位原因，不得写 `set_terminate_reason(Completed)`（有守卫测试）。
  - 可见变化：`StopHookHalt`、`MaxOutputTokensExhausted`、`EmptyResponseExhausted` 的 trace 由 `Completed` 变为 `HitLimit`。

- **G10 子代理超时。** 子 harness 用 `req.cancel` 的 child token；超时后先取消它，限时等它收尾，再丢弃，返回的错误文本不变（`"Sub-agent timed out after {}s"`）。宽限必须长于 G2 的 5 秒，取 10 秒；`subagent_tool/types.rs:206` 的按波次单子上限要扣除这段宽限，否则整批会先撞上工具总时限而被丢弃。批量取消的 `BATCH_CANCEL_GRACE_SECS`（2 秒）短于 5 秒，本期不改，以免 `/stop` 变慢；不响应取消的子代理仍会被 abort，其调用由启动修复记为未知。`"sub-agent failed: cancelled"` 被按相等匹配，不得改动。父级取消的既有路径不变。

### Stage 2 合并 Act

串行与并行共用一条单调用流程：请求与 journal → guardrail → 去重 → 执行 → 预算与持久化 → 回调。差别只剩调度方式。

必须保持：失败记忆在串行时逐调用即时更新、并行时组末按请求序更新（同批重复必走串行，两者不冲突）；sanitize 改写后整批降为串行；重复调用与私有 JSONL 强制串行；每调用时钟自首次 poll 起；完成序的实时回调；结果按请求序进入提示。G6 的统一结论：done 回调给预算后的输出；私有输入不进缓存键与预算文本；名称修复在分组前做一次，两条路径同样受益。注意名称修复可能改变并发归类，须有测试。

### Stage 3 拆分 run 与 Think

- `run()`：出口已在阶段 1 收敛；此处把运行状态收归 `run()` 持有，外部只读的值才保留原子量。
- `run_turn_internal` 按已有编号阶段（组装、调用与恢复、护栏、verifier、落盘、分派）拆为具名方法。veto/Halt 的 assistant、合成 user 与收尾事件，若存储接口支持则改为单事务 `emit_batch`；不支持的实现维持逐条，行为不变。
- 不新增文件，不新增事件类型；删除被取代的代码与孤立注释，`CEILING` 降到实测值。

### Stage 4 恢复 canonical 工具并行

今天的顾虑成立：调度早于 dispatch 捕获当代 handler，调度时的声明管不住之后真正执行的那一代。解法是在 dispatch 复核，不是相信调度：

- 调度时询问当前 handler 的声明，只用于分组。
- Act 把每个并行调用的已调度声明随调用带到 dispatch（仿照 `CallIdentity` 的任务作用域）。
- dispatch 捕获 handler、得到最终 `effective_input` 之后、进入 handler 之前，用捕获的 handler 重算声明。两者相等才放行，否则以 `ToolError` 拒绝，未执行，由模型决定是否重试。查不到声明按 `Global` 处理，于是不等、拒绝。
- 没有随带声明的调用（串行组、单调用）不复核，行为与今天相同。子代理工具、不在允许清单的工具、查不到的工具仍为 `Global`。

这同时覆盖 hook 改写参数后资源范围变大的情形。授权、审批、lease 校验不变；审批等待期间 handler 被替换的情形由已捕获的 handler 与既有 lease 校验负责。

测试：两个只读调用在绑定 canonical registry 的真实 `ScopedToolService` 上确实重叠；调度后换代使声明变宽的，拒绝且 handler 未进入；hook 改写使声明变宽的，同样拒绝；冲突的写仍串行。`tools/scoped/tests.rs:6360` 与 `:7445` 固定了旧行为，须有意改写并在提交说明写理由。

依赖阶段 2。触碰 `tools/scoped/{mod,dispatch}.rs`，门槛与阶段 5 相同。

### Stage 5 能力接缝

私有输入由参数形状判定（任意工具携带 `stdin_profile` 等即命中），不能改成查 descriptor：查不到就会变成放行。方案：

- `src/tools` 下给出中性的“受保护输入”接缝，承载判定与投影，`bash_jsonl` 是当前唯一实现；provider、文本工具调用与 harness 共用它。
- `execute_shell_jsonl` 改为中性命名的受保护分派，默认仍然拒绝，Allowlist/MCP 包装继续 fail-closed。
- 完成后 Stage 0 的例外清单归零。

**门槛（阶段 4、5）：** 触碰 `tools/scoped/*` 等其他分支的热点文件。开始前 fetch。阶段 4 只在动到的函数与已合入的改动冲突时停下报告；阶段 5 若终端/Shell 分支尚未合入，则停在阶段 4 并报告，不抢改。阶段 0–3 的生产改动限于 `src/harness/`，例外为：`subagent_spawner` 的文案与 G10 超时处理、`TerminateReason` 上的判据、G2 所需的 `src/session/{service,in_process,reduction,boundary_repair}.rs`。

## Composability contract / 可组合契约

循环对能力只依赖：工具清单、调用、并发声明、取消令牌、类型化错误。lease 与 generation 校验留在 `tools/scoped/dispatch.rs`；能力在运行中被停用或替换时，旧句柄的拒绝以 `ToolError` 到达模型，循环既不重试也不改派（R10）。阶段 1 加一条测试：调用途中后端失效，本次调用有结局，循环继续，下一轮使用新清单。

## Parallel work / 并行改造的边界

- NSH 已取代 Tauri；Leptos/WASM 与 NSH 并存，下线工作在分支 `nsh-leptos-retirement`。循环核心不依赖任一前端，结局只经 `shared/protocol` 的 trace 事件送出；本任务不改事件形状，不为 Leptos 增加任何代码，也不碰 `interfaces/webchat`、`desktop/`、`src/gateway/server/`。
- G4 的显示影响已查：共享 reducer 对 `Completed` 与 `HitLimit` 走同一分支（`shared/ui_logic/src/transcript/reducer/mod.rs:435`），面板状态不变；只有显示 trace 结局标签的地方文字会变。
- 各阶段开始前 fetch 并与 `origin/main` 合并；遇到上述分支已改的文件，以其为准重做本任务的改动。

## Verification / 验证

- 行数：阶段内可以暂时增长，每次提交前必须 ≤ `CEILING`，阶段 1 的增长由 `run()` 出口收敛抵消。基线按守卫口径手工计数为 5517，高于 5501，须先以阶段 0 的实跑为准；若基线已红，阶段 1 结束时必须转绿，不得上调上限。
- 每阶段：harness、session、orchestrator 相关测试与 `clippy`；阶段 1 另跑 `tools/scoped` 与 subagent 测试。
- `src/harness/tests/act.rs` 现有的重叠、顺序、延后、取消、未知结局用例须保持绿；除 G1 那条外，修改既有断言需在提交说明里写理由。
- 阶段 2、3、4 完成后各做一次独立审阅。真机：隔离目录下的 server，覆盖截断、`/stop`、执行中追加消息；阶段 4 后加一条：一轮多个只读调用的时间区间确有重叠。

## Documentation / 文档

全部阶段完成后校对 FEATURE_LOCATOR §3.1–§3.3、§3.17 与 `src/harness/CLAUDE.md`，以及受影响的 reference。`CLAUDE.md` 与 `AGENTS.md` 若改须同步。

## Left to the builder / 留给实施者

方法命名、阶段内提交粒度、测试夹具形式、错误文案的具体措辞。
