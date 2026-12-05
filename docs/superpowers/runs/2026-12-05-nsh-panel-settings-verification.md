# NSH Panel 设置恢复验收 / NSH Panel settings restoration verification

## 环境与范围 / Environment and scope

基线为 `169fc17c1`，视觉与交互参考为 `4cc118298`。测试在同一台 arm64 Mac、macOS 27.2.1 与 NSH 0.8.0 (`9a8afff`) 上运行。Core Gateway 从相同基线以 `cargo build --locked --bin aleph-server` 构建，本次实现未改动其处理程序。测试使用独立数据目录和 22 条合成归档。

The implementation baseline is `169fc17c1`. The visual and interaction reference is `4cc118298`. Tests ran on the same arm64 Mac, macOS 27.2.1 and NSH 0.8.0 (`9a8afff`). The Core Gateway was built from the baseline with `cargo build --locked --bin aleph-server`. Its handlers are unchanged by this implementation. The fixture uses a separate data directory and 22 synthetic archived sessions.

## 布局投影 / Layout projection

[基准脚本 / Benchmark](../../../qa/nsh_prefs/layout_projection.test.tsx) 在两份检出中临时复制到 `interfaces/panel/LayoutProjectionBench.test.tsx`，各自运行 `nsh test interfaces/panel --filter 'measure layout projection'`。每种输入预热 20 次，采集 9 组，每组 120 次 `PanelModel.view`，报告每次调用的组内平均耗时。合成输入保留指定数量的下线 Tab，半数隐藏。p95 为 9 组样本的最近秩估计。

Copy the benchmark to `interfaces/panel/LayoutProjectionBench.test.tsx` in each checkout and run the filtered command above. Each case warms up with 20 calls and samples nine blocks of 120 calls. Each sample is mean latency per call. Half of the synthetic retained unavailable tabs are hidden. p95 uses the nearest rank over the nine samples.

| 保留项 / Retained tabs | 基线中位数 / Baseline median | 候选中位数 / Candidate median | 基线 p95 / Baseline p95 | 候选 p95 / Candidate p95 |
| ---: | ---: | ---: | ---: | ---: |
| 0 | 0.0537 ms | 0.0554 ms | 0.0548 ms | 0.0595 ms |
| 100 | 0.2940 ms | 0.2376 ms | 0.2980 ms | 0.2564 ms |
| 1000 | 8.4865 ms | 1.8492 ms | 8.5730 ms | 1.8736 ms |

1000 项合成输入的中位耗时降低约 78.2%，相当于 4.59 倍。空布局的中位耗时增加 0.0017 ms。 / The 1000-tab synthetic case took 78.2% less time at the median, or 4.59× faster. Empty-layout median latency increased by 0.0017 ms.

## 真实 Desktop IPC / Real Desktop IPC

使用现有 [`desktop_rpc`](../../../qa/nsh_s2_shell/session_restart.py) 通过同账户 Unix socket 连接已启动的隔离 Gateway。每种请求采样 9 次，检查返回的模型、页数或夹具标记。下表包含同一 Gateway 的传输和处理时间。 / The existing `desktop_rpc` driver connected to the running isolated Gateway over its same-account Unix socket. Each call was sampled nine times and checked for the expected data, pagination or fixture marker. Times include transport and handling on that Gateway.

| 请求 / Request | 中位数 / Median | p95 |
| --- | ---: | ---: |
| `general_config.get` | 0.196 ms | 0.505 ms |
| `memory.sessions.summary`，首页 / first page | 1.925 ms | 2.682 ms |
| `memory.sessions.summary`，次页 / second page | 1.545 ms | 1.851 ms |
| `memory.sessions.preview`，对话 / transcript | 0.516 ms | 1.051 ms |
| `memory.sessions.preview`，工具 / tools | 0.315 ms | 0.438 ms |
| `memory.sessions.preview`，附件元数据 / attachment metadata | 0.236 ms | 1.088 ms |

真实 Gateway 另验证了主体只收到 21 条可见记录，读取另一主体的会话和不存在的会话均被拒绝。 / A separate Gateway check returned 21 visible records and refused transcript reads for another principal's session and an unknown session.

[`panel_settings.py`](../../../qa/nsh_prefs/panel_settings.py) 驱动原生窗口、布局落盘和重启，并从按下控件量到首屏归档、详情及写入。在本次运行中，系统报告 `IOConsoleLocked = Yes`，窗口 `onscreen: False`，辅助功能树返回零项。真实窗口操作、键盘焦点顺序、重启交互和对应的端到端耗时仍待测。 / The desktop driver exercises the window, layout storage and relaunch, timing from input to archive list, detail and file write. During this run, macOS reported a locked console and an off-screen window, and exposed zero accessibility controls. Physical window interaction, keyboard focus order, relaunch interaction and end-to-end timings remain pending.

## 自动化与发布范围 / Automation and release scope

- Panel 280 项、Web host 51 项和桌面存储 2 项测试通过，Panel 类型检查通过。覆盖同身份重连后的保存重试、损坏布局的书签直达、旧存储迁移以及归档预览。 / All 280 Panel tests, 51 Web host tests and two desktop storage tests passed. Panel type checking passed. Tests cover save retry after same-identity reconnect, direct bookmarks with a damaged layout, legacy storage migration and archive previews.
- 历史主题颜色与字号层级映射到 Rust 生成的 NSH 主题。主框架、共享侧栏和恢复的设置页采用同主题。现有模块仍负责各自正文、功能控件与专用文案，原生字体沿用系统字体与缩放。 / Historical theme colors and type hierarchy map to the Rust-generated NSH theme. The frame, shared sidebars and restored settings use that theme. Existing feature modules still own their content, controls and module-specific copy. Native typography uses the system fonts and font scaling.
- 语义图谱刷新覆盖 `interfaces/panel`，输出 1815 个节点和 5016 条边，供本轮连线分析使用。仓库全量刷新在运行超过一小时后结束，未生成新快照。 / The focused graph refresh under `interfaces/panel` produced 1815 nodes and 5016 edges for the wiring analysis. The full-repository refresh was stopped after over an hour and did not publish a new snapshot.

## 源码与构建产物 / Source and build output

源码范围取 `modules/Chat.tsx`，以及 `shell/` 下的 `ChatSidebar`, `LayoutEditor`, `MoreDrawer`, `SessionArchive`, `SessionArchiveFormat`, `SessionArchiveSearch`, `SessionArchivePreview`, `Settings`, `SettingsSidebar`, `Shell`, `Sidebar`, `panelLook`, `workbenchPalette`。两侧用同一文件集合，缺失文件计 0 行，空行和注释计入。产物来自两侧同样的 `nsh build interfaces/panel -o interfaces/panel/out-bundle`。 / The source scope includes `modules/Chat.tsx` and the 13 listed `shell/` files. Both counts use the same file set, with zero lines for absent files and with blank and comment lines included. Both bundles use the same build invocation.

| 指标 / Metric | 基线 / Baseline | 候选 / Candidate | 变化 / Change |
| --- | ---: | ---: | ---: |
| 对比范围源码行 / Scoped source lines | 3,466 | 3,822 | +10.3% |
| `bundle.js` 字节 / bytes | 1,266,061 | 1,286,082 | +1.6% |
| `bundle.nshc` 字节 / bytes | 6,832,968 | 6,919,849 | +1.3% |

此次改动增加了归档详情和可靠保存的实现，100 倍提速和代码减半均未达到。 / The changes add archive presentation and durable save logic. The measurements did not reach 100× speedup or a 50% reduction in code.
