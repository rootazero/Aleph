# 设计工作流 / Design workflow

## 开始与交付 / Start and deliver

1. 在 NSH Panel 的模式选择器选择 **Design**，或在 Panel、TUI 输入 `/design`。完成设计需求、限制和验收标准的确认。 / Choose **Design** in the NSH Panel mode picker, or enter `/design` in Panel or TUI. Agree on the design brief, constraints, and acceptance criteria. [会话模式 / Session modes](MODE_SYSTEM.md)
2. 由 `browser_companion` 启动受管预览后，在原生桌面 NSH Chat 的右工作区打开当前会话的 **原型预览**。按界面提示确认预览可以共享，打开画面并点选元素。截图进入当前草稿，可以先预览或移除。发送时，元素定位与边界随反馈文本提交，JPEG 随现有图片附件提交。 / In the native NSH Chat workspace, open the conversation’s **Prototype preview** after `browser_companion` starts a managed preview. Confirm that the preview is safe to share, open the frame, and select an element. The draft lets you inspect or remove the crop. Sending includes the locator and bounds with your feedback and the JPEG through the image attachment path. [Preview](../../interfaces/panel/modules/chat/DesignPreview.tsx) · [Draft attachments](../../interfaces/panel/modules/chat/draftAttachments.ts)
3. 复用 Chat 和 Canvas 评审及修改。画布更新继续使用已有版本冲突检查。最终文件通过 `artifact_publish` 发布，用户在会话文件中下载。流程图传入可选 `diagram`，接受共享布局器支持的 Mermaid flowchart 子集。生成的 HTML 含内联 SVG，可离线打开。 / Review and edit through Chat and Canvas, with the existing canvas revision checks. Publish through `artifact_publish` and download from Conversation Files. The optional `diagram` argument accepts the flowchart subset supported by the shared Mermaid layout engine. The HTML uses inline SVG for offline viewing. [Canvas](CANVAS.md) · [Publisher](../../src/builtin_tools/artifact_publish.rs) · [Conversation Files](../../interfaces/panel/modules/chat/ConversationFiles.tsx)

## 预览权限与过期处理 / Preview permissions and stale state

- 启用受管预览需要有效的 `[gateway] browser_viewer_origin` 和支持 `Managed` 启动的 Sandbox Provider。当前平台能力表在 macOS 启用 `Managed`，Windows 和 Linux 仍可通过 Design 模式使用 Chat、Canvas、附件与产物。预览先处于 `Pending`，用户按当前资源版本确认后变为 `Safe`。会话和资源均通过 Rust Core 授权。`CaptureElement` 通过同账户 Desktop IPC 发放，与画面观看、输入和导航分别授权。 / Managed previews require a valid `[gateway] browser_viewer_origin` and a Sandbox Provider with `Managed` launch. The current platform capability table enables `Managed` on macOS. Design mode on Windows and Linux supports Chat, Canvas, attachments, and artifacts. The initial `Pending` resource becomes `Safe` after a user decision on its current revision. Rust Core authorizes the conversation and resource. Same-account Desktop IPC grants `CaptureElement` independently of viewing frames, input, and navigation. [Browser viewer](BROWSER_LIVE_VIEWER.md) · [Core handler](../../src/gateway/server/design_preview.rs) · [Sandbox capabilities](../../crates/aleph-sandbox-provider-ipc/src/lib.rs)
- Provider 校验冻结帧身份、视口、文档代际、布局和画面，随后从已显示图像裁剪。页面变化后点击 **刷新预览** 再选。截图不可用时，可以保留元素描述或重新点选。切换会话或编辑草稿期间返回的旧截图不会写入该草稿。 / The provider checks the frozen frame identity, viewport, document epoch, layout, and pixels, then crops the displayed image. Use **Refresh preview** after the page changes. When the screenshot is unavailable, choose whether to keep the element details or select again. A capture that completes after a conversation or draft edit cannot enter that draft. [Provider selection](../../crates/aleph-browser-provider/src/browser/live/selection.rs)
- Web Panel 和 TUI 支持 Design 模式、反馈及现有产物入口。点选控件位于原生桌面 NSH Chat。 / Web Panel and TUI support Design mode, feedback, and their existing artifact surfaces. The element picker is in native desktop NSH Chat. [Browser provider](BROWSER_PROVIDER.md)

## 验证入口 / Verification entry points

- Core 模式、授权及 Provider 测试分别位于 `session_mode.rs`、`browser_live.rs` 和 `browser/live/selection.rs`。Chromium fixture 使用隔离实例与本地页面来检查裁剪与旧布局拒绝。 / Core mode, grant, and Provider tests live with their implementations. The Chromium fixture uses an isolated browser and local page to check cropping and stale layouts. [Mode catalog](../../src/config/types/policies/session_mode.rs) · [Preview protocol](../../shared/protocol/src/browser_live.rs) · [Chromium fixture test](../../crates/aleph-browser-provider/src/browser/live/selection.rs)
- 模式入口、报告与离线 HTML 的验收步骤见实施计划。 / The implementation plan records the acceptance steps for mode entry points, reporting, and offline HTML. [Plan](../superpowers/plans/2026-12-05-design-mode.md)

### Windows 验证记录 / Windows verification record

基线为 `605a0d10ddadc0988b54b089ea7d4488549dbac4`。构建使用 Rust 1.99.1 和 NSH 0.8.0，浏览器夹具使用 Chromium 158.0.8127.108。模式切换通过本机 WebSocket 在同一持久会话依次写入 `chat`、`work`、`code`，并以 `chat.history` 读回确认。每个构建预热 10 次，采样 100 次，记录中位数和最近秩 p95。模型请求由本地脚本化端点计数，工具 schema 按实际请求中的 `tools` 字段紧凑 UTF-8 序列化计字节。 / The baseline was `605a0d10ddadc0988b54b089ea7d4488549dbac4`. The builds used Rust 1.99.1 and NSH 0.8.0. The browser fixture used Chromium 158.0.8127.108. The local WebSocket replay cycled `chat`, `work`, and `code` on one persisted session and verified each write through `chat.history`. Each build ran 10 warmups and 100 measured samples. Reported latency uses the median and nearest-rank p95. The local scripted model endpoint counted requests, and schema size is the compact UTF-8 size of the actual request's `tools` field.

| 校验 / Check | 基线 / Baseline | Design 分支 / Design branch |
| --- | --- | --- |
| 会话模式与直接别名数 / Session modes and direct aliases | 3 / 0 | 4 / 4 |
| 模式写入并读回，p50 / p95 / Mode write and confirmed readback | 13.47 / 20.48 ms | 13.73 / 22.12 ms |
| TUI 斜杠解析 / TUI slash parsing | 20 passed | 20 passed |
| Web Host 测试 / Web host tests | 50 passed | 50 passed |
| NSH Panel 完整套件 / Full NSH Panel suite | 240 passed, 1 Nebula timeout | 243 passed |
| Browser Provider 完整套件 / Full Browser Provider suite | — | 939 passed, 5 ignored |
| 模式切换触发的模型请求 / Model requests across 110 mode switches | 0 | 0 |
| Chat 工具 schema / Chat tool schemas | 105,648 bytes / 96 schemas | 105,880 bytes / 96 schemas |
| Work 工具 schema / Work tool schemas | 183,887 bytes / 162 schemas | 184,119 bytes / 162 schemas |
| Code 工具 schema / Code tool schemas | 160,878 bytes / 151 schemas | 161,110 bytes / 151 schemas |
| Design 工具 schema / Design tool schemas | — | 180,682 bytes / 151 schemas |
| 受影响生产路径行数，含内联测试 / Lines in changed production paths, including inline tests | 37,257 | 39,546 |
| 独立测试文件行数 / Lines in standalone test files | 8,484 | 8,701 |
| 参考文档行数 / Lines in reference documents | 7,834 | 7,874 |
| 真实 Chromium 冻结与点选 / Real Chromium freeze and pick | 无对应入口 / Unavailable | 单次 / One sample, 356.94 ms, `160×80` crop, 2,149 JPEG bytes |
| 带图反馈至可读流程图产物 / Image feedback to readable flowchart artifact | 无结构化流程图参数 / No structured diagram argument | 单次 / One sample, 681.86 ms, 830 JPEG bytes, 9,599 HTML bytes |

顺序回放的两份原始样本、模型请求计数和二进制 SHA-256 保存在验证工作树的 `target/design-mode-check/rpc-before-paired.json` 与 `target/design-mode-check/rpc-after-paired.json`。上述延迟描述本机这组样本。候选回放使用同一套模式 RPC 和产物实现，二进制早于后续的预览几何调整与平台提示。 / The verification worktree retains raw samples, model-request counts, and binary SHA-256s in `target/design-mode-check/rpc-before-paired.json` and `target/design-mode-check/rpc-after-paired.json`. The latency values describe this local run. The candidate binary exercises the same mode RPC and artifact implementation and predates the later preview geometry and platform messaging changes.

带图反馈回放向真实 Core 提交测试 JPEG 和定位描述，本地脚本化模型收到原始 JPEG 字节，通过 `artifact_publish` 发布后在 `artifacts.read_text` 读回 HTML。离线 Chromium 加载该 HTML，确认一个内联 SVG，零脚本。原始记录位于验证工作树的 `target/design-mode-check/publication-replay.json` 与 `target/design-mode-check/publication-offline-core.json`。 / The image-feedback replay submitted a fixture JPEG and locator to real Core. The local scripted model received the original JPEG bytes, and `artifacts.read_text` returned the HTML published through `artifact_publish`. Offline Chromium loaded it with one inline SVG and zero scripts. Raw records are in `target/design-mode-check/publication-replay.json` and `target/design-mode-check/publication-offline-core.json`.

Chromium 夹具还验证了布局变化、滚动、缩放和导航后拒绝旧画面。点选计时涵盖已有目标上的冻结和首次点选。Windows 回放分别验证了真实浏览器点选、Panel 草稿及 Core RPC。当前 Sandbox Provider 的平台限制使 Windows 无法实测从启动受管原型到模型收到等价反馈的整条路径。 / The Chromium fixture also verified rejection of the old frame after layout changes, scrolling, zoom, and navigation. The timing covers freezing and first selection on an existing target. The Windows runs independently verified browser selection, the Panel draft, and Core RPC. The Sandbox Provider’s platform support limits the managed-launch-to-model replay on Windows. [Chromium fixture test](../../crates/aleph-browser-provider/src/browser/live/selection.rs)
