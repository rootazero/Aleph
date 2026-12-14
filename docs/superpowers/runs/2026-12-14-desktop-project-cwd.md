# 桌面项目工作目录实测 / Desktop project directory verification

2026-12-14 · [设计 / Design](../specs/2026-12-14-desktop-project-cwd-design.md) · [计划 / Plan](../plans/2026-12-14-desktop-project-cwd.md) · [协议 / Protocol](../../reference/SESSION_SERVICE.md#session-directory)

## 结论 / Findings

十对发布版运行都完成了各自支持的场景。原版每次都返回缺少 `sessions.directory` 的错误。新版十次都在同一 Core 上完成离线桌面启动、启用 Gateway、配对 Web 与 IPC 并发、关闭网络后继续 IPC，以及重启后在 B 写文件。模拟模型请求实际工具调用，文件系统、沙箱、桌面连接、WSS、数据库和服务器均为真实组件。测试没有评估自然语言识别准确率。

Each of ten paired trials completed its supported scenarios. The original returned method-not-found for `sessions.directory` in every trial. The candidate started offline, enabled Gateway, ran paired Web and IPC concurrently, continued IPC after network shutdown and wrote into B after restart. The model was scripted. The server, filesystem, sandbox, desktop transport, WSS and database were real. Natural-language recognition accuracy was outside the measurement.

- 两批各五对，第一批并发耗时中位数 1816.28 → 1465.85 ms，第二批 1824.45 → 1817.28 ms。十项可比较耗时中，没有一项达到百倍。第一次所见的增益未稳定复现。 / Five pairs per batch. Median concurrent completion moved from 1816.28 to 1465.85 ms in batch one and 1824.45 to 1817.28 ms in batch two. None of the ten comparable latencies reached 100×. The first gain did not replicate consistently.
- [固定路径](../../../qa/project_cwd/paths.txt)并入变动文件，统计非空行，Rust 排除注释和内嵌测试。生产代码 55,650 → 59,204，排版后 `8d198e92b5` 为 59,208（+6.39%），未减半。同期测试 94,893 → 99,613，生成代码 0 → 0。 / The [counter](../../../qa/project_cwd/measure.py) unions frozen and changed paths, excludes blanks and separates Rust comments and inline tests. Production grew from 55,650 to 59,204 lines in the release and 59,208 after formatting (+6.39%). Tests reached 99,613 from 94,893. Neither revision had generated lines in scope. The halving goal was missed.
- 清理了首轮完成后异步覆盖目录、Panel 按连接记忆并逐轮重发目录、TUI 自定义首发包装。旧客户端单轮覆盖保持兼容。 / Removed late first-turn path stamping, Panel connection-local overrides on every send and a TUI request wrapper. Legacy per-turn overrides remain supported.

## 行为 / Behavior

| 验证 / Check | 结果 / Result |
| --- | --- |
| 双通道 / [Dual transport](../../../qa/project_cwd/dual.py) | 10/10。文件工具和子进程均使用所选目录，旧版文件工具写入 output/documents。纠错、确认新建、删除后拒绝、重置、房间回归通过。 / Both file and shell tools used the selection. Legacy files used output/documents. Suggestions, confirmed creation, missing directories, reset and room checks passed. |
| 授权与续跑 / Consent and continuation | 每次仅聊天连接的路径、执行和目录通知数量均为 0。拒绝后保持 A。批准时同一条用户消息对应同一运行编号，A 和 B 各一次启动，只有一次结束。同批其他工具未落盘。 / Chat-only clients received zero paths, executions and directory notices. Denial kept A. Approval recorded one user message, one run ID, two starts and one finish. Sibling writes did not occur. |
| [目录资源 / Resources](../../../qa/project_cwd/resources.py) | 四轮读取子层、其他项目、父层、子层，均得到对应技能正文。兄弟目录未注入。未授权插件在真实热重载后仍被阻止，换项目后不可见。四轮写入日志的分区共两个，根目录和子目录相同。 / Four live skill reads resolved child, other project, parent, child. Sibling instructions stayed out. Reload retained the blocked plugin. Switching hid it. Journal checks found two partitions with root and child sharing one. Long-term writes were off in this fixture. |
| [独立切换 / Isolated switches](../../../qa/project_cwd/switches.py) | 两轮各 20 次每通道，交替顺序，逐次验证修订号和目录。IPC p50/p95 1.58/4.41 ms，Web 7.86/41.97 ms。 / Two rounds of 20 per transport, alternating order, checking each revision and path. IPC measured 1.58/4.41 ms and Web 7.86/41.97 ms. The cause of the Web tail remains unverified. |
| 客户端 / Clients | Panel 752 通过。真实 Chrome 加载目录组件，模拟 IPC，宽度 390 和 1100。TUI 656 通过，2 忽略，模拟 Gateway 的终端检查覆盖 48、96、120 列。协议 486 通过，2 忽略。 / Panel passed 752 tests. Chrome rendered the directory components at 390 and 1100 px with simulated IPC. TUI passed 656 with two ignored and terminal checks at 48, 96 and 120 columns against a mock Gateway. Protocol passed 486 with two ignored. |
| Core | 505 个定向测试通过，21,716 个过滤。测试程序编译自 `cfe96d5667`，扫描器读取当前源码。首次 4 项失败由显式注册表类型修正。后续 Git 标记、技能和重载修复另用发布版验证。 / The focused suite passed 505 tests with 21,716 filtered. Its binary predates the final fixes. The scanner read updated sources after a type annotation resolved four failures. The release exercise separately covered Git marker, skill context and reload changes. |
| 文档 / Documentation | 原版与新版文档审计各有 648 项既有失败和 24 项提示。事件审计均报告 SubAgentTreeUpdate 缺少生产者。未跑托管 CI、完整 Core 或其他操作系统。 / Both revisions had the same 648 documentation audit failures, 24 advisories and missing SubAgentTreeUpdate producer. No hosted CI, full Core suite or non-Linux run. |

## 两组各五对 / Two batches of five pairs

每对按原版、新版顺序运行，Linux x86_64，18 个逻辑处理器。每次使用隔离 HOME。分位数按最近秩，十次的 p95 是最大值。倍数为每批原版 p50 除以新版 p50。横线表示缺少可比样本。首次和再次切换是同一 Web 连接到 B、回 A 的往返，含事件投递竞争。峰值是 Linux VmHWM，公共阶段与扩展场景分开。 / Each pair ran original then candidate on Linux x86_64 with 18 logical processors and fresh profiles. Nearest rank makes p95 the maximum at ten trials. Multipliers divide each original median by its candidate median. Dashes mark incomparable observations. First and warm switches are Web round trips to B and back to A, including concurrent event delivery. Linux VmHWM is sampled separately for common and extended workloads.

| 指标 / Metric | 原版 / Base p50 / p95 | 新版 / Candidate p50 / p95 | 第 1 批 / 第 2 批 · Batch 1 / 2 |
| --- | ---: | ---: | ---: |
| concurrent_ms | 1820.22 / 1844.59 | 1794.27 / 1846.10 | 1.24× / 1.00× |
| continue_complete_ms | — | 1877.18 / 2001.28 | — |
| continue_first_tool_result_ms | — | 1361.15 / 1510.02 | — |
| continue_prompt_ms | — | 433.25 / 472.82 | — |
| deny_complete_ms | — | 558.00 / 649.03 | — |
| deny_prompt_ms | — | 440.11 / 463.98 | — |
| extended_peak_rss_MiB | — | 295.55 / 330.25 | — |
| extended_restart_ms | — | 274.49 / 404.40 | — |
| first_switch_ms | — | 1.64 / 40.61 | — |
| ipc_complete_ms | 1785.32 / 1817.39 | 1757.97 / 1817.20 | 1.25× / 1.01× |
| ipc_first_tool_result_ms | 1292.04 / 1320.34 | 1283.43 / 1311.05 | 1.40× / 0.99× |
| ipc_prompt_ms | 839.39 / 858.29 | 452.11 / 865.32 | 1.86× / 1.00× |
| legacy_restart_ms | 205.45 / 235.00 | — | — |
| member_complete_ms | — | 507.74 / 522.51 | — |
| member_prompt_ms | — | 442.52 / 451.70 | — |
| offline_complete_ms | 476.92 / 508.76 | 476.52 / 496.08 | 1.03× / 0.96× |
| offline_prompt_ms | 448.54 / 460.14 | 446.13 / 453.41 | 0.99× / 1.01× |
| peak_rss_MiB | 238.52 / 244.27 | 221.55 / 227.12 | — |
| restored_complete_ms | — | 1367.81 / 1397.79 | — |
| restored_first_tool_result_ms | — | 876.56 / 901.86 | — |
| restored_prompt_ms | — | 444.84 / 461.63 | — |
| room_complete_ms | — | 1365.59 / 1376.41 | — |
| room_first_tool_result_ms | — | 859.81 / 873.81 | — |
| room_prompt_ms | — | 436.07 / 449.17 | — |
| startup_ms | 197.53 / 229.90 | 200.87 / 217.87 | 0.95× / 1.13× |
| warm_switch_ms | — | 40.93 / 42.69 | — |
| web_complete_ms | 1820.06 / 1844.37 | 1780.63 / 1845.90 | 1.24× / 1.01× |
| web_first_tool_result_ms | 1297.14 / 1316.09 | 1282.92 / 1319.82 | 1.40× / 0.99× |
| web_prompt_ms | 446.17 / 863.37 | 452.07 / 855.69 | 0.95× / 1.84× |


## 复跑 / Reproduction

原版 `73d303f437` 和新版 `eb72a859d4` 在独立工作树使用相同 release 配置及仅供编译器用的磁盘临时映射。保留各自的配套提供程序。脚本记录二进制哈希，不能单靠哈希证明编译参数。发布版后增加注册表局部变量类型标注、排版和测试。 / Build each revision separately with the same release profile. These builds used disk-backed compiler scratch space. Retain matching providers beside each binary. Hashes identify binaries without attesting compiler settings. Subsequent edits include a registry type annotation, formatting and tests.

| SHA-256 | aleph-server |
| --- | --- |
| 73d303f437 | b6d87304f79e7558e9f5acad09782baf85474b9194158584d1f37965e0dae920 |
| eb72a859d4 | 5722cbb4a47300b515489fd114955d822c622f8802882a8cd63e3483f31dbc03 |

```bash
cargo build --locked --release -j1 -p alephcore --bin aleph-server
cargo build --locked --release -j1 -p aleph-sandbox-provider -p aleph-skills-provider
bash scripts/stage_dev_provider.sh release sandbox
python3 -m unittest discover -s qa/project_cwd
uv run qa/project_cwd/dual.py --binary "$CANDIDATE" --out "$OUT/live"
uv run qa/project_cwd/resources.py --binary "$CANDIDATE" --skills "$SKILLS" --out "$OUT/resources"
for batch in 1 2; do
  uv run qa/project_cwd/measure.py --base "$BASE" --candidate "$CANDIDATE" --candidate-rev eb72a859d4 --pairs 5 --out "$OUT/ab$batch"
  uv run qa/project_cwd/switches.py --binary "$CANDIDATE" --out "$OUT/switches$batch"
done
```
