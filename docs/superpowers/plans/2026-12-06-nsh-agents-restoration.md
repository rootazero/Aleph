# NSH Agents Restoration Implementation Plan / NSH 智能体标签页恢复实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal** — Restore the shared Panel Agents directory and five detail pages from `4cc118298`, with session, scheduling, and tool-status entry points. / 恢复 `4cc118298` 的智能体目录和五个详情页，接通会话、调度与工具状态入口。

**Architecture** — The mounted Agents module owns presentation state. Existing Shell navigation hands off the selected agent to existing workspaces, and `PanelSdk` sends authorized RPCs to Rust Core. Native Desktop and Web use the same TSX. / Agents 模块持有显示状态，Shell 将当前智能体交给现有工作区，`PanelSdk` 通过既有授权的 RPC 访问 Rust Core。Desktop 与 Web 共用 TSX。

**Tech Stack** — NSH TSX, shared Panel SDK, Rust Core, Desktop IPC, NSH test runner, and Python/Swift desktop QA. / NSH TSX、共享 Panel SDK、Rust Core、Desktop IPC、NSH 测试及 Python/Swift 桌面验收。

**Spec** — [NSH Agents restoration design / 设计稿](../specs/2026-12-06-nsh-agents-restoration-design.md)

## Global constraints / 全局约束

- Deliver in `.worktrees/nsh-agents` on `restore/nsh-agents`. Compare product behavior with `4cc118298` and measure runtime changes against `673504549d`. Keep any baseline checkout under the repository’s `.worktrees/`. / 在 `.worktrees/nsh-agents` 的 `restore/nsh-agents` 分支交付。功能对照 `4cc118298`，运行数据对照 `673504549d`，基线检出也在仓库的 `.worktrees/` 下。
- Keep existing capability permissions and shared Panel components. Rust Core owns state, persistence, and authorization. / 复用现有 Capability 权限与 Panel 控件。Rust Core 管理状态、持久化和授权。
- User-facing workspaces retain current locale behavior. New code comments are in English. Documentation is bilingual. / 沿用现有界面语言行为。代码注释用英文，文档中英双语。
- Run tests for specific regressions and confirm behavior through the normal Shell entry. Only independent reviews and investigations run concurrently with a writer. / 为具体回归加验证，通过正常 Shell 入口测试。有代码写入时，只并行推进独立复核与调查。

## Review focus / 复核重点

- A stale Web route must not absorb a one-use Jobs handoff or reopen the editor on the next ordinary visit. / Web 旧路由覆盖调度参数或下次普通访问误开编辑器，任务 1 覆盖。
- A filtered directory after binding access is revoked must drop channel-derived badges and filters. / 绑定授权撤销后清理通道徽标与关联筛选，任务 2 覆盖。
- Resizing a selected narrow workspace must retain the selected agent and page. / 切换窗口宽度保留所选智能体和页签，任务 2 覆盖。
- An identity save acknowledged by Core must remain visible as pending confirmation if the follow-up read fails. / Core 已写入而回读失败时展示待确认，并允许重试，任务 3 覆盖。
- Switching the agent or connection mid-read must drop old file, skill, and relationship results. / 切换智能体或连接期间丢弃旧文件、技能和关系结果，任务 3 覆盖。

### Task 1 — Reuse workspace landing paths / 接通现有工作区

**Files / 文件** — `interfaces/panel/shell/Shell.tsx`, `interfaces/panel/modules/{Agents,Chat,Sessions,Overview,ScheduledJobs,ScheduledJobEditor,AgentTrace}.tsx`, `interfaces/panel/App.test.tsx`.

**Interfaces / 接口** — Agents sends `{ filter_agent_id: string }` to Sessions (compact) or Chat (wide), and `{ section: "jobs" | "trace", agent_id: string }` to `aleph:overview` via `sdk.navigate`. `Sessions` gains `filterAgentId?: () => string | null`. `ScheduledJobs` and `ScheduledJobEditor` accept `initialAgentId?: string`. `AgentTrace` accepts `contextAgentId?: string`. Keep the existing `PanelSdk.navigate(key, intent)` and `intent()` signatures. / 通过现有 SDK 投递一次性参数。会话接收过滤 ID，任务编辑器接收预选 ID，Trace 接收上下文 ID。

- [ ] Add `Agent workflow links scope Sessions and consume Dashboard landing` to `App.test.tsx` with the existing `openPanel` fixture. Assert the `quality` Agent opens `sessions.list` with `agent_id: "quality"` at 390 px and opens the scoped Chat Sessions workspace at 1320 px without replacing the existing `session_key`. Assert the Cron editor opens once with `quality` verified by `agents.list`, a removed agent leaves a blank field with an error, and a plain Dashboard revisit opens Overview. Assert the Trace action shows `quality`, live feed scope, and the task ID input. Exercise a non-null Web route and a native Shell mount. / 增加回归场景覆盖实际导航、参数消费及失效智能体。
- [ ] Run `nsh test interfaces/panel/App.test.tsx --filter 'Agent workflow links' --jobs 2`. Expect failure at the first missing action. / 验证现状缺失。
- [ ] In `Agents.tsx`, add the three Overview actions where the selected agent is already in scope. Use the current NSH `horizontalSizeClass()` and localized labels. Surface the failed navigation result through the current page status when the destination is unavailable. / 在现有概览接入三个入口，提供无法打开时的反馈。
- [ ] In `Shell.tsx`, consume destination landing fields once. When the action opens wide Chat, merge the ephemeral filter with the retained chat intent and remove just the filter after reading. In `Chat.tsx`, pass the filter to its existing `sessionWorkspace`, open the native workbench sidebar if closed, and preserve composer/conversation state. In `Sessions.tsx`, give the explicit workspace filter precedence over the existing agent choice, include it in the caller-scoped RPC, and leave `session_key` handoffs intact. / 一次性消费参数，保留当前对话，并复用既有会话栏。
- [ ] In `Overview.tsx`, read the landing intent even with the route accessor and apply the requested section before the old route can overwrite it. Clear it when leaving that workspace. Pass the agent only to the active destination. In `ScheduledJobs.tsx`, consume `initialAgentId` for the first new Cron editor. Validate against the Core roster before setting the editor Agent ID and keep Save unavailable while awaiting lookup. A missing or denied agent requires explicit input. In `AgentTrace.tsx`, show agent context and task-ID replay guidance using the existing `trace.get` and live subscription. / 开启调度编辑器或 Trace，沿用 Core 读写入口和可见范围。
- [ ] Run `nsh check interfaces/panel` then `nsh test interfaces/panel/App.test.tsx --filter Agent --jobs 2`. Run focused Scheduled jobs, Dashboard, and Sessions tests as well. Expect exit 0 and no degradation of existing plain navigation. / 验证新增与现有入口。
- [ ] Commit `feat(panel): link agents to existing workspaces`. / 提交工作区连线。

### Task 2 — Restore the Agents directory and detail layout / 恢复目录与详情框架

**Files / 文件** — `interfaces/panel/modules/{Agents,AgentManage}.tsx`, `interfaces/panel/App.test.tsx`. Reuse `interfaces/panel/shell/{PanelChrome,panelLook}.tsx` without forking its components. / 复用共享框架控件。

**Interfaces / 接口** — `Agents(props: { sdk: PanelSdk; chinese: () => boolean })` remains the module entry. Represent the mounted detail with `{ agentId: string; page: "overview" | "files" | "skills" | "channels" | "teams" }`. Retain an independent compact list/detail navigation flag so wide rendering does not reset the workspace. / 保持模块入口、五页键和独立紧凑导航状态。

- [ ] Extend `Agent directory filters authorized channel bindings and keeps the roster on denial` and add `Agent directory keeps selection across resize and updates default controls`. Use `main` and `quality`; assert 1320 px keeps the roster visible beside the detail, 390 px uses the directory/back flow, and resizing keeps `quality` and its current tab. Assert create offers all four archetypes, Core default moves from `main` to `quality`, the star and delete eligibility update, and confirmed deletion returns a valid selection. / 用现有授权用例和新增宽窄切换用例钉住状态。
- [ ] Run `nsh test interfaces/panel/App.test.tsx --filter 'Agent directory' --jobs 2`. Expect failure at the persistent directory or detail navigation assertion. / 验证待恢复交互。
- [ ] In `Agents.tsx`, implement the split with `PaneFrame`, `NavigationRow`, and `PanelTabs`. Keep a single keyed roster, localized title, filters, channel badges, default marker, and bottom default selector. When a binding refresh is denied, clear binding state and reset invalid channel-derived selection/filter without discarding the roster. A denied roster refresh clears scope-derived content. / 采用共享双栏布局并收敛目录状态。
- [ ] Split the responsibilities inside `AgentManage.tsx` between the expandable create form, the default action, and detail deletion. Keep the RPCs and checked results. Place the actions in their existing parent workspace, gate repeat submissions, and set the current agent from the verified roster after create/default/delete. Keep the settings and rename entry reachable from Overview until task 3 inlines the editor. / 将管理操作移回对应界面，复用 Core 写入。任务 3 合并表单前，保留概览中的现有编辑入口。
- [ ] Run `nsh check interfaces/panel` and `nsh test interfaces/panel/App.test.tsx --filter 'Agent directory' --jobs 2`. Expect all directory checks to pass. / 验证目录、状态和适配。
- [ ] Commit `feat(panel): restore the native agents directory and detail frame`. / 提交双栏框架。

### Task 3 — Restore five pages and remove duplicate editing / 恢复五页与合并重复编辑

**Files / 文件** — `interfaces/panel/modules/{Agents,AgentManage,AgentSettings,AgentFiles,AgentSkills,AgentLinks}.tsx`, `interfaces/panel/App.test.tsx`.

**Interfaces / 接口** — Render the existing `AgentSettings` component inline for the active, loaded definition. Replace `onClose` with `onConfirmed: (definition: AgentDefinition) => void` and consume the confirmed object in `Agents`. Extend the existing update patch with optional `name: string` while keeping `identity`, `model`, `allowed_users`, and `skills_blacklist` independent. Files, skills, and links keep the existing `agentId: string` interface and mount keyed by agent ID and page. / 将设置内联到已加载概览，确认回包用于刷新身份。五页复用原有读写契约。

- [ ] Extend `Agent settings update only edited fields and confirm them through Core` to open the inline Overview. Assert that changing only `name` sends `agents.update` with `{ id: "quality", name: "Release lead" }`, the header changes after read-back, an unavailable model and unknown allowed user survive, and a failed follow-up read after an acknowledged write can be retried without another write. / 用真实字段差异和回读验证身份编辑。
- [ ] Add `Agent detail pages keep files and relationships scoped during changes`. Assert exactly five tabs. Use missing `HEARTBEAT.md`, nonempty `SOUL.md`, one enabled skill, denied Channels, and a team with leader and member count. Assert a late response for `quality` cannot render after choosing `main` or switching the fixture connection. / 覆盖页面内容、错误和异步切换。
- [ ] Run `nsh test interfaces/panel/App.test.tsx --filter 'Agent settings' --jobs 2` and `nsh test interfaces/panel/App.test.tsx --filter 'Agent detail pages' --jobs 2`. Expect failure at inline editing or parity assertions. / 确认回归场景有效。
- [ ] Move Overview to the inline form using existing fields, model loading, and principal merging. Share the existing read-back with the header and roster. Distinguish update failure from confirmation failure, and disable stale form submissions. Delete the redundant settings page, independent rename action, and their dead state. Complete the five fixed-file states, skill filter and blacklist, channel empty/denied states, and team metadata through the existing modules and RPCs. Guard active responses by selection and request. / 复用表单与读写能力，清理旧分支，从状态结构阻断跨对象回包。
- [ ] Run `nsh check interfaces/panel`, `nsh test interfaces/panel/App.test.tsx --filter Agent --jobs 2`, and `nsh test interfaces/panel/App.test.tsx --jobs 2`. Expect exit 0. / 从定向校验扩展到共享 Panel 全量回归。
- [ ] Commit `feat(panel): restore five agents detail pages`. / 提交五页恢复。

### Task 4 — Replay, measure, and document / 回放、实测与文档

**Files / 文件** — Existing `qa/nsh_s2_shell/{session_restart.py,session_restart_ax.swift,run.py,README.md}`, `docs/reference/{FEATURE_LOCATOR,DESKTOP_SHELL}.md`, and evidence under the worktree's ignored `graphify-out/nsh-agents-qa/`. Extend the existing replay helpers only for inputs and assertions they lack. / 复用现有真机和 Web 验收工具，证据保存在隔离检出内。

**Interfaces / 接口** — An Agents replay runs the same seeded IDs `main` and `quality` through both builds, records actions with latency and RPC count, and keeps raw results per SHA and runtime. Use `nsh_panel_parity.py` as the 10-warmup and 30-sample precedent; compute Agents median and P95 on its own observations. / 按相同数据与操作采集原始延迟和请求次数，记录提交和运行时。

- [ ] Build `aleph-server` and `aleph-nsh-shell --no-default-features --features tsx-panel` via the macOS recipe in `qa/nsh_s2_shell/README.md`. Use `.worktrees/nsh-agents-baseline` for a separate build of `673504549d`, with its own build output. Run `qa/nsh_desktop_ipc_smoke.py` with the server, shell, and a new log path against owned temporary state. / 在单独的项目内检出构建基线，验证实际 Desktop IPC。
- [ ] Replay wide and compact Agents through the native accessibility tree, using the fixture lifecycle in `session_restart.py`. Read back create, settings, file save, default change and cleanup through the real Gateway, then open Sessions, Cron and Trace. Exercise one Core-denied action with an appropriate fixture identity. Run `run.py --web-only --agent-file-edit` as a shared-view/file read-back check. Record actual platform and failed stages. / 实机验证各步骤与授权拒绝，并补 Web 文件回读。
- [ ] Run matching baseline/candidate filter, selection, and tab-entry actions against identical data and viewport. Collect 10 warmups and 30 measured runs per comparable action and width. Read file or route metrics only if the matching step exists on both versions. Record RPC counts with the same observation point or report them as unavailable. Summarize median, P95 and counts. Compare `git show` baseline lines against candidate lines for the six Agents modules and report shared changes separately. / 采集可比较的延迟、调用量和源码变化。
- [ ] Update Agents entries in `FEATURE_LOCATOR.md` and the Native Panel section of `DESKTOP_SHELL.md` against verified names, routes, methods and limitations. Add the verified replay invocation to the existing QA README if the replay grew a new entry. Read the changed docs back and run `git diff --check`. / 在实施核验后更新入口索引和桌面参考。
- [ ] Request an independent, read-only completed-branch review on the user’s review model route. Resolve verified regressions with the smallest permanent correction and rerun affected checks. Commit QA and reference changes, then confirm both isolated worktree and untouched `main` are clean. / 独立复核、修复回归、复测并提交交付变更。
