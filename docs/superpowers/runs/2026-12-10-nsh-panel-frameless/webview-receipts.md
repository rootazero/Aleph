# WebView 验收回执 / WebView validation receipts

以下文字保留各轮隔离验证的结果及边界。第九轮逐条结果另见矩阵回执。/ These excerpts preserve the outcomes and limits of the isolated runs. The matrix receipt contains the per-sample results from pass 9. [矩阵回执 / Matrix receipt](webview-matrix.json)

## Fix 1–2

首次启动与复跑都以 `1` 退出，采到 `0/72`。首轮 HTTP HTML 因 CSP nonce 比对失败，`a424f983ed` 规范化后资源一致。第二轮审核诊断发出 `title-band-ready`，等候 Chat 或配对超时。采集器退出 `1`，Shell 正常退出，Gateway 夹具已移除且资源一致。/ The first two launches each exited `1` with `0/72`. The first asset check failed on the HTML CSP nonce. The resources matched after normalization in `a424f983ed`. The second-review diagnostic emitted `title-band-ready` and timed out waiting for Chat or pairing. The collector exited `1`, the Shell exited normally, and the fixture was removed with stable assets.

## Fix 3

`23 ms` 收到 `title-band-ready`，`15,031 ms` 后报等待超时。快照为无 hash 的 `/v1/panel/`，`readyState=complete`，主区和侧栏均挂载，77 个 ARIA 标签，0 个输入框。结果 `0/72`、采集器 `1`、Shell `0`。仪表盘启动回归修复后 Node 17/17、Python 60/60。/ `title-band-ready` at `23 ms`, timeout at `15,031 ms`. The snapshot had a mounted main pane and sidebar at `/v1/panel/` with an empty hash, `readyState=complete`, 77 ARIA labels, and zero input fields. The result was `0/72`, collector exit `1`, Shell exit `0`. With the dashboard startup regression fixed, Node passed 17/17 and Python 60/60.

## Fix 4

`31 ms` 就绪、`392 ms` Chat 挂载、`15,411 ms` 等浅色主题超时。`0/72`、采集器 `1`、Shell `0`，夹具已移除、资源一致。Enter 交互回归修复后 Node 18/18、Python 61/61。/ Ready at `31 ms`, Chat mounted at `392 ms`, light-theme timeout at `15,411 ms`. `0/72`, collector exit `1`, Shell exit `0`, fixture removed and assets stable. With the Enter interaction regression fixed, Node passed 18/18 and Python 61/61.

## Fix 5

分支包的 HTTP 响应与构建结果一致。放弃的一次启动无矩阵结论，后续 `44 pass / 28 N/A` 只证明 DOM 采样。联络表正文是空白。/ Served assets matched the branch build. The aborted launch produced no matrix verdict. The later `44 pass / 28 N/A` established DOM sampling. The captured content panes were blank.

## Fix 6

离屏与可见窗口均为 `1180×832`，离屏像素与上轮空白对照完全一致。可见窗口用边界 `-R` 和窗口 ID `-l` 两种方式均有正文像素。矩阵 `43 pass / 28 N/A / 1 incomplete`，暗色侧栏开的 Agents 中段仍在加载，滚动 `0/0`。72 个裁区检查与 36 对明暗比较通过。Python 67/67、Node 20/20。/ The off-screen and visible windows were both `1180×832`. The off-screen pixels matched the prior blank control exactly. Both the bounds capture (`-R`) and window-ID capture (`-l`) showed content for the visible window. The matrix returned `43 pass / 28 N/A / 1 incomplete`. Dark Agents with its sidebar open was still loading at `0/0` scroll. All 72 crop checks and 36 theme comparisons passed. Python passed 67/67 and Node 20/20.

## Fix 7

采集器和 Shell 退出 `0`，`44 pass / 28 N/A`。审图发现 4 张浅色 Chat 和 7 张 Overview 显示加载提示。暗色侧栏开的 Agents 中段为 `14/29`。扫描未发现凭据。Python 69/69、Node 23/23。/ Collector and Shell exited `0` with `44 pass / 28 N/A`. Visual review found loading placeholders in four light Chat frames and seven Overview frames. The dark Agents midpoint with the sidebar open was `14/29`. The credential scan found no matches. Python passed 69/69 and Node 23/23.

## Fix 8

采集器和 Shell 退出 `0`，`44 pass / 28 N/A`。正文裁区为 `(8, 152, 2344, 1504)`，72/72 通过、36/36 组主题不同。人工审图发现 Overview 仍在读取计划任务活动。空白回归对照为 `0/3,525,364` 合格像素。控制器 Python 70/70、Node 23/23。/ Collector and Shell exited `0` with `44 pass / 28 N/A`. The content crop was `(8, 152, 2344, 1504)`, with 72/72 passing and 36/36 theme pairs differing. Manual review found Overview was still loading scheduled activity. The blank regression control had `0/3,525,364` qualifying pixels. The controller ran Python 70/70 and Node 23/23.

## Fix 9

嵌入驱动匹配源文件，HTTP 包匹配构建结果。采集器、Shell 退出 `0`，夹具移除，资源一致。72 帧均有正文，加载占位和空白正文均为 0，Overview 8 帧均显示指标与计划任务不可用，Memory 星图显示 `memory_unavailable`。44 个文本文件的凭据扫描命中 0。矩阵提交的 Node 为 24/24，后续为 25/25，Python 70/70。/ The embedded driver matched its source and the HTTP package matched the build. Collector and Shell exited `0`, the fixture was removed, and assets were stable. All 72 frames showed content with zero loading placeholders or blank panes. All eight Overview frames showed metrics and the scheduled-jobs unavailable state. The Memory graph showed `memory_unavailable`. A credential scan of 44 text files found zero matches. Node passed 24/24 at the matrix commit and 25/25 after the follow-up. Python passed 70/70. [逐条矩阵 / Per-sample matrix](webview-matrix.json)

## Fix 10–11

第十轮离线比较用明暗正文裁区的交集重测第九轮截图，36 组均通过。第十一轮加载判定使用当前可见的 NSH 文本包装层，软换行仍可匹配，正常后续文字不触发。两轮采用离线和回归证据，实机矩阵仍为第九轮。/ Pass 10 rechecked the existing pass 9 screenshots using the intersection of each content crop. All 36 pairs passed. Pass 11 matches loading labels on their visible NSH text wrapper. Soft wrapping still matches and subsequent ordinary text does not. Both passes used offline and regression evidence. The live matrix remains the one from pass 9.
