# Zahir Provider Lifetimes Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 每个独立提供商有自己的注册生命周期，同一来源的更新原子可见。 / Give each composable provider its own lifetime and publish each source atomically.

**Architecture:** Rust Core 的来源保存实际实例、有效输入和令牌。Zahir 校验保留与撤回集合，提交后才通知。 / Each source owns instances, effective inputs and tokens. Zahir validates retained and retired bindings and notifies after commit.

**Tech Stack:** Rust 1.99, Tokio, ArcSwap, HMAC-SHA256, Python 3, Desktop IPC, Gateway WebSocket.

**Spec:** [已批准的方案 B / Approved design B](../specs/2026-12-12-zahir-provider-granularity-design.md)

## Global Constraints

- 从 `0960cf194ff23aea4e22b85c6cd7711fa5f35f82` 比较，全程在 `.worktrees/zahir-atomic-pass2`。 / Compare with this baseline inside the isolated checkout. Keep build receipts under `.superpowers/`.
- 复用 `Resource`、`capabilities.describe` 和管理者范围。遵守设计表的十行身份，保持 MCP、已有 ID、成员权限和 RPC 边界。 / Use the ten identity rules in the spec. Keep MCP, current IDs, member restrictions and RPC boundaries. No additional global catalog.
- 预检在写锁外。提交时复核来源和令牌。锁内禁止 I/O 和等待异步结果。 / Serialize writers per source, prepare outside registry locks, recheck the source and tokens at commit. Never log secrets, addresses, comparison values or tokens.
- 一次内存提交只覆盖一个来源。持久化、Vault 和上游分别处理。 / No cross-store transaction. Reject failed candidates, synchronously revoke independently invalidated authority, and rebuild from the authoritative source after a missed event.
- 主会话负责共享接口和合并。独立子任务按来源分工，交叉审查撤权与证据。 / The lead owns integration and shared files. Use isolated workers for independent sources and a fresh reviewer for revocation and evidence. One writer per checkout. Keep every implementation commit buildable.

## Review Focus

1. 迟到的保留令牌不能让旧快照复活。 / A stale retained token must abort a mixed update (T1).
2. 独立撤权和同批校验失败有不同结果。 / Independent revocation survives a later failed reload (T2).
3. 共享密钥轮换期间完成的旧连接测试不得恢复验证。 / A late probe cannot restore Firecrawl verification after rotation (T3).
4. 同名重建发生在校验和执行之间时，操作不得落到新实例。 / Recreating a name between capture and use must spare the successor (T4).
5. 缓存、别名、重试和待重启状态不得绕过撤权。 / Cached handles, aliases, retries and pending restarts must observe revocation (T5–T7).

---

## 文件分工与验证约定 / File ownership and checks

T1 定义共享事务。T2–T7 各自持有来源状态，测试与被测模块同放。T8 验收真实通道与成本。 / T1 owns the transaction. T2–T7 own source state and colocated tests. T8 checks both transports and cost. Paths in each task are repository-relative. Startup paths below use `INIT=src/bin/aleph-server/commands/start/builder/agent_init`.

```bash
export CARGO_TARGET_DIR="$PWD/target"
INIT=src/bin/aleph-server/commands/start/builder/agent_init
check_source() { cargo test --locked -j 1 -p alephcore --lib -- "$@" --test-threads=1; }
```

每步先核对失败断言，修复后同命令复跑，确认新测试实际执行且零失败。每次仅暂存本任务文件，核验 `git diff --cached --check` 后提交。 / For every red/green pair require the named tests to run, fail for the intended reason, then pass with zero failures. Stage only task paths and check the staged diff before each commit. Use the existing Core CI library job for deterministic regressions.

### T0 — 固定对照 / Freeze the comparison

- [ ] 在修改生产代码前 / Before editing production code, run `git rev-parse 0960cf194f` and confirm the full SHA above. Export that tree to `.superpowers/baseline/` with `git archive`. Keep the snapshot free of candidate production code. Reuse the T8 build commands and the baseline driver from that checkout. Isolate Cargo outputs and fixture homes by arm. Only the measurement fixture may be backported to that copy.

### T1 — 保留项和变更项一次校验 / Validate every token in one commit

**Files:** `src/capability/{owned_resource,ownership,provider_registry,zahir_facade,projection_host}.rs`, `src/gateway/handlers/capabilities.rs`, `src/search/handle.rs`, `src/gateway/handlers/capabilities/resource_probe.rs`, `src/gateway/handlers/capabilities/resource_probe/discovery.rs`. Tests in `provider_registry.rs` and `ownership.rs`.

**Interfaces:** 在 `owned_resource.rs` 定义 `OwnedDelta<'a> { retained: &'a [RegistrationToken], retiring: &'a [RegistrationToken], installing: Vec<OwnedResource> }`。 / Change the internal facade to `replace_owned_resources(&self, delta: OwnedDelta<'_>, publish: impl FnOnce(&Arc<OwnershipTree>, &[RegistrationToken])) -> Result<Vec<RegistrationToken>, String>`. Return only new tokens in installation order. Migrate all callers in this commit.

- [ ] 写回归 / Add `owned_batch_stale_retained_aborts` with `assert!(result.is_err())`, `assert_eq!(revision_after, revision_before)`, `assert_eq!(publishes, 0)`. Repeat for duplicate IDs, foreign owner, expired token, conflict and exhausted revision. In `owned_batch_one_notification` assert `assert_eq!((revision_delta, events), (1, 1))` for a mixed batch and `(0, 0)` for routing alone.
- [ ] 复现 / Run `check_source owned_batch_` with the new retained-token input. Confirm the old interface cannot validate the retained set.
- [ ] 修改 / Pass both sets through `ProviderRegistry::replace_owned_resources` into `OwnershipTree::replace_source_bindings_checked`. Validate every retained token under the same tree lock as retirement. Preserve the existing single prerequisite for other callers. Exchange the prepared source snapshot once, skip identical snapshots, notify only after unlocking. Preserve close and exhaustion revocations. Keep operator-only schemas and filtering in the existing description path. Extend `owned_batch_identity` with `assert_eq!(distinct_ids, 2)` for the same name across namespaces, reject collisions inside one namespace and verify an empty member result.
- [ ] 验证 / Run `check_source owned_batch_ capability::ownership gateway::handlers::capabilities` and `cargo check --locked -j 1 -p alephcore --lib --bin aleph-server`. Require success.
- [ ] 提交 / `git commit -m 'refactor(zahir): validate retained bindings in the source transaction'`.

### T2 — Search 差量发布 / Preserve Search instances

**Files:** `src/search/{handle,capability,registry,factory}.rs`, `src/config/live_apply.rs`, `src/gateway/handlers/search_config/{update,delete}.rs`, `src/gateway/handlers/secrets.rs`, `qa/web_search/drive_catalogue.py`. Tests in `handle.rs` and the QA driver.

**Interfaces:** Keep `SearchHandle::apply_config(&self, cfg: &Config) -> bool` and `snapshot(&self) -> Arc<SearchRegistry>`. Consume T1. 用 `ProviderFactoryRegistry::known_provider_types` 生成 `aleph/search/types`，保留 `aleph/search/providers`。 / Publish types from the actual factories and keep named providers.

- [ ] 写回归 / Add `search_delta_preserves_alpha` with `assert!(Arc::ptr_eq(&old_alpha, &new_alpha))`, `assert_eq!(alpha_before, alpha_after)`, `assert!(old_beta_call.is_err())`. Assert an admitted call finishes, replay keeps the same registry, changing default only changes routing, and key or network policy changes invalidate affected bindings. In `search_delta_revocation_order` reject a proposed delete plus invalid update together, then independently revoke and require `assert_eq!(upstream_calls, 0)` after failed reload. Reverse the `searxng` revision assertion when adding `remote-office`.
- [ ] 复现 / `check_source search_delta_` must expose the old whole-source replacement.
- [ ] 修改 / In `SearchHandle::publish` compare typed resolved inputs including keyed credential equality, policy, factory, contract and owner. Use process-local HMAC for secrets without trusted versions. Retain the original provider and limiter, separate routing retirement from binding validity, discard stale preparation and retry from current state. Preserve explicit boot skips. Preflight management changes before persistence and fence durable revocations before acknowledgement. Remove whole-source reissuance.
- [ ] 验证 / `check_source search:: config::live_apply search_config` covers named selection, fanout, attribution, routing and lease checks. Require all pass. Run the two catalogue drivers in T8.
- [ ] 提交 / `git commit -m 'fix(search): retain unchanged providers and fence durable revocations'`.

### T3 — 兜底与 Fetch 管理 / Admit fallback and track Fetch configuration

**Files:** `src/search/{registry,capability,web_fetch_fallback}.rs`, `src/gateway/handlers/fetch_config.rs`, `src/gateway/handlers/search_config/{update,delete}.rs`, `src/builtin_tools/web_fetch/mod.rs`, `src/capability/projection_host.rs`, `$INIT/mod.rs`. Tests in `registry.rs` and `fetch_config.rs`.

**Interfaces:** Reuse `BoundSearchProvider::search`, `invalidate_shared_firecrawl(&mut Config) -> bool`, `handle_test` and T1. `aleph/search/fallbacks` has `web-fetch-fallback` only when installed. `aleph/fetch/backends` uses saved names. / 兜底只自动调用，Fetch 仅管理和测试。

- [ ] 写回归 / `fallback_denial_is_terminal` checks `assert_eq!(fallback_calls, 0)` for denial, expiry and explicit name selection, and `1` for an eligible automatic fallback. `late_firecrawl_probe` rotates the credential during a blocked test and asserts `assert!(!verified)` on release. Pin `assert_eq!(third_party_requests, 0)` for ordinary built-in fetch.
- [ ] 复现 / Run `check_source fallback_denial_is_terminal late_firecrawl_probe` against the direct call and current saved-test completion.
- [ ] 修改 / Replace the direct fallback invocation with the existing admission path, preserving timeout and visibility. Mount Fetch through the saved connection view. Compare the captured binding before saving verification. Reconcile both sources on shared credential changes and preserve Core DNS pinning.
- [ ] 验证 / `check_source search:: fetch_config builtin_tools::web_fetch` must pass including redaction and stale completion.
- [ ] 提交 / `git commit -m 'fix(fetch): admit automatic fallback and bind verification to saved inputs'`.

### T4 — Channel 平台与实例 / Publish platform support and fence instance operations

**Files:** `shared/protocol/src/channels.rs`, `src/gateway/interfaces/mod.rs`, `src/bin/aleph-server/commands/start/builder/subsystems.rs`, `src/gateway/channel_registry.rs`, `src/gateway/channel_registry/{capability,instances,resource_matrix}.rs`, `src/gateway/handlers/channel.rs`, `src/capability/projection_host.rs`. Tests in `resource_matrix.rs` and `channel_registry.rs`.

**Interfaces:** Preserve `mount_channels(&self, registry: Arc<ChannelRegistry>) -> Result<(), String>` and `validate_channel_capture(&self, capture: &ChannelCapture) -> Option<ChannelHandle>`. / 保留服务和摘要实例 ID，平台使用 `aleph/gateway/channel-types`。

- [ ] 写回归 / `channel_types_match_boot_paths` checks `assert_eq!(types, supported_boot_types)` including 16 ordinary paths and Feishu, Webhook, iMessage. Assert `assert_eq!((starts, sends), (0, 0))` on discovery. `channel_recreated_after_capture` pauses start, stop and send, recreates the name and checks `assert_eq!(successor_effects, 0)`.
- [ ] 复现 / `check_source channel_types_match_boot_paths channel_recreated_after_capture` must expose missing rows or stale operations. Preserve already passing capture checks.
- [ ] 修改 / Derive type support from protocol, plugin and special transport constraints. Mount service, types and instances together via T1. Reuse `MountedChannels::publish_instances` snapshot reconciliation for cold, failed, changed and removed instances. Execute on the captured entry under existing association and effect checks. Keep `register_factory` compatibility and remove duplicate type lists.
- [ ] 验证 / `check_source gateway::channel_registry mounted_channel` and `cargo test --locked -j 1 -p aleph-protocol --lib` must pass. Check shutdown and a dropped notification against authoritative snapshots.
- [ ] 提交 / `git commit -m 'feat(channels): publish supported types and preserve captured instance identity'`.

### T5 — LLM 调用链 / Bind every LLM attempt

**Files:** `src/thinker/mod.rs`, `$INIT/provider_registry.rs`, `src/orchestrator/deps_builder/provider_chain.rs`, `src/providers/{default_handle,failover/provider}.rs`, `src/gateway/{codex_token_refresher,handlers/providers/handlers,handlers/thought_translation}.rs`. Tests in `src/thinker/mod.rs`, `src/providers/failover/provider.rs` and `src/gateway/handlers/thought_translation.rs`.

**Interfaces:** `MultiProviderRegistry::provider_binding(&self, name: &str) -> Option<ProviderBinding>` carries the actual `Arc<dyn AiProvider>` and UUID. / 复用现有版本和 T1，为 `aleph/llm/providers` 的每个运行时名称绑定授权。

- [ ] 写回归 / `llm_cached_binding_after_rotation` checks `assert_eq!(alpha_revision, retained_revision)` and `assert!(stale_beta_call.is_err())`. `llm_failover_rechecks_target` blocks a stream, rotates OAuth and revokes the next target. Assert `assert_eq!(revoked_attempts, 0)` and `assert_eq!(completed_streams, 1)`.
- [ ] 复现 / `check_source llm_cached_binding_after_rotation llm_failover_rechecks_target` covers cached, explicit chain and default references.
- [ ] 修改 / Bind real transports at construction, registration and `CredentialMount::replace`. Recheck the selected target on every attempt, including fallback and retries. Preserve purpose-specific clients, default selection, last-provider guard and thought translation cache identity. Reconcile on removal and close.
- [ ] 验证 / `check_source thinker:: providers::failover default_handle thought_translation codex_token_refresher` must pass with local recording providers.
- [ ] 提交 / `git commit -m 'feat(llm): validate live provider identity across cached and failover calls'`.

### T6 — Generation 主名称 / Keep one binding per Generation provider

**Files:** `src/generation/registry.rs`, `$INIT/generation_init.rs`, `src/gateway/handlers/generation_providers/handlers.rs`, `src/capability/projection_host.rs`. Tests in `registry.rs`.

**Interfaces:** Use `GenerationProviderRegistry::get(&self, name: &str) -> Option<Arc<dyn GenerationProvider>>` and `iter` to preserve selection. / `aleph/generation/providers` 使用主配置名，模态是属性。

- [ ] 写回归 / `generation_alias_keeps_primary` asserts `assert_eq!(binding_count, 1)` for two modalities and an alias, primary precedence on collision, `assert!(old_alias_call.is_err())` after replacement, and `assert_eq!(live_count, 0)` after clear.
- [ ] 复现 / `check_source generation_alias_keeps_primary` shows missing binding or stale cached access.
- [ ] 修改 / Project actual successful installations through T1. Keep canonical identity at alias resolution, share admission across aliases and expose no extra entry for a default. Retire on remove, clear and shutdown.
- [ ] 验证 / `check_source generation::registry generation_providers` must pass including failed construction and default selection.
- [ ] 提交 / `git commit -m 'feat(generation): share provider bindings across modalities and aliases'`.

### T7 — Embedding 保存与运行 / Separate saved and active Embedding identities

**Files:** `src/memory/embedding_manager.rs`, `src/gateway/handlers/embedding_providers.rs`, `src/bin/aleph-server/commands/start/builder/handlers/memory_lifecycle_tests.rs`, `src/capability/projection_host.rs`. Tests in these same modules.

**Interfaces:** Keep `project_runtime_status` and `EmbeddingManager::require_active_provider(&self) -> Result<Arc<dyn EmbeddingProvider>, AlephError>`. / `aleph/embedding/providers` 按保存 ID 管理，`aleph/embedding/runtime` 按实际运行 ID 准入。

- [ ] 写回归 / `embedding_same_id_restart` checks `assert_eq!(status.state, EmbeddingRuntimeState::RestartRequired)`, `assert_eq!(old_runtime, current_runtime)` on saved edits with continued authorization, and `assert_ne!(old_runtime, restarted_runtime)` after restart. `embedding_revoked_while_pending` checks `assert_eq!(new_calls, 0)` and `assert_eq!(status.state, EmbeddingRuntimeState::Unavailable)` when neither a saved selection nor a runtime remains. Keep `RestartRequired` for a pending selection.
- [ ] 复现 / `check_source embedding_same_id_restart embedding_revoked_while_pending` checks saved selection, same-ID edits, disabled entries and deletion.
- [ ] 修改 / Feed saved entries from successful configuration writes and runtime entries from actual initialization and switching. Publish related changes together via T1. Reject cached execution after independent revocation, preserve authorized use while restart is pending, and expose `ready` only for matching inputs.
- [ ] 验证 / `check_source embedding_manager embedding_providers` and `cargo test --locked -j 1 -p alephcore --bin aleph-server -- memory_lifecycle_tests` must pass.
- [ ] 提交 / `git commit -m 'feat(embedding): distinguish saved configurations from admitted runtimes'`.

### T8 — 双通道验收、成本与文档 / Measure both transports and update references

**Files:** Extend `src/gateway/handlers/capabilities/resource_probe.rs` and `scripts/measure_resource_discovery.py`. Create `qa/zahir_provider_dual.py` and `docs/superpowers/runs/2026-12-12-zahir-provider-granularity.md`. Correct `docs/reference/{FEATURE_LOCATOR,GATEWAY,ARCHITECTURE}.md`.

**Interfaces:** Reuse `qa/auto_mode_dual.py` transport fixture, `resource_timings`, `discovery_matrix` and `qa/web_search/run.sh`. / 复用真实 Core 与本地记录上游，基线和候选共用输入及构建配置。

- [ ] 增加探针 / Add `provider_delta_matrix` with 1, 100 and 1,000 providers. Count instance builds, changed revisions, events and errors. Under concurrent reads assert `assert!(view == before || view == after)`. In the Python driver assert `member_rows == []`, `ipc_ids == gateway_ids` for the same scope and stable snapshot, and no secret sentinels in wire data, events or logs.
- [ ] 对照 / Use the T0 snapshot. Apply the same measurement fixture to both revisions, adapting only private APIs. Run `cargo test --locked -j 1 -p alephcore --lib --no-run --message-format=json` and `cargo build --locked -j 1 -p alephcore --bin aleph-server` for each. Confirm baseline churn with the unmodified production path. Keep regression assertions separate from timing probes.
- [ ] 实测 / Run `python3 scripts/measure_resource_discovery.py .superpowers/measure --binaries .superpowers/base-lib .superpowers/next-lib --pairs 5` alternating order. Measure no-op, one edit, full replacement and concurrent description separately with 5 warmups and 30 measured operations per case per arm per pair. Record sample counts, median, p95, rotations and failures, including regressions.
- [ ] 验收 / Run `python3 qa/zahir_provider_dual.py .superpowers/base-server .superpowers/base --baseline` and `python3 qa/zahir_provider_dual.py .superpowers/next-server .superpowers/next`. Start IPC offline, enable Gateway via IPC, compare concurrent operator and member reads, disable networking and verify continued IPC. Run `bash qa/web_search/run.sh catalogue desktop` and `bash qa/web_search/run.sh catalogue gateway` with each revision's expected assertions. Require zero unexpected effects or stale calls.
- [ ] 校对 / Run `check_source capability:: search:: gateway::channel_registry generation::registry embedding_providers thinker::` and `cargo test --locked -j 1 -p alephcore --example zahir_projection_probe`. Run `for audit in capability rpc tool doc; do python3 "scripts/${audit}_wiring_audit.py"; done` on both sides, capturing each exit status and any new finding separately. Resolve links relative to each changed document. Replace the obsolete single-service and hidden-instance claims with measured visibility, support and execution rules.
- [ ] 报告 / Use `git diff --numstat 0960cf194f` and the same production paths on both sides. Split inline tests, standalone tests and docs from product code. Publish raw counts, environment, reference comparison, removal sites, failed checks and limits in the bilingual report. Evaluate 100× per workload and 50% line reduction independently. Refresh Graphify and check `git diff --check`.
- [ ] 提交 / `git commit -m 'test(zahir): verify provider lifetimes on IPC and Gateway and refresh references'`. Review the branch against the approved design and confirm a clean isolated checkout. No merge or push.
