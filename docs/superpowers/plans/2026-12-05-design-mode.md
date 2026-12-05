# Aleph Design Session Mode Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal** — Ship Design as a fourth session mode and complete the path from selecting a prototype element to publishing a reviewed deliverable. / 新增第四个会话模式 Design，打通原型点选、反馈、复查与交付。

**Architecture** — Reuse Core session ownership, turn admission, companion preview resources, conversation attachments and the artifact store. NSH and TUI project these contracts. The Browser Provider performs bounded browser I/O. / 复用 Core 的会话归属、开轮接纳、伴侣预览资源、会话附件和产物存储。NSH 与 TUI 投影契约，Browser Provider 执行有界浏览器 I/O。

**Tech Stack** — Rust, serde, Tokio, CDP, NSH TSX, Aleph Gateway RPC, Python QA. / 沿用仓库现有技术栈。

**Spec** — [Design Mode design / Design 模式设计](../specs/2026-12-05-design-mode-design.md), approved 2026-12-05. / 已批准。

## Global Constraints / 全局约束

- Baseline `605a0d10ddadc0988b54b089ea7d4488549dbac4`. Integrate in `D:/Workspace/Aleph-design-mode` on `feat/design-mode`. Isolate concurrent writers in separate worktrees. / 以该提交为基线，集成与提交走隔离分支，并行写入者使用独立工作树。
- Keep `work` as the default. Preserve existing mode IDs, tool presentation, authorization, settings payloads and extension dispatch outside the four reserved Panel/TUI aliases. / 保留 Work 默认值、旧模式 ID、工具呈现、授权、设置载荷和四个保留别名之外的扩展分派。
- Keep Rust Core authoritative for session ownership and authorization. Use the Capability contract for discoverable operations and the shared NSH Panel for complex UI. The capture UI is first released in native NSH chat. / Core 管理归属与授权。可发现操作走 Capability 契约，复杂界面走共享 NSH Panel。点选首发于原生 NSH 聊天。
- Reuse existing QA fixtures and targeted regression tests. Keep code comments in English and documentation bilingual. / 复用现有 QA fixture 和针对性回归验证，代码注释使用英文，文档双语。

## Review Focus / 审阅重点

| Failure mode / 场景 | Owning regression / 归属验证 |
| --- | --- |
| Typing `/design` with an attached file or trailing text / 命令已有附件或正文 | Task 1 preserves the draft and makes zero model requests. / 保留草稿，模型请求为零。 |
| A mode write races the claim for a queued turn / 模式写入与排队轮次接纳竞态 | Task 1 proves both orderings and the in-turn tool exception. / 覆盖两种顺序及轮内工具例外。 |
| A selection resolves after a draft switch or after the screen pans / 结果回来前切换会话，或画面已滚动 | Task 2 binds the result to its original draft and displayed frame. / 结果绑定原草稿和源画面。 |
| A bearer holding a frames-only grant or a caller in another session submits a capture / 只有画面授权，或会话不匹配 | Task 2 proves denial before provider dispatch. / 在调用 Provider 前拒绝。 |
| A Unicode label contains active markup, or the diagram exceeds a layout bound / Unicode 标签含主动标记，或图表超限 | Task 3 preserves accepted Unicode, escapes renderer text, and proves zero artifact writes for invalid diagrams. / 保留合法 Unicode，验证渲染转义和非法图无落盘。 |

## Task 0 — Capture the baseline / 固定基线

**Files / 文件** — Reuse `qa/browser_managed/qa_rpc.py`, `qa/nsh_desktop_browser.py`, and `interfaces/panel/App.test.tsx`. Keep run logs under the ignored `target/design-mode-baseline/`. Record results in the feature reference during integration. / 复用已有驱动，日志放入忽略目录，集成时记录正式结果。

- [ ] Record `git rev-parse HEAD`, engine and toolchain versions, provider configuration, fixture input, and full invocation for each run. Use the approved baseline commit for before runs. / 在基线提交记录工具版本、配置、输入和命令。
- [ ] Run `just panel-tsx-test` or its three constituent commands. Record suites, failures and duration. Run `cargo test -p aleph-tui --lib tui::slash::tests` and `cargo test -p shared-ui-logic --lib transcript::mermaid::tests` on the same baseline. / 记录共享 Panel、TUI 解析和图表布局的现有结果。
- [ ] Use a local owned Gateway and an instrumented deterministic model endpoint. On a persisted fixture session, alternate `/mode`-equivalent `sessions.patch` writes for `chat` and `code`, then call `chat.history` and check the override. Measure from before write through confirmed history, 10 warmups and 100 measured samples per build. Save raw durations, median and nearest-rank p95. Retain original and rebuilt binary provenance. / 固定会话与假模型，计时从设置写入到历史读回，保存原始值。
- [ ] Time one scripted user journey with the same prototype fixture in both builds. Record starting from the visible prototype through confirmation of equivalent element description and screenshot in the next model turn. On baseline use the existing screenshot attachment and manually supplied element description if that path produces the same inputs. Record interaction count and elapsed time independently, and mark the comparison unavailable if the inputs or confirmation differ. / 针对同一原型计时至模型确认收到等价反馈，分别记录交互次数和耗时，记录无法同口径的情形。
- [ ] Capture existing mode tool-schema bytes and provider request counts with identical fixture inputs. Count production line changes over the union of changed production paths using Git, and separately report test and documentation deltas. For new workflows mark baseline availability explicitly. / 同输入采集旧模式 schema 字节数、模型请求次数和生产代码差异。新增能力的前值标明可用性。

## Task 1 — One mode catalog and three entry points / 统一模式目录及三种入口

**Files / 文件** — `src/config/types/policies/session_mode.rs`, `src/gateway/handlers/config.rs`, `src/gateway/handlers/commands.rs`, `shared/protocol/src/commands.rs`, `src/gateway/handlers/session/db_handlers/modify.rs`, `src/gateway/execution_engine/{gate,session_run_registry,turn_mode}.rs`, `src/builtin_tools/sessions/set_mode_tool.rs`, `interfaces/panel/modules/{Chat.tsx,chat/ChatCommands.tsx,chat/ChatSessionOptions.tsx}`, `interfaces/tui/src/tui/{slash,commands}.rs`. Extend the TUI's current send and session snapshot paths in `interfaces/tui/src/tui/`. Verify in existing Rust tests and `interfaces/panel/App.test.tsx`.

**Interfaces / 接口** — `SessionMode::ALL`, `SessionMode::{id,from_id}`, `builtin_modes()`, and the existing `config.get_tool_permissions` projection. Add a typed optional `mode_action` to top-level command nodes, with `Set { id: String }` and `Configure` serialized as tagged actions. Reuse `sessions.patch` with `metadata.session_mode` set to a stable string or JSON `null`, `chat.send.mode` for a draft override, and the existing session-update event for refresh. / 模式枚举提供唯一顺序和 ID，命令节点带类型化动作，存量写入、草稿发送和更新协议继续使用。

- [ ] Pin the failing contracts. `builtin_modes_cover_every_variant` includes Design. `design_mode_keeps_design_tools_resident` checks `canvas`, `browser_companion`, `browser_screenshot`, `artifact_publish`, relevant editing tools, deliberate deferral, and `tool_search`. `mode_commands_reserve_exact_aliases` checks one each of `chat`, `work`, `code`, `design`, `mode`, including when a registered tool has the same alias. `mode_write_matches_turn_claim_order` checks a confirmed write before claim, busy/no write after claim, and a normal in-turn tool write affecting the following turn. / 先固定目录、工具呈现、别名冲突和接纳时序。
- [ ] Run the focused Core cases and record which assertions establish the controls. / 运行定向 Core 测试并记录失败原因。
- [ ] Add Design and derive IDs, projection, and alias nodes from the same ordered mode values. Limit alias reservation to Panel/TUI and retain other clients' tool command view. Keep Design workflow tools resident only after existing admission filters. Use the existing model prompt seam to guide brief, prototype, review and publication. Preserve old tool partitions and explicit tool-collapse escape hatches. / 单源派生，沿用提示词入口引导简报、原型、复查和交付，并保留授权与旧模式工具呈现。
- [ ] Share the existing owned mode write and update event. Hold per-session async coordination through the mode store write and take that same coordination briefly through the production run claim. Keep the existing runtime active set authoritative and leave the in-turn tool on its explicit next-turn path. Return a stable busy error only after ownership is established. / 协调模式写入与开轮接纳，保留运行中模型工具的下一轮语义。
- [ ] In Panel, drive command recognition from advertised action descriptors, with `/mode` help from the Core catalog. Reuse `selectSessionOption` for picker and commands. In TUI, intercept these advertised actions before remote slash dispatch, fold help and writes into the existing mode knob, read back the confirmed session value, and send the draft override on the first ordinary turn. Both clients refresh the selected session after its scoped update. / Panel 与 TUI 共用已发布动作，接入草稿、写入与更新读回。
- [ ] Verify `mode_commands_preserve_draft_and_never_send_to_model` with attachments, extra arguments, bare help, resets, first send, reconnect, scoped update and a failed RPC. Run targeted Core and TUI tests and `nsh test interfaces/panel/App.test.tsx --filter mode`. Replay the normal Desktop and TUI entry points against the owned Core. / 验证草稿、首次发送、重连、权限错误和真实入口。
- [ ] Commit the mode slice after the tests pass. / 通过后提交模式切片。

## Task 2 — Select an element and attach feedback / 点选元素并带附件反馈

**Files / 文件** — `shared/protocol/src/browser_live.rs`, `crates/aleph-browser-provider-ipc/src/viewer.rs`, `src/browser/live/{issuer,provider_previews,resource}.rs`, `src/gateway/{handlers/browser_viewer,server/browser_provider_viewer}.rs`, `src/capability/browser_source.rs`, `crates/aleph-browser-provider/src/browser/live/`, `crates/aleph-browser-provider/src/browser/cdp_backend/screenshot.rs`, `interfaces/panel/src/viewer.rs`, `interfaces/panel/modules/Chat.tsx`, `interfaces/panel/modules/chat/draftAttachments.ts`. Add `interfaces/panel/modules/chat/DesignPreview.tsx` for chat-specific interaction, sharing the existing viewer model and native viewer I/O. / 点选组件复用现有 viewer transport，持久状态继续走既有会话路径。

**Interfaces / 接口** — Add `ViewerPermission::CaptureElement`; reuse an independent `Frames` grant and the existing `DesignCompanion` resource kind. `CaptureElementRequest { resource_id: String, frame: ViewerFrameRef, x: f64, y: f64 }`, `ViewerFrameRef { connection_epoch: u64, stream_epoch: u64, seq: u64 }`; derive target and document epoch server-side from the displayed frame route. `CaptureElementResult { locator: String, page_url: String, bounds: CssRect, screenshot: CaptureScreenshot }`, with a CSS pixel rectangle `CssRect { x: f64, y: f64, width: f64, height: f64 }` and explicit image and unavailable cases. Reuse the current image attachment payload and its shared limit of 10 files and 512 KiB per Panel message. / 请求携带画面身份和坐标，Core 从受控资源解析目标，结果作为同一草稿的反馈与图片，沿用附件上限。

- [ ] Add `capture_requires_matching_owned_design_resource` and `capture_refuses_stale_frame_before_provider_dispatch`. Assert ordinary frame grants, wrong session/resource, closed and revoked routes, nonfinite or out-of-bounds points are refused. `capture_stages_only_into_originating_draft` simulates switching conversations during an outstanding capture. / 固定归属、授权、版本、坐标和草稿竞态。
- [ ] Run the new checks against the initial state and identify their expected failures. / 核对失败确实覆盖缺失行为。
- [ ] Advertise capture through `browser.runtime` and reuse viewer issuer admission and managed resource identity. Bind each capture to the authenticated conversation writer, viewer instance and resource generation. Carry only a bounded frame lookup for the connection. Recheck a revoked binding before returning data and keep `HumanInput` and `Navigate` independent. / 在既有 Capability、issuer 和资源路由上实现独立选取权限及撤销检查。
- [ ] Extend the typed Provider operation. Use the target's existing document/navigation guard and same CSS viewport for hit-test and crop, with an isolated world and bounded locator and screenshot bytes. Check freshness across hit-test and screenshot, including changes within the same document. Use explicit unavailable results for supported text-only fallback. / 同一目标和画面做 DOM 命中与裁剪，限制返回值，覆盖同文档布局变动。
- [ ] Wire native chat to the current session's selectable companion resource and reuse the existing viewer frame decoder. Map pointer coordinates from the drawn frame, including letterboxing and scaling. Stage the image as a removable draft attachment and bind its element context to the same draft. Leave the ordinary browser workspace and standalone viewer on their existing paths. / 复用解码和附件路径，按实际画面坐标点选并绑定当前草稿。
- [ ] Run focused `aleph-protocol` and Browser Provider suites plus NSH attachment tests. Replay a controlled fixture with scroll, zoom, navigation, same-document layout shift, a separate session, provider closure and revocation. On a valid click assert expected locator, visible crop and next-turn image. Edit that fixture and verify the updated preview. / 验证真实 DOM、截图、下一轮附件和修改后预览。
- [ ] Commit the element feedback slice after the tests pass. / 通过后提交选取切片。

## Task 3 — Publish a validated offline diagram / 发布已校验的离线图表

**Files / 文件** — `shared/ui_logic/src/transcript/mermaid.rs`, `src/export/{document,mod}.rs`, `src/builtin_tools/artifact_publish.rs`, `interfaces/panel/modules/chat/ConversationFiles.tsx` for verification. / 复用共享布局、导出模板和产物下载。

**Interfaces / 接口** — `ArtifactPublishArgs` accepts a serde-default `diagram: Option<String>`. Validate with `layout_flowchart(source: &str) -> Result<FlowchartScene, FlowchartFallback>`, then pass a validated `FlowchartScene` to the document renderer. Keep the existing no-diagram renderer entry point and output compatible. / 显式图表输入经校验后才进入渲染，存量 Markdown 调用保持兼容。

- [ ] Cover `invalid_diagram_is_rejected_before_artifact_commit` and `validated_diagram_is_escaped_and_offline`. Assert cycles, active markup and external references in the source, unsupported syntax, and size caps fail before artifact registration. Use a valid Unicode flowchart for the publication path and a synthetic scene with markup-like label text to check renderer escaping. / 验证循环、主动标记、外链、非法语法与超限均不落盘，分别验证合法 Unicode 图和渲染转义。
- [ ] Run the focused tests and confirm the new behavior is missing on baseline. / 运行定向测试并核对基线结果。
- [ ] Render the shared scene into the existing HTML export using its self-contained layout assets and escaped text. Convert shared fallback cases to actionable tool errors. Leave the legacy Markdown rendering path and artifact metadata unchanged for omitted diagrams. / 将布局结果写入自包含 HTML，复用产物元数据和 Markdown 路径。
- [ ] Run the shared layout, artifact publisher and export tests. Publish and download a flowchart through the existing artifact path, then open the HTML offline. Publish an ordinary Markdown artifact and verify the same behavior as baseline. / 运行真实发布、下载、离线打开和旧交付回归。
- [ ] Commit the publication slice after the tests pass. / 通过后提交图表切片。

## Task 4 — Integrate, measure and align references / 集成、复测与文档对齐

**Files / 文件** — `docs/reference/FEATURE_LOCATOR.md`, `docs/reference/MODE_SYSTEM.md`, `docs/reference/BROWSER_PROVIDER.md`, `docs/reference/BROWSER_LIVE_VIEWER.md`, and verified current NSH canvas and artifact references. / 对齐功能定位和关联现役文档。

- [ ] Integrate tested slices into `feat/design-mode`. Resolve duplicate definitions at their source, verify the combined branch with scoped Rust and NSH checks, and run the replay exactly as recorded in Task 0. / 合并后从源头消除重复并同口径复跑。
- [ ] Record raw evidence location, sample size, p50, p95, provider calls, schema bytes, production line count and test counts. Label rejected or unavailable baseline cases. Prioritize permanent fixes in the user's requested order and rerun the affected checks. / 给出实际前后值、不可比项目和验证缺陷的永久修复。
- [ ] Correct the mode, TUI, browser viewer, canvas and artifact locator sections, including retired paths in those sections. Verify links, changed-file formatting, and working tree state. / 校正受影响定位与过时路径，核对链接、格式和工作树。
- [ ] Obtain independent whole-branch review, fix actionable findings, and commit bilingual reference updates. Verify the isolated branch's final HEAD and status. / 独立审阅并修正，提交双语参考文档并核对分支。

Execution follows the user's supervised delegation policy. Start with the Core and client mode contract while an isolated writer implements the publication slice. Keep contract work, source investigation, and final verification in view in the parent session. Use GPT Sol or Kimi Pro for cross-module judgment and review, cheaper task-matched models for focused implementation and documentation, and only Flash if using DeepSeek. / 按用户的监督式分工执行。主会话推进模式契约，可由独立工作树完成图表交付。跨模块判断和审阅用 GPT Sol 或 Kimi Pro，机械编辑和文档使用匹配的低成本模型，DeepSeek 仅用 Flash。
