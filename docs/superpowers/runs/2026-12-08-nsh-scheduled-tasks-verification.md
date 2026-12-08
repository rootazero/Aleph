# NSH 计划任务恢复验收 / NSH Scheduled Tasks restoration verification

历史交互基线为 Capability 重构前的 Tauri `4cc118298`，测量基线为 NSH `9790458dbc`。此次改动在 `restore/nsh-scheduled-tasks` 分支，产品提交为 `fd15d0b965`、`13b412edd5`、`2084055895` 和 `6228c2a695`。 / The interaction reference is the pre-Capability Tauri Panel at `4cc118298`. The measurement baseline is NSH at `9790458dbc`. Product commits on `restore/nsh-scheduled-tasks` are `fd15d0b965`, `13b412edd5`, `2084055895`, and `6228c2a695`.

## 恢复清单 / Restoration inventory

| 位置 / Surface | 基线缺口 / Baseline gap | 当前行为 / Delivered behavior |
| --- | --- | --- |
| Dashboard 导航 / Dashboard navigation | 旧 `/dashboard/tasks` 书签未高亮，Heartbeat 单独渲染。 / The old `/dashboard/tasks` bookmark lost the navigation highlight, and Heartbeat rendered separately. | `/dashboard/tasks` 和 `/dashboard/cron` 进入 Cron，`/dashboard/heartbeat` 进入 Heartbeat。宽屏列表与详情独立滚动，窄屏可返回列表并保留选择。 / Both Cron bookmarks and the Heartbeat bookmark highlight Scheduled Tasks. Wide panes scroll independently, and compact Back preserves selection. |
| Cron 创建与编辑 / Cron creation and editing | 缺四组预设和日期时间控件。 / Four presets and the date-and-time control were missing. | 四组预设先打开草稿，保存才创建。一次性计划可用 UTC 控件或带偏移文本编辑。按字段保存保留旧计划值、Webhook 方法和请求头。 / Presets open editable drafts and create on Save. One-time schedules accept the UTC picker and offset text. Field-level saving preserves untouched schedule values and Webhook method and headers. |
| Cron 列表与历史 / Cron inventory and history | 已选任务时，手动刷新仅重读历史，停驻恢复与诊断字段不全。 / Manual refresh with a selected task reread history only, and parked-job recovery and diagnostics were incomplete. | 同步读取列表与所选历史，支持恢复停驻，并展示逾期、连续失败、起止时间、超时与跳过状态、触发来源、投递和错误原因。 / Refresh reads the inventory and selected history. Restore parked tasks and inspect overdue work, consecutive failures, times, timeout and skip states, trigger origin, delivery, and errors. |
| Heartbeat | Protocol v1 缺少已有变更事件的转发，回读结果可能与成功提示冲突。 / Protocol v1 omitted an existing change event, and the success notice could disagree with readback. | Core 可见性规则覆盖实时变更。展示 L1/L2、耗时、触发来源和投递。写入回读确认后显示成功，立即运行显示已入队。 / Live updates use Core's visibility rules. History includes L1/L2, durations, trigger and delivery. Writes report success after confirmed readback, and Wake reports the queue receipt. |
| Session Wakeups | 走独立目录和详情布局。 / Wakeups used a separate inventory/detail layout. | 接入共享布局，保留会话选择、触发条件、历史状态、投递目标、打开会话及 Core 作用域。 / Wakeups use the shared workspace with existing session selection, trigger, status, delivery, open-session action, and Core scope. |

历史调度设置与对应任务放在一起，现行入口是 Cron、Heartbeat 和会话唤醒各自的编辑器。 / Scheduling settings live with their corresponding tasks, in the Cron, Heartbeat, and Session Wakeups editors.

设计记录 Noop、NSH 与历史 Tauri 的源码对照。Feature Locator 列出现行实现和验收入口。 / The design records the Noop, NSH, and historical Tauri comparisons. The Feature Locator lists the current implementation and verification entry points. [设计 / Design](../specs/2026-12-08-nsh-scheduled-tasks-design.md) · [Feature Locator](../../reference/FEATURE_LOCATOR.md#计划任务工作台--scheduled-tasks-workspace)

## 实施与清理 / Implementation and cleanup

`ScheduledTaskWorkspace.tsx` 取代三个页面各自的目录和详情布局。`watchScheduledChanges.ts` 共用通知失效、重连和延后回读的连接逻辑。Cron 刷新移除只读历史的手动路径。Rust Core 继续负责调度、授权与持久化，并把现有 `heartbeat.task.changed` 纳入 Protocol v1 事件名单。 / `ScheduledTaskWorkspace.tsx` replaces three independent layouts. `watchScheduledChanges.ts` shares connection-level invalidation, reconnect and deferred readback. Manual Cron refresh reads the inventory and the selected job's run history. Rust Core owns scheduling, authorization, and persistence, and the Protocol v1 admission list includes the existing `heartbeat.task.changed` topic.

独立审阅发现 Webhook 部分更新丢字段、Cron 编辑后丢选择、Heartbeat 默认 Agent 不一致、Heartbeat 写入后回读未经验证四项问题。均已修复并增加定向回归。中文流程覆盖预设草稿、修改 Cron 和 Heartbeat 详情与编辑器，测试同时捕获并修复了旧任务缺少 `session_target` 时的多余字段写入。 / Independent review found four issues in Webhook partial updates, Cron selection after editing, the default Heartbeat agent, and Heartbeat readback. All four received fixes and regression coverage. The Chinese workflow exercises a preset draft, Cron editing, and the Heartbeat detail and editor. It also caught an extra field in updates of legacy Cron jobs missing `session_target`, which the editor now preserves.

## 生产代码行数 / Production code size

| 范围 / Scope | 基线 / Baseline | 当前 / Candidate | 变化 / Change |
| --- | ---: | ---: | ---: |
| 三类任务工作台及共用组件 / Three task views and shared components | 1,783 | 2,066 | +283 (+15.9%) |

按工作台入口、三组编辑器和其共用组件的物理行数统计。Dashboard 导航、Core、测试及文档均在该范围之外。Protocol v1 的生产代码增加一行事件名单，单独增加 15 行回归测试。Panel 自动化测试净增 260 行。实际 Web 包由 22,949,885 字节增至 22,976,830 字节（+26,945，+0.12%）。 / This counts physical lines in the three task views, their editors, and their shared components. Dashboard navigation, Core, tests, and documentation are outside that count. Protocol v1 adds one production line to the admission list and 15 lines of regression coverage. The Panel test files add 260 net lines. The generated Web package grows from 22,949,885 to 22,976,830 bytes (+26,945, +0.12%).

## 浏览器性能 / Browser performance

同一台 Linux 机器、同一个隔离的 TLS Gateway 和数据库，交替运行两份实际 Web 包。每个宽度和版本各测七次，每轮四项，共 112 个成功样本。每轮使用新浏览器上下文并核对实际 RPC 回复。刷新以新注入的历史可见为结束点，保存以 Core 目录回读确认编辑值为结束点。 / On one Linux machine, the two generated Web packages alternated against one isolated TLS Gateway and database. Seven runs per width and version produced 112 successful measurements across four actions. Each run used a fresh browser context and checked actual RPC responses. Refresh ended when an injected history row appeared, and save ended with an authoritative inventory response containing the edit.

| 宽度 / Width | 操作 / Action | 基线中位数 [范围] ms / Baseline median [range] ms | 当前中位数 [范围] ms / Candidate median [range] ms | RPC 基线 → 当前 / Baseline → candidate |
| ---: | --- | ---: | ---: | ---: |
| 1100 | 打开目录 / Open inventory | 1677.25 [1552.92–1714.77] | 1658.95 [1165.56–1729.12] | 1 → 1 |
| 1100 | 打开详情 / Open detail | 207.34 [149.55–281.07] | 196.96 [150.00–286.99] | 1 → 1 |
| 1100 | 刷新并显示新历史 / Refresh through visible history | 131.57 [99.22–183.88] | 152.03 [102.51–159.11] | 1 → 2 |
| 1100 | 保存并确认 / Save and confirm | 145.23 [127.04–194.42] | 202.92 [169.15–276.02] | 3 → 4 |
| 390 | 打开目录 / Open inventory | 1481.48 [1020.01–1825.26] | 1562.46 [1006.54–2218.23] | 1 → 1 |
| 390 | 打开详情 / Open detail | 235.11 [200.07–368.66] | 250.76 [196.70–384.34] | 1 → 1 |
| 390 | 刷新并显示新历史 / Refresh through visible history | 136.05 [112.72–232.84] | 375.52 [225.72–458.21] | 1 → 2 |
| 390 | 保存并确认 / Save and confirm | 145.28 [135.01–194.33] | 285.19 [174.57–382.93] | 3 → 4 |

打开耗时随宽度呈不同方向，范围重叠。刷新新增 `cron.list` 以确认目录，390 px 的当前路径还包含返回列表和重新打开详情。保存同样核对编辑值，当前版 14/14 次保留并显示任务详情，基线为 0/14，当前版多读取一次历史。390 px 的七组配对里，当前版刷新和保存均耗时更长，逐对耗时差的中位数分别为 +164.59 ms 和 +125.82 ms。 / Opening times move in different directions across widths and their ranges overlap. Refresh adds `cron.list` to confirm the inventory, and the current 390 px flow includes Back and reopening the detail. Both saves verify the edited value. The current version preserved and displayed the detail in 14/14 saves versus 0/14 for the baseline and made one additional history read. At 390 px, refresh and save took longer in all seven pairs, with median paired differences of +164.59 ms and +125.82 ms respectively.

## 端到端验收 / End-to-end verification

Linux 原生与 Chromium 使用同一份当前 Core，SHA-256 为 `b3d12e16b294468772b220832a01aff132f5a1d0c7364c538301c27a1b95af99`。原生窗口验收平台为 Linux Wayland。 / The Linux native window and Chromium use current Core with SHA-256 `b3d12e16b294468772b220832a01aff132f5a1d0c7364c538301c27a1b95af99`. Native window verification ran on Linux Wayland.

| 验收 / Check | 结果 / Result |
| --- | --- |
| Chromium、TLS、Protocol v1 / Chromium, TLS, and Protocol v1 | 1100 px 和 390 px 各通过 17 步。覆盖 Cron 目录、历史、启用、手动队列、四种历史预设中的一项及告警目标往返，Heartbeat 创建、跨连接改名、启停、立即运行、历史、删除。普通成员可读 Heartbeat 且收到变更事件，Cron 读和 Heartbeat 写均返回 `-32000`。 / All 17 steps pass at each width. They cover Cron inventory, history, enable, queue, a historical preset and alert-target round-trips, plus Heartbeat create, rename from a second connection, toggle, wake, history, and delete. Members can read Heartbeat and receive changes. Cron reads and Heartbeat writes return `-32000` for a member. |
| 会话唤醒 / Session Wakeups | 真实 Web Protocol v1 通过创建、编辑、刷新、暂停、恢复、停止。 / The packaged Web Panel passes create, edit, refresh, pause, resume, and stop over Protocol v1. |
| Linux Wayland 原生 NSH / Linux Wayland native NSH | AT-SPI 操作真实窗口，Desktop IPC 回读验证 Cron 与 Heartbeat 创建、编辑、启停、删除，以及会话唤醒创建至停止。 / AT-SPI drives a real window. Desktop IPC confirms Cron and Heartbeat create, edit, toggle, and delete, plus Session Wakeups from create through stop. |
| 字段与中文 / Fields and Chinese | 独立运行 6/6。覆盖四组预设、诊断、Webhook 字段保留、Heartbeat 默认 Agent 和回读，以及中文 Cron/Heartbeat 操作。 / The isolated run passes 6/6. It covers all presets, diagnostics, Webhook field preservation, Heartbeat agent defaults and readback, and the Chinese Cron and Heartbeat flow. |
| `just panel-tsx-test` | 最终 NSH 578/578、类型检查通过、Web host 53/53。历史基线 NSH 570/570。前几轮的非调度超时均在隔离重跑中通过。 / The final run passed all 578 NSH tests, the type check, and all 53 Web host tests. The baseline passed 570/570 NSH tests. Earlier unrelated timeouts passed in isolation. |
| Rust Gateway | Protocol v1 Heartbeat 事件准入 1/1，Heartbeat RPC 3/3，Cron RPC 18/18。 / The Protocol v1 Heartbeat event admission test passes, along with all 3 Heartbeat RPC tests and 18 Cron RPC tests. |
| Reference 审计 / Reference audit | 基线及当前 JSON 完全一致，86 份标准文档中已有 684 项失败与 24 项提示。新改文档的路径检查通过。 / The baseline and candidate JSON match byte-for-byte, with 684 existing findings and 24 advisories across 86 canonical documents. Paths in the updated references resolve. |

验收夹具使用本地测试服务商启动 Heartbeat 执行器，故意配置不存在的探针以产生可重复的 L1 历史。此前的旧 Core 预检停在跨连接变更，未启动执行器的预检停在历史，两处均由当前验收覆盖。 / The fixture starts the Heartbeat execution adapter with a local test provider and deliberately uses an unavailable probe for a deterministic L1 history row. The old Core preflight stopped at the cross-connection change, and the preflight without the adapter stopped at history. The current runs cover both paths.

原始证据在该 worktree 的 `.superpowers/sdd/2026-12-08-nsh-scheduled-tasks/`。`current-web-final-{1100,390}/web-report.json` 保存浏览器步骤，`current-native/report.json` 保存原生回读，`benchmark/receipts.json` 保存逐次测量和 RPC，`panel-latest.log`、`fields-final.xml` 和 `core-scheduler-tests.log` 保存全量 Panel、定向 Panel 和 Rust 测试。可用 `python3 benchmark-driver/run.py --help` 查看交替测量的运行参数。 / The worktree evidence directory `.superpowers/sdd/2026-12-08-nsh-scheduled-tasks/` contains the browser steps in `current-web-final-{1100,390}/web-report.json`, native readback in `current-native/report.json`, measurements and RPC responses in `benchmark/receipts.json`, and the full Panel, focused Panel, and Rust tests in `panel-latest.log`, `fields-final.xml`, and `core-scheduler-tests.log`. Run `python3 benchmark-driver/run.py --help` to see the benchmark parameters.
