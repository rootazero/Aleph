# 持久 Git 工作树与并行开发 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 新建开发任务即获得独立具名工作树，五项任务并行，在共享 Panel 切换会话、终端、Git 和预览。

**Architecture:** Rust Core 持有任务、权限、操作日志及资源归属，业务入口走 Capability。桌面 IPC 与远程 Gateway 使用同一服务和 NSH Panel，临时沙箱保留独立生命周期。

**Tech Stack:** Rust、SQLite、Git CLI、NSH TypeScript、Python 真实 Core 验证。

**Spec:** [已批准的设计](../specs/2026-12-23-worktree-first-design.md)，提交 `0304df3d3f`。下列步骤与设计共同构成验收条件。

## Global Constraints

- 全程在 `.worktrees/worktree-first` 的 `design/worktree-first` 工作。每步只提交该步文件。代码注释英文，文档中文。
- 保留项目房间、普通聊天、团队子任务、非 Git 目录及 `MAX_WORKERS = 4` 的旧语义。五个独立运行不能依赖放宽单批限制。
- 默认 `<项目根>/.worktrees/<安全短名>-<短ID>` 和 `task/<安全短名>-<短ID>`。只接受 Core 校验过的路径与主体。禁止静默回主目录、强制清理、自动推送及桌面回退 Gateway。
- Desktop IPC 与 Gateway 并行测试。每项的 `coretest NAME` 指 `cargo test --locked -p alephcore --lib NAME`，必须有匹配测试且零失败。新增模块在同一步接入父 `mod.rs` 或 `lib.rs`。每步提交前用 `git diff --cached --check`，提交命令仅包含明确列出的本步文件。

## Review Focus

1. 两个客户端同时提交同一操作，新进程应恢复同一棵树（任务 2、3）。
2. 子目录项目或路径被链接替换时，不能越过授权边界或回退主目录（任务 2、4）。
3. 切换或撤权后，迟到的帧、PTY 输入和 Diff 不得落到另一个任务（任务 5、6、7、9）。
4. 本地已切换目标分支或目录只剩忽略文件时，过期确认不能改变仓库（任务 8）。
5. 开发端口已被他人占用或 Provider 无隔离能力时，不得打开错误服务或共享登录态（任务 7）。

---

## 文件职责与执行顺序

`shared/protocol/src/worktrees.rs` 固定跨端数据。`src/projects/store/worktrees.rs` 仅处理事务，`src/projects/worktrees/` 承担工作树规则、Git 和进程生命周期。`src/capability/worktrees.rs` 暴露受权操作，`src/gateway/handlers/worktrees.rs` 做协议适配。`interfaces/panel/modules/worktrees/` 只负责展示和交互。`qa/worktrees/` 复用 `qa/project_cwd/dual.py` 的独立服务、沙箱和双连接驱动。按下列顺序合入，每项结束时已有能力保持可用。

### Task 1 · 基线和持久身份

**Files:** 新增 `qa/worktrees/baseline.py`、`shared/protocol/src/worktrees.rs`、`src/projects/store/worktrees.rs`，修改 `shared/protocol/src/lib.rs`、`src/projects/store.rs`。测试随存储模块。

**Interfaces:** 消费 `ProjectStore::new(conn: Connection) -> Self`。输出不同新类型 `WorktreeId`、`OperationId`、`Revision`，`WorktreeState`、`WorktreeSnapshot`、`CreateWorktree`、`WorktreeError`，以及 `ProjectStore::reserve_worktree(&self, request: &Reservation) -> Result<ReservationOutcome, WorktreeError>`。`Reservation` 包含已验证主体、项目、操作、规范仓库/路径、分支和固定提交，结果区分首次预留与重放。

- [ ] 先在隔离目录从 `5d5e230fef` 取基线，`python3 qa/worktrees/baseline.py --revision 5d5e230fef --samples 30` 记录构建参数、冷首次、暖样本、项目重开、PTY 附加、浏览器首帧、固定补丁渲染及生产代码行数。缺失指标明确报错，禁止补零。
- [ ] 写 `worktree_reservation_replay`，断言 `assert_eq!(first.id(), replay.id())`，同键异参为 `WorktreeError::Conflict`，不同账号不能读回同一操作结果，旧库重复迁移无损。
- [ ] 运行 `coretest worktree_reservation_replay`，确认缺少预留接口。
- [ ] 在项目库迁移中创建工作树、操作日志和会话关联表。仓库内活动路径与分支分别唯一，操作键按主体、项目和操作 ID 唯一，修订号条件更新，删除留墓碑。协议覆盖设计的六个状态、资源标识、基线引用和合并目标。
- [ ] 重跑该测试并执行 `cargo test --locked -p aleph-protocol`，检查迁移及序列化兼容性。
- [ ] 提交 `git commit -m '记录性能基线并持久化开发任务身份'`。

### Task 2 · 创建、对账与崩溃恢复

**Files:** 新增 `src/projects/worktrees/{mod,git,create,tests}.rs`，修改 `src/projects/{mod,directory}.rs`、`src/sandbox/worktree.rs`。

**Interfaces:** 消费任务 1 的预留接口和 `resolve_directory(path: &Path) -> Result<SelectedDirectory, DirectoryError>`。输出 `WorktreeService::create(&self, actor: &str, input: CreateWorktree) -> Result<WorktreeSnapshot, WorktreeError>` 与 `reconcile(&self, actor: &str, id: &WorktreeId) -> Result<WorktreeSnapshot, WorktreeError>`，两者均为异步。

- [ ] 用真实 Git 临时仓库写 `worktree_create_five`、`worktree_create_recovery`、`worktree_create_subdirectory`，断言 `assert_eq!(distinct_paths.len(), 5)`、`assert!(root_status.is_empty())`，模拟建树后事务中断、路径占用、空仓库、链接替换、中文空格路径、已跟踪目录、自定义父目录、目录授权不足和重复重启。
- [ ] `coretest worktree_create_` 应因缺少服务失败。
- [ ] 提取共享 Git 调用和固定提交解析。先验证绑定目录、完整仓库授权、目标路径与引用，再预留、更新本地排除规则、`git worktree add -b`、核验清单和反向标记。短锁只覆盖共享修改。恢复按持久阶段续办，未知所有权进入 `NeedsAttention`。持久记录不构造临时清理句柄。
- [ ] `coretest worktree_create_` 和 `coretest sandbox::worktree` 全过，检查退出后持久目录仍在而临时目录释放。
- [ ] 提交 `git commit -m '支持项目内具名工作树和可恢复创建'`。

### Task 3 · 能力发现、共享权限和双端同步

**Files:** 新增 `src/capability/worktrees.rs`、`src/gateway/handlers/worktrees.rs`、`qa/worktrees/dual.py`，修改 `src/projects/authz.rs`、`src/capability/{mod,census,projection_host}.rs`、`src/gateway/{handlers/mod,handlers/projects,method_visibility,method_census,lane}.rs`、`src/gateway/server/connection/event_admission.rs`。

**Interfaces:** 消费任务 2 服务。输出 `WorktreeCapabilitySource` 和 `authorize_worktree(actor: &str, snapshot: &WorktreeSnapshot, action: WorktreeAction, store: &ProjectStore) -> Result<(), WorktreeError>`。提供 `worktrees.create/list/get/reconcile`、`worktrees.settings.get/set` 与 `worktrees.changed`，设置写入仅限管理者，按修订号校验并持久保存项目默认父目录与预览预设。事件携带 ID、修订、序号和变化摘要。后续方法沿用同一注册入口和校验。

- [ ] 写 `worktree_authz_matrix` 和 `dual.py --case create`，断言 `assert ipc_result['id'] == gateway_result['id']`，同键异参拒绝，陌生成员列表、父目录读取、订阅均看不到私有树，管理员没有终端接管权。
- [ ] `coretest worktree_authz_matrix` 与 `python3 qa/worktrees/dual.py --case create` 应在新谓词或方法缺失处失败。
- [ ] 按项目可见权、目录选择、执行与 `manageable` 分别验证。Capability、Agent 和 RPC 共用服务，接入发现、方法分类与事件过滤，主体来自认证上下文。缺号读快照，启动对账，撤权清理订阅。复用 `qa/project_cwd/dual.py` 同时启动真实 IPC 和配对 WSS。
- [ ] 重跑两项，另跑 `coretest method_census` 和 `coretest method_visibility`，核对两端方法清单和事件顺序。
- [ ] 提交 `git commit -m '通过统一工作树能力接通 IPC 和 Gateway'`。

### Task 4 · 多会话与五任务执行

**Files:** 新增 `src/projects/worktrees/sessions.rs`，修改 `src/projects/{binding,run_context}.rs`、`src/gateway/handlers/{agent,worktrees}.rs`、`src/gateway/execution_engine/run_loop/mod.rs`、`src/teams/dispatcher/runner.rs`、`src/capability/code_workers/operations.rs`、`src/tools/fs_scope.rs`、`qa/worktrees/dual.py`。

**Interfaces:** 消费任务 3 权限、任务 1 会话表。输出 `WorktreeService::session_root(&self, actor: &str, session_key: &str) -> Result<Option<RunDirectory>, WorktreeError>`，`None` 仅限无绑定。`worktrees.sessions.create` 按 `id, operation_id` 返回 Core 会话键，首会话在创建阶段幂等生成。将任务 2 的创建流程扩充为对账完成后先确保首会话已关联再发布 `Ready`，旧记录按原操作键补齐。

- [ ] 写 `worktree_session_scope`、`dual.py --case runs`。五树分别写同名唯一标记，断言 `assert max(starts) < min(finishes)`、`assert len(set(markers)) == 5`。覆盖多会话、重连、无工作树字段、子运行、兄弟树写入拒绝、无效绑定和普通房间。
- [ ] `coretest worktree_session_scope` 应因缺少绑定解析失败。
- [ ] 固化会话归属，首条消息、恢复、工具与后台派发从 Core 获取执行根，拒绝客户端覆盖。显式隔离能力仍从任务树固定提交创建临时树。复用运行入口，按任务独立启动和重试，主仓扫描排除受管目录。
- [ ] 重跑单测与 `python3 qa/worktrees/dual.py --case runs`，检查五个真实运行的重叠区间和子代理临时目录收尾。
- [ ] 提交 `git commit -m '绑定任务会话与并行运行目录'`。

### Task 5 · 任务终端

**Files:** 修改 `shared/protocol/src/pty.rs`、`src/capability/tool_adapters.rs`、`src/gateway/{handlers/pty,pty/manager,pty/types}.rs`、`interfaces/panel/src/terminal.rs`、`interfaces/panel/modules/Terminal.tsx`、`qa/worktrees/dual.py`。

**Interfaces:** 消费 `WorktreeId` 和任务 3 授权。PTY 创建、清单和拥有者记录增加 `worktree_id: Option<WorktreeId>`。`Terminal` 接收可选 `worktreeId: () => string`，详情附加仍按会话与 Provider 代次校验。

- [ ] 写 `worktree_pty_ownership` 与 `dual.py --case pty`，断言 `assert listed_ids == {owned_id}`。覆盖 `cd` 后归属、旧协议、跨树输入、重连和退出后重建。
- [ ] `coretest worktree_pty_ownership` 先确认缺失所有权字段。
- [ ] 从 Core 注入启动目录，过滤列举、附加、输入、调整大小和关闭。无筛选的旧客户端不得枚举私有 PTY，切换仅解除附加，重启不伪造进程。
- [ ] `coretest worktree_pty_ownership`、`cargo test --locked -p aleph-protocol pty`、`python3 qa/worktrees/dual.py --case pty` 通过。
- [ ] 提交 `git commit -m '按任务隔离终端归属和重新附加'`。

### Task 6 · 工作树变更审查

**Files:** 新增 `src/projects/worktrees/changes.rs`、`interfaces/panel/modules/worktrees/Changes.tsx`，修改协议、任务 3 能力与 RPC 模块、`interfaces/panel/modules/chat/Diff.tsx`、`qa/worktrees/dual.py`。

**Interfaces:** `worktrees.changes(id, revision, cursor)` 返回含 `generation` 的文件页，`worktrees.diff(id, generation, file_id, cursor)` 返回补丁页、二进制或截断标记。文件标识由 Core 分配。`Changes(props: {sdk: PanelSdk; worktreeId: () => string}): JSX.Element`。

- [ ] 写 `worktree_changes_matrix`，断言 `assert_eq!(files.len(), expected.len())` 并逐文件核对基线累计、已提交、暂存、未暂存、未跟踪、重命名、删除、二进制、超大文件和非 UTF-8 名称。验证外部写入后旧代次被拒。
- [ ] `coretest worktree_changes_matrix` 先因缺少变更读取失败。
- [ ] 使用 Git 的 NUL 分隔输出与原始路径，详情按需读取。按设计中的基线、索引、HEAD、工作区代次限制缓存，重新检查外部变动。复用补丁渲染，保留原工具 Diff。
- [ ] 重跑单测与 `python3 qa/worktrees/dual.py --case changes`，比对真实 Git 输出和五树唯一标记。
- [ ] 提交 `git commit -m '提供按树分页的 Git 变更审查'`。

### Task 7 · 受管预览和隔离浏览器

**Files:** 新增 `src/projects/worktrees/preview.rs`、`interfaces/panel/modules/worktrees/Preview.tsx`，修改协议、任务 3 能力与 RPC 模块、`src/capability/browser_source.rs`、`src/gateway/server/browser_live_runtime.rs`、`interfaces/panel/modules/chat/BrowserWorkspace.tsx`、`qa/worktrees/dual.py`。

**Interfaces:** `worktrees.preview.start(id, operation_id, command)` 返回受管进程 ID 和就绪状态，`worktrees.preview.stop(id, operation_id, process_id)` 返回停止结果。`PreviewCommand` 包含 executable、argv、relative_cwd、port、readiness_path，端口枚举 `Fixed(u16)`、`Env(String)`、`Argument(usize)`。`Preview` 与 `Changes` 同参数。

- [ ] 写 `worktree_preview_ownership` 与 `dual.py --case preview`。验证 `assert attempts == 3` 仅针对连续动态绑定冲突，固定端口只试一次。另测外部服务存活、五页标记、同域 Cookie 隔离、旧帧、拒绝审批与隔离不可用。
- [ ] `coretest worktree_preview_ownership` 先确认缺少预览接口。
- [ ] 接入现有批准和进程管理。支持手动地址、经批准的命令与管理员预设。验证端口归属和回环 HTTP 就绪后打开专属上下文，失败禁用自动打开。远程走受权实时查看器，停止只作用于已验证的进程树。
- [ ] 重跑单测与 `python3 qa/worktrees/dual.py --case preview`，以真实浏览器页面、端口和进程记录为准。
- [ ] 提交 `git commit -m '隔离任务预览服务和浏览器上下文'`。

### Task 8 · 合并、归档、恢复和移除

**Files:** 新增 `src/projects/worktrees/lifecycle.rs`，修改协议、任务 3 能力与 RPC 模块、`qa/worktrees/dual.py`。

**Interfaces:** `worktrees.archive/restore` 消费 `id, revision, operation_id`。`worktrees.merge/remove` 分为申请和确认，申请返回 `ReviewTicket` 绑定主体、操作、仓库、树、版本及两端提交，确认消费票据并重新授权。

- [ ] 写 `worktree_lifecycle_guards`。对分叉、目标切换、过期票据、忽略文件、被替换目录、进程拒绝停止断言 `assert_eq!(head_before, head_after)` 和 `assert!(path.exists())`。另测快进、恢复、重复删除、离职成员清理、会话历史保留。
- [ ] `coretest worktree_lifecycle_guards` 应先因缺少生命周期方法失败。
- [ ] 实现设计状态机，先停止受管资源，确认锁内复检。只允许已指定且已检出的目标快进。移除只处理已归档且全量检查干净的目录，失败保留诊断，禁止删除分支。恢复与启动对账复用任务 2。
- [ ] 重跑单测与 `python3 qa/worktrees/dual.py --case lifecycle`，验证管理者跨端确认和撤权拒绝。
- [ ] 提交 `git commit -m '保护工作树合并和显式移除'`。

### Task 9 · 共享 Panel 一屏闭环

**Files:** 新增 `interfaces/panel/modules/worktrees/{Workbench,TaskList,TaskEditor}.tsx`、`interfaces/panel/modules/worktrees/{selection,selection.test}.ts`、`qa/worktrees/panel.py`，修改 `interfaces/panel/{App.tsx,modules/Projects.tsx,modules/Chat.tsx,shell/Shell.tsx,shell/WorkspacePane.tsx,shell/sdk.ts}`。

**Interfaces:** 消费前八项契约。`Workbench(props: {projectId: string; sdk: PanelSdk; chinese: () => boolean}): JSX.Element`。`selection.ts` 输出 `isCurrent(request: ViewToken, active: ViewToken): boolean`，令牌含连接、主体、项目、树和视图代次。

- [ ] 写 `worktree_switch_drops_late_reply`，断言 `expect(isCurrent(before, after)).toBe(false)`，包括 A→B→A。`panel.py` 断言普通聊天不创建目录、创建后首会话唯一、切换后草稿独立、后台通知不抢焦点，撤权清空敏感视图。
- [ ] `python3 qa/worktrees/panel.py --both` 先在缺少新建任务入口时失败。
- [ ] 复用共享导航、会话、终端与右栏。实现任务表单、可配置父目录、首轮显式运行、批量启动、独立重试、审批与生命周期操作。宽屏同时显示 Diff 和预览，窄屏可切换，保留原生窗口避让。中英双语，选择与草稿只存客户端内存，断线重读快照。
- [ ] `nsh test interfaces/panel`、`nsh check interfaces/panel`、`cargo test --locked -p aleph-panel-ui` 和 `python3 qa/worktrees/panel.py --both` 通过。两端实际渲染宽窄视图，记录键盘焦点、五树切换、审批错误恢复及截图。
- [ ] 提交 `git commit -m '在共享 Panel 内完成多工作树开发闭环'`。

### Task 10 · 回归门禁、性能复测与索引校正

**Files:** 新增 `qa/worktrees/{check,test_check}.py`，修改 `qa/worktrees/{baseline,dual,panel}.py`、`.github/workflows/aleph-core-ci.yml`、`docs/reference/{FEATURE_LOCATOR,SUBSYSTEM_ROUTING,DESKTOP_SHELL,TERMINAL_RUNTIME}.md`。

**Interfaces:** `qa/worktrees/check.py` 暴露 `check(evidence: dict) -> int`。`python3 qa/worktrees/check.py --both --samples 30` 汇总上述场景、两通道日志、截图和基线对照，任一必测项未运行或失败均非零退出。

- [ ] 写 `test_incomplete_evidence_fails`，断言 `assert check(missing_gateway) != 0`，另注入缺失运行、跨树标记和过期文档链接。
- [ ] `python3 -m unittest discover -s qa/worktrees` 先确认缺少检查逻辑。
- [ ] 对照任务 1 复测，新增指标只报绝对值，分别报告 P50/P95、五任务 CPU、峰值内存、调用数与代码净变化。把每次评审发现加入所属测试或类型约束，清除迁移后无调用的分支和重复状态。CI 按所需平台执行并保留脱敏证据。校正 FEATURE_LOCATOR 第 363 行、§3.12a、§6.11 和项目房间入口，校验引用路径。
- [ ] 重跑发现测试、`coretest worktree`、`python3 qa/worktrees/check.py --both --samples 30` 与 `git diff --check 5d5e230fef`。逐项列出实测值、未达目标和平台覆盖，缺证据不标通过。
- [ ] 提交 `git commit -m '固化工作树双端回归和性能证据并校正功能索引'`，最终按 `5d5e230fef..HEAD` 做整分支评审。
