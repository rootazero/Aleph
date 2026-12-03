# Loop Core Stage 5 Implementation Plan / 循环核心阶段 5 实施计划

> **For agentic workers:** Apply `superpowers:executing-plans` and `superpowers:test-driven-development`. Run the dependency guard RED before editing production and commit each verified task on `loop-core`.

**Goal / 目标** — Give the loop one tool-layer interface for protected arguments and dispatch, preserving the current Bash JSONL contract. / 让循环通过工具层统一识别、投影和分派受保护输入，保留现有 Bash JSONL 契约。

**Architecture / 架构** — `tools::protected_input` owns the public classification and projection API, delegating protocol rules to `builtin_tools::bash_jsonl`. `ToolService::execute_protected_input` denies by default, with the existing scoped implementation owning admission, journaling, and dispatch. Additional profiles would require an explicit tool-layer policy change. / 工具层提供识别与投影接口，Bash JSONL 保留唯一一份协议规则。受保护分派默认拒绝，仍由 scoped 实现校验准入、记录与执行。新增 profile 时须显式修改工具层策略。

**Stack / 技术栈** — Rust, Tokio, `serde_json::Value` and the existing `ToolService`.

**Spec / 设计** — [Loop Core roadmap](../specs/2026-12-01-loop-core-roadmap-design.md), Stage 5 and Composability contract.

## Constraints / 约束

- Work in `.worktrees/loop-core` on `loop-core`. Fetch `origin/main` at the start, verify both `fee5dca03` and `402b76163` are ancestors, and merge the fetched head. Reconcile upstream changes at their source. Report a hot-path conflict before editing the affected function. / 在隔离分支开始前 fetch、核对两项 Shell 合并的祖先关系并合入。遇到热点函数冲突时先报告。
- Preserve `SessionEvent`, trace and companion IPC shapes, tool name repair rules, cancellation, and protected result handling. Keep the current harness file-set guard and lower `CEILING` if the measured count falls. / 保留事件、trace、IPC、名称修复、取消和结果处理契约。保留文件集守卫，行数下降则下调上限。
- Keep `desktop/`, `interfaces/webchat/`, and `src/gateway/server/` outside the change. / 避开上述目录。

## Task 1 — Replace the concrete dependency / 收敛协议依赖

**Files / 文件** — `src/tools/{mod,protected_input}.rs`, `src/harness/{agent,agent/{act,think,guardrails},tests/budget}.rs`, `src/providers/delta.rs`, `src/tools/{text_tool_call,scoped/{mod,dispatch}}.rs`.

- [x] Empty `BACKEND_EXCEPTIONS` and run `cargo test -p alephcore --lib the_harness_names_no_concrete_backend`. Confirm the concrete `bash_jsonl` references make the dependency guard fail. / 清空例外，用守卫证实现有依赖会被判红。
- [x] Add `pub(crate) fn is_protected(name: &str, args: &Value) -> bool` and `pub(crate) fn project_arguments(name: &str, args: &Value) -> Option<Value>` in `src/tools/protected_input.rs`. Delegate to the existing classifiers and projection. Migrate harness, provider, text-promotion and scoped detection call sites in the same change. Keep the Bash parser and schema extension with their existing owners. / 增加中性接口并一次性迁移判定与投影调用点。协议解析和 schema 扩展仍由现有模块持有。
- [x] Use existing Bash projection assertions and add a tool-layer regression if they leave a gap on non-Bash names. Verify `jsonl_inspect`, `write_stdin`, and `close_stdin` classify on other names. Verify malformed Bash arguments retain protection. Projection copies only admitted discriminants and numeric process IDs, dropping arbitrary strings and record payload. Ordinary calls retain their original arguments. / 覆盖其他工具名、错误形状、字段白名单和普通调用。
- [x] Run the dependency guard, `bash_jsonl`, `protected_input`, `providers::delta` and `tools::text_tool_call` filters. Commit when the new checks pass. / 跑守卫及受影响测试，通过后提交。

## Task 2 — Rename the protected call / 替换专用分派方法

**Files / 文件** — `src/tools/service.rs`, `src/tools/scoped/mod.rs`, `src/harness/agent/act.rs`, `src/harness/tests/act.rs`, and `tests/paired_shell_gateway.rs`. Verify wrapper defaults in `src/agents/allowlist_tool_service.rs` and `src/tools/mcp_scope_view.rs`. / 配对集成用例同步迁移，并覆盖允许名单与 MCP 包装器的默认拒绝。

- [x] Add a contract check against the future API and verify the missing method RED before editing production. Check the existing default refusal, scoped journal behavior, and that the harness carries no replayable effective input on protected calls. / 先用目标方法写契约检查，观察方法缺失；覆盖默认拒绝、scoped journal 和 effective input。
- [x] Rename `ToolService::execute_shell_jsonl` to `async fn execute_protected_input(&self, name: &str, input: Value, cancel: CancellationToken) -> Result<ToolOutput, ToolError>`. Rename the override and all consumers or test doubles in one change. Preserve refusal wording and the `ScopedToolService::dispatch_shell_jsonl` route, including existing nested-journal handling. / 同次变更迁移方法、实现、调用者及测试替身，保留拒绝文案、后端路由与嵌套 journal。
- [x] Exercise the explicit call through a scoped service and services that rely on default denial, including Allowlist and MCP scope wrappers. Confirm no raw record leaves the protected path and no successful protected output is spilled or memoized. Run existing `private_input_result_is_never_spilled`. Confirm `rg -n 'execute_shell_jsonl' src crates shared tests` returns zero hits. / 验证 scoped 与包装器各自路径，确认原始记录留在受保护路径，且旧方法无引用。
- [x] Run focused and scoped tools tests, then commit. / 跑专用及 scoped 工具测试，通过后提交。

## Task 3 — Verify and sync current documentation / 验收并校对事实文档

- [x] Run harness, session, orchestrator, scoped tools and provider groups, then `cargo clippy -p alephcore --all-targets`. Compare reported failures to the merged baseline and record commands, exit codes and test counts. / 跑相关测试和 clippy，记录命令、退出码、计数和基线差异。
- [x] Repeat the Mac `qa/run_halt` scenarios using the candidate and a trusted private installation. / 从候选构建布置可信 Mac 私有安装并复跑 `qa/run_halt`。
- [x] Use [Shell JSONL verification](../runs/2026-11-26-shell-capability-jsonl-verification.md) and the operator-authorized isolated Linux guest to check paired launch, write, close and denial. / 按 Shell 验证回执在获授权的隔离 Linux 环境验证配对启动、写入、关闭与拒绝。
- [x] Confirm the dependency guard allows zero concrete backends. Measure the harness lines using `src/harness/tests/budget.rs`, lower `CEILING` to the measured value where applicable, and run the budget suite. / 验证零例外并按守卫口径收紧行数。
- [x] Reconcile `docs/reference/FEATURE_LOCATOR.md` §3.1–§3.3 and §3.17, `src/harness/CLAUDE.md`, and affected reference pages with final implementation and verification. Keep English and Chinese in sync. / 按最终源码和验收修订功能定位、harness 约定及相关参考页。
- [x] Record the final evidence in the [loop-core acceptance receipt](../runs/2026-12-01-loop-core-baseline.md) and commit on `loop-core`. / 记录验收证据，在隔离分支提交。
