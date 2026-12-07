# NSH Search Settings Implementation Plan / NSH 搜索设置实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan. Track verification with the task checkboxes. / 按批准的执行方式使用相应技能，逐项记录验证结果。

**Goal / 目标** — Restore the Search and Fetch workflows from `4cc118298` in the native Settings panel. / 在原生设置页恢复 `4cc118298` 的搜索和 URL 抓取工作流。

**Architecture / 架构** — Reuse Settings navigation, the shared list/detail layout, and the existing Admin RPCs. Rust Core owns persisted state, credentials, verification, and the runtime Capability path. The Panel holds the selected row, form draft, and RPC feedback. / 复用设置导航、共享列表详情布局和现有管理 RPC。Rust Core 持有持久配置、凭据、验证和运行时 Capability。Panel 持有当前选择、表单草稿和操作反馈。

**Tech Stack / 技术栈** — Rust Gateway, NSH 0.8.0 TSX, NSH headless tests, native Desktop IPC. / Rust Gateway、NSH 0.8.0 TSX、无头测试和桌面 IPC。

**Spec / 设计** — [NSH Search settings restoration / NSH 搜索设置恢复](../specs/2026-12-06-nsh-search-settings-design.md)

## Global constraints / 全局约束

- Perform all work under `.worktrees/` and integrate on `restore/nsh-search-settings`. Verify and commit related changes on that branch. Use English code comments and bilingual project documentation. / 在 `.worktrees/` 下工作，合并到 `restore/nsh-search-settings` 并在该分支验证和提交。代码注释使用英文，项目文档使用中英双语。
- Search accepts `1..100` results and `1..300` seconds. The common sliders expose `1..20` in steps of 1 and `5..60` in steps of 5. Crawl4AI accepts new timeout edits in `5..300` seconds, with 30 as the form default. Keep exact values available for old configurations and preserve an existing Fetch timeout when a patch omits it. / 搜索的现行范围为结果 `1..100` 和超时 `1..300` 秒，常用滑杆分别为 `1..20` 步长 1 和 `5..60` 步长 5。Crawl4AI 新编辑范围为 `5..300` 秒，表单默认 30。旧配置继续精确展示，局部载荷省略 Fetch 超时时保留原值。
- Keep the Admin scope, routing and idempotency of the existing methods, and preserve the current Search Capability availability and fallback rules. The Panel uses a patch for targeted saves and a Core readback for confirmed state. / 保留现有方法的管理权限、路由和幂等，以及 Search Capability 的可用性与回退规则。Panel 局部保存后读取 Core 确认状态。

## Review focus / 复核重点

- A provider save overlaps a privacy edit or a second provider save. Assert that only patch fields change in Task 1. / 单服务保存与隐私或另一服务编辑并发时，仅修改指定字段，由任务 1 锁定。
- A saved probe completes after the address or vault credential changed. Assert that the current saved row stays unverified in Tasks 1 and 2. / 测试期间地址或 vault 凭据发生变化时，新配置保持未验证，由任务 1 和 2 锁定。
- A successful Firecrawl Search test leaves the Fetch bit alone. Credential replacement invalidates the shared Fetch bit in Task 2. / Firecrawl 搜索测试只更新搜索验证状态，替换共享凭据会使 Fetch 验证失效，由任务 2 锁定。
- A remote Gateway omits the patch support marker or one section fails to load. Assert independent rendering and the correct edit/test eligibility in Task 3. / 旧 Gateway 缺少局部更新标记或某一区域读取失败时，另一栏可独立显示，操作资格正确，由任务 3 锁定。
- A write succeeds and its readback fails, or the configuration changes while an editor is open. Assert draft retention, reconciliation without a second mutation, and correct identity in Task 3. / 写成功后读回失败，或编辑期间配置发生变化时，保留草稿，重试读回时只执行读取，并比对服务标识，由任务 3 锁定。

## 1. Wire Search configuration through Core / 接通 Core 搜索配置

**Files / 文件** — `shared/protocol/src/search/providers.rs`, `interfaces/panel/src/lib.rs`, `src/gateway/handlers/search_config/{dto,get,update,test,mod}.rs`.

**Interface / 接口** — `search_config.get` adds `supports_patch_v1: true` and `backends[].provider_type`. `search_config.update` accepts `{ patch: { ...changedFields, backends?: SearchBackendPatch[] }, idempotency_key }` or the existing full body. A `SearchBackendPatch` carries `name`, optional `provider_type` for creation, and each changed connection field. `search_config.test` uses `mode: "draft" | "saved"`, the selected `name`, and exact draft overrides, or the existing legacy body. The test result adds `verified` for the persisted outcome. `PanelModel.searchPresets()` adds `needsApiKey`, `needsBaseUrl`, `needsEngineId`, and `supportsEngines` from the Rust preset table. / GET 附带写入契约标记和真实类型，UPDATE 接受明确区分的局部载荷及原完整载荷，TEST 区分草稿与持久配置并保留原请求形状。预设字段由 Rust 表导出。

- [ ] Add handler tests `patch_preserves_unrelated_search_and_privacy`, `patch_preserves_verification_on_noop_or_default_change` and `get_returns_custom_type_without_secret`. Assert that a patch for `office` of type `searxng` leaves another provider, `pii_scrub_phone`, and an omitted stored key intact, that explicit clearing works for optional text, and that a saved private-upstream switch survives omission. Assert malformed patches and unknown creation types are rejected before mutation. / 用定向测试固定局部保存、显式清空、默认切换、私网上游开关和无密钥读回语义。
- [ ] Run `cargo test --locked -p alephcore --lib gateway::handlers::search_config` and record the new assertions failing against the old contract. / 运行 Rust 定向测试并记录旧契约下新断言的失败。
- [ ] Extend the DTOs and the existing validation and persistence path. Resolve creation type with the Core factory registry and preserve existing type and legacy request behavior. Use optional patch fields with a distinct explicit-clear state where clearing is supported. Validate the merged configuration before persisting and only reset verification when its effective connection values change. Keep `[privacy]` untouched when omitted. / 扩展现有 DTO、校验和持久化路径。用 Core 工厂注册表校验新实例类型，保留旧请求语义，按实际连接变化清除验证状态。
- [ ] Make `draft_probe_leaves_saved_verification_unchanged` and `saved_probe_rechecks_effective_configuration_after_io` cover both explicit mode and legacy override behavior. Reuse the request-side factory and Core address checks. Resolve the effective configuration and vault credential before probing, then compare the persisted effective values under the config lock after I/O. A draft test reports diagnostics even when a matching row exists. / 通过探测前后核对覆盖并发变更，草稿测试只返回诊断。
- [ ] Run the Search Rust tests and `nsh check interfaces/panel`. Verify legacy complete updates and responses, new custom instances, durable verification and no secret echo. Commit the Core Search and metadata changes. / 运行 Search 定向 Rust 测试和 NSH 检查，提交 Core Search 与元数据变更。

## 2. Wire Fetch and shared credentials / 接通 Fetch 及共享凭据

**Files / 文件** — `src/gateway/handlers/fetch_config.rs`, `src/gateway/handlers/search_config/{update,delete}.rs` and `src/config/reload_impact.rs` if classification coverage needs a test.

**Interface / 接口** — `fetch_config.get` adds the same `supports_patch_v1: true`. `fetch_config.update` accepts `{ patch: { backends: FetchBackendPatch[] }, idempotency_key }` plus its existing body, returning `{ success, reload_impact: { kind, hint } }`. Fetch `test` uses the same mode/result semantics as Search. Firecrawl remains a shared read projection. / Fetch 沿用与 Search 一致的契约标记和测试语义，更新返回 Core 生效判定，Firecrawl 继续由共享凭据投影展示。

- [ ] Add `crawl4ai_patch_preserves_key_and_verification_on_noop`, `draft_fetch_probe_does_not_verify_saved_backend`, `saved_fetch_probe_rejects_stale_credential`, and `firecrawl_search_key_replacement_invalidates_fetch_verification`. Assert that `firecrawl` is absent from saved Fetch backends, Fetch status survives changes unrelated to its connection, and Fetch Save exposes Core's `kind`. / 固定 Crawl4AI 密钥保留、草稿探测、并发变更、Firecrawl 独立状态和实际生效判定。
- [ ] Run `cargo test --locked -p alephcore --lib gateway::handlers::fetch_config` and capture the new failing cases on the original contract. / 运行 Fetch 定向 Rust 测试并记录旧契约下新用例的失败。
- [ ] Use existing Fetch credential resolution and configuration save behavior. Apply patch fields to Crawl4AI only after validation. Clear the independent Firecrawl Fetch verification in the same Core update that changes/removes its effective Search credential. Resolve and compare effective Fetch configuration after the probe, using the same credential source the probe actually used. Report existing restart/live semantics via `ReloadImpact::classify("fetch")`. / 复用 Fetch 凭据解析和持久化，在共享凭据变化的同一 Core 更新里使验证失效，按 Fetch 的现有分类返回生效状态。
- [ ] Run both handler test filters and format-check the touched Rust files. Commit Fetch changes with Search credential invalidation. / 运行两组处理器测试并检查变更 Rust 文件的格式，提交 Fetch 和跨区凭据失效变更。

## 3. Restore the native Settings page / 恢复原生设置页

**Files / 文件** — `interfaces/panel/shell/{Settings,ModelSettingsLayout,GatewaySearch}.tsx`, `interfaces/panel/shell/searchSettings.ts` for the typed page state and RPC adapter, `interfaces/panel/App.test.tsx`.

**Interface / 接口** — `GatewaySearch(props: ModelSettingsPresentation & { sdk: PanelSdk })` renders the `search` page of `ModelSettingsLayout`. Its state exposes independent Search and Fetch reads, one selected editor, explicit draft changes, and a pending operation or readback retry. / 搜索页接入共享布局，独立读取两个区域，维护选中编辑器、显式草稿及操作或读回状态。

- [ ] Add native UI tests under the `Gateway Search` filter. At `1320 × 844` assert both panes and a case-insensitive catalog filter. At `390 × 844` assert the details replace the list and Back retains the query. Exercise all nine preset field shapes, the custom SearXNG form, localized labels, existing values of `100` results and `300` seconds, legacy read-only fixtures, and independent read failure. / 用宽窄窗口覆盖双栏切换、筛选、九项字段、自定义实例、双语、扩展范围和独立读取失败。
- [ ] Add mutation-flow assertions using the existing `gateway()` fixture: save sends a patch without the stored API key, persists a custom type, and reads back. Draft test makes one test call and retains the existing verification bit. Saved test reconciles the bit, enables setting default, and default removal stays unavailable. Assert one write across readback retry, localized restart feedback, and stale selection protection. Exercise Crawl4AI editing and the Firecrawl Search credential link. / 用现有夹具验证完整编辑、探测、设默认、移除、重启反馈、恢复读回和 Fetch 流程。
- [ ] Run `nsh test interfaces/panel/App.test.tsx --filter 'Gateway Search'` and record the missing restored flows. / 运行定向原生 UI 测试并记录旧页缺少的流程。
- [ ] Mount in `Settings.tsx` using existing width and font-scale logic. Reuse `ModelSettingsLayout`, `ProviderDirectoryRow`, `ListFilter`, `SettingsControls`, and NSH `Slider`. Render the Search introduction, configured providers, filtered catalog, global summary and Fetch groups. Reuse the detail view for adding/editing; show API key, Base URL, Engine ID, and Engines from per-type metadata. Preserve narrow scroll through the existing pane scroll ref. / 使用已有断点和通用控件完成目录、全局摘要和详情，并按类型共享新增与编辑表单。
- [ ] Wire independent read and retry controls to the contract from Tasks 1 and 2. For a legacy response show the upgrade message and gate controls for the affected section. Build mutations from explicit edited fields, show structured Core feedback and use confirmed reads for durable UI state. Replace the obsolete single-column actions and generic form in `GatewaySearch.tsx`. / 接通独立读取、旧版显示、局部提交、结构化回执和确认读回，替换旧单列表单。
- [ ] Run `nsh check interfaces/panel`, the focused test filter and `just panel-tsx-test`. Commit the Panel work after checking both direct routing and the Settings sidebar. / 运行 NSH 类型检查与定向、全量测试，并复核直接路由和 Settings 侧栏后提交。

## 4. Verify native runtime and publish measurements / 验收原生运行与测量

**Files / 文件** — `docs/reference/FEATURE_LOCATOR.md`, `docs/reference/DESKTOP_SHELL.md`, `qa/web_search/README.md`, and a bilingual receipt under `docs/superpowers/runs/`.

- [ ] Start the shell via `just nsh-dev` with its local `aleph-server` over Desktop IPC. Use the isolated QA data root documented in `qa/nsh_panel_parity.md` and controlled upstream fixtures from `qa/web_search/` or their small Fetch equivalent. Verify Search configuration/readback, runtime search and fallback, Crawl4AI test and persistence, the Fetch reload result, and Firecrawl sharing without cloud credentials. Record host, NSH version, fixture, and command results. / 使用 `just nsh-dev` 启动原生宿主，通过 Desktop IPC 连接真实本地 Gateway。按 `qa/nsh_panel_parity.md` 隔离数据，使用 `qa/web_search/` 受控上游或等量的 Fetch 夹具，验证运行时搜索与回退、抓取配置、重启回执和共享凭据。
- [ ] Use the same NSH version, viewport and Gateway fixture to replay the comparable flows in `673504549d` and the branch. Record Search entry, opening a configured provider, and editing/saving it through confirmed readback. Use 10 warmups and 30 measured repetitions per flow where the harness can replay it. Report RPC counts, median, P95 and sample count, with build time separate. Report historical/previous/restored view lines and the Core production lines added or removed. State any difference in row count or steps that materially affects comparison. / 按同版本、窗口和夹具对两版共有路径采样，列 RPC 数、中位数、P95、样本数和物理行数，说明比较条件。
- [ ] Update the Search and shared Settings entries in `FEATURE_LOCATOR.md`, document current entry points and verification commands in the applicable references, and link the receipt. Run independent whole-branch review of correctness, edge cases and patch compatibility. Re-run affected checks after fixes and commit the evidence and reference changes. / 校对功能索引和参考文档，记录证据，独立全分支审阅并在修正后重跑受影响检查。
