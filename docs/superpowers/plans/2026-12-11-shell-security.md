# Shell 安全实施计划 / Shell Security Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**目标 / Goal** — 让模型发起的 Shell 走 Core 的统一执行与发布边界，并让用户能批准受约束的凭据使用和 SSH 配置查询。 / Give model-initiated shell execution a single Core execution and publication boundary, and allow operator-approved credential use and SSH configuration queries.

**架构 / Architecture** — 复用 Core 授权、`WorkspaceSandbox`、进程注册、`PiiEngine` 和原生 Provider。以带类型的 Capability 暴露凭据用途和 SSH 查询，平台适配器执行受限 I/O。 / Reuse Core authorization, `WorkspaceSandbox`, process registration, `PiiEngine`, and native providers. Expose credential use and SSH queries through typed capabilities, with platform adapters handling bounded I/O.

**技术 / Tech stack** — Rust、Tokio、Serde、现有 HTTP、Vault、Desktop IPC、Sandbox Provider IPC 及 Core CI。 / Rust, Tokio, Serde, existing HTTP, Vault, Desktop IPC, Sandbox Provider IPC, and Core CI.

**设计 / Spec** — [方案 A / Option A](../specs/2026-12-11-shell-security-design.md)，批准版本 / Approved revision `114f9d75dd`。

## 全局约束 / Global constraints

- 起点 `fd032793f79f4c5bd3272b88b9bbfcf502ec8a17`。在 `.worktrees/shell-security` 开发，提交到 `refactor/shell-security`。 / Build from this baseline and commit only to the isolated branch.
- `automation.run_script` 的前台超时为 120 秒。默认后台输出按同会话作业 ID 读取，显式日志限于授权工作区。 / The foreground timeout is 120 seconds. Default background output uses the same-session job ID, with explicit logs restricted to the authorized workspace.
- Provider 必须证明所需拒读。权限扩大及重试均重新校验；没有有效提供方时拒绝执行。 / Require provider enforcement of read denial and reassess it on elevation and retry. Refuse execution when enforcement is unavailable.
- 凭据调用固定为配置化 HTTPS `GET`、Bearer 认证和允许的 JSON 字段。只有操作员一次性审批可授予后端读取。SSH 查询只返回 `HostName`、`User`、`Port`。 / Restrict credential calls to configured HTTPS `GET`, Bearer authentication, and allowed JSON fields. Backend access requires single-use operator approval. SSH exposes only `HostName`, `User`, and `Port`.
- 测试使用隔离目录、合成 PII 和专用夹具凭据。原生收据注明平台、模式、二进制与提交，未运行的场景单列。 / Use isolated directories, synthetic PII, and fixture credentials. Record OS, runtime mode, binary and commit for native receipts, and identify unrun cases.

## 重点审查 / Review focus

1. 带写权限的 cwd 符号链接在审批期间指向新目标，执行被拒绝。 / A writable cwd symlink retargeted during approval must stop execution.
2. 直接敏感路径与同一测试文件的符号链接指向一致，且 Provider 不支持要求时目标零启动。 / A protected fixture stays unreadable through a symlink, and unsupported providers start no target.
3. 分块 UTF‑8、PII 或秘密跨缓冲区边界时作业游标等到判定，持久化和日志采用同一内容。 / Split UTF-8, PII, and secrets hold the cursor until classified, with consistent persistence and logging.
4. 准许后策略变更或重复消费时，凭据后端读取数仍为零或一次。 / Policy changes and duplicate consumption leave backend accesses at zero or one.
5. SSH 的 `Include` 循环、通配和来源替换均有界。动态规则影响目标时解析失败，哨兵未被执行。 / Bound SSH Include cycles, globs and source swaps. A dynamic rule affecting the target yields a parsing failure without executing a sentinel.

## Task 1. 固化执行基线与拒读合约 / Establish execution baseline and read denial

**文件 / Files** — `src/sandbox/{factory.rs,command.rs,shell_policy.rs,command_policy/,workspace/}`、`src/builtin_tools/file_ops/path_utils.rs`、`crates/aleph-sandbox-provider-ipc/src/`、`crates/aleph-sandbox-provider/src/sandbox/platforms/`。

- [ ] 在原始基线直接复跑 `sandbox::workspace::tests::symlinked_cwd_still_runs_when_no_approval_was_awaited`。对照可写链接/审批期间替换测试及 `WorkspaceSandbox` 的既有判据，修复来源，并保留完整输出。 / Reproduce the baseline failure. Read the writable-link and approval-time swap cases, repair the source of the mismatch, and retain complete output.
- [ ] 创建隔离夹具覆盖现有 Git、破坏性路径、普通写入、解释器引号和可执行动态输入。对命令拒绝验证零派发，对 OS 拒绝用安全哨兵验证真实文件边界。 / Use isolated fixtures for current Git, destructive path, ordinary write, interpreter quoting, and dynamic input behavior. Assert zero dispatch for command rejection and exercise actual OS file denial with a harmless sentinel.
- [ ] 共同使用 File Ops 的目录分类和已有 Sandbox 命令限制。把要求生成为可由 Provider 检验的文件策略，复用 `Sandbox::execute_controlled`、`Sandbox::spawn_managed` 和固定 JSONL 的授权流程。在 `UnsupportedPolicy`、过期审批、路径替换及不受支持的回退下断言零启动。 / Share the File Ops path taxonomy and existing Sandbox command checks. Compile enforceable filesystem requirements and retain existing controlled, managed, and fixed JSONL authorization paths. Assert zero launches on unsupported policy, stale approval, path replacement, and unsupported fallback.
- [ ] 运行 `cargo test --locked -p alephcore --lib sandbox -- --test-threads=2` 及受影响的 Provider 和 IPC 库测试。提交测试通过的拒读合约。 / Run Core Sandbox and affected Provider/IPC library tests, and commit the verified contract.

## Task 2. 接通 Automation 的 Core 执行 / Route Automation execution through Core

**文件 / Files** — `src/builtin_tools/{automation_tool.rs,bash_exec.rs,code_exec.rs,process_registry.rs,process_journal.rs}`、`src/executor/builtin_registry/builder/constructor/mod.rs`、`desktop/shared/src/script_exec.rs`。

- [ ] 在 normal registry 入口验证 `shell`、`bash`、`powershell` 的前后台动作走 Core，透过模拟 Sandbox 捕获解释器、作用域和 120 秒超时，宿主 adapter 调用数为零。覆盖会话丢失、已授权项目绑定、无法启动、回收、取消、PID 和同会话作业跟读。 / At the normal registry entry point, exercise foreground and background routing for all three language spellings. Capture interpreter, scope and 120-second timeout in a simulated Sandbox, with zero host adapter calls. Cover a missing session, authorized project binding, failed spawn, reaping, cancellation, PID and same-session tailing.
- [ ] 复用 `BashExecTool` 的当前注册和跟读入口与 `CodeExecTool::call_controlled` 的控制契约，为 PowerShell 使用固定参数解释器。检查 Desktop 专用脚本和 Shortcuts 的现有调用后，只清理无消费者的宿主 Shell 分支。 / Reuse current Bash registration and tail access, and the CodeExec controlled-run contract. Use fixed interpreter arguments for PowerShell. Check desktop script and Shortcut callers before removing unreachable host shell branches.
- [ ] 运行 Core `builtin_tools::automation_tool`、`builtin_tools::bash_exec`、`builtin_tools::code_exec` 和注册回归测试。提交执行迁移和工具描述。 / Run Automation, Bash, CodeExec and registry tests. Commit the routing and tool descriptions.

## Task 3. 统一保护公开输出与日志 / Protect published output and logs

**文件 / Files** — `src/builtin_tools/{partial_output.rs,process_registry.rs,process_journal.rs,automation_tool.rs}`、`src/sandbox/{scrub.rs,workspace/}`、`src/security/runtime_guard.rs`。

- [ ] 为 `project_cursor_stream`、`durable_text` 和前台结果写入夹具，断言每个原始字节偏移、缩短后可见结果、临时扣留、永久遗漏、终态和任意 UTF‑8 分割。通过不同会话尝试读取同一作业和显式日志，断言未授权读取失败。 / Add fixtures covering original byte offsets, changed visible length, transient withholding, permanent loss, termination and arbitrary UTF-8 splits. Attempt cross-session reads of a job and explicit log and assert denial.
- [ ] 复用 `PiiEngine` 和现有秘密过滤，在作业发布边界验证模型结果、已过滤摘要、持久化、恢复和安全打开的授权日志。所有输出测试使用同一组夹具标记，检验前后进程的文件路径替换。 / Reuse `PiiEngine` and existing secret handling at publication. Verify model results, approval summaries, durability, recovery, and securely opened authorized logs with shared markers and path replacement cases.
- [ ] 运行 `builtin_tools::partial_output`、`builtin_tools::process_registry`、`builtin_tools::process_journal`、`security::runtime_guard` 和 Automation 日志回归。提交发布策略。 / Run publication, process registry, journal, runtime privacy and Automation log regressions. Commit the policy.

## Task 4. 接通凭据授予和 SSH 查询 / Wire credential grants and SSH queries

**文件 / Files** — `src/secrets/`、`src/approval/{operator_requester.rs,types.rs}`、`src/executor/builtin_registry/builder/constructor/`、`src/capability/`、`shared/client/src/credential_store.rs`、`desktop/nsh-shell/src/credentials.rs` 和已有平台 IPC。 / Reuse native adapter and IPC locations.

- [ ] 在 Capability normal entry point 验证未配置、撤销、锁定、拒绝、超时、换会话、策略漂移和两个并发消费。假后端计数验证未经批准从零读取，获批请求至多读取一次。 / Verify missing configuration, revocation, locked backend, denial, timeout, session change, policy drift, and concurrent consumption at the Capability entry point. Count backend reads to prove zero before approval and at most one after approval.
- [ ] 使用 `OperatorApprovalRequester::request_operator_once`、Vault resolver 和按命名空间配置的本地适配器。通过真实本地 HTTPS 夹具验证准确匹配 host/port/path、拒绝跳转，响应限额和 JSON 字段投影，并检查凭据值未出现在错误、审批、审计或响应。测试平台后端只使用专用测试项。 / Reuse single-use operator approval, the Vault resolver and namespaced local adapters. Use an HTTPS fixture to verify exact host/port/path binding, redirect refusal, limits and response projection, and absence of fixture credentials from visible or durable surfaces. Use dedicated test entries for native backends.
- [ ] 将 SSH 配置查询作为独立 Capability，按授权根读取、限定总量和深度，验证字段的赋值顺序、同名/否定匹配、越界链接、循环、来源替换，以及动态规则的不可解析结果。断言零子进程和零网络。 / Expose a separate SSH query capability. Verify authorized roots, aggregate limits, field order, repeated and negated matches, out-of-root links, cycles, source replacement and unresolved dynamic rules. Assert zero child processes and zero network operations.
- [ ] 验证构建、注册、权限测试和平台后端的真实夹具，提交凭据与 SSH Capability。 / Verify builds, registration, authorization and native fixtures, then commit the credential and SSH capabilities.

## Task 5. 运行对照和更新参考文档 / Run matched verification and update references

**文件 / Files** — `docs/reference/{FEATURE_LOCATOR,SANDBOX,SECURITY}.md`、`.github/workflows/aleph-core-ci.yml`、`docs/superpowers/runs/`。

- [ ] 用现有 CI 路径运行新增回归。核对同一机器、同一配置、相同夹具及五次交替采样，记录原始序列、p50/p95、吞吐或延迟、命令耗时口径和按功能范围的代码行数。 / Run regressions through existing CI. Use matched fixtures and configuration on one machine in five alternating pairs. Record raw data, p50/p95, throughput or latency, timing definition, and scoped source line counts.
- [ ] 依据实际验证结果更新定位文档及安全/沙箱文档，核对正常入口与限制。将 native、拒绝路径、基线失败、基准和代码减少对照写入双语报告，保留回执位置。 / Correct locator, security and sandbox references to match verified entry points and limitations. Report native runs, denial paths, baseline failures, benchmarks, line counts and receipt locations.
- [ ] 运行 `git diff --check` 与文档链接验证，对照基线的文档状态，共同审阅隔离分支，提交收尾。 / Run whitespace and reference validation, compare document findings with baseline, review the isolated branch, and commit delivery notes.
