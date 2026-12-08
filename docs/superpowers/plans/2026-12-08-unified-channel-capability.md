# 统一 Channel Capability 实施计划 / Unified Channel Capability Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans for the dependent implementation steps or superpowers:subagent-driven-development where the operator authorizes an independent deliverable. Track the checkboxes as you execute.

**目标 / Goal** — 让 Core 发现并解析一个 Channel Capability，复用已有实例管理和投递路径。 Discover and resolve one Channel Capability through Core while preserving the existing instance and delivery paths.

**架构 / Architecture** — `ChannelRegistry` 仍是唯一实例所有者。Gateway 挂载同一个 Registry 的 `Resource` 注册，Facade 与 RPC 读取该注册，通道方法继续由既有授权与派发层执行。 Gateway mounts a Resource for the same registry used by the Channel methods. The facade and discovery RPC read that registration, and the dispatch layer retains its existing authorization.

**技术栈 / Tech stack** — Rust, Tokio, existing Capability provider and ownership primitives, Python Gateway QA over WebSocket.

**设计 / Spec** — [Unified Channel Capability](../specs/2026-12-08-unified-channel-capability-design.md).

## 全局约束 / Global constraints

- 在 `.worktrees/channel-capability` 的 `codex/channel-capability` 中实施。全部测试与证据以该检出为准。 Work on the isolated branch and verify its checkout.
- 公开 ID 为 `namespace = "aleph/gateway"`、`name = "channels"`、版本 `1`。迁移移除 `aleph/gateway/channels` 实例投影及 `channel_cursor`。 Publish that single versioned Resource and retire the previous discovery path.
- 保留 `channel_id`、配置和设置 ID、目标、绑定、配对、凭据、实例代次及投递回执。沿用 RPC、Agent 工具、授权和幂等规则。 Preserve these identifiers, storage and admission contracts. Reuse the existing operation surfaces.
- 描述符为公开服务元数据，实例详情仍走对应查询授权。禁止从描述符启动实例或披露实例配置、地址与秘密。 Keep the discovery payload static and side-effect free. Instance queries retain their current authorization.
- 对比锁定的 `2dc11e414f` 和最终构建。100× 延迟改善和 50% 代码精简以测试和差量报告。 Use matched builds and report measured results against both aspirations.

## 重点回归 / Review focus

| 输入或故障 / Case | 归属用例 / Regression |
|---|---|
| 零实例、混合适配器、停用或局部故障 / Empty, mixed, disabled, or partially failed | Core service count stays one throughout; compare with independent instance status in Gateway QA. |
| 宿主关闭后仍持有 Facade 和旧租约 / Facade and lease outlive host close | Core close test checks disappearance, rejected resolution and rejected old lease validation. |
| 查询旧命名空间或混入非 Resource 过滤 / Old namespace or incompatible kind filter | Core and WebSocket filter tests assert absence of the Channel row. |
| 真实 member 读取或发消息 / Authenticated member reads or sends | Existing ticket fixture verifies scope, list, status and send denials. |
| 停用时有凭据引用，随后管理员启动 / Disabled declaration with a vault reference, then explicit start | Cold QA asserts zero boot hydration for disabled Feishu and Webhook, with an enabled or started control to verify activation reads the latest configuration. |

### Task 1: 装配 Resource 和现有方法 / Mount the Resource and existing operations

**实现文件 / Implementation files** — `src/gateway/channel_registry/capability.rs` defines the declaration and static operation contract. `src/capability/zahir_facade.rs` ties it to existing ownership/resolution. `src/capability/projection_host.rs` owns the mount and close boundary. `src/bin/aleph-server/commands/start/mod.rs` supplies the registry already captured by Channel RPC handlers and Capability settings. `src/gateway/handlers/capabilities.rs` encodes the returned description inside the existing non-member branch.

**接口 / Interfaces** — `channel_service_id() -> CapabilityId`, `ProjectionHost::mount_channels(&self, registry: Arc<ChannelRegistry>) -> Result<(), String>`, and `ZahirFacade::describe_channel_service(&self, scope: &Scope) -> Option<CapabilityDescriptor>`. Keep option/error semantics for absent, closed, duplicate and out-of-scope services. The static wire schema carries `contract_version = 1` and the existing RPC method names for list, status, start, stop and send. Include `capabilities.settings.list`, `capabilities.settings.set`, and the existing `channel.pairing.*` methods as related operations.

- [x] **测试 / Test** — Add `mounted_channel_service_resolves_until_host_close` to the existing ProjectionHost fixtures. Before mount `Zahir::resolve(reference)` fails. Mount with an empty registry, then assert a single Resource `CapabilityId { namespace: "aleph/gateway", name: "channels" }`, one valid `BackendLease`, rejection of a duplicate mount, and no matching record under the old namespace or a Tool filter. Retain the facade, close the host and assert `describe`, `resolve` and `validate_lease` reject the retired registration. Run `cargo test --locked --lib mounted_channel_service_resolves_until_host_close` and verify the expected failure before wiring.
- [x] **接线 / Wire** — Use `ProviderRegistration::new` with `ProviderTransport::InProcess`, `OwnershipTree` binding and the existing `BackendSourceEvidence::Provider` lease validation. Bind to the startup `Arc<ChannelRegistry>` and ensure the registration and host close cannot race to publish an owner after closure. Keep the same `Arc` wired to RPC handlers and settings. Make the registration visible to Core discovery and projection with existing scope filters, and have resolve, lease validation and drop/close reject inactive ownership. Use the existing member guard for Gateway discovery. Give the Resource no general invocation facet.
- [x] **实链路断言 / Dispatch assertions** — Replace the handler's old test with `mounted_channel_discovery_only_advertises_registered_rpc_methods`. Verify the schema version, one row, absence of `channel_cursor`, and that the five primary methods and related routes are registered in the production handler census. Exercise existing dispatch through real WebSocket in Task 3 as a check against census drift. Compare the descriptor across instance changes while checking instance status separately.
- [x] **验收 / Check** — Run the two targeted Rust tests and `cargo check --locked --bin aleph-server`. Include the cleanup in the same implementation commit if removing the old Rust path is required to keep the mount API coherent.

### Task 2: 删除旧投影并修复冷启动 / Remove the old projection and fix cold startup

**实现文件 / Implementation files** — `src/capability/projection_host.rs`, `src/gateway/handlers/capabilities.rs`, `src/gateway/channel_registry.rs`, `src/gateway/channel_registry/{capability,binding}.rs`, `src/bin/aleph-server/commands/start/builder/subsystems.rs`, `qa/channels/cold_declarations.py`.

- [x] **删除 / Remove** — Remove `BoundCapabilityCut`, `ProjectedChannel`, the watch sender and subscriber, `notify_bound_change` and its writers, the dedicated host worker and join, old discovery-only reference helpers, and the separate `channel_cursor` encoder argument. Keep Bound instance admission, schema fingerprint and owner/generation data read by live binding, replacement or reply code. Replace tests of deleted metadata with assertions of live admission when they protect an existing behavior.
- [x] **回归 / Regression** — Re-run the existing cold-declaration QA on the baseline with startup logging. Its disabled Feishu hydration assertion must fail. Extend the fixture with a disabled Generic Webhook carrying the same kind of configured secret reference. Assert zero hydration while cold and preserve a positive control for hydration on activation. Keep the hidden runtime logs available for diagnosis.
- [x] **修复 / Fix** — Gate the boot builder's `inject_channel_secrets` calls for dedicated Feishu and Webhook registrations on explicit activation. Reuse the existing config and registry classification. Do not change explicit start's loaded config and credential resolution. Check cold Webhook validation still uses structural configuration even when secret resolution is skipped.
- [x] **验收 / Check** — Run `cargo test --locked --lib gateway::channel_registry`, plus `cargo test --locked --lib gateway::handlers::capabilities`. Run the extended `qa/channels/cold_declarations.py` against the rebuilt server. Inspect the diff for instance publication and delivery fences before the implementation commit.

### Task 3: 验证真实入口并记录对照 / Verify public entry points and record the comparison

**验证与文档 / Verification and docs** — `qa/channels/webhook_provider_lifecycle.py`, `qa/channels/feishu_provider_lifecycle.py` when applicable, `qa/channels/run.sh`, `qa/channels/measure_channel_discovery.py`, `docs/reference/{FEATURE_LOCATOR,ARCHITECTURE,GATEWAY,CAPABILITY_SETTINGS}.md`, and `docs/superpowers/runs/2026-12-08-unified-channel-capability-verification.md`.

- [x] **更新实服 QA / Update real Gateway QA** — Move discovery assertions in the Webhook lifecycle fixture to the singleton. Where the fixture previously inferred a specific instance state from discovery, use `channels.list`, `channels.status` and the existing provider checks. Assert the old namespace is empty, unchanged settings methods are reachable, and a real paired member gets neither Channel discovery nor instance/send access. Exercise list, status, start, stop and send through the advertised RPCs with a private companion and controlled destination. Assert another instance remains operational at replacement or partial failure and preserve old receipts and explicit indeterminate outcomes from the fixture.
- [x] **运行 / Run** — Build the final server and matching companions with `cargo build --locked` using the baseline profile. Run `qa/channels/cold_declarations.py`, `qa/channels/webhook_provider_lifecycle.py --stage provider`, and the applicable scenarios in `qa/channels/feishu_provider_lifecycle.py` plus `qa/channels/run.sh` (`reach`, `errors`, `approval`). Use the harness's private installation for external providers. Capture any dependency failure and complete the independent checks.
- [x] **重测 / Remeasure** — Make the baseline harness reproducible as `qa/channels/measure_channel_discovery.py`, using `--server` and `--namespace` for each checkout. For 0/1/16/128 disabled Generic Webhook instances, collect compact result bytes, record count, full and scoped discovery latency, and `channels.list` latency using 20 warmups and 200 samples for each method. Measure an active-path control against both binaries with the Webhook fixture's local receiver. Collect 200 successful sends per build after 20 warmups, await each fixture delivery, and report p50/p95 and delivery count separately from discovery. Record real sample counts and measured environment, and derive code change from `git diff --numstat 2dc11e414f` with QA and documentation identified separately.
- [x] **修订与提交 / Reconcile and commit** — Update the four bilingual reference files and point the migration from `aleph/gateway/channels` and `channel_cursor` to instance list/status. Log baseline mismatches (disabled secret resolution, outdated host scope, and any further confirmed mismatch) and the measured results in the verification document. Run `git diff --check`, check the formatted changed Rust files and the final Gateway tests, then commit from `codex/channel-capability`.
