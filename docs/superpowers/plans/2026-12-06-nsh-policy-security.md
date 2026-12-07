# NSH Policies and Security Settings Implementation Plan / NSH「策略」与「安全」实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans for the coordinating session or superpowers:subagent-driven-development for an authorized delegated implementation. Steps use checkbox (`- [ ]`) syntax for tracking.
>
> **代理执行**使用上述对应子技能，按任务勾选。主会话负责集成和核实证据，独立任务与审阅按已授权范围委派。

**Goal / 目标** — Recover historical Policies and Security settings functionality through the shared NSH Panel and current Core contracts. 经共享 NSH Panel 和现役 Core 契约恢复两个设置页的历史功能。

**Architecture / 架构** — Policies keeps the existing gateway RPCs and adds shared settings controls. Security saves through a canonical Core transaction with optional PII leaves and a revision precondition. Both use existing navigation. 配对仍走 Gateway，二维码由 Panel 本地编码。

**Tech Stack / 技术栈** — Rust, Tokio, TOML, NSH TSX, `nsh test`, Python Windows UI Automation, Playwright.

**Spec / 设计** — [Approved design / 已批准的设计](../specs/2026-12-06-nsh-policy-security-design.md), commit `e4a7b7b937`.

## Global Constraints / 全局约束

- Use `.worktrees/nsh-policy-security` and the `feat/nsh-policy-security` branch. Current comparison baseline `4c86ef2a58`, historical inventory baseline `4cc118298a232ae0f442c85806f3aec70f9b0106`. 仅在仓库内隔离工作树开展任务，独立写入若并行则各用独立工作树并由主会话集成。
- Rust Core owns authorization, validation, config and live application. NSH handles interaction. Keep active Capability contracts, session grants, admin gates, and one shared desktop/Web settings layout. 沿用现役授权、会话范围和布局。
- English code comments, bilingual docs, user-facing progress in Chinese. Pairing secrets stay in ephemeral fixtures and never enter records or screenshots. 证据使用脱敏数据与隔离配置。
- Keep unrelated files out of commits. Commit independently passing slices. The baseline formatter already reports unrelated Rust diffs, and the first stage of `just panel-tsx-test` had one General failure. Run the applicable remaining checks explicitly and compare any persistent failures with the pinned baseline. 对照基线记录阻塞及处理。

**Execution evidence / 执行回执** — [Verification record / 验收记录](../runs/2026-12-06-nsh-policy-security-verification.md). The Windows `alephcore --lib` test target hit compiler stack and memory errors. The Core and Search results in the verification record come from focused source runners and a separate packaged Core TLS replay. / Windows 全量 Core 测试目标遇到栈和内存错误。验收记录分别列出定向源码回归及真实 Core TLS 回放结果。

## Execution order / 执行顺序

Tasks 1 and 3 are independent. Tasks 2 and 4 use the interfaces from Task 1. Task 5 can be built against the existing credential entry, then checked with Task 4 before integration. Task 6 verifies the integrated branch. 主会话协调提交与验证。独立的并行任务各用自己的工作树，跨任务契约和最终整合由主会话负责。

## Review Focus / 审阅重点

| Failure mode / 失败模式 | Owning task and check / 归属任务与检查 |
| --- | --- |
| A malformed existing document is treated as defaults and erased. / 无法解析的已有配置被默认值覆盖。 | 1 `update_refuses_malformed_document` |
| An external settings edit changes one built-in `Warn` action while an old Security draft is open. / 草稿打开时内置规则被改为 `Warn`。 | 1 `stale_security_revision_leaves_bytes_intact` |
| Search saves from an older in-memory privacy snapshot and undoes a custom rule. / Search 的旧内存快照覆盖刚写入的自定义规则。 | 2 `search_save_preserves_newer_custom_privacy_rules` |
| A directory refresh drops a tool whose explicit override currently equals the default, then its behavior changes when the default changes. / 目录刷新丢失恰好等于默认值的显式覆盖。 | 3 `Policies group editing keeps off-catalog explicit overrides` |
| A ticket expires or changes while its QR is displayed on a narrow page. / 窄屏显示二维码时票据过期或变化。 | 5 `Security hides expired and replaced pairing QR material` |

---

### Task 1 — Security Core transaction / 安全配置事务

**Files / 文件** `src/gateway/handlers/security_config.rs`, `src/gateway/handlers/security_config/toml_io.rs`, `src/gateway/handlers/security_config/rate_limit.rs`, `src/config/types/privacy.rs`.

**Interfaces / 接口** Keep `handle_get(request: JsonRpcRequest, config_patcher: Arc<ConfigPatcher>) -> JsonRpcResponse` and `handle_update(request: JsonRpcRequest, config_patcher: Arc<ConfigPatcher>, event_bus: Arc<GatewayEventBus>) -> JsonRpcResponse`. GET adds `revision: String` and `builtin_pii: BuiltinPiiToggles` to the existing flat result. UPDATE keeps the existing flat `SecurityConfig` fields and accepts optional `expected_revision: Option<String>` and `builtin_pii: Option<BuiltinPiiPatch>`. `BuiltinPiiToggles` has boolean `enabled`, `email`, `phone`, `id_card`, `bank_card`; `BuiltinPiiPatch` has the same keys as `Option<bool>`. A stale revision returns the existing `REVISION_CONFLICT` code (`-32031`). Existing `{success, needs_restart}` fields remain available. 在 `src/config/types/privacy.rs` 给 `PiiAction` 增加 `set_detection_enabled(&mut self, enabled: bool)`，保持 `Off` 启用后为 `Block`、启用时保留 `Warn` 或 `Block`、关闭为 `Off`。

- [x] Add handler tests with private temporary `ConfigPatcher` config paths. In `transaction_uses_patcher_path_and_preserves_unowned_keys`, assert that only the patcher file changes, a custom loopback address survives a same-scope save, and unrelated config/unknown keys survive. In `invalid_security_pattern_leaves_bytes_intact`, assert invalid regex plus otherwise valid network changes returns `INVALID_PARAMS` and leaves exact bytes unchanged. In `update_refuses_malformed_document`, assert GET and UPDATE fail and do not alter the file. 夹具同时覆盖旧 SSRF 节和现役 `[ssrf]`。
- [x] Add `stale_security_revision_leaves_bytes_intact` covering two saves from one revision and an intervening `Warn`/`Block` change, `old_security_update_preserves_builtin_pii` covering omitted fields, and `builtin_pii_and_custom_rules_save_without_restart` asserting persisted built-ins plus custom rules and `needs_restart == false`. Keep existing restart assertions for each captured-at-boot area. 验证管理员可用、成员受现役方法门控，复用网关权限测试入口。
- [ ] Run `cargo test -p alephcore --lib gateway::handlers::security_config -- --nocapture`. Record that the new behavior fails before implementation and keep the failing assertions specific to the approved contract. 记录预期失败。
- [x] Convert the existing TOML codecs to read from `&toml::Table` and edit `&mut toml::Table`. Expose local `read_snapshot(path: &Path) -> Result<toml::Table, std::io::Error>` and `edit_snapshot<T>(path: &Path, edit: impl FnOnce(&mut toml::Table) -> Result<T, SecurityWriteError>) -> Result<T, SecurityWriteError>` in `toml_io.rs`. Use the canonical advisory lock and atomic replacement, propagate malformed existing documents, and serialize only once after successful validation. Keep the current SSRF fallback and update only owned leaf keys. Compare restart-requiring fields against the pre-edit snapshot. Implement a deterministic revision from normalized exposed security values, exact bind address, and the five actual PII values using the existing SHA-256 library. 在锁内校验版本并保留原路径、参数验证和现役变更事件，失败时不发布成功事件。清除被取代的分段文件 IO。
- [x] Rerun the focused tests. Use `rustfmt --edition 2021 --check` on the touched Rust files and `git diff --check`. Check the diff shows one atomic replacement on the success path. Commit `Save Security settings in one Core transaction`. 核对 PII 变更热加载由现役 watcher 负责，真实入口验证在任务 6。

### Task 2 — Preserve Search compatibility / 兼容 Search 的内置 PII 入口

**Files / 文件** `src/gateway/handlers/search_config/update.rs` and the existing Search test module, `src/config/save.rs` only if the locked leaf-save path needs a targeted extension.

**Interfaces / 接口** Keep `search_config.get/update`, `SearchConfigDto`, and Search live-apply shape. Reuse `PiiAction::set_detection_enabled`. Search owns `search` and `privacy.pii_filtering`, `privacy.email`, `privacy.phone`, `privacy.id_card`, `privacy.bank_card` for this operation. Search 的成功回复与实时刷新语义沿用现役契约。

- [x] Add `search_save_preserves_newer_custom_privacy_rules`. Seed the in-memory config before a Security write, submit Search changes, then assert checkpoint TOML still contains the newer custom rule, unrelated detector, and unknown field. Assert an already-enabled `warn` rule remains `warn` and an explicitly enabled `off` rule becomes `block`. Where Search reloads PII immediately, assert the committed effective rules inform the reload. 构造真正的陈旧快照。
- [ ] Run `cargo test -p alephcore --lib search_save_preserves_newer_custom_privacy_rules` and record the failure. 记录旧保存覆盖隐私字段的证据。
- [x] Apply the built-in toggle semantics to the latest locked disk values. Persist Search together with its owned dotted privacy leaves using the existing incremental merge path. Reconcile the effective on-disk privacy for live PII refresh, keeping Search backend save and live-apply results. 保留权限及 vault 的既有处理次序，避免成功事件对应陈旧的 PII 数据。
- [ ] Run `cargo test -p alephcore --lib gateway::handlers::search_config` with the targeted regression. Commit `Preserve independent privacy rules when saving Search settings`. 核对 `SearchConfigDto` 无接口变更。

### Task 3 — Restore Policies controls / 恢复「策略」交互

**Files / 文件** `interfaces/panel/shell/GatewayPolicies.tsx`, `interfaces/panel/App.test.tsx`. Use `SettingsControls.tsx` and `SettingsSelect.tsx` as their existing APIs allow.

**Interfaces / 接口** Preserve `GatewayPolicies({ sdk }: { sdk: PanelSdk })`, existing `Patch` fields, `agents.tools_schema`, and grant methods. Within the view, apply group changes using `setGroupPermission(tools: readonly string[], permission: Permission | null): void`, where `null` removes the overrides and effective permission comes from the current default. Preset IDs are from Core. 草稿重置回最近一次加载或确认保存的权限值，目录中没有的覆盖仍在草稿及保存中。

- [x] Add `Policies group editing keeps off-catalog explicit overrides`, `Policies reset restores last loaded defaults and overrides`, and `Policies Full tier requires confirmation and members cannot change presets`. Assert exact `config.update_tool_permissions` params, including no dispatch before confirmation. Verify a failed write leaves the draft and existing revoke denial/retry/scoped readback still works. 标签覆盖两级条目及有效继承状态。
- [x] Run `nsh test interfaces/panel/App.test.tsx --filter 'Policies'`. Record failures for the absent controls and confirm the existing grants test runs with its own filter if its name differs. 复用现有 Panel host test fixture。
- [x] Render catalog preset title and consequences, active state, and group controls with shared settings conventions. Keep current read-only visibility, Full confirmation, grant scope and refresh flow. Add group allow, deny, inherit, and dirty/reset behavior to advanced permissions. 保留既有显式覆盖及异常反馈，删除已被预设卡片替代的重复 ID 文案。
- [x] Run `nsh test interfaces/panel/App.test.tsx --filter 'Policies'` and the existing grant regression, then `nsh check interfaces/panel`. Commit `Restore NSH Policies settings controls`. 验证宽窄布局和真实授权在任务 6。

### Task 4 — Restore the typed Security form / 恢复「安全」类型化表单

**Files / 文件** `interfaces/panel/shell/GatewaySecurity.tsx`, focused `interfaces/panel/shell/GatewaySecurityEditors.tsx`, `interfaces/panel/App.test.tsx`.

**Interfaces / 接口** Preserve `GatewaySecurity({ sdk }: { sdk: PanelSdk })`. `draftOf(config: SecurityConfig): Draft` stores editable strings and stable list-row keys. `configOf(draft: Draft): SecurityConfig` returns validated wire values, with errors associated to controls before submission. The request uses Task 1 fields. UI lists preserve record order, duplicates where permitted by Core, and the distinction between regex and display fields. 按权限和安全确认限制现役写入口。

- [x] Add `Security form edits rule rows, limits, and built-in PII in one save` and assert one `security_config.update` with `expected_revision`, only changed `builtin_pii` leaves, and the full legacy security payload. Cover add/edit/remove rows in the two Shell lists, virtual keys and leak rules, four rate buckets (`max_requests`, `window_secs`, `burst_allow`), and custom PII name, regex, placeholder, severity and action. Assert the outbound and network controls can round-trip unchanged fields. 复用现役 RPC 测试夹具捕获请求。
- [x] Add `Security invalid, conflicting, and readback failures preserve appropriate state`. Assert invalid numbers dispatch no write, a supported Core regex error preserves the text and existing values, revision conflicts retain draft and offer reload, cancel dispatches no risky configuration write, and readback failure after success reports a committed save. Cover forced reload from Core and no write for a pristine draft. 验证不同失败恢复入口。
- [x] Run `nsh test interfaces/panel/App.test.tsx --filter 'Security'` and capture missing form behavior. 记录 RED。
- [x] Use `SettingsGroup`, `SettingsRow`, `SettingsInput` and `SettingsSelect` for typed sections. Keep row keys stable during edit/removal. Validate numeric input against actual Rust types and runtime limits, preserving editable intermediate strings. Keep raw regex text and use Core's canonical validation on save. Wire one save, conflict feedback, restart messages, readback, and existing confirmations. Replace the JSON editors and Search redirect with typed controls, keeping Search itself available. 表单和凭据继续同属现役设置页。
- [x] Rerun Security cases and `nsh check interfaces/panel`. Commit `Restore typed NSH Security settings forms`. 确认无重复的 JSON 保存代码。

### Task 5 — Pairing QR lifecycle / 配对二维码及生命周期

**Files / 文件** `interfaces/panel/shell/GatewayCredentials.tsx`, `interfaces/panel/src/lib.rs`, focused `interfaces/panel/src/pairing_qr.rs`, `interfaces/panel/Cargo.toml`, `Cargo.lock`, relevant Panel tests.

**Interfaces / 接口** Reuse `gateway.ticket.create` and its `urls`, `ticket`, `expires_at` result. Export `PanelModel.pairingQrDataUrl(url: String) -> Option<String>` across `aleph/panel`. Encode the URL bytes directly with a local QR encoder. Prefer a PNG data URL using a portable encoder supported by the NSH desktop and Web image paths. Use the same selected URL for copy and QR. 使用现有 Base64 依赖及有限且关闭多余功能的纯 Rust 编码依赖，确认原生与 WASM 均可构建。

- [x] Add `Security hides expired and replaced pairing QR material` and `Security pairing QR uses the selected copyable URL`. Use a fake clock, synthetic URLs with query parameters, multiple links, hide/rotate, and a session replacement. Assert stale credentials disappear, a valid selected link still copies when local encoding fails, and QR generation sends no additional RPC. Rust encoder test covers empty/oversized input returning `None` and exact bytes round-trip using a decoder in verification. 所有夹具使用合成票据。
- [x] Run the focused tests with `nsh test interfaces/panel/App.test.tsx --filter 'pairing QR'`. Verify failures name the missing QR behavior. 记录 RED。
- [x] Render the QR and link selector in `GatewayCredentials`, using the current connection lifetime and an expiry timer. Clear invalid selection when a ticket changes. Avoid sensitive fields in logs and artifacts. Keep copy, manual code, device and rotation actions. 隐藏、过期、轮换或断开时撤下相应材料。
- [x] Rerun pairing QR tests, `nsh check interfaces/panel`, and verify a successful `just panel-tsx-bundle` and `just panel-tsx-web` before calling this task complete. Commit `Render Gateway pairing QR locally in the shared Panel`. 原生及 Web 入口在任务 6 验证实图。

### Task 6 — Product verification, measurement, and reference docs / 实机验证、度量与定位文档

**Files / 文件** `qa/nsh_prefs/windows-settings.py`, `qa/nsh_prefs/web-settings-restoration.cjs`, `qa/nsh_prefs/README.md` if adapting the existing replay, `docs/reference/FEATURE_LOCATOR.md`, `docs/reference/SECURITY.md`, `docs/reference/MODE_SYSTEM.md` only where its current descriptions need replacement, `docs/superpowers/runs/2026-12-06-nsh-policy-security-verification.md`.

**Interfaces / 接口** Reuse the current replay CLI flags `--server`, `--shell`, `--web`, `--node-modules`, `--baseline`, and `--out`. Add one `--policy-security` scenario selector to this runner and pass it to the Web replay. Evidence per sample contains revision, surface, viewport, scenario, result, elapsed milliseconds, manual action count, and config write count where measurable. 不将凭据、票据或用户隐私写到报告及截图。

- [x] Run the full `just panel-tsx-test` in the candidate. If its first stage fails, run `nsh check interfaces/panel` and `node --test interfaces/panel/web/host.test.mjs` directly and repeat `nsh test interfaces/panel/App.test.tsx --filter 'General ignores a delayed startup language from a replaced connection'` on both revisions. Run the focused Core tests and diff checks. 区分已知基线失败和本轮回归，若本轮引入则修复后重跑。
- [x] Build and run the private Core fixture plus Windows NSH and Web from the worktree using the [existing replay procedure](../runs/2026-12-05-nsh-panel-settings-restoration-verification.md). Exercise desktop and Web wide navigation, compact back/scroll, plan-visible controls, successful and failed submissions, no-restart PII behavior using a live material-free synthetic detector input, and a locally decoded synthetic pairing URL. Verify real auth denies admin-only writes from a member and the fixture's config survives reopen/restart. 每次测试在隔离路径上，恢复用到的试验变更。
- [x] Measure the same reachable tasks at baseline and candidate with equivalent paired fixtures. Record first observation and at least six warm samples per scenario/surface, with median, range, and sample count. Count user inputs and actual atomic replacements separately. Include only equivalent tasks in ratios. Report missing baseline behavior explicitly. 主动查验 100× 和减少 50% 的目标是否达成，数值以可复现样本为准。
- [x] Write the bilingual verification record and update Settings locations in `FEATURE_LOCATOR.md` plus changed RPC/config passages in `SECURITY.md`. Include exact command lines, measured numbers, baselines, failures, and unresolved conditions. Confirm all relative links and file locations at the final revision. 更新模式定位仅限变化内容。
- [x] Request independent whole-branch review under the user's model strategy, address findings, repeat affected checks, and commit `Verify and document NSH Policies and Security settings`. Verify clean status and report commit IDs, preserved design choices, measured deltas, and outstanding limitations. 合并到主分支另按用户授权处理。
