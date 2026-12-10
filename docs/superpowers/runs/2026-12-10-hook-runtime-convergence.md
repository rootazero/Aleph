# Hook runtime convergence evidence / Hook 运行时收敛验证

Baseline / 基线 `4352331923`. The candidate is the first runtime stage on `codex/hook-runtime-convergence`. The design and implementation plan record the scope and the second-stage dependency. / 候选为隔离分支的第一批运行时改造。范围与第二批依赖见[设计](../specs/2026-12-10-hook-runtime-convergence-design.md)及[实施计划](../plans/2026-12-10-hook-runtime-convergence.md)。

## References and decisions / 参考与决策

The specified `/Volumes/TBU4/Github` volume was unavailable. The reference scan used pinned public sources and the Claude Code hook reference. The scoped Graphify refresh covered 81 Aleph files, with 4,330 nodes and 12,184 edges. The full-worktree extraction stalled before producing a graph. / 指定参考仓库所在卷未挂载，本轮使用固定版本的公开源码及 Claude Code Hook 文档。Aleph Hook 范围重新生成了 81 个文件、4,330 个节点、12,184 条边的图谱。全工作树提取未产出图谱。

| Reference / 参考 | Observed / 实际实现 | Aleph design / Aleph 取舍 |
| --- | --- | --- |
| Claude Code v2.1.341 | Observer hooks generally run concurrently. Events determine the effect of exit codes and JSON decisions. / 观察类 Hook 通常并行，退出码与 JSON 决策按事件解释。 | Await parallel observers before applying ordered, event-specific interceptor decisions. / 等待并行观察器完成，再顺序处理该事件的拦截决策。 [Hook reference](https://code.claude.com/docs/en/hooks) · [Pinned source / 固定版本](https://github.com/anthropics/claude-code/tree/1f40e7335f45a434ae776bda3c8234d432e8ccdd) |
| DeepSeek Harness `0.2.3-alpha.4` | Typed protocol and a Claude Code adapter. Serial hook ordering and deny/ask/allow merge. The adapter reads `updatedInput` and skips applying it. / 类型协议与 Claude Code 适配器独立，顺序执行并合并 deny/ask/allow。适配器读取 `updatedInput`，执行时跳过改写。 | Reuse Aleph's ordered context rewrite and final tool fingerprint authorization. Specify typed ingress against real producers in the second stage. / 沿用 Aleph 的链式改写和最终工具指纹授权。第二批用真实生产者确定类型化入口。 [Pinned source / 固定版本](https://github.com/deepseek-ai/deepseek-harness/tree/da0d9842537f4ce472691d53ad9467eaa5a0b0a8) |
| Hermes Agent `3455c36b82cdd74ecbeaad52f2e1e4f081d38806` | Policy gates and observers handle failures differently. Public upstream used for comparison with `hermes-harness`. / 策略闸与观察器分别处理失败，使用公开上游作为 `hermes-harness` 的参考。 | Keep tool gating, Stop veto, and observer failure dispositions in their current runtime owners. / 工具闸、Stop veto 和观察器失败保留各自运行时的处置。 [Pinned source / 固定版本](https://github.com/NousResearch/hermes-agent/tree/3455c36b82cdd74ecbeaad52f2e1e4f081d38806) |

## Runtime and regression coverage / 运行时与回归

| Surface / 入口 | Baseline / 基线 | Candidate and evidence / 候选与验证 |
| --- | --- | --- |
| `BeforeAgentStart`, `UserPromptSubmit`, `BeforeToolCall` | Only interceptors dispatched in the production entry points. / 生产入口只触发拦截器。 | `execute_phase` awaits observers on the original input, then interceptors. Fixtures record JSON from actual command stdin and exercise the caller's veto. / 同一入口先等待观察器处理原始输入，再运行拦截器。夹具记录实际子进程的 stdin JSON，并检查调用方的 veto 路径。 |
| Event census / 事件覆盖 | Two tests missed both outbound-message tags and both Gateway lifecycle tags. / 两个测试漏识别发送前后及 Gateway 启停共四个事件。 | Explicit adapter calls and a phase-aware census. It derives the expected observer and interceptor pairs from `HookEvent` and flags a missing phase even if its sibling fires. / 适配器显式派发，census 按 `HookEvent` 推导预期阶段，另一阶段仍派发时也会报告缺失。 |
| Startup and in-flight revocation / 启动与在途撤销 | Startup guard searched for an obsolete constructor argument. / 启动守卫匹配已删除参数。 | Verify both startup calls forward the same `OwnershipTree`. The existing action-boundary regression keeps started work intact and refuses the next action after revocation. / 验证两条启动路径转发同一 `OwnershipTree`。原有动作边界回归覆盖已开始动作可结束、撤销后下一动作被拒。 |
| Dispatch / 派发 | Snapshot copied registrations and matcher data. Every interceptor occurrence scanned registrations and sorted matches. / 快照复制注册与 matcher，拦截每次扫描和排序。 | One immutable indexed plan per publication. Snapshots share it and same-priority interceptors retain registration order. Visibility, ownership and consent remain live. / 发布生成一个不可变的索引计划，快照共享，同优先级保持注册顺序。可见性、所有权与 consent 在执行时检查。 |
| Config and wire / 配置与协议 | `hook_compat` 20/20. / 兼容测试 20/20。 | `hook_compat` 20/20, `hook_wire` 11/11. / 兼容测试 20/20，协议测试 11/11。 |

### Test results / 测试结果

| Verification / 验证 | Baseline / 基线 | Candidate / 候选 |
| --- | --- | --- |
| Matched Core selection, default stack / 同范围 Core 测试，默认栈 | 262 passed, 3 failed, 1 ignored / 262 通过、3 失败、1 跳过 | 267 passed, 0 failed, 1 ignored / 267 通过、0 失败、1 跳过 |
| Three dedicated entrypoint and plan assertions / 入口及派发计划的三项专项断言 | — | 3 passed / 3 通过 |
| Gateway publication and Hook CLI / Gateway 发布与 Hook CLI | — | 13 passed / 13 通过 |
| Expanded startup and Hook CLI tests / 扩大到启动及 Hook CLI 测试 | Same failing assertion reproduced on baseline source / 用基线源码复现同一断言失败 | 23 passed, 1 failed / 23 通过、1 失败 |
| `cargo fmt -p alephcore -- --check` | 38 formatting hunks / 38 处格式差异 | Same 38 hunks, with no candidate-only diff / 同 38 处，候选无新增差异 |
| Phase-aware producer fixtures (`--features test-helpers`) / 分阶段生产者反例 | — | 7 passed, including a delivered observer with a missing interceptor / 7 通过，含 observer 已派发而 interceptor 缺失的反例 |
| Targeted `cargo clippy` for Core lib, server bin and modularization test / 对应三个目标的 Clippy | — | Exit 0, with zero warning locations in changed hunks / 退出码 0，改动代码段无警告 |
| `git diff --check` | — | Passed / 通过 |

The three baseline failures were `every_hook_event_has_a_producer_outside_src_extension`, `every_alias_targets_a_fired_event` and `startup_and_default_constructors_forward_the_single_runtime_tree`. For the pre-existing `a_block_line_is_a_policy_refusal`, baseline passed at 2,048 KiB and overflowed at 1,792 KiB. An intermediate phase implementation with an inline interceptor future overflowed at 2,048 KiB. The final candidate passed at both measured sizes and the full selected suite ran with `RUST_MIN_STACK` unset. `execute_phase` boxes each populated branch to bound the state held by its caller and returns directly for an empty phase. / 基线三项失败分别来自生产事件、别名覆盖以及启动所有权转发守卫。既有 veto 测试在基线 2,048 KiB 下通过、1,792 KiB 下溢出。保留内联 interceptor future 的中间实现则在 2,048 KiB 下溢出。最终候选在两种测量栈大小下均通过，整组专项测试未设置 `RUST_MIN_STACK`。`execute_phase` 仅为存在注册的阶段装箱 future，限制调用方持有的状态大小，空阶段直接返回。

The expanded Gateway run hit `disabled_startup_does_not_construct_diagnostic_control`. Applying its `source_scan` predicate directly to both source revisions reproduced the failure. The guard expects `diagnostics_enabled` as the last `ProjectionHost::mount_with_runtime_sources` argument, but the baseline already passes browser, voice and sandbox sources after it. / 扩大 Gateway 测试时遇到 `disabled_startup_does_not_construct_diagnostic_control`。对前后两版源码直接执行该测试的 `source_scan` 检查均复现失败。守卫要求 `diagnostics_enabled` 位于 `ProjectionHost::mount_with_runtime_sources` 的最后一个参数，但基线在其后已传入 browser、voice 和 sandbox 源。

## Source size / 代码量

Physical Rust lines after applying `scripts/wiring_strip.py::strip_tests`. The Hook module count covers recursive production `.rs` files. The touched-file count includes the Gateway, agent, tool, compactor and Stop adapters. Dedicated test modules and the benchmark are excluded. / 使用仓库 `scripts/wiring_strip.py::strip_tests` 剥离内嵌测试后统计 Rust 物理行。Hook 模块含递归生产文件，改动文件合计另含 Gateway、Agent、工具、压缩及 Stop。独立测试模块和基准夹具单独计量。

| Scope / 范围 | Baseline / 基线 | Candidate / 候选 | Change / 变化 |
| --- | ---: | ---: | ---: |
| `src/extension/hooks/` | 6,397 | 6,493 | +96 (+1.50%) |
| Touched production files / 触及的生产文件 | 18,555 | 18,625 | +70 (+0.38%) |
| `src/extension/hooks/`, excluding the CI census / Hook 目录扣除 CI census | 5,940 | 5,990 | +50 (+0.84%) |
| Touched production files, excluding the CI census / 触及的生产文件扣除 CI census | 18,098 | 18,122 | +24 (+0.13%) |

The cut paths are per-event scans and interceptor sort, per-tool deep snapshot cloning and outer allocation, and repeated observer/interceptor dispatch at phase boundaries. The plan and phase-aware census add production lines, so the first stage missed the 50% reduction goal. Dedicated test files changed by +165/−5 lines. The separate benchmark fixture is 153 Rust lines, and the runner is 83 Python lines. / 删除热路径的逐事件扫描、拦截器排序、工具深复制与额外分配，以及阶段边界的重复派发。计划数据结构和分阶段 census 增加了生产行数，第一批未达减半目标。独立测试文件增 165、删 5 行，基准夹具为 153 行 Rust，运行脚本为 83 行 Python。

## Measured latency / 延迟实测

The final run recorded 11,376 batch observations over 79 cases and operations, with 72 observations for each variant per row. Thirteen rows exceeded 100× at both P50 and P95. The table shows the largest fixture and the shell I/O control. Ratios divide baseline latency by candidate latency. / 最终采集 11,376 个批次观测值，覆盖 79 个场景与操作组合，表中每行每个版本各 72 个样本。有 13 行的 P50 与 P95 同时超过 100 倍。下表展示最大注册规模和 shell I/O 对照。倍率为基线延迟除以候选延迟。

| Case and operation / 场景与操作 | Unit / 单位 | Baseline P50 / P95 | Candidate P50 / P95 | Ratio P50 / P95 |
| --- | --- | ---: | ---: | ---: |
| 1,024 sparse · snapshot with memo / 稀疏快照及 memo | ns | 251,157.9 / 261,782.6 | 196.6 / 237.0 | 1,277.40× / 1,104.71× |
| 1,024 sparse · observer / 稀疏观察器 | ns | 29,617.8 / 32,235.0 | 170.2 / 184.9 | 173.97× / 174.35× |
| 1,024 sparse · interceptor / 稀疏拦截器 | µs | 30.010 / 33.227 | 1.320 / 1.452 | 22.74× / 22.89× |
| 1,024 sparse · presence miss / 可达事件查找未命中 | ns | 3,393.2 / 3,869.8 | 141.6 / 156.9 | 23.96× / 24.67× |
| 1,024 sparse · construction / 稀疏执行器构建 | ms | 4.077 / 4.334 | 0.449 / 0.488 | 9.08× / 8.89× |
| 1,024 mixed · observer / 混合观察器 | ms | 1.031 / 1.166 | 1.033 / 1.131 | 1.00× / 1.03× |
| 1,024 mixed · interceptor / 混合拦截器 | ms | 0.404 / 0.433 | 0.396 / 0.428 | 1.02× / 1.01× |
| 1,024 dense · observer / 密集观察器 | ms | 4.024 / 4.430 | 4.120 / 4.520 | 0.98× / 0.98× |
| 1,024 dense · interceptor / 密集拦截器 | ms | 1.491 / 1.540 | 1.477 / 1.574 | 1.01× / 0.98× |
| 1,024 dense · presence hit / 事件查找首项命中 | ns | 24.7 / 28.0 | 157.5 / 169.3 | 0.16× / 0.17× |
| 1,024 dense · registry publication / 密集注册发布 | ms | 40.163 / 42.647 | 40.538 / 42.578 | 0.99× / 1.00× |
| One command · process I/O / 一个命令的进程 I/O | ms | 3.232 / 4.166 | 3.330 / 5.110 | 0.97× / 0.82× |

The 100× measurements apply to shared snapshot construction with memo and selected sparse observer calls. The first-hit lookup consistently paid a hash lookup where the baseline could return on the first row. Dense observer dispatch took 2.4% longer at P50. The command control's six paired P50 ratios ranged from 0.70× to 1.21×, and its aggregate P95 rose from 4.166 to 5.110 ms. These are unoptimized, single-threaded microbenchmarks. End-to-end release latency and throughput were outside the measured workload. / 超过 100 倍的观测来自共享快照及 memo 构建、部分稀疏观察器调用。首项命中原本可直接返回，改为索引后每轮均多付出哈希查找成本。密集 observer 的 P50 增加 2.4%。命令对照六轮配对 P50 的倍率为 0.70–1.21 倍，合并样本 P95 从 4.166 升到 5.110 ms。测量使用未优化的单线程微基准，范围不含发布版端到端延迟与吞吐量。

The local raw CSV and the complete table with P50, P95 and min–max are `graphify-out/verification/hook-runtime-final-samples.csv` and `graphify-out/verification/hooks-benchmark-final.log`. / 本地原始 CSV 与含 P50、P95、最大最小值的完整表分别在上述两个工件路径，复跑可重新生成。

## Reproduce the comparison / 复现前后对照

Measurements ran on an arm64 Mac15,10 with 14 logical CPUs, 36 GiB of RAM and macOS 27.2.1, using Rust 1.99.1 (`58cf8f9c3`, 2026-10-13). / 测量机器为 arm64 Mac15,10，14 个逻辑 CPU，36 GiB 内存，macOS 27.2.1。Rust 为 1.99.1（`58cf8f9c3`，2026-10-13）。

Apply only `src/extension/hooks/dispatch_bench.rs` and the `#[cfg(test)] mod dispatch_bench;` declaration to a detached checkout of the baseline in `.worktrees/`. Run the following build in each worktree with the same Rust toolchain. Copy the binary named by Cargo to a distinct path before building the other variant if both builds share a target directory. / 在 `.worktrees/` 下创建基线检出，仅复制同一基准夹具与模块声明。两边使用同版 Rust 和以下参数构建。若共用 target 目录，每次构建后先复制 Cargo 输出指向的二进制。

```sh
CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked --lib --no-run
python3 scripts/bench-hook-runtime.py "$BASELINE_BINARY" "$CANDIDATE_BINARY" \
  --rounds 6 --out hook-runtime-samples.csv
```

The fixture uses an unoptimized test profile, a single libtest thread, a warm-up before each case, and 12 timed batches per process and case. The runner alternates the baseline/candidate order over six processes per variant. Each observation is per-operation time averaged over its batch. Sparse means no requested event, mixed means about 25% of entries use the requested event, and dense means all entries use it. Matched entries are distributed across both kinds. Prompt context and the real Unix command control are checked before interpreting timing. / 夹具使用未优化 test profile、单 libtest 线程，并在各场景计时前预热。每个进程每场景采 12 个批次，两版本各启动六个进程并交替先后。每个样本为批次内单次操作的平均耗时。稀疏场景没有目标事件，混合场景约四分之一注册属于目标事件，密集场景全部注册属于目标事件。目标事件同时包含 observer 和 interceptor。夹具校验 Prompt 结果及真实 Unix 命令的输出。

To rerun the phase guard, Gateway publication and Hook CLI tests, and wire tests / 可用以下命令复跑阶段守卫、Gateway 发布与 Hook CLI、协议兼容。

```sh
cargo test --locked --features test-helpers --test modularization_contracts task9_producer_guards::
cargo test --locked --bin aleph-server -- gateway_start_publication commands::hooks::tests::
cargo test --locked -p aleph-slot-api --test hook_compat
cargo test --locked -p aleph-protocol --test hook_wire
```

## Typed Hook Capability proposal / 类型化 Hook Capability 提案

The first mapping can use `fire_session_start` in `src/gateway/execution_engine/run_loop/project_context.rs`. On the existing empty-history trigger, the Core already supplies `session_id`. The producer can use it for the envelope and `ObserverLifecycle::SessionStart`, with `turn_id: None` as the protocol requires. This slice exercises discovery, registration identity, envelope and response validation, and owner withdrawal through an acknowledgment-only event. The protocol's session payload can use the trigger as it exists today, including after resets. / 首个映射可使用 `src/gateway/execution_engine/run_loop/project_context.rs` 中的 `fire_session_start`。Core 已在空历史触发处提供 `session_id`，可填入 envelope 及 `ObserverLifecycle::SessionStart`，并按协议将 `turn_id` 设为 `None`。这个仅确认接收的事件足以验证发现、注册身份、请求与响应校验和所有者撤销。会话 payload 沿用现有触发规则，包含会话重置后的空历史。

Use `HookRegistry` as the registration authority and `OwnershipTree` for authorization. The same registry revision and exact registration identity must be checked before a typed handler starts. A regression should withdraw an owner or replace a registration after discovery and verify that the stale request has no handler side effect. The transactional `tool.pre` mapping can follow once `Ask` has an explicit route through the existing approval flow and `Continue.updated_input` uses the final tool fingerprint authorization. / 注册权威沿用 `HookRegistry`，调用授权复用 `OwnershipTree`。类型化处理器开始前核对发现时的注册修订和精确身份。回归应在发现后撤销所有者或替换注册，验证旧请求不会产生处理器副作用。事务型 `tool.pre` 可随后映射，前提是 `Ask` 明确复用现有审批流程、`Continue.updated_input` 经过最终工具指纹授权。

## Stage 2 implementation / 第二批实现

Stage 2 uses `f84f1b62a0` as its baseline. An in-process registration publishes a typed descriptor and its `OwnershipTree` token in the existing `HookRegistry` snapshot. The RPC and model tool read that same runtime inventory. The empty-history path dispatches typed observers even when the legacy executor is absent. A typed observer can acknowledge the session event, and only the legacy interceptors contribute context to the prompt. / 第二批以 `f84f1b62a0` 为基线。进程内注册把类型化描述符与 `OwnershipTree` token 一起发布到现有 `HookRegistry` 快照。RPC 与模型工具读取同一份运行时清单。没有 legacy executor 时，空历史路径仍可派发类型化观察器。类型化观察器确认会话事件，原有拦截器继续负责注入 Prompt 上下文。

Discovery retains the revision, the row identity and the live owner generation. Admission checks them against current authority under the registry and ownership locks, in that order. Both locks are released before handler code runs. Revocation orders against admission and preserves the inventory row for diagnosis. An admission already committed may finish, and a stale request whose admission follows revocation is rejected. / 发现时保留修订号、注册行身份及当时有效的所有者代际。准入依次使用注册表锁和所有权锁核对当前权威，释放后才执行处理器。撤销与准入按该边界排序，清单保留该行供诊断。已通过准入的请求可完成，撤销后才尝试准入的旧请求会被拒绝。

The approved adapter is limited to trusted Runtime registrations and the SessionStart envelope. Callers register their observers explicitly. This stage adds the production path, and its tests measure correctness and compatibility. The Stage 1 timing table measures the indexed legacy dispatch. / 本批接入范围为可信进程内 Runtime 注册与 SessionStart envelope，调用方显式注册观察器。第二批验证正确性及兼容性，第一批计时表对应 legacy 索引派发。

| Check / 项目 | Stage 1 / 第一批 | Stage 2 / 第二批 |
| --- | --- | --- |
| Core Hook, ownership and entry points / Core Hook、所有权及入口 | 315 passed, 1 ignored / 315 通过，1 忽略 | 318 passed, 1 ignored / 318 通过，1 忽略 |
| Focused typed and SessionStart fixtures / 类型化及 SessionStart 专项 | — | 6 passed / 6 通过 |
| Slot config compatibility / 槽位配置兼容 | 20 passed / 20 通过 | 20 passed / 20 通过 |
| Hook wire / Hook 线协议 | 11 passed / 11 通过 | 11 passed / 11 通过 |
| Producer source guards / 生产者源码守卫 | 7 passed / 7 通过 | 7 passed against the updated source corpus / 用更新后的源码重跑，7 通过 |
| Core library Clippy / Core 库 Clippy | — | Exit 0, zero warning locations in changed hunks / 退出码 0，改动代码段无警告 |
| Rust formatter / Rust 格式 | — | No new differences across 10 changed Rust files / 10 个 Rust 改动文件无新增格式差异 |
| Hook module, production lines / Hook 生产代码行数 | 6,493 | 6,792 (+299) |

The code count uses the same `wiring_strip.py` method as Stage 1. Touched production files rose from 5,141 to 5,469 lines within this stage, including the typed registry adapter and its Core ownership checks. / 行数沿用第一批的 `wiring_strip.py` 口径。以第二批改动文件为范围，生产代码从 5,141 增至 5,469 行，包含类型化注册适配与 Core 所有权核对。

The focused tests capture a request before revocation, invoke it once, revoke its registration at the same registry revision, and assert that a second invocation leaves the counter at one. They also run a sibling from the same snapshot, reject stale revisions and rotated or replaced bindings, validate requests before calling a handler, and require an observer acknowledgment. The run-loop fixture checks the received envelope through the actual empty-history branch alongside the existing legacy observer and prompt veto. / 专项测试在撤销前捕获请求并成功调用一次，在注册表修订号相同的情况下撤销后重试，断言处理器计数仍为 1。同一快照中的另一注册仍可执行。测试还覆盖过期修订、代际更替与绑定替换、调用前校验，以及响应必须是 observer 确认。运行循环夹具通过真实空历史分支核对收到的 envelope，并一并覆盖原有观察器和 Prompt veto。

```sh
CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked --lib -- \
  --test-threads=1 extension::hooks:: gateway::handlers::hooks_admin:: \
  builtin_tools::hooks_manage:: run_loop::hook_stop_tests:: \
  the_turn_start_hooks_are_told_the_turns_permission_mode \
  run_loop::project_context::tests:: the_body_renders_after_the_owner_gate_and_is_pushed_first \
  memory::session_compactor::prepare_history::tests:: tools::scoped::hook_block_tests:: \
  before_tool_hook_update_input_rewrites_args a_hook_rewrite_that_widens_the_claim_is_refused \
  verification::extension_stop_gate:: capability::ownership::tests::
cargo test --locked -p aleph-slot-api -p aleph-protocol --test hook_compat --test hook_wire
cargo clippy --locked -p alephcore --lib --message-format=short
```
