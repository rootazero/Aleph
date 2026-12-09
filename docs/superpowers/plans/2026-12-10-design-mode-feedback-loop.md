# Design Mode Feedback Loop Implementation Plan / Design Mode 反馈闭环实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. The user’s execution protocol limits subagents to independent deliverables, specialist review, and isolated evidence. / 使用对应实施技能。委派遵循用户指定的并行、专家和上下文隔离条件。

**目标 / Goal** — 在现有平台接通原型预览、元素反馈、复查与离线交付，并报告可复跑的行为、时延和代码规模。 / Complete preview, element feedback, review, and offline delivery on existing platforms, with repeatable behavioral, latency, and source-size evidence.

**架构 / Architecture** — Core 对会话和预览授权作判定。已有本地 Desktop IPC 方法提供可用性和恢复所需的状态，Panel 维护临时选区与草稿。Browser Provider 保持老帧与实际像素的对应关系，交付仍经 Canvas、共享布局器和 `artifact_publish`。 / Core authorizes the conversation and preview. The existing local Desktop IPC method reports availability and recovery state, and Panel owns transient selection and draft interactions. Browser Provider preserves frame-to-pixel integrity; delivery uses Canvas, shared layout, and `artifact_publish`.

**技术栈 / Tech Stack** — Rust, Tokio, CDP, NSH TSX, Chromium, Protocol v1 Desktop IPC.

**设计 / Spec** — [Design Mode 反馈与交付闭环](../specs/2026-12-10-design-mode-feedback-loop-design.md).

## 全局约束 / Global Constraints

- 仅在 `.worktrees/design-mode-refactor` 和其隔离的任务分支提交。 / Commit only in `.worktrees/design-mode-refactor` and isolated task branches.
- Core 持有唯一授权。复用 `browser.design_preview`、正常聊天发送和发布能力。 / Keep authorization in Core. Reuse `browser.design_preview`, normal chat submission, and the publication capability.
- Linux 运行真实 Chromium、NSH 和 Core 分段验证。macOS 实机具备条件时验证受管全链。 / Use real Chromium, NSH, and Core segments on Linux. Exercise the managed loop on a suitable native macOS host.
- 审计基线 `111621e178fb9a337a76b14d85a045c7d763e8db`。同一工作树内独立 NSH 测试串行运行。 / Audit baseline `111621e178fb9a337a76b14d85a045c7d763e8db`. Run separate NSH test invocations serially within each worktree.

## 审阅重点 / Review Focus

| 输入 / Input | 断言所在任务 / Owning check |
| --- | --- |
| 默认配置同时缺运行时和平台启动能力 / Default configuration combines both limitations | 1 检查独立状态字段和提示优先级。 / Assert independent fields and status precedence. |
| 刷新到 `Pending`、资源消失或会话切换 / Refresh finds a pending or vanished resource, or changes conversation | 1 检查没有旧画面、确认前没有新授权、孤立 viewer 关闭。 / Assert cleared pixels, explicit consent, and orphan closure. |
| 仅元素描述和普通附件分别发送 / Details-only and ordinary file-only drafts | 2 检查正常、排队和重复操作的现有准入语义。 / Assert ordinary, queue, and duplicate submission admission. |
| 视觉上改变但 DOM 未变化 / Painted pixels change without a DOM revision | 3 做真实像素变化对照并要求旧帧拒绝。 / Change pixels in the real fixture and reject the stale frame. |
| 内容刚发布却下载了不同字节 / A fresh publication downloads different bytes | 4 核对发布、下载 SHA-256，以及离线渲染的文件。 / Bind publication and downloaded bytes to the offline browser check. |

### Task 1: 接通并恢复原型预览 / Connect and recover the prototype preview

文件 / Files — `src/gateway/server/{design_preview.rs,browser_live_runtime.rs,mod.rs}`, `interfaces/panel/modules/chat/DesignPreview.tsx`, `interfaces/panel/App.test.tsx`.

接口 / Interfaces — `DesignPreviewOperation::List` 返回 / returns `{ resources, managed_launch_supported, runtime_available }`. `Frame` 保留会话与 viewer 所有权拒绝，现有 `-32033` 表示已授权的画面不可用，可依据当前资源状态重新打开。 / `Frame` retains session and viewer ownership denial. Existing `-32033` signals an unavailable authorized frame and can lead to reopening against current resource state.

- [ ] 为默认启动注册和已有运行时的分派写回归。通过 Desktop IPC 以当前会话所有者调用列表，断言默认配置返回 `runtime_available: false` 和空资源，另核对所有权、远端传输及工具会话拒绝。 / Add a dispatch regression for default and installed runtime. Assert list values for an owned desktop session and continued denial for unauthorized sessions, remote transports, and tool sessions.
- [ ] 在定向 NSH 用例中模拟 `Safe` viewer 失效、资源退回 `Pending`、资源移除、切换会话与浏览器错误。断言一次刷新至多一次 `Open`，只在确认后打开 `Pending`，页面离开时关闭晚到的 viewer。 / Add targeted NSH assertions for an expired `Safe` viewer, `Pending`, resource removal, conversation changes, and other errors. Check the one-open bound, explicit consent, and orphan closure.
- [ ] 跑新用例确认旧代码因目标行为缺失而失败。 / Run the regressions on the old behavior and confirm the expected failure.
- [ ] 通过现有 `GatewayServer::register_browser_viewer_handlers(&mut self)` 安装 Design handler，由已安装的 `RouteBackend::Provider` 和 `SessionStore` 注入真实预览。原安装函数移除重复入口。Panel 刷新以资源 ID 和 viewer 所有权为准，匹配 `RpcError` 的状态完成单次恢复。 / Install the Design handler through the existing registration with the installed provider and session store. Remove the second installation path. Reconcile resource ID and viewer ownership in Panel. Use typed `RpcError` recovery once per refresh.
- [ ] 跑 `cargo test --locked -p alephcore --lib design_preview` 和 `nsh test interfaces/panel/App.test.tsx --filter 'Chat Design' -j 1`。检查授权与清理断言过关后提交。 / Run the targeted Core and NSH tests and commit after ownership and cleanup assertions pass.

### Task 2: 发送已选元素 / Send selected elements

文件 / Files — `interfaces/panel/modules/Chat.tsx`, `interfaces/panel/modules/chat/draftAttachments.ts`, `interfaces/panel/App.test.tsx`.

接口 / Interfaces — 一份 `DraftFile[]` 快照生成带定位的正文与 `DraftPayload[]`。保留 `{ name, mime_type, data }` 和会话发送契约。 / One `DraftFile[]` snapshot produces locator-aware text and `DraftPayload[]`. Keep the attachment and chat API shapes.

- [ ] 扩展 `Chat Design captures stay in the originating draft and send through image attachments`，断言无评语图片、有评语、明确保留仅定位、移除最后选区、普通附件、预览切换后的回答。正常路径只发送一次，空普通草稿无新 RPC，排队沿用现有附件行为。 / Extend the existing NSH test for images without comments, commented feedback, details-only confirmation, removal, ordinary files, and late responses. Assert one submit, no empty regular RPC, and current queue behavior.
- [ ] 跑 Design NSH 定向，确认无评语断言在旧实现失败。 / Run targeted Design tests and confirm that the uncommented case fails on the old implementation.
- [ ] 调整 `sendMessageInternal(...)`，以快照生成的有效文本判断发送。按钮和按键沿同一草稿语义。`draftAttachments.ts` 对同一快照序列化描述和编码附件，保持 JPEG 名称关联、重试和未参与发送的草稿。 / Gate on the effective message in `sendMessageInternal(...)`. Align button and keyboard behavior. Serialize the details and encode files from the same snapshot, preserving JPEG names and draft recovery.
- [ ] 跑 NSH Design 与发送、排队、附件既有用例并提交。 / Run Design and existing send, queue, and attachment tests, then commit.

### Task 3: 测量并缩短点选 / Measure and shorten selection

文件 / Files — `crates/aleph-browser-provider/src/browser/live/selection.rs`，以及工作树 `target/design-mode-audit/` 证据。 / Provider selection and worktree evidence.

接口 / Interfaces — 保持 `freeze_selection`、`capture_selection` 与 `CaptureScreenshot` 的现有协议。 / Keep existing freeze, capture, and screenshot protocol shapes.

- [ ] 冻结测量方法，使用同一浏览器、编译档位、分辨率和夹具。以至少五对基线与候选交替测量，记录截图、CDP 与图像耗时、成功率和字节。预先记录七个生产文件总计 7,485 行，含现有内联测试。 / Fix the browser, build profile, viewport and fixture. Alternate at least five baseline/candidate pairs and record screenshot, CDP, image processing, success, and bytes. The seven production files total 7,485 lines including existing inline tests.
- [ ] 将真实浏览器测试扩大到 DOM 静止时像素变化和旧画面拒绝。保留原位移、滚动、缩放和导航的拒绝断言。 / Extend the real browser test to paint-only changes and stale rejection while retaining movement, scroll, zoom, and navigation cases.
- [ ] 在截图两侧分别试验类型化读数，合并修订、视窗和命中查询。保留文档代际、坐标边界、原像素摘要、输出字节和同一冻结 JPEG 裁剪语义。 / Try one typed read on each side of the screenshot for revision, viewport, and hit. Preserve generation, bounds, pixel digest, output limits, and frozen-JPEG cropping.
- [ ] 运行 `cargo test --locked -p aleph-browser-provider --lib` 和真实 Chromium 夹具。核对前后成品，若实测支持则移除冗余路径并提交。 / Run the provider suite and real fixture. Check output parity and commit the measured improvement and obsolete-path removal if supported.

### Task 4: 回放交付、文档与提交 / Replay delivery, refresh references, and commit

文件 / Files — 现有 Core `artifact_publish` 与 Canvas 测试入口、`interfaces/panel/modules/chat/ConversationFiles.tsx`、`docs/reference/{DESIGN_WORKFLOW,FEATURE_LOCATOR,SUBSYSTEM_ROUTING}.md` 和双语验证记录。 / Existing publish and Canvas tests, Conversation Files, reference docs, and a bilingual verification report.

接口 / Interfaces — 原生会话文件复用 `aleph.downloadArtifact`；验证从 Core 发布到会话文件下载，复用受限的 `artifacts.read_text` 作只读对照。 / Native Conversation Files uses `aleph.downloadArtifact`. Replay Core publication through the conversation download path and use bounded `artifacts.read_text` as a read-back check.

- [ ] 用真实 Core 与脚本化模型回放点选反馈，断言定位、文件名和 JPEG 都到达模型，脚本发布有效流程图。检查 `artifact_publish` 的无效输入拒绝并比较目录。 / Replay selection feedback through real Core with a scripted model, asserting locator, filename, and JPEG receipt. Publish a valid diagram and verify invalid input leaves the directory unchanged.
- [ ] 下载实际会话产物，核对 SHA-256 并在离线 Chromium 打开。确认图与标签可见，报告浏览器网络与脚本观测。复跑 Canvas 修订与 Markdown 交付。 / Download the actual conversation artifact, match SHA-256, and open it offline. Check visible diagram and labels, record network and script observations, and replay Canvas revision and Markdown delivery.
- [ ] 检查可用 macOS 环境并在具备受管启动条件时运行全链。记录 Linux 分段和 macOS 实机各自覆盖。 / Check native macOS availability and run the full loop where managed launch is available. Record Linux segment and macOS coverage independently.
- [ ] 更新三处参考文档和双语回执，对照固定生产文件范围、行为和性能实测，记录仍存在的平台和性能差距。 / Refresh the three references and bilingual evidence with fixed scope, behavioral and performance data, and remaining platform and performance gaps.
- [ ] 跑 `just panel-tsx-test`、相关 Core 与 Provider 套件、`git diff --check`，独立审阅后提交并核对分支与工作树。 / Run the full Panel test entry point, related Core and Provider suites, and `git diff --check`. Obtain independent review, commit, and verify the branch and worktree.
