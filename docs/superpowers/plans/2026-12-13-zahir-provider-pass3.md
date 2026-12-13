# Zahir Provider Pass 3 Implementation Plan / Zahir 提供商第三轮实施计划

## 执行记录 / Execution status

本轮设计和计划均获批准。[验收报告](../runs/2026-12-13-zahir-provider-pass3.md)记录样本、失败、撤回和复跑入口。下表记录实际执行状态。下方原计划的复选框保留审批时的内容，包括按条件跳过的方案。 / Design and plan approved. The report records samples, failures, rejections and reproduction. This table records execution. The original checklists below retain the approved wording, including conditional alternatives.

| 任务 / Tasks | 结论 / Outcome |
|---|---|
| 1–2 | 双侧不变量、空目录、受控交错和诊断补丁已验证。 / Verified symmetric invariants, empty registry, ordered contention and trace patch. |
| 3 | 撤回 Browser 短路。未发现逐项取锁值得替换的证据。 / Rejected the Browser shortcut. Per-entry checks retained. |
| 4–5 | 分开测量构造、发布与释放。撤回 TLS 共享和双线程候选。 / Measured construction, publication and drop. Rejected shared TLS and two-worker trials. |
| 6–9 | 已验证 Channel 发布、写入确认、重叠读取、退役、取消与关停。 / Verified publication, writes, overlapping reads, retirement, cancellation and shutdown. |
| 10–11 | 已检验七类来源。修正 Search 和 MCP，合并五处撤回构造。 / Checked seven sources, fixed Search and MCP, and consolidated five withdrawals. |
| 12 | 真实双通道及两轮配对完成。完整 Core 库测试构建受内存保护中止，分组验证。 / Live transports and two paired runs completed. The memory guard stopped full Core library test builds. Used split checks. |
| 13 | 复核改动和证据，记录审计旧债。未合并、推送或部署。 / Reviewed changes and evidence. Existing audit failures recorded. No merge, push or deployment. |

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 用同口径证据降低发现与替换成本，保证 Channel 成功后可读，收敛重复生命周期。 / Reduce measured discovery and replacement costs, make acknowledged Channel writes readable and consolidate duplicate lifecycle handling.

**Architecture:** Rust Core 持有授权与状态。沿用 `ProjectionHost`、`OwnershipTree`、`OwnedDelta` 和调用凭证，为同一挂载的来源变更与目录提交建立可验证的先后关系。 / Core owns authority and state. Connect source revisions to catalog commits within one mount using the existing host, tree, delta and call guards.

**Tech Stack:** Rust, Cargo `--locked`, Tokio watch, reqwest 0.13 native-tls, Python 3, Desktop IPC, Gateway WebSocket, Graphify.

**Spec:** [已批准的设计 / Approved spec at 733b4a8967](../specs/2026-12-13-zahir-provider-pass3-design.md) · [完整要求与命令 / Brief and commands](../prompts/2026-12-13-zahir-provider-pass3.md) · [受控交错 / Lock schedules](../prompts/2026-12-12-zahir-discovery-lock-contention.md)

## Global Constraints / 全局约束

- A = `9ff4ada520ed1d061d9ea7f287ae98c65710f50e`。B 在 `.worktrees/zahir-provider-pass3` 的 `refactor/zahir-provider-pass3`。批准计划后开始。仅按路径提交，不改主工作区或上轮证据，不合并、不推送。 / Start only after approval. Commit by path in B. Preserve main and prior evidence. No merge or push.
- **Everything externally composable is a Capability.** 遵守 [路由](../../reference/SUBSYSTEM_ROUTING.md) 和 [红线](../../reference/REDLINES.md)。无新注册中心、RPC、持久化格式、UI 或模型依赖。宿主仅适配 I/O，复杂 UI 留在共享 Panel。 / Keep existing contracts. Hosts adapt I/O, the shared Panel owns complex UI, models choose recovery, the Harness surfaces errors. DeepSeek Flash only if selected.
- 一个来源一次内存提交。配置、Vault、外部系统分别提交。不得跨调用者缓存授权、持同步锁跨 `await`、触发上游或冷启动。旧引用不得新准入，已准入的调用和流排空。 / Atomicity covers one in-memory source. Separate persistence boundaries. Recheck authority per caller, release synchronous guards before await, keep discovery passive and drain admitted calls and streams.
- 先复现，优先设计或类型，再用 lint 或 CI 测试，最后才考虑文字约束和人工审查。代码注释英文，文档双语。独立需求和重大架构变更另行确认。 / Reproduce first. Prefer design, types and executable gates over rules. English code comments and bilingual docs. Confirm scope or major architecture changes separately.
- 分别计分每种负载的 100× 和相同路径生产 Rust 减半，保留失败与反向结果。 / Score 100× per workload and halving production Rust on identical paths separately. Keep failures and losses.

## Review Focus / 重点反例

1. 旧版驱动放过 A 的错误重放。两侧均应拒绝。 / Invalid A replay must fail just like B (T1).
2. 只有一个后端时不存在第二个具名默认项。不能把重放计作切换。 / A one-backend replay must never count as a named route switch (T4).
3. 下一次替换在读取动态状态时发生。等待不能漏行、延长预算或泄露受限变更。 / A second replacement during a live join must not omit rows, extend deadlines or leak restricted activity (T8).
4. 旧挂载延迟确认，重挂刚好使用相同版本。旧确认必须失效。 / Equal revisions on different mounts cannot satisfy each other (T6).
5. 同名同配置重建后旧探测才结束。不得把新对象标成已验证。 / A late successful probe cannot verify a recreated backend (T10).

---

## 工作边界与入口 / Ownership and execution

主代理使用 `superpowers:executing-plans` 协调以下可单独验收的任务。T1–T5 依次给出证据、候选和去留结论，T6–T8 共用一个发布契约，T9–T11 分别校验调用、来源和复用，T12–T13 做整体复验。只在独立交付、专属环境、日志隔离或独立审阅时委派。主代理做 T2 发现测量时可由只读审阅者核对 TLS 依赖，做 T6 时可由另一位在独立检出复现 T9。每位写入者从明确 SHA 在项目 `.worktrees/` 下另建分支，使用私有证据目录。主代理核对差异、回执和用例后按提交集成。不要让并发编译污染计时。

The lead owns integration and reruns. T1–T5 establish evidence before selecting candidates. T6–T8 share one publication contract. T9–T11 cover dispatch, individual sources and reuse. T12–T13 verify the whole result. Parallelize only independent work, e.g. read-only TLS review during T2 and isolated T9 reproduction during T6. Give each writer a separate project worktree, branch and evidence root at a recorded SHA. Verify diffs, receipts and tests before integrating commits. Keep builds out of timed windows.

**文件分工 / File map.** `scripts/` 管配对、统计和临时诊断补丁，`src/gateway/handlers/capabilities/resource_probe*` 管本地夹具与断言，`src/capability/` 管目录、所有权与发布，`src/search/` 管有效输入和客户端，`src/gateway/channel_registry*` 管实例身份和派发，handlers 只传递结果。`qa/` 运行真实传输。各任务列出确切文件，未证实的候选只留在实验副本。 / Scripts own measurement, probes own fixtures, capability modules own publication, Search owns transport, ChannelRegistry owns instances and dispatch, handlers propagate results and QA exercises real transports. Exact files follow. Keep unsupported candidates in disposable copies.

以下命令从 B 根目录运行。每次新建运行目录，禁止复用已有结果。`check_core` 在测试存在时必须实际运行匹配项，零匹配不能算通过。`save_step` 只传本任务实际改动的文件。 / Run from B. Use a new directory per run, require nonzero test counts and pass only changed task paths to `save_step`.

```bash
export BASE_SHA=9ff4ada520ed1d061d9ea7f287ae98c65710f50e
export E="$PWD/.superpowers/pass3"
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export TMPDIR="$E/tmp" LIBCLANG_PATH="$E/clang" CARGO_INCREMENTAL=0
export BINDGEN_EXTRA_CLANG_ARGS="-isystem $(gcc -print-file-name=include)"
export CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_NET_OFFLINE=true
export CARGO_TARGET_DIR="$E/target-B" PYTHONDONTWRITEBYTECODE=1
private_run() (
  run_dir=$(mktemp -d "$E/tmp/run.XXXXXXXX") || exit 1
  export HOME="$run_dir" ALEPH_HOME="$run_dir/.aleph" TMPDIR="$run_dir"
  export XDG_CONFIG_HOME="$run_dir/config" XDG_CACHE_HOME="$run_dir/cache" XDG_DATA_HOME="$run_dir/data"
  "$@"
)
check_core() { private_run cargo test --locked -j 1 -p alephcore --lib -- "$@" --test-threads=1; }
save_step() {
  local message="$1"
  shift
  git add -- "$@" && git diff --cached --check -- "$@" && git commit -m "$message" -- "$@"
}
```

**构建降级 / Build limits.** 先 `private_run cargo test --locked -j 1 -p alephcore --lib --no-run --message-format=json`。A 的 `logs/core2.log` 记录可用内存 2,069,136 KiB、退出 −15。保持 2 GiB 保护，先串行、停掉自己的竞争构建。若仍受限，在 `$E` 的独立源码副本按文件分组，仅屏蔽无关测试入口，保留生产代码、测试辅助、所选断言及 Cargo 依赖参数。记录屏蔽清单、diff、构建命令、二进制哈希及 `--list`，用 `private_run "$FOCUSED_BIN" "$filter" --test-threads=1` 对照匹配名与忽略项。逐组列明 SHA 和未覆盖项。禁止将定向程序标成全量通过。 / Native first. Preserve the memory guard. On resource failure partition only unrelated test entry points in separate copies. Retain production code, helpers, selected assertions and Cargo settings. Archive excluded names, diffs, commands, hashes and test inventories. Report each binary and uncovered cases separately.

### Task 1: Symmetric measurement driver / 双侧测量契约

**Files:** Modify `scripts/measure_resource_discovery.py`, `.github/workflows/repo-contracts.yml`. Create `scripts/test_measure_resource_discovery.py`.

**Interfaces:** `samples(path: Path, providers: bool = False) -> dict[str, list[int]]`, `delta_samples(text: str, path: Path) -> dict[str, list[int]]`, `quantile_ns(values: list[int], q: float) -> int`. Preserve `directory --providers --pairs 5 --binaries A B`.

- [ ] 写 `test_replay_rejected_on_either_arm`，从完整 35 轮夹具分别注入 A、B 的错误换代。 / Corrupt each arm separately. `with self.assertRaises(ValueError): samples(path, True)`. Add `test_nearest_rank` with `self.assertEqual(quantile_ns(list(range(1, 31)), .95), 29)`.
- [ ] `python3 scripts/test_measure_resource_discovery.py`，确认旧 A 错误通过或新接口缺失。 / Confirm false acceptance or missing API.
- [ ] 去掉按侧放宽的校验。严格检查重复、缺失、非零错误、插桩混入、探针数量和 `PROBES_OK`。每个子进程独立 HOME、ALEPH_HOME、XDG、临时目录、配置、Vault、端口并保留工具链。 / Reject missing, duplicate, failed, traced and truncated runs symmetrically. Isolate every child while preserving toolchains.
- [ ] 为 p50/p95/p99 使用排序后 `ceil(q*n)-1`，报告每对中位数、范围、胜数、合并分位数、吞吐和 A/B。 / Use nearest rank, retain per-pair and pooled results. Add the Python test next to the existing repository contract checks.
- [ ] 重跑 Python 命令并验证 `python3 scripts/measure_resource_discovery.py --help`。 / Require all tests green and the existing CLI intact.
- [ ] `save_step 'test: enforce symmetric resource measurements' scripts/measure_resource_discovery.py scripts/test_measure_resource_discovery.py .github/workflows/repo-contracts.yml`

### Task 2: Discovery attribution / 发现归因

**Files:** Modify `src/gateway/handlers/capabilities/resource_probe.rs`, `src/gateway/handlers/capabilities/resource_probe/discovery.rs`, T1 driver and tests, `scripts/resource_discovery_trace.patch`. Trace only in copies of `src/capability/{provider_registry,ownership,zahir_facade,projection_host}.rs` and `src/gateway/handlers/capabilities.rs`.

**Interfaces:** Preserve `async fn discovery_matrix()` and `async fn resource_timings()`. Trace `capabilities.describe` from request to encoded response. Add `async fn controlled_discovery_matrix()` in the diagnostic patch. `fn catalog() -> Vec<OwnedResource>` remains the 1,000-entry fixture. Keep `DISCOVERY,case,sample,rows,bytes,describe,encode` in ns. Key diagnostic records by process, case, sample, thread and interval.

- [ ] 增加 `true_empty_is_distinct_from_namespace_miss`、`matched_output_has_equal_wire_bytes`。 / Assert `assert_eq!((entries, hits), (0, 0))` for true empty, `(1000, 0)` for a miss, and `assert_eq!(actual_bytes, expected_bytes)` for deterministic matched fixtures. Keep the old `empty` label for the miss and add `true_empty`.
- [ ] `check_core true_empty_is_distinct matched_output_has_equal`，确认旧夹具把空目录当成零命中。 / Verify the old fixture has 1,000 entries. Check the old patch with `git apply --check` only inside a disposable archive.
- [ ] 分开完整产品配置与同条目、同命中、同字节的合成配置。覆盖空、零命中、稀疏、密集、Channel，各跑无写、双读、同 ID 替换。 / Cross all five fixtures with no writer, two readers and same-ID replacement. Match full product inputs separately from synthetic catalog shape. Compare IDs, order, schemas, fingerprints, revisions, live states, errors, member filtering and redaction outside timing.
- [ ] 在临时副本重建补丁。 / Instrument caller and visibility checks, each registry/tree lock request, acquisition and release, entries scanned, copies, live join, sort, response construction, JSON encode, allocation count and bytes, CPU, peak RSS and wall time. Use thread-local allocation counters with logging outside measured spans. Add only disjoint intervals in each sample before computing quantiles.
- [ ] `controlled_discovery_matrix` 用有界事件断言 `assert_eq!(observed, expected)`。写持锁→首次读尝试→写释放，扫描读持锁→写尝试→读释放→写提交，首次读释放→写持锁→扫描尝试→写释放。 / Prove all three schedules from the linked brief. Use bounded channels and release on timeout. Separate imposed pauses and scheduler delay. Never infer lock order from sleep or a barrier. Mark eliminated synchronization points explicitly.
- [ ] `check_core true_empty_is_distinct matched_output_has_equal mixed_catalog_matches_the_rpc_contract descriptions_preserve_protocol_bytes`。另在诊断副本运行 `private_run "$TRACE_BIN" controlled_discovery_matrix --ignored --nocapture --test-threads=1`。 / Require all matching tests and all three traces. Validate a clean patch application in a new copy, then collect uninstrumented A before any candidate.
- [ ] `save_step 'test: distinguish discovery shape and controlled contention' src/gateway/handlers/capabilities/resource_probe.rs src/gateway/handlers/capabilities/resource_probe/discovery.rs scripts/resource_discovery_trace.patch scripts/measure_resource_discovery.py scripts/test_measure_resource_discovery.py`

### Task 3: Discovery candidates / 发现候选

**Files:** `src/capability/zahir_facade.rs`, `src/gateway/handlers/capabilities/resource_probe/discovery.rs`. Conditional `src/capability/{ownership,provider_registry}.rs`. Check `shared/protocol/src/capability.rs` and `src/gateway/handlers/capabilities.rs`.

**Interfaces:** Keep `ProviderRegistry::map_entries<T>(&self, map: impl FnMut(&ProviderEntry) -> Option<T>) -> Vec<T>` and `OwnershipTree::registration_generation(&self, token: &RegistrationToken) -> Option<OwnerGeneration>`. Only if justified, add `fn current_registrations(&self, tokens: &[&RegistrationToken]) -> Vec<bool>` in `ownership.rs` using the same exact-token check in input order.

- [ ] 写 `absent_browser_skips_entry_lookup` 和 `recreated_name_rejects_old_token`。 / In diagnostics assert `assert_eq!(browser_entry_lookups, 0)` when absent. In regular tests assert `assert!(!visible_ids.contains(&retired_id))` before recreation and `assert_eq!(tree.registration_generation(&old_token), None)` afterwards. Verify present/visible and present/out-of-scope Browser cases.
- [ ] 对 A 运行 `private_run "$TRACE_BIN" absent_browser_skips_entry_lookup --nocapture --test-threads=1`，确认先查目录。 / Confirm A performs the lookup. Keep existing passing behavior as characterization.
- [ ] 仅当 T2 指向无关查找时，把 `self.browser.as_ref()?` 提至 `describe_browser_provider` 查表之前。其他复制、投影和编码开销一次只改一处。 / Trial one measured cause at a time. Only try batched validation if repeated acquisition remains material. Maintain registry→tree lock order, exact expiry and visibility checks. Never use ID-only `generations_for`. Keep dynamic sampling, sorting and serialization outside synchronization guards.
- [ ] `check_core recreated_name mixed_catalog descriptions_preserve_protocol_bytes owned_discovery_never_mixes_gateway_batches`，并运行 `private_run cargo test --locked -j 1 -p aleph-protocol --lib`。 / Require green tests, identical output and unchanged blank/unknown parameter behavior. Check facet, pagination and stale cursors only where supported. Apply T12 decision rules before retention. New indexes or immutable catalogs require renewed approval.
- [ ] 按实际通过的候选逐项提交，例 `save_step 'perf: skip absent browser lookup' src/capability/zahir_facade.rs src/gateway/handlers/capabilities/resource_probe/discovery.rs`。 / Keep regression tests and report negative results even when no production change survives.

### Task 4: Search and same-ID replacement / 分离两种全换

**Files:** `src/gateway/handlers/capabilities/resource_probe/provider_delta.rs`, `src/gateway/handlers/capabilities/resource_probe.rs`, `scripts/measure_resource_discovery.py`, `scripts/test_measure_resource_discovery.py`, `scripts/resource_discovery_trace.patch`. Conditional `src/capability/{provider_registry,ownership}.rs`.

**Interfaces:** `fn provider_delta_matrix()` uses `SearchHandle::apply_config(&self, cfg: &Config) -> bool`, `snapshot(&self) -> Arc<SearchRegistry>`. The independent registry trial uses `ProviderRegistry::replace_owned_resources(&self, tree: &OwnershipTree, delta: OwnedDelta<'_>, publish: impl FnOnce(&[RegistrationToken])) -> Result<Vec<RegistrationToken>, String>`.

- [ ] 写 `route_only_preserves_backends` 和 `test_route_requires_real_transition`。 / Assert `assert!(Arc::ptr_eq(old_provider, new_provider))`, `assert_eq!((revisions, events), (0, 0))` and reject a repeated default presented as a switch. Count route swaps separately from source notifications.
- [ ] `check_core route_only_preserves_backends search_delta_retired_routes` 和 `python3 scripts/test_measure_resource_discovery.py`。 / Verify the old driver lacks `route`. Record passing baseline invariants.
- [ ] 每种规模 1、100、1,000 跑重放、切换、单改、全换、并发读写。100 和 1,000 轮换 `alpha`、`beta`。规模 1 在合法的自动与具名默认路由之间切换，先证明两者实际可区分。若产品不支持，记录不可达并另列最小两项对照。 / Distinguish actual single-provider automatic versus named routing or explicitly mark it unsupported and add a separate two-item control. Never inflate the one-item result.
- [ ] 保留 5+30 轮，分别断言重放 0、单改和并发 1、全换 N 个发布指针及版本变化，资源变更一次通知。 / Verify exact old/new batch membership on each concurrent read and new-only after success. Include unchanged health, one backend, conflict, revision exhaustion, rollback and cancellation. Keep `builds` from historical pointer comparisons labeled as turnover. Count real factory invocations independently. 用独立 TLS 诊断对照 `SSL_CTX_new` 与 `SSL_CTX_set_default_verify_paths` 调用数，计时运行移除调试器。 / Count TLS calls separately from timing.
- [ ] 诊断副本标记 `SearchHandle::{prepare,rebuild,publish}` 的生效输入、Vault、`ProviderFactoryRegistry::build_for_reload`、校验、锁等待与持有、发布、通知和最后引用释放。 / Separate apply time from final drop by timing release of the retained snapshot. Measure Zahir same-ID replacement with prepared registrations and no HTTP clients. For 100 full rotations compare serial and controlled overlap on the same CPU set, logging CPU time, runnable delay, RSS, counts and errors. Report unresolved attribution if overlap does not reproduce the reversal.
- [ ] `check_core route_only_preserves_backends owned_batch_revision_exhaustion projected_config_conflict exhausted_catalog_withdrawal`，再运行 T12 配对。 / Rerun Python tests. Only move proven input-only work before the registry write lock. Revalidate revocation, expiry, conflicts and exhaustion at commit. Verify notifications after unlock and no publication on candidate failure.
- [ ] `save_step 'test: separate routing, construction and publication costs' src/gateway/handlers/capabilities/resource_probe/provider_delta.rs src/gateway/handlers/capabilities/resource_probe.rs scripts/measure_resource_discovery.py scripts/test_measure_resource_discovery.py scripts/resource_discovery_trace.patch`。 / Commit any accepted registry optimization separately by its changed paths.

### Task 5: Transport isolation / 传输隔离

**Files:** Experiment in `$E` against `src/search/{factory,handle}.rs`, `src/search/providers/{base,tavily}.rs`, `Cargo.toml`, `Cargo.lock`. Retain only proven changes and regression tests.

**Interfaces:** Keep `build_client() -> Result<reqwest::Client>` and the public factory contract. For the trial use `BatchTransport::client(&self) -> Result<reqwest::Client>` in `base.rs` and `TavilyProvider::with_client(api_key: String, client: reqwest::Client) -> Result<Self>` in `tavily.rs`. Scope the transport to one prepare call and one effective policy.

- [ ] 在不计时副本运行 `private_run cargo tree --locked -p alephcore -e features -i reqwest@0.13.5`。 / Check the resolved native TLS connector, session ownership, certificate validation and proxy behavior on each supported platform. If mutable session isolation cannot be demonstrated, stop this candidate before integration. Keep the original path on unverified platforms.
- [ ] 写 `batch_transport_keeps_pools_and_secrets_separate` 与 `next_batch_reloads_trust`。 / With local TLS and proxy fixtures assert `assert_ne!(connection_a, connection_b)`, `assert!(!session_reused_across_backends)`, `assert_eq!(seen_auth, expected_auth)` and `assert!(old_root_after_rotation.is_err())`. Exercise retries, wrong host, SNI, ALPN, pinned DNS, proxy/no proxy, 30 s timeout and disabled redirects. Use distinct synthetic secrets with no logged values.
- [ ] `check_core batch_transport next_batch_reloads_trust`，用故意复用客户端的临时负对照证实检测器能抓共享。 / Prove the isolation test detects intentional pooling in a disposable local-only control. Never ship that control.
- [ ] 只有 T4 证明构造成本有意义时，试验按策略复用无凭据 TLS 配置。路由重放和单改不预建全批。 / Prepare lazily for changed Tavily backends. Each client owns a separate pool. Preserve validation for empty keys and retain all other factories. Avoid process caches. Compare bounded Tokio or Rayon work only after measuring independent work, CPU quota and peak memory per builder. Log the derived worker cap and compare to serial execution.
- [ ] `check_core batch_transport next_batch_reloads_trust search_delta test_tavily_provider` 并重复 T4、T12。 / Require isolation and stable full-apply benefit without single-item, replay, routing or one-edit loss. Gate all optimizations on T12. Otherwise remove the candidate, dependencies and unused hooks.
- [ ] 有收益时用 `save_step 'perf: reuse isolated Search TLS preparation within one batch'` 加实际路径。 / On rejection keep the reproducible experiment and decision in T13, with no speculative production API.

### Task 6: Channel publication receipt / 实例发布确认

**Files:** `src/gateway/channel_registry.rs`, `src/gateway/channel_registry/instances.rs`, create `src/gateway/channel_registry/publication.rs`, modify `src/capability/projection_host.rs`.

**Interfaces:** `ChannelRevision { mount: Uuid, sequence: u64 }` identifies one source commit. `ChannelPublishError::{Closed, Superseded, Failed, Timeout, Exhausted}`. `ChannelRegistry::publication_target(&self) -> Result<Option<ChannelRevision>, ChannelPublishError>` returns `None` only before first mount. `async fn wait_published(&self, target: ChannelRevision, deadline: tokio::time::Instant) -> Result<(), ChannelPublishError>`. Internal types are `pub(crate)` and re-exported from `channel_registry.rs`. Reuse `MountedChannels::publish_instances` and the current changes subscription.

- [ ] 写 `old_mount_cannot_ack_same_sequence`、`coalesced_ack_covers_prior_commit`、`exhaustion_keeps_withdrawal_possible`。 / Assert `assert_ne!(old.mount, new.mount)`, `assert_eq!(old.sequence, new.sequence)`, `assert_eq!(wait_old, Err(ChannelPublishError::Superseded))`, `assert!(earlier_wait.is_ok())` after a newer full commit and `assert!(retired_admission.is_err())` at `u64::MAX`.
- [ ] `check_core old_mount_cannot_ack coalesced_ack exhaustion_keeps`。 / Verify missing acknowledgement behavior. Reproduce the wrapping wake counter and declaration overflow in isolated fixtures.
- [ ] 用同一来源临界区记录成员变更与 checked 版本，区分未挂载、活动和已关闭。 / Couple checked revision reservation to membership/declaration mutation, including replacement, removal, expiry and restored declarations. Preflight overflow before destructive changes. Allow fail-closed withdrawal even at exhaustion. No wrap, panic, duplicate catalog or bump on replay. The existing wrapping watch value can only wake the worker.
- [ ] 从同一视图捕获来源代次与条目，锁外采样。发布前复核挂载与版本，过时候选不得写回。 / Validate and publish under the established commit order with no await. Advance the applied watermark only after the complete catalog commit, including valid no-delta reconciliation. Subscribe before testing state. Bind failure to its revision. Reject stale acknowledgements. Close and worker exit wake all waiters.
- [ ] `check_core old_mount_cannot_ack coalesced_ack exhaustion_keeps channel_retained_revocation instance_snapshot_releases mounted_channel_service`。 / Require all to pass. Exercise initial mount before serving, missed signals, shutdown and a retry after transient failure without a new change. Permanent failure must not spin.
- [ ] `save_step 'feat: acknowledge committed Channel instance revisions' src/gateway/channel_registry.rs src/gateway/channel_registry/instances.rs src/gateway/channel_registry/publication.rs src/capability/projection_host.rs`

### Task 7: Write success boundary / 写入成功边界

**Files:** `src/gateway/handlers/{channel,config}.rs`, `src/config/patcher.rs`, `src/gateway/channel_registry.rs`, `src/gateway/channel_registry/publication.rs`, `src/capability/projection_host.rs`.

**Interfaces:** Reuse T6 `ChannelRegistry::wait_published` for mounted completion. 在来源提交时捕获 `ChannelRevision` 并传至最外层，禁止解锁后重新取目标。 / Capture the exact target inside the mutation and carry it to the handler. Never sample a new target after unlocking. Use the remaining operation deadline, capped at five seconds for this wait. Five seconds is a proposed finite fallback, tested with injected deadlines. No change to public RPC response types.

- [ ] 写 `mounted_mutation_waits_for_publication`、`saved_but_unpublished_is_not_success`、`cancelled_writer_does_not_cancel_reconcile`。 / Use bounded events to hold the publisher. Assert `assert!(!writer.is_finished())`, `assert!(old_admission.is_err())`, then `assert_eq!(read_generation, committed_generation)` immediately on success. For failure assert `assert!(response.error.is_some())` and compare persisted state to the actual save result.
- [ ] `check_core mounted_mutation saved_but_unpublished cancelled_writer`。 / Confirm premature success or missing failure propagation before wiring.
- [ ] 清点 `handle_create`、`handle_delete`、`handle_start`、`handle_stop`、替换、配置补丁、回滚、重载、文件观察和 Legacy 注册路径。 / For each exit record the authority, commit, locks released and caller that reports success. Use fallible internal completion for externally reported operations. Keep boot registration separate. Do not treat an ID-only legacy return as publication proof. Never await confirmation inside a nested operation holding configuration, source or adapter guards.
- [ ] 把确认接到最外层成功出口，无变化重试也要检查待发布目标。 / Capture a target covering the mutation. Confirm after unlocking. Propagate precommit, persisted-but-unpublished and closed errors through existing mappings. Reconcile after cancellation from host-owned state. Never restore invalid persisted credentials. Preserve exact `config.patch` policy receipts and saved state on post-save failure.
- [ ] `check_core mounted_mutation saved_but_unpublished cancelled_writer channel_config_exact_instance test_handle_patch_config test_handle_reload`。 / Exercise success, timeout, failure, cancellation, replay, rollback and close for configuration and instance paths. No blocked writer after close.
- [ ] `save_step 'fix: confirm Channel publication before write success'` 加本节变更文件。 / Pass only changed task files.

### Task 8: Complete reads / 连续写入下的完整读取

**Files:** `src/capability/projection_host.rs`, `src/gateway/handlers/capabilities.rs`, `src/gateway/handlers/capabilities/resource_probe/discovery.rs`, `src/gateway/channel_registry/resource_matrix.rs`.

**Interfaces:** Preserve `describe_mounted` and its wire shape. Add `ProjectionHost::describe_owned_consistent(&self, scope: &Scope, audience: ResourceAudience, deadline: tokio::time::Instant) -> Result<Vec<ResourceDescription>, ChannelPublishError>` as an async operation using T6. Keep the lower-level filtering check private to the join and its tests. Reuse `SERVICE_UNAVAILABLE`.

- [ ] 写 `second_write_during_join_restarts_read`、`restricted_queries_skip_channel_wait`、`churn_cannot_extend_read_deadline`。 / Pause the second publication during a join. Assert `assert!(!operator.is_finished())`, `assert!(member_rows.is_empty())`, `assert_eq!(unrelated_rows, expected_rows)`, and after release `assert_eq!(rows, full_second_batch)`. On timeout assert `assert_eq!(error.code, SERVICE_UNAVAILABLE)` and `assert!(response.result.is_none())`.
- [ ] `check_core second_write_during_join restricted_queries_skip churn_cannot_extend lagging_channel_projection`。 / Prove the current low-level omission is safe but insufficient at RPC level.
- [ ] 用 audience 和作用域在查行之前判断是否覆盖 `aleph/gateway/channels`。 / Include unscoped operators, first insertion and last deletion even with zero old rows. Skip members and irrelevant namespaces. Apply policy and expiry filters without waiting for hidden rows. Never use a missing row as evidence of lag.
- [ ] 固定 T7 同一预算，读前后对照挂载、来源版本、发布版本和精确代次。 / Discard inconsistent views, wait outside locks, re-read with fresh caller authorization and tokens and rebuild the response. Return a sanitized error on timeout, failure, close or remount. Discovery must not trigger a publish, dial or retry loop without a bounded deadline. Preserve the Special cursor, schema order, digest names and operator-only raw `channel_id`.
- [ ] 重跑本节四个过滤器和 `check_core mixed_catalog resource_matrix channel_declaration_replacement`。 / Cover independent revocation during wait, recovery on a new request and stable reads after release. Measure extra operator latency separately in T12.
- [ ] `save_step 'fix: bound Channel discovery across overlapping publications'` 加本节变更文件。 / Supply the changed paths above.

### Task 9: Dispatch after retirement / 退役后的派发

**Files:** `src/gateway/channel_registry.rs`, `src/gateway/channel_registry/resource_matrix.rs`.

**Interfaces:** Preserve `send_public_telecom(&self, channel_id: &ChannelId, message: OutboundMessage) -> ChannelResult<SendResult>` and the cancellable, approved, direct and Legacy signatures. Reuse `capture_registration`, `validate_channel_capture` and existing submission guards.

- [ ] 写 `retired_telecom_never_submits`、`admitted_telecom_finishes_once`。 / Hold the adapter, queue a send, retire or recreate, then release. Assert `assert_eq!(submissions, 0)` and `assert!(result.is_err())` before admission. If admitted before retirement assert `assert_eq!(submissions, 1)` and compare the original receipt policy. Include cancellation on both sides of submission and expiry.
- [ ] `check_core retired_telecom admitted_telecom approved_telecom_lock_wait bound_retirement_discards`，按真实入口记录红绿。 / Reproduce per dispatch path with local counters.
- [ ] 仅对复现的绕过路径，在最终提交点重验原代次并保留既有凭证至完成。 / Fix only proven bypasses. Preserve pre-submit cancellation, post-submit receipts and draining. Remove the obsolete direct path. Never hold a synchronous guard across I/O.
- [ ] 重跑相同过滤器和 `check_core gateway::channel_registry`。 / Require zero unauthorized dispatches and unchanged accepted outcomes.
- [ ] `save_step 'test: enforce Channel admission at submission'` 加变更路径。 / Commit verified fixes separately when needed.

### Task 10: Source-specific regression cases / 来源差异与回归

**Files:** `src/search/{handle,registry,capability}.rs`, `src/gateway/handlers/search_config/test.rs`, `src/gateway/handlers/fetch_config.rs`, `src/gateway/handlers/fetch_config/source.rs`, `src/thinker/llm_binding.rs`, `src/providers/failover/{provider,tests}.rs`, `src/generation/registry.rs`, `src/memory/embedding_manager.rs`, `src/gateway/handlers/embedding_providers.rs`, `src/mcp/manager/{provider_binding,provider_resources}.rs`.

**Interfaces:** Keep `ResourceLease::begin(&self) -> crate::error::Result<RunningCapabilityCall>`, `ResourceSet::revoke(&self, name: &str)`, `SearchHandle::refresh(&self, cfg: &Config, changed_key: Option<&str>) -> bool` and each source's existing public contract. For each row use its own red/green cycle and commit. Reuse already-covered tests rather than duplicating them.

| 来源与用例 / Source and test | 必须断言 / Required assertions | 最小修复方向 / Fix only on reproduction |
|---|---|---|
| Search `late_probe_cannot_verify_recreated_backend` | `assert!(!recreated.verified)` and `assert_eq!(fallback_after_denial, 0)` | 保存对象变更前后对比精确身份，覆盖具名、类型、自动兜底、Vault 中断和私网变化。 / Bind late completion to the same saved identity. Preserve separate named, type and fallback checks. |
| Fetch `fetch_replay_has_no_resource_event` | `assert_eq!(resource_events, 0)` and `assert_eq!(pinned_peer, connected_peer)` | 区分配置通知与资源通知，保存、草稿测试及直接抓取分别检查。 / Separate config and resource events, saved, draft and direct fetch. |
| LLM `cached_chain_denies_after_renewal` | `assert!(stale.admit().is_err())` and `assert_eq!(stream_end_count, 1)` | 默认、显式链、故障转移、续期和缓存共用有效凭证。 / Guard defaults, explicit chains, failover, renewal and cached references to stream end. |
| Generation `aliases_follow_primary_revocation` | `assert!(alias.begin().is_err())` and `assert!(primary.begin().is_err())` | 别名共享主项身份。单删别名保留主项，保存失败不切换。 / Share primary identity. Preserve it on alias-only removal or failed save. |
| Embedding `restart_rejects_old_runtime` | `assert!(saved.begin().is_ok())` and `assert!(old_runtime.begin().is_err())` | 分离未启用、保存、启动、停止、重启与凭据失效。 / Separate saved and live leases across stop, restart and credential loss. |
| MCP `ready_connection_denies_retired_item` | `assert!(connection.is_ready())` and `assert_eq!(retired_item_requests, 0)` | 在就绪连接上验证逐项资源和提示词，保留模板 URI 契约。 / Enforce existing per-item authority. Verify templates without inventing new semantics. |

- [ ] 对每行先定位已有测试，缺失才加上述精确反例。 / Record the existing or new test name and original SHA for each row.
- [ ] `check_core "$case_name"`，核对失败来自该断言。 / Require the actual assertion failure before production changes. Retain passing characterizations.
- [ ] 每次只修一个确证缺陷。 / Close each proven bypass at the authoritative source. If a new persistent identity or public contract is required, report evidence for separate approval instead of introducing a second registry.
- [ ] `check_core "$case_name"` 和对应模块全组，检查旧引用、已准入完成、保存失败和关闭。 / Rerun both focused and module tests. Check dispatch counts and redaction.
- [ ] `save_step "test: enforce $case_name"` 加该来源实际路径。 / Commit by source with a separate fix commit for each defect.

### Task 11: Shared lifecycle and deletion / 生命周期复用与删除

**Files:** `src/capability/{owned_resource,resource_set,projection_host}.rs`, `src/search/handle.rs`. Update other T10 paths only for demonstrated duplicate callers.

**Interfaces:** Reuse `OwnedDelta<'a> { retained: &'a [RegistrationToken], retiring: &'a [RegistrationToken], installing: Vec<OwnedResource> }`. If token splitting genuinely repeats, trial `fn partition_bindings<'a>(tokens: impl Iterator<Item = &'a RegistrationToken>, keep: impl FnMut(&RegistrationToken) -> bool) -> (Vec<RegistrationToken>, Vec<RegistrationToken>)` in `owned_resource.rs`. Compare with standard `Iterator::partition` before adding a helper.

- [ ] 为七类来源逐一列身份、构建、保留、准入、撤销、关闭、通知、可发现子项与证据。 / Inventory seven sources and independently manageable children. Identify two real consumers of the same semantics and the old lines to remove. Flag unregistered external operations for scope review. No identities for retries, mirrors or TLS internals.
- [ ] `check_core replay_retains_admission withdrawing_a_dependent channel_retained_revocation search_delta`。 / Freeze existing cases. Add `partition_preserves_exact_retained_tokens` only when splitting is shared. Assert `assert_eq!(retained, expected_retained)` and `assert_eq!(retiring, expected_retiring)` including same-name recreation.
- [ ] 保留各调用方的判等和路由，复用已有发布和关闭路径。 / Keep source equality local, remove replaced branches, duplicate state and obsolete hooks. Reject a wrapper that merely renames standard iteration, increases code without removing risk or conflates MCP and ResourceSet ownership.
- [ ] 重跑本节及 T9–T10，`git diff --check`，确认旧入口无生产调用。 / Verify exact retained generations, health, notifications, leases, no dead entry points and no unmatched deletion.
- [ ] `save_step 'refactor: share proven provider lifecycle operations'` 加实际迁移和删除路径。 / If no common operation survives, document why and skip the refactor commit.

### Task 12: Matched trials and live acceptance / 配对与真实服务验收

**Files:** T1–T4 probes and driver, `qa/zahir_provider_dual.py`, `qa/web_search/{run.sh,drive_catalogue.py}`, `qa/channels/measure_channel_discovery.py`, `qa/auto_mode_dual.py` as a reference. Store raw evidence under `$E`.

**Interfaces:** Each arm exports absolute `A_LIB_TEST`, `B_LIB_TEST`, `A_SERVER`, `B_SERVER` and independent `A_TARGET`, `B_TARGET`. Record production SHA, probe SHA, overlay diff, compiler and binary hashes, system, CPU affinity, memory, flags, load and role fixtures. No `--baseline` on either arm.

- [ ] 从 A 和待测提交各建干净归档，使用同一版仅测试夹具与驱动。 / Archive A and B separately. Verify production files against Git blobs. Overlay identical test-only fixtures where needed and record unavoidable adapter differences. Keep instrumentation patches in separate copies and exclude them from the speed comparison. Build first in matched profiles and target directories. Retain the executable paths from Cargo JSON.
- [ ] 每侧先跑原生测试和服务构建，按前述限制拆分。 / Per arm run the following from its archive with its own `CARGO_TARGET_DIR`. Record pass, fail, ignored, blocked and unrun names separately. List tests before running, isolating any real-account tests from local fixtures.

```bash
private_run cargo test --locked -j 1 -p aleph-protocol --lib
check_core capability:: search:: gateway::channel_registry fetch_config thinker:: providers::failover generation::registry generation_providers embedding_manager embedding_providers mcp::manager gateway::handlers::channel gateway::handlers::config gateway::handlers::search_config
private_run cargo test --locked -j 1 -p alephcore --bin aleph-server -- memory_lifecycle_tests
private_run cargo test --locked -j 1 -p alephcore --example zahir_projection_probe
private_run cargo build --locked -j 1 -p alephcore --bin aleph-server
private_run cargo build --locked -j 1 -p aleph-desktop-host --features gateway-admission --example search_ipc
```

- [ ] `private_run python3 scripts/measure_resource_discovery.py "$E/$trial/paired" --providers --pairs 5 --binaries "$A_LIB_TEST" "$B_LIB_TEST"`。 / Use a fresh `$trial` per candidate. Alternate AB/BA with identical CPU limits and a new process per arm per pair. Require 5 warmups plus 30 accepted samples per cell per run, at least 150 per arm. Keep controlled concurrency and diagnostics separate. For optimized lock tails use matched `--release` builds and `--pairs 20` without `--providers`, targeting 600 per arm. State any shortfalls.
- [ ] 预先固定目标指标，发现耗时、同 ID 发布和全量轮换各自判定。 / Use per-case describe, same-ID replacement and full rotation duration separately. Require all five pair medians faster, `max(B_medians) < min(A_medians)`, pooled `p95_B <= p95_A`, identical semantics, no stable regression on protected paths and a fresh independent repeat. Inspect reader and writer tails together. Reject a cost transfer, noisy result or security loss. Remove a rejected candidate before the next trial. Price correctness changes separately. Publish all p50/p95/p99, pair ranges, wins, ratios, CPU, RSS, counts, errors and regressions.
- [ ] 在 `qa/zahir_provider_dual.py` 记录成功创建、删除后第一次发现的结果和耗时，不轮询到成功。 / Capture immediate reads without retry masking. Add `assert report['concurrent_reads'] == 40` and `assert report['member_rows'] == 0` per completed standard cycle. Retain operator equality, policy receipt, upstream and model assertions. Prove failed first reads remain visible with a local fault fixture. Report baseline failures rather than relaxing the checks.
- [ ] 每侧五轮从关闭网络启动，同一 Core 通过 IPC 开启 `gateway:network`、配对 WebSocket、并发操作员及成员读取、关网络后 IPC 再读。 / For each `arm` set `server` and `CARGO_TARGET_DIR` to its own binary and target. Run offline first without waiting on a port. Archive at least 200 comparisons per arm. Keep extra stress reads out of the standard count.

```bash
for round in 1 2 3 4 5; do
  private_run python3 qa/zahir_provider_dual.py "$server" "$E/$trial/$arm-dual-$round" || exit 1
done
```

- [ ] 为每次脚本分配独立空闲的 `GATEWAY_PORT`、`MOCK_PORT`、`SEARX_A_PORT`、`SEARX_B_PORT`，验证本地夹具地址。 / Allocate fresh ports per run. From the corresponding archive run `private_run env SKIP_BUILD=1 KEEP=1 QA_ROOT="$E/$trial/$arm-$transport" bash qa/web_search/run.sh catalogue "$transport"` for `desktop` and `gateway`. Verify the printed server path. Run `private_run python3 qa/channels/measure_channel_discovery.py --server "$server" --namespace aleph/gateway/channels` separately. Preserve individual receipts and any failed prerequisites. Require no external traffic.
- [ ] `save_step 'test: check immediate Channel reads over IPC and Gateway' qa/zahir_provider_dual.py`，仅在脚本确有变更时提交。 / Commit only verified script changes. Repeat affected checks on the final product revision.

### Task 13: Independent review, deletion accounting and delivery / 独立复审、删减核算和交付

**Files:** Create `docs/superpowers/runs/2026-12-13-zahir-provider-pass3.md`. Check and update `docs/reference/{FEATURE_LOCATOR,ARCHITECTURE,GATEWAY,CAPABILITY_SETTINGS,REDLINES,SUBSYSTEM_ROUTING}.md` where affected. Record execution status in this plan.

**Interfaces:** Compare the original A with one final product SHA and identify later documentation-only commits. Keep raw logs, tool versions, fixture manifests, isolated builds, diagnostic patches, accepted and withdrawn candidate diffs under `$E`. Put runnable commands and portable scripts in Git.

- [ ] 独立审阅者从最终差异、实际调用点和原始数据检查权限、并发、回滚、等待转移及证据。 / Assign a fresh read-only whole-branch review while the lead independently recomputes results. Reproduce findings, add failing regressions, fix the lowest-cost enforceable cause, rerun affected measurements and request re-review. Record unresolved issues explicitly.
- [ ] 在 A 与最终候选分别运行下列审计并保存标准输出、错误和退出码。 / Run all five audits independently on each arm and compare normalized findings by name, including setup failures, warnings and missing event producers. Do not hide existing debt with baseline updates.

```bash
for audit in capability_wiring rpc_wiring tool_wiring doc_wiring event_wire; do
  private_run python3 "scripts/${audit}_audit.py" >"$evidence/$audit.log" 2>&1 && code=0 || code=$?
  printf '%s\n' "$code" >"$evidence/$audit.exit"
done
```

- [ ] `git diff --name-status -M "$BASE_SHA" HEAD` 和 `git diff --numstat -M "$BASE_SHA" HEAD`，提交文档后再次核对。 / Pair renamed paths and count additions, removals, before, after and net changes on the same union of paths. Classify Rust test modules, inline test items and probes separately using the same source-span rule on both sides. Count scripts, documentation and other files separately. Validate category totals against Git. List deleted symbols and remaining consumers. Report missed goals without changing the denominator.
- [ ] 双语报告逐项写出设计假设、实测、反向证据、未跑项、文档差异、修正与遗留。 / Link working commands, exact revisions, proof of ordering, latency distributions and counterexamples. Update locator and references against actual code. Verify links relative to each document, shell syntax via `bash -n`, Python tests, and `rustfmt --edition 2021 --check --config skip_children=true` on changed Rust files with the crate's actual edition.
- [ ] `graphify update . --no-cluster`，必要时 `uvx --offline --from graphifyy graphify update . --no-cluster`。 / Refresh only isolated graphs. Record counts, parse limits and source checks. Verify `git diff --check "$BASE_SHA" HEAD` and `git diff --check`.
- [ ] `save_step 'docs: publish Zahir pass 3 evidence and contracts'` 加报告、计划和实际变更的参考文档。 / Recheck links, audits affected by docs, `git status --short --branch` and `git log --oneline "$BASE_SHA"..HEAD`. Report branch, worktree, SHA list, evidence location and the distinction between changes, tested revisions, commits and deployment. Stop before merge or push.
