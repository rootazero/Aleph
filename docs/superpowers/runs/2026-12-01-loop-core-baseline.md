# Loop core baseline / Loop core 基线

Source `9eafe4f89` (the commits above it on `loop-core` change documents only). Test binary built 2026-12-01 22:59 in the worktree with `cargo test --lib`, macOS arm64, toolchain 1.99.1. The `harness::` group ran through cargo. The other groups ran the same binary with a filter, because one full library test build took 28 to 50 minutes on this machine.

源码为 `9eafe4f89`，`loop-core` 在其上只有文档提交。测试二进制于 2026-12-01 22:59 在本 worktree 用 `cargo test --lib` 构建。`harness::` 组经 cargo 运行，其余各组直接用同一二进制加过滤名运行。

| Group / 组 | Passed / 通过 | Failed / 失败 | Failing test / 失败用例 |
|---|---|---|---|
| `harness::` | 195 | 2 | `the_harness_line_budget_does_not_grow`, `per_tool_budget_overrun_recovers_as_tool_error_not_run_abort` |
| `session::` | 369 | 1 | `the_event_store_reader_census_matches_the_tree` |
| `orchestrator::` | 320 | 1 | `the_terminal_settle_runs_on_both_arms_of_a_finished_run` |
| `agents::` | 474 | 1 | `fork_kinds_track_the_prompt_builder` |
| `tools::scoped` | 299 | 1 | `every_production_dispatch_into_the_scoped_gate_is_scoped_by_a_call_identity` |
| `gateway::session_snapshot` | 16 | 0 | |

`agents::subagent` (172 passed, 1 failed) is a subset of `agents::`. / `agents::subagent` 是 `agents::` 的子集。

## Existing failures / 既有失败

- `the_harness_line_budget_does_not_grow`: measured 5517, ceiling 5501 (`src/harness/tests/budget.rs:798`). Stage 1 must bring the measured value to 5501 or lower. / 实测 5517，上限 5501，阶段 1 结束时必须不高于 5501。
- `per_tool_budget_overrun_recovers_as_tool_error_not_run_abort` (`src/harness/tests/task10_wiring/mod.rs:1057`): "this SessionService cannot commit tool execution conditionally". The `MockSession` fixture has no execution journal. / `MockSession` 夹具没有执行日志。
- `the_event_store_reader_census_matches_the_tree` (`src/session/store.rs:6002`): the declared reader list and the tree differ. / 声明的读者清单与源码不一致。
- `the_terminal_settle_runs_on_both_arms_of_a_finished_run` (`src/orchestrator/harness_bridge/tests.rs:1112`): a source scan no longer finds the expected text in `runner_impl.rs`. / 源码扫描在 `runner_impl.rs` 中找不到预期文本。
- `fork_kinds_track_the_prompt_builder` (`src/agents/subagent_spawner/fork/tests.rs:159`): the prompt builder side has `ToolExecutionTracked`, the fork side has `ToolCallRequested`. / 提示构建侧有 `ToolExecutionTracked`，fork 侧有 `ToolCallRequested`。
- `every_production_dispatch_into_the_scoped_gate_is_scoped_by_a_call_identity` (`src/tools/scoped/tests.rs:4565`): the scan also finds `src/gateway/desktop_capability/dispatch.rs`. / 扫描多出 `src/gateway/desktop_capability/dispatch.rs`。

Later stages compare against this list. A test that fails here is not evidence of a regression. / 后续阶段以此清单为比较基准，表中用例失败不算回归。

## Stage 1 acceptance / 阶段 1 验收

Source `b52cff1f0` on `loop-core`. Test binary built 2026-12-02 07:58, server binary 08:20, both from that source. `origin/main` was still `9eafe4f89`, so no merge was needed.

源码为 `loop-core` 上的 `b52cff1f0`。测试二进制于 2026-12-02 07:58、server 于 08:20 从该源码构建。`origin/main` 仍是 `9eafe4f89`，无需合并。

| Group / 组 | Passed / 通过 | Failed / 失败 |
|---|---|---|
| `harness::` | 222 | 1 (`per_tool_budget_overrun_recovers_as_tool_error_not_run_abort`) |
| `session::` | 374 | 1 (`the_event_store_reader_census_matches_the_tree`) |
| `orchestrator::` | 320 | 1 (`the_terminal_settle_runs_on_both_arms_of_a_finished_run`) |
| `agents::` | 479 | 1 (`fork_kinds_track_the_prompt_builder`) |
| `tools::scoped` | 299 | 1 (`every_production_dispatch_into_the_scoped_gate_is_scoped_by_a_call_identity`) |
| `gateway::session_snapshot` | 16 | 0 |

Every failure is on the baseline list. The line budget passes at 5423 against the new ceiling 5423 (main: 5501). / 所有失败都在基线清单里。行数守卫在新上限 5423 下为绿（main 为 5501）。

### Real machine / 真机

`qa/run_halt/run.sh <scenario>` with an isolated `HOME`, the mock provider `qa/run_halt/mock_halt.py` and the driver `qa/run_halt/drive_calls.py`. The driver checks three sources: the session log, the provider request log and files the tool writes on disk.

用隔离的 `HOME`、mock provider `qa/run_halt/mock_halt.py` 和驱动 `qa/run_halt/drive_calls.py` 运行 `qa/run_halt/run.sh <场景>`。驱动核对三个来源：会话日志、provider 请求日志和工具写到磁盘上的文件。

| Scenario / 场景 | Result / 结果 | Observed / 观察 |
|---|---|---|
| `truncated` | 8/8 | The `max_tokens` response held calls a and b. Neither was requested or ran, each got one `ToolError` "call not executed — the response did not finish, so its tool calls were not run". The next turn's control call ran and the run completed. / `max_tokens` 响应中的 a、b 未请求、未执行，各得一条 `ToolError`；下一轮的对照调用执行，运行正常完成。 |
| `stop` | 9/9 | `/stop` while a ran. a got "OUTCOME UNKNOWN", b and c got "call not executed — the run was cancelled before this call started" and were never requested. Run `cancelled`, one provider turn. / a 执行中 `/stop`：a 记为结果未知，b、c 未请求，记为取消前未开始；运行 `cancelled`，provider 只被调用一次。 |
| `steer` | 7/7 | A message arrived while a ran. b still ran, because the steer check runs once per serial group. The message reached the model on the next turn of the same run. / a 执行中到达新消息。b 仍执行（串行组每组只检查一次转向），消息在同一运行的下一轮到达模型。 |
| `crash` | 6/6 | Existing scenario: a failed run reports `failed` in exactly one terminal summary. / 既有场景：失败运行只发一条终态摘要，原因为 `failed`。 |
| `cap` | 5/5 | Existing scenario. / 既有场景。 |

Not covered on the real machine: a session store failure in the middle of a batch (G2), and a timed-out child (G10). Unit tests with fault injection cover both. / 真机未覆盖：批次中途的会话存储失败（G2）和子任务超时（G10），两者由故障注入单元测试覆盖。

### Final review / 最终审阅

An independent read-only review of `9eafe4f89..906edfd75` found four Important and two Minor issues. Fixed in `b52cff1f0`, each with a test that failed first:

对 `9eafe4f89..906edfd75` 的独立只读审阅给出 4 个 Important 和 2 个 Minor。`b52cff1f0` 修复了以下各项，每项都先有失败测试：

- A request or deferral write whose acknowledgement was lost could leave a call with no answer or two. The abort epilogue now asks the session log which calls it holds. / 回执丢失的请求或推迟写入可能让调用零答或双答；收尾改为以会话日志为准。
- A message that arrived while the tool list was read was missed for the whole serial group. The list is now read before the steer check. / 读取工具清单期间到达的消息会被整个串行组错过；现在先读清单再检查转向。
- A follow-up after a final answer kept the truncated-turn count. / 最终答复后的跟进轮沿用了截断计数。
- A failed tail read in the failure watchdog left `run()` without a `SessionCompleted` trace. / 失败看门狗读日志失败时，`run()` 不发 `SessionCompleted`。

Not changed: a slow session write may outlast the 5 s drain, because cutting the write off would create the lost acknowledgement above. Deferred: closing a never-requested call shows as `ReceiptWithoutDispatch` in the session-log diagnostic; veto, halt and deferral closings already had this shape.

未改：慢的会话写入可能超出 5 秒排空期限，因为截断写入正会造成上面的回执丢失。延后：关闭从未请求的调用会在会话日志诊断中显示为 `ReceiptWithoutDispatch`，否决、停止和推迟的收尾在基线上已是这种形态。

## Stage 2 acceptance / 阶段 2 验收 (2026-12-02)

Tree `afb96b6d1` = stage 2 (`5bf47b727`, `20d011305`, `fc108d6a3`, `b3c84072a`) merged with `origin/main` `66c6d5f36`.

| Group | Passed | Failed (all pre-existing) |
|---|---|---|
| `harness::` | 228 | `per_tool_budget_overrun_recovers_as_tool_error_not_run_abort` |
| `session::` | 374 | `the_event_store_reader_census_matches_the_tree` |
| `orchestrator::` | 319 | `the_terminal_settle_runs_on_both_arms_of_a_finished_run`; upstream `the_harness_spawn_carries_gateway_run_context` (its needle lacks the trailing comma rustfmt writes; red on `origin/main` too) |
| `agents::` | 479 | `fork_kinds_track_the_prompt_builder` |
| `tools::scoped` | 299 | `every_production_dispatch_into_the_scoped_gate_is_scoped_by_a_call_identity` |
| `gateway::session_snapshot` | 16 | — |

Harness surface 5367 lines (`CEILING` 5423 → 5367).

Real machine (`qa/run_halt`, server built from `afb96b6d1`): truncated 8/8, stop 9/9, steer 7/7, crash 6/6, cap 5/5. The first run failed at boot: upstream moved `[skills] enabled` to `[skills.provider] enabled` with `deny_unknown_fields`, and the shared patcher `qa/busy_input/patch_config.py` still wrote the old key. Fixed there. The `[skills] enabled = false` literals in `qa/nsh_*`, `qa/memory_lifecycle/*` and `qa/capability_i3/probe.py` have the same problem and are left to their owners.

## Stage 3 acceptance / 阶段 3 验收 (2026-12-02)

Tree `591431863` = stage 3 (`c1b3c82f0`, `75f40dce3`, `bf81006f1`, `591431863`) on top of `07011e290`. `origin/main` had no new commits at acceptance.

Scope as approved: only the model-call step is split out (`call_model`, with `call_with_rescue` for the non-streaming re-issues), the end branches of a turn build one outcome, and a halted or vetoed turn's close-out is one `emit_batch`. The full four-way split measured 5494 lines and was dropped. / 按批准的范围：只拆出调用模型一步，turn 的结束分支合成一个结果，halt/veto 的收尾改为一次批写；完整四段拆分实测 5494 行，已放弃。

| Group | Passed | Failed (all pre-existing) |
|---|---|---|
| `harness::` | 231 | `per_tool_budget_overrun_recovers_as_tool_error_not_run_abort` |
| `session::` | 374 | `the_event_store_reader_census_matches_the_tree` |
| `orchestrator::` | 319 | `the_terminal_settle_runs_on_both_arms_of_a_finished_run`; upstream `the_harness_spawn_carries_gateway_run_context` |
| `agents::` | 479 | `fork_kinds_track_the_prompt_builder` |
| `tools::scoped` | 299 | `every_production_dispatch_into_the_scoped_gate_is_scoped_by_a_call_identity` |
| `gateway::session_snapshot` | 16 | — |

New tests `halt_close_out_lands_in_one_batch`, `veto_close_out_lands_in_one_batch` and `a_failed_halt_batch_ends_the_turn_with_the_error` were watched fail first: a refused closing left the verdict message and the other closing in the log, and a failed halt did not end the turn. / 三个新测试先观察到失败：拒写一条收尾时，消息和另一条收尾仍留在日志里；halt 写入失败也没有结束本轮。

Behaviour change: a refused close-out now ends the turn with the storage error (no salvage turn, no further turn), where the old per-event writes logged a warning and went on. The `VerifierVeto` trace is sent only after the close-out landed. / 行为变化：收尾拒写时本轮以存储错误结束，不再跑补救轮或下一轮；旧的逐条写入只记警告然后继续。`VerifierVeto` trace 改在收尾写入成功之后发出。

`cargo clippy -p alephcore --all-targets`: EXIT 0; no harness warnings after the review fix (pre-existing `src/session/actor.rs:26`). Harness surface 5359 lines (`CEILING` 5367 → 5359).

Real machine (`qa/run_halt`, server built from `591431863`): truncated 8/8, stop 9/9, steer 7/7, crash 6/6, cap 5/5.

Independent review (`afb96b6d1..75f40dce3`): ship, three minors. Fixed: the veto trace announced a continue before its write; the close-out tests did not check the returned state, the refused error or turn ids. Deferred, pre-existing for every error exit: the `SessionCompleted` trace of a failed run still carries the default terminate reason (`FlowOutcome` normalises it to `failed`). / 独立审阅：可合入，三条次要意见；两条已修，第三条（失败运行的终态 trace 仍带默认结束原因）是所有错误出口既有的行为，延后。

## Stage 4 acceptance / 阶段 4 验收 (2026-12-03)

`90d0e049b`, `5d066549a` and `9add35fbe` restore parallel groups for canonical handlers with a `Shared` claim. `1381f43ff` scopes the claim to the full call identity, keeps usage-tracking `skill_read` global and closes emitted but unstarted companion calls during finalization. / canonical handler 声明 `Shared` 后可进入并行组。后续修复将声明绑定至完整调用身份，保留 `skill_read` 的全局排队，并在 companion 收尾时结算已发出而未执行的调用。

Eleven test groups matched the merged failure baseline. Clippy exited 0. Mac run-halt checks passed 42 assertions across `overlap`, `truncated`, `stop`, `steer`, `crash` and `cap`. The foreground supervisor probe timed out in about 3.06 s, observed one Core finalization and ran a second child on the same worker. The background fixture reached its pre-existing early-cancel path before the child model. / 十一组测试的失败与合并基线一致，Clippy 退出 0。Mac 的六个场景共通过 42 个断言。前台 supervisor 约 3.06 秒超时，观察到一次 Core 收尾，随后同一 worker 完成另一个子运行。后台夹具在模型调用前触发了既有的提前取消。

The 12-file line budget reached 5085. The child-worker merge added three production files and the R10 file-count guard reports 15. / 原 12 个文件的行数上限收紧至 5085。子代理 worker 合并时加入三个生产文件，R10 文件守卫报告 15 个。

## Stage 5 acceptance / 阶段 5 验收 (2026-12-03)

The merged baseline is `914092f61`. Removing the dependency exceptions first failed with five Bash backend references. `f1539d5e5` moved classification and projection behind the tool-layer interface, and all 44 focused checks passed. The new explicit dispatch contract first failed to compile with `E0599` before `062996450` migrated the service, callers and fixtures. / 合并后的基线是 `914092f61`。先清空依赖例外，守卫报出五处 Bash 后端引用。`f1539d5e5` 将识别和投影迁至工具层接口，44 项定向检查通过。显式分派契约先观察到 `E0599`，随后在 `062996450` 迁移服务、调用者与夹具。

Fifteen unit-test groups had 2,895 passes, 13 failures and 2 ignored tests. The failure set is the merged baseline minus the deliberate dependency-guard RED. The default-denial, trace/replay projection and spill tests also passed as individual invocations. / 15 组单测共通过 2895 项，失败 13 项，忽略 2 项。相对合并基线，只有故意打红的依赖守卫转绿。默认拒绝、trace/replay 投影以及溢出存储定向验证也分别通过。

`cargo clippy --locked -p alephcore --all-targets` exited 0. Its diagnostics did not point to the Stage 5 source files. / Clippy 退出 0，诊断未指向阶段 5 改动的源码文件。

The original 12 files measure 5083 lines and pass the line guard. The backend guard passes across all 15 production files. The file-count guard still reports `control.rs`, `phases.rs` and `remote.rs` as additions from the worker merge. / 原 12 文件实测 5083 行，行数守卫通过。全部 15 个生产文件通过后端依赖守卫。文件数守卫仍报告 worker 合并引入的 `control.rs`、`phases.rs`、`remote.rs`。

Mac built the candidate server and providers with exit 0. The private trusted installation ran `qa/run_halt` with zero failures in six scenarios. Results were overlap 7/7, truncated 8/8, stop 9/9, steer 7/7, crash 6/6 and cap 5/5, totaling 42 assertions. / Mac 候选 server 与 provider 构建退出 0。在可信私有安装中复跑六个场景，共通过 42 个断言。各场景依次为 overlap 7/7、truncated 8/8、stop 9/9、steer 7/7、crash 6/6、cap 5/5。

Debian x86_64 built `cargo test --locked -p alephcore --features test-helpers --test paired_shell_gateway --no-run`. The staged test ran with the trusted sandbox provider in a delegated user systemd unit. `paired_panel_queue_reaches_fixed_jq_after_once_approval` passed in 5.01 s, with launch, write, close and denial covered. The Rust changes in the verified source patch matched `062996450` against `914092f61`. The initial compilers received `SIGKILL` under memory pressure, and the candidate succeeded with one build job. / Debian x86_64 从已核对的候选源码构建测试，在委派的用户 systemd 单元中使用可信 sandbox provider。配对用例通过，耗时 5.01 秒，覆盖启动、写入、关闭和拒绝。首次构建遇到内存压力和 `SIGKILL`，候选以单 job 重试成功。
