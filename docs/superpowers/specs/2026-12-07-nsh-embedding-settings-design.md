# NSH Panel Embedding 设置恢复 / Restore Embedding Settings in NSH Panel

## 目标 / Intent

恢复 `4cc118298` 中「设置 → Embedding」的服务商目录、右侧表单与重嵌入操作。用户可以在一个页面完成配置、验证、设为默认和迁移，并看清配置何时实际生效。现有 Desktop、Remote 和 Web Panel 共用 NSH TSX，业务状态与操作权限继续由 Rust Core 持有。

Restore the provider directory, detail form, and re-embedding workflow from `4cc118298`. Operators can configure, verify, select, and migrate providers in one place and see when a saved change becomes effective. Desktop, Remote, and Web share the NSH TSX surface. Rust Core owns application state and authorization.

## 已选方案 / Chosen approach

用户选择方案 A：保留显式 Gateway 重启流程，Panel 区分已保存的选择和运行中的服务商，Core 在接纳重嵌入时核对目标。方案 B 可在线切换，但要求协调 Memory 读写、后台任务、服务实例与失败恢复。此次范围覆盖设置页、状态投影与接纳检查，在线切换及向量存储重构属于独立工作。

The user chose approach A: keep the explicit Gateway restart, show the saved selection and live provider separately, and validate the target when Core admits a re-embedding request. Approach B would switch providers live and require coordination of Memory reads, writes, jobs, service instances, and recovery. This work covers settings, status projection, and admission checks. Live switching and vector-store redesign are separate projects.

| 依据 / Source | 采用的机制 / Mechanism |
| --- | --- |
| Aleph `4cc118298` 中 `interfaces/webchat/src/platform/wide/views/settings/embedding_providers/` | 预设固定顺序、原位配置状态、右侧内联编辑、迁移反馈。 / Stable preset ordering, configured status in place, inline editing, and migration feedback. |
| Noop `app/ui/settings.tsx`、`app/App.tsx` | 共享分组、说明与滚动内容分离。 / Shared groups, with headings and status separate from scrollable content. |
| NSH Gallery `examples/gallery/demos/Form.tsx` 与 Tasks `examples/tasks-rs/src/pages/task_detail.rs` | 原生输入、焦点、开关和删除确认。 / Native input, focus, toggles, and delete confirmation. |
| Aleph `docs/research/NSH_ADR-001.md`、`NSH_ADR-002.md`、`NSH_PROTOCOL_V1.md` 及 NSH 替换可行性评估 | 共用 TSX、类型化 Core 请求与事件、实际原生宿主验证。 / Shared TSX, typed Core requests and events, and verification in a native host. |

## 页面与交互 / Surface and interactions

- 复用 `ModelSettingsLayout`、共用服务商行、设置表单、状态和确认控件。保留桌面 5:7 双栏、两侧独立滚动、窄窗返回和未选中提示。共用服务商行可同时显示默认与已验证状态，其他调用方原有行为保持一致。 / Reuse `ModelSettingsLayout` and shared provider rows, fields, status, and confirmations. Keep the desktop 5:7 columns, independent scrolling, compact back navigation, and unselected prompt. Shared rows can show both default and verified status while preserving behavior for existing callers.
- 内置目录按 Core 提供的预设顺序显示，标准 ID 的已配置项占原位。其余已配置项归入自定义分组，每个 ID 只显示一次。展示品牌、标题、模型、维度及适用徽标，保留新增自定义入口。 / Show built-ins in Core preset order, with configured standard IDs occupying their original slots. List each remaining configured ID once under Custom. Show branding, title, model, dimensions, and applicable badges, and retain the add-custom entry.
- 右栏区分预设新增、自定义新增和已配置详情。恢复标题、字段标签和帮助、名称、ID、API Key、模型、地址、维度、启用开关及对应操作。详情直接编辑，ID 固定，保留当前多模型输入。空密钥保留既有凭据，测试与保存均复用 Core 现有接口。原环境变量帮助文案改为当前 Vault 使用说明。 / Distinguish preset creation, custom creation, and configured details. Restore headings, labels, hints, name, ID, API key, model, endpoint, dimensions, enable toggle, and corresponding actions. Details open directly in an editable form, with a fixed ID and existing multi-model input. A blank secret retains the saved credential. Test and save use existing Core endpoints. Credential help describes the current vault behavior.
- 草稿明确区分测试和持久验证。测试已保存配置才更新验证徽标。保存后从 Core 读回规范值。设为默认要求已启用且已验证。删除沿用 Core 保护与原生确认。切换选择、窄窗返回和离开时复用草稿丢弃保护，旧连接的响应和事件不能污染新连接。 / Distinguish draft testing from persisted verification. Testing saved settings updates the verified badge. Read back canonical values after writes. Setting a default requires an enabled, verified provider. Deletion uses existing Core protection and native confirmation. Selection changes, compact back, and navigation reuse the discard protection. Responses and events from an old connection cannot affect a new one.
- 迁移卡显示适用条件、当前阶段、进度与数量、取消、终态及错误明细。保留 `reembedJob.ts` 的连接与任务作用域，运行中的任务可跨路由查看和取消。默认或有效参数待重启时解释原因，继续使用宿主现有 Gateway 重启入口。 / The migration card shows eligibility, phase, progress and counts, cancellation, outcome, and error details. Preserve the connection and job scope in `reembedJob.ts`, allowing operators to revisit and cancel a running job across routes. Explain changes awaiting restart and use the host's existing Gateway restart path.

## Core 状态与迁移接纳 / Core status and migration admission

1. 保持已发布的目录与 CRUD 响应形状。通过 `embedding_providers.` 管理员方法族提供只读运行状态，区分储存选择（包括 `auto`）、Core 解析的预期服务商、运行中实际服务商、状态不可用和待重启。该投影不含凭据。保存后的事件与重连复用现有刷新边界。 / Keep published directory and CRUD response shapes. Add a read-only status projection to the admin-only `embedding_providers.` method family. Distinguish the saved selector (including `auto`), resolved desired provider, live provider, unavailable status, and restart pending. The projection exposes no credentials. Refresh on existing change events and reconnection.
2. 复用既有 `embedding_resolver`、Vault 水合来源和 `EmbeddingManager` 运行快照。比较有效服务商与实际构造时使用的参数，覆盖 ID 相同但模型、维度、端点或凭据发生变化的情况。验证徽标、显示名称等界面元数据单独变更时不产生待重启状态。缺少有效服务商时保留可解释的不可用状态。 / Reuse `embedding_resolver`, the existing vault hydration source, and the `EmbeddingManager` runtime snapshot. Compare the resolved provider and effective construction inputs, including same-ID changes to model, dimensions, endpoint, or credential. Presentation changes such as display name and verification badges do not require restart by themselves. Report unavailability when no usable provider exists.
3. 重嵌入请求在 Core 接纳的 Memory operation 内取得一次实际 embedder。共用状态判定先校验配置与运行状态。Panel 请求携带预期服务商 ID，Core 校验它，再把已确认的同一 embedder 交给任务。目标过期、待重启或不可用时，在创建任务前返回可诊断错误。保留现有调用方的参数兼容与现有取消机制。 / Acquire the live embedder within the admitted Core Memory operation. Reuse the status comparison, check the expected provider ID carried by the Panel, and pass the same validated embedder into the job. Return an actionable error before starting a job if the target is stale, pending restart, or unavailable. Preserve legacy request compatibility and cancellation.
4. 先确认现有写入和测试语义，再调整发现的失败路径。用现有配置保存与 Vault 边界保证失败后保留上一次可用配置，并且只有成功提交后才发送更新。复用删除已保存默认项的保护，补齐选择禁用服务商的 Core 校验。 / Validate existing write and test semantics before repairing relevant failure paths. Use existing config persistence and vault boundaries to preserve the last usable configuration after a failed write and publish changes only after commit. Keep protected-default deletion and enforce the enabled requirement in Core.

## 验证与交付 / Verification and delivery

| 场景 / Scenario | 可复现的证明 / Reproducible evidence |
| --- | --- |
| 目录与表单 / Directory and form | 针对真实 NSH 控件检查目录排序和去重、窄窗返回、键盘焦点、密钥掩码、弃改、保存与错误回显。 / Exercise real NSH controls for ordering and deduplication, compact back, keyboard focus, masked secrets, discard, save, and error rendering. |
| 配置与运行状态 / Saved and live state | 用确定性的本地 Embedding 夹具在隔离 Gateway 上覆盖保存失败、禁用、未验证、`auto`、缺失及同 ID 参数变化。实际重启前后查询状态，验证拒绝路径未创建任务或向错误目标发请求。 / Use a deterministic local Embedding fixture with an isolated Gateway for save failure, disabled and unverified providers, `auto`, absence, and same-ID edits. Query before and after a real restart and verify rejection starts no job and reaches no wrong target. |
| 迁移生命周期 / Migration lifecycle | 通过真实 Desktop IPC 测试启动、进度、取消、失败和完成，检查连接与路由变化期间的任务归属。 / Verify start, progress, cancellation, failure, and completion through real Desktop IPC, including ownership across connection and route changes. |
| 回归与前后对照 / Regression and before–after | 运行相关 Rust、NSH 和协议检查。以同一窗口、核心夹具及渲染路径记录可重复的共同交互延迟，披露样本量和环境。以相同统计范围列出变更前后代码量，区分新增能力与共享组件。 / Run relevant Rust, NSH, and protocol checks. Record comparable interaction latency on the same window, Core fixture, and render path and disclose sample count and environment. Compare source size with a fixed scope and identify new functionality and shared components. |

基线使用 `7350e5d8f2`，历史页面蓝本使用 `4cc118298`。当前基线专项验证 `re-embedding retains an early terminal event for the matching start receipt across route disposal` 已通过。性能收益和代码缩减率以实际结果为准。更新 `docs/reference/FEATURE_LOCATOR.md` 与受影响的 Memory 参考文档，在 `restore/nsh-embedding-settings` 提交。

Use `7350e5d8f2` as the comparison baseline and `4cc118298` as the historical surface reference. The baseline regression `re-embedding retains an early terminal event for the matching start receipt across route disposal` passed. Report measured performance and code-size deltas. Update `docs/reference/FEATURE_LOCATOR.md` and affected Memory reference docs, and commit on `restore/nsh-embedding-settings`.

## 合并后的迁移契约 / Integrated migration contract

- `memory.reembed.status { task_id? }` 读取当前任务或最近终态，状态归属 Memory runtime。`memory.reembed.cancel { task_id? }` 拒绝过期 ID，Panel 始终传入所观察的 ID。Core 在实际重嵌入完成后发布终态。 / The Memory runtime owns the active job and latest outcome. Status can be scoped by task ID. Cancellation rejects expired IDs, and Panel always sends its observed ID. Core publishes the terminal event once migration work ends.
- Panel 在同一 Gateway 和主体重连时恢复任务。宽窄布局继续使用共享目录、详情和模型设置控件。 / Panel restores observation on reconnection to the same Gateway and subject. Wide and compact layouts use the shared directory, detail, and model settings controls.
- 草稿连接测试仅在服务商 ID 和目标源均匹配已保存配置时复用 Vault 凭据。已保存连接的验证标记在配置写入成功后生效。 / Draft tests reuse the vault credential only when the provider ID and destination origin match saved settings. Verification for a saved connection takes effect after the configuration write succeeds.
- 模型切换前标记签名未完成，迁移完全成功后再记录新签名。两个原分支的测量各自对应其验收提交。 / A provider signature change invalidates the stored signature until migration succeeds completely. Each branch's measurements apply to its own verified revision. [本地分支验收 / Local branch verification](../runs/2026-12-07-nsh-embedding-settings-verification.md)
