# Chat Streaming Motion Implementation Plan / 聊天流式动效实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal / 目标** — Panel 连续上移并渐显新正文，TUI 按显示行平滑跟随同一类实时回复。 / Give Panel continuous upward motion and live text reveal, and pace TUI advances in display rows.

**Architecture / 架构** — Panel 的共享 NSH 列表持有视口控制，活动正文持有可见字素游标。TUI 在 `StreamLines` 与聊天视口之间应用可见行游标。两端都从现有呈现行读取完整正文和终态。 / Keep viewport control in the shared NSH list and a grapheme cursor in the live Panel body. Apply a visible-row cursor between `StreamLines` and the TUI viewport. Read complete text and lifecycle from each surface's existing presentation rows.

**Tech Stack / 技术栈** — NSH 0.7.2 TSX, WebView2, Gateway Web, Rust, Ratatui, Crossterm, PTY.

**Spec / 设计稿** — [Chat streaming reveal and smooth follow](../specs/2026-12-03-chat-streaming-motion-design.md), approved at `41bcc90f35`.

## Global Constraints / 全局约束

- 复用现有 Gateway 消费、聊天行与 Markdown 渲染器。 / Reuse Gateway consumption, transcript rows, and Markdown rendering.
- 覆盖 Windows Local WebView2、Gateway Web、原生 NSH 和标准终端。保持 NSH `List` 虚拟化及历史锚点。 / Cover Windows Local WebView2, Gateway Web, native NSH, and standard terminals. Preserve virtualized list and history anchors.
- 历史、重连、会话切换和翻页即时呈现。工具、审批、失败、取消及下一条消息即时追齐相关正文。成功终态按原时机到达，跟随状态下最多再用 **250 毫秒**显现剩余正文。 / Render history, reconnect, session switches, and pagination immediately. Flush pending prose on tools, approvals, failure, cancellation, and the next message. Publish success at its existing time and cap the live presentation drain at **250 milliseconds**.
- Panel 宿主提供减少动态效果偏好时立即显示和定位。手动上翻始终让用户控制滚动。 / Reveal and position immediately when Panel's host exposes a reduced-motion preference. Manual scrollback owns the viewport in both surfaces.
- Windows Cargo 运行前检查可用 RAM、提交余量与活跃编译进程。按当次压力决定是否继续，用 `--jobs 1` 并监测，Core 与桌面宿主构建串行。 / Check RAM, commit headroom, and active compiler processes before Windows Cargo. Use `--jobs 1`, monitor pressure, and serialize Core and desktop builds.

## Review Focus / 审阅重点

- 同一虚拟行增高、动画产生的滚动回报和用户上翻交错时，视口归属正确。 / Distinguish live-row growth and programmatic callbacks from manual upward input. Task 1.
- 组合音标、跨 chunk emoji、代码块和普通中文在渐显结束后与完整正文一致。 / Preserve combining marks, split emoji, code fences, and Chinese text through final render. Task 2.
- 成功后 250 毫秒内出现工具、换会话或断线，旧正文先追齐或旧视图立即取消。 / Interrupt a successful settle on a tool, session switch, or reconnect without stale display. Tasks 2–4.
- TUI 宽度变化时，显示行与鼠标命中位置一起重算。手动阅读时，后台新行增长保留可见锚点。 / Reflow visible rows together with hit targets and preserve a manually parked anchor during live growth. Task 3.
- 终态先于最终投影行到达时，后到的权威文本去重并即时呈现，渐显不得重启。 / Handle terminal-before-final-projection ordering without duplicate text or replaying the animation. Tasks 2 and 4.

## Task 1 — Verify NSH follow and viewport ownership / 验证 NSH 跟随与视口控制

**Files / 文件** — `interfaces/panel/modules/chat/TranscriptList.tsx`, `interfaces/panel/App.test.tsx`, `qa/nsh_s3_chat/web-chat.cjs`. 读取 `interfaces/panel/.nsh/types/nsh/types.d.ts` 核对 0.7.2 契约。 / Read the generated 0.7.2 declarations for the pinned contract.

**Interfaces / 接口** — Consume `ListRef.scrollToOffset({ offset, animated: false })`, `ScrollEvent.offset/contentSize/size`, `onScrollDragStart`, and `onWheel`. Produce `createTranscriptFollow(writeOffset: (offset: number) => void): TranscriptFollow` in `interfaces/panel/modules/chat/transcriptFollow.ts` if the host probe passes. `TranscriptFollow` exposes `observe(event: ScrollEvent): void`, `interrupt(): void`, `resume(): void`, `frame(nowMs: number): boolean`, `following(): boolean`, and `reset(): void`. `frame` reports whether another animation frame is needed. `observe` measures the target and resolves user moves from measured/programmatic state. The list owns scheduling and cleanup.

- [ ] 复用真实 Chat fixture，向同一条助手正文连续推送多次增高。记录 `offset`、内容高度、已显示行位置、输入事件和滚动命令。依次验证 Windows Local WebView2、Gateway Web 和可用的原生 NSH，尤其检查活动行增高后高度是否回报、能否把 NSH 即时贴底控制交给动画、拖动或上翻是否可识别。 / Use the real Chat fixture to trace repeated growth of one row across production-equivalent hosts. Verify height reporting, transfer of offset ownership, and user drag or upward input.
- [ ] 先加几何回归 `live_growth_does_not_steal_reader_scroll`。同一可见历史段落在滚动放开后继续增高，断言 `abs(afterY - beforeY) <= 1`，实际向上输入所在帧后无动画写入。当跟随时，两次最终位置之间应有至少两个观测到的中间位置。用 `just panel-tsx-test` 跑现有 TSX 检查，并在真实列表上运行几何断言。 / Add the real geometry regression and prove both intermediate positions and detached anchor retention. Current immediate pinning should fail the intermediate-position assertion.
- [ ] 接入 `createTranscriptFollow(writeOffset)`，用帧时间做单调、无回弹的跟随，每帧最多提交一次可见偏移。历史锚定、显式跳底和工具视图定位保留现有列表路径。以写入记录区别动画回报和用户输入。验证无溢出、停止流、跳底、初次打开历史与向上翻页。 / Wire one scroll writer per mode and check small content, idle settle, explicit jump, initial history, and prepend.
- [ ] 重跑几何回归、`just panel-tsx-test` 及真实宿主探测。若固定版本无法可靠交接视口，带观测结果返回框架或宿主范围决策，并继续独立的 TUI 工作。 / Re-run the regression and host probe. A pinned-framework limitation goes back for a scope decision. TUI can proceed independently.
- [ ] 提交 Panel 视口改动。 / Commit the Panel viewport change.

## Task 2 — Pace and reveal Panel text / 实现 Panel 正文节奏与渐显

**Files / 文件** — Create `interfaces/panel/modules/chat/liveTextReveal.ts` and `interfaces/panel/modules/chat/liveTextReveal.test.ts`. Modify `interfaces/panel/modules/Chat.tsx`, `interfaces/panel/modules/chat/TranscriptList.tsx`, `interfaces/panel/modules/chat/MessageBody.tsx`, and `interfaces/panel/App.test.tsx`.

**Interfaces / 接口** — Consume the existing `ChatRow` keyed signals and run-terminal observation in `Chat.tsx`. Pass a keyed presentation phase `"live" | "succeeded" | "immediate"` to the active assistant body. `createLiveTextReveal(): LiveTextReveal` provides `update(text: string, phase: RevealPhase, nowMs: number): void`, `frame(nowMs: number): { text: string; pending: boolean }`, and `reset(): void`. `RevealPhase` is the three-value phase above. `"immediate"` covers history, policy/input interruptions, and terminal events requiring flush. Preserve raw text for authoritative replacements and existing actions. Consume Task 1's following state for visual motion.

- [ ] 在 `liveTextReveal.test.ts` 写时钟可控的回归 `succeededBurstDrainsWithin250ms` 和 `revealKeepsGraphemesAndMarkdownSource`。同一时刻输入尾段和成功事件时，断言 `initial !== complete`、至少一个后续帧增加可见文本，以及 `frame(successAt + 250).text === complete` 和 `pending === false`。用跨 chunk 的中文、组合音标、emoji 和代码围栏，断言游标每步落在完整字素边界，最终正文逐字相等。 / Add deterministic regression assertions and run `nsh test interfaces/panel` to see the failure before implementation.
- [ ] 实现 `createLiveTextReveal()`。以每帧经过的时间计算前缀，给首批文字即时预算，积压越大追齐越快。成功截止时间按首次成功事件计算，后续帧与快照不得重设。遇到非追加替换或迟到最终投影时以权威文本即时收敛。 / Implement time-based prefix reveal with prompt first text, backlog catch-up, and a fixed success deadline. Render non-append corrections and a late terminal projection directly.
- [ ] 在活动助手正文边界接入游标。把渐显限定在实时正文尾部，保持 Markdown 解析、选择、链接和代码块可用。使用 Task 1 验证过的宿主控件与帧反馈，渐变覆层采用当前底色且无输入命中。历史、重连、减少动态效果、工具全文、会话切换和卸载按设计重置或追齐。 / Integrate at the live body boundary. Isolate the visual fade to the tail and preserve Markdown controls and selection. Wire lifecycle and motion preference.
- [ ] 在 `App.test.tsx` 扩充现有聊天流事件用例。断言间隔观察到两段可见前缀，工具插入时先前正文已完整，失败和取消即时追齐。终态后最终投影出现一次。换会话后旧帧不能改新正文。运行 `just panel-tsx-test`，并在真实宿主用中文与代码块复核渐显。 / Verify prefix frames, ordering, immediate interruption, final projection cardinality, and cancellation across sessions.
- [ ] 提交 Panel 正文动效。 / Commit the Panel reveal change.

## Task 3 — Pace TUI display rows / 实现 TUI 显示行推进

**Files / 文件** — Create `interfaces/tui/src/tui/widgets/chat_reveal.rs`. Modify `interfaces/tui/src/tui/widgets/mod.rs`, `interfaces/tui/src/tui/widgets/chat_area.rs` (`LineCache` and `build_visible_lines_anchored`), `interfaces/tui/src/tui/app/mod.rs` (session/scroll reset if needed), and `interfaces/tui/src/tui/mod.rs` (`Action::Tick`). Add deterministic cases alongside `chat_area.rs` tests and the new module's tests.

**Interfaces / 接口** — Consume `TranscriptEntry::AssistantText { id, markdown, streaming }`, `StreamLines::line_count()` and `StreamLines::get(usize)` from `interfaces/tui/src/tui/markdown.rs`, the existing run lifecycle and `AppState::stuck_to_bottom()`. Add `RowReveal::advance(&mut self, entry_id: &str, full_rows: usize, width: u16, phase: RowRevealPhase, now: std::time::Instant) -> usize`, `pending(&self) -> bool`, and `reset(&mut self)`. `RowRevealPhase::{Live, Succeeded, Immediate}`. The returned prefix length feeds both viewport height and line slicing before hit rows are built.

- [ ] 写失败回归 `burst_advances_over_multiple_draws` 和 `finished_burst_converges_within_250_ms`。固定时钟推送八行，普通一帧至少一行且少于八行，下一帧可见行单调增加，成功后第 250 毫秒整段可见。写 `resize_and_manual_scrollback_preserve_viewport_and_hit_rows`，用长中文行检查改宽后的行数与命中位置，手动上翻期间插入新行前后首个可见锚点相同。 / Add deterministic row, resize, and anchor assertions. Run `cargo test --locked --jobs 1 -p aleph-tui --lib tui::widgets::` and confirm the new behavior is absent.
- [ ] 实现 `RowReveal`，跟踪当前正文身份、宽度、显示行进度及完成截止。只消费现有渲染行的连续前缀。追到末行时沿用 `StreamLines` 的可变尾部渲染，宽度变化时按新宽度重新对齐。 / Implement the contiguous display-row budget over current wrapped lines, including reflow and the mutable last row.
- [ ] 在 `build_visible_lines_anchored` 中统一裁剪可见高度、行切片和命中位置，保留现有缓存与滚动锚点。仅活动或成功收尾的正文走预算。手动离开底部时，先用当前顶部可见条目的身份及行内偏移保住阅读位置，再追齐正文。回到末尾展示完整当前正文。工具、审批、失败、取消、切会话、重连使用即时分支。 / Apply the same prefix to layout, slicing, and hit geometry. Preserve cached full text. When detaching, hold the top visible entry and its intra-entry row before flushing.
- [ ] 在现有 50 毫秒 tick 的重绘判定里加入仍有待显现行，确保成功状态已到达后仍会绘制收尾，追齐即停止额外重绘。按 `cargo test --locked --jobs 1 -p aleph-tui --lib tui::` 验证。 / Continue drawing while presentation work is pending and stop the extra redraw on completion.
- [ ] 提交 TUI 动效。 / Commit the TUI change.

## Task 4 — Replay both surfaces / 双端回放验收

**Files / 文件** — `qa/nsh_s3_chat/fixture_provider.py`, `qa/nsh_s3_chat/web-chat.cjs`, the documented native runners, and a focused PTY replay under `qa/browser_live/` if the existing runners cannot capture successive terminal frames. Reuse `qa/browser_live/tui-real-run.mjs` for terminal launch and evidence conventions where applicable.

- [ ] 在隔离 Gateway 中用同一份确定性 fixture 回放初始小块、多行突发、暂停后继续以及紧贴成功事件的最后大片段。加入一个工具事件和一条迟到最终投影的样本。 / Replay the same tiny chunks, burst, pause, burst-plus-success, tool interleave, and late final projection in an isolated Gateway.
- [ ] 按 [Chat QA](../../../qa/nsh_s3_chat/README.md#run--运行) 构建并运行主路径，覆盖 WebView2、Gateway Web 和生产原生 NSH 后端。Windows Local 优先使用现有 `just shell-dev` 路径加载同一隔离 fixture。采集固定输入框、早前段落的中间位置和末端渐显。捕获手动上翻、回到底部、翻页、重连、宽度变化和工具全文定位。 / Capture fixed composer, intermediate positions, tail reveal, and existing navigation through the production host entry points.
- [ ] 用真实 PTY 独立运行 TUI，采集多帧含内容的屏幕，并检查最后一帧的文本与同一份正文完全渲染后的结果一致。检验上翻、恢复跟随及改宽。保留两个界面的回放结果、测试命令和平台限制，明确记录实测覆盖。 / Capture real terminal frames and match final text to the current full-render result. Verify scrollback, resumption, and resize. Record exact coverage and any host constraints.
- [ ] 最后重跑 `just panel-tsx-test`、`cargo test --locked --jobs 1 -p aleph-tui --lib tui::` 和 `git diff --check <base>...HEAD`。对照设计逐项整理结果并提交回放资产。 / Run both focused suites, check the branch diff, and commit the playback verification changes.
