# NSH Generation 设置恢复实施计划 / NSH Generation Settings Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans. Follow the operator’s delegation constraints. Check off steps as they pass.

**目标 / Goal**　恢复五类服务商的历史设置流程，同时保留现役 NSH 和 Core 契约。 / Restore the historical settings workflows for all five modalities on the current NSH and Core contracts.

**架构 / Architecture**　`GatewayGeneration` 使用 `ModelSettingsLayout`、共享控件和当前 `PanelSdk`。Core 拥有授权、凭据、默认服务商和持久配置。 / `GatewayGeneration` uses `ModelSettingsLayout`, shared controls, and the active `PanelSdk`. Core owns authorization, secrets, defaults, and persisted settings.

**技术栈 / Tech stack**　NSH TSX，Rust，Tokio，Protocol V1 WebSocket 与 Desktop IPC。 / NSH TSX, Rust, Tokio, and Protocol V1 over WebSocket and Desktop IPC.

**设计 / Spec**　[2026-12-07-nsh-generation-settings-design.md](../specs/2026-12-07-nsh-generation-settings-design.md)

## 约束 / Global constraints

- 全部改动和提交位于 `.worktrees/nsh-generation-settings` 本地分支。历史页面锚点为 `4cc118298`，性能对照锚点为 `3a1167e894`。 / Commit locally in `.worktrees/nsh-generation-settings`. Use `4cc118298` for historical behavior and `3a1167e894` for performance.
- 桌面和 Web 共用布局与设置控件。复用 11 个已挂载的 V1 方法。默认服务商通过 `generation_providers.setDefault`，媒体字段沿用现有读写语义。 / Share layout and controls across Desktop and Web. Reuse the 11 mounted V1 methods, `generation_providers.setDefault` for modality defaults, and existing media read/write semantics.
- 保存只提交显式密钥替换，保留当前服务商未在表单中呈现的 defaults、能力和别名。 / Send a replacement key only when entered, and preserve the provider's extra defaults, capabilities, and aliases.
- 功能和性能结论均以可复现数据为准。记录失败、运行环境和未覆盖的平台。 / Base functional and performance claims on reproducible evidence. Record failures, the environment, and platforms outside the run.

## 审查重点 / Review focus

| 条件 / Condition | 期待行为及测试归属 / Expected behavior and test owner |
| --- | --- |
| 音色服务器长时间等待 / Slow voice catalogue | 配置写锁仍可获得。任务 1。 / A config writer acquires the lock before the response is released. Task 1. |
| 同一预设覆盖两种模态 / Preset supports two modalities | 模态过滤与已配置标记跟随当前目录。任务 2。 / Visibility and configured status follow the active directory. Task 2. |
| 用户探测修改中的供应商或查询音色时切页 / Draft probe or navigation during a voice lookup | 草稿探测不改变已存验证标记，过期响应不写入当前详情。任务 3。 / A draft probe leaves saved verification untouched, and a stale voice result cannot change the current detail. Task 3. |
| 老配置含额外的语音格式、别名或能力 / Legacy format, alias, or capability | 无关编辑保留这些字段，空密钥保持旧凭据。任务 3。 / An unrelated edit preserves them, and a blank key keeps the existing credential. Task 3. |
| 读取失败或写入未读回 / Read failure or unconfirmed write | 可以重试读取，草稿可恢复，未确认保存不显示成功。任务 3。 / Reads can retry, drafts remain available, and unconfirmed writes do not display success. Task 3. |

## Task 1 · 解除音色查询的锁竞争 / Release the voice lookup lock

**文件 / Files**　`src/gateway/handlers/generation_providers/voices.rs`，定向用例位于同文件。 / Keep the focused fixture in the same file.

**接口 / Interface**　保留 `pub async fn handle_voices` 的签名与 `generation_providers.voices { provider_id }` 的返回结构。 / Keep the handler signature and the existing request and response shapes.

- [ ] 扩展 `voices.rs` 测试。用 localhost HTTP 夹具挂起动态响应，断言 `config.try_write().is_ok()`，再释放 HTTP 响应并断言返回预期音色 ID。 / Add a localhost fixture that suspends a dynamic response, asserts `config.try_write().is_ok()`, then releases the response and checks the expected voice ID.
- [ ] 运行 `cargo test --locked -p alephcore --lib gateway::handlers::generation_providers::voices::`，确认回归用例在锁内等待时失败。 / Confirm the new case fails while the guard is held.
- [ ] 在读取 `merged_providers()` 的表达式内限定读锁生命周期。用拥有所有权的快照维持显式 URL、派生 URL、内存凭据优先和静态音色回退。 / Scope the read guard to the `merged_providers()` snapshot. Preserve explicit and derived URLs, in-memory credential precedence, and static fallback.
- [ ] 复跑上述命令和 `rustfmt --edition 2021 --check src/gateway/handlers/generation_providers/voices.rs`。提交 Core 变更。 / Rerun the focused tests and format check, then commit the Core change.

## Task 2 · 恢复目录和接入入口 / Restore the directory and setup navigation

**文件 / Files**　`interfaces/panel/shell/GatewayGeneration.tsx`、`interfaces/panel/App.test.tsx`。 / Keep the public `GatewayGeneration(props: ModelSettingsPresentation & { sdk: PanelSdk })` entry point and the shared `ModelSettingsLayout`.

- [ ] 添加 NSH 回归用例，断言五种模态均可进入，复模态预设按目录过滤，已配置预设和自定义行分别呈现，并可宽窄返回。 / Add a regression test covering the five directories, one multi-modality preset, configured preset and custom rows, and compact back navigation.
- [ ] 运行 `nsh test interfaces/panel --filter 'generation'`，核对用例失败在缺失的入口或状态。 / Confirm the test reaches a missing control or state.
- [ ] 以单一判别状态表达目录空态、预设选择、预设接入、自定义接入、现有详情、生成媒体。用既有 `AddProviderRow`、`ProviderDirectoryRow`、`ProviderSectionTitle` 与设置布局。 / Represent the empty pane, preset picker and setup, custom setup, existing provider, and media page with one discriminated state and existing shared controls.
- [ ] 预设消费现有 `notes`、`homepage`、`signup_url` 字段，使用项目现有的外部链接调用方式并显示打开失败。已配置行显示默认、已验证和禁用状态。 / Consume existing preset notes and links via the established host mechanism, display launch failures, and show saved row status.
- [ ] 运行 `nsh test interfaces/panel --filter 'generation'` 和 `nsh check interfaces/panel`。确认 CSS 类复用和不可达界面已清理，提交目录和导航变更。 / Verify both commands, shared styling, and removal of superseded state, then commit.

## Task 3 · 恢复可编辑字段、读回和失败恢复 / Restore detail fields, readback, and recovery

**文件 / Files**　`interfaces/panel/shell/GatewayGeneration.tsx`、`interfaces/panel/App.test.tsx`。必要时限于同目录提取 Generation 专用表单。 / A Generation-specific form may be extracted beside its caller if it keeps ownership clear.

- [ ] 扩展 `generation settings keep modality defaults and stored fields`。覆盖自动超时写入 `null`、手动超时、语音格式和未知格式的保留、空密钥、额外 defaults 与 capabilities、真实保存读回失败、预设与自定义草稿的连接测试。 / Expand the existing test for nullable automatic timeout, manual timeout, known and legacy audio formats, blank keys, extra defaults and capabilities, mismatched readback, and preset and custom draft probes.
- [ ] 添加失败和过期响应断言。新建或改过连接字段的草稿探测省略已存身份，提示输入本次密钥。已有记录原样验证失败后重新读取标记。快速切换后的旧音色列表不能覆盖当前详情，查询失败时仍能手填。 / Check that new or changed connection drafts omit saved identity and prompt for a test key. Reload the badge after a failed probe of the saved connection. A delayed lookup cannot overwrite another detail, and manual voice entry survives lookup failure.
- [ ] 运行 `nsh test interfaces/panel --filter 'generation'`，记录预期失败。 / Record the expected failures.
- [ ] 恢复历史控件和说明。范围使用历史的超时 10–600 秒步长 10、语速 0.25–4.0 步长 0.25、粘贴 1–100 MB、后台 5–300 秒步长 5。已存范围外值可显示并随无关编辑保留。语音输出提供 MP3、Opus、AAC 和 FLAC。根据真实语音适配器在适用时显示派生端点。 / Restore those controls and hints using historical ranges. Existing out-of-range values remain visible and survive unrelated edits. Show the four historical formats and derive the endpoint only where the speech adapter supports it.
- [ ] 复用已知调用，媒体读取有 Retry，写入按字段读回，API 密钥不进入只读数据。未知响应或连接失败保留草稿及错误。默认与删除仍以 Core 确认为准。 / Use existing calls, add media retry, verify changed fields after saving, and keep secrets out of read models. Preserve drafts on uncertain outcomes and use Core receipts for default changes and removal.
- [ ] 运行 `just panel-tsx-test` 和 `cargo test --locked -p alephcore --lib gateway::handlers::generation`，通过后提交详情变更。 / Commit after both checks pass.

## Task 4 · 同机验收、对照测量和 reference 校对 / Verify live behavior, measure, and update reference docs

**文件 / Files**　`docs/reference/FEATURE_LOCATOR.md`、`docs/reference/DESKTOP_SHELL.md`、`docs/superpowers/runs/2026-12-07-nsh-generation-settings-verification.md`。原始日志、截图及测量脚本存工作树 `.superpowers/sdd/2026-12-07-nsh-generation-settings/`。 / Store raw evidence and measurement scripts under the branch's ignored run directory.

- [x] 用 `just panel-tsx-web` 构建两版生产资源。用 `cargo build --locked -p alephcore --bin aleph-server` 和 `just panel-tsx-bundle` 构建现版桌面链路。 / Produce both Web asset bundles, the live Gateway, and the restored desktop bundle.
- [x] 对真实配对 Web V1（1100、390 px）和 Linux Desktop IPC 执行五模态目录、预设、自定义接入、连接成功和失败、设置默认、音色或手填、确认删除、媒体保存重载。用受控 HTTP 服务记录请求验证；检查管理员成功与低权限拒绝。 / Exercise both Web widths and Linux Desktop IPC against a controlled provider and live Gateway. Verify directory, setup, success/failure, default, voices/manual entry, deletion, media reload, and admin/member outcomes.
- [x] 固定 Gateway、夹具和采样边界。每版每宽交替采集至少 12 次共同目录打开和保存用例，记录完成可见时间及 RPC 请求数。报告中位数、P95、样本数、变更范围源码行数和生产包字节数，附原始记录路径。 / Use identical Gateway state and timing markers. Alternate at least 12 samples per version and width. Report median, p95, sample count, RPC counts, scoped SLOC, and package bytes with evidence paths.
- [x] 校对并记录 Generation 的共享 UI、Core 权限和媒体字段语义。运行 `git diff --check`，复核设计覆盖与现有测试，提交验收报告和 reference 更新。 / Update the shared UI, Core authorization, and media semantics in the reference docs. Check whitespace and design coverage before committing the verification report and reference updates.

最终构建、测试和测量见[验收报告](../runs/2026-12-07-nsh-generation-settings-verification.md)。 / See the [verification report](../runs/2026-12-07-nsh-generation-settings-verification.md) for final builds, suites, and measurements.
