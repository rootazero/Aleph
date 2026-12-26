# NSH Panel 第二轮复核 / Second-round NSH Panel review

> 本文保留第二轮 NSH 0.8.0 等历史环境的测量。当前工作台使用 NSH 0.11.0。只测到 JPEG 就绪的延迟不能说明首个正确画面已显示。[工作台运行记录](../superpowers/runs/2026-12-17-workbench.md)以实际截图核对落点，并分列设备、失败和未验证项。

## 聊天输入法组合状态

聊天输入框开始组词时，发送按钮应禁用。组合结束且已有有效草稿时，用户无需再编辑即可点击发送。按钮、快捷键、成员提及和推理选项读取 [Chat.tsx](../../interfaces/panel/modules/Chat.tsx) 的同一 `composing` 信号。切换会话时清除该状态。Linux 上保留 GTK 已提交文字但未通知组合结束时的提交处理。

运行 `nsh test interfaces/panel --filter composition` 覆盖组合开始、结束、点击发送及 GTK 回退。若浏览器中按钮仍不可用，还需检查实际 `disabled` 属性、遮挡、连接授权、待审批操作与当前运行状态。

## Dashboard 诊断恢复 / Dashboard diagnostics recovery

本轮从 Capability 重构前的 `4cc118298` 追溯 Dashboard 的导航、Server Logs 和 Runtimes，以 `9790458dbc` 为 NSH 基线。桌面和 Web 复用同一套面板组件。Rust Core 继续负责日志授权、运行时清单、探测和安装。 [设计 / Design](../superpowers/specs/2026-12-08-nsh-dashboard-logs-runtimes-design.md) · [计划 / Plan](../superpowers/plans/2026-12-08-nsh-dashboard-logs-runtimes.md)

This pass traces Dashboard navigation, Server Logs, and Runtimes to the pre-Capability revision `4cc118298` and uses `9790458dbc` as its NSH baseline. Desktop and Web share the Panel components. Rust Core owns log authorization, runtime inventory, probing, and installation.

| 对照 / Reference | 恢复后的行为 / Restored behavior |
| --- | --- |
| 历史 Dashboard 侧栏、Noop 应用侧栏、NSH Tasks 紧凑导航。 / Historical Dashboard rail, Noop application rail, and the compact navigation in NSH Tasks. | 文档与显示器图标进入共享导航。宽屏侧栏显示连接阶段和端点，窄屏从 Dashboard 菜单进入并返回。 / Shared navigation uses document and monitor icons. The wide rail shows connection phase and endpoint. Compact views use the Dashboard menu and back action. [Overview](../../interfaces/panel/modules/Overview.tsx) · [NSH App Stories](https://nsh.dev/apps/) |
| 历史日志选择控件与 NSH Hopper 按键稳定的日志列表。 / Historical log selectors and the keyed log list in NSH Hopper. | 共享选择控件提供六档级别与 50、100、200、500 行，默认全部级别和 100 行。日志页显示源文件和可选择的等宽文本。 / Shared selectors offer six levels and 50, 100, 200, or 500 lines, with all levels and 100 lines selected initially. The view shows the source file and selectable monospace text. [Server Logs](../../interfaces/panel/modules/GatewayLogs.tsx) |
| 历史运行时卡片及 NSH 原生进度控件。 / Historical runtime cards and the native NSH progress control. | 卡片显示状态、版本、路径、提示、依赖、手动安装说明和无确定百分比的进度。受理和终态后回读清单，重扫返回缺失时继续保护进行中的安装。 / Cards show status, version, path, hints, dependencies, manual installation guidance, and indeterminate progress. Acceptance and terminal events trigger inventory readback. A missing probe result keeps the active installation guarded. [Runtimes](../../interfaces/panel/modules/Runtimes.tsx) · [Core handlers](../../src/gateway/handlers/runtimes.rs) |

现有事件契约用运行时名称关联安装进度。若终态事件缺失且 Core 清单仍返回 `missing`，Panel 保留安装保护，避免重复提交。 / The existing event contract identifies progress by runtime name. If a terminal event is missing and Core inventory still reports `missing`, the Panel keeps the install guarded to avoid duplicate submission.

### 定向验证 / Focused verification

- 基线的六项定向测试通过三项。失败分别出现在日志控件、安装受理后的清单回读、以及回执仍在等待时的终态回读。最终候选通过十项定向测试，覆盖权限和连接、日志刷新与响应隔离、手动安装、清单回读、事件缺口和重扫竞态。 / Three of six focused tests passed on the baseline. The failures occurred in the log controls, inventory readback after acceptance, and terminal readback while the acknowledgement was still pending. The candidate passed all ten focused tests, covering permissions and connection, log refresh and response isolation, manual installation, inventory readback, event gaps, and the rescan race. [Diagnostics tests](../../interfaces/panel/modules/DiagnosticsDashboard.test.tsx)
- 连接侧栏去重前的全量 Panel 回归通过 577 项。去重后，共享导航用例和 10 项诊断回归重跑通过，`nsh check interfaces/panel` 通过。Web 宿主测试通过 53 项。独立复审核对了安装中的 `missing` 结果、迟到回执和日志刷新期间的连接切换。 / All 577 Panel tests passed before deduplicating the sidebar connection label. After the adjustment, the shared-navigation test, all 10 diagnostics tests, and `nsh check interfaces/panel` passed. All 53 Web host tests passed. Independent review checked a `missing` result during an installation, late acknowledgements, and connection changes during log refresh. [Web host tests](../../interfaces/panel/web/host.test.mjs)
- Windows 原生 NSH 和 Chrome 158 的 Web NSH 渲染器均在 390 和 1,100 px 走通日志筛选、Dashboard 导航、运行时依赖展示和安装受理后回读。两组渲染器回放使用进程内 SDK 夹具。 / Both the native Windows NSH renderer and the Web NSH renderer in Chrome 158 exercised log filtering, Dashboard navigation, runtime dependencies, and post-acceptance readback at 390 and 1,100 px with in-process SDK fixtures.
- 生产 Web 包与当前检出构建的 Windows Core 在 Chrome 158 联测，390 和 1,100 px 均通过。两种宽度均经真实 RPC 过滤警告与 50 行、重载日志书签、确认成员连接获拒后看不到管理员日志，并从 Core 重扫读回 7 条运行时记录。 / The production Web package passed Chrome 158 integration tests at 390 and 1,100 px against Windows Core built from this checkout. Both widths exercised Warn and 50-line filtering over real RPCs, reloaded the log bookmark, verified denial without administrator log contents for a member connection, and read seven runtime entries from Core after rescan. [Browser QA](../../qa/nsh_s2_shell/web-panel.cjs)

### 日志刷新实测 / Log refresh measurements

Windows 11、Intel Core i9-13900H、NSH 0.8.0 (`9a8afff`)、1024 × 768。使用相同的进程内 SDK、日志文本和请求回执。每组预热一次，交替采样，每版保留 12 次。计时从按下刷新至新批次首行可见，并核对批次及总行数。p95 取最近秩，含测试驱动耗时。 / On Windows 11 with an Intel Core i9-13900H and NSH 0.8.0 (`9a8afff`), both variants ran headless at 1024 × 768 with the same in-process SDK, log text, and replies. Each group used one warm-up and 12 measured samples per revision in alternating order. Timing ran from pressing Refresh until the first row of the next batch appeared, with batch identity and row count asserted. The nearest-rank p95 includes driver time.

| 尾部条数 / Tail rows | 基线 p50 / p95 (ms) | 候选 p50 / p95 (ms) | 每版成功 / Success per revision |
| ---: | ---: | ---: | ---: |
| 50 | 8.53 / 15.51 | 8.11 / 25.93 | 12/12 |
| 500 | 26.51 / 32.49 | 13.97 / 20.66 | 12/12 |

500 行中位耗时下降 47.3%，50 行的 p95 从 15.51 ms 增至 25.93 ms。该夹具计量 Panel 刷新，不含 Core 文件读取、RPC 网络往返或原生绘制。 / Median latency fell 47.3% at 500 rows, while the 50-row p95 rose from 15.51 ms to 25.93 ms. This fixture measures Panel refresh and excludes Core file reads, network round trips, and native drawing.

### 源码范围 / Source size

| 文件 / File | 基线行数 / Before | 候选行数 / After |
| --- | ---: | ---: |
| `Overview.tsx` | 200 | 202 |
| `GatewayLogs.tsx` | 103 | 113 |
| `Runtimes.tsx` | 123 | 206 |
| `WorkbenchIcon.tsx` | 45 | 47 |
| 合计 / Total | 471 | 568 |

按四份产品源码的物理行计数，增加 97 行（20.6%）。运行时增加的代码负责安装回执、进度事件、清单回读和错误状态。 / The four production files gained 97 physical lines (20.6%). Runtimes accounts for most of the increase through acknowledgement, progress events, inventory readback, and error handling.

## 统一控件与历史工作流 / Shared controls and historical workflows

本次从 `afe3b2f12b` 比较实现与性能，从 `4cc118298a232ae0f442c85806f3aec70f9b0106` 追溯 Capability 重构前的界面。参考 NSH Gallery 的表面和页签、Tasks 的紧凑导航、Deskfolk 的分栏，以及十张配色参考图。暖白和墨蓝通过现有 Rust 外观投影进入 NSH。桌面与 Gateway Web 使用同一套 TSX，房间和团队的授权及写入由 Core 决定。 [设计 / Design](../superpowers/specs/2026-12-07-nsh-panel-unified-workflows-design.md) · [实施计划 / Implementation plan](../superpowers/plans/2026-12-07-nsh-panel-unified-workflows.md) · [NSH App Stories](https://nsh.dev/apps/)

This update compares implementation and performance against `afe3b2f12b` and traces workflows to the pre-Capability revision `4cc118298a232ae0f442c85806f3aec70f9b0106`. References include the NSH Gallery surfaces and tabs, compact navigation in Tasks, split panes in Deskfolk, and ten palette images. The existing Rust appearance projection supplies warm whites and ink blues. Desktop and Gateway Web share the TSX. Core governs room and team authorization and writes.

| 参考及历史差距 / Reference and historical gap | 当前实现 / Current implementation |
| --- | --- |
| Gallery 表面、层次和页签，Tasks 触控，Deskfolk 分栏。 / Gallery surfaces and tabs, touch interaction in Tasks, and Deskfolk split panes. | 共用按钮、输入框、选择、页签和导航行的语义颜色及状态。紧凑触屏上的共用控件使用 44 px 最小高度。侧栏图标用 NSH Canvas 绘制，分栏保留指针和键盘操作。 / Shared actions, fields, choices, tabs, and rows use semantic colors and states. Shared controls on compact touch layouts use a 44 px minimum height. The rail uses NSH Canvas icons, and splitting supports pointer and keyboard input. [Panel look, now the control kit / 现为控件包](../../interfaces/panel/ui/index.ts) · [Workspace pane](../../interfaces/panel/shell/WorkspacePane.tsx) |
| 上下文消耗、历史窗口与光学浮层。 / Context usage, the model window, and optical surfaces. | 水瓶显示 Core 的实测分子和窗口分母，数字等宽，明细支持中英双语及返回焦点。水面保留连续状态，快速更新、关闭和减少动态效果均有覆盖。 / The vial shows the measured token count and model window supplied by Core. The localized detail sheet uses tabular digits and restores trigger focus. The surface preserves motion continuity, with coverage for rapid updates, closing, and reduced motion. [Vial](../../interfaces/panel/modules/chat/ContextVial.tsx) · [Context sheet](../../interfaces/panel/modules/chat/ContextSheet.tsx) |
| Projects 的旧内嵌会话。 / Former inline conversation in Projects. | 在 Projects 内复用 Chat、Core 房间键和 Shell 的发送占用位。返回项目后可继续同一房间及草稿，换项目或撤权时清理。房间读取和发送带项目范围。 / Projects reuses Chat, the Core room key, and the Shell send lane. Returning to the project preserves the room and its draft. Switching projects or losing access clears them. Reads and sends carry the project scope. [Projects](../../interfaces/panel/modules/Projects.tsx) · [Panel SDK](../../interfaces/panel/shell/sdk.ts) |
| Teams 的任务负责人、驳回和窄屏操作。 / Teams task ownership, rejection, and compact actions. | 创建可填写负责人，直接驳回和拖拽共用确认及可选理由，重试复用原提交参数。窄屏操作独立换行，暂停、继续、改名和解散经 Core 回读。 / Creation accepts an optional owner. Direct rejection and drag confirmation share an optional reason, and retries reuse the original payload. Compact action rows wrap. Pause, resume, rename, and disband have Core readback. [Teams](../../interfaces/panel/modules/Teams.tsx) · [Task form](../../interfaces/panel/modules/TeamTaskCreate.tsx) |
| Agents 文件与详情、Memory 来源与 Vault、Overview 活动。 / Agent files and details, Memory provenance and Vault, and Overview activity. | 沿用现役作用域和工作流，编辑字段接入共用样式。Overview 保留当前已订阅的项目、Cron 和会话唤醒摘要。 / Existing scoped workflows remain available, with shared fields in the edit forms. Overview retains its subscribed project, Cron, and session-wakeup summaries. [Agents](../../interfaces/panel/modules/Agents.tsx) · [Memory](../../interfaces/panel/modules/MemoryNebula.tsx) · [Overview](../../interfaces/panel/modules/Overview.tsx) |

### 本次验收 / Verification for this update

- `nsh test interfaces/panel` 通过 421 项测试，`node --test interfaces/panel/web/host.test.mjs` 通过 52 项测试，`nsh check interfaces/panel` 通过。原生 NSH 包、Gateway Web 包和 macOS Shell 均构建完成。 / `nsh test interfaces/panel` passed 421 tests, `node --test interfaces/panel/web/host.test.mjs` passed 52, and `nsh check interfaces/panel` passed. The native NSH bundle, Gateway Web package, and macOS shell built successfully.
- macOS 与 Chrome 均验证个人偏好、Glass、深色、20 px 字号、恢复和快捷键。原生项目房间重开后恢复已保存回复与草稿。Chrome 在 390 px 用触控验证内嵌会话、同键发送与重开，授权成员可读，外部用户与撤权成员均被 Core 拒绝，撤权后输入框与记录消失。 / Both hosts exercised personal preferences, Glass, dark appearance, 20 px text, restore, and shortcuts. The native room restored its reply and draft after reopening. At 390 px, Chrome touch replay covered same-key send and reopen. Core admitted the member and denied the outsider and revoked member. Revocation removed the composer and transcript. [Native room and preferences](../../qa/nsh_prefs/README.md) · [Web replay](../../qa/nsh_s2_shell/README.md)
- Chrome 在 390、768、1,024、1,440 px 各走通 25 个 Settings 路由，并保存 24 组外观截图，覆盖两种语言、浅色、深色与 Glass，每组校验 22.4 px 最大字号。原生当前回放的字号为 20 px。 / Chrome reached all 25 Settings routes at each of those four widths and captured 24 combinations of language and light, dark, and Glass themes. Every combination verified the maximum 22.4 px size. The native preference replay used 20 px. [Settings replay](../../qa/nsh_prefs/settings_routes.py)
- Chrome 读取 `112 / 512,000` tokens，明细单次耗时 83 ms，切换新会话后旧用量移除。配对流式回放的中间滚动位置由 179 到 180，两版锚点前后均为 2.75 px，随后都可返回最新消息。出字期间各录得 647 个浏览器帧回调间隔，p50 / p95 基线为 16.7 / 16.8 ms，候选为 16.7 / 16.7 ms。测试记录浏览器回调时间。 / Chrome showed `112 / 512,000` tokens, with an 83 ms detail sample. A new conversation cleared the old reading. The matched streaming replays recorded 179 and 180 intermediate offsets. Both held the anchor at 2.75 px and jumped to the latest message. Each trace contained 647 browser frame callback intervals while revealing text. The baseline p50 / p95 was 16.7 / 16.8 ms and the candidate was 16.7 / 16.7 ms. [Streaming replay](../../qa/nsh_s3_chat/README.md)
- 原生 Teams 两次拖拽写入 `in_progress`、`completed`，取消确认保持 Core 状态，外部团队任务不可见。Chrome 验证创建及负责人、详情、活动、暂停、继续、改名和解散，并确认暂停和继续保留负责人。驳回理由的取消和幂等重试由 NSH 组件测试覆盖。Chrome 单独验证 Agent 文件编辑、书签往返与技能保存回读，以及 Memory 来源回读与按记录地址导出。 / Native Teams dragged through `in_progress` and `completed`, cancelled without a mutation, and kept the foreign task hidden. Chrome checked creation with an owner, details, activity, pause, resume, rename, and disband. The assigned owner persisted through pause and resume. NSH component tests cover cancellation and idempotent retry of rejection with a reason. Separate Chrome runs covered Agent file editing, bookmarks, and skill save and readback, plus Memory provenance and address-scoped export. [Board and preferences QA](../../qa/nsh_prefs/README.md) · [Gateway Web QA](../../qa/nsh_s2_shell/README.md)
- 本次原生实机验收在 macOS 运行。历史工作流回放集中在上表各入口，Overview 的持久活动、清理和服务重启属于独立范围。旧版的广泛回放保留在下方。 / Native live verification for this update ran on macOS. Historical workflow replays covered the entries listed above. Persistent Overview activity, clearing, and service restart are separate scope. The earlier review is preserved below.

### 同条件基准 / Matched benchmarks

Mac M4，macOS 27.2.1，NSH 0.8.0 (`9a8afff`)，Chrome 158.0.8127.108，固定 Core SHA-256 `a04c8be2f10a9b376d2414e9f1693a50c542037b878f31619f6936b5c3bddc48`。每个版本使用同一份 100 或 1,000 条会话夹具及独立资料目录，分组串行跑。暖态排除 5 次预热，保留 30 次测量。Chrome 启动以新浏览器上下文为单位，每组 30 次。原生冷启动每组 10 次，计时覆盖进程启动到首条 Chat 行可见。原生暖态含无障碍驱动耗时，Chrome Web 使用其浏览器驱动。p95 采用最近秩法，单位毫秒。 [复跑命令 / Replay commands](../../qa/nsh_prefs/README.md)

Measurements used a Mac M4 with macOS 27.2.1, NSH 0.8.0, Chrome 158.0.8127.108, and the same pinned Core binary. Each revision used matching conversation fixtures and isolated profiles. Warm groups excluded five warmups and retained 30 samples. Chrome startup measured 30 new browser contexts per group. Native cold launch measured 10 fresh processes per group through the first visible Chat row. Each host includes its own driver overhead. The nearest-rank p95 and median are in milliseconds.

| 宿主 / Host | 会话数 / Sessions | 操作 / Operation | 基线 p50 / p95 | 候选 p50 / p95 | 成功 / Success per revision |
| --- | ---: | --- | ---: | ---: | ---: |
| macOS NSH | 100 | 新进程至 Chat / Fresh process to Chat | 1,404.1 / 1,811.9 | 1,711.7 / 2,540.0 | 10/10 |
| macOS NSH | 100 | 切到 Chat / Switch to Chat | 518.8 / 758.7 | 524.4 / 708.4 | 30/30 |
| macOS NSH | 100 | 筛选 / Filter | 977.7 / 1,031.5 | 975.1 / 1,034.3 | 30/30 |
| macOS NSH | 1,000 | 新进程至 Chat / Fresh process to Chat | 1,464.2 / 1,875.2 | 1,464.0 / 1,812.9 | 10/10 |
| macOS NSH | 1,000 | 切到 Chat / Switch to Chat | 552.5 / 667.0 | 573.1 / 982.5 | 30/30 |
| macOS NSH | 1,000 | 筛选 / Filter | 956.7 / 989.8 | 958.9 / 1,036.4 | 30/30 |
| Chrome Web | 100 | 新上下文至总览 / New context to Overview | 680.4 / 916.4 | 738.3 / 1,450.9 | 30/30 |
| Chrome Web | 100 | 切到 Chat / Switch to Chat | 334.7 / 381.4 | 348.9 / 406.9 | 30/30 |
| Chrome Web | 100 | 筛选 / Filter | 11.8 / 36.3 | 14.8 / 40.7 | 30/30 |
| Chrome Web | 1,000 | 新上下文至总览 / New context to Overview | 747.9 / 1,014.2 | 496.7 / 700.0 | 30/30 |
| Chrome Web | 1,000 | 切到 Chat / Switch to Chat | 834.9 / 863.5 | 835.6 / 857.9 | 30/30 |
| Chrome Web | 1,000 | 筛选 / Filter | 15.1 / 31.3 | 11.3 / 27.7 | 30/30 |

早期复跑在 Chrome 遇到过健康状态或会话行未在 15 秒内出现，在原生遇到过会话列表未加载。最终串行配对各组全部成功，耗时仍随宿主与夹具规模变化。候选的原生 100 条冷启动、原生 1,000 条切换尾延迟和 Web 100 条启动尾延迟比基线高。结果来自本机这组运行。 / Earlier runs saw Chrome timeouts waiting for Gateway health or conversation rows, and native runs with the session list still loading. All groups completed in the final serial comparison. Candidate latency was higher for native cold startup at 100 sessions, the native switch tail at 1,000, and the Web startup tail at 100. These measurements describe this local run.

| 体积 / Size | 基线 / Before | 候选 / After | 变化 / Change |
| --- | ---: | ---: | ---: |
| Panel 与共享外观源码行 / Panel and shared appearance lines | 35,842 | 36,086 | +244 (+0.68%) |
| Gateway Web 目录 / Package directory, bytes | 22,651,932 | 22,666,580 | +14,648 |
| 原生 NSH 包 / Native bundle, bytes | 14,783,067 | 14,857,111 | +74,044 |
| macOS 调试宿主 / Debug shell executable, bytes | 171,077,536 | 171,100,464 | +22,928 |

源码以 Panel 下版本控制中的 TS、TSX、JS、MJS、Rust 文件及共享 Rust 外观投影统计，排除 `.test.*`、`tests/` 和生成目录，含生产 Rust 文件内的测试。目录体积为各文件字节之和。macOS 数字来自调试宿主，可发布安装包体积需单独测量。 / Source totals include tracked Panel TS, TSX, JS, MJS, Rust, and the shared Rust appearance projection. They exclude `.test.*`, `tests/`, and generated directories and include inline Rust tests. Directory totals sum file sizes. The macOS executable is a debug build. Installer size requires a separate measurement.

验收保存在隔离工作树的 `graphify-out/round-two-qa/`。`final-appearance-matrix-retry/web-routes.json` 记录响应式导航和外观，`final-web-touch/web-report.json` 记录项目授权，`final-native-room-reseed/report.json` 记录原生房间恢复。基准标准输出为 `{baseline,candidate}-{native-final,native-cold,web-final}-{100,1000}.log`。 / The isolated worktree retains the replay artifacts under `graphify-out/round-two-qa/`. The files listed here cover responsive Settings and appearance, project authorization, native room restoration, and the raw benchmark samples.

## 上一次复核 / Previous review

历史工作流参考 `4cc118298a232ae0f442c85806f3aec70f9b0106` 的 `interfaces/webchat/src/app.rs`、`interfaces/webchat/src/platform/wide/views/` 和 `interfaces/webchat/src/appearance.rs`。运行、打包及性能基线为 `673504549d`。桌面 NSH 和 Gateway Web 运行同一套 Panel TSX。Capability 决定模块是否挂载，Core 决定数据可见性和写入结果。[设计 / Design](../superpowers/specs/2026-12-06-nsh-panel-round-two-design.md)

Historical workflows are traced to `4cc118298a232ae0f442c85806f3aec70f9b0106`. The execution, packaging, and performance baseline is `673504549d`. Native NSH and Gateway Web run the same Panel TSX. Capabilities determine which modules mount, and Core governs data visibility and writes.

## 参考项目对照 / Reference comparison

| 参考 / Reference | 现行映射 / Mapping in Aleph |
| --- | --- |
| NSH Gallery `look/surface.tsx` 的表面层次及 `look/tabs.tsx` 的原生指示器 / Gallery surface hierarchy and native tab indicator | 用 `PanelHeader`、`PanelOverlaySurface`、`PanelTabs` 表达内容标题、浮层和子页。共享 `NavigationRow` 对齐项目目录及工作区文件列表。 / Shared headers, overlays, and tabs express pane roles. Shared navigation rows align project and workspace file lists. |
| NSH Tasks 的列表到详情导航，Deskfolk 的任务分栏 / Tasks list-to-detail navigation and Deskfolk's split layout | 使用稳定桌面导航窗格，紧凑屏幕使用 NSH 模块独立详情。Teams 通过 Core 观察同作用域的任务和状态。 / A stable desktop rail and separate module details on compact screens. Teams observes tasks and state in the active Core scope. [NSH App Stories](https://nsh.dev/apps/) |
| Cloud Line、Sunrise 的浅色参考与 Andromeda、Edge of Light 的深色参考 / Light references from Cloud Line and Sunrise, dark references from Andromeda and Edge of Light | 暖白、墨蓝和克制的边线沿用现有投影。强调色从同一套令牌进入焦点、选中和聊天水瓶。 / The existing projection supplies warm whites, ink blues, and subtle dividers. The same accent tokens style focus, selection, and the chat vial. [Rust appearance](../../shared/ui_logic/src/prefs/appearance.rs) |

## 工作流对照 / Workflow comparison

| 区域 / Area | 历史行为 / Historical behavior | 当前入口与复核范围 / Current entry and review scope |
| --- | --- | --- |
| 外观、导航和设置 / Appearance, navigation and Settings | 主题、字体、强调色、语言及布局偏好。桌面左侧导航，窄窗独立详情。 / Theme, font, accent, language, and layout preferences, with a desktop rail and separate detail on compact screens. | 复用 Rust 外观令牌、NSH 标题、导航行、子页签及浮层。桌面左栏常驻通知。Web 同一 Gateway 离线后仍可进入个人外观与快捷键。大字号、玻璃模式、重绑定和持久化有双宿主回执。活动会话和归档分布在 Sessions 与 Settings。Security 使用结构化的 Shell、PII、Secrets 和 Sandbox 限额控件。 / Shared Rust tokens and NSH headers, navigation rows, tabs, and overlays. The desktop rail exposes Alerts. Local Appearance and Shortcuts remain accessible on Web during a disconnect from the same Gateway. Both hosts have receipts for large type, Glass, rebinding, and persistence. Live conversations appear in Sessions and archives in Settings. Security uses structured controls for Shell, PII, Secrets, and Sandbox rate limits. [Settings](../../interfaces/panel/shell/Settings.tsx) · [Panel look, now the control kit / 现为控件包](../../interfaces/panel/ui/index.ts) |
| 聊天、思考和用量 / Chat, thought and usage | 会话、分栏、输入、用量和已完成思考可查。 / Conversations, panes, composition, usage, and completed thoughts. | Chat 复用共享输入样式，Context 明细使用阻尼弹簧。水瓶颜色跟随主题，读取 Core 实测分项和模型窗口。未知窗口、零占用和超额占用由 NSH 测试覆盖。ThoughtReader 保留原文、翻译、双语及取消请求。 / Chat uses shared field styling and a damped spring for context details. The vial follows the theme and reads measured usage and model capacity from Core. NSH tests cover unknown, zero, and over-capacity inputs. ThoughtReader supports original text, translation, bilingual display, and cancellation. [Chat](../../interfaces/panel/modules/Chat.tsx) · [Vial](../../interfaces/panel/modules/chat/ContextVial.tsx) |
| Overview 与 Jobs | 健康、统计、定时任务及最近运行。 / Health, statistics, schedules, and recent runs. | Overview 从与 Jobs 相同的 Core 方法读取，最多八项任务，各取最近 20 次，按从旧到新显示。最近活动显示已交付的项目、Cron 和会话唤醒事件。历史全局活动计数没有等价的作用域契约，旧 Restart 实际使用 shutdown。旧 Overview 清空按钮调用 `chat.clear`，当前 Core 要求具体可见会话并会清理事件历史，暂未接入该按钮。 / Overview uses the same Core methods as Jobs for up to eight jobs, with up to 20 runs per job in chronological order. Recent activity shows project, Cron, and session-wakeup events already delivered by Core. The historical activity counter has no equivalent scoped contract, and the old Restart action called shutdown. The former Overview clear action used `chat.clear`. Core now requires a specific visible session and clears its event history. The Overview button remains absent. [Overview](../../interfaces/panel/modules/Overview.tsx) · [Scheduled Jobs](../../interfaces/panel/modules/ScheduledJobs.tsx) |
| Agents | 桌面左栏目录、默认 Agent、创建和删除，右侧有概览、文件、技能、通道和团队。 / Desktop directory with default, create, and delete controls, and five detail tabs. | 原生宽屏由 Shell 左栏承载目录，窄屏在列表和详情之间切换。Web 支持预览书签、刷新和历史导航。五个详情页使用共用控件，并从当前 Capability 读取和回写。 / The Shell rail hosts the desktop directory, while compact windows drill into details. Web supports preview bookmarks, reload, and history. The five detail pages use shared controls and perform reads and writes through the current Capability. [Agents](../../interfaces/panel/modules/Agents.tsx) · [Web host](../../interfaces/panel/web/host.js) |
| Teams | 看板筛选、任务状态操作、确认和解散。 / Board filters, task transitions, confirmation, and disbanding. | 宽屏按状态分列，可拖动任务到 Core 允许的状态列。完成、失败、取消、跳过和驳回需要确认。宽屏详情和窄屏列表可用键盘操作。标题、负责人及状态筛选沿用同一作用域。任务操作和解散都经 Core 回读，运行中的任务遵循当前 Core 的暂停规则。 / Wide screens group tasks into status columns and support dragging to a column that Core permits. Completing, failing, cancelling, skipping, and rejecting a task require drop confirmation. Task details and the compact list support keyboard operation. Title, owner, and status filters use the same scope. Core confirms task changes and disbanding and enforces the rules for pausing work in progress. [Teams](../../interfaces/panel/modules/Teams.tsx) · [Team details](../../interfaces/panel/modules/TeamDetails.tsx) |
| Memory 与 Vault | 星图、纠正记录、作用域选择、选取、导出和删除。 / Graph, corrections, scope selection, export, and deletion. | 原始记录和笔记使用独立选集，均可在同一 Agent 范围内跨页选择。Markdown 最多 50 条完整记录。删除按已挂载的权限和返回的记录地址逐条回读，保留失败项。事实继续使用现有 JSON 导出。 / Raw records and notes have separate selections that persist across pages within the agent scope. A Markdown export includes up to 50 complete records. Deletion uses the mounted permissions and each returned record address. Failed items remain selected. Facts retain the existing JSON export. [Memory Nebula](../../interfaces/panel/modules/MemoryNebula.tsx) · [Vault](../../interfaces/panel/modules/MemoryVault.tsx) |
| Projects 与工作区 / Projects and workspaces | 目录、文件、详情、成员及内嵌项目对话。 / Directory, files, detail, members, and inline project chat. | 共用标题、列表行和控件。项目变更通过授权事件触发回读，保留打开的页和草稿。项目房间由 Core 分配，在 Chat 打开并提供返回同一项目的操作。原内嵌布局仍有差异。 / Shared headers, rows, and controls. Authorized project events trigger readback while retaining the open section and draft. A Core-assigned project room opens in Chat and offers a return to the same project. The former embedded layout still differs. [Projects](../../interfaces/panel/modules/Projects.tsx) · [Project workspace](../../interfaces/panel/modules/ProjectWorkspace.tsx) |
| 其余模块与独立宿主 / Other modules and standalone hosts | 浏览器 Viewer、终端、扩展、画布、执行和审批。 / Browser Viewer, terminal, extensions, canvas, execution, and approvals. | 现役 NSH 入口及权限由各自模块和路由维护。Panel 回归套件覆盖其通用入口，本轮没有逐项重放所有历史操作，也没有覆盖 Linux 或 Windows 原生 UI。 / Existing NSH entries and permissions are managed by their modules and routes. The Panel regression suite exercises shared entries. This round did not replay every historical action or exercise the native UI on Linux or Windows. [桌面宿主 / Desktop shell](DESKTOP_SHELL.md) · [功能定位 / Feature locator](FEATURE_LOCATOR.md) |

## Agents 第二轮 / Agents round two

历史 UI 对照 `4cc118298`，回归和性能基线为 `6ce5b31111`。历史目录借鉴 noop 的统一侧栏控件，宽窄屏切换采用 NSH Tasks 和 Gallery 的列表与详情布局。桌面目录占用 Shell 常驻左栏，沿用左下角模块切换。Web 宽屏用模块内分栏，紧凑屏幕沿用 Shell 模块轨并在目录与详情之间切换。 / The historical UI reference is `4cc118298`. The regression and performance baseline is `6ce5b31111`. The directory follows noop's use of shared sidebar controls, and the responsive layout follows the NSH Tasks and Gallery list-detail pattern. Native desktop uses the persistent Shell rail and lower-left module switcher. Wide Web splits the module, and compact windows retain the Shell module rail and drill between the directory and detail. [逐项审计与设计 / Audit and design](../superpowers/plans/2026-12-07-nsh-agents-round-two.md) · [Shell](../../interfaces/panel/shell/Shell.tsx)

| 页签 / Page | 恢复与复核 / Restored and verified |
| --- | --- |
| 概览 / Overview | 身份、模型继承和已有模型选择、用户权限、写后回读及 Core 上报的权限生效状态。会话、计划任务和 Trace 跳转按 Agent 限定范围。 / Identity, model inheritance and catalog selection, user access, write readback, and Core-reported access application. Sessions, Scheduled Jobs, and Trace open in the selected Agent scope. [Settings](../../interfaces/panel/modules/AgentSettings.tsx) |
| 文件 / Files | 五个固定身份文件，宽屏文件列表与 Markdown 编辑器并列，窄屏进入单文件。缺失文件仅在不存在时创建，写入确认失败时可单独重试读取。`MEMORY.md` 由记忆模块管理。 / Five fixed identity file entries, with a side-by-side Markdown editor on wide screens and a single-file view on compact screens. Creation is conditional on absence. A write with failed readback can be confirmed by a read-only retry. The memory subsystem owns `MEMORY.md`. [Files](../../interfaces/panel/modules/AgentFiles.tsx) |
| 技能 / Skills | 搜索、勾选和保存限制。打开时观察目录，显式刷新可启动休眠的提供者。 / Search, select, and save skill restrictions. Opening the page observes the catalog. Explicit refresh can start a dormant provider. [Skills](../../interfaces/panel/modules/AgentSkills.tsx) |
| 通道与团队 / Channels and Teams | 通道共享目录的授权绑定读取。团队显示当前 Agent 的成员关系、负责人、人数和状态。 / Channels shares the directory's authorized binding read. Teams shows the selected Agent's memberships, leader, member count, and status. [Channels and Teams](../../interfaces/panel/modules/AgentLinks.tsx) |

计划核对的 14 个历史 RPC 均沿用现有 Rust Core 注册。Panel 回归覆盖模块切换与侧栏清理、宽度切换、中文五页、陈旧回复、授权撤销以及创建冲突。 / The audit found all 14 historical RPCs in the existing Rust Core registration. Panel regressions cover module switch and sidebar cleanup, resizing, all five pages in Chinese, stale responses, permission withdrawal, and file creation conflicts.

| 历史行为审计 / Historical behavior audit | 核对项 / Audited | 保留 / Kept | 降级 / Degraded | 缺失 / Missing |
| --- | ---: | ---: | ---: | ---: |
| 目录、左栏、紧凑布局 / Directory, sidebar, compact layout | 38 | 14 | 23 | 1 |
| 概览设置 / Overview settings | 52 | 19 | 25 | 8 |
| 文件、技能、通道、团队 / Files, Skills, Channels, Teams | 65 | 19 | 39 | 7 |

以上为实施前按每项主状态的统计。Trace 查看器、子代理树和共用紧凑模块轨的历史差异记录在独立清单。 / These counts describe the pre-change state using one primary status per row. The plan records separately the historical differences in the Trace viewer, Subagents tree, and shared compact module rail. [审计和后续范围 / Audit and follow-up scope](../superpowers/plans/2026-12-07-nsh-agents-round-two.md#out-of-scope--范围外)

### Agents 回放 / Agents replay

- `nsh check interfaces/panel` 通过，完整 Panel 套件 376/376，Web 宿主单测 52/52。实施前的 Agents 定向基线为 51/51，本轮定向回归为 53/53。 / `nsh check interfaces/panel` passed, the full Panel suite passed 376/376, and the Web host unit suite passed 52/52. The pre-change Agents baseline passed 51/51 and the round-two focused run passed 53/53.
- macOS 原生桌面用 AX 在 1,200 点和 390 点验证目录、五个详情页、宽窄切换及保存回读。宽屏回放也验证了按 Agent 打开的 Sessions、Scheduled Jobs 和 Trace。 / The macOS AX replay covered the directory, all five pages, resizing, and write readback at 1,200 and 390 points. The wide replay also exercised Agent-scoped Sessions, Scheduled Jobs, and Trace. [Native runner](../../qa/nsh_s2_shell/agents_native.py)
- Chromium 使用隔离 Gateway 验证成员权限、创建与删除、设置与文件保存、技能目录及通道和团队范围。组合回放初次刷新遇到目录修订变化，页面显示错误后再次显式刷新成功。旧版 Files 书签通过独立直达回放。 / Chromium used an isolated Gateway to exercise member permissions, create and delete, settings and file writes, skill catalog, and scoped Channels and Teams. The first refresh in the combined replay encountered a catalog revision change. The page surfaced the error and the next explicit refresh succeeded. A separate direct-navigation replay passed the legacy Files bookmark. [Web runner](../../qa/nsh_s2_shell/web-panel.cjs)

### Agents 实测 / Agents measurements

macOS 在同一显示环境使用相同 NSH 版本、Gateway 二进制、AX 驱动和夹具。每个宽度、每项动作预热两次并采样 30 次。延迟从查找并触发辅助功能操作开始，到 AX 树达到预期状态为止。通道分类在候选版宽屏通过下拉框完成，计入打开和选择两步。每项操作前后读取 Gateway 请求计数，并留出 150 ms 的稳定窗口。 / Both builds used the same NSH version, Gateway binary, AX driver, fixture, and macOS display session. Each action at each width had two warmups and 30 measured samples. Latency includes accessibility lookup and input through the matching AX state. The candidate's wide category measurement includes opening and selecting from the dropdown. Gateway request counts include a 150 ms settling window on either side of the action. [Native replay](../../qa/nsh_s2_shell/agents_native.py)

| 原生 1,200 点 / Native 1,200 points | 基线 p50 / p95（ms） | 候选 p50 / p95（ms） | 每次 Gateway 请求 / Gateway requests per sample |
| --- | ---: | ---: | ---: |
| 筛选 Channel 分类 / Filter to Channel | 80.7 / 120.7 | 119.8 / 140.3 | 0 → 0 |
| 选择 Quality Agent / Select Quality Agent | 105.1 / 119.9 | 100.6 / 158.6 | 1 → 1 |
| 打开 Files / Open Files | 102.1 / 124.8 | 99.8 / 136.8 | 1 → 1 |
| 打开 Channels / Open Channels | 90.2 / 116.8 | 79.4 / 104.9 | 1 → 0 |

| 原生 390 点 / Native 390 points | 基线 p50 / p95（ms） | 候选 p50 / p95（ms） | 每次 Gateway 请求 / Gateway requests per sample |
| --- | ---: | ---: | ---: |
| 筛选 Channel 分类 / Filter to Channel | 70.0 / 92.4 | 88.5 / 154.4 | 0 → 0 |
| 选择 Quality Agent / Select Quality Agent | 97.6 / 140.7 | 131.6 / 210.5 | 1 → 1 |
| 打开 Files / Open Files | 87.8 / 129.6 | 112.5 / 161.1 | 1 → 1 |
| 打开 Channels / Open Channels | 74.5 / 95.5 | 91.5 / 190.1 | 1 → 0 |

进入 Channels 时复用左栏已完成的读取，冷目录到 Channels 的 `agents.bindings` 从两次降为一次。宽屏 Channels 的 p50 和 p95 均下降，选择 Agent 与打开 Files 的 p50 下降、p95 上升，分类筛选的 p50 和 p95 均上升。窄屏四项的 p50 和 p95 均上升。九个改动的 Panel 生产文件共 3,119 → 3,340 个物理行（新增 563，删除 342）。用于基准的桌面 `bundle.js` 由 1,923,200 增至 1,936,309 字节。 / Channels reuses the directory's completed read. A cold directory followed by Channels goes from two `agents.bindings` calls to one. On wide screens, p50 and p95 fell for Channels. Agent selection and Files improved at p50 and took longer at p95. Category filtering took longer at both percentiles. All four actions took longer at p50 and p95 on compact screens. The nine changed Panel production files grew from 3,119 to 3,340 physical lines (563 added, 342 removed). The native `bundle.js` measured for the benchmark grew from 1,923,200 to 1,936,309 bytes.

## 实机验收 / Live verification

- 隔离 macOS NSH 与 Chrome 均验证中文总览、项目导航、文件夹和预览，返回后保留目录。Chrome 390 px 另外验证了成员、频道、项目记忆、看板及继续使用同一个 Core 房间。 / An isolated macOS NSH shell and Chrome verified the Chinese Overview and project navigation, folder browsing, file previews, and return to the same folder. Chrome at 390 px also covered members, channels, project memory, the board, and reopening the same Core room.
- 在配对 Chrome 的项目页改名，另一个已配对的 Overview 页面显示「项目已更新」摘要，项目页通过 Core 事件回读新名称。最近活动只显示当前 Overview 打开期间收到的项目、Cron 和会话唤醒事件，最多八条。 / Renaming a project in paired Chrome updated the project through Core readback and showed a Project updated entry on a second paired Overview page. Recent activity displays up to eight project, Cron, and session-wakeup events received while Overview is open. [Gateway Web QA](../../qa/nsh_s2_shell/README.md)
- macOS 原生 Terminal 在中文界面启动真实 PTY，执行命令得到输出，并打开历史。Chrome 在 390 px 验证输出、备用屏幕、输入法组合文本、重连后恢复，以及成员隔离和设备撤销。 / The Chinese macOS Terminal opened a real PTY, ran a command, displayed its output, and opened history. Chrome at 390 px verified output, the alternate screen, IME composition, reattachment, member isolation, and device revocation. [Terminal](../../interfaces/panel/modules/Terminal.tsx) · [Chrome replay](../../qa/terminal/nsh_terminal.py)
- `just panel-tsx-test` 通过 381 项 NSH 测试、52 项 Web 宿主测试及 `nsh check`。原生包和 Gateway Web 包均打包成功。 / `just panel-tsx-test` passed 381 NSH tests, 52 Web host tests, and `nsh check`. Both packages built successfully.
- macOS NSH Shell 和配对 Chrome 使用隔离 Gateway，验证外观、玻璃模式、字号、恢复和快捷键。还验证从桌面 Settings 打开 Alerts、离线 Chrome 外观和实际输入。 / Native macOS and paired Chrome with an isolated Gateway verified appearance, Glass mode, font scale, restore, and shortcuts. The replay also opened Alerts from desktop Settings, exercised offline Appearance in Chrome, and typed in the native composer. [Preferences QA](../../qa/nsh_prefs/README.md)
- Chromium 在 1,100 px 验证状态列，在 390 px 验证同作用域的列表，在 1,600 px 验证跨列拖动。macOS 原生也验证了同一手势，其他团队的任务保持不可见。两个宿主都验证了取消完成时无写入、确认后 Core 的状态为 `completed`。 / Chromium verified status columns at 1,100 px, a compact list at 390 px with the same scope, and cross-column dragging at 1,600 px. The native macOS replay exercised the same gesture and kept the foreign task hidden. Both hosts verified that cancelling completion produced no mutation and that Core recorded `completed` after confirmation. [Task observation in Chrome](../../qa/nsh_s2_shell/README.md) · [Native board replay](../../qa/nsh_prefs/README.md#native-teams-board-replay--teams-看板原生回放)
- Chrome 390 px 验证 Agent 书签、团队任务可见性、搜索及状态迁移、解散回读、Vault Markdown 下载和删除回读、项目名称事件回读、Overview Cron 趋势，以及聊天历史恢复后显示 `112 / 512,000`。 / Chrome at 390 px covered agent bookmarks, task visibility, search and transitions, disband readback, Vault Markdown download and deletion readback, project rename event readback, Overview Cron history, and `112 / 512,000` usage after restoring chat history. [Gateway Web QA](../../qa/nsh_s2_shell/README.md)
- Chrome 在 390 px 用真实 Core 保存并回读 Security 中的 Shell 规则与 Sandbox Read 限额，并验证隔离 Gateway 的 TOML。另一次回放确认旧 `/agents/main/files` 入口可打开文件，也覆盖编码后的 ID、未知页签和无效 ID。Overview 和归档会话可查看 Trace、用量、日期过滤及分页。 / At 390 px, Chrome saved and read back a Shell rule and the Sandbox Read limit through Core and verified the isolated Gateway TOML. Separate replays opened a file via the legacy `/agents/main/files` bookmark, checked encoded IDs, unknown tabs, and malformed IDs, and checked Trace, usage, date filters, and archive pagination. [Gateway Web QA](../../qa/nsh_s2_shell/README.md)
- 原生 macOS 通过侧栏遍历 25 个 Settings 页面。Chrome 通过书签路由在 1,440、1,100、1,024、768 和 390 px 各遍历同一清单。 / The native macOS replay reached all 25 Settings pages through the sidebar. Chrome reached the same pages through bookmarks at 1,440, 1,100, 1,024, 768, and 390 px. [Settings route replay](../../qa/nsh_prefs/settings_routes.py)
- Chrome 流式聊天回放观察到 188 个中间滚动位置。用户向上停留时，同一条消息在追加内容前后的纵坐标均为 37.75 px，点击返回最新消息也通过。 / The Chrome streaming replay observed 188 intermediate scroll offsets. While scrolled back, the same message stayed at 37.75 px before and after new content arrived. Jumping to the latest message also passed. [Streaming replay](../../qa/nsh_s3_chat/README.md)
- Chrome 在 1,100 px 使用真实 Core 创建画布，验证撤销、重做、实时同步与重载后保留五个图形。390 px 的 Alerts 回放通过键盘批准执行，待办徽标从 1 降为 0。 / At 1,100 px, Chrome used a real Core to create a canvas and verified undo, redo, live synchronization, and five shapes after reload. At 390 px, the Alerts replay approved an execution by keyboard and the pending badge changed from 1 to 0. [Canvas replay](../../qa/nsh_s2_shell/canvas_loopback.py) · [Gateway Web QA](../../qa/nsh_s2_shell/README.md)
- Core 定向测试通过，覆盖 Web v1 对团队状态写入的参数约束，以及外部 Agent 分区的原始记忆拒绝删除。 / Focused Core tests verified the Web v1 parameter constraints for team transitions and denial of raw memory deletion across agent partitions.

## 体积和源码 / Package and source size

源码按版本控制中的 Panel TS、TSX、JS、MJS 和 Rust 文件以及共享 Rust 外观投影统计物理行数，排除 `.test.`、`.d.ts` 和 `/tests/`，Rust 源文件中的内联测试计入。打包体积为目录内文件字节之和。 / Source counts cover tracked Panel TS, TSX, JS, MJS, and Rust plus the shared Rust appearance projection. The count excludes `.test.`, `.d.ts`, and `/tests/`, and includes inline Rust tests. Package sizes sum the lengths of files in each output directory.

| 指标 / Metric | 基线 / Baseline | 候选 / Candidate |
| --- | ---: | ---: |
| NSH 测试通过 / NSH tests passed | 369 | 381 |
| Web 宿主测试通过 / Web host tests passed | 52 | 52 |
| Panel 源码物理行数 / Panel source lines | 33,335 | 34,180 |
| 桌面 Bundle 字节 / Native bundle bytes | 13,592,961 | 14,125,731 |
| Gateway Web 包字节 / Web package bytes | 22,249,665 | 22,306,002 |

## 性能对照 / Performance comparison

对照使用同一 Chrome `158.0.8127.108`、Gateway 二进制和夹具。表中采用首轮完整基线与提交 `b38e78f066` 的 Web 包，单位为毫秒，依次为 p50 / p95。每组计划 30 个样本。两者在 1,000 条会话的新浏览器上下文启动时各有一次等待 `Gateway: healthy` 超时，该行各统计 29 个成功样本。 [Chrome 基准 / Chrome benchmark](../../qa/nsh_prefs/README.md)

The comparison uses the same Chrome `158.0.8127.108`, Gateway binary, and fixtures. The table uses the first complete baseline and the Web package from `b38e78f066`. Times are p50 / p95 in milliseconds, with 30 planned samples per group. At 1,000 sessions, fresh browser context startup timed out once per package while waiting for `Gateway: healthy`, leaving 29 successful samples on each side.

| 会话 / Sessions | 指标 / Metric | 基线 / Baseline | 候选 / Candidate |
| ---: | --- | ---: | ---: |
| 100 | 页签切到 Chat / Switch tab to Chat | 309.14 / 817.60 | 310.54 / 330.92 |
| 100 | 筛选输入到结果 / Filter input to results | 6.27 / 10.01 | 7.33 / 13.13 |
| 100 | 新浏览器上下文到 Overview / Fresh browser context to Overview | 412.43 / 446.19 | 441.67 / 486.63 |
| 1,000 | 页签切到 Chat / Switch tab to Chat | 319.73 / 840.21 | 326.95 / 844.78 |
| 1,000 | 筛选输入到结果 / Filter input to results | 6.41 / 18.76 | 7.51 / 15.82 |
| 1,000 | 新浏览器上下文到 Overview / Fresh browser context to Overview | 408.96 / 424.93 | 459.89 / 528.52 |

重复基线的波动见下表。100 条会话的新上下文启动有一次超时。1,000 条会话首次复跑在配对阶段超时，第二次复跑每项完成 30 个样本。两种负载的候选启动延迟均高于首轮基线，低于复跑基线。macOS 同负载延迟和跨平台帧率仍未测量。

The table shows the variation between baseline runs. The repeated 100-session baseline had one fresh-context startup timeout. The first 1,000-session repeat timed out during pairing. The second produced 30 samples per operation. At both session counts, candidate startup latency fell between the first and repeated baseline measurements. Comparable macOS latency and cross-platform frame rates remain unmeasured.

| 重复基线会话数 / Repeat baseline sessions | 切到 Chat / Switch to Chat | 筛选 / Filter | 新上下文到 Overview / Fresh context to Overview |
| ---: | ---: | ---: | ---: |
| 100 | 331.21 / 7,832.03 | 7.67 / 14.34 | 455.52 / 534.41 |
| 1,000 | 854.99 / 2,896.72 | 19.88 / 35.34 | 727.88 / 937.88 |

宽屏看板加入后，`63118ece4e` 的 Web 包沿用同一 Chrome、固定 Gateway 和夹具，每项均取得 30 个成功样本。两种负载的新上下文启动中位数均高于前两组基线。切到 Chat 的尾部延迟介于两组基线之间。 / The Web package at `63118ece4e` with the wide board used the same Chrome, fixed Gateway, and fixtures and returned 30 successful samples per operation. Fresh-context startup median was higher than both baseline runs at each session count. The p95 for switching to Chat fell between the two baseline runs.

| 最终包会话数 / Final package sessions | 切到 Chat / Switch to Chat | 筛选 / Filter | 新上下文到 Overview / Fresh context to Overview |
| ---: | ---: | ---: | ---: |
| 100 | 345.45 / 5,383.56 | 15.03 / 31.22 | 559.65 / 735.76 |
| 1,000 | 857.82 / 1,862.78 | 16.61 / 35.62 | 747.02 / 871.50 |

全量测试结束后，按基线 100、候选 100、基线 1,000、候选 1,000 的顺序串行复跑，继续复用相同 Chrome、Gateway 和各负载的夹具。两种负载的候选启动中位数均低于这次基线，100 条会话的三项 p95 均高于同轮基线。1,000 条会话的新上下文启动等待 `Gateway: healthy` 时，基线一次超时、候选两次超时，该行分别统计 29 和 28 个成功样本，其余每组 30 个。两轮最终包测量的启动中位数变化方向不同。 / After the full test suite finished, the same Chrome, Gateway, and fixtures ran serially in this order: baseline 100, candidate 100, baseline 1,000, candidate 1,000. Both candidate startup medians fell below this baseline. At 100 sessions, all three candidate p95 values exceeded their paired baseline. Waiting for `Gateway: healthy` during fresh-context startup at 1,000 sessions timed out once in baseline and twice in the candidate, leaving 29 and 28 successful samples respectively. All other groups had 30. The startup median moved in opposite directions across the final package comparisons.

| 会话 / Sessions | 指标 / Metric | 串行基线 / Serial baseline | 串行候选 / Serial candidate |
| ---: | --- | ---: | ---: |
| 100 | 切到 Chat / Switch to Chat | 351.98 / 1,890.36 | 342.84 / 3,968.35 |
| 100 | 筛选 / Filter | 18.30 / 54.62 | 16.36 / 92.88 |
| 100 | 新上下文到 Overview / Fresh context to Overview | 805.97 / 1,051.20 | 759.95 / 1,316.18 |
| 1,000 | 切到 Chat / Switch to Chat | 835.83 / 6,873.49 | 831.61 / 1,315.09 |
| 1,000 | 筛选 / Filter | 11.99 / 26.53 | 8.92 / 20.46 |
| 1,000 | 新上下文到 Overview / Fresh context to Overview | 517.41 / 795.18 | 487.81 / 683.86 |

提交 `2e465134d` 的包用相同 Core、Chrome 和夹具串行比较。每组每项 30 个成功样本，无超时。 / The package at `2e465134d` was compared serially with the same Core, Chrome, and fixtures. Every operation in each group completed 30 measured samples with no timeouts.

| 会话 / Sessions | 操作 / Operation | 基线 p50 / p95 (ms) | 候选 p50 / p95 (ms) |
| ---: | --- | ---: | ---: |
| 100 | 切到 Chat / Switch to Chat | 326.62 / 3,851.90 | 330.81 / 1,824.26 |
| 100 | 输入到过滤结果 / Input to results | 10.22 / 24.54 | 9.46 / 17.27 |
| 100 | 新上下文到 Overview / Fresh context to Overview | 504.08 / 638.57 | 474.34 / 666.67 |
| 1,000 | 切到 Chat / Switch to Chat | 330.90 / 846.91 | 827.98 / 2,338.29 |
| 1,000 | 输入到过滤结果 / Input to results | 8.19 / 15.57 | 11.79 / 36.32 |
| 1,000 | 新上下文到 Overview / Fresh context to Overview | 477.42 / 611.93 | 540.56 / 665.56 |

1,000 条会话交换执行顺序后，候选切到 Chat 的中位数仍高于基线，尾部延迟方向反转。过滤输入的中位数与 p95 均高于基线。新上下文启动等待 `Gateway: healthy` 时，基线超时 1 次、候选超时 2 次，该行分别统计 29 和 28 个成功样本，其余每组 30 个。 / Reversing the order for 1,000 conversations reproduced the higher median time to switch to Chat, with the opposite result at p95. The filtering median and p95 were both higher. While waiting for `Gateway: healthy` on startup, baseline had one timeout and candidate had two. That row uses 29 and 28 successful samples respectively. Each other group has 30.

| 1,000 条会话 / 1,000 conversations | 基线 p50 / p95 (ms) | 候选 p50 / p95 (ms) |
| --- | ---: | ---: |
| 切到 Chat / Switch to Chat | 331.93 / 3,339.09 | 831.87 / 2,342.34 |
| 输入到过滤结果 / Input to results | 6.83 / 15.11 | 11.79 / 28.12 |
| 新上下文到 Overview / Fresh context to Overview | 459.02 / 737.91 | 515.60 / 633.49 |

诊断回放在点击事件和会话搜索及三条会话行出现在 DOM 之间加浏览器计时。此轮基线和候选中位数分别为 274.20 ms 和 272.15 ms，取得 29 和 30 个浏览器内样本。同轮驱动端中位数为 331.04 ms 和 333.32 ms（仅统计两种计时均存在的样本）。带诊断的回放未重现 500 ms 的差距，无法据这几组样本确定原因。 / A diagnostic replay timed the interval from the click event to the presence of the conversation search field and three rows in the DOM. Browser medians were 274.20 ms at baseline and 272.15 ms on the candidate, from 29 and 30 samples. Driver medians in the same replay were 331.04 ms and 333.32 ms for samples with both timings. The instrumented replay did not reproduce the 500 ms gap, and these runs did not establish its cause.

提交 `4123e79bae` 的包完成同条件串行回放。1,000 条会话的切换中位数接近基线，候选 p95 更高。切到 Chat 和启动超时从各组成功样本中排除，样本数见表。 / The package at `4123e79bae` completed a serial replay under the same conditions. At 1,000 sessions, the switch median was close to baseline and candidate p95 was higher. Switch and startup timeouts were excluded from the latency calculation. The table gives the successful sample counts.

| 会话 / Sessions | 操作 / Operation | 基线 p50 / p95 (ms), n | 候选 p50 / p95 (ms), n |
| --- | --- | ---: | ---: |
| 100 | 切到 Chat / Switch to Chat | 313.51 / 2,833.87, 29 | 324.73 / 817.89, 30 |
| 100 | 输入到过滤结果 / Input to results | 6.16 / 8.89, 30 | 7.50 / 11.46, 30 |
| 100 | 新上下文到 Overview / Fresh context to Overview | 421.28 / 465.99, 29 | 408.79 / 452.91, 29 |
| 1,000 | 切到 Chat / Switch to Chat | 327.30 / 2,841.74, 29 | 324.57 / 3,852.57, 28 |
| 1,000 | 输入到过滤结果 / Input to results | 6.17 / 9.66, 30 | 6.37 / 11.37, 30 |
| 1,000 | 新上下文到 Overview / Fresh context to Overview | 414.62 / 442.78, 29 | 416.82 / 463.48, 28 |

### 最终 Web 包 / Final Web package

修复原生宿主队列问题后的 `45f5ac302` 包与基线在同一 Chrome 和固定 Core 上串行测试。每项均获得 30 个成功样本。1,000 条会话的切换中位数下降 5.50 ms，p95 增加 10.11 ms。两种规模的输入过滤均较慢。 / The package at `45f5ac302`, which includes the native queue fix, ran serially against baseline with the same Chrome and pinned Core. Each operation returned 30 successful samples. At 1,000 conversations, the switch median fell by 5.50 ms and p95 rose by 10.11 ms. Filtering was slower at both sizes.

| 会话 / Sessions | 操作 / Operation | 基线 p50 / p95 (ms) | 候选 p50 / p95 (ms) |
| --- | --- | ---: | ---: |
| 100 | 切到 Chat / Switch to Chat | 308.35 / 336.64 | 307.59 / 334.50 |
| 100 | 输入到过滤结果 / Input to results | 7.44 / 14.38 | 7.76 / 16.52 |
| 100 | 新上下文到 Overview / Fresh context to Overview | 425.05 / 483.97 | 417.73 / 442.52 |
| 1,000 | 切到 Chat / Switch to Chat | 326.06 / 828.08 | 320.56 / 838.19 |
| 1,000 | 输入到过滤结果 / Input to results | 5.58 / 13.61 | 6.85 / 16.51 |
| 1,000 | 新上下文到 Overview / Fresh context to Overview | 413.16 / 590.99 | 414.77 / 452.59 |

### macOS 原生切换与筛选 / Native macOS switching and filtering

首轮候选在 100 和 1,000 条会话的预热中均出现 `the ordinary RPC queue is full`，会话列表未加载。总览首次打开会同时读取健康、系统、记忆和 Cron，切回 Chat 时这些请求可能占满原生宿主的四个普通 RPC 槽位。修复后，系统和记忆指标顺序读取，状态仍有效时才加载 Cron。健康检查独立运行。 / Both candidate workloads hit `the ordinary RPC queue is full` during warmup, preventing the conversation list from loading. Overview started health, system, memory, and Cron reads together. These could occupy all four ordinary native RPC slots when switching back to Chat. The fix reads system and memory metrics in sequence, then loads Cron if the Overview view is still active. The health check runs independently. [Metrics](../../interfaces/panel/modules/DashboardMetrics.tsx) · [Native RPC host](../../desktop/nsh-shell/src/panel_host.rs)

基线和修复后的候选使用同一 Core（`49e1770f02d3`）和相同会话夹具，在 1,100 × 760 的 macOS 窗口串行测试。每组五次预热，表中每项均为 30 个成功样本。计时从无障碍驱动发起操作到目标会话行可见，包含自动化开销。两种规模均未再出现队列拒绝。 / Baseline and the fixed candidate ran serially with the same Core (`49e1770f02d3`) and conversation fixtures in a 1,100 × 760 macOS window. Each run had five warmups and each reported operation had 30 successful samples. The timer includes accessibility automation from action initiation until the expected rows were visible. Neither workload hit the queue rejection after the fix. [Replay driver](../../qa/nsh_prefs/native_panel_benchmark.py)

| 会话 / Sessions | 操作 / Operation | 基线 p50 / p95 (ms) | 候选 p50 / p95 (ms) |
| --- | --- | ---: | ---: |
| 100 | 切到 Chat / Switch to Chat | 376.21 / 429.27 | 409.49 / 439.97 |
| 100 | 输入到过滤结果 / Input to results | 939.78 / 952.30 | 939.22 / 951.89 |
| 1,000 | 切到 Chat / Switch to Chat | 420.30 / 441.32 | 423.60 / 447.92 |
| 1,000 | 输入到过滤结果 / Input to results | 939.94 / 970.24 | 940.04 / 965.34 |
