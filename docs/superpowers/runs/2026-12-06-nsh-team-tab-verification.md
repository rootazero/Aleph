# NSH 团队工作台验收 / NSH Teams workspace verification

设计基线为 Tauri `4cc118298`，可执行对照为 NSH `648f01541a`。恢复实现在隔离分支 `restore/nsh-team-tab`。架构映射、Noop 和 NSH Tasks 的对照记录见[设计](../specs/2026-12-06-nsh-team-tab-design.md)。 / Tauri `4cc118298` is the design reference, and NSH `648f01541a` is the runnable baseline. The implementation lives on the isolated `restore/nsh-team-tab` branch. The [design](../specs/2026-12-06-nsh-team-tab-design.md) records the architecture mapping and the Noop and NSH Tasks comparisons.

## 恢复范围 / Restored behavior

| 页面 / Surface | 恢复项 / Restored behavior |
| --- | --- |
| 左栏 / Navigation | 搜索并选择团队、五个固定页面、宽版左栏及窄版页面切换。 / Search and select teams, five persistent destinations, a wide navigation rail and a compact page selector. |
| 概览 / Overview | 活跃与解散统计、团队详情、任务概况、模板创建、改名、解散和删除。 / Active and disbanded counts, team details, task totals, template creation, rename, disband and delete. |
| 看板 / Kanban | 状态列、搜索和筛选、任务创建、详情与活动、宽屏拖放、键盘等价操作和确认。已标记托管的任务由 Core 调度器领取。 / Status columns, search and filters, task creation, detail and activity, wide drag and drop, equivalent keyboard actions and confirmation. Core claims dispatcher-managed work. |
| 计划 / Plan | 分层依赖图、任务节点与详情、缺失和循环依赖提示。 / Layered dependency graph, selectable task nodes and details, missing and cyclic dependency indicators. |
| 回放 / Replay | 任务列表、运行、评论、事件、产物、退出日志及审批准入证据。 / Tasks, runs, comments, events, artifacts, exit journals and approval evidence. |
| ACP 执行器 / ACP Workers | 会话状态、刷新、取消当前轮及关闭会话，权限沿用 Core。 / Session state, refresh, cancel turn and shutdown, authorized by Core. |

## 同机测量 / Paired measurements

两版均从各自工作树打包，使用同一台 Linux 主机、Chrome、隔离夹具及固定 Gateway 二进制。Gateway SHA-256 为 `2b442492b304055d455acae3a3a03e174c72017ede5576d65a703860a71c93e3`。该二进制的源码提交未确认，所以这些数据度量 Panel 变化。每个视口交替运行两轮，每轮一次打开看板和 30 次显式刷新。打开从点击 Teams 起计，到首个任务按钮可见。刷新从点击 Refresh tasks 起计，到采集到响应。p95 取最近秩。字节数为 Protocol v1 JSON 负载。 / Each version used a separately built package on the same Linux host, Chrome, isolated fixture and fixed Gateway binary. The Gateway hash identifies the binary. Its source revision is unverified, so the comparison measures the Panel change. Two alternating rounds per viewport each open the board once and refresh it 30 times. Open time runs from opening Teams to the first visible task button. Refresh time runs from clicking Refresh tasks to capturing its reply. p95 uses nearest rank. Byte counts refer to the Protocol v1 JSON payload.

| 视口 / Viewport | 版本 / Version | 打开两次 / Opens (ms) | 刷新成功 / Refresh replies | 刷新 min / median / p95 / max (ms) | 快照 B / Snapshot B | 无变化 B / Unchanged B |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 1100 px | 基线 / Baseline | 236.51, 167.12 | 60/60 | 37.92 / 50.00 / 54.25 / 62.65 | 443–449 | 321–328 |
| 1100 px | 恢复 / Restored | 232.05, 266.60 | 60/60 | 28.10 / 50.00 / 54.10 / 54.60 | 451 | 329–330 |
| 390 px | 基线 / Baseline | 168.47, 167.64 | 60/60 | 40.90 / 49.99 / 53.09 / 57.52 | 449–457 | 328–336 |
| 390 px | 恢复 / Restored | 200.40, 311.72 | 60/60 | 44.42 / 50.26 / 53.15 / 54.03 | 447–455 | 326–334 |

每轮观测到一次快照和 30 条 `unchanged`，共 248 次看板观察读取成功。刷新中位数基本持平。窄屏的两次恢复版打开均慢于基线样本，宽屏波动较大。每版每个视口仅有两次打开样本，测量期间另有构建负载。 / Every run recorded one snapshot and 30 `unchanged` replies, making 248 successful observation reads. Median refresh time remained roughly flat. Both restored openings at the narrow width took longer than the baseline samples, and the wide-width results varied. Each version has only two openings per viewport, and concurrent builds ran during measurement.

| 大小指标 / Size | 基线 / Baseline | 恢复 / Restored | 差值 / Difference |
| --- | ---: | ---: | ---: |
| 团队 TSX/TS 源码行 / Teams TSX/TS source lines | 1,065 | 1,912 | +847 |
| Web 应用 JS / Web application JS | 887,585 B | 924,014 B | +36,429 B |
| Web 应用 Brotli JS / Web application Brotli JS | 180,018 B | 187,186 B | +7,168 B |
| Web 包全部文件 / All Web package files | 22,358,753 B | 22,413,145 B | +54,392 B |
| 原生 JS bundle / Native JS bundle | 1,668,744 B | 1,731,605 B | +62,861 B |
| 原生 NSH bytecode / Native NSH bytecode | 8,966,575 B | 9,357,127 B | +390,552 B |

源码范围包含 `interfaces/panel/modules` 内由两个入口共用的 Teams 页面和任务契约，未计入测试和 Gateway。Web 包包含并行发布的压缩变体。 / The source count covers the Teams views and their task contract under `interfaces/panel/modules`, shared between both entry points. The Web package total includes all distributed compression variants.

## 运行验收 / Runtime verification

Gateway 从含 V1 接线修复的 `1731cfb86` 源码构建，Panel 使用含窄屏样式修正的 `adebf4048`。Gateway SHA-256 为 `f843343067a8b381f1054b51630055712df15a8eeae342a8ed0684be753be52e`。 / The Gateway was built from the wiring in `1731cfb86`, and the Panel includes the compact layout fix in `adebf4048`. The SHA-256 identifies the Gateway used below.

| 验证 / Check | 结果 / Result |
| --- | --- |
| Panel 类型检查与 Teams 定向 / Panel type check and Teams filter | 检查通过，基线 10/10，恢复版 12/12。覆盖拖放、非法目标、确认取消和回读、超出看板上限的依赖列表、过期响应和审批证据。 / Type check passed, with 10/10 baseline and 12/12 restored tests. Coverage includes drag and drop, invalid targets, confirmation cancellation and readback, dependency lists beyond the board limit, stale responses, and approval evidence. |
| Panel 全量 / Full Panel suite | 388/388。之后扩充执行器测试，单独复跑取消与关闭场景 1/1。 / 388/388. The expanded worker test then passed separately, covering cancellation and shutdown. |
| Web 宿主单测 / Web host unit tests | 52/52。 |
| Chromium 1100 px、390 px | 两个视口各通过两轮。每轮记录 46 条团队 RPC 响应、3 条不含资源信息的目录失效通知，以及五页截图。 / Both widths passed twice. Each run recorded 46 Teams RPC replies, three directory invalidations with no resource metadata, and screenshots of all five pages. |
| Linux 原生 / Linux native | 通过 Wayland 和 AT-SPI 操作五页，通过 Unix socket Desktop IPC 确认 `pending → paused → pending`，并读回放评论。私有会话中未生成原生截图。 / Wayland and AT-SPI exercised all five views, with `pending → paused → pending` confirmed via Desktop IPC on a Unix socket and a comment read in Replay. The private session did not produce a native screenshot. |

Chromium 夹具在无模型供应商、强制写入幂等键的 Gateway 上运行。任务创建校验负责人和优先级，审批用键盘提交并核对数据库证据，评论在回放中回读，模板创建同键重试返回相同团队 ID，解散和删除分别验证取消与确认。另验证两条越权读取、缺失幂等键、通用工具调用、空审批证据以及伪造调度认领均被拒绝。 / Chromium ran against a Gateway without a model provider and with write idempotency keys required. The fixture checks task owner and priority, submits approval by keyboard and checks the evidence in the database, reads the posted comment in Replay, retries template creation with the same key, and checks cancel and confirm for disband and delete. It also checks denial for two unauthorized reads, a missing write key, a generic tool call, blank approval evidence, and a forged dispatcher claim.

Linux 验收范围为本机 Web 和桌面 IPC。ACP 真实会话的取消与关闭由 Panel 夹具覆盖，现场只检查执行器页面读取。 / Live acceptance covered Web and desktop IPC on Linux. Panel fixtures cover ACP session cancellation and shutdown, and live acceptance checks the workers page read path.

## 复现 / Reproduction

在两版工作树运行 `just panel-tsx-web` 和 `just panel-tsx-bundle`。性能测试用同一 `--server`，交替把 `--web` 指向两版打包目录。真实写入测试使用从恢复分支编译的 `aleph-server`。测试运行方式见[夹具文档](../../../qa/nsh_s2_shell/README.md)。 / Run `just panel-tsx-web` and `just panel-tsx-bundle` in both worktrees. For timing, keep `--server` fixed and alternate the two built packages with `--web`. For live writes, build `aleph-server` from the restoration branch. See the [fixture documentation](../../../qa/nsh_s2_shell/README.md) for arguments.

测量与端到端记录位于任务工作树 / Timing and end-to-end evidence in the task worktree

```text
.superpowers/sdd/2026-12-06-nsh-team-tab/profile-final-{baseline,restored}-{1100,390}-{1,2}/web-report.json
.superpowers/sdd/2026-12-06-nsh-team-tab/live-web-final-{1100,390}/web-report.json
.superpowers/sdd/2026-12-06-nsh-team-tab/live-native-final/report.json
```
