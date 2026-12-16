# Shell 权限与交互 / Shell Policy and Interaction Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在本机桌面和配对 Web 上安全执行、续写并核验 Shell 作业。Run, continue and verify Shell jobs from desktop and paired Web.

**Architecture:** Rust Core 从连接取得来源，复用权限合并、作业和审批。Sandbox Provider 持有独立终端，受信宿主处理系统授权。Core derives origin from the connection and owns policy, jobs and approvals. Sandbox owns the separate terminal. Trusted hosts handle native consent.

**Tech Stack:** Rust, Tokio, existing Capability and provider IPC, NSH Panel TSX, Python 3.14, PowerShell 7.

**Spec:** [已批准设计 / Approved design](../specs/2026-12-14-shell-policy-design.md) at `72a64e18aa`. Product baseline `c1253ed882`.

## Global Constraints

- 在 `.worktrees/shell-policy` 工作，仅按路径提交。保留 `bash`、Git、JSONL、人工 `pty.*`、消息 Channel 和非 Shell 语义。Work on `refactor/shell-policy` with path-scoped commits. Preserve existing protocols, messaging, human PTYs and non-Shell behavior.
- 先验证来源和硬限制，再审批。等待时释放锁，消费与发布时同时满足原权限和实时权限。Check hard limits first. Release locks during waits. Guard commit and publication with both original and live authority.
- 生产仅发布已实测的组合。开发夹具不得写正式绑定。原生同意、操作提交和独立读回分别记录，秘密仅在可信界面处理。Publish verified combinations only. Separate fixture storage, consent, commit and readback. Keep secrets private.
- Windows 默认 PowerShell 7。UTF-8 普通输入上限 4096 字节，含可选尾随 LF。每组预热 5 次、实测至少 30 次。Default to PowerShell 7 on Windows. Bound each text frame including LF to 4096 bytes. Use five warmups and at least 30 measurements.
- 每项先在当前分支记录失败，再以同一命令复测。提交前运行 `git diff --cached --check`，仅暂存该项路径。Record red and green runs using the same command. Check the staged diff and commit only the listed task paths.

## Review Focus

1. 排队后换连接或 Agent 不能沿用旧句柄。Reject stale queued work after owner changes (2).
2. 低权限配置读取不能泄露其他入口规则。Keep other ingress policy private (3).
3. 非空 UTF-8 帧在边界不可截断或拆写。Reject overlong frames intact (5).
4. 审批过程中接收方转入受保护状态时零写入。No write on a protected transition during consent (6).
5. 退出后尾部跨块敏感文本仍须扣留。Withhold unsafe split output after exit (7).

**分工 / Ownership.** 主执行者负责 1–4 及整合。协议固定后，隔离的执行者分别负责 5–7、8、9–10。11 由主执行者复跑并请独立审阅者复核。仅并行推进不共享写入路径的任务。Lead owns 1–4 and integration. After contracts settle, assign separate worktrees under `.worktrees/` to 5–7, 8 and 9–10. Parallelize disjoint edits only. Lead reruns 11 and requests an independent branch review.

## Task 1 · 五个实验和基线 / Five experiments and baseline

**Files:** new `qa/sandbox/shell_policy_variants.py`, `qa/sandbox/test_shell_policy_variants.py`. Reuse `qa/sandbox/shell_interaction.py`.

**Interfaces:** `exercise(variant: str, scenario: str) -> dict` returns observed `effects`, `owners`, `closed`, `prompts` from an isolated process fixture. Variants `core`, `terminal`, `service`, `message`, `shared` correspond to design options 1–5.

- [ ] 测试 / Test `test_variants_record_observed_effects` with `assert len(results) == 5`, `assert results['core']['revoked']['effects'] == 0` and `assert results['core']['human']['closed'] == 0`.
- [ ] 运行 / Run `python -m unittest discover -s qa/sandbox -p test_shell_policy_variants.py`. Expect missing module.
- [ ] 每个实验分别实现真实差异，使用同一子进程和双入口事件。分别切换作业所有者、服务进程边界、消息注册生命周期或共享策略键。Implement distinct fixture paths for Core jobs, terminal-owned jobs, worker service, registered channel and shared key. Drive identical local/remote, revocation, disconnect, eviction and cleanup cases. Record actual receipts and exits. No hardcoded scores or production latency claims from fixtures.
- [ ] 复测通过，保存 `python qa/sandbox/shell_policy_variants.py` 的五列数据和基线安装哈希。Rerun green. Stage baseline server and matching provider from `c1253ed882` in a separate ignored evidence directory under the worktree. Record build flags, OS and binary hashes.
- [ ] 提交 / Commit `test: compare five Shell ownership and ingress paths`.

## Task 2 · 权限来源 / Verified origin

**Files:** `src/config/types/policies/{mod,tool_permissions}.rs`, `src/gateway/server/connection/dispatch.rs`, `src/bin/aleph-server/server_init.rs`, `src/gateway/handlers/agent.rs`, `src/gateway/busy_queue/spawn.rs`, `src/gateway/execution_engine/{shell_authority,turn_permissions,shell_effect,shell_dialogue,shell_native}.rs`, `src/tools/scoped/dispatch.rs`, `tests/gateway_ui_ingress.rs`.

**Interfaces:** `PanelIngress::{DesktopIpc, GatewayPanel}`, `PoliciesConfig.panel_ingress: PanelIngressPolicies` with optional `desktop_ipc` and `gateway_panel` typed as `ToolPermissionsConfig`. `PanelIngressPolicies::get(&self, origin: PanelIngress) -> Option<&ToolPermissionsConfig>`. Generalize `current_paired_shell_origin()` to `current_panel_shell_origin() -> Option<PanelShellOrigin>` carrying distinct live proofs.

- [ ] 增加 / Add `shell_policy_same_label_different_origin`, `shell_policy_queued_owner_change`, `shell_policy_missing_or_spoofed_origin`. Assert `assert_eq!((local_effects, web_effects), (1, 0))` for identical `gui:chat` and `assert_eq!(stale_effects + forged_effects, 0)` after reconnect, agent replacement or forged metadata.
- [ ] 运行 / Run `cargo test --locked -p alephcore --lib --test gateway_ui_ingress shell_policy_`. Expect absent origin or incorrect counts.
- [ ] 以 `DispatchPeer` 为证据，扩展队列、草稿、快捷入口及子任务传递。Carry the private origin from the actual peer through queued, draft, shortcut and child paths. Replace pairing-only route assumptions at every consumer. Use existing `ToolPermissionsConfig::merge` in Global → Agent → ingress order, preserve role ceilings, glob and exact semantics. Retain separate Channel receipts and current membership checks. Never deserialize an authority from request metadata.
- [ ] 复测并覆盖断线、重启、消息通道退役和空配置兼容。Rerun green including disconnect, restart, retired messaging source and absent policy entries.
- [ ] 提交 / Commit `feat: bind Shell policy to the verified panel origin`.

## Task 3 · 配置及 Panel / Policy projection

**Files:** `src/gateway/handlers/config.rs`, `src/config/{patcher,live_apply}.rs`, `interfaces/panel/shell/GatewayPolicies.tsx`, `interfaces/panel/App.test.tsx`.

**Interfaces:** extend existing `config.get_tool_permissions` and `config.update_tool_permissions` owner payload with `panel_ingress` from 2. An omitted entry preserves its value, explicit `null` clears that entry. Compute effective permissions in Core for the authorized context. Keep the restricted projection separate.

- [ ] 增加 / Add `shell_policy_ingress_patch_roundtrip`, `shell_policy_member_projection`, `panel ingress edits are independent`. Assert `assert!(member.get("panel_ingress").is_none())`, `assert_eq!(before.gateway_panel, after.gateway_panel)` after editing only Desktop. Assert rejected unknown keys leave the previous revision intact.
- [ ] 运行 / Run `cargo test --locked -p alephcore --lib shell_policy_` and `just panel-tsx-test`. Expect absent projection or controls.
- [ ] 复用原配置校验、保存、即时生效和角色检查。Extend the existing editor with independent labels, inheritance/reset and effective origin. Display Core results without recomputing policy in TSX. Preserve unsaved edits across unrelated responses. Reject invalid values before publication.
- [ ] 复测通过并检查桌面与窄屏 Web 上的保存、撤销、只读与错误恢复。Rerun green. Inspect desktop and compact Web rendering, save, reset, restricted views and recovery.
- [ ] 提交 / Commit `feat: expose distinct desktop and web tool policies`.

## Task 4 · 统一动作审批 / Effect classification and approvals

**Files:** `src/config/types/policies/exec_tier.rs`, `src/tools/scoped/{gate_chain,dispatch}.rs`, `src/gateway/execution_engine/{turn_permissions,shell_effect}.rs`, `src/sandbox/shell_input.rs`, `src/capability/tool_adapters.rs`.

**Interfaces:** `ShellEffect::{Launch, InteractiveLaunch, Observe, Write, FirstEof, Interrupt, Cancel, Native}` derived from validated arguments. `ShellEffect::requires_once(self, tier: ExecTier) -> bool` supplements hard denials and existing mandatory gates. Plan denial precedes this check. Map repeated EOF and empty polls to `Observe`. Keep commands and typed empty answers distinct from empty polls.

- [ ] 增加 / Add `shell_policy_approval_counts` using interactive launch, two writes, poll, first supported EOF, repeat close. Assert `assert_eq!(ask, [1,1,1,0,1,0])`, `assert_eq!(auto, ask)`, `assert_eq!(full, [0,1,1,0,1,0])`. For Ask with explicit Bash allow and permissive other rules assert `assert_eq!((ordinary_launch, interrupt, cancel, wait), (1,1,1,0))`. Add `shell_policy_denial_before_prompt` with `assert_eq!((prompts, effects), (0,0))` for Plan mutations, role denial and explicit denial.
- [ ] 运行 / Run `cargo test --locked -p alephcore --lib shell_policy_`. Expect explicit allow or remembered approvals to fail the new Ask counts.
- [ ] 从已校验参数识别 Shell 动作，保留非 Shell 既有优先级。Apply the same check to Bash, shell code execution, Shell/PowerShell automation, shortcuts and model terminal actions. Preserve human RPC and tool prerequisites. Deduplicate only identical in-call approvals. Keep one-use approval bound to content, job and context. Reject unsupported EOF before consent. Direct user stops and cleanup remain available.
- [ ] 复测 / Rerun green. Also run `cargo test --locked -p alephcore --lib exec_tier` and `cargo test --locked -p alephcore --lib gate_chain`. Retain a non-Shell allow regression. Remove the superseded Bash expectation.
- [ ] 提交 / Commit `fix: require single-use consent for Shell effects across tools`.

## Task 5 · 受信输入契约 / Trusted interaction contract

**Files:** `src/builtin_tools/{bash_exec,bash_interaction,bash_jsonl}.rs`, `src/builtin_tools/bash_interaction/fixture.rs`, `src/gateway/execution_engine/shell_dialogue.rs`, `crates/aleph-sandbox-provider-ipc/src/{lib,capabilities}.rs`.

**Interfaces:** `Interaction::parse(args: Value) -> Result<Self, &'static str>` gains opt-in `interactive`, scoped `input_id`, `input` and independent `interrupt`. `TerminalFrame::parse(input: &str) -> Result<Self, &'static str>` owns bounded private bytes. Extend `SandboxRequest` and `SandboxEvent` with a negotiated terminal launch and private writable state bound to execution ID, generation and sequence.

- [ ] 测试 / Test `shell_policy_frame_boundaries` with `assert!(TerminalFrame::parse(&"界".repeat(1366)).is_err())`, `assert!(TerminalFrame::parse(&format!("{}\n", "界".repeat(1365))).is_ok())` and `assert!(TerminalFrame::parse("a\nb").is_err())`. Test mixed profiles, unknown programs, controls, prompt replay and empty string observation without consuming an ID.
- [ ] 运行 / Run `cargo test --locked -p alephcore --lib shell_policy_frame` and `cargo test --locked -p aleph-sandbox-provider-ipc`. Expect missing frame type or wire variant.
- [ ] 保留固定 Git 与 JSONL 协议，复用现有问题签发机制。Bind fresh IDs to the verified consumer and adapter state. Project only negotiated actions. Refuse unregistered commands before spawning, including on an old provider. Treat empty text as observation before frame parsing. Never derive state from displayed prompts.
- [ ] 复测通过，另跑 / Rerun green plus `cargo test --locked -p alephcore --lib bash_interaction` and `cargo test --locked -p alephcore --lib bash_jsonl`.
- [ ] 提交 / Commit `feat: negotiate typed interactive Shell requests`.

## Task 6 · 独立沙箱终端 / Isolated sandbox terminal

**Files:** `crates/aleph-sandbox-provider/src/session.rs`, new `crates/aleph-sandbox-provider/src/session/terminal.rs`, `crates/aleph-sandbox-provider/src/sandbox/platforms/{linux/bwrap,macos/seatbelt,windows/driver}.rs`, `src/sandbox/provider/transport.rs`, `src/sandbox/provider/transport/dialogue.rs`, `src/sandbox/{shell_lifecycle,shell_input,shell_policy}.rs`, `src/gateway/execution_engine/{shell_effect,shell_dialogue}.rs`, `src/capability/tool_adapters.rs`.

**Interfaces:** consume 2, 4 and 5. `TerminalJob::submit(&mut self, frame: TerminalFrame) -> Result<(), ShellEffectDenied>` lives in Core's `src/sandbox/provider/transport/dialogue.rs` and consumes a prepared write under the live job guard. Keep raw frames private to Core and negotiated provider IPC. Reuse `ShellLifecycle` for stop, timeout and retirement.

- [ ] 增加 / Add `shell_policy_terminal_protected_transition`, `shell_policy_terminal_single_writer`, `shell_policy_terminal_isolation`. Assert `assert_eq!(written_after_transition, 0)`, `assert_eq!(deliveries_for_same_id, 1)`, `assert_eq!(human_sessions_before, human_sessions_after)` including a full human PTY quota.
- [ ] 运行 / Run `cargo test --locked -p aleph-sandbox-provider -p alephcore shell_policy_terminal`. Expect missing terminal support.
- [ ] 在受限进程启动路径使用 Unix PTY 或 Windows ConPTY，保持隔离及进程树清理。Launch a verified executable directly within the existing sandbox. Start with the registered dialogue fixture and the fixed Git object-type adapter using a pinned workspace and full object IDs. Keep ordinary Git pipes compatible. Route supported model terminal actions to AI jobs. Never attach to or evict human PTYs. Withhold unavailable platform combinations.
- [ ] 等待时释放锁，提交时同时核验接收方、输入前缀、实时权限、工作区、租约与问题代次。Serialize writes. Seal uncertain or partial deliveries, never retry them. Invalidate stale IDs on any transition. Represent interrupt and unsupported half-close explicitly.
- [ ] 复测并验证同一真实 CLI 多轮响应、取消、超时、撤销和进程树回收。Rerun green on each platform and assert successful cleanup, including cancellation during approval. Check original Git and JSONL paths independently.
- [ ] 提交 / Commit `feat: own interactive terminal lifetimes in the sandbox`.

## Task 7 · 增量输出 / Streaming and final drain

**Files:** `src/builtin_tools/{process_registry,partial_output,bash_exec}.rs`, `src/sandbox/provider/transport/dialogue.rs`, `qa/sandbox/{gateway_shell_interaction,test_gateway_shell_interaction}.py`.

**Interfaces:** retain `read(&self, id: u64, caller: &SessionId, cursor: Option<&str>) -> ReadOutcome` and byte cursors. Mark merged PTY output and distinguish terminal exit from drain completion.

- [ ] 测试 / Test `shell_policy_split_tail` and `shell_policy_slow_reader` with `assert!(!surfaces.contains(marker))`, `assert_eq!(tail_count, 1)` per cursor and `assert_eq!(remaining_jobs, 0)` after cleanup. Include ANSI, multibyte splits, wrap, truncation and cancellation during drain.
- [ ] 运行 / Run `cargo test --locked -p alephcore --lib shell_policy_`. Expect missing merged-tail coverage or incorrect publication.
- [ ] 先订阅后读取，退出后有界排空。Subscribe before reading, drain before finalization and preserve partial/unknown results. Reuse the existing scrubber for live, final, error, approval and replay surfaces. Withhold ambiguous fragments. Remove duplicate buffering once equivalent behavior is covered.
- [ ] 复测通过并跑 / Rerun green plus `cargo test --locked -p alephcore --lib process_registry` and `python -m unittest discover -s qa/sandbox -p test_gateway_shell_interaction.py`.
- [ ] 提交 / Commit `fix: drain and sanitize terminal output across job exit`.

## Task 8 · Windows 默认解释器 / Windows shell selection

**Files:** `src/utils/shell.rs`, `src/builtin_tools/{code_exec,automation_tool}.rs`, `crates/aleph-terminal-provider/src/process/mod.rs`.

**Interfaces:** preserve `resolve() -> &'static ResolvedShell`, `pwsh() -> Option<&'static ResolvedShell>` and `ResolvedShell::invocation(&self, script: &str) -> (Vec<String>, Option<Vec<u8>>)`. Add the actual selected interpreter to launch diagnostics without returning script contents.

- [ ] 增加 / Add `shell_policy_windows_resolution` and `shell_policy_windows_long_script`. Assert `assert_eq!(major, 7)`, `assert_eq!(exit_code, 23)`, `assert_eq!(line, "Aleph 终端 🌱")`. Check missing explicit PowerShell 7 fails without running a fallback and that script transport leaves interactive input available.
- [ ] 运行 / Run `cargo test --locked -p alephcore -p aleph-terminal-provider --lib shell_policy_windows` on Windows. Require nonzero executed tests. Record existing green behavior and red diagnostics separately.
- [ ] 保留已通过的优先顺序，修正不一致入口。Keep PowerShell 7 first, Windows PowerShell then cmd for default fallback. Resolve explicit version requests strictly. Keep the human provider independent from Core and align via shared test vectors.
- [ ] 复测并用真实 `pwsh` 验证长脚本、退出码与后续输入。Rerun green and exercise the installed executable through each affected entry.
- [ ] 提交 / Commit `fix: align Windows Shell selection and invocation diagnostics`.

## Task 9 · 宿主与操作员 / Trusted host and operator

**Files:** `src/bin/aleph-server/commands/start/mod.rs`, `src/gateway/desktop_capability/{mod,provider,shell_auth}.rs`, `src/gateway/desktop_capability/shell_auth/enrollment.rs`, `src/gateway/security/store/shell_operators.rs`, `desktop/nsh-shell/src/{app,shell_operator}.rs`, `desktop/shared/src/shell_auth/{identity,enrollment,enrollment/wire}.rs`, `desktop/host/src/{lib,local_server}.rs`.

**Interfaces:** use `ComputerUseProvider::bundled_with_shell_auth(server: PathBuf, intent: ComputerUseIntent, host: Arc<dyn ShellAuthCapability>) -> Self` with the private verified local peer. Preserve the unavailable state when proof is missing. Consume origin from 2.

- [ ] 测试 / Test `shell_policy_host_binding` and `shell_policy_host_retirement` with `assert_eq!(eligible_targets, 1)` for a verified fixture, `assert_eq!(released, 0)` for missing, ambiguous, retired, replayed or expired bindings and `assert_eq!(remote_enrollments, 0)`.
- [ ] 运行 / Run `cargo test --locked -p alephcore -p aleph-desktop -p aleph-nsh-shell shell_policy_host`. Expect no production factory path.
- [ ] 复用已签名发行身份、`serve_local_enrollment` 和本机菜单 `PrivateEnrollmentLink`。Connect mutual peer verification, protected installation key, current OS session, explicit requester and purpose. Retain the 60-second single-use challenge. Retire outstanding attempts on user switch, host exit, revoke or rebind. No public registration through Panel messages.
- [ ] 复测通过并用 `python qa/sandbox/native_identity.py --live-peer-probe` 核对实际状态。Rerun green. A zero exit with unavailable evidence is an unverified platform.
- [ ] 提交 / Commit `feat: register the verified local Shell consent host`.

## Task 10 · 原生操作 / Native actions

**Files:** `desktop/shared/src/{platform,shell_auth}.rs`, `desktop/shared/src/shell_auth/{install,protected_use,github}.rs`, `desktop/{macos,linux,windows}/src/lib.rs`, new `desktop/{macos,linux,windows}/src/shell_auth.rs`, `src/gateway/execution_engine/shell_native.rs`, `qa/sandbox/native_{install,key,login,receipt}.py`.

**Interfaces:** implement existing `ShellAuthCapability` methods `targets`, `verified_sessions`, `begin_consent`, `try_with_operator` and `observe` as declared in `desktop/shared/src/platform.rs`. Consume the binding and retirement evidence from 9. Reuse `advertise` and `execute` for model guidance and dispatch.

- [ ] 新增 / Add `shell_policy_native_readback`, `shell_policy_native_denial` and `shell_policy_native_late_result`. Assert `assert_eq!((dialogs, commits), (0,0))` for denied requests, `assert!(!verified)` after mismatched readback and `assert_eq!(retries, 0)` for refusal, timeout or uncertain commit.
- [ ] 运行 / Run `cargo test --locked -p aleph-desktop -p alephcore shell_policy_native` and the host's `cargo test --locked -p aleph-desktop-windows shell_policy_native` or corresponding `-macos` / `-linux` package. Expect missing production adapters.
- [ ] 安装走签名助手、polkit 或 UAC，固定批准的包、来源、版本、依赖、脚本与内容，独立核验安装清单。Implement only verified transactions with platform consent and inventory readback. Route purpose-bound key use to the system credential service. Check exact GitHub account, host and scopes before and after initiating the official browser flow through trusted `gh`. Keep authorization UI isolated. Never submit secrets through Shell.
- [ ] 在模型可见工具描述中引导主动调用可用目标，未绑定时提供本机登记入口。Guide the model to initiate advertised actions and surface enrollment on the execution host. Resume only after verified readback. Keep refusal, timeout, late responses and unknown outcomes distinct.
- [ ] 复测，分别记录三平台三类操作的真实同意、拒绝、断连、核验与脱敏证据。Rerun green. Record each platform and action separately. Only authorized signed test environments qualify for live consent. Report fixtures and missing evidence separately.
- [ ] 提交 / Commit `feat: initiate native Shell consent and verify outcomes`.

## Task 11 · 双通道、实测及校对 / Dual transport, measurements and references

**Files:** `qa/sandbox/{shell_interaction,test_shell_interaction}.py`, `qa/{nsh_desktop_ipc_smoke,nsh_panel_gateway}.py`, `.github/workflows/aleph-core-ci.yml`, `docs/reference/{FEATURE_LOCATOR,SANDBOX,TOOL_SYSTEM,TERMINAL_RUNTIME,DESKTOP_BRIDGE,SECURITY}.md`, new `docs/superpowers/runs/2026-12-14-shell-policy.md`.

**Interfaces:** keep `shell_interaction.py compare --base <installed-server> --candidate <installed-server> --out <new-dir> --warmups 5 --count 30`. Add evidence for cleanup, resident memory, failures and supported workload pairs. Preserve isolated roots and alternating order.

- [ ] 测试 / Test `test_shell_policy_evidence` with `assert len(samples) >= 30`, `assert warmups == 5`, `assert desktop_network_listeners == 0`, `assert denied_effects == 0`. Reject mismatched provider hashes against each build's own manifest, missing samples and invented ratios for unsupported workloads.
- [ ] 运行 / Run `python -m unittest discover -s qa/sandbox -p 'test*.py' -v`. Expect missing fields in old receipts.
- [ ] 同时运行隔离的 Desktop IPC 和配对 Gateway Web，覆盖三层四档、快捷调用、原生取消和输出清理。Run isolated desktop and paired Web concurrently. Collect real prompt and effect counts. Add deterministic regression checks to the existing CI matrix. Keep human consent out of unattended CI.
- [ ] 复测并运行配对比较。Rerun green and execute the comparison above with actual installed paths. Use `--measure-input` only on supported platforms. Report p50/p95 first output, reply, completion and cancellation-to-cleanup, peak memory, failures and `git diff --numstat c1253ed882 -- src crates desktop interfaces`. Separate production, fixtures and test lines. Record missing evidence explicitly. Evaluate 100× and half-size targets only against matched results.
- [ ] 复核文档 §3.7、§3.8、§5.2、§5.12，注明 Bash 显式允许与旧 Ask 行为的变化。Refresh references against observed behavior, availability and reproduction commands. Run `just panel-tsx-test`, relevant locked Rust suites and `git diff --check c1253ed882`. Obtain independent review, fix regressions and rerun affected checks.
- [ ] 提交 / Commit `test: verify Shell policy across transports and publish measured results`.
