# Capability activation settings / Capability 启停设置

Rust Core provides the activation settings consumed by `aleph config capabilities` and the shared NSH Settings pages. An operator can review disabled rows, search by name or alias in the terminal, and toggle by a stable ID. The CLI also accepts `--list` and `--set <id> <true|false>` for scripts. The Gateway methods `capabilities.settings.list` and `capabilities.settings.set` require operator authorization and use the connection’s project visibility for scoped resources.

Rust Core 提供 `aleph config capabilities` 与共享 NSH 设置页使用的启停设置。操作员可以查看已禁用的条目，在终端用名称或别名搜索，并按稳定 ID 切换。CLI 也支持脚本使用 `--list` 和 `--set <id> <true|false>`。Gateway 的 `capabilities.settings.list` 和 `capabilities.settings.set` 需要操作员权限，并按当前连接的项目可见性筛选有作用域的资源。

## Gateway network access / Gateway 网络接入

共享 NSH「设置 → 网络」使用 `gateway:network`，来源为运行时 Resource `aleph/gateway/network`。Core 用 revision 条件写入保存 `[gateway] network_enabled`，并保留同节其他配置。`configured_enabled` 表示保存的意图或启动默认值，`effective_enabled` 表示实际 HTTP/WebSocket 监听状态。支持桌面 IPC 的常规启动会在同一进程应用变更。`runtime_state` 报告 `starting`、`ready`、`stopping`、`disabled` 或 `retryable_error` 等状态。端口冲突解除后，可用当前 revision 再次提交已保存的意图。过期 revision 会被拒绝。仅网络入口仍使用 `restart_required`，强制 IPC 启动会显示覆盖原因。

Shared NSH Settings → Network uses `gateway:network`, backed by Runtime Resource `aleph/gateway/network`. Core saves `[gateway] network_enabled` through a revision-checked write and preserves sibling settings. `configured_enabled` shows the saved intent or launch default. `effective_enabled` reports the active HTTP/WebSocket listener. A regular Desktop IPC launch applies changes in the same process. `runtime_state` reports states including `starting`, `ready`, `stopping`, `disabled`, and `retryable_error`. After resolving a bind conflict, resubmit the saved intent with the current revision. Core rejects stale revisions. Network-only launches still use `restart_required`. A forced IPC launch reports its override. [启动矩阵与恢复 / Startup matrix and recovery](GATEWAY.md#serving-lifecycle--监听生命周期)

## 单个 PR 委托的隔离开关

普通构建不挂载委托工具、管理方法或工作台页签。只在 Linux 隔离验收中按[构建和启动说明](../../qa/mcp_provider/README.md#单个-pr-委托的跨进程验收)同时启用 `pr-delegation-qa` 特性并设置 `ALEPH_PR_DELEGATION_QA`。该变量指向私有 `ALEPH_HOME` 直属的本机清单。即使编入特性，未设置变量也不挂载。Panel 的 MCP 开关无法开启委托。

[启动校验](../../src/tasks/pr_delegation/bootstrap/fixture.rs)要求清单为当前用户所有的普通文件，目录仅本人可访问，Cron 数据库位于该目录内。按[夹具示例](../../qa/mcp_provider/delegation.py)设置 `agents` 与 `sources`，保持来源与 `mcp_config.json` 中的定义及实例一致，关闭该来源的 `auto_start`。可选的 `clock`、`barriers`、`read_ceiling` 和 `rollback` 只供夹具使用。清单无效或同库调度锁已占用时启动失败。保持夹具、数据库和锁文件隔离，勿接入真实凭据或收件人。

要保留本人管理通道，先正常停服，在同一清单中设置 `"rollback": true` 并同库重启。Core 先恢复未结算尝试，再暂停可调度记录，允许列举、查看、按操作号查回、暂停和撤销，禁止创建与恢复。清除该标记重启后，暂停项仍需本人[重新预览并确认](GATEWAY.md#单个-pr-委托管理)。

要彻底关闭入口，先核实暂停或撤销结果，再停服并撤去环境变量或换回普通构建。直接撤去开关不会撤销库中的委托。

## NSH extension settings / NSH 扩展设置

[对话中的成果引用](FEATURE_LOCATOR.md#对话右栏工作台)复用已投影的视图和 Core 的读取权限。会话附件用 `artifact_id` 查找唯一的导出来源。打开模拟记录时用 `workbench.list` 核对实例和原键，再用 `workbench.get` 核对文档。只读视图不得发起交易。历史工具记录只按原会话、运行和调用读取 `trace.tool_output`。过期、截断或键被遮蔽时，保留原记录并报告无法打开。

[会话工作台](../../src/capability/workbench.rs)的稳定标识是 `aleph/chat/workbench`。右栏只接受内置声明。已有社区页面继续走页面导航。`workspace_v1` 和各视图协商标志用于判断客户端能否解释内容。Core 每次按会话、代次和具体操作检查权限。只读时仍可打开获准的内容。表单按钮由 `workbench.review` 核对，不能代替审批或交易确认。见[投影](../../src/gateway/handlers/panel_capabilities.rs)和[目录校验](../../src/workbench/catalog.rs)。

[结构化回答](INTELLIGENT_UI_ANSWERS.md)沿用工作台能力。`workspace_catalog_v1` 和 `workspace_catalog_v2` 同时获准才支持 v2。协商只表明客户端能解释内容，`workspace_document` 的 `present_answer` 仍由 Core 按当前轮授权，消息内试算无成果写权限。

[模拟应用](INTELLIGENT_UI_APPLICATIONS.md#发布与查询)由 Core 按连接、会话实例和模拟来源复核。摘要授权不提供执行权限。

[比较方案与选区反馈](INTELLIGENT_UI_WORKSPACE.md#目录与发送边界)依赖当前连接和各来源的实际授权。能打开设计稿不等于可创建评审。段落和模拟行情分别检查文档、交易与时间范围权限。研究证据另需 [Core 复核可引用资格](INTELLIGENT_UI_WORKSPACE.md#研究证据)，重授后重新读取来源并选择。

[从回答进入表格](INTELLIGENT_UI_ANSWERS.md#从回答进入表格)沿用工作台的表格权限。打开已有成果、另存和修改各由 Core 校验。选区回传还须有当前主体在该会话实例的有效读取授权。Core 在交给模型前重新读取指定修订的范围，任一项失效即拒绝整批。撤权后不再显示受限的选区注记，恢复权限也不能沿用已失效的发送凭据。

只协商 `workspace_v1` 的旧面板可继续使用原八个视图。表格写入请升级到支持 `workspace_sheet_v1` 的客户端，先用编辑器目录读取 `session_instance`，再随写请求传回。缺少实例返回 `-32602`。同键会话重建后须重读实例并另行确认修改。工具调用继续使用 Core 的受信授权入口。

独立表格和周报提交前按 Desktop IPC 和 Web v1 共同可读范围检查。单个普通字符串最多 65,536 个 UTF-8 字节，数组或对象最多 4,096 项，Web 完整消息上限为 1 MiB，预留响应封装空间。超过导入文件限制前也可能因原稿过大被拒绝。面板同时预检撤销批次。超长 HTML 预览按字符边界分块，整个预览响应仍需满足通道限制。导出产物另按文件接口读取。

旧库中仅行数超过 4,096 的文字表格，编辑器与预览可在同一帧内用 `grouped_sheet` 分组回读。升级后的面板重组完整表格再显示。原始读取协议不变，旧客户端无法显示时请升级。分组不会放宽其他字段和完整消息的限制。旧表保留文字编辑和缩减能力，缩减到限额内后恢复普通读取。新建和导入不适用此例外。4,097 和 4,098 行都是兼容测试样本。

独立表格按稳定的行列标识和输入时的修订保存各格草稿。重连后，编辑或取消另一格不会清除原格的未提交内容。只要还有未提交输入，面板会显示未保存或具体的冲突状态。若目标行列已被移除，可复制或放弃草稿，无法直接在新版重做。

Capability 框架提供发现、准入与启停契约。共享 Panel 按扩展类型显示启停设置。插件和提供完整 Panel 页面的插件归「设置 → 插件」，MCP 服务归「设置 → MCP」，Skills 归「设置 → 技能」。页面插件通过显式声明把完整页面加入导航。

The Capability framework supplies discovery, admission and activation contracts. Shared Panel settings organize switches by extension type. Settings → Plugins manages plugins, including those that supply complete Panel pages. Settings → MCP manages MCP servers, and Settings → Skills manages skills. Page plugins explicitly declare their pages for navigation. [插件启停 / Plugin activation](../../interfaces/panel/shell/GatewayPlugins.tsx) · [MCP](../../interfaces/panel/shell/GatewayMcp.tsx) · [Skills](../../interfaces/panel/shell/GatewaySkills.tsx) · [页面声明 / Page declarations](PLUGIN_SYSTEM.md#panel-页面插件--panel-page-plugins)

| Capability / 能力 | Durable configuration / 持久配置 | Runtime handling / 运行时处理 |
| --- | --- | --- |
| Terminal | `policies.terminal.enabled` | The Terminal owner applies the policy and reports its observed state. / Terminal owner 应用策略并报告观察状态。 |
| Memory and Nebula / 记忆与星云图 | `memory.enabled` | The Memory owner and its capability group determine effective admission. / Memory owner 与所属能力组决定实际准入。 |
| Sandbox（`sandbox:native`） | `sandbox.enabled` | Gateway 热应用原生与社区执行总开关。关闭时封闭准入、取消并等待清理。重新启用不授予社区执行权，也不会恢复关闭时撤下的[待审批命令](SANDBOX.md#社区命令计时)。原生版本由 `sandbox.provider_revision` 单独选择，冷态接受配置后在首次执行时验证制品。用 `capabilities.describe` 核对 `selected_revision`、`active_revision`、`state` 和 `residual`。工作区授权与恢复走[本机管理命令](SANDBOX.md#社区沙箱管理)。 |
| Browser and Computer Use | `policies.browser.enabled`, `policies.computer_use.enabled` | Core reports the observed policy and provider state. / Core 报告观测到的策略与 provider 状态。 |
| A2A and ACP | `a2a.enabled`, `acp.enabled` | Startup mounts the routes. A saved change requires a restart. / 路由在启动时挂载，保存变更后需要重启。 |
| Subagents and voice / 子代理与语音 | `execution.subagents_enabled`, `voice.enabled` | Runtime handling follows the respective Core owner. / 由各自的 Core owner 应用运行时变更。 |
| 协作 | `execution.tasks_enabled`、`execution.group_chat_enabled`、`execution.teams_enabled`、`execution.workflow_enabled`、`execution.swarm_enabled` | 与 `execution.subagents_enabled` 分别控制六项来源。通过 `capabilities.settings.list` 读出编号及修订，再用 `capabilities.settings.set` 提交 `id`、`revision`、`enabled`。关闭基础能力会影响依赖它的派发。设置回执只表示配置变更结果，重启后的资源释放另用[生命周期脚本](../../qa/team_coordination/lifecycle.py)核验。见[配置](../../src/config/types/execution.rs)与[实测](../superpowers/runs/2026-12-16-workflow-execution.md)。 |
| Gateway network access / Gateway 网络接入 | `gateway.network_enabled` | Core applies the intent during a managed Desktop IPC run and reports the observed listener state. / 支持桌面 IPC 的常规启动可在当前进程应用意图，Core 报告实际监听状态。 |
| Gateway channels / Gateway 通道 | `channels.<instance>.enabled` | Feishu and generic Webhook reconcile through the registry. Other channel providers may need a restart to enable. / 飞书和通用 Webhook 由 registry 协调，其他通道启用时可能需要重启。 |
| Capability groups / 能力组 | `capability_groups.<group>.enabled` | A member needs both its own switch and its group’s switch enabled. / 成员开关与所属组开关均启用时，成员才获准运行。 |
| Plugins and Skills | `data/plugins.toml` uses `entries.<plugin-id>.enabled` or `instances.<scoped-key>.enabled`. `data/skills.toml` uses `entries.<skill-id>.enabled`. | The owner applies UI and CLI changes during the session. Restart the Gateway after editing either owner file directly. / UI 和 CLI 修改由 owner 在当前会话中应用。直接编辑这两个 owner 文件后需重启 Gateway。 |
| MCP servers / MCP 服务 | `mcp.server_enabled.<server-id>` | Missing entries default to enabled. The Panel places the switch next to its saved definition by `mcp:<id>`. The definition’s `auto_start` controls eligibility for automatic discovery. A disabled server rejects demand startup. / 缺省条目表示启用。Panel 按 `mcp:<id>` 将开关与持久定义放在同一条目，定义里的 `auto_start` 控制是否参与自动发现。已禁用服务拒绝按需启动。 |
| Built-in slash commands / 内置斜杠命令 | `commands.builtin_enabled.<catalog-id>` | Missing entries default to enabled. The `/help`, `/stop`, and `/abort` recovery commands retain their existing permissions. / 缺省条目表示启用，`/help`、`/stop` 和 `/abort` 保留原有权限。 |

In the table, `data/` is relative to `ALEPH_HOME`. Edit the other fields in the main `config.toml` and apply them with `aleph config reload`. Follow the returned reload or restart status. Keep identifiers containing dots quoted when writing TOML table names, for example `[channels."web.1"]`.

表中的 `data/` 相对于 `ALEPH_HOME`。其他字段写在主 `config.toml`，用 `aleph config reload` 应用，并按回执判断是否需要重启。标识符包含点时，在 TOML 表名中加引号，例如 `[channels."web.1"]`。

The operator settings catalog can start the Skills provider to read a cold catalog and repopulate it after a change. The passive Skills status RPC remains available for observation.

操作员设置目录可启动 Skills provider，读取冷目录或在配置变更后重建目录。被动查看仍可使用 Skills 状态 RPC。

An opaque revision accompanies each item. A client submits the last observed revision with a toggle. If it conflicts, refresh and let the operator review the current setting. The receipt distinguishes applied, restart required, apply failed, and unchanged. Check `configured_enabled` for the durable intent and `effective_enabled`, `runtime_state`, and `blocked_reason` for observed admission.

每个条目附带不透明的修订号。客户端切换时一并提交最近看到的修订号。遇到冲突后刷新，由操作员核对当前设置。回执区分已应用、需要重启、应用失败和无变更。`configured_enabled` 表示持久化意图，`effective_enabled`、`runtime_state` 和 `blocked_reason` 反映观测到的运行时准入。

The Web and Desktop IPC Panel sends `idempotency_key` with each `capabilities.settings.set` request. The Gateway uses this key to deduplicate mutation attempts before handing `id`, `enabled`, and `revision` to Core. Strict Gateway mode requires the key. [RPC adapter](../../src/gateway/handlers/capability_settings.rs) · [Panel client](../../interfaces/panel/shell/capabilitySettings.ts)

Web 和 Desktop IPC Panel 的每个 `capabilities.settings.set` 请求都携带 `idempotency_key`。Gateway 先按此键对写入尝试去重，再把 `id`、`enabled` 与 `revision` 交给 Core。严格模式要求携带该键。[RPC 适配](../../src/gateway/handlers/capability_settings.rs) · [Panel 客户端](../../interfaces/panel/shell/capabilitySettings.ts)

ACP Harnesses uses `acp:native` for the global switch and `acp.set_enabled` for an individual harness when the manager is mounted. `acp.presets_meta` can return the preset directory even when ACP is off. Desktop IPC and Web use the same admin authorization. The v1 write idempotency contract covers both `acp.set_enabled` and `capabilities.settings.set`. [ACP Settings](../../interfaces/panel/shell/GatewayAcp.tsx) · [Gateway handlers](../../src/gateway/handlers/acp_config.rs)

ACP 适配器页使用 `acp:native` 切换全局设置。管理器已挂载时，`acp.set_enabled` 单独启停适配器。ACP 关闭时仍可通过 `acp.presets_meta` 读取预设目录。桌面 IPC 与 Web 共用管理员授权。`acp.set_enabled` 和 `capabilities.settings.set` 均遵循 v1 写入幂等契约。

The same scope and activation rules govern slash suggestions and dispatch. `/mcp:<server-id>` lists the visible tools offered by that server. An operator can choose a listed tool explicitly. `/cron` and `/loop` resolve through the built-in catalog. Use the row’s canonical ID for a TOML entry, for example `"builtin:cron_manage" = false` under `[commands.builtin_enabled]` for `/cron`.

斜杠建议和分流应用同一套作用域与启停规则。`/mcp:<server-id>` 列出该服务可见的工具，操作员可以显式选择工具。`/cron` 与 `/loop` 经内置命令目录解析。TOML 使用条目的 canonical ID，例如在 `[commands.builtin_enabled]` 下用 `"builtin:cron_manage" = false` 禁用 `/cron`。

### NSH built-in commands and capability groups / NSH 内置命令与能力组

Open **Settings → Extensions → Built-in commands** to find commands by name, alias, ID, or description. An editable row changes the saved switch using its current revision. Recovery commands stay enabled. The same panel shows command aliases, argument hints, and the observed state when Core supplies them.

在「设置 → 扩展 → 内置命令」中，按名称、别名、ID 或说明查找命令。可编辑条目使用当前修订号保存开关。恢复命令始终可用。Core 提供别名、参数提示和观测状态时，面板会一并显示。

Under **Capability groups**, the group switch saves group intent. Read-only member rows show native intent, effective enablement, observed provider state, and the latest transition outcome. The Panel rereads the catalog when it receives `capability.group.changed`. Both settings methods are mounted on Protocol v1 Web and Desktop IPC with the existing operator authorization.

在「能力组」中，组开关保存组的启用意图。只读成员行显示原生开关、有效开关、提供方观测状态和最近一次切换结果。Panel 收到 `capability.group.changed` 后重新读取目录。两条设置方法均挂载到 Protocol v1 Web 和 Desktop IPC，并沿用操作员授权。

| Optional response field / 可选响应字段 | Meaning / 含义 |
| --- | --- |
| `description`, `param_hint` | Built-in catalog description and argument hint. / 内置目录的命令说明和参数提示。 |
| `group` | Built-in command namespace, such as `cron`. / 内置命令的命名空间，例如 `cron`。 |
| `members[]` | Current projection of configured group members. / 已配置能力组的当前成员投影。 |
| `members[].id`, `native_enabled`, `effective_enabled` | Member ID, its saved switch, and the effective switch after the group rule. / 成员 ID、其持久化开关与应用组规则后的有效开关。 |
| `members[].provider`, `status` | Observed provider and its state when available. / 所观测到的提供方及其可用状态。 |
| `members[].outcome`, `error` | Latest recorded transition when present, with an error for failure. / 最近一次有记录的切换结果，失败时附错误。 |

Linux 验收使用真实 Desktop IPC 和 Chromium Web V1。Desktop IPC 覆盖 203 条设置的目录读取、修订冲突、应用失败回执和能力组事件。Chromium 在 1100 和 390 像素下验证了两页的保存、重载回读和组状态刷新。

Linux acceptance used live Desktop IPC and Chromium Web V1. Desktop IPC covered the 203-row catalog, revision conflicts, apply failures and group notifications. Chromium verified saves, readback after reload and group status refresh at 1100 and 390 pixels.

| Linux 验证 / Linux check | 结果 / Result |
| --- | --- |
| Panel、Web host、Core 定向 / Panel, Web host, targeted Core | 307 / 51 / 106 项通过 / passed |
| `capabilities.settings.list`，Desktop IPC | 150 次往返，中位数 33.970 ms，p95 46.588 ms / 150 round trips, median 33.970 ms, p95 46.588 ms |

[Built-in commands / 内置命令](../../interfaces/panel/shell/BuiltinCommandsSettings.tsx) · [Capability groups / 能力组](../../interfaces/panel/shell/CapabilityGroupsSettings.tsx) · [Capability presentation / 能力呈现](../../interfaces/panel/shell/CapabilityPresentation.tsx) · [Linux verification / Linux 验收](../superpowers/runs/2026-12-06-nsh-builtin-commands-capability-groups-verification.md)

### NSH channel settings / NSH 频道设置

Open **Settings → Channels** in the shared Web or desktop Panel. The platform catalog links to each platform’s setup and instances. In an instance, the Capability control shows durable enablement and observed admission. Start and Stop operate on the runtime and report its observed state. An empty credential field keeps the stored value. The shared form shows a presence indicator and Core omits credential values from configuration reads.

在 Web 或桌面共享 Panel 打开「设置 → 频道」。平台目录链接到各平台的配置和实例。实例的 Capability 控件显示持久的启用意图和实际准入。启动与停止操作运行时，并回读实际状态。凭据输入留空时保留已有值。共享表单显示凭据存在状态，Core 在配置读取中省略凭据内容。

The Panel reads `config.get` with `{section: "channels", snowflake_ids: "string"}` and saves through `config.patch` with `{path: "channels", channel_id, patch}`. `channel_id` identifies one existing instance literally, including historical IDs containing a dot. Core owns the platform type, enablement and credential-presence fields. Discord channel allowlists preserve decimal IDs end to end. An empty list allows all Discord channels. Pairing and agent binding use their own Core operations. Changing an instance’s agent requires administrator authority.

Panel 用 `{section: "channels", snowflake_ids: "string"}` 调用 `config.get`，用 `{path: "channels", channel_id, patch}` 调用 `config.patch`。`channel_id` 精确定位一个已有实例，也支持含点的旧 ID。平台类型、启用状态和凭据存在字段由 Core 管理。Discord 频道允许列表保留完整十进制 ID，空列表允许所有 Discord 频道。配对与代理绑定使用各自的 Core 操作。修改实例的代理需要管理员权限。

Channel discovery exposes the service, platform types and individual instances. Instance-level setting IDs and revisions stay on `capabilities.settings.list` and `capabilities.settings.set`. Read live instance state from `channels.list` or `channels.status`. [Channel contract](GATEWAY.md#channel-capability--频道-capability)

通道发现公开服务、平台类型和各个实例。实例级设置 ID 与修订仍通过 `capabilities.settings.list` 和 `capabilities.settings.set` 管理。通过 `channels.list` 或 `channels.status` 查询实例实时状态。 [通道契约](GATEWAY.md#channel-capability--频道-capability)

已挂载的实例设置变更在[发布确认](../../src/gateway/channel_registry/publication.rs)后返回成功。设置修订控制并发编辑，发布序号用于等待能力目录更新。写入出错后重新读取设置和实例状态再决定是否重试。

A mounted instance setting change reports success after [publication](../../src/gateway/channel_registry/publication.rs). The setting revision protects edits. The publication sequence tracks catalog updates. Read the setting and instance state again after an error before deciding whether to retry.

### Windows verification / Windows 验证

The baseline used the product source at `d30a53fe04`. Both Windows debug binaries used the same loopback Gateway fixture and the same CLI. Each RPC was warmed up five times before fifty measured round trips. The table pools three alternating baseline and feature runs per RPC and uses nearest-rank p95. Startup measures process launch to RPC connection across three launches per build.

基线使用 `d30a53fe04` 的产品源码。两个 Windows debug 二进制使用同一套 loopback Gateway 夹具和 CLI。每项 RPC 预热 5 次，再计时 50 次往返。下表合并基线与功能分支交替执行的各 3 轮样本，p95 采用最近秩法。启动时间从创建进程量到 RPC 连接，每版启动 3 次。

| Probe / 探针 | Samples per build / 单版样本 | Baseline median / p95 | Feature median / p95 |
| --- | ---: | ---: | ---: |
| Gateway startup / Gateway 启动 | 3 | 14,287.831 / — ms | 14,815.407 / — ms |
| `commands.list` | 150 | 5.858 / 10.807 ms | 6.092 / 8.863 ms |
| Terminal writes via `config.patch` / 通过 `config.patch` 写入 Terminal | 150 | 21.713 / 30.116 ms | 21.338 / 29.688 ms |
| Terminal writes via `capabilities.settings.set` / 通过启停 RPC 写入 Terminal | 150 | — | 21.704 / 28.475 ms |
| `capabilities.settings.list` (202 rows / 202 条) | 150 | — | 6.985 / 11.674 ms |

The Windows replay exercised Terminal, bound Webhook, Memory and graph admission, Groups, MCP, Plugins, Skills, A2A, and `/cron`. The grouped CLI ran in Windows ConPTY. The shared NSH suite increased from 229 to 232 passing tests, and the Web host suite passed 50 tests on both builds.

Windows 实机回放覆盖 Terminal、绑定的 Webhook、Memory 与星云图准入、Group、MCP、Plugins、Skills、A2A 和 `/cron`。分组 CLI 通过 Windows ConPTY 回放。共享 NSH 套件由 229 项增至 232 项且全部通过，两版 Web 宿主各通过 50 项。

[Core settings](../../src/capability/settings.rs) · [RPC contract](../../shared/protocol/src/capability_settings.rs) · [NSH settings](../../interfaces/panel/shell/Settings.tsx) · [Feature Locator](FEATURE_LOCATOR.md)
