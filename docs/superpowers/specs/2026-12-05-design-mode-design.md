# Aleph Design 会话模式 / Aleph Design Session Mode

## 用户目标 / User outcome

Design 与 Chat、Work、Code 并列。用户从聊天选择器或 Panel、TUI 的 `/design` 进入，在同一会话中整理设计简报、打开原型、点选待改元素、带截图提交反馈、复查并交付产物。四个模式都可通过直接斜杠命令进入。首版保留共享 NSH 聊天布局，复用画布、受控浏览器和会话产物。

Design sits beside Chat, Work, and Code. Users enter it from the chat picker or with `/design` in Panel and TUI. A single conversation carries the brief, prototype, element selection, screenshot feedback, review, and published result. All four modes have direct slash commands. The first release uses the shared NSH chat layout, canvas, managed browser, and session artifacts.

## 方案选择 / Approaches

| 方案 / Approach | 取舍 / Trade-off |
| --- | --- |
| 模式入口优先 / Entry points first | 改动集中在会话模式和切换入口。选取、复查和交付仍需用户自行衔接。 Changes center on mode management. Users still connect selection, review, and publication themselves. |
| **完整设计工作流 / Complete design workflow** | 用户已选择。复用现有编辑与交付界面，补齐点选回传和图表校验，覆盖一条真实工作流。 Selected by the user. Reuse the editing and delivery surfaces, then add element capture and diagram validation to complete a real workflow. |
| 独立设计工作台 / Dedicated design workbench | 常驻的设计对象列表和制品界面便于处理多个对象，需要额外的跨会话状态和导航。 A persistent object list and artifact surface help manage multiple objects at the cost of additional cross-session state and navigation. |

| 参考 / Reference | 源码证据与复用决定 / Evidence and reuse |
| --- | --- |
| orca `31eff247fa0` | 点选后按视口矩形截取画面，标注保留目标、评论与图片引用。沿用选取后确认的交互。 Capture the selected viewport region and keep the target, comment, and image references with the annotation. Reuse the selection and confirmation flow. [Capture](https://github.com/stablyai/orca/blob/31eff247fa0/src/renderer/src/components/browser-pane/annotate/useGrabMode.ts#L137) |
| open-design `556ccc524a` | 简报和预览有各自入口，静态预览限制可执行内容。让会话和画布承载简报，运行中的原型交给现有受控预览。 Briefs and previews have dedicated entry points, and preview rendering restricts active content. Use chat and canvas for the brief and the managed browser for a running prototype. [Renderer](https://github.com/nexu-io/open-design/blob/556ccc524a/apps/daemon/src/live-artifacts/render.ts#L24) |
| Open Lovable `69bd93ba` | 官方源码显示生成代码应用到沙箱，再展示预览。复用 Aleph companion 的进程监督与浏览器交接。 The upstream generation page applies changes in a sandbox and previews the result. Reuse Aleph's companion process supervision and browser handoff. [Generation](https://github.com/firecrawl/open-lovable/blob/69bd93ba/app/generation/page.tsx) |
| Cowart `38bdafe` | 保存比较预期修订，冲突返回实际修订。沿用 CanvasStore 的修订、幂等和同步。 Saves check the expected revision and return the current revision on conflict. Reuse CanvasStore's revisions, idempotency, and synchronization. [Storage](https://github.com/zhongerxin/Cowart/blob/38bdafe/mcp/lib/canvas-storage.mjs#L844) |
| archify `11b0d603` | 校验结构、渲染并暂存 HTML，再发布。将校验放在 Aleph 产物发布前。 Validate structure, render and stage HTML, then publish. Put validation before artifact publication in Aleph. [Render and publish](https://github.com/tt-a1i/archify/blob/11b0d603/archify/renderers/shared/cli.mjs#L255) |

## 模式契约 / Mode contract

- Core 的 `SessionMode` 提供稳定 ID、可发现选项、切换命令和模式工具呈现规则。Panel 选择器读取 `config.get_tool_permissions`，命令发现沿用 `commands.list`。模式仍通过现有会话元数据、会话更新和 turn resolver 生效。`work` 继续作为配置默认值，已保存的 `chat`、`work`、`code` 保持兼容。 [Mode rules](../../reference/MODE_SYSTEM.md) · [Core mode](../../../src/config/types/policies/session_mode.rs) · [Mode resolver](../../../src/gateway/execution_engine/turn_mode.rs)
- Core's `SessionMode` supplies stable IDs, discoverable choices, switching commands, and tool presentation rules. The Panel picker reads `config.get_tool_permissions` and command discovery uses `commands.list`. Reuse session metadata, session updates, and turn resolution. Preserve `work` as the config default and the saved `chat`, `work`, and `code` IDs.
- Panel 和 TUI 支持 `/chat`、`/work`、`/code`、`/design`、`/mode <id>` 和 `/mode default`。裸 `/mode` 显示当前值和可选模式。切换复用会话设置的所有权校验、持久化与更新广播，成功后于下一轮生效。命令不调用模型。选择器与斜杠写入沿用用户侧忙碌语义，Core 用会话运行接纳协调该写入与开轮，运行中返回忙碌。客户端原位显示帮助、已保存的模式和失败原因。 [Panel picker](../../../interfaces/panel/modules/chat/ChatSessionOptions.tsx) · [TUI slash parser](../../../interfaces/tui/src/tui/slash.rs) · [Core command discovery](../../../src/gateway/handlers/commands.rs) · [Session run registry](../../../src/gateway/execution_engine/session_run_registry.rs)
- Panel and TUI support `/chat`, `/work`, `/code`, `/design`, `/mode <id>`, and `/mode default`. Bare `/mode` shows the current value and available choices. Switching uses the existing session settings ownership checks, persistence, and update broadcast. It affects the next model turn and makes no provider call. Core coordinates picker and slash writes with turn admission and reports busy while a turn is running. Clients show help, the confirmed mode, and failures in place.
- 新会话首次发送前，选择器和斜杠模式命令更新同一个草稿设置，由首条普通消息携带。恢复继承值时清除覆盖。模式命令有多余参数、正文或附件时给出用法并保留草稿。普通命令及用户扩展继续经过现有可见性和分派流程。四个直接别名由模式目录登记，由 Core 定义冲突优先级。
- Before the first message, the picker and mode commands update the same draft setting, which accompanies the first ordinary message. Resetting clears the override. Reject extra arguments, message content, or attachments on a mode command with usage feedback, preserving the draft. Existing commands and extensions retain their visibility and dispatch rules. The mode catalog registers the four direct aliases and Core sets their collision priority.
- Design 在受许可的工具中优先呈现画布、浏览器原型与截图、相关文件编辑、产物发布。其余工具按已有渐进发现机制提供。模式与执行档位、审批、沙箱、浏览器控制权及会话所有权分别判定。轮内工具 `session_set_mode` 继续按用户显式请求保存下一轮模式，共用 ID 校验、持久化与更新广播。当前轮使用接纳时解析的模式。 [Session mode tool](../../../src/builtin_tools/sessions/set_mode_tool.rs)
- Design gives existing authorized canvas, prototype browser, screenshot, file-editing, and artifact tools priority. Other tools remain discoverable using existing progressive disclosure. Execution tier, approvals, sandboxing, browser control, and ownership keep their existing gates. During a turn, `session_set_mode` may save the next mode at the user's explicit request, using the same ID validation, persistence, and update broadcast. The current turn uses the mode resolved at admission.

## 浏览器选取与交付 / Browser selection and delivery

用户路径为 `切换到 Design → 在聊天打开原型 → 点选元素 → 在草稿核对元素和截图 → 发出反馈 → 复查原型 → 发布交付文件`。首版选取位置和授权范围是待确认的设计选择。

The user can `switch to Design → open the prototype in chat → select an element → review the element and image in the draft → send feedback → review the prototype → publish the deliverable`. The first release's picker placement and permission scope are design choices for approval.

1. 在原生 NSH 聊天中，用户打开当前 Design 会话的 `browser_companion` 预览。共享 Panel 在聊天内接入已绑定到该会话的受控预览帧。Core 为具有该会话写权限、且获准访问该受控目标的主体授予作用域独立的只读选取能力。现有 `Frames` grant 继续只用于看画面，人工输入和页面控制继续走现有授权。独立查看窗口和桌面操作员标签页沿用各自的资源和权限。Web Panel 与 TUI 共享模式入口、反馈会话及已有工具。TUI 在现有启动条件满足时可打开查看器。 [Companion](../../../src/builtin_tools/browser_tools/companion/mod.rs) · [Panel viewer](../../../interfaces/panel/modules/BrowserViewer.tsx) · [Viewer permissions](../../../shared/protocol/src/browser_live.rs) · [Desktop browser workspace](../../reference/BROWSER_PROVIDER.md)
   The user opens the current Design session's `browser_companion` preview in native NSH chat. The shared Panel shows the conversation-bound managed frames inside chat. Core grants a separately scoped read-only picker permission to principals who can write to that conversation and access that target. Existing `Frames` grants keep their viewing scope, and human input and page control use their existing grants. The standalone viewer and Desktop operator tabs keep their resource and permission boundaries. Web Panel and TUI share mode entry points, the feedback conversation, and existing tools. TUI can open the viewer when its existing launch conditions are met.
2. 点选请求携带受控预览资源、已显示画面标识和画面坐标。Core 用连接身份校验会话写权限、选取授权、资源绑定和代际，浏览器提供方在同一文档上定位元素并生成有界截图。选取手势只提交坐标。元素定位、范围和截图作为一个结果进入发起请求的草稿，用户可追加评论、移除或发送。页面导航、目标关闭、权限撤销、超限或画面过期返回明确原因。异步结果凭草稿身份归属，陈旧结果不得绑定到其它草稿。截图失败时可明确选择保留元素描述，或重新点选。 [Core controls](../../../src/browser/live/control.rs) · [Managed preview routing](../../../src/browser/live/provider_previews.rs) · [Chat draft](../../../interfaces/panel/modules/Chat.tsx)
   A pick carries the managed preview resource, displayed frame identity, and coordinates in that frame. Core verifies conversation write access, the capture grant, resource binding, and generation against the connection identity. The provider resolves the element and captures a bounded image in the same document. The selection gesture only submits coordinates. The locator, bounds, and screenshot enter the originating draft as one result for review, removal, or send. Navigation, closure, revocation, bounds violations, and stale frames return visible reasons. The draft identity binds asynchronous results. If an image fails, the user can explicitly keep the element description or select again.
3. 反馈通过正常会话发送和既有附件路径交给模型。模型在已授权工作区修改并复查同一原型，用户用浏览器或画布比较结果。Canvas 继续复用当前的选取、资源、修订和更新事件。 [Canvas store](../../../src/canvas/store.rs) · [Canvas editor](../../../interfaces/panel/modules/chat/CanvasEditor.tsx)
   Feedback reaches the model through the normal conversation and attachment path. The model makes authorized workspace edits and checks the same prototype. Users inspect the result in the browser or canvas. Canvas retains its existing selections, assets, revision checks, and events.
4. 首版可验证图表聚焦共享 Mermaid 渲染已有的 flowchart 子集。使用同一解析与布局逻辑做校验，失败返回具体诊断。将渲染结果置入现有独立 HTML 导出并通过 `artifact_publish` 路径交付。有效文件可离线打开，外部资源、非法图结构和不支持的图语法有可测的处理。其它图表类型留作后续扩展。 [Flowchart layout](../../../shared/ui_logic/src/transcript/mermaid.rs) · [Export](../../../src/export/document.rs) · [Publish](../../../src/builtin_tools/artifact_publish.rs)
   The first verifiable diagrams use the existing shared Mermaid flowchart subset. Reuse its parser and layout for validation and return actionable errors. Put the rendered result in the existing standalone HTML export and deliver it through `artifact_publish`. The published file opens offline and tests cover external references, invalid structure, and unsupported syntax. Additional diagram types can follow.

Core owns state and authorization. Capability declarations expose externally callable operations and support discovery and failure handling. The browser provider adapts browser I/O. NSH Panel and TUI adapt user interaction. The builder chooses the smallest new contract that can express browser capture and reuses an existing publishing contract wherever its types fit. Builds and commits take place in `feat/design-mode` at `D:/Workspace/Aleph-design-mode`.

Core 管理状态与授权。对外可调用的操作走 Capability 声明、发现和错误回传。浏览器提供方适配浏览器 I/O，NSH Panel 和 TUI 适配交互。实施时为浏览器捕获选择最小可用契约，发布优先复用现有类型。构建和提交在 `D:/Workspace/Aleph-design-mode` 的 `feat/design-mode` 分支内进行。

## 验收与测量 / Acceptance and measurement

| 可复跑场景 / Replayable scenario | 通过条件 / Passing result |
| --- | --- |
| 会话模式 / Session modes | 验证 Panel 选择器、Panel 命令和 TUI 命令读取同一目录，并覆盖四模式、重置、首次发送、重连、重开、跨客户端更新与并行会话隔离。验证命令零模型调用、开轮竞态、运行中的用户切换返回忙碌，以及轮内工具仅影响下一轮。比较三个已有模式的 schema 和授权语义。 Verify the shared catalog, four modes, resets, first send, reconnect, reopen, cross-client updates, session isolation, and zero provider calls. Exercise the turn-admission race, busy user writes, and in-turn tool writes that only affect the following turn. Compare the existing modes' schemas and authorization behavior. |
| 元素反馈 / Element feedback | 在本地浏览器 fixture 中选中指定元素，核对 DOM 定位、截图区域和附件在下一轮可见，随后修改并重新打开预览。覆盖缩放、滚动、目标关闭、同文档布局变动、导航、权限撤销、跨会话请求、仅看画面授权、切换草稿、过期画面与失败重试。 In a local fixture, verify the DOM target, screenshot region, attachment visibility in the next turn, edit, and refreshed preview. Cover zoom, scroll, target closure, same-document layout changes, navigation, revocation, cross-session requests, frames-only grants, draft changes, stale frames, and retry. |
| 图表交付 / Diagram delivery | 有效 flowchart 发布后离线打开，无需网络即可读图。无效或不支持的结构不产生已发布产物。现有 Markdown 产物与 Canvas 修订冲突继续通过。 A valid flowchart opens offline. Invalid or unsupported structure creates no published artifact. Existing Markdown delivery and canvas revision conflicts keep passing. |
| 回归落地 / Regression prevention | 优先用合法类型和单一状态入口消灭问题，其次用检查或可复跑的行为测试捕捉。文档记录仍需操作员理解的行为。 Prefer types and common state transitions, then automated checks or repeatable behavior tests. Document operator-facing behavior that needs explanation. |
| 实测对照 / Measured comparison | 基线固定为 `605a0d10dd`。同平台、构建类型和 fixture 测切换确认到权威回读的 p50/p95、确认的模型调用次数、工具 schema 字节数、等价现有工作流的耗时，以及改变范围内的生产代码行数。实测结果记录样本数、波动和环境。新增路径的基线栏写明旧版缺少等价入口。 Compare against `605a0d10dd` on the same platform, build profile, and fixture. Report p50/p95 from switch to authoritative readback, provider calls, tool schema bytes, timings for equivalent workflows, and production LOC in the changed scope. Include sample count, spread, and environment. Identify new paths with no equivalent baseline. |

连线与验证通过后，清理合并后的重复模式定义和分派，校对 `FEATURE_LOCATOR.md` 的模式、TUI、浏览器、白板与产物条目，并更新对应的双语 reference。性能提升 100 倍与生产代码减半作为优化方向，报告采用同口径的实测结果。

After wiring and verification, remove redundant mode definitions and dispatch, correct the mode, TUI, browser, canvas, and artifact entries in `FEATURE_LOCATOR.md`, and update the matching bilingual references. A 100× performance improvement and a 50% reduction in production code guide the optimization work. The report records comparable measurements.
