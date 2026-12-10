# Design Mode 反馈与交付闭环 / Design Mode feedback and delivery loop

## 目标与范围 / Intent and scope

用户已选择优先完善现有平台的设计工作流。原生 NSH Chat 中，用户点选当前会话原型中的元素，核对描述和截图，添加可选的评论并发送。修改后，在同一会话刷新原型并复查。成品从会话文件下载，交付的流程图可以离线阅读。

The approved scope prioritizes the existing platform workflow. In native NSH Chat, the user selects an element in the conversation’s prototype, reviews its details and crop, optionally adds a comment, and sends the feedback. After an edit, the user refreshes the same conversation’s preview and reviews the result. They download the deliverable from Conversation Files and can read the published flowchart offline.

本轮范围包含原型预览、草稿与消息发送、现有交付接口、相关错误恢复和可复跑验证。Linux Sandbox Managed、将点选扩展到 Web/TUI、新图表语法和新的设计系统目录属于独立项目。现有手工文件和 Canvas 反馈继续使用现有接口。代码和文档均在 `.worktrees/design-mode-refactor` 的 `refactor/design-mode` 分支提交。

This pass covers the preview, draft and message submission, existing delivery interfaces, recovery, and repeatable verification. Linux Sandbox Managed support, Web/TUI picking, new diagram syntax, and a design-system catalog are separate projects. File and Canvas feedback retain their existing interfaces. Commit code and documentation on `refactor/design-mode` in `.worktrees/design-mode-refactor`.

## 方案与依据 / Approaches and rationale

| 方案 / Approach | 取舍 / Trade-off |
| --- | --- |
| 完善现有闭环，本轮所选 / Complete the existing loop, selected | 直接修复用户反馈路径，复用会话、浏览器、Canvas 和产物边界。Linux 可分段验证，完整受管启动在支持的平台验证。 / Repairs the workflow through the existing conversation, browser, Canvas, and artifact boundaries. Linux exercises the component paths; a supported platform exercises managed launch. |
| 同时补齐 Linux 受管启动 / Add Linux managed launch in the same pass | 同机可验证启动至发布，但需再设计 Sandbox 进程生命周期与平台执行契约，并扩大原生安全验收。 / Allows same-machine replay from launch to publish and expands the work to Sandbox process lifecycle, platform execution contracts, and native security verification. |

| 参考 / Reference | 映射到 Aleph / Mapping to Aleph |
| --- | --- |
| [Orca](https://github.com/stablyai/orca/blob/31eff247fa0717f8f86cafa87a225897c509b366/docs/site/content/docs/browser/design-mode.mdx#L14) | 让元素描述和裁剪图作为一条可核对的反馈送入当前会话。 / Send element details and crop as one reviewable feedback item in the active conversation. |
| [Open Design](https://github.com/nexu-io/open-design/blob/556ccc524a803e5d914883d888ee7e15c46b42ce/apps/daemon/src/artifacts/successful-run-deliverable-finalization.ts#L35) | 沿用 Core 现有的发布前校验，以实际下载的成品验收。 / Use Core’s existing validation before publication and check the actual download. |
| [Open Lovable](https://github.com/firecrawl/open-lovable/blob/806b8072f28afea11fa2b028cac1449eff74c511/app/generation/page.tsx#L810) | 应用编辑后复查同一会话预览。 / Review the conversation’s same preview after applying edits. |
| [Cowart](https://github.com/zhongerxin/Cowart/blob/38bdafeff47374ddbc11b12bddbc4f1f4cf14587/mcp/lib/canvas-storage.mjs#L798) | 草稿选取与 Canvas 文档修订各有生命周期。沿既有 Canvas 接口验证陈旧修订拒绝。 / Give draft selection and Canvas revisions their existing independent lifetimes. Verify stale-revision rejection at the existing Canvas boundary. |
| [Archify](https://github.com/tt-a1i/archify/blob/11b0d6031853bdae89eed57e7979aabbf0034097/archify/bin/finalize.mjs#L722) | 用 SHA-256 将发布文件、下载和无网络浏览器证据绑定到相同字节。 / Tie the publication, download, and offline browser evidence to the same bytes by SHA-256. |

上表来自固定提交的源码审计。参考应用的运行表现未测。 / The comparison comes from pinned sources. Reference applications were not benchmarked.

## 行为与职责 / Behavior and ownership

1. **预览可用性 / Preview availability.** Core 在现有本地桌面 Design Preview 列表响应中独立报告运行时是否就绪与平台是否支持受管启动。具备当前会话写权限的用户能区分运行时不可用、平台不支持受管启动，以及运行时已就绪但会话无预览。其他主体继续由 Core 拒绝。无预览资源且两项限制同时成立时，Panel 先说明平台不支持启动，同时保留 Core 响应中的运行时状态供诊断。平台支持启动时，优先报告运行时不可用。已有资源按其实际状态展示。沿现有 Browser Capability 与 provider 执行操作，预览工作区和通用原生工作区的可用性分别计算。 / The existing local desktop Design Preview list reports runtime readiness and managed-launch support as independent facts. A user with write access to the conversation can distinguish an unavailable runtime, unsupported managed launch, and an available runtime with no preview. Core still rejects unauthorized callers. With no resources and both limitations present, the Panel shows the platform limitation and the Core response retains runtime readiness for diagnosis. On supported platforms, the Panel surfaces runtime unavailability first. Existing resources display their actual state. Operations continue through the existing Browser Capability and provider. The generic native workspace retains its own availability.
2. **刷新与复查 / Refresh and review.** 刷新开始即撤下旧像素，保留选中的资源 ID 以便查询新状态。原 viewer 仍有效时更新其画面。viewer 失效且同一资源仍为 `Safe` 时，走已有 `Open` 获取新授权，单次刷新最多重新打开一次。资源变为 `Pending` 时显示确认入口，由用户明确确认。资源消失或权限丢失时清空选择。其它失败原位反馈，切换会话或组件关闭时丢弃旧响应并关闭孤立 viewer。Core 对每次打开、冻结和点选继续判定会话、授权、资源与代际。 / Clear stale pixels when refresh starts and retain the selected resource ID for reconciliation. Refresh the existing viewer when it is current. On viewer expiry with the same `Safe` resource, call the existing `Open` path for a fresh grant, at most once per refresh. A `Pending` resource requires explicit confirmation. Clear the selection if the resource disappears or access is lost. Surface other failures in place. Discard late results and close orphaned viewers on session change or unmount. Keep Core checks for the session, grant, resource, and generation on every open, freeze, and pick.
3. **草稿与发送 / Draft and send.** 已点选元素的结构化描述自身可作为待发内容。继续由现有聊天发送将描述转成消息文字，并按文件名关联其 JPEG。用户可删掉某个元素，或在截图不可用时明确保留仅含描述的反馈。有评语和无评语共用一次附件快照，用来生成正文、编码附件和判断发送资格。正常、排队与强制插入继续使用各自现有的运行准入；普通无正文文件的语义沿用原规则。覆盖保存草稿、失败重试、重复提交与异步切换的现有约束。 / The structured details of a selected element count as sendable content. Existing chat submission serializes the details into the message and references the JPEG by filename. Users may remove an element or explicitly retain details when a crop is unavailable. Generate the message, encode attachments, and determine sendability from one snapshot whether or not there is a comment. Ordinary sends, queueing, and force insertion keep their current admission rules, including the existing handling of ordinary files without prose. Respect existing draft recovery, retry, deduplication, and async switching behavior.
4. **发布 / Publication.** 复用 Canvas 修订、共享 Mermaid flowchart 校验与 `artifact_publish`。用真实 Core 提交一条含元素定位和 JPEG 的反馈，脚本化模型读取附件并发布有效流程图，从实际会话文件路径下载文件。核对字节哈希并在断网 Chromium 中验收渲染。使用无效图验证发布前拒绝和目录无新增文件。 / Reuse Canvas revisions, shared Mermaid flowchart validation, and `artifact_publish`. Send feedback with element details and a JPEG through real Core. A scripted model receives the attachment and publishes a valid flowchart. Download via the actual conversation-files path, compare byte hashes, and verify rendering in offline Chromium. Check that an invalid flowchart is rejected before publication and creates no artifact.
5. **点选性能 / Selection performance.** 在现有隔离脚本上下文中分段测量 CDP、图像处理与校验。优先验证把截图两侧的视窗、命中与修订观测分别合并为一次类型化读取可否减少往返。保留前后观测、画面和像素匹配、上下文与资源失效检查、原 JPEG 裁剪和产物上限。根据采样结果选择可证明的优化，替代路径确认后同步清理冗余 helper。 / Measure CDP, image work, and validation in the existing isolated context. First test whether a single typed read of viewport, hit, and revision on each side of the screenshot reduces round trips. Retain before/after observations, frame and pixel matching, context and resource invalidation, cropping of the frozen JPEG, and output limits. Keep changes supported by measurements and remove superseded helpers when the replacement is verified.

原型预览中保留现有控制和消息布局。用户从预览的「刷新」看到新画面或确认提示，从草稿看到元素卡片和现有「发送」动作。Rust Core 拥有状态和授权。现有 Capability、Provider、共享 Panel 分别负责可调用操作、浏览器 I/O 和交互。

Keep the existing preview controls and message layout. Refresh shows a fresh frame or the existing confirmation affordance. The draft shows the element card and its existing Send action. Rust Core owns state and authorization. The existing Capability, provider, and shared Panel handle callable operations, browser I/O, and interaction respectively.

## 验收与测量 / Verification and measurement

当前基线来自 `111621e178fb9a337a76b14d85a045c7d763e8db`。NSH 定向测试通过 2/2。Chromium `158.0.8127.18` 的真实点选夹具通过 1/1，包含位移、滚动、缩放和导航后的陈旧画面拒绝。未优化构建一次冻结和点选为 2.222 秒，视窗 `785×457`，JPEG 2,336 字节。这个单点仅作为正确性回执。复跑记录放在工作树的 `target/design-mode-audit/baseline/`。

The baseline is `111621e178fb9a337a76b14d85a045c7d763e8db`. Both targeted NSH tests passed. The real pick fixture passed in Chromium `158.0.8127.18`, including stale rejection after movement, scroll, zoom, and navigation. The unoptimized build took 2.222 seconds for one freeze-and-pick at `785×457`, returning a 2,336-byte JPEG. This single sample is a correctness receipt. Logs live under `target/design-mode-audit/baseline/` in the worktree.

| 场景 / Scenario | 通过条件 / Passing result |
| --- | --- |
| 预览入口 / Preview entry | 用真实 Core Desktop IPC 核对默认配置及有效运行时；未经授权的会话及连接被拒绝。 / Check the default configuration and an installed runtime through real Core Desktop IPC, with unauthorized sessions and transports denied. |
| 预览恢复 / Preview recovery | 验证导航、授权过期、跨会话、资源关闭、退出组件和过期画面；验证可恢复场景得到新授权与新帧，确认前无法点选。 / Exercise navigation, grant expiry, session isolation, closed resources, unmount, and stale frames. Verify new grants and frames where recovery applies, and prevent picking before confirmation. |
| 反馈提交 / Feedback submission | NSH 验证图片和仅描述两条无评语路径，移除与带评语路径，现有聊天发送约束，以及晚到响应与重试。真实 Core 验证一次模型接收。 / Exercise uncommented image and details-only feedback, removal, comments, existing chat submission rules, stale replies, and retries in NSH. Verify model receipt through real Core. |
| 交付 / Delivery | 验证发布和下载的同一 SHA-256，离线打开自包含 HTML，确认图形可见，以及非法流程图拒绝。复查 Canvas 乐观修订和原有 Markdown 产物。 / Match the publication and download SHA-256, open the standalone HTML offline, verify a visible diagram and rejection of invalid input. Check Canvas revision handling and existing Markdown delivery. |
| 性能与大小 / Performance and size | 使用相同夹具、Chromium、编译档位、分辨率及数据量。发布优化构建按基线与候选交替采样，至少五对，每条记录包含成功率、p50、p95、耗时分段、CDP 请求数和字节。预先固定生产文件统计范围，报告净行数、移除位置及基线先天缺口。公开列出距离 100 倍和代码减半目标的差距。 / Hold the fixture, Chromium, build profile, resolution, and payload constant. Alternate release baseline and candidate for at least five pairs and record success rate, p50, p95, stage times, CDP calls, and bytes. Fix the source-count scope before editing and report net lines, removal locations, and baseline gaps. Report the measured gap against the 100× and half-code goals. |
| 平台证据 / Platform evidence | Linux 测真实 Chromium 点选、NSH 和 Core 分段。macOS 实机具备受管启动条件时，实跑启动、选取、反馈、复查、下载全链，独立列出环境与回执；如没有可用环境，清楚标明该平台验收缺口。 / Exercise real Chromium selection, NSH, and Core segments on Linux. Where a suitable native macOS environment is available, replay managed launch, pick, send, review, and download and record its own environment and receipt. State macOS verification gaps explicitly if the environment is unavailable. |

按行为选择最低成本的持久修复，用类型约束和可复跑回归优先。实施结束后更新 [功能定位](../../reference/FEATURE_LOCATOR.md)、[设计工作流](../../reference/DESIGN_WORKFLOW.md) 和 [子系统路由](../../reference/SUBSYSTEM_ROUTING.md)，保留已有平台历史数据的版本与样本说明。

Prefer the smallest durable fix, then enforce it through types and repeatable regression checks. Refresh the [feature locator](../../reference/FEATURE_LOCATOR.md), [design workflow](../../reference/DESIGN_WORKFLOW.md), and [subsystem routing](../../reference/SUBSYSTEM_ROUTING.md) after implementation, retaining provenance for historical platform measurements.
