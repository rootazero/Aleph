# Chat 会话并行与跨端已读验证 / Concurrent chat and account receipts

基线 / Base `0960cf194ff23aea4e22b85c6cd7711fa5f35f82` · Orca `31eff247fa0717f8f86cafa87a225897c509b366` · [设计 / Design](../specs/2026-12-12-chat-session-activity-design.md) · [实施计划 / Plan](../plans/2026-12-12-chat-session-activity.md)

## 架构对照 / Architecture comparison

| 问题 / Question | Orca | Aleph 基线 / Base | 本次实现 / Delivered |
|---|---|---|---|
| 查看 / Viewing | `agent-attention-policy.ts` 根据目标是否可见判定 / checks target visibility | 团队未读与运行数量各自维护 / team unread and running totals | [转录列表 / Transcript](../../../interfaces/panel/modules/chat/TranscriptList.tsx) 测量结果可见性，窗口、账号和会话须仍匹配 / verify visible result, foreground, account and conversation |
| 重复提醒 / Repeats | `agent-attention-acknowledgement.ts` 用状态起点区分新提醒和心跳 / distinguishes fresh state from heartbeats | `clean` 描述恢复状态，无法证明成功 / recovery state alone cannot prove success | [SQLite](../../../src/session/store/activity.rs) 以会话代次、运行 ID、终态序号确认，按用户隔离 / scope receipts by user and match lifetime, run and terminal sequence |
| 并发 / Concurrency | 参考范围限于提醒 / attention reference only | Core 已能并行，窗口级发送状态会阻塞其他会话 / concurrent Core, window-wide composer lock | [发送状态 / Sends](../../../interfaces/panel/shell/sdk.ts) 按会话或独立首发草稿隔离，原调度器区分排队与执行 / per-session or first-draft ownership, existing scheduler distinguishes queued and executing |

Orca 的 Bun 测试 2/2，另直接调用可见性与已读函数验证 7 个情形。两份语义图谱均在隔离副本刷新并对照源码。 / Both Orca policy tests and seven direct checks passed. Both code graphs were refreshed in isolation and checked against source.

## 行为和边界 / Behavior and limits

- 当前行不显示图标。后台按等待回答或审批、正在执行、排队、未读失败或完成的优先级选一个。主动取消和未知状态留空。查看不会回答问题、批准请求或停止任务。 / The selected row is blank. Background priority is actionable input, execution, capacity wait, then an unread failure or completion. Cancellation and unknown state are blank. Viewing never answers, approves or stops anything.
- 只有查看匹配的结果才提交已读。无正文时需 Core 的明确判定。支持独立放弃、自动分拆、重复或迟到终态、同键重建与回退，升级前已结束的轮次静默。重连从 Core 重读。 / Only the matching visible result qualifies. Empty results require explicit evidence. Standalone abandonment, automatic splits, duplicate or late finishes, key reuse, rewind and upgrade baselines have separate coverage. Reconnect resnapshots Core.
- 复用会话鉴权、事件总线及 RPC。列表只为返回的会话批量查询已读。两次提交同一确认只产生一次变更，已读通知按用户和会话权限过滤。 / Reuse session authorization, events and RPC. Batch receipts for returned rows. A second identical acknowledgement makes no change. Filter notifications by user and session access.
- 删除窗口级发送锁、重复计数和逐文件异步调度。迟到的首发拒绝可恢复原文、附件、Agent、模式和执行级别。恢复不自动重发。用户主动指定同一外部资源时仍需协调写入。 / Removed the window-wide send lock, duplicate counts and per-file async dispatch. Recover rejected first drafts with text, files, agent, mode and execution tier. Recovery never resends automatically. Deliberate writes to shared external resources still require coordination.

## 复现 / Reproduction

在基线和候选独立检出内分别构建，使用候选测试脚本与不同临时目录。将 `BASE` 设为基线二进制的绝对路径。 / Build separately and run the candidate scripts with distinct disposable homes. Set `BASE` to the absolute path of the base binary.

```bash
cargo build --locked -j1 -p alephcore --bin aleph-server
SERVER="$PWD/target/debug/aleph-server"
OUT="$(mktemp -d)"
uv run --no-project --with websockets==15.0.1 python qa/chat_session_activity.py "$BASE" "$OUT/base" --baseline
uv run --no-project --with websockets==15.0.1 python qa/chat_session_activity.py "$SERVER" "$OUT/live"
uv run --no-project --with websockets==15.0.1 python qa/auto_mode_dual.py "$SERVER" "$OUT/auto"
uv run --no-project --with websockets==15.0.1 python qa/chat_session_activity.py "$SERVER" "$OUT/bench" --compare "$BASE"
nsh check interfaces/panel
nsh test interfaces/panel -j2 --junit "$OUT/parallel.xml"
nsh test interfaces/panel -j1 --junit "$OUT/serial.xml"
node --test interfaces/panel/web/host.test.mjs
cargo --config 'profile.test.package.alephcore.debug=0' test --locked -j1 -p alephcore --lib -- \
  activity_ method_census frame_census session_run_registry running_set method_authz:: \
  gateway::source_census:: every_raw_topic_producer_has_an_explicit_arm global_topics_pass_for_everyone \
  a_run_waiting_for_a_concurrency_permit_can_still_be_cancelled fast_path::tests stamp_run_meta_tests --test-threads=1
```

[并发验证 / Live QA](../../../qa/chat_session_activity.py) · [计时驱动 / Benchmark](../../../qa/chat_session_benchmark.py) · [CI](../../../.github/workflows/aleph-core-ci.yml) · [功能入口 / Feature locator](../../reference/FEATURE_LOCATOR.md) · [Gateway](../../reference/GATEWAY.md)

## 实测 / Measurements

基线和候选均能让 Code 与 Work 在同一 IPC 连接及 IPC 与配对 Web 两种拓扑中同时到达模型屏障。各有四份两条消息的独立历史。真实服务进程使用本地可控模型，不评价生成的代码或幻灯片质量。基线已读方法返回 `-32601`。 / Both binaries reached a controlled model barrier concurrently in each topology, one IPC connection and IPC plus paired Web. Each produced four isolated two-message histories. These tests run real servers with a local model fixture. They do not evaluate generated code or slides. The baseline returned `-32601` for acknowledgement.

| 回归证据 / Regression | 修复前 / Before | 修复后 / After |
|---|---|---|
| 展开一次模式菜单的权限请求总数，含打开前的一次 / Total permission reads including one initial read | 1,354 | 2 |
| 受限连接的登记投影夹具 / Registrations visible to a restricted fixture | 3 | 1 |
| 隔离 SQLite 迟到终态与分拆用例 / Isolated late finish and split cases | 8/12 | 12/12 |
| 独立放弃与无正文判定的隔离套件 / Standalone abandonment and missing body fixture | 63/64 | 64/64 |
| 错误正文未投影时确认次数 / Receipts before an error body arrives | 1 | 0 |
| 拒绝后从另一 Agent 恢复的首发 / Restored first turn after agent change | 路由到当前 Agent / current agent | 恢复原 Agent、模式和权限 / original agent, mode and tier |

权限读取次数来自单个可复现场景，不能当作耗时倍数。隔离夹具运行生产函数，替代外围依赖。 / Request counts describe one regression case, not a latency ratio. Isolated fixtures execute production functions with substitutes for surrounding services.

### Desktop IPC · 0960cf194f → 5893af687f

同机五轮交替。每规模每侧每轮 221 个业务 RPC，包含 1 次冷列表、100 组修改主题再读列表、20 次读历史。三组内容摘要在两侧完全一致。下表是端到端 RPC 耗时，单位毫秒，未计入屏幕绘制。首读样本只有 5 个，其 p95 等于最大值。 / Five alternating pairs per size on the same host. Each side ran 221 business RPCs per round, one cold list, 100 topic changes each followed by a list, and 20 history reads. All three content digests matched. Times are end-to-end RPC milliseconds, excluding paint. With five cold reads p95 is the maximum.

| 会话 / Sessions | 操作 / Operation | 每侧 n / side | p50 | p95 | 最小–最大 / Min–max |
|---:|---|---:|---:|---:|---|
| 10 | 首读 / First | 5 | 7.94 → 5.51 | 12.90 → 7.62 | 4.57–12.90 → 5.41–7.62 |
| 10 | 更新 / Update | 500 | 8.43 → 7.30 | 20.02 → 19.03 | 3.74–34.12 → 3.80–27.66 |
| 10 | 切换 / Switch | 100 | 2.84 → 3.09 | 6.67 → 8.56 | 1.30–14.15 → 1.69–13.46 |
| 100 | 首读 / First | 5 | 57.56 → 32.64 | 72.87 → 46.20 | 50.21–72.87 → 24.70–46.20 |
| 100 | 更新 / Update | 500 | 48.26 → 31.06 | 75.57 → 43.51 | 21.71–102.42 → 20.37–84.88 |
| 100 | 切换 / Switch | 100 | 3.83 → 4.35 | 11.66 → 10.76 | 2.38–20.58 → 2.52–19.67 |
| 1000 | 首读 / First | 5 | 365.81 → 204.64 | 486.97 → 285.73 | 312.79–486.97 → 164.83–285.73 |
| 1000 | 更新 / Update | 500 | 334.94 → 203.88 | 536.75 → 289.09 | 167.22–666.24 → 132.01–393.66 |
| 1000 | 切换 / Switch | 100 | 3.54 → 4.70 | 7.03 → 12.56 | 2.11–21.70 → 2.25–16.22 |

| 会话 / Sessions | 服务端峰值 RSS MiB / Peak RSS MiB | 结果摘要前缀 / Digest prefix |
|---:|---:|---|
| 10 | 256.66 → 282.92 | 61bde0ad6fff |
| 100 | 296.19 → 292.53 | cfdd29ffa3b6 |
| 1,000 | 375.80 → 381.31 | f8ebe40c1d9c |

千会话首读中位数下降 44.1%，更新 p95 下降 46.1%。三种规模的切换中位数都上升，千会话切换 p95 增加 5.53 ms，峰值 RSS 增加 5.51 MiB。未达到百倍提速。部分采样与另一工作树编译重叠。前版 4787ad879d 五轮千会话更新 p95 为 487.55 → 299.80 ms，切换 p95 为 9.62 → 10.31 ms。两轮对照的切换开销有波动。 / At 1,000 sessions cold median fell by 44.1% and update p95 fell by 46.1%. Median switch time rose at every size. At 1,000 sessions switch p95 increased by 5.53 ms and peak RSS by 5.51 MiB. The 100× target was missed. Some samples overlapped another build. Five earlier pairs on 4787ad879d measured 487.55 → 299.80 ms for update p95 and 9.62 → 10.31 ms for switch p95 at 1,000 sessions. The switch penalty varied between runs.

另在 cc4e17de39 与基线上使用 GDB 追踪 SQLite，首次 step 计一次，reset 或 finalize 后重新计数。每个规模每侧 6 次列表、5 次主题修改、1 次历史。候选 18 次列表各新增 1 次批量已读查询，3 次历史各新增 1 次运行边界和 1 次已读查询。10 会话列表总数 3 → 4，历史 8 → 10。后台 SQL 混入大规模采样，故不据此归因全部延迟。 / Separate GDB trace on cc4e17de39 and base counted the first SQLite step until reset or finalize. Per size and side, six lists, five topic edits and one history. All 18 candidate lists added one batch receipt query. All three history reads added a marker and a receipt query. Ten-session totals were 3 → 4 for list and 8 → 10 for history. Background SQL affected larger runs. The trace does not isolate latency causes.

## 验证范围 / Verification scope

- 最终版 5893af687f 以锁文件构建。并发与 Auto 双通道脚本分别通过，用时 6.05 和 6.04 秒。验证同账号同步、另一账号仍未读、私聊拒绝、重复确认、直接命令、撤销网络（1001）、IPC 继续工作及重启保留。 / Locked build passed. Live chat and Auto dual-transport checks passed in 6.05 and 6.04 s. Verified account sync, other-account isolation, private access denial, repeat receipts, direct commands, network withdrawal (1001), continued IPC and restart.
- 协议测试 461/461、客户端 79/79、Web 宿主 54/54，TUI 与 Panel 类型检查通过。登记和授权隔离夹具 67/67，四线程 1,000 次登记，3,000 次版本变化。 / Protocol 461/461, client 79/79 and Web host 54/54. TUI and Panel checks passed. Registry and authorization fixtures passed 67/67 with 1,000 registrations and 3,000 transitions across four threads.
- Chrome 的 Web 目标加载真实 Sessions 组件和固定数据，分别检查 1000×740 与 390×844。间隔 280 ms 的两帧只有 16×16 转圈区域变化。Panel 测试另用宿主替身验证标记名称、减少动态效果下的展示、失焦和上翻。未录制原生桌面全窗口。 / Chrome rendered the real Sessions component with fixture data at 1000×740 and 390×844. Only the 16×16 spinner changed in frames 280 ms apart. Panel host tests separately cover badge names, display with reduced motion, blur and scrollback. No full native desktop capture.
- RPC 和工具连线通过。两侧事件检查均报告 SubAgentTreeUpdate 缺少生产端。排除本地忽略的图谱后，文档检查 661 → 640 个错误、双方 24 项提示，无新增，环境缺少 just。纠正了准入顺序、旧 WebChat 入口和过时的 session 方法名。 / RPC and tool audits passed. Both event audits reported no production source for SubAgentTreeUpdate. Excluding ignored local graphs, doc audit failures fell from 661 to 640 with 24 advisories on both sides, no new failures and just unavailable. Corrected admission order, obsolete WebChat paths and stale session method names.

### Panel 全量与复测 / Panel suite and replay

修复前两轮与其他工作树的编译部分重叠，使用相同的测试时限。 / Both pre-fix runs used the same timeouts and overlapped builds in other checkouts.

| 命令 / Command | 通过 / Passed | 复测 / Replay |
|---|---:|---|
| `nsh test interfaces/panel -j2` | 710/716 | 单独执行失败项 6/6 / all six passed separately |
| `nsh test interfaces/panel -j1` | 709/716 | 首次单跑 6/7，新增 Chat activity 11/11 / six of seven on first replay, 11/11 activity cases |
| 修复后 / After · `nsh test interfaces/panel -j2` | 716/716 | 16m 16s · JUnit 0 errors, 0 skipped |
| 修复后 / After · `nsh test interfaces/panel -j1` | 716/716 | 13m 40s · JUnit 0 errors, 0 skipped |

串行失败分布为 Dashboard 两项、Gateway Memory、Vault、Extensions 和 Chat 两项。Chat 的旧查询迟到用例首次单跑仍未在 5 秒内看到 Build answer，随后基线与候选分别在两种并发度下复测，各 4/4。另一项执行级别回执用例单跑通过。两项用例的临时对照中，开启减少动态效果通过 20/20，只替换时钟通过 7/8，执行级别用例一次超时。保留原超时与断言。复测用 NSH 重打包相同 TSX 并复用已编译测试程序。 / Serial failures spanned Dashboard (two), Gateway Memory, Vault, Extensions and Chat (two). The stale existence reply case missed Build answer within five seconds on the first replay. Base and candidate subsequently passed 4/4 each across both job counts. The execution-tier receipt case passed the first replay. A temporary comparison of those two tests passed 20/20 with reduced motion and 7/8 with a virtual clock alone, including one execution-tier timeout. Assertions and timeouts are unchanged. NSH rebundled the TSX and reused the built runner for focused checks.

**12 月 13 日复验 / December 13 follow-up**

NSH 0.8.0 在执行等待操作期间可以接收宿主请求并等待处理器返回。测试又要等这个操作完成才释放请求，双方形成循环等待。受控复现时，Dashboard 请求已进入处理器，直到 30 秒超时测试都没有走到释放步骤。另一个问题是同时发起点击和观察时，观察可能先拿到驱动锁。

NSH 0.8.0 can process a host request inside a wait step and wait for the handler to return. The test then waits for the step before releasing the handler. A controlled Dashboard replay entered the handler and timed out after 30 seconds before reaching the release. A separate race allowed an observation to acquire the driver lock before the click it depended on.

[Panel 用例 / Panel tests](../../../interfaces/panel/App.test.tsx) 和 [Extensions](../../../interfaces/panel/modules/Extensions.test.tsx) 改为等待处理器报告已进入，检查请求后再依次执行操作。旧查询迟到用例分别等侧栏和当前会话的两次列表请求进入，保持两次回复挂起后切换会话。测试名称和超时不变。复现组 13 项各跑两次通过 26/26，受影响的 App 用例 87/87，Extensions 定向 3/3。同期 Chat 和 Auto 双通道各 8.05 秒，Web 宿主 54/54，Panel 检查通过。后续明确了网络通知的投递范围，性能表使用重建的服务。

Tests now await handler entry directly, assert the request and order dependent operations. The stale reply test holds both list responses from the sidebar and open conversation before switching. Test names and timeouts are unchanged. Replaying 13 cases twice passed 26/26, affected App cases passed 87/87 and targeted Extensions cases passed 3/3. Chat and Auto dual-transport checks passed in 8.05 s each, the Web host passed 54/54 and the Panel check passed. The benchmark above uses the server rebuilt after making network notification visibility explicit.

### Core 原生库测试 / Native Core library tests

前三次构建在测试启动前触发内存保护，均退出 −15。下表记录触发时的可用内存和剩余交换空间。第三次开工时没有其他 rustc，可用内存约 12 GiB。 / The first three attempts exited with −15 under the local memory guard before tests started. The third began with about 12 GiB available and no other rustc process.

| 构建 / Build | 可用内存 / Available KiB | 剩余交换 / Free swap KiB |
|---|---:|---:|
| native3 | 298,460 | 1,957,868 |
| native4 · debug=0 | 1,051,272 | 1,672,232 |
| native5 · debug=0 | 0 | 1,650,516 |

12 月 13 日使用隔离工作树的临时文件承载 rustc 的部分内存映射。只对 alephcore 库测试的编译进程生效。测试程序直接运行，内存保护和断言保持原样。此方式有额外磁盘写入，未纳入仓库或 CI。托管 CI 未运行。 / On December 13 a local wrapper backed selected rustc memory mappings with an unnamed temporary file in the worktree. Only compilation of the alephcore library tests used it. Test binaries ran directly with the original assertions and pressure guard. This adds disk writes. The wrapper stays outside the repository and CI. Hosted CI was not run.

首个成功构建用时 56 分 35 秒。原生定向测试 65/69，新增活动测试逐名核对为 21/21，运行集另跑 8/8。四个失败均在 [RPC 方法清单](../../../src/gateway/method_census.rs)。用基线的扫描器、角色表、调度和源码扫描模块独立重放，复现同四项失败（2/6）。修正后识别 MCP 提供商注册宏、协议常量和桌面方法数组，并补录此前遗漏的角色分类。隔离反例中，未知工作区方法、未知数组成员和失效权限前缀均触发失败。[共享扫描器](../../../src/gateway/source_census.rs) 也能按文件解析分组导入的 TOPIC，避免把不同模块的同名常量混为一项。运行时权限未变。

The first successful build took 56m 35s. Native checks passed 65/69, including all 21 added activity tests verified by name. A separate running-set pass succeeded 8/8. Replaying the baseline census, role, lane and source modules in isolation reproduced the same four RPC census failures (2/6). The census now follows MCP provider macros, protocol constants and desktop arrays and records missing role decisions. Negative fixtures rejected an unresolved workspace method, an unresolved array element and a stale permission prefix. The shared scanner resolves grouped TOPIC imports per file. Runtime authorization is unchanged.

扩展复验 86/87，唯一失败来自 [网络监听器](../../../src/gateway/server/network_listener.rs) 的 `gateway.network.changed`。它只发布空载荷刷新通知，此前由默认全局规则投递。现由 [事件可见性](../../../src/gateway/event_visibility.rs) 显式分类，管理员设置仍需独立鉴权。最终版 `5893af687f` 构建耗时 40 分 02 秒，定向原生测试 32.25 秒，**88 通过，0 失败，0 忽略**。按名称比对，包含全部 21 个新增活动测试、8 个运行集测试、7 个 RPC 方法清单和 9 个事件帧清单测试。另有 21,803 项在过滤范围外。独立事件脚本仍缺少 SubAgentTreeUpdate 生产端，它和通过的 `run.subagent_tree` 主题扫描是两项检查。

The expanded run passed 86/87. The listener's null `gateway.network.changed` invalidation relied on default global delivery. Event visibility now declares that audience explicitly. Reading settings still requires separate authorization. The final build at 5893af687f took 40m 02s. The native selection ran in 32.25s with **88 passed, 0 failed and 0 ignored**. Name checks included all 21 new activity cases, eight running-set cases, seven RPC census cases and nine frame census cases. The filters excluded 21,803 other tests. The independent event script still reports a missing SubAgentTreeUpdate producer. The raw `run.subagent_tree` topic check passed.

构建代价较高。最终构建运行 33 分 46 秒时，Linux 已为 rustc 进程累计记账 217,881,432,064 字节写入。此为进程 I/O 采样下限，不能据此推算固态盘物理写入量。 / The final build was I/O intensive. At 33m 46s Linux reported 217,881,432,064 bytes in the rustc process write counter. This is a lower bound on accounted process I/O. It does not measure physical SSD writes.

## 规模 / Size

| 同一组改动文件，物理行 / Same changed files, physical lines | Base | Candidate |
|---|---:|---:|
| Rust 产品 / production | 31,300 | 32,260 |
| Panel 产品 / production | 6,799 | 7,121 |
| 产品合计 / production total | 38,099 | 39,381 |
| 独立测试和 QA / separate tests and QA | 24,422 | 25,398 |
| 内嵌测试 / embedded tests | 25,547 | 26,604 |

产品行数增加 1,282 行（3.36%），未达到减半目标。按两端改动文件的并集统计，排除文档、CI 和生成物。Rust 语法树拆分内嵌测试。复验时按父模块的 cfg(test) 把两个清单文件整体计入测试，前次两侧各计入产品的 36 行文件头随之移除。 / Production grew by 1,282 lines (3.36%). The halving target was missed. Count the union of changed paths on both revisions, excluding docs, CI and generated files. Rust syntax trees separate inline tests. Both census files are entirely test-only under their parent module. Reclassifying them removes 36 header lines previously counted as production on each side.
