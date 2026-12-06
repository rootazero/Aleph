# NSH Browser Settings Implementation Plan / NSH 浏览器设置实施计划

> Use independent worktrees for the Core and Panel tasks. Integrate both before the real-Gateway candidate run. / Core 与 Panel 使用独立工作树，合并后运行真实 Gateway 候选验收。

**Goal / 目标** — Restore the complete automatic browser settings experience on both NSH hosts. / 在两种 NSH 宿主上恢复完整的浏览器设置和自动保存。

**Architecture / 架构** — A sparse update on the existing admin RPC preserves unrelated settings and uses the existing reconciliation receipt. A single shared NSH TSX page projects that state. / 在现有管理员 RPC 上按字段更新，保留无关配置及现有应用回执。使用同一份共享 NSH TSX 页面。

**Tech stack / 技术栈** — Rust, serde, Tokio configuration lock, NSH TSX, Desktop IPC, NSH Web, Playwright.

**Spec / 设计** — [Browser settings design / 浏览器设置设计](../specs/2026-12-06-nsh-browser-settings-design.md).

## Global constraints / 全局约束

Preserve legacy full requests, admin authorization, Capability activation, and Rust Core ownership. Historical checks use `4cc118298`; measured pre-change checks use `e00507d76`. / 保留旧整页请求、管理员授权、Capability 启停及 Rust Core 的状态权威。历史参照为 `4cc118298`，改前实测基线为 `e00507d76`。

## Review focus / 审阅重点

- Concurrent edits to distinct fields, explicit clearing, and legacy clients missing credential switches. / 并行修改不同字段、清空列表及旧客户端省略凭据开关。
- Invalid or mixed wire payloads and memory rollback if preflight or persistence fails. / 无效或混合请求，以及预检或持久化失败时的内存一致性。
- Hydration and scope changes must never send writes or let stale replies replace new drafts. / 读取及连接切换不得触发写入，旧回执不得覆盖新草稿。
- A denied edit stays retryable and a timed-out write is read back once without replay. / 拒绝修改后可重试，写入超时后仅回读一次。
- Editing a scope with unsupported runtimes or an existing private-network policy preserves accurate feedback and policy state. / 运行时不受支持时仍准确反馈，保留已有私有网络策略。

## 1. Core RPC / Core RPC

Files / 文件 — `src/gateway/handlers/browser_config.rs`.

- [x] Test concurrent patches `{ "nav_timeout_secs": 43 }` and `{ "blocked_domains": ["example.test"] }` and assert that both appear on readback with all other policy fields preserved. Assert that `false` and `[]` apply and that empty, null, mixed, unknown and out-of-range patches are rejected. / 测试两个补丁并行提交和完整回读，包括显式关闭、清空及无效请求。
- [x] Implement an explicit patch request on `handle_update`. Merge only present writable fields under the config write lock. Preserve legacy shape, absence semantics and the existing response. Build the desired provider state and preflight before exposing the updated in-memory configuration. / 实现显式补丁，锁内只合并已提交字段，保留旧契约和响应，预检通过后再更新内存配置。
- [x] Run `cargo test --locked -p alephcore --lib gateway::handlers::browser_config::tests` and record the result. / 运行 Core 测试并记录结果。

## 2. Shared Panel / 共享 Panel

Files / 文件 — `interfaces/panel/shell/GatewayBrowser.tsx`, `interfaces/panel/shell/Settings.tsx`, `interfaces/panel/App.test.tsx`, existing shared Rust UI bindings as needed. / 如需运行时依赖映射，沿用共享 Rust UI 绑定。

- [x] Cover automatic loading, single field writes, timeout validation, multiline domains, failure and recovery, runtime OS support and navigation through the App entry. / 从 App 入口覆盖自动读取、字段写入、校验、多行、失败恢复、运行时和导航。
- [x] Restore the four groups and apply the spec's connection, draft, feedback and runtime rules. Remove the manual load/save path and full-snapshot serialization. / 恢复四组布局和连接、草稿、保存回执、运行时处理，移除手动加载及整页序列化。
- [x] Run `nsh check interfaces/panel` and `just panel-tsx-test`. / 运行 NSH 检查及 Panel 测试。

## 3. Real hosts and integration / 实机与集成

Files / 文件 — `qa/nsh_s2_shell/tls_query_handoff.cjs` and focused Browser settings acceptance using existing Desktop and Gateway fixtures, `docs/reference/{FEATURE_LOCATOR,BROWSER_PROVIDER,DESKTOP_SHELL}.md`, and the run receipt under `docs/superpowers/runs/`.

- [x] Update the Gateway Browser scenario to exercise auto-load and field-level saves. Drive actual NSH Desktop IPC and NSH Web with matching isolated config and one valid/invalid timeout, browser layout, policy preservation, readback and authorization. / 更新 Gateway 浏览器流程，两端用隔离配置验证布局、有效和无效超时、规则保留、回读及授权。
- [x] Report baseline and candidate RPC counts, comparable timings and production LOC. Record the number of observations and build/host identities, and distinguish measured changes from goals. / 记录构建、宿主及样本数量，比较两版 RPC、耗时和生产行数。
- [x] Run the combined verification, review the diff, update reference documentation, and commit to `nsh/restore-panel-browser`. / 运行集成验证与审阅，更新参考文档并提交隔离分支。
