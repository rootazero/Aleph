# 桌面侧栏更新验收 / Desktop sidebar update verification

让用户在左下角确认更新，保留主内容空间和未提交的修改。 / Make installation accessible from the bottom left without covering content or discarding edits when the dialog closes.

[设计 / Design](../specs/2026-12-14-panel-sidebar-update-design.md) · [计划 / Plan](../plans/2026-12-14-panel-sidebar-update.md) · [桌面行为 / Desktop behavior](../../reference/DESKTOP_SHELL.md#构建与更新--build-and-update)

## 对照 / Comparison

| 对象 / Subject | 观察 / Observation | 处理 / Decision |
| --- | --- | --- |
| Aleph `v26.9.1` | Chrome 159 单独运行 Tauri 提示模板，宽 500、800、1280 CSS px 各五次，顶部均被覆盖 41 px。 / The isolated Tauri template covered the first 41 CSS pixels at all three widths in five trials each. | `f84dffa264` 已移除旧宿主。此结果只说明旧版行为。 / The removed host is historical context only. |
| Aleph `73d303f437` | NSH 托盘可检查，系统通知可安装，Panel 缺少入口。 / Tray checks and native notification installation existed. The Panel had no action. | 沿用检查周期、包校验和安装顺序，增加原生状态和确认请求。 / Keep scheduling, package verification and installation order. Add native status and confirmation. |
| magpie `1cc1b40abb` | `internal/gui/assets/app.js` 的 `renderUpdateBadge` 和 `confirmUpdate` 处理顶栏提示、确认和重试。 / Source inspection found a conditional header badge, confirmation and retry. | 采用按需显示和重试。位置遵循 Aleph 侧栏。 / Adopt conditional visibility and retry in the Aleph sidebar. |

## 原生布局 / Native layout

Linux NSH 0.8.0 开发宿主在隔离的 Wayland 会话中渲染两版 Panel。原生截图模式不支持 `host.handlers`，因此仅在临时副本中替换宿主数据源，注入版本 `2.0.0` 和两个运行中的会话。中英文分别验证宽窄窗口、点击、确认框和 Esc 取消。 / The Linux NSH 0.8.0 development host rendered both revisions in an isolated Wayland session. Native capture lacks `host.handlers`, so temporary copies used a fixture host with version `2.0.0` and two active sessions. Both languages and sizes exercised opening and dismissing the dialog with Esc.

| 窗口 / Window | 左栏 / Sidebar | 入口 / Action | 主区差异像素，中 / 英 / Changed main-area pixels, zh / en | 基线重复，中 / 英 / Baseline repeat, zh / en |
| --- | --- | --- | --- | --- |
| 1024 × 768 | 230 px | 更新 / Update | 226 / 282 | 344 / 166 |
| 520 × 660 | 64 px | 更新 / ↑ (`Update`) | 165 / 359 | 344 / 361 |

两组都从宽屏直接缩窄，截图前未打开确认框。逐像素比较左栏右侧的 RGB 值，所有差异都在[语音动画](../../../interfaces/panel/modules/chat/ComposerIcons.tsx)的同一块 22 × 22 区域内。主区其余像素没有变化。 / Both captures resized directly before opening the dialog. Every RGB difference to the right of the sidebar fell within the same 22 × 22 animated voice control in the baseline repeat and the candidate comparison. All other pixels there matched.

## 并发检查 / Concurrent checks

[检查实验](../../../qa/nsh_s2_shell/update_burst.py)直接编译两个版本的 `Updates::run_check` 和对应的状态定义。每轮启动一次自动检查，再触发手动检查。替身更新器保持挂起，逐个轮询每个任务一次，统计进入 `Updater::check` 的次数。每个规模五轮结果一致。 / The probe compiles each revision's check method and state. It polls one timer check and then each manual request once while the test updater stays pending. All five trials at each size produced identical counts.

| 同时请求 / Concurrent requests | 1 | 2 | 8 | 32 | 100 | 256 |
| --- | --- | --- | --- | --- | --- | --- |
| 基线调用 / Baseline calls | 1 | 2 | 8 | 32 | 100 | 256 |
| 新版调用 / Candidate calls | 1 | 1 | 1 | 1 | 1 | 1 |

该结果只衡量在途检查合并。实验没有发出网络请求，也没有测量真实下载速度或用户触发频率。 / This measures coalescing only. No network requests were made. It says nothing about download speed or how frequently users check.

## 响应与代码量 / Timing and code size

对比 `73d303f437` 与 `586f5784c7`。每格是五次运行各自中位数的中位数，括号为五个值的范围，单位为毫秒。首组通过 `taskset -c 4-7` 限定 CPU，复测采用系统默认调度。机器同时有其他构建与测试。 / Each cell reports the median and range of five run medians in milliseconds. The first batch used CPUs 4–7. The repeat used default scheduling. Builds and tests shared the machine.

| 操作 / Interaction | 首组基线 / First baseline | 首组新版 / First candidate | 复测基线 / Repeat baseline | 复测新版 / Repeat candidate |
| --- | --- | --- | --- | --- |
| 无更新时收放侧栏 / Toggle while idle | 4.50 (2.58–6.28) | 5.91 (3.60–7.20) | 3.56 (2.32–4.75) | 3.89 (2.26–4.18) |
| 发出候选事件后收放 / Toggle after offer | 3.72 (2.62–4.03) | 3.85 (3.30–5.81) | 2.63 (2.36–3.28) | 3.59 (3.03–4.82) |
| 打开确认框 / Open dialog | — | 1.59 (1.33–2.20) | — | 1.53 (1.06–2.68) |

前两组共测量 400 次收放和 50 次打开，20 次运行中失败 0 次。新版收到候选后，10 对收放用时中有 9 对更长，未达到 100 倍提速。主内容区始终为 `(230,6) 788×756`。英文按钮在 `(8,667) 62×28`，下边距会话计数 15 px。每个新版 Panel 启动读取一次本机状态，基线零次。空闲 250 ms 以及反复收放期间两版均无额外读取。所有取消操作发起零次安装。 / All 20 runs in the first two batches passed, covering 400 measured toggles and 50 dialog openings. After an offer the candidate took longer in nine of ten pairs. The 100× speedup target was missed. The main pane stayed at the same coordinates and size. The English control cleared the session count by 15 px. Each new Panel read native status once at startup. Neither version made additional reads during idle or toggles. Cancelling never requested installation.

再固定 CPU 4–7 交替运行 20 对，同时执行 Panel 套件。40 次运行全部通过，增加 800 次收放、100 次打开。无更新时两版中位数为 4.18 和 3.95 ms。收到候选后为 3.80 和 4.37 ms，20 对中新版有 11 对较慢。逐对计算新版减基线再取中位数，空闲为 −0.32 ms，收到候选后为 +0.27 ms（范围 −2.57 到 +4.44 ms）。打开确认框中位数为 1.64 ms。所有 60 次运行的尺寸和读取次数符合上文记录。

A further 20 pairs on CPUs 4–7 ran alongside the Panel suite. All 40 runs passed, adding 800 toggles and 100 openings. Baseline and candidate medians were 4.18 and 3.95 ms while idle, 3.80 and 4.37 ms after an offer. The candidate was slower after an offer in 11 of 20 pairs. Median within-pair differences were −0.32 ms idle and +0.27 ms after an offer (range −2.57 to +4.44 ms). Opening took 1.64 ms at the median. All 60 runs agreed on geometry and read counts.

同范围生产文件按物理行数统计，含空行、注释、权限清单和新文件，排除专用测试文件、Rust 末尾测试模块和测试专用 RPC 辅助函数。宿主 2,973 → 3,234，Panel 2,522 → 2,678，合计 5,495 → 5,912（+7.59%），未减半。`lines.json` 给出逐文件计数。 / Matching production files grew by 417 lines including new files, comments, blank lines and permissions, excluding dedicated tests, trailing Rust test modules and the test-only RPC helper. The half-size target was missed.

Linux `rustc -Zprint-type-sizes` 诊断对照初版 `9d453a3b56` 和最终版，`State` 528 → 40 字节，`Offers` 536 → 48 字节。安装任务和状态机共享 `Arc<Available>`。这里只统计内联布局，堆上包内容和进程内存另计。 / In the initial and final implementations, the installer and state machine moved from package copies to a shared immutable package. Compiler-reported inline sizes exclude heap storage and process memory.

## 连接与安装边界 / Connections and installation boundaries

`qa/auto_mode_dual.py` 在变更前运行一次、变更后运行两次。三次均从网络关闭的 Desktop IPC 启动，在同一 Core 开启 `gateway:network` 并配对 WebSocket Panel，路由重叠 3 对，执行重叠 4 对。关闭网络后 WebSocket 收到 1001，IPC 继续完成对话和历史读取。使用本机现有 `aleph-server` 26.9.1，SHA-256 为 `5b57aa6b2db859524eba883066b40a1a0135a3d7330a706e15a882e10fe92cc3`，构建提交未知。 / All three transport runs started on Desktop IPC with networking off. The same Core then served a paired WebSocket Panel with three overlapping routing pairs and four overlapping execution pairs. Disabling networking closed the socket with code 1001. IPC completed a subsequent turn and history read. The existing server binary above has no verified build revision.

双通道实验只验证连接。原生桥测试通过真实 NSH 引擎连接模拟的窗口接收端，覆盖本机和远程目标。Panel 交互使用模拟安装，Web 宿主拒绝两个安装相关方法。没有安装、替换或重启用户应用。未在 macOS、Windows 实机运行，未运行托管 CI。 / The transport experiment checks connectivity. Bridge tests use the NSH engine with a simulated window receiver for both Local and Remote targets. Panel tests simulate installation. The Web host rejects both desktop update methods. No live package swap, restart, macOS or Windows run, or hosted CI was performed.

## 安装失败与草稿 / Interrupted edits

本机换包可能在停止自管 Core 之后失败。断线会卸载设置页，仅模拟安装失败事件无法复现这次丢失。[回归用例](../../../interfaces/panel/App.test.tsx)在修复前复现了先断线和先失败两种顺序，14 项中 2 项失败。补测重试以及候选撤回和替换时，各自再现了 2 项失败。最终更新用例 16/16、Embedding 用例 15/15，两组有重叠。 / A swap can fail after stopping the owned Core. The settings page unmounts on disconnect. A failure event alone missed this. Both event orders failed before the fix, followed by two failures each in the retry and changed-offer runs. The final 16 update tests and 15 Embedding tests passed. The sets overlap.

[Shell](../../../interfaces/panel/shell/Shell.tsx) 仅在内存里保留此次更新打断的编辑。同一端点、同一用户重开 [Embedding](../../../interfaces/panel/shell/GatewayEmbeddingProviders.tsx) 时，将改过的非密钥字段合入最新配置。未保存的 API 密钥必须重新输入。切换端点或用户、主动丢弃以及已删除的服务商均不恢复。未提供跨进程重启的草稿存储。 / Reopening Embedding for the same endpoint and subject merges changed fields into fresh data. The in-memory draft excludes the API key. A different target, explicit discard, provider deletion or process restart prevents recovery.

## 回归验证 / Regression results

| 范围 / Scope | 实测 / Observed |
| --- | --- |
| Panel | `nsh build`、`nsh check` 成功，完整测试 `-j3` 745/745，零跳过，含 16 项更新交互。 / Build and check passed. All 745 tests passed with zero skips, including 16 update scenarios. |
| Web 与桥接 / Web and bridge | `web/host.test.mjs` 55/55，`panel_bridge.test.mjs` 17/17。生成的 `capabilities.json` 包含两个本机方法。 / Both native methods were in the built manifest. |
| 宿主 / Hosts | `tsx-panel` 120/120。默认双包测试 133 通过、2 忽略。两项忽略测试在专用环境中各自通过。发布清单选择 2/2。不同构建之间有重复测试。 / The default two-package suite passed 133. Both ignored tests passed separately with dedicated fixtures. Release manifest checks passed 2/2. Feature suites overlap. |
| 状态回归 / Offer regressions | 加入撤回、同版本换包测试先得到 14 通过、3 失败，修复后 17/17。 / The withdrawal and same-version replacement cases reproduced three failures alongside 14 passes. All 17 passed after the fix. |

使用上述服务端在临时目录中验证了两个宿主共享同一个 IPC 子进程。另一项测试验证宿主接入已就绪的本机 Gateway 时不会另启进程。首次使用独立 Web 环境，TLS 监听无法响应测试的明文 HTTP 探测。改用 Desktop IPC 启用本机网络，`/health` 和 `/ready` 均返回 200，后者带有 `x-aleph-panel-shell: nsh-v1`，接入测试通过。 / Two hosts shared a single IPC child in an isolated profile. The separate admission test expects local HTTP and failed against the TLS Web fixture. Enabling networking through Desktop IPC returned 200 on both endpoints and the expected shell header on `/ready`. The host admitted the running Gateway without launching a replacement.

基线 Panel 首轮 727/729，Runtimes 迟到回复与 Voice 禁用用例超时，原样单跑和新版全量均通过。宿主开发过程中一次语音取消用例超时，最终默认库首次运行另有一次 `voice_tests.rs:350` 清理超时。后者原样单跑通过，连续两轮默认库均 113/113。未更改语音代码或超时，间歇原因未定位。 / Both baseline Panel timeouts passed in isolation and in the final suite. A voice cancellation timeout during development and a separate cleanup timeout in the first final default library run did not recur on reruns. The cleanup test passed in isolation and both default library repeats passed all 113 tests. The intermittent cause remains unresolved.

严格 Clippy 在两版均止于 `shared/protocol/src/loop_wakeups.rs:174` 的 `large_enum_variant`。`--no-deps` 对照默认配置及 `tsx-panel`，警告文本和数量均与基线相同，未添加豁免。NSH 仍报告导出注释、组件解构和测试宿主权限相关提示。 / Strict Clippy stopped at the same shared protocol lint on both revisions. Shell-only warning messages and counts matched the baseline for both configurations without suppressions. Existing NSH notices cover export documentation, destructured props and test host permissions.

## 复现 / Reproduction

在包含新入口的提交上，从仓库根目录执行。`SERVER` 指向已构建的 Aleph 服务端。输出目录需使用新路径。 / Run from the repository root at a revision with the new action. Use a built server and fresh output directories.

```sh
nsh build interfaces/panel -o interfaces/panel/out-bundle
cargo test -p aleph-nsh-shell --features tsx-panel --lib
cargo check -p aleph-nsh-shell
cargo test --locked -p aleph-desktop-host -p aleph-nsh-shell
node --test desktop/nsh-shell/tests/panel_bridge.test.mjs
nsh check interfaces/panel
nsh test interfaces/panel -j3
node --test interfaces/panel/web/host.test.mjs
python3 -m unittest scripts.tests.test_nsh_package.ReleaseManifestSelection
taskset -c 4-7 python3 qa/nsh_s2_shell/sidebar_update.py .superpowers/sidebar-update/pairs
python3 qa/nsh_s2_shell/sidebar_update.py .superpowers/sidebar-update/repeat
taskset -c 4-7 python3 qa/nsh_s2_shell/sidebar_update.py .superpowers/sidebar-update/extra --pairs 20
python3 qa/nsh_s2_shell/update_burst.py
uvx --from 'websockets>=15' python qa/auto_mode_dual.py "$SERVER" .superpowers/sidebar-update/dual
```

[对照脚本](../../../qa/nsh_s2_shell/sidebar_update.py)对两份 Git 快照各自提取 TSX、主题和权限清单，共用当前 Rust 绑定及 NSH 测试宿主。[场景](../../../qa/nsh_s2_shell/sidebar_update.test.tsx)注入相同的候选事件，按 AB、BA 交替执行五对。各版分别在空闲和收到候选事件后收起再展开侧栏，丢弃前三次，取后十次的中位数。另测新版打开确认框，每轮预热一次后测五次。耗时包含测试驱动和布局同步。250 ms 空闲期只统计 Panel 的状态读取，不能据此推断六小时内的网络请求次数。

The benchmark extracts separate TSX, theme and permission snapshots and uses the same Rust bindings and NSH test runner. Five pairs alternate AB and BA. Each run discards three warmups and takes the median of ten hide/show cycles separately when idle and after the same offer event. The new dialog is timed separately after one warmup and five measured openings per run. Timings include the driver and layout synchronization. The 250 ms idle window measures Panel reads only. It cannot establish network activity over six hours.
