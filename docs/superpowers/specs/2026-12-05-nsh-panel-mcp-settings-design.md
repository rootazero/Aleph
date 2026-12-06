# 恢复 NSH Panel 的 MCP 设置 / Restore MCP settings in the NSH Panel

## 目标 / Goal

以 `4cc118298` 的 Tauri Panel 为设计基线，恢复「设置 → MCP」的页面层级、服务卡片、用量、独立编辑流程和删除确认。桌面与浏览器共用现役 NSH Panel。此页继承 Panel 的主题、颜色、字体、语言、密度和左右栏结构。Rust Core 持有服务定义、凭据、运行状态和授权，Capability 契约继续决定服务可用性。

Restore the page hierarchy, server cards, usage, dedicated editor, and removal confirmation from the Tauri Panel at `4cc118298`. Desktop and browser use the same NSH Panel. The MCP page inherits the Panel theme, colors, typography, language, density, and pane layout. Rust Core owns definitions, credentials, runtime state, and authorization. The Capability contract governs availability.

## 对比与选择 / Comparison and decision

| 来源 / Source | 观察 / Observation | 在 Aleph 中的应用 / Application |
| --- | --- | --- |
| `4cc118298` 的 `interfaces/webchat/src/platform/wide/views/settings/mcp.rs` 与 `interfaces/webchat/src/api/mcp.rs` | 标题与说明、刷新与新增、服务卡片、用量徽标、空态、增改对话框及删除确认。 / Page description, actions, cards, usage, empty state, editor, and removal confirmation. | 按历史顺序恢复交互，并使用现役 `mcp_config.*` 管理 RPC。 / Restore that interaction order using the live `mcp_config.*` admin RPCs. |
| Noop 的 `app/App.tsx` 中的 `McpRows`、`McpEditor` 及 `app/ui/settings.tsx` | 共享设置容器、紧凑的列表、独立草稿与可定位的输入错误。 / Shared settings containers, compact rows, independent drafts, and field-level errors. | 复用 Aleph 自己的设置容器与 NSH 控件，保留 Aleph 按服务 ID 保存、遮蔽和授权的规则。 / Reuse Aleph's settings primitives and retain its stable IDs, redaction, and authorization. |
| NSH `examples/gallery/demos/Form.tsx` 与 App Stories | `Dialog`、带标签的 `Input`、键盘交互和响应式布局适用于共享界面。App Stories 展示这套组件用于发布应用。 / The gallery demonstrates dialogs, labeled inputs, keyboard interaction, and responsive layout. App Stories shows shipped products using NSH. | 使用原生 NSH 控件和响应式容器。 / Use base NSH controls and responsive layout. |
| 当前 `Settings`、`GatewayMcp`、`CapabilityActivation` | 定义 CRUD 可达。英文内联编辑器与可用性开关分列。Core 更新复用删除，触发用量清除。 / Definition CRUD is reachable. An inline English editor sits apart from the availability controls. Core uses removal to update a definition and clears usage in the process. | 恢复界面并修复定义更新路径。 / Restore the interface and repair the definition update path. |

参考 / References. [NSH App Stories](https://nsh.dev/apps/) · [NSH ADR 001–009](../../research/NSH_ADR-001~009.md) · [NSH protocol](../../research/NSH_PROTOCOL_V1.md) · [Subsystem routing](../../reference/SUBSYSTEM_ROUTING.md) · [Architecture redlines](../../reference/REDLINES.md)

**选择 / Decision.** 使用现役 NSH 布局和 Gateway 契约进行功能恢复，同时修复发现的 Core 数据回归。纯界面恢复改动更小，但编辑仍会清除用量。把页面扩大成所有 MCP 传输及凭据的配置中心会增加新契约，历史页面的验证范围也随之扩大。 / Restore functionality within the NSH layout and Gateway contracts, and fix the Core data regression. A UI-only change leaves the usage loss. A transport and credential administration console requires additional contracts and a broader verification scope.

## Panel 交互 / Panel interaction

- 多宽度共用 `Shell` 的设置导航、`Settings` 的右侧容器，以及 `SettingsGroup` 和 `SettingsRow`。MCP 页面按当前语言显示标题、说明、刷新、新增、读取状态和错误。服务卡片使用主题语义色展示名称、连接摘要、用量和操作。中英文覆盖可访问名称和本地生成的错误。 / Reuse `Shell` navigation, the `Settings` content pane, `SettingsGroup`, and `SettingsRow` across widths. Localize the heading, description, actions, loading and error states, accessible names, and locally generated messages. Use semantic theme colors for the server name, connection summary, usage, and actions.
- 通过 `mcp:<id>` 把现有 Capability 控件放到对应的持久服务信息旁。保持运行状态、可用性与自动发现策略各自的含义。Capability 独有的服务仍可通过共享控件管理。用量区分未知与零次调用。 / Join existing Capability controls to persisted cards by `mcp:<id>`, preserving the distinct meanings of runtime state, availability, and automatic discovery. Keep Capability-only servers manageable. Distinguish unknown usage from zero calls.
- 新增和编辑使用同一 NSH 对话框。恢复 stdio 命令、参数和环境变量表单。参数编辑保持当前逐行语义，并保留已有参数数组的无修改往返。保持新建时的自动发现配置和远程定义现有的环境变量编辑能力。删除通过对话框确认，并保留取消路径。 / Use one NSH dialog for create and edit. Restore the stdio command, arguments, and environment form. Keep the current line-based argument semantics and preserve unchanged argument arrays on round trip. Keep the current creation-time discovery control and environment editing for existing remote definitions. Confirm removal in a dialog with a cancel path.
- 刷新、写入回执和断线重连通过现有 SDK 完成。定义和 Capability 各自显示读取失败，已成功加载的一侧继续可用。区分加载中、空列表、明确失败与结果待确认。拒绝过时的回读，恢复连接后重新读取已保存的数据。 / Use the existing SDK for refresh, write receipts, and reconnect. Show definition and Capability read failures independently so either successful source remains usable. Distinguish loading, empty, definite failure, and uncertain outcomes. Ignore stale replies and reconcile with persisted state after reconnect.

[Shared shell](../../../interfaces/panel/shell/Shell.tsx) · [Settings route](../../../interfaces/panel/shell/Settings.tsx) · [Shared settings controls](../../../interfaces/panel/shell/SettingsControls.tsx) · [Capability settings](../../reference/CAPABILITY_SETTINGS.md)

## Core 读写 / Core reads and writes

保留管理角色、SDK、现有 RPC 名称、写入幂等键和配置事件。按稳定 ID 读取详情，列表一次索引用量记录再合并。更新通过管理器现有的持久定义替换机制，实际删除仍走删除流程。修改权限和标识检查以 Core 为准，替换过程保护现有传输、远程地址和凭据引用。通过行为测试证明编辑保留用量，删除仍按既有规则清理。

Keep the administrator role, SDK, RPC names, write idempotency keys, and configuration events. Read details by stable ID and index usage once per list. Use the manager's persisted-definition replacement path for updates and the removal path for actual deletion. Core checks authorization and identity. Replacement preserves transport, remote endpoints, and secret references. Prove that editing preserves usage and deletion still applies its cleanup policy.

配置验证和重复 ID 检查先于 Vault 写入。对可复现的单点写入失败，新增后没有新定义或新凭据，编辑后的持久定义、现有凭据和用量仍与操作前一致，现有服务仍可按旧配置使用。用故障注入验证 Vault 写失败、配置落盘失败和多项凭据写入中途失败。持久化成功后再使旧连接失效。连接清理失败按运行状态报告，管理员可重新读取已经提交的定义。如果原始写入和补偿同时失败，Core 返回可定位的恢复错误并保护凭据内容，Panel 显示结果待确认并回读。当前文件存储边界包含配置与 Vault 两份文件，断电级跨文件事务和新的存储层超出本次范围。

Validate definitions and check duplicate IDs before writing to the Vault. For a reproducible single write failure, creation leaves zero new definitions or credentials. A failed edit preserves the persisted definition, existing credentials, and usage, and the server remains usable under its previous definition. Inject Vault, config persistence, and partial multi-credential write failures. Invalidate the old connection after persistence succeeds. Report disconnect failures through runtime status so administrators can read the committed definition. If a write and its compensation both fail, Core returns an actionable recovery error without credential values, and the Panel shows an uncertain result and reads back the state. The current storage boundary spans separate config and Vault files. Crash-atomic cross-file transactions and a new storage layer are outside this scope.

[RPC handlers](../../../src/gateway/handlers/mcp_config.rs) · [Definition manager](../../../src/mcp/manager/provider_management.rs) · [MCP Capability](../../reference/MCP_CAPABILITY.md)

## 实施与验收 / Delivery and verification

1. 先连接现有共享布局、Capability 模型和 MCP CRUD 入口，并通过现有 NSH 测试驱动新增、编辑、取消、删除和错误恢复。覆盖中英文、主题继承、窄窗口、键盘及无障碍名称。 / Wire the existing layout, Capability model, and MCP CRUD entrypoints first. Use NSH tests for create, edit, cancel, remove, and recovery across both languages, inherited theme, narrow width, keyboard, and accessible names.
2. 复用 Rust 定义管理器和用量模型，删除 MCP 更新中的删除再添加路径。通过临时的 Core 数据目录覆盖重启回读、密钥遮蔽、无效配置、重复 ID、写入失败、成员拒绝、冷态读和 Capability 回执。 / Reuse the Rust definition manager and usage model and remove the delete-and-add update path. Use an isolated Core data directory to check restart readback, secret redaction, invalid definitions, duplicate IDs, failed writes, member denial, cold reads, and Capability receipts.
3. 复跑 Web 书签 MCP 端到端测试和 Windows 桌面 NSH 冒烟。固定现役基线为 `0fe5765b0aadf00feddd3a795967a1cb416dd694`，`4cc118298` 提供交互历史。用同一机器、构建模式、测试数据和样本数，分别报告列表与详情的 p50、p95 和倍率，以及每条用户流程的实际 RPC 次数和持久写入次数。代码量用同一计数方法分别列出 MCP 专用 Panel 文件，以及参与变更的 Core 生产文件。拆分出的生产文件计入对应层。共享控件、测试和文档单列，表中附文件清单、命令和样本数。逐项报告实测结果与 100 倍及减半目标的差距。 / Replay the Web MCP bookmark end to end and smoke test native NSH on Windows. Fix the current product baseline at `0fe5765b0aadf00feddd3a795967a1cb416dd694` and use `4cc118298` as the historical interaction reference. Report p50, p95, and speedup separately for list and detail, plus actual RPC and durable write counts per user flow, using the same machine, build mode, fixture, and sample count. Count production lines with the same method for MCP-specific Panel files and, separately, affected Core production files. Count extracted production files in their respective layer. Report shared controls, tests, and documentation separately, and publish file lists, commands, and sample counts. Report measured progress against the 100× speed and 50% code targets for each metric.
4. 对验证发现的问题，优先在状态模型、Core 边界或自动回归用例中消除根因。完成后校对 `FEATURE_LOCATOR.md`、MCP Capability 和桌面 Panel 定位文档，提交到 `restore-nsh-panel-mcp`。 / Close failures at the state model or Core boundary where possible and add repeatable regression coverage. Update `FEATURE_LOCATOR.md`, the MCP Capability reference, and the desktop Panel locator, then commit on `restore-nsh-panel-mcp`.

[Panel tests](../../../interfaces/panel/App.test.tsx) · [Web replay](../../../qa/nsh_s2_shell/tls_query_handoff.cjs) · [Feature locator](../../reference/FEATURE_LOCATOR.md)
