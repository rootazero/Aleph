# 桌面项目工作目录实测 / Desktop project directory verification

2026-12-14 · [设计 / Design](../specs/2026-12-14-desktop-project-cwd-design.md) · [计划 / Plan](../plans/2026-12-14-desktop-project-cwd.md) · [协议 / Protocol](../../reference/SESSION_SERVICE.md#session-directory)

## 结论 / Findings

十对发布版运行都完成了各自支持的场景。原版每次都返回缺少 `sessions.directory` 的错误。新版十次都在同一 Core 上完成离线桌面启动、启用 Gateway、配对 Web 与 IPC 并发、关闭网络后继续 IPC，以及重启后在 B 写文件。模拟模型请求实际工具调用，文件系统、沙箱、桌面连接、WSS、数据库和服务器均为真实组件。测试没有评估自然语言识别准确率。

Each of ten paired trials completed its supported scenarios. The original returned method-not-found for `sessions.directory` in every trial. The candidate started offline, enabled Gateway, ran paired Web and IPC concurrently, continued IPC after network shutdown and wrote into B after restart. The model was scripted. The server, filesystem, sandbox, desktop transport, WSS and database were real. Natural-language recognition accuracy was outside the measurement.

- 两批各五对，并发完成耗时中位数分别为 1855.22 → 1822.48 ms、1852.40 → 1486.81 ms。合并中位数降低 365.59 ms，p95 增加 5.90 ms。另有编译任务并发，批间差异大，不能据此判定稳定增益。十项可比耗时均未达百倍。 / Median concurrent completion moved from 1855.22 to 1822.48 ms and 1852.40 to 1486.81 ms across two batches of five pairs. The pooled median fell by 365.59 ms and p95 rose by 5.90 ms. Batch variation and concurrent compilation limit attribution. None of ten comparable latencies reached 100×.
- [计数脚本](../../../qa/project_cwd/measure.py)合并[固定路径](../../../qa/project_cwd/paths.txt)与实际改动文件，统计非空行，分开 Rust 注释和内嵌测试。生产代码 58,095 → 61,876（+6.51%），未减半。测试 97,416 → 102,504，生成代码 0 → 0。 / The counter combines frozen and changed paths at `33f441ff39`, separates Rust comments and inline tests and skips blanks. Production grew 6.51% from 58,095 to 61,876 lines, missing the halving target. Tests grew from 97,416 to 102,504. Both revisions had zero generated lines in scope.
- 清理了首轮完成后异步覆盖目录、Panel 按连接记忆并逐轮重发目录、TUI 自定义首发包装。旧客户端单轮覆盖保持兼容。 / Removed late first-turn path stamping, Panel connection-local overrides on every send and a TUI request wrapper. Legacy per-turn overrides remain supported.

## 行为 / Behavior

| 验证 / Check | 结果 / Result |
| --- | --- |
| 双通道 / [Dual transport](../../../qa/project_cwd/dual.py) | 10/10。文件工具和子进程均使用所选目录，旧版文件工具写入 output/documents。纠错、确认新建、删除后拒绝、重置、房间回归通过。 / Both file and shell tools used the selection. Legacy files used output/documents. Suggestions, confirmed creation, missing directories, reset and room checks passed. |
| 授权与续跑 / Consent and continuation | 每次仅聊天连接的路径、执行和目录通知数量均为 0。拒绝后保持 A。批准时同一条用户消息对应同一运行编号，A 和 B 各一次启动，只有一次结束。同批其他工具未落盘。 / Chat-only clients received zero paths, executions and directory notices. Denial kept A. Approval recorded one user message, one run ID, two starts and one finish. Sibling writes did not occur. |
| [目录资源 / Resources](../../../qa/project_cwd/resources.py) | 5 轮共 20 次真实读取，每轮依次取到子层、其他项目、父层、子层的技能。兄弟目录未注入。真实重载后插件仍未获授权，换项目后不可见。每轮日志有两个分区，根目录与子目录共享。未启用长期记忆写入。 / All five trials read the correct skills in child, other project, parent and child order. Sibling instructions stayed out. Reload retained the blocked plugin. Switching hid it. Each journal had two partitions with root and child sharing one. Long-term writes were off. |
| [排队 / Queue](../../../qa/project_cwd/switches.py) | 在 A 排队，切到 B，确认提交者看到原始目录 A，任务写入 A，会话保持 B。 / The submitter saw the queued directory A after switching to B. The draft wrote into A while the session retained B. |
| [独立切换 / Isolated switches](../../../qa/project_cwd/switches.py) | 每通道 40 次，交替顺序，逐次验证目录与修订号。IPC p50/p95 为 1.43/5.85 ms，Web 为 7.16/42.07 ms。Web 长尾成因未验证。 / Each transport performed 40 switches in alternating order with revision and path checks. IPC measured 1.43/5.85 ms and Web 7.16/42.07 ms at p50/p95. The Web tail remains unexplained. |
| 客户端 / Clients | Panel 752 通过。真实 Chrome 加载目录组件，模拟 IPC，宽度 390 和 1100。TUI 656 通过，2 忽略，模拟 Gateway 的终端检查覆盖 48、96、120 列。协议 486 通过，2 忽略。 / Panel passed 752 tests. Chrome rendered the directory components at 390 and 1100 px with simulated IPC. TUI passed 656 with two ignored and terminal checks at 48, 96 and 120 columns against a mock Gateway. Protocol passed 486 with two ignored. |
| Core 定向 / Focused | `33f441ff39` 通过 611 项，过滤 21,614 项。嵌套调用调试测试在 2 和 3 MiB 栈溢出，4 和 8 MiB 通过，定向套件使用 8 MiB。 / All 611 focused tests passed with 21,614 filtered. The debug nested-dispatch test overflowed at 2 and 3 MiB and passed at 4 and 8 MiB. The focused suite used 8 MiB. |
| Core 库全量 / Library suite | 22,178 通过，1 失败，46 忽略。唯一失败是[搜索配置写入](../../../src/gateway/handlers/search_config/test.rs)未调用热更新的[检查](../../../src/config/live_apply.rs)。从原版和新版分别提取并执行同一检查，均报告 `test.rs saves [search]`。两文件未改动。 / 22,178 passed, one failed and 46 were ignored. The search settings handler failed the live-apply check. Running the extracted check from each revision independently reproduced the same result. Neither file changed. |
| 文档 / Documentation | 原版与新版文档审计各有 648 项既有失败和 24 项提示。事件审计均报告 `SubAgentTreeUpdate` 缺少生产者。未跑托管 CI 或其他操作系统。 / Both revisions had 648 existing documentation failures and 24 advisories. Both event audits reported a missing producer for `SubAgentTreeUpdate`. Hosted CI and other platforms were outside this run. |

## 两组各五对 / Two batches of five pairs

每对按原版、新版顺序运行，Linux x86_64，18 个逻辑处理器。每次使用隔离 HOME。分位数按最近秩，十次的 p95 是最大值。倍数为每批原版 p50 除以新版 p50。横线表示缺少可比样本。首次和再次切换是同一 Web 连接到 B、回 A 的往返，含事件投递竞争。峰值是 Linux VmHWM，公共阶段与扩展场景分开。 / Each pair ran original then candidate on Linux x86_64 with 18 logical processors and fresh profiles. Nearest rank makes p95 the maximum at ten trials. Multipliers divide each original median by its candidate median. Dashes mark incomparable observations. First and warm switches are Web round trips to B and back to A, including concurrent event delivery. Linux VmHWM is sampled separately for common and extended workloads.

| 指标 / Metric | 原版 / Base p50 / p95 | 新版 / Candidate p50 / p95 | 第 1 批 / 第 2 批 · Batch 1 / 2 |
| --- | ---: | ---: | ---: |
| concurrent_ms | 1852.40 / 1890.45 | 1486.81 / 1896.35 | 1.02× / 1.25× |
| continue_complete_ms | — | 1863.54 / 1909.06 | — |
| continue_first_tool_result_ms | — | 1364.41 / 1383.15 | — |
| continue_prompt_ms | — | 444.33 / 454.61 | — |
| deny_complete_ms | — | 547.80 / 563.24 | — |
| deny_prompt_ms | — | 440.06 / 453.62 | — |
| extended_peak_rss_MiB | — | 256.46 / 271.02 | — |
| extended_restart_ms | — | 226.05 / 350.68 | — |
| first_switch_ms | — | 1.55 / 3.15 | — |
| ipc_complete_ms | 1801.13 / 1843.23 | 1444.88 / 1896.23 | 1.00× / 1.25× |
| ipc_first_tool_result_ms | 1296.15 / 1329.94 | 929.77 / 1356.66 | 1.00× / 1.39× |
| ipc_prompt_ms | 476.19 / 851.04 | 453.24 / 857.07 | 1.87× / 1.03× |
| legacy_restart_ms | 227.13 / 242.37 | — | — |
| member_complete_ms | — | 511.50 / 540.59 | — |
| member_prompt_ms | — | 446.37 / 458.92 | — |
| offline_complete_ms | 500.08 / 538.47 | 495.23 / 529.48 | 1.03× / 0.99× |
| offline_prompt_ms | 462.64 / 486.85 | 459.24 / 481.68 | 1.02× / 1.00× |
| peak_rss_MiB | 209.02 / 211.82 | 214.88 / 223.33 | — |
| restored_complete_ms | — | 1402.96 / 1463.60 | — |
| restored_first_tool_result_ms | — | 889.67 / 922.42 | — |
| restored_prompt_ms | — | 455.93 / 479.63 | — |
| room_complete_ms | — | 1363.82 / 1397.69 | — |
| room_first_tool_result_ms | — | 864.42 / 877.75 | — |
| room_prompt_ms | — | 437.33 / 458.79 | — |
| startup_ms | 234.31 / 274.93 | 227.06 / 295.56 | 1.09× / 0.96× |
| warm_switch_ms | — | 41.02 / 42.04 | — |
| web_complete_ms | 1852.13 / 1890.21 | 1486.51 / 1876.21 | 1.02× / 1.25× |
| web_first_tool_result_ms | 1299.98 / 1332.55 | 931.23 / 1335.81 | 1.00× / 1.39× |
| web_prompt_ms | 467.21 / 858.45 | 464.89 / 856.07 | 1.03× / 1.01× |


## 复现过的边界 / Reproduced edge cases

- 旧版 Panel 的工作目录只在当前连接中保留，服务端能返回历史路径。旧文档将二者等同，还将路径写入归给 `sessions.patch`。现在会话目录由 `sessions.directory` 和兼容入口写入，重连按修订号重读。 / The old Panel kept a connection-local selection while the server exposed a historical path. The previous references equated them and attributed path writes to `sessions.patch`. Directory changes use `sessions.directory` and the compatibility handler. Clients re-read the binding on reconnect.
- 沙箱可留下空的 `.git` 目录，曾使嵌套项目在下次运行时失效。普通仓库现在检查 `.git/HEAD`，链接工作树检查管理目录、HEAD 和已有反向指针。队列与恢复测试复用同一份仓库标记夹具。 / An empty sandbox mount point changed the detected root on the next turn. Directory markers now require HEAD. Linked worktrees validate the admin directory, HEAD and any existing backlink. Replay and retry fixtures share the marker setup.
- 系统工具链探测在受监听的临时主目录写入 TOML，导致技能读取期间额外重载，五轮失败三轮。仅将测试工具链目录移到监听范围外，保留主动重载，修正后五轮全过。实际资源并发变化仍会使过期调用失败。 / Toolchain probes wrote TOML inside the watched test home. Three of five trials failed during extra reloads. Moving only the fixture's toolchain directories outside the watch scope kept deliberate reloads active. Five subsequent trials passed. Live catalog changes can still invalidate stale operations.

- 全量测试发现未选择项目时个人会话的近期对话读取位置与历史写入位置不符。现在等待写入和读取共用分区选择，未选择项目时沿用原 Agent 与会话键，显式项目使用个人项目分区。两条原有反射测试和目录隔离断言均通过。 / Full testing caught a legacy transcript lookup regression in personal sessions. Flush and retrieval share the same partition selector. The legacy path keeps the original agent and session key. Explicit selections use a private project partition. Both reflection paths and the directory isolation checks passed.

## 复跑 / Reproduction

原版 `73d303f437` 和新版 `33f441ff39` 在独立工作树使用相同 release 配置及仅供编译器用的磁盘临时映射。两端均未嵌入子模块内容，项目技能测试另行提供真实技能提供程序及临时项目。Core 库全量测试单独检出锁定的 skills 与 plugins，分离 HOME 和 ALEPH_HOME，使用私有短路径和 256 MiB 调试栈。 / Both release builds used the same profile, disk-backed compiler scratch space and no bundled submodule content. The project resource probe supplied a real skills provider and temporary projects. The separate Core library suite included the pinned skills and plugins, distinct private short paths for HOME and ALEPH_HOME and a 256 MiB debug stack.

| SHA-256 | aleph-server |
| --- | --- |
| 73d303f437 | b6d87304f79e7558e9f5acad09782baf85474b9194158584d1f37965e0dae920 |
| 33f441ff39 | 30ddcce949294fdf2d8ae18e48577e5c17f59b5e5f54a39713cf8709ad0c9ebc |

```bash
cargo build --locked --release -j1 -p alephcore --bin aleph-server
cargo build --locked --release -j1 -p aleph-sandbox-provider -p aleph-skills-provider
bash scripts/stage_dev_provider.sh release sandbox
python3 -m unittest discover -s qa/project_cwd
uv run qa/project_cwd/dual.py --binary "$CANDIDATE" --out "$OUT/live"
uv run qa/project_cwd/resources.py --binary "$CANDIDATE" --skills "$SKILLS" --out "$OUT/resources"
uv run qa/project_cwd/switches.py --binary "$CANDIDATE" --out "$OUT/queue" --queue
for batch in 1 2; do
  uv run qa/project_cwd/measure.py --base "$BASE" --candidate "$CANDIDATE" --candidate-rev 33f441ff39 --pairs 5 --out "$OUT/ab$batch"
  uv run qa/project_cwd/switches.py --binary "$CANDIDATE" --out "$OUT/switches$batch"
done
```
