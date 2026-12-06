# NSH Panel「内置命令」与「能力组」设置页重做计划 / Implementation plan

**目标 / Goal**: 把「内置命令」与「能力组」两页从平铺复选框列表重做为符合 `4cc118298` 设计语言的设置页，并补齐 Core 侧被丢弃的描述、参数提示、命名空间与成员明细；保留 Capability 重构的全部契约。
Redo the two settings pages to match the baseline design language and surface the data Core already computes, without changing any Capability contract.

**架构 / Architecture**: Core 只加可选响应字段（无新方法、无新参数）；Panel 新增一套共享设置行词汇，两页各自一个组件；`CapabilityActivation` 保留给其余调用方。
Core adds optional response fields only; the Panel gains one shared row vocabulary plus one component per page.

**技术栈 / Tech Stack**: Rust（`alephcore`、`aleph-protocol`）、NSH Panel TSX（`nsh-core`/`nsh-base` 0.8.0）、`nsh test`、`cargo test`、Python QA 驱动（`qa/nsh_prefs`、`qa/nsh_s2_shell`）。

**设计 / Spec** [Design](../specs/2026-12-06-nsh-builtin-commands-capability-groups-design.md).

## 全局约束 / Global Constraints

- 所有改动在隔离工作树 `.worktrees/nsh-builtin-commands-capability-groups`（分支 `restore/nsh-builtin-commands-capability-groups`）内完成，严禁改动 `main`。 / Work only inside the isolated worktree; never touch `main`.
- 保留 Capability 发现、授权、方法名、写入参数、revision 冲突语义与回执 outcome。 / Preserve Capability discovery, authorization, method names, write parameters, revision conflict semantics and receipt outcomes.
- 新增响应字段一律 `serde(default, skip_serializing_if = ...)`；`SetCapabilitySetting` 保持 `deny_unknown_fields` 不变。 / Every new response field is optional and skipped when empty.
- 代码注释用英文，文档中英双语，回复用中文。 / English code comments, bilingual docs, Chinese replies.
- 量化结论必须同口径实测并以表格给出前后差异；无实测不写数字。 / Every number is measured before and after with the same method.
- 本机 19.45 GiB：单 Cargo job、单 rustc backend job、临时 24 GiB swap、`RUST_MIN_STACK=134217728`、隔离 HOME 下显式 `RUSTC` 与 `RUSTUP_HOME`。 / Single-job builds with temporary swap on this host.
- 不新增测试框架，不引入新依赖。 / No new test framework or dependency.

## 审查重点 / Review Focus

- 命名空间规则抽成共享函数后，`commands.list` 的命令树输出逐字不变。 / The command tree output stays byte-identical after the namespace rule is shared.
- 新字段在旧客户端与旧 fixture 下仍能反序列化；`capabilities.settings.set` 的请求体没有多出字段。 / Old clients and fixtures still deserialize; the set request body is unchanged.
- 两页在中文与英文界面都不出现硬编码单语文案，页面标题不再与行标题重复。 / No single-language strings remain; the page heading no longer duplicates a row title.
- 非 `editable` 的恢复命令（`/help`、`/stop`、`/abort`）显示锁定原因且不可切换。 / Recovery commands show their lock reason and cannot be toggled.
- revision 冲突与迟到响应仍按现有语义处理，写入期间不出现覆盖最后一次编辑的刷新。 / Revision conflicts and late responses keep their current semantics; no refresh overwrites the newest edit.
- 成员明细只读，页面上没有任何创建、改名或删除能力组的入口。 / Member rows are read-only and no group CRUD entry point exists.

### Task 1: Core 与协议可选字段 / Core and wire optional fields

文件 / Files `shared/protocol/src/capability_settings.rs`, `src/tool_metadata/namespace.rs`（新 / new）, `src/tool_metadata/mod.rs`, `src/gateway/handlers/commands.rs`, `src/capability/provider.rs`, `src/memory/runtime/state.rs`, `src/capability/settings.rs`, `src/capability/group.rs`.

接口 / Interfaces
```rust
// shared/protocol/src/capability_settings.rs
pub struct CapabilitySetting {
    // existing fields unchanged
    pub description: Option<String>,
    pub param_hint: Option<String>,
    pub group: Option<String>,
    pub members: Vec<CapabilityGroupMember>,
}
pub struct CapabilityGroupMember {
    pub id: String,
    pub native_enabled: bool,
    pub effective_enabled: bool,
    pub provider: String,
    pub status: Option<String>,
    pub outcome: Option<String>,
    pub error: Option<String>,
}
// src/tool_metadata/namespace.rs
pub const TOOL_NAMESPACES: &[&str] =
    &["session","agent","cron","skill","vault","memory","image","plugin","team","task"];
pub fn tool_namespace(name: &str) -> Option<&'static str>;
// src/capability/provider.rs
impl ProviderState { pub fn as_str(self) -> &'static str; }
// src/memory/runtime/state.rs
impl MemoryState { pub fn as_str(self) -> &'static str; }
```

- [x] 在 `src/tool_metadata/namespace.rs` 写命名空间边界测试，覆盖已知前缀、缺少下划线和非命名空间名称。 / Cover namespace boundaries, including known prefixes, missing separators and ordinary names.
- [x] 在 `src/capability/settings.rs` 的 `mod tests` 加失败测试：构造带 `description` / `param_hint` 的 `UnifiedTool`（`UnifiedTool::new(id, name, description, ToolSource::Builtin)` + `with_param_hint`），断言 builtin 行投影出三个新字段。 / Add a failing builtin projection test.
- [x] 在 `src/capability/group.rs` 新建 `#[cfg(test)] mod tests`，构造 `GroupView`（`GroupRevision`、`MemberView`、`ObservedState`、`MemberOutcome`），断言 `capability_setting()` 的 `members` 展平正确、`unavailable` 时 `status` 为 `None`、`Failed { error }` 时 `outcome == "failed"` 且 `error` 保留。 / Add a failing group member projection test.
- [x] 实现 `namespace.rs` 并在 `src/tool_metadata/mod.rs` 导出 `pub(crate) mod namespace;`；命令树和帮助输出共用 `tool_namespace`，用已有命令测试核对顺序和子命令名。 / Share the rule between the command tree and help output, and run the existing command tests.
- [x] 为 `ProviderState` 与 `MemoryState` 加设置响应使用的 `as_str()`，维持原有 serde 格式。通过能力组投影测试固定响应中的小写状态与缺省行为。 / Add lowercase state names for the settings response, preserve existing serde formats, and cover the projected values in the group tests.
- [x] 在 `CapabilitySetting` 加四个字段与 `CapabilityGroupMember`，全部带 `serde(default, skip_serializing_if = ...)`；补齐 8 处构造点（`settings.rs` 7 处、`group.rs` 1 处），非 builtin / 非 group 行保持 `None` 与空 `Vec`。 / Add the fields and update all eight construction sites.
- [x] `builtin_setting` 填 `description = Some(tool.description.clone())`、`param_hint = tool.param_hint.clone()`、`group = tool_namespace(&tool.name).map(str::to_string)`；`GroupView::capability_setting()` 填 `members`。 / Fill both projections.
- [x] 跑 `cargo test -p alephcore --lib capability::settings`、`cargo test -p alephcore --lib capability::group`、`cargo test -p alephcore --lib tool_metadata`，并用 `cargo build --locked -p alephcore --bin aleph-server` 构建真实 Gateway，记录结果。 / Run the targeted library suites and build the Gateway binary.

### Task 2: 共享设置行词汇与纯函数 / Shared row vocabulary and pure helpers

文件 / Files `interfaces/panel/shell/SettingsRows.tsx`（新 / new）, `interfaces/panel/shell/capabilityRows.ts`（新 / new）, `interfaces/panel/shell/capabilityRows.test.ts`（新 / new）, `interfaces/panel/shell/capabilitySettings.ts`, `interfaces/panel/shell/sdk.test.ts`.

接口 / Interfaces
```ts
// capabilityRows.ts
export type CapabilityRowState = "enabled" | "disabled" | "pending" | "failed" | "restart_required";
export function builtinGroups(items: CapabilitySetting[], query: string): { title: string; rows: CapabilitySetting[] }[];
export function matchesQuery(item: CapabilitySetting, query: string): boolean;
export function builtinSummary(items: CapabilitySetting[]): { total: number; disabled: number };
export function groupBadge(item: CapabilitySetting): CapabilityRowState;
export function memberRows(item: CapabilitySetting): CapabilityGroupMember[];
// capabilitySettings.ts
export function capabilityReceiptMessage(receipt: CapabilitySettingReceipt, chinese?: boolean): string;
```

- [x] 用 `capabilityRows.test.ts` 覆盖搜索字段、命名空间分组、计数、失败徽标优先级、锁定原因和旧成员数据。 / Cover search fields, namespace grouping, counts, badge priority, lock explanations and legacy member data.
- [x] `capabilitySettings.ts` 给 `capabilityReceiptMessage` 加可选 `chinese` 参数，默认英文，保持 `sdk.test.ts:139` 的 `toContain("Restart")` 断言通过。 / Add the optional language argument without breaking the existing assertion.
- [x] 实现 `capabilityRows.ts` 的全部纯函数，不引入任何 IO 或 SDK 依赖。 / Implement the helpers as pure functions.
- [x] 实现 `SettingsRows.tsx` 的分组卡片、设置行、状态徽标、空态和启停反馈，复用 NSH 控件和 `panelLook.tsx` 常量。 / Implement cards, setting rows, badges, empty states and activation feedback using existing NSH controls and Panel styles.
- [x] 跑 `nsh test interfaces/panel`，核对投影、RPC 和页面用例。 / Run the Panel suite and check the projection, RPC, and page cases.

### Task 3: 内置命令页 / Built-in commands page

文件 / Files `interfaces/panel/shell/BuiltinCommandsSettings.tsx`（新 / new）, `interfaces/panel/shell/Settings.tsx`, `interfaces/panel/App.test.tsx`.

- [x] 更新 `App.test.tsx` 的命令页回归用例，验证搜索、配置控件、别名、描述、命名空间和恢复锁定说明，保留 `{ id: "builtin:cron_manage", enabled: false, revision: "cron-1" }` 写入断言。 / Update the command-page regression and keep the existing revision-bound write assertion.
- [x] 实现页面：页面描述 + 汇总、搜索框、按命名空间分组、每行 `Switch` + 徽标 + 锁定原因；`editable === false` 的行禁用开关并显示恢复命令说明。 / Implement the page.
- [x] 接入 `loading`、`loadError`（错误块 + 重试）、`unsupported`（`-32601` 说明）与空态；写入期间沿用模型的 `writing()` 与 revision 冲突提示。 / Wire loading, error, unsupported and empty states.
- [x] `Settings.tsx` 第 219 行改为 `<BuiltinCommandsSettings model={capabilities} chinese={props.chinese} />`，传入 `chinese` 后中英界面都不出现硬编码单语文案。 / Replace the call site and pass the language flag.
- [x] 跑 `nsh test interfaces/panel --filter 'Built-in commands'` 与全量 `nsh test interfaces/panel`，记录通过数。 / Run the filtered and full Panel suites.

### Task 4: 能力组页 / Capability groups page

文件 / Files `interfaces/panel/shell/CapabilityGroupsSettings.tsx`（新 / new）, `interfaces/panel/shell/Settings.tsx`, `interfaces/panel/App.test.tsx`.

- [x] 在 `App.test.tsx` 覆盖组开关、成员状态随事件刷新、回执和中文空态，在 Core 投影与真实 Gateway 夹具覆盖成员失败诊断。 / Cover group activation, event-driven member updates, the receipt and the Chinese empty state in Panel tests, plus member diagnostics in Core and live Gateway fixtures.
- [x] 实现页面：每组一张卡片，组名 + `Switch` + 运行态徽标 + `blocked_reason`；成员明细行只读；无任何创建、改名或删除入口。 / Implement the page with read-only member rows.
- [x] `Settings.tsx` 第 222 行改为 `<CapabilityGroupsSettings model={capabilities} chinese={props.chinese} />`。 / Replace the call site.
- [x] 跑 `nsh test interfaces/panel`，确认两组用例与既有 capability 用例全绿。 / Run the Panel suite.

### Task 5: 实测对比与真实 Gateway 验收 / Measurements and real Gateway acceptance

文件 / Files `interfaces/panel/<bench>.test.tsx`（临时 / temporary）, `qa/nsh_prefs/capability_settings_rpc.py`（新 / new）, `docs/superpowers/runs/2026-12-06-nsh-builtin-commands-capability-groups-verification.md`（新 / new）.

- [x] 用 `git worktree add .worktrees/baseline-41a93bd59 41a93bd59` 建只读基线检出，在其中跑改前基准，在工作树跑改后基准：同一 TSX 基准文件，预热 20 次、9 段 × 120 次采样，输出中位/最小/最大；测完 `git worktree remove` 该检出，主仓库工作树保持不变。 / Run the before benchmark in a temporary read-only baseline worktree and the after benchmark in the working worktree, then remove the baseline checkout.
- [x] 同口径记录 `bundle.js`、`bundle.nshc` 字节与源码行数（去空行与注释），写入前后对比表。 / Record bundle bytes and source lines with the same method.
- [x] 写 `qa/nsh_prefs/capability_settings_rpc.py`：复用 `qa/nsh_s2_shell/run.py` 的 `Gateway` 与 `session_restart.py` 的 `desktop_rpc`，调 `capabilities.settings.list` / `capabilities.settings.set`；核对新字段、revision 冲突、`Unchanged` / `Applied` / `ApplyFailed` 回执与成员展平。 / Write the real Gateway driver.
- [x] 在共享 V1 方法表挂载现有的启停 RPC，在 V1 事件表挂载组变更事件。保留原有操作员权限，用方法挂载与角色事件测试覆盖。 / Mount the existing activation RPCs and group event on V1 and cover method admission and event visibility under the existing operator authorization.
- [x] 先确认 shell IPC 连接具备 `Class::Admin` 授权；若被拒，改用 CLI `aleph config capabilities --list` / `--set` 或既有 loopback 驱动，并在报告中写明实际路径。 / Confirm operator authority or fall back, and record which path ran.
- [x] 记录 `capabilities.settings.list` 在相同传输条件下的改前改后往返中位数与 p95，并报告差异。 / Record before/after round-trip medians and p95 over the same transport.
- [x] 把全部数字写进 `docs/superpowers/runs/...-verification.md`，表格给出前后差异；未达成的目标（例如代码量未下降）如实写出。 / Write every number into the verification report with before/after tables.

### Task 6: 文档校对与提交 / Documentation proofread and commit

文件 / Files `docs/reference/CAPABILITY_SETTINGS.md`, `docs/reference/FEATURE_LOCATOR.md`.

- [x] 在 `docs/reference/CAPABILITY_SETTINGS.md` 补新响应字段（`description`、`param_hint`、`group`、`members`）与成员字段语义，并更新实测表。 / Document the new response fields.
- [x] 在 `docs/reference/FEATURE_LOCATOR.md` 增加指向两页 NSH 设置 UI 的条目（组件文件、共享行词汇、Core 投影、协议字段）。 / Add feature-locator entries for the two pages.
- [x] 校对两份文档的中英双语与链接路径，`git diff --check` 干净。 / Proofread both documents and check whitespace.
- [x] 在工作树内提交（不 push、不 merge），提交信息说明范围与验证证据。 / Commit inside the worktree without pushing or merging.
