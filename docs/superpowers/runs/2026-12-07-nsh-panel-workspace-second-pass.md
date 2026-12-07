# NSH Panel 第二轮工作区恢复验收 / NSH Panel workspace second-pass verification

历史行为来自 `4cc118298a232ae0f442c85806f3aec70f9b0106`。前后对照的当前基线为 `47ebd4f1b259a9f3a6bf18bea19baf4982ff0825`。本轮在 `restore/nsh-panel-workspace` 实施。/ Historical behavior comes from `4cc118298a232ae0f442c85806f3aec70f9b0106`. The current baseline is `47ebd4f1b259a9f3a6bf18bea19baf4982ff0825`. This pass uses `restore/nsh-panel-workspace`. [设计 / Design](../specs/2026-12-07-nsh-panel-workspace-second-pass-design.md) · [上一轮 / Previous pass](2026-12-06-nsh-chat-workspace.md)

## 对照与连线 / Reference crosswalk

| 来源 / Source | 已核对的行为或实现 / Observed behavior or implementation | Aleph 接线 / Aleph integration |
| --- | --- | --- |
| Tauri + Leptos `4cc118298` | `layout_toggle.rs` 独立控制开合。`WorkspaceState` 保存宽度和未读制品，跟踪当前运行内手动收起。`WorkspacePanel` 提供文件、任务、Canvas 和 Browser。 / Separate split visibility, stored width, unread artifacts, and per-run dismissal. | Chat、Team Chat 与 Terminal 共用 `WorkspacePane` 和 `WorkspaceToggle`。Chat 保存当前作用域的选择，文件列表和未读数共用授权读取。Canvas 仅从实时且归属当前运行的结果打开，手动收起后本轮不再自动打开。 / Shared pane and toggle, scoped selection, one authorized file read path, and live run-scoped Canvas reveal. |
| Noop `app/ui/sidebar.tsx` | 共享目录行管理标题、选中状态及操作。 / Shared sidebar rows own title, selection, and actions. | 复用 Shell 的 `PanelChrome`、`panelLook`、设置导航与表单控件。页签及工作区的应用状态仍由各自既有模块读取。 / Reuse shell chrome, navigation and controls with existing per-module data. |
| NSH `examples/`、NSH Apps、ADR 001–009、协议 v1 | 原生组件、作用域状态和紧凑返回；宿主交付事件，应用按授权契约读取。 / Native controls, scoped state, compact Back, and host event delivery. | 使用 NSH `ResizablePanelGroup`、紧凑覆盖面板和原生焦点。宽度通过已有 Rust 偏好模型保存。NSH 0.8 的分隔控件没有双击回调，宽度恢复由现有显式复位键完成。 / Use the NSH split, compact pane, native focus, and existing Rust width preference. The NSH 0.8 divider exposes no double-press callback. The explicit reset control restores width. |
| 当前 Rust Core 与 Capability / Current Rust Core and Capability | `artifacts.summary`、`session.artifact`、版本化运行集合以及授权 Team 任务观察接口已经存在。 / Core already exposes authorized file summaries, invalidations, versioned running sets, and team task observations. | 复用现有方法和可见性投影。桌面客户端转发运行集合，队列溢出后触发既有失效通知，Panel 重新读取。Team Chat 摘要与任务详情使用同一份观察数据。 / Reuse Core methods and visibility projection. Desktop forwards running sets and uses the existing staleness signal on overflow. The task strip shares its observation with Teams detail. |

[NSH Apps](https://nsh.dev/apps/) · [NSH 协议 / NSH protocol](../../research/NSH_PROTOCOL_V1.md) · [功能入口 / Feature locator](../../reference/FEATURE_LOCATOR.md#61-流式回显与工作区面板-streaming-echo--workspace-panel)

## 页签与设置 / Tabs and settings

| 区域 / Area | 现行入口与行为 / Current surfaces and behavior |
| --- | --- |
| Chat、Sessions、Overview、Projects、Teams、Agents | 共用 Shell 和作用域导航。项目会话嵌入 Chat。Team Chat 任务摘要打开 Teams 中同一任务的详情。 / Shared Shell and scoped navigation. Projects embeds Chat. The Team Chat task strip links to the same Teams detail. |
| Memory、Capabilities、Terminal、Voice、社区页签 / Community tabs | 由 Shell 根据当前授权挂载。Terminal 共用右栏外框，社区页签沿用其宿主和作用域。 / The Shell mounts granted modules. Terminal shares the right pane. Community tabs use their existing host and scope. |
| 基础 / Basic | 常规、外观、行为、快捷键、页签布局和会话历史。 / General, Appearance, Behavior, Shortcuts, Tab Layout, and Session History. |
| AI | 模型、嵌入、重排序、生成、搜索抓取和记忆。旧向量库与 `access_boost` 配置已由当前记忆工作流接替。 / Models, Embedding, Reranking, Generation, Search and Fetch, and Memory. Current Memory workflows supersede the legacy vector database and `access_boost` settings. |
| 频道与扩展 / Channels and extensions | 频道及平台详情、MCP、插件、Skills、ACP、Browser、内置命令、能力组。 / Channels and platform detail, MCP, Plugins, Skills, ACP, Browser, Built-in Commands, and Capability Groups. |
| 高级与服务 / Advanced and services | 策略、安全、执行、工作区、网络与集群。 / Policies, Security, Execution, Workspaces, and Network & Cluster. |

25 个现行设置入口见共享路由。字段级验收按下文记录。/ The shared registry lists 25 current settings entries. Field-level verification is recorded below. [设置路由 / Settings registry](../../../interfaces/panel/shell/settingsSections.ts) · [当前参考 / Current reference](../../reference/DESKTOP_SHELL.md)

## 可比性能 / Comparable performance

在同一台 macOS 主机、同一 Chrome、原生 TLS Web v1、同一 Core 可执行文件和 390 × 844 视口测量。每包 3 次预热、25 次采样。表中使用 nearest-rank 百分位。打开路径从点击 Files 到预览按钮可见，预览路径从点击预览到正文可见。两包使用同一个 `workspace-benchmark.cjs`。 / Same macOS host, Chrome, native TLS Web v1, Core binary, and 390 × 844 viewport. Each package uses three warmups, 25 samples, and nearest-rank percentiles. File open spans the click to a visible preview button. Preview spans its click to visible text. Both packages use the same benchmark driver.

| 指标 / Metric | 基线 / Baseline | 本轮 / This pass |
| --- | ---: | ---: |
| 展开会话文件 p50 / p95，ms / Open Files | 59.067 / 60.680 | 37.271 / 39.105 |
| 纯文本预览 p50 / p95，ms / Text preview | 61.150 / 64.085 | 50.079 / 53.323 |
| 测量区间 `artifacts.summary` 次数 / Summary calls during samples | 25 | 0 |
| 测量区间 `artifacts.read_text` 次数 / Text reads during samples | 25 | 25 |
| Web 包字节数，109 个文件 / Web package bytes, 109 files | 22,825,799 | 22,832,789 |
| 源代码行数，186 个文件 / Source lines, 186 files | 40,866 | 41,169 |

`artifacts.summary` 仍用于会话首次读取及失效后更新。样本已打开同一会话，测量重开路径。代码行数包含 `interfaces/panel` 的 Git 跟踪 Rust/JS/TS/TSX 源及 `shared/client/src/connection.rs`，排除独立测试文件及测试目录，保留 Rust 内联测试。 / The authorized summary still runs on first entry and after invalidation. Samples measure repeated opening in the same conversation. Source lines include tracked Rust and JavaScript/TypeScript sources in Panel and the shared client connection file, excluding standalone test files and directories and including inline Rust tests.

Core SHA-256 `b7beb1f14df00a564f04c3c9474788e9bd182fe7a0c00ac6b27d5118b03514f0`，复用分支 `1f1da30aff` 的可执行文件。该提交相对基线仅修改 Teams 界面。基线与本轮 Web 资产 manifest SHA-256 分别为 `374416ea990b8acc02b5ed72586059b602ed8428162c40c581fbf1556db61e3a` 与 `b3848fb45401d238ba0bf378642eae71a882da1127395e4ce3afff22ea1974f2`。 / The Core binary was reused from `1f1da30aff`, whose changes from the baseline affect only the Teams UI. The listed hashes identify the Core binary and both Web asset manifests.

## 验收 / Verification

| 环境 / Surface | 本轮结果 / This pass |
| --- | --- |
| NSH 组件与 Web 宿主 / NSH components and Web host | `nsh check interfaces/panel` 通过，NSH 521/521，Web 宿主 52/52。回归包含 Canvas 回执前事件、覆盖已打开的白板、同轮手动收起、跨页团队任务摘要、旧运行快照及失效后读回。 / Type checking passed, along with 521 NSH tests and 52 Web host tests. Regressions cover Canvas event order and dismissal, task refresh across pages, and running-set ordering and recovery. |
| 共享客户端 / Shared client | 77 个 Rust 用例通过，覆盖真实 Unix socket 帧、队列满时的丢帧计数与 RPC 响应。未筛选套件有一项 Voice IPC 测试超时，相同超时在基线上复现。 / All 77 other tests pass, including Unix socket delivery and overflow without blocking RPC. The unfiltered suite has one Voice IPC timeout also reproduced on the baseline. |
| 配对 Web 文件 / Paired Web Files | 390 px 返回归还焦点，1320 px 可在标题栏收起，键盘与拖拽实测栏宽 400 → 424 / 448 px。验证上传、逐字节下载、Markdown、PNG、JPEG、固定、复用及非所有者下载拒绝。 / Compact Back restores focus at 390 px. The header collapses the pane at 1320 px. Keyboard and pointer paths resize 400 px to 424 and 448 px. Upload, byte-identical download, Markdown, PNG, JPEG, pinning, reuse, and refusal for an unauthorized member passed. |
| 配对 Web Canvas / Paired Web Canvas | 通过真实 Gateway 新建白板、保存矩形至修订号 2，收起并重开后保留编辑器，返回目录可看到已保存图形。 / Created a whiteboard through the Gateway, saved a rectangle at revision 2, preserved the editor across collapse, and confirmed the saved shape in the library. |
| 配对 Web Teams 和设置 / Paired Web Teams and Settings | Teams 工作区及 Gateway 操作通过。独立夹具验证默认模型、嵌入服务商、执行限制、记忆、Skills 保存和读回，及会话历史分页。 / Teams workspace and Gateway operations passed. Independent fixtures verified writes and readback for default model provider, embedding provider, execution limits, Memory, and Skills, plus session archive pagination. |
| 原生桌面 / Native desktop | macOS `tsx-panel` 构建成功，窗口启动后因桌面锁定未进入可交互验收。此次原生 Browser、真实 Design 原型、桌面附件选择及 Linux/Windows 实机未获得新版通过的回执。 / The macOS `tsx-panel` build succeeded. The locked desktop prevented interactive verification after launch. There is no current-build live receipt for native Browser, managed Design prototypes, the desktop file picker, Linux, or Windows. |

复现从 [S2 Web 夹具](../../../qa/nsh_s2_shell/README.md) 开始。为同一 Core 分别传入基线及候选 Web 包，使用 `--web-only --chat-attachments --conversation-files` 和 `ALEPH_WORKSPACE_BENCHMARK=1`。新版用 `ALEPH_WORKSPACE_TOGGLE=1` 增验开合控件与 Canvas。独立关闭 benchmark 环境变量以验证文件托盘。设置场景使用各自隔离的 Gateway，区分配置写入、读回与进程落盘检查。 / Start with the S2 Web fixture. Use the same Core with each Web package, `--web-only --chat-attachments --conversation-files`, and `ALEPH_WORKSPACE_BENCHMARK=1`. Enable `ALEPH_WORKSPACE_TOGGLE=1` for the toggle and Canvas checks. Run independently without benchmark mode to exercise the tray. Use separate Gateway configurations for each Settings fixture.

[桌面附件夹具 / Native attachment fixture](../../../qa/nsh_s3_chat/README.md#macos-native-attachment--macos-原生附件) · [原生 Browser 夹具 / Native Browser fixture](../../../qa/nsh_desktop_browser.py)
