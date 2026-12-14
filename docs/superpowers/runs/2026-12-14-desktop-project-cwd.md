# 桌面项目工作目录实测 / Desktop project directory verification

2026-12-14 · [设计 / Design](../specs/2026-12-14-desktop-project-cwd-design.md) · [计划 / Plan](../plans/2026-12-14-desktop-project-cwd.md) · [协议 / Protocol](../../reference/SESSION_SERVICE.md#session-directory)

## 结论 / Findings

十对发布版运行都完成了各自支持的场景。原版每次都返回缺少 `sessions.directory` 的错误。新版十次都在同一 Core 上完成离线桌面启动、启用 Gateway、配对 Web 与 IPC 并发、关闭网络后继续 IPC，以及重启后在 B 写文件。模拟模型请求实际工具调用，文件系统、沙箱、桌面连接、WSS、数据库和服务器均为真实组件。测试没有评估自然语言识别准确率。

Each of ten paired trials completed its supported scenarios. The original returned method-not-found for `sessions.directory` in every trial. The candidate started offline, enabled Gateway, ran paired Web and IPC concurrently, continued IPC after network shutdown and wrote into B after restart. The model was scripted. The server, filesystem, sandbox, desktop transport, WSS and database were real. Natural-language recognition accuracy was outside the measurement.

- 两批各五对，并发完成耗时中位数分别为 1370.32 → 1743.10 ms、1752.30 → 1747.10 ms。合并中位数相差 0.99 ms，p95 增加 26.21 ms。未观察到稳定加速，十项可比耗时均未达百倍。 / Median concurrent completion moved from 1370.32 to 1743.10 ms in the first batch and 1752.30 to 1747.10 ms in the second. Pooled medians differed by 0.99 ms and p95 rose by 26.21 ms. No consistent speedup emerged. None of ten comparable latencies reached 100×.
- [计数脚本](../../../qa/project_cwd/measure.py)合并[固定路径](../../../qa/project_cwd/paths.txt)与实际改动文件，统计非空行，分开 Rust 注释和内嵌测试。生产代码 57,974 → 61,756（+6.52%），未减半。测试 97,309 → 102,397，生成代码 0 → 0。 / The counter combines frozen and changed paths at `5820ba378e`, separates Rust comments and inline tests and skips blanks. Production grew 6.52% from 57,974 to 61,756 lines, missing the halving target. Tests grew from 97,309 to 102,397. Both revisions had zero generated lines in scope.
- 清理了首轮完成后异步覆盖目录、Panel 按连接记忆并逐轮重发目录、TUI 自定义首发包装。旧客户端单轮覆盖保持兼容。 / Removed late first-turn path stamping, Panel connection-local overrides on every send and a TUI request wrapper. Legacy per-turn overrides remain supported.

## 行为 / Behavior

| 验证 / Check | 结果 / Result |
| --- | --- |
| 双通道 / [Dual transport](../../../qa/project_cwd/dual.py) | 10/10。文件工具和子进程均使用所选目录，旧版文件工具写入 output/documents。纠错、确认新建、删除后拒绝、重置、房间回归通过。 / Both file and shell tools used the selection. Legacy files used output/documents. Suggestions, confirmed creation, missing directories, reset and room checks passed. |
| 授权与续跑 / Consent and continuation | 每次仅聊天连接的路径、执行和目录通知数量均为 0。拒绝后保持 A。批准时同一条用户消息对应同一运行编号，A 和 B 各一次启动，只有一次结束。同批其他工具未落盘。 / Chat-only clients received zero paths, executions and directory notices. Denial kept A. Approval recorded one user message, one run ID, two starts and one finish. Sibling writes did not occur. |
| [目录资源 / Resources](../../../qa/project_cwd/resources.py) | 5 轮共 20 次真实读取，每轮依次取到子层、其他项目、父层、子层的技能。兄弟目录未注入。真实重载后插件仍未获授权，换项目后不可见。每轮日志有两个分区，根目录与子目录共享。未启用长期记忆写入。 / All five trials read the correct skills in child, other project, parent and child order. Sibling instructions stayed out. Reload retained the blocked plugin. Switching hid it. Each journal had two partitions with root and child sharing one. Long-term writes were off. |
| [排队 / Queue](../../../qa/project_cwd/switches.py) | 在 A 排队，切到 B，确认提交者看到原始目录 A，任务写入 A，会话保持 B。 / The submitter saw the queued directory A after switching to B. The draft wrote into A while the session retained B. |
| [独立切换 / Isolated switches](../../../qa/project_cwd/switches.py) | 每通道 40 次，交替顺序，逐次验证目录与修订号。IPC p50/p95 为 0.93/1.19 ms，Web 为 1.58/41.35 ms。Web 长尾成因未验证。 / Each transport performed 40 switches in alternating order with revision and path checks. IPC measured 0.93/1.19 ms and Web 1.58/41.35 ms at p50/p95. The Web tail remains unexplained. |
| 客户端 / Clients | Panel 752 通过。真实 Chrome 加载目录组件，模拟 IPC，宽度 390 和 1100。TUI 656 通过，2 忽略，模拟 Gateway 的终端检查覆盖 48、96、120 列。协议 486 通过，2 忽略。 / Panel passed 752 tests. Chrome rendered the directory components at 390 and 1100 px with simulated IPC. TUI passed 656 with two ignored and terminal checks at 48, 96 and 120 columns against a mock Gateway. Protocol passed 486 with two ignored. |
| Core | 505 个定向测试通过，21,716 个过滤。测试程序编译自 `cfe96d5667`，扫描器读取当前源码。首次 4 项失败由显式注册表类型修正。后续 Git 标记、技能和重载修复另用发布版验证。 / The focused suite passed 505 tests with 21,716 filtered. Its binary predates the final fixes. The scanner read updated sources after a type annotation resolved four failures. The release exercise separately covered Git marker, skill context and reload changes. |
| Core | 在 `5820ba378e` 上 606 项定向测试全过，21,619 项过滤。调试版嵌套调用测试在 2 和 3 MiB 栈溢出，4 和 8 MiB 通过。定向套件使用 8 MiB。 / All 606 focused tests passed at `5820ba378e` with 21,619 filtered out. The debug nested-dispatch test overflowed at 2 and 3 MiB and passed at 4 and 8 MiB. The focused suite used 8 MiB. |
| 文档 / Documentation | 原版与新版文档审计各有 648 项既有失败和 24 项提示。事件审计均报告 `SubAgentTreeUpdate` 缺少生产者。未跑托管 CI 或其他操作系统。 / Both revisions had 648 existing documentation failures and 24 advisories. Both event audits reported a missing producer for `SubAgentTreeUpdate`. Hosted CI and other platforms were outside this run. |
## 两组各五对 / Two batches of five pairs

每对按原版、新版顺序运行，Linux x86_64，18 个逻辑处理器。每次使用隔离 HOME。分位数按最近秩，十次的 p95 是最大值。倍数为每批原版 p50 除以新版 p50。横线表示缺少可比样本。首次和再次切换是同一 Web 连接到 B、回 A 的往返，含事件投递竞争。峰值是 Linux VmHWM，公共阶段与扩展场景分开。 / Each pair ran original then candidate on Linux x86_64 with 18 logical processors and fresh profiles. Nearest rank makes p95 the maximum at ten trials. Multipliers divide each original median by its candidate median. Dashes mark incomparable observations. First and warm switches are Web round trips to B and back to A, including concurrent event delivery. Linux VmHWM is sampled separately for common and extended workloads.

| 指标 / Metric | 原版 / Base p50 / p95 | 新版 / Candidate p50 / p95 | 第 1 批 / 第 2 批 · Batch 1 / 2 |
| --- | ---: | ---: | ---: |
| concurrent_ms | 1745.13 / 1794.28 | 1744.14 / 1820.49 | 0.79× / 1.00× |
| continue_complete_ms | — | 1809.59 / 1870.88 | — |
| continue_first_tool_result_ms | — | 1331.67 / 1394.91 | — |
| continue_prompt_ms | — | 424.30 / 430.98 | — |
| deny_complete_ms | — | 543.06 / 593.61 | — |
| deny_prompt_ms | — | 421.59 / 435.68 | — |
| extended_peak_rss_MiB | — | 296.45 / 321.73 | — |
| extended_restart_ms | — | 191.81 / 251.61 | — |
| first_switch_ms | — | 1.00 / 1.79 | — |
| ipc_complete_ms | 1696.98 / 1758.13 | 1720.72 / 1771.27 | 0.78× / 1.02× |
| ipc_first_tool_result_ms | 1256.13 / 1269.40 | 1256.03 / 1307.83 | 0.69× / 1.00× |
| ipc_prompt_ms | 427.26 / 839.08 | 444.61 / 869.00 | 0.53× / 0.96× |
| legacy_restart_ms | 130.85 / 141.07 | — | — |
| member_complete_ms | — | 493.14 / 501.74 | — |
| member_prompt_ms | — | 428.36 / 434.30 | — |
| offline_complete_ms | 457.27 / 467.04 | 462.50 / 480.56 | 0.99× / 0.99× |
| offline_prompt_ms | 431.39 / 439.64 | 431.28 / 463.74 | 1.00× / 0.99× |
| peak_rss_MiB | 219.57 / 226.15 | 206.04 / 214.74 | — |
| restored_complete_ms | — | 1290.99 / 1325.21 | — |
| restored_first_tool_result_ms | — | 845.37 / 853.49 | — |
| restored_prompt_ms | — | 429.09 / 436.04 | — |
| room_complete_ms | — | 1307.49 / 1359.11 | — |
| room_first_tool_result_ms | — | 837.37 / 856.13 | — |
| room_prompt_ms | — | 423.84 / 435.11 | — |
| startup_ms | 134.83 / 209.78 | 130.16 / 262.83 | 1.05× / 1.01× |
| warm_switch_ms | — | 40.75 / 41.01 | — |
| web_complete_ms | 1745.00 / 1794.06 | 1744.01 / 1820.31 | 0.79× / 1.00× |
| web_first_tool_result_ms | 1253.58 / 1270.82 | 1256.38 / 1309.57 | 0.69× / 1.01× |
| web_prompt_ms | 436.70 / 832.91 | 463.21 / 828.56 | 1.01× / 1.00× |


## 复现过的边界 / Reproduced edge cases

- 旧版 Panel 的工作目录只在当前连接中保留，服务端能返回历史路径。旧文档将二者等同，还将路径写入归给 `sessions.patch`。现在会话目录由 `sessions.directory` 和兼容入口写入，重连按修订号重读。 / The old Panel kept a connection-local selection while the server exposed a historical path. The previous references equated them and attributed path writes to `sessions.patch`. Directory changes use `sessions.directory` and the compatibility handler. Clients re-read the binding on reconnect.
- 沙箱可留下空的 `.git` 目录，曾使嵌套项目在下次运行时失效。普通仓库现在检查 `.git/HEAD`，链接工作树检查管理目录、HEAD 和已有反向指针。队列与恢复测试复用同一份仓库标记夹具。 / An empty sandbox mount point changed the detected root on the next turn. Directory markers now require HEAD. Linked worktrees validate the admin directory, HEAD and any existing backlink. Replay and retry fixtures share the marker setup.
- 系统工具链探测在受监听的临时主目录写入 TOML，导致技能读取期间额外重载，五轮失败三轮。仅将测试工具链目录移到监听范围外，保留主动重载，修正后五轮全过。实际资源并发变化仍会使过期调用失败。 / Toolchain probes wrote TOML inside the watched test home. Three of five trials failed during extra reloads. Moving only the fixture's toolchain directories outside the watch scope kept deliberate reloads active. Five subsequent trials passed. Live catalog changes can still invalidate stale operations.

## 复跑 / Reproduction

原版 `73d303f437` 和新版 `d69e87d566` 在独立工作树使用相同 release 配置及仅供编译器用的磁盘临时映射。保留各自的配套提供程序。发布版之后仅修改测试和报告。 / Build each revision separately with the same release profile. These builds used disk-backed compiler scratch space. Retain matching providers beside each binary. Hashes identify binaries without attesting compiler settings. Subsequent edits affect tests and the report.

| SHA-256 | aleph-server |
| --- | --- |
| 73d303f437 | b6d87304f79e7558e9f5acad09782baf85474b9194158584d1f37965e0dae920 |
| d69e87d566 | db1466dcab7845df414a48ba429ac01dae73836bd180d7e0e4db12cbda2bc0a9 |

```bash
cargo build --locked --release -j1 -p alephcore --bin aleph-server
cargo build --locked --release -j1 -p aleph-sandbox-provider -p aleph-skills-provider
bash scripts/stage_dev_provider.sh release sandbox
python3 -m unittest discover -s qa/project_cwd
uv run qa/project_cwd/dual.py --binary "$CANDIDATE" --out "$OUT/live"
uv run qa/project_cwd/resources.py --binary "$CANDIDATE" --skills "$SKILLS" --out "$OUT/resources"
uv run qa/project_cwd/switches.py --binary "$CANDIDATE" --out "$OUT/queue" --queue
for batch in 1 2; do
  uv run qa/project_cwd/measure.py --base "$BASE" --candidate "$CANDIDATE" --candidate-rev d69e87d566 --pairs 5 --out "$OUT/ab$batch"
  uv run qa/project_cwd/switches.py --binary "$CANDIDATE" --out "$OUT/switches$batch"
done
```
