# NSH Browser settings restoration implementation plan / NSH 浏览器设置恢复实施计划

> **For agentic workers:** Use superpowers:subagent-driven-development or superpowers:executing-plans. Follow the operator's delegation rules. Read the approved spec and work in `.worktrees/nsh-browser-settings`.

**Goal / 目标** — Restore automatic read and save, grouped browser settings, and runtime navigation while retaining all current editable fields and Browser Capability activation. 恢复自动读取与保存、浏览器设置分组和运行时导航，保留全部现有可编辑字段和浏览器能力启停。

**Architecture / 架构** — Keep the scoped Panel SDK and the `browser_config` family. Merge field updates in Rust Core and render the same NSH TSX page in Web and desktop. 沿用有作用域的 Panel SDK 和 `browser_config` 方法族。Rust Core 合并字段变更，Web 与桌面渲染同一 NSH TSX 页面。

**Stack / 技术栈** — Rust, Tokio, Serde, NSH TSX, Playwright.

**Spec / 设计** — [Approved design / 已确认设计](../specs/2026-12-06-nsh-browser-settings-restoration-design.md).

## Global constraints / 全局约束

- Base implementation on `41a93bd59` and use `4cc118298` as the historical behavior reference. The current branch owns all changes. 当前实现从 `41a93bd59` 起步，历史行为以 `4cc118298` 为准，变更留在本分支。
- Keep the existing wire method names, full update calls, Gateway authorization, idempotency, and Capability activation. Use existing NSH controls and responsive shell. 保留 RPC 名称、整页旧调用、Gateway 授权和幂等、Capability 启停以及 NSH 共享外壳。
- Baseline `just panel-tsx-test` passed 296 NSH tests and 51 Web host tests. Compare equivalent workflows and disclose what a measurement covers. 基线通过 296 项 NSH 测试和 51 项 Web 宿主测试。以等价流程对照并说明测量范围。

## Review focus / 审阅要点

| Case / 场景 | Owner / 对应步骤 |
| --- | --- |
| An empty list clears a previously saved list. Omission preserves it. / 空列表清除原值，省略字段保留原值。 | 1 |
| Two stale windows save independent fields. Each field survives. / 两个窗口以旧读模型编辑独立字段，两项均保留。 | 1, 3 |
| A candidate refused before persistence leaves config as read previously. / 预检拒绝后，内存与磁盘保留先前值。 | 1 |
| A lost reply and a late receipt cannot trigger a replay or discard a draft. / 丢失及迟到回执不会触发重复写入或丢弃另一项草稿。 | 2 |
| Runtime refusal, an unsupported entry, and a missing entry produce distinct readiness outcomes. / 查询拒绝、不支持和缺少运行时记录产生对应的就绪提示。 | 2, 3 |

## Task 1. Field-level configuration updates / 按字段写入配置

**File / 文件** — `src/gateway/handlers/browser_config.rs`. Keep `handle_get` and `handle_update` signatures. Add a deserialization type named `BrowserConfigUpdate` scoped to the handler with the same writable flat wire keys. Retain `BrowserConfigResponse` as the read projection. 保留 handler 签名。用 `BrowserConfigUpdate` 反序列化现有扁平字段，用 `BrowserConfigResponse` 投影读取结果。

- [x] Add handler regressions that send `{nav_timeout_secs: 43}` and `{action_timeout_secs: 17}` as two sparse writes and read back `43` and `17`. Check retention of omitted values, explicit `blocked_domains: []` after seeding a list, and `INVALID_PARAMS` for an empty write or a submitted zero timeout. Keep the full payload tests running. 新增稀疏写入、清空列表、空修改、非法超时与旧载荷回归。
- [x] Add `provider_preflight_rejection_preserves_browser_configuration` using `BrowserProviderRuntime::new` and the missing-revision setup in `src/config/patcher.rs`'s browser policy test. Assert `INVALID_PARAMS`, original `handle_get` values and unchanged isolated file contents. 用现有 Provider 测试装置检查预检拒绝回滚。
- [x] Confirm the previous request shape rejects a sparse update. The first WSS preflight against the cached pre-change Gateway returned `Invalid params: missing field headless`. The new Rust regressions were added after implementation. 用旧版 Gateway 的 WSS 预跑确认稀疏写入被拒绝。Rust 回归用例在实现后补入。
- [x] Deserialize the sparse request, apply present fields to a candidate, and run existing browser validation. Use only fields present to update or create `default` and `user` profiles. Preflight the candidate before assigning it to shared state. Preserve incremental save rollback, the change event, and provider reconciliation. 对候选值应用稀疏更新并复用现有校验、保存与运行时应用逻辑。
- [x] Rerun the targeted Rust tests and `git diff --check`. 复跑定向 Rust 测试及差异检查。

## Task 2. Restore the shared settings view / 恢复共享设置页面

**Files / 文件** — `interfaces/panel/shell/GatewayBrowser.tsx`, `interfaces/panel/shell/Settings.tsx`, and `interfaces/panel/App.test.tsx`. The page consumes `BrowserConfigResponse`, `runtimes.list`, the existing update receipt, and the `PanelModel.browserDrivers()` and `PanelModel.browserRequiredRuntimes(driver)` projections. 页面复用 Core 读值、现有回执和 Rust 导出的 driver 投影。

- [x] Extend the Browser case in `App.test.tsx`. Opening the route should issue one config read and one runtime list. Selecting a driver or committing a timeout must write only that editable field plus the idempotency key. Capture invalid, delayed, refused, and lost replies. Assert another control retains its draft, the ambiguous write requires readback, and an unsupported runtime is excluded from the missing list. 先写交互回归，覆盖初读、稀疏写入、草稿、结果未知及运行时判断。
- [x] Use one title and four accessible groups. Reuse `PANEL_CARD`, reusable settings controls, and `RadioGroup`, `Radio`, and `Switch` from NSH. Preserve all eleven editable fields and bilingual descriptions. Give multiline domains one entry per line. Show per-field validation and commit results. 复用共享控件，恢复四组与十一项设置，补齐中英文状态。
- [x] Mount the reads on page entry. Use one writable field per commit and a pending state for that field. Keep uncommitted text separate from confirmed values. Use `sdk.active()` before applying received state. Keep the transport failure refresh path. Connect the runtime link through the existing Overview section API and close the Settings view using its existing shell state transition. Restore only the Browser page; retain shared rail logic. 页面进入时读取，字段独立提交，沿用连接生命周期和概览运行时路由。
- [x] Run the Panel checks and confirm the existing Capability control and mobile settings navigation still pass. The verification record lists the exact test invocations. 跑共享套件并核对启停及窄屏路由，验收记录列出实际测试命令。

## Task 3. Verify the packaged panel and update references / 验收打包 Panel 并校对文档

**Files / 文件** — `qa/nsh_s2_shell/tls_query_handoff.{cjs,py}`, `qa/nsh_s2_shell/README.md`, `docs/reference/FEATURE_LOCATOR.md`, and `docs/reference/BROWSER_PROVIDER.md`.

- [x] Adapt `verifyBrowserSettings` for the automatic read. Assert zero writes for timeout `0`, then submit `43` from the input. Inspect the receipt, sparse wire payload, fresh read, and persisted TOML. Keep unrelated fields at their initial values and test a second window editing another field. Compare config and Capability activation requests, and verify the existing Gateway operator gate rejects an underprivileged session. 用真实回放核对非法值、写入回执、稀疏载荷、重新读取与跨窗口编辑。检查配置与能力启停各自的请求，并验证 Gateway 拒绝权限不足的连接。
- [x] Run `just panel-tsx-web` and exercise `qa/nsh_s2_shell/tls_query_handoff.py <server> <web-package> <out> native <width> --external-assets --browser-settings` at widths `1100` and `390` with an isolated Gateway built for the branch. Check real transport authorization and capture desktop evidence if the host supports the native route. Record the command, number of attempts, and verification limits. 打包共享 Web Panel，在隔离 Gateway 上验证双宽度并记录运行环境；本机支持时验证原生路由。
- [x] Compare the number of explicit load/save actions and request counts for the same configuration change. Report timing only if repeated runs exercise the same operation. Update the Browser Provider reference, Feature Locator §3.12, and QA instructions. 对照同一操作的显式步骤和请求次数，按结果更新参考文档及复跑入口。
- [x] Run `git diff --check` and review the combined diff independently. Resolve findings, rerun affected checks, refresh the structural graph, and commit the Core, Panel, QA and reference changes together on `restore/nsh-browser-settings`. 审阅整个差异，修复并复验问题，刷新结构图谱，将 Core、Panel、验收和参考文档一并提交到隔离分支。
