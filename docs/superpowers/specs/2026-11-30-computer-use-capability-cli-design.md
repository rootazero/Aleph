# Computer-use Capability and thin CLI / 电脑操作 Capability 与薄 CLI

- Date / 日期 `2026-11-30`
- Base / 基线 `2dc7e1428`
- Branch / 分支 `refactor/computer-use-capability`

## Outcome / 目标

`aleph desktop` exposes the existing Desktop Capability as a scriptable sequence: preflight, open an owned desktop session, take a scoped AX snapshot, act by an opaque element reference, verify a postcondition, and close the session. Separate CLI processes can use the same session. Mutation authorization, reference validity, and effect settlement stay in Core. The CLI parses input, calls Gateway, renders receipts, and maps exit status.

`aleph desktop` 将现有 Desktop Capability 连成可脚本化的流程：预检、创建有归属的桌面会话、采集指定范围的 AX 快照、按不透明元素引用执行、验证后置条件、关闭会话。不同 CLI 进程可使用同一个会话。Core 掌握动作授权、引用有效性与效果结算，CLI 负责参数解析、Gateway 调用、回执呈现与退出状态。

## Comparison / 对照

| Concern / 维度 | Reference behavior / 参考行为 | Aleph and scope / Aleph 现状与范围 |
|---|---|---|
| Command contract / 命令契约 | `agent-desktop` returns one JSON envelope and separates invalid arguments from operation failure. / 单层 JSON 回执区分参数与操作失败。 | `aleph tools invoke` reports the outer RPC outcome and has no desktop session. Add a typed Desktop Gateway entry point and CLI projection. / 增加类型化 Gateway 入口与 CLI 投影。 |
| Session and targets / 会话与目标 | `agent-desktop` binds refs to a snapshot and target, rejects stale refs, and asks for explicit window selection when ambiguous. / 引用绑定快照与目标，过期或歧义有明确反馈。 | `desktop_ax_snapshot` and `desktop.element` already share a generation and a session namespace. Bind that namespace to a verified, owned desktop session across requests. / 复用代次和引用，补齐跨请求的可信归属。 |
| Delivery and verification / 投递与验证 | `agent-desktop` describes recovery and delivery. `cua` records action evidence separately from postcondition checks. / `agent-desktop` 给出恢复信息，`cua` 将动作证据和后置条件分开。 | Keep the existing native settlement and evidence grades. Add structured recovery, exact-window verification where supported, and a deadline covering observation. / 保留原生结算与证据等级，补结构化恢复、精确窗口验证和观察截止时间。 |
| Preflight and screenshots / 预检与截图 | Claude Quickstarts shows permission failures and makes image geometry explicit. / 明示权限失败和图像几何。 | Wire existing `desktop_check_permissions` and `desktop` capture through the same capability. Explicit displays and scoped OCR retain their target. / 连通现有预检和截图，指定显示器及 OCR 都保留作用域。 |

The main comparison is `agent-desktop` public CLI (`src/cli/mod.rs`, `crates/core/src/response`, `crates/core/src/refs` and `crates/core/src/commands/wait_selector.rs`). Claude Quickstarts and `cua` inform preflight, screenshot geometry, and effect evidence. The Aleph entry points are inventoried in §7 of the [Feature Locator](../../reference/FEATURE_LOCATOR.md) and in [Desktop Bridge](../../reference/DESKTOP_BRIDGE.md).

主要对照 `agent-desktop` 的公开 CLI、JSON 回执、引用存储与等待实现。Claude Quickstarts 和 `cua` 分别补充预检、截图几何及效果证据。Aleph 现有入口见本仓 Feature Locator 第 7 节和 Desktop Bridge。

## Approaches / 方案取舍

| Approach / 方案 | Trade-off / 取舍 |
|---|---|
| Core first, reuse generic CLI / 先收敛 Core，沿用通用 CLI | Smaller surface change. Standalone scripts lack an owned session and a stable desktop result contract. / 入口改动较小。独立脚本缺少带归属的会话与稳定的桌面回执契约。 |
| **Thin `aleph desktop` / 薄桌面 CLI** | The selected approach. Delivers an end-to-end workflow while concentrating cross-platform work on reference actions, scope, and truthful outcomes. / 用户选择。交付端到端命令链，平台工作集中在按引用动作、目标范围和真实回执。 |
| Broader CLI coverage / 扩大 CLI 覆盖 | More verbs in the first release, with a larger verification matrix for platform-specific pointer input, windows, and batches. / 首批命令更多，平台指针输入、窗口和批处理的验收矩阵更大。 |

## Route and ownership / 调用路径与归属

```text
aleph desktop
  -> typed Gateway desktop capability RPC
  -> verified principal and owned desktop session
  -> canonical Capability admission and registered tool handler
  -> existing desktop tool and AX pending-action settlement
  -> DesktopPlatform traits -> native limb / macOS Bridge IPC
```

Use the typed Terminal Capability RPC as the precedent for Gateway session ownership. Invoke the builtins through a Desktop-specific allowlist on the `ScopedToolService` Tool path. The allowlist maps typed requests to `desktop_check_permissions`, `desktop_ax_snapshot`, and the enumerated `desktop` actions in the CLI contract. Put mutations on the Gateway `Execute` lane and deduplicate at session admission. Extend the canonical admission seam to carry the verified principal, desktop session, call ID, cancellation, and deadline through the owned execution. Snapshot publication, ref resolution, and input locking use the same scope. Existing chat calls derive their scope from `TurnContext`; Desktop RPCs derive it from their owned session.

Gateway 会话归属借鉴 Terminal Capability 的类型化 RPC，工具执行走 `ScopedToolService` 的 Tool 路径与 Desktop 白名单。类型化请求只映射到 `desktop_check_permissions`、`desktop_ax_snapshot` 和 CLI 契约列出的 `desktop` 动作。变更走 Gateway `Execute` lane，在会话准入阶段去重。在 canonical admission 路径传递经验证的主体、桌面会话、调用 ID、取消与截止时间，直到 owned execution 完成。快照发布、引用解析与输入锁使用同一作用域。Chat 从 `TurnContext` 派生作用域，Desktop RPC 从其有归属的会话派生。

A successful `session open` returns a server-minted opaque ID. Every Desktop RPC requires the Gateway operator wall and a verified user from `current_caller_verified_user()`. The CLI loads the endpoint's paired `DeviceCredentialStore` entry and connects via `AlephClient::connect_with_credential`. An operator can establish the entry using the existing user-bound server pairing and `aleph-tui --pair` flow. Credential-less local operators, shared Gateway credentials, and unbound devices cannot create a principal-owned desktop session. Session methods check owner before reading refs or revealing receipt contents.

`session open` 成功时由服务端返回不透明 ID。每个 Desktop RPC 都要求经过 Gateway operator wall，并由 `current_caller_verified_user()` 确认用户。CLI 从该端点对应的 `DeviceCredentialStore` 读取已配对凭据，经 `AlephClient::connect_with_credential` 连接。操作人员可沿用服务端用户绑定的配对与 `aleph-tui --pair` 流程建立凭据。无凭据本地 operator、共享 Gateway 凭据和未绑定用户的设备无法创建带用户归属的桌面会话。所有会话方法在读取引用或回执前核对归属。

The target is the desktop attached to the connected Gateway's configured native limb. Connecting to a remote Gateway selects that Gateway's desktop. The CLI verifies the endpoint using the shared client and uses the same route for both deployments.

目标是所连接 Gateway 配置的原生桌面。连接远端 Gateway 时，命令操作远端桌面。两种部署均由共享客户端验证端点，并走同一条路径。

Sessions expire at an immutable deadline 30 minutes after creation. Close takes effect immediately and returns while native settlement proceeds. Close and expiry invalidate refs and cancel work that has not reached native submission. Serialize session admission, close or expiry, and the native submission claim against one session authority. Already-submitted work keeps the existing session lock and PID pending guard through settlement. The owner can query accepted receipts for five minutes after close or expiry. During that interval, the session accepts only receipt lookup and idempotent close. A Gateway restart discards these in-memory sessions and receipts, so an ambiguous action from an old session requires fresh observation before the caller chooses a new action. Initial capacity is 128 live or retained sessions and 256 accepted action IDs per session. One mutation at a time per session can reach native submission. A different request ID while the session has an active mutation is refused. Reject new admissions at capacity, retain IDs for the entire recovery interval, and release receipt memory independently of an outstanding native guard.

会话在创建 30 分钟后的固定期限到期。关闭立即生效，并在原生结算继续进行时返回。关闭和到期会使引用失效，并取消尚未进入原生提交的任务。会话准入、关闭或到期、原生提交认领在同一个会话权威上串行裁决。已提交任务持有现有会话锁与 PID 待定 guard，直至结算。关闭或到期后五分钟内，归属用户可查询已受理回执，会话仅接受回执查询与幂等关闭。Gateway 重启会清除内存会话和回执，旧会话中结局不明的动作需要先重新观察，再由调用方决定后续动作。初始容量为 128 个活跃或保留会话，每会话 256 个动作 ID。同一会话同一时刻仅允许一次变更进入原生提交，已有活跃变更时拒绝不同 ID。满载时拒绝新准入，整个恢复期保留已用 ID，回执内存和原生 guard 独立回收。

## Policy, approvals, receipts / 策略、审批与回执

Use canonical Capability resolution, admission, and lease validation. Preserve blocked-app policy, Desktop approval classification, escape checks, reference generation, and process identity. Keep the existing restrictions on approval hosting when a Capability policy is configured. `Ask` requires an affirmative `approve once` from the existing operator requester, with the Panel approval card and `exec.approval.resolve` as the production path. Bind approval to the exact request, target, lease, owner, and deadline. Capture the Gateway-authenticated device and token row IDs without storing their secret. At the final pre-submission check, revalidate that credential using `SecurityStore::active_device_principal`, along with policy, lease, and target. Missing approval delivery, expiry, denial, and cancellation produce a pre-submission refusal. Native AX `set_value` passes text to the action. Approval summary, operation status, and routine logs carry redacted target and action details.

复用 canonical Capability 解析、准入和 lease 校验，并保留应用阻断策略、桌面审批分类、Escape 检查、引用代次与进程身份。保留为 Capability 配置策略时现有的审批挂载限制。`Ask` 需要通过现有 operator requester 取得明确的 `approve once`，生产入口为 Panel 审批卡和 `exec.approval.resolve`。审批绑定原请求、目标、lease、归属及截止时间。捕获 Gateway 已验设备与 token 行 ID，凭据 secret 不落入会话。在最终提交前用 `SecurityStore::active_device_principal` 复验绑定用户与角色，并复查策略、lease 和目标。审批通知无法送达、到期、拒绝或取消均返回提交前拒绝。原生 AX `set_value` 动作接收文本，审批摘要、操作状态与常规日志只保留脱敏的目标及动作信息。

`request_id` is the only public mutation identifier, scoped to `session_id`. `act` accepts a caller-generated ID, returns the same ID in its receipt, and reserves it before starting the action. `status --session <id> --request-id <id>` reads that receipt. The CLI generates an ID before networking when one is omitted and includes it in any post-attempt error. Scripts that need recovery after process loss supply and save their own ID before invocation. While the session is active, an identical retransmission returns the original receipt and a changed payload produces `request_conflict`. Use a bounded in-memory payload fingerprint and redact the value in receipts. Reuse the existing owned-settlement path, with payload-free `ExecutionJournal` milestones where appropriate. Its internal IDs remain internal. Classify the typed `DesktopOutput`, including `success = false` and typed native uncertainty, at settlement.

`request_id` 是唯一公开动作标识，作用域为 `session_id`。`act` 接受调用方生成的 ID，启动动作前先登记，并在回执返回相同 ID。`status --session <id> --request-id <id>` 查询回执。未指定 ID 时 CLI 在联网前生成，发出请求后出现错误时一并返回。需要从进程丢失中恢复的脚本应在调用前生成并保存 ID。活跃会话内，同参重传返回原回执，改参返回 `request_conflict`。参数指纹保存在有界内存中，回执不包含写入值。沿用原生 owned-settlement 与契约匹配的脱敏 `ExecutionJournal` 里程碑，其内部 ID 仅供内部使用。结算时根据 `DesktopOutput` 的 `success = false` 与结构化的原生未知结果分类。

Gateway waits up to five seconds for the first `act` response. If the operation remains active, return its receipt as `pending`, with `delivery` reflecting whether native submission occurred. After admission the Gateway owns the work independently of the RPC connection. The pre-submission execution and approval deadline is the earlier of 60 seconds from admission and session expiry. Close, revocation, or that deadline stops a pending pre-submission action. Native settlement takes its existing path after submission. Report `undelivered` only where the admission or execution boundary can prove it. If the response is lost, return transport uncertainty with the request ID. Native settlement uncertainty preserves the existing PID guard. `verify` remains an explicit read-only assertion.

Gateway 最多等待五秒返回 `act` 的首次响应。动作仍在进行时，返回 `pending` 回执，`delivery` 根据原生提交状态填写。准入后的动作由 Gateway 独立于 RPC 连接管理。提交前的执行及审批期限取准入后 60 秒和会话到期中较早的时间。关闭、撤销或到达截止时间时终止提交前的动作。提交后沿用现有原生结算路径。只有边界能证实未提交时才报告 `undelivered`。响应丢失则带请求 ID 报告传输结果不明。原生结算不明继续保留现有 PID guard。`verify` 是显式只读断言。

## CLI contract / CLI 契约

| Command / 命令 | Behavior / 行为 |
|---|---|
| `status` | Existing permission preflight and Capability availability, or receipt lookup by session ID and request ID. / 复用权限预检和能力可用性，也可按会话及请求 ID 查询回执。 |
| `session open` · `session close` | Create and close through Gateway. Open reports `session_id` and `expires_at`. / 经 Gateway 创建与关闭，创建返回会话 ID 和到期时间。 |
| `windows` | Reuse `desktop` `window_list` to project PID, window ID, and available window title for explicit selection. / 复用 `desktop` 的 `window_list`，返回 PID、窗口 ID 与可用标题供明确选择。 |
| `snapshot` | Select the application by PID and optionally an exact window ID. Publish the existing scoped native refs. / 按 PID 选择应用，可指定精确窗口 ID，输出原生引用。 |
| `act` | Execute an advertised native action or set a value on one ref. `--stdin` reads one bounded UTF-8 value. A request ID is generated before submission and can also be supplied by the caller. / 针对一个 ref 执行已声明的原生动作或写值。`--stdin` 读取有界 UTF-8 值，提交前生成 ID，也可由调用方指定。 |
| `verify` | Use the existing assertion evaluator with explicit target scope and deadline. / 复用断言求值器，显式保留目标作用域与截止时间。 |
| `screenshot` | Reuse existing capture with a selected display ID or an explicit window ID and owner PID. Report unsupported owner-checked capture where the limb lacks it. / 复用现有截图，对显示器指定 ID，对窗口同时指定 ID 与归属 PID。原生后端无法校验窗口归属时报告不支持。 |

The plan freezes the new `--json` v1 wire contract before implementation. The envelope has `version`, `ok`, `command`, and optional `data` and `error`. An action receipt can accompany a failed command in `data` and carries `session_id`, `request_id`, `delivery`, and available effect evidence. `error.code` is a stable closed set with an optional recovery hint. Include distinct codes for invalid input, required pairing, session unavailable, request conflict, stale refs, unsupported scope, approval refusal, pending action, and unknown delivery. Every invocation emits one envelope, including local argument errors. Exit `0` for success, `1` for operation or transport failure including a pending mutation, and `2` for invalid arguments. For an action, success means native execution reported success. A successful `status` lookup may return a pending receipt. `verify` succeeds when it establishes the requested predicate and reports a mismatch or insufficient evidence as a distinct outcome.

计划在实施前冻结新的 `--json` v1 契约。回执包含 `version`、`ok`、`command` 及可选 `data`、`error`。动作失败时 `data` 仍可携带回执，字段包括 `session_id`、`request_id`、`delivery` 和可用的效果证据。`error.code` 使用稳定闭集，可附恢复提示，区分参数错误、需要配对、会话不可用、请求冲突、引用过期、范围不支持、审批拒绝、动作待定以及投递未知。每次调用输出一个回执，包括本地参数错误。成功退出 `0`，操作或传输失败及动作待定退出 `1`，参数错误退出 `2`。动作成功表示原生执行报告成功。`status` 查询成功时可返回待定回执。`verify` 在证实谓词时成功，并区分断言不满足与证据不足。

Let snapshots surface the existing `window_scope_unsupported` where the platform cannot associate a window ID with the native AX tree. Preserve supported application-scoped reads and record their PID. When a command needs a concrete window and several windows match, return the candidate IDs for explicit selection. First-wave mutation is semantic by reference. Physical input, held-key commands, batch scripting, and a separate client-side ref store are outside this CLI surface.

平台无法把窗口 ID 可靠关联至原生 AX 树时，快照返回现有 `window_scope_unsupported`。保留受支持的应用级读取和 PID。当请求需要具体窗口且匹配多个时，返回候选 ID 供显式选择。首批动作按引用进行语义操作。物理输入、按住键、批量脚本和客户端独立引用存储留在本次 CLI 范围之外。

## Fix the existing routes / 修复已有路径

1. **Window verification / 窗口验证。** `desktop/native.rs` currently reduces `window_id` to PID for `verify_state`. Carry the verified window into `verify_state.rs`. Reuse the Windows HWND ownership checks and exact AX observation. Preserve completeness and in-scope focus evidence when evaluating absence and focus. An unsupported scope or incomplete observation yields unknown where the predicate cannot be proved. Bound the complete positive-duration observation, including an in-flight platform read and the poll cadence. Preserve `timeout_ms=0` as one bounded sample. / 将已确认的窗口身份传入验证。复用 Windows HWND 归属检查与精确 AX 观察，对缺失和焦点断言检查观察完整性与作用域。无法证实则返回 unknown。正超时覆盖读取和轮询间隔，`0` 保留有界单次采样。
2. **Visual wait budget / 视觉等待预算。** Apply the same deadline discipline to read-only capture in `desktop/wait_visual.rs`. When a backend cannot interrupt an already-running capture, bound the caller's wait and stop scheduling polls. No out-of-budget frame can establish stability. / 视觉等待中的只读截图遵守同样的截止时间。后端无法中止在途截图时，限制调用方等待，并停止发起下一次轮询。超时画面无法证明稳定。
3. **Scoped OCR / 指定范围 OCR。** `desktop/gui_locate.rs` currently uses full-screen OCR when PID-scoped AX misses. Remove that fallback for requests with a PID. Reuse owner-checked window capture and its geometry when an exact window is available. Otherwise return a structured scope or availability outcome. Keep screen-wide OCR for requests that requested screen-wide search. / 移除指定 PID 时的整屏回落。具备精确窗口时用经归属校验的采集和坐标系，其他情况返回范围或可用性结果。整屏 OCR 保留给整屏搜索。
4. **Display capture / 指定显示器截图。** Move `desktop/native.rs`'s direct display capture to `ScreenCapability`. Carry the `display_id` through the macOS `screen.capture` Bridge request and retain a consistent ID namespace with the display list. Validate the ID as an integral `UInt32` at the Swift decode boundary. A removed display yields a target error. Keep software scaling and region semantics with the capture backend that supplies the frame. / 将 Core 直连显示器截图移入 `ScreenCapability`。给 macOS Bridge 透传同显示器列表命名空间的 `display_id`，Swift 解码时校验为 `UInt32` 整数。显示器消失返回目标错误，缩放与区域语义由返回画面的后端提供。
5. **Targeted input and post-observation / 定向输入与动作后观察。** Align built-in tool guidance with the current macOS Bridge refusals for targeted double-click, scroll, drag, hover and button holds. Preserve an honest `capture_failed` for owner-checked post-action window capture on unsupported platforms. / 校准 macOS 定向双击、滚动、拖动、悬停及按住按钮的工具说明。平台无法做带归属校验的动作后截图时，继续如实返回 `capture_failed`。

## Implementation and verification / 实施与验证

1. Connect Gateway, ownership, production dispatch, approval, and native settlement before adding CLI conveniences. Use an integration fixture with independently authenticated clients and a fake limb beneath the real registration and dispatch path. Verify different connections with the same owner share a session, foreign owners cannot use it, and revocation, stale target, denied approval, and replay each yield the expected effect count. Exercise the production Panel approval card and resolve path for `approve once`. Race session close with pre-submission and after submission, and check receipt lookup after first response timeout, close, expiry, and restart. / 先连 Gateway、归属、生产派发、审批与原生结算，再扩展 CLI。用独立认证客户端和生产注册路径下的 fake limb 验证跨连接、越权、撤销、引用过期、拒绝和重传的实际底层调用次数。用生产 Panel 审批卡和 resolve 路径完成一次性批准。覆盖关闭在提交前后的竞争，并检验首次响应超时、关闭、到期和重启后的回执查询。
2. Wire CLI commands and output. Exercise default and JSON argument handling, stdin bound, scoped snapshot/action/verify and stable exit codes through real CLI processes. Check pending receipt recovery on lost responses, call ID collision and no duplicate native submission. / 接 CLI 与回执，通过真实 CLI 进程检查参数、stdin 上限、动作闭环、退出码、丢失响应与重复 ID。
3. Fix window evidence, OCR and display routing. Test an identically named element in a sibling window, a hanging observation, a PID-scoped OCR miss with a matching element on the desktop, and an explicit display ID reaching the selected backend. Check missing or unsupported targets preserve scope. / 修窗口证据、OCR 和截图路径，覆盖同名兄弟窗口、读取挂起、其他应用 OCR 命中、选定显示器参数及目标不可用。
4. Gate integration on the Linux check and test suites and an end-to-end CLI/Gateway run using the production dispatch path with a controlled fake limb. Run one native end-to-end loop on a supported desktop with a disposable application, preferably Linux AT-SPI in an isolated desktop session. Report any absence of a native fixture as a verification gap. Windows is the native target for exact-window AX verification, macOS for owner-checked window capture and Bridge display selection, and Linux for AT-SPI application scope. A structured unsupported result is the acceptance condition on a backend that lacks that scope. Report native acceptance only for backends actually exercised. Update [Feature Locator](../../reference/FEATURE_LOCATOR.md), [Desktop Bridge](../../reference/DESKTOP_BRIDGE.md), [Tool System](../../reference/TOOL_SYSTEM.md), and any platform reference whose behavior changes. / Linux 的检查与测试，以及通过真实派发路径和受控 fake limb 的 CLI/Gateway 端到端验证，是集成门槛。用一次性应用在受支持的桌面运行一轮原生闭环，优先用隔离桌面中的 Linux AT-SPI，缺少原生装置时记录验证缺口。精确窗口 AX 验证的原生目标是 Windows，归属校验窗口截图和 Bridge 显示器选择的目标是 macOS，应用范围 AT-SPI 的目标是 Linux。后端缺少对应作用域时，以结构化不支持结果验收。原生验收结论仅覆盖实际运行的后端。更新 Feature Locator、Desktop Bridge、Tool System 和行为发生变化的平台参考。

Clean-up is part of each change. Remove the `window_id → PID` widening path in `desktop/native.rs`, the PID-scoped whole-screen branch in `desktop/gui_locate.rs`, and the Core `take_screenshot_display` branch as their replacements land. The generic `aleph tools invoke`, prior chat snapshots, and native AX settlement remain reachable through their existing callers. Keep all changes and commits on the isolated branch.

同步清理 `desktop/native.rs` 中降级为 PID 的窗口验证路径、`desktop/gui_locate.rs` 中指定 PID 的整屏分支，以及 Core 的 `take_screenshot_display` 分支。通用 `aleph tools invoke`、聊天快照与原生 AX 结算继续服务现有调用方。全部改动和提交落在隔离分支。
