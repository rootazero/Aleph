# Plugin Native Host Implementation Plan / 插件原生宿主实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal / 目标:** Run one native Pi command and one DSH Cordis tool through Aleph, with explicit approval, scoped results, and verified removal. / 通过 Aleph 运行真实 Pi 命令和 DSH Cordis 工具，验证批准、作用域、结果及撤回。

**Architecture / 架构:** Reuse Core's scoped instance, authorization, registration, and provider lifecycle. Pi uses its JSONL RPC and existing callable tooling; DSH uses its bounded profile and Aleph ACP Agent projection. Reuse Gateway process ownership for both. / 复用 Core 的实例、授权、注册及代际管理。Pi 使用 JSONL RPC 与现有 Callable；DSH 使用受限 profile 和已有 ACP Agent 后端。进程所有权复用 Gateway 实现。

**Tech Stack / 技术栈:** Rust, Tokio, provider bridge lifecycle, Pi RPC, DeepSeek Harness Cordis and ACP. / 复用 Rust、Tokio、Provider lifecycle、Pi RPC、Cordis 与 ACP。

**Spec / 设计:** [插件导入与原生宿主设计 / Plugin ingestion and native host design](../specs/2026-12-04-plugin-ingestion-native-host-design.md) · [静态阶段 / Static phase](2026-12-04-plugin-static-ingestion.md)

## Global Constraints / 全局约束

- Start after static phase QA and commit. Keep all changes on `refactor/plugins-compat`. / 静态阶段验收并提交后开始，继续使用同一隔离分支。
- Prepared packages must load offline. Bind approval to `PluginInstanceKey`, content, and the operator-selected host. Never install dependencies or run package scripts for discovery. / 仅使用离线可载入的预备包。批准绑定实例、内容和操作者选择的宿主。发现不装依赖或运行脚本。
- Existing static plugin behavior and non-plugin ACP permissions remain intact. Use explicit native approval and gated Capability admission, including completion. / 保留现有静态插件与普通 ACP 行为。原生调用及完成均须通过同一能力授权。
- Effective process permissions follow verified OS/host behavior. Record process reaping and state reclamation. Verify real Pi and DSH on macOS with pinned versions, no live credential use in fixtures. / 按实测报告宿主权限、退出和状态回收。macOS 固定真实宿主版本，夹具不使用真实凭据。
- English code comments; bilingual docs; applicable Linux and Windows results based on runs. / 英文注释和双语文档，跨平台结果以实际运行范围为准。

## File Map / 文件职责

| Files / 文件 | Responsibility / 职责 |
| --- | --- |
| `src/extension/native.rs`, `src/extension/manifest/adapter.rs`, `src/extension/manifest/adapters/{pi,dsh}.rs`, `src/extension/plugin_trust.rs` | Declare native inputs and enforce approved instance identity. / 原生声明与批准身份。 |
| `src/extension/{lifecycle,plugin_ops}.rs`, `src/extension/marketplace/mod.rs`, `src/gateway/handlers/plugins/{types.rs,handlers/manage.rs}` | Wire management and keep content update and restart behavior precise. / 管理、更新与重启连线。 |
| `src/gateway/native_plugin/{mod,pi,dsh}.rs`, `src/gateway/provider_process/mod.rs` | Own launched children, protocol bridges, and ephemeral host state. / 宿主进程、协议桥接和临时状态。 |
| `src/acp/{capability,incoming,session}.rs`, `src/capability/provider.rs` | Reuse Agent projection, typed per-session outcomes and lease admission. / 复用 Agent、结构化会话结果及调用租约。 |
| `qa/plugins/{run.sh,drive_native.py,fixtures/native/}`, `src/gateway/native_plugin/dsh_profile/` | Live isolated fixtures and the production Cordis profile component. / 上游宿主实机夹具及生产 Cordis profile 组件。 |
| `docs/reference/{FEATURE_LOCATOR,PLUGIN_SYSTEM,SUBSYSTEM_ROUTING}.md`, `docs/superpowers/runs/2026-12-04-plugin-native-host-receipt.md` | Verified native support and timings. / 原生支持及实测记录。 |

## Review Focus / 审阅重点

- A changed transitive dependency or symlinked external resource invalidates approval (B1). / 转移依赖和包外资源不可绕过批准。
- Host is publishing while the administrator withdraws approval, or a retired generation returns late (B2). / 授权并发撤回与过时代返回须正确处理。
- Pi emits a callback error before returning `handled`, or delayed notifications appear during reuse (B3). / `handled` 之前的错误和延迟通知须正确归属。
- DSH starts ACP with a missing approved tool, or receives a stale/foreign tool permission request (B4). / ACP 可启动但目标工具缺失，或权限请求属于其他代际时须拒绝。
- `plugin.update`, reload, and restart must never pick up changed native bits under old approval (B1/B2/B5). / 更新、重载及重启不能继承对已变内容的批准。

---

### Task 1: B1 · Normalize and approve prepared native packages / 规范化并批准预备包

**Files / 文件:** `src/extension/native.rs`, `src/extension/mod.rs`, `src/extension/manifest/{adapter.rs,adapters/{pi,dsh}.rs}`, `src/extension/plugin_trust.rs`, `src/gateway/handlers/plugins/{types.rs,handlers/manage.rs}`, `src/extension/marketplace/mod.rs`.

**Interfaces / 接口:** `NativeDeclaration` has variants `Pi { entry: PathBuf, commands: Vec<String> }` and `Dsh { bundle: PathBuf, tools: Vec<String> }`. `PreparedNativePackage::prepare(source: &Path, declaration: &NativeDeclaration) -> Result<PreparedNativePackage, String>` returns an owned, contained staged snapshot and content digest. `NativeApproval` binds instance, digest, configured host, and exact approved names. New optional request data enters existing plugin enable/disable/view messages. / 将有限原生贡献作为类型化声明，身份和允许清单始终绑定已有插件管理入口。

- [ ] Add `native_snapshot_fingerprints_loaded_dependencies`, `native_snapshot_rejects_external_resolution`, `static_enable_does_not_grant_native_start`, and `changed_native_update_rejected_before_disk_commit`. Assert dependency edits change digest, project data cannot write grants, package-root escape fails, and old approved bytes survive an attempted enabled update. / 固定依赖身份、作用域和出版前拒绝。
- [ ] Run `cargo test --locked -p alephcore --lib extension::native -- --test-threads=1` and the marketplace update regression. / 记录测试失败。
- [ ] Parse literal native candidates and keep ordinary static import side-effect-free. Prepare an owned copy using current containment and digest utilities, tightened to fail on unverified paths or runtime artifacts. Store/pick grants through Core's operator authorization state so installation and editing project configuration cannot grant execution. Approval applies to the exact snapshot launched, including transitively loaded artifacts and bridge/runtime identity. Apply the same requirements on restart. / 启动实际使用已校验快照。批准只由 Core 管理，静态安装不执行。
- [ ] Reuse `plugin.enable` for explicit native authorization and `plugin.disable`/trust revocation for withdrawal. Expose status through current plugin view, and check B1 content equality inside the scope update lock before replacing an enabled native package. / 在现有入口接通批准、状态、撤回及更新检查。
- [ ] Run `cargo test --locked -p alephcore --lib extension::` with B1 targeted results, then `qa/plugins/run.sh trust`, `scope`, and `marketplaces`. Commit `feat(plugin): bind native approval to a prepared package`. / 验证后提交。

### Task 2: B2 · Attach a managed provider to the plugin lifecycle / 连接受监管的插件 Provider

**Files / 文件:** `src/extension/{lifecycle,plugin_ops}.rs`, `src/gateway/native_plugin/mod.rs`, `src/gateway/mod.rs`, `src/gateway/provider_process/mod.rs`, `src/capability/provider.rs`.

**Interfaces / 接口:** Bridge belongs to `PluginInstanceKey`, uses existing `ProviderHandle` call admission/completion and `ProviderTransport::Bridge`. A prepared backend yields `NativeHostMount::Pi` or `NativeHostMount::Dsh`; mount owns the provider handle, settled process, and state directory. `NativeHostMount::stop(self, deadline: Instant)` uses `ManagedProviderProcess::stop`. / 以已有 Provider 句柄为唯一准入与完成边界，宿主持有进程和状态。

- [ ] Add `revocation_during_ready_prevents_publish`, `failed_reload_keeps_the_approved_host`, `disable_reclaims_process_and_rejects_late_result`. Use deterministic delays and a child plus grandchild fixture. Assert owner/lease no longer admit calls after disable starts, result completion rejects old generation, and both process IDs and state directory are gone. / 覆盖准备竞态、重载失败及停止回收。
- [ ] Run `cargo test --locked -p alephcore --lib gateway::native_plugin -- --test-threads=1` and provider tests before implementation. / 记录相关回归失败。
- [ ] Reuse Guardian/process group/Job startup and stop. Build candidate under an isolated environment with fixed executable, explicit arguments, no shell, and filtered inherited variables. Keep old mount on candidate error only while it remains approved, and verify latest key, generation, and content before publishing. / 复用进程管理，明确旧代保留及提交条件。
- [ ] Wire Core unload/disable/revoke and shutdown through closed admission, cancellation, retire/completion check, bounded process stop, and state removal. Check native update content guard after any concurrent lifecycle change. / 连通完整撤回顺序和并发更新检查。
- [ ] Run `cargo test --locked -p alephcore --lib capability::provider`, `gateway::provider_process`, and `gateway::native_plugin` with separate filters. Commit `feat(plugin): manage native host lifecycle through provider leases`. / 通过三个筛选器后提交。

### Task 3: B3 · Invoke a real Pi command / 调用真实 Pi 原生命令

**Files / 文件:** `src/gateway/native_plugin/pi.rs`, `src/gateway/native_plugin/mod.rs`, existing scoped tool/capability registration, `qa/plugins/{run.sh,drive_native.py,fixtures/native/pi/}`.

**Interfaces / 接口:** Pi adapter uses `get_commands` and `prompt` over its owned JSONL connection. Expose a `CapabilityKind::Tool` with a bounded `args` string, deterministic approved command identity, and serialized `{status, notifications}` result. Internal `PiCommandOutcome` keeps terminal status separate from notifications. / 复用 Tool Capability，输出有界通知和完成状态。

- [ ] Add `handled_with_command_error_fails`, `unrelated_notification_is_not_the_next_result`, and `rejects_unlisted_and_cross_scope_commands`. Use protocol frames with `extensionPath: "command:<name>"`, wrong response IDs, and a timed-out invocation. / 用真实协议形状固定错误分类和串扰预防。
- [ ] Run `cargo test --locked -p alephcore --lib gateway::native_plugin::pi -- --test-threads=1`. Run the new `qa/plugins/run.sh native-pi` with explicit `ALEPH_QA_PI` executable. Confirm current empty capability or absent route is detected. / 确认测试捕获未接通行为。
- [ ] Launch fixed Pi in RPC mode with isolated settings, explicit extension, and no ambient extensions/tools/session. Match `get_commands` source and name to B1's approval. Admit one request at a time, enforce request ID and command completion, and retire ambiguous hosts. Discard notifications except those attributed per the spec, using the fixture's call marker for deterministic data. / 收口真实 Pi RPC 及结果。
- [ ] Register through existing scoped Capability tool callable and complete with the B2 lease. Test from the project's agent/router with a real extension callback emitting its marker and a failing variant. Exercise admitted discovery, scope refusal, disable with one call in flight, and process/state cleanup. / 使用真实 Agent/工具入口验证执行和撤回。
- [ ] Run the Pi Rust tests plus `qa/plugins/run.sh native-pi` and `visibility`. Commit `feat(plugin): invoke approved Pi commands through scoped capabilities`. / 通过实机与回归后提交。

### Task 4: B4 · Run and observe a real DSH Cordis tool / 运行并观测真实 DSH Cordis 工具

**Files / 文件:** `src/gateway/native_plugin/{dsh.rs,dsh_profile/}`, `src/acp/{capability,incoming,session}.rs`, `qa/plugins/{run.sh,drive_native.py,fixtures/native/dsh/}`.

**Interfaces / 接口:** Use `AcpSession::{initialize,create_acp_session,prompt}` and the existing ACP Agent capability backend, with a scoped adapter variant mounted by B2. Add `NativeAcpToolOutcome { session_id, tool_call_id, name, status, content }` with bounded text and correlated lifecycle updates. Keep other ACP callers' text path and permission policy. / 复用会话和 Agent 投影，原生路径附带独立结构化工具结果。

- [ ] Add `bridge_requires_registered_approved_tool`, `guard_refuses_unapproved_tool_before_body`, and `native_permission_requires_active_session_and_generation`. Use mock valid/foreign/late ACP lifecycle frames in Rust. In the DSH fixture use `defineTool`, an unapproved fixture tool, and a local deterministic model server to request both and prove only the approved body executes. / 验证发布、授权和模型工具执行的因果关系。
- [ ] Run `cargo test --locked -p alephcore --lib gateway::native_plugin::dsh -- --test-threads=1` and `qa/plugins/run.sh native-dsh` with `ALEPH_QA_DSH`. Record current missing proof or route. / 先记录未接通的验证结果。
- [ ] Prepare an offline profile with the approved bundle and repository-owned Cordis adapter component. Verify registered definitions through the actual scope-aware `ctx.tools.getAll(scope)` and install monotonic `ctx.tools.guard` before admission. Use a bounded readiness channel with a host-generated launch ID and bind it to the B2 startup; missing or substituted tools and guard setup failure reject publication. / 绑定包工具及 profile 就绪证据，安装执行 guard 后才发布。
- [ ] Run the ACP transport on the existing managed child's stdio. Mount a scoped Agent descriptor. Keep native permissions deny-by-default for unbound requests and allow only operations already covered by the admitted scope/generation and profile allowlist. Forward structured tool terminal outcomes on authorized Agent calls and reject stale results. / 复用 ACP 协议和 Agent，确保生产调用可见工具终态。
- [ ] Verify `qa/plugins/run.sh native-dsh` drives real `dsh acp`, receives correlated `tool_call`/`tool_call_update` evidence, checks denial, then proves process exits and state is removed. Run `cargo test --locked -p alephcore --lib acp::`, `qa/plugins/run.sh dsh`, and `subagent`. Commit `feat(plugin): expose approved Cordis tools through a scoped ACP agent`. / 实机验证并保留既有 ACP/MCP 行为后提交。

### Task 5: B5 · Close the production verification and docs / 完成生产验证与文档

**Files / 文件:** `qa/plugins/{run.sh,drive_native.py}`, `docs/reference/{FEATURE_LOCATOR,PLUGIN_SYSTEM,SUBSYSTEM_ROUTING}.md`, `docs/superpowers/runs/2026-12-04-plugin-native-host-receipt.md`.

**Interfaces / 接口:** B1–B4 normal management and invocation routes. / 使用前四项提供的生产管理和调用入口。

- [ ] Verify both real-host scenarios with isolated state, explicit approval, same-ID project isolation, normal reload, invalid candidate, approval revocation, stopped process tree, disable-before-content-update, and restart with changed content. Require zero stale invocation results, no profile temp directories, and documented capability presence after each state change. / 两条真实宿主链从安装到重启和清理逐项验收。
- [ ] Run `cargo fmt --all -- --check`, `git diff --check`, relevant plugin/provider/ACP tests, server/CLI builds, and affected static QA. Repeat at least nine successful startup/invoke/stop trials per host, isolate compile, and record medians and ranges. Report baseline as unsupported for native operations, list actual upstream versions and platform outcomes, and compare static benchmarks across the final branch. / 实测原生时间、重跑静态回归并记录平台结果。
- [ ] Update the final bilingual support matrix, Core authorization, prepared-package format, call paths, typed errors, ceilings and verification recipes. Check relative links, final branch and commit range, and installed evidence hashes. Commit `docs(plugin): record verified native host behavior`. / 校对用户文档、验收证据与分支提交。
