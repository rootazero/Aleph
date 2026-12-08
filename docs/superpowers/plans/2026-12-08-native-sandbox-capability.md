# Native Sandbox Capability Implementation Plan / 原生沙箱 Capability 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking. / 按获准的执行方式使用相应技能，逐项验收。

**Goal** — 将可查询的前置条件和真实执行回执接入现有 Sandbox Capability，并在 Linux、macOS 和 Windows 验证原生约束。 / Connect preflight and native execution evidence to the existing Sandbox Capability and verify the native constraints on all three platforms.

**Architecture** — Core 保留授权及代际所有权。Provider 在现有启动与终态通路中提供类型化、按代际绑定的观测，现有驱动继续强制策略。 / Core retains admission and lifecycle authority. Provider supplies typed observations through the existing handshake and terminal paths. Native drivers continue enforcing policy.

**Tech Stack** — Rust、Tokio、Serde、Schemars、现有 `qa/sandbox` Python 安装件验证。 / Existing Rust, Tokio, Serde, Schemars and Python packaged QA.

**Spec** — [Approved design / 已批准设计](../specs/2026-12-08-native-sandbox-capability-design.md)

## Global Constraints / 全局约束

- 在 `.worktrees/native-sandbox-capability` 的 `refactor/native-sandbox-capability` 上工作，基线 `b0021e2e2e`。 / Work on the isolated branch at the recorded baseline.
- 保持 `PROTOCOL_VERSION = 1`、安装信任根、旧消息形状、现有 RPC 与调用方授权。 / Preserve protocol 1, installer trust, legacy wire shape, public methods and authorization.
- 保持 `Ready` 的 transport 准入含义。查询被动、无进程、无文件系统检查。观测与授权无关。 / `Ready` describes transport admission. Observation reads are passive and cannot grant authority.
- 保留原生模式、回收和现有强制配置。Windows managed 不启用。最低隔离默认值变更要有原生证据和明确批准。 / Preserve native modes, cleanup and required isolation. Windows managed remains gated. Changing the default isolation floor requires native evidence and approval.
- 新建回归覆盖时，优先使现有类型或唯一入口捕获缺陷。文档双语，代码注释英文。 / Prefer a type or shared checking path as the permanent fix. Bilingual docs, English code comments.

## Review Focus / 审阅重点

1. 一个新 provider 在没有扩展环境时发送旧 Core 能解码的原始消息。实施任务 1 的 `legacy_wire_shape_is_unchanged` 和任务 5 的四配对 QA。 / Legacy bytes and four peer pairings.
2. 配置确认包含重复模式、错代或未协商内容。实施任务 1 的 `configured_observation_requires_negotiated_complete_mode_set`。 / Reject invalid and unnegotiated receipts.
3. 被替换 provider 的晚到终态或传输断线不能覆盖目前证据。实施任务 1 的 `provider_status_withdraws_retired_observations`。 / Reject late or invalid terminal updates.
4. Linux 普通安装路径和严格 Fixed JSONL 的兼容范围不同。实施任务 2 的 `foreground_helper_trust_preserves_distribution_layouts`。 / Preserve supported Linux layouts and strict-lane constraints.
5. 原生目标进程可以打印任意 stderr 或返回任意退出码。实施任务 4 的 `target_output_and_exit_do_not_attest_windows_tier`，任务 2 验证 Landlock 观测同样来自受信分支。 / Command output and exit status cannot attest enforcement.

## File map / 文件分工

| 文件 / Files | 职责 / Responsibility |
| --- | --- |
| `crates/aleph-sandbox-provider-ipc/src/{lib,platform,config,linux_preflight}.rs` | 私有协商字段、执行回执、宿主原语和共同检查 / Typed private wire fields and shared platform checks |
| `crates/aleph-sandbox-provider/src/{main,session}.rs` 与 `src/sandbox/driver.rs`（均相对该 crate） | 建立扩展协商，按 mode 生成预检，发送实际执行结果 / Negotiate and report preflight plus terminal evidence |
| `src/sandbox/provider/{mod,transport}.rs`，`src/gateway/handlers/capabilities.rs` | 实际代际和 status，强制协议校验，沿现有角色过滤暴露证据 / Generation owner, strict transport and existing scope-aware projection |
| `crates/aleph-sandbox-provider/src/sandbox/{platforms/linux,platforms/macos,platforms/windows,windows_init,sandbox_init.rs}` | 复用每个原生实现现有约束 / Reuse each driver's native enforcement |
| `qa/sandbox/{release_lifecycle,gateway_startup,gateway_execution}.py`，`.github/workflows/aleph-app-release.yml` | 安装、冷/热生命周期、原生效果、四个 Core/provider 配对和测量 / Packaged lifecycle, constraints, peer compatibility and measurements |
| `docs/reference/{FEATURE_LOCATOR,SANDBOX,RELEASE}.md`，`docs/superpowers/runs/2026-12-08-native-sandbox-capability-verification.md` | 更新现行路径、契约和证据 / Current paths, contract and verification |

## Task 1 — Wire negotiated observations / 接通协商与代际状态

**Interfaces** — IPC `OBSERVATIONS_ENV`, `ObservationVersion::V1`, `NativePreflight { platform, modes }`, `ModePreflight { mode, outcome }`, `PreflightOutcome::{PreconditionsChecked, Blocked(PreflightBlocker), Unknown}` with typed reasons identifying fixed policy and host conditions. `Hello.observations: Option<ObservationVersion>` and `Configured.native: Option<NativePreflight>` omit `None`. Core exposes `SandboxProviderStatus.native: Option<NativeProviderObservation>`, from `Connection::native_observation(&self) -> Option<NativeProviderObservation>`. Preflight carries no program arguments or policy payload. / 协商字段仅携带版本、平台、模式和稳定理由码。

- [ ] Add `legacy_wire_shape_is_unchanged` (exact legacy JSON fields and known enum values) and `configured_observation_requires_negotiated_complete_mode_set` (reject an unknown extension, missing or extra report, wrong generation/platform, duplicate or missing mode). / 用实测旧协议帧形状和协议错误断言标出未连线。
- [ ] Run `cargo test --locked -p aleph-sandbox-provider-ipc` and targeted `cargo test --locked -p alephcore --lib sandbox::provider::` before implementation. Require failure due to the missing extension or incorrectly accepted invalid receipt. / 确认明确的 RED 原因。
- [ ] Implement opt-in in Core `transport::spawn`, preserve existing `serve` argv, and confirm requested version in provider `session::serve`. Use the strict existing frame types, `execution_modes()` and `platform::sandbox_platform()`. Driver `fn mode_preflight(&self, mode: ExecutionMode) -> PreflightOutcome` provides deployment-time facts without child execution. Keep provider per-job validation and all authorization paths. / 用已有已验证启动与配置边界协商，保留执行准入。
- [ ] Extend `Connection::route` after route/EOF/managed-reap checks to derive `last_terminal` from legitimate `Finished`, keyed by `JobRoute.mode`. Store at most one per mode, updates in receive order, avoid the owner mutex in the route. `SandboxProvider::status` selects the existing ready connection only in `Ready`, with matching generation, open admission and no residual. Reuse the one status in `capabilities.describe` and existing diagnostic projections. / 不另建缓存。拒绝用无效终态更新证据。
- [ ] Add `provider_status_withdraws_retired_observations`, `fully_policy_blocked_candidate_preserves_serving_provider` and role/scope assertions to existing tests. Probe generation 0 verifies stop/reap before returning a rejected candidate or staging it. A complete fixed-policy blocker set preserves the incumbent through `apply_selection_locked`. Unknown or mutable conditions still allow probing/switching through the existing path. / 验证冷态、禁用、坏回执、切换与迟到终态。
- [ ] Run `cargo test --locked -p aleph-sandbox-provider -p aleph-sandbox-provider-ipc`, `cargo test --locked -p alephcore --lib sandbox::provider::` and `cargo test --locked -p alephcore --lib gateway::handlers::capabilities::`. Verify standalone smoke still uses independent installation trust checks. Commit `sandbox: wire generation-bound native observations`. / 测试通过后提交接线。

## Task 2 — Linux admission and execution evidence / Linux 准入与执行证据

**Interfaces** — Reuse `BubblewrapDriver::is_supported`, `driver::OsSandboxDriverTrait::execution_preflight`, `check_immutable_system_executable` and existing `linux_preflight` calls. Add a typed completion field only for negotiated peers with a trusted actual observation, including Linux Landlock full/partial/unavailable. / 保持普通命令与 Fixed JSONL 的运行合同。

- [ ] Add `foreground_helper_trust_preserves_distribution_layouts` covering system candidates, root-owned ordinary distro layout and a rejected writable candidate, while the existing fixed helper rules stay strict. Add a regression that the configured Linux deny-read restriction yields a typed fixed-policy blocker and ordinary execution retains `UnsupportedPolicy` with no child. / 先验证普通选择与策略诊断缺口。
- [ ] Share the applicable trust predicate between native ordinary execution and its corresponding checks. Keep Fixed JSONL's canonical `/usr` path, cgroup, descriptor and install checks. Reuse the configured Linux blocker predicate in status and the existing validation/profile path. Remove redundant predicates made obsolete by this wiring. / 复用可共享的条件，保留固定通路特有要求。
- [ ] Observe the outcome at `sandbox_init::apply_landlock`, including partial enforcement when the kernel reports it. Reuse an existing trusted result path if it carries this evidence, otherwise use a bounded private launch handshake proven separate from target output. Return unknown if the evidence cannot be obtained safely. At every stage `require_landlock` keeps its existing execution gate. / 来源必须是原生装载决策，stdout、stderr 和退出码不提供档位证明。
- [ ] Run the provider/IPC suite and real Linux execution with default `/usr/bin/true`, the configured unsupported restriction and configured required vs optional Landlock. Record fixed-lane result as pass, fail or skipped with actual preflight receipt. Recheck the existing Fixed JSONL regressions and commit `sandbox: connect Linux native admission evidence`. / 留存与基线可比较的真实回执。

## Task 3 — Seatbelt execution and policy checks / Seatbelt 执行与策略核验

**Interfaces** — Use `SeatbeltDriver::check_sandbox_exec`, `SeatbeltDriver::profile_for`, the managed preflight and existing release lifecycle QA. / 复用 Seatbelt 原生端检查及现有安装件验证。

- [ ] Require report modes to match existing macOS foreground, controlled shell and managed declarations. Pass the same installed Seatbelt availability result to native preflight and actual launch. Keep conditional policies in per-plan `profile_for`. / 仅报告跨命令可知的前置条件。
- [ ] Extend `qa/sandbox/release_lifecycle.py` with a macOS native case using a disposable workspace, asserting allowed workspace read/write, a configured deny of a fixture path and reaping. Include the host-provided canonical workspace path and stable evidence labels. Keep output and cleanup checks in the existing harness. / 检查实际生效的读写效果和终态，已通过的情况复用现有测试。
- [ ] Run `cargo check --locked -p aleph-sandbox-provider -p aleph-sandbox-provider-ipc --tests --target aarch64-apple-darwin` with the target installed, and native `python3 qa/sandbox/release_lifecycle.py --server <installed-server> --receipt <evidence.json> --native` on the current supported macOS release runner. Commit `sandbox: verify Seatbelt admission and native policy`. If only cross-target checks can run, leave native acceptance open with the reason. / 原生验收单列。

## Task 4 — Windows execution tier and cleanup / Windows 真实隔离档位与回收

**Interfaces** — Use `windows_init` AppContainer, restricted-token and compatibility branches, existing `require_app_container`, `require_restricted_token`, Windows `JobObject` containment and Task 2's negotiated typed completion mechanism. / 原生分支提供结果，Core 保持策略和授权。

- [ ] In native or branch-level deterministic tests, capture AppContainer and restricted-token requirements, allowed compatibility branch and unknown when observations are missing. Assert `target_output_and_exit_do_not_attest_windows_tier` against real or emulated target status, and demonstrate that a configured hard requirement cannot run the target after the relevant isolation setup fails. / 将严格配置门槛和回执来源固定在执行前可验证的位置。
- [ ] Reuse the current launch code and trusted init entry to publish actual AppContainer, restricted token or host token with confirmed Job Object. Phase does not change default selection. Managed remains gated by its existing platform evidence and no mode entry appears for it. / 将档位写进相同执行终态，保留现有策略约束。
- [ ] Run `cargo check --locked -p aleph-sandbox-provider -p aleph-sandbox-provider-ipc --tests --target x86_64-pc-windows-gnu` and the packaged Windows `--native` lifecycle and Gateway execution cases under MSVC artifacts. Include the existing crash/cancel/descendant cleanup assertions and strengthen only missing assertions about the tier and strict failure. Commit `sandbox: report Windows native execution tier`. Cross checks may pass with native acceptance still open. / 交叉检查分开计入，Windows 原生对照用发行入口。

## Task 5 — Installed verification, measurements and reference docs / 安装件、实测与参考文档

**Interfaces** — Reuse `qa/sandbox/gateway_startup.py` and `qa/sandbox/gateway_execution.py`, including provider staging, real RPC and typed lifecycle. Read the existing release matrix and staged bundle naming before adding invocations. / 使用实际安装件而非绕过安装信任的模拟。

- [ ] Build `b0021e2e2e` in a sibling isolated worktree under `.worktrees/` and produce baseline and candidate artifacts in the same build profile. Test four pairs in separate trusted QA roots and actual revision switch in one root. Assert `native` exists only for the negotiated pair, every pair has identical approved foreground behavior, a bad candidate preserves the serving generation, and cold discovery creates no provider. / 旧旧、旧新、新旧、新新逐组验证，确认兼容不只是单测。
- [ ] Run same-host alternating A/B sequences for startup, cold passive describe, first authorized foreground, warm foreground and deterministic policy refusal with at least five paired runs per measure. Capture median, spread, paired ratio, successes, process/RPC counts. Count tracked production LOC consistently across `src/sandbox/`, the provider/IPC crates and touched production wiring. / 首次已授权 foreground 的墙钟速度用于 100× 目标，生产行数用于减半目标。
- [ ] Update `FEATURE_LOCATOR.md` §3.7/3.8/3.15, `SANDBOX.md` live type declarations and lifecycle, and `RELEASE.md` current packaged compatibility only where it drifted. Check all changed local links. Include actual Linux/macOS/Windows test statuses, compared values and stale references in the bilingual verification record. / 修复过时入口，历史路径标出历史，缺失的原生结果如实列出。
- [ ] Run `git diff --check`, full affected tests, available target checks and packaged QA. Commit `docs: reconcile native sandbox contract and verification`. Confirm a clean feature worktree and report commit range and each unresolved verification condition. / 校验最终工作树与证据。
