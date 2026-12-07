# NSH Embedding Settings Implementation Plan / NSH 嵌入设置实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal / 目标** — Restore the Embedding Settings workspace from `4cc118298` and make migration recoverable across connections. / 恢复 `4cc118298` 的嵌入设置工作区，并让迁移可在重连后恢复。

**Architecture / 架构** — Keep provider and migration decisions in Rust Core. Reuse the NSH model settings layout and typed Panel observer, with Core status as the source for event gaps. / 服务商与迁移决策由 Rust Core 持有。复用 NSH 模型设置布局与 Panel 观察器，事件缺口由 Core 状态补齐。

**Tech stack / 技术栈** — Rust, Tokio, JSON-RPC and Capability registration, NSH TSX, Chromium, Linux Desktop IPC.

**Spec / 规格** — [Approved design / 已批准设计](../specs/2026-12-07-nsh-embedding-settings-design.md).

**Result / 结果** — [Verification and measurements / 验收与实测](../runs/2026-12-07-nsh-embedding-settings-verification.md).

## Global constraints / 全局约束

- Runnable baseline `3a1167e8940c`, historical reference `4cc118298`. Use isolated feature worktrees under `.worktrees/`. / 可执行基线 `3a1167e8940c`，历史参考 `4cc118298`。使用 `.worktrees/` 下的独立工作树。
- Existing Core APIs, approved transport and authorization boundaries, credential redaction, one shared NSH layout. / 沿用 Core API、已批准的传输与授权边界、凭据脱敏与共享 NSH 布局。
- Keep one active and one terminal record on the stable Memory runtime so reopening its resource generation cannot erase them. / 稳定的 Memory runtime 最多保留一个运行中任务和一个终态，避免重新打开底层资源时丢失。

## Review focus / 审阅重点

- A late cancel for A while B is active leaves B unaffected. / A 的迟到取消不影响 B（任务 1）。
- Old progress or a late snapshot cannot overwrite a terminal outcome or another Gateway's observation. / 迟到快照或进度不能覆盖终态或另一 Gateway 的观察（任务 3）。
- An unsaved draft for another origin receives no saved key, and a divergent draft cannot verify a stored record. / 不同来源的草稿不会拿到已保存密钥，相异的草稿无法验证已保存记录（任务 2）。
- All instances of a preset remain reachable and an unrecognized preset still has a configured row. / 同预设的多个实例全部可达，未知预设仍可看到原有配置（任务 4）。
- Reconnect after a missing terminal event shows the matching outcome with full and partial-result counts. / 重连补齐匹配的终态，并展示完整或部分成功的数目（任务 3、5）。

### Task 1: Core migration state and authorization / Core 迁移状态与授权

**Files / 文件** — `src/gateway/handlers/memory/{mod.rs,runtime.rs,reembed_lifecycle_tests.rs}`, `src/memory/runtime/{mod.rs,services.rs}`, `src/bin/aleph-server/commands/start/builder/handlers/memory.rs`, `src/gateway/{method_admin.rs,method_census.rs,server/connection/mod.rs}` and existing policy verification.

**Interface / 接口** — `memory.reembed.status({ task_id?: string })` returns `{status:"idle"}`, `{status:"not_found"}`, `{status:"running",task_id,cancelling,progress?}` or `{status:"finished",task_id,outcome}`. Progress and outcome reuse existing event fields. A scoped `memory.reembed.cancel({task_id})` returns `{status:"cancelled"}` only on acceptance. A parameterless cancel remains supported. Matching active record first, then matching terminal record. Without ID, return active first, followed by recent outcome or idle. / 状态快照中的进度和结果沿用现有事件字段。取消仅在请求获得确认时返回对应回执。无 ID 查询按运行中、最近终态、空闲顺序返回。

- [ ] Extend the lifecycle tests with a stopped/reopened Memory runtime, matching terminal readback, and stale A cancellation after B starts. Assert B's token stays clear. / 扩展生命周期回归测试。
- [ ] Run `cargo test --locked -p alephcore --lib reembed` on the new assertions. Confirm missing status and scoped cancel are caught. / 确认新断言捕获现有缺口。
- [ ] Move the existing reembed state to `MemoryRuntime`. Replace the shared flags with a short state lock and per-task token. Preserve admitted operation ownership and publish snapshots before topic events. Mount the read alongside existing methods with matching admin treatment. / 上移状态，使用任务令牌并补齐管理员挂载。
- [ ] Run the Core lifecycle and Gateway policy checks, including actor denial and the supported transports. / 验证生命周期、授权和实际传输。
- [ ] Commit the Core job contract. / 提交 Core 作业契约。

### Task 2: Credential-safe provider testing / 服务商连接测试的凭据边界

**Files / 文件** — `src/gateway/handlers/embedding_providers.rs` and its existing tests.

**Interface / 接口** — Preserve `embedding_providers.test({id})` and `embedding_providers.test({config})`. An empty draft key resolves from the saved provider only when the same ID and origin match, using the existing `url` crate. A matching verified projection requires successful persistence. / 保留两种调用。空密钥草稿只对相同标识与来源复用凭据。验证投影须在持久化成功后生效。

- [ ] Extend the local endpoint fixture with same-origin and different-origin drafts and assert received authorization headers without printing their values. / 扩展本地测试端点并断言请求是否携带密钥。
- [ ] Run `cargo test --locked -p alephcore --lib embedding_providers` and reproduce cross-origin credential reuse. / 复现已保存凭据在跨来源草稿中被复用。
- [ ] Correct `handle_test` resolution and snapshot commit using its existing Core vault and write lock. / 修正凭据解析与持久验证状态。
- [ ] Run the same tests and confirm secrets stay absent from RPC projection and output logs. / 复跑并核对回包与日志脱敏。
- [ ] Commit the provider contract changes. / 提交服务商契约修改。

### Task 3: Panel migration recovery / Panel 迁移恢复

**Files / 文件** — `interfaces/panel/shell/{reembedJob.ts,Shell.tsx,GatewayEmbeddingProviders.tsx}` and `interfaces/panel/App.test.tsx`.

**Interface / 接口** — `createReembedJob()` continues to provide `job`, `pending`, `receive`, `start`, `cancel`, `interrupt` and `clear`. Add `reconcile(sdk: PanelSdk, scope?: "tracked" | "current"): Promise<void>` for same-connection readback. Keep task wire fields from Task 1 and pass the active ID to cancel. / 作业观察器增加连接级回读，取消请求携带当前任务标识。

- [ ] Add regression assertions for matching terminal read after reconnect, conflicting late frames, unavailable ID, older Gateway, and endpoint or subject changes. / 增加终态恢复、迟到事件、结果淘汰、旧网关与身份变化回归。
- [ ] Run the focused NSH tests with `nsh test interfaces/panel` and confirm the new recovery cases fail. / 先确认恢复用例在基线上失败。
- [ ] Implement reconciliation and stale response rejection in the observer. Use the existing shell connection lifecycle, keep activation of a migration scoped to the same Gateway, and report phases, total, failed, cancelled and error details in the card. / 复用 Shell 连接生命周期，绑定作业，补全迁移显示。
- [ ] Run the focused tests and the Panel type check. / 跑定向测试及类型检查。
- [ ] Commit the migration observer and card. / 提交迁移观察器和卡片。

### Task 4: Provider workspace / 服务商工作区

**Files / 文件** — `interfaces/panel/shell/{GatewayEmbeddingProviders.tsx,ModelSettingsLayout.tsx}` and `interfaces/panel/App.test.tsx`.

**Interface / 接口** — Continue exposing `GatewayEmbeddingProviders(props: ModelSettingsPresentation & { sdk: PanelSdk; reembed: ReembedJob })`. Extend the shared directory row only where needed for multiple meaningful statuses. / 保持页面组件契约，共享目录行按需支持多个状态。

- [ ] Extend the existing Embedding interaction tests for two rows sharing a preset, missing preset, compact Back/discard, inline controls, focused feedback and activation guards. / 扩展目录、表单、动作与导航回归。
- [ ] Run the focused tests and record gaps on the current page. / 定向复现现页缺口。
- [ ] Group provider entries and build one add/edit form for both widths. Inline the controls in the selected detail, keep the masked credential and post-write readback, and remove the superseded summary/edit branches. / 归类目录，宽窄共用一张表单，删除被替换的分支。
- [ ] Run `just panel-tsx-test` and verify isolation from the other model pages. / 运行完整 Panel 和 Web 宿主检查。
- [ ] Commit the recovered workspace. / 提交恢复的工作区。

### Task 5: Real transport QA and references / 真实链路验收与文档

**Files / 文件** — `docs/reference/{FEATURE_LOCATOR.md,DESKTOP_SHELL.md,GATEWAY.md}`, `docs/superpowers/runs/2026-12-07-nsh-embedding-settings-verification.md` and ignored run evidence under `.superpowers/sdd/`.

- [ ] Run the same deterministic local provider and seeded Gateway fixture on both revisions. Exercise real Web at 1100 and 390 px and Linux native via Desktop IPC. Check syntax, transport authorization, stored settings, activation, cancellation and missing-events recovery. Capture screenshots and results. / 用确定性夹具与真实 Gateway 验证宽窄屏及 Linux Desktop IPC，保存截图与结果。
- [ ] Alternate at least five samples per version for each common timed operation. Record validated results, failures, median and range, request counts, environment, source counts and built assets. Treat differences within run spread as inconclusive. / 至少五轮交替测量共同操作，报告实际计数、耗时范围、源码和产物变化。
- [ ] Obtain an independent read-only branch review, fix confirmed issues, and rerun affected checks. / 独立审阅整分支，修复确认的问题并重跑受影响检查。
- [ ] Update bilingual references and verify their paths and claims against the running build. Commit the report and docs and verify `git diff --check` and feature branch status. / 校对双语引用、提交报告并核对分支。
