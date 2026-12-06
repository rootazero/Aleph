# NSH Teams workspace implementation plan / NSH 团队工作台实施计划

> Use `superpowers:subagent-driven-development` for independently owned work and review. / 独立交付与审阅使用 `superpowers:subagent-driven-development`。

**Goal / 目标** Restore the five Teams destinations and their historical operations in the shared NSH Panel. / 在共享 NSH Panel 恢复五个团队页面及其历史操作。

**Architecture / 架构** Core remains responsible for authorization, state, and task transitions. The shared Panel owns navigation, selection, and transient interaction. / Core 负责授权、状态和任务迁移，共享 Panel 负责导航、选择和临时交互。

**Stack / 技术** Rust Gateway and Protocol V1, shared NSH `0.8.0` Panel, existing browser and desktop QA. / Rust Gateway 与 Protocol V1、共享 NSH `0.8.0` Panel、既有浏览器和桌面验收入口。

**Spec / 设计** [Teams workspace](../specs/2026-12-06-nsh-team-tab-design.md).

## Constraints and review focus / 约束和审阅重点

- Work in `.worktrees/nsh-team-tab` on `restore/nsh-team-tab`. `4cc118298` is the parity reference and `648f01541a` the measurable baseline. / 使用 `.worktrees/nsh-team-tab` 的 `restore/nsh-team-tab`，分别用 `4cc118298` 做功能基线、`648f01541a` 做测量基线。
- Preserve Core scope, exact events, write idempotency and handling of inaccessible teams. Verify viewer and cross-team denial, including replay reads. / 保持 Core 作用域、精确事件、写入幂等和不可见团队处理。验证旁观者与跨团队拒绝，含回放读取。
- Cover an in-flight response that completes after team, task, or scope changes, a 257-task team, missing dependencies and cycles, an invalid or canceled drag, and a rejected write followed by read-back. / 覆盖团队、任务或作用域切换后的迟到应答、257 项团队、缺失依赖与环、无效或取消的拖动、被拒写入后的回读。

## Task 1: Gateway contract / Gateway 契约

Files / 文件 `src/gateway/server/connection/{mod.rs,dispatch.rs}`, `src/gateway/{lane.rs,method_visibility.rs}`, production registration in `src/bin/aleph-server/commands/start/builder/handlers/agents.rs`, and the existing V1 test harness. / 生产注册与现有 V1 测试入口。

- [ ] Verify that the 11 methods in the design route to the already registered handlers. Assert that operator writes require idempotency and that replay queries use the read lane while enforcing authorization. / 验证设计所列 11 个方法通往既有处理器。断言操作员写入需要幂等键，回放查询走读取通道并检查授权。
- [ ] Expose the methods through V1 and only adjust classification, visibility and event registration where the actual call path requires it. Provide the Panel implementer the exact parameter, result and error shapes. / 补齐 V1 入口，按实际调用链调整方法分类、可见性和订阅注册。向 Panel 提供参数、结果和错误的准确字段。
- [ ] Run the affected Rust Gateway suites and commit the contract. / 运行受影响的 Rust Gateway 测试并提交契约。

## Task 2: Shared directory and workspace / 共享团队目录和工作台

Files / 文件 `interfaces/panel/modules/{Teams,TeamDetails,TeamWorkers}.tsx`, with workspace entry in `interfaces/panel/shell/Shell.tsx`, scoped caller in `interfaces/panel/modules/chat/TeamConversation.tsx`, and coverage in `interfaces/panel/App.test.tsx`. / 覆盖现有工作区和聊天内调用者。

- [ ] Reuse `PanelWorkspace` and `NavigationRow` for five persistent destinations and a searchable selector. Drive the narrow rail from the same selected destination and team. Preserve `Teams` public props and scoped chat binding. / 复用 `PanelWorkspace`、`NavigationRow`，用同一选择状态支持宽窄布局，保留 `Teams` 调用签名和会话绑定。
- [ ] Restore active/disbanded counts and expandable directory cards, template creation, rename, and lifecycle confirmation. Keep Workers reachable without a selected team and verify fields and actions against the reference. / 恢复统计、展开团队卡、模板创建、改名和生命周期确认，验证无需选择团队即可打开执行器页并操作。
- [ ] Verify selection, focus, locale, revoke, stale responses and back navigation. Remove the superseded navigation when both callers pass. / 验证选择、焦点、中英、撤回权限、迟到应答和返回，双入口通过后清理旧导航。

## Task 3: Board, dependency plan and replay / 看板、依赖计划和回放

Files / 文件 `interfaces/panel/modules/{Teams,TeamTaskCreate,TeamTaskActivity,TeamHistory}.tsx`; locate the host responder through `interfaces/panel/modules/chat/CanvasEditor.tsx`. / 参考现有宿主手势处理。

- [ ] Keep observation and resync in the board. Make the authorized full-task result reusable by Plan, Replay and explicit truncated-board loading. Keep mutations and task selection scoped to the matching team. / 看板保持观察与重同步，计划、回放和截断后的显式加载共用授权完整列表。任务选择和写入必须匹配当前团队。
- [ ] Restore columns, counts, task filters, create and detail. Map the historical status/action pairs to Core calls, with one confirmation and mutation path for buttons and drag. First probe pinned NSH layout coordinates, scrolling and cancellation in an actual host. / 恢复分列、统计、筛选、创建和详情。按钮和拖动共用历史状态所允许的确认及写入操作，先在实际宿主探测布局坐标、滚动和取消。
- [ ] Render layered dependencies with selectable task nodes and explicit missing or cyclic edges. Reuse the authorized trace and journal queries in Replay, with runs, events, comments, artifacts and journal details. / 渲染可打开的分层依赖节点，明确标识缺失或循环关系。回放复用授权轨迹和日志查询，覆盖运行、事件、评论、产物和日志详情。
- [ ] Run `just panel-tsx-test` and build Web and native targets with `just panel-tsx-web panel-tsx-bundle`. Check the original chat case and the new board interaction cases. / 执行 Panel 测试并构建 Web 与原生目标，检查原聊天场景和新增看板用例。

## Task 4: Integration, measurements and references / 集成、测量和参考文档

Files / 文件 `qa/nsh_s2_shell/{README.md,team_conversation.cjs,team_conversation.py}`, `docs/reference/{FEATURE_LOCATOR,MULTI_AGENT_SYSTEM,DESKTOP_SHELL,SUBSYSTEM_ROUTING}.md`, and `docs/superpowers/runs/2026-12-06-nsh-team-tab-verification.md`. / 从既有夹具扩展并记录复现入口。

- [ ] Build a fixture-backed parity matrix and exercise the same Gateway operations in a wide browser, narrow browser and runnable native host. Verify transition read-back and event refresh, authorization failures and retries. / 建立夹具支撑的对照表，在 Web 宽窄视口和可运行原生宿主验证真实操作、写入回读、事件、授权失败和重试。
- [ ] On the same machine and fixture compare the shared paths repeatedly, alternating baseline and restored builds. Report successful sample counts, ranges, median, failures, bytes, request counts, source lines and artifact sizes. Record parity separately where baseline has no matching action. / 同机同夹具交替重复测量共同路径，报告成功样本、范围、中位数、失败、字节、请求、源码与产物大小，无共同动作的场景记录功能差异。
- [ ] Reconcile reference links with the implementation and runnable QA. Run a fresh branch review, final checks and `git diff --check`, then commit the findings and finished work on the isolated branch. / 校对参考链接并指向可运行的验收入口，完成独立审阅、终验和空白检查，在隔离分支提交结果。
