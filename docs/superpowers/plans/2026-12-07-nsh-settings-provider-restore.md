# 恢复 NSH Provider 设置 / Restore NSH Provider Settings

历史基准为 `4cc118298a232ae0f442c85806f3aec70f9b0106`，本轮基线为 `afe3b2f12b`。工作位于 `panel/nsh-settings-provider-restore`。 / The historical reference is `4cc118298a232ae0f442c85806f3aec70f9b0106`, and the comparison baseline is `afe3b2f12b`. Work is isolated on `panel/nsh-settings-provider-restore`.

| 来源 / Source | 差距或可复用设计 / Gap or reusable design | 实现 / Implementation |
| --- | --- | --- |
| 历史 Providers `mod.rs`、`picker.rs`、`detail_panel.rs` / Historical Providers views | 左侧目录与添加入口，右侧直接编辑。配置、连接、默认值各有反馈。 / Directory and add controls on the left, inline editing on the right, separate configuration, connection, and default feedback. | 目录分别展示可搜索预设、订阅和已配置项。宽屏选中后直接显示完整表单，窄屏经列表打开。 / Restore searchable presets, subscriptions, configured rows and the full form on selection, with list-to-detail navigation on compact screens. |
| 历史 `provider_row_card.rs` 与 `provider_badge.rs` / Historical provider row and badges | 默认和已验证可同时成立。 / Default and verified can coexist. | 扩展共享 `ProviderDirectoryRow`，用状态语义显示双徽章。 / Extend the shared row to show both badges. |
| noop `app/ui/settings.tsx` 与 NSH Gallery `Form.tsx` / noop Settings and NSH Gallery | 统一字段、按钮、焦点与间距。 / Consistent fields, buttons, focus, and spacing. | 保留 `ModelSettingsLayout`，组合 `SettingsControls` 与 NSH 原生控件。 / Reuse the existing layout, settings controls, and native NSH primitives. |
| 当前 `providers.*` / Current `providers.*` | Core 已提供目录、Vault 状态、配置、验证、默认值、OAuth 和模型刷新。 / Core already provides catalog, vault status, configuration, verification, defaults, OAuth, and refresh. | 复用现有方法并核对读回。未知覆盖参数与空白密钥保留，OAuth 仅展示当前响应提供的状态。 / Reuse existing methods and verify readback. Preserve opaque overrides and stored credentials, and render OAuth status from its response. |

1. 扩展共享行、字段和操作控件。 / Extend shared rows, fields, and actions.
2. 接回右栏配置、模型梯队、模型覆盖、连接及订阅操作，清理重复的只读页与编辑入口。 / Connect the configuration, model ladder, overrides, connection and subscription actions, and remove the duplicate read-only/edit entry points.
3. 用 NSH 交互回放检验导航、保存、验证、权限和失败状态，记录基线和候选数据，更新功能入口。 / Replay navigation, save, verification, permission and failure flows in NSH, record the before/after data, and update the feature locator.

基线 `just panel-tsx-test` 测得 NSH 413/413、Web 宿主 52/52，`nsh check` 成功。 / Baseline `just panel-tsx-test` completed with 413/413 NSH tests, 52/52 Web host tests, and a successful `nsh check`.
