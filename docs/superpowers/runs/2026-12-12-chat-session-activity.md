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
nsh test interfaces/panel -j2
node --test interfaces/panel/web/host.test.mjs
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

### Desktop IPC · 0960cf194f → 4787ad879d

同机五轮交替。每规模每侧每轮 221 个业务 RPC，包含 1 次冷列表、100 组修改主题再读列表、20 次读历史。三组内容摘要在两侧完全一致。下表是端到端 RPC 耗时，单位毫秒，未计入屏幕绘制。首读样本只有 5 个，其 p95 等于最大值。 / Five alternating pairs per size on the same host. Each side ran 221 business RPCs per round, one cold list, 100 topic changes each followed by a list, and 20 history reads. All three content digests matched. Times are end-to-end RPC milliseconds, excluding paint. With five cold reads p95 is the maximum.

| 会话 / Sessions | 操作 / Operation | 每侧 n / side | p50 | p95 | 最小–最大 / Min–max |
|---:|---|---:|---:|---:|---|
| 10 | 首读 / First | 5 | 7.49 → 6.36 | 9.51 → 8.46 | 6.27–9.51 → 4.16–8.46 |
| 10 | 更新 / Update | 500 | 11.00 → 9.42 | 22.90 → 20.76 | 4.41–31.52 → 4.99–29.81 |
| 10 | 切换 / Switch | 100 | 3.24 → 3.73 | 7.39 → 11.78 | 1.77–12.43 → 2.06–16.19 |
| 100 | 首读 / First | 5 | 55.61 → 34.80 | 70.29 → 36.28 | 34.43–70.29 → 23.93–36.28 |
| 100 | 更新 / Update | 500 | 47.04 → 30.63 | 71.88 → 44.69 | 18.52–98.85 → 16.44–54.48 |
| 100 | 切换 / Switch | 100 | 3.71 → 4.51 | 8.89 → 11.36 | 2.23–13.48 → 2.80–15.38 |
| 1000 | 首读 / First | 5 | 416.17 → 225.79 | 450.40 → 311.34 | 356.31–450.40 → 220.25–311.34 |
| 1000 | 更新 / Update | 500 | 366.44 → 205.96 | 487.55 → 299.80 | 180.07–612.04 → 143.62–406.01 |
| 1000 | 切换 / Switch | 100 | 3.81 → 4.81 | 9.62 → 10.31 | 2.13–16.26 → 2.74–25.60 |

| 会话 / Sessions | 服务端峰值 RSS MiB / Peak RSS MiB | 结果摘要前缀 / Digest prefix |
|---:|---:|---|
| 10 | 257.41 → 279.79 | 61bde0ad6fff |
| 100 | 290.36 → 294.28 | cfdd29ffa3b6 |
| 1,000 | 347.11 → 380.42 | f8ebe40c1d9c |

千会话首读中位数为原来的 54.3%，更新 p95 为原来的 61.5%。三种规模的切换中位数和峰值 RSS 都上升。未达到百倍提速。部分采样与其他工作树编译重叠，另一轮候选 cc4e17de39 的千会话更新 p95 为 570.50 → 312.08 ms，切换 p95 为 8.54 → 16.23 ms。不要把单轮尾部延迟当作恒定开销。 / At 1,000 sessions cold median and update p95 fell to 54.3% and 61.5% of base. Median switch time and peak RSS rose at every size. No 100× speedup. Some samples overlapped a build in another checkout. A previous five-pair run on cc4e17de39 measured 570.50 → 312.08 ms update p95 and 8.54 → 16.23 ms switch p95 at 1,000 sessions. Tail differences vary between runs.

另在 cc4e17de39 与基线上使用 GDB 追踪 SQLite，首次 step 计一次，reset 或 finalize 后重新计数。每个规模每侧 6 次列表、5 次主题修改、1 次历史。候选 18 次列表各新增 1 次批量已读查询，3 次历史各新增 1 次运行边界和 1 次已读查询。10 会话列表总数 3 → 4，历史 8 → 10。后台 SQL 混入大规模采样，故不据此归因全部延迟。 / Separate GDB trace on cc4e17de39 and base counted the first SQLite step until reset or finalize. Per size and side, six lists, five topic edits and one history. All 18 candidate lists added one batch receipt query. All three history reads added a marker and a receipt query. Ten-session totals were 3 → 4 for list and 8 → 10 for history. Background SQL affected larger runs. The trace does not isolate latency causes.

## 验证范围 / Verification scope

- 最终版 4787ad879d 以锁文件构建。并发与 Auto 双通道脚本分别通过，用时 8.07 和 8.06 秒。验证同账号同步、另一账号仍未读、私聊拒绝、重复确认、直接命令、撤销网络（1001）、IPC 继续工作及重启保留。 / Locked build passed. Live chat and Auto dual-transport checks passed in 8.07 and 8.06 s. Verified account sync, other-account isolation, private access denial, repeat receipts, direct commands, network withdrawal (1001), continued IPC and restart.
- 协议测试 461/461、客户端 79/79、Web 宿主 54/54，TUI 与 Panel 类型检查通过。登记和授权隔离夹具 67/67，四线程 1,000 次登记，3,000 次版本变化。 / Protocol 461/461, client 79/79 and Web host 54/54. TUI and Panel checks passed. Registry and authorization fixtures passed 67/67 with 1,000 registrations and 3,000 transitions across four threads.
- Chrome 的 Web 目标加载真实 Sessions 组件和固定数据，分别检查 1000×740 与 390×844。间隔 280 ms 的两帧只有 16×16 转圈区域变化。Panel 测试另用宿主替身验证标记名称、减少动态效果下的展示、失焦和上翻。未录制原生桌面全窗口。 / Chrome rendered the real Sessions component with fixture data at 1000×740 and 390×844. Only the 16×16 spinner changed in frames 280 ms apart. Panel host tests separately cover badge names, display with reduced motion, blur and scrollback. No full native desktop capture.
- RPC 和工具连线通过。两侧事件检查均报告 SubAgentTreeUpdate 缺少生产端。排除本地忽略的图谱后，文档检查 661 → 640 个错误、双方 24 项提示，无新增，环境缺少 just。纠正了准入顺序、旧 WebChat 入口和过时的 session 方法名。 / RPC and tool audits passed. Both event audits reported no production source for SubAgentTreeUpdate. Excluding ignored local graphs, doc audit failures fell from 661 to 640 with 24 advisories on both sides, no new failures and just unavailable. Corrected admission order, obsolete WebChat paths and stale session method names.

### Panel 全量与复测 / Panel suite and replay

最终源码使用同一测试时限。两轮都和其他工作树的编译部分重叠，未证实编译是失败原因。 / Same timeouts on final sources. Both runs overlapped other builds. These observations do not prove causality.

| 命令 / Command | 通过 / Passed | 复测 / Replay |
|---|---:|---|
| `nsh test interfaces/panel -j2` | 710/716 | 单独执行失败项 6/6 / all six passed separately |
| `nsh test interfaces/panel -j1` | 709/716 | 首次单跑 6/7，新增 Chat activity 11/11 / six of seven on first replay, 11/11 activity cases |

串行失败分布为 Dashboard 两项、Gateway Memory、Vault、Extensions 和 Chat 两项。Chat 的旧查询迟到用例首次单跑仍未在 5 秒内看到 Build answer，随后基线与候选分别在两种并发度下复测，各 4/4。另一项执行级别回执用例单跑通过。两项用例的临时对照中，开启减少动态效果通过 20/20，只替换时钟通过 7/8，执行级别用例一次超时。保留原超时与断言。复测用 NSH 重打包相同 TSX 并复用已编译测试程序。全量仍有间歇失败，未确定根因。 / Serial failures spanned Dashboard (two), Gateway Memory, Vault, Extensions and Chat (two). The stale existence reply case missed Build answer within five seconds on the first replay. Base and candidate subsequently passed 4/4 each across both job counts. The execution-tier receipt case passed the first replay. A temporary comparison of those two tests passed 20/20 with reduced motion and 7/8 with a virtual clock alone, including one execution-tier timeout. Assertions and timeouts are unchanged. NSH rebundled the TSX and reused the built runner for focused checks. Full-suite intermittency remains unresolved.

### Core 原生库测试 / Native Core library tests

`cargo test --locked -j1 -p alephcore --lib -- activity_ …` 的测试程序未构建完成。第一次内存保护触发时可用内存和剩余交换空间分别为 298,460 和 1,957,868 KiB。最终版增加 `--config 'profile.test.package.alephcore.debug=0'` 重试，另一工作树也在编译，保护触发时分别为 1,051,272 和 1,672,232 KiB。两次均由本地保护进程终止，退出状态 −15，未运行原生库测试。上述服务进程测试和隔离模块测试只证明各自覆盖的路径。新增 Linux CI 步骤未在托管平台执行。

The native test binary did not finish building. The local guard stopped the first build with 298,460 KiB of available memory and 1,957,868 KiB of swap free. A final retry with test-package debug information disabled overlapped another checkout’s build. The guard recorded 1,051,272 and 1,672,232 KiB respectively. Both builds exited with −15 before any library tests ran. Live server checks and isolated module tests only establish their own coverage. The new Linux CI step has not run on a hosted runner.

## 规模 / Size

| 同一组改动文件，物理行 / Same changed files, physical lines | Base | Candidate |
|---|---:|---:|
| Rust 产品 / production | 31,336 | 32,294 |
| Panel 产品 / production | 6,799 | 7,121 |
| 产品合计 / production total | 38,135 | 39,415 |
| 独立测试和 QA / separate tests and QA | 22,617 | 23,550 |
| 内嵌测试 / embedded tests | 26,449 | 27,500 |

产品行数增加 1,280 行（3.36%）。用 Rust 语法树分离测试，排除文档、CI、生成物及测试。未达到行数减半目标。 / Production grew by 1,280 lines (3.36%). Separate Rust tests by syntax tree and exclude documentation, CI, generated output and tests. The halving target was missed.
