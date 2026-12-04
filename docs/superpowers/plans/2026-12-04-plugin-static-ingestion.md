# Plugin Static Ingestion Implementation Plan / 插件静态导入实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal / 目标:** Unify install and discovery semantics and verify the static Claude Code, Pi and DSH integrations through their production routes. / 统一安装与发现语义，从生产入口验收三方静态兼容。

**Architecture / 架构:** Core stages and validates before publication. AdapterRegistry supplies the one format selection path and a source-aware package cache. Gateway uses its existing per-instance publication rules. / Core 暂存并校验后发布。AdapterRegistry 统一格式识别及依赖源文件的缓存。Gateway 复用现有实例发布规则。

**Tech Stack / 技术栈:** Rust, Tokio, git2, tempfile, serde_json, existing plugin QA shell and Python drivers. / 复用现有 Rust、Tokio、git2、tempfile、serde_json 与插件 QA。

**Spec / 设计:** [插件导入与原生宿主设计 / Plugin ingestion and native host design](../specs/2026-12-04-plugin-ingestion-native-host-design.md)

## Global Constraints / 全局约束

- Work only in `refactor/plugins-compat` under `.worktrees/plugins-compat`; record baseline `7baabe3d91c4a14220d8a3915fe797b59a22c665` and existing gitlinks. / 仅在隔离分支工作并记录基线与 gitlinks。
- Keep user/project/local identity and source provenance, public callable behavior, Aleph/Codex/Cursor formats and format precedence. / 保留作用域、来源、公开行为与既有格式优先级。
- Preparation has no active plugin side effects. Runtime authorization and scope stay in Core. / 准备阶段不激活插件，运行时授权和作用域由 Core 管理。
- Compare the same fixtures and build profiles with measured counts and times. Record `100×` and production-code halving only if achieved. / 同夹具同构建配置实测，达标后才宣称百倍提速或代码减半。
- English code comments, bilingual docs, project-root paths, no push or merge. / 英文代码注释和双语文档，路径相对仓库，不直接合并或推送。

## File Map / 文件职责

| Files / 文件 | Responsibility / 职责 |
| --- | --- |
| `src/browser/error.rs`, `qa/plugins/bench_ingestion.py` | Repair the existing compile-only test match; collect matched ingestion data. / 修复测试穷尽匹配，采集配对数据。 |
| `src/extension/marketplace/{installer,mod}.rs`, `src/extension/validation.rs` | Own preparation, candidate validation and disk publication. / 共享准备、校验和磁盘发布。 |
| `src/gateway/handlers/plugins/handlers/install.rs`, `src/bin/aleph-server/commands/plugins.rs`, `interfaces/cli/src/{lib.rs,commands/plugins_cmd.rs}` | Adapt source and scope at real online and offline entry points. / 连通在线和离线入口。 |
| `src/extension/manifest/{adapter,inputs,manifest_cache,mod}.rs`, `src/extension/manifest/adapters/{pi,dsh,foreign}.rs`, `src/discovery/scanner.rs` | Shared candidate selection, reads, invalidation and package normalization. / 统一识别、读取、失效和规范化。 |
| `qa/plugins/run.sh`, `qa/plugins/drive_install.py`, `qa/plugins/plant_*.py` | Use the current shell/Python QA path for new install scenarios and compatibility fixtures. / 通过现有 QA 入口覆盖安装及兼容夹具。 |
| `docs/reference/{FEATURE_LOCATOR,PLUGIN_SYSTEM,SUBSYSTEM_ROUTING}.md`, `docs/superpowers/runs/2026-12-04-plugin-static-ingestion-receipt.md` | Publish measured static coverage and operator semantics. / 记录静态覆盖、实测数据与使用语义。 |

## Review Focus / 审阅重点

- Invalid archive or repo and a concurrent contender must leave committed bytes and scope intact (A2). / 坏包和并发冲突不能改动已提交的内容或作用域。
- Online ZIP or release supplied with project scope must not fall back to user scope (A3). / 项目 ZIP 或 release 不可落到用户范围。
- `package.json` changes from Pi to DSH or a higher-priority marker appears after a warm read (A4). / 暖读后格式变更及高优先级标记新增必须失效。
- Pi explicit empty resources, plain Node packages, and mixed DSH patches must retain distinct semantics (A5). / Pi 空资源、普通 Node 包及混合 DSH patch 要各自正确处理。
- A marketplace update commits to disk but the runtime reload fails (A2). / 磁盘提交成功但运行时重载失败应明确报告。

---

### Task 1: A1 · Restore the baseline and capture comparable inputs / 恢复基线并固定输入

**Files / 文件:** `src/browser/error.rs:266`, `crates/aleph-slot-api/src/browser/error.rs:226`, `qa/plugins/bench_ingestion.py`, previous [receipt and methodology](../runs/2026-11-28-plugin-capability-composition-receipt.md).

**Interfaces / 接口:** Keep exhaustive `spec_7_1_signal`; benchmark runner accepts `--server PATH --fixture PATH --repetitions N --output PATH` and emits raw JSON trials; use the same fixture digest for both revisions. / 保留穷尽匹配。测量程序接受固定二进制、夹具、次数和输出路径，记录原始样本。

- [ ] Reproduce `E0004` with `CARGO_INCREMENTAL=0 CARGO_PROFILE_TEST_DEBUG=0 cargo test --locked -p alephcore --lib browser::error -- --test-threads=1`. Read existing protocol error classification and add an explicit `BrowserError::CdpOutcomeUnknown { .. }` arm to the test helper with its authored error family. / 复现并按已有错误分类补显式分支。
- [ ] Repeat the browser test command and run the same invocation with filter `extension::manifest`. Record result and commit the baseline repair separately as `test(browser): classify ambiguous CDP outcomes`. / 复跑并独立提交基线修复。
- [ ] Archive the unchanged already-built `aleph-server` and CLI under the worktree target evidence directory with Git SHA and binary SHA-256. Build any instrumented baseline with only the same measurement harness and baseline repair, in a clean detached worktree derived from the pinned base. / 固定普通二进制及哈希，插桩基线只叠加同一插桩与修复。
- [ ] Assemble fixed manifests in single-package and mixed-package cases, including the prior six layouts and additional Pi and DSH packages. Record counts and fixture hashes. Warm runs reuse the same process; cold runs start a new process. Record separate adapter and `aleph-server plugins list` timings, reload after mutation, staged install, and a QA call. Collect at least nine serial samples per case with no overlapping compile. / 固定单包与混合夹具，在无并行编译时采样至少九次，区分适配器与实际入口。
- [ ] Collect attributable read/metadata counters at existing `inputs` wrappers with identical instrumentation in both builds. Keep raw logs under `target` and commit only reproducible measurement code and summarized evidence. Verify the runner rejects mismatched fixture digests and nonzero exits. / 使用同一插桩统计文件操作，验证测量器拒绝不匹配输入及失败进程。

### Task 2: A2 · Share the validated install transaction / 共享已校验安装事务

**Files / 文件:** `src/extension/marketplace/{installer,mod}.rs`, `src/extension/validation.rs:63`, `src/extension/mod.rs`, `src/gateway/handlers/plugins/handlers/install.rs`, `src/bin/aleph-server/commands/plugins.rs:75`, `qa/plugins/{run.sh,drive_install.py}`.

**Interfaces / 接口:** Extend `PreparedInstall` with validated candidate metadata using `validate_install_candidate(&Path) -> Result<AdapterOutput, String>`. Preserve marketplace `prepare_install_to_scope` and Core `publish_plugin_install`. Expose `install_plugin_from_git_or_local(source: &str, install_root: &Path) -> Result<PathBuf, String>` for disk-only offline CLI. / 复用既有准备与发布接口，开放离线 CLI 所需的仅磁盘安装调用。

- [ ] Add `invalid_candidate_keeps_install_destination_untouched` and `concurrent_prepared_installs_have_one_winner` beside installer tests. Assert a failing parse leaves the final path absent, only one candidate wins, and original bytes survive a collision. In `drive_install.py`, assert the same invalid local Git fixture exits nonzero and leaves no candidate visible via CLI list or Gateway. / 用真实入口和单元回归验证失败不出版与并发冲突。
- [ ] Run `cargo test --locked -p alephcore --lib extension::marketplace::installer -- --test-threads=1` and `qa/plugins/run.sh install`. Record existing unsupported/incorrect cases before wiring. / 记录修复前的失败。
- [ ] Add `prepare_git_or_local(source: &str, install_root: &Path) -> Result<(PreparedInstall, AdapterOutput), String>` in the current installer. Reuse git2 clone or shared local copy into `new_install_staging`; preserve safe destination naming and candidate ID diagnostics. Have ZIP validate each extracted candidate before any publication, observe the existing ZIP batch contract, and reuse publication under the scoped manager lock. Keep marketplace-specific integrity verification and current `plugin.update` disk/runtime response. / 在当前 installer 复用 Git、本地、ZIP 和 marketplace 暂存发布，保留各协议校验及静态更新响应。
- [ ] Replace offline clone-to-final and success-on-malformed behavior with the disk-only function. Keep nonblocking Gateway staging and authorization root recheck immediately before final publication. Add update test asserting `ok` + `runtimeError` after post-commit reload failure, and validate before commit failure preserves old bytes. / 离线复用事务，网关提交前重查目录，并测试更新的两种失败时点。
- [ ] Run installer tests and `qa/plugins/run.sh install`, `marketplaces`, `scope`. Commit `fix(plugin): validate all install candidates before publication`. / 测试通过后提交。

### Task 3: A3 · Propagate install scope through the CLI / 连通安装作用域

**Files / 文件:** `interfaces/cli/src/lib.rs:759`, `interfaces/cli/src/commands/plugins_cmd.rs`, `src/bin/aleph-server/commands/plugins.rs:353`, `src/gateway/handlers/plugins/handlers/install.rs:21`, `qa/plugins/drive_install.py`.

**Interfaces / 接口:** Forward existing `scope` in native ZIP/release install RPC parameters alongside payload. Keep the Gateway project resolver and offline marketplace scope handling. / ZIP/release 复用既有 `scope` 参数与核心项目根校验。

- [ ] Extend the CLI request tests to assert ZIP/release JSON includes `scope: "project"` and the Gateway's project/user destinations differ. In QA install the same fixture into two scopes, assert only each intended disk location changes, and exercise user-only offline direct install with a project request to prove nonzero exit and zero writes. / 覆盖 ZIP/release 传参、真实安装路径与离线显式拒绝。
- [ ] Run `cargo test --locked -p aleph-cli --lib` and `qa/plugins/run.sh install` to record current failure. / 先记录失败。
- [ ] Route local ZIP and GitHub release through the same typed ZIP body with scope. Reject unsupported project/local offline direct sources after `parse_scope` and before opening the filesystem transaction. Keep supported marketplace behavior. / 统一 ZIP 载荷并在离线不支持时提前返回。
- [ ] Run CLI tests, `qa/plugins/run.sh install`, `qa/plugins/run.sh visibility`; require exact expected project paths and zero unintended user-root writes. Commit `fix(cli): preserve plugin install scope across source routes`. / 确认安装范围后提交。

### Task 4: A4 · Consolidate format selection and cache paths / 统一格式识别和缓存

**Files / 文件:** `src/extension/manifest/{adapter,inputs,manifest_cache,mod}.rs`, `src/extension/manifest/adapters/{pi,dsh}.rs`, `src/discovery/scanner.rs:725`, `src/builtin_tools/plugin_manage.rs:329`, `src/bin/aleph-server/commands/start/builder/agent_init/{mod.rs,tool_catalog_init.rs}`.

**Interfaces / 接口:** `AdapterRegistry::{parse_dir,parse_dir_fresh}(&self, &Path) -> Result<AdapterOutput>` remains the production boundary. Keep manifest-only public wrappers as projections. Add `AdapterRegistry::has_candidate_marker(&self, dir: &Path) -> bool` for scanner prefilter and a per-parse cached `package.json` input shared by Pi and DSH. / 保留生产接口和公开投影，统一候选信号及同次解析的包元数据。

- [ ] In registry tests add `warm_package_reselects_on_format_marker_change` (Pi→DSH then add the higher-priority Aleph marker), `warm_package_refreshes_modified_deleted_and_replaced_inputs`, and `package_json_read_once_for_pi_detection`. Compare with `parse_dir_fresh` after each mutation and assert initial format precedence and file observations. Add scanner/registry parity for known and generic roots. / 锁定变更失效、预筛一致性与一次读取。
- [ ] Run `cargo test --locked -p alephcore --lib extension::manifest -- --test-threads=1` and `cargo test --locked -p alephcore --lib discovery::scanner -- --test-threads=1`. / 记录回归失败。
- [ ] Migrate built-in management and catalog reads to normalized output. Keep raw parsing wrappers only where exported behavior is exercised, delegate selection to the registry and preserve expansion boundary semantics. Remove duplicate selection and obsolete manifest-cache methods once `rg` and tests show zero callers. / 收口实际调用方并清理重复路径，保留仍需的公开行为。
- [ ] Compare hot allocations and warm/cold timings first. Where clones are material, share immutable cached output internally while preserving public owned projections; keep LRU bounded and validate positive/negative observations outside the cache lock. Repeat with same-size replacement, marker addition/deletion, and concurrent lookup. / 用测量决定是否共享缓存对象，并保留有界与一致性语义。
- [ ] Run both Rust filters, rerun `qa/plugins/run.sh manifest` and `composition`, and compare A1 harness output for affected package layouts. Commit `refactor(plugin): unify format selection and source-aware caching`. / 验证并提交。

### Task 5: A5 · Verify and repair the upstream static resource mappings / 校验并修复静态兼容

**Files / 文件:** `src/extension/manifest/adapters/{mod.rs,auto_discover.rs,pi.rs,dsh.rs,foreign.rs}`, `src/extension/manifest/{cc_plugin_json.rs,cc_plugin_toml.rs}`, `qa/plugins/{plant_plugins.py,plant_dsh.py,drive_composition.py,run.sh}`.

**Interfaces / 接口:** Extend only normalized `AdapterOutput` declarations and `ImportDiagnostic` codes. Keep current registration paths for Skill/Prompt, command, Agent, Hook and MCP. / 变更规范化贡献及诊断，复用既有挂载路径。

- [ ] Add table tests for manifestless Claude with conventional directories, Claude path/array/inline fields and unprojected settings diagnostic, Pi explicit resource list/glob/empty list and extension-only declaration, generic node package, and DSH static plus dynamic patch. Assert exact component IDs, provenance and diagnostic kind; assert escaping resource paths are rejected and legitimate sibling contributions stay visible under existing rules. / 将上游字段映射和边界夹具固定下来。
- [ ] Run `cargo test --locked -p alephcore --lib extension::manifest -- --test-threads=1`, `qa/plugins/run.sh composition` and `dsh`; record mismatches against upstream reference. / 记录实际差距。
- [ ] Normalize verified mismatches with existing component-source and contained-path helpers, preserve manifest precedence and recognition scope, and add deterministic diagnostics for unsupported contributions. Verify declarations project once, including same-name resources by scope. / 修复已证实的映射差异，复用现有贡献注册。
- [ ] Run `qa/plugins/run.sh composition`, `command`, `dsh`, `trust`, and `subagent`. Require actual Skill/Prompt/Agent/Hook/MCP operations where supported, document denied and unsupported cases. Commit `fix(plugin): align static resources with upstream package contracts`. / 通过实际调用后提交。

### Task 6: A6 · Release static evidence and reference updates / 发布静态实测与参考文档

**Files / 文件:** `docs/reference/{FEATURE_LOCATOR,PLUGIN_SYSTEM,SUBSYSTEM_ROUTING}.md`, `docs/superpowers/runs/2026-12-04-plugin-static-ingestion-receipt.md`.

**Interfaces / 接口:** A1 measurement artifacts and A2–A5 Gateway/CLI QA. / 使用基线数据和阶段验收证据。

- [ ] Build Gateway and CLI with the baseline settings. Run `cargo fmt --all -- --check`, `git diff --check`, and affected test filters. Run `qa/plugins/run.sh` scenarios `install`, `manifest`, `scaffold`, `trust`, `browse`, `marketplaces`, `scope`, `visibility`, `command`, `exit2`, `subagent`, `dsh`, `composition`, and `cc-cache` with isolated environment per run. / 使用配对构建设置完成静态回归。
- [ ] Run A1's paired trials, report medians and ranges across raw samples and file operations. Use `git diff --numstat` and identify affected production/test blocks separately. Record mismatches and baseline correction. / 比较计时、操作数与生产代码量并写收据。
- [ ] Update bilingual support matrix, entry points, diagnostics, installation paths and test routing. Verify links exist and stage only phase files. Commit `docs(plugin): record static ingestion compatibility and benchmarks`. / 校对文档并提交阶段成果。
