# NSH Panel 记忆设置恢复 / Restore NSH Panel memory settings

## 目标与范围 / Goal and scope

以 Capability 重构前的 `4cc118298a232ae0f442c85806f3aec70f9b0106` 为验收基线，恢复「设置 → 记忆与知识」的八组配置和三组诊断。用户应能进入页面、编辑和保存历史上有效的设置，并从 Gateway 的回执和重新读取结果判断状态。工作范围是设置中的记忆页和其现有入口。历史 Leptos 和 Tauri 实现仅用于查证。

Restore the eight settings groups and three diagnostic panels from the pre-Capability reference. Users can open the page, edit supported settings, save them, and verify the result from the Gateway. The scope is the Memory & Knowledge settings page and its existing entry points. The retired Leptos and Tauri implementation serves as historical evidence.

## 现状与参考 / Current behavior and references

| 来源 / Source | 已核实的行为 / Verified behavior | Aleph 采用方式 / Aleph design |
|---|---|---|
| 旧 Tauri Panel / Historical Tauri Panel | 8 张配置卡、31 个编辑字段、3 个折叠诊断区。桌面双列，手机复用桌面页体并堆叠。 / Eight cards, 31 editable fields, three expandable diagnostic panels. Two-column wide layout and stacked phone layout. | 复用 NSH Settings 的导航、滚动和右栏宽度，恢复卡片顺序、控件语义和中英文。 / Use the NSH Settings navigation, scroll and content width. Restore card order, control semantics, and both languages. |
| 当前 Aleph / Current Aleph | 记忆配置界面暴露 5 个字段，有两个启停入口。诊断用一份结果状态切换三类查询。 / Five editable settings, duplicate activation controls, and one shared result slot for three diagnostic queries. | 保留现有 Gateway 管理 RPC、Capability 启停和受作用域约束的诊断。 / Reuse Gateway admin RPCs, Capability activation and scoped diagnostics. |
| Noop `app/ui/settings.tsx` | 按主题渲染带说明的设置组，标准控件维护选中态和可访问名称。 / Themed settings groups with descriptions and accessible selection controls. | 使用 Aleph 主题 token、共享的设置卡片和 NSH 原语。 / Use Aleph theme tokens, shared settings cards and NSH controls. |
| NSH Gallery `demos/Controls.tsx` 和 [App Stories](https://nsh.dev/apps/) | Gallery 演示受控 Switch 和 Checkbox，App Stories 确认原生和 Web 宿主的交付能力。 / The gallery shows controlled switches and checkboxes. App Stories covers native and Web delivery. | 用真实按键、输入、状态和窄屏布局验证共用 TSX。 / Verify shared TSX through real input, actions, state and narrow layouts. |
| [NSH ADR](../../research/NSH_ADR-001~009.md)、[协议 / Protocol](../../research/NSH_PROTOCOL_V1.md)、[可行性 / Feasibility](../../research/2026-11-28-nsh-panel-wasm-replacement-feasibility.md) | 宿主通过 NSH 树和事件渲染，业务和授权以 Core 为准。 / Hosts render through the NSH tree and events, with Core owning application state and authorization. | 页面仅保留表单草稿和请求状态，复用既有 Panel SDK 和宿主。 / Keep form drafts and request state in the view, using the existing Panel SDK and hosts. |

历史路径 / Historical sources: `interfaces/webchat/src/app.rs` (`SettingsRouter`, `desktop_settings_body`), `interfaces/webchat/src/platform/wide/views/settings/memory.rs`, `interfaces/webchat/src/api/memory_config.rs`, `interfaces/webchat/locales/{en,zh}.json`.

## 方案选择 / Approaches

1. **同一份字段定义服务于呈现、校验和补丁，沿用 Core 契约。** 适合字段数量多、结构类似的配置卡。追查字段时可从控件直接定位 RPC 路径。现有 Gateway 已支持部分更新，可先连通已有能力。 / **Use one field definition for presentation, validation and patch construction, with the existing Core contracts.** This fits the repeated form structure and keeps each control traceable to its RPC field. The existing Gateway already supports partial updates.
2. **逐卡手写状态、验证和提交。** 小规模页面容易阅读，此处会重复映射、默认值和错误处理。 / **Handwrite state, validation and submission per card.** Straightforward for a small page, with repeated mappings, defaults and error handling here.

按用户的「连线优先」原则采用方案 1。八组按历史顺序排列，保留可读的显式字段定义和各组的语义说明。只为此页面需要的类型和场景建模。 / Use approach 1 under the user's reuse-first constraint. Keep the eight historical groups in order, with explicit field definitions and group descriptions. Model the types and interactions this page needs.

## 页面和 Core 契约 / UI and Core contracts

- 基础设置显示实际存储后端 sqlite-vec，并嵌入现有 Capability Memory 启停和状态。`memory.enabled` 由 `capabilities.settings.*` 的修订和回执契约管理。配置状态、运行态和所属能力组阻挡均可见。移除当前第二个启停入口。 / Basic Settings shows sqlite-vec and embeds the existing Memory activation control and state. `capabilities.settings.*` owns the revision and receipt for `memory.enabled`. The page shows configured state, runtime state and group blocking. Remove the duplicate activation control.
- 配置保存覆盖 29 个历史且仍受 Core 支持的非启停字段，按压缩、检索管线、显著性、事实衰减、梦境、会话反思和精选预算归组。`access_boost` 在 `c34144bef7` 移除，原功能由召回强化覆盖，界面只恢复现行 `retrieval_scoring` 中的强化开关和权重。`vector_db` 已收敛为固定后端，只读显示。 / The form saves the other 29 supported historical fields under Compression, Retrieval Pipeline, Salience, Fact Decay, Dreaming, Reflection and Curated Envelope. Recall reinforcement now covers the former `access_boost` behavior. Show its current switch and weight under Salience. Present the fixed vector backend as read-only information.
- 设置页进入时读取 `memory_config.get`，采用服务端返回值。编辑草稿支持临时空值，保存前检查已改动值的格式、有限数值、Rust 数字范围和时钟格式。保留 Core 已支持的零值语义和由旧版本保存的合法值。无有效变更时避免写入，发送由修改字段组成的嵌套补丁，保留未编辑字段。使用 `memory_config.update` 和重新读取验证提交，权限拒绝、读取或保存失败均应可见。保存失败保留草稿，连接失效后丢弃迟到的结果。 / Load `memory_config.get` on entry and use server-provided values. Allow incomplete drafts while typing. Validate affected values for syntax, finite numbers, Rust ranges, and clock format. Keep supported zero values and valid existing configurations. Skip empty writes and send a nested patch containing changed fields. Verify `memory_config.update` through a readback. Show authorization, read and write errors, preserve the draft on save failure, and ignore retired connections' responses.
- `policies.memory.compression` 的投影和写入留在现有 `ConfigPatcher`。持久设置与即时生效分别表达，保守采用现行重启提示，Capability 启停继续由 Core 即时协调。权限检查和持久化以 Gateway 为准。 / Keep compression projection and writes in the existing patcher. Show persistence separately from runtime application and retain the restart guidance. Core coordinates the activation control and enforces permission and persistence.
- `memory_config.update` 沿用 Core 按字段最后一次写入生效的契约。首读完成后才启用编辑和保存，同一时刻只允许一次保存。空闲且没有草稿时可由 `config.changed` 触发读取。有草稿时保留编辑值，下一次读回采用服务端未编辑字段。保存回执后的读回按 Core 数值精度比较已提交字段，相符时才确认保存。差异时显示服务端已变化和重试入口，读回失败时允许先重试读取，均保留草稿。页面销毁或 SDK 失效后丢弃旧请求结果。独立诊断请求按各自最近请求应用结果。 / Keep Core's last-write-wins contract for each patched field. Enable editing and saving after the initial read and serialize saves. Refresh on `config.changed` while idle and clean. Keep drafts intact and adopt untouched server values on the next readback. Confirm the save only if readback matches the submitted values at Core precision. Show a concurrent change when the values differ, or allow a readback retry when verification fails. Both cases preserve the draft. Discard replies after disposal or SDK invalidation, and apply only the latest response for each diagnostic.
- 配置读取和写入为管理员操作。`method_admin.rs` 通过 `memory_config.` 前缀授权，`method_census.rs` 对 `get`、`summary` 和 `update` 均记录管理员分类。Capability 的设置按 operator 契约授权。使用管理员和真实 member 验证两类设置入口和 Gateway 拒绝路径。member 配置读拒绝时显示限权反馈，仍可打开当前调用者可见的诊断。未认证连接沿用宿主连接流程。 / The `memory_config.` admin prefix and method census cover `get`, `summary`, and `update`. Capability settings follow their operator contract. Exercise the allowed and refused paths with an administrator and an authenticated member. A member whose config read is refused sees the permission feedback and can still open diagnostics in the current caller's scope. Unauthenticated connections follow the host connection flow.
- 检索和纠正请求默认不传 `agent_id`，由 Core 读取默认 agent 的可见分区集合。检索显示查询、结果内容和得分，以及排名阶段的耗时及输入输出数。纠正显示状态、级别、时间、建议规则及结果计数，默认包含已蒸馏记录，切换时刷新。梦境按精确 corpus 查询，默认从 Core 的 `main` 开始。始终显示服务端返回的可见 corpus 选项。`main` 没有 synthesis 或 runs，且目录中另有 `runs > 0` 的可见 corpus 时，选中第一项并重查一次，此后保留用户选择。全局 daily 独立标注，synthesis 和 runs 明示所属 corpus。显示守护状态和调度门控、综合与运行统计、错误、evolution 和 decision。旧运行缺少可选字段时仍可展开。 / Retrieval and Corrections omit `agent_id` by default and let Core resolve visible partitions for the default agent. Present the query, result content and scores, and each retrieval stage's duration and input/output counts. Show correction status, severity, timestamp, rule and counts, with distilled entries included by default and refreshed on toggle. Dreaming starts with Core's default `main` and uses exact corpora. Always present the authorized corpus choices. If `main` has neither synthesis nor runs and the catalogue has another visible corpus with `runs > 0`, select the first such corpus and fetch once. Preserve explicit selections thereafter. Label daily insights as global and synthesis and runs with their corpus. Show daemon scheduling gates, synthesis and run metrics, errors, evolution, and decisions. Older rows with missing optional fields remain expandable.
- 三个诊断区各自有折叠与请求状态。第一次展开梦境和纠正面板时加载默认结果，检索调试等待有效查询。复用 `memory.retrieve_with_trace`、`dreaming.list_insights`、`memory.list_corrections`。 / Keep three independent disclosures and request states. Fetch Dreaming and Corrections on first expansion. Retrieval waits for a valid query. Reuse the three existing diagnostic RPCs.
- NSH Settings 沿用共享主题和字体、桌面侧栏和窄屏返回行为。使用带无障碍标签的 NSH 输入、选择和按钮。按右侧内容的可用宽度及字体缩放调整单双列，正文在现有 Settings 容器内滚动。复用 `Settings.tsx` 的 `chinese` 访问器切换中文和英文。 / Use the existing Settings theme, typography, desktop sidebar and narrow navigation. Use accessible NSH controls, switch between one and two columns based on content width and font scale, and keep the existing Settings scroll container. Use the `chinese` accessor in `Settings.tsx` for English and Chinese.

## 字段清单 / Field inventory

| 配置组 / Group | 历史与现行路径 / Historical and current path | 控件及新输入的范围 / Control and accepted new values | Core 默认 / Default |
|---|---|---|---|
| 基础 / Basic | `memory.enabled` | Capability 复选框 / Checkbox | `true` |
| 基础 / Basic | sqlite-vec | 固定后端 / Read-only backend | sqlite-vec |
| 压缩 / Compression | `compression.turn_threshold` | 整数 / Integer `u32` | `20` |
| 压缩 / Compression | `compression.background_interval_seconds` | 整数秒 / Integer seconds `u32` | `3600` |
| 检索管线 / Retrieval Pipeline | `rrf_k` | 整数 / Integer `u32` | `60` |
| 检索管线 / Retrieval Pipeline | `bm25_bonus_weight` | 小数 / Fraction `[0,1]` | `0.15` |
| 显著性 / Salience | `retrieval_scoring.recency_enabled` | 复选框 / Checkbox | `true` |
| 显著性 / Salience | `retrieval_scoring.recency_half_life_days` | 有限 `f32` 天 / Finite `f32` days | `90` |
| 显著性 / Salience | `retrieval_scoring.recency_weight` | 小数 / Fraction `[0,1]` | `0.3` |
| 显著性 / Salience | `retrieval_scoring.reinforcement_enabled` | 复选框 / Checkbox | `true` |
| 显著性 / Salience | `retrieval_scoring.reinforcement_weight` | 小数 / Fraction `[0,1]` | `0.3` |
| 显著性 / Salience | `retrieval_scoring.mmr_enabled` | 复选框 / Checkbox | `false` |
| 显著性 / Salience | `retrieval_scoring.mmr_lambda` | 小数 / Fraction `[0,1]` | `0.7` |
| 事实衰减 / Fact Decay | `memory_decay.half_life_days` | 有限 `f32` 天 / Finite `f32` days | `90` |
| 事实衰减 / Fact Decay | `memory_decay.min_strength` | 小数 / Fraction `[0,1]` | `0.1` |
| 事实衰减 / Fact Decay | `memory_decay.protected_types` | 逗号分隔文本 / Comma-separated text → `Vec<String>` | `["personal"]` |
| 梦境 / Dreaming | `dreaming.enabled` | 复选框 / Checkbox | `true` |
| 梦境 / Dreaming | `dreaming.window_start_local` | 当地时间 / Local time `HH:MM` | `02:00` |
| 梦境 / Dreaming | `dreaming.window_end_local` | 当地时间 / Local time `HH:MM` | `05:00` |
| 梦境 / Dreaming | `dreaming.max_duration_seconds` | 整数秒 / Integer seconds `u32` | `600` |
| 反思 / Reflection | `reflection.enabled` | 复选框 / Checkbox | `false` |
| 反思 / Reflection | `reflection.min_turns` | 整数 / Integer `u32` | `5` |
| 反思 / Reflection | `reflection.min_user_chars` | 整数 / Integer `u32` | `200` |
| 反思 / Reflection | `reflection.cooldown_minutes` | 整数分钟 / Integer minutes `u32` | `30` |
| 反思 / Reflection | `reflection.open_loop_tracking` | 复选框 / Checkbox | `true` |
| 反思 / Reflection | `reflection.open_loop_inject_prompt` | 复选框 / Checkbox | `true` |
| 反思 / Reflection | `curated.open_loops_max_age_days` | 整数天 / Integer days `u32` | `14` |
| 反思 / Reflection | `curated.open_loops_char_limit` | 整数 / Safe nonnegative JS integer → `usize` | `2000` |
| 精选上下文预算 / Curated Envelope | `curated.memory_char_limit` | 整数 / Safe nonnegative JS integer → `usize` | `2200` |
| 精选上下文预算 / Curated Envelope | `curated.user_char_limit` | 整数 / Safe nonnegative JS integer → `usize` | `1375` |
| 精选上下文预算 / Curated Envelope | `curated.legacy_warn_threshold` | 小数 / Fraction `[0,1]` | `0.95` |

历史的 31 个可编辑字段减去 `memory_decay.access_boost`，等于现在的 30。召回强化的两个字段已计在历史 31 项中，固定后端在历史页也是只读信息。常规字段路径相对于 `memory_config.get` 的对象。默认值来自 Core，控件从服务器值初始化。有限 `f32` 输入还要检查转换后是否溢出，权重的新输入采用历史控件的 `[0,1]` 约束。整数允许现有零值，合法旧值可显示并保持原样。类型、授权和持久化继续由 Core 执行，Panel 的表单约束只校验有变化的字段。启停显示 Capability 回执，其余字段按需重启以加载已保存的值。

The historical 31 editable fields include both recall reinforcement controls. Removing `memory_decay.access_boost` leaves 30. The backend was also read-only on the historical page. Regular paths are relative to the `memory_config.get` object. Defaults come from Core and controls initialize from the returned configuration. Reject overflow after conversion to `f32`, and apply the historical `[0,1]` control limits to newly edited weights. Preserve existing zero and legacy values. Core enforces types, permissions and persistence. Form validation applies to changed fields. Activation shows its Capability receipt and the remaining fields retain restart guidance.

## 验收与提交 / Verification and commit

现行基点 `ad8d186a28` 的隔离 Gateway 实测确认四组字段局部更新、非法类型原子拒绝和重启全量读回。31 次 `memory_config.get` 的往返中位数 0.22 ms，p95 0.83 ms，一次四组字段写入 10.22 ms。Panel NSH 基线 291/291 通过，类型检查通过，Web 宿主基线 51/51 通过。已刷新 Panel 范围的 graphify 图谱，包含 1,943 个节点和 5,092 条边。

The isolated Gateway built from `ad8d186a28` passed a four-group partial update, atomic refusal of an invalid type, and whole-configuration readback after a restart. Across 31 `memory_config.get` calls, round-trip latency was 0.22 ms at the median and 0.83 ms at p95. One four-group update took 10.22 ms. The baseline passed 291/291 NSH Panel tests, the Panel type check, and 51/51 Web host tests. The refreshed Panel graphify graph contains 1,943 nodes and 5,092 edges.

1. 历史清单逐项比对。对照 8 组、30 个现行可编辑字段和 3 个诊断区。 / Verify eight groups, 30 supported controls and three diagnostics against the historical list.
2. 运行 Panel NSH 测试、类型检查和 Web 宿主测试。覆盖持久配置与运行态、空补丁、单字段提交、浮点回读、非法输入、拒绝、乱序响应和重复提交。 / Run Panel NSH tests, type checks and Web host tests. Cover state, no-op and one-field saves, float readback, invalid values, authorization, out-of-order replies and repeated saves.
3. 在隔离 Gateway 实测管理员局部写入和重启回读，验证 member 配置与诊断权限。诊断使用可见的合成事实、daily 与 corpus 独有的 synthesis/run、以及 pending/distilled 纠正记录。优先复用 Gateway handler 中的内存后端测试夹具和连接测试的 member 认证准备，分层记录真实连接、非空响应和 Panel 渲染的证据。验证一个有数据的个人 corpus 与不可见的第二个 corpus，并从真实响应记录 Panel 所需字段。 / Exercise an administrator's partial save and restart readback and a member's permissions against an isolated Gateway. Use synthetic visible facts, daily insights and corpus-specific synthesis and runs, and pending/distilled corrections. Reuse the Gateway handler fixtures and member authentication setup in connection tests, recording evidence at the live connection, nonempty response, and Panel render layers. Exercise a populated personal corpus and a foreign corpus, and capture the fields used by the Panel from actual responses.
4. 原生与 Web 分别检查宽窄和核心保存、诊断操作。在两种宿主组合覆盖深浅、中英文和增大字号，记录配置组合和实际结果。 / Exercise wide and narrow layouts, save and diagnostics on native and Web. Cover light/dark, Chinese/English and increased text size across the host matrix, recording the combinations and results.
5. 对比字段、调用、代码和耗时，对历史 UI 与当前 NSH 基线分别标明测量范围。校订 `FEATURE_LOCATOR.md`、`MEMORY_SYSTEM.md` 中的现行路径及旧配置说明，在 `fix/nsh-memory-settings` 提交。 / Compare coverage, RPC counts, lines and timings with explicit baselines. Correct the current paths and obsolete configuration notes in the reference docs, then commit on `fix/nsh-memory-settings`.
