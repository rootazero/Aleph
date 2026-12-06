# NSH MCP Settings Implementation Plan / NSH MCP 设置实施计划

> **For agentic workers:** Use `superpowers:subagent-driven-development` for independent delegated tasks or `superpowers:executing-plans` for work in the lead session. Track each step with its checkbox. / 独立任务使用对应的子代理技能，主会话使用原生执行技能，并逐项核对。

**Goal / 目标** — Restore the pre-Capability MCP settings experience on the current shared NSH Panel and preserve stored data across edits and write failures. / 在现役 NSH Panel 恢复历史 MCP 设置体验，保护编辑与写入失败时的数据。

**Architecture / 架构** — The Panel composes its shared settings primitives and Capability state with existing MCP RPCs. The Rust provider serializes definition changes, the Vault owns credentials, and the shared usage report owns usage semantics. / Panel 组合共享设置控件、Capability 状态和 MCP RPC。Rust provider 串行化定义变更，Vault 管理凭据，共享用量报告定义统计语义。

**Tech stack / 技术栈** — NSH TSX 0.8.0, Panel SDK, Rust Core, Tokio, existing NSH and Gateway QA. / 使用现役 NSH、Panel SDK、Rust Core、Tokio 和验证入口。

**Spec / 设计** — [Approved design / 已批准的设计](../specs/2026-12-05-nsh-panel-mcp-settings-design.md)

## Global constraints / 全局约束

- Work in `.worktrees/restore-nsh-panel-mcp`. Use `4cc118298` for historical interactions and `0fe5765b0aadf00feddd3a795967a1cb416dd694` for measurement. / 在隔离工作树操作，以历史提交对齐体验，以现役提交对照实测。
- Keep administrator-only `mcp_config.*`, mutation idempotency, `mcp:<id>`, config notifications, and shared Panel theme and navigation. / 保留管理权限、幂等、稳定 ID、配置通知和共享 Panel 导航与主题。
- Preserve existing remote-definition editing and use the historical stdio creation workflow. Keep bilingual visible strings, labels and project documentation. / 保留现有远程定义的编辑能力和历史 stdio 新增流程，界面、无障碍名称和项目文档中英双语。
- Own integrations from the lead session. Delegate only independent work or independent review; assign one writer per worktree and integrate verified diffs. / 主会话负责验收与集成。仅委派独立工作或审阅，同一工作树只设一个写入者。

## File map / 文件分工

| Files / 文件 | Responsibility / 职责 |
| --- | --- |
| `interfaces/panel/shell/GatewayMcp.tsx`, `Settings.tsx`, `CapabilityActivation.tsx` | Shared settings wiring, keyed cards, draft/dialog lifecycle, reusable Capability row. / 设置连线、稳定卡片、编辑与对话框、复用 Capability 控件。 |
| `interfaces/panel/App.test.tsx` and `qa/nsh_s2_shell/tls_query_handoff.cjs` | Shared Panel behavior and real Web bookmark replay. / 共享界面行为和真实 Web 书签重放。 |
| `src/gateway/handlers/mcp_config.rs`, `src/mcp/manager/{handle,provider_management,provider_definitions}.rs` | MCP RPC validation, persisted ID lookup, safe replacement, and usage projection. / RPC 校验、持久 ID 查询、安全替换和用量映射。 |
| `src/mcp/manager/test_support.rs`, `src/gateway/security/shared_token.rs` | Manager failure fixtures and Vault batch write/compensation where existing APIs need extension. / 管理器故障夹具，以及现有 Vault API 必需的批量写入和补偿能力。 |
| `docs/reference/{FEATURE_LOCATOR,MCP_CAPABILITY,CAPABILITY_SETTINGS,DESKTOP_SHELL}.md` | Align location, ownership, meaning of controls, and verified commands. / 校对入口、边界、控件含义和验证命令。 |

## Review focus / 审阅重点

| Input or failure / 输入或故障 | Expected / 预期 | Task / 任务 |
| --- | --- | --- |
| A redacted blank secret, an existing secret reference, and arguments containing spaces or blank entries. / 遮蔽的空值、已有凭据引用以及含空格或空项的参数。 | Blank preserves references, the RPC returns blank secret values, and unchanged arguments round-trip exactly. / 空值保留引用，RPC 对凭据值返回空白，参数数组原样往返。 | 1, 2 |
| Two requests for the same persisted or transient ID, or an update racing deletion. / 重复 ID 或编辑与删除竞争。 | A create cannot overwrite and an update cannot recreate a deleted definition. / 新增不得覆盖，编辑不得复活已删定义。 | 2 |
| Vault write, config write, or token rotation during the failed edit. / Vault 写入、配置落盘或编辑失败期间令牌轮换。 | A recoverable failure preserves definition, runtime availability, usage and credentials. A compensation failure has an explicit uncertain receipt without secret values. / 可恢复失败保留配置、运行可用性、用量和凭据。补偿失败回执明确标记待确认。 | 2 |
| Late read or lost write reply followed by reconnect, with partial Capability failure. / 迟到回读或写回执丢失后的重连，同时 Capability 单边失败。 | The latest persisted state wins; the successful source stays usable. / 最新持久状态生效，成功来源继续可用。 | 1 |
| Imported remote definition or legacy missing usage. / 已导入远程服务定义或旧数据缺少用量。 | A remote edit preserves unrelated fields, and absent counters remain distinct from zero. / 远程修改保留其余属性，未知与零次调用区分。 | 1, 2, 3 |

### Task 1 — Restore MCP settings using the shared Panel / 恢复共享 Panel 页面

**Files / 文件** — `interfaces/panel/shell/{GatewayMcp,Settings,CapabilityActivation}.tsx`, `interfaces/panel/App.test.tsx`.

**Interfaces / 接口** — `GatewayMcp(props: { sdk: PanelSdk; capabilitySettings?: CapabilitySettingsModel; chinese: () => boolean })`; use the existing `createCapabilitySettings(sdk: PanelSdk)`, `SettingsGroup`, `SettingsRow`, and SDK mutation receipts. Reuse the current list/get/create/update/delete JSON shapes. / 延续现有 RPC 数据形状、共享控件和状态模型。

- [ ] Add `MCP settings restores localized cards and confirms removal` using `openPanel` and `gateway`. Assert `mcp:fixture` availability appears with its service after the two reads resolve, unknown versus zero usage, localized visible and accessible names, one add/edit dialog, no mutation on Cancel or Escape, and one `mcp_config.delete` only after confirmation. / 添加对话框、用量、无障碍和 Capability 卡片的行为测试。
- [ ] Add `MCP settings retains drafts and reconciles a lost write reply` using deferred mocked reads and a reconnect event. Assert a failed validation preserves the draft, an unchanged array `['--title', 'a b', '']` is sent exactly, stale replies lose to the newest read, and one successful data source remains operable. / 为草稿、逐行参数、迟到回读和部分错误添加回归。
- [ ] Run `nsh test interfaces/panel` and capture the expected missing card/dialog or stale-state assertions on the baseline. / 记录现役行为导致的预期失败。
- [ ] Pass `chinese` and the existing Capability model from `Settings`. Replace the separate MCP section with keyed cards in `GatewayMcp`, extracting the shared row rendering from `CapabilityActivation` for reuse. Render unmatched Capability rows once. / 从设置入口传递语言和模型，合并卡片并复用通用可用性控件。
- [ ] Rework `GatewayMcp` around one draft and one modal action state. Use the baseline `mcp_config.get` before editing a persisted row, retain unchanged args and remote env editing, use one idempotent command per confirmation, and reconcile uncertain writes through an SDK refresh. / 用统一草稿和对话框接上编辑、删除确认、重连和幂等写入。
- [ ] Run `just panel-tsx-test`, compare against the baseline 284 NSH and 51 Web host passes, and commit the verified Panel change. / 验证并提交界面改动。

### Task 2 — Make definition writes and reads safe / 完成定义安全读写

**Files / 文件** — `src/gateway/handlers/mcp_config.rs`, `src/mcp/manager/{handle,provider_management,provider_definitions,test_support}.rs`, and `src/gateway/security/shared_token.rs` where needed.

**Interfaces / 接口** — Add `pub(crate) async fn get_server_config(&self, id: &str) -> Option<McpManagerConfig>` on `McpManagerHandle`. In the existing manager lock, distinguish existing upsert callers from gateway create-only and update-existing operations. Gateway handlers retain the same method signatures and successful payloads. / 在现有管理器锁内区分新增、更新和原有 upsert 的约束，保持 RPC 响应契约。

- [ ] Add a manager test `persisted_replacement_failure_keeps_old_definition`. Give the loaded manager a persisted fixture, make the next atomic config write fail, and verify old definition, generation and availability survive. Retry a valid update and assert it remains cold when initially cold. Exercise a missing update ID and a transient collision. / 用真实落盘失败和重试验证旧定义、运行状态和标识边界。
- [ ] Add handler tests in `mcp_config.rs` covering a failed create with a new secret, a failed edit rotating an existing secret and adding a second, and duplicate IDs. Compare before/after definition and Vault entries. Inject a rejected Vault batch and a config write failure after a successful batch. Include a redacted blank retaining its reference and a remote fixture retaining endpoint, transport, timeout, runtime, discovery and headers. / 覆盖凭据失败、重复标识、敏感输入和远程字段保护。
- [ ] Run `cargo test --locked -p alephcore --lib persisted_replacement_failure_keeps_old_definition` and `cargo test --locked -p alephcore --lib mcp_config::tests`. Capture the specific baseline failures. / 运行 Rust 目标回归并记录旧行为。
- [ ] Move create/update validation and ownership/existence checks ahead of Vault mutation. Use the existing `store_secret_batch` for one Vault commit. Record prior encrypted entries or values before writes, with a narrow Vault batch compensation for previously absent and present entries. Scope compensation to the affected keys and preserve any independently rotated or changed entries. Convert simultaneous write/compensation faults to an actionable uncertain receipt without secret values. / 校验前置，复用 Vault 批量提交，按涉及的键成批恢复，并报告双重故障。
- [ ] In the manager, reuse persisted replacement while serializing the guarded config/Vault operation. Persist before invalidating the old attempt. Separate post-commit disconnect status from the config receipt. Leave the explicit removal path responsible for `forget_mcp`. / 复用定义替换和锁，提交后再撤销旧连接，实际删除继续清理用量。
- [ ] Use `get_server_config` in detail and update instead of cloning the persisted inventory. Join `attach_usage` via a borrowed MCP ID index using `UsageSummary::from`; test measured zero, absent and unrelated extension rows. / 详情直接读取 ID，列表一次索引用量，保持共享统计语义。
- [ ] Rerun the two Rust test commands, add a focused real RPC replay in task 3, and commit the verified Core change. If a full Rust test link hits the known Windows memory ceiling, measure that limitation and exercise the same cases with the real isolated Core harness where practical. / 重跑目标验证并提交，记录环境限制并尽可能通过真实 Core 补足证据。

### Task 3 — Replay production entrypoints and measure / 重放真实入口并测量

**Files / 文件** — `qa/nsh_s2_shell/tls_query_handoff.cjs` for permanent coverage, `docs/reference/{FEATURE_LOCATOR,MCP_CAPABILITY,CAPABILITY_SETTINGS,DESKTOP_SHELL}.md` for user-facing references and measured results. Isolated logs and measurement fixtures go under the worktree's ignored `graphify-out/verification/`. / 永久回归留在现有 QA，临时测量产物留在隔离工作树。

- [ ] Preserve baseline observations from the current worktree and build the product comparison from the fixed baseline source in a sibling isolated worktree or a separately staged artifact. Use server counts 0, 1, 100 and 1,000 with synthetic stdio definitions and matching measured/unknown counters. Warm up each nonempty list/detail workload with 20 calls, then collect 100 samples per operation and size for both revisions. / 按固定数据规模和样本数采集前后对照，空清单仅测列表。
- [ ] Extend the existing Web MCP bookmark replay for cancel/confirm, redaction, edit-retained usage, actual deletion cleanup, restart readback, member denial and refresh. Run `python qa/nsh_s2_shell/tls_query_handoff.py <server> <web> <output> native <width> --mcp-settings` at widths `390` and `1100` using staged artifacts. / 以两个宽度重放真实 Web MCP，包括持久性和授权。
- [ ] Build the Windows NSH host with the existing packaging inputs. Run `python qa/nsh_desktop_ipc_windows.py smoke <server> <host> --local-only` against a private profile, and drive the shared Settings route in the desktop host where supported. Record which actions the native smoke actually covered. / 使用私有配置执行 Windows 桌面冒烟并记录已验证行为。
- [ ] Report list and detail p50/p95 with matching iterations and endpoint payloads. Capture per-action RPC counts from the real host trace and config/Vault persistence counts using the same observation method for both revisions. Count the same production file sets with `git show` and `git diff --numstat`, including any files extracted from affected code. List shared controls, tests and docs separately. / 报告真实往返、写入和分层代码差异，记录统计范围与命令。
- [ ] Update the four reference pages with routing, actual control semantics and evidence. Run `git diff --check`, review the branch independently under the user's delegation protocol, fix findings at their owning layer, and commit. / 更新双语文档，请独立审阅并修复后提交。
