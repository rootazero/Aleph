# Desktop project CWD Implementation Plan / 桌面项目工作目录实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在同一聊天内切换真实工作目录，保留对话并重新加载项目资源。 / Switch the actual working directory within a conversation while retaining the transcript and replacing project resources.

**Architecture:** Rust Core 持有带修订号的会话选择，运行接纳时固定目录证据。所有入口调用同一 Capability，项目列表只反映最近使用。 / Core owns revisioned bindings and pins workspace evidence at admission. All entry points share a Capability. Recents are a projection.

**Tech Stack:** Rust, SQLite, file session store, Tokio, Aleph protocol, NSH Panel TSX, Rust TUI, Python QA.

**Spec:** [批准的设计 / Approved design](../specs/2026-12-14-desktop-project-cwd-design.md) `32c5d8ae8d`

## Global Constraints / 全局约束

- 基线 / Base `73d303f437`. Only branches under `.worktrees/`. 独立交付物在同级隔离树开发，主任务集成和验收。 / Separate worktrees for parallel writers. Integrate and verify on `feat/desktop-project-cwd` only.
- 未指定使用 Agent 配置或 `~/.aleph/workspaces/{agent_id}`。无进程级切换。房间与个人隔离。 / Keep agent defaults, process CWD and room behavior intact.
- 先复用，测试先行。独立 HOME，日志在 `.superpowers/cwd/`，每步只提交相关路径。 / Reuse first. Red then green with isolated homes. Keep raw evidence local and commit by path.
- 本机 Desktop IPC 独立启动，Gateway 按需启用并发验收。 / Desktop IPC starts offline. Verify both transports concurrently.

## Review Focus / 重点回归

1. 大小写不敏感磁盘或链接导致同一文件被加载两次 → 同一物理文件一次。 / Load physical aliases once (T4).
2. 路径确认后父目录被替换 → 保留原绑定，禁止落盘到替代位置。 / Refuse swapped creation parents (T2).
3. 旧任务结束或重连响应迟到 → 不覆盖新选择。 / Ignore stale completions and replies (T3, T6).
4. 同一用户远程降权 → 保留聊天，禁止使用已选目录或泄露路径。 / Recheck chat-only authority (T2, T8).
5. 模型批次同时要求切换和写文件 → 未成功切换前不得执行写入。 / Withhold sibling calls during switch (T7).

---

### Task 1: 固定复现和比较范围 / Reproduction and comparison

**Files:** `qa/project_cwd/measure.py`, `qa/project_cwd/test_measure.py`, `qa/project_cwd/paths.txt`, `qa/auto_mode_dual.py` (reuse).

**Interfaces:** `measure.py --base PATH --candidate PATH --pairs 5 --out DIR` consumes server binaries and writes JSON samples and summaries. / 固定输入、样本、统计口径。

- [ ] 写 `test_summary`，断言 / Assert `summary([1,2,3,4,5])["p95"] == 5` and that missing samples have no speedup.
- [ ] `python3 -m unittest discover -s qa/project_cwd` 首轮因缺少统计实现失败。 / Expect missing measurement code.
- [ ] 实现 `summary(samples: list[float]) -> dict`，最近秩分位数。锁定任务 2–7 的生产路径，自动并入新增和迁移路径。 / Freeze production paths and count moved code on both sides. Capture release build settings, peak RSS, fresh starts, warm switch, prompt loading, concurrent first tool and errors. Preserve the source baseline even when a new endpoint is unavailable.
- [ ] 同命令通过，记录旧版断线恢复和缺失 `/cwd`，构建原版 `cargo build --release --bin aleph-server`。 / Verify tests and capture original behavior before comparison.
- [ ] `git add -- qa/project_cwd && git commit -m 'test: establish project cwd measurement fixtures' -- qa/project_cwd`

### Task 2: 会话选择和操作契约 / Binding and public operations

**Files:** `shared/protocol/src/{lib.rs,session_thread.rs,session_directory.rs}`, `src/projects/{mod.rs,directory.rs,store.rs}`, `src/gateway/session_store/{mod.rs,file_backend/mod.rs,sqlite_backend/mod.rs}`, `src/gateway/session_manager/ops/modify.rs`, `src/gateway/handlers/session/db_handlers/{mod.rs,modify.rs,directory.rs}`, `src/gateway/{session_snapshot.rs,method_census.rs,method_visibility.rs}`, `src/bin/aleph-server/commands/start/builder/handlers/session.rs`.

**Interfaces:** `sessions.directory` accepts `{session_key,action:inspect|switch|reset|create,path?,expected_revision?,confirmation?}`. Produce `SessionDirectory { revision: u64, state: DirectoryState, cwd: Option<String>, project_root: Option<String> }`, `DirectoryState::{Default,Selected,Unavailable,Restricted}` serialized in snake_case, optional `SessionSnapshot.directory`, `sessions.directory.changed` invalidation and typed failures with at most five suggestions. / 状态由 Core 计算，通知只要求重新获取。`DirectoryBinding { revision: u64, selection: Option<SelectedDirectory> }`, `SelectedDirectory { cwd: PathBuf, project_root: PathBuf }`.

- [ ] 两后端共用 `directory_cas`，断言 / Assert `reset.revision > selected.revision`, `stale.is_err()`, `restricted.cwd.is_none()`, `swapped_parent.exists() && !swapped_parent.join("new").exists()` and no execution right from legacy strings.
- [ ] `cargo test -p alephcore --lib directory_cas` 首轮缺少绑定接口。 / Expect missing binding API.
- [ ] `src/projects/directory.rs` 实现 `resolve_directory(path: &Path) -> Result<SelectedDirectory, DirectoryError>`，验证原生绝对目录，识别 Git 目录与文件、独立工作树和非 Git 目录。检查用户、目录和修订号，区分手动指定与受限浏览。 / Validate exact local targets separately from authorized listing and protected creation. Limit suggestions, bind confirmation to parent identity and revision, avoid recursive creation and report partial results.
- [ ] `SessionStore` 增加 `async fn compare_directory(&self, key: &SessionKey, expected: u64, selection: Option<SelectedDirectory>) -> Result<DirectoryBinding, SessionStoreError>`。以两后端现有互斥写路径提交，保留其他字段。 / Atomically compare, advance and preserve unrelated metadata in both backends. Deduplicate retries.
- [ ] 注册受会话权限约束的操作和失效通知，复用 `sessions.set_project_root` 适配。 / Gate visibility, directory authority and session ownership before exposing paths. Project the typed snapshot and redact legacy fields. Reuse existing catalog updates after success.
- [ ] `cargo test -p aleph-protocol`、`cargo test -p alephcore --lib directory_cas` 和 `cargo test -p alephcore --lib method_visibility` 通过。 / Expect green.
- [ ] 按以上文件提交 / Commit `feat: persist validated session directories with revision checks`.

### Task 3: 运行与排队 / Run admission and queue

**Files:** `src/gateway/handlers/{agent.rs,chat.rs}`, `src/gateway/execution_engine/{mod.rs,settle.rs,shell_authority.rs,run_loop/mod.rs,run_loop/inner.rs}`, `src/gateway/busy_queue/{durable.rs,mod.rs}`, `src/gateway/resume_coordinator.rs`, `src/session/events.rs`, `src/projects/run_context.rs`.

**Interfaces:** T2 binding → `RunDirectory { selection: SelectedDirectory, revision: u64 }` for explicit selections, transported by `RunRequest` and `WorkspaceEvidence` with backward-compatible optional fields. `current_directory() -> Option<RunDirectory>` is scoped to the run. / 子任务显式传递。

- [ ] `directory_admission` 断言 / Assert `queued.cwd == a`, `next.cwd == b`, `after_late_settle.revision == next.revision`, `cross_revision_merge.is_err()`, `vanished.is_err()` plus room, reset, legacy one-turn and restart cases.
- [ ] `cargo test -p alephcore --lib directory_admission` 复现旧版只按单轮计算。 / Reproduce missing durable selection.
- [ ] 在 `handlers/agent.rs` 按设计优先级解析，接纳时固定上下文，包含新会话首发可选 `initial_directory: Option<String>`。 / Pin the admitted context, including first-send draft binding. Remove late `settle.rs` stamping. Preserve the legacy turn override.
- [ ] 将证据沿队列、恢复、异步子任务传递，拒绝跨修订合并，重验身份。 / Carry evidence across queue, recovery and descendants. Recheck grants and refuse incompatible shell routes without fallback. Make actual process, filesystem and prompt CWD agree.
- [ ] `cargo test -p alephcore --lib directory_admission`、`cargo test -p alephcore --lib workspace_evidence` 通过。 / Expect green.
- [ ] 按以上文件提交 / Commit `feat: pin project context on admission and recovery`.

### Task 4: 指令、技能、插件 / Resource layers

**Files:** `src/thinker/project_instructions.rs`, `src/utils/paths.rs`, `src/skill/provider/context.rs`, `src/extension/{mod.rs,visibility.rs}`, `src/discovery/types.rs`, `src/orchestrator/harness_bridge/prompt_build.rs`.

**Interfaces:** T3 → `project_layers(root: &Path, cwd: &Path) -> Vec<PathBuf>` in `src/utils/paths.rs`, root first. Extend `VisibilityCtx` with authorized layers. / 保留全局策略。

- [ ] `directory_layers` 断言 / Assert `layers == [repo, child]`, `alias_count == 1`, `sibling_tools.is_empty()`, `untrusted_hook_runs == 0`, `non_git_layers == [cwd]` and no imports escaping allowed layers.
- [ ] `cargo test -p alephcore --lib directory_layers` 复现缺少别名和嵌套资源。 / Expect missing aliases and overlays.
- [ ] 复用规则、导入和预算，加入 `claude.md`, `agent.md`, `AGENT.md`, `AGENTS.override.md`, `.Claude`, `.agent`, `.agents`，保留 `.claude` 和 `.aleph`。 / Share root resolution, deduplicate physical aliases, apply overrides within one level and nearest skill precedence.
- [ ] 仅发现支持的插件清单，按已有信任、目录层和调用者约束列表与执行，无全局切换。 / Discover supported plugins independently of recents, applying trust at exposure and invocation. Remove redundant parent scans.
- [ ] `cargo test -p alephcore --lib directory_layers` 和 `cargo test -p alephcore --lib project_instructions` 通过。 / Expect green.
- [ ] 按以上文件提交 / Commit `feat: resolve authorized project resource layers`.

### Task 5: 记忆来源 / Memory provenance

**Files:** `src/memory/{project_scope.rs,session_reflection/mod.rs,session_resume/mod.rs,session_compactor/prepare_history.rs,assembler/hybrid.rs,assembler/gather.rs,dreaming/project_cycle.rs}`, `src/builtin_tools/memory_search.rs`, `src/gateway/visibility.rs`, `src/orchestrator/harness_bridge/runner_impl.rs`.

**Interfaces:** T3 → `project_memory_id(base: &str, personal: Option<&str>, root: &Path) -> String` in `src/memory/project_scope.rs`. Feed the existing read/write, maintenance and ownership APIs. / 来源跟随内容。

- [ ] `directory_memory` 断言 / Assert `front == back`, `alice != bob`, `alice_a != alice_b`, `room_reads.len() == 2`, `late_write.partition == alice_a` and no indexing of mixed history into B.
- [ ] `cargo test -p alephcore --lib directory_memory` 复现用户作用域遮蔽目录。 / Reproduce precedence gap.
- [ ] 隔离显式选择，保留房间、默认、旧开关和关闭记忆语义。 / Bind explicit personal memory to user, agent and canonical project. Check ownership on listing, retrieval and mutation. Pass origin explicitly through async boundaries, cut summaries at switches and exclude ambiguous sources.
- [ ] `cargo test -p alephcore --lib directory_memory` 和 `cargo test -p alephcore --lib project_scope` 通过。 / Expect green.
- [ ] 按以上文件提交 / Commit `feat: preserve personal project memory across directory changes`.

### Task 6: Panel 与 TUI / Clients

**Files:** `interfaces/panel/modules/{Chat.tsx,chat/ComposerProjects.tsx,chat/directory.ts}`, `interfaces/panel/App.test.tsx`, `interfaces/tui/src/tui/{slash.rs,commands.rs,app/mod.rs,app/events.rs}`.

**Interfaces:** T2 `sessions.directory`, T3 `initial_directory`. `parseDirectoryCommand(input: string): string | null` and `LocalCommand::Cwd(String)` pass the remaining command text to the same Core validation. / 入口不替代 Core 授权。

- [ ] `desktop composer directory`、`cwd_command` 断言 / Assert `chat.send` count stays zero for `/cwd`, `cwd == "/work/中文 A"` after quoted input, reset works, stale replies lose, rejection preserves draft, reconnection restores selection, remote paths never use client Git.
- [ ] `(cd interfaces && nsh test panel/App.test.tsx --filter 'desktop composer')`、`cargo test -p aleph-tui --lib cwd_command` 先确认失败。 / Confirm old behavior fails new assertions.
- [ ] 菜单与命令共用 Core，支持查询、`--reset`、带空格绝对路径和确认新建，区分临时草稿与已提交会话。 / Replace per-connection selection with revisioned responses, support confirmations, corrections and accessible bilingual errors, preserve voice and draft handoff. TUI reads the same projection and invalidation.
- [ ] 重跑两组并检查实际宽窄屏、键盘和 TUI 显示。 / Repeat both suites and verify rendered states at two widths, keyboard and TUI interaction.
- [ ] 按以上文件提交 / Commit `feat: switch session directories in Panel and TUI`.

### Task 7: 对话切换与续跑 / Model continuation

**Files:** `src/builtin_tools/project_manage.rs`, `src/executor/builtin_registry/definitions.rs`, `src/harness/agent/{act.rs,control.rs}`, `src/orchestrator/harness_bridge/{runner_impl.rs,prompt_build.rs}`, `src/gateway/execution_engine/run_loop/inner.rs`, `src/session/events.rs`.

**Interfaces:** Extend the existing `project_manage` Capability with `switch_directory` and `path`, backed by T2. Produce a typed `DirectoryTransition` carrying committed revision and run evidence into the continuation boundary. / 同一用户输入分阶段执行。

- [ ] `directory_transition` 断言 / Assert `writes_before_commit == 0`, `writes_in_a == 0`, `writes_in_b == 1`, `user_messages == 1`, `on_denial.remaining_calls == 0`, no replay after recovery.
- [ ] `cargo test -p alephcore --lib directory_transition` 先复现无切换动作。 / Reproduce absent transition.
- [ ] 复用模型工具与审批，混合批次先隔离切换，其余调用返回未执行结果。 / Use trusted user consent. Refuse unsupported contexts, stale revisions, cancellation and unauthorized directories. Withhold sibling operations and report their disposition. Serialize the transition before dispatch.
- [ ] 提交后按 T3–T5 刷新完整上下文，沿用原请求、预算与取消状态，记录一次切换，防重复继续。 / Rebuild prompt, resources, scope and tools after commit. Retain original request, budget and cancellation, and persist one recoverable outcome.
- [ ] `cargo test -p alephcore --lib directory_transition` 和 `cargo test -p alephcore --lib project_manage` 通过。 / Expect green.
- [ ] 按以上文件提交 / Commit `feat: continue model requests across confirmed directory switches`.

### Task 8: 双通道和交付 / Dual transport and delivery

**Files:** `qa/project_cwd/dual.py`, `qa/project_cwd/measure.py`, `docs/reference/{FEATURE_LOCATOR.md,SESSION_SERVICE.md}`, `docs/superpowers/runs/2026-12-14-desktop-project-cwd.md`.

**Interfaces:** `python3 qa/project_cwd/dual.py --binary PATH --out DIR` consumes T2–T7 and records real IPC, Web and agent traces. / 与 T1 共用固定夹具。

- [ ] 断言 / Assert `offline_ipc and concurrent_web and ipc_after_disable`, `chat_only.absolute_paths == []`, `chat_only.executions == 0`, `actual_file.parent == selected`, `restored == selected` with isolated HOME and scripted provider.
- [ ] 对原版运行，记录缺失接口。 / Run on the original binary and record missing operations.
- [ ] 复用 `qa/auto_mode_dual.py` 的启动和配对机制，采集真实进程、冷暖目录、模型续跑与并发数据。 / Exercise the candidate using real paired transports. Include denied, vanished, reset, nested, two-user and room cases.
- [ ] 运行 T1 五组交替测试和所有相关回归。 / Run T1 with five alternating pairs. Report p50/p95, errors, RSS, production line counts, unmet 100× or half-size goals and limitations. Resolve regressions with automated checks.
- [ ] 更新定位器、会话服务及涉及的参考文档，核对链接和命令。 / Correct durable state and setter descriptions, check links, run `git diff --check` and review the integrated branch independently.
- [ ] 只提交已验证的相关文件 / Commit `test: verify desktop project switching and refresh reference docs`.
