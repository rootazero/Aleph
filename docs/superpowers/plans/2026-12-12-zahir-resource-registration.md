# Zahir Resource Registration Implementation Plan / 注册与发现实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 一次声明、成组发布、按权发现、精确撤回。 / Declare once, publish atomically, discover within scope and withdraw by exact token.

**Architecture:** ProviderRegistry holds the publication with its binding. OwnershipTree validates ownership. ProjectionHost joins live Channel status after ZahirFacade selects one catalog view. / 复用现有目录和所有权树，在同步读锁之外关联通道状态。

**Tech Stack:** Rust, Tokio, serde_json, existing Python Gateway fixtures / 沿用现有依赖。

**Spec:** [Approved design / 已批准设计](../specs/2026-12-12-zahir-resource-registration-design.md)

## Global Constraints

- 仅在 `.worktrees/zahir-registration` 执行。 / Use `codex/zahir-registration` based on `1da04e12d6`. Preserve the public Provider API, IDs, provider IDs, canonical schema fingerprints, visibility, versions, wire fields, cursors and ordering.
- 不修改模式、路由或 Harness。 / Keep modes, selectors, Harness, Tools, Hooks, Specials, ordinary providers, Skills and unrelated resource projections intact. No new registry or remote API.
- 每批一次版本、一次通知，失败和无变化均静默。 / Preflight before mutation. Commit only prepared memory updates. No await or external I/O under sync locks. Keep admitted Search calls and the route swap.
- 同一台机器、同一配置。 / Use the same host and unoptimized profile for both builds. Run the following from the worktree.

```bash
export CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=6 CARGO_PROFILE_TEST_DEBUG=0 RUST_MIN_STACK=33554432
core_tests() { cargo test --locked --offline -p alephcore --lib -- "$@"; }
```

## Review Focus

1. 旧令牌晚到 / Reinstall under the same ID must survive a late withdrawal.
2. 版本耗尽 / Exhaustion must reject publication and still permit authority invalidation.
3. 初始冲突 / A conflict in the last initial entry must leave no observable publication.
4. 状态滞后 / Stale Channel generations must never attach to fresh descriptors.
5. 越权发现 / Matching a namespace must not expose an ordinary provider or bypass member restrictions.

---

### Task 1: Batch lifecycle / 成组挂载与撤回

**Files:** `src/capability/{projection_host,provider_registry,ownership,zahir_facade}.rs`, `src/gateway/handlers/capabilities.rs`, `src/gateway/handlers/capabilities/resource_probe.rs` (new test module / 新增测试探针).

**Interfaces:** Retain `ProjectionHost::mount_gateway_resources(&self) -> Result<(), String>` and `mount_channels(&self, registry: Arc<ChannelRegistry>) -> Result<(), String>` and the facade batch callback. / 保留宿主入口与批量回调。

- [ ] 先建立基线 / Add ignored `resource_probe` using the production mount, replacement, removal and `describe_mounted` paths. Measure Gateway pair and 1, 100, 1000 dynamic entries with warmup and timed samples. Assert counts, revisions, fingerprints and RPC success outside timed sections. Run `core_tests resource_probe --ignored --nocapture` and retain the executable under `graphify-out/baseline/` for alternating runs.
- [ ] 写失败用例 / In host tests inject a duplicate authorization ID and a first Channel instance conflict, then assert `assert_eq!(after_revision, before_revision)` and `assert!(matches!(changes.try_recv(), Err(tokio::sync::broadcast::error::TryRecvError::Empty)))`. In registry tests exercise revoked/disposed owners, duplicate IDs, stale tokens, generation exhaustion and `u64::MAX` revision. Assert unchanged routes and bindings on rejection, invalid leases on repeated close.
- [ ] 复现 / Run `core_tests capability::provider_registry capability::projection_host capability::ownership` and record failing assertions on the old implementation.
- [ ] 接通批处理 / Use checked revision preflight before `replace_source_bindings`, preserve conflicting IDs and match exact tokens by ID. On exhaustion allow authority removal without publishing a reused revision. Advance and notify once per change. Test one successful batch and silent no-op.
- [ ] 合并挂载 / Subscribe before snapshot, submit service and initial instance declarations together, then only generation deltas. Submit both Gateway registrations together. Withdraw each host group in one batch. Delete compensating rollback and unused single-item functions. Verify old tokens cannot withdraw replacements.
- [ ] 验证 / Repeat the three filters plus `capability::zahir_facade search::handle` and check clean exit. Commit the tested files with `git commit -m 'fix(zahir): publish and retire mounted resource groups atomically'`.

### Task 2: Typed declaration and scoped discovery / 类型化声明与按权发现

**Files:** task 1 registry, host, facade and handler, `src/capability/{mod,owned_resource}.rs` (new internal module / 新增内部模块), `src/gateway/{network_access,security/authorization,channel_registry/capability}.rs`, `src/search/{mod,capability,handle}.rs`.

**Interfaces:** `OwnedResource::new(id: CapabilityId, contract: &'static ResourceContract, source: ResourceSource) -> Self`, `ProjectionHost::describe_owned_resources(&self, scope: &Scope, audience: ResourceAudience) -> Vec<ResourceDescription>` (async). Replace only the internal owned batch input with `Vec<OwnedResource>`. / 保留原有公共注册接口。

- [ ] 测试发现 / Add `declared_resource_round_trip` in handler tests using an unlisted test ID. Assert `assert_eq!(row["schema"], expected_schema)` and matching fingerprint, successful fresh resolution, then absence after removal. Reject old leases on reinstall and old Search routes on replacement. Exercise member, operator, internal, wrong facet and namespace, ordinary provider and closed host. Run `core_tests gateway::handlers::capabilities` to record the missing row before migration.
- [ ] 声明和绑定 / Cache the existing canonical fingerprint per static contract, attach explicit audience and source to the exact owned binding. Derive owner and visibility from the descriptor. Migrate network, authorization, Search, Channel instances and service. Compare the IDs, schema versions, provider IDs and fingerprints against the baseline probe. Retain the prepared Search provider mapping and ArcSwap callback.
- [ ] 统一读取 / Filter one `ProviderRegistry::map_entries` view by role, closure, binding, scope and visibility. Order network, authorization, Search by name, Channel by capability ID, then service. Match Channel ID and generation against a live snapshot outside the read lock. Limit status to `channel_id`, `platform`, `state`. Remove the RPC list and redundant schema and lookup helpers. Preserve Special and Tool cursors.
- [ ] 并发验证 / Interleave replacements and reads using barriers. Assert `assert!(rows == old || rows == new)` across the whole group. Force stale or missing status, lag and a sensitive fixture value. Assert omission and no secret in serialized responses. Check a retained Channel binding stays valid.
- [ ] 验证 / Run `core_tests capability::provider_registry capability::projection_host capability::ownership capability::zahir_facade capability::versioned_registry search::handle tools::registry:: gateway::channel_registry gateway::handlers::capabilities --include-ignored --skip resource_probe`. Record failures independently. Commit only the task paths with `git commit -m 'refactor(zahir): discover scoped resources from registered contracts'`.

### Task 3: Empirical acceptance / 实测验收和校对

**Files:** `docs/reference/{FEATURE_LOCATOR,ARCHITECTURE}.md`, `docs/research/aleph_modularization_plan.md`, `docs/superpowers/runs/2026-12-12-zahir-registration.md` (new / 新增).

**Interfaces:** Production RPC `capabilities.describe`, test binaries from tasks 1 and 2. / 复用真实 RPC 和前后两个测试程序。

- [ ] 回归 / Repeat the original 222-test selection and affected Channel tests. Run `python3 scripts/capability_wiring_audit.py`, `cargo test --locked --offline -p alephcore --example zahir_projection_probe`, `cargo build --locked --offline --profile test -p alephcore --bin aleph-server --example zahir_projection_probe`. Expect no new severed wires or test regressions.
- [ ] 真实进程 / Run `python3 qa/channels/measure_channel_discovery.py --server target/debug/aleph-server --namespace aleph/gateway/channels` and `python3 qa/gateway_authorization.py --server target/debug/aleph-server --evidence graphify-out/auth` plus `python3 qa/gateway_network_access.py --server target/debug/aleph-server --evidence graphify-out/network`. Check returned resource contracts and access controls. Record any fixture limitations.
- [ ] 对照 / Alternate both binaries with `--ignored resource_probe --nocapture` for at least five pairs. Run `target/debug/examples/zahir_projection_probe` five times. Report p50, p95, ranges, profiles, exact counts and checks, failures, production/test/docs line deltas from `1da04e12d6` and measured progress toward 100× and 50%. Avoid cross-profile comparisons.
- [ ] 校订 / Verify source anchors, remove stale production `effect_claim` references, annotate research §6.5 with `VersionedRegistry::transact`, document authority and cursor boundaries in both languages. Obtain independent review and retest any fixes. Run `git diff --check 1da04e12d6` and verify clean status after committing by path with `git commit -m 'docs(zahir): record registration evidence and refresh capability references'`.
