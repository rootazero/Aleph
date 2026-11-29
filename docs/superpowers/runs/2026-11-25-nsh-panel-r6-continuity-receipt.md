# 2026-11-25 — NSH Panel R6 continuity / 会话连续性验证

## Scope / 范围

The [R6 design](../specs/2026-11-25-nsh-panel-r6-session-continuity-design.md) and [execution plan](../plans/2026-11-25-nsh-panel-r6-session-continuity.md) cover the opt-in NSH TSX Panel, not a default-host cutover. [The QA harness](../../../qa/nsh_s3_chat/README.md) uses an isolated Gateway, temporary homes and workspace, loopback TLS, real Desktop IPC, and the same TSX app on `/v1/panel/` in Chrome.

第六轮先连通 Shell 的会话选择与 Core 归属检查，再由 SQLite / 文件后端按各自既有投影顺序向前翻页，最后由共享 Rust reducer 合并旧页和实时转录。不新增会话目录、转录缓存或宿主业务逻辑。

## Mounted checks / 实际挂载

macOS 27.2.1, Chrome 158.0.8127.37; source and harness at `f9de16c7d`. Artifact SHA-256: Gateway `af9fbf93bcffd268f27c320fb2bb421e9786d40e8f1f9d5d0130521215902979`, NSH shell `d85b91dec638a1a31dac1c71516bf4881b6ef1b6f748534c482c5be3085f9e67`, Web entry `909794b2ec965a6972d22a50f8b1e0c7c3153f79b0736bada9abdda332997ca0` (index, not a whole-bundle digest).

| Check / 检查 | Evidence / 证据 |
| --- | --- |
| macOS IPC · restore | Opened Settings and saw `Appearance`; returned to Chat in the same process and saw the sent marker again. / 同进程从设置返回，恢复已选会话。 |
| macOS IPC · prepend | Seeded 205 rows only in the stopped fixture's SQLite projection. At the head of the initial 200-row window, Vision OCR located `Fixture earlier answer 007` at 172.31 pt before and after prepend. `Scrollback fixture start 000` then reached the window. / 使用窗口内 OCR 坐标量测，不把截图本身当断言。 |
| Chrome · prepend | Observed the older-page request and selected session key in actual Web v1 frames. The same row measured 129.75 CSS px before and after prepend. The oldest row then reached the clipped viewport, not just the overscan region. |
| Chrome · reconnect | Restarted Gateway and paired again. The first restored history request carried the original session key, and the send count did not increase. / 复配后恢复原会话，未重发。 |
| Rich transcript / 富转录 | A separate loopback fixture exercised real desktop Write/Edit, saved diffs, web focus return and hover, Markdown/Mermaid, Context, Jump to bottom, IME, Stop, and web text → tool → text before the provider released the terminal response. |

Both `--continuity` and `--rich` passed on those artifact hashes; the final Gateway exited with status 0 in each run. Each output directory contains its own `report.json` and screenshots.

## S5 候选复验 / S5 candidate rerun

在 `67bc2af94` 重新构建候选桌面包，以 macOS 27.2.1 arm64 调试宿主和真实隔离 Core 运行 `qa/nsh_s3_chat/run.py --continuity`。原生 Chat 在启用简体中文输入法时通过键盘提交，Chromium 从 Core 历史读回恰好一条对应消息。原生窗口从 Settings 返回同一会话，前插历史时锚点保持在 194.74 pt，最早一条随后进入窗口。Chromium 另验证合成输入期间按 Return 暂缓发送，以及 Gateway 重启复配后恢复会话。运行器和隔离 Core 均退出 0。/ The macOS arm64 debug host was rebuilt at `67bc2af94`. The native composer sent once with a Simplified Chinese input source selected, and Chromium found the committed message once in Core history. The selected conversation survived a Settings round trip. Native history prepending kept its anchor at 194.74 pt and the oldest row became visible. Chromium separately checked Return during composition and session restoration after re-pairing. The runner and isolated Gateway exited successfully.

- `/tmp/aleph-s5-current-continuity/report.json` SHA-256 `23a6109f62b93e893d0bfe2d223a636b765beb3427d180d50a725ca4c21c47cd`
- `/tmp/aleph-s5-current-continuity/web-report.json` SHA-256 `a23e3a5d4d00d9ad42cb319fc99424e906541ca894eef133c28e37e619c8c71a`
- Core SHA-256 `421ea429bccaf7d00c59ca3056c45db841e8728dcd403e5e2651b94ded557429`
- NSH host SHA-256 `fbec7e2bf5cd072984137a9e852fdc6195c87f511e59c51b4b0392f7da81a6a4`
- Web `index.html` SHA-256 `1219837ed0d14535f8fbeca33c5b9433e10fc382eed8706207f6528636ccbca2`

原生断言覆盖实际键盘提交和唯一历史消息。首次 Return 是否提交还需原生组合事件证据。/ The native assertions cover keyboard input and exactly one committed row. Native first-Return behavior still needs composition-event evidence.

## S5 GTK 拼音输入 / S5 GTK Pinyin input

专用 Lima `qa-min` 的 Ubuntu 24.04 arm64 以 Xvfb、GTK 4.14.5、IBus 和 `libpinyin` 驱动真实原生窗口。修复前，AT-SPI 读到已确认的「中国」，原生提交事件也带有这段文字，但 TSX 仍持有组合输入状态。普通键入的对照通过。GTK 原生控件只会在 IME 放行 Enter 后发送提交事件，Panel 据此清除过期状态，再走现有 Chat 提交流程。/ The Ubuntu arm64 guest used real GTK and IBus input. Before the fix, AT-SPI exposed the committed text and native submit reached the Panel, whose composition flag was still active. Ordinary keyboard input passed the control run. GTK’s native submit event is emitted after the input method declines Enter, so the Panel can clear the stale flag before using the existing submit path.

`qa/nsh_s3_chat/run_linux.py --ime` 实际输入 `zhongguo`、按 `1` 选中「中国」，此时 `session_events` 无用户消息，模型夹具也未收到请求。再单独按 Enter，收到可见回复，SQLite 恰好持久化一条正文为「中国」的 `user_message`。运行器同时核对关窗行为。/ Candidate selection changed only the draft. A separate Enter produced a visible reply and exactly one matching `user_message` in Core SQLite. The runner also checked window close behavior.

- `/tmp/aleph-s5-gtk-ime-final.log` SHA-256 `78a055048f6a61f0097c4a74fef904a6418572742a3e512133b7f241f57c2bd3`
- GTK host SHA-256 `b69f939afd1b16fe0f2eef34c2cef0fa0bf6b83107d19a682e34590a0648d5f2`，使用当前候选 Panel 重建 / rebuilt with the current candidate Panel
- Core SHA-256 `77cc5b184e7adcfd4bab2ad443dbf59b59aed340e11d693fe947aadab9a68d20`，复用 TokenWall 验收的 Core 构建 / reused the Core from the TokenWall run

## S5 GTK Agent 工作区文件 / S5 GTK Agent workspace files

在同一专用 Ubuntu arm64 客体与重建的 GTK 宿主运行 `qa/nsh_s3_chat/run_linux.py --agent-file`。验证器通过原生窗口打开 Agents、进入 Main Agent、打开夹具工作区文件、键入并保存，再核对界面回读和磁盘精确字节。此前的 Local Chat 流式回复和关窗断言也通过。/ The same guest and rebuilt GTK host ran the Agent workspace fixture. The native window opened the directory, Main Agent and its fixture file, then edited and saved the file. The runner verified the visible reread and exact disk bytes along with Local Chat streaming and closing the window.

- `/tmp/aleph-s5-gtk-agent-file-current.log` SHA-256 `54f25513802c5e84f813fa6f7844f1ee2ae55f5acf5d73692cf2df9fc183f0fd`

## Automated checks / 自动验证

- `just panel-tsx-test`: 67 NSH tests, TSX typecheck, and 14 Node web-host tests passed. Native bundle, Web WASM package, and `aleph-nsh-shell --features tsx-panel` built successfully.
- `just test-shared`: 2,174 passes across both shared reducer feature shapes and the protocol, TUI, CLI, and slot API targets; six project-declared ignored cases remained ignored.
- Core filters `scrollback`, `history_page`, `history_reports_the_whole_transcript_alongside_the_window_it_serves`, and `v1_transcript_details_discloses_only_owned_safe_tools` passed. These are overlapping filters, not a full Core suite. They cover both history backends, equal timestamps, healed ordering, appends between pages, deleted and ambiguous boundaries, legacy totals, and the admission-before-cursor contract.

## Reviews / 独立审阅

- NSH's top offset needs the start anchor hook; that hook never requests a page. Only the pager button calls `chat.history`. The same review led to denying an initial empty state on failed reads and distinguishing verified empty tool groups from omitted or limited replay.
- The Core review checked identical store ordering, preserved legacy pagination, and spotted that serde rejected a non-string cursor before admission. The handler now decodes the scrollback shape after admission; the regression probes malformed string and numeric cursors against owned, foreign, and missing sessions.

## Limits / 未验证或未改变

- Session selection is in memory, not persisted across process restarts. Older page reads do not change the active run; there is no background paging, stream replay, or automatic resend. The existing 500-row replay ownership horizon remains; the older prose itself has no dependency on tool replay.
- These runs cover one macOS desktop and one same-origin Chromium configuration, not native Windows/Linux, a Leptos end-to-end run, or Phase 11 cutover evidence. No terminal, Capability refresh, default host, Tauri release, or production configuration changed. No page-latency or memory claim is made.
- The continuity fixture's providerless execution is for transport, selection, and paging evidence. It does not establish durable run correlation on the existing simulated engine. The rich check uses the configured loopback fixture instead.
