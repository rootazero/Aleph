# Computer-Use Capability CLI Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Connect `aleph desktop` to the Gateway's native desktop, with scoped observations, semantic actions, and recoverable receipts. / 将 `aleph desktop` 接入 Gateway 原生桌面，提供作用域明确的观察、语义动作和可查询回执。

**Architecture:** Gateway authenticates the paired operator and owns the desktop session. A typed, allowlisted RPC dispatches through `ScopedToolService` and the canonical tool registry, while `DesktopPlatform` and the Bridge own native work. / Gateway 管理身份和会话，经 canonical 工具派发，原生调用留在桌面 trait 和 Bridge。

**Tech Stack:** Rust, Tokio, Serde, Clap, existing Aleph Gateway/Capability/approval infrastructure, Swift macOS Bridge.

**Spec:** [Computer-use Capability and thin CLI](../specs/2026-11-30-computer-use-capability-cli-design.md)

## Global Constraints

- Work on `refactor/computer-use-capability` in its existing isolated worktree. Use existing dependencies, keep R1 and the Capability authority boundary, and preserve the existing chat and generic `tools.invoke` entry points. / 全部修改在隔离分支，复用依赖与既有入口，遵守 R1 和 Capability 边界。
- The primary session owns integration. Use isolated workers for independent platform fixes, mechanical test coverage, and document edits where they can proceed in parallel. Use Sol or Kimi for cross-module contracts and independent final review, Flash or Luna for mechanical work and tests, and MiniMax Flash for documentation. / 主会话负责验收与整合，按原约定为独立交付物分派模型和检出。
- A verified, paired operator owns an opaque server-generated session. A new connection with the same verified user can use it. Every action uses the native target belonging to the connected Gateway. / 服务端创建并保存会话归属，允许同一认证用户跨连接使用。
- Absolute session lifetime **30 minutes**. Keep accepted receipts **5 minutes** after close or expiry. Capacity **128** live or retained sessions and **256** accepted action IDs per session. **One** active mutation per session. / 固定寿命、回执保留与并发按上述配额执行。
- First `act` response waits at most **5 seconds** after admission. Pre-submission deadline is the earlier of **60 seconds** after admission and session expiry. Preserve native settlement after submission. / 初次回复与提交前期限分开，原生提交后保留结算。
- CLI JSON v1 exits **0** on success, **1** on operation/transport failure including pending `act`, and **2** on invalid arguments. User-facing prose in Chinese or English as appropriate, reference docs bilingual, code comments English. / 统一 JSON 与退出码，并维护双语参考文档。

## Review Focus

1. Lost `act` response followed by an identical request ID on a freshly paired connection returns the original receipt and preserves exactly one native submission. / 丢回复后重连重传只得到原回执。 (`desktop_reconnect_reuses_receipt`)
2. A different request ID queued during approval is refused, and a changed payload under the original ID cannot alter its approval or native effect. / 等审批期间保留原动作及参数。 (`desktop_pending_action_cannot_be_replaced`)
3. A completed AX read racing the deadline cannot prove a result with evidence that arrived after the deadline. / 迟到的样本不能证实结果。 (`verify_rejects_late_success`)
4. A HiDPI window with a negative desktop origin projects OCR bounds in global coordinates and leaves the resulting point inside the owner window. / 验证高分屏与负坐标的窗口换算。 (`locate_projects_owned_hidpi_window`)
5. JSON argument errors and invalid stdin emit one stable envelope even when the Gateway is unavailable. / 无 Gateway 时参数错误仍输出唯一有效回执。 (`desktop_invalid_input_never_connects`)

---

### Task 1 — Freeze the protocol and owned session state / 固定协议与会话状态

**Files**

- Create `shared/protocol/src/desktop_capability.rs` for request, receipt and error types. Export from `shared/protocol/src/lib.rs`.
- Create `src/gateway/desktop_capability/session.rs` for the private session authority. Declare `src/gateway/desktop_capability/mod.rs` in `src/gateway/mod.rs`.
- Modify `src/builtin_tools/desktop/types.rs` to re-export the verify predicate types from the shared protocol. Preserve their current serde and schema shape.

**Interfaces**

- Each method uses named JSON object fields. Define `DesktopStatusRequest { session_id: Option<String>, request_id: Option<String> }`, empty `DesktopSessionOpenRequest`, and `DesktopSessionRequest { session_id: String }`. Use the last type for close and windows. Define `DesktopSessionOpened { session_id: String, expires_at: String }` with RFC3339 UTC on the wire. A closed session responds with `{session_id, closed: true}`.
- Define `DesktopSnapshotRequest { session_id: String, pid: i32, window_id: Option<u64> }`, `DesktopActRequest { session_id: String, request_id: String, element: String, mutation: AxMutation }`, `DesktopVerifyRequest { session_id: String, pid: i32, window_id: Option<u64>, expect: Vec<StatePredicate>, timeout_ms: Option<u64>, stable_samples: Option<u64> }`, and `DesktopScreenshotRequest { session_id: String, target: DesktopCaptureTarget }`. Reuse `shared/protocol/src/desktop_bridge/methods/ax.rs::AxMutation`. `DesktopCaptureTarget` is tagged by `kind` and is `Display { display_id: u32 }` or `Window { pid: i32, window_id: u64 }`.
- Define `DesktopResponse { data: Option<serde_json::Value>, error: Option<DesktopCommandError> }`. `DesktopCommandError { code: DesktopErrorCode, message: String, recovery: Option<DesktopRecovery> }`; lowercase snake-case codes `invalid_input`, `pairing_required`, `permission_denied`, `capability_unavailable`, `session_unavailable`, `capacity_exceeded`, `request_conflict`, `request_unavailable`, `stale_reference`, `window_scope_unsupported`, `ambiguous_target`, `target_unavailable`, `approval_refused`, `action_pending`, `delivery_unknown`, `verify_mismatch`, `verify_unknown`, `operation_failed`, `transport_failed`. Recovery enum `pair_device`, `pick_window`, `open_session`, `take_snapshot`, `lookup_receipt`, `verify_state`. Keep peer-facing foreign and missing session errors identical.
- Define redacted `DesktopReceipt { session_id: String, request_id: String, state: DesktopReceiptState, delivery: DesktopDelivery, effect: Option<DesktopEffect>, error: Option<DesktopCommandError> }`. States `pending`, `succeeded`, `refused`, `failed`, `unknown`. Delivery `undelivered`, `submitted`, `unknown`. Effect `confirmed`, `partial`, `unverifiable`, `suspected_noop`. Pending before submission uses `undelivered` at observation time and may later advance. A transport error provides `data.session_id`, `data.request_id`, and `data.delivery = "unknown"` only once submission to RPC was attempted. All types use explicit serde names and omit absent fields.
- Implement `DesktopSessions::{open, close, get_receipt, admit_action}` over one synchronized authority and the Tokio monotonic clock. `admit_action(&self, owner: &str, request: &DesktopActRequest) -> Result<DesktopActionAdmission, DesktopErrorCode>` returns `Existing(DesktopReceipt)` or `New(DesktopActionTicket)`. Ticket methods `claim_submission(&self) -> Result<(), DesktopErrorCode>` and `settle(&self, receipt: DesktopReceipt)` are single-transition. Accept IDs of 1–128 ASCII alphanumeric, `.`, `_`, `-` characters. Bound the UTF-8 value to 65,536 bytes at both client and RPC. Generate a v4 UUID when a caller leaves the ID to the CLI. Use a SHA-256 fingerprint of the typed element and mutation. Use the existing time and UUID dependencies.

- [ ] Add `desktop_capability_wire_round_trip` with assertions on the serialized action tag, unknown delivery, omitted optional fields, and reuse of the predicate shape. Add `desktop_session_capacity_and_retention` with `assert_eq!(retained_at_34m, true)`, `assert_eq!(retained_at_35m, false)`, and checks for the 129th session and 257th accepted ID. Use paused Tokio time.
- [ ] Run `cargo test --offline -p aleph-protocol desktop_capability` and `cargo test --offline -p alephcore --lib gateway::desktop_capability::session`. Confirm the new contract tests fail before the implementation.
- [ ] Implement the shared types and session authority. Key every session access by the authenticated owner. Check active deadlines both on reads and submission claim. Install expiry cancellation with the session lifetime, reclaim retained entries independently of action tickets, and serialize close/expiry with the submission claim. Inspect only the immutable fingerprint on a replay. Use a notification or watch primitive for the bounded wait in Task 2.
- [ ] Rerun the same tests and `git diff --check`. Commit `feat: define desktop capability wire and sessions`.

### Task 2 — Mount production dispatch, approval, and settlement / 接通生产派发与审批结算

**Files**

- Modify `src/gateway/desktop_capability/mod.rs`; create `src/gateway/desktop_capability/dispatch.rs` and `src/gateway/desktop_capability/tests.rs`. Mount from `src/bin/aleph-server/commands/start/mod.rs` at the existing operator requester/registry assembly.
- Modify `src/gateway/server/connection/dispatch.rs`, `src/gateway/method_admin.rs` and `src/gateway/lane.rs` for captured verified identity, the operator wall and method lanes.
- Modify `src/tools/scoped/{mod,builder,dispatch}.rs`, `src/builtin_tools/desktop/{ax,element_ref,held_inputs,native_ref,operator_approval}.rs` for scoped dispatch, redaction, reference lifecycle and the final submission boundary.
- Use the Gateway server integration fixtures under `src/gateway/server/` for the authenticated seam. Place the desktop-specific production-path cases in `src/gateway/desktop_capability/tests.rs`.

**Interfaces**

- Export `register_handlers(handlers: &mut HandlerRegistry, tools: Arc<LoopToolRegistry>, approvals: Arc<OperatorApprovalRequester>)` from the Gateway Desktop module, using the handler registry type used by `server.handlers_mut()`. Register `capabilities.desktop.status`, `.session.open`, `.session.close`, `.windows`, `.snapshot`, `.act`, `.verify`, and `.screenshot`. The registrations share one `DesktopSessions`. Use `Lane::Execute` for `.act` and the existing short/read path for receipts and observations, so a pending action leaves close and status responsive.
- Expose `current_paired_desktop_principal() -> Option<PairedDesktopPrincipal>` to handlers. Capture only Gateway-verified device ID, token-row ID, user and role plus the `SecurityStore` handle. Enforce operator and `current_caller_verified_user()` at entry and check `active_device_principal` again at the native submission claim, independent of the originating socket. Keep pairing and desktop operation IDs separate.
- Add `ScopedToolService::with_desktop_invocation(self, invocation: DesktopInvocation) -> Self`. The invocation carries verified context, desktop session ID, cancellation, monotonic deadline and optional action ticket. Compose `CapabilityCallContext` explicitly from trusted parts and use the existing lease/admission path. Use `with_structured_rpc_transport` for output. Scope the owned handler with this invocation before calling the limb; the native worker captures the required data before `tokio::spawn`.
- Canonical mappings are `status → desktop_check_permissions`, `windows → desktop {action:"window_list"}`, `snapshot → desktop_ax_snapshot`, `act → desktop {action:"set_value"|"ax_action", element,...}`, `verify → desktop {action:"verify_state",...}`, and `screenshot → desktop {action:"screenshot",...}`. Status also reports canonical availability. Lifecycle calls use the Gateway-owned session authority. Preserve full-width snapshot and window IDs at the adapter boundary, including the verified-window and capture arguments in Tasks 4–5. Until their owning platform task lands, return `window_scope_unsupported` on exact-window verify and `capability_unavailable` on new typed capture requests. Tasks 4–5 remove those temporary refusals when the corresponding provider routes work. Use the existing `DesktopOutput` shape and verify verdict to construct `DesktopResponse`; `windows` projects the current `WindowInfo` ID, PID and optional title.

- [ ] Add authenticated integration cases. `desktop_reconnect_reuses_receipt` asserts same request ID and `native_calls == 1` after disconnect and resend. `desktop_pending_action_cannot_be_replaced` asserts `request_conflict` for an altered payload, `action_pending` for another ID, one approval and one native effect. Check the five-second reply boundary and verify receipt lookup remains responsive during approval. `desktop_close_revocation_and_expiry_fence_submission` checks zero native calls when close/expiry/revocation wins and receipt recovery when submission wins. `desktop_approval_via_panel_and_redacted_receipt` drives the existing operator event and real `exec.approval.resolve` handler, checks the manager's one-shot decision and asserts the test value occurs in none of the event, journal, routine log, or receipt. `desktop_verified_owner_and_restart` checks verified same-owner access, rejection of foreign/implicit/unbound peers, and session absence after restart. `desktop_native_refusals_and_uncertainty` checks stale/disabled/unsupported native effects and `NativeActionUnsettled` without suggesting replay; assert driver counts and the existing PID fence. Exercise no-approval-listener and denial separately in the approval case.
- [ ] Run `cargo test --offline -p alephcore --lib gateway::desktop_capability`. Confirm the route or effect assertions fail before the mount.
- [ ] Mount the handlers with the production registry and requester. Restrict the service to the three builtins, validate both canonical authorities at final submission, and preserve the configured Capability policy restrictions for `Ask`. Carry explicit paired context separately from chat `TurnContext`. Namespace `element_ref` and the session lock with the same effective key, invalidate published refs on close/expiry, and prevent an in-flight observation from publishing into a closed scope. Do not let generic no-turn calls use a CLI ref. Use `ToolExecutionInputEvidence::Withheld` on the desktop RPC action journal paths and verify tracing/previews remain redacted. Use the real Panel event and only `AllowOnce` for `Ask`. Mark the action ticket at the existing native submission boundary in `native_ref.rs`, after target, escape, policy, lease and principal checks. Keep the already-owned worker and PID fence. Reuse the service error mapping, adding typed desktop refusal codes where a caller would otherwise have to parse messages. Drive receipt settlement from redacted typed evidence and keep pending work alive across a dropped RPC.
- [ ] Rerun the Gateway cases, `cargo test --offline -p alephcore --lib builtin_tools::desktop`, and `cargo check --offline -p alephcore --bin aleph-server`. Confirm existing chat approval/reference cases still pass. Commit `feat: mount owned desktop capability dispatch`.

### Task 3 — Expose the paired CLI / 接入配对 CLI

**Files**

- Create `interfaces/cli/src/commands/desktop.rs` and `interfaces/cli/tests/desktop_cli.rs`.
- Modify `interfaces/cli/src/commands/{cli_args,mod}.rs` and `interfaces/cli/src/lib.rs`. Add direct dependencies in `interfaces/cli/Cargo.toml` only when the workspace dependency already exists and the CLI needs it.

**Interfaces**

- `pub(crate) async fn run(action: DesktopAction, server_url: &str, config: &CliConfig, json: bool) -> ExitCode` is the frontend dispatch boundary. Load `DeviceCredentialStore::for_gateway(server_url)?.load()?` and connect using `AlephClient::connect_with_credential`. Use the parent CLI's server/TLS precedence and global `--json`. Keep both binary entry points on the shared dispatch.
- The syntax is `status [--session ID --request-id ID]`, `session open`, `session close --session ID`, `windows --session ID`, `snapshot --session ID --pid PID [--window-id ID]`, `act --session ID --element REF [--request-id ID] (--action NAME | --value TEXT | --stdin)`, `verify --session ID --pid PID [--window-id ID] --expect JSON [--timeout-ms MS] [--stable-samples COUNT]`, and `screenshot --session ID (--display-id ID | --window-id ID --pid PID)`. `--expect` accepts the JSON array of shared predicates. `--stdin` reads one bounded UTF-8 value and preserves raw whitespace. Window omission retains application-scoped `snapshot` and `verify`. Explicit window operations require exact IDs, and ambiguity results carry candidate IDs where target selection is applicable.
- Machine output is a single stdout JSON object `{version:1,ok,command,data?,error?}`. Stable command values are `status`, `session.open`, `session.close`, `windows`, `snapshot`, `act`, `verify`, and `screenshot`; use `desktop` when parsing cannot identify a command, and `desktop` with `ok:true,data.help` for desktop help in JSON mode. Human help, output, and existing non-desktop subcommands retain the current CLI conventions. Route scoped Clap failures through the same envelope via `try_parse` before connecting.

- [ ] Add process tests `desktop_invalid_input_never_connects` (`exit == 2`, `error.code == "invalid_input"`, exactly one stdout JSON value, zero RPCs for malformed flags, negative PID and oversized/invalid UTF-8 stdin), `desktop_cli_preserves_request_id_after_attempt` (`exit == 1`, `data.request_id` present, `data.delivery == "unknown"`), and `desktop_cli_projects_effect_status` (act pending exit 1, status pending exit 0, verify mismatch and unknown distinct). Check the CLI preserves encoded image data from a typed mock Gateway response. Task 5 checks the same shape through production capture. Use an isolated, disposable OS credential store in the process fixture, with a test-binary-only credential injection seam if the runner has no usable provider. Use the real paired handshake in either case and exercise the production OS keyring path wherever the fixture can provision it.
- [ ] Run `cargo test --offline -p aleph-cli --test desktop_cli`. Confirm the CLI process assertions fail before command wiring.
- [ ] Implement parsing, typed projection and JSON/exit handling. Separate definite connection/preflight errors from a lost in-flight action response. Validate the bounded stdin before networking, drain the shared client's event receiver as needed, and keep pairing guidance on the existing user-bound TUI path. Use the existing CLI config and human-readable diagnostics.
- [ ] Rerun the process cases, `cargo test --offline -p aleph-cli`, and `cargo check --offline -p aleph-cli --bins`. Commit `feat: expose paired desktop CLI commands`.

### Task 4 — Bound verification and visual waits / 修复窗口验证与等待期限

**Files**

- Modify `desktop/shared/src/traits/accessibility.rs`, `shared/protocol/src/desktop_bridge/methods/ax.rs`, `desktop/windows/src/ax.rs`, and the evaluator and dispatch in `src/builtin_tools/desktop/{native,verify_state,wait_visual}.rs`. Enable verified-window dispatch in `src/gateway/desktop_capability/dispatch.rs` after the exact observation is wired.

**Interfaces**

- Add `AccessibilityCapability::query_window_observation(&self, pid: i32, window_id: u64, limits: QueryTreeParams) -> Result<AxWindowObservation>`. Shared `AxWindowObservation { tree: QueryResult, focused: Option<AxElement>, focus_known: bool }` retains completeness and distinguishes unavailable focus from a known absence. The default returns `AxReferenceError::WindowScopeUnsupported`. Windows implements it beneath the existing owner-checked HWND/AX traversal used for reference snapshots. Its observation must not mint or replace refs.
- `run_verify_state(ax: &dyn AccessibilityCapability, pid: Option<i32>, window_id: Option<u64>, expect: &[StatePredicate], timeout_ms: Option<u64>, stable_samples: Option<u64>) -> DesktopOutput`. Keep the existing app query when `window_id` is omitted and pass the verified PID from the current native window resolution. Windows focus evidence must be in the window, and missing/truncated evidence cannot prove absence or a unique value mismatch. Preserve predicate wire types from Task 1.
- Verification default 5,000 ms, max 10,000 ms. Zero performs one sample bounded by the 5,000 ms default with no inter-poll sleep. Visual wait default 5,000 ms, max 60,000 ms. Zero returns unstabilized at once. Keep existing steering checks and outcome keys.

- [ ] Add `verify_sibling_window_cannot_satisfy_predicate` (`satisfied == false`, sibling read count zero), `verify_truncated_window_evidence_is_unknown`, and `verify_rejects_late_success` (with deadline 100 ms and the only matching read at 101 ms, `satisfied == false` and no second read). Add `verify_zero_runs_one_bounded_read` and `wait_visual_deadline_bounds_in_flight_capture` (paused time and hanging capture, assert no stable verdict and no second capture). Add a Windows provider test pinning wrong-owner HWND and post-collect identity change.
- [ ] Run `cargo test --offline -p alephcore --lib builtin_tools::desktop::verify_state` and `cargo test --offline -p alephcore --lib builtin_tools::desktop::wait_visual`. Confirm failure on the affected behavior first.
- [ ] Implement an exact window observation backed by the Windows owner checks and tree traversal. Delete the `window_id → PID` widening branch in `native.rs`. Enforce one absolute deadline on the read and poll sleeps and recheck before accepting a matching result. Read timeouts retain explicit unknown/unstabilized state. Preserve platform defaults that report unsupported scope.
- [ ] Rerun the evaluator tests and `cargo test --offline -p aleph-desktop --lib`. Run the Windows provider test on a Windows runner or record the missing native runner. Commit `fix: keep desktop verification in scope and within deadline`.

### Task 5 — Use owner-checked OCR and route capture through the limb / 收紧 OCR 与截图路由

**Files**

- Modify `src/builtin_tools/desktop/{gui_locate,native,mod,types}.rs`, `desktop/shared/src/traits/screen.rs`, `desktop/{macos,linux,windows}/src/screen.rs`, and `desktop/macos/bridge/Sources/AlephBridge/RPC/ScreenCaptureHandlers.swift`. Enable typed capture in `src/gateway/desktop_capability/dispatch.rs` after the strict capture routes are wired.

**Interfaces**

- Add `window_id: Option<u64>` with existing optional serde semantics to `DesktopGuiLocateArgs`. Explicit window requests use exact AX observation where available and owner-checked `ScreenCapability::screenshot_owned_window(window_id, pid)` before OCR. A PID with no explicit window may use a uniquely attributable window. Zero or multiple windows produce a structured scoped outcome, with `candidate_window_ids` for ambiguity. The window result uses `WindowShot` origin and scale for all projected bounds. For a PID without a verified window, `ocr(None)` is never a fallback.
- Extend `ScreenCapability::screenshot_display(&self, display_id: u32, region: Option<ScreenRegion>) -> Result<Screenshot>` with a default unsupported result. Native implementations use their existing capture backend. Core calls that trait method instead of `take_screenshot_display`. The macOS Bridge receives an explicit integral `UInt32` CGDirectDisplayID consistent with display listing. Preserve the metadata from the actual frame and check region semantics in the supplying backend. CLI window screenshot uses `screenshot_owned_window` and fails with a stable unsupported or target error where appropriate. Preserve existing generic screenshot forms for callers that omit new targeting arguments.

- [ ] Add `locate_scoped_miss_never_reads_whole_screen` (desktop OCR could find the text, calls to `ocr(None)` equal zero), `locate_ambiguous_windows_returns_candidates` and `locate_projects_owned_hidpi_window` (origin `(-200,50)`, scale `2`, OCR center `(40,20)` yields `(-180,60)`). Add `screenshot_selected_display_reaches_limb` (ID 42 arrives unchanged, a removed display never calls default capture) and an owner-checked screenshot transport case. Add macOS Bridge decode tests for `42`, `42.5`, `-1`, and `4294967296`. Check that the typed route now returns the existing screenshot image shape through the real dispatcher. Keep the existing post-action `capture_failed` test.
- [ ] Run `cargo test --offline -p alephcore --lib builtin_tools::desktop` with the targeted cases and confirm their pre-fix outcome. On macOS run `swift test --package-path desktop/macos/bridge --filter ScreenCapture` after adding a test in the existing test target.
- [ ] Implement scoped capture/OCR and platform display capture. Remove the Core `take_screenshot_display` branch and the PID-scoped `ocr(None)` path as their replacements land. Explicit target errors must retain requested scope. Update `desktop` tool guidance to match actual macOS rejection of targeted double-click, scroll, drag, hover, and button hold. Keep post-action observation honest where an owner-checked capture is unavailable.
- [ ] Rerun the desktop tool and platform suites, including `cargo test --offline -p aleph-desktop-linux --lib`. Run Bridge and macOS limb tests on macOS or record the missing native runner. Commit `fix: preserve selected desktop capture scope`.

### Task 6 — Verify the assembled path and update references / 验收链路并校对参考文档

**Files**

- Extend the authenticated fixture from Task 2 and actual binary tests from Task 3 for the assembled CLI/Gateway path.
- Modify `docs/reference/FEATURE_LOCATOR.md`, `docs/reference/DESKTOP_BRIDGE.md`, `docs/reference/TOOL_SYSTEM.md`, and the affected `docs/reference/{LINUX_DESKTOP,WINDOWS_RUNTIME}.md` sections. Update the CLI reference entry if it owns a command list. Use the existing `qa/README.md` fixture discipline.

**Interfaces**

- Consume the CLI and RPC interface from Tasks 1–3, the exact observation path from Task 4 and the capture paths from Task 5. Keep production-compatible registration in the end-to-end fixture, with a controlled limb below `DesktopPlatform`.

- [ ] Extend `desktop_cli_gateway_semantic_loop` to assert status reports availability, open returns expiry, windows projects the requested target, snapshot returns a reusable ref, act submits once, verify succeeds on post-state, screenshot comes from the selected target, close revokes the ref, and status retains the receipt. Use independent authenticated sockets plus a production Panel resolve in the `Ask` case. Include at least one socket-loss/retry case and one unsupported platform-scope case.
- [ ] Run `cargo test --offline -p aleph-protocol desktop_capability`, `cargo test --offline -p alephcore --lib gateway::desktop_capability`, `cargo test --offline -p alephcore --lib builtin_tools::desktop`, `cargo test --offline -p aleph-desktop --lib`, `cargo test --offline -p aleph-desktop-linux --lib`, and `cargo test --offline -p aleph-cli`. Run `cargo check --offline -p alephcore --bin aleph-server`, `cargo check --offline -p aleph-cli --bins`, and `git diff --check`. Collect actual counts and address task regressions.
- [ ] Run a native semantic loop on a disposable app in an isolated supported desktop session. Use Windows for exact-window AX, macOS for owner-checked capture and display ID, and Linux AT-SPI for app-scope when those environments are available. Record each native result with platform and fixture evidence, including any runner gaps.
- [ ] Update the bilingual references and check changed links, method and tool names, user pairing instructions, output/exit semantics, cleanup sites, and platform scope against shipped code and recorded QA. Request a whole-branch review on contract, effect counts, and implementation claims, then address confirmed defects and rerun affected tests. Commit `docs: document and verify the desktop capability CLI`.
