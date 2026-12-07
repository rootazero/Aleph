# NSH 概览第二轮恢复验收 / NSH Overview second-pass verification

历史交互基准为 `4cc118298`，现役测量基线为 `6ce5b31111`。恢复版在 `restore/nsh-panel-overview-pass2` 分支，使用共享 NSH Panel 和 Rust Core 的 Capability 契约。第一轮已有连接权限、路由和活动的验收记录。 / Historical behavior comes from `4cc118298`, and measurements compare against `6ce5b31111`. The restored build runs from `restore/nsh-panel-overview-pass2` on the shared NSH Panel and the Rust Core Capability contract. The first pass has separate evidence for connection privileges, routing, and activity. [第一轮验收 / First-pass verification](2026-12-06-nsh-overview-restoration-verification.md)

## 参考与落地 / References and implementation

| 证据 / Evidence | 恢复方案 / Implementation |
| --- | --- |
| Tauri 宽屏的 `home.rs`、`dashboard_cron.rs` 与窄屏 `dashboard/menu.rs` | 同一份概览入口驱动宽屏导航和窄屏菜单。Cron 预览呈现最多 8 项任务、各 12 次运行、失败次数、启停状态、时长与错误。 / One navigation registry serves the wide rail and compact menu. Cron previews show up to 8 jobs, 12 runs each, failure counts, enabled state, duration, and errors. |
| Noop `app/App.tsx` 和 NSH Gallery `ui.tsx`、`nav.ts` | 概览及分区沿用共享导航行、图标、页头和控件。路由决定挂载分区，页面按钮进入现役详情。 / Overview and its sections share navigation rows, icons, headers and controls. The route mounts the section, and page actions open current detail views. |
| NSH Tasks `pages/TaskDetail.tsx` 和 NSH ADR、协议 | 用宿主客户端维护连接代次，用现役 Core RPC 读写调度和用量。按 Core 已授权节点计算子代理摘要。 / Hosts manage connection generations. Current Core RPCs handle schedule and usage data. Subagent summaries use the nodes already admitted by Core. [NSH 可行性分析 / NSH feasibility](../../research/2026-11-28-nsh-panel-wasm-replacement-feasibility.md) |

| 分区 / Section | 第二轮恢复和验证重点 / Restoration and checks |
| --- | --- |
| 概览 / Overview | 失效待处理响应与旧连接事件，支持手动断开、同主体重连和独立 Cron 单项错误。 / Retires pending responses and events from the old connection, supports manual disconnect and same-subject reconnect, and isolates per-job Cron errors. |
| Agent Trace | 恢复 4×、8× 和实时数据清空。回放与实时缓冲分别维护。 / Restores 4×, 8× and live-buffer clear while playback and live data keep separate buffers. |
| 子代理 / Subagents | 从已授权节点计算数量、完成率、最大深度和分支状态。过滤仅改变已挂载树的显示。 / Derives counts, completion rates, maximum depth, and branch state from admitted nodes. Filters affect the displayed tree. |
| 计划任务 / Scheduled Tasks | Cron 编辑恢复 Agent 选择和只读来源通道。Heartbeat 支持改派 Agent 并保留探针与间隔。 / Cron restores Agent selection and read-only source channel. Heartbeat supports reassignment while preserving its probe and interval. |
| 服务日志 / Server Logs | 根据 Core 格式着色，保留级别、行数、刷新和权限边界。 / Styles severity from Core-formatted rows and preserves levels, line limits, refresh, and permission checks. |
| 运行时 / Runtimes | 缺失且不可自动安装的运行时给出手动安装提示。 / Missing runtimes without automatic installation show a manual setup hint. |
| 用量 / Usage | 恢复 Lane 与槽位的容量条。运行通知合并为槽位读取，团队与 Token 仍由现役读取路径刷新。 / Restores Lane and slot capacity bars. Run notifications coalesce slot reads, while Team and Token data use their existing refresh path. |

首页的清空操作作用于当前连接的活动流。Core 的 `chat.clear` 接收 `session_key`，会话清理由对应会话入口发起。Cron 历史保持逐项读取，当前 Windows 测量覆盖现役 Web 传输。 / The home Clear action applies to the activity feed for the current connection. Core's `chat.clear` takes `session_key`, and session clearing starts from a specific session. Cron history reads remain sequential, and the current Windows measurements cover the Web transport.

## 代码口径 / Source footprint

按 Git 基线字节和工作树 UTF-8 文件统计物理行，含空行。这里的分区包括 AgentTrace、DashboardActivity、DashboardMetrics、GatewayLogs、Heartbeat、HeartbeatEditor、MemoryExport、Overview、Runtimes、ScheduledJobEditor、ScheduledJobs、SessionWakeups、SessionWakeupEditor、Subagents、UsageMetrics。恢复版增加 DashboardScheduledActivity。 / Physical lines include blank lines. Bytes come from Git baseline blobs and UTF-8 worktree files. The restored build adds DashboardScheduledActivity to the 15 baseline modules listed above.

| 范围 / Scope | 基线 / Baseline | 恢复版 / Restored | 差值 / Change |
| --- | ---: | ---: | ---: |
| 分区生产 TSX / Section TSX | 15 文件 / files, 2,960 行 / lines, 138,342 B | 16 文件 / files, 3,135 行 / lines, 154,073 B | +175 行 / lines, +15,731 B |
| 改动的共享生产文件 / Modified shared production files | 10 文件 / files, 6,855 行 / lines, 288,977 B | 10 文件 / files, 6,963 行 / lines, 293,408 B | +108 行 / lines, +4,431 B |
| 合计 / Total | 9,815 行 / lines, 427,319 B | 10,098 行 / lines, 447,481 B | +283 行 / lines, +20,162 B |

共享文件包括原生 `panel_host.rs`、Web `host.js`、Panel 的 `nsh.json`、`src/lib.rs`、`Shell.tsx`、`PairingForm.tsx`、`WorkbenchIcon.tsx`、`panelRpc.ts`、`sdk.ts`，以及共享协议 `subagent_tree.rs`。测试、夹具、文档与生成物另行统计。 / The shared scope includes native and Web hosts, Panel manifest and shell, Panel Rust, and the shared subagent tree protocol. Tests, fixtures, documentation, and artifacts have separate scopes.

## 真实验证 / Verification

| 检查 / Check | 基线 / Baseline | 恢复版 / Restored |
| --- | ---: | ---: |
| `just panel-tsx-test`，NSH 用例 / NSH cases | 514/514 | 524/524 |
| Web host，Node / Web host on Node | 52/52 | 53/53 |
| Panel Rust / Panel Rust | — | 21/21 |
| 原生宿主测试，包括真实客户端和模拟对端 / Native host tests including a real client and mock peer | — | 22/22 |
| Chromium 1100 / Chromium at 1100 px | — | 18 个回放阶段 / replay steps |
| Chromium 390 / Chromium at 390 px | — | 18 个回放阶段 / replay steps |
| Chromium 日志书签、标色与成员拒绝 / Logs bookmark, severity and member denial | — | 14 个回放阶段 / replay steps |

两种宽度均使用当前 Windows Core 和独立 Chromium 上下文。回放涵盖中英语言、直达书签、前进后退、管理员与成员、主动断开后同一主体重连、Cron 开关和写入、运行历史、用量、子代理和运行时。Core、Web 包和原生 Panel bundle 均通过构建。Windows 当前禁用独立 Desktop IPC 入口，真实管道命令返回 `Desktop IPC is unavailable on this platform`。原生连接测试覆盖排队请求失败、旧连接被退役和替换后继续响应。macOS 和 Linux 打包桌面端未参与本轮实测。 / Both widths use the current Windows Core and separate Chromium contexts. The replay covers English and Chinese, bookmarks and history, owner and member scopes, manual disconnect and same-subject reconnect, Cron writes and history, usage, subagents, and runtimes. Core and both Panel builds passed. The current Windows build disables standalone Desktop IPC and returns `Desktop IPC is unavailable on this platform`. The native connection test covers failure of pending requests, retirement, and successful calls after client replacement. Packaged macOS and Linux desktops were outside this run.

Graphify 在历史和现役范围分别提取了 4,691 节点／10,950 边与 6,053 节点／16,447 边，用于追踪概览、宿主与调度连线。/ Graphify scoped refreshes extracted 4,691 nodes and 10,950 edges from the historical sources and 6,053 nodes and 16,447 edges from the current sources to trace Overview, host, and scheduler connections.

一次中间全量运行的 Agent 目录拒绝回退用例超时。该用例在基线全量、恢复版定向复跑和最终全量中通过。 / The Agent directory denial fallback case timed out in an intermediate full run. It passed on the full baseline, the focused restored rerun, and the final full run.

用量回归夹具先复现了运行通知与手动刷新相撞时的提前完成。两条路径现共用在途读取和最多一个后续槽位读取，手动刷新等待窗口结束。 / A regression test reproduced premature completion when a run notification overlapped a manual refresh. Both paths now await the same in-flight read and at most one trailing slot read per burst.

生产打包的 NSH 类型检查捕获了回放测试的 mock 参数类型。为 mock 字典声明统一签名后，两个打包入口通过。工作区 pre-commit 的全仓格式检查在基线已有差异，提交时用范围内的 diff 检查和基线对比验证。本轮 Rust 文件新增格式差异为零。 / NSH's production type check detected inconsistent mock parameter types. An explicit handler signature fixed both build entries. The repository-wide pre-commit format check reports differences on the baseline. Scoped diff checks and a baseline comparison found zero new formatting differences in the changed Rust files.

## 生产产物 / Production artifacts

两版使用 NSH 0.8.0 和同一 Windows 工具链。Web 包的 raw 统计排除同源的 `.gz` 和 `.br` 副本，目录统计包含所有 109 个文件。原生 bundle JS 和 bytecode 分别计量。 / Both revisions use NSH 0.8.0 and the same Windows toolchain. Web raw excludes `.gz` and `.br` sidecars, while the directory total includes all 109 files. Native JavaScript and bytecode are measured separately.

| 产物 / Artifact | 基线 / Baseline | 恢复版 / Restored | 差值 / Change |
| --- | ---: | ---: | ---: |
| Web 原始文件 / Web uncompressed | 13,589,088 B | 13,603,436 B | +14,348 B |
| Web 含压缩副本 / Web with compression sidecars | 22,909,661 B | 22,911,550 B | +1,889 B |
| Web 主 JavaScript / Web entry JavaScript | 1,043,062 B | 1,056,744 B | +13,682 B |
| 原生 `bundle.js` / Native JavaScript | 1,923,200 B | 1,937,554 B | +14,354 B |
| 原生 `bundle.nshc` / Native bytecode | 10,130,850 B | 10,208,620 B | +77,770 B |

## 配对性能测量 / Paired performance measurements

同一 Windows 主机和 Core 构建使用 Chromium 158.0.8127.18 对每种宽度各跑 15 对，按 AB／BA 交替。每版剔除 3 轮热身，在其余 12 个样本上取中位数及最近秩 p95。每种宽度共用一个 TLS Gateway、一个配对主体和同样的 SQLite 夹具，其中 8 个停用 Cron 作业各有 20 条历史。首页计时等四张数据卡和 Gateway 健康状态就绪，Cron 计时独立结束于第八项摘要，日志结束于第一条预置警告，用量结束于手动刷新完成。当前夹具返回通道容量和队列信息，槽位容量走无上限信息提示。 / A Chromium 158.0.8127.18 session on the same Windows machine and Core build alternates AB and BA over 15 pairs per width. The median and nearest-rank p95 use 12 samples per build after three warmups. Each width shares one TLS Gateway, one paired subject, and one SQLite dataset with 20 runs each for eight disabled Cron jobs. Home waits for all four metric cards and Gateway health. Cron ends independently when the eighth row appears, Logs ends when the scripted warning appears, and Usage ends at manual refresh completion. The fixture reports lane and queue information and exercises the unavailable-capacity message for run slots. [复现入口 / Reproduction](../../../qa/nsh_s2_shell/README.md)

| 宽度 / Width (px) | 指标 / Metric | 基线中位数 / p95 (ms) | 恢复版中位数 / p95 (ms) | 中位数变化 / Median change |
| ---: | --- | ---: | ---: | ---: |
| 1100 | 首页就绪 / Home usable | 1755.7 / 1855.8 | 1756.1 / 1857.4 | +0.0% |
| 1100 | 第八项 Cron / Eighth Cron row | 1851.0 / 2074.0 | 1809.3 / 2318.7 | −2.2% |
| 1100 | 日志首行 / First log row | 68.6 / 92.1 | 53.5 / 84.7 | −22.0% |
| 1100 | 用量刷新 / Usage refresh | 97.3 / 128.8 | 99.3 / 122.3 | +2.1% |
| 390 | 首页就绪 / Home usable | 1769.7 / 2109.2 | 1695.1 / 1762.9 | −4.2% |
| 390 | 第八项 Cron / Eighth Cron row | 1833.1 / 2105.1 | 1810.4 / 2159.6 | −1.2% |
| 390 | 日志首行 / First log row | 50.9 / 89.4 | 55.9 / 83.7 | +9.7% |
| 390 | 用量刷新 / Usage refresh | 90.1 / 113.1 | 88.7 / 115.0 | −1.6% |

| 样本读取 / Sample reads | 基线 / Baseline | 恢复版 / Restored |
| --- | ---: | ---: |
| Cron 历史返回记录 / Returned Cron entries | 160 | 96 |
| Cron 历史 RPC / Cron history RPCs | 8 | 8 |
| 全程 RPC，1100 px / Total RPCs at 1100 px | 23 | 23 |
| 全程 RPC，390 px / Total RPCs at 390 px | 24 | 24 |
| 48 个有效样本的 RPC 错误 / RPC errors across 48 measured samples | 0 | 0 |

每次概览读取的 Cron 历史量减少 40%。两个宽度的 Cron 中位数均下降，p95 均上升。源码行数在恢复交互后增加 283 行，Web 目录增加 1,889 字节。 / Each Overview load retrieved 40% fewer Cron history rows. Median Cron readiness improved at both widths, and p95 increased at both widths. The restored interactions add 283 lines in the measured production scope and 1,889 bytes to the Web directory.

原始样本位于工作树 `graphify-out/pass2/final-ui-benchmark-compact/overview-benchmark.json` 与 `graphify-out/pass2/final-ui-benchmark-wide/overview-benchmark.json`。两份回执记录同一个 Core SHA-256 `1b274bb1bacf232af4f1534e8595ac5c865c12f4fc70888cb16faf061dc82521`，恢复版入口 SHA-256 `039e21a0945ed9ed52897f40f93afc53569193018610395a57f2711dc4e5ba17`。 / The raw samples are in the two worktree paths above. Both receipts identify the same Core and restored entry hashes.
