# NSH Model Settings Restoration Implementation Plan / NSH 模型设置恢复实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Restore Providers, Generation, Rerank and Embedding in the NSH Settings tab, with working controls on Desktop and Gateway Web. / 在桌面和 Gateway Web 的 NSH 设置中恢复 Providers、Generation、Rerank、Embedding 布局与操作。

**Architecture:** Reuse the mounted Settings routes, the scoped `PanelSdk` and the Panel theme. Share view components for lists, fields and feedback. Each page owns its draft, and Rust Core owns configuration, authorization and operation results. / 复用现有设置路由、作用域 `PanelSdk` 和 Panel 主题。共享列表、字段及状态组件，各页持有草稿，Rust Core 管理配置、授权和操作结果。

**Tech Stack:** NSH TSX, Rust Gateway, V1 RPC, macOS native NSH and bundled Gateway Web. / NSH TSX、Rust Gateway、V1 RPC、macOS 原生 NSH 与 Gateway Web 构建产物。

**Spec:** [Approved design / 已批准设计](../specs/2026-12-05-nsh-model-settings-design.md)

## Global Constraints / 全局约束

- Baseline `169fc17c1b989ccb9c9b8658a009836acc289eea`. Historical UI reference `4cc118298a232ae0f442c85806f3aec70f9b0106`. All repository writes and commits take place under `.worktrees/`, integrated on `fix/nsh-model-settings`. / 当前对照版和历史参考提交如上。仓库写入和提交均在 `.worktrees/` 内进行，集成到 `fix/nsh-model-settings`。
- Keep the current Settings sidebar, sections, bookmarks, theme, material, text scale and effective language. Desktop and Gateway Web share NSH TSX. Core remains authoritative for settings, Vault, defaults, verification and jobs. / 沿用设置侧栏、页面、书签、主题、材质、字号及实际生效的语言。桌面和 Web 共用 NSH TSX。设置、Vault、默认项、验证和任务由 Core 管理。
- Read fields and permissions from the existing wire contract. Preserve stored secrets and omitted or hidden settings. Render known status and validation copy in English and Chinese. Use English for code comments. / 以现有协议为字段及权限依据，保留已保存密钥以及省略或隐藏的设置。状态及校验文案双语，代码注释使用英文。
- Run the baseline Web and Desktop scenarios before UI changes, or build them from the baseline commit independently. Run the same scenarios with the same fixture data and viewport on the candidate. / 修改界面前测量 Web 和桌面基线，或从基线提交单独构建。候选版使用同样的用例、夹具数据和窗口尺寸。
- Execute independent page or Core tasks in parallel when their changes do not overlap. Use a separate `.worktrees/` checkout for each concurrent writer and integrate at one writer. Apply the requested model routing to frontend, contracts, mechanical changes and independent review. / 页面与 Core 无写入冲突时并行。每个并行写入任务使用单独的 `.worktrees/` 检出，由主代理单点集成，按用户指定的模型分配策略执行。

## Review Focus / 审阅重点

| Input or failure / 输入或故障 | Owning test / 对应测试 |
|---|---|
| A blank stored-key input and an older Provider record without sampling fields. An unrelated edit preserves both. / 留空密钥且旧记录没有采样字段时，无关编辑保留原值。 | Task 3 / 任务 3 |
| Successful draft or delayed probe with different endpoint, models, or effective credentials. The probe does not verify a different saved record. / 草稿或延迟探测测试了不同端点、模型或密钥，不能验证另一份保存记录。 | Task 2 / 任务 2 |
| Generation Transcription default exists while global output configuration changes. / 更改全局输出时已有转录默认项。 | Task 4 / 任务 4 |
| Narrow detail navigation, a dirty edit and a Web bookmark. Returning to the list preserves the section and requires confirmation before discarding. / 窄屏详情导航有未保存修改且从 Web 书签进入时，返回列表保留页面路径，丢弃修改先确认。 | Task 1 / 任务 1 |
| Re-embedding completes after navigation or a cancel request, or a reconnect misses the completion event. / 切页或请求取消后重嵌入完成，或重连错过终态事件。 | Task 6 / 任务 6 |

## Task 1 — Wire existing Settings pages to shared NSH controls / 先复用设置路由和公共控件

**Files / 文件** `interfaces/panel/shell/Settings.tsx`, `interfaces/panel/shell/Gateway{Providers,Generation,Reranking,EmbeddingProviders}.tsx`, `interfaces/panel/App.test.tsx`. Create `interfaces/panel/shell/ModelSettingsLayout.tsx` for the shared list/detail and field presentation. / 新建该组件承载共用的列表详情和字段样式。

**Interfaces / 接口** Pass `chinese: () => boolean` and `wide: () => boolean` beside the existing `sdk: PanelSdk`. `ModelSettingsLayout(props: { chinese: () => boolean; wide: () => boolean; detailOpen: () => boolean; onBack: () => void; list: () => JSX.Element; detail: () => JSX.Element })` renders content supplied by the page. Keep section changes in `Settings`; keep selected records and draft discard decisions in pages. / 将现有语言和大小信号沿设置路由传给四页。布局装配页面内容，各页负责选中项和丢弃草稿。

- [ ] Run the existing `Web Settings bookmarks render only their matching shared section` and the four-page routes against the baseline. Archive the existing packaged Web bundle and capture initial request logs with local fixtures. / 运行基线深链接测试和四页路由，保存既有 Web 包与本地夹具的初始请求记录。
- [ ] Extend the bookmark case and add `model settings narrow detail preserves its route and dirty input`. Enter `/settings/providers`, open existing detail, edit the endpoint and request back. Assert the URL remains unchanged, declining discard retains the input, and confirming returns to the list. Assert each mounted route reads its own directory and leaving it disposes its page scope. / 扩展书签用例并新增窄屏草稿用例，断言 URL、拒绝丢弃、确认返回及各页读取和作用域释放。
- [ ] Wire the existing scoped SDK and preference signals through all four route mounts. Measure the model settings content area using `onLayout` so that the sidebar and text scale can affect the space available for list and detail. Use existing shell semantic classes, adaptive navigation and button primitives. Replace the duplicated page containers as the page body moves into its list/detail slots. Keep active element identity, labelled keyboard controls and visible status feedback. / 给四条既有路由接入作用域 SDK 和偏好信号。用现有 `onLayout` 测量内容区宽度，使侧栏和字号能影响可用空间。复用语义样式、响应式导航和按钮，接入列表详情后删除重复容器，保留焦点、标签和状态。
- [ ] Run `nsh test interfaces/panel --filter 'model settings narrow detail'`, `nsh test interfaces/panel --filter 'Web Settings bookmarks'` and `nsh check interfaces/panel`. Require a passing layout case, bookmark case and type check before committing the focused wiring. / 运行定点交互、书签及类型检查，通过后提交接线。

## Task 2 — Correct Core read-back and verification / 修复 Core 回读和验证

**Files / 文件** `shared/protocol/src/providers/wire.rs`, `src/gateway/handlers/providers/{helpers,handlers}.rs`, `src/gateway/handlers/rerank_config.rs` and the corresponding existing handler test modules. / 以及对应的现有 handler 测试模块。

**Interfaces / 接口** `ProviderInfo` exposes optional `top_p: Option<f32>` and `top_k: Option<u32>` per the write DTO, with absent fields readable. Preserve the `providers.test` and `rerank_config.test` result shapes, administrative authorization, Vault lookup and the existing provider probes. / 读取投影与写入字段类型一致，保留已有测试回执、管理权限、Vault 查询及探测实现。

- [ ] Add `provider_info_round_trips_optional_sampling`, `named_provider_probe_only_verifies_matching_config` and `rerank_probe_only_verifies_matching_config`. Assert stored `Some(0.8)` and `Some(20)` round-trip; absent values decode; a matching saved probe verifies; a successful differing or delayed probe leaves saved verification unchanged. For Providers also assert the nonmatching probe does not reset health. For Rerank assert unchanged connection fields preserve verification and edited endpoint, model, timeout, or effective key invalidates it. Use stable loopback test responses and a blocked-response handshake for the race. / 验证采样可读、缺失兼容、匹配才写验证，以及延迟、配置变化和健康状态的边界。
- [ ] Run the new cases before implementation. Capture the existing projection omission and verification side effects. / 在修复前运行用例，记录当前缺失与副作用。

  ```rust
  assert_eq!(saved_info.top_p, Some(0.8));
  assert_eq!(saved_info.top_k, Some(20));
  assert_eq!(legacy_info.top_p, None);
  assert_eq!(legacy_info.top_k, None);
  assert!(matching_probe_stored_verified);
  assert!(!different_probe_stored_verified);
  assert!(!different_probe_reset_health);
  ```
- [ ] Populate both read projections through `provider_info_row`. Guard the verification write under the existing Core config commit boundary using the normalized snapshot the probe used and the current Vault credential. Keep persistence and health changes on the confirmed matching path. In Rerank, use the same connection identity for verifying and for invalidating prior verification on update. Retain existing Generation and Embedding guards. / 走统一读取投影。用实际测试快照和当前密钥守住 Core 验证写入；Rerank 验证与失效使用同一连接身份比较。沿用 Generation 与 Embedding 的比较逻辑。
- [ ] Run `cargo test --locked -p aleph-protocol providers` and `cargo test --locked -p alephcore --lib gateway::handlers::providers`, then `cargo test --locked -p alephcore --lib gateway::handlers::rerank_config`. Check that each new test ran and passed, then commit the wire and Core changes. / 检查新增用例均实际运行并通过，再提交协议与 Core 修改。

## Task 3 — Restore Providers / 恢复 Providers

**Files / 文件** `interfaces/panel/shell/GatewayProviders.tsx`, `interfaces/panel/App.test.tsx`. Consume Task 1 layout and Task 2 `ProviderInfo`. / 复用任务 1 布局和任务 2 读取投影。

- [ ] Extend `settings providers confirms CRUD and preserves a masked secret` with configured and catalogue aliases, blank API key on edit, ordered models, `top_p: 0.8`, `top_k: 20` and an unrelated edit preserving an unrecognized existing model override. Assert preset selection defers creation until save, and selecting a saved provider alone does not test it or refresh its remote catalog. / 扩展 CRUD 用例，覆盖别名、密钥留空、有序模型、采样、高级字段保留及打开预设不写入。
- [ ] Restore list/preset search with `providers.list` and `providers.catalog`, detail with `providers.get`, OAuth through existing status/login/logout methods, and discovery through `providers.modelsRefresh`. Restore protocol, endpoint, key status, enabled, ordered models, limits, timeout, sampling and per-model overrides. Retain existing create/update/delete/default semantics and distinguish draft probe feedback from confirmed saved verification. Refresh only the affected data. Remove superseded inputs and status helpers. / 复用既有目录、详情、OAuth 和发现接口，恢复设置项、按字段读写和权威回执，清理被替代的控件。
- [ ] Run `nsh test interfaces/panel --filter 'settings providers'`, `nsh test interfaces/panel --filter 'default provider against'` and `nsh check interfaces/panel`. Confirm tests exercised all changed actions before committing the page. / 运行 Providers、默认项及类型检查，确认覆盖后提交。

## Task 4 — Restore Generation / 恢复 Generation

**Files / 文件** `interfaces/panel/shell/GatewayGeneration.tsx`, `interfaces/panel/App.test.tsx`. Consume Task 1 layout and the existing `generation_providers` and `generation_config` contracts. / 复用布局及现行模态提供商和全局配置契约。

- [ ] Add `generation settings keep modality defaults and stored fields`. Cover Image, Video, Audio, Speech and Transcription. Assert a Transcription row reads `is_default_for: ["transcription"]`, a default action sends `generation_type: "transcription"` and saving a global threshold leaves the default intact. Exercise an existing Speech row's Vault key and voice list without clobbering capabilities. / 验证五模态、转录默认、全局阈值、保存的密钥及语音能力。
- [ ] Use `generation_providers.list`, `.list_presets` and `.get` for filtering and selection. Wire preset/custom create, update, delete, test, `.voices` and `.setDefault`. Keep modality identity fixed while editing a saved row. Use `generation_config.get/update` for output directory, auto-paste and background thresholds, carrying forward existing fields the full-object update expects. Replace duplicated controls with the shared layout. / 从现有接口筛选和选择。恢复按模态的新增、编辑、测试、删除、默认和语音选项。全局保存沿用完整契约，携带已有设置值。

  ```tsx
  expect(rpcParams(app, "generation_providers.setDefault")).toEqual([
    { name: "local-transcriber", generation_type: "transcription" },
  ]);
  expect(defaultTranscription).toBe("local-transcriber");
  ```
- [ ] Run `nsh test interfaces/panel --filter 'generation settings'` and `nsh check interfaces/panel`, then commit. / 运行生成设置和类型检查后提交。

## Task 5 — Restore Rerank / 恢复 Rerank

**Files / 文件** `interfaces/panel/shell/GatewayReranking.tsx`, `interfaces/panel/App.test.tsx`. Consume Task 1 layout, Task 2 probe behavior, and `PanelModel.rerankingPresets()` backed by `shared/ui_logic/src/reranking.rs`. / 复用共享布局、Core 探测语义和现有预设数据。

- [ ] Add `rerank settings switch a preset without mutating the active config`. Select a different preset after typing a secret. Confirm the discard, assert `rerank_config.get` queries the new provider, the input starts empty, and no update occurs. Test a working draft and assert saved verification remains unchanged until the saved configuration matches a Core probe. / 测试切预设后的密钥、读取、草稿隔离与验证。
- [ ] Restore preset and custom selection, enabled state, endpoint, ordered models, masked key, timeout and weight. Key-state lookup comes from the target preset's `has_api_key`; active fields come from the persisted singleton. Use `rerank_config.get/update/test` for authoritative read-back, save and probe. Remove the old gating that only allowed testing saved inputs. / 恢复设置项与测试。目标预设提供密钥状态，当前单一记录提供已保存字段。移除仅能测试已保存输入的界面限制。
- [ ] Run `nsh test interfaces/panel --filter 'rerank settings'` and `nsh check interfaces/panel`, then commit. / 运行重排序设置和类型检查后提交。

## Task 6 — Restore Embedding and keep job receipts across pages / 恢复 Embedding 与跨页任务回执

**Files / 文件** `interfaces/panel/shell/{Shell,Settings,GatewayEmbeddingProviders}.tsx`, `interfaces/panel/App.test.tsx`. Create `interfaces/panel/shell/reembedJob.ts` for receipt and event state if the existing page-local logic is extracted. / 提取现有任务逻辑时，用该文件承载回执和事件状态。

**Interfaces / 接口** Keep `memory.reembed` and `.cancel` on the scoped Settings SDK. The Settings boundary above the section-keyed `<Each>` in `Shell.tsx` retains the observation through child remounts. It receives `memory.reembed.progress` and `.completed` on the existing authenticated event feed, keyed to the subject and returned `task_id`. / 写请求继续用设置作用域 SDK。在 `Shell.tsx` 按页面键挂载的 `<Each>` 上层保留任务观察，经现有事件流按授权主体及任务 ID 匹配。

- [ ] Extend `settings embedding distinguishes a started job from completion` with a start receipt for `job-1`, switch to Providers and back, request cancel, send completion for `job-other`, then send the `job-1` terminal event. Assert the different task is ignored and the matching event controls the terminal display. Cover feed interruption and provider activation followed by a migration start error. / 测试任务跨页、取消、错误任务 ID、断线以及启用成功后迁移启动失败。
- [ ] Restore preset/configured/custom selection and embedding CRUD, probe and verified activation through existing methods. Preserve dimensions, model order and stored operational fields. Move the existing receipt correlation above the keyed page mount. Show cancellation pending until completion, retain the latest confirmed observation on same-subject feed interruption with unknown live status, and clear it on subject change. Keep activation visible on a failed migration start and allow retrying that start. / 复用现有接口恢复配置与启用。上提任务观察，按回执及事件区分取消中和终态，断线时保留最后已知状态，换主体时清空。迁移失败可单独重试。

  ```tsx
  expect(app.shows("Re-embedding completed. 99 memories updated.")).toBe(false);
  await app.host.send("aleph.event", { topic: "memory.reembed.completed", data: {
    task_id: "job-1", facts_updated: 4, facts_total: 4, errors: [], cancelled: true,
  } });
  await app.waitFor("Re-embedding cancelled.");
  ```
- [ ] Run `nsh test interfaces/panel --filter 'settings embedding'`, `nsh test interfaces/panel --filter 'active embedding provider'` and `nsh check interfaces/panel`. Check the old page-local subscription is gone and commit. / 检查嵌入、启用与类型，并确认旧订阅已清理后提交。

## Task 7 — Verify hosts, measure and document / 双宿主验收、测量及文档

**Files / 文件** `qa/nsh_prefs/{settings_routes.py,web-settings.cjs}` for missing live scenarios, `docs/reference/{FEATURE_LOCATOR,DESKTOP_SHELL}.md` and `docs/superpowers/runs/2026-12-05-nsh-model-settings-verification.md` for repeatable results. / 用现有验收入口补齐真实效果验证，更新索引和记录。

- [ ] Run `just panel-tsx-test`. Build each checkout with `just panel-tsx-bundle panel-tsx-web`, `cargo build --locked --bin aleph-server` and `cargo build --locked -p aleph-nsh-shell --features tsx-panel`. Build the Swift probes with the commands in `qa/nsh_prefs/README.md`. / 运行全量 Panel 检查，构建各版 Gateway、共享 Web 和桌面宿主，按仓库说明构建 Swift 探针。
- [ ] Run `python3 qa/nsh_prefs/settings_routes.py --server target/debug/aleph-server --shell target/debug/aleph-nsh-shell --web 'interfaces/panel/out-web/Aleph Panel' --winlist "$probe_dir/winlist" --ax "$probe_dir/prefs-ax" --node-modules "$node_modules" --out "$run_dir"` from each isolated checkout, with the compiled probe paths and run directory set for that checkout. Run candidate `--effects` and `--desktop-effects` with separate output directories. Exercise all four pages against one isolated real Gateway with loopback service fixtures, check persistent config and masked secrets, and capture macOS and Web evidence across both languages, light/dark and narrow/wide. Record separately any flow that needs vendor credentials. / 在两版隔离实例运行相同路由及动作。使用真实 Gateway 与本地服务夹具，核对配置落盘及掩码。记录双宿主、双语、深浅与宽窄屏证据，单列需供应商凭据的流程。
- [ ] Measure 20 observations per host and page for open-to-config-ready and a representative save-to-confirmation. Count scoped RPCs, report median and p95 with sample counts and viewport/hardware, and report physical TSX and touched Rust lines. Use the same fixture seed and success criterion on both versions. Label full-suite duration separately from UI performance. / 每宿主每页测量 20 次打开到可读和保存到确认，记录 RPC、样本数、中位数、p95、窗口和硬件，统计 TSX 和所涉及 Rust 物理行数。两版使用相同初始状态与成功判据，全量测试耗时单列。
- [ ] Verify the four page flows and clean up superseded paths. Record the comparisons, sources, reproducible commands and remaining limits in bilingual reference and run docs. Run `git diff --check`, confirm the branch and unchanged `main`, request independent review of the integrated diff, fix confirmed issues and commit. / 核对四页流程并清理旧路径。双语记录前后对比、入口和限制。检查差异与分支，独立审阅集成变更并修复确认的问题后提交。
