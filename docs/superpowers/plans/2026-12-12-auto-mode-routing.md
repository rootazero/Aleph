# Auto mode routing implementation plan / Auto 模式路由实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Default personal conversations to Auto and keep every manual choice. 个人会话默认 Auto，保留手选。

**Architecture:** Core resolves the choice and takes a scoped snapshot of installed mode capabilities. One model call selects a concrete mode before tool assembly. Core 选择模式，Zahir 管租约，薄 Harness 只执行。

**Tech Stack:** Rust, Tokio, Serde, NSH TSX, SQLite.

**Spec:** [Approved design / 已确认设计](../specs/2026-12-12-auto-mode-routing-design.md)

## Global Constraints / 约束

- Preserve fixed Work for teams and the four workflows. Mode selection never changes authorization. 团队固定 Work，模式不改变授权。
- Install, remove, and replace modes and the router through capability lifecycles. Reject stale leases. 模式和路由器可装卸和替换，旧租约失效。
- Allow removal of Chat and Work too. Return an explicit unavailable error only when the missing mode is required. Chat 和 Work 也可卸载。仅在需要缺失模式时明确报错。
- Keep provider identity and endpoint. Never send routing data to an unlisted auxiliary model. 同提供商且可选才用辅助模型。
- Keep the baseline at `1da04e12d6`. Use only `.worktrees/` and path-specific commits. 只在隔离分支提交。

## Review Focus / 审查重点

1. A restored Work override with no request field remains Work. 恢复保留手选。
2. Reinstallation under the same ID invalidates prior references. 重装后旧引用失效。
3. A custom endpoint with a missing auxiliary model uses the selected model. 自定义端点缺少辅助模型时沿用会话模型。
4. A resumed or cancelled turn does not call the router twice. 恢复和取消不重判。
5. Late Design feedback cannot enter a different session. 跨会话丢弃迟到反馈。

---

### Task 1. Selection and catalog / 选择与目录

**Files:** `src/config/types/policies/{mod,session_mode}.rs`, `src/gateway/handlers/{config,agent}.rs`, `src/gateway/handlers/session/db_handlers/modify.rs`, `src/builtin_tools/sessions/set_mode_tool.rs`, `src/gateway/execution_engine/turn_mode.rs`, Core command catalog.

**Interfaces:** `ModeChoice::{Auto, Fixed(SessionMode)}`, `ModeChoice::from_id(&str) -> Option<Self>`, `ModeChoice::id(self) -> &'static str`. `SessionMode` keeps four executable values. 选择与执行值分型。

- [ ] Test `assert_eq!(ModeChoice::default().id(), "auto")`, `assert_eq!(ModeChoice::from_id("work"), Some(ModeChoice::Fixed(SessionMode::Work)))` and `assert_eq!(SessionMode::from_id("auto"), None)`. Run `cargo test -p alephcore --lib session_mode` before the type exists.
- [ ] Use the choice type for all user boundaries. Preserve request, saved choice, then global precedence. 入口统一校验，复用原优先级。
- [ ] Rerun the filter, check catalog and saved Work, commit the selection paths. 验证目录与持久化后提交。

### Task 2. Scoped components / 可装卸组件

**Files:** `src/capability/mode.rs`, `src/capability/mod.rs`, `src/config/types/policies/session_mode.rs`. Reuse the existing capability source and lease machinery. 复用能力来源与租约。

**Interfaces:** `installed_modes() -> Vec<SessionMode>`, `route(prompt: &str, model: &dyn ModeModel) -> Result<SessionMode, RouteError>` with a scoped snapshot. A mode declares its purpose and supplies its existing execution profile. 模式声明用途与执行配置。

- [ ] Add `replace_revokes_old_reference` and `removed_mode_is_not_a_candidate` with `assert!(!installed_modes().contains(&SessionMode::Design))` on an isolated host. Run `cargo test -p alephcore --lib capability::mode` for a failing baseline.
- [ ] Install four built-ins and a replaceable router. Validate returned IDs against the original and live scope. Unknown results fall back with a reason. 模式和路由均测试替换、卸载和重装。
- [ ] Rerun the filter and commit only capability files. 验证租约失效后提交。

### Task 3. Model and turn / 模型与轮次

**Files:** `src/orchestrator/{dispatch.rs,harness_bridge/llm.rs,harness_bridge/runner_impl.rs}`, `src/gateway/execution_engine/{turn_mode.rs,run_loop/inner.rs}`, `src/gateway/resume_coordinator.rs`, `src/gateway/handlers/chat.rs`, `shared/protocol/src/session_thread.rs`.

**Interfaces:** Resolve a no-tool model request from the same `BrainRef`, session key, and `RunModelDirective` as the turn. Return a concrete `SessionMode` and source. Expose `SessionSnapshot.mode_route` as optional `{run_id, mode, reason}`. 通过会话快照与已有更新事件投影决定。

- [ ] Test `assert_eq!(calls, 1)` across retries and `assert_eq!(calls, 0)` for fixed modes, teams, and resumes. Test auxiliary eligibility, timeouts, invalid output, cancellation, and stale sessions. Run `cargo test -p alephcore --lib mode_route` to see missing routing.
- [ ] Restore model pins before inference. Supply bounded visible context. Freeze the selected profile before partitioning tools. Save the result in the existing run record and expose it without changing user preference. 恢复模型后判断，固定本轮记录。
- [ ] Rerun the filter and `cargo check --locked -p alephcore --lib`, then commit. 验证类型与调用计数。

### Task 4. Client behavior / 客户端

**Files:** `interfaces/panel/modules/{Chat.tsx,chat/modeCommands.ts,chat/sessionModes.test.ts}`, `interfaces/tui/src/tui/{app/mod.rs,commands.rs}` and related client views.

**Interfaces:** Consume `mode_route` from Task 3 and the Core catalog from Task 1. 使用同一目录与回读快照。

- [ ] Pin `expect(modeLabel("auto", false)).toBe("Auto")`, late feedback rejection, and TUI reset. Run `nsh test interfaces/panel/modules/chat/sessionModes.test.ts` and `cargo test -p aleph-tui mode` before edits.
- [ ] Keep selection separate from execution and allow native Design feedback after Auto selects Design. 模式提示与设计反馈按会话隔离。
- [ ] Rerun the tests and inspect actual renders. Commit each client by path. 验证后分端提交。

### Task 5. Verification / 实测与文档

**Files:** `qa/`, `docs/reference/{FEATURE_LOCATOR,MODE_SYSTEM,DESIGN_WORKFLOW}.md`, `docs/superpowers/runs/2026-12-12-auto-mode-routing.md`.

- [ ] Replay the same workload against baseline and candidate. Count requests and production lines. Distinguish scripted wiring, model quality, and time to first response. 等条件复测并分别报告。
- [ ] Verify affected tests, RPC and event contracts, paths, formatting, and `git diff --check`. Correct stale mode and slash descriptions. 修正文档并复核所有接线。
- [ ] Commit evidence and request an independent final diff review. 复核并修复可重现的问题，提交至隔离分支。
