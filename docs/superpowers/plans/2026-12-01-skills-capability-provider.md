# Skills Capability Implementation Plan / Skills 能力实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Ship a Skills provider that activates on authorized demand, stops and replaces live, and serves all skill entry points from one scoped catalog. / 交付按授权需求启动、支持热停用和换版、统一目录入口的 Skills Provider。

**Architecture:** Gateway owns authorization, lifecycle, capability leases and durable mutations. The supervised companion owns catalog observations, manifest parsing and revision-bound body reads. Existing Skill, Tool, Panel and Gateway entry points consume the shared catalog and are cut over together. / Core 持有授权、生命周期、租约和持久变更，伴随进程负责发现、解析与读取，各入口统一切换。

**Tech Stack:** Rust, Tokio, Serde, current YAML parser, shared Aleph Capability/IPC and NSH companion packaging. / 沿用现有技术栈及伴随程序分发。

**Spec:** [Skills Capability design / 设计](../specs/2026-12-01-skills-capability-provider-design.md) at `4c65d0db2`.

## Global Constraints / 全局约束

- Work on `refactor/skills-capability-provider` in the isolated worktree. Writers use isolated task branches or one writer at a time. The parent owns shared files, integration and acceptance. / 独立分支施工，共享文件由主 Agent 整合。
- Preserve installed skill formats, sources and priorities, workspace and plugin visibility, prompt policy, slash aliases, per-skill settings, existing Gateway method privileges, installed Markdown Tool behavior and their execution policy. / 保留既有格式、优先级、可见性、调用策略、配置、认证及工具行为。
- Only foreground authorized turns with the current skills prompt mode or authorized explicit Skill actions may cold-start the provider. Boot, diagnostics, completion, plugin transitions and background prompt construction are passive. Disabled stays off until enabled. / 按批准的语义启停。
- The provider binary cannot link `alephcore`. Credentials, Vault, usage, dependency execution, plugin ownership, inline-shell consent and one-shot authorization remain in Core. Share parser and domain logic where Core needs pure validation of authored text. Core cannot fall back to catalog scanning. / Provider 独立链接，Core 保持权威，共享纯验证逻辑。
- Keep wire version, catalog revision, provider generation and ownership generation separate. One complete observation per scope and input revision is eligible to publish. Apply current authorization when loading a body or doing work from it. / 分离各类版本与代次，完整观测才发布，使用时重新授权。
- Keep production packaging on the existing NSH, release workflow and companion verification path. Benchmark the same fixture and release build settings on the base and branch. / 沿用发行链路，同条件实测。

## Review Focus / 审阅重点

| Input or race / 输入或竞态 | Regression test owner / 回归测试 |
| --- | --- |
| Scoped plugin with an identical name to a user skill, or a refreshed file with different restrictions / 同名或权限编辑 | Task 2, `scoped_collision_and_stale_body_ticket` |
| Two admitted callers lose their waiters while a stop or replacement owns cleanup / 并发取消等待 | Task 3, `retiring_generation_is_reaped_after_waiter_cancellation` |
| Disabled plugin or skill is still present in a completion snapshot or old slash row / 撤权后残留路由 | Task 4, `retired_slash_binding_cannot_grant_or_narrow_tools` |
| Status polling and event lag after enable, install or removal / 状态轮询与漏收通知 | Task 5, `skill_status_is_passive_and_refresh_recovers_missed_changes` |
| Empty official snapshot on an offline new installation / 离线新安装 | Task 6, `offline_first_turn_uses_installed_catalog_and_no_network` |

## File ownership / 文件边界

| Area / 区域 | Files / 文件 | Responsibility / 职责 |
| --- | --- | --- |
| Shared contract | `crates/aleph-skills-provider-ipc/` | Skill domain re-exports, wire request/reply and bounded framing. / 类型与帧 |
| Companion | `crates/aleph-skills-provider/` | Root catalog, body validation and stdio server. / 目录与正文 |
| Gateway lifecycle and capability wiring | `src/skill/provider/`, `src/capability/{provider_registry,provider_backend,zahir_facade,projection_host}.rs`, `src/gateway/pty/provider_install.rs`, `src/config/{structs,live_apply}.rs`, `src/bin/aleph-server/commands/start/builder/startup_resources.rs` | Installed artifact, lifecycle, scoped projection and shutdown. / 制品、生命周期、投影与关闭 |
| Run and catalog consumers | `src/orchestrator/harness_bridge/`, `src/gateway/{inbound_router,execution_engine}/`, `src/extension/{projection,slash_effect,lifecycle,manifest}/`, `src/builtin_tools/skill_reader/` | Authenticated activation, scope derivation, prompt, slash, plugin source declarations and explicit reads. / 回合、斜杠、插件贡献和列读 |
| Mutations and Panel | `src/skill/{mod,config,status,shared}.rs`, `src/builtin_tools/{skill_install,skill_manage,skill_status}.rs`, `src/gateway/handlers/{skills,markdown_skills}.rs`, `interfaces/webchat/src/platform/wide/views/{settings,agents}/skills.rs` | Authorized writes, Vault, status and event refresh. / 写入、Vault、状态和事件 |
| Cutover and evidence | `src/bin/aleph-server/commands/start/{mod,helpers}.rs`, `src/bundled/`, `src/memory/dreaming/stages/`, `src/tools/markdown_skill/`, `scripts/`, `.github/workflows/aleph-app-release.yml`, `justfile`, `qa/skills/`, `docs/reference/` | Remove bypasses, stage packages, test release and update references. / 清理、打包、验收和文档 |

## Task 1. Establish the provider and Capability contract / 建立契约与接线

**Files:** Create `crates/aleph-skills-provider-ipc/{Cargo.toml,src/lib.rs,src/domain.rs}`. Modify `Cargo.toml`, `Cargo.lock`, `src/domain/skill.rs`, `src/gateway/pty/provider_install.rs`, `src/capability/{provider_registry,provider_backend,zahir_facade,projection_host}.rs`.

**Consumes:** Existing `SkillId`, `SkillSource`, `SkillManifest`, `InvocationPolicy`, `VisibilityScope`, `ProviderHandle`, `ProviderRegistration`, `BackendLease`, `OwnershipTree`, and `resolve_provider`.

**Produces:** `PROTOCOL_VERSION: u16 = 1`, `RootSpec`, `ObservationKey`, `SkillSummary`, `SkillTicket`, `CatalogObservation`, `ProviderRequest`, `ProviderReply`, `WireError` in `aleph_skills_provider_ipc`. Use existing domain types through Core re-exports. Provide `write_frame<W: std::io::Write, T: serde::Serialize>(writer: W, value: &T) -> Result<(), WireError>` and `read_frame<R: std::io::Read, T: serde::de::DeserializeOwned>(reader: R) -> Result<Option<T>, WireError>`. Add `resolve_skills_provider(server_exe: &Path, selected_revision: Option<&str>) -> Result<InstalledTerminalProvider, ProviderInstallError>`.

- [ ] Add `rejects_oversized_and_partial_frame_before_parsing` and `skill_lease_rejects_retired_provider_or_owner` tests. Assert EOF before a frame is clean, truncated or over-limit frames fail, and a lease succeeds only with matching provider and owner generations. Diagnostic describe/resolve tests assert the passive path leaves the fake provider unstarted.
- [ ] Run the focused tests against the baseline seam and record the missing contract or assertion failures in the worker report.
- [ ] Add typed request variants `Hello`, `Catalog { key, roots }`, `Read { ticket }` and `Shutdown`, and matching success or error replies. The key carries the Core-issued input revision and scope identity. A ticket binds a selected ordered root, relative manifest path and content digest to that observation. Use length-prefixed bounded JSON with a 16 MiB frame cap and a 1 MiB manifest cap. Reject invalid reply shapes and oversized data before publishing or constructing a lease. Share metadata fields with `SkillManifest` and keep body bytes out of `SkillSummary`.
- [ ] Route provider registration through the existing projection construction so Tool and Memory keep their current registry and event observer. Use a stable provider descriptor `skill:catalog` and validate Skill source leases in the existing facade. Retain the registered provider as the sole lifecycle handle. Register dynamic Skill descriptors using the existing provider backend and ownership tree. Source identity includes the registered root identity and skill identifier, with the current visibility binding at publication. Publish complete catalog changes in one source revision, and withdraw invalidated bindings before acknowledging retirement.
- [ ] Run `cargo test -p aleph-skills-provider-ipc` and the focused Core Capability lease and installer tests. Confirm prior Memory/Tool projection tests pass, then commit `feat: establish the Skills provider capability contract`.

## Task 2. Implement catalog and body reads in the companion / 实现伴随进程读取

**Files:** Create `crates/aleph-skills-provider/{Cargo.toml,src/main.rs,src/lib.rs,src/catalog.rs}`. Move the reusable parts of `src/skill/{manifest,frontmatter,guard}.rs` into the provider or a pure parser module shared through the lightweight crate. Re-export retained pure authoring validation from Core. Update workspace Cargo files after the parent lands Task 1.

**Consumes:** Task 1 wire types and ordered `RootSpec` values with explicit `SkillSource` and Core-declared plugin provenance. Repository manifest layout and parser fixtures.

**Produces:** `Catalog::observe(&mut self, key: ObservationKey, roots: &[RootSpec]) -> Result<CatalogObservation, WireError>` and `Catalog::read(&self, ticket: &SkillTicket) -> Result<SkillManifest, WireError>` in the companion. The binary implements the Task 1 stdio contract.

- [ ] Add `scoped_collision_and_stale_body_ticket` and `root_failure_never_becomes_complete` tests. Assert ordered winner selection, independent workspaces, registered plugin identity, no outside-root reads, and rejection when a bound file is edited or replaced. Assert a missing optional root is empty, a root read failure marks the observation incomplete, and a rejected individual manifest is excluded and reported.
- [ ] Run the focused tests and retain failure evidence before implementing the provider.
- [ ] Move traversal, manifest parsing, source precedence, lazy body lookup and resource enumeration. Preserve flat, directory-shaped and admitted linked-root layouts. Check canonical containment after resolving roots and before file reads, enforce the selected file digest and observe the previous manifest guard behavior. Keep only complete observations reusable. Bound the first pass to 256 roots, 4,096 manifests, 32 cached partitions and four concurrent filesystem jobs, with an explicit capacity error when a result cannot be complete within limits. Use one dirty refresh per partition and a bounded freshness check on interactive demand so file changes cannot rely on notification delivery alone.
- [ ] Serve the versioned protocol using private stdio, with diagnostics on stderr. Add `hello_identity_and_malformed_boundary` for a subprocess with extra/mismatched replies, early EOF, and valid handshake followed by a catalog and a read. Check `cargo tree -p aleph-skills-provider --edges normal` excludes `alephcore` and run `cargo test -p aleph-skills-provider`.
- [ ] Commit `feat: run the skill catalog and parser in a companion`.

## Task 3. Supervise lifecycle, config and scoped leases / 监管生命周期与租约

**Files:** Create `src/skill/provider/{mod,process,catalog}.rs`. Modify the Task 1 facade/projection files for production composition, `src/config/{structs,live_apply}.rs`, `src/gateway/handlers/config.rs`, `src/bin/aleph-server/commands/start/{mod.rs,builder/startup_resources.rs}`.

**Consumes:** `resolve_skills_provider`, Task 1 Capability registration and wire types, existing shared ownership and config commit mechanisms. Build lifecycle against a fixture child implementing Task 1 frames while Task 2 supplies the production executable.

**Produces:** `SkillsProviderConfig { enabled: bool, provider_revision: String }`, `SkillsProvider::boot(config: SkillsProviderConfig)`, `status(&self) -> SkillsProviderStatus`, `async fn catalog(&self, context: &SkillContext, access: SkillAccess) -> Result<Arc<SkillCatalog>, SkillProviderError>`, `async fn read(&self, context: &SkillContext, entry: &SkillEntry) -> Result<SkillManifest, SkillProviderError>`, `invalidate(&self, change: SkillCatalogChange)`, `async fn reconcile(&self, config: SkillsProviderConfig) -> Result<(), SkillProviderError>`, and `async fn stop(&self) -> Result<(), SkillProviderError>`. `SkillAccess` has `Passive`, `ForegroundTurn`, and `Explicit` variants. `SkillContext` comes from Core visibility and canonical authorized roots. `SkillEntry` pairs the summary, provider ticket and current Core authority token.

- [ ] Add `cold_probes_remain_dormant`, `one_child_for_concurrent_demand`, `retiring_generation_is_reaped_after_waiter_cancellation`, and `bad_replacement_preserves_incumbent`. Assert zero launches for boot and passive operations, one child and one cold refresh for simultaneous admitted requests, revocation and process reaping even if the caller cancels, and ordinary incumbent use after rejected replacement.
- [ ] Run the focused lifecycle tests and capture failures against the fake child adapter before implementing lifecycle behavior.
- [ ] Compose one `Arc<SkillsProvider>` with Gateway startup and shutdown. Boot validates the artifact without exec. Start on demand through one owner with a child reaping guard, split handshake and work deadlines, one-second default backoff after unexpected loss, and an overall ten-second operation deadline. Distinguish disabled, dormant, started, and temporarily unavailable states. Invalidated requests can return an error but cannot publish. Trust the current digest and version at launch. Flush leases and documents, retire child, and await cleanup for shutdown, stop and replacement. A candidate gets a bounded handshake before retiring the incumbent. Successful replacement while dormant leaves no child running.
- [ ] Publish config defaults `skills.provider.enabled = true` and `skills.provider.provider_revision = "bundled"`. Use the existing atomic patch/reload flow to apply committed config. Confirm an invalid live candidate returns an error and leaves the active selector and usable provider intact. Keep old profiles readable without config migration.
- [ ] Run `cargo test -p alephcore --lib skill::provider`, focused Capability tests, and `cargo check -p alephcore --bin aleph-server`. Commit `feat: supervise Skills activation and live replacement`.

## Task 4. Connect turns, plugins and slash invocation / 接通回合、插件和斜杠

**Files:** Modify `src/orchestrator/harness_bridge/{mod,prompt_build,runner_impl}.rs`, `src/gateway/execution_engine/{run_loop/inner,run_loop/project_context,slash_skill_pregrant/mod,slash_skill_scope}.rs`, `src/gateway/inbound_router/{mod,command_handler}.rs`, `src/bin/aleph-server/commands/start/{orchestrator_init,builder/agent_init/tool_catalog_init}.rs`, `src/extension/{projection,lifecycle,slash_effect}.rs`, affected `src/extension/manifest/adapters/` and `src/builtin_tools/skill_reader/{list,read}.rs`.

**Consumes:** `SkillsProvider::{catalog,read,invalidate}` and Task 3 admission types. Existing `VisibilityCtx`, `InvocationPolicy`, tool consent and slash dispatch.

**Produces:** one prepared `SkillCatalog` for the scoped turn and tool set, managed Skill slash rows from that same observation, current root contributions from plugin lifecycle and Skill Reader using provider-backed list and read.

- [ ] Add `first_user_turn_uses_one_catalog_for_global_project_and_tools`, `background_prompt_does_not_activate_dormant_skills`, and `retired_slash_binding_cannot_grant_or_narrow_tools`. Cover foreground with and without workspace, a background prompt, separately authorized explicit use, cold named slash, duplicate names, disabled flags, one-shot scope, an unload or remove race, and an exact plugin command collision.
- [ ] Run the scoped turn, Skill Reader and slash tests before removing existing wiring. Capture first-use, stale-row or bypass failures.
- [ ] Get the catalog at the authorized run boundary before assembly of the effective tools and prompt. Reuse the same value for prompt index and project reminder. Foreground users inherit existing prompt mode eligibility. Diagnostics, suggestions and passive secondary paths read without launching. When the provider fails, leave the ordinary turn usable and give explicit skill calls stable failure reasons. Re-run live authorization and manifest generation checks before reading content or granting a slash invocation. Retain the current tool permissions, consent, source priority and aliases.
- [ ] Change plugin adapters and lifecycle projection to publish committed ordered root/file declarations with registered owner identity. Preserve exact plugin command handling and its separate manifest parsing. Replace boot-only skill rows with scope-aware publication and withdrawal. An authenticated unknown slash candidate can trigger discovery before the usual unknown-command response. Keep known built-ins and exact plugin routes on their existing paths. Make tool and command views consult the same applicable Skill and plugin visibility predicates.
- [ ] Run focused `skill_reader`, `slash_skill`, `harness_bridge` and `extension::projection` tests. Run an authorized cold chat and cold slash fixture through the running Gateway. Commit `feat: use scoped Skills capabilities in turns and commands`.

## Task 5. Connect management, Markdown Tool ownership and Panel / 接通管理、工具所有权和界面

**Files:** Modify `src/skill/{mod,config,status,shared}.rs`, `src/builtin_tools/{skill_install,skill_manage,skill_status}.rs`, `src/gateway/{handlers/skills,handlers/markdown_skills,handlers/mod,method_census,method_admin,tools_invalidation}.rs`, `src/tools/markdown_skill/{loader,registry_owner,watcher}.rs`, `src/bin/aleph-server/commands/start/mod.rs`, and relevant Panel `settings/skills.rs`, `agents/skills.rs` and locale entries.

**Consumes:** Task 3 `catalog`, `read`, `invalidate` and `status`, existing Vault store, owner-backed Tool registry and approved publication state. Apply Task 4 scoped visibility to admitted changes and reads.

**Produces:** passive existing `skills.status`, explicit admin `skills.refresh`, current revision and state invalidation on the existing Gateway event path, and scoped registration/removal of authorized Markdown Tools before the first eligible effective tool set. Do not create a second Tool registry or a Panel authorization rule.

- [ ] Add `skill_status_is_passive_and_refresh_recovers_missed_changes`, `updates_skill_key_and_truthful_status`, `removed_skill_does_not_leave_command_or_tool_binding`, and `installed_markdown_tools_reappear_after_activation`. Validate no secret in status, disabled or unavailable state visible, admin-only refresh, runtime install, removal failures, refresh following invalidation or missed events, and faithful Markdown tool permission checks.
- [ ] Run focused Gateway, skill management and Panel tests before implementing each failing behavior.
- [ ] Resolve mutable paths within Core using entries from the scoped catalog. Keep authoring, install, Vault, usage and dependency execution in existing authorized Core paths. Reuse per-skill TOML and Vault persistence. Make supported `api_key` writes reach the existing Vault with its current privileges and never echo values. Publish change only after a successful durable mutation. Return truthful remove results and apply enabled and prompt scope flags consistently. Make installed or edited skills available on the next eligible read while rejecting stale observations after disable, unload or remove.
- [ ] Use the canonical parser/read observation for existing Markdown CLI tool bindings while preserving their registration eligibility and explicit execution policy. Route lifecycle reconciliation through `MarkdownSkillRegistryOwner`. Withdraw Skills-owned Tools on disable and bind them again on next activation. Remove boot Markdown watcher, duplicate loader scan and snapshots that republish stale Tools. Keep Panel a client of passive status plus explicit refresh and event re-read, including the reconnect path.
- [ ] Run the Task 5 regression tests and `cargo check -p aleph-panel`. Check the gateway privilege census and actual tool binding removal. Commit `fix: reconcile Skills management and runtime projections`.

## Task 6. Cut over remaining callers and package / 完成切换和发行打包

**Files:** Modify startup `helpers.rs`, `src/bundled/{mod,extractor}.rs`, `src/skill/{mod,shared}.rs`, `src/utils/paths.rs`, `src/memory/dreaming/stages/{skill_lifecycle,workflow_proposal}.rs`, `src/hub/{official_skills,reconcile}.rs`, other remaining production scanners identified by the call-site census, `justfile`, `scripts/nsh_package.sh`, `.github/workflows/aleph-app-release.yml`. Add `scripts/stage_skills_provider.sh` and `qa/skills/provider_lifecycle.py`.

**Consumes:** Tasks 1–5, installed provider manifest format, release artifacts and existing official sync.

**Produces:** staged `aleph-providers/skills/<revision>/aleph-skills-provider[.exe]` with verified manifest and default selector, one production Skills catalog path, and a native integration fixture.

- [ ] Add `offline_first_turn_uses_installed_catalog_and_no_network`. Prove zero cold skill directories scanned or provider processes during boot and status polling. Test first-turn installed and shipped official content, no wait for online provision, committed sync invalidation, and dormant dreaming maintenance. Pin existing plugin initialization and independent explicit official sync compatibility.
- [ ] Run a baseline production fixture to confirm the old startup scan or network work and baseline behavior. Keep any regression specific to the new provider in the new fixture.
- [ ] Separate skill bootstrap from plugin startup. Extract shipped skill content on first demand before publishing the initial catalog, then schedule bounded existing official synchronization only when allowed. Keep scheduled reading passive and move remaining prompt-skill and project discovery to the canonical catalog. Remove the append-only directory singleton, old full scan methods, old boot slash seed and path-based fallback parsers that serve discovery. Keep shared root policy and pure content validation still used by other paths. Audit `shared_skill_system`, `ensure_shared_skill_system_initialized`, `get_all_skills_dirs`, `default_skill_dirs`, and `parse_skill_file` call sites for bypasses.
- [ ] Stage `aleph-skills-provider` through `just build` and debug staging, custom `just shell-build` inputs, NSH packaging and release artifacts for Linux, macOS and Windows. Use the existing platform provider manifest pattern and record the protocol version and digest. Verify installed revision pinning, bad binary rejection and bundled offline activation on the native host.
- [ ] Run `cargo test -p aleph-skills-provider-ipc -p aleph-skills-provider`, Core regression filters, `cargo check -p alephcore --bin aleph-server`, packaging checks, and `python3 qa/skills/provider_lifecycle.py` with explicit staged server and fixture options. Commit `build: ship the Skills companion and retire eager scans`.

## Task 7. Verify the final branch and update references / 验收与文档校对

**Files:** Update `docs/reference/{FEATURE_LOCATOR,TOOL_SYSTEM,PLUGIN_SYSTEM,RELEASE,SUBSYSTEM_ROUTING}.md` where facts changed, add `docs/superpowers/runs/2026-12-01-skills-provider-verification.md`, and add an entry for the Skills fixture in `qa/README.md`.

**Consumes:** Task 6 stage and QA fixture, approved acceptance criteria, and the base commit `1fd8246a1` from before the design change.

**Produces:** repeatable release and lifecycle evidence, source-backed reference docs and clean branch review.

- [ ] Run the authenticated native production fixture over regular/project/plugin prompts, model versus user policy, exact command owner, install/remove/read, hot disable/re-enable, failing and successful replacement, fault injection, scope revocation, event lag and reaping. Verify actual visible behavior and process state, including concurrent first use on one child. Capture first-use and warm latency.
- [ ] Build base and branch release profiles with the same build settings and fixture. Sample Gateway and entire process-tree PSS repeatedly in cold, first-use, warm and post-disable states. Report medians and spread, separate anonymous and file-backed PSS where available, and record thresholds and sample conditions. Treat any regression or unresolved memory reduction as a finding to investigate and disclose, even with a verified zero-child state.
- [ ] Use a fresh Sol or Kimi reviewer for the complete integrated branch. Validate lifecycle failure handling and compatibility at normal entry points. Resolve evidence-backed defects and rerun affected checks before the final commit. Record the actual platform coverage of local and CI artifacts.
- [ ] Verify reference links, method names, defaults and call paths against code. Run `git diff --check`, targeted formatting and tests, inspect worktree status and commit `docs: verify and document the Skills provider rollout`.

## Execution / 执行

Land Task 1 from the main agent, then run the worker parser and a read-only cross-module contract review in parallel while the parent develops lifecycle. Process and registry interfaces are merged by the parent before consumer cutover. Split later work by independent files, use Flash for mechanical migrations and Panel, Sol for cross-module contracts and final integration, and Opus only when complex ownership or lifecycle architecture warrants escalation. DeepSeek assignments use Flash. Preserve successful work when switching models after provider quota or network errors. / 主 Agent 持有跨模块接口及整合。拆分后按用户指定的模型层级分工，遇到限额或网络失败由相同 Pi 调度链换模型并保留已验证成果。
