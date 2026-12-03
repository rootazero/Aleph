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

Full Windows Local playback requires the current Core loopback Panel route. The available Core binary predates that route. The serial rebuild stopped at the memory guard with 3.27 GiB of physical memory available, so Windows Local coverage reaches the WebView2 component replay. A macOS native replay still needs a runner. / Windows Local 完整回放依赖当前 Core 的本机 Panel 路由。现有 Core 二进制早于该路由，串行重建在可用物理内存降至 3.27 GiB 时触发保护并停止。Windows Local 的验证覆盖到 WebView2 组件回放。macOS 原生回放仍需对应环境。

## Debian 13 native release / Debian 13 原生发行包

The `8d0cb1978e` checkout and its recorded submodule revisions produced `Aleph-26.9.1-linux-x86_64.tar.gz` (169,025,689 bytes) in the pinned Ubuntu 24.04 amd64 image `aleph-s6-ubuntu24@sha256:bd3b1d444edb73ca9cd64dffff71a2c41337e9bda92826a4d0f3e0b02733b1f9`. On Debian-test, a Debian 13.8 x86-64 VM on PVE, the runner verified SHA-256 `a19cf03d69450c617accf2fe11321e74797d1cc4472d6e8982bcf60d61a2eba9` before extracting that archive. / Linux 发行整包以 `8d0cb1978e` 及其子模块版本为输入，在上述固定 Ubuntu 24.04 amd64 镜像中构建。回放在 PVE 的 Debian 13.8 x86-64 虚拟机 Debian-test 上进行。运行器先核对上述 SHA-256，再解包原样运行。

The fixture used `unshare --net`, enabled loopback, and launched the application with `runuser -u zou`, preserving UID 1001. The host listener at `127.0.0.1:18790` remained available. The unpacked app, Core and Terminal provider passed the ownership and permissions checks. Xvfb, D-Bus, Openbox and AT-SPI drove a mapped `1180 × 775` native GTK window. Desktop IPC returned `healthy` and peer credentials matched the launched Core PID and UID. / 回放只隔离网络，在启用 loopback 后用 `runuser -u zou` 保留真实 UID 1001。宿主机的 `127.0.0.1:18790` 服务仍在监听。解包应用、Core 和 Terminal provider 通过了路径所有权与权限检查。Xvfb、D-Bus、Openbox 和 AT-SPI 实际操作了已映射的 `1180 × 775` 原生 GTK 窗口。Desktop IPC 返回 `healthy`，Unix socket 对端凭据与本次 Core 的 PID 和 UID 一致。

| Check / 核验项 | Result / 实测结果 |
| --- | --- |
| Live viewport / 流式视口 | 168 X11 samples at a nominal 60 Hz contained 55 coherent upward steps of 2–28 px, with up to 23 consecutive transitions. The composer stayed at one vertical position. A second reply left paragraphs 27–44 fixed during scrollback, and clicking Jump exposed paragraph 48. / X11 以标称 60 Hz 采样 168 次，测得 55 次 2–28 px 的向上位移，最长连续 23 次。输入框位置固定。回看期间第二轮回复继续增长，段落 27–44 保持原位。点击跳底后显示第 48 段。 |
| IBus and persistence / 输入法与持久化 | Real libpinyin keystrokes selected `中国` in the composer. A separate Return sent it once. SQLite 3.53.2, matched to `libsqlite3-sys` 0.38.2, returned `quick_check=ok` and one exact `中国` user message. Live RPC independently returned that message and both 48-paragraph replies in order. / 实际按键经 libpinyin 选出「中国」，另按一次回车发送。与 Core 锁定版本匹配的 SQLite 3.53.2 返回 `quick_check=ok`，且仅有一条「中国」用户消息。实时 RPC 也读到该消息及两轮各 48 段的有序回复。 |
| Shutdown / 关闭时序 | Window close hid GTK and left Core healthy. After a separate SIGINT, port 18790 closed in 3 ms and the Core process exited in 118 ms on this run. / 关闭窗口后 GTK 隐藏、Core 仍健康。随后单独发送 SIGINT，本次监听在 3 ms 后关闭，Core 在 118 ms 后实际退出。 |

The X11 analysis compares the number of dark pixels on each horizontal line in consecutive samples of the transcript. It counts a 2–28 px upward shift when the shifted profiles correlate at least `0.87` and improve by more than `0.05` over zero shift. The screenshot confirms painted Chinese text and shows fallback boxes for the fixture emoji. The temporary ext4 swap was removed and verified, and the kernel journal showed no OOM kill during this build. The final archive and replay evidence remain on Debian-test. / X11 统计比较转录区相邻样本中各水平像素行的暗像素数。只计入相关系数至少 `0.87`、较零位移提高超过 `0.05` 的 2–28 px 向上位移。截图可见中文，测试 emoji 显示为缺字方框。构建用的临时 ext4 swap 已移除并复核，内核日志中没有本次构建期间的 OOM kill。最终归档和回放证据保留在 Debian-test。 [Commands / 命令](../../../qa/nsh_s3_chat/README.md#linux-release-replay--linux-发行包回放)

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
