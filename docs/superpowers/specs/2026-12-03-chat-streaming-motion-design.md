# Chat 流式文字渐显与平滑跟随 / Chat streaming reveal and smooth follow

## 目标 / Intent

参考用户提供的 `流式输出平滑滚动.mp4`。生成时，新正文在输入框上方逐渐显现，已显示的内容随正文增高连续上移。输入框保持固定。历史可随时手动浏览。用户已选择双实现，Panel 追求参考视频的连续位移和渐显，TUI 在标准终端里按显示行平滑推进。

Use the supplied clip as the motion reference. New assistant text appears progressively above the fixed composer while the existing transcript moves upward as the reply grows. The reader can browse history at any time. The agreed scope covers continuous movement and reveal in Panel and paced display-row advancement in TUI.

## 方案与取舍 / Approaches

- **Panel 加 TUI（已选） / Panel plus TUI (selected)**。Panel 用帧时间控制位置和渐显，TUI 给逐行显示设节奏。两端各自验证，终端仍能看出整行边界。 / Panel tracks position and reveal by frame time. TUI paces whole display rows. Each surface needs independent verification, and terminal row boundaries remain visible.
- **只做 Panel / Panel only**。可以集中验证视频效果，终端仍按同一批数据即时刷新。 / Concentrates verification on the reference effect and leaves TUI at its current burst-driven cadence.

Panel 内部选用共享 NSH `List`，沿用虚拟化和历史锚点。直接调用 `scrollToEnd({ animated: true })` 适合单次跳转。流式场景的目标每次布局后都可能移动，所以连续跟随需要在多次增高中保持同一段运动。共享列表的代价是要在 WebView2、Gateway Web 和原生 NSH 上分别证明输入事件、布局回报和滚动写入能组成闭环。

Keep the shared NSH `List`, including virtualization and history anchoring. One-shot scrolling can animate an explicit jump. Streaming needs one motion that retargets across successive layouts. This choice requires validating input, layout reporting, and scroll commands in WebView2, Gateway Web, and native NSH.

## 范围与约束 / Scope and constraints

目标是呈现层的流式动效。Core 继续持有内容、事件顺序和完成状态。两端沿用各自现有的 Gateway 消费和 Markdown 呈现，动画只决定当前可见的进度。历史快照、重连恢复、会话切换和翻页使用即时呈现。普通工具卡、审批、交互控件与错误状态按原时机可见。范围限于聊天主列表里的实时助手正文及其引起的视口跟随。

Presentation owns the visible progress. Core retains message text, event order, and completion state. Each surface keeps its current Gateway consumption and Markdown renderer. History, reconnect recovery, session changes, and pagination show their content immediately. Tool cards, approvals, interactive controls, and errors retain their existing time of appearance. The motion applies to live assistant prose in the main chat transcript and movement caused by that prose.

## Panel

### 中文

1. 在共享 `TranscriptList` 中控制视口跟随，在 `MessageBody` 边界提交已显现的 Markdown 前缀。跟随期间用基于帧时间、无回弹的阻尼追踪最新测得的底部位置。保留 NSH 虚拟列表及首屏、向上翻页和工具全文定位的锚点。第一项实现验证要确认原生贴底能否在动画期间交出控制，以及活动行增高时是否及时得到新目标。验证通过后再实现正式视口控制，避免 NSH 贴底和动画同时写入位置。
2. 只为实时正文维护可见游标。首批文字尽快出现，短暂缓冲把网络突发变成连续的出字，积压增大时加快。沿字素边界推进，覆盖中文、组合音标和 emoji。末尾在活动区域渐显，已定稿文字保持正常对比度。验过各宿主后选用可用的 NSH 过渡样式。0.7.2 类型明示某些原生后端缺少 `maskImage`，因此宿主可使用适合当前底色的渐变覆层。渐显层不截获点击、选择或滚动，也不覆盖历史区或输入框。
3. 用户主动离开底部时，当帧停止写入自动滚动位置。向下回到底部或点击现有的 **Jump to bottom** 后恢复跟随。使用现有近底阈值，区分用户输入、程序滚动和内容增高。打开全文工具视图、切换会话、重载历史或卸载时，取消待执行的动画。遇到工具卡、审批、失败或取消时，让相关正文立即追齐已收到的内容，保持现有呈现顺序。成功完成时按共同收尾规则处理。宿主提供减少动态效果偏好时，正文和跟随即时更新。

### English

1. Control viewport following in the shared `TranscriptList` and feed the revealed Markdown prefix into `MessageBody`. Track the measured bottom with a time-based, damped trajectory without overshoot. Keep existing list virtualization and anchors for initial load, pagination, and tool detail navigation. First verify that built-in pinning can yield during animated follow and that live-row growth promptly reports a fresh target. Keep a single writer for the scroll offset during each mode.
2. Keep a visible cursor only for live prose. Show initial text promptly, smooth brief delivery bursts, and catch up faster as the backlog grows. Advance at grapheme boundaries, including Chinese text, combining marks, and emoji. Fade the newest part of the live tail while mature text stays full contrast. Choose an NSH transition supported by the verified hosts. The 0.7.2 declarations flag native backends without `maskImage`. A background-matched gradient overlay is a possible fallback. Preserve selection, hit testing, and scrolling. Keep the effect away from history and the composer.
3. Stop writing the automatic scroll position in the frame the reader leaves the bottom. Resume when the reader returns to the bottom or uses **Jump to bottom**. Reuse the existing near-tail threshold and distinguish input, programmatic motion, and content growth. Cancel pending motion when opening full-screen tool output, changing sessions, reloading history, or unmounting. Flush text immediately before a following tool card, approval, failure, or cancellation so visible order is preserved. Apply the shared completion rule on success. Use immediate reveal and positioning when the host exposes a reduced-motion preference.

## TUI

Ratatui 视口以显示行为单位。保留现有聊天接收、换行和从底部计算的视口锚点。在当前渲染路径里推进可见尾部，新稳定的显示行进入待呈现队列，仍可能变化的末行继续由现有 Markdown 渲染路径处理。普通流量分帧推进，积压时可在一帧提交多行，以保证大段输出有界追齐。利用已有的 tick 或渲染唤醒路径。只有待显现内容时才安排额外刷新。

TUI 手动上翻时保留阅读锚点。回到底部立即展示当前尾部，再跟随之后的内容。终端宽度改变时按当前宽度重新布局并校正可见进度。工具、审批、失败和取消先追齐正文再按现有顺序显示。成功完成时按共同收尾规则处理。最终渲染与同一份完整 Markdown 的现有结果一致。会话切换、重连和退出清理呈现状态。

The Ratatui viewport works in display rows. Keep current transcript ingestion, wrapping, and the bottom-relative anchor. Advance the visible tail within the current rendering path. Stable display rows enter a short presentation queue and the existing Markdown path continues to render the mutable last row. Pace normal output over frames and drain multiple rows per frame when needed to bound catch-up. Reuse existing tick or render wakeups and schedule extra draws only while work is pending.

Keep the reader's anchor during manual scrollback. Returning to the bottom immediately shows the current tail and follows new output. Reflow at the current terminal width on resize and recompute visible progress. Flush text before tools, approvals, failure, and cancellation. Apply the shared completion rule on success. The final render matches the existing completed path for the same Markdown. Clear presentation state on session switch, reconnect, or exit.

## 共同收尾规则 / Completion across surfaces

成功状态按原时机更新。若正在跟随且还有正文积压，继续在后续帧推进，最迟在收到完成状态后 250 毫秒显示完整正文。这给紧贴完成事件的大块输出保留短促的动效，同时限制可见内容落后的时间。手动上翻期间、减少动态效果模式下，或工具、审批、下一条消息先到时，立即追齐正文。会话切换或卸载直接取消旧会话的呈现任务。

Publish successful completion at its usual time. If the reader is following and text remains queued, continue revealing it across frames and display the full reply within 250 milliseconds of completion. This preserves motion for bursts that arrive just before completion and bounds visual lag. Flush immediately during manual scrollback, with reduced motion, or when a tool, approval, or next message arrives first. Session changes and unmounting cancel presentation work for the old session.

## 验收与实施边界 / Acceptance and implementation decisions

- 用同一段不均匀文本流覆盖单字片段、大片段、快速结束和停顿后继续。Panel 验证现有段落在两次滚动位置之间经过多个中间位置，回复增高时动画持续，暂停时安静落在底部。比对视频中的尾部渐显，检验中文长段落与代码块。TUI 验证一次多行输入在多个可见帧中推进，积压能够收敛。两端都覆盖大片段后紧接成功事件，确认跟随期间仍跨帧显现，并在 250 毫秒内显示最终正文。 / Replay the same uneven stream with tiny chunks, bursts, a quick finish, and a pause followed by new output. Verify intermediate positions, motion across repeated growth, and a quiet settle in Panel. Compare tail reveal against the clip using long Chinese text and code blocks. Verify paced advancement and bounded catch-up for a multirow TUI burst. On both surfaces, follow a burst immediately with successful completion and verify multi-frame reveal and complete text within 250 milliseconds.
- 两端均验证手动上翻时既能继续接收文本，也保持当前阅读位置。覆盖回到底部、窗口或终端改宽、会话切换、错误、终止事件和工具卡穿插。Panel 还须覆盖首次打开长历史和向上翻页。TUI 从真实 PTY 检查多帧输出和最终正文。 / Check that both surfaces continue receiving text while preserving manual scrollback. Exercise returning to the bottom, resize, session switch, errors, terminal events, and interleaved tools. Also check initial long history and pagination in Panel. Inspect TUI frames and final content through a real PTY.
- 实现顺序先验证固定版本 NSH 的列表测量、输入与滚动接口，再完善 Panel 动效，最后调 TUI 节奏。原生 NSH 与 Web 路径分别留实测证据。如果固定版本不能可靠保住用户视口，先记录复现，再提交需要的 NSH 框架改动或宿主范围调整供用户决定。帧速度、阻尼、渐显高度和正常生成时的追齐节奏由实现时根据短回放调定，以低延迟和可控跟随为验收依据。 / Verify the pinned NSH list measurement, input, and scrolling APIs first, then refine Panel and tune TUI pacing. Collect separate native and web evidence. If the pinned version cannot preserve the reader's viewport reliably, reproduce it and bring any necessary NSH framework change or host scope adjustment back for a decision. Tune frame speed, damping, fade height, and catch-up during generation against a short replay. Use low delay and reliable reader control as the acceptance criteria.

## 源码参考 / Source references

- StackBlitz 按帧追踪移动的底部目标并处理用户上翻。 / StackBlitz tracks a moving bottom target and releases follow on upward input. [use-stick-to-bottom](https://github.com/stackblitz-labs/use-stick-to-bottom/blob/main/src/useStickToBottom.ts)
- `smooth-stream-text` 示例展示可见前缀和 Markdown 的渐显组合。 / The example combines a paced visible prefix with Markdown animation. [AssistantMessage.tsx](https://github.com/crmapache/smooth-stream-text/blob/main/examples/react-streamdown/src/AssistantMessage.tsx)
- Codex TUI 的流式控制器区分可变尾部与稳定行。 / The Codex TUI controller separates a mutable tail from stable rows. [Streaming controller](https://github.com/openai/codex/blob/27c05a52/codex-rs/tui/src/streaming/controller.rs)
- Aleph 的现有实现入口。 / Existing Aleph entry points. [Panel transcript](../../../interfaces/panel/modules/chat/TranscriptList.tsx) · [Panel Markdown](../../../interfaces/panel/modules/chat/MessageBody.tsx) · [TUI viewport](../../../interfaces/tui/src/tui/widgets/chat_area.rs) · [Panel Chat QA](../../../qa/nsh_s3_chat/README.md)
