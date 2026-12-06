# NSH Panel「内置命令」与「能力组」设置页重做设计 / Built-in commands and capability groups settings redesign

状态 / Status: 已批准（2026-12-06，对话内确认） / Approved in conversation.

范围 / Scope: 只重做「内置命令」(`commands`) 与「能力组」(`capability-groups`) 两页的界面与连线。
Redo only the UI and wiring of the two settings pages. 其他设置页、Tab 侧栏与 Capability 契约不做全面审计。

基准 / Baseline: `4cc118298` 的 Tauri Panel 设计语言（页面框架、分组标题、行控件、空态与错误块）。
Tauri 时代没有这两页，`4cc118298` 只提供设计语言。 / The baseline supplies design language only.

实现基线 / Implementation baseline: `41a93bd59`（两页由 `d8f664e2e` 落地）。

## 目标 / Goal

- 两页从「平铺复选框列表」升级为与 `4cc118298` 设计语言一致的设置页：页面描述、搜索、分组、计数、状态徽标、锁定原因、空态与错误块。
  Upgrade both pages from flat checkbox lists to pages that follow the baseline design language.
- 保留 Capability 重构的全部契约与行为：方法名、写入参数、revision 冲突语义、回执 outcome、`config.changed` 订阅。
  Preserve every Capability contract and behavior.
- 两页共用同一套设置行词汇，不再各自拼装控件。
  Both pages share one settings row vocabulary instead of ad-hoc controls.
- 量化结论全部来自实测：页面投影耗时、bundle 字节、源码行数、真实 Gateway RPC 往返。
  Every quantitative claim comes from a measurement.

## 现状 / Current state

| 项 / Item | 实测 / Measured |
|---|---|
| 页面组件 / Page component | `interfaces/panel/shell/CapabilityActivation.tsx`，123 行，平铺 `Checkbox` + 两行 `Text` |
| 行文案 / Row text | `origin`、aliases、`runtime_state`、`observed`、`blocked_reason` 用 `" · "` 拼接 / joined with `" · "` |
| 标题 / Title | 硬编码英文，与页面标题重复；未传 `chinese`，中文界面显示英文 / hardcoded English, duplicates the page heading |
| 缺失 / Missing | 搜索、分类分组、计数、空态、unsupported 态、锁定原因、成员明细 / search, grouping, counts, empty and unsupported states, lock reason, member detail |
| 共享行 / Shared row | `SettingsControls.tsx` 只有 `SettingsButton` 与 `SettingsInput` / only two controls exist |
| Core 投影 / Core projection | builtin 行丢弃 `description`、`param_hint`、命名空间；group 行丢弃已算好的 `GroupView.members` / both projections drop data Core already has |

## 设计 / Design

### Core 与协议 / Core and wire

只加可选字段，不加方法、不改写入参数。`SetCapabilitySetting` 保持 `deny_unknown_fields`。
Add optional fields only. No new methods, no change to the write parameters.

`shared/protocol/src/capability_settings.rs` 的 `CapabilitySetting` 增加四个字段，全部 `serde(default, skip_serializing_if = ...)`，旧客户端不受影响：

```rust
#[serde(default, skip_serializing_if = "Option::is_none")]
pub description: Option<String>,
#[serde(default, skip_serializing_if = "Option::is_none")]
pub param_hint: Option<String>,
#[serde(default, skip_serializing_if = "Option::is_none")]
pub group: Option<String>,
#[serde(default, skip_serializing_if = "Vec::is_empty")]
pub members: Vec<CapabilityGroupMember>,

pub struct CapabilityGroupMember {
    pub id: String,               // "terminal" | "memory"
    pub native_enabled: bool,
    pub effective_enabled: bool,
    pub provider: String,         // 观测提供方标签 / observed provider tag: terminal | memory | unavailable
    pub status: Option<String>,   // 提供方状态，unavailable 时缺省 / provider state, absent when unavailable
    pub outcome: Option<String>,  // pending | applied | failed
    pub error: Option<String>,    // outcome == failed 时的错误 / failure message
}
```

- builtin 行由 `builtin_setting(config, tool)` 填充 `description = tool.description`、`param_hint = tool.param_hint`、`group = tool_namespace(&tool.name)`。
  Builtin rows fill description, param hint and namespace from the `UnifiedTool` the projection already receives.
- 命名空间规则抽到新模块 `src/tool_metadata/namespace.rs`，导出 `TOOL_NAMESPACES` 与 `tool_namespace(name: &str) -> Option<&'static str>`；`src/gateway/handlers/commands.rs` 的 `build_command_tree` 改为调用它，消除两份规则。
  The namespace rule moves into one shared module; the command tree calls it.
- group 行由 `GroupView::capability_setting()` 填充 `members`，直接复用已计算好的 `MemberView`；`ObservedState` 与 `MemberOutcome` 按现有 serde 标签展平为字符串。
  Group rows project the already-computed `MemberView` list.
- `ProviderState`（`src/capability/provider.rs`）与 `MemoryState`（`src/memory/runtime/state.rs`）各加 `as_str()`，返回与现有 serde `snake_case` 一致的字符串；不改序列化属性。
  Both state enums gain an `as_str()` matching their existing snake_case serde output.
- 8 处 `CapabilitySetting { .. }` 构造点同步补字段：7 处在 `src/capability/settings.rs`，1 处在 `src/capability/group.rs`。
  All eight construction sites are updated.

### 共享设置词汇 / Shared settings vocabulary

新文件 `interfaces/panel/shell/SettingsRows.tsx`，只用 nsh-base 已有组件与 `panelLook.tsx` 的常量：

- `SettingsSection`：`SettingsSectionTitle`（标题 + 右侧计数）+ 卡片容器（`PANEL_CARD`）。
- `SettingsRow`：标题行 + 副标题/描述 + 右侧控件；行内支持徽标与锁定原因。
- `SettingsBadge`：状态徽标（`View` + 类，无 nsh badge 组件）。
- `SettingsEmptyState`、`SettingsErrorNotice`、`SettingsPageIntro`（页面描述行）。
- 密度、圆角、颜色全部走 `panelLook.tsx` 与 `DENSITY_CLASSES`，不引入新 token。

### 内置命令页 / Built-in commands page

新文件 `interfaces/panel/shell/BuiltinCommandsSettings.tsx`，替换 `Settings.tsx:219` 的 `CapabilityActivation kinds={["builtin"]}`。

- 页面描述 + 汇总「共 N 条 · M 条已禁用」。
- 搜索框：匹配名称、别名、描述、id（与 `SettingsSidebar` 同款 `Input` + `PANEL_FIELD`）。
- 按 `group` 分组（命名空间），`None` 归入「其他」；组标题带计数。
- 行：名称 + 别名徽标、描述、`param_hint`、状态徽标、`Switch`（非 `editable` 时禁用并显示恢复命令的锁定原因）。
- 空态（无匹配）、unsupported 态（`-32601`）与错误块各自有文案与重试按钮。
- 回执文案走 `capabilityReceiptMessage(receipt, chinese)`，中英双语。

### 能力组页 / Capability groups page

新文件 `interfaces/panel/shell/CapabilityGroupsSettings.tsx`，替换 `Settings.tsx:222` 的 `CapabilityActivation kinds={["group"]}`。

- 每组一张卡片：组名 + `Switch` + 运行态徽标（enabled / disabled / pending / failed）+ `blocked_reason`。
- 成员明细行（只读）：成员 id、自身开关状态、生效状态（`native_enabled && group_enabled`）、观测提供方与状态、outcome 与错误。
- 不做组的创建、改名与删除（用户决定）。
  No create, rename or delete of groups.
- 空态：未配置任何能力组时的说明。

### 不做的事 / Out of scope

- 不改 `capabilities.settings.list` / `capabilities.settings.set` 的方法名、参数与授权等级。
- 不动 `CapabilityActivation` 的其他调用方（plugins、channels、acp、skills、mcp、browser、execution、memory）。
- 不做能力组 CRUD，不做全量设置页或 Tab 侧栏审计。

## 验证 / Verification

| 层 / Layer | 手段 / Method |
|---|---|
| Core | `cargo test -p alephcore capability::settings`、`cargo test -p alephcore capability::group`；新增字段与命名空间规则的失败先行测试 |
| Panel | `nsh test interfaces/panel`（`App.test.tsx` 更新两页断言 + 新增 `shell/capabilityRows.test.ts` 纯函数测试）、`node --test interfaces/panel/web/host.test.mjs` |
| 性能 | 复用 `qa/nsh_prefs/layout_projection.test.tsx` 口径：预热 20 次、9 段 × 120 次采样，输出中位/最小/最大；改前改后同机同口径对比 |
| 体积 | `nsh build interfaces/panel -o interfaces/panel/out-bundle` 的 `bundle.js` / `bundle.nshc` 字节；同口径源码行数（去空行与注释） |
| 真实 Gateway | 新脚本 `qa/nsh_prefs/capability_settings_rpc.py`：隔离 `Gateway` + `desktop_rpc` 调 `capabilities.settings.list` / `capabilities.settings.set`，核对新字段、revision 冲突与回执 outcome |

本机约束 / Host constraints: 19.45 GiB 内存，单 Cargo job、单 rustc backend job、临时 24 GiB swap，`RUST_MIN_STACK=134217728`，隔离 HOME 下显式 `RUSTC` 与 `RUSTUP_HOME`；`aleph-server` 构建约 19 分钟。

## 风险 / Risks

- Shell IPC 连接是否具备 `Class::Admin` 方法所需的运维授权尚未核实；若被拒，真实 Gateway 验收改走 CLI `aleph config capabilities --list` / `--set` 或既有 loopback 驱动。
  Whether the shell IPC connection carries operator authority for the admin-class methods is unverified; fall back to the CLI or an existing loopback driver.
- `commands.list` 的命名空间规则改为共享函数后，命令树行为必须逐字不变；用现有命令树测试守住。
  The command tree behavior must stay byte-identical after the namespace rule is shared.
- 新增字段使 `capabilities.settings.list` 响应变长；用真实 Gateway 的前后往返中位数确认没有可测退化。
  The larger response is checked against measured round-trip medians.
