# NSH Panel 界面与设置恢复 / NSH Panel UI and settings restoration

## 基线与目标 / Baseline and goal

本规格续接 [NSH Panel 迁移路线图](../plans/2026-11-22-nsh-panel-migration-roadmap.md) 的 S5、S6，在独立 worktree 从 `e730d24c0` 交付。本轮恢复 Capability 改造前的设置 Tab 界面和真实交互，逐项验收 General 到 Network 的 25 个设置入口、设置概览和详情路由。其他顶层页签只参与共享外壳、主题、语言和切换回归。保留现有 NSH 功能与 Capability 契约。 / This spec follows S5 and S6 of the [NSH Panel migration roadmap](../plans/2026-11-22-nsh-panel-migration-roadmap.md) from `e730d24c0` in a separate worktree. Restore the pre-Capability Settings tab, including all 25 entries from General through Network, overview and detail routes. Other tabs participate in shared shell, theme, language and navigation regression checks. Preserve current NSH features and Capability contracts.

| 节点 / Revision | 用途与证据 / Purpose and evidence |
|---|---|
| `4cc118298a232ae0f442c85806f3aec70f9b0106` | 主 UI 基线。其下一个提交 `a19b45429` 加入 Panel Tab Capability 协议，随后 `7d3f390c5` 加入模块注册表。以该快照的 `interfaces/webchat/src/app.rs`、`interfaces/webchat/src/components/settings_sidebar.rs`、`interfaces/webchat/src/platform/{wide,phone}`、`interfaces/webchat/locales/{en,zh}.json`、`interfaces/webchat/styles` 和 `desktop/shell` 还原路由、实际控件、文案、布局与原生交互。旧侧栏定义 20 个顶层设置项，设置路由另有入口页、会话历史及频道详情。 / Primary UI reference before the Panel Tab Capability protocol and modular registry. It has 20 top-level settings entries plus routes for settings home, session history and channel details. |
| `98e19bde0` → `aab26f257` → `f535edfed` | 区分实验性模块外壳、社区 Capability 投影和 canonical 快照合入。`aab26f257` 改动投影、注册表及来源适配，设置页面目录和侧栏未在该提交改变。 / Trace the experimental module shell, community capability projection and canonical snapshots. The initial community projection changed registry and projection code while leaving the settings sidebar and page tree intact in that commit. |
| `df07a51f1` → `933cb72f1` | Tauri 退役前及 Leptos 退役前的验证节点。对照这段历史确认被替换的宿主操作和后期字段变化，例如 General 的自动启动、Channels 的字段定义及 Reranking 的提供商选项。 / Pre-retirement Tauri and Leptos checkpoints for host changes and later form changes such as autostart, channel fields and reranking provider options. |
| `1a89fc95b` | 旧 Glass 主题专用对照。`674bc3967` 在主 UI 基线之前退役了旧 Glass 模式。沿用当前 NSH 已恢复的第四档，参照该更早快照核对材质和配色。 / Earlier reference for original Glass. Its retirement predates the primary UI reference. Keep the restored NSH Glass option and check its surfaces against this older snapshot. |
| `e730d24c0` | 当前 NSH 基线。`interfaces/panel/shell/settingsSections.ts` 有 25 个入口，`Settings.tsx` 分派，`Shell.tsx` 提供按连接代次限制的 SDK。现有工作台规格中的设置导航和四档主题作为当前可用行为验收。 / Current NSH baseline with 25 entries, routed forms and a connection-scoped SDK. Verify the currently supported workbench navigation and four theme modes. |

旧 Tauri、Leptos、WASM、CSS、翻译词典和截图用于追溯及实现参考。当前产物由共享 NSH Panel 渲染和打包。 / Use old Tauri, Leptos, WASM, stylesheets, locale dictionaries and captures as historical references. The artifact renders and builds through the shared NSH Panel.

## 每页恢复规格 / Per-page restoration scope

下表是源码差异及待验收路径。每一行在实施时细化为控件、字段及真实行为；频道按平台细化；现有调用需要逐项验证生产注册、调用身份、持久化/宿主结果与错误。 / The matrix records static findings and acceptance paths. Break each row into controls, fields and observable behavior during implementation, including platform-specific channel forms. Verify production registration, caller identity, persistence or host outcome, and errors for each existing call.

| 阶段 / Phase | 设置页 / Section | 旧入口与 NSH 接线 / Historical behavior and NSH wiring |
|---|---|---|
| P1 | General | Gateway SDK 分别保存语言和重载配置。原生 NSH 的开机启动经 `desktop/nsh-shell/src/panel_host.rs` 调用 `desktop/nsh-shell/src/autostart.rs`，回执沿用 `shared/protocol/src/panel_shell.rs` 的 `AutostartStatus`。嵌入文档的 `desktop/nsh-shell/src/panel_bridge.js` 提供既有操作参考。在 macOS 验证开关与读回，在 Web 显示不可用状态，独立验证 Gateway 语言保存。 / Keep language and reload on the Gateway SDK. The native NSH host dispatches launch-at-login operations to the existing desktop owner and returns `AutostartStatus`. The embedded document bridge provides the existing behavior reference. Verify macOS writes and read-back, Web availability feedback and independent language persistence. |
| P1 | Appearance | 恢复独立的 Luxe、Liquid、Aurora 材质选择，以及主题、强调色、字号、圆角、密度和预览。Glass 保留为独立主题档。由共享偏好入口将已存主题和材质解析为语义令牌与宿主效果。缺少材质值的旧偏好沿用该主题原有效果，并校验原生效果及 Web 回退。 / Restore Luxe, Liquid and Aurora as an independent material choice alongside theme, accent, text size, radius, density and preview. Keep Glass as a separate theme. Resolve both values through shared preferences and semantic tokens. Preserve the existing effect for stored preferences without a material value, and verify native effects and Web fallback. |
| P1 | Behavior | 还原输出模式表单。旧速度滑块是历史 UI，Core 的 `BehaviorConfig` 已确认此前无人消费该字段。速度恢复须由实际打字动画消费，并验证节奏与可访问性；输出模式仍沿现有 Core 设置。 / Restore output mode and give the historical speed control a real consumer if the typewriter presentation supports pacing. Verify its effect before exposing it. |
| P1 | Shortcuts | 当前 NSH 入口。验证编辑、冲突、清除、自定义绑定重载和不同宿主的按键反馈。 / Verify editing, collisions, reset, persistence and host key handling. |
| P1 | Tab layout | 当前 NSH 入口。验证排序、可见性、默认值和已卸载 Capability 的条目。 / Verify ordering, visibility, defaults and entries for removed capabilities. |
| P1 | Session history | 历史有会话归档深链，现为常驻入口。核对 `SessionArchive` 及其 SDK 的分页、摘要、附件、会话打开与权限。 / Reconcile the archive deep link, paging, summaries, attachments, opening a session and access. |
| P2 | Model providers | `GatewayProviders` 目前列表、详情和默认选择。恢复现有 Core 已有方法覆盖的新增、编辑、删除、连接测试、模型目录/刷新和 OAuth 状态流，复用 `AgentSettings` 的目录协议。 / Restore CRUD, testing, model catalog/refresh and OAuth flows after checking the registered provider contracts. |
| P2 | Embedding | `GatewayEmbeddingProviders` 目前列表与激活。核对并恢复预设、CRUD、测试、重嵌入及取消，区分排队与实际完成。 / Restore presets, CRUD, test, re-embedding and cancellation with accurate job status. |
| P2 | Reranking | 核对配置、测试和按提供商切换加载，沿 `GatewayReranking` 的现有读取/保存调用。 / Restore provider-specific selection/loading through the existing read, write and test surface. |
| P2 | Generation | 已有 CRUD、默认、测试、预设、voices 调用。核对图像、视频、语音场景字段和默认值。 / Verify image, video and voice fields, defaults and existing operations. |
| P2 | Search | 已有 Search/Fetch 读取、更新、测试和删除。核对后端选择、回退、字段及 secret 回显。 / Check backend selection, fallback, fields and secret handling. |
| P2 | Memory | `GatewayMemory` 有摘要、启用与生命周期接线。逐项核对压缩、衰减、后端、检索轨迹、Dream 和纠错的当前 Core 成员与旧交互。 / Reconcile compression, decay, backends, retrieval traces, Dream and corrections with current Core owners. |
| P3 | Channels | 已有列表、启停、配对、配置及部分平台 RPC。按旧 `channels/definitions.rs` 建逐平台字段台账，验证当前 Core 支持与能力目录，核对频道状态和表单路由。 / Audit every platform’s fields against current runtime support and verify status, lifecycle, pairing and detail routes. |
| P3 | MCP | 已有配置 CRUD。逐项验证列表、编辑、实际服务器状态、错误与启停生命周期。 / Verify CRUD, server status, errors and lifecycle against the MCP owner. |
| P3 | Plugins | 核对市场和直装、来源管理、安装、更新、卸载、启停及失败反馈。 / Verify marketplace and direct install paths, source management, updates, uninstall and lifecycle outcomes. |
| P3 | Skills | 目前状态、更新和刷新；核对旧安装、卸载和安装依赖的生产方法及结果。 / Verify historical install, remove and dependency operations through live methods. |
| P3 | ACP | 已有 CRUD/测试；逐个核对旧增改表单字段、提示、失败保存与确认状态。 / Verify historical form fields, validation, errors and confirmed state. |
| P3 | Browser | 已有配置和运行时列表；确认每个当前声明的 driver、运行态及宿主不可用提示。 / Verify declared drivers, runtime status and host availability. |
| P3 | Built-in commands | 当前 NSH 入口。核对声明来源、可见性、短语和命令范围限制。 / Verify declaration source, visibility, labels and scope. |
| P3 | Capability groups | 当前 NSH 入口。从 Core 的目录及设置回执读取成员和有效态，验证修订冲突、禁止启用和重启待生效。 / Verify Core membership and effective state, revision conflicts, blocked activation and pending restart. |
| P4 | Policies | 恢复长期授权列表和撤销，复用 `exec.grants.list`、`exec.grant.revoke`，核对规则表单和权限反馈。 / Restore standing grants and revocation using the existing execution grant handlers. |
| P4 | Security | 对照 Gateway Token、网络访问、出站、Shell、密钥保护、沙箱速率、自定义 PII 与扫描字段。复用已有配置与凭证入口，验证遮蔽、拒绝与安全边界。 / Reconcile historical security controls against the active config and credentials contracts. Verify redaction, authorization and refusal. |
| P4 | Execution | 已有读取与更新。验证后端选择的配置态、运行态、失败和重启回执。 / Verify configured and runtime backend, failure and restart receipts. |
| P4 | Workspaces | 已有 CRUD、归档与恢复。验证路由、选择及历史记录的可达性。 / Verify CRUD, archive/restore and access to existing workspaces. |
| P4 | Network | 复用环境列表与集群登记/注销；对照旧 `ConnectionSection`、`ClusterSection`，按现有宿主与 Gateway 身份层恢复连接区和状态反馈。 / Verify cluster operations and restore the connection controls through the existing host and Gateway identity paths. |

## 路线图与交付顺序 / Roadmap and phase deliverables

| 阶段 / Phase | 交付 / Deliverable | 验收 / Acceptance |
|---|---|---|
| P0 基线 / Baseline | 为原始 Panel 路由建立界面与交互清单。记录控件、中文/英文、窄/宽屏、宿主和 Core 权威；固定当前 NSH 测试与性能样本。 / Record historical routes, UI and operations, owners, both locales, both width classes and reproducible NSH baselines. | Git 证据、旧界面截屏或明确标注的源码复原、静态/模拟/真实 Core 三类结果。 / Git evidence, historical capture or labeled source reconstruction, and separate static, fixture and live results. |
| P1 共用外壳、首个闭环 / Shell and first complete slice | 底部切换器的设置入口恢复 `/settings` 概览，保留 `/settings/general` 及现有深链。概览按当前权限显示历史上的模型、生成、记忆就绪状态及帮助入口；分组导航和搜索共用中英文标签。沿现有 NSH 控件恢复共用标题、卡片、状态、焦点、滚动及窄屏返回。从 General 验证宿主与 Gateway 路径，随后完成同阶段页面。 / Open the restored `/settings` overview from the bottom switcher and keep `/settings/general` and current deep links. Show authorized provider, generation and memory readiness and help. Restore shared labels, cards, state, focus, scrolling and compact back navigation through current NSH controls. Prove host and Gateway paths in General before the other phase pages. | 设置首屏、深链、触键、主题、语言、宿主回执与切回聊天在 macOS 和 Web 验证；已有菜单、快捷键、Session 数据可恢复。 / Verify entry, deep links, keyboard, theme, language, host receipts and returning to Chat on macOS and Web. |
| P2 提供商与数据 / Providers and data | 交付 provider、检索和记忆各页。保留各域专有操作和结果，复用已证实相同的加载、刷新和错误逻辑。 / Complete provider, search and memory workflows. Reuse read, refresh and error logic where the operations have matching semantics. | 每个操作覆盖至少一个成功与所属失败路径。以隔离 Gateway 和可控服务夹具验证任务、OAuth、密钥和持久化。 / Verify each operation’s success and relevant failure, including jobs, OAuth, secrets and persistence using isolated Gateway and controlled services. |
| P3 频道与扩展 / Channels and extensions | 按频道、扩展、浏览器和能力的真实契约交付。 / Complete channel, extension, browser and Capability pages through their active contracts. | 使用可控账号或测试服务验证协议效果；运行结果和配对结果可见；禁用后旧 SDK 调用失败。 / Verify protocol effects on controlled services, visible state and pairing outcomes, and revocation of stale handles. |
| P4 策略与运行管理 / Policies and runtime administration | 完成策略、安全、执行、工作区、网络，复用当前注册与授权边界。 / Complete policy, security, execution, workspaces and network through current authorization boundaries. | 成员拒绝、管理员提交、回读及适用的重启或运行结果；敏感数据遮蔽。 / Verify member refusal, admin write, read-back, runtime or restart outcomes and redaction. |
| P5 设置收口 / Settings closeout | 以 `4cc118298:interfaces/webchat/src/app.rs` 的 `MainContent`、`DashboardRouter` 和手机路由记录后续其他页签可复用的历史入口。本轮完成设置跨宿主验收、共用主题和语言传播、菜单往返及动态模块挂载的回归。删除已证实无消费者的设置重复实现，更新 `FEATURE_LOCATOR.md` 和相关 reference，并分阶段提交。 / Record historical entry points in `MainContent`, `DashboardRouter` and phone routes for future work. Verify Settings across hosts, shared theme and locale propagation, module switching and dynamic mounts. Remove unused Settings duplicates, update references and commit by phase. | 从左下角切换、宽窄屏、主题/语言传播、动态挂载和卸载、各页行为经过真实构建验证。每项保留源证据和测试回执。 / Verify switcher, adaptive layout, theme and locale propagation, dynamic mounts, and per-tab behavior in real builds. |

## 权威、错误与兼容 / Authority, errors and compatibility

- 共用客户端状态仅保存本机或浏览器偏好，始终复用当前应用主题的入口。语言按现有 Core 配置和宿主 fallback 生效，覆盖导航、表单、提示、错误与无障碍标签。旧译文逐项跟踪，现有 NSH 新功能补齐两种语言。 / Reuse the current theme and preference path. Apply language through the existing Core setting and host fallback across navigation, forms, feedback, errors and accessibility labels. Carry forward historical translations and translate current NSH features in both locales.
- 表单先追到当前生产方法。Core 负责授权、校验、持久化和运行态，宿主通过类型化边界执行平台操作，面板按回执显示配置态和生效态。模型服务、OAuth、配对和任务保留各自的协议与状态；只提取已经重复的同类 UI 逻辑。 / Trace forms to current production methods. Core owns authorization, validation, persistence and effective state. Use typed host operations for platform effects and render receipts. Keep domain protocols for providers, OAuth, pairing and jobs. Extract only shared UI behavior that has established callers.
- 沿现有会话代次与 SDK 作用域挂载所选页面。并发更新采用已有 revision 或幂等机制，拒绝断线、旧句柄和迟到结果。覆盖首次加载、空配置、失效或过期、拒绝、部分失败、重试和恢复。未知旧值给出可见状态；保留仍有效的旧路由和数据。 / Mount the selected form through the current connection-scoped SDK. Use existing revision or idempotency semantics, reject stale handles and late results, and exercise loading, empty, stale, refusal, partial failure, retry and recovery. Preserve valid routes and stored values, and surface unsupported historical values.
- 对旧操作记录 `现行契约 → 可观测效果`。只有注册和业务消费者都存在才按现有方法接线；缺少消费者则先查退役原因与替代行为。若确实需要补 Core 能力，从现有归属扩展，并用测试证明输入能产生被声明的效果。 / Record the current owner and observable effect for every historical operation. Inspect removals and replacements where production consumers are absent. Extend the existing Core owner when a behavior requires it and prove that inputs produce the intended effects.

## 测量与验收证据 / Measurement and acceptance evidence

`e730d24c0` 在 macOS 上用 NSH `0.8.0 (9a8afff)` 运行 `nsh test interfaces/panel`，243 项通过。`nsh check interfaces/panel` 返回 0，并报告部分 Rust 导出缺少文档注释。基线覆盖 Rust 与 NSH 测试场景，生产 Core 和各宿主仍按下列验收运行。 / On macOS with NSH `0.8.0 (9a8afff)`, all 243 baseline tests passed. The Panel check exited 0 and warned about undocumented Rust exports. This covers Rust and NSH tests. Verify production Core and each host separately as specified below.

在相同 OS、NSH 版本、窗口、语言、主题、Core 配置、fixture 和构建模式下采样。记录冷启动后的首次与预热后的设置导航、涉及实际保存的确认耗时、RPC 次数、渲染提交数、挂载/释放计数、设置维护代码行数及 UI 产物大小。对性能记录样本数、p50/p95、原始输出及采集方法。代码行数同时列出文件范围与迁移后的等价行为清单。报告实测比值及覆盖状态，按同一测量口径评估 100× 和减半目标。 / Measure matched builds with the same OS, NSH version, viewport, locale, theme, Core configuration and fixtures. Capture first and warm navigation, confirmed writes, RPC counts, render commits, mount/cleanup counts, settings code lines and bundle size. Report sample count, p50/p95, raw measurements and source boundaries alongside behavior coverage. Evaluate the 100× and halving goals against those measurements.

| 证据 / Evidence | 检查内容 / Check |
|---|---|
| 源码 / Static | 旧路由、控件、两种语言、Core 注册、宿主协议、当前入口和消费者，形成可复查链接。 / Historical route, controls and locales through current registration, host protocol, entry and consumer. |
| 测试 / Automated | `nsh check interfaces/panel`、`nsh test interfaces/panel` 与对应 Core/宿主定向测试。新增测试集中覆盖现有断言漏掉的回归；出现错误时先从类型、重构、lint 或自动测试中选择成本最低的永久修复。 / Run panel checks plus focused Core/host tests. Add coverage for specific regressions and prefer a durable design, type, lint or automatic test fix. |
| 桌面与 Web / Desktop and Web | 真实 NSH 渲染校验主题、文案、布局、焦点、可达性与行为。使用隔离 Core 验证授权、回读、重启和跨宿主结果。没有旧运行截图的区分源码证据；需要外部账号但缺少可控服务时，记录阻塞的操作及已通过的范围。 / Verify real rendering, interaction and isolated Core effects. Identify source-only historical evidence and any live-operation blocker separately. |
