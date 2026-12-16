# Controlled Shell and native authorization Implementation Plan

2026-12-15 · [本机临时授权实测 / Local consent evidence](../runs/2026-12-15-shell-local-auth.md) · macOS 已验证一把临时硬件密钥的登记、一次放行、签名、验签和撤销。Debian 已验证隔离安装与取消，真实 Xfce 无提示检查通过。配对 Gateway 的普通执行审批已核对允许和拒绝。本机授权交接、正式安装和 GitHub 网页授权仍需独立验收。 / macOS passed one ephemeral key enrollment, release, signature, verification and retirement. Debian passed isolated installation and cancellation checks. Live Xfce preflight passed without prompting. Paired Gateway execution approval passed allow and deny checks. Native handoff, production installation and GitHub web authorization remain open.

2026-12-15 · [本机接线验证 / Local wiring verification](../runs/2026-12-14-shell-trusted-operator.md) · Unix 自有启动现复用受保护配对凭据和 Core 的显式选项。受信 macOS 安装可在无目录时查看和撤销既有绑定。仍缺正式签发者、系统执行器与签署实测。三平台九格保持隐藏。 / Owned Unix launches now reuse protected pairing and explicit Core choices. A trusted macOS owner can inspect or revoke existing bindings without a catalog. The production issuer, executors and signed acceptance are outstanding. All nine combinations stay hidden.

2026-12-14 · [续办验证 / Follow-up verification](../runs/2026-12-14-shell-authority-followup.md) · T3 已接通 Unix 进程创建确认、审批通知和回复写入复验。Windows 拒绝需要创建确认的作业。外部服务提交未验。T6–T8 仍缺正式宿主签发和系统执行。 / T3 now checks Unix process creation, approval notices and response writes. Windows refuses jobs requiring launch confirmation. Remote service commits remain unverified. T6–T8 still need production issuance and system execution.

2026-12-14 · [首轮记录 / Initial run](../runs/2026-12-14-shell-authority-live.md) · T3 已加入逐帧复验、通道回执、会话变更和受保护的 Unix 提交。T6–T8 具备交接、安装和密钥读回契约，仍缺签署助手和生产执行。T9 仅有分项验收。 / T3 covers per-frame checks, channel receipts, session changes and guarded Unix submission. T6–T8 include handoff, installation and key readback contracts. Signed helpers and production execution remain open. T9 has partial evidence.

2026-12-13 · [验收记录 / Verification](../runs/2026-12-13-shell-local-operator.md) · 已验证配对 Panel 上的受控 Git。通道权限重验、Windows 隔离进程和原生授权未完成。未勾选的条目包括部分实现或只在特定平台验证的工作。 / Paired Panel Git was verified on macOS. Channel revalidation, isolated Windows Git and native consent remain incomplete. Unchecked items include partial and platform-limited results.

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在三层授权下完成普通 CLI 交互、系统安装、密钥解锁和 GitHub 登录。 / Complete CLI interactions, installation, key access, and GitHub login under existing policy.

**Architecture:** Rust Core owns decisions and job state. The existing sandbox owns child I/O. A typed native operation crosses the desktop boundary only after Core admission. / Core 负责裁决和作业状态。沙箱负责子进程 I/O。原生操作经 Core 准入后才交给桌面端。

**Tech Stack:** Rust, Tokio, Aleph Capability, sandbox provider IPC, Desktop Bridge, NSH Panel, Python QA.

**Spec:** [已确认设计 / Approved design](../specs/2026-12-12-shell-native-auth-design.md) · `d1ee634ab1` · base `3bd72ddd2b`.

## Global Constraints

- 仅在 `.worktrees/shell-native-auth` 和 `.worktrees/` 下隔离的任务分支工作。独立交付物可并行，主负责人集成、复测、提交。 / Isolate writers under `.worktrees/`. Parallelize independent deliverables. The lead integrates, verifies, and commits.
- Global、Agent、Channel 和角色上限由现有 Core 合并。保留 Plan、Ask、Auto、Full、工具声明、无人值守拒绝、命令硬拒绝和单次审批。 / Preserve existing composition, role limits, tiers, tool checks, unattended denials, mandatory command rules, and one-use consent.
- 复用 `bash`、原进程 ID、游标、生命周期、单次审批和 Capability 租约。保留 Linux JSONL。不得开放任意终端字节、提权脚本或秘密回传。 / Reuse Bash jobs, cursors, lifecycle, one-use approval, and leases. Preserve Linux JSONL. Exclude raw terminal input, elevated scripts, and secret return paths.
- 操作系统、安装器和登录界面只在受信主机交互。实测用隔离账号、无害包和合成数据。未验证的能力不发布。 / Native consent stays on the trusted host. Use isolated identities, harmless packages, and synthetic data. Keep unverified paths unavailable.
- QA 使用相同配置分包构建。`aleph-sandbox-provider` 和 `aleph-computer-use-provider` 各自传 `-p PACKAGE --bins`，Core 只传 `-p alephcore --bin aleph-server`。`PATH` 取隔离产物 `aleph-server` 的绝对路径，`DIR` 是 `graphify-out/recon/` 下独立证据目录。 / Build each provider with `cargo build --locked -p PACKAGE --bins` and Core with `cargo build --locked -p alephcore --bin aleph-server`. Replace `PATH` with the absolute server path and `DIR` with a separate evidence directory under `graphify-out/recon/`.
- 命令均从隔离分支根目录运行。`core FILTER...` 表示 `cargo test --locked -p alephcore --lib -- FILTER...`。每步先记录目标断言失败，再运行同一命令至通过，要求目标测试数非零。提交只包含本任务路径。 / Run from the isolated root. Expand `core` as shown. Record the intended failure, rerun the identical selection to green, and reject empty selections. Commit only task paths.

## Review Focus

| 条件 / Condition | 预期行为和验证 / Expected behavior and test |
| --- | --- |
| 其他审批抢先写审计 / Interleaved approval | 按本次唯一标记校验真实批准人 / Correlate before asserting the actor · T1 |
| 提示在授权等待中失效 / Stale question | 关闭旧输入，禁止迟到写入 / Discard the old input · T3, T4 |
| 远程成员被撤权或桌面会话切换 / Revoked sender or changed desktop | 原许可不得消费 / Reject commit · T3, T6 |
| 安装器更换依赖或脚本 / Installer changes dependencies or scripts | 重新解析审批，禁止旧事务 / Re-resolve and reauthorize · T7 |
| `gh` 返回成功但账号为空，或落盘前撤销 / Empty account on success or revocation before storage | 禁止恢复和明文写入 / No resume or plaintext write · T8 |

---

## 基线与责任划分 / Baseline and ownership

2026-12-12 macOS 未改产品的 `alephcore-694538e4dd976058`。第一组 60 项均包含在扩展组 342 项内，342 项全部通过。另一组 72 项首跑 71 通过，1 失败。该组并行复跑 5 次中 4 次失败，串行复跑 13 次均通过。原始本地输出在 `graphify-out/recon/`。 / Unmodified macOS binary. The 60-test set is a subset of the passing 342. A separate 72-test set failed once on first run, then on four of five parallel reruns and zero of thirteen serial reruns. Local logs live in `graphify-out/recon/`.

主负责人先固化基线、授权与公共接口。T4 进程、T7 安装和 T8 登录的实现者按文件边界交付。共享注册、调度和 Panel 文件由主负责人合并。新审阅者检查授权与跨平台证据。 / The lead owns baseline, policy, contracts, shared dispatch, registration, and Panel integration. Separate workers own process transport, installation, and login after their dependencies land. A fresh reviewer checks authorization and native evidence.

### Task 1: 审批取证与对照 / Approval attribution and comparison

**Files:** `src/gateway/handlers/exec_approvals.rs`, `src/exec/manager.rs` (reference), new `qa/sandbox/shell_interaction.py`, `qa/sandbox/shell_security_native.py`.

**Interfaces:** `resolution_audit_ignores_a_spoofed_client_actor()` and `python3 qa/sandbox/shell_interaction.py baseline --binary PATH --out DIR`.

- [x] 在测试的全局接收器先放入另一条无署名批准记录。本次使用唯一无敏感信息的测试命令标记。 / Enqueue an unrelated actorless event first. Give the test approval a unique nonsecret command marker.

```rust
assert_eq!(row.actor_user.as_deref(), Some("Panel (u-alice)"));
assert_ne!(row.actor_user.as_deref(), Some("spoofed-admin"));
```

- [x] `core resolution_audit_ignores_a_spoofed_client_actor` must fail on the unrelated row. / 确认首条无关记录可稳定复现失败。
- [x] 在同一个 2 秒期限内按本次唯一命令标记和事件类型找记录，不能按预期用户名筛选。保留真实 RPC 和生产审计路径。 / Match event type and marker under one two-second deadline. Never filter by expected actor. Preserve real RPC and production audit.
- [x] 运行 `core approval::operator_requester:: gateway::channel_policy:: gateway::desktop_capability::session:: gateway::handlers::exec_approvals:: sandbox::scrub:: tools::protected_input::` 并行 10 次，串行 1 次。加一项漏记负例。 / Require zero failures in ten concurrent-suite runs and one serial run. Verify missing evidence fails.
- [x] 原始基线使用 `3bd72ddd2b` 隔离检出，在相同机器保留基线产物。保存原始构建哈希、合成负载、命令和结果分布。基线与候选用同一脚本。 / Build `3bd72ddd2b` in its own linked checkout. Save build hashes, synthetic inputs, commands, and distributions using one runner for both builds. Commit `test(shell): isolate approval evidence and capture baseline`.

### Task 2: 受保护的调用契约 / Protected call contract

**Files:** `src/builtin_tools/{bash_exec,bash_jsonl,mod}.rs`, new `src/builtin_tools/bash_interaction.rs`, `src/tools/protected_input.rs`, `src/tools/scoped/{mod,dispatch}.rs`, `src/sandbox/{command_policy/mod,command_policy/rules,command_policy/normalize,workspace/mod,scrub}.rs`.

**Interfaces:** `Interaction::parse(args: serde_json::Value) -> Result<Interaction, &'static str>` with `Start`, `Answer`, `Close`, `Install`, `Login`, `Unlock`. `project_arguments(name: &str, args: &Value) -> Option<Value>` retains only safe operation, ID, and status fields. Keep existing Linux `Operation` wire behavior.

- [x] 添加私有字段、非法组合、密码投递、长输入和分块输出测试。 / Add private-field, mixed-mode, secret-delivery, length, and split-output cases.

```rust
assert!(Interaction::parse(json!({"process_action":"write_stdin","process_id":1,"answer":"yes"})).is_err());
assert!(is_protected("bash", &json!({"prompt_id":"p","answer":"CANARY"})));
assert!(!project_arguments("bash", &input).unwrap().to_string().contains("CANARY"));
```

- [x] `core bash_interaction protected_input:: command_policy:: scrub::` must catch unprotected input. / 确认旧路径暴露测试失败。
- [x] 先分类再解析，错误请求也走保护投影。禁止 `cmd` 与交互字段混用。仅接受 `stdin_profile=git_object_type`、`process_action=write_stdin` 配合原进程、单次 `prompt_id` 和一个类型化 `answer`，或独立 `close_stdin`。原生请求使用互斥的 `native_action`。有界解析前置到共享命令 hook，按已识别的密码投递语义拒绝，保持普通命令和既有硬规则。 / Classify even invalid calls before parsing. Use mutually exclusive shapes and a shared bounded preflight. Block recognized secret delivery across Bash, Code Exec, and automation. Keep capability projection off until the corresponding live route exists.
- [x] 复跑上组及 `core bash_jsonl bash_exec automation_tool`，检查摘要、事件、日志没有原始回答。 / Rerun both sets and assert no raw answers in summaries, events, or logs. Commit `feat(shell): protect interaction arguments and command admission`.

### Task 3: 实时权限与消费 / Live authority and consumption

**2026-12-13 · #26 阶段验收 / Scoped verification**

配对个人 Panel 已补齐逐帧审批发布前与实际提交时的权限复验。等待不持有变更锁。JSONL 发布绑定仍开放的管道与输入前缀，Git 发布绑定活动作业和 Provider，异步等待后重新验证结果接收权。账户停用或角色变化后，恢复原状态也不能复用旧请求。仍拒绝无法完整保护的通道覆盖及社交通道交互。跨通道正向端到端、正式原生授权和全量回归仍未验收。

Paired personal Panel frames now recheck authority at approval publication and commit. No mutation guards span human waits. JSONL checks the open pipe and prefix. Git checks the live job and provider, then revalidates result delivery after waits. Restoring a role or account cannot revive an old request. Unsupported channel overrides and social Shell input remain denied. Positive cross-channel execution, signed consent and full regression remain open.

| 版本与环境 / Revision and platform | 结果 / Result |
|---|---|
| macOS · `a2ffd4da42` | Core 定向 / focused 511 passed. InboundRouter + ChannelRegistry 223 passed, 5 ignored (缺少受信飞书组件 / trusted Feishu companion required). |
| Debian 13 · `36ccd5e87c` | Core 定向 / focused 522 passed. 真实 jq 单独复跑 / separate live jq 5/5. |

`a2ffd4da42` 的真实 jq 清理断言连续失败四次。取消丢弃管道后允许已证实回收的正常退出或已确认终止，仍检查禁止额外写入和显式 EOF。最后一项改动仅涉及 Linux 测试。复跑用 [paired_jsonl_linux.sh](../../../qa/sandbox/paired_jsonl_linux.sh)，将 Core 测试程序置于按安装布局部署的 Provider 旁，使用委托的用户 cgroup。

The live jq cleanup assertion failed four times on `a2ffd4da42`. Dropping the pipe on cancellation allows either a reaped clean exit with exact output or confirmed termination. The test still checks for unauthorized writes and explicit EOF. Only the Linux test changed. Rerun the linked script with the Core test executable beside the staged provider and a delegated user cgroup.

**Files:** `src/gateway/execution_engine/{mod,turn_permissions,shell_effect}.rs`, new `src/gateway/execution_engine/shell_authority.rs`, `src/gateway/{channel_policy,inbound_router/executor,inbound_router/permission,server/connection/dispatch,busy_queue/spawn}.rs`, `src/approval/operator_requester.rs`, `src/sandbox/{shell_policy,shell_input,shell_lifecycle}.rs`.

**Interfaces:** `ShellAuthority::prepare(&self, action: &Interaction) -> Result<Attempt, ShellEffectDenied>` is async. `Attempt` has private fields and no `Clone`, `Serialize` or `Deserialize`. `Attempt::commit<T>(self, effect: impl FnOnce() -> T) -> Result<T, ShellEffectDenied>` consumes one attempt at the live guarded boundary. A native effect is a nonblocking release to the already authenticated, waiting helper. No permit can be queued for later consumption. / 许可不克隆、不序列化。原生提交只唤醒已经认证并就绪的执行方，不能排队迟到执行。 `ShellEffectDenied` and common checks become portable. Linux pipe operations remain platform-specific.

- [ ] 针对原通道拒绝、成员撤销、档位更换、换工作区、同名新代、过时问题和关闭会话，在批准前后注入变化。 / Inject policy, role, workspace, generation, question, and session changes while waiting.

```rust
assert!(attempt.commit(|| writes.fetch_add(1, Ordering::SeqCst)).is_err());
assert_eq!(writes.load(Ordering::SeqCst), 0);
assert_eq!(denied_route.prompt_count(), 0);
```

- [ ] `core shell_authority shell_effect turn_permissions:: exec_tier:: tool_permissions:: gate_chain::` must expose missing live checks. / 复现未覆盖来源的拒绝或复验失败。
- [ ] 复用合并规则和档位裁决，保留原调用限制，重新取得真实通道配置、角色和设备。Channel 入口从已验证的路由绑定身份。未覆盖来源拒绝。等待不持锁。按动作和调用复用相同审批，保持独立要求和逐帧批准。提交时持已有变更源的 guard，效果不得排队延迟发生。 / Reuse permission composition and verified ingress. Retain original limits, revalidate current owners, release locks during waits, and consume at the effect. Preserve independent approvals and per-frame consent. Reject missing owners.
- [ ] 复跑并在 Linux 验证 JSONL 旧路径，撤去每项关键检查应出现失败。 / Rerun including Linux JSONL and negative controls. Commit `feat(shell): bind effects to original and live permission sources`.

### Task 4: 进程输入与真实 Git / Process input and real Git

**Files:** `crates/aleph-sandbox-provider-ipc/src/{lib,workspace_fd}.rs`, `crates/aleph-sandbox-provider/src/{session,sandbox/driver,sandbox/platforms/common,sandbox/platforms/linux/bwrap,sandbox/platforms/macos/seatbelt,sandbox/platforms/windows/managed_launch}.rs`, `src/sandbox/{mod,driver,managed,workspace/mod,provider/mod,provider/transport,shell_input,shell_lifecycle}.rs`, `src/builtin_tools/process_registry.rs`, new `qa/sandbox/interaction_fixture.py`.

**Interfaces:** `ExecutionMode::GitObjectType`, `Answer::{Choice,Boolean,Line}`, `encode_answer(prompt: &Prompt, answer: &Answer) -> Result<Vec<u8>, ShellEffectDenied>`. Bind a single pending prompt to the job generation. Accept one exact-length hexadecimal Git object ID for the repository format. Output only `commit`, `tree`, `blob`, `tag`, or `missing`.

- [ ] 写候选帧重放、EOF 竞态、半写、退出尾部和程序替换测试。 / Cover replay, EOF races, partial writes, tail drain, and executable replacement.

```python
assert replies_before_eof == ['commit', 'tree', 'blob']
assert child_count == 1 and repeated_prompt_writes == 0
assert second_close == 'already_closed'
```

- [ ] `cargo test --locked -p aleph-sandbox-provider-ipc -p aleph-sandbox-provider` and `core shell_input process_registry::` must first expose missing mode or invalid acceptance. / 记录缺少模式或错误放行。
- [ ] 将现有定长数据通道与回答编码分离。固定受信 Git、授权仓库、`--no-replace-objects cat-file --batch-check=%(objecttype)`，清理环境、关闭 lazy fetch，禁止外部程序与网络。使用原有受监督执行。Unix 绑定专用写端，Windows 仅传限定子进程的写端。拒绝未原子提交或不确定写入后重放。测试程序覆盖连续布尔、枚举和数据问题，不进入发布目录。 / Separate framing from encoding. Use supervised native children, private writer handles, fixed Git invocation, no network or external execution, and no replay on uncertain delivery. Keep the dialogue fixture test-only.
- [ ] 三个平台复跑，断开、换代或重启后旧输入均失败。 / Rerun natively on all platforms and reject stale input after restart. Commit `feat(sandbox): supervise bounded cross-platform dialogue and Git input`.

### Task 5: 作业接线与恢复 / Job dispatch and recovery

**Files:** `src/tools/scoped/{mod,dispatch}.rs`, `src/gateway/execution_engine/shell_effect.rs`, `src/builtin_tools/{bash_exec,process_registry,process_journal,partial_output,code_exec,automation_tool}.rs`, `qa/sandbox/gateway_execution.py`.

**Interfaces:** `InteractionState::{AwaitingAnswer,AwaitingApproval,AwaitingNative,Verifying,Settled}` lives on the existing job. `next_action(&self) -> Option<AllowedAction>` only exposes current safe transitions.

- [ ] 通过真实 `chat.send` 比较配对、无权、无人值守和重连会话。 / Exercise paired, unauthorized, unattended, and reconnected callers through the real Gateway.

```python
assert original_job == read_job == answer_job
assert not old_session.can_answer and not restarted_job.can_answer
assert late_effects == 0 and output.count('CANARY') == 0
```

- [x] `python3 qa/sandbox/shell_interaction.py gateway --binary PATH --out DIR` must first fail to discover the new mode. / 先证明旧 Gateway 无此能力。
- [x] 只投影有效能力，通过 T3 提交 T4 的回答。保留 `yield_ms`、配额、游标、超时和取消语义。保留旧 JSONL 兼容参数，删除已迁移的重复分派和保护判断。重启只核验结果，不恢复输入权。 / Expose live capabilities only. Reuse job budgets, cursors, cancellation, and safe publication. Remove superseded dispatch and classification branches. Reconcile without replay.
- [x] 复跑 Gateway 以及 `core bash_exec process_registry:: partial_output protected_input::`。 / Require current-session replies, safe tails, and no cross-session effects. Commit `feat(shell): connect scoped interaction to existing jobs`.

### Task 6: 本机交接 / Native handoff

**Files:** `src/gateway/desktop_capability/{mod,session,provider,provider/platform,provider/transport}.rs`, `src/capability/computer_use.rs`, `src/gateway/handlers/exec_approvals.rs`, `desktop/shared/src/{computer_use_ipc,platform,lib}.rs`, new `desktop/shared/src/shell_auth.rs`, `crates/aleph-computer-use-provider/src/operations.rs`, `interfaces/panel/modules/chat/ExecutionApprovals.tsx` and adjacent `ExecutionApprovals.test.tsx`.

**Interfaces:** `NativeRequest::{Install,GitHubLogin,Unlock}` contains typed targets only. `NativeStatus::{NeedsOperator,AwaitingConsent,Verifying,Verified,Denied,Unavailable,Unknown}`. `resolve_operator(binding: &HostBinding) -> Result<OperatorSession, ShellEffectDenied>` rejects ambiguous desktops. `NativeRequest` is private to the admitted route.

- [ ] 测试不同请求人和批准人、冒充、多个桌面、换用户、重复批准和失效租约。 / Cover separate requester and approver, spoofing, multiple desktops, account switch, duplicate consent, and stale leases.

```rust
assert!(resolve_operator(&ambiguous).is_err());
assert_eq!(observed.native_requests, 1);
assert_eq!(observed.commits_after_revoke, 0);
```

- [ ] `core desktop_capability:: shell_authority exec_approvals::` and `nsh test interfaces/panel` must expose the missing handoff. / 验证缺失交接路径。
- [ ] 复用配对主体、桌面来源和已有审批 UI。请求载明目标主机、操作、来源和范围。只有绑定操作员能确认。没有可信桌面时允许已配对用户恢复。禁止普通桌面操作、截屏、键盘注入和会话回放读取或操作授权界面。禁止把通用桌面权限当作提权许可。 / Reuse the paired principal, provider generation, and approval view. Bind to the target operator. Offer recoverable status on UI absence. Exclude capture, input automation, and replay during trusted consent. Desktop access cannot grant elevation.
- [ ] 复跑、核验宽窄屏、拒绝/取消/恢复、无权限客户端不可见。 / Rerun, inspect wide and narrow views, and verify cancellation, recovery, and audience scoping. Commit `feat(shell): route native consent to the bound local operator`.

### Task 7: 安装事务 / Installation transaction

**Files:** new `src/gateway/execution_engine/shell_install.rs`, `desktop/{macos,linux,windows}/src/shell_install.rs`, corresponding `src/lib.rs`, `desktop/shared/src/shell_auth.rs`, `crates/aleph-computer-use-provider/src/operations.rs`, `scripts/nsh_package.sh`, `scripts/tests/test_nsh_package.py`, `desktop/nsh-shell/macos/bundle-local.sh`, new `qa/sandbox/native_install.py`.

**Interfaces:** `InstallPlan` binds host, installer, source, package, version, immutable artifacts, dependencies, and disclosed scripts. `verify_plan(approved: &InstallPlan, current: &InstallPlan) -> Result<(), ShellEffectDenied>` precedes T3 commit. `probe_installed(plan: &InstallPlan) -> NativeStatus` verifies the final version.

- [ ] 用签名测试包验证篡改、额外依赖、脚本变化、已安装和断线。 / Test tampering, extra dependencies, changed scripts, existing installations, and interruption with harmless packages.

```rust
assert!(verify_plan(&approved, &changed_scripts).is_err());
assert!(verify_plan(&approved, &extra_dependency).is_err());
assert_eq!(already_installed.spawn_count(), 0);
```

- [ ] `core shell_install` and `python3 qa/sandbox/native_install.py --self-test` must fail without identity checks. / 确认变更事务无法通过旧许可。
- [ ] macOS 签名安装助手、Linux polkit 受信安装服务、Windows UAC 受信安装助手只接受固定事务。系统同意后向 Core 复验，消费一次许可，再调用原生安装器。必须验证对端和签名，拒绝任意脚本、可替换的路径、无法界定的依赖和未知脚本。按平台补助手打包与签名检查。 / Use a signed macOS helper, Linux polkit service, and trusted Windows UAC helper. Verify peers, artifact identity, and the post-consent permit. Package and verify helpers. Refuse unbounded transactions.
- [ ] `python3 qa/sandbox/native_install.py --native --binary PATH --out DIR` on each isolated host. Require native allow, refusal, revocation before commit, and verified version without duplicate installation. / 三台隔离主机分别验证。Commit `feat(shell): scope native installation to a verified package transaction`.

### Task 8: 密钥与 GitHub 登录 / Key use and GitHub login

**Files:** `src/builtin_tools/shell_access.rs`, `src/secrets/shell_access.rs`, `shared/client/src/credential_store.rs`, new `src/gateway/execution_engine/shell_login.rs`, `desktop/shared/src/shell_auth.rs`, new `crates/aleph-computer-use-provider/src/shell_login.rs`, `crates/aleph-computer-use-provider/src/{main,operations}.rs`, new `qa/sandbox/native_login.py`.

**Interfaces:** `verify_account(status: &[u8], host: &str, account: &str) -> Result<(), ShellEffectDenied>` consumes private status bytes. `Unlock` references a configured purpose only. `GitHubLogin` binds the trusted executable, host, intended account, and required access.

- [ ] 覆盖空表、错账号、过期、缺权限、仿冒地址、明文回退和撤销。 / Test empty hosts, wrong identity, expiry, insufficient access, untrusted URLs, plaintext fallback, and revocation.

```rust
assert!(verify_account(br#"{"hosts":{}}"#, "github.com", "alice").is_err());
assert_eq!(revoked.local_writes, 0);
assert_eq!(failed_keyring.plaintext_files, 0);
```

- [ ] `core shell_login shell_access` and `python3 qa/sandbox/native_login.py --self-test` must reproduce the signed-out JSON false positive with an empty environment. / 使用空环境复现未登录但退出码为零。
- [ ] 使用 `gh auth status --active --hostname HOST --no-refresh --json hosts` 的受限私有输出。独立确认所需权限。由可信宿主负责官方网页登录、设备码和凭据库写入。禁止令牌进入参数、模型、普通 stdin 或日志。使用可禁止明文回退且能在保存前复验的受信认证路径。不能保证时引导修复安全存储。撤销后仅报告可能的远端授权并打开经核验的管理入口。 / Check private structured status and required access. Use trusted browser and key-store integration with pre-save authorization. Block plaintext fallback. Preserve existing grants and provide official recovery. Keep secret use purpose-bound.
- [ ] `gh` 外部授权与本地保存分开。不能以 `gh auth login --web` 进程成功作为安全存储的证据。官方设备授权由受信组件管理，设备码只出现在受保护的主机界面。账号主机与 scope 通过服务端回读，凭据只写已证实兼容的系统存储，写入失败禁止落盘回退。 / Separate external grant from local storage. A successful login process does not prove secure storage. Keep device codes on the trusted host. Verify host, identity, and scopes against the service. Use only proven compatible system storage and prohibit file fallback.
- [ ] `python3 qa/sandbox/native_login.py --native --binary PATH --out DIR` with isolated accounts. Verify no leaked canaries and no duplicate grants. / 实测三平台密钥库和浏览器，保留分平台结果。Commit `feat(shell): verify trusted browser login and native key use`.

### Task 9: 集成、性能与参考校对 / Integration, performance, and references

**Files:** `src/builtin_tools/bash_exec.rs`, `src/tools/scoped/dispatch.rs`, `src/gateway/execution_engine/mod.rs`, `qa/sandbox/shell_interaction.py`, `.github/workflows/aleph-core-ci.yml`, `docs/reference/{FEATURE_LOCATOR,SECURITY,SANDBOX,TOOL_SYSTEM,PROCESS_MANAGEMENT,DESKTOP_BRIDGE}.md`, new `docs/superpowers/runs/2026-12-12-shell-native-auth.md`.

**Interfaces:** `python3 qa/sandbox/shell_interaction.py compare --base PATH --candidate PATH --out DIR`. Use matched release settings, separate cold starts and human waits, and alternate order across 30 measured pairs after five warmups. Record raw samples, p50 and p95. New operations have no historical speedup.

- [ ] 先写真实调用对照，覆盖安装、凭据、普通输入与失败恢复。 / Add real request comparisons before enabling final routing.

```python
assert denied.launches == denied.prompts == denied.writes == 0
assert verified.effect_count == 1 and not leaked_canaries
assert all(len(values) == 30 for values in paired_samples.values())
```

- [ ] 旧产物应缺失新能力，负向对照必须能使门禁失败。 / Confirm missing behavior on baseline and failing negative controls.
- [ ] 仅按实际可用性注册操作。能力说明引导模型发起授权、核验并继续。删除过期分派与重复文案。对照 `bash_exec shell_access automation_tool partial_output shell_policy command_policy:: exec_tier:: tool_permissions:: turn_permissions:: gate_chain:: bash_jsonl process_registry::` 和 T1 全组，实跑 provider、Gateway、Panel 及三平台脚本。 / Advertise verified actions, remove obsolete paths, and rerun the 342-test selection, T1, and all platform suites. Include `nsh check interfaces/panel`, `nsh test interfaces/panel`, and `cargo test --locked -p aleph-panel-ui --test style_guard`.
- [x] 对比启动、首批输出、增量读取、提交和策略扫描。独立统计生产、测试、文档增减。若未达到 100 倍或减半，报告差距。将可重复的回归用例加入 CI。 / Compare launch, first output, reads, writes, and policy scans. Report actual gains and line counts against the 100× and half-size goals. Add deterministic CI regressions.
- [x] 校对 Full 档位、参数例外、平台支持、授权撤销和失败恢复。独立审阅后复测并提交 `docs(shell): publish verified contracts and regression evidence`。不合并或推送。 / Reconcile tier, platform, and recovery references with verified behavior. Review the whole branch, rerun affected checks, and commit evidence. No merge or push.
