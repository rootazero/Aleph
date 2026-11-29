# Aleph Panel 迁移至 NSH 0.7.2 的可行性报告 / Feasibility of migrating the Aleph Panel to NSH 0.7.2

2026-11-28 · Aleph 基线 / baseline `2ce2c83f1` · 仓库锁定 / pinned NSH `0.6.0` · 上游评估 / upstream target `0.7.2`

这份报告记录实施前的评估。当前进度和下一步见 [S5 接续计划](../superpowers/plans/2026-11-29-nsh-panel-s5-continuation.md)。 / This report records the pre-implementation assessment. The S5 continuation plan tracks the current state and next steps.

## 结论 / Decision summary

| 目标 / Goal | 判断 / Finding |
|---|---|
| 三平台安装包的主 Panel 采用 NSH 原生渲染 / Native main Panel in all three desktop packages | **可行，值得分阶段做。** 桌面渲染链可移除 Leptos/WASM 和主 Panel WebView。已有 macOS 纵切，Windows/Linux 仍需集成，Local 与 Remote 都要达到可发布状态。 / Feasible in stages. macOS has a working slice. Windows, Linux and production Local/Remote still need integration. |
| 桌面与浏览器共用 NSH TSX，最终退役 Leptos / One NSH TSX source for desktop and browser, with Leptos retired | **可行，属于完整产品迁移。** 浏览器走 NSH 官方 Web 目标，仍加载 `nsh.wasm`。收益是统一 UI 源并退役 Leptos 的构建和运行时。 / Feasible as a product migration. The official browser target still ships `nsh.wasm`. |
| 保留正式浏览器产品，而且浏览器完全零 WASM / Keep browser support with zero browser WASM | **NSH 0.7.2 官方目标无法满足。** 需要独立的纯 JS/HTML 浏览器呈现方案，或自研 NSH 的浏览器运行时与布局后端。 / The official NSH Web target cannot meet this requirement. A browser-native implementation or a custom backend would be a separate project. |

建议沿现有 S1–S6 路线推进 **同一份 NSH TSX Panel + 可移植 Rust 呈现模型**。先证明桌面 Chat 的用户收益和 Remote 链路，再迁移完整桌面与浏览器产品。估算 **11–19 人周**覆盖三平台桌面主流程，**23–41 人周**覆盖桌面与浏览器现有功能并退役 Leptos，前者计入后者。文中估算按现有产品功能保留、两端都要正式交付计算。 [原迁移路线图](../superpowers/plans/2026-11-22-nsh-panel-migration-roadmap.md) · [NSH Web 文档](https://nsh.dev/docs/web.md)

## 一、上一轮与这一轮的边界 / Host migration versus Panel migration

- R7 替换了窗口宿主、系统集成、随包服务生命周期和打包链。生产路径仍为 `NSH → WebView → aleph-server 提供的 Leptos/WASM Panel`，浏览器也加载这份 Panel。`just wasm` 生成 `interfaces/webchat/dist`，由 `aleph-server` 嵌入。R7 三平台验收所覆盖的是这条生产路径。 [桌面参考](../reference/DESKTOP_SHELL.md) · [嵌入资源](../../src/gateway/control_plane/assets.rs) · [R7 切换回执](../superpowers/runs/2026-11-27-nsh-r7-cutover-receipt.md)
- ADR-001 已选定 **TSX 共享主体 + Rust Native Components + Web fallback**，Web 是正式产品目标。ADR-002 固定独立服务与 Core 权威。桌面 UI 本轮可迁移为 NSH 原生组件，业务事实与授权仍由 Rust Core 持有。ADR-003/005 的插件 UI 与受限动态 UI 有各自的装载、权限和生命周期。ADR-004/006 讨论第三方 Rust 插件执行的 WASM/独立进程，和 Panel 的浏览器 WASM 属于两个范围。 [ADR-001～009](NSH_ADR-001~009.md) · [Web 目标修订](NSH_ADR-001_Amendment_Web_Target.md)
- Protocol v1 与渲染框架解耦。目标规范描述握手、RPC、事件和恢复。当前代码实际协商 `live_events`、`chat_transcript`，断线后按需重取历史。可以用已有 Core 分发、权限、会话历史和幂等路径完成迁移。是否需要持久重放，应按各业务面恢复语义判断。 [Protocol v1](NSH_PROTOCOL_V1.md) · [当前共享 v1 方法与特性](../../src/gateway/server/connection/mod.rs) · [现行恢复语义](../reference/DESKTOP_SHELL.md#nsh-panel-migration--panel-迁移)

## 二、NSH 0.7.2 的能力 / What NSH 0.7.2 provides

| 能力 / Capability | 上游证据与 Aleph 含义 / Evidence and implication |
|---|---|
| 原生 Desktop / Native desktop | macOS AppKit、Windows Win32/Direct2D、Linux GTK 4 均提供嵌入式 `AppView`，可装载 TSX bundle 或 Rust root。TSX 在原生运行时执行并挂载平台控件。现有 macOS 纵切可扩展到另外两端，组件工厂、UI 线程、焦点和窗口生命周期仍需接线和验证。 [0.7.2 macOS](https://github.com/longbridge/nsh/blob/v0.7.2/crates/nsh-platform-macos/src/app.rs) · [Windows](https://github.com/longbridge/nsh/blob/v0.7.2/crates/nsh-platform-windows/src/app.rs) · [Linux](https://github.com/longbridge/nsh/blob/v0.7.2/crates/nsh-platform-linux/src/app.rs) · [嵌入文档](https://nsh.dev/docs/embedding.md) |
| 正式浏览器 / First-class browser | 浏览器 JS 引擎执行 TSX 构建后的模块，NSH 的 Rust 引擎和布局运行在 WebAssembly，DOM 挂载器接收批量更新。固定版本源码声明 `wasm32`，`createPlayer` 默认加载 `nsh.wasm` 并调用 `WebAssembly.instantiate`。纯 Rust NSH UI 同样编译成浏览器 WASM。 [0.7.2 Web Rust 源码](https://github.com/longbridge/nsh/blob/v0.7.2/crates/nsh-platform-web/src/lib.rs#L1-L29) · [0.7.2 Web 加载器](https://github.com/longbridge/nsh/blob/v0.7.2/crates/nsh-platform-web/web/nsh.js#L1138-L1148) · [Web 文档](https://nsh.dev/docs/web.md) · [Rust 构建文档](https://nsh.dev/docs/rust.md) |
| 内容与输入 / Content and input | 有 Markdown/HTML `TextView`、`RichEditor`、Canvas、列表与无障碍原语。0.7.0 改进长文档、文件粘贴/拖入和无障碍，0.7.2 修复 Windows 多行输入的点选、按键与 IME 候选位置以及 macOS 定时器。可降低移植成本。聊天流式选区、合成回车、附件、图谱、高 DPI 和读屏仍需要用 Aleph 数据验收。 [0.7.0 发布记录](https://github.com/longbridge/nsh/releases/tag/v0.7.0) · [0.7.2 发布记录](https://github.com/longbridge/nsh/releases/tag/v0.7.2) · [TextView](https://nsh.dev/elements/text-view.md) · [RichEditor](https://nsh.dev/elements/rich-editor.md) · [无障碍](https://nsh.dev/docs/accessibility.md) |
| 组件与构建兼容 / Component and build compatibility | 0.7.0 有 Rust 结构体、事件、剪贴板和编辑器行为变化。Aleph 的宿主、Panel Rust UI set 和发布 CI 均锁在 0.6.0，升级需同时验证 CLI、bundle、Rust crates、Windows/Linux 运行时与更新包。自定义 AppKit/Win32/GTK 控件若供 Web 使用，需要对应的 Web 呈现。 [0.7.0 Breaking Changes](https://github.com/longbridge/nsh/releases/tag/v0.7.0) · [Native Components](https://nsh.dev/docs/native-components.md) · [宿主依赖](../../desktop/nsh-shell/Cargo.toml) · [Panel 依赖](../../interfaces/panel/Cargo.toml) · [发布工作流](../../.github/workflows/aleph-app-release.yml) |

**三个交付判据。** 桌面主 Panel 不执行 WASM，取决于完整主界面是否移入原生 `AppView`。桌面包不再携带 Leptos WASM，取决于随包 `aleph-server` 是否仍向浏览器提供旧资源，或者是否已用 NSH Web 资源替代。桌面包完全移除 WebView 运行依赖，还取决于退役期及预览、扩展等场景是否使用 WebView。此时如随包服务继续提供 NSH Web，安装包里仍可能有供浏览器下载的 `nsh.wasm`。 [生产资源链](../reference/DESKTOP_SHELL.md#panel--daemon-资源嵌入链与刷新) · [NSH WebView 文档](https://nsh.dev/docs/web-view-and-video.md) · [桌面 Linux/Windows 构建特性](../../desktop/nsh-shell/Cargo.toml)

## 三、Aleph 当前覆盖与缺口 / Aleph coverage and gaps

| 工作面 / Area | 可复用 / Reusable today | 上线缺口 / Release gap |
|---|---|---|
| 壳、Chat、语音、记忆星云 / Shell, Chat, voice, Memory Nebula | 桌面和 Web 共用 TSX 壳、布局、偏好、会话列表、Chat 流式转录与历史翻页、整轮语音和星云入口。Rust 侧已有 `shared_ui_logic` 的 Panel、偏好、转录、Markdown 流和图谱模型。 | Chat 仍需逐项核对生产中的附件、工作区、审批、思考阅读、模型选择和预览等交互，验证实际端到端行为。语音按桌面本地与配对浏览器各自的设备能力验收。桌面 Stop、IME、滚动、焦点、键盘和读屏均需要三平台证据。 [Panel 模块](../../interfaces/panel/modules) · [共享模型](../../shared/ui_logic/src/lib.rs) · [转录参考](../reference/TRANSCRIPT_RENDERING.md) |
| Desktop Local 与 Remote | macOS 的显式 `tsx-panel` 挂载真实 `AppView`，并连接已启动的本地 Gateway；已有共享 Rust Client 和 IPC 候选实现。 | `tsx-panel` 在非 macOS 直接编译拒绝。`panel_host::Target` 只接受 Unix 本地 socket 并拒绝 `--connect`，还依赖显式环境变量。上线需接入生产 Local 启停与端点发现、GTK/Win32 挂载、Windows Named Pipe 异账户门槛、Remote 的配对/TLS/目标事务与失败恢复。Remote 路径可复用现有 Client 和 Core 准入，成本取决于沿用现有 WSS 传输还是启用专门的 v1 远程接入。 [宿主 feature gate](../../desktop/nsh-shell/src/lib.rs) · [当前 TSX 目标](../../desktop/nsh-shell/src/panel_host.rs) · [Windows IPC 回执](../superpowers/runs/2026-11-23-nsh-panel-s1b-windows-named-pipe-verification.md) |
| 浏览器发布、手机与平板 / Browser release and responsive layouts | `nsh package --target web` 已有构建入口，Chrome 有 opt-in 回执。浏览器 host 使用同源 `/v1/session`、`/v1/ws`，沿用 Core 配对身份和方法准入。 | 现有 `/v1/panel/` 需设置 `panel_web_dir` 并走 Gateway 自有 TLS。正式替换应覆盖默认入口、深链、现有的代理终止 TLS 部署、资产与缓存、旧配对状态、手机/平板导航和软键盘。Phone 与宽屏已有不同入口，需按现有可达性检查。 [Web 构建任务](../../justfile) · [Web v1 入口](../../src/gateway/server/connection/web_v1.rs) · [生产 Panel 分派](../../interfaces/webchat/src/app.rs) · [S1-C 浏览器回执](../superpowers/runs/2026-11-23-nsh-panel-s1c-web-v1-verification.md) |
| 管理、工具与扩展 / Administration, tools and extensions | Core 已有现行 Gateway API，TSX 的 v1 入口按能力逐项开通。 | Dashboard、Agents、Teams、Projects、Terminal、Extensions、业务 Settings 和移动端 More 等需要按生产路由覆盖。当前 TSX Settings 是客户端偏好；业务设置涉及 provider、网络与渠道等读写授权。Terminal、浏览器/内容预览、附件和工作区应按真实生命周期估算。社区 DOM ABI tab 当前在 TSX 壳中显示不可用，需要按现有消费者决定迁移到 NSH 模块契约，或提供受控兼容呈现。 [生产路由](../../interfaces/webchat/src/app.rs) · [TSX 实际挂载](../../interfaces/panel/shell/Shell.tsx) · [共享白名单](../../src/gateway/server/connection/mod.rs) · [S5–S6 路线](../superpowers/plans/2026-11-22-nsh-panel-migration-roadmap.md#s5s6逐页迁移与退场--per-surface-migration-and-retirement) |

规模参考来自 Git 跟踪文件。旧 `interfaces/webchat/src/` 有 **436 个 Rust 文件**，生产路由的宽屏/手机分派包含 **10 个主模式**。新壳当前显式挂载 **6 个内置模块**，另有壳内设置。文件和模块都包含不同规模的功能，工期按实际用户流程和验证面估算。 [旧分派](../../interfaces/webchat/src/app.rs) · [新壳分派](../../interfaces/panel/shell/Shell.tsx)

## 四、收益与取舍 / Value and trade-offs

| 路径 / Path | 用户和维护收益 / Value | 代价 / Trade-off |
|---|---|---|
| A. 先交付原生桌面主流程 / Native desktop core flows first | **桌面收益最早可验证。** 主界面跳过 WebView 初始化和 Leptos WASM 加载/编译，能更直接地接入窗口、焦点、系统文本与输入。也是检验现有共享 TSX 能否承担生产负载的最小范围。 | 过渡期仍交付生产 Web 和未迁移功能，短期维护两条呈现路径。把现有生产用户的默认入口换成仅有 Chat 的壳会丢失其他入口，适合先做隔离的可发布候选。 |
| B. 桌面与 Web 共用 NSH TSX，逐页退役 Leptos / Shared NSH TSX through full retirement | **长期维护收益最大。** 业务界面、SDK 客户端语义和 Rust 纯呈现模型共用，生产路线收口后才可移除旧 Leptos 构建维护。原生三平台和手机浏览器都能保留。 | 功能迁移、跨端行为和部署兼容是主要投入。Web 保留 NSH WASM，Web 性能收益需按同功能样本实测。 |
| C. 桌面原生、浏览器零 WASM / Native desktop and zero-WASM browser | 在明确要求浏览器禁用 WASM或存在可量化交付约束时才有独立价值。 | 独立 DOM 渲染要维护第二套复杂业务呈现，需重新处理 R2 的单一呈现源。自研通用 NSH Web 后端则要覆盖 Rust 布局、反应式状态、组件、事件与浏览器适配，现有 0.7.2 无现成路线，暂无法给出可信交付工期。 |

收益的确定部分是桌面主 Panel 可移除 WebView/WASM 渲染路径，以及退役 Leptos 后少维护一套生产构建。提速幅度、内存和安装包收益目前只能列为待测。当前检出中 `aleph_panel_bg.wasm` 是 **72,758,932 字节（69.39 MiB）**，这是未压缩文件大小。NSH 上游 Web 文档的约 1.1 MB 是核心组件示例，不能当作 Aleph 迁移后的包体，也不能用两者相除得出缩小比例。随包 Core 仍提供浏览器资源时，桌面原生化也不能直接兑现为同等体积的安装包减量。 [当前生产 WASM](../../interfaces/webchat/dist/aleph_panel_bg.wasm) · [NSH Web 示例说明](https://nsh.dev/docs/web.md)

价值验证可用同一台机器、同一个 Gateway、同一份历史和同等功能切片进行 A/B。分别看冷/热启动到可输入 p50/p95、空闲和长会话下的进程树 RSS、流式更新输入与滚动延迟、长历史锚点、发行包和浏览器压缩传输字节。平台验收还要实际操作中/日文 IME、读屏/键盘、断线重连、重复写入与取消、多主体切换。这样才能把渲染成本与 Core 启动、模型首字延迟区分开。 [既有 Chat 验收](../../qa/nsh_s3_chat/README.md) · [R7 安装包回执](../superpowers/runs/2026-11-27-nsh-r7-cutover-receipt.md)

## 五、工程量 / Engineering estimate

按熟悉仓库的工程师估算，单位为人周。区间涵盖实现与该块验证，以保留当前可达功能、支持三平台桌面 Local/Remote 和生产浏览器为前提。低端假设现有 RPC 和上游组件基本可重用，高端涵盖多个平台差异、代理入口及旧扩展兼容。按迁移工作包估算，尚未做到每条设置子路由的逐项报价。

| 工作包 / Work package | 人周 / Person-weeks |
|---|---:|
| 升级到 0.7.2，验证构建、嵌入、输入和签名包 / Upgrade and validate build, embedding, input and packaging | 2–4 |
| 三平台主 Panel 挂载、焦点和窗口/音频生命周期 / Native host integration on three platforms | 3–5 |
| 生产 Local/Remote、身份与故障恢复 / Production connectivity, identity and recovery | 3–5 |
| 主流程功能补齐及性能对照 / Core workflows, regression testing and benchmarking | 3–5 |
| **桌面主流程小计 / Desktop core workflows** | **11–19** |
| 迁移其余业务页和高差异工具、扩展入口 / Remaining product views, tools and extension entry points | 6–11 |
| 正式 Web、响应式、代理部署与旧 DOM 兼容 / Browser production, responsive layouts, proxy setups and DOM compatibility | 3–6 |
| 三平台整包 QA、默认切换、回退和旧资源退役 / Packaged QA, cutover, rollback and retirement | 3–5 |
| **完整迁移合计 / Full migration total** | **23–41** |

可在上述预算内用 **1–2 人周**做小验证，验证 0.7.2 升级、Windows 多行输入和远程目标链路，并取得同功能性能基线。两名熟悉代码的工程师并行时，完整迁移约 **4–6 个日历月**，取决于三平台真机、扩展处置和双轨观察窗口。估算覆盖已有产品行为，不把 ADR 中尚属提案的通用事件重放、第三方插件运行时和 Agent 动态 UI 作为默认前置项目。 [迁移工作包](../superpowers/plans/2026-11-22-nsh-panel-migration-roadmap.md) · [ADR 状态](NSH_ADR-001~009.md)

## 六、基于证据的推进顺序 / Evidence for each rollout decision

1. **升级与纵切。** 固定 0.7.2，先复验 macOS 本机 Chat + Web 构建，再用 Windows/Linux `AppView` 接通同一个真实会话切片。Windows 多行 IME、Linux GTK/Wayland 焦点、断线与发送结果未知的恢复都应观察到真实结果。若主要收益来自性能，使用第四节的同负载测量决定后续投入。
2. **桌面候选。** Local 自动发现随包服务，对 Remote 保持配对主体、证书验证、目标切换和失败恢复。用三平台签名或发行格式的整包验证，确认共享 TSX 的业务流程在原生 `AppView` 上完成。候选期保留明确回退入口。
3. **逐页收口与默认切换。** 复用现有路线图覆盖生产可达路由和扩展消费者，在桌面、浏览器宽屏与手机上证明可用。兼容期确认旧资产没有消费者后，再退休 Leptos 构建和资源。浏览器交付判据是以 NSH Web 承接原有功能。若任一业务场景还使用 WebView，按该场景的实际消费者决定依赖是否可删。 [逐页验证与退役路线](../superpowers/plans/2026-11-22-nsh-panel-migration-roadmap.md) · [发布与回退契约](../reference/RELEASE.md)

本报告以仓库源码、现有验收回执、NSH 官方文档和 v0.7.2 固定版本源码为依据。0.7.2 在 Aleph 的构建、三平台原生 Panel、当前部署拓扑与性能对照尚待实测。工程量为规划区间。 / This is a source and evidence review. Aleph's build on 0.7.2, packaged native Panel on all three platforms, deployment behavior and comparative performance still need validation. The effort figures are planning ranges.

## English summary

The Tauri retirement replaced the desktop host. The desktop WebView and ordinary browsers still load the same production Leptos/WASM Panel embedded in `aleph-server`. NSH 0.7.2 can render the main desktop Panel natively on AppKit, Win32/Direct2D and GTK 4. Its official Web target runs the application JS in the browser and loads `nsh.wasm` for the Rust engine and layout. A shared NSH UI can therefore replace Leptos on both targets, while the browser continues to use WASM. A zero-WASM browser would require a separate DOM implementation or a new NSH backend. [Current Aleph architecture](../reference/DESKTOP_SHELL.md) · [NSH Web backend at v0.7.2](https://github.com/longbridge/nsh/blob/v0.7.2/crates/nsh-platform-web/src/lib.rs)

The opt-in TSX Panel already implements the shell, Chat, rich transcripts, scrollback, preferences, whole-turn voice and Memory Nebula. The native embed is macOS-only and connects to an explicit Unix socket. Windows and Linux need native host integration. Local and Remote need production connection and lifecycle handling. Browser parity includes responsive navigation, the default route, reverse-proxy deployments and community extensions using the DOM ABI. Core stays authoritative for business state and access. [Current TSX architecture](../reference/DESKTOP_SHELL.md#nsh-panel-migration--panel-迁移) · [Production coverage and migration inventory](../superpowers/plans/2026-11-22-nsh-panel-migration-roadmap.md)

Budget **11–19 person-weeks** for the desktop core workflows and **23–41 person-weeks total** for full desktop/browser parity and Leptos retirement. The first **1–2 person-weeks** can validate the upgrade, Windows IME, native embedding and remote connectivity with a real conversation. The desktop rendering chain becomes shorter and the shared presentation source reduces long-term maintenance. The performance and installer-size gains need equivalent-feature measurements. The raw size of the existing WASM does not predict either. [NSH 0.7.2 release](https://github.com/longbridge/nsh/releases/tag/v0.7.2) · [Aleph release evidence](../superpowers/runs/2026-11-27-nsh-r7-cutover-receipt.md)
