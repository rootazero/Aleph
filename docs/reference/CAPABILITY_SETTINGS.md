# Capability activation settings / Capability 启停设置

Rust Core provides the activation settings consumed by `aleph config capabilities` and the shared NSH Settings pages. An operator can review disabled rows, search by name or alias in the terminal, and toggle by a stable ID. The CLI also accepts `--list` and `--set <id> <true|false>` for scripts. The Gateway methods `capabilities.settings.list` and `capabilities.settings.set` require operator authorization and use the connection’s project visibility for scoped resources.

Rust Core 提供 `aleph config capabilities` 与共享 NSH 设置页使用的启停设置。操作员可以查看已禁用的条目，在终端用名称或别名搜索，并按稳定 ID 切换。CLI 也支持脚本使用 `--list` 和 `--set <id> <true|false>`。Gateway 的 `capabilities.settings.list` 和 `capabilities.settings.set` 需要操作员权限，并按当前连接的项目可见性筛选有作用域的资源。

| Capability / 能力 | Durable configuration / 持久配置 | Runtime handling / 运行时处理 |
| --- | --- | --- |
| Terminal | `policies.terminal.enabled` | The Terminal owner applies the policy and reports its observed state. / Terminal owner 应用策略并报告观察状态。 |
| Memory and Nebula / 记忆与星云图 | `memory.enabled` | The Memory owner and its capability group determine effective admission. / Memory owner 与所属能力组决定实际准入。 |
| Sandbox | `sandbox.enabled` | The receipt reports whether startup is needed for the selected sandbox. / 回执说明所选 sandbox 是否需要重启。 |
| Browser and Computer Use | `policies.browser.enabled`, `policies.computer_use.enabled` | Core reports the observed policy and provider state. / Core 报告观测到的策略与 provider 状态。 |
| A2A and ACP | `a2a.enabled`, `acp.enabled` | Startup mounts the routes. A saved change requires a restart. / 路由在启动时挂载，保存变更后需要重启。 |
| Subagents and voice / 子代理与语音 | `execution.subagents_enabled`, `voice.enabled` | Runtime handling follows the respective Core owner. / 由各自的 Core owner 应用运行时变更。 |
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

ACP Harnesses uses `acp:native` for the global switch and `acp.set_enabled` for an individual harness when the manager is mounted. `acp.presets_meta` can return the preset directory even when ACP is off. Desktop IPC and Web use the same admin authorization. The v1 write idempotency contract covers both `acp.set_enabled` and `capabilities.settings.set`. [ACP Settings](../../interfaces/panel/shell/GatewayAcp.tsx) · [Gateway handlers](../../src/gateway/handlers/acp_config.rs)

ACP 适配器页使用 `acp:native` 切换全局设置。管理器已挂载时，`acp.set_enabled` 单独启停适配器。ACP 关闭时仍可通过 `acp.presets_meta` 读取预设目录。桌面 IPC 与 Web 共用管理员授权。`acp.set_enabled` 和 `capabilities.settings.set` 均遵循 v1 写入幂等契约。

The same scope and activation rules govern slash suggestions and dispatch. `/mcp:<server-id>` lists the visible tools offered by that server. An operator can choose a listed tool explicitly. `/cron` and `/loop` resolve through the built-in catalog. Use the row’s canonical ID for a TOML entry, for example `"builtin:cron_manage" = false` under `[commands.builtin_enabled]` for `/cron`.

斜杠建议和分流应用同一套作用域与启停规则。`/mcp:<server-id>` 列出该服务可见的工具，操作员可以显式选择工具。`/cron` 与 `/loop` 经内置命令目录解析。TOML 使用条目的 canonical ID，例如在 `[commands.builtin_enabled]` 下用 `"builtin:cron_manage" = false` 禁用 `/cron`。

### NSH channel settings / NSH 频道设置

Open **Settings → Channels** in the shared Web or desktop Panel. The platform catalog links to each platform’s setup and instances. In an instance, the Capability control shows durable enablement and observed admission. Start and Stop operate on the runtime and report its observed state. An empty credential field keeps the stored value. The shared form shows a presence indicator and Core omits credential values from configuration reads.

在 Web 或桌面共享 Panel 打开「设置 → 频道」。平台目录链接到各平台的配置和实例。实例的 Capability 控件显示持久的启用意图和实际准入。启动与停止操作运行时，并回读实际状态。凭据输入留空时保留已有值。共享表单显示凭据存在状态，Core 在配置读取中省略凭据内容。

The Panel reads `config.get` with `{section: "channels", snowflake_ids: "string"}` and saves through `config.patch` with `{path: "channels", channel_id, patch}`. `channel_id` identifies one existing instance literally, including historical IDs containing a dot. Core owns the platform type, enablement and credential-presence fields. Discord channel allowlists preserve decimal IDs end to end. An empty list allows all Discord channels. Pairing and agent binding use their own Core operations. Changing an instance’s agent requires administrator authority.

Panel 用 `{section: "channels", snowflake_ids: "string"}` 调用 `config.get`，用 `{path: "channels", channel_id, patch}` 调用 `config.patch`。`channel_id` 精确定位一个已有实例，也支持含点的旧 ID。平台类型、启用状态和凭据存在字段由 Core 管理。Discord 频道允许列表保留完整十进制 ID，空列表允许所有 Discord 频道。配对与代理绑定使用各自的 Core 操作。修改实例的代理需要管理员权限。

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
