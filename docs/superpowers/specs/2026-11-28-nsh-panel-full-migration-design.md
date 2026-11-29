# Aleph NSH Panel 完整重构设计 / Full NSH Panel migration design

2026-11-28 · baseline `2ce2c83f1` · NSH target `0.7.2` · 待确认 / Proposed

## 目标与约束 / Outcomes and constraints

完成 `interfaces/panel` 向生产 Panel 的迁移。macOS、Windows、Linux 桌面主界面在 NSH 原生 `AppView` 中运行，支持 Local 与 Remote。普通浏览器在现有正式入口加载由同一 TSX 源构建的 NSH Web Panel，含现有手机和宽屏能力。浏览器继续使用 NSH 的 `nsh.wasm`。完成实际功能对齐、回退验证和消费者盘点后，退役 Leptos 的生产入口和构建链。已配对身份、业务数据、原有权限和已安装升级链须连续。

Ship the same TSX Panel as a native desktop surface on all three desktop platforms and as the supported browser product, including existing phone layouts. Preserve existing data, paired identities, access and update behavior. The browser package uses `nsh.wasm`.

Core 持有会话、业务状态、授权和能力发现。宿主拥有窗口、系统权限、连接与设备 I/O。TSX 和 `shared/ui_logic` 承载共享呈现与纯状态变换。既有 IPC、Gateway handler、请求状态和能力投影继续作为接缝。ADR 中的通用事件日志、第三方 Rust 插件运行时、生成式 UI 和零 WASM 浏览器属于各自的工作。 [现行设计](2026-11-22-nsh-panel-modular-refactor-design.md) · [目标协议](../../research/NSH_PROTOCOL_V1.md) · [Desktop Shell](../../reference/DESKTOP_SHELL.md)

## 架构选择 / Approaches

- **采用分阶段替换 / Staged replacement.** 用实际 Chat 会话先连通三平台原生挂载和同源浏览器包，再按生产入口迁移其余功能。过渡期间维护生产 Leptos 入口和 NSH 候选，新增的呈现行为进入共享 TSX。联机、输入法、入口兼容问题能在默认切换前独立验证。全量验收后，桌面与浏览器分别使用经过验证的默认入口，并最终收敛到一份呈现源。
- **一次切换 / One cutover.** 待两端整套功能集齐后统一替换入口。过渡期的兼容工作较少，但原生平台、代理部署、移动端和旧扩展的系统行为会在同一轮真机与发行验证中汇集。现有 opt-in 入口已经能承载增量验证，分阶段路径能更早得到这些证据。

阶段性留存旧入口是发布与回退手段。日常桌面启动只挂载已选择的一份主 Panel。复杂业务视图在迁移完成后共用 TSX；平台控制、系统音频和内容预览沿各自受限的适配契约运行。

## 运行路径 / Runtime paths

| 入口 / Entry point | 设计 / Design |
|---|---|
| Desktop Local | 桌面宿主随产物启动或附着到自己可接管的 `aleph-server`，从受控的启动/发现流程获得 IPC 端点。macOS/Linux 使用私有 Unix socket，Windows 使用具备同账户限制的 Named Pipe。原生 UI 走现有 typed host 调用。IPC 就绪、对端身份和生命周期都由宿主处理。Windows 的挂载需以异账户拒绝及正常账户真实往返为放行条件。 |
| Desktop Remote | 保留现有远程地址、配对、凭据和 TLS 语义；优先通过 `shared/client` 接入现有已认证 WSS，由宿主将真实可用的 RPC 和事件投射给同一 SDK。远程连接和 Local 都按确认后的目标及主体绑定视图、订阅、请求和本地布局。切换失败保留上一条有效连接或可恢复的连接状态。远端缺少的方法或协议特性通过能力协商显示为不可用，旧 Gateway 可用功能继续由其现有契约决定。 |
| Browser | 用固定版本 CLI 打出 NSH Web 资产，由 Gateway 正式入口提供，兼容现有书签、同源资源、部署路径和代理终止 TLS。浏览器 host 沿用 `/v1/session` 与 `/v1/ws` 的同源 v1 接入，由现有 Core 配对与 RPC 准入决定主体和权限。旧浏览器身份通过已有有效配对进入同源会话，过期凭据走原有重配对入口。原生 TLS 和现有反代均需实测。对于代理终止 TLS，由 Gateway 基于现行部署信任配置处理外部 origin 与 TLS，客户端请求头本身不构成信任。 |
| 模块与内容 / Modules and content | 内置页按现有作用域和 Capability 契约挂载。切换目标或卸载时释放订阅、音频、PTY、预览授权及旧句柄。已发布 DOM ABI 扩展先盘点真实消费者，NSH 模块可直接迁移的按现有模块契约交付。仍需兼容的扩展在显式受控的 DOM 表面运行，复用既有准入、作用域、装载和撤销语义。由实际消费者决定 WebView 依赖的去留。 |

共享 SDK 以连接代际和已确认主体隔离在途请求。重连先读当前快照，确认可见性和会话边界，再接补读与 live 事件。S4 只覆盖本次切换所需的会话、任务观察数据，复用现有 durable facts 和 Core admission。缺连续历史或授权发生变化时明确重新同步；live 通知丢失会触发恢复。变更请求沿用发送幂等键和结果未知语义，丢失确认的发送由用户决定是否再次发送。 [接线与 S4 观察契约](../plans/2026-11-22-nsh-panel-migration-roadmap.md#s4恢复契约--observation-recovery) · [已有 RPC 接缝](../../../src/gateway/server/connection/rpc.rs) · [共享 Client](../../../shared/client/src/connection.rs)

## 功能对齐 / Product parity

进入迁移时以实际生产入口建立台账，并随每个切片补充默认挂载位置、Core 事实源、桌面/Web 可达性、验收证据与退场条件。

| 批次 / Slice | 功能与验证 / Functionality and proof |
|---|---|
| 主流程 / Core workflows | 沿用已落地的 Shell、偏好、会话、富转录、历史翻页、整轮语音和 Memory Nebula。补齐 Chat 的附件、工作区、审批、模型、思考阅读与现有呈现选项。验证长会话流式更新、历史锚点、取消、撤销、音频权限、IME 合成和选区。 |
| 管理与设置 / Administration | 覆盖 Dashboard、Agents、Teams、Projects、Extensions、业务 Settings 和移动 More 的实际生产子路由。验证读页真实投影、写入后的可观察效果、权限拒绝、深链及切换主体后的状态。保留客户端偏好与业务设置的既有边界。 |
| 工具和兼容 / Tools and compatibility | 覆盖 Terminal、Browser Viewer、附件及内容预览、扩展贡献、平台快捷键和配对深链。Terminal 验证输入输出、resize、detach 与终止，Browser Viewer 验证授权、帧呈现与退出。检查现有手机能力、软键盘与触控，沿用既有宽窄屏入口的功能范围。 |

桌面主界面先验证三端原生读屏、焦点、Tab 顺序、键盘、窗口和中日文多行输入。浏览器验证宽屏和手机，以及原生 TLS、现有反代 TLS 两种实际部署。两端用同负载历史记录冷启动到可输入、流式输入与滚动、RSS 和产物大小。以测量结果报告影响。 [生产路由](../../../interfaces/webchat/src/app.rs) · [现有 TSX 挂载](../../../interfaces/panel/shell/Shell.tsx) · [会话验证](../../../qa/nsh_s3_chat/README.md)

## 默认入口与退场 / Default entry and retirement

1. **首个实施包只做 NSH 0.7.2 升级 / Upgrade NSH first.** 将 `desktop/nsh-shell`、`interfaces/panel`、Cargo lockfile 和发版工作流统一到发布版 `0.7.2`。同步发行 CLI 的下载与版本检查，使用固定版本重新生成 TSX bundle 和 Web 包。这个工作包以现有生产 WebView 入口和 opt-in TSX 入口的兼容为目标，核对宿主 API、native UI set、现有输入及启动更新路径。升级通过后再扩展三平台原生挂载并验证同一 Chat 纵切。当前本机 CLI 为 `0.6.0`，使用独立的 `0.7.2` 工具链验证，避免覆盖其他检出的开发环境。
2. 让三平台 Local/Remote 和浏览器连接形成可发布候选，证明相同 Core 效果、主体隔离与状态恢复。沿生产台账逐页交付。由核心工具与扩展的实际消费者确定所需兼容呈现。
3. 基于三平台发行形式和正式浏览器部署的同版本证据切换默认入口；证据覆盖签名、更新、安装/启动、Local/Remote、浏览器链接与移动访问，以及恢复上一版的过程。候选和默认切换使用可辨识的运行入口，回退能恢复已通过验收的上一版 Panel 和服务组合。遇到阻断性行为回归时，从当前候选退回该组合。真实生产部署和发布操作沿现有发版流程授权。
4. 在确认替代入口可达、回退路径可用、旧资源没有消费者后，移除 Leptos 入口、嵌入产物和对应构建与维护链。桌面主界面的原生渲染证据和安装包中是否携带用于浏览器的 NSH WASM 分别记录。更新架构参考、项目入口与验证回执。 [R7 发行回执](../runs/2026-11-27-nsh-r7-cutover-receipt.md) · [发布契约](../../reference/RELEASE.md)

## 参考实现 / Reference implementations

- **Noop** (`4e30a4d`) 的 `app/nsh.json`、`app/host.js`、`app/hub.ts` 和 `app/ui/sidebar.tsx` 用于对照共享应用、浏览器 host、连接状态和平台菜单退化。Aleph 沿用自己现有的 Shell、Core 认证和模块加载。
- **NSH examples** 中的 `embed-gpui` 用于理解 AppView 所有权、焦点和主题同步，`host-echo` 用于核对 host request/event 语义，`post-editor` 用于参照 RichEditor 及持久格式来回读写的验证。本地示例检出 `5e3b0f78a` 与目标版本分别核对，采用接口前均需以 `v0.7.2` 固定源码核实。 [NSH v0.7.2](https://github.com/longbridge/nsh/tree/v0.7.2)
- **官方应用目录**中的 nsvim、Spotish 可用于对照复杂输入、键盘和桌面应用的页面组成。Aleph 保留自己的界面与品牌资产。 [NSH App Stories](https://nsh.dev/apps/)

产品切换范围和兼容要求由本设计确定。各工作包的 API 映射、模块边界、测试夹具、平台实现与提交顺序在实施计划中按真实代码确认。 / The implementation plan owns exact API mappings, platform code, fixtures and delivery order within these product gates.
