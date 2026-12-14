# 会话任务清单验收 / Session checklist verification

[设计 / Design](../specs/2026-12-13-session-task-capability-design.md) · [计划 / Plan](../plans/2026-12-13-session-task-capability.md) · [接口 / Contract](../../reference/GATEWAY.md#session-checklist) · [复现 / Reproduction](../../../qa/session_plan/run.py)

最终联测三端通过。千项写入 p95 增加 12.0%，生产代码增加 3.10%。[复审后实测](#final-results)列出最终版本的对照。

All three clients passed together. Write p95 for 1,000 tasks rose 12.0% and production lines grew 3.10%. See the [final comparison](#final-results).

## 会话内的效果 / What changed in a conversation

桌面 Panel 走 Desktop IPC，Web 和远程终端走单独启用的 Gateway。两路同时连接同一 Rust Core。六个任务中第一项已完成、第二项正在执行时，输入框上方只显示 `1/6 ◐ #2 Check 2 5 more`。点击标题或 `5 more` 展开。新增 #7 后，清单仍按 #1 到 #7 排列，收起后显示 `1/7 ◐ #2 Check 2 6 more`。多个进行项取最小编号。无进行项时所有项都计入 more。单个进行项可以点标题展开。

The desktop Panel uses Desktop IPC. Web and remote clients use the independently enabled Gateway. Both channels connect to one Rust Core. The collapsed line shows the completion fraction, the lowest numbered active item and the count of other tasks. Click the title or count to expand in numeric order. Adding #7 leaves existing numbers intact. With no active item, all tasks count as hidden. A sole active item can expand through its title.

| 基线问题 / Baseline defect | 验收 / Check | 结果 / Result |
| --- | --- | --- |
| 清空失败丢失绑定 / Failed clear detached the plan | 拒绝目录写入，比较历史与磁盘 / Deny directory writes and compare history with disk | 同样报错，保留清单 / Same error, plan retained |
| 旧回执覆盖完成 / Old receipt undid completion | TUI 逆序回放 / Reverse receipt replay | 已完成数从回退到 0 改为保持 1 / Completed count stays at 1 instead of returning to 0 |
| 旧格式有空行和占位符 / Legacy placeholders | 更新第一个可见步骤 / Update the first visible step | 读写共用解析 / Reader and writer select the same item |
| 归档失败丢失计划 / Failed archival lost the plan | 阻止创建归档目录，再解除故障 / Block archive directory creation, then retry | 网络、IPC、文件、绑定均保留，重试删除成功 / Both transports, Markdown and binding survive. Retry succeeds |
| 迟到历史和断线 / Late history and disconnect | 切换、重连、漏终态与重启 / Switch, reconnect, drop terminal and restart | 同实例拒绝旧版本，实例变化重读 / Older revisions ignored, new instance reloaded |

拒绝归档对照使用 `f5c217cc7b`，其他初始行为对照使用 `f43154b5c9`。删除回滚覆盖可观察的失败与取消。Markdown、绑定表和数据库独立持久化，无法保证进程在多次写盘之间崩溃时三者同时提交。两个写入均失败时会记录回滚失败。

The archive failure control is `f5c217cc7b`. Initial behavior was checked against `f43154b5c9`. Deletion rollback handles observed failures and cancellation. Markdown, binding storage and the database commit separately. A process crash between writes can leave inconsistent state. Failure of the compensating write is logged.

## 测量方法 / Method

本机 Apple M3 Max、macOS 27.2.1、rustc 1.99.1。使用相同 release 配置和脚本化本地模型，每侧预热，十对交替 AB/BA，每对每侧每种 30 次。八种输入分别使用独立服务，组内并发。每次写入新建会话。计时从收到 `stream.tool_start` 到匹配的 `stream.tool_end`。字节数仅合计结束帧。千项工具输出转存后通过历史核对。重连包括新建 WebSocket、连接、读历史、解码和核对。表内时间为 p50 / p95，胜组数按每组 p95 严格降低计。错误样本不参与耗时分位数。

Apple M3 Max, macOS 27.2.1, rustc 1.99.1. Matched release profiles and a scripted local provider. After warmup, ten alternating AB/BA pairs each run 30 trials per side per case. Eight independent servers per side run concurrently. Every write starts a new session. Time the two matching tool frames at receipt. Bytes sum only the end frames. Spilled output is checked against history. Reconnection covers a new WebSocket, connection, history, decode and verification. Values are p50 / p95. Wins count pairs with strictly lower p95. Errors are excluded from quantiles.

第一轮并发千项写入的 p95 从 799.421 ms 升至 928.161 ms，单独运行千项时从 54.384 ms 升至 60.263 ms。为检查共享项目识别的成本，在 300 个真实目录上轮换三种方案 30 轮。逐对打开两端的 p95 为 6,792 µs，复用目标句柄为 3,737 µs，Unix 读取设备和 inode 为 302 µs。采用后两种方式，分别用于非 Unix 和 Unix。这个实验只说明目录识别的成本，无法单独解释整条写入路径。完整快照的编号、持久化、发布和投递增加了工作量。

The first 1,000-item write p95 increased from 799.421 to 928.161 ms under concurrency and from 54.384 to 60.263 ms in isolation. A 30-round rotation on 300 directories measured 6,792 µs for repeated opens, 3,737 µs for a reused target handle and 302 µs for Unix device and inode comparison at p95. The last two methods now serve non-Unix and Unix respectively. This isolates directory comparison only. Numbering, persistence and publication also affect the full path.

折叠选行每批 4,096 次，重建每批 64 次，每批取整到纳秒。旧版计算最多八行的窗口，新版读取缓存的进行项位置，工作不同。构造列包含建立顺序和选行。真实终端计时使用六项、十对、每对三次，无错误的 120 个观测。每 10 ms 轮询屏幕，提交包含远端请求和脚本化模型，启动包含新建终端、连接和历史恢复。早期集成版提交至可见的 p95 从 1,349.615 降至 1,059.924 ms，最终复测方向反转。两次运行的基线本身也有明显差异，不能据此认定稳定加速。

Selection batches 4,096 operations and rebuilds batch 64, rounded up to nanoseconds. The baseline scans for a window of up to eight rows. The candidate looks up the cached active index. Construction includes ordering and selection. The six-item terminal run used ten pairs of three trials, 120 observations without errors, with 10 ms polling. Submit includes the remote request and scripted provider. Launch includes terminal creation, connection and history. The earlier integrated run measured submit p95 of 1,349.615 → 1,059.924 ms. This reversed in the final run. The baseline also shifted substantially, so the two runs do not establish a stable speedup.


### 写入 / Writes · f43154b5c9 → cf8b435c17

| 项目 / Items | 原版 ms / Base | 新版 ms / Candidate | 胜 / Wins | 回执字节 / Bytes |
|---|---|---|---|---|
| 0 | 149.126 / 314.969 | 146.087 / 278.082 | 5/10 | 106357 → 134244 |
| objective_only | 151.871 / 335.707 | 152.895 / 276.008 | 4/10 | 127345 → 155265 |
| 1 | 137.909 / 270.937 | 142.329 / 238.804 | 6/10 | 154918 → 186729 |
| 4 | 147.177 / 266.622 | 141.850 / 244.852 | 6/10 | 214336 → 257836 |
| 5 | 141.254 / 262.468 | 139.702 / 257.790 | 5/10 | 234124 → 281529 |
| 100 | 146.240 / 292.246 | 144.028 / 282.612 | 5/10 | 2172748 → 2618237 |
| 1000 | 215.625 / 724.742 | 231.501 / 844.388 | 4/10 | 212685 → 211495 |
| all_done | 242.694 / 924.397 | 253.543 / 947.376 | 5/10 | 217500 → 215106 |

### 重连读历史 / Reconnect and restore history

| 项目 / Items | 原版 ms / Base | 新版 ms / Candidate | 胜 / Wins |
|---|---|---|---|
| 0 | 2.869 / 13.328 | 2.457 / 16.547 | 4/10 |
| objective_only | 2.358 / 16.896 | 2.664 / 16.554 | 5/10 |
| 1 | 1.427 / 4.214 | 1.611 / 5.417 | 4/10 |
| 4 | 1.437 / 3.815 | 1.568 / 4.711 | 4/10 |
| 5 | 1.410 / 4.366 | 1.575 / 5.035 | 5/10 |
| 100 | 1.700 / 3.453 | 1.826 / 4.928 | 2/10 |
| 1000 | 3.223 / 5.034 | 3.691 / 6.127 | 3/10 |
| all_done | 3.303 / 5.390 | 3.831 / 6.995 | 3/10 |

### 折叠选行 / Collapsed row selection

| 项目 / Items | 原版 ns / Base | 新版缓存 ns / Cached | 胜 / Wins | 构造及选行 ns / Build and select |
|---|---|---|---|---|
| 0 | 1 / 1 | 1 / 1 | 0/10 | 4 / 5 |
| objective_only | 1 / 1 | 1 / 1 | 0/10 | 4 / 5 |
| 1 | 1 / 1 | 1 / 1 | 0/10 | 37 / 40 |
| 4 | 1 / 1 | 1 / 1 | 0/10 | 51 / 55 |
| 5 | 1 / 1 | 1 / 1 | 0/10 | 55 / 59 |
| 100 | 2 / 2 | 1 / 1 | 9/10 | 203 / 213 |
| 1000 | 2 / 2 | 1 / 1 | 9/10 | 1605 / 2153 |
| all_done | 288 / 328 | 1 / 1 | 10/10 | 1577 / 1989 |

### 真实终端 / Real tmux PTY · f43154b5c9 → cf8b435c17

| 六项 / Six items | 原版 ms / Base | 新版 ms / Candidate | 胜 / Wins |
|---|---|---|---|
| launch_to_row | 49.867 / 63.722 | 49.962 / 72.703 | 4/10 |
| submit_to_row | 407.460 / 417.861 | 403.103 / 440.659 | 4/10 |

### 结论 / Interpretation

共 19,200 个观测，错误 0。原版每个输入有写入、重连和选行三类，新版另有构造与构造后选行两类。四项写入 p95 降 8.2%，六组胜出。千项写入 p95 上升 16.5%，四组胜出。千项已完成时，缓存选行 p95 从 328 ns 降到 1 ns，但重建并选行需要 1,989 ns。该缓存比值无法代表整体加速，100 倍目标未达到。

There were 19,200 observations and zero errors across three baseline and five candidate phases. Four-item write p95 fell 8.2% with six paired wins. The 1,000-item p95 rose 16.5% with four wins. On 1,000 completed items, a cached selection took 1 ns at p95 versus 328 ns for the old window. Rebuilding and selecting took 1,989 ns. This does not demonstrate a 100× overall speedup.

写入 p95 随执行顺序明显变化。候选版先跑时，四项清单胜出 5/5，千项胜出 3/5。基线先跑时两者均只胜出 1/5。八种规模合计，候选先跑胜出 36/40，基线先跑胜出 4/40。同一轮的八个输入共享主机，不能当作八次独立实验。四项数据不足以证明稳定提速。

Write p95 varied with test order. When the candidate ran first it won 5/5 four-item and 3/5 thousand-item comparisons. When the baseline ran first the candidate won 1/5 of each. Summed across workloads, the respective counts were 36/40 and 4/40. Cases within a round shared the host. The four-item improvement is inconclusive. Reanalysis in `measure-five/order.json` preserves every original statistic.

独立千项复测采用六对，每侧每对十次，写入与重连合计 240 个观测，错误 0。与并发测量有重叠的一轮写入 p95 为 710.326 → 685.134 ms，2/6 胜。并发结束后另起服务复测，写入 p50 为 44.259 → 48.157 ms，p95 为 53.783 → 62.130 ms，1/6 胜。重连 p50 为 2.949 → 3.330 ms，p95 为 5.629 → 4.155 ms，2/6 胜。写入退化值得跟进。日志无法分离编号、序列化、持久化与事件分发各自的影响。

The separate 1,000-item run used six pairs of ten per side, 240 write and restore observations and zero errors. During overlapping workloads write p95 was 710.326 → 685.134 ms with two wins. Fresh servers after the concurrent run yielded 44.259 → 48.157 ms median, 53.783 → 62.130 ms p95 and one win. Restore median was 2.949 → 3.330 ms, p95 5.629 → 4.155 ms with two wins. The write regression remains. These measurements cannot attribute it to individual stages.

## 测试覆盖 / Verification

| 范围 / Scope | 结果 / Result | 本机证据 / Local evidence |
|---|---|---|
| Core 专项 / Focused Core | 215 通过，包含审批、提示、压缩、停止校验、并发、撤权和删除 / 215 passed including approval, prompt, compaction, stopping, concurrency, revocation and deletion | `core-five.log` |
| CI 本地复跑 / Local gate | 15 协议、1 丢帧、25 共享状态、22 聊天、9 终端 / 15 protocol, 1 drop, 25 state, 22 chat, 9 terminal | `five-ci.log` |
| 真实接入 / Real connections | IPC 12、网络 12、成员 3、无权 0，6 个终态及丢终态、重连、重启 / 12 IPC, 12 network, 3 member, 0 unauthorized, 6 terminal frames plus loss, reconnect and restart | `five-live.log` |
| 执行 / Execution | 交接、拒绝、最低权限均通过 / Handoff, deny and floor passed | `five-handoff.log` |
| 脚本与注错 / Harness and injected faults | 11 通过，另验清空失败和删除重试 / 11 passed, plus failed clear and deletion retry | `five-unit.log`, `five-control.log`, `five-deletion.log` |
| 三端 / Three surfaces | 桌面 IPC 与网络同时启用。Web 1280×800、390×844，tmux 120×36、40×12。追加、收起、Web 回车和 Web/TUI 草稿保留均通过 / Simultaneous IPC and network. Append and collapse passed, including Enter in Web and drafts after clear in Web and TUI | `five-views.log` |
| 边界 / Boundaries | 另测 Web 与 tmux 的 1、4、5、100 项、同名、末项进行中、100 项全完成 / Also tested 1, 4, 5, 100 items, duplicate titles, last active and all done in Web and tmux | `bounds2.log`, `session-plan/bounds/` |
| 共享 UI 与 TUI / Shared UI and TUI | 495 通过、1 忽略，646 通过、2 忽略 / 495 passed, 1 ignored and 646 passed, 2 ignored | `ui-three.log`, `tui-merged-all.log` |
| Panel | Rust 24 + 23，NSH 检查通过，Web 宿主 53 通过 / 24 + 23 Rust, NSH check and 53 Web host tests passed | `native-check.log`, `nsh-final-host.log` |

首次 Panel 全套为基线 695/700、候选 704/709。两侧都失败的四项涉及 Gateway 记忆、桌面会话选项和桌面/Web 操作菜单。基线另有隐藏窗口草稿转移超时，候选该项通过。候选另有旧协议用例直接查询已折叠的等待行，单独复现后补验 `0/1` 并点击 `1 more`，保留三种状态断言。改动仅在测试，`bd332dc0f4` 重跑 8 + 1 项通过。见 `nsh-final-control.log`、`nsh-final-candidate.log`、`legacy1.log` 和 `nsh-recheck.log`。

The initial full Panel results were 695/700 and 704/709. Both failed the same four memory, session options and desktop/Web menu checks. A baseline draft transfer timeout passed on the candidate. The new legacy test looked for a hidden pending row. The test now checks the count and opens the list before verifying all three states. The focused rerun passed 8 + 1 tests.

共享客户端的两个版本都通过 78 项，同一项 `local_panel_voice_abort_uses_exact_wire_lane_and_timeout_retires_socket` 超时。见 `client-control.log` 和 `client-merge.log`。验证范围是此次改动及关联套件。未运行全仓测试、远端 CI 或 Linux 和 Windows 实机测试。

Both client suites passed 78 tests with the same local voice abort timeout. Checks cover the changed area and related suites. Full workspace, remote CI and native Linux and Windows runs were not performed.

修正用例后的 Panel 全套通过 705/709，四项失败均与基线重合，清单九项全过。另用 390 px Web 检查仅有目标时显示目标、无计数，Desktop IPC 删除后该目标消失。见 `nsh-repeat.log` 和 `obj-web.log`。

The full Panel rerun passed 705/709. All four failures also occurred on the baseline and all nine checklist tests passed. At 390 px, Web showed the objective without a count and dropped it after deletion over Desktop IPC.

<a id="final-results"></a>

## 复审后的实测 / Post-review measurements

最终生产代码为 `1cbf32c145`。与 `f43154b5c9` 配对，千项单独测六对、每侧每对十次。六项清单在真实 tmux 中测十对、每侧每对三次。共 360 个观测，无错误。前文的 19,200 个观测属于修正前的 `cf8b435c17`。两轮的服务负载不同，只比较同轮的两侧。

The last production revision is `1cbf32c145`. Compared with `f43154b5c9`, six isolated pairs of ten trials per side measured 1,000 items. Ten pairs of three trials per side measured six items in tmux. All 360 observations succeeded. The 19,200 observations above cover the earlier revision. Compare sides within a run because host load varied.

| p50 / p95 ms | 基线 / Base | 修正后 / Final | p95 胜组 / Wins |
|---|---:|---:|---:|
| 千项写入 / Write 1,000 | 41.890 / 50.464 | 46.657 / 56.508 | 1/6 |
| 千项重连 / Restore 1,000 | 2.731 / 3.568 | 3.072 / 3.917 | 1/6 |
| 终端启动到可见 / Launch to row | 50.001 / 52.654 | 50.023 / 58.600 | 6/10 |
| 远程提交到可见 / Submit to row | 409.009 / 427.262 | 406.948 / 428.753 | 7/10 |

千项写入 p95 上升 12.0%。前一轮混合构建（修正前服务配新版终端）中，千项写入 p95 为 63.417 → 71.287 ms，候选先跑胜 3/3，后跑胜 0/3。最终轮先跑胜 1/3，后跑胜 0/3。整体分位数与各组胜数使用的样本集合不同。真实终端两项 p95 都未下降。原件见 `session-plan/{single-six,latency-six,single-seven,latency-seven}/`。

Write p95 rose 12.0% on the final 1,000-item comparison. With the previous server and new terminal it rose from 63.417 to 71.287 ms. The candidate won 3/3 going first and 0/3 going second, versus 1/3 and 0/3 on the final run. Overall percentiles pool samples, while wins compare each pair separately. Neither terminal p95 improved.

复审覆盖五项原问题。解绑失败后仍能读取和编辑原清单，旧文件首次实质修改时补号，单独目标显示文字，删除或明确拒绝会清理终端清单，旧排序说明已修正。复审另发现两个问题。发送保留的草稿复用同一会话键或执行 `/todo retry` 时，新一代读取恢复清单，旧请求不能覆盖它。旧文件的 `- [x] ...` 和 `- [~] ...` 迁移时保留原文。最后两项由主负责人修复并运行回归，未经再次独立审阅。

The independent re-review confirmed the original five findings were addressed. A failed unbind keeps the list readable and editable. Legacy files gain numbers on the first genuine edit. Objectives render alone, deletion or confirmed denial clears the panel, and the ordering notes are current. The re-review also found two edge cases. Same-key reuse after sending the preserved draft and explicit retry now fetch fresh history. Migration preserves checked and active ellipsis rows. The lead fixed and tested those two cases without another independent review.

- `core-seven.log` 记录 218 项通过。`seven-ci.log` 记录协议 15、客户端 1、共享状态 25、Chat 22、TUI 15 项通过。旧日志缺新增迁移用例，门禁按预期拦下。 / The focused Core suite passed 218 tests. All 78 cross-layer tests passed. The gate rejected a stale log missing the migration regression.
- `tui-seven.log` 中文 651 通过、2 忽略，英文库 643 通过、2 忽略。`seven-live.log` 重启前后同时启用 IPC 和网络，12/12、3、0，六个终态。 / Chinese TUI passed 651, English library 643, with two ignored in each. Both transports ran across restart. IPC and network delivered 12 changes each, member 3 and denied 0, with six terminal frames.
- `review-red2.log`、`tui-only-recheck.log`、`seven-recovery.log` 分别覆盖修复前、只换终端、修复后。其余验证见 `seven-{retry,rolling,ellipsis,deletion,handoff}.log`。 / The three controls separate the old build, terminal-only change and integrated fix. Other logs cover explicit retry, repeated edits, legacy migration, deletion and handoff.
- `seven-views.log` 首次因锁屏未取得原生窗口。解锁并重新构建后，`views-unlocked.log` 记录了最终版桌面 IPC、Web、TUI 同时通过。IPC 订阅与 Gateway 回执依次吻合 6、7、0 项。追加和键盘收起成功，清空后 Web 与 TUI 草稿保留。截图和终端记录在 `session-plan/views-unlocked/`。复测使用订阅，避免额外历史请求触发限流。 / The initial locked-screen run could not access the native window. After unlock and rebuild, all three clients passed together. IPC changes matched Gateway receipts at 6, 7 and 0 tasks. Append, keyboard collapse and Web/TUI draft preservation passed. Comparing subscriptions avoided extra history reads without changing rate limits.
- `native-build-end.log` 和 `panel-web-end.log` 记录最终原生和 Web 构建。独立 `web-tui` 仍启用两个通道。共享 UI 495 项通过、1 忽略，Python 11 项通过，见 `ui-end.log` 和 `script-end.log`。 / Both builds passed. The separate Web and terminal run kept both transports active. Shared UI passed 495 tests with one ignored. All 11 Python tests passed.

## 代码与文档 / Code and documentation

> [后续复算 / Later recount](2026-12-13-session-plan-performance.md#复现与差异--reproduction-and-scope) 按重建的测试分类规则得到 43,847 → 45,210，两端均低 82 行，净增仍为 1,363。保留下方历史数字。 / The reconstructed classifier gives 43,847 → 45,210, 82 fewer at both endpoints and the same net increase of 1,363. Original counts follow.

以 `94c496cbee` 为复审后计数点，76 个路径的生产代码新增 2,440 行、删除 1,075 行。固定路径全量重数为 43,929 → 45,292（+3.10%）。测试净增 2,418 行，夹具和 CI 净增 1,477 行。两行分类差异同下。后续只更新本报告。

At `94c496cbee`, production changes across 76 paths added 2,440 lines and removed 1,075. Whole production spans grew from 43,929 to 45,292 (+3.10%). Tests grew by 2,418 lines and fixtures plus CI by 1,477. The two-line classification difference is explained below. Only this report changed afterwards.

`f43154b5c9..cf8b435c17` 共 74 个文件，+6,269 / −1,264。按 Git 差异行和 Rust 语法树中的测试范围分类。固定这 74 个路径全量重数时，生产行从 43,929 增至 45,182，增幅 2.85%。两行未改动的文本在测试边界内外变换分类，因此净值与差异数相差两行。计数含空行和注释，包含跨模块文件的其他职责。两种口径均未达到减半。统计不含本报告及随后两行测试修正。

The comparison covers 74 paths, including blank lines, comments and unrelated code in shared files. Git changes are classified by file and Rust test spans. Counting complete production spans across the same paths gives 43,929 → 45,182 lines (+2.85%). A net two unchanged lines switched classification at test boundaries. Neither measure shows a 50% reduction. Counts exclude this report and the subsequent two-line test fix.

| 类别 / Category | 新增 / Added | 删除 / Removed | 净增 / Net |
|---|---:|---:|---:|
| 生产 / Production | 2,311 | 1,056 | 1,255 |
| 测试 / Tests | 2,352 | 201 | 2,151 |
| 夹具与门禁 / QA and CI | 1,329 | 0 | 1,329 |
| 文档 / Docs | 277 | 7 | 270 |

移除了 `session_plan_snapshot`、未调用的 `persist` 别名及 TUI 的八行窗口，统一通过已提交读路径和共享视图处理。功能索引曾指向 `interfaces/webchat` 和 `TodoPanel`。现役入口为 `interfaces/panel/modules/Chat.tsx`、`chat/Activity.tsx` 和 `interfaces/tui/src/tui/widgets/tasks_panel.rs`。协议和界面说明已同步到四份参考文档。

Removed the duplicate history reader, unused persistence alias and TUI eight-row window. The feature index now points to the current Panel and TUI modules. Four reference documents describe the active entry points and protocol.

## 复现 / Reproduce

在两个独立目录中检出表中版本。分别用同一 Rust 工具链构建。命令从候选树运行，基线位于相邻的 `../task-plan-control`。对照版尚无本夹具，指定 `--root` 选择待测可执行文件。负向检查应在修复前失败。实机交互需要 macOS、带辅助功能权限的桌面、Chrome、tmux、NSH、Playwright 1.58.2 与 wasm-bindgen 0.2.129。仅有 TUI 和协议测试的环境可以单独运行检查脚本。

Check out the two revisions in sibling trees. Use the same Rust toolchain for both builds. Run from the candidate tree. The baseline lacks the new harness, so select the target with `--root`. Negative controls should fail before the fix. Native verification needs a macOS desktop with accessibility permission, Chrome, tmux, NSH, Playwright 1.58.2 and wasm-bindgen 0.2.129. The Cargo gate can run independently.

~~~sh
for repo in ../task-plan-control .; do
  (cd "$repo" && cargo build --release --locked -p alephcore --bin aleph-server -p aleph-tui --bin aleph-tui) || exit 1
done
export CARGO_PROFILE_TEST_DEBUG=0
bash qa/session_plan/check.sh
SESSION_PLAN_SERVER=target/release/aleph-server SESSION_PLAN_RELEASE_TEST=1 python3 -B -m unittest discover -s qa/session_plan -p 'test_*.py'
python3 -B qa/session_plan/deletion.py --server target/release/aleph-server
python3 -B qa/session_plan/recovery.py --server target/release/aleph-server --tui target/release/aleph-tui --out target/investigation/session-plan/review-green
python3 qa/session_plan/run.py --case control --root ../task-plan-control --out target/investigation/control
python3 qa/session_plan/run.py --case control --root . --out target/investigation/control-final
python3 -B qa/session_plan/run.py --case live --root . --out target/investigation/session-plan/live-five
python3 qa/session_plan/measure.py --base ../task-plan-control --candidate . --out target/investigation/session-plan/measure-five
python3 qa/session_plan/measure.py --base ../task-plan-control --candidate . --out target/investigation/session-plan/single-six --gateway-case 1000 --pairs 6 --trials 10
python3 qa/session_plan/terminal_latency.py --base ../task-plan-control --candidate . --tui target/release/aleph-tui --out target/investigation/session-plan/latency-five
~~~

~~~sh
npm install --prefix target/view-tools --no-audit --no-fund --ignore-scripts @playwright/test@1.58.2
swiftc qa/nsh_s2_shell/session_restart_ax.swift -o target/view-tools/session-ax
swiftc qa/nsh_s2_shell/winlist.swift -o target/view-tools/winlist
CARGO_BUILD_JOBS=3 nsh build interfaces/panel -o interfaces/panel/out-bundle && CARGO_TARGET_DIR="$PWD/target/native-plan" CARGO_PROFILE_DEV_DEBUG=0 cargo build --offline --locked -j 3 -p aleph-nsh-shell --features tsx-panel
PATH="$PWD/target/view-tools/bin:$PATH" CARGO_TARGET_DIR="$PWD/target/panel-qa" CARGO_BUILD_JOBS=3 just panel-tsx-web
NODE_PATH="$PWD/target/view-tools/node_modules" SESSION_PLAN_TUI="$PWD/target/release/aleph-tui" python3 qa/session_plan/run.py --case views --root . --out target/investigation/session-plan/views-five
~~~

## 证据与限制 / Evidence and limits

原始日志位于本工作树 `target/investigation/`，未纳入版本控制。配对结果的 `base.jsonl`、`candidate.jsonl`、`summary.json` 在 `session-plan/measure-five/`。早期版本位于 `session-plan/measure/`。单独千项测量见 `session-plan/single-five/` 和 `session-plan/single-only/`。终端可见性见 `session-plan/latency/`、`session-plan/latency-five/`。双通道记录见 `session-plan/live-five/`，截图和终端文本见 `session-plan/views-five/`。故障对照见 `delete-red.log`、`tui-control.log` 和 `control-tests.log`。刷新了 209 个文件的任务范围图谱，最终 7,313 个节点、19,143 条边。全仓刷新未确认成功。

Raw artifacts stay in this checkout under `target/investigation/`. The paths above separate matched samples, the earlier run, the single workload, terminal visibility, delivery frames, screenshots and failure controls. The scoped graph refresh covered 209 files, with 7,313 nodes and 19,143 edges. The full repository refresh is unconfirmed.
