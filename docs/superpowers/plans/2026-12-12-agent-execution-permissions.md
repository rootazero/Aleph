# Agent Execution Permission Implementation Plan / Agent 执行权限实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal / 目标** — 保留旧配置的授权结果，统一 Core 工具权限解释，打通 Panel 选择器、GUI `/tier` 和 TUI 会话档位读回。 / Preserve legacy authorization, unify Core permission explanations, and connect the Panel picker, GUI `/tier`, and TUI tier readback.

**Architecture / 架构** — Core 继续管理档位目录、会话存储及 Capability 调用裁决。Panel 让点选和命令汇入现有会话选项更新流程。优化策略匹配前先测各回合实际查找量。 / Core retains the catalog, persistence, and Capability invocation decisions. Both Panel inputs use the existing session-option flow. Measure observed per-turn lookups before adopting a matcher optimization.

**Tech Stack / 技术栈** — Rust, Cargo, NSH TSX, Gateway JSON-RPC, ratatui.

**Spec / 设计** — [Agent 执行权限兼容重构 / Agent Execution Permission Refactor](../specs/2026-12-12-agent-execution-permissions-design.md) (`911d377dc0`).

## Global Constraints / 全局约束

- 在 `.worktrees/agent-execution-permissions` 的 `codex/agent-execution-permissions` 上工作。 / Work on `codex/agent-execution-permissions` in `.worktrees/agent-execution-permissions`.
- 保留 Global → Agent → Channel 合并顺序、策略序列化、Skill 预授权生命周期、子代理及恢复上限、独立 `tools.invoke` 入口、审批与 Capability 作用域。 / Preserve composition order, policy serialization, skill pregrant lifetime, child and resume ceilings, independent `tools.invoke` admission, approval, and Capability scope.
- 先将适用的工具名规则合并。裁决依次检查 Plan 硬拒绝、合并后的显式规则、合并后的默认动作与档位收紧。 / Merge applicable tool-name rules first. Evaluate the Plan denial floor, merged explicit rule, merged default, and tier tightening in precedence order.
- 会话档位通过现有 `sessions.patch` 和 `session_tiers` 目录管理。`default` 清除覆盖。切换无需重启，Core 下一次解析回合权限时应用。 / Use `sessions.patch` and the `session_tiers` catalog. `default` clears the override. Apply at the next turn's permission resolution without a restart.
- 中文与英文文档并列，代码注释用英文。每个提交保留对应测试结果。 / Keep docs bilingual and code comments in English. Record the verification for each commit.

## Review Focus / 审阅重点

1. 旧 glob 组合在默认值夹紧后仍拒绝已复现样例（任务 1、4）。 / Legacy glob composition still denies the reproduced sample after default clamping (Tasks 1, 4).
2. Plan 与配置同时拒绝时，说明指出退出 Plan 后仍生效的配置（任务 1）。 / Policy remains the explanation when it would also deny outside Plan (Task 1).
3. 排队的会话切换、失败写入或重连不能把另一个会话的值显示为当前选项（任务 2、3）。 / Late updates, refusals, and reconnects preserve the current conversation's selection (Tasks 2, 3).
4. 草稿中点选或命令选择的档位在第一条真正发送的消息中只写入一次（任务 2）。 / The draft choice is carried only by the first real message (Task 2).
5. 低查询量回合、无 glob 策略和过大或无法编译的模式保留原结果与低成本路径（任务 4）。 / Low-query turns, no-glob policies, and oversized or uncompilable globs preserve decisions and a low-cost path (Task 4).

---

### Task 1 — Share Core decisions and explanations / 统一 Core 裁决与解释

**Files / 文件** — `src/config/types/policies/{exec_tier,mod,tool_permissions}.rs`, `src/tools/scoped/{builder,gate_chain,tests}.rs`. Verify callers in `src/tools/scoped/dispatch.rs`, `src/gateway/execution_engine/{turn_permissions,slash_command}.rs`, and `src/gateway/handlers/tools_invoke.rs`.

**Interfaces / 接口** — Consumes `ToolPermissionsConfig::explain(&self, tool_name: &str) -> Option<PermissionMatch<'_>>` and `ExecTier::rule_for(self, facts: ToolFacts<'_>) -> Option<PermissionAction>`. Produces crate-private `permission_decision<'p>(permissions: Option<&'p ToolPermissionsConfig>, tier: Option<ExecTier>, facts: ToolFacts<'_>) -> PermissionDecision<'p>`. The decision carries `action: PermissionAction` and source `PermissionSource<'p>` (`TierFloor`, `Explicit(PermissionMatch<'p>)`, `Default`, `TierTightening`). Retain the public `effective_permission` action projection. `ScopedToolService::permission_decision_for_descriptor(&self, name: &str, descriptor: Option<&ToolCapabilityDescriptor>) -> PermissionDecision<'_>` uses the same input as the existing action helper. Represent the side-question floor in that decision with an explicit source distinct from the tier floor.

- [ ] 在现有 Core 单测中增加 `configured_ask_default_reports_policy`、`legacy_composed_glob_stays_denied` 和 `typed_permission_action_matches_legacy`。 / Assert `assert_eq!(rule.id(), "policy_ask")` for default Ask, while a tier-raised Ask reports `tier_raised`. Assert each layer allows `catalog_read` with `catalog_* = Allow` and defaults Deny, Ask, Allow, and the legacy composition denies it. Compare action for every default × tier × matching rule combination against the current decision ordering. Extend `an_operator_deny_survives_the_plan_and_still_reports_itself` to check the merged rule, and keep `a_side_question_refusal_names_itself_not_the_plan_handoff`.
- [ ] 运行 `RUST_MIN_STACK=33554432 cargo test --locked -p alephcore --lib configured_ask_default_reports_policy`，记录旧代码的 `tier_raised` 断言失败。 / Record the old `tier_raised` failure.
- [ ] 实现类型化裁决。 / Keep the hot Plan floor short circuit and side-question fence. Use `Explicit` for exact and glob rules, `Default` when a tier ties the configured action, and `TierTightening` only when it changes the action. Keep the policy action path allocation-free. Existing action-only callers use the projection. Derive a configured default Ask rule with the existing `policy_ask` ID and appropriate wording. Resolve the restore-tier decision only when determining whether Plan alone denied, and remove the standalone repeated explicit-match lookup. Keep tool-declared, gate-removal and argument-level confirmation precedence.
- [ ] 运行 `RUST_MIN_STACK=33554432 cargo test --locked -p alephcore --lib -- --skip browser::live::issuer::tests::permissions_narrow_without_implicitly_adding_frames_and_ttl_clamps permission exec_tier gate_chain scoped::dispatch configured_ask_default_reports_policy legacy_composed_glob_stays_denied typed_permission_action_matches_legacy`。 / Expect the 212 baseline selection and regressions to pass. Run `cargo fmt --all -- --check`, `git diff --check` and commit `refactor: unify tool permission decisions and reasons`.

### Task 2 — Wire both Panel controls / 连线 Panel 双入口

**Files / 文件** — `interfaces/panel/modules/Chat.tsx`, `interfaces/panel/modules/chat/ChatSessionOptions.tsx`, and `interfaces/panel/App.test.tsx`. Reuse `interfaces/panel/modules/chat/{sessionModes,modeCommands}.ts` patterns. Keep tier-specific code with the composer if a separate file adds no reuse.

**Interfaces / 接口** — Consume Core `config.get_tool_permissions { session_tiers, exec_tier }`, `sessions.patch { session_key, metadata: { exec_tier: string | null } }`, and the existing `chat.history` response plus `stream.session_updated`. Use the existing `selectSessionOption("exec_tier", value): Promise<boolean>` for both controls. Let the composer request that the existing tier popover open. Auto, Ask, Full, Plan and the inherited tier label come from shared catalog/label handling used by both entry points. Keep presentation locale-specific.

- [ ] 增加 Panel 场景 `execution tier selector and slash command share the same selection`。 / Click Auto, enter `/tier`, assert Auto is selected, then submit `/tier plan` and assert the picker shows Plan. Send `/tier default` and assert both the inherited label and `metadata.exec_tier === null`. Assert no `chat.send` for any command. Run `nsh test --filter 'execution tier selector and slash command' interfaces/panel/App.test.tsx` to record the missing handler.
- [ ] 增加最小回归场景。 / For `/tier invalid`, an attachment, and a rejected RPC, assert the current selection stays intact and the draft is retained. For `/tiered`, assert ordinary `chat.send`. For a fresh draft, assert no `sessions.patch`, assert the selected `exec_tier` in the first real `chat.send`, confirm persistence, and assert that a second send omits the override. Delay a response across a conversation change and assert it cannot change the destination selection or clear its draft. Emit `stream.session_updated`, then reconnect with a different stored tier, and assert both surfaces read the acknowledged value. Use the existing busy and queue fixtures to keep the command local and prevent it being enqueued as chat.
- [ ] 实现输入、弹窗与读回。 / Intercept `/tier` with exact token boundaries before ordinary or queued submit. Read and validate literal values against Core's catalog; `default` sends `null`. A bare command opens the same popover as the composer trigger. Route external tier refresh through the existing history-read path with the relevant conversation generation guard, and keep the local draft separate until persistence. Consume a successful command with the existing draft-revision guard.
- [ ] 运行 `nsh test interfaces/panel`、`nsh check interfaces/panel` 和 `node --test interfaces/panel/web/host.test.mjs`，提交 `feat(panel): sync tier command and composer picker`。 / All three commands and `git diff --check` pass before committing.

### Task 3 — Refresh TUI tier from Core / TUI 读回 Core 档位

**Files / 文件** — `interfaces/tui/src/tui/{mod,commands}.rs`, `interfaces/tui/src/tui/app/{mod,tests}.rs`. Use the existing event and history behavior, including `session_mode_from_history` and `AppState::apply_mode_snapshot`.

**Interfaces / 接口** — Consume `SessionSnapshot::{session_key,mode,fixed_mode,exec_tier}`. Extend the existing mode-refresh projection to include `exec_tier`; use a name that reflects the merged fields. `/tier` retains `sessions.patch` and its help syntax.

- [ ] 增加 `session_knob_readback_refreshes_exec_tier_without_replacing_unrelated_state`。 / Start with Ask and an existing snapshot. Apply a same-session snapshot with Plan and assert `assert_eq!(state.session_knobs().exec_tier, Some("plan"))` and unchanged other snapshot fields outside the refresh projection. Apply `None` and assert inheritance. Apply a different session snapshot and assert the active selection stays the same. Run `cargo test --locked -p aleph-tui --lib session_knob_readback_refreshes_exec_tier` to see the old projection fail.
- [ ] 应用确认读回。 / Extend the scoped refresh projection, including `null` tier, and make an accepted `/tier` write supersede stale in-flight readback using the same revision discipline. On failure retain the last known tier. Reuse the session update event with confirmed session identity.
- [ ] 运行 `cargo test --locked -p aleph-tui --lib`，提交 `fix(tui): read back the conversation execution tier`。 / All TUI unit tests and `git diff --check` must pass.

### Task 4 — Measure and ship only a proven matcher change / 实测匹配器后决定是否落地

**Files / 文件** — `src/config/types/policies/tool_permissions.rs` and `src/approval/config.rs` own policy and glob evaluation. `src/gateway/execution_engine/turn_permissions.rs` and `src/tools/scoped/{mod,builder}.rs` own the built policy and pregrant baseline used by callers. Experiment under ignored `target/permission-evidence/`; preserve a reproducible benchmark recipe and results in `docs/superpowers/runs/2026-12-12-agent-execution-permissions.md`.

**Interfaces / 接口** — Preserve exact, glob and default semantics through the Task 1 decision. Use existing glob syntax conversion for both candidates. The experiment may add `pub(crate) fn compile_permission_matcher(&self) -> Option<CompiledPermissionMatcher>` on `ToolPermissionsConfig` with `CompiledPermissionMatcher::explain(&self, tool_name: &str) -> Option<PermissionMatch<'_>>` only if measurement justifies its own lifetime. A compiled matcher owns immutable inputs for that policy, including the exact entries that take precedence. Keep serialized config and public merge signatures unchanged.

- [ ] 跑独立锁定基线并测正常回合查找数量。 / Use the existing release probe with the repository lock, 31 samples at 0/8/32/64 rules, 2,000 queries or 500 merges per sample, and add cold, first-call and preparation cohorts. Instrument the existing Core scoped-service/turn tests with a temporary counter, exercise ordinary turns and short direct calls, and record observed lookups per build with their fixture names. Keep counters outside production commits.
- [ ] 用相同输入比较有界逐规则预编译与集合匹配，或在第一个候选胜出时复核其构建成本。 / Run deterministic input permutations and compare winning pattern, exact flag and action against legacy. Include exact metacharacter-bearing names, overlapping rules, invalid/oversized patterns, default-only and equal-action ties. Verify legacy composed `catalog_read`, skill pregrant baseline, and fallback after excessive compilation. Use p50/p95 measurements and observed lookups to calculate whether construction amortizes. Keep the existing low-query path and a compatibility fallback whenever compilation fails.
- [ ] 只有达到条件才接线。 / Adopt a candidate only when the median and tail improve on the relevant observed workload after charging preparation, while the low-query/no-glob cohort keeps the baseline fast path. Move scoped callsites together, remove duplicate logic after migration, and rerun the Task 1 Core tests. If experiments fail this criterion, retain the existing matcher and record measurements. Commit any justified change as `perf: reduce repeated tool permission matching cost`.

### Task 5 — Verify and correct the references / 联合验收与参考文档校对

**Files / 文件** — `docs/reference/{FEATURE_LOCATOR,SECURITY}.md`, `docs/superpowers/runs/2026-12-12-agent-execution-permissions.md`. Use `src/gateway/handlers/session/db_handlers/modify.rs` and existing Gateway session fixtures for server wire checks, plus the Panel and TUI fixtures above.

- [ ] 通过正常会话入口验证一个保存会话的 `/tier auto` → Panel 显示 Auto → 选择 Plan → TUI 显示 Plan → `/tier default` 往返。 / Use a local isolated Gateway or its real dispatch integration fixture with two authorized subscribers. Verify the two consumers redraw from confirmed events, default returns JSON `null` or absent, and a subsequent turn resolves the persisted choice. Include rejection of an invalid tier and a foreign session from the existing handler fixtures. Verify a change affects the next resolved turn while a captured in-progress decision is preserved.
- [ ] 运行任务 1 的 Core 范围、任务 2 的 Panel 验证和任务 3 的 TUI 验证。 / Record pass counts, independently rerun the known browser failure on the original baseline and candidate, and record the exact failure as pre-existing only if both reproduce. Include actual latency populations, preparation cost, lookup counts, source line delta and limitations in the receipt. Run `cargo fmt --all -- --check` and `git diff --check`.
- [ ] 用当前代码校对 `FEATURE_LOCATOR.md` §5.2、§5.12 与 `SECURITY.md` 档位概览，覆盖实际合并入口、精确规则的参数闸、Plan 与 UI 生效时点。 / Link to actual production paths, record only features verified by the final checks, and commit `docs: document agent permission behavior and verification`.
