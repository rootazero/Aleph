# NSH Panel ACP 设置恢复 / NSH Panel ACP settings restoration

## 目标 / Goal

从 `4cc118298a232ae0f442c85806f3aec70f9b0106` 恢复「设置 → ACP」的目录、详情和配置操作。ACP 适配器服务于 Agent 会话与任务执行。本次修改覆盖管理入口及其运行状态呈现，沿用现有的 Agent、任务与会话执行路径。

Restore the Settings → ACP directory, detail view, and configuration actions from `4cc118298a232ae0f442c85806f3aec70f9b0106`. ACP harnesses serve agent sessions and task execution. This change covers their management surface and runtime status and uses the existing agent, task, and session execution paths.

## 差距与设计选择 / Gaps and design choice

| 证据 / Evidence | 采用 / Adopt |
| --- | --- |
| 历史 ACP `mod.rs` 有 5:7 目录与详情、预设与自定义分组，`add_panel.rs` 和 `detail_panel.rs` 有独立创建与编辑布局。 / The historical `mod.rs` has a 5:7 directory/detail layout and preset/custom groups. `add_panel.rs` and `detail_panel.rs` define the create and edit flows. | 复用 NSH Panel 的 `ModelSettingsLayout.tsx`、目录行和主题语义样式。窄屏沿用设置页的返回路径。 / Reuse `ModelSettingsLayout.tsx`, its directory rows, and Panel theme tokens. Use the Settings back flow on narrow screens. |
| Noop 的 `app/ui/settings.tsx` 和 MCP 列表将设置分组，按条目呈现状态与操作。 / Noop groups settings and shows per-service status and actions. | 启用、可用与等待重启分别呈现。字段保留标签与局部提示。 / Present enabled, available, and restart-pending states distinctly. Keep labels and contextual hints on fields. |
| NSH `examples/tasks` 和 `examples/gallery/demos/Form.tsx` 展示列表选中、窄屏详情、提交反馈与删除确认。NSH 应用目录的 Brewman 展示目录与安装状态。 / NSH task and form examples show selection, narrow detail views, submission feedback, and delete confirmation. The NSH app directory showcases inventory and install status in Brewman. | 在现有设置路由内组织交互。详情与新建共用字段。 / Keep navigation inside Settings and share fields across create and edit. |
| `GatewayAcp.tsx` 已连通 `acp.list/get/create/update/delete/test`。Rust 已有 `acp.set_enabled` 与 `acp.presets_meta`，两者尚未挂载到 Panel 使用的 v1 方法表。 / The current page already invokes CRUD and probe RPCs. `acp.set_enabled` and `acp.presets_meta` already have Rust handlers and need v1 mounts. | 先接现有 handler。将 `acp:native` 的配置与有效状态用于全局开关与目录可用性。 / Mount the existing handlers first. Use the configured and effective state of `acp:native` for the global toggle and directory availability. |

比较过保留单列与独立实现 ACP 双栏。单列保留较多当前代码，但目录和表单同时占用滚动空间。独立双栏可以调整 ACP 密度，但会重复维护主题、字号和响应式切换。选用共享的 5:7 布局，ACP 页负责自己的字段与交互。

The single-column option preserves more current code but puts the directory and form in one scroll region. An ACP-specific split would allow independent density tuning and duplicate responsive and appearance logic. The shared 5:7 layout gives ACP its own fields and actions within the established Settings shell.

## 行为与边界 / Behavior and boundaries

- 桌面保留设置侧栏、适配器目录和详情。有可配置条目时，宽屏默认选中首条。手机先显示目录，从详情返回仍留在 ACP。继承 Panel 的主题、字体缩放和中英文偏好。 / Desktop retains Settings navigation, the harness directory, and detail, with the first configurable row selected by default in the wide layout. Narrow screens open the directory first and return from detail to ACP. The page inherits Panel theme, font scaling, and English/Chinese preference.
- 恢复预设 CLI 与自定义 CLI 分组、选中项、可用与启用状态、新建、保存、启停、含耗时的连接测试和确认删除。预设遵循 Core 的不可删除约束。表单包括标识、显示名、可执行文件、模式、超时和可折叠的高级设置。高级设置包括参数、输出格式与字段、环境变量键值行、工作目录。编辑时保留已经解析好的参数边界。 / Restore preset/custom groups, selected rows, availability and enablement, creation, save, toggle, timed probe feedback, and confirmed deletion. Presets follow Core's deletion restriction. Fields cover identity, display name, binary, mode, timeout, and collapsible advanced settings for arguments, output format and field, environment key/value rows, and working directory. Preserve the argument boundaries loaded from Core.
- Rust Core 继续持有配置、授权、进程与 Capability 运行状态。全局开关优先用 `capabilities.settings.*` 的修订与回执，保留现有的旧 Gateway 回退。启停待重启时区分持久化值与实际挂载状态。预设目录可用静态元数据呈现。 / Rust Core owns configuration, authorization, processes, and Capability runtime state. The global toggle uses `capabilities.settings.*` revisions and receipts with the existing older-Gateway fallback. A pending restart distinguishes saved intent from mounted runtime state. The preset directory can render static metadata.
- 单个适配器启停通过既有专用 RPC，测试已保存的配置，更新保留 Core 返回的字段。写入加幂等键。明确拒绝时保留可编辑内容，结果未知时先刷新再写。替换当前单列编辑器和 JSON 环境变量输入。 / Toggle each harness through its existing dedicated RPC, probe the saved configuration, and preserve fields returned by Core on update. Attach idempotency keys to writes. Retain editable values after a definitive refusal and refresh before another write after an unknown outcome. Replace the current single-column editor and JSON environment input.

## 执行与验收 / Delivery and verification

1. 确认 v1 挂载、管理授权及启停幂等。 / Verify v1 mounts, admin authorization, and toggle idempotency.
2. 连接共享布局、现有 SDK 和 Capability 模型，恢复目录、表单和动作。 / Connect the shared layout, SDK, and Capability model, then restore the directory, forms, and actions.
3. 测试窄宽屏、双语、配置编辑、启停、探测、删除、拒绝与重启状态。尽量运行实际 NSH 宿主和本地 Gateway，按相同场景记录可复现的 RPC 次数、耗时及代码差异。 / Exercise narrow and wide layouts, both languages, edit, toggle, probe, delete, refusals, and restart states. Run the NSH host and local Gateway where available, and record reproducible RPC counts, timings, and code size differences for identical scenarios.
4. 校对 `FEATURE_LOCATOR.md` 与相关参考文档后提交隔离分支。 / Update `FEATURE_LOCATOR.md` and related references, then commit on the isolated branch.

参考 / References. [NSH ADR 001–009](../../research/NSH_ADR-001~009.md) · [Protocol v1](../../research/NSH_PROTOCOL_V1.md) · [NSH migration feasibility](../../research/2026-11-28-nsh-panel-wasm-replacement-feasibility.md) · [Capability settings](../../reference/CAPABILITY_SETTINGS.md) · [NSH apps](https://nsh.dev/apps/)
