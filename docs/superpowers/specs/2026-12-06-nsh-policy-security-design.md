# NSH「策略」和「安全」设置恢复设计 / NSH Policies and Security settings restoration

- 历史基线 / Historical baseline `4cc118298a232ae0f442c85806f3aec70f9b0106`
- 现役比较基线 / Current comparison baseline `4c86ef2a58`
- 工作分支 / Work branch `feat/nsh-policy-security` in `.worktrees/nsh-policy-security`

## 目标与边界 / Goals and boundaries

恢复历史设置中能够帮助用户理解、编辑和验证策略及安全状态的功能。当前 NSH「策略」已有预设、授权和单工具权限，但缺少预设解释、组操作和草稿重置。「安全」已有 RPC 和凭据管理，多个复杂设置仍要求手写 JSON，内置 PII 需要离开页面编辑。两个页面应通过现役共享 Panel 在桌面和 Web 上提供同一套交互。

Restore the controls that let people understand, edit, and verify policy and security state. NSH Policies already supports presets, grants, and per-tool permissions. It needs preset explanations, group controls, and draft reset. Security already exposes its RPCs and credential flow. Several editors still require hand-written JSON, and built-in PII requires navigating away. Both areas should work through the shared NSH Panel on desktop and Web.

覆盖范围是两个设置页、它们所依赖的 Core 契约和验证。聊天审批卡片、全局设置导航改版、旧前端运行时和新的策略引擎均在范围之外。Rust Core 管理权限、配置持久化、验证和运行时应用。Panel 负责交互草稿、请求、显示及本地配对二维码。现役 Capability、管理员权限、成员可见性、设备归属和网络信任约束继续生效。

Scope covers the two settings areas, the Core contracts they depend on, and verification. Chat approval cards, a global settings navigation redesign, the legacy frontend runtime, and a new policy engine are outside scope. Rust Core owns authorization, validation, persistence, and runtime application. Panel owns draft interactions, requests, presentation, and local QR rendering. Existing Capability, admin, member-visibility, device-ownership, and network trust constraints apply.

## 历史差距与恢复路径 / Feature inventory and restoration path

历史文件均从指定提交的 `interfaces/webchat/src/platform/wide/views/settings/` 读取。现役以 `interfaces/panel/shell/Settings.tsx` 打开的页面为准。

Historical files refer to `interfaces/webchat/src/platform/wide/views/settings/` from the pinned baseline. The current comparison uses the pages opened by `interfaces/panel/shell/Settings.tsx`.

| 历史功能 / Historical feature | 现役入口和差距 / Current entry and gap | 验收行为 / Expected behavior |
| --- | --- | --- |
| 执行档位和用途模式 / Execution tier and usage mode (`policies.rs`) | `GatewayPolicies.tsx` 展示 ID，已有 Full 确认与目录 RPC / Shows IDs and already uses catalog RPC and Full confirmation | 显示选中状态、名称和影响说明，保持 Full 的确认 / Show selection, labels, and consequences with confirmation for Full |
| 常驻授权 / Standing grants (`grants.rs`) | `GatewayPolicies.tsx` 已有列表、范围及撤销回读 / Already lists scoped grants and reads back after revocation | 显示范围及可识别的命令，保留会话撤销范围、成功回读及失败重试 / Show scope and recognizable commands, with scoped revocation, readback, and retry |
| 高级工具权限 / Advanced tool permissions (`policies.rs`) | 已有默认值、逐工具继承和覆盖，缺少分组批量操作、草稿保存状态及重置 / Has default, inherit, and individual overrides. Missing group actions and draft controls | 按目录分组，显示继承后的有效权限，可逐项编辑或批量允许、拒绝、恢复继承 / Group tools, show effective permissions, and allow, deny, or restore inheritance individually or by group |
| 网关凭据与配对 / Gateway credentials and pairing (`security/gateway_token.rs`) | `GatewayCredentials.tsx` 已有显示、隐藏、复制、轮换、设备撤销、限时票据和链接，缺少二维码 / Has reveal, hide, copy, rotation, device revocation, scoped tickets, and URLs. Missing QR | 从 Core 提供的可复制链接在本地渲染对应二维码，标明有效期，保留手工配对入口 / Render a QR locally from the same copyable Core-provided link and show expiry with manual pairing available |
| 网络访问及出站 / Network and outbound access (`security/gateway.rs`, `security/outbound.rs`) | `GatewaySecurity.tsx` 已有作用域、开关、重定向和主机范围 / Already shows scope, toggles, redirects, and host lists | 以现役 Core 网络规则、主机列表格式和重启反馈为准 / Use current Core network rules, host list format, and restart feedback |
| Shell 安全 / Shell security (`security/shell.rs`) | JSON 编辑 / JSON editor | 自定义开关、分别编辑阻止及危险命令的表达式与原因 / Toggle custom patterns and edit blocked and dangerous patterns with individual reasons |
| 密钥保护 / Secrets protection (`security/secrets.rs`) | JSON 编辑 / JSON editor | 保护开关、虚拟密钥别名与密钥引用、泄露匹配及提示 / Toggle protection and edit virtual key aliases, secret references, and leak matching with hints |
| 沙箱限速 / Sandbox rate limiting (`security/sandbox.rs`) | JSON 编辑 / JSON editor | 启用、突发、每分钟上限、时间窗口及读、写、危险、管理分类 / Enable and configure burst, per-minute ceiling, time window, and read, write, dangerous, and admin categories |
| 自定义与内置 PII / Custom and built-in PII (`security/pii_rules.rs`, `security/pii_section.rs`) | 自定义规则为 JSON，内置开关位于 Search / Custom rules are JSON. Built-in toggles are in Search | 编辑名称、表达式、替换符、严重度及处理动作，并在同页编辑总开关和四类内置检测 / Edit name, expression, placeholder, severity, and action. Change the master switch and four built-in detectors on the same page |

[设置路由和文档 / Subsystem routing](../../reference/SUBSYSTEM_ROUTING.md) · [架构红线 / Architecture redlines](../../reference/REDLINES.md) · [NSH ADR](../../research/NSH_ADR-001~009.md) · [NSH 协议 / Protocol](../../research/NSH_PROTOCOL_V1.md) · [NSH 可行性研究 / Feasibility study](../../research/2026-11-28-nsh-panel-wasm-replacement-feasibility.md)

## 方案选择 / Approach

采用已选定的「安全」一次提交。Panel 用一个保存按钮提交安全配置及内置 PII 草稿，Core 把变更写入同一 TOML 事务。凭据轮换、创建配对票据及撤销设备仍是各自的即时操作。备选方案使用两个既有 RPC 和两个保存按钮，服务端改动较少，用户要分别提交两次，存在两个独立的成功或失败结果。

Use the selected single-save flow for Security. One Panel save submits both the security and built-in PII drafts. Core writes them in one TOML transaction. Credential rotation, ticket creation, and device revocation remain immediate operations. The alternative uses two existing RPCs and save buttons, with a smaller server change and separate submission outcomes for users to resolve.

复用 `SettingsGroup`、`SettingsRow`、`SettingsChoices`、`SettingsSelect` 和现役布局。宽屏使用左侧导航与右侧详情，紧凑布局通过已存在的返回交互进出详情。noop 的设置分组可参考 `app/ui/settings.tsx`。NSH Gallery 的 `SplitViewDemo.tsx`、`Form.tsx` 和 `System.tsx` 分别提供紧凑导航、编辑反馈和危险操作确认范例。保留现有可访问的控件标签，并验证长表单、滚动和窄屏。

Reuse the shared SettingsGroup, SettingsRow, SettingsChoices, SettingsSelect, and current page layout. Wide screens display navigation beside detail. Compact screens use the existing back interaction. The reference patterns are noop's `app/ui/settings.tsx` and the NSH Gallery's SplitViewDemo, Form, and System demos for compact navigation, editing feedback, and confirmation. Preserve accessible labels and check long forms, scrolling, and narrow screens.

[NSH 应用 / Apps](https://nsh.dev/apps/) · [NSH Gallery](https://nsh.dev/gallery/)

## 策略页契约 / Policies contract

- `config.get_tool_permissions` 和 `config.update_tool_permissions` 继续承载执行档位、用途模式、默认权限及覆盖。`agents.tools_schema` 提供工具目录，`exec.grants.list` 和 `exec.grant.revoke` 负责常驻授权。档位和模式沿用现役即时提交。覆盖区单独保存草稿，重置回最近一次已读取或确认写入的值。已有覆盖即使等于当前默认值，也保持显式，直至用户选择继承。组操作仅影响该目录组的工具，目录暂时缺失的已保存覆盖有原样往返。非管理员看到 Core 返回的预设及其权限内的授权，不发送全局权限写请求。会话授权撤销保留 `session_key`。
- 目录项可配适配显示名与解释，选择与权限写入仍使用 Core 提供的 ID。未知目录项按 Core 值显示，目录加载失败或没有相应数据时给出明确反馈。保存失败保留草稿。撤销失败保留当前授权列表，成功后从 Core 回读。对含确认的操作继续使用现役确认边界及幂等键。

- Keep `config.get_tool_permissions` and `config.update_tool_permissions` for execution tier, usage mode, default permission, and overrides. Use `agents.tools_schema` for the tool catalog and the existing grant RPCs for standing grants. Tier and mode keep their immediate writes. Advanced edits save as a draft and reset to the last loaded or acknowledged snapshot. Preserve explicit overrides, including those equal to the current default, until the user chooses inheritance. Group actions affect only tools in that catalog group. Overrides missing from the catalog round-trip. Members see the presets and grants supplied under Core policy and do not submit global permission writes. Session revocation retains `session_key`.
- Show catalog labels and descriptions where available. Use Core IDs for selection and writes and display unknown choices using Core values. Surface catalog failures and missing data. Keep drafts on write failure. Failed revocation leaves the list available. Success reloads it from Core. Use the existing confirmation and idempotency boundaries for actions that need them.

## 安全页契约 / Security contract

- 保留 `security_config.get/update` 的方法名、管理员授权和现有响应字段。读取从 `ConfigPatcher::config_path()` 的一次快照建立响应。提交在同一路径的规范锁内读取当前 TOML，合并所拥有的安全键，验证最终配置，计算现役重启边界，一次原子替换后再报告成功。已存在但不能读取或解析的配置按错误处理。保持其他模块、未知字段与现役兼容读取，例如 SSRF 的旧节回退。省略新增内置 PII 数据的旧请求只更新原有字段。新 Panel 依据读取快照构造已修改的内置 PII 叶子，并带上可选的安全快照前置条件用于拒绝覆盖已变化的安全配置。冲突保留可检查的草稿并提供重新读取。现有客户端保留原有提交形式。
- 内置 PII 参数通过五个布尔开关表示总开关以及 `email`、`phone`、`id_card`、`bank_card`。禁用单项写入 `Off`，从 `Off` 启用和已启用的转换与 Search 使用同一语义并保留现有 `Warn` 或 `Block`。自定义 PII 仍在 `[privacy]` 并由现役运行时热加载。Search 继续使用其现有接口，写入只触及它拥有的隐私叶子，避免覆盖同一文档中的自定义规则或无关隐私设置。验证必须覆盖实际磁盘及重新读取状态。
- 输入保留清晰的草稿形式，数值未完成、列表尚未填写和有错的正则表达式均有明确反馈。Core 使用运行时相同的受限正则引擎验证。请求失败保留草稿。成功后回读应用的值，若回读失败则明确区分「保存已成功，刷新失败」。绑定地址、出站、Shell、密钥及限速遵循 Core 的重启边界，PII 单独保存时验证无需重启。
- 凭据、设备与配对经现役 Gateway RPC。二维码只在当前面板本地编码 Core 给出的原样链接，和复制操作指向同一个 URL。多链接可选择，默认使用 Core 返回的首个可用链接。配对材料不得进入额外请求、日志、持久化或验收附件。隐藏、过期、轮换及断线时撤下对应材料。二维码渲染失败仍保留有效链接和配对码。保留轮换、撤销和现役危险配置变更的明确确认。

- Keep the `security_config.get/update` method names, admin authorization, and current response fields. GET uses one document snapshot from `ConfigPatcher::config_path()`. UPDATE reads the same path under the canonical lock, merges owned keys, validates the result, computes the current restart boundary, and atomically replaces the document before reporting success. An existing unreadable or unparseable file is an error. Preserve unrelated and unknown fields and compatibility reads such as the legacy SSRF fallback. Old requests without built-in PII continue to update their original fields. The new Panel submits edited built-in PII leaves and an optional security snapshot precondition so Core can reject overwriting changes made since the load. Conflicts leave the draft available and provide a reload. Existing clients retain their request form.
- Represent built-in PII with the master switch and four boolean toggles for `email`, `phone`, `id_card`, and `bank_card`. Disabling a rule writes `Off`. Enabling it uses the same transition as Search and preserves existing `Warn` or `Block` where applicable. Custom PII stays in `[privacy]` and uses the existing runtime hot reload. Keep the Search interface and narrow its persistence to owned privacy leaves so it cannot overwrite custom rules or unrelated privacy settings. Verify storage and readback.
- Keep editable drafts and surface incomplete numbers and list rows, invalid regexes, and save errors. Core verifies regexes with the same bounded engine as runtime. Failed writes preserve drafts. Read back successful writes and distinguish a refresh failure after a committed save. Bind address, egress, shell, secrets, and rate limits use Core restart semantics. Verify that a PII-only change takes effect without restart.
- Credentials, devices, and pairing use the current Gateway RPCs. Encode the exact Core-provided URL locally and display the QR for the same URL offered by the copy action. Multiple URLs are selectable, with the first usable URL from Core as the default. Keep pairing material out of additional requests, logs, persistence, and verification attachments. Hide the corresponding material when hidden, expired, rotated, or disconnected. Valid links and codes remain available if QR rendering fails. Retain explicit confirmation for rotation, revocation, and the currently confirmed risky settings changes.

实现者在现役架构内选择细粒度组件、稳定行标识、二维码本地编码实现及归一化快照表示。开发取舍是保留显式权限覆盖、沿用现役可见性、按原 URL 生成二维码，以及对并发安全配置编辑提供冲突反馈。删除被表单替代的 JSON 交互与被同一事务取代的分段写入；避免为两页引入并行布局、配置或授权路径。

The builder selects component boundaries, stable row identities, a local QR encoder, and a normalized snapshot representation within the current architecture. Design calls preserve explicit overrides, current visibility, the original pairing URL, and conflict feedback for concurrent security edits. Remove the replaced JSON editors and separate config writes. Reuse the shared layout, configuration, and authorization paths.

## 验收与证据 / Acceptance and evidence

| 层级 / Layer | 交付证据 / Required evidence |
| --- | --- |
| Core 和兼容性 / Core and compatibility | 管理员与成员权限、仅 PII 热应用、重启边界、历史配置兼容、单路径与单次原子替换、无效输入及冲突无部分写入、Search 更新保留自定义规则。 / Admin and member authorization, PII-only hot application, restart behavior, older configs, one path and one atomic replacement, no partial writes on validation failures and conflicts, and Search preserving custom rules. |
| 共享 Panel / Shared Panel | 现役 `just panel-tsx-test` 与新增的定向回归。覆盖预设和 Full 确认、授权撤销、分组编辑、重置、完整安全表单、提交错误、成功后回读及二维码对应的 URL。 / Run the current `just panel-tsx-test` and targeted regressions. Cover presets and Full confirmation, grant revocation, group edits, reset, the security form, submission error, readback, and the URL represented by the QR. |
| 真实入口 / Running entry points | 使用隔离的真实 Core，从 Windows 桌面 NSH 与 Web 打开两页并完成有代表性的读写、恢复和刷新。用宽窄尺寸验证同一面板；记录环境、失败及可复跑命令，隐去凭据。 / Use an isolated real Core with Windows NSH and Web to run representative read, write, recovery, and refresh checks. Exercise wide and narrow layouts. Record the environment, failures, and reproducible commands with credentials redacted. |
| 变化量 / Measured changes | 对同环境、同任务记录总交互数、配置写入次数和可稳定测量的端到端时延。给出基线、样本量、统计口径与两版本数据。功能手工完成的步骤与自动化请求计数分别说明。对无法比较的缺失功能标明缺少基线。 / Compare total interactions, config writes, and measurable end-to-end latency for equivalent tasks in the same environment. Include the baselines, sample counts, statistics, and both revisions. State the distinction between manual interaction counts and automatic requests. Mark features with no comparable baseline. |
| 文档与交付 / Docs and delivery | 更新 `docs/reference/FEATURE_LOCATOR.md` 及相关的接口或配置定位，留下双语验证记录和结构化差距对照，复核后提交隔离分支。 / Update `docs/reference/FEATURE_LOCATOR.md` and relevant RPC or config references, retain bilingual verification and the feature comparison, then review and commit on the isolated branch. |

现役基线的 `nsh test interfaces/panel` 为 332 项中 331 通过、1 失败。失败项为 `General ignores a delayed startup language from a replaced connection`，正式验证需要复跑该项并对照基线。`just panel-tsx-test` 因首步失败未执行后续检查。

The current `nsh test interfaces/panel` baseline has 331 passes and one failure out of 332 tests. Rerun `General ignores a delayed startup language from a replaced connection` during verification and compare it with baseline. `just panel-tsx-test` stopped before its later checks.

图示与界面参考来自已刷新图谱索引及原始源码核对。覆盖回归时，优先将容易重复的配置错误放进事务结构、类型或可执行测试。将性能目标作为需要实测的假设。提交前核对测试证据、路径与本次检出一致。

Layout and UI references were located in refreshed graph indexes and confirmed in source. Prefer transaction structure, types, or executable tests for recurring configuration errors. Treat performance goals as hypotheses requiring measurements. Before committing, verify the evidence and references against the current checkout.
