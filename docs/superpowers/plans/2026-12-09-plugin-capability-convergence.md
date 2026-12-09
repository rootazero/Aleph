# Plugin Capability Convergence Implementation Plan

> **For agentic workers:** Required sub-skill is `superpowers:executing-plans` for in-session execution or `superpowers:subagent-driven-development` when a task has an independent deliverable. Steps use checkboxes for progress. / 主代理负责共用发布链路，在交付物独立、需要专门环境或独立审阅时分派。

**Goal / 目标** — Agent 用 Zahir 的一次 Tool 发布完成插件 Tool 的发现和调用，移除已替代的元数据转换与重复重建。 Agent discovery and dispatch use one canonical Tool publication and eliminate superseded metadata conversion and proven duplicate rebuilds.

**Architecture / 架构** — `ExtensionManager` 生产精确包实例与衍生遮蔽事实，`ToolHandlerRegistry` 按现有版本提交，`ProjectionHost` 携带同一切片，Gateway 用已获准的项目上下文和现有策略生成模型的逻辑名清单。Handlers retain the current runtime admission and withdrawal checks.

**Tech stack / 技术栈** — Rust, Tokio, `VersionedRegistry`, `ProjectionHost`, Python plugin QA and existing Gateway mock provider.

**Spec / 设计** — [分阶段收敛 / Staged convergence](../specs/2026-12-09-plugin-capability-convergence-design.md), `90501bd2e7`.

## Global constraints / 全局约束

- Work in `.worktrees/capability-plugin-system` on `codex/capability-plugin-system`. / 开发和提交在隔离工作树与分支进行。
- Keep existing package formats, public receipt fields, CLI and RPC, and persisted state. Keep approved scope, logical Tool names, ordering, native approval, Cold admission, and stale denial. / 保持现有协议与持久状态，沿用项目授权、名称、优先级、原生审批、冷启动与撤销语义。
- Reuse the registry commit gate and existing lifecycle/runtime owners. Preserve source-owned execution evidence. / 复用现有提交门和生命周期所有者，保留执行凭据。
- Compare identical inputs and result counts using matching build settings. Compare p50 and p95 separately and report missing or failed checks. / 同输入同产物口径测量，分别报告分位数和缺失项。

## Review focus / 审阅重点

| Input / 输入 | Expected behavior / 预期 | Task / 任务 |
| --- | --- | --- |
| Same-ID project package contributes zero active tools | It still masks matching global owner. Removing its last row restores the global owner in the next capture. / 项目包继续遮蔽全局同 ID，移除项目包后下次捕获恢复。 | 2, 4 |
| Project A and B publish the same logical alias | Both names remain logical in isolated model lists. Dispatch binds the right instance and stale requests fail after replacement. / 模型逻辑名稳定，调用命中对应实例，旧代被拒绝。 | 2, 3 |
| Registry provider unavailable or entry disposal races request capture | Current admission refuses absent or retired execution authority. / 当前准入拒绝缺失或已撤销的凭据。 | 2, 3 |
| Verified project fact changes without a matching active Tool | A fresh Host capture carries the new fact and preserves unrelated live entries. / 新捕获带上包变化并保留无关工具。 | 2 |
| Pi native approval expires or process exits after list capture | Invocation fails under the existing native gate and a fresh list removes the retired command Tool. / 原有原生准入拒绝已失效调用，新清单撤下命令。 | 3 |

### Task 1 — Freeze comparable baselines / 固定对照基线

**Files / 文件:** `src/gateway/execution_engine/run_loop/{inner.rs,tests.rs}`, `src/extension/{mod,lifecycle,projection}.rs`, `examples/zahir_projection_probe.rs`, `qa/plugins/{run.sh,drive_composition.py}`. Keep probe output under ignored `graphify-out/plugin-baseline/`.

**Interfaces / 接口:** The old request path is `ExecutionEngine::allowed_tool_metadata` plus `ExecutionEngine::project_request_tools` and `join_canonical_tools` in `inner.rs`. Time the matching interval from plugin selection through final model Tool definitions on both revisions. Record the count and names after projection. Count calls entering `refresh_active_plugin_tools` for transitions, scoped to the fixture manager instance.

- [ ] **1. Freeze workload / 固定负载.** Capture zero, sparse, and full selection for the same nested-schema fixture at 100 and 1,000 tools. Include one overlapping logical name across Global and two project instances and a package-only project winner. Exercise project and project-less scope. Freeze the expected ordered name/owner tuples in the harness, with fixture build outside timing.
- [ ] **2. Instrument and run the unchanged path / 测量旧路径.** Attach an opt-in ignored test or temporary probe to the existing Gateway and lifecycle test seams. Use 15 warmups and 75 samples per case for each of five independent processes. For mount, unmount, instance reload and `publish_runtime_transition_views`, capture the rebuild count for one transition after fixture setup and correlate with its final view. Preserve the probe source/patch and the exact baseline binary or record why it cannot be reproduced.
- [ ] **3. Freeze executable provenance and line-count manifest / 固定产物与统计清单.** Build `cargo build --locked -p alephcore --bin aleph-server` and `cargo build --locked -p aleph-cli --bin aleph`, preserve binary hashes and flags. Record fixed production file lists for the Agent/plugin Tool path and entire plugin subsystem. Exclude test-only Rust modules or blocks using the same classifier on both revisions and list its scope. Keep all raw counts in the run artifacts.

**中文执行要点。** 固定 100 和 1,000 个嵌套 schema 的零、稀疏、全选场景，包含两个项目的同名 Tool、只贡献遮蔽的项目包及无项目请求。沿旧入口 `allowed_tool_metadata`、`project_request_tools` 和 `join_canonical_tools` 计时。五个进程各预热 15 次并采集 75 个样本，核对有序模型名和所有者，并统计每次迁移的 `refresh_active_plugin_tools` 次数。用 `--locked` 构建 Gateway 和 CLI，保存产物哈希、编译配置、探针及生产文件统计清单。测试和文档单列。

### Task 2 — Publish canonical plugin identities and visibility / 发布规范身份与可见性

**Files / 文件:** `src/tools/registry.rs`, `src/extension/{visibility,mod,runtime_owner,lifecycle,native_runtime}.rs`, `src/capability/{zahir_facade,projection_host}.rs`. Use existing nested test modules.

**Interfaces / 接口:** `PluginToolIdentity { instance: PluginInstanceKey, logical_name: String }` is crate-internal producer metadata paired with `RegistryEntry`; `RegistryEntry::plugin_tool_identity(&self) -> Option<&PluginToolIdentity>` exposes it. Reuse the `PluginRuntimeView` package placement rule by extracting its existing `project_packages` index and predicate into a shared type. Give `RegistrySnapshot::plugin_package_visibility(&self) -> &Arc<PluginPackageVisibility>` and the facade-to-host snapshot cut the same placement value. The canonical provider key remains `entry.descriptor.name`.

- [ ] **1. Pin publication behavior / 准备发布回归测试.** Add `plugin_package_visibility_is_frozen_with_callable_entries` in registry tests. Capture a before snapshot with a global Tool visible in both projects, publish project A placement and its associated Tool mutation, then assert before still exposes the global Tool and after shows project A's chosen owner. Project B remains global. Assert both cuts contain matching entries and placement. Add `package_only_visibility_change_reaches_host_snapshot`, disabling A before publication and removing it later, with the same registered global entry throughout. Exercise an unrelated registry write and a failed replacement after placement commit and assert placement and generation persist.
- [ ] **2. Reproduce the missing contract / 证实旧行为缺口.** Run `cargo test --locked -p alephcore --lib plugin_package_visibility` and `cargo test --locked -p alephcore --lib package_only_visibility_change_reaches_host_snapshot`. First reproduce the missing atomic placement/cut interface in the test harness. Preserve the before observation.
- [ ] **3. Extend the existing registry value / 扩展现有注册状态.** Carry placement via `CanonicalToolState` and `CanonicalRead` into `CanonicalPublication`, `FacadeEntriesSnapshot`, and `HostSnapshot` from one registry cut. Keep placement in ordinary registry rebuilds and tiered projections. Feed package-only changes through the existing ordered publication channel and verify the host captures the new revision. No second live placement read in Agent.
- [ ] **4. Integrate producer commits / 接通生产提交.** Use `PluginInstanceKey` and the manifest logical name from the existing Cold/Ready setup in `runtime_owner.rs`. Native Pi starts publication in `native_runtime.rs::start_native_pi`, keeps the existing replacement, guarded publication, and exit disposal. Validate that producer identity matches descriptor source and canonical name. Stage related package placement deltas at the owning transition. Pass them to existing registry publication/retirement transactions and apply before sending their events. Use the same commit gate for package-only transitions. Derive placement from installed winner rows including `Cold`, `Disabled`, and error rows. Never hold the registry write gate across runtime startup/shutdown or an await. Verify no unrelated mutation can drop committed placement.
- [ ] **5. Verify producers and failure behavior / 验证发布与失败边界.** Run the two regression filters, `cargo test --locked -p alephcore --lib same_id_projects_publish_independent_cold_wasm_owners`, `cargo test --locked -p alephcore --lib reload_with_uncompilable_wasm_keeps_previous_version_serving`, and `cargo test --locked -p alephcore --lib canonical_plugin_lease_validation_rejects_withdrawal_from_one_publication`. All pass with unchanged old/new lease assertions and exact scope fixtures. Commit as `refactor: publish plugin tool identity and package scope together`.

**中文执行要点。** 在注册表与 Host 测试分别确认旧切片冻结、项目 A 变化不影响项目 B、项目包没有有效 Tool 也继续遮蔽、移除后恢复全局条目。先运行上方两个回归过滤器记录缺口。随后把 `PluginToolIdentity` 挂到规范条目，复用包归属索引并从 `CanonicalToolState` 一次捕获到 `RegistrySnapshot` 和 Host。Cold、Ready 和 Pi 沿现有提交事务发布，包变化随受影响 Tool 一起提交。仅包变化走同一有序发布。registry 写门不得跨宿主启动、停止或 `await`。用上方五个过滤器验证同名项目、预检失败、旧代撤销和 Host 可见性后提交。

### Task 3 — Route Agent and native Pi through the canonical Tool list / 切换 Agent 与原生 Pi 模型工具链

**Files / 文件:** `src/gateway/execution_engine/run_loop/{inner,tests}.rs`, `src/gateway/execution_engine/tool_refresh.rs`, existing Tool adapter in `src/tools/adapters`, existing Pi tests/`qa/plugins/drive_native.py`.

**Interfaces / 接口:** Agent receives `HostSnapshot` and `VisibilityCtx::for_authorized_run()`. Build the logical name→canonical entry association from `RegistryEntry::plugin_tool_identity` plus the snapshot's package placement. Supply the selected entry to `McpRegistryTool::from_canonical_entry`, with the existing logical-name adaptation. Keep compatibility APIs for their remaining callers. Apply allowlist and slash-skill constraints to logical names, preserving priority.

- [ ] **1. Add projection regression / 准备实际绑定回归.** Add `agent_plugin_tool_projection_binds_selected_instance` to run-loop tests. Test global/project A/project B, a disabled project winner, same-name built-in, allowlisted and excluded logical names, a clash between different plugin IDs, and replacement after capture. Assert model names, exact selected owner, and absence of aliases that miss a canonical binding. Assert ordinary MCP and hostless policy coverage via the existing selector tests.
- [ ] **2. Reproduce the missing routing / 证实旧依赖.** Run `cargo test --locked -p alephcore --lib agent_plugin_tool_projection_binds_selected_instance` using a canonical-only test fixture with no `ExtensionManager` Tool metadata source. Observe the old path omits the plugin Tool.
- [ ] **3. Replace the compatibility join / 切换生产入口.** Feed the canonical winner into the existing tool attachment and execution path. Preserve built-in preference, project preference and stable owner ordering using the shared comparison. Use the same entry for discovery and Tool construction. Remove Agent's `plugin_providers`, `plugin_tool_to_unified_tool`, and helper state and function calls where the caller census shows them obsolete. Keep existing lease and intent gates and visible MCP filter. Assert no `ExtensionManager` active plugin Tool snapshot reads in the production Agent request path.
- [ ] **4. Verify / 验证.** Run `cargo test --locked -p alephcore --lib agent_plugin_tool_projection_binds_selected_instance`, `cargo test --locked -p alephcore --lib canonical_projection_selector_distinguishes_fail_closed_states`, and the Cold first-call filters (`cargo test --locked -p alephcore --lib cold` with test output reviewed). Run `qa/plugins/run.sh native-approval` with the actual Gateway and Pi fixture. The captured model request lists `native_pi_qa-native-approval`, the scripted command yields the expected response, and revoked or stopped cases are denied. Commit as `refactor: project agent plugin tools from the canonical snapshot`.

**中文执行要点。** 构造只有规范发布、没有 `ExtensionManager` Tool 元数据的生产路径夹具，证实旧接线遗漏。接入已授权 `VisibilityCtx`、同一快照的包遮蔽和规范 Tool 条目，按逻辑名应用 allowlist、slash-skill、内置和项目优先级。以同一条目生成模型清单并绑定 handler。删除 Agent 独用的 `plugin_providers` 和兼容转换，保留现有可见 MCP 筛选和执行租约。运行上方 Rust 过滤器及 `native-approval`，核对模型实际看见的 Pi 命令 Tool、调用回执及失效后拒绝，再提交。

### Task 4 — Remove duplicate rebuilds and verify production surfaces / 清理重复重建并校验生产面

**Files / 文件:** `src/extension/{lifecycle,mod,projection}.rs`, `src/executor/builtin_registry/registry/free_fns.rs` and `src/gateway/mcp_face/mod.rs` for caller survey, `qa/plugins/{run.sh,drive_composition.py,drive_visibility.py}` for real request evidence.

**Interfaces / 接口:** Preserve `Views::after_transition` Hook and compatibility view effects. `sync_runtime_snapshots` is removable at a call site when the same transition already rebuilt the same view. Keep independent trigger behavior and lookup shapes as identified by their production callers.

- [ ] **1. Fix the repeatable fixture / 固定重复重建断言.** Extend lifecycle verification to assert one rebuild when mount, unmount, reload-instance or `publish_runtime_transition_views` previously rebuilt the same state twice. Include watcher-driven update and verify the same fresh view plus Hook set. Capture baseline counters from Task 1. Keep assertions scoped to the fixture manager so concurrent tests do not pollute counts.
- [ ] **2. Remove the duplication / 删除重复点.** Remove redundant call sites only after checking the preceding publication writes the same view and completing the current caller census. Keep the compatible mounted-only view and exact direct invocation. Remove public compatibility surfaces only if repo caller and API audit establishes they are superseded. Record line and function removals in the run report.
- [ ] **3. Verify / 验证.** Run `cargo test --locked -p alephcore --lib extension::lifecycle` and the existing projection publication tests. Run `qa/plugins/run.sh scope`, `qa/plugins/run.sh visibility`, and `qa/plugins/run.sh composition`, preserving mock request records. Assert project scope and shadowing, Global/project/project-less runs, direct Tool dispatch and mounted-only MCP view. If a required assertion is absent, extend the owning fixture to capture it. Confirm at least one denied path and one successful path per changed production entry point. Commit as `refactor: avoid rebuilding the plugin runtime view twice`.

**中文执行要点。** 在挂载、卸载、实例重载和 `publish_runtime_transition_views` 中核实同一状态的重复次数，断言合并后一次重建且 Hook 与兼容视图及时更新。独立 watcher 或执行器的语义由各自生产触发验证。运行生命周期测试和 `scope`、`visibility`、`composition`，保存模拟模型的实际请求，覆盖命中、拒绝、精确直接调用与已挂载 MCP 语义。补齐已有夹具缺少的断言后提交。

### Task 5 — Compare measurements and publish evidence / 对照数据并提交证据

**Files / 文件:** `docs/reference/{FEATURE_LOCATOR,PLUGIN_SYSTEM}.md`, `docs/superpowers/runs/2026-12-09-plugin-capability-convergence.md`. Add other reference corrections only when validated against callers and routing.

- [ ] **1. Repeat matched measurements / 重复同条件测量.** Alternate baseline and candidate binaries for five rounds on the frozen Tool matrix, lifecycle probes, `zahir_projection_probe` and production Gateway calls. Record environment, pinned reference commits and result equivalence. Report the median of per-process p50 and p95, per-round ranges, case counts, rebuild counts, and exact line deltas on the frozen manifest. Distinguish local projection, registry discovery, lifecycle, and Gateway elapsed time. Document any unreproducible baseline or regression with its scope.
- [ ] **2. Run final gates / 运行最终验收.** Run `cargo fmt --all -- --check`, `cargo clippy --locked -p alephcore --all-targets`, the changed Rust test modules, and the four Gateway QA scenarios after the final code changes. Inspect the first substantive error for any failing broad gate and isolate it against the baseline. Preserve outputs and counts; add targeted behavioral checks for verified failures.
- [ ] **3. Refresh locator and reference / 校对功能定位与参考文档.** Update `FEATURE_LOCATOR.md` §3.10 and the Capability map, `PLUGIN_SYSTEM.md` for `cold`, `plugins.callAgent`, and actual rebuild trigger. Verify relative links resolve. Commit with the evidence report as `docs: record plugin capability convergence and verification`.
- [ ] **4. Verify delivery / 确认交付.** Run `git diff --check bbd4b4fb4c243a434c717d9093c004abfe4525c3..HEAD`, inspect branch status and commits, and obtain one independent final wiring review. Report any remaining scope or verification limits and the measured results.

**中文执行要点。** 用冻结负载交替运行基线和候选各五轮，分开报告 Agent 投影、注册表发现、生命周期和 Gateway 调用的 p50、p95、轮次范围与结果一致性。记录重建次数及固定清单的生产、测试和文档行数。运行格式、Clippy、定向测试和四项真实 Gateway QA，失败时对照原基线定位。更新 FEATURE_LOCATOR、PLUGIN_SYSTEM 和证据报告，检查文档链接、分支 diff 与工作树状态，完成独立接线审阅后提交并据实报告。
