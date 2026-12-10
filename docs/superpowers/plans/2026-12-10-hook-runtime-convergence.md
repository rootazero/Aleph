# Hook runtime convergence implementation plan / Hook 运行时收敛实施计划

> **For agentic workers / 执行方式** — Use `superpowers:executing-plans` with independent evidence and review where appropriate. / 使用 `superpowers:executing-plans`，按需并行核对证据和独立审阅。

**Goal / 目标** — Restore accepted observer delivery and measure removal of redundant work in Hook dispatch. / 补齐已有 observer 的生产派发，实测减少重复工作的收益。

**Architecture / 架构** — The `HookRegistry` publishes one immutable dispatch plan per revision. Core fire-sites use the shared dispatch order and current authorization chains. / `HookRegistry` 每次发布一份不可变派发计划，Core 入口共用派发次序和既有权限链。

**Tech stack / 技术栈** — Rust, Tokio, existing `VersionedRegistry`, existing Hook protocol and Rust test harness. / Rust、Tokio、现有注册表与 Hook 协议和 Rust 测试设施。

**Spec / 设计** — [2026-12-10-hook-runtime-convergence-design.md](../specs/2026-12-10-hook-runtime-convergence-design.md). Baseline / 基线 `4352331923`.

## 1. Production delivery / 生产派发

- [x] Add coverage for `BeforeAgentStart`, `UserPromptSubmit` and `BeforeToolCall`. Register observers and assert they see the pre-rewrite context once and have no effect on interceptor decisions. Inspect the old producer calls and use the same selected suite for the baseline and candidate. / 为三个入口加覆盖，使用 observer 动作实际观察改写前输入，断言一次且不参与决策。核对基线实际派发代码，并对两版运行相同的测试过滤范围。
- [x] Add `HookExecutor::execute_phase(&self, event: HookEvent, context: HookContext) -> Result<(HookContext, HookResult), ExtensionError>` in `src/extension/hooks/executor.rs`. Await observers and feed the original context to interceptors. Replace equivalent existing pairs in the run loop, project context, scoped tool dispatch, compactor and Stop verifier. Keep consumer error handling at each site. / 在执行器增加两类派发入口，顺序等待 observer，再消费原始上下文。合并等价双调用，保留调用者错误解释。
- [x] In `src/gateway/channel_registry.rs::observe_message_delivery` put each message event literal at the observer dispatch call. In `src/bin/aleph-server/commands/start/mod.rs`, name the Gateway event at the production fire adapter and retain tests for readiness, withdrawal and shutdown. / 消息与 Gateway 在实际派发适配处显式声明事件，保留原有生命周期测试。
- [x] Extend `src/extension/hooks/producer_census.rs` and `tests/modularization_contracts.rs` to track observer and interceptor call provenance per event. A one-sided fixture must reject a missing interceptor while its observer remains. Derive the production expectations from `HookEvent::ALL` and `supports_interceptor`. Tighten `src/extension/hooks/registry/ownership_tests.rs` to check the actual ownership forwarding shape. / 按事件追踪两类调用来源，验证只删除一种派发会变红，修复针对启动所有权的检查。
- [x] Run the selected Core Hook, scoped, run-loop and startup regression suites. Record the three scoped baseline failures and the separate diagnostics assertion found by the expanded startup run. / 运行核心 Hook、工具、轮次和启动专项测试，分别记录 Core 三项基线失败和扩大启动测试发现的 diagnostics 断言。

## 2. Shared dispatch plan / 共享派发计划

- [x] In `src/extension/hooks/executor.rs`, group registration rows, matcher and metadata together behind `Arc`. Build `HookEvent` order slices for both kinds, stable on ties. Keep consent, timeout, memo and live visibility on the handle. Route all constructors and mutators through the same indexing path. / 以 `Arc` 共享注册、matcher 和元数据，发布时生成按事件和类型的稳定索引。
- [x] Use a presence check before unused memo/context work in `src/tools/scoped/dispatch.rs`. Preserve tool safety checks and reauthorization after rewrite. Keep the read barrier in `src/extension/skill_ops.rs`. / 工具阶段为空时提早返回，保留既有授权和快照屏障。
- [x] Test sharing and detaching for mutators, stable ties, alias matching, cross-project rows, rejected rows, revoke during execution and old read snapshots. Existing `registry` and `ownership_tests` cover most cases and should continue to pass. / 验证共享与独立变更、稳定顺序、别名、项目和拒绝行、在途撤销及旧快照。

## 3. Evidence and reference / 实证与参考文档

- [x] Write a public-entry benchmark fixture runnable against both revisions. Script alternating process invocations, report P50/P95 and range for 0/1/16/128/1024 rows, sparse/mixed/dense, shared handle clone with memo, dispatch and publication or construction. Include a command I/O control and assert effects per phase. / 同一夹具在两版本交替跑，记录各场景 P50/P95、范围、动作结果及命令 I/O 对照。
- [x] Run Hook unit tests, alias/wire compatibility, modularization fixtures and runtime integration regressions. Check affected files with formatter, targeted Clippy and `git diff --check`. Record preexisting failures separately from candidate changes. / 跑 Hook、协议和运行时测试、格式与 Clippy，注明基线已有失败。
- [x] Update `docs/reference/FEATURE_LOCATOR.md`, `docs/reference/EXTENSION_SYSTEM.md` and `docs/reference/SUBSYSTEM_ROUTING.md`. Add a bilingual evidence note with commands, versions, sample totals and production line deltas. / 校准三份参考文档，记录可复跑命令、版本、样本数和生产代码行数。
- [x] Review diff and commit tested changes on `codex/hook-runtime-convergence`. / 审阅并在隔离分支提交。

## Review focus / 审阅重点

- Observer order and input when the later interceptor denies. / interceptor 随后拒绝时的观察顺序和输入。
- Plugin revoke between two actions and old registration snapshots. / 两个动作之间撤销插件与旧快照。
- Observer-only events and a producer fixture missing exactly one kind. / 仅观察事件与单类派发缺失反例。
- Hook-driven rewrite passing back through tool authorization. / Hook 改写后重新经过工具授权。
- Shared input benchmark and preserved action count under dense loads. / 两版本使用同一输入，密集场景保持动作计数。
