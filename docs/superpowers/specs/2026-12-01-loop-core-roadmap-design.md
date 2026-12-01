# Loop core roadmap / 循环核心分级路线图

**Status / 状态:** 待批准；仅设计。Pending approval; design only.
Baseline / 基线 `9eafe4f89`, branch `loop-core`. 参考 pi `8d91521bf`（`packages/agent/src/agent-loop.ts`、`packages/durable`）。
下文问题均来自读源码，尚未用测试复现；每阶段先写失败测试，复现不了的条目撤销并记录。 / Findings come from reading source. Each stage starts with a failing test; a finding that does not reproduce is withdrawn and recorded.

## Intent / 意图

用户没有具体的使用故障，要求对照他人长处、从代码本身找差距来优化 Aleph，并且分级推进、避免顾此失彼。终极目标是 *Everything externally composable is a Capability*；终端、记忆星云图、sandbox、浏览器、computer-use、plugins、skills、MCP 正在其他分支改造。

Goal: every loop rule has one implementation, every tool call gets a definite outcome, and the loop knows no concrete backend.

三条完成判据 / Done means:

1. **一条规则一处实现。** 串行与并行、Continue 与 Done 不再各写一份。
2. **每个调用有确定结局。** 未开始、已结算、结果未知三者互斥，任何退出路径都不留下没有说法的调用。
3. **循环不认识具体后端。** 能力的替换、停用、失效只通过 `ToolService` 及其错误到达循环。

## Goals, non-goals, anti-goals / 目标与边界

- 目标：下述阶段 0–4；`src/harness` 保持 12 文件，`CEILING` 只降不升。
- 非目标：插件树、新 turn/step 事件词表、自动 Safe Replay、Chord 对象层、统一后台任务注册表、错误恢复矩阵（R10 与 FEATURE_LOCATOR §3.1 既有裁决）、EffectClaim producer、事件全量读取的缓存（本机最大会话 1112 事件，Python 解析约 7 ms，不构成问题）。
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
| G8 | 循环只认工具接口 | harness 六处直接引用 `builtin_tools::bash_jsonl`，`ToolService` 上有 `execute_shell_jsonl` | 0、4 |

## Stages / 阶段

每阶段独立提交、独立验收；前一阶段未通过不开始下一阶段。

### Stage 0 基线与守卫

- 记录基线测试结果，列出本来就失败的用例。
- 在 `src/harness/tests/budget.rs` 加依赖守卫：harness 生产代码不得引用 `crate::builtin_tools`、`crate::capability`、`crate::gateway`、`crate::extension`。`bash_jsonl` 六处是显式例外清单，只减不增。现状若另有引用，先如实列入清单。守卫只识别路径文本，认不出经由再导出的引用；文中注明这一点。

### Stage 1 正确性

- **G1 截断。** 响应以 `MaxTokens` 停止且带工具调用（原生或文本提升）时：不进续写重试，不执行任何调用；落 assistant 消息，每个调用经既有 `close_unexecuted_tool_uses` 得到“未执行：响应被截断”的错误，然后 Continue。纯文本续写不变。上界仍是连续失败看门狗与 `max_iterations`，不加计数器。`task10_wiring/extras.rs` 约 1500–1567 行固定 call_count 4 的用例会随之有意改变。
- **G2 组内错误。** 出错后停止启动新调用，取消在途同组调用并有界等待其结束，再返回原始错误。**未开始**的调用写“未执行”；**已开始而无结局**的绝不写“未执行”，其结论只由 journal 与 `boundary_repair` 给出。等待上限 5 秒，到时丢弃 future，其 admission 无 receipt，即为未知。从源码看，同进程的下一轮提示会丢弃无结局的 `tool_use`（`prompt.rs` 的 `reconstruct_assistant_blocks`），模型看不到它，可能重做有副作用的调用；而 `boundary_repair` 目前只在启动与回收路径被调用。因此返回错误前，对本组已开始的无结局调用用既有 reduction 与 `repairs_for` 得到修复事件并写入，不另写措辞。写入失败则 fail-soft，仍由启动修复兜底。须测试：晚到的 receipt 不与已写的修复事件冲突，启动修复不重复写。
- **G3 取消。** 串行循环每个调用开始前检查 `run_cancel`（内存读取，零存储成本），剩余调用按未开始收尾。steer 检查维持每组一次：这是既有的刻意取舍。若 `steer_signal` 能在不读库的前提下给出边沿，再提为逐调用；判断成本超过收益就维持现状。
- **G4/G5 结局。** `TerminateReason` 是唯一事实；`hit_limit` 与 trace 结局由它推导（沿用 `is_hit_limit`）。因此 `StopHookHalt`、`MaxOutputTokensExhausted`、`EmptyResponseExhausted` 的 trace 由 `Completed` 变为 `HitLimit`，Panel/TUI 显示随之变化。follow-up 继续时原因复位。`subagent_spawner/mod.rs` 的“到达迭代上限”文案改按原因措辞。

### Stage 2 合并 Act

串行与并行共用一条单调用流程：请求与 journal → guardrail → 去重 → 执行 → 预算与持久化 → 回调。差别只剩调度方式。

必须保持：请求序的记忆更新；sanitize 改写后整批降为串行；重复调用与私有 JSONL 强制串行；每调用时钟自首次 poll 起；完成序的实时回调；结果按请求序进入提示。G6 的统一结论：done 回调给预算后的输出；私有输入不进缓存键与预算文本；名称修复在分组前做一次，两条路径同样受益。注意名称修复可能改变并发归类，须有测试。

### Stage 3 拆分 run 与 Think

- `run()`：七处强制结束收敛为一个出口，上限检查只写一次；运行状态由 `run()` 持有，外部只读的值才保留原子量。
- `run_turn_internal` 按已有编号阶段（组装、调用与恢复、护栏、verifier、落盘、分派）拆为具名方法。veto/Halt 的 assistant、合成 user 与收尾事件，若存储接口支持则改为单事务 `emit_batch`；不支持的实现维持逐条，行为不变。
- 不新增文件，不新增事件类型；删除被取代的代码与孤立注释，`CEILING` 降到实测值。

### Stage 4 能力接缝

私有输入由参数形状判定（任意工具携带 `stdin_profile` 等即命中），不能改成查 descriptor：查不到就会变成放行。方案：

- `src/tools` 下给出中性的“受保护输入”接缝，承载判定与投影，`bash_jsonl` 是当前唯一实现；provider、文本工具调用与 harness 共用它。
- `execute_shell_jsonl` 改为中性命名的受保护分派，默认仍然拒绝，Allowlist/MCP 包装继续 fail-closed。
- 完成后 Stage 0 的例外清单归零。

**门槛：** 该阶段触碰 `tools/scoped/*` 等其他分支的热点文件。开始前 fetch；若终端/Shell 分支尚未合入，则停在 Stage 3 并报告，不抢改。阶段 0–3 的生产改动限于 `src/harness/`，例外是 `subagent_spawner` 文案及 G2 验证可能需要的 `src/session/` 投影。

## Composability contract / 可组合契约

循环对能力只依赖：工具清单、调用、并发声明、取消令牌、类型化错误。lease 与 generation 校验留在 `tools/scoped/dispatch.rs`；能力在运行中被停用或替换时，旧句柄的拒绝以 `ToolError` 到达模型，循环既不重试也不改派（R10）。阶段 1 加一条测试：调用途中后端失效，本次调用有结局，循环继续，下一轮使用新清单。

## Verification / 验证

- 每阶段：harness、session、orchestrator 相关测试与 `clippy`；阶段 1 另跑 `tools/scoped` 与 subagent 测试。
- `src/harness/tests/act.rs` 现有的重叠、顺序、延后、取消、未知结局用例须保持绿；除 G1 那条外，修改既有断言需在提交说明里写理由。
- 阶段 2、3 完成后各做一次独立审阅。真机：隔离目录下的 server，覆盖截断、`/stop`、执行中追加消息。

## Documentation / 文档

全部阶段完成后校对 FEATURE_LOCATOR §3.1–§3.3、§3.17 与 `src/harness/CLAUDE.md`，以及受影响的 reference。`CLAUDE.md` 与 `AGENTS.md` 若改须同步。

## Left to the builder / 留给实施者

方法命名、阶段内提交粒度、测试夹具形式、错误文案的具体措辞。
