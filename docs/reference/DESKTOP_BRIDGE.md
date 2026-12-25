# Desktop Bridge (Swift Helper Process)

> **Scope note / 范围说明 (2026-11-21):** This Swift IPC bridge is not
> `desktop/nsh-shell/src/panel_bridge.rs`. The latter is an origin/document-scoped
> WKWebView navigation/notification bridge into the existing Panel, with one NSH
> root and no second Gateway connection or native business projection.
> [Phase10 closeout](../superpowers/runs/2026-11-21-phase10-closeout.md) accepts
> only the local macOS shell slice under its approved Quit-only threshold
> amendment; it does not migrate Swift camera/voice/screenshot capabilities.
> / Swift 原生能力桥与 NSH Panel 文档消息桥不同；本期未迁移相机、语音或截图。


`AlephBridge` is the macOS Swift subprocess for AppKit, Vision, AVFoundation and Accessibility operations. It communicates with its Rust owner over JSON-RPC 2.0 stdio. / `AlephBridge` 是 macOS 上承载 AppKit、Vision、AVFoundation 和辅助功能调用的 Swift 子进程，通过 JSON-RPC 2.0 stdio 与 Rust 所有者通信。

## 1. Overview

### Computer Use Provider / Computer Use 提供器

Production Desktop tools and paired Desktop RPC resolve through the same Core `ToolHandlerRegistry`. Core owns policy, approvals, sessions, and submission evidence. An authorized native read may start the verified `aleph-computer-use-provider` child. Target-dependent writes need a ready generation for preflight. The provider runs the platform adapter and, on macOS, owns its adjacent `AlephBridge`. Voice, media, and attachment OCR continue through their separate entry points. / 生产桌面工具和配对 RPC 共用 Core 的工具注册表。Core 持有策略、审批、会话和提交证据。获准的原生读取可启动经校验的伴随进程，依赖目标预检的写入需要已有就绪代际。伴随进程持有平台适配器和其 macOS Swift helper。语音、媒体和附件 OCR 走独立入口。

The Core-to-provider pipe uses bounded typed frames and a handshake covering protocol, revision, and generation. A mutation requires a single-use Core commitment after provider preflight. A timeout or disconnect after commitment can leave the outcome unknown. Held input is released through the originating rail during retirement, before the owner verifies process exit. If cleanup cannot be verified, status reports the residual and successor admission stays blocked. An unsettled AX write fences that process identity across generations. On a later snapshot, Core checks whether the original process has exited before publishing fresh references for that PID. / Core 与 provider 使用有界类型化帧，握手校验协议、版本和代际。写操作在原生预检后取得一次性提交许可，已提交后的超时或断连可能导致结果未知。退出时从原轨道释放按住的输入，再确认进程退出。未能验证清理时，状态报告残留并阻挡后续代际接纳。未结算的 AX 写入会跨代际隔离原进程身份，后续快照确认原进程已经退出后，才能为该 PID 发布新的引用。

The provider starts cold. Set `[policies.computer_use] enabled = false` to retire it, or select a trusted installed revision with `provider_revision` (`bundled` selects the package default). A cold provider stays cold after changing selection. An active replacement probes the candidate before retiring the incumbent. The default idle timeout is five minutes after calls and live native snapshot pins release. On installed macOS packages, verify the designated requirement and TCC attribution of `ai.aleph.bridge`. A first migration or revision switch can require a new permission grant. / provider 初始为冷态，可通过 `[policies.computer_use]` 停用或选择已安装版本，`bundled` 对应包的默认版本。冷态更改版本只更新选择，运行中替换先探测候选，再回收旧代际。调用和有效快照凭据释放五分钟后进入空闲回收。macOS 安装包应验证 `ai.aleph.bridge` 的签名要求与 TCC 归属，首次迁移或切换版本可能需要重新授权。

### Shell 本机授权 / Native Shell authorization

[本机 IPC](../../shared/client/src/local_ipc.rs)在 Unix 和 Windows 的标准构建中可用。Windows 使用显式本地命名管道。运行 `qa/sandbox/shell_interaction.py policy` 验证双通道，另用[双账户夹具](../superpowers/runs/2026-12-16-shell-accounts.md)验证 SID 隔离。 / Standard Unix and Windows builds support local IPC. Windows uses explicit local named pipes. Run the policy probe for both transports and the separate two-account probe for SID isolation.

[宿主启动](../../desktop/nsh-shell/src/local_service.rs)与 [Core 登记](../../src/bin/aleph-server/commands/start/mod.rs)走独立的私有连接。Windows 使用[专用本机管道](../../desktop/shared/src/shell_auth/enrollment/wire/windows.rs)，Unix 使用套接字。默认构建包含双端协议。宿主管理的 HTTP Gateway、桌面本地模式和纯 IPC 模式都可通过 `--desktop-enrollment` 接收一次性登记连接。启动时需要 `--desktop-shutdown-stdin`，不能与手动指定的 `--desktop-ipc` 同用。单独打开 HTTP 监听或连接 Panel 不会登记宿主。签名归档、可信安装、活动操作员和已核验绑定等条件齐备后，正式目录才可发布对应目标。开发用 `local-shell-auth` 不能代替此流程。

共享 Panel 通过 `exec.approvals.pending({guided_version: 1})` 读取 `guided`、`guidance` 和修订号。`connect_device` 提示连接可信设备，`select_device` 由请求人选择，选择阶段取消也会持久化并阻止同一任务自动再问，`unavailable` 保持不可执行。旧服务不认参数时只回退到兼容快照。切换会话时丢弃旧响应，空闲时停止轮询。只有 Core 返回的当前操作才可点击。

`ShellAuthCapability` 由可信桌面宿主提供。Core 对照请求人的已验证入口身份、目标机器、操作员登录会话和当前代次。只有发起请求的账户能在 Panel 查看状态、重试查找桌面或取消。重试不会批准操作。授权期间暂停同一路径的桌面采集和输入。普通桌面权限无法启用安装、密钥解锁或浏览器授权。

Core checks the verified requester, target machine, live operator session and provider generation. The requester can see status, retry desktop discovery or cancel. Consent remains with the local operator. The handoff holds exclusive access against ordinary Computer Use operations. Desktop access alone cannot enable installation, key unlock or browser login. See [Shell policy](SECURITY.md#exec-tier-plan--ask--auto--full).

桌面 IPC 和配对 Web 各有[入口策略](SECURITY.md#exec-tier-plan--ask--auto--full)。两者都不能替代系统同意。只有 `bash` 定义列出明确目标时，才能原样发送 `install`、`unlock`、`github_login` 或 `ssh_connect` 的 `native_action` 对象。禁止附带命令、输入或凭据。只认 `verified` 为完成。`needs_operator` 要求恢复可信桌面连接，`outcome_unknown` 要求独立核验，禁止自动重放。

Desktop IPC and paired Web have separate [ingress policies](SECURITY.md#exec-tier-plan--ask--auto--full). Both require local OS consent for native actions. Use only an exact `native_action` object advertised by `bash` for `install`, `unlock`, `github_login` or `ssh_connect`. Omit commands, input and credentials. Only `verified` confirms completion. For `needs_operator`, reconnect the trusted desktop. For `outcome_unknown`, verify independently and never replay automatically. [动作与回执 / Actions and receipts](../../src/gateway/execution_engine/shell_native.rs)

[登记校验](SECURITY.md#exec-tier-plan--ask--auto--full)需要可信的发行归档、系统核验的运行进程、受保护的安装密钥及当前交互账户。桌面 IPC 配对和临时签名都不足以建立本机操作员身份。`python3 qa/sandbox/native_identity.py /Applications/Aleph.app` 只检查本地签名，不启动应用。它能排除无效安装，无法单独确认资格。

The desktop must establish release provenance, running process identity, protected key possession and the active OS account. A paired IPC connection or an ad hoc signature is insufficient. The offline signature probe can rule an installation out. It cannot establish eligibility on its own.

#### 本机登记协议 / Private enrollment protocol

私有启动器需向双方提供同一条专用连接、每次新生成的 Core 随机数、已验证的发行归档和撤销信号。macOS 和 Linux 使用 Unix 套接字，Windows 使用本机命名管道。Core 与宿主各自核验内核对端、进程、安装和活动桌面。协议第 5 版在 Core 就绪后验证本机配对凭据和唯一会话，按原截止时间分帧传输最多 64 个显式选项。只有登记可以创建密钥。查询和撤销使用原密钥，撤销还要提供非零绑定代次。60 秒内必须完成签名和数据库提交。丢失提交回执时先查询状态，禁止自动重放。

The private launcher must supply a dedicated connection, fresh Core nonce, verified release and retirement signal to both peers. Use a Unix socket on macOS and Linux or a local named pipe on Windows. Both peers verify the running processes, installation and interactive desktop. Version 5 verifies local pairing and a unique session after Core signals readiness. It frames up to 64 explicit choices under the original deadline. Only enrollment can create a key. Inspection and revocation use the existing key. Revocation also requires the exact nonzero binding generation. The signature and commit must complete within 60 seconds. Inspect the binding after a lost receipt and never replay the action automatically.

macOS 和 Linux 的 NSH 仅在启动自有桌面 Core 子进程时建立私有连接。Core 验证本机配对管理员，按当前请求人、具体用途和本人的绑定生成菜单。查看与撤销可在目标退出目录后继续，撤销要求精确代次。整组选择共用一次许可，原生认证期间须由宿主持有隔离。经首次认证后，操作员可在同一个自有子进程中显式重新打开。每次都使用新连接、随机数和 60 秒期限，重新校验身份和选项。隐藏窗口或切离本机页面会取消当前交换。首次就绪后若配对存储不可用或对端提前关闭，只保留手动重开入口，不重放动作。子进程退出或复用既有 Core 时没有入口。正式签发者尚未注册。macOS 在没有目录时，仅允许已经通过签名和安装校验的宿主为本人查看、按代次撤销已有绑定。启用但尚未启动的 Computer Use 复用自动化隔离锁，不启动助手。切换期间可要求手动重开，无需提交凭据。取消、断线或到期会使签名使用的 LAContext 失效。Linux 系统服务与 Windows 管道启动器仍待验证。

On macOS and Linux, NSH opens a private link only when launching its own desktop Core child. Core authenticates the locally paired administrator, then derives actions from active requesters, concrete purposes and owned bindings. Inspection and exact-generation revocation survive catalog removal. The menu shares a single permit. The host must retain isolation throughout native authentication. After initial authentication, an explicit request on the same owned launch opens a fresh exchange with a new connection, nonce, 60-second window, identity checks and choices. Hiding the window or leaving Local cancels the exchange. If the protected store is unavailable or the ready peer closes early, only explicit reopening remains. No action is replayed. Child exit and server adoption leave no entry. No production issuer is registered. Without a catalog, only a verified macOS installation permits the owner to inspect or revoke an existing binding at its exact generation. Enabled but idle Computer Use shares the automation lock without launching a helper. A transition can defer the exchange for explicit reopening without requesting credentials. Cancellation, disconnection or expiry invalidates the signing LAContext. The Linux service and Windows pipe launcher still need verification.

登记走[私有协议](../../desktop/shared/src/shell_auth/enrollment/wire.rs)，普通 RPC、Panel 与浏览器均不能代办。 / Enrollment uses the [private protocol](../../desktop/shared/src/shell_auth/enrollment/wire.rs) independently of ordinary RPC, Panel and browser sessions. [早期验证 / Earlier evidence](../superpowers/runs/2026-12-14-shell-authority-live.md)

### Process topology

```text
aleph-server  ── bounded private IPC ──>  aleph-computer-use-provider
                                              ├─ Linux / Windows desktop adapter
                                              └─ macOS adapter → AlephBridge (Swift)
```

macOS voice, media and attachment consumers can use a distinct lazily started shared `AlephBridge`. The sections below describe the Swift-level protocol seen by both Rust bridge clients. / macOS 语音、媒体和附件消费者可使用另一份按需启动的共享 `AlephBridge`。下文描述两种 Rust 客户端使用的 Swift 层协议。

### Spawn lifecycle

`SwiftBridge` (`desktop/shared/src/bridge/client.rs`) starts its helper on the first bridge call. The independent shared client uses the `Supervisor` respawn policy below. The Computer Use client owns its helper lifecycle, refuses automatic retry of a possibly delivered mutation, and waits for the helper when its generation retires. / 共享客户端按下文的监督策略重启。Computer Use 客户端独占 Swift helper，可能已送达的写入不会自动重试，代际回收等待 helper 退出。

The shared `Supervisor` (`desktop/shared/src/bridge/supervisor.rs`)
monitors the child process and respawns it with exponential backoff (1 s, 2 s,
4 s, 8 s, 16 s, capped at 30 s) when it exits unexpectedly. After five
restarts within a ten-minute window the bridge enters **disabled mode**: all
subsequent calls return `DesktopError::BridgeDisabled` immediately, and no
further respawns are attempted until the server restarts.

The Swift helper installs a parent-death watchdog: it polls `getppid()` and
exits cleanly if the parent PID changes, preventing zombie helper processes
when the server crashes.

### Per-call RPC timeout

Crash recovery only fires when the helper closes stdout (EOF). A helper that
accepts a request and then *hangs* — stuck in a native API, deadlocked —
keeps stdout open, so the reader loop never observes EOF. To stop such a
helper from wedging an agent turn indefinitely, every RPC is bounded by a
per-call deadline:

- `SwiftBridge::call` spends **the deadline the protocol declares for that
  method** (`methods::suggested_timeout_ms` → `bridge::client::rpc_timeout_for`).
  Resolution is: an exact per-method override, else the namespace default, else
  the client's `DEFAULT_RPC_TIMEOUT` (60 s) for a method outside every known
  namespace.
- `SwiftBridge::call_with_timeout` takes an explicit deadline, and is for the
  operations whose length is a function of their *arguments*: `camera.clip` and
  `audio.record` pass `requested_duration + 30 s`; `speech.transcribe_file`
  passes a flat 300 s.

The deadlines live next to the method constants they belong to
(`shared/protocol/src/desktop_bridge/methods/*.rs`, `DEFAULT_TIMEOUT_MS` +
`TIMEOUT_OVERRIDES_MS`). Current values:

| namespace | default | overrides |
|---|---|---|
| `ax.*` | 15 s | `query_focused` 3 s |
| `bridge.*` | 5 s | `ping` 2 s |
| `input.*` | 2 s | `click` / `double_click` 5 s |
| `media.*` | 60 s | `camera.snap` 10 s, `audio.list_devices` 5 s, `audio.record_stop` 15 s |
| `perm.*` | 10 s | — |
| `pim.*` | 60 s | — |
| `screen.*` | 10 s | `ocr` 20 s, `list_displays` 5 s |

> ⚠️ **Declaring a deadline is not the same as spending one.** These numbers
> existed for a long time as ten free-floating `SUGGESTED_TIMEOUT_MS*` constants
> with **zero consumers**: every call rode the 60 s catch-all instead. The two
> that hurt were `ax.query_focused` (the `type_text` focus gate issues it before
> every keystroke batch — 3 s intended, 60 s actual) and `screen.capture`, which
> has an xcap fallback, so the deadline was exactly how long a wedged helper
> delayed a capture that would have succeeded instantly on the other transport.
> The namespace fallback exists so a method added later inherits a sane budget
> rather than silently reverting to a minute.

On timeout the caller receives `DesktopError::BridgeTimeout`, the in-flight
slot is dropped (no leak), and the helper is **left running** — only that one
call fails. A late reply from a merely-slow helper is discarded by the reader
loop as an unknown id. Timeouts do not count toward the restart window.

A client-side deadline bounds *the call*, not the helper's work. For AX that is
not enough on its own: `AxQuerier` is an actor, so every accessibility operation
is serialised behind whichever one is currently blocked on an unresponsive
application. `AXUIElementSetMessagingTimeout` (2 s) is applied at every point a
handle enters a walk — the application element, the system-wide element, and each
child, because the setting is per-element and is **not** inherited by elements
copied out of one.

### NSH whole-turn audio ownership / NSH 整轮音频所有权

- **Capture / 采集:** The [Rust adapter](../../desktop/macos/src/voice_capture.rs) pins one Swift helper generation through begin, poll, and seal/cancel. [AudioSession](../../desktop/macos/bridge/Sources/AlephBridge/RPC/AudioSession.swift) owns the device; readiness requires a real sample, not just successful start. Only bounded sample offsets and levels are polled. The sealed WAV returns to Core, not to the Panel. / 采集到封口或取消绑定同一 helper，首个有效样本才就绪；Panel 不接触原生录音字节。
- **Offline STT / 离线识别:** [OfflineSpeechAudio](../../desktop/macos/bridge/Sources/AlephBridge/RPC/OfflineSpeechAudio.swift) reads bounded PCM from the private staging root, closes the file, and hands owned PCM to Speech in on-device mode. Core removes a handed-off clip only after the matching release proof or after reaping that exact helper. / 同一操作证明文件已脱离识别流程，或确切旧进程已回收，Core 才清理已交接录音。Ambiguous requests are not replayed. / 不重放不确定请求。

The Panel uses the separate Gateway voice contract; it cannot call these private Bridge operations directly. Ordinary Speech tools retain their existing behavior. / Panel 走独立的 Gateway 语音契约，不直接调用私有 Bridge 方法；既有 Speech 工具行为不变。

## 2. Protocol

### Transport

All IPC uses **line-delimited JSON over stdio** — one JSON object per line,
`\n` terminated. No sockets, no shared memory, no HTTP. This choice:

- Eliminates port collisions and socket-file permission issues.
- Lets the OS detect parent death automatically (read returns EOF when the
  parent closes the pipe).
- Makes the protocol trivially scriptable for debugging (see §6).

The codec lives in `desktop/shared/src/bridge/codec.rs` (Rust) and
`desktop/macos/bridge/Sources/AlephBridge/RPC/Codec.swift` (Swift). Both
sides frame messages identically.

### JSON-RPC 2.0

The protocol follows JSON-RPC 2.0 with `u64` request IDs (the legacy
`String` ID from Stage 0 was removed in T0.3). Types are defined in
`shared/protocol/src/desktop_bridge/envelope.rs`:

```rust
pub struct Request   { jsonrpc: String, id: u64, method: String, params: Option<Value> }
pub struct Response  { jsonrpc: String, id: u64, result: Value }
pub struct ErrorResponse { jsonrpc: String, id: Option<u64>, error: RpcError }
pub struct RpcError  { code: i32, message: String, data: Option<Value> }
pub struct Notification { jsonrpc: String, method: String, params: Option<Value> }
```

The `Message` enum (untagged `serde`) parses any inbound frame:

```rust
pub enum Message {
    Error(ErrorResponse),
    Response(Response),
    Notification(Notification),
}
```

### Handshake

On startup the Rust client sends `bridge.handshake` immediately after spawn.
The helper replies with its protocol version and the list of methods it
supports. If the handshake fails (version mismatch, timeout, or the helper
exits before replying) the bridge enters disabled mode and returns
`DesktopError::BridgeDisabled` on all subsequent calls.

The `supported_methods` list in the handshake reply allows the client to
know at runtime which optional capabilities the installed helper binary
provides, without relying on version-number comparisons.

## 3. Methods

Methods are grouped into seven namespaces. Parameter and result types are
defined in `shared/protocol/src/desktop_bridge/methods/`; the handlers that
serve them are registered in `desktop/macos/bridge/Sources/AlephBridge/RPC/`.
The two sides are kept honest by the golden-fixture test (§7).

**The tables below are the registered surface — 55 methods.** `bridge.handshake`
advertises exactly this list as `supported_methods`, so a method absent here is
a method the Rust client will not attempt. There are no longer any declared-but-
unserved constants: `input.clipboard_read` / `input.clipboard_write` had neither
a handler nor a caller and were removed (clipboard access is done in-process by
the limb — `desktop/shared/src/macos/clipboard.rs`, `NSPasteboard` — never over
the bridge). **Do not re-add a constant ahead of its handler**: a published
method with nothing behind it answers `-32601` at runtime, which reads to the
model as "this feature is broken" rather than "this feature does not exist".

There is no `window.*` namespace. Window listing, focusing, moving and app
launch/quit run in-process in the limb (`desktop/shared/src/action/window.rs`),
not over IPC. `screen.capture`'s `window_id` refers to the ids that path
returns.

### bridge.* — lifecycle

| Method | Purpose |
|---|---|
| `bridge.handshake` | Version negotiation; reply carries `swift_version`, `protocol_version` and the `supported_methods` list |
| `bridge.ping` | Liveness check; reply carries `{ "pong": true }` |

Shutdown is **not** an RPC method: the helper exits on stdin EOF (`Server.run`)
or when its parent dies (`ParentWatch`).

### screen.* — capture and OCR

| Method | Permission required | Purpose |
|---|---|---|
| `screen.capture` | Screen Recording (TCC) | Capture a display (`display_id`, optional `region`) or ONE window (`window_id`) cropped to its frame, even when covered or not frontmost. `show_cursor` controls whether the pointer is drawn. Result carries `png_base64` + pixel `width`/`height`, plus `window_bounds` and `scale` on a window capture — those two are load-bearing: without them the crop's pixels cannot be mapped back to global click coordinates |
| `screen.capture_owned_window` | Screen Recording (TCC); macOS 14+ | Take a nonzero `window_id` and positive `expected_pid`. Capture without a cursor only when the same ScreenCaptureKit window object has that ID and owner PID. Uses the existing window-capture result. A missing/mismatched owner, unsupported platform, or older helper returns no image; the Core does not retry through `screen.capture`. / 只对捕获时核实 ID 和所有者 PID 的同一个窗口对象截图，不含指针；不可用时不回退。 |
| `screen.ocr` | None | Run Vision text recognition over a supplied `image_base64`; returns recognized lines with bounding boxes and confidences |
| `screen.list_displays` | None | Enumerate displays with resolution, scale and origin |

### input.* — synthetic input (two delivery rails)

Requires Accessibility (TCC). Every params struct takes an optional `pid`, and
every result carries `delivery`:

- `delivery: "targeted"` — the event was posted straight into that process's
  own event queue (`CGEvent.postToPid`). The user's cursor never moves and the
  app need not be frontmost.
- `delivery: "global"` — the event went to the global HID tap: it physically
  moves the user's cursor and lands wherever focus already is.

`pid` is a *request* for the targeted rail, never a guarantee. The client must
read `delivery` back rather than assume — see `ensure_targeted` in
`desktop/macos/src/screen.rs`.

| Method | Purpose |
|---|---|
| `input.click` | Click at a point |
| `input.double_click` | Double-click at a point (one event stream with an incrementing click-state, not two clicks) |
| `input.type_text` | Type a string at the current keyboard focus |
| `input.key_combo` | Press and release a chord atomically |
| `input.key_button` | Hold a chord down, or let it back up (`action`: press / release / click). The one input that outlives its call, so its release must reach the same pid — the helper tracks which modifiers it is holding per process and stamps them onto later key events (a bare `key_combo` sent while ⌘ is held is still ⌘-something) |
| `input.scroll` | Scroll by a pixel delta, quantized to wheel clicks |
| `input.drag` | Press, move, release between two points |
| `input.hover` | Move the pointer without clicking |
| `input.mouse_button` | Press / release / click a button without auto-release |
| `input.cursor_position` | Read the current pointer position |

### Operator approval for targeted input / 定向输入的运维审批

Zahir discovery projects the existing `desktop` Tool; it grants no access and
adds no invoke method. When a canonical, attended call receives a desktop
policy `Ask`, the Core can wait for the authenticated operator to approve that
one call. Eligible actions are standalone macOS `click`, `double_click`,
`type_text` and `key_combo` on the targeted rail. A pointer action must bind
an owned window whose frame contains the point. The card authorizes the
named action category and verified target, not hidden input text, chords,
coordinates, or a presumed semantic effect. The wait and dispatch share the
earlier of the original tool deadline and a 60-second approval window. There
is no session or standing grant.

Core holds no desktop lock while requesting the decision. After Allow Once it
tries the existing lock for the original session, then checks the policy,
cancellation, original handler and lease, process instance, applicable window
geometry and the Escape monitor before handing off the frozen payload. A busy
lock refuses immediately. The existing approval manager audits the operator's
decision separately from tool delivery. An already handed-off action is not
retried. The Core checks snapshots immediately before handoff; macOS may still
change the process, focus or window before the input arrives.

Global input, batch/script, hold/release, AX writes, clipboard and app lifecycle
cannot use this approval. Neither can keyboard input naming a window without
focus proof, typing with an implicit Return, coordinates without a proven
mapping, or a configured desktop runtime constraint that cannot be rechecked
without a second reservation. Windows/Linux and raw MCP/ACP gain no new effect.

Zahir 只投影原有 `desktop` 工具，不增加调用接口或授权。只有已受管且有人值守的
macOS 单次定向动作能等待 operator 的单次批准；卡片不含输入内容、键或坐标。
审批和投递共用原调用截止时间与 60 秒审批窗口中的较早者。等待不持锁；批准后按原会话
尝试取锁，在投递原 payload 前复核策略、取消状态、原 handler 和租约、进程实例、适用的
窗口几何与 Escape 监听状态。指针动作必须绑定包含该点的目标进程窗口。已投递的动作
不重试；状态快照与 macOS 实际投递不是原子操作，进程、焦点或窗口仍可能在期间变化。
全局输入、复合动作和缺少证据的调用不走这条审批路径；不扩大 Windows/Linux 或 raw MCP/ACP。

### ax.* — Accessibility tree

| Method | Permission required | Purpose |
|---|---|---|
| `ax.query_focused` | Accessibility (TCC) | The focused element — **of a given `pid`**, or of the system when none is given |
| `ax.query_tree` | Accessibility (TCC) | Budgeted subtree rooted at a given PID (defaults to frontmost app) |
| `ax.query_by_role` | Accessibility (TCC) | Collect all elements matching an AX role string |
| `ax.set_value` | Accessibility (TCC) | Locate an element by stateless locator (role/title/center scoring) and write its `AXValue`, reading it back for verification |
| `ax.perform_action` | Accessibility (TCC) | Locate an element the same way and perform a native AX action (`AXPress`, `AXShowMenu`, …) |
| `ax.snapshot_references` | Accessibility (TCC) | Read scoped AX rows and retain actionable native objects for this helper instance |
| `ax.act_on_reference` | Accessibility (TCC) | Validate and act on a retained native object, using the advertised action or verified value setter |

Elements report their own `actions` list and an `enabled` flag, so a caller
never has to guess an action name. Values of secure (password) fields are
redacted at the handler, never crossing the IPC boundary.

**`query_focused`'s `pid` is not a filter, it is the question.** With a pid the
helper asks *that application* for its own `AXFocusedUIElement`; without one it
reads the system-wide focus. The distinction is what the targeted input rail runs
on: that rail delivers keystrokes into a named process without bringing it
forward, so the system-focused element usually belongs to a different app
entirely. Reading it there is how the `type_text` focus gate — password-field
refusal included — came to inspect a window the keystrokes were never going to
reach. Contract for every limb: a `Some(pid)` answer **belongs to that process**,
and "some other app holds focus" is `None`, never that app's element. A platform
that can only answer system-wide honours this by filtering.

**Walks are budgeted, and say so.** `max_nodes` (default
`ax::DEFAULT_MAX_NODES` = 1500, ceiling 10 000) bounds a walk; `QueryResult` /
`QueryListResult` carry `node_count` and `truncated`. Depth alone does not bound
a tree — a browser or a long document is wide, not deep — and every node costs
several round trips into the target app on the way out plus a few hundred bytes
of model context on the way in.

> ⚠️ There used to be three of these numbers and none of them was visible:
> the macOS helper stopped at 10 000 nodes, Windows UI Automation at 4 000, the
> Linux AT-SPI walk at 1 500, each cutting the tree **silently**. A model handed a
> clipped subtree with no marker concludes the control it is hunting for does not
> exist and goes off to do something else. How much of an app one query may return
> is a property of the protocol, not of whichever limb answers.

**Native reference lifetime / 原生引用生命周期.** Core publishes session- and PID-bound `desktop_ax_snapshot` tokens. The helper retains up to 32 snapshots, with up to 500 rows per snapshot and a 90-second lifetime. `ax.act_on_reference` checks the retained object and live affordances before dispatch. A structured reference error uses RPC code `-32008` and a stable `data.code`. An older helper without the methods reports `reference_unsupported`. The macOS helper accepts PID scope and returns `window_scope_unsupported` for an explicit window ID. / Core 发布与会话及 PID 绑定的令牌。Swift helper 保留最多 32 份快照，每份最多 500 行，保留 90 秒。派发前复核原生对象和当前可用动作。旧 helper 和不支持的窗口作用域分别返回结构化错误。

Native mutations use a bound helper call. Rust waits for a definitive reply or retires the issuing helper. When an AX message times out in the target application or transport cannot establish settlement, Core returns `action_outcome_unknown` and keeps that PID pending until it can confirm the original process has exited. Other PID scopes can proceed. / 原生动作绑定到发出请求的 helper 实例。Rust 等待有效回执，或回收该 helper。目标应用的 AX 消息超时或传输无法确认动作结算时，Core 返回 `action_outcome_unknown`，原 PID 在确认该进程退出前继续处于待定状态。其他 PID 仍可操作。

### Agent desktop batches and observation / Agent 桌面批处理与观察

The agent's `desktop` tool accepts `action: "batch"` and ordered `actions`. Each admitted step uses the same target validation, approval checks and platform dispatch as a standalone call. `data.results` contains one row per input. The tool returns `completed` for a successful step, `failed` for a reported failure, `delivery_unknown` when the existing native AX error leaves delivery uncertain, and `aborted` when Escape stops dispatch between steps. Steps after the stop are `not_started`. `data.delivered_count` counts successfully delivered writes. The step results retain their own observation and action-effect evidence.

Agent 的 `desktop` 工具通过 `action: "batch"` 接收有序 `actions`。每一步沿用单独调用的目标校验、审批和平台调度。`data.results` 与输入逐项对应，状态为 `completed`、`failed`、`delivery_unknown`、`aborted` 或 `not_started`。`data.delivered_count` 只计成功交付的写操作。已执行步骤保留各自的观察与效果证据。

On Linux, the AT-SPI role query uses the same traversal depth, node budget and document order as the cached tree walk. It filters cached roles before fetching the matching nodes' attributes. `total_searched` and `truncated` still describe the traversal. / Linux AT-SPI 角色查询沿用缓存树的深度、节点预算和文档顺序，在读取原生属性前先筛选角色。`total_searched` 和 `truncated` 仍反映遍历过程。 [Matched verification / 对照实测](../superpowers/runs/2026-12-04-computer-use-batch-and-linux-role-verification.md)

Windows UIA role queries preserve tree traversal order, node count and truncation in the flat results. At an exact window's depth boundary, a successful leaf probe can establish completeness. A navigation or selector read failure makes `tree.truncated` true. An in-window focus with unread selector fields is unknown. Core uses these signals when evaluating paired `verify` predicates. / Windows UIA 角色查询把遍历顺序、节点计数和截断标记保留到扁平结果中。精确窗口到达深度边界时，成功确认叶节点仍可证明子树完整。导航或选择器读取失败将置位 `tree.truncated`。窗口内焦点的选择器字段读不到时，焦点状态为未知。Core 在执行配对 `verify` 断言时使用这些信号。 [Windows verification / Windows 实测](../superpowers/runs/2026-12-05-windows-computer-use-traversal-verification.md)

### Paired desktop CLI / 配对桌面 CLI

`aleph desktop` (or `al desktop`) connects to Gateway using the OS keyring credential of a user-bound operator device. On the Gateway host, create a ticket with `aleph-server pair --user USER_ID` for an operator account. Redeem it on the CLI host with `aleph-tui --pair -s GATEWAY_URL`, then use the same URL with `aleph -s GATEWAY_URL desktop status`. The desktop commands include `session open`, `windows`, `snapshot`, `act`, `verify` and `screenshot`. A snapshot reference is scoped to its desktop session and app or window. `act` accepts one advertised native action or a value from `--value` or `--stdin`. With `--json`, each invocation emits one versioned result, and exit status distinguishes success (0), a command failure (1) and invalid input (2).

`aleph desktop`（也可用 `al desktop`）从系统密钥环读取用户绑定的运维设备凭据。在 Gateway 主机上用 `aleph-server pair --user USER_ID` 为运维账号签发配对票。在 CLI 主机上用 `aleph-tui --pair -s GATEWAY_URL` 兑换，再用相同 URL 运行 `aleph -s GATEWAY_URL desktop status`。桌面命令包括 `session open`、`windows`、`snapshot`、`act`、`verify` 和 `screenshot`。元素引用绑定桌面会话与应用或窗口。`act` 接受引用公开的原生动作，也可用 `--value` 或 `--stdin` 设置值。`--json` 每次返回一个带版本的结果，退出码 0、1、2 分别表示成功、命令失败和输入无效。

Gateway uses the mounted desktop capability and the existing Panel approval prompt when policy asks. Each provider finishes its native preflight before it requests submission authorization. Gateway then rechecks the paired device, active session, desktop policy and Capability lease. The macOS helper requests this authorization on the same Bridge connection just before the write. A close, expiry or revocation that wins this check leaves the receipt `undelivered`. After authorization, the receipt reports `unknown` delivery until the provider returns evidence. A provider refusal that certifies no write occurred resolves to `undelivered`. Closing a session immediately settles any action that still lacks authorization.

Gateway 调用已挂载的桌面 Capability。策略要求确认时，沿用 Panel 审批。各平台先完成原生预检，再向 Gateway 请求提交授权。Gateway 复核配对设备、会话、桌面策略和 Capability lease。macOS helper 在写入前通过同一条 Bridge 连接请求授权。关闭、到期或撤销先于授权时，回执为 `undelivered`。授权后，在原生平台返回证据前，交付状态为 `unknown`。原生平台确认写入前已拒绝时，回执结算为 `undelivered`。关闭会话时立即结算尚未获准的动作。

`desktop status` without IDs actively probes permissions through the mounted desktop capability. `capabilities.describe` reads the provider projection. With both IDs, `desktop status --session ID --request-id ID` reads the existing action or batch receipt. A session expires 30 minutes after opening, and receipts remain available for five minutes after expiry or close. A Gateway restart invalidates both.

`desktop status` 不带 ID 时经已挂载的桌面 Capability 主动探测权限。`capabilities.describe` 读取提供器状态投影。带两个 ID 的 `desktop status --session ID --request-id ID` 查询已有的动作或批次回执。会话自打开起 30 分钟到期，过期或关闭后回执保留五分钟。Gateway 重启后两者失效。

#### Paired reference batches / 配对引用批次

Run `aleph desktop batch --session ID --request-id ID --file plan.json --json`. Use `--file -` for standard input. The plan accepts 1–16 actions. CLI input and the Gateway’s compact JSON representation are each limited to 256 KiB. Use tokens from the same session’s snapshot. Each mutation is `set_value` with `value` or `perform` with an advertised `action`. An optional `observe` uses `snapshot` or `verify` with the same target fields as those standalone commands.

运行 `aleph desktop batch --session ID --request-id ID --file plan.json --json`。`--file -` 从标准输入读取。计划接受 1–16 个动作。CLI 输入字节数与 Gateway 计算的紧凑 JSON 大小均限制在 256 KiB。引用来自同一会话的快照。动作可用 `set_value` 和 `value` 设置值，或用 `perform` 和 `action` 调用已公布的原生操作。可选的 `observe` 接受 `snapshot` 或 `verify`，目标字段与相应的独立命令一致。

```json
{
  "actions": [
    {"element":"REF_FROM_SNAPSHOT","mutation":{"kind":"set_value","value":"ready"}},
    {"element":"BUTTON_FROM_SNAPSHOT","mutation":{"kind":"perform","action":"AXPress"}}
  ],
  "observe":{"kind":"verify","pid":1234,"window_id":262340,"expect":[{"assert":"exists","title":"Saved"}]}
}
```

Single actions and batches share one write reservation per session. Gateway checks all tokens before admitting a new batch and rechecks the native target and existing approval for every step. The first failed or uncertain step stops the remaining writes. When the provider exposes an Escape monitor, a change during an action or between steps stops further submission. The optional observation starts after every action succeeds. It has its own status, so a verification mismatch preserves the completed actions. `delivered_count` counts actions with confirmed delivery, and `results` stays in plan order. Observations whose body exceeds the cache limit or has been evicted keep their status and report `observation.recovery: "repeat_observation"`. Repeat only the snapshot or verification.

单步与批次共享会话的一个写入席位。Gateway 接纳新批次前校验所有引用，每一步仍复核原生目标并走原有审批。首个失败或交付未知的步骤会停止后续写入。提供器支持 Escape 监听时，动作执行期间或两步之间的 Escape 会阻止后续提交。所有动作成功后才发起末尾观察。观察独立结算，验证失败时仍保留已完成动作。`delivered_count` 统计已确认交付，`results` 按计划顺序返回。观察正文超出缓存上限或被回收后，回执仍保留观察状态，并返回 `observation.recovery: "repeat_observation"`。此时仅重新执行快照或验证。

Reusing an ID with the same payload returns its existing receipt. A different payload with that ID produces `request_conflict`. After a lost reply, query the original ID and inspect the original target if delivery remains unknown. / 相同请求 ID 与载荷返回原回执。相同 ID 携带不同载荷会返回 `request_conflict`。回包丢失后查询原 ID，交付结果仍未知时检查原目标。

Display capture passes the selected display ID through `ScreenCapability`. Window capture requires the window ID and owner PID. Providers without owner-checked capture report `window_scope_unsupported`. PID-scoped `desktop_gui_locate` uses an exact or uniquely attributable window for OCR and reports ambiguous window IDs when a choice is required. OCR coordinates use the captured window's origin and backing scale. Exact-window verification uses the Windows UI Automation window tree. Providers without this observation return `window_scope_unsupported`.

指定显示器截图经 `ScreenCapability` 传递原 ID。窗口截图需要窗口 ID 和属主 PID。不具备属主校验捕获的平台返回 `window_scope_unsupported`。限定 PID 的 `desktop_gui_locate` 在指定或唯一归属窗口内进行 OCR，需要选择时返回候选窗口 ID。坐标使用实际捕获的窗口原点与缩放。精确窗口验证读取 Windows UI Automation 的窗口树，缺少该观测能力时返回 `window_scope_unsupported`。

### perm.* — Permission introspection

| Method | Purpose |
|---|---|
| `perm.check` | Return TCC authorization status for a given permission kind |
| `perm.guide` | Return a self-describing `PermissionGuide` for a kind |
| `perm.open_settings` | Deep-link to the relevant System Settings pane |

### media.* — camera, audio, speech

| Method | Permission required | Notes |
|---|---|---|
| `media.camera.snap` | Camera (TCC) | Still frame. Returns `image_base64` — a base64-encoded **JPEG** (`quality` 0.05–1.0) — plus `width`/`height` |
| `media.camera.clip` | Camera + Microphone if `with_audio` | Records `duration_secs`. Returns a **`file_path`** to an MP4/MOV on disk, not bytes |
| `media.audio.list_devices` | None | Enumerate input devices (`uid`, `name`, `is_input`, `is_default`) |
| `media.audio.record` | Microphone (TCC) | Fixed-duration record from the default mic. Returns a **`file_path`** (typically `.m4a`) + actual `duration_secs` + `format`. It does **not** return audio bytes |
| `media.audio.record_start` | Microphone (TCC) | Open-ended push-to-talk: start recording now, stop on a later call. Backs the Panel mic button (`WKWebView`'s `getUserMedia` is blocked on unsigned macOS builds, so capture happens natively) |
| `media.audio.record_stop` | Microphone (TCC) | Stop the active push-to-talk recording; result mirrors `media.audio.record` |
| `media.speech.transcribe_file` | Speech Recognition + Microphone (TCC) | Offline on-device STT via `SFSpeechRecognizer` (Apple's hard ~60s budget) |

### pim.* — Personal information (Notes, Calendar, Reminders, Contacts)

Each group is served by the matching `*Commands.swift` type (AppleScript for
Notes, EventKit for Calendar/Reminders, the Contacts framework for Contacts),
hopped onto a serial `pimQueue`.

| Group | Methods | Permission required |
|---|---|---|
| Notes | `pim.notes.list` · `.get` · `.create` · `.update` · `.delete` · `.folders` | Automation (AppleScript → Notes) |
| Calendar | `pim.calendar.events` · `.get` · `.create` · `.update` · `.delete` · `.lists` | Calendars (TCC) |
| Reminders | `pim.reminders.list` · `.get` · `.create` · `.complete` · `.delete` · `.lists` | Reminders (TCC) |
| Contacts | `pim.contacts.search` · `.get` · `.groups` | Contacts (TCC) |
| Mail | `pim.mail.search` · `.get` · `.folders` | — **registered but not implemented**: all three return `-32002` with an explicit message. There is no Mail command type. Read-only by design; do not add write methods without an approval gate |

Contacts is **read-only**: there is no `pim.contacts.create` / `.update` /
`.delete` on either side of the wire.

## 4. Error envelope

The helper always responds with a well-formed JSON-RPC error object:

```json
{
  "jsonrpc": "2.0",
  "id": 42,
  "error": {
    "code": -32001,
    "message": "permission denied: accessibility",
    "data": {
      "kind": "Accessibility",
      "status": "Denied",
      "deep_link": "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
      "human_readable_steps": ["Open System Settings → Privacy & Security → Accessibility", "Enable AlephBridge in the list"],
      "rationale": "Accessibility permission is required to read the focused UI element."
    }
  }
}
```

Standard JSON-RPC error codes plus the Aleph-specific extensions. All are
defined in `shared/protocol/src/desktop_bridge/errors.rs` — that file is the
source of truth:

| Code | Meaning |
|---|---|
| -32700 | Parse error — malformed JSON |
| -32600 | Invalid request — missing required fields |
| -32601 | Method not found — the helper has no handler under that name |
| -32602 | Invalid params — schema validation failed |
| -32603 | Internal error — unexpected exception in the handler |
| **-32001** | **Permission denied** — `data` carries a `PermissionGuide` |
| -32002 | Not implemented — the method is registered but this platform cannot serve it (e.g. `pim.mail.*`). Distinct from -32601: the method exists, the capability does not |
| -32003 | Platform error — a native API returned a failure |
| -32004 | Timeout — the operation exceeded its deadline |
| -32005 | Helper crashed — the child exited mid-call |
| -32006 | Bridge disabled — restart budget exhausted; no further respawns |

## 5. PermissionGuide (self-describing errors)

Any method that requires a TCC grant returns a `-32001` error when the
permission has not been granted. The `data` field of the error carries a
`PermissionGuide` structure:

```rust
pub struct PermissionGuide {
    pub kind: PermissionKind,
    pub status: PermissionStatus,
    pub deep_link: String,
    pub human_readable_steps: Vec<String>,
    pub rationale: String,
}
```

The Rust client's `From<JsonRpcError> for DesktopError` implementation
automatically lifts a `-32001` error into
`DesktopError::PermissionDenied { kind, guide }`. The tool-use layer
surfaces `deep_link` and `human_readable_steps` to the LLM verbatim so it
can produce actionable guidance for the user without any additional
out-of-band metadata lookups.

The LLM is expected to say something like: *"Aleph needs Accessibility access.
Open System Settings → Privacy & Security → Accessibility and enable
AlephBridge."* — copying the text directly from `human_readable_steps`.

## 6. Debugging

```bash
# Tail bridge logs (written to stderr, forwarded by the Rust tracing subscriber)
tail -f ~/.aleph/logs/aleph-server.log | grep -i bridge

# One-shot manual RPC against the compiled helper binary
echo '{"jsonrpc":"2.0","id":1,"method":"bridge.ping","params":{}}' \
  | desktop/macos/bridge/.build/release/AlephBridge

# Check for active sleep assertions while an agent turn is in flight
pmset -g assertions | grep "Aleph agent loop"

# Verify the helper is running and attached to the server
pgrep -la AlephBridge
```

## 7. Development

```bash
# Build the Swift helper binary
just swift-bridge

# Regenerate the JSON schema golden fixture (must pass CI)
just bridge-schema

# Run Swift unit tests inside the helper package
just bridge-test

# Rust ↔ Swift round-trip end-to-end test (requires compiled helper)
cargo test -p aleph-desktop-macos --test bridge_e2e -- --ignored --nocapture

# Camera end-to-end (requires Camera TCC grant)
cargo test -p aleph-desktop-macos --test bridge_e2e camera -- --ignored --nocapture

# OCR end-to-end
cargo test -p aleph-desktop-macos --test bridge_e2e ocr -- --ignored --nocapture
```

### Schema ownership

The canonical types live in `shared/protocol/src/desktop_bridge/`. The
`just bridge-schema` target serializes them to a JSON Schema golden fixture
checked into the repository. The CI job fails if the fixture drifts from the
Rust types, preventing silent protocol mismatches between the Rust client and
the Swift helper.

## 8. Architectural invariants

These rules must be preserved by every change to the bridge subsystem.

**R1 compliance (Brain–Limb separation):** The **brain** — `alephcore` (`src/`)
— must never link AVFoundation, Vision, AppKit, CoreGraphics, or Speech; it
reaches every platform capability through the `DesktopPlatform` trait only.

`aleph-desktop` (`desktop/shared/`) is *not* pure brain: alongside the contracts
(traits + types + IPC client) it hosts the cross-platform in-process limb paths
that deliberately do **not** go over IPC — clipboard (`NSPasteboard`), app launch
(`NSWorkspace`/`NSRunningApplication`), window enumeration (CoreGraphics), and
screen recording (`objc2-screen-capture-kit`), all under per-OS `cfg`. These are
by design (see FEATURE_LOCATOR §7.1: `window.*`/app/clipboard/`screen_record` run
in-process, not as bridge methods), so `aleph-desktop` legitimately links native
frameworks. The heavyweight capture/recognition stack (camera, audio, Vision
OCR, Speech STT, EventKit, Contacts) still lives only behind the Swift helper.

The one native-framework use in a per-OS **limb** crate worth calling out is
`desktop/macos/src/permission.rs`, which links `objc2-av-foundation` and
`objc2-speech` solely for TCC status checks (`AVCaptureDevice::authorizationStatus`
and `SFSpeechRecognizer::authorizationStatus`) — no capture, recognition, or
rendering code lives on the Rust side.

**No vault access from Swift:** `AlephBridge` must never read or write
`~/.aleph/data/`, the `.shared_token` file, or any other vault path. The
vault's file lock is owned exclusively by the Rust core; concurrent writes
from a second writer silently corrupt the encrypted vault, destroying stored
API keys, OAuth tokens, and embedding keys (see CLAUDE.md, `.shared_token`
incident).

**Stdio only:** The helper process must not open any TCP or Unix domain
socket. All IPC goes through the inherited stdio pipes. This constraint
keeps the helper sandbox-friendly and eliminates port-collision and
socket-permission edge cases.

**Crash isolation:** Helper crashes are invisible to the agent loop — the
`Supervisor` respawns the helper and the next call retries transparently.
After the restart budget is exhausted the bridge degrades gracefully to
`BridgeDisabled` errors rather than propagating panics or blocking
indefinitely.

**IOKit stays in Rust:** The sleep inhibitor (`IOPMAssertion`) is driven by
Rust FFI in `desktop/macos/src/sleep_inhibitor.rs`, not by the Swift helper.
This keeps the inhibitor in the same process as the agent loop so the
assertion is automatically released if the server exits without calling
`Drop`.

## 9. Adding a typed desktop capability (playbook)

Desktop reach grows by **typed intents added one at a time**, never by a
speculative "run any desktop command" framework. The latter would duplicate the
sandboxed `bash` / `code_exec` tools and violate R3 / R10 / P6 (zero-consumer
abstractions get withdrawn, not kept "for the future"). Arbitrary command
execution intentionally stays sandboxed in `bash` / `code_exec`; that posture
does not change when a new typed intent lands.

**Before adding one, pass the "3 questions" gate (CLAUDE.md R10):** is there a
real consumer *today* (not a hypothetical)? Is it scaffolding rather than
reasoning the model should do itself (R7)? Will a stronger model still need it?
A "no" means don't add it yet.

**Each intent is the same three pieces:**

1. **Capability method** on the relevant trait in `desktop/shared/src/traits/`
   (e.g. `SystemCapability`, `ScreenCapability`). If the behavior is uniform
   across platforms, give it a **default** that delegates to a cross-platform
   helper in `desktop/shared/src/action/` (cfg-gated per OS) — every platform
   impl and test double then inherits it from one source. Only when an OS needs
   genuinely different native code do you override in `desktop/{macos,linux,windows}`.
2. **Gated tool action** on the `system` / `desktop` tool in
   `src/builtin_tools/` — a new `action` arm plus any argument field, routed
   through the existing approval gate (reuse an `ActionType` such as
   `DesktopLaunchApp`; the permissive default keeps it byte-identical until a
   policy tightens it). Document it in the tool `DESCRIPTION` with an example so
   the model can discover it.
3. **A unit test** asserting the tool forwards the right argument to the
   capability and rejects missing/empty input with a friendly message.

**Worked example — `system.open_path`** (open a file/URL with the OS default
app, the `open` / `xdg-open` / `start` primitive): default
`SystemCapability::open_path` → `action::open` (one cfg-gated helper);
`open_path` action on the `system` tool gated under `DesktopLaunchApp`; three
`system_tool` unit tests. No per-platform override, no new framework.
