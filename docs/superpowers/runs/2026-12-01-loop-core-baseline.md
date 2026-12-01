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
