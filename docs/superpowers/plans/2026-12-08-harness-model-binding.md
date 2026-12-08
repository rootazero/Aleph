# 共享模型绑定实施计划 / Shared Model Binding Implementation Plan

**目标 / Goal**：让下一轮估算和正式 Flow 执行共享绑定规则。 / Use the same binding rules for next-turn estimates and flow execution.

**架构 / Architecture**：Orchestrator 为会话解析 Flow。Harness bridge 固定本次目标，为估算和执行提供同一个 transport、provider 和 model。 / The Orchestrator resolves the session's flow. The Harness bridge binds the transport, provider, and model for estimates and execution.

**工具 / Toolchain**：Rust、Cargo、Tokio。

**设计 / Spec**：[Shared model binding](../specs/2026-12-08-harness-model-binding-design.md)

## 执行 / Execution

- [x] 在 `tests.rs` 补窗口回归用例。覆盖失效会话 pin、非默认 Flow 及 provider 覆写，并保留已有选择优先级和估算可见性测试。 / Add context-window regression coverage for stale pins, custom flows, and provider overrides. Keep the existing precedence and visibility tests.
- [x] 把 `bind_model_directive`、BrainRef 解析和具名传输合到 `harness_bridge/llm.rs`。让 `run` 和 `estimate_context` 通过同一绑定读取目标与窗口。给估算缓存加入 provider。 / Consolidate turn, session, and Flow binding in `harness_bridge/llm.rs`. Use that binding for execution and estimates, and scope the estimate cache by provider.
- [x] 在 `dispatch.rs` 共享 agent 到 Flow 的推导。通过 `chat.rs` 和启动注册把已授权估算接到 Orchestrator。 / Share agent-to-flow resolution in `dispatch.rs`. Connect the authorized estimate in `chat.rs` and startup registration to the Orchestrator.
- [x] 移除无生产调用者的 `SessionModelProvider` 以及 `with_session_model`。保留 provider trait 的既有来源查询契约。 / Remove the unused `SessionModelProvider` and `with_session_model`. Retain the provider trait's provenance contract.
- [x] 验证 Orchestrator、provider failover、Gateway estimate、服务启动构建。校对 `FEATURE_LOCATOR.md`、`AGENT_SYSTEM.md` 和过时的源码注释，核对改动和证据后提交。 / Verify the Orchestrator, provider failover, Gateway estimates, and server build. Reconcile the reference docs and source comments, review the evidence, and commit.

## 验证记录 / Verification

- 完整 Orchestrator 套件在 `c070edc9ed` 上为 318 通过、3 失败，本轮为 315 通过、3 失败。三个失败用例完全相同。排除这三项后本轮 315 项全过。 / The full suite went from 318 passed and 3 failed at `c070edc9ed` to 315 passed and 3 failed. The failing cases were identical. All 315 remaining tests passed with those three excluded.
- 上下文估算 11 项、provider failover 82 项、`select_model` 13 项全部通过。失效 pin 与附件准备期间模型变化的回归用例均通过。`cargo check -p alephcore --lib --bin aleph-server` 通过。 / All 11 context estimate, 82 provider failover, and 13 `select_model` tests passed. The withdrawn-pin and attachment-preparation recovery regressions passed, as did `cargo check -p alephcore --lib --bin aleph-server`.
- 12 个 Rust 变更文件共净减 761 行，包含测试。未测量线上请求延迟。 / The 12 changed Rust files lost a net 761 lines including tests. Live request latency was not measured.
- 提交钩子的全仓格式检查在 17 个未改动文件上报差异，未进入 Clippy。本次本地提交使用仓库钩子注明的 `--no-verify`。 / The pre-commit formatter found differences in 17 untouched files and did not reach Clippy. The local commit used the hook's documented `--no-verify` option.
