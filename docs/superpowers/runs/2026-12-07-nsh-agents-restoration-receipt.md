# NSH Agents 实测记录 / NSH Agents measurement record

## 原生交互 / Native interaction

基线为 `673504549d2d49912beb8cf693c05491c3e692bc`，候选为 `b8e260f543f61d2cba6e7c69ad2ba1b5df807cc6`。同一台 macOS 27.2.1 arm64 主机使用 NSH 0.8.0 (`9a8afff`)，经私有 Desktop IPC 连接真实 Gateway。两个窗口宽度分别启动。每项操作预热 10 次，测量 30 次。从发出 Accessibility 按压开始计时，首次观察到目标状态时结束。请求计数前后各等待 150 ms，这两段等待不计入延迟。复跑入口见 [Agents 工作区回放](../../../qa/nsh_s2_shell/README.md#agent-workspace-files--agent-工作区文件)。

The baseline was `673504549d2d49912beb8cf693c05491c3e692bc` and the measured candidate was `b8e260f543f61d2cba6e7c69ad2ba1b5df807cc6`. Both used NSH 0.8.0 (`9a8afff`) on the same macOS 27.2.1 arm64 host, with a real Gateway on private Desktop IPC. Each viewport used a separate launch. Each action had 10 warmups and 30 measurements. Latency runs from invoking an Accessibility press until the target state appears. The 150 ms settling windows around the RPC counters are outside the latency window.

| 宽度 / Width | 操作 / Action | 基线 / Baseline P50 / P95 (ms) | 候选 / Candidate P50 / P95 (ms) | 每次 Core RPC / Core RPCs per action |
| --- | --- | ---: | ---: | ---: |
| 1200 pt | 筛选 / Filter | 105.2 / 110.6 | 126.0 / 133.0 | 0 → 0 |
| 1200 pt | 切换智能体 / Select agent | 110.4 / 117.8 | 143.4 / 153.7 | 1 → 1 |
| 1200 pt | 打开文件页 / Open Files | 118.8 / 131.2 | 153.5 / 165.1 | 1 → 1 |
| 390 pt | 筛选 / Filter | 90.6 / 106.5 | 103.7 / 118.9 | 0 → 0 |
| 390 pt | 切换智能体 / Select agent | 100.6 / 117.6 | 132.2 / 152.7 | 1 → 1 |
| 390 pt | 打开文件页 / Open Files | 106.2 / 120.8 | 143.2 / 153.4 | 1 → 1 |

该候选的 P50 增加 13.1–37.0 ms。390 pt 的补充采样将 AX 目标查找耗时与派发、渲染和结果观察的合计分开。三项操作的查找中位数分别变化 −1.1、−0.8、+2.5 ms。切换和开页在查找之后分别增加约 24.1 和 15.5 ms，该差值包括 AX 结果观察开销。

Median latency increased by 13.1–37.0 ms in this candidate. A separate instrumented 390 pt run distinguished AX target lookup from the combined dispatch, rendering, and observation time. Lookup medians changed by −1.1, −0.8, and +2.5 ms. The post-lookup median increased by about 24.1 ms for selection and 15.5 ms for Files, including AX observation overhead.

原始数据位于工作树内 `graphify-out/nsh-agents-qa/` 的 `baseline-task3-session-1200/`、`baseline-task3-session-390-retry/`、`candidate-task3-settled-1200/` 和 `candidate-task3-settled-390/`。各目录的 `run.json` 记录构建和辅助工具的 SHA-256，`benchmark.json` 保存逐次观测。

Raw data resides in the four run directories above under the worktree's `graphify-out/nsh-agents-qa/`. Each `run.json` records the build and helper digests, and each `benchmark.json` contains the individual observations.

## 源码口径 / Source size scope

历史统计来自 `4cc118298` 的宽屏目录和详情 Rust 源文件。现行统计仅计六个智能体 TSX 模块。共享改动另计本次修改的十个生产文件，涵盖 Chat、Sessions、调度、Trace、Shell、SDK 和标签页样式。测试、构建产物与文档独立于源码统计。

The historical count covers the wide directory and detail Rust sources at `4cc118298`. The current Agents count covers six TSX modules. The shared count covers the ten production files this work touched across Chat, Sessions, scheduling, Trace, Shell, SDK, and tab styling. The source counts exclude tests, build outputs, and docs.

| 统计范围 / Scope | 基线 / Baseline lines / bytes | `f7798888ba` lines / bytes |
| --- | ---: | ---: |
| 智能体 TSX / Agents TSX | 839 / 38,242 | 1,047 / 53,959 |
| 本次涉及的共享生产文件 / Shared production files changed in this work | 4,610 / 211,050 | 4,882 / 226,545 |
| 历史宽屏 Rust / Historical wide Rust | 1,602 / 77,190 | — |

| 共享 Panel 产物 / Shared Panel output | `673504549d` bytes | `f7798888ba` bytes |
| --- | ---: | ---: |
| `bundle.js` | 1,622,862 | 1,652,344 |
| `bundle.nshc` | 8,680,450 | 8,822,299 |

## 平台与提交范围 / Platform and revision scope

`b8e260f543` 的完整原生回放在 1200 pt 和 390 pt 验证了双栏位置和宽窄切换、五页、写入回读、会话筛选、Cron 和实际 `file_write`、`file_edit` 的 Trace。随后修复了跨页面保存、授权清空、窄窗标签下划线和读写交错。`f7798888ba` 的真实 Chromium/TLS 回放通过 22 个场景，原生私有 Desktop IPC 冒烟通过。锁屏时 macOS 没有提供无障碍窗口，最新产品提交的原生交互与计时需在桌面解锁后验证。

The complete native replay on `b8e260f543` verified pane positions and both resize directions, the five pages, write read-back, session filtering, Cron, and Trace for real `file_write` and `file_edit` calls at 1200 and 390 pt. Later fixes covered saves across pages, clearing access settings, the compact tab underline, and overlapping reads and writes. On `f7798888ba`, real Chromium/TLS replay passed 22 scenarios, and the native private Desktop IPC smoke passed. The locked macOS session exposed no AX window. Native interaction and timing for the latest product revision require an unlocked desktop session.
