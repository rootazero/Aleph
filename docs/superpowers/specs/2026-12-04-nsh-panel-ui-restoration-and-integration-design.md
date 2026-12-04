# Aleph NSH Panel 界面恢复与功能接线 / UI restoration and feature integration

2026-12-04 · 实现基线 / Implementation baseline `d3f393f0c` · NSH `0.8.0` · 待评审 / Draft for review

## 1. 交付目标 / Outcomes

将旧 Panel 的界面与可用流程、迁移后新增的 NSH 设计以及当前 Core 能力交付为一套完整的 Panel。每个入口都要验证呈现、可达、实际执行和状态回读。组件存在、RPC 注册、截图通过分别是局部证据。验收从用户通常使用的入口开始，跟到 Core 的结果和界面更新。

Deliver one coherent Panel that preserves legacy workflows and visual intent, integrates designs made after the NSH migration, and exposes the capabilities available to the current Core identity. Verify each surface from its normal entry point through rendering, action and durable readback. A component, a registered RPC and a screenshot provide different pieces of evidence.

- **桌面 / Desktop.** macOS、Linux、Windows 的主 Panel 统一用 NSH 原生 AppView 和共享 TSX，覆盖本地和远程 Gateway。保留集成顶边、macOS 左侧原生窗口键、Linux/Windows 右侧原生窗口键。 / Native NSH AppView and shared TSX on all three desktop platforms, with Local and Remote paths. Preserve integrated top chrome and platform control placement.
- **浏览器 / Browser.** 现行 NSH Web Panel 继续使用同源 TSX 和 NSH 自己的 Web 运行时。验证宽屏、手机、反代、受支持书签与原生能力降级。 / Keep the shared TSX and NSH’s own Web runtime. Verify wide and phone layouts, proxied deployments, supported bookmarks and desktop capability fallbacks.
- **历史归档 / Historical archives.** Tauri、Leptos 源码、构建产物和原型仅用于取证与设计对照。发布、安装、运行与恢复路径均走现行 NSH，不把退役产品接回任何默认或候选入口。 / Use Tauri, Leptos and prototype artifacts as reference. Build, install, launch and recover through the current NSH architecture.
- **数据连续性 / Data continuity.** 保留身份、已配对连接、会话、草稿策略、业务对象、偏好及受支持链接。持续以 Core 授权和能力投影决定可见与可用。 / Preserve identities, pairings, conversations, draft policy, domain objects, preferences and supported links. Drive visibility and availability from Core authorization and capability projection.

## 2. 设计来源与冲突处理 / Sources and precedence

| 编号 / ID | 来源 / Source | 用途 / Role |
|---|---|---|
| L1 | `f2bbdc89d:desktop/shell`、`f2bbdc89d:interfaces/webchat`；用户 2026-11-27 09:50 的桌面截图 | 默认桌面首屏视觉基准。量取顶边、230 pt 级别的单侧栏、聊天留白、Hero、快捷建议、输入区和操作位置。尺寸按参考窗口归一，后续用相同逻辑尺寸截图确认。 / Desktop composition and visual reference at a matched logical viewport. |
| L2 | [退役 Leptos 归档](../../../archive/removed-leptos-panel)、[Tauri 源码归档](../../../archive/removed-tauri-shell)、[R7 切换回执](../runs/2026-11-27-nsh-r7-cutover-receipt.md) | 补全截图看不到的路由、屏幕状态、交互和平台差异。最后退役快照与 L1 分别登记。 / Recover routes, states and interactions beyond the screenshot. Keep final retirement provenance distinct from L1. |
| N1 | [全量 NSH 迁移规格](2026-11-28-nsh-panel-full-migration-design.md)、[S6 切换计划](../plans/2026-11-30-nsh-panel-s6-cutover.md)、[退役书签回执](../runs/2026-12-02-nsh-leptos-retirement-bookmark-matrix.md) | 追溯原有功能、已迁移入口和各端验证；历史回执用于选回归场景。 / Trace migrated entry points and select regression scenarios from historical receipts. |
| N2 | Open Design「Aleph 原生会话工作台优化」，项目 `2a7c5662-d317-4bc0-af65-86188d70f7b3`，`index.html` SHA-256 `99908b5cf614226e6090820763ae99c1fb06e238bf77eedf604f716e2d814f1c` | 已定位交互原型。提取键盘、焦点、会话跳转与状态设计。演示对象、状态切换器和模拟响应留在原型中。 / Located interactive prototype for keyboard, focus, navigation and state behavior. Prototype fixtures stay in the prototype. |
| N3 | `ac4651eb7`、`396845b63`、`dba8d53ee`，以及 [流式呈现](2026-12-03-chat-streaming-motion-design.md)、[浏览器标签降级](2026-12-04-native-browser-per-tab-fallback-design.md)、[可信项目上下文](2026-11-01-panel-trusted-project-context-design.md)、[Memory Nebula](2026-11-27-nsh-memory-nebula-design.md) | 识别新版布局、会话表面、原生工具和新的交互约定。用设计、提交和真机回执互相核对。 / Cross-check newer interaction and native surfaces against designs, commits and device evidence. |

**建议裁定 / Proposed precedence.** 默认桌面首屏沿用 L1 的视觉结构，已确认的后续设计补齐其键盘、焦点、连接和工作区状态。当前协议与数据约束由 Core 决定。若两个设计对同一默认页面要求不同布局、标签或入口，登记冲突、双方出处和可验证影响，在该切片实施前确定结果。现已识别的冲突是 L1 的品牌侧栏和欢迎页与 N2 的会话工作台导航与焦点态。建议保留一个侧栏和同一会话状态，默认展示品牌导航，专注或紧凑布局复用工作台的会话定位、返回和恢复焦点机制。任何仅存在于未找到稿件的设计保持待核对。 / Proposed: use L1 for default visual composition and integrate confirmed newer keyboard, focus, connection and workspace behavior. Reconcile conflicting default layouts explicitly. The first known conflict is the brand-and-welcome composition versus the workbench navigation and focus states. Recommend one sidebar and one conversation state, with the workbench’s focus restoration and list positioning in focused or compact layouts. Mark designs with missing references as unresolved.

## 3. 运行与连线约束 / Runtime and integration

```text
Desktop AppView ─┐
                 ├─ shared NSH TSX → Shell / PanelSdk → authenticated transport → Core
NSH Web Host ────┘       ↑                             ← snapshots / scoped events
                         └─ host adapter → window, system dialogs, audio, artifact I/O
```

- 从 Core 投影得到 slot 和可见动作，经 `Shell` 与 `PanelSdk` 进入既有路由。TSX 持有视图状态。平台宿主持有窗口、连接与系统 I/O。业务状态、授权、持久化与资源生命周期由 Core 或其 Capability 管理。按需启动或撤销能力通过现有契约交付。 / Core projection drives slots and actions. Use Shell and PanelSdk for navigation and calls. TSX owns view state, hosts own window, transport and device I/O, and Core owns domain state, authorization, persistence and capability lifecycle. Reuse capability activation and revocation. [Shell](../../../interfaces/panel/shell/Shell.tsx) · [PanelSdk](../../../interfaces/panel/shell/sdk.ts) · [Capability handler](../../../src/gateway/handlers/panel_capabilities.rs)
- 对目标、主体及连接代际隔离路由目标、状态、缓存、在途调用、订阅和原生资源。切换后撤销过时句柄。重新加载从当前授权快照开始，再续接已有补读和实时契约。提交失败、结果未知、拒绝与资源不存在各自展示可恢复状态。代理选项、项目绑定和审批策略按 Core 暴露的信息处理。 / Scope routes, state, caches, in-flight calls, subscriptions and host resources by target, identity and connection generation. Revoke stale handles. Rejoin from a fresh authorized snapshot, catch up through existing recovery contracts and handle denial, unavailable resources and unknown mutation outcomes distinctly. [Desktop host](../../../desktop/nsh-shell/src/panel_host.rs) · [Native surface](../../../desktop/nsh-shell/src/panel_surface.rs)
- 尽量复用当前等效操作。界面存在而入口断开时修接线。发现真实 Core 能力缺口时记录调用方、输入输出、授权、事件、恢复语义与验证位置，按对应子系统单独补齐。复用生产 id、错误和状态，保留用户数据与原有工具行为。 / Reuse current operations, reconnect unreachable screens and document real Core gaps with caller, arguments, authorization, events, recovery and test location. Preserve production identifiers, errors and behaviors. [子系统路由 / Subsystem routing](../../reference/SUBSYSTEM_ROUTING.md) · [架构红线 / Redlines](../../reference/REDLINES.md)

## 4. 功能连线矩阵 / Integration matrix

下表是从现有资料得到的交付基线。每个族在实施时按实际入口、视图与操作展开为可验收项。标注「核实」的行需要从旧档与当前代码确认实际配置和方法。文件和方法只指向已找到的接缝。

Expand each family into individually verifiable routes and actions during delivery. “Verify” identifies mappings that still need legacy and current-source inspection. Named files and methods are discovered integration points.

| ID | 用户入口与行为 / Entry and behavior | 当前接缝 / Current integration | 验收证据 / Acceptance |
|---|---|---|---|
| UI-01 | 默认桌面单侧栏、顶边、前进后退与偏好恢复 / Primary sidebar, integrated chrome, navigation and retained preferences | `Shell.tsx`、`Sidebar.tsx`、`panel_surface.rs`、`aleph.windowTop`、`shell/prefs.ts` | 国内外文案、亮暗、缩放、窗口拖动与系统键；重新启动保持选择 / Locale, theme, scale, drag and OS buttons, followed by restart |
| UI-02 | 欢迎页、原有建议、模型入口、空会话与真实空列表 / Welcome, suggestions, model entry and empty states | `Chat.tsx`、工作树原型 `ChatHero.tsx`、`chat.models.list` | 建立真实新对话、建议填入和聚焦、实际模型选择；无权限或离线时显示对应原因 / Real new chat, prefill and focus, actual model choice and truthful unavailable states |
| UI-03 | 会话工作台导航、专注、返回、搜索、定位、删除后恢复焦点 / Workbench navigation, focus, return, search, locate and focus after delete | N2；`Sessions.tsx`、`Subagents.tsx`、`Shell.tsx`、`sessions.list`；复用已落地会话跳转 | 多屏宽与键盘，从概览和子代理定位正确会话；误触和切换时保护输入 / Reach the correct room from Overview and Subagents, support keyboard and safe draft switching |
| UI-04 | 历史、分页、重命名、删除、导出、Subagent 和审批 / History, paging, rename, delete, export, child activity and approval | `Chat.tsx`、`Sessions.tsx`、`Subagents.tsx`、`chat.history`、`chat.transcript_details`、`stream.session_updated`、`run.subagent_tree` | 长历史锚点、修改后回读、真实导出、另一窗口事件、过期审批与跨主体隔离 / Long-history anchor, durable mutations, actual export, cross-window updates, expired approvals and identity isolation |
| UI-05 | 输入区、发送/停止、附件、语音、模型与推理、命令及上下文 / Composer, send and stop, attachments, voice, model and reasoning, commands and context | `Chat.tsx`、`modules/chat`、`Voice.tsx`、`chat.abort`、`commands.list`；核实旧 `/`、`@`、代理、模式与记忆项的当前契约 / Verify the current contracts for legacy slash, mention, agent, mode and memory controls | 中文/日文 IME、多行、发送实际回复、取消、附件保存/失败、权限拒绝、上下文回读、切换会话保护草稿 / IME, multiline, real response, stop, attachments, denial, context and draft retention |
| UI-06 | 流式转录、工具活动、计划、思考、澄清、恢复、像素伙伴 / Streaming transcript, tools, plans, reasoning, clarification, resume and pixel companion | `modules/chat`、`Chat.tsx`、`chat.transcript_details`、现行 stream 与 run 投影；N3 流式设计 | 流式与排队状态来源真实；随动滚动与选区兼容、断线恢复、减少动态效果偏好、终止后回读 / Truthful streaming and queue, selection and follow state, reconnect, reduced motion and terminal readback |
| UI-07 | 团队群聊和团队工作台，成员、Workers、任务及活动 / Team chat and workbench, members, workers, tasks and activity | `Teams.tsx`、`TeamDetails.tsx`、`TeamWorkers.tsx`、`TeamTaskActivity.tsx`、`teams.list`、`teams.list_tasks`、群聊回执 | 侧栏群聊与 Teams 管理到同一个授权对象，真实发言、创建任务和重载；失权关闭 / Same authorized object across entry points, real message and task creation, reload and revocation |
| UI-08 | 项目入口、绑定会话、工作区、文件、成员、看板、频道和项目记忆 / Project entry, bound chat, workspace, files, members, board, channels and memory | `Projects.tsx`、`ProjectWorkspace.tsx`、`ProjectBoard.tsx`、`ProjectMembers.tsx`、`ProjectChannels.tsx`、`ProjectMemory.tsx`、`src/gateway/panel_project_context.rs` | 从项目进入绑定会话，验证绑定/解除、文件读取和写入权限，刷新后确认归属 / Enter the bound room and verify bind, unbind, file access and durable ownership |
| UI-09 | 聊天浏览器工作区、Viewer、每标签降级、Canvas 与内容交付 / Browser workspace, viewer, per-tab fallback, Canvas and artifacts | `BrowserViewer.tsx`、`Chat.tsx`、`modules/chat`、N3 浏览器设计与证据 | 真正打开及切换页面，每标签恢复，焦点与授权隔离；编辑和保存 Canvas，预览/保存受限附件 / Real pages, per-tab recovery, scopes and focus, edit Canvas and save scoped artifacts |
| UI-10 | 代理和工作区，能力、设置、连接与管理入口 / Agents and workspaces, capabilities, preferences, connections and administration | `Agents.tsx`、`AgentManage.tsx`、`Capabilities.tsx`、`shell/Settings.tsx`、`Gateway*`、`TelecomApprovals.tsx`；核实各旧子页 | 管理写入与普通用户禁用/不可见，读回配置，切换目标清理状态；连接发现、TLS 和重配对真实执行 / Write and readback, role visibility, target scoping, actual discovery, TLS and pairing |
| UI-11 | Memory Nebula、Vault、来源、写入台账和用户管理 / Memory Nebula, Vault, provenance, write ledger and user controls | `MemoryNebula.tsx`、`MemoryVault.tsx`、`MemoryProvenance.tsx`、`MemoryWriteLedger.tsx`、`graph.query`、`graph.search`、`graph.mutate_note` | 多状态图谱、搜索和编辑回读，禁用后以实际 capability 状态呈现，未授权来源隔离 / Real graph states, search and edit readback, disabled-state projection and scoped provenance |
| UI-12 | 概览、告警、日志、用量、运行时、任务、定时与 Heartbeat / Overview, alerts, logs, usage, runtimes, tasks, scheduling and heartbeat | `Overview.tsx`、`DashboardMetrics.tsx`、`GatewayLogs.tsx`、`UsageMetrics.tsx`、`Runtimes.tsx`、`ScheduledJobs.tsx`、`Heartbeat.tsx`、`SessionWakeups.tsx`；核实旧深链 | 每个旧生产路由具备可用落点，展示真实数据；按支持项触发编辑、执行和回读 / Supported routes land, show real data and permit configured actions and readback |
| UI-13 | Terminal 与语音，设备、原生授权、输出与退出 / Terminal, voice, devices, authorization, output and exit | `Terminal.tsx`、`Voice.tsx`、现有 Capability provider 与宿主 I/O；退役 Terminal/Voice 回执 | PTY 输入、输出、resize、detach 与终止；录放、设备拒绝与切换后释放真实资源 / PTY I/O, resize, detach and termination, plus audio, permission denial and release on switch |
| UI-14 | Aleph Hub、扩展、社区、MCP，第三方发布和受控 UI / Hub, Extensions, Community, MCP and scoped plugin UI | `Extensions.tsx`、`CommunityModule.tsx`、`shell/GatewayPlugins.tsx`、`src/extension/panel_publication` 和既有发布、授权契约 | 发现与进入、披露/安装/启停、授权拒绝、发布卸载撤销、旧消费方和书签兼容 / Discovery, disclosure, install, lifecycle, denial and revocation, with supported consumers and bookmarks |
| UI-15 | 平台与入口兼容，认证、手机 More、键盘、深链及更新 / Platform entry compatibility, authentication, Phone More, shortcuts, deep links and update | `desktop/nsh-shell`、`interfaces/panel/shell`、`src/gateway/server/connection/web_v1.rs`、发行流程 | 三端真实包启动，宽屏与手机入口、书签、浏览器 TLS/反代、升级保留数据、切换目标后恢复 / Real packages, wide and phone entries, bookmarks, TLS and proxy, upgrade and recovery |

### 首批逐项核对 / Initial audit seeds

- `f2bbdc89d:interfaces/webchat/src/app.rs` 的显式旧分支含 8 个 `/dashboard` 入口和 22 个 `/settings` 入口。Dashboard 清单为根、`memory`、`cron`、`tasks`、`logs`、`trace`、`runtimes`、`usage`。Settings 清单为根、`general`、`appearance`、`behavior`、`search`、`providers`、`embedding-providers`、`reranking-providers`、`generation-providers`、`memory`、`sessions`、`browser`、`network`、`mcp`、`plugins`、`skills`、`acp`、`security`、`policies`、`execution`、`workspaces`、`channels`。UI-10–12、UI-14–15 对每条路径核实直接打开、刷新、浏览器回退和权限。侧栏菜单与动态路由继续追溯旧 `MainContent`、各子视图和 N1 的运行回执。 / The legacy file has eight explicit Dashboard branches and 22 Settings branches, enumerated above. Check direct open, reload, browser Back and permissions for these entries. Audit sidebar, dynamic and nested routes against `MainContent`, child views and N1 receipts.
- N2 有六个明确演示状态。等待批准、正在响应、记录读取失败、断线、另一窗口改名、另一窗口删除，分别用 Core 审批、run、历史读取、连接及会话更新复现。另测返回时聚焦当前会话行、跨页定位后仍能键盘操作、已选会话移除后选择与编辑区状态一致。 / Reproduce the six prototype states with real approval, run, history, connection and session-update inputs. Also test focus restoration on return, keyboard use after locating a session from another page, and consistency after deletion of the selected session.
- N3 现有 macOS 证据含 Chat → 浏览工作区 → Obscura → Chromium 恢复 → 返回 Chat，作为 UI-09 的回归路径。团队群聊、终端、语音、Canvas、插件、Provider 策略和 Workspace/MCP 还有对应的退役回执。 / Use the existing Chat–browser–Obscura–Chromium recovery–Chat scenario for UI-09. Team conversations, Terminal, voice, Canvas, plugins, provider policies and Workspace/MCP have individual retirement receipts. [原生浏览工作区 / Native browser evidence](../runs/2026-12-04-native-browser-workspace-evidence.md) · [旧生产书签 / Primary bookmarks](../runs/2026-12-02-nsh-leptos-retirement-primary-bookmarks.md)

## 5. 分批实施 / Delivery sequence

| 批次 / Slice | 范围与交付门槛 / Scope and exit |
|---|---|
| A · 基线 & 台账 / Baseline and ledger | 冻结 L1/L2、N1–N3 版本与基线包，提取旧 route/subroute、旧菜单/快捷键、当前投影、已有设计和回执。列表逐项记录设计版本、正常入口、平台与权限、动作、Core 接缝、事件、失败/恢复、验证产物。抓出当前产物中无法到达的视图和仅在原型中出现的动作。 / Freeze the design and package inputs. Produce an itemized evidence ledger for routes, actions, privileges, events, recovery and artifacts, including unreachable views and prototype-only interactions. |
| B · 聊天与工作台 / Chat and workbench | UI-01–06。先跑通默认空页 → 新会话 → 发送/取消 → 回读，再验证旧布局与 N2 工作台焦点、长会话和活动。复核当前工作树中的侧栏、Hero 和输入区原型，继承设计有出处的改动。 / Prove the default empty state through send, abort and readback, then verify layout, focus, long sessions and activity. Review the worktree prototype against sources. |
| C · 团队、项目与内容 / Teams, projects and content | UI-07–09。用同一主体的项目、团队和普通会话证明入口与状态隔离。核对 Native Browser、Canvas、文件和跳转后的资源释放。 / Validate scoped team, project and personal conversations, then native browser, Canvas, files and teardown. |
| D · 管理与工具 / Administration and tools | UI-10–14。按能力族交付与验证子页，覆盖三种主体状态、服务未配置以及能力撤销。按现有模块与版本范围回归旧深链和新入口。 / Deliver per capability family and check roles, unavailable configuration, revocation, legacy deep links and newer entry points. |
| E · 发行候选 / Release candidate | UI-15 与全矩阵复验。包装产物、身份迁移、安装与升级、浏览器入口及三平台运行都用同一候选版本出证据。 / Recheck the full ledger on one packaged candidate, including identity migration, install, upgrade, browser and all three platforms. |

A 的逐项台账是后续切片的共同输入。B 的公共 Shell 与导航确定后，C 和 D 可独立推进。每批形成可运行中间版本和对应证据，留在隔离 worktree。失败时回退该批的 NSH 改动或使用上一套通过验证的全 NSH 包。 / The A ledger feeds all later slices. C and D can proceed independently after shared Shell and navigation decisions in B. Each slice yields a runnable worktree candidate and evidence. Revert the NSH slice or use the previous verified all-NSH package if recovery is needed.

## 6. 验收与完成判定 / Verification and completion

1. **呈现 / Rendering.** 固定同一逻辑窗口尺寸、缩放、文案、主题、连接和种子数据，记录旧参考与新包同态截图。标明预期差异及条目编号。颜色与几何用实际截图检查，焦点与可达性用平台 Accessibility 证明。覆盖初始、空、正常、加载、错误、重连、窄屏、全屏与能力撤销。 / Match viewport, scale, locale, theme, connection and seed data. Compare old reference and new package screenshots, link intentional differences to ledger entries, and prove focus and reachability via native accessibility.
2. **操作 / Operations.** 通过真正挂载的 NSH 入口执行，每个变更至少有 UI 结果、授权作用域和回读证据。具备事件恢复的行再断开或切换目标，验证旧订阅不再写入、当前状态可恢复。使用隔离 Gateway 与临时数据，具备模型的用例明确记录真实模型或确定性测试 provider。 / Drive mounted NSH controls, verify UI outcome, authorization and readback, then test reconnect and target changes where applicable. Use an isolated Gateway and identify the real model or deterministic test provider.
3. **回归 / Regression.** 每批运行 `just panel-tsx-test`、`just panel-tsx-bundle`，涉及原生外壳时运行 `cargo test --locked -p aleph-nsh-shell --no-default-features --features tsx-panel`。按范围运行 `qa/nsh_s3_chat`、`qa/nsh_s2_shell` 和对应 Core 集成验证。用各平台安装包做真实 Local/Remote 验证，Web 做同源 NSH 产物验证。编译、模拟器和旧回执各自记录。 / Run shared and shell tests as applicable, use the existing QA harnesses and domain integration tests, then verify Local and Remote on actual platform packages and the same-source NSH Web product. Record compiler and historical evidence separately. [Chat QA](../../../qa/nsh_s3_chat/README.md) · [发行契约 / Release contract](../../reference/RELEASE.md)
4. **结项 / Completion.** 每个确认的设计与旧生产入口有对应已验收条目；待补设计、权限阻塞、平台未实测及实质差异均有明确记录。发现后续原型或实现时回填台账并核对重叠。交付以本轮实际证明为准。 / All confirmed designs and supported legacy production entries have accepted ledger items. Record missing references, blocked permissions, untested platforms and substantive gaps. Reconcile additional designs into the ledger when located.

**当前状态 / Current state.** 存量工作树有桌面侧栏、会话与输入区的首轮 NSH 改动，已通过 TSX bundle 构建。真机视觉与接线验收仍待进行。Open Design 已定位一个直接相关项目，其余设计仍需用 A 批台账从 Git 历史、评审、回执和留存原型补齐。此规格将两类设计纳入同一交付，当前资料不足以判定全部稿件均已盘点。 / The worktree contains an initial NSH sidebar, session and composer pass with a successful TSX bundle. Native visual and integration verification remains pending. One directly relevant Open Design project is located, and the A ledger will reconcile the remaining designs from Git, reviews, receipts and retained prototypes.
