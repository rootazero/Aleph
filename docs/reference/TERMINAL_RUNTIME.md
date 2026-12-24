# 嵌入终端（纯 PTY） / Embedded terminal (pure PTY)

本文件描述当前终端能力。原先的 herdr 风格运行时 agent 探测、状态仲裁、观察工具和 agent 面板已经移除；历史设计与实现记录保留在 `docs/superpowers/` 中，不再作为现行架构契约。

## 工作树终端

`interfaces/panel/modules/Terminal.tsx` 在开发任务中携带工作树身份。`src/gateway/handlers/pty.rs` 校验当前主体与会话归属，启动目录由 Core 按绑定解析。切换任务时释放原订阅，返回时重新附加。终端内 `cd` 不会改写所属任务。撤权后拒绝附加和输入，Core 重启后按实际存活状态展示。普通终端保持原有语义。交互式 shell 仍受操作系统账号权限约束。

运行 `python3 qa/worktrees/dual.py --case pty`，由 `qa/worktrees/dual.py` 在同一 Core 上验证 Desktop IPC 与配对 WSS 的目录、标记、切换、撤权和退出状态。共享界面及截图见[开发任务与双端验证](DESKTOP_SHELL.md#开发任务与双端验证)。

## 终端 Provider 的 Rust 接口迁移

`aleph-terminal-provider` 的屏幕差量和完整快照直接使用 `aleph_protocol::pty` 中的行、样式段和补丁类型。`screen::convert` 已移除。Rust 调用方可直接使用 `screen.full_patch()`，原来调用 `convert::run`、`convert::colour` 的位置直接传递样式段和颜色。`StyleRun.attrs` 使用 `PtyAttrs`，从网格单元格的 `Attrs` 转换时写 `PtyAttrs(cell.attrs.0)`，构造粗体写 `PtyAttrs(PtyAttrs::BOLD)`。原来的 `convert::patch(&patch)` 如需保留源对象，可用 `patch.clone()`。此变更要求使用上述接口的 Rust 调用方更新源码。Desktop IPC、Gateway 和 Provider 的线上消息格式保持不变。

## 作业与会话 / Jobs and sessions

| 入口 / Surface | 标识和归属 / Identity and ownership |
|---|---|
| 人工终端 / Human terminal | `pty.*` 使用 Gateway PTY 会话 ID，检查连接权限和会话归属。 / The Gateway checks connection authority and PTY session ownership. |
| `bash` 的 `interactive` 模式 / Interactive Bash | Sandbox Provider 持有独立终端。Core 以 `process_id` 标识作业，以一次性 `input_id` 绑定当前可写状态。 / The Sandbox Provider owns a separate terminal. Core binds a job to `process_id` and each writable state to a fresh `input_id`. |

`pty.attach` 不能接管交互式 Bash 作业。重新连接可按 PTY 规则恢复人工终端画面，不能恢复旧作业的输入授权。当前只协商固定 Git 查询，详见[可用条件](SANDBOX.md#shell-safety--shell-安全)和[输入参数](TOOL_SYSTEM.md#code-execution)。

`pty.attach` cannot take over an interactive Bash job. Reconnecting can restore a human terminal view under PTY rules. It cannot restore write authority over a previous job. Only the fixed Git query is negotiated. See [availability](SANDBOX.md#shell-safety--shell-安全) and [input arguments](TOOL_SYSTEM.md#code-execution).

模型只能通过 [Gateway 适配器](../../src/capability/tool_adapters.rs) 的 `terminal_capability` 查询人工会话列表。模型使用 [Bash 工具](../../src/tools/scoped/mod.rs) 公布的 `interactive` 和 `write_stdin` 操作自己的沙箱作业。人工会话 ID 不能作为作业的输入许可。

The model can only list operator sessions through the [Gateway adapter](../../src/capability/tool_adapters.rs) for `terminal_capability`. It uses `interactive` and `write_stdin` advertised by the [Bash tool](../../src/tools/scoped/mod.rs) for its own sandbox jobs. An operator session ID cannot authorize job input.

## 当前边界

Core 的 `src/gateway/pty/` 持有公开会话、所有权和生命周期。`crates/aleph-terminal-provider/` 持有原生 PTY、唯一 VT screen、输入、尺寸、attach 快照、OSC 7 cwd、title 和退出事件。客户端通过 RPC 与事件维护 tab 选择并渲染 screen frame。

Core owns public sessions, ownership and lifecycle in `src/gateway/pty/`. The native companion in `crates/aleph-terminal-provider/` owns the PTY and VT screen, input, geometry, attach snapshots, OSC 7 cwd, title changes and exits. Clients maintain tab selection and paint screen frames received through RPCs and events.

保留的主要入口：

- RPC：`pty.spawn`、`pty.list`、`pty.attach`、`pty.input`、`pty.resize`、`pty.history`、`pty.close`
- 事件：`pty.screen`、`pty.exit`
- 协议：`shared/protocol/src/pty.rs`
- Gateway handler：`src/gateway/handlers/pty.rs`
- NSH Panel：`interfaces/panel/modules/Terminal.tsx` · `interfaces/panel/src/terminal.rs`
- TUI：终端 tabs、PTY 事件、输入、resize 和 attach 路径

`pty.attach` 仍执行 session ownership 校验并返回 attach snapshot。客户端卸载不会销毁服务端 screen；重新 attach 可以恢复当前 screen。退出事件只驱动客户端清理 tab，不会创建新的 shell。

桌面与 Web 的 NSH 终端通过 `PanelSdk` 监听宿主转发的 PTY 事件。重新连接后，Rust 端 `TerminalModel` 按新的连接世代处理事件，重新读取会话列表并附着选中的会话。

On Desktop and Web, the NSH terminal listens through `PanelSdk` for PTY events forwarded by the host. On reconnect, the Rust `TerminalModel` tracks events in the new connection epoch, lists sessions and reattaches the selection.

## Capability wiring / Capability 连线

生产启动创建一个 `TerminalCapabilitySource`。`src/bin/aleph-server/commands/start/mod.rs` 将同一 source 绑定到 `ZahirFacade`，并交给 `src/bin/aleph-server/commands/start/builder/handlers/system.rs` 注册 `pty.*`。既有终端 Tool adapter 与 Gateway RPC 共用该 source，不另建 PTY manager、owner map 或 VT。此绑定不代表 Terminal 已具备 MCP/ACP 投影或 durable Capability recovery。

Production startup creates one `TerminalCapabilitySource`, binds it to `ZahirFacade`, and passes it to the Gateway `pty.*` registration. The existing terminal Tool adapter and Gateway RPCs use the same source, PTY manager, ownership state and VT. This binding does not imply Terminal MCP/ACP projection or durable Capability recovery.

## Provider lifecycle / Provider 生命周期

`PtyManager` owns the session IDs, retained owners, process journal and event bus. `TerminalProviderRuntime` owns the native child and bounded private IPC. It uses `ProviderHandle` to fence admissions by generation. Enabled startup is `Cold`. The first authorized Spawn verifies and pins the provider artifact, completes the private Hello handshake and then admits requests in `Ready`. The provider and its default shell inherit an allowlisted baseline of OS, user and locale variables. Terminal child bootstrap no longer inherits arbitrary Core environment variables such as service credentials.

`PtyManager` 持有会话 ID、留存所有者、进程日志和事件总线。`TerminalProviderRuntime` 管理独立原生进程和有界私有 IPC，通过 `ProviderHandle` 按 generation 控制请求准入。启用后从 `Cold` 开始，首个获授权的 Spawn 校验并固定制品、完成私有 Hello 握手，再进入 `Ready` 接受请求。Provider 与默认 Shell 继承允许列表中的系统、用户和区域设置变量，子进程启动环境由此隔离 Core 的任意环境变量及服务凭据。

A release stages `aleph-providers/terminal/<revision>/` with `aleph-terminal-provider[.exe]` and `manifest.json`. The macOS app uses `Contents/Resources`; standalone services and Linux and Windows apps stage the directory beside `aleph-server`. Core checks the revision, installed path, ownership and permissions, platform, protocol and SHA-256. `policies.terminal.provider_revision` optionally pins one installed revision. Clearing it and explicitly reloading returns to the trusted `default-revision`. Explicit `config.reload` reports the desired and active revisions, state and generation. A cold change verifies the artifact for the next Spawn. During live replacement, the incumbent keeps serving through candidate preflight. The selected candidate receives admission after the incumbent generation is fenced and its cleanup confirmed. Preflight failure preserves incumbent sessions. A successful replacement ends incumbent sessions.

发行版在 `aleph-providers/terminal/<revision>/` 放置 `aleph-terminal-provider[.exe]` 和 `manifest.json`。macOS 应用包使用 `Contents/Resources`，独立服务及 Linux、Windows 应用将该目录放在 `aleph-server` 旁。Core 校验版本、安装路径、所有权及权限、平台、协议与 SHA-256。`policies.terminal.provider_revision` 可固定在已安装的版本。清除此项并显式 reload 后回到可信 `default-revision`。显式 `config.reload` 返回目标版本、运行版本、状态及 generation。Cold 时先校验制品，下一次 Spawn 再启用。在线替换预检期间旧版本继续服务，待旧 generation 撤销且收尾得到确认后，候选进程接管。预检失败保留旧会话，替换成功结束旧会话。

When Terminal belongs to a Capability Group, its effective switch combines `policies.terminal.enabled` with the group switch. Enabling leaves the companion Cold until an authorized Spawn. Disabling closes admission while the configuration writer holds its guard. The native stop receipt confirms cleanup of the prior generation before the group permits transfer. / Terminal 加入能力组时，`policies.terminal.enabled` 和组开关共同决定是否启用。启用后保持 Cold，首个获授权的 Spawn 才会拉起 companion。停用时在配置写入锁内关闭准入。组在原生停止回执确认上一代清理后才允许迁移。 [Capability Group](ARCHITECTURE.md#capability-group-composition--能力组编排)

### Idle unloading and status / 空闲卸载与状态

`policies.terminal.idle_timeout_seconds` applies live. It accepts `0–86400` seconds, defaults to `60`, and disables idle unloading at `0`. The deadline starts after the Ready generation has no retained sessions, startup callers or admitted IPC work. A detached shell still holds its session. While a revision change remains pending, including after rejected preflight, the incumbent remains available. Expiry uses the normal generation fence and native cleanup. A Spawn arriving during idle cleanup can wait up to 10 seconds for confirmed cleanup before demand startup, which has its own 5-second budget. Unconfirmed cleanup blocks restart.

`policies.terminal.idle_timeout_seconds` 支持实时更新，取值 `0–86400` 秒，默认 `60`，`0` 关闭空闲卸载。Ready generation 直到留存会话、启动调用和已受理 IPC 都结束才开始计时。断开客户端后仍运行的 Shell 继续占用会话。版本变更尚未协调时保留 incumbent，候选预检失败也适用。到期通过现有 generation 撤销和原生清理路径回收。此期间到达的 Spawn 最多等待 10 秒取得清理确认，再按独立的 5 秒预算冷启动。清理无法确认时阻止重启。

An authorized full `config.get` reports `terminal_provider` with the same `state`, `generation`, `desired_revision` and `active_revision` fields as `config.reload`. The state values include `Cold` and `Ready`. An unmounted source yields `null`. Full status reads, section reads and `pty.list` leave a cold companion stopped. See `src/gateway/pty/provider/idle.rs` and `qa/terminal/provider_lifecycle.py`.

授权后的完整 `config.get` 在 `terminal_provider` 返回与 `config.reload` 相同的 `state`、`generation`、`desired_revision` 和 `active_revision` 字段。状态值包括 `Cold` 和 `Ready`。未挂载时为 `null`。完整查询、分区查询和 `pty.list` 都保留 Cold。实现和验收见 `src/gateway/pty/provider/idle.rs` 与 `qa/terminal/provider_lifecycle.py`。

Disable and shutdown fence admission before awaiting process cleanup. Windows uses Job Objects. Linux uses a guardian and pidfd-based signals within its managed process boundary. macOS uses a guardian and identity-bound signaling. If the native signaling API is unavailable, Terminal activation fails closed. The NSH application keeps its macOS 14 minimum. Standalone installers preserve installed revisions so operators can select a previous compatible revision. Remote uses the connected Gateway's provider installation. [Package and standalone delivery](RELEASE.md)

禁用和关闭先撤销请求，再等待进程收尾。Windows 使用 Job Object。Linux 使用守护进程和 pidfd 信号约束所管理的进程。macOS 使用守护进程和绑定进程身份的信号。如果原生信号 API 不可用，Terminal 激活会拒绝。NSH 应用维持 macOS 14 最低要求。独立安装器保留已装版本，管理员可选回上一兼容版本。Remote 使用所连接 Gateway 上的 Provider 安装。 [整包与独立服务交付](RELEASE.md)

On macOS, the guardian runs with the Provider's existing OS privileges. The OS may deny inspection or signaling of a session member that runs under a different effective user, including a process running as root. The guardian retries permission-denied observations and continues cleanup of members whose identities and session leader it can verify. It checks the existing cleanup deadline before starting each additional member inspection and immediately before issuing an identity-bound signal. An OS call already in progress can return after the deadline. A successful session cleanup still requires two consecutive scans within the deadline confirming that no live or unresolved members remain. A persistent denial yields a cleanup failure with settlement unconfirmed.

在 macOS 上，守护进程使用 Provider 已有的操作系统权限。会话成员以不同的有效用户运行时（包括以 root 身份运行的进程），系统可能拒绝读取其身份或向其发送信号。守护进程会重查权限拒绝，并继续清理身份和会话首进程均可验证的成员。守护进程在发起下一次成员检查前以及发出身份绑定信号前检查原有清理截止时间。已发起的系统调用可能在截止后返回。只有在截止前连续两次扫描都确认没有存活或未核实的成员，才报告会话清理成功。权限持续被拒时，清理失败并报告收束未确认。

## Panel module lifecycle / Panel 模块生命周期

Desktop and Web mount `interfaces/panel/modules/Terminal.tsx` in the shared NSH Shell. The screen measures its font and usable viewport, coalesces resize requests, and scopes queued input to the current session and connection. The native editor reports full text snapshots. The terminal sends newly committed text and clears the input buffer through a native edit after submission. The current Terminal settings use `GatewayPolicies.tsx` and `TerminalSettings.tsx`. Font family and size come from the optional `appearance` projection on the authorized `pty.list` response. Web v1 allows Admin requests to read `config.get` with `section: "policies.terminal"` and to write the six user-facing fields through `config.patch` at that same path.

桌面与 Web 通过共用的 NSH Shell 挂载 `interfaces/panel/modules/Terminal.tsx`。终端测量字体和有效视口，合并尺寸更新，并将输入队列限定在当前会话与连接。原生编辑器上报完整文本快照。终端只发送新增的已提交文本，并在提交命令后通过原生编辑清空输入缓冲。终端设置位于 `GatewayPolicies.tsx` 和 `TerminalSettings.tsx`。字体与字号来自经授权的 `pty.list` 响应中的可选 `appearance`。Web v1 依照现有 Admin 策略，仅允许这张设置卡用 `config.get` 读取 `policies.terminal`，并用 `config.patch` 修改该路径的六个界面字段。

On a wide viewport, Shell mounts the session controls beneath the active Terminal tab in the left sidebar. Compact viewports place those controls inline. The main pane hosts the terminal screen, input and history. Both layouts use the same terminal controller and Capability SDK binding.

宽屏下，Shell 将会话控件挂在左栏当前选中的终端标签下。紧凑布局将这些控件放在主区内。主区承载终端画面、输入和历史记录，两种布局共用同一个终端控制器和 Capability SDK 绑定。

The shared NSH Terminal view subscribes to PTY events, connection warnings and connection state. Unmount removes those subscriptions and clears the recovery and resize timers. The Core owns the PTY session and maintains its attach state across view remounts.

NSH 共用的 Terminal 视图订阅 PTY 事件、连接警告和连接状态。卸载时清除订阅及恢复、尺寸调整定时器。PTY 会话和重新挂载时使用的 attach 状态由 Core 管理。

Gateway counts `pty.input` and `pty.resize` against its bounded realtime allowance. Session creation, attachment and other terminal requests continue to use the ordinary request allowance.

Gateway 对 `pty.input` 和 `pty.resize` 使用有上限的实时请求额度。新建、attach 和其他终端请求继续使用普通请求额度。

The default wide Panel unmounts the terminal when leaving its route, rather than hiding a running view. Leaving a route, disabling a tab, or replacing a module releases UI resources without closing its PTY session. Only an explicit New or Close gesture sends `pty.spawn` or `pty.close`; an empty list, remount, and reconnect never do. Capacity eviction, provider disable, and daemon shutdown can end sessions independently. On return, the Panel lists surviving sessions and attaches to the selection. Gateway viewport registration remains connection-scoped; UI unmount does not send a viewport detach.

默认宽屏 Panel 离开终端路由时卸载视图，而非用 CSS 隐藏仍在运行的视图。离开路由、禁用标签或替换模块只释放 UI 资源，不关闭 PTY 会话。只有明确的新建或关闭手势才发送 `pty.spawn` 或 `pty.close`；空列表、重挂载和重连不会发送。容量淘汰、provider 停用与 daemon 关闭仍可独立结束会话。返回时重新 list，随后 attach 选中的存活会话。Gateway 的 viewport 仍以连接为生命周期，卸载 UI 不发送 detach。

History reads up to 32 rows on demand through the existing Terminal Capability. The shared view keeps one page at a time. Older follows the Core cursor. Close history restores the latest confirmed screen and input focus. The view suppresses input during history and exits it on alternate-screen entry, session change or loss of the live connection. RPC code `-32601` selects the older Gateway compatibility message.

History 通过既有 Terminal Capability 按需读取，每页最多 32 行。共享视图每次保留一页。Older 沿用 Core 游标，Close history 恢复最新确认的屏幕和输入焦点。查看期间暂停输入，进入备用屏幕、切换会话或断开连接时退出。RPC 错误码 `-32601` 对应旧版 Gateway 的兼容提示。

### Historical community module host / 社区模块宿主历史

The host-owned source/snapshot/projection path is the boundary between capability facts, route selection, and module loading. The serializable `PanelUiCapabilityDeclaration`, `PanelUiCapabilityOrigin`, and `PanelUiCapabilitySnapshot` live in `shared/protocol/src/panel.rs`; `shared/ui_logic/src/panel/source.rs` provides source implementations and built-in/fixture construction. Core derives explicit community declarations in `src/extension/panel.rs`, admits bounded SRI-verified bytes in `src/extension/panel_publication/`, and atomically replaces declaration/bytes/scope/revision through `src/extension/projection.rs` only from `src/extension/lifecycle.rs::after_transition`. Snapshot and asset reads share that state and `visible_to`; contextless discovery is Global-only. The optional `panel` manifest section is explicit and is never inferred from generic plugin entry, kind, permissions, `capabilities_v2`, or `wasm_capabilities`. `shared/ui_logic/src/panel/projection.rs::PanelProjection::{from_snapshot,replace_snapshot}` validates every declaration with stable fail-closed reason codes and atomically accepts only a newer valid snapshot. Community entries require `./tabs/<plugin_id>/<plugin_version>/<file>` plus SRI-shaped sha256 integrity and an explicit supported public base. The validated optional integrity travels through the existing projection → `TabRegistry` → `PanelLoader` path. `PanelTabDescriptor` remains the only browser projection shape; `PanelShell` and `PanelLoader` remain browser-side consumers. Discovery contract evidence and deferred boundaries are recorded in [panel-community-manifest-discovery-validation.md](../reports/panel-community-manifest-discovery-validation.md).

The production discovery bridge now reuses the authenticated `/ws` WebSocket JSON-RPC control plane. `panel.capabilities.snapshot` is registered through the existing handler registry and reads the canonical Core snapshot once; webchat queries it after authorized connect and reconnect into a separate discovery state with explicit error/disconnected status and epoch/revision fencing. Snapshot arrival does not itself select, fetch, import or mount a community tab. Explicit `/panel/<plugin_id>/<tab_id>` selection uses `PanelProjection`, `PanelShell` and `PanelLoader`. Production HTTP delivery now has a separate credential-required ingress and host credential handoff; its runtime proof is recorded in [production publication validation](../reports/panel-community-live-publication-validation.md), separately from the deterministic fixture. EventBus live notifications remain deferred because its broadcast path is lossy and advisory; reconnect and explicit refresh use the complete snapshot query for recovery. Install/update/uninstall, multi-file graphs and external WASM remain outside this stage.

The Core-owned `PanelAssetPublicationStore` retains one committed generation of admitted declarations, immutable exact bytes, internal scope and revision. Its producer reads only the explicit lifecycle-owned Panel entry under canonical root containment, with regular-file, 4 MiB entry, 64 MiB generation and exact SHA-256 SRI checks. Snapshot and byte access reuse `visible_to`; no trusted project context means Global-only, without daemon-CWD fallback. Whole-state replacement withdraws old versions/scopes and omitted records. The former Gateway store/boolean request was removed; HTTP proof belongs to `src/gateway/server/panel_asset_route.rs`, not this Core store. Real lifecycle validation and the Windows symlink-privilege limitation are tracked in the [Core run ledger](../superpowers/runs/2026-10-31-panel-core-byte-admission.md). The deterministic `panel-tab-spike` adapter still uses its separate fixed map; explicit selection and the existing shell/loader cleanup remain unchanged. See [production publication validation](../reports/panel-community-live-publication-validation.md) and the [HTTP/browser run ledger](../superpowers/runs/2026-10-31-panel-http-publication.md) for ingress behavior and actual acceptance evidence.

Core store 的同一 committed generation 保留 admitted declaration、immutable exact bytes、内部 scope 与 revision。producer 只读取 lifecycle-owned explicit Panel entry，执行 canonical containment、regular-file、4 MiB entry、64 MiB generation 与 exact SRI 检查。snapshot/bytes 共用 visible_to，无可信 project context 时只见 Global，不借 daemon CWD；whole-state replacement 撤回旧版本、旧 scope 与遗漏记录。原 Gateway store/boolean request 已移除；HTTP proof 属于窄 route，不属于 Core store。真实 lifecycle 验证和 Windows symlink 权限限制见 Core 台账。deterministic adapter 仍是独立 fixed map，显式 selection 与既有 cleanup 保持不变。

The community HTTP ingress independently composes `resolve_client`, `refuse_insecure_remote`, `OriginPolicy`, explicit live shared/device bearer authentication, current identity validation and a private rate limit. Existing public built-in module artifacts still delegate to the original `ControlPlaneAssets` owner for uncredentialed imports; authenticated requests remain Core-only, and unknown community addresses never receive SPA HTML. MCP's credentialless-loopback allowance is not reused. The host obtains web credentials from the existing device/shared owner or native credentials from the fixed Bridge lease, then supplies them only to the existing same-origin exact-byte loader after explicit selection. Credentials are not module/SDK ABI arguments. Epoch, descriptor and disposal checks fence the asynchronous handoff and import. Discovery and delivery share one process-local device selector. `panel.project.select` requires the current verified paired user/device and existing ProjectStore authorization; each read revalidates the binding, project status, roster and internal workspace. No claim is Global-only; a valid selection includes Global and that project; explicit invalid/revoked claims refuse without fallback. No CWD/path/header/query grants project visibility. `PanelUiContextSnapshot` and the response-only generation header carry fencing metadata, never roots or authority. Browser switching invalidates content before selection; current filtered views may replace at equal Core revision. Cross-tab/revocation changes are observed at the next discovery/asset boundary, without live push or immediate idle teardown. See the [trusted-project ledger](../superpowers/runs/2026-11-01-panel-trusted-project-context.md); native WebView runtime QA remains separate.

community HTTP ingress 独立组合上述 client/TLS/origin、显式 live shared/device bearer、当前 identity 和私有 rate-limit；既有 built-in 公共产物的无 credential import 仍交原 `ControlPlaneAssets` owner，带 Authorization 始终走 Core，未知 community 地址不回落 SPA；不复用 MCP 无凭据 loopback。host 从既有 web device/shared owner 或固定 native Bridge lease 取凭据，只在显式选择后交给现有同源 exact-byte loader，不进入 module/SDK ABI；epoch/descriptor/disposal fence 覆盖异步 handoff/import。discovery/delivery 共用进程内 device selector，`panel.project.select` 与每次读取均通过当前 verified paired user/device 和既有 ProjectStore 校验；无选择只见 Global，有效选择包含 Global+该项目，无效/撤销 claim 不回退。CWD/path/header/query 不授权，context envelope 与响应 generation 仅作 fence，不含 root；切换先失效旧内容，同 Core revision 可替换当前过滤视图，跨 tab/撤销在下一次边界观察，无推送或 idle 即时 teardown；native WebView QA 仍单列。

host-owned source/snapshot/projection 路径是 capability facts、route selection 与 module loading 之间的边界。可序列化的 `PanelUiCapabilityDeclaration`、`PanelUiCapabilityOrigin` 与 `PanelUiCapabilitySnapshot` 位于 `shared/protocol/src/panel.rs`；`shared/ui_logic/src/panel/source.rs` 提供 source 实现以及 built-in/fixture 构造。Core 在 `src/extension/panel.rs` 派生显式声明，在 `src/extension/panel_publication/` 准入有界 SRI-verified bytes；只由 `src/extension/lifecycle.rs::after_transition` 经 projection 原子替换 declaration/bytes/scope/revision。snapshot/asset 读取共用该 state 与 visible_to，无 context discovery 只见 Global。可选 `panel` manifest section 必须显式声明，绝不从通用 plugin entry、kind、permissions、`capabilities_v2` 或 `wasm_capabilities` 推断。`shared/ui_logic/src/panel/projection.rs::PanelProjection::{from_snapshot,replace_snapshot}` 用稳定 reason code 对每个 declaration fail-closed 验证，并且只原子接受更新且完全有效的 snapshot。Community entry 必须是 `./tabs/<plugin_id>/<plugin_version>/<file>`，并带 SRI 形状的 sha256 integrity 与显式受支持的 public base。已验证的 optional integrity 沿现有 projection → `TabRegistry` → `PanelLoader` 路径传递；`PanelTabDescriptor` 仍是唯一 browser projection shape；`PanelShell` 与 `PanelLoader` 仍是浏览器侧消费者。discovery contract 证据与延后边界见 [panel-community-manifest-discovery-validation.md](../reports/panel-community-manifest-discovery-validation.md)。

生产 discovery bridge 复用已认证的 `/ws` WebSocket JSON-RPC control plane。`panel.capabilities.snapshot` 通过现有 handler registry 注册，并且每次只读取一次 Core canonical snapshot；webchat 在授权连接和重连后把结果写入独立 discovery state，并显式保留 error/disconnected 状态以及 epoch/revision fencing。snapshot arrival 本身不触发 selection、asset fetch、module import 或 mount；显式 `/panel/<plugin_id>/<tab_id>` 使用既有 `PanelProjection`、`PanelShell` 与 `PanelLoader`；production HTTP publication 与 credential handoff 已独立实现，运行证据与 deterministic fixture 分层记录。由于 EventBus 广播路径可丢失且只具 advisory 语义，live notification 仍 deferred；reconnect 与 explicit refresh 通过完整 snapshot query 恢复。install/update/uninstall、多文件 graph 与 external WASM 仍不在本阶段。

### PTY view recovery / PTY 视图恢复

The shared controller lists or attaches after the view registers its PTY event listeners on the v1 feed. It checks the connection epoch and selection revision before applying async results. Attach stages at most 256 frames and 8 MiB, then publishes a snapshot only after its full remaining replay is contiguous. Gaps, decode failure, and overflow keep the last confirmed paint marked stale, disable input, and schedule retry at 100, 250, 500 and 1,000 ms even when the shell is quiet. After exhaustion the user can retry explicitly. A disposed owner or old epoch cannot apply its response to the current view. Each mounted view allows one pending New or Close. The view discards replies after teardown. The next mount reconciles with Core's session list.

视图先在 v1 事件流上注册 PTY 监听，再由共享控制器 list 或 attach。控制器在应用异步结果前校验连接世代与选择版本。等待 attach 时最多暂存 256 帧和 8 MiB，只有快照后的回放完整连续才一起发布。缺帧、解码失败或溢出时保留上次确认的画面并标为过期，停用输入，即使终端无新输出也会在 100、250、500 和 1,000 ms 后重试；耗尽后可手动重试。已卸载 owner 或旧世代的响应不能写入当前视图。每次挂载只允许一个待完成的新建或关闭操作。视图卸载后丢弃迟到的响应，下次挂载时重新读取 Core 的会话列表。

## 已移除代码的归档 / Archive for removed code

已移除的终端 agent 与模型路由代码归档在仓库根目录的 `archive/` 下：`archive/removed-terminal-agent-moa/` 和 `archive/removed-model-routing-moa/`。现行文档仍放在 `docs/`；归档代码不构成当前产品契约。
Removed terminal-agent and model-routing code is archived under the repository root `archive/`: `archive/removed-terminal-agent-moa/` and `archive/removed-model-routing-moa/`. Current documentation remains under `docs/`; archived code is not a current product contract.

## 已移除的能力

产品不再包含从终端推断 agent 状态的识别引擎、前台进程探测、`RuntimeAgents` 状态表或 `runtime.agents.list`、`runtime.agents.changed`、`terminal_sessions_*` 观察面。对应的 Webchat/TUI 界面、共享状态、翻译和历史 QA 也已移除。

The terminal no longer detects foreground processes or infers agent state. The corresponding runtime-agent lookup and event APIs, observation tools, views, shared state, translations and historical QA are outside the current terminal.

`pty.list` reports the session ID, shell, working directory, creation time and closed state. Gateway responses may also include effective font settings. / `pty.list` 报告会话 ID、Shell、工作目录、创建时间和关闭状态。Gateway 响应还可包含生效的字体设置。

## 变更规则

增加新的终端事实时，先在 `shared/protocol/src/pty.rs` 定义 wire 类型，再由 server screen/session 派生并通过 `pty.screen` 或 attach snapshot 传出；前端只渲染和维护本地选择。不要重新引入进程表读取、agent manifest 识别、运行时状态广播或面板专用观察 RPC。

VT 行为继续扩展 `crates/aleph-terminal-provider/src/screen/` 的唯一实现。终端视图保持纯渲染边界；Channel、CLI 和 Panel 不承载终端业务判断。

## 终端验证 / Terminal verification

修改核心终端后至少运行：

```text
cargo check --workspace
cargo test -p alephcore --lib gateway::pty
cargo test -p aleph-terminal-provider -p aleph-terminal-provider-ipc
cargo test -p aleph-panel-ui --lib
just panel-tsx-test
```

Run `cargo test -p alephcore --lib gateway::capability_terminal_tests` for
Terminal Capability wiring. Tests that bind a source to the real process-global
manager run in an exact-match child process and require their own completion
receipt. A shared test lock orders access but does not undo a one-shot binding.

验证 Terminal Capability 接线时运行 `cargo test -p alephcore --lib gateway::capability_terminal_tests`。
测试若要给真实的进程全局 manager 绑定 source，应在精确匹配用例的子进程中运行，并校验该用例的完成回执；共享测试锁只能约束访问顺序，不能撤销一次性绑定。

`just panel-tsx-test` runs the NSH component suite, type checks and Web host tests. Build the Web artifacts with `just panel-tsx-stage`, then pass the Core binary, staged `Aleph Panel` assets and matching Terminal provider to the disposable fixture. Use the same viewport and `--benchmark` workload for comparisons. The replay checks the terminal layout at both supported widths. Use `--width 390` for compact layout, `--extended-input` for clipboard and rapid input, and `--transport native` for paired HTTPS admission and revocation. Run desktop verification separately through the supported host target. Windows NSH currently supports Remote, and Local desktop IPC is available on Unix. [Desktop shell](DESKTOP_SHELL.md)

`just panel-tsx-test` 运行 NSH 组件、类型及 Web 宿主测试。用 `just panel-tsx-stage` 构建 Web 制品，再将 Core 可执行文件、`Aleph Panel` 静态制品和匹配的 Terminal provider 交给一次性夹具。性能对照保持视口与 `--benchmark` 负载一致。两种支持的宽度都会检查终端布局。用 `--width 390` 检查紧凑布局，`--extended-input` 回放剪贴板和快速输入，`--transport native` 检查 HTTPS 配对授权与撤销。桌面验收用平台支持的连接方式单独执行。Windows NSH 当前支持 Remote，Local 桌面 IPC 在 Unix 可用。[桌面宿主](DESKTOP_SHELL.md)

```sh
python qa/terminal/nsh_terminal.py <core> <web-assets> <provider> <result-directory> --benchmark
python qa/terminal/nsh_terminal.py <core> <web-assets> <provider> <result-directory> --extended-input --transport native --font-size 18
python qa/terminal/nsh_terminal.py <core> <web-assets> <provider> <result-directory> --windows-shell <aleph-nsh-shell.exe>
```

HTTPS pairing with `--font-size` also saves a new font size through the settings page, checks the same PTY after returning to Terminal, and verifies that a Member is denied both reads and writes to the terminal settings.

HTTPS 配对回放加上 `--font-size` 时，还会通过设置页保存新字号、返回终端检查原 PTY，并验证 Member 的终端设置读写请求均被拒绝。

Windows 原生夹具使用 `pywinauto`，在该次运行拥有的 Win32 NSH 子窗口中连发按键，经同一用户的配对观察连接核对真实 PTY 回显，并通过 UI Automation 验证「新建终端」位于终端标签下方、输入框左侧。Web 的 HTTPS 配对单独验证。

The Windows native fixture uses `pywinauto`, posts a burst to the owned Win32 NSH child window, verifies real PTY output through a paired observer for the same user, and checks that New terminal appears below the Terminal tab and to the left of the input via UI Automation. Web HTTPS pairing is verified separately.

### 2026-12-07 右栏布局的历史测量 / Historical measurements for the 2026-12-07 right-pane layout

基线为 `ce9589c2b37be8eb733f0e59b5d3d49b7d5002e3` 的现役 NSH Panel。前后交替在同一台 Windows 主机上运行三轮。两组都使用 Chrome、1100×800 视口、debug Core 和同一个 PowerShell Terminal provider。采样与本次编译串行，使用 `--benchmark --width 1100`。

The baseline is the active NSH Panel at `ce9589c2b37be8eb733f0e59b5d3d49b7d5002e3`. The two versions alternated for three runs each on the same Windows host. Both used Chrome, a 1100×800 viewport, debug Core and the same PowerShell Terminal provider. Sampling ran separately from the task's builds with `--benchmark --width 1100`.

| 指标 / Metric | 基线 / Before | 恢复后 / After | 后 ÷ 前 / After ÷ before |
|---|---:|---:|---:|
| 导航至空态 / Navigation to empty state, median | 1,206.11 ms | 1,175.22 ms | 0.97× |
| 新建至可输入 / Spawn to enabled input, median | 94.31 ms | 93.92 ms | 1.00× |
| 切换至原会话内容 / Switch to prior session paint, median | 171.93 ms | 145.48 ms | 0.85× |
| 输入至回显 / Input to echo, p50 (36 samples each) | 355.41 ms | 345.47 ms | 0.97× |
| 输入至回显 / Input to echo, p95 (nearest rank) | 401.88 ms | 441.04 ms | 1.10× |
| 160 行输出至末行 / 160 lines to final paint, median | 400.52 ms | 349.83 ms | 0.87× |
| 160 行对应画面事件 / Screen events for 160 lines, median | 9 | 7 | 0.78× |
| Web JS 制品 / Web JS artifact | 900,751 bytes | 918,286 bytes | 1.02× |
| Web 制品目录 / Full Web staging tree | 22,580,554 bytes | 22,613,514 bytes | 1.001× |
| 21 个改动的产品源码，含空行 / Lines across 21 changed production paths, including blank lines | 15,609 | 16,488 | 1.06× |

1100px 下，基线为 35×108，恢复后在显示右栏时为 34×60。390px 下通过剪贴板、工作区覆盖层和 32×40 网格回放。HTTPS 配对回放从 18px、27×47 网格开始，通过设置保存字号并重新挂载同一会话，验证了 Member 拒绝和设备撤销。

At 1100px the baseline measured 35×108, and the restored Panel measured 34×60 with the right pane shown. The 390px replay verified clipboard input, the workspace overlay and a 32×40 grid. The paired HTTPS replay began with an 18px font and a 27×47 grid, saved a new font size in Settings, reattached the same session, and verified Member denial and device revocation.

The historical generic host boundary and its trusted ES module fixture are documented in [Panel shell projection delivery](../superpowers/plans/2026-10-27-panel-shell-projection-delivery.md).

历史模块宿主边界与受信 ES module 夹具见 [Panel shell projection delivery](../superpowers/plans/2026-10-27-panel-shell-projection-delivery.md)。

Use `qa/terminal/provider_lifecycle.py` with `--server`, `--companion` and the matching `--revision` from one build. The disposable Gateway verifies native process ownership, cold reads, retained detached sessions, idle cleanup and the next generation. The script checks the PID and the process creation identity.

用同一构建的服务端、companion 和对应版本设置 `qa/terminal/provider_lifecycle.py` 的 `--server`、`--companion` 和 `--revision`。一次性 Gateway 验证进程归属、冷态查询、断连会话保留、空闲回收与下一 generation。脚本核对 PID 和进程创建标识。 [Windows 验收记录 / Windows verification](../superpowers/runs/2026-12-01-terminal-idle-unloading-verification.md)
