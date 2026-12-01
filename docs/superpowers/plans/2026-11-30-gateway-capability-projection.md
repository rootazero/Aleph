# Gateway 方法与 Capability 投影实施计划 / Method and Capability Projection Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL — Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**目标 / Goal.** 让发现结果反映实装能力，使 Tool registry 的后续更新到达运行时投影。 / Report actual mounts and deliver subsequent Tool updates to the runtime projection.

**架构 / Architecture.** 沿用 `HandlerRegistry` 的 fallback 类型，保持 Tool 流的序号域，并由 facade 提供同一 Special capture 的描述符和 schema。 / Reuse the handler fallback type, preserve the Tool stream's revision domain, and project each Special description and schema from one capture.

**技术栈 / Tech stack.** Rust, Tokio, `alephcore`, shared JSON-RPC contracts.

**设计 / Spec.** [设计第 1 批 / Design slice 1](../specs/2026-11-30-gateway-capability-lifecycle-recovery-design.md#1-方法与-capability-投影--method-and-capability-projection)

## 约束 / Global constraints

- 所有变更留在 `refactor/gateway-capability`；保留既有 RPC 响应形状、Core 授权、生产挂载和来源关闭语义。 / Work on `refactor/gateway-capability`. Preserve RPC response shape, Core authorization, production mounts, and source close behavior.
- 每个任务先跑定向回归，再实现；每批完成后由独立审阅者核对生产入口、可见性和故障路径。 / Use a failing regression first. Have a fresh reviewer check the production path, visibility, and failure behavior for the slice.

## 审阅重点 / Review focus

| 场景 / Case | 覆盖 / Coverage |
|---|---|
| 挂载一半仍可直接调用两个方法 / Partial Teams mount and direct RPCs | Task 1, both directions |
| Special 领先时 Tool 删除仍生效 / Tool removal while Special leads | Task 2, production host projection |
| Tool 消费者从已采样 revision 去重 / Tool consumer dedup after sampling | Task 2, synchronous stream |
| 同 ID Special 换代与旧 capture / Same-ID Special replacement and prior capture | Task 3, existing registry replace path |
| Special owner 丢失或 host 关闭 / Missing Special owner or closed host | Task 3, scope and mount matrix |

## Task 1 — Teams availability / Teams 可用性

**Files.** `src/gateway/handlers/mod.rs` (registration, dispatcher, Panel projection and tests). Read the real installation in `src/bin/aleph-server/commands/start/mod.rs`.

**Interfaces.** Consumes `RegisteredHandler::{Plain, Fallback}`, `HandlerRegistry::project_panel_snapshot`, and `panel_capabilities::project_teams`. Produces the same `panel.capabilities.snapshot` wire shape with Teams tied to the two real handlers.

- [ ] 新增 `panel_snapshot_advertises_teams_only_when_both_handlers_are_mounted`。用同一生产 registry 构造四组状态，通过真实 RPC dispatch 读取 `panel.capabilities.snapshot`，断言 `assert_eq!(has_teams_tab(&result), has_list && has_list_tasks)`。两个占位路径各断言 `INTERNAL_ERROR`、请求 ID 和原文本，真实方法返回已注册响应。 / Exercise all four registration states through the dispatcher. Check `INTERNAL_ERROR`, request ID, and existing messages on each fallback.
- [ ] Run `cargo test -p alephcore --lib panel_snapshot_advertises_teams_only_when_both_handlers_are_mounted`. Expect the baseline to advertise Teams with placeholders.
- [ ] 使用已有 `Fallback(&'static str)` 标记 Teams 初始化占位。`project_panel_snapshot` 用与 Projects 一致的 `Plain` 匹配判断 `teams.list` 和 `teams.list_tasks`。保持 `has_method` 的方法存在语义和现有错误文本。 / Use the existing fallback variant and the Projects-style real-handler test. Preserve method existence and error text.
- [ ] Run the same regression plus `cargo test -p alephcore --lib gateway::handlers::tests::`. Expect all tests to pass.
- [ ] Commit `fix(gateway): publish teams only when handlers are mounted`.

## Task 2 — Tool revision domain / Tool 序号域

**Files.** `src/capability/zahir_facade.rs` (snapshot construction, synchronous stream, tests), `src/capability/projection_host.rs` (consumer regression). Read the runtime consumer in `src/gateway/execution_engine/run_loop/inner.rs`.

**Interfaces.** Consumes `RegistrySnapshot::revision`, `ZahirFacade::describe`, `ZahirFacade::subscribe`, and existing Special invalidation. Produces `FacadeEntriesSnapshot.registry_cursor` and `CapabilitySnapshot.committed_cursor` anchored to Tool registry revision.

- [ ] 增加 `tool_updates_reach_runtime_projection_when_special_revision_leads`。用现有 host fixture 将 Special revision 推到高于接下来两次 Tool mutation，保留一个真实 run-facing 投影订阅，替换再删除 Tool。用变更接收器等待进展，最终断言投影看到替换和移除。 / Advance Special beyond two upcoming Tool mutations. Observe the run-facing projection and assert both a replacement and a removal reach it.
- [ ] 增加 `tool_stream_cursor_ignores_special_revision`。先订阅真实 Tool broadcast，再构造混合 snapshot，其 Tool revision 为 `t`，Special 版本领先；随后在 Tool `t + 1` 发布一个可见变更并走 `drain_registry`，断言 stream 基线为 `t`、应用后 cursor 为 `t + 1` 且保留该变更。 / Assert baseline `t`, delivery of the real Tool change, and final cursor `t + 1`.
- [ ] Run `cargo test -p alephcore --lib tool_updates_reach_runtime_projection_when_special_revision_leads` and `cargo test -p alephcore --lib tool_stream_cursor_ignores_special_revision`. Expect failures from mixed revisions.
- [ ] 在 `ZahirFacade::snapshot_entries_in_scope_from` 和 facade trait 的 `describe` 实现中，只使用对应 Tool snapshot 的 revision。保留 `publication_already_reflected` 的同源去重、Special 的现有 `Invalidated` 路径及 Resource 独立更新。清理 PH-01 旧注释。 / Anchor both cursors to their Tool snapshots. Keep same-source deduplication and existing Special and Resource paths. Remove the obsolete PH-01 comment.
- [ ] Rerun both regressions and `cargo test -p alephcore --lib capability::`. Expect the existing lag, close, ownership, and Special withdrawal coverage to pass.
- [ ] Commit `fix(capability): anchor tool projection cursors to tool revisions`.

## Task 3 — Coherent Special discovery / Special 发现快照

**Files.** `src/capability/special.rs` (single-lock capture), `src/capability/zahir_facade.rs` (shared owner and scope filtering), `src/gateway/handlers/capabilities.rs` (wire projection and tests).

**Interfaces.** Add `pub(crate) fn CapabilityHandlerRegistry::describe_with_revision(&self, scope: &Scope) -> (u64, Vec<CapturedSpecialEntry>)` and keep `describe` as its record-only wrapper. Add `pub(crate) fn ZahirFacade::describe_special(&self, scope: &Scope) -> (Cursor, Vec<(CapabilityDescriptor, CapturedSpecialEntry)>)`. The existing RPC `capabilities.describe` consumes that result and returns its usual `capabilities` and `cursor` keys.

- [ ] 增加 `special_discovery_keeps_schema_descriptor_and_cursor_from_same_capture`。安装测试 Special，捕获旧批次，换同一 ID 的 schema，再捕获新批次。通过 RPC 使用的序列化路径检查旧批次仍能生成旧 descriptor/revision/schema，新批次对应新 revision 与新 schema，指纹和返回的 schema 各自匹配。额外检查 namespace、未挂载 `SERVICE_UNAVAILABLE` 和 owner 缺失拒绝。 / Create an old capture and a new same-ID capture; assert the RPC projection preserves each descriptor, schema, and revision. Check namespace, unmounted error, and absent owner.
- [ ] Run `cargo test -p alephcore --lib special_discovery_keeps_schema_descriptor_and_cursor_from_same_capture` as the new contract regression. Baseline lacks the single-cut API and cannot satisfy the test.
- [ ] 在 registry 的现有读锁内取得 revision 与 records。让 facade 复用现有 registry reconciliation、`projected_descriptor`、scope 和 owner 判据，保持 Tool registry 已关闭时的空视图。RPC 从同批 pair 编码 `descriptor` 与 `schema`，返回 Special revision，不按 ID 二次查询。沿用现有 lease 调用链。 / Capture under the registry read lock and share the existing facade filters. Encode both fields from the pair and return the Special revision. Retain closure and lease behavior.
- [ ] Run the regression, `cargo test -p alephcore --lib capability::`, and `cargo test -p alephcore --lib gateway::handlers::`. Run `git diff --check`. Review real production middleware, Tool/Resource projection, and owner/namespace filtering. / 核对真实 RPC 入口、Tool/Resource 更新和 owner/namespace 筛选。
- [ ] Commit `fix(gateway): describe special capabilities from one capture`. Begin [slice 2](2026-11-30-gateway-listener-lifecycle.md) after the slice review.
