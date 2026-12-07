# NSH 概览第二轮实施计划 / NSH Overview Restoration, Second-Pass Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**目标 / Goal** 在共享 NSH Panel 内完成概览第二次恢复，覆盖宽窄屏菜单、七个页面的历史交互、连接管理及按角色授权的真实操作。 / Finish the second restoration pass within the shared NSH Panel, covering both navigation layouts, the historical controls across seven pages, connection actions, and real role-scoped workflows.

**架构 / Architecture** 以 `4cc118298` 的交互为参照，以 `6ce5b31111` 为现役测量基线。共享 Panel 挂载活动子页，宿主拥有客户端连接生命周期，Rust Core 继续负责 Capability、业务状态、读写和事件准入。 / Use `4cc118298` for historical behavior and `6ce5b31111` as the measured baseline. The shared Panel mounts the active section, hosts own the client lifecycle, and Rust Core owns capabilities, business state, authorization, and event admission.

**技术 / Tech stack** NSH 0.8.0 TSX、Rust、Desktop IPC、Web v1、`nsh test`、Node `--test`、现有 Playwright 夹具。 / NSH 0.8.0 TSX, Rust, Desktop IPC, Web v1, `nsh test`, Node `--test`, and the current Playwright fixture.

**设计 / Spec** [批准的设计 / Approved design](../specs/2026-12-07-nsh-overview-restoration-pass2-design.md)

## 全局约束 / Global constraints

- 在 `.worktrees/nsh-panel-overview-pass2` 的 `restore/nsh-panel-overview-pass2` 集成。并行子任务的独立写入工作区也位于 `.worktrees/`。主会话负责契约、验收和合并。 / Integrate on `restore/nsh-panel-overview-pass2` in `.worktrees/nsh-panel-overview-pass2`. Independent parallel writers also use worktrees under `.worktrees/`. The lead owns contracts, acceptance, and integration.
- 复用现有路由和 Capability 准入、所有精确书签、Session Wakeups、Heartbeat 和 Extensions。宽屏 `/dashboard` 打开首页，窄屏打开菜单。`/dashboard/overview` 在两种宽度均打开首页。 / Reuse the current route and capability admission, all exact bookmarks, Session Wakeups, Heartbeat, and Extensions. `/dashboard` opens home on wide layouts and the menu on compact layouts. `/dashboard/overview` opens home in both.
- 中英文界面、共享视觉组件和主题、语义可访问。代码注释使用英文，文档中英双语。 / Use shared, theme-aware controls with Chinese and English copy and accessible semantics. Write comments in English and documentation in both languages.
- 验收区分真实零、空数据、拒绝和失败。每次换连接、换主体或离开页面时，旧读响应依 SDK 生命周期失效。 / Distinguish real zero, empty data, denial, and failure. Old reads expire with the SDK lifecycle when the connection, subject, or page changes.

## 审查重点 / Review focus

1. 断开时已有写入出站并且旧握手迟到。显示结果未知，旧握手不能恢复页面。 / Disconnect after a write was sent and while an old handshake can still arrive. Surface the unknown outcome and discard the old handshake. Task 1.
2. 旧任务缺少启用标志或部分运行读失败。摘要保留其余行，缺位与真实记录可区分。 / A legacy job lacks an enabled flag or one history read fails. Keep the other rows and distinguish empty cells from actual runs. Task 2.
3. 权限降低后旧日志或详情返回。已拒绝的主体只能看到拒绝状态。 / Logs or details arrive after an identity change with reduced access. The denied subject sees the denial. Tasks 3 and 4.
4. 多个同步运行事件抵达读取尚未结束的用量页。只保留一次后续槽位回读。 / A burst of run notifications reaches Usage during a read. Retain one trailing slot read. Task 4.
5. 从 Agent 进入新建任务又离开编辑器。首次上下文仅消费一次，后续普通新建保持独立。 / An agent’s link opens a new job and the operator leaves the editor. Consume the context only once. Task 5.

---

### 1. 共享连接操作 / Shared connection actions

**文件 / Files** `interfaces/panel/web/{host.js,host.test.mjs}`、`desktop/nsh-shell/src/panel_host.rs`、`interfaces/panel/shell/{sdk.ts,Shell.tsx}`、`interfaces/panel/modules/Overview.tsx`、`interfaces/panel/App.test.tsx`。

**契约 / Contract** 两种宿主提供 `aleph.disconnect(null)`，完成后返回 `null`，连接快照预告可选 `can_disconnect?: boolean`。状态继续使用 `disconnected` 和现有配对/重连方式。`Overview` 接收可选的 `disconnect?: () => void`，操作失败由 Shell 展示。 / Both hosts expose `aleph.disconnect(null)` and return `null` on completion. The connection snapshot advertises optional `can_disconnect?: boolean`. Use the existing `disconnected` state, pairing, and reconnect flows. `Overview` receives an optional `disconnect?: () => void`; Shell displays action errors.

- [ ] 增加 `manual disconnect retires the shared Web connection`、原生 `manual_disconnect_retires_only_the_current_client` 和 TSX `Dashboard disconnect uses the current Host and can reconnect`。断开后断言旧连接事件被丢弃、已发写入拒绝、重复断开幂等、旧快照缺字段时入口隐藏、重连只新建一个客户端。 / Add the three named tests. Assert that disconnect drops old events, rejects pending writes, is idempotent, hides the action for a legacy snapshot, and creates one client on reconnect.
- [ ] 用 `node --test --test-name-pattern='manual disconnect' interfaces/panel/web/host.test.mjs` 和 `nsh test interfaces/panel/App.test.tsx --filter 'Dashboard disconnect'` 捕捉缺失接线。 / Run the focused commands and observe the missing action and host transition.
- [ ] Web host 复用 `failAll` 与 voice 关闭路径，先将当代 socket 移出当前槽，再关闭它并发布断线状态。原生宿主在锁内取出 Link client、递增连接代次并清空会话派生信息，在锁外退役客户端与媒体订阅。宿主已经关闭时保留其原状态。Shell 根据 `can_disconnect` 显示首页操作，断线页沿用现有配对判断。以隔离 Local 夹具断言 Gateway 进程和监听仍存活。 / In Web reuse `failAll` and voice shutdown. Detach the current socket before closing and publishing. In native, take the Link client, advance its generation, and clear session-derived state under the lock. Retire the client and media subscriptions outside it. Preserve an already-closed host state. Gate the home action on `can_disconnect` and reuse pairing rules on the offline screen. Assert the isolated Local Gateway process and listener survive.
- [ ] 复跑两项定向测试，再跑 `cargo test -p aleph-nsh-shell --features tsx-panel --lib panel_host`。预期均通过，提交连接纵切。 / Rerun both focused checks, then run the native test command. Expect all green before committing the connection slice.

### 2. 概览布局、活动及 Cron 摘要 / Navigation, activity, and Cron summary

**文件 / Files** `interfaces/panel/modules/{Overview,DashboardMetrics,DashboardActivity,ScheduledJobs}.tsx`、`interfaces/panel/shell/{WorkbenchIcon,panelLook}.tsx`、`interfaces/panel/App.test.tsx`。

**契约 / Contract** `readScheduledRuns(sdk: PanelSdk, jobId: string, limit = 20): Promise<ScheduledRun[]>`。首页传 `12`，详情维持默认 `20`。首页至多 8 个任务，使用现有 `Job` 字段。 / Home passes `12`, the detail view keeps the default `20`, and home reads at most eight jobs using current `Job` fields.

- [ ] 更新 `Overview plots only actual scheduled runs from oldest to newest`，新增 `Dashboard Cron pulse keeps partial results and job state`。断言按时间从旧到新、12 个视觉槽、2 条真实运行报给辅助技术、空值和不同失败状态各自可见。保留中英文控件及路由测试。 / Update the named test and add the second. Assert ordered history, 12 visual slots, only two actual runs announced, and independent empty and error states. Keep bilingual controls and route coverage.
- [ ] 运行 `nsh test interfaces/panel/App.test.tsx --filter 'Dashboard Cron pulse'`，确认缺失历史行为。 / Run the focused test and observe the missing historical behavior.
- [ ] 为七项共享 `SECTIONS` 添加 `WorkbenchIcon` 标识，按现有宽窄条件使用 `PanelHeader`、`PaneFrame` 和 `NavigationRow`。首页将指标、连接、活动、Cron 和快捷操作按视觉及键盘顺序分组。活动级别只使用现役已准入话题。Cron 复用任务详情的状态映射，显示每条运行的时间、耗时和授权错误，并允许键盘或触屏获取详情。先测请求串行与小批并发。只有两种传输都成功完成八任务样本并且实测改善才采用并发。 / Add shared icon keys to `SECTIONS` and reuse layout components in both widths. Group metrics, connection, activity, Cron, and actions in visual and focus order. Assign severity only to currently admitted topics. Reuse the job-detail status mapping and expose time, duration, and authorized errors through keyboard and touch. Compare sequential reads and bounded concurrency. Adopt concurrency after both transports complete the eight-job fixture with a measured improvement.
- [ ] 运行 `nsh test interfaces/panel/App.test.tsx --filter Overview` 与 `--filter Dashboard`，以中英文宽窄屏路由和首页用例通过为准，提交首页纵切。 / Run both filters and commit when bilingual navigation and dashboard tests pass.

### 3. Trace、日志和运行时 / Trace, Logs, and Runtimes

**文件 / Files** `interfaces/panel/modules/{AgentTrace,GatewayLogs,Runtimes}.tsx`、`interfaces/panel/modules/Overview.tsx`、`interfaces/panel/App.test.tsx`。

**契约 / Contract** 三个页面接收 `chinese?: () => boolean`，概览传现有语言信号。沿用各自 SDK 方法。 / The three views take an optional `chinese?: () => boolean`; Overview passes its existing locale signal. Keep each existing SDK method.

- [ ] 定向测试 `Dashboard Trace clears live rows and offers 8×`、`Gateway logs distinguish severity without changing log text`、`Runtimes explains manual installation on unsupported gateways`。保留同主体回放与跨主体日志测试。断言清空后仍能订阅，错误行的原始文本保持完整，缺失且不支持自动安装才显示手动提示。 / Add the named focused tests. Keep replay and cross-subject logs coverage. Assert that new events arrive after clearing, log text remains intact, and manual guidance appears for missing runtimes without automatic install support.
- [ ] 用 `nsh test interfaces/panel/App.test.tsx --filter '<test name>'` 逐个确认缺口。 / Use each test name with the filter and verify the gap.
- [ ] Trace 增加 `[0.5, 1, 2, 4, 8]` 和独立的实时清空操作。日志在渲染时按标准级别标记着色，`daemon.logs` 查询维持六种级别和 50／100／200／500。运行时保留 `runtimes.list`、`runtimes.refresh`、`runtimes.install` 和进度订阅，使用现有码表达缺失、平台限制和已达到的结果。三页统一页头与动作，覆盖中英文和键盘。 / Add playback rates and a separate live-clear action. Apply theme styling to standard log severity markers while retaining six levels and four line counts. Keep current runtime calls and progress subscription, using existing statuses for missing runtimes, platform limits, and outcomes. Use consistent bilingual headers, actions, and keyboard behavior.
- [ ] 复跑以上三组与原有概览测试，提交诊断纵切。 / Rerun the three sets and existing dashboard tests before committing the diagnostics slice.

### 4. 子 Agent 汇总与槽位刷新 / Subagent rollups and run-slot refresh

**文件 / Files** `interfaces/panel/src/lib.rs`、`interfaces/panel/modules/{Subagents,UsageMetrics,Overview}.tsx`、`interfaces/panel/App.test.tsx`。

**契约 / Contract** `PanelModel.subagentTrees` 保留输入及 `session`、`roots` 输出，为每个已有分组附加 `summary`，格式沿用 `aleph_protocol::subagent_tree::Summary` 的字段。`UsageMetrics` 复用 `gateway.metrics.run_concurrency`，使用已准入 `stream.run_accepted`、`stream.run_complete`、`stream.run_error` 作为刷新提示。 / Keep the existing `PanelModel.subagentTrees` inputs and the `session` and `roots` output. Add a per-session `summary` using the protocol `Summary` fields. Usage reuses the current run-concurrency RPC and admitted run events as refresh hints.

- [ ] 增加 `Dashboard subagents summarize authorized nodes independently of the filter`、`Dashboard usage coalesces run updates without reloading teams`。用两组授权节点和一个空结果验证范围。通过可延迟的 RPC 夹具验证事件突发最多形成一项后续读，且 Team 查询次数不变。 / Add both named tests. Use two authorized groups and an empty result to pin scope. Defer one RPC and verify that a burst causes at most one trailing read without additional Team calls.
- [ ] 先运行 `nsh test interfaces/panel/App.test.tsx --filter 'Dashboard subagents'` 与 `--filter 'Dashboard usage'` 捕捉缺口。 / Run both focused filters to confirm the missing behavior.
- [ ] 对 Core 已授权的每组节点在筛选前调用 `summarize`，从现有 `build_tree` 结果读取 rollup。恢复范围说明、分支热度、深度分布和详情；已隐藏的分组遵循原 UI 筛选。Usage 用 `Progress` 显示正容量，槽位更新与团队读取解耦。订阅和定时器在退出时释放，事件合并仅保留当前 SDK 的请求。 / Summarize each admitted group before filtering and use the rollups already produced by `build_tree`. Restore scope labels, depth, heat, and detail with the existing filtered visibility. Use `Progress` for positive capacity in Usage and decouple slot reads from team reads. Clean up subscriptions and timers and keep coalesced reads scoped to the active SDK.
- [ ] 复跑两个过滤器和 `cargo test -p aleph-panel-ui --lib`。预期投影、连接切换和转录测试通过后提交。 / Rerun both filters and the Rust unit suite, then commit when projection, connection switching, and transcript tests pass.

### 5. 计划任务字段核对与回读 / Scheduled-task fields and readback

**文件 / Files** `interfaces/panel/modules/{ScheduledJobs,ScheduledJobEditor,Heartbeat,HeartbeatEditor,SessionWakeups,SessionWakeupEditor}.tsx`、`interfaces/panel/App.test.tsx`。

**契约 / Contract** 使用现有 `cron.*`、`heartbeat.*`、`loop.wakeup.*` 契约和路由。各子页接收概览的语言信号，保留现有独立入口的默认值。 / Use existing Cron, Heartbeat, and Wakeups contracts and routes. Pass the Dashboard locale signal and keep defaults for independent entry points.

- [ ] 将 `4cc118298` 的 Cron 及 Heartbeat 逐字段与编辑器和现役 schema 核对，记录映射。以 `Agent workflow links scope Sessions and consume Dashboard landing`、既有 Cron 和 Heartbeat 编辑读回及 Wakeups 用例验证。每个已证实缺口先添加一个能重现它的断言，包括取消后再新建时 Agent 上下文恰好消耗一次。 / Map every historical Cron and Heartbeat field to the current editor and schema. Use the existing agent handoff, Cron and Heartbeat readback, and Wakeups tests. For every confirmed omission first add a failing assertion, including the one-time handoff across cancel and new entry.
- [ ] 补齐可由现役接口支持的控件、错误与字段本地化。保留已确认写入和失败读回的差异，重复写入由现有锁和确认流程处理。历史字段若缺少现役契约，则用一项具体的 Core 投影和授权测试证明必要性后再增加。 / Restore missing controls, errors, and localization using current interfaces. Preserve the distinction between an acknowledged write and failed readback. Use current locking and confirmation for repeated writes. Add a Core projection only after an exact historical field is shown to require one and has authorization coverage.
- [ ] 执行 `nsh test interfaces/panel/App.test.tsx --filter 'scheduled job'`、`--filter Heartbeat`、`--filter Wakeups`、`--filter 'Agent workflow links'`。以读后验证和现役书签通过为准，提交调度纵切。 / Run the four filters. Commit the scheduling slice when readback and the existing bookmarks pass.

### 6. 真实验收、度量与文档 / Live verification, measurement, and documentation

**文件 / Files** `qa/nsh_s2_shell/{run.py,web-panel.cjs,README.md}`、`docs/reference/{FEATURE_LOCATOR,DESKTOP_SHELL,SUBSYSTEM_ROUTING}.md`、`docs/superpowers/runs/2026-12-07-nsh-overview-restoration-pass2-verification.md`。按触及的协议范围核对 `docs/reference/GATEWAY.md`。 / Check `GATEWAY.md` against the actual protocol changes.

- [ ] 运行 `just panel-tsx-test`、`just panel-tsx-web`、`just panel-tsx-bundle` 和任务 1、4 的 Rust 检查。基线 NSH 514/514、Dashboard 定向 18/18、Web host 52/52。基线在 Windows 的 NSH 与 Web host 日志可用。 / Run the suites, Web and native bundles, and Rust checks from tasks 1 and 4. Windows baseline logs record 514/514 NSH, 18/18 focused Dashboard, and 52/52 Web-host tests.
- [ ] 复用 `qa/nsh_s2_shell/README.md` 的 Overview Web 命令在 1100 和 390 px 各跑一次，使用隔离 Gateway 和浏览器配置。加手动断开、同主体重连、成员拒绝、两种语言、直接书签与历史，并验证日志、时间线、任务写入和用量。使用可用原生 Desktop IPC 环境验证连接生命周期，记录实际平台。 / Run the existing Overview fixture at 1100 and 390 px with fresh isolated Gateway and browser profiles. Add disconnect and same-subject reconnect, member denial, both languages, bookmarks and browser history, logs, timelines, schedule writes, and Usage. Verify the connection lifecycle on available native IPC targets and report the actual platforms.
- [ ] 双版本以同机同 Gateway 和相同样本交替测量。每种宽度每版 3 轮热身及 12 个有效样本，分别记录首页真实数据、Cron 摘要、日志导航、用量刷新、RPC 数、错误和产物字节。按最近秩算 p95。以 15 个生产 TSX 文件基线 2,960 行／138,342 字节为起点，报告新增共享与 Rust/宿主代码并给出完整口径。 / Alternate builds on one machine with the same Gateway and dataset. Run three warmups and 12 valid samples per width and build. Record usable home data, Cron, Logs navigation, Usage refresh, RPC counts, errors, and artifact bytes. Use nearest-rank p95. Report the 15-file baseline of 2,960 lines and 138,342 bytes and include newly added shared, Rust, and host code in the disclosed scope.
- [ ] 将验证中发现的缺陷以最低成本固定在设计、类型、回归测试或规则中，按真实结果更新 reference 和验收表。运行 `git diff --check` 和受影响文件的格式检查，做一次独立整分支审阅，核对提交状态后提交文档。 / Resolve observed regressions using the lowest-cost durable design, type, test, or rule. Update the references and verification table with measured results. Run `git diff --check` and changed-file format checks, obtain independent branch review, and commit the verified documentation.
