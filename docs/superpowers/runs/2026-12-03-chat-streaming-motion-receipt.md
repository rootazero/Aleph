# Chat streaming motion verification / 会话流式动效验收

**Date / 日期** — 2026-12-03 · **NSH** — `0.7.2 (0c29b5e)`

[Design / 设计](../specs/2026-12-03-chat-streaming-motion-design.md) · [Execution plan / 执行计划](../plans/2026-12-03-chat-streaming-motion.md) · [Replay commands / 回放命令](../../../qa/nsh_s3_chat/README.md#streaming-motion--流式出字与跟随)

## Shared Panel / 共享 Panel

Progressive Markdown reveal runs on the active assistant body. The NSH transcript list retargets the bottom after the trailing row lays out and animates offsets one frame at a time. The probe verified a painted gradient, multiple intermediate offsets and text states, stable reader position while the tail grew, and explicit return to the bottom. / 渐显作用在当前助手正文。NSH 列表在尾行布局后重新测量底部目标，并逐帧推进滚动。回放核验了实际绘制的渐变、多个中间偏移和正文状态、尾部继续增长时的阅读位置，以及显式跳回底部。

The packaged Panel ran in Chrome against the isolated HTTPS Gateway. The final build and two earlier passing replays measured 52, 38, and 52 intermediate scroll offsets respectively during the 48-paragraph reply. In the final run, 75 live frames showed the painted gradient and the composer stayed at one vertical position. During the second turn, the transcript height increased by 200 pixels while the same numbered paragraph stayed at `y=14.75` within the viewport. Jump to bottom reached the live tail. / 已打包的 Panel 在 Chrome 中连接隔离 HTTPS Gateway。最终构建和此前两次通过的回放在 48 段回复期间分别测得 52、38 和 52 个中间滚动偏移。最终回放有 75 个流式帧实际绘制渐变，输入框的垂直位置固定。第二轮使转录区高度增加 200 像素，同一编号段落仍位于视口内 `y=14.75`，点击跳底按钮后回到最新内容。

| Component host / 组件宿主 | Observation / 观测 |
| --- | --- |
| Chrome on Windows | 11 intermediate offsets; parked paragraph `y=246` before and after more text; 25 frames with a painted gradient. / 11 个中间偏移，继续出字时停驻段落前后均为 `y=246`，25 帧绘制渐变。 |
| Windows shell WebView2 `158.0.4370.45` | 11 intermediate offsets; parked paragraph `y=515.5` before and after more text; 13 frames with a painted gradient. / 11 个中间偏移，段落前后均为 `y=515.5`，13 帧绘制渐变。 |
| Windows native NSH test host | First and final paragraphs appeared in different frames; native scroll showed the jump control and activated it successfully. / 首尾段落分帧出现，用原生滚动显示跳底按钮并成功跳回。 |

Full Windows Local playback requires the current Core loopback Panel route. The available Core binary predates that route. The serial rebuild stopped at the memory guard with 3.27 GiB of physical memory available, so Windows Local coverage reaches the WebView2 component replay. macOS and Linux had no native runner in this workspace. / Windows Local 完整回放依赖当前 Core 的本机 Panel 路由。现有 Core 二进制早于该路由，串行重建在可用物理内存降至 3.27 GiB 时触发保护并停止。Windows Local 的验证覆盖到 WebView2 组件回放。当前工作区没有可用的 macOS 或 Linux 原生回放环境。

## TUI

The real `aleph-tui` binary ran inside Windows ConPTY against the isolated Gateway. The six SSE bursts produced 25 distinct latest-marker values on the final replay. With the terminal expanded to show the complete answer, all 48 numbered paragraphs were present in order with their Chinese text. Page Up exposed earlier output, Page Down reached the latest line, and resizing to `48 × 28` preserved the latest line. The viewport test also checked the parked entry and click target after reflow. / 真实 `aleph-tui` 通过 Windows ConPTY 连接隔离 Gateway。最终回放的六次 SSE 突发出现 25 种不同的末行编号。扩大终端后核对了 48 段的顺序及中文正文。Page Up 可回看，Page Down 回到最新行，改宽到 `48 × 28` 后仍显示最新行。视口测试还核对了重排后的阅读锚点和点击区域。

## Automated checks / 自动验证

| Command / 命令 | Result / 结果 |
| --- | --- |
| `cargo test --locked --jobs 1 -p aleph-tui --lib -- --test-threads=2` | 594 passed, 2 ignored / 594 项通过，2 项按原标记跳过 |
| `nsh check interfaces/panel` | No type errors, including a final direct TypeScript check after the test edits. / NSH 类型检查通过，测试修改后亦直接复查 TypeScript。 |
| `nsh test interfaces/panel` | 19 Rust tests passed. The final run freshly bundled TSX and reused the compiled headless runner, passing all 189 TS/TSX tests. / 19 项 Rust 测试通过。最终一轮重新打包 TSX，复用已编译的无界面测试宿主，189 项 TS/TSX 测试全部通过。 |
| `node --test interfaces/panel/web/host.test.mjs` | 50 passed / 50 项通过 |

Windows builds ran serially with one Cargo job. Before launching a build, the monitor checked physical memory, system commit headroom, and active compilers. / Windows 构建串行运行，每次只用一个 Cargo job。启动前检查可用物理内存、系统提交余量和编译进程。
