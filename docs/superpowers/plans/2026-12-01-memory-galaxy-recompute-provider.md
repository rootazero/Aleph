# Memory Galaxy Recompute Provider Implementation Plan / 记忆星云图重算实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans for parent integration and superpowers:subagent-driven-development for independent implementation or review when it materially helps. Track the checkboxes in this worktree. / 由主会话集成强耦合改动，独立实现或审阅可产生实质收益时才委派。

**Goal.** Package existing Memory Galaxy recompute as an on-demand provider with explicit ownership, atomic publication, and independently available graph reads. / 将现有星云图重算发布为按需 Provider，明确所有权，实现原子发布，并保持图读取独立可用。

**Architecture.** The Memory Runtime owns one recompute admission and commit boundary shared by both Dreaming pipelines. The one-shot companion computes a proposed result from a bounded snapshot. Core validates and commits it. Configuration and discovery use existing entry points. / Memory Runtime 为两条 Dreaming 路径共管受理和提交边界。伴随程序单次运行并返回计算结果，由 Core 校验并提交。配置与发现沿用现有入口。

**Tech stack.** Rust, Tokio subprocesses, serde, existing SQLite NoteStore, Aleph shared protocol and NSH packaging. / 使用现有 Rust、Tokio、serde、SQLite NoteStore、共享协议与 NSH 打包路径。

**Spec.** [Memory Galaxy recompute provider](../specs/2026-12-01-memory-galaxy-recompute-provider-design.md), approved at `582a1a365`. Use `76305d5e1` as the footprint baseline. / 设计稿提交为 `582a1a365`，资源对照基线为 `76305d5e1`。

## Global constraints / 全局约束

- Preserve graph RPC paths, authorization, wire output, Panel and retrieval behavior. Keep co-recall in Core. / 保持图 RPC 路由、授权、响应、Panel 与检索行为。共现聚合留在 Core。
- `aleph/resources/memory.graph.recompute` opts in to operator-only `descriptor.provider_status`. Discovery observes state without spawning and uses the existing cursor contracts. / Resource 显式纳入操作员视图，发现无需启动进程并沿用游标契约。
- `memory.dreaming.graph_recompute.enabled` defaults to `true`, `memory.dreaming.graph_recompute.provider_revision` to `bundled`. `config.patch` and `config.reload` use the same reconciliation. Existing Memory and Dreaming switches retain precedence. / 旧配置采用 `true` 与 `bundled` 默认值，两条配置入口共用重协调，上层开关继续约束调度。
- Enforce one admitted recompute across both pipelines. Stop and replace fence old results, settle any admitted commit, and confirm child exit before success. Preserve the incumbent when candidate preflight fails. / 两条管线共用一个额度；停用和换版封住旧结果、等待已受理的提交并确认子进程退出；候选预检失败保留现行版本。
- Keep the existing algorithms and ranking limits, including MinHash `0.82` and eight MinHash edges per note. Ship compute code in the companion and share only wire data with `aleph-server`. / 保留算法与排序限额，包含 MinHash `0.82` 门槛及每条笔记八条 MinHash 边；Core 和伴随程序只共享线协议数据。
- Build and stage through existing macOS, Linux and Windows release paths. Work in `refactor/capability-memory-galaxy` and land narrow commits there. / 经现有三平台发行路径构建和布置，分阶段提交到隔离分支。

## Review Focus / 优先审阅场景

1. Old work finishes during disable or replacement, or the Dreaming tick times out. Check publication fencing and confirmed cleanup at the process boundary. / 重算恰在停用、换版或超时时完成，验证提交封锁与回收。Tasks 1, 3, 4.
2. A late SQL error occurs after an earlier derived table has changed, or a reader overlaps the commit. Check rollback across all three tables and a coherent query result. / 后段写入失败或读取与提交重叠，验证三表回滚与读取一致性。Task 2.
3. A config change selects a broken candidate while a healthy one serves jobs. Check configured intent, effective generation, and the failed control receipt together. / 健康现行版本旁出现坏候选，验证配置意图、生效代际和失败回执。Tasks 1, 3.
4. A task returns a malformed, oversized, mismatched, or cross-partition result. Check rejection before publication, retention of prior data, and eligibility of the next run. / 畸形、超额、身份不符或越分区响应在发布前被拒，下次任务仍可执行。Tasks 3, 4.
5. A previously populated partition shrinks to one or zero notes, or a regular member calls discovery. Check stale-row cleanup, unchanged graph permissions, and operator-only status. / 缩为一条或零条笔记时清理陈旧行，普通成员发现和读图继续使用既有授权。Tasks 1, 2, 4.

### Task 1. Connect production ownership and configuration / 接通生产所有权与配置

**Files.** Create `src/memory/dreaming/recompute/mod.rs`. Modify `src/memory/runtime/{mod,services,bundle}.rs`, `src/memory/dreaming/{mod,project_cycle,stages/graph_recompute}.rs`, `src/config/types/memory/dreaming.rs`, `src/config/{patcher,reload_impact}.rs`, `src/gateway/server/mod.rs`, `src/bin/aleph-server/commands/start/{mod.rs,builder/handlers/config.rs,builder/handlers/settings.rs}`, `src/capability/projection_host.rs`, `src/gateway/handlers/capabilities.rs`, and `shared/protocol/src/capability.rs`. Extend existing Dreaming lifecycle, config and discovery tests.

**Interfaces.** `GraphRecomputeConfig { enabled: bool, provider_revision: String }`. `GraphRecomputeOwner::recompute(&self, partition: &str, store: &dyn NoteStore) -> RecomputeOutcome` is async. `RecomputeOutcome` distinguishes `Published`, `Skipped`, and `Failed`, with typed causes for the last two. `GraphRecomputeOwner::reconcile(&self, settings: &GraphRecomputeConfig) -> Result<(), AlephError>` and `GraphRecomputeOwner::stop(&self) -> Result<(), AlephError>` are async. `GraphRecomputeOwner::status(&self) -> ProviderStatus` reads one snapshot. `ProviderStatus` serializes `configured_enabled: bool`, `desired_revision: String`, `effective_revision: Option<String>`, `owner_generation: Option<u64>`, `state: ProviderLifecycleState`, `failure_reason: Option<String>`. Lifecycle values serialize as `idle`, `active`, `stopping`, `disabled`, `unavailable`.

- [ ] Extend tests with `graph_recompute_config_default_and_live_routes`, `graph_recompute_status_is_operator_only`, and `graph_recompute_stop_fences_both_pipelines`. Assert old TOML defaults, both admin entry points reconcile the mounted owner, same-value healthy update preserves the generation, a member omits the row, namespace mismatch omits the row, and both pipelines share one admission even when a caller drops its future. Assert that independent stages and graph queries survive a graph skip. / 先固定真实入口、角色边界和共用额度。
- [ ] Run `cargo test --lib graph_recompute`. Confirm the assertions expose the missing controls or the former independent entry points. / 确认测试能暴露当前缺口。
- [ ] Construct the owner in Memory Runtime, attach it to both stage builders, and fence scheduling on Memory stop before replacing or closing its backend. Route config through the existing patch and reload hooks. Explicitly opt in through the Resource source with shared status and existing role and namespace checks. During this commit only, reuse the current compute as the execution body while wiring controls, with no new public execution RPC. Return a graph-local outcome through Dreaming's existing reporting path. / 先接通生产路径，本阶段暂时复用原计算体，重算结果进入现有 Dreaming 报告。
- [ ] Run `cargo test --lib graph_recompute`, `cargo test --lib discovery_tests` and `cargo check --bin aleph-server`. Check that the new owner is used from production startup, config and Memory shutdown. / 验证测试及生产接线。
- [ ] Commit `Connect Memory Galaxy recompute ownership and controls`. / 提交生产接线。

### Task 2. Publish and read one SQLite generation / 统一 SQLite 发布与读取

**Files.** Modify `src/memory/notes/store.rs`, `src/memory/store/sqlite/notes/{mod,store_impl}.rs`, `src/memory/dreaming/{recompute/mod,stages/graph_recompute}.rs` and `src/gateway/handlers/graph/query.rs`. Update the existing graph and SQLite test fixtures that call the split write methods.

**Interfaces.** `GraphDerivedRows { communities: Vec<(String, usize, f32, usize)>, insights: Vec<(String, String)>, related: Vec<(String, String, f32)> }` holds the current stored row shapes. Add async `NoteStore::replace_graph_derived(&self, partition: &str, rows: &GraphDerivedRows) -> Result<(), AlephError>` and `NoteStore::read_graph_derived(&self, partition: &str, visible: &HashSet<String>, per_node: usize) -> Result<GraphDerivedRows, AlephError>`.

- [ ] Add `graph_derived_replace_rolls_back_all_tables`, `graph_derived_query_uses_one_read_snapshot`, and `graph_recompute_clears_empty_and_single_note_partitions`. Fail an insert in the final table and assert the complete previous value and a second partition both survive. Overlap reader and writer and assert the reader returns a complete old or new result. Seed prior rows and verify live refresh clears derived data for both small-partition cases. / 固定跨表失败、并发读取和小分区清理。
- [ ] Run `cargo test --lib graph_derived` and `cargo test --lib graph_recompute_clears`. Confirm failures with the prior publication path. / 确认旧路径会失败。
- [ ] Replace the three writers with one transaction. Make the default for unsupported writers return an error. Read communities for the same partition scope, keep the existing top-three related-edge filter over visible endpoints and preserve bridge and surprising insight ordering and visibility. Use those queries inside one read transaction. Keep read APIs needed by retrieval and lint. Use the NoteStore partition snapshot to decide small-partition handling even when a Dreaming stage has filtered its context notes. Trace the top-level schedulers to prove previously populated empty partitions reach this path on eligible cycles. / 收拢事务，保留社区分区范围、可见端点的前三条相关边和两类洞察的顺序与过滤，并检查上游调度确实可达。
- [ ] Run `cargo test --lib graph_derived`, `cargo test --lib graph_recompute`, `cargo test --lib gateway::handlers::graph`, and `cargo test --lib note_retrieval`. Expected results include unchanged cold reads and zero partial publications. / 验证冷缓存、原子发布和检索。
- [ ] Commit `Publish and read Memory Galaxy derivatives atomically`. / 提交事务边界。

### Task 3. Replace in-process compute with the companion / 迁出进程内计算

**Files.** Create `crates/aleph-graph-provider-ipc/{Cargo.toml,src/lib.rs}`, `crates/aleph-graph-provider/{Cargo.toml,src/main.rs,src/graph/mod.rs}`, and `src/memory/dreaming/recompute/{install,process}.rs`. Modify workspace `Cargo.toml` and `Cargo.lock`, owner and stage, and migrate the pure compute modules and test fixtures from `src/memory/notes/graph/`. Reuse trusted companion support in `src/gateway/pty/provider_install.rs` and the process and framing precedent in `src/gateway/interfaces/webhook/process.rs` and `crates/aleph-webhook-provider-ipc/src/lib.rs`.

**Interfaces.** The IPC crate owns `GraphSnapshot`, graph input and result data, and `GraphDerivedRows` moved from Task 2, with re-exports at existing Core sites. It defines `PROTOCOL_VERSION: u16 = 1`, `JobIdentity { generation: u64, request_id: u64, partition: String }`, `RecomputeRequest { identity: JobIdentity, graph: GraphSnapshot, documents: Vec<(String, String)> }` and `RecomputeResponse { identity: JobIdentity, derived: GraphDerivedRows }`. `run_companion(&self, request: RecomputeRequest, cancel: CancellationToken) -> Result<RecomputeResponse, ProviderError>` is async. Use separately bounded request and result frames. Define and document limits with tests on both sides of each bound, including work-amplifying inputs. Apply admission before loading snapshot bodies so skipped jobs do not accumulate snapshots. / 先受理再读取正文，避免并发跳过时积压快照。

- [ ] Add `graph_provider_one_job_then_exit`, `graph_provider_rejects_invalid_response_and_recovers`, `graph_provider_retire_waits_for_child`, and `graph_provider_failed_preflight_preserves_incumbent`. Exercise bounded framing, wrong protocol and identity, foreign endpoints, invalid numbers, nonzero exit, timeouts during bidirectional I/O, dropping the Dreaming future, and recovery. Compare a deterministic corpus against the migrated pre-refactor test expectations. / 固定协议、控制与算法兼容性。
- [ ] Run `cargo test --lib graph_provider` before replacing the execution body to confirm the former path supplies no process lifecycle or IPC rejection. / 验证测试覆盖原路径缺口。
- [ ] Move algorithms and their tests together. Validate metadata and candidate handshake before retiring a healthy selection. At boot, inspect metadata only. Use a supervised task that owns kill and wait independently of the Dreaming caller. Serialize publication admission with the owner fence, and let already admitted SQLite work settle before retiring the generation. Validate response size, shape, identity, endpoints and finite score ranges before shared NoteStore publication. Remove temporary execution wiring and obsolete Core modules while preserving retrieval's materialized queries. / 迁出算法，接上受信进程和身份校验，删除临时及被替代路径。
- [ ] Run `cargo test -p aleph-graph-provider-ipc -p aleph-graph-provider`, `cargo test --lib graph_recompute`, `cargo test --lib graph_provider`, `cargo check --bin aleph-server` and `cargo tree -p alephcore --edges normal`. The tree includes the IPC crate and excludes `aleph-graph-provider`. / 验证新旧边界、真实退出与算法依赖归属。
- [ ] Commit `Run Memory Galaxy algorithms in an owned one-shot provider`. / 提交伴随程序计算。

### Task 4. Integrate release, verify production paths and reconcile docs / 接通发行、验收生产路径并校对文档

**Files.** Modify `scripts/nsh_package.sh`, `scripts/install.sh` and `.github/workflows/aleph-app-release.yml`. Create `qa/memory/graph_provider_lifecycle.py` and `docs/superpowers/runs/2026-12-01-memory-galaxy-recompute-provider-evidence.md`. Update `docs/reference/{FEATURE_LOCATOR,MEMORY_SYSTEM,RELEASE}.md` where the actual behavior changes.

**Interfaces.** Package `aleph-graph-provider` with protocol and revision metadata through the existing companion staging flow. Publish a platform-matched `aleph-graph-provider-$TRIPLE$SUFFIX` asset. The production QA accepts `--server` and `--companion` with installed artifacts. Reuse the same seeded profile, config, executable options and sampling windows between the baseline and refactor.

- [ ] Add packaging and QA coverage, then run the packaged QA scenario. Before staging support lands it should expose the missing graph companion. With staging in place, assert cold boot and repeated discovery have no provider PID, all three derived outputs appear through graph queries, disable and replace return after observed exit, stored reads survive and re-enable recomputes, and a member remains limited to existing partition permissions. Include crash/timeout and a second eligible run. / 通过实际安装产物证明生命周期与结果到达。
- [ ] Wire native packaging, signed payload placement, artifact upload/release validation and packaged QA gates for macOS, Linux and Windows. Preserve existing Terminal and Webhook staging. / 三平台沿用现有伴随程序发行流程。
- [ ] Run `bash -n scripts/nsh_package.sh`, `cargo fmt --all --check`, targeted tests from Tasks 1–3, the local release package build, and `python3 qa/memory/graph_provider_lifecycle.py --server "$STAGED_SERVER" --companion "$STAGED_GRAPH_PROVIDER"`. Record observed host and artifact provenance. / 验证脚本、Rust、发行包和产品链路。
- [ ] Record binary sizes, idle Core RSS, peak and active Core-plus-provider RSS, first-job duration and repeat latency on the same seeded corpus in matched alternating release runs. Log toolchain, feature set, corpus size, sample counts, metrics and measured deltas. Report each platform at the level exercised. / 记录可复现的发行体积、常驻及活跃 RSS、冷任务与重复延迟。
- [ ] Reconcile locator and reference docs against the live config, Capability row, stage, transaction and packaging callsites. Review the whole branch for replaced paths, authorizations and preserved reads, run `git diff --check 76305d5e1..HEAD`, and commit `Ship and verify the Memory Galaxy provider`. / 对照生产调用点更新参考文档，复审分支并提交证据。
