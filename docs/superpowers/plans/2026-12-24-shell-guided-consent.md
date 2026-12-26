# Shell 主动授权与任务恢复 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让普通用户完成授权后自动继续原任务，无需执行命令、传递密码或粘贴回调。

**Architecture:** Rust Core 独占决定权。安全存储原子记录批准、提交事实和待送达事件，任务存储去重消费。受信宿主提供可发现的固定用途 Capability，共享 Panel 经 Desktop IPC 或 Gateway 访问相同状态。

**Tech Stack:** Rust、Tokio、rusqlite、Serde、NSH TSX、Python unittest、GitHub Actions。

**Spec:** [2026-12-24 已确认设计](../specs/2026-12-24-shell-guided-consent-design.md)

## Global Constraints

- 所有修改在 `.worktrees/shell-guided-consent` 的 `feat/shell-guided-consent` 分支。每项仅按列出的路径暂存和提交。保持 Rust Core 的权限权威、现有命令策略、沙箱、来源复验、已有单次审批和受控输入契约。
- 默认可信设备协同。委托默认关闭，启用后默认 1 次、1 小时，上限 10 次、24 小时。无截止时间的等待最长 24 小时。原生尝试最多 180 秒，尊重更短的期限。
- 仅 `Verified` 满足依赖。禁止重放结果未知的动作，禁止恢复旧连接的执行权。用户明确拒绝后不得通过替换工具、来源、版本或计划再次申请。
- 任何阶段都不提升通用 Shell，不暴露凭据，不用开发命令替代正式宿主。无受信执行器时保持不可用，并引导可行的登记、认证或设备选择。
- 双端验证命令为 `cargo test --locked -p alephcore --lib local_ipc` 与 `cargo test --locked -p alephcore --features test-helpers --test paired_shell_gateway`。从任务 1 起每项并行发起，隔离测试数据，分别记录实际命中测试名。测试为零、仅模拟通过或缺平台证据都不能记为真实通过。
- 每项按先失败后通过留存日志。测试片段给出最小断言，使用仓库现有 fixture 扩充输入。每项提交前运行 `git diff --cached --check`，使用 `git add -- <本项文件>` 和 `git commit -m '<本项消息>' -- <本项文件>`，不得连带其他路径。涉及新文件时在同项注册其父模块。

## Review Focus

1. 两个设备同时批准末次委托，至多一次提交（任务 3）。
2. 系统窗口拒绝与连接中断同时发生，保留拒绝且不误报成功（任务 2、6）。
3. 恢复事件已送达但确认丢失，同一任务步骤只恢复一次（任务 4）。
4. 浏览器登录后返回了另一账户，保留原任务的目标约束（任务 7）。
5. 切换会话后收到旧的审批响应，旧卡和按钮不可见（任务 9）。

---

## 文件与依赖

按以下顺序交付一套共用契约。任务 1 固定对照，2–4 建立决定、存储与续办，5 接入宿主和两种连接，6–8 各交付一类真实能力，9 完成共享交互，10 负责端到端回归、清理与交付证据。模块路径和责任在各项列出。每个宿主能力独立发布，依赖缺失时仅影响该能力。

### Task 1　固定双通道行为与性能基线

**Files:** 新建 `qa/sandbox/guided_consent.py`、`qa/sandbox/test_guided_consent.py`。扩展 `tests/paired_shell_gateway.rs`、`src/gateway/server/connection/local_ipc/tests.rs`。复用 `qa/sandbox/shell_interaction.py`。

**Interfaces:** 输入同一构建的两个独立测试实例。输出 `measure(transport: str, rounds: int) -> dict` 和 `compare(before: dict, after: dict) -> dict`。报告包含版本、平台、传输、样本数、失败数、分位数、吞吐、内存、空闲请求数和能力缺失原因。

- [ ] 写 `test_missing_action_is_not_zero_latency`，断言 `self.assertIsNone(report['unavailable']['p95_ms'])`。两端增加 `shell_guided_unbound`，断言 `assert!(targets.is_empty())`，验证无绑定时普通 Shell 仍可用。
- [ ] 运行 `python -B -m unittest discover -s qa/sandbox -p test_guided_consent.py`，确认缺少测量入口。先在原始版本捕获未提供目标的事实，禁止把预期硬拒绝改成失败。
- [ ] 实现 `baseline`、`compare` 子命令。`baseline --rounds N --output PATH` 测量当前构建，增加 `--reference PATH` 时以交替顺序运行冻结对照与当前构建并分别写入同目录的 `before.json` 和 `after.json`。用临时账户、独立数据目录、固定 100 条测试待办、单调时钟测量。冻结 `da1862e1cb` 对照产物至 `target/guided-consent/reference/`，基准驱动与两个版本分离，日志限定在忽略目录 `target/guided-consent/`。不把人等待时间计入系统延迟。
- [ ] 重跑单测和双端命令。执行 `python qa/sandbox/guided_consent.py baseline --rounds 30 --output target/guided-consent/before.json`，检查两端分别有记录、不可测项有原因。
- [ ] 提交 `test: 固定 Shell 授权双通道行为和性能基线`。

### Task 2　统一授权决定与拒绝语义

**Files:** 修改 `src/approval/mod.rs`、`src/gateway/execution_engine/shell_native.rs`、`src/gateway/execution_engine/shell_authority.rs`、`src/tools/scoped/dispatch.rs`，新建 `src/approval/guided.rs`、`src/approval/guided/tests.rs`。复用 `desktop/shared/src/shell_auth.rs` 的 `NativeStatus`。

**Interfaces:** 定义 `AuthorizationIntent`、`AuthorizationAttempt`、`AuthorizationView`、`Decision`、`SubmissionPhase`、`Observation`、`LiveGrant`。`prepare(intent: &AuthorizationIntent, origin: &VerifiedOrigin) -> Decision`，`transition(attempt: &AuthorizationAttempt, event: Event) -> Result<AuthorizationAttempt, TransitionError>`。依赖 `src/gateway/execution_engine/mod.rs` 现有模块注册，`VerifiedOrigin` 从 `shell_authority.rs` 的私有验证路径产生，只向协调器传递不可构造的只读证明。`LiveGrant` 只移动，不实现 Clone 或序列化。

- [ ] 写 `guided_refusal_survives_replan`，对同一根任务不同工具、来源、版本断言 `assert_eq!(next, Decision::Denied)`。写 `guided_refusal_and_uncertain_effect`，断言 `assert!(next.refused && next.status == NativeStatus::Unknown)`。增加明确未执行时 `Denied`、伪造终端提示不能创建意图及双角色决定矩阵。
- [ ] 运行 `cargo test --locked -p alephcore --lib guided_`，确认新契约缺失或旧逻辑错误。
- [ ] 依设计的稳定拒绝键、七个状态和三个提交阶段实现纯转换。以根任务、请求者、设备、动作、资源作为拒绝键。只有认证用户从卡片发起新意图才可重新申请。保留普通命令快速路径，不能由模型传入 `VerifiedOrigin`。
- [ ] 重跑 `guided_`、`cargo test --locked -p alephcore --lib shell_authority` 和双端命令，检查非法边全部拒绝。增加编译失败测试验证许可不可复制或编码。
- [ ] 提交 `feat: 统一 Shell 授权决定与副作用状态`。

### Task 3　事务存储、可信设备和委托

**Files:** 修改 `src/gateway/security/store/mod.rs`、`src/gateway/security/store/shell_operators.rs`，新建 `src/gateway/security/store/guided.rs`、`src/gateway/security/store/guided/tests.rs`、`src/approval/guided/coordinator.rs`。

**Interfaces:** 复用 `SecurityStore` 和 `BindingKey`。定义 `Delegation`、`AttemptId`、`Revision`、`Choice`、`Actor`、`GrantError`。协调器提供 `decide(id: AttemptId, revision: Revision, actor: &Actor, choice: Choice) -> Result<AuthorizationView, GrantError>`、`claim(id: AttemptId, revision: Revision, origin: &VerifiedOrigin) -> Result<LiveGrant, GrantError>`。`Actor` 从认证连接派生。

- [ ] 写 `guided_last_use_race`，双连接并发断言 `assert_eq!(claims.iter().filter(|v| v.is_ok()).count(), 1)`。写 `guided_delegation_limits`，断言 `assert_eq!((default.uses, default.ttl.as_secs()), (1, 3600))`，拒绝 0 次、11 次、86401 秒、撤销、过期、换设备、跨账户、登录及强制逐次审批用途。
- [ ] 运行 `cargo test --locked -p alephcore --lib guided_`，确认事务接口和迁移尚不存在。
- [ ] 在安全库新增版本化意图、尝试、角色决定、拒绝、委托和事件表。对活动意图设置唯一约束。提交前在短事务中复验修订、绑定代次、目标、期限、角色与撤销，原子扣减精确委托次数并记录 `SubmissionRecorded`。只允许签发者替代自己的决定。禁止持锁等待外部 I/O。安全存储降级时禁止授权。迁移不导入历史内存许可。
- [ ] 重跑上述测试和双端命令。增加旧库升级、重复打开、提交前撤销、清理到期记录、稳定拒绝键重启后有效的断言。检查事务失败时剩余次数不变。
- [ ] 提交 `feat: 持久化授权尝试并原子消费受限委托`。

### Task 4　任务自动恢复和断线核验

**Files:** 修改 `src/gateway/desktop_capability/shell_auth.rs`、`src/gateway/execution_engine/turn_permissions.rs`、`src/gateway/execution_engine/shell_native.rs`、`src/tasks/coordination/store/schema.rs`、`src/tasks/coordination/store/runs_graph.rs`、`src/tasks/coordination/store/mod.rs`，新建 `src/approval/guided/recovery.rs`、`src/tasks/coordination/store/guided.rs` 和 `src/approval/guided/recovery/tests.rs`。

**Interfaces:** `record_observation(id: AttemptId, observed: Observation) -> Result<(), GrantError>` 同事务更新核验结果和事件。`apply_resume(event: &ResumeEvent) -> Result<ResumeDisposition, ResumeError>` 由 `SqliteCoordTaskStore` 实现，返回已处理、已调度或无权恢复。`ResumeEvent` 只含尝试、步骤、任务、主体和修订标识。

- [ ] 写 `guided_resume_ack_lost`，重复投递后断言 `assert_eq!((effects, scheduled), (1, 1))`。写 `guided_crash_boundaries`，在提交前后、执行后、核验后、恢复确认前中断，逐项断言 `assert!(effects <= 1)`，未核验不得调度。另测聊天、协调任务、撤销及取消后迟到结果。
- [ ] 运行 `cargo test --locked -p alephcore --lib guided_`，确认现有内存交接无法跨重启消费。
- [ ] 对普通聊天建立最小持久化依赖步骤。任务库在同一事务内去重并调度，安全库收到确认后标记送达。崩溃后只补投递事件，不重放操作。移除 `NativeHandoffs` 重复的状态裁决，保留在线通知和取消。按截止时间和设备变更唤醒，未提交的任务重新验证来源，已提交任务只读核验。独立步骤继续推进。
- [ ] 重跑上述测试、`cargo test --locked -p alephcore --lib runs_graph` 和双端命令。验证 180 秒上限、86400 秒默认等待、旧输入权失效、权限只能收紧。
- [ ] 提交 `feat: 按核验结果恢复聊天与协调任务`。

### Task 5　登记、能力发布与两端协议

**Files:** 修改 `src/bin/aleph-server/commands/start/mod.rs`、`src/bin/aleph-server/commands/start/shell_enrollment.rs`、`desktop/nsh-shell/src/local_service.rs`、`desktop/nsh-shell/src/local_service/shell_enrollment.rs`、`desktop/nsh-shell/src/shell_operator.rs`、`src/gateway/desktop_capability/provider.rs`、`src/gateway/handlers/exec_approvals.rs`、`src/gateway/server/connection/mod.rs`、`src/gateway/server/connection/local_ipc/windows.rs`、`src/gateway/method_{admin,census,visibility}.rs`、`src/gateway/event_{scope,visibility}.rs`。新建 `src/gateway/handlers/exec_approvals/guided.rs`。测试沿用任务 1 两端文件及 `desktop/nsh-shell/src/shell_operator/tests.rs`。

**Interfaces:** `exec.approvals.pending` 返回 `AuthorizationView`，`exec.native.control` 扩展为经版本协商的 `{id, revision, action}`。新增 `exec.native.delegations.{list,create,revoke}` 与 `exec.native.changed`，在注册表展开为独立方法。`project_view(actor: &Actor, attempt: &AuthorizationAttempt) -> Option<AuthorizationView>` 按角色裁剪。

- [ ] 两端写 `shell_guided_actor_scope`，断言 `assert!(foreign_view.is_none())`、`assert_eq!(launches, 0)`，覆盖旧客户端、过期修订、重复决定、跨用户订阅、撤销及无执行器目标。
- [ ] 运行双端命令，确认旧协议缺少引导、修订和委托管理。
- [ ] 本机通过已验证私有连接建立登记和能力目录，补齐 Windows 命名管道接入，Unix 沿用已有身份验证。独立 Gateway 只路由到已登记执行主机。无绑定时投影可用的连接入口，登记完成重新发现目标。用统一角色校验连接 RPC、事件与方法清单。保留 `exec.approval.resolve` 和原有 `retry` 的未提交限制。
- [ ] 重跑双端命令、`cargo test --locked -p alephcore --lib exec_approvals` 和 `cargo test --locked -p aleph-nsh-shell --lib shell_operator`，验证仅 IPC 模式未额外监听网络。
- [ ] 提交 `feat: 接通可信设备登记和双通道授权协议`。

### Task 6　受限安装和系统认证

**Files:** 修改 `desktop/shared/src/shell_auth/native.rs`、`desktop/shared/src/shell_auth/install.rs`、`desktop/{windows,macos,linux}/src/shell_auth.rs` 和 `desktop/nsh-shell/src/local_service/shell_enrollment.rs`。在三个对应平台新增 `src/shell_auth/install.rs`。测试 `desktop/shared/src/shell_auth/native/tests.rs`、`qa/sandbox/test_native_install.py`、`qa/sandbox/native_install.py`。

**Interfaces:** 实现现有 `NativeLauncher` 和 `NativeCatalog` 接口。增加 `dispatch(attempt: NativeAttempt, grant: LiveGrant) -> Result<Receipt, GrantError>` 于 Core 协调器，`LiveGrant` 在 Core 消费。宿主只接收现有发布契约限定的动作。`Receipt` 包含尝试标识、决定、提交事实和脱敏证据引用。

- [ ] 写 `guided_install_refusal` 和 `guided_install_inventory`，分别断言 `assert_eq!(status, NativeStatus::Denied)`、`assert_ne!(wrong_version, NativeStatus::Verified)`。校验来源更换、已安装、签名不可用、重复提交、窗口消失、系统拒绝后断线。
- [ ] 运行 `cargo test --locked -p aleph-desktop --lib guided_install`，确认正式目录尚无可用实现。
- [ ] 通过按需隔离执行器接入 Windows UAC、macOS 受信系统助手和 Linux polkit。仅接受验证过的固定包事务，先查库存，再申请权限，最后独立读回。未验证安装身份不发布。开发临时安装不进入标准构建。
- [ ] 重跑 Rust 测试、双端命令和 `python -B -m unittest discover -s qa/sandbox -p test_native_install.py`。在各受控平台的可回滚测试环境记录真实认证、拒绝、库存和清理证据。缺失平台单列。
- [ ] 提交 `feat: 通过受信宿主完成固定安装和结果核验`。

### Task 7　GitHub 登录与受保护用密

**Files:** 修改 `desktop/shared/src/shell_auth/github.rs`、`desktop/shared/src/shell_auth/protected_use.rs`、`desktop/shared/src/shell_auth/native.rs`、`desktop/{windows,macos,linux}/src/shell_auth.rs`、`src/builtin_tools/shell_access.rs`，新建 `desktop/shared/src/shell_auth/github/callback.rs`。测试 `qa/sandbox/test_native_login.py`、`qa/sandbox/test_native_key.py` 和 `desktop/shared/src/shell_auth/github.rs` 内联测试。

**Interfaces:** 保持 `begin_github` 的设备页约束。新增仅宿主持有的 `BrowserAttempt` 和 `finish(self, response: CallbackResponse) -> Result<GitHubReadback, LoginError>`，回调上下文不可持久化。Core 只接收任务 6 回执和独立核验结果。

- [ ] 写 `guided_login_wrong_account`、`guided_callback_once`、`guided_no_plaintext_fallback`，断言 `assert_ne!(status, NativeStatus::Verified)`、`assert_eq!(accepted, 1)`、`assert!(!plaintext_created)`。覆盖空账户表、错误权限、过期、取消、回调重放和日志合成标记。
- [ ] 运行 `cargo test --locked -p aleph-desktop --lib guided_`，确认缺少自动回调适配器。
- [ ] 使用已登记官方客户端和受支持的标准授权库，精确校验回调、状态及有效期，提供方支持时启用 PKCE。取消关闭监听。可信 `gh` 受保护配置完成只读验证才恢复，不改全局 Git 配置。用密只在受信系统界面发生，保留原有固定 HTTPS 请求与逐次人工批准。
- [ ] 重跑上述测试、`cargo test --locked -p alephcore --lib shell_access`、双端命令及 `python -B -m unittest discover -s qa/sandbox -p 'test_native_*.py'`。用隔离测试账户验证官网授权、退出清理与无秘密日志，未注册客户端不得报告实测通过。
- [ ] 提交 `feat: 接入受保护浏览器登录和系统用密`。

### Task 8　固定目标 SSH 连接能力

**Files:** 新建 `desktop/shared/src/shell_auth/ssh.rs`、`desktop/shared/src/shell_auth/ssh/tests.rs`，修改 `desktop/shared/src/shell_auth.rs`、`desktop/shared/src/shell_auth/native.rs`、`src/gateway/execution_engine/shell_native.rs`、`src/secrets/ssh_config.rs`、`src/builtin_tools/shell_access.rs`。

**Interfaces:** 新增独立 `NativeRequest::SshConnect`，只含受信目标引用和账户标识。同步检查 `desktop/shared/src/shell_auth/enrollment/host.rs`、`src/gateway/security/store/shell_operators.rs`、`src/gateway/desktop_capability/shell_auth.rs` 的用途、目标和展示映射。运行 `rg -l 'NativeRequest::' src desktop` 复核全部分支和测试，开发专用安装、密钥与登录适配器显式拒绝该用途。`verify_connection(target: &NativeTarget, observation: &SshObservation) -> Observation`。保留 `ssh_config` 的静态查询和平台限制。

- [ ] 写 `guided_ssh_fixed_target`，断言 `assert_eq!(forwarded_agents, 0)` 和 `assert_ne!(unknown_host, NativeStatus::Verified)`。验证账户不符、无可信主机记录、委托、静态查询零网络访问。
- [ ] 运行 `cargo test --locked -p aleph-desktop --lib guided_ssh`，确认固定连接能力缺失。
- [ ] 通过受信宿主的标准 SSH 客户端和系统 Agent 提供固定主机身份核验及连接检查。无可信记录时走可信来源引导。禁止获得原始密钥、代理转发和通用远程命令。连接检查只发布账户与主机匹配结果。
- [ ] 重跑上述测试、`cargo test --locked -p alephcore --lib ssh_config` 和双端命令。使用隔离本地测试服务核对连接、取消、会话回收和静态模式。
- [ ] 提交 `feat: 添加独立的受控 SSH 连接检查能力`。

### Task 9　共享 Panel 引导、撤销与恢复

**Files:** 修改 `interfaces/panel/modules/chat/ExecutionApprovals.tsx`、`interfaces/panel/modules/chat/ExecutionApprovals.test.tsx`、`interfaces/panel/shell/sdk.ts`、`locales/{zh-Hans,en}/approval.json`，新建 `interfaces/panel/modules/chat/AuthorizationCard.tsx` 和 `interfaces/panel/modules/chat/DelegationSettings.tsx`。通过生成器刷新 `interfaces/panel/i18n/generated.ts`。

**Interfaces:** 使用任务 5 的投影和动作。`readNativeApprovals(records: unknown, session: string | null | undefined): NativeApproval[]` 保持旧数据兼容。`availableActions(view: NativeApproval): readonly NativeAction[]` 取已知动作和 Core 可用动作交集。

- [ ] 写 `guided_discards_late_session_response`、`guided_no_actions_for_unknown_revision`、`guided_idle_has_no_polling`，断言 `assert.deepEqual(cards, [])`、`assert.deepEqual(actions, [])`、`assert.equal(idleRequests, 0)`，补键盘、焦点、合并身份、取消和重连测试。
- [ ] 运行 `just panel-tsx-test`，确认旧轮询或卡片行为无法满足新断言。
- [ ] 实现精确影响说明、登记、允许本次、取消、重新申请、委托创建及撤销。呈现系统验证的下一步，不要求用户粘贴内容。订阅按修订更新，断线取快照，事件不可用且存在活跃请求时有界退避。切换会话清除旧请求与订阅。运行 `node tools/i18n/generate.mjs`。
- [ ] 重跑 `just panel-tsx-test`、`just i18n-check` 和双端命令。在真实 NSH 窗口及浏览器检查紧凑和宽屏、双语、读屏、键盘、焦点恢复、拒绝无重复弹窗、后台工作继续及自动续办。
- [ ] 提交 `feat: 在共享 Panel 主动引导授权和管理委托`。

### Task 10　端到端门禁、性能复测与旧路径清理

**Files:** 修改 `.github/workflows/aleph-core-ci.yml`、`qa/sandbox/replay_shell_gates.py`、`qa/sandbox/guided_consent.py`、`qa/sandbox/test_guided_consent.py`、`src/builtin_tools/bash_exec.rs`、`src/gateway/execution_engine/shell_native.rs`、`src/gateway/desktop_capability/shell_auth.rs` 及 `docs/reference/{FEATURE_LOCATOR,SANDBOX,SECURITY,TOOL_SYSTEM,DESKTOP_BRIDGE,WINDOWS_RUNTIME,LINUX_DESKTOP}.md`。新增 `docs/superpowers/runs/2026-12-24-shell-guided-consent.md`。

**Interfaces:** 沿用任务 1 的 `compare` 和仓库 `require_shell_tests`，报告分平台、通道、版本和场景给出实测结果。

- [ ] 写 `test_gate_rejects_zero_or_skipped` 和 `test_marker_absent_across_publications`，断言 `self.assertFalse(gate(empty_log))`、`self.assertNotIn(marker, published)`，覆盖拆分输出、Tail、回放、异常和恢复记录。检查审批、终端及恢复的旧功能仍命中测试。
- [ ] 运行任务 1 的 Python 单测，确认空日志、仅跳过或缺失目标用例不能通过新门禁。
- [ ] 将各任务必跑测试名加入实际 CI 和回放校验。按引用图移除重复状态、无条件刷新和手工授权提示，保留硬拒绝、必要兼容与未支持平台的准确说明。更新功能定位和对应参考文档，明确默认构建、开发构建与未验证项。
- [ ] 运行双端命令、`cargo test --locked -p alephcore --lib automation_tool`、`cargo test --locked -p alephcore --lib shell_access`、`just panel-tsx-test`、`just i18n-check` 以及 Python 回归。使用 `python qa/sandbox/guided_consent.py baseline --rounds 30 --reference target/guided-consent/reference --output target/guided-consent/after.json` 交替执行对照和新构建，再用 `python qa/sandbox/guided_consent.py compare --before target/guided-consent/before.json --after target/guided-consent/after.json` 生成对照。记录无授权路径、发现、100 个待办、重连和事件送达，分别统计生产代码、测试、文档及生成物。列出 100 倍与减半目标的实际差距及原始证据位置。
- [ ] 提交 `test: 固化 Shell 主动授权门禁与双端实测记录`。整分支检查 `git diff --check da1862e1cb...HEAD`，逐项确认文档与可用能力匹配。回退时先撤销新能力发布并停止新提交，保留待核验和审计记录，不让旧版本消费新格式待办。不得自动合并 main。
