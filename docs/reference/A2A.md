# Agent-to-Agent (A2A) / 代理互操作

Aleph Gateway 可接收其他 Agent 的文本任务，也可以通过 `a2a_delegate` 把文本任务发给已注册的远程 Agent。A2A 在 `[a2a] enabled = true` 时启用。入站任务由 Core 执行，出站选择从 `CardRegistry` 读取。

Aleph Gateway accepts text tasks from A2A clients and delegates text tasks to registered peers through `a2a_delegate`. Enable it with `[a2a] enabled = true`. Core runs inbound work, and `CardRegistry` supplies outbound peer selection.

## 配置与发现 / Configuration and discovery

```toml
[a2a]
enabled = true
health_check_interval_secs = 0

[a2a.server]
advertised_base_url = "https://aleph.example.net/gateway"

[a2a.server.security]
local_bypass = false
tokens = ["replace-with-a-per-peer-secret"]

[[a2a.agents]]
name = "Research peer"
url = "https://peer.example.net"
```

`advertised_base_url` 填 Gateway 的公开根地址，可带反代路径前缀。省略时由 Gateway 监听地址生成。`health_check_interval_secs = 0` 关闭周期性出站探测。`a2a_agents` 可列出、添加或移除远程 Agent，`a2a_delegate` 接受远程 Agent 的 ID 或名称。peer 注册与卡片修订由 [`card_registry.rs`](../../src/a2a/service/card_registry.rs) 持有；Gateway 启动只读本地配置、不联网，出站进程、探测与停止的行为见「[出站提供者生命周期](#出站提供者生命周期--outbound-provider-lifecycle)」。

`advertised_base_url` is the public Gateway base URL and may include a reverse-proxy path prefix. The Gateway listener supplies the default. `health_check_interval_secs = 0` disables periodic outbound checks. Use `a2a_agents` to list, add, or remove agents and `a2a_delegate` to select a peer by ID or name. Peer registrations and card revisions live in [`card_registry.rs`](../../src/a2a/service/card_registry.rs). Gateway startup only reads local configuration and stays offline; see "[Outbound provider lifecycle](#出站提供者生命周期--outbound-provider-lifecycle)" for the companion process, probes, and stop behavior.

| 接口 / Interface | 路径 / Path | 行为 / Behavior |
|---|---|---|
| 标准卡片 / Standard card | `GET /.well-known/agent-card.json` | 同一份卡片提供 0.3 发现字段与 1.0 `supportedInterfaces`。 The card exposes 0.3 discovery fields and 1.0 `supportedInterfaces`. |
| 标准 JSON-RPC 与 SSE / Standard JSON-RPC and SSE | `POST /a2a/rpc` | 缺省为 0.3，`A2A-Version: 1.0` 选择 1.0。 Defaults to 0.3 and selects 1.0 with `A2A-Version: 1.0`. |
| Aleph 兼容卡片 / Aleph compatibility card | `GET /a2a/legacy/.well-known/agent-card.json` | 提供旧版 Aleph 卡片。 Serves the old Aleph card shape. |
| Aleph 兼容执行 / Aleph compatibility execution | `POST /a2a`, `POST /a2a/stream` | 保留旧版同步与 SSE 路由，同样可通过 `/a2a/legacy` 前缀访问。 Preserves the original unary and SSE routes, also reachable under `/a2a/legacy`. |

需要旧版 Aleph 卡片的客户端可把远端配置根地址设置为 `https://aleph.example.net/gateway/a2a/legacy`。标准请求和响应在 [`wire.rs`](../../src/a2a/adapter/wire.rs) 转换，路由挂载见 [`routes.rs`](../../src/a2a/adapter/server/routes.rs)。

Clients that require the old Aleph card can use a base URL such as `https://aleph.example.net/gateway/a2a/legacy`. See [`wire.rs`](../../src/a2a/adapter/wire.rs) for standard payload conversion and [`routes.rs`](../../src/a2a/adapter/server/routes.rs) for mounting.

## 协议范围 / Protocol scope

| 功能 / Operation | 0.3 | 1.0 | Aleph compatibility |
|---|---|---|---|
| 发送 / Send | `message/send` | `SendMessage` | `message/send` |
| 流式发送 / Streaming send | `message/stream` | `SendStreamingMessage` | `message/stream` |
| 查询 / Get | `tasks/get` | `GetTask` | `tasks/get` |
| 取消 / Cancel | `tasks/cancel` | `CancelTask` | `tasks/cancel` |
| 重订阅 / Subscribe | `tasks/resubscribe` | `SubscribeToTask` | `tasks/resubscribe` |
| 列表 / List | — | `ListTasks` | `tasks/list` |
| 自定义 webhook / Legacy webhook | — | — | `tasks/pushNotificationConfig/*` |

标准 `message/send` 的 `blocking=false` 和 `SendMessage` 的 `returnImmediately=true` 返回当前任务，调用者可随后查询。标准流先发送任务快照，再发送实时更新。1.0 对终态任务的订阅请求返回 `UnsupportedOperation`，可用 `GetTask` 读取快照。兼容重订阅立即返回保留的终态并结束。运行期间观察缓冲区溢出时，客户端可重新查询任务。标准范围为 `text/plain`、JSON-RPC 和 SSE。文件或结构化输入、标准 push、REST 和 gRPC 不在此绑定的支持范围内。

Standard `message/send` with `blocking=false` and `SendMessage` with `returnImmediately=true` return the current task for subsequent queries. Standard streams send the snapshot before live updates. A 1.0 subscription to a terminal task returns `UnsupportedOperation`, and `GetTask` retrieves the final snapshot. Compatibility subscriptions receive the retained terminal status and close. Clients can query the task after losing its live stream to lag. This binding supports `text/plain`, JSON-RPC, and SSE. File or structured inputs, standard push, REST, and gRPC are outside the binding's supported surface.

## 任务权限与生命周期 / Task authority and lifecycle

- 同一个已验证 token 在 Bearer 和 `X-API-Key` 上使用同一任务范围。不同 token 的获取、继续、取消、列表、订阅和 webhook 配置相互隔离。无凭据的直接本机请求只在显式设置 `local_bypass = true` 时共享一个本机范围。携带转发标头的请求不使用本机旁路。
- A verified token identifies the same task scope through Bearer and `X-API-Key`. Each credential scopes get, continue, cancel, list, subscribe, and webhook configuration. Direct credential-free loopback requests share their own scope when `local_bypass = true`. Forwarding headers prevent loopback bypass.
- 标准任务 ID 由服务端生成。兼容任务允许调用者选择公开 ID，按凭据解析并绑定到服务端任务实例。快照、订阅和回调在同一任务实例下协调。快照保存在有限容量的内存存储中，终态可能被回收，进程重启会清空存储。
- Standard tasks use server-assigned IDs. Compatibility IDs are scoped aliases for server-assigned task instances. The task instance binds snapshots, subscriptions, and callbacks. Snapshots live in bounded memory, where terminal tasks may be evicted. Restarting the process clears the store.
- 同一标准上下文一次只准入一个 Core 运行。运行期间收到第二条发送请求会返回 `context_busy`。取消请求向 Core 记录停止意图，确认结算后才返回 `Canceled`。五秒内未结算时返回 `cancellation_pending`，之后可查询任务结果。入站任务按无人值守策略执行。
- A standard context admits one Core run at a time. A second send returns `context_busy` during execution. Active cancellation records stop intent in Core and reports `Canceled` once settlement is confirmed. A five-second wait can return `cancellation_pending`, after which the task remains queryable. Inbound work uses the unattended tool policy.
- 模型调用 `ask_user` 时，Core 停止本次运行，任务返回 `InputRequired` 并携带澄清问题。原凭据可以向同一任务发送后续消息以启动新 Core run，也可以取消暂停中的任务。澄清消息使用文本，工具会拒绝索取凭据的 `secret` 问题。
- A model call to `ask_user` stops the Core run and returns `InputRequired` with the clarification question. The original credential can use the same task ID to submit a follow-up and start a new Core run, or cancel the paused task. Clarification travels as text and the tool rejects questions marked `secret`.

入站任务归属留在 Core：Gateway 停机时先关闭新的入站准入，再排空并 join `AgentLoopBridge` 持有的 run，然后才释放它们依赖的 Core 组件。客户端断开流不会杀掉已认证的入站任务。

服务端任务存储与执行接线见 [`task_store.rs`](../../src/a2a/adapter/server/task_store.rs)、[`bridge.rs`](../../src/a2a/adapter/server/bridge.rs) 和 [`standard.rs`](../../src/a2a/adapter/server/standard.rs)。

Inbound task ownership stays in Core. Gateway shutdown closes new inbound admission, drains and joins the runs owned by `AgentLoopBridge`, and only then releases their Core dependencies. A client stream disconnect does not kill an authenticated inbound task.

See [`task_store.rs`](../../src/a2a/adapter/server/task_store.rs), [`bridge.rs`](../../src/a2a/adapter/server/bridge.rs), and [`standard.rs`](../../src/a2a/adapter/server/standard.rs) for task and Core execution wiring.

## 出站提供者生命周期 / Outbound provider lifecycle

出站 A2A 的 HTTP 与 SSE 执行放在独立伴随进程 `aleph-a2a-provider` 中，Core 只保留授权、peer 注册、卡片修订与能力代际。Gateway 启动只读本地配置的 peer 描述：不启动提供者进程，也不向任何 peer 发出请求；`a2a_agents` 清单与 Agent Capability 的描述、订阅在提供者未运行时即可读取。

Outbound A2A HTTP and SSE execution lives in the separate `aleph-a2a-provider` companion. Core keeps authorization, peer registrations, card revisions, and capability generations. Gateway startup only reads the configured peer descriptions: it starts no provider process and sends no peer request. The `a2a_agents` inventory and the Agent Capability description and subscription stay readable while the provider is stopped.

- **激活 / Activation** —— 只有获准的前台操作会启动提供者：一次获准的委派、显式添加 peer 或显式刷新 peer。清单读取与后台健康探测都不会启动它。首次需要协议发现时才刷新配置里的占位卡片，结果只写回发起该次刷新的那个 peer 注册修订。并发首次使用只启动一个进程。
- **停止 / Stop** —— `a2a.outbound.stop` 是 Admin 类 Gateway RPC，仅操作员可调用。停止先关闭旧实例的准入，发出取消并在有界时间内等待，再回收进程并等待其观测任务退出；之后获准的前台请求可按需启动新一代实例。
- **状态 / Status** —— `a2a.outbound.status` 报告当前生命周期所有者与代次，与 `stop` 一样需要认证并经过操作员权限检查。
- **健康 / Health** —— 周期健康探测只在提供者实例活跃且 `health_check_interval_secs` 为正时运行，只对活跃代际提交请求，随实例停止，并且不会唤醒已停止的提供者。
- **取消与不确定结果 / Cancellation and uncertain delivery** —— 调用方取消关联到对应的 IPC 请求。提供者能证明远端请求尚未发送时以 `NotSent` 结束；请求可能已发送时在有界窗口内继续读取以取得远端任务 ID，随后在截止时间内尝试协议取消。送达或取消无法确认时保持 `Unknown` 形状，远端任务可能仍在运行。提供者进程退出对已提交调用适用同一规则，且不自动重放。
- **分发 / Distribution** —— 提供者与 Core 按同一 Aleph 发行版本交付，安装在 `aleph-providers/a2a/<release>/aleph-a2a-provider`（Windows 带 `.exe`），由发行流程签名并计算摘要。握手拒绝版本不匹配的安装。
- **Rust 调用方 / Rust callers** —— 原先公开在 `alephcore::a2a` 下的直连 HTTP 客户端已迁到独立 crate `aleph-a2a-outbound`。需要直接调用的 Rust 使用者显式依赖该 crate。

Activation starts the companion only for an authorized foreground action: an accepted delegation, an explicit peer add, or an explicit peer refresh. Inventory reads and background health probes never start it. The provider refreshes a placeholder card only when protocol discovery is needed and writes the result back to the peer registration that triggered the refresh. Concurrent first use starts a single process.

`a2a.outbound.stop` is an Admin-class Gateway RPC available to operators only. It closes admission on the running instance, issues cancellation, waits within a bound, then reaps the process and its observation tasks; an authorized foreground request can later start a new generation. `a2a.outbound.status` reports the current lifecycle owner and generation behind the same operator check.

Periodic health probes run only while an instance is active and `health_check_interval_secs` is positive, submit only against the active generation, stop with the instance, and never wake a stopped provider.

Caller cancellation attaches to the matching IPC request. The provider ends with `NotSent` when it can prove the remote request never left; when the request may have been sent it keeps reading within a bounded window to obtain the remote task ID and then attempts protocol cancellation before the deadline. When delivery or cancellation cannot be confirmed the result stays in the existing `Unknown` shape and the remote task may still run. Companion exit follows the same rule for submitted calls and never replays them.

The companion ships with the same Aleph release as Core, installs to `aleph-providers/a2a/<release>/aleph-a2a-provider` (`.exe` on Windows), and is signed and digested by the release pipeline. The handshake rejects a mismatched installation. The direct HTTP client that used to be public under `alephcore::a2a` now lives in the standalone `aleph-a2a-outbound` crate, which Rust callers depend on explicitly.

## 出站委派 / Outbound delegation

`[[a2a.agents]]` 的 `url` 接受对端部署根地址或 Agent Card 地址。客户端从卡片选取支持的 JSON-RPC 接口，优先选择 1.0，并在发送前决定用 SSE 还是普通响应。默认只接受发现地址同源的执行端点。确需使用另一源时，operator 可在该条目设置精确的 `rpc_url`。发现和发送都使用 Gateway 配置的出站地址策略。

The `url` in `[[a2a.agents]]` accepts the peer's deployment root or Agent Card URL. The client chooses a supported JSON-RPC interface from the card, prefers 1.0, and selects SSE or unary before sending. The default requires the execution endpoint to share the discovery origin. An operator can set an exact `rpc_url` on the entry to authorize another origin. Discovery and dispatch both apply the Gateway's outbound address policy.

`a2a_delegate` 通过 Zahir 调用 `a2a/<peer-id>` Agent Capability。卡片与端点由注册表持有。健康变化更新描述，影响调用的变更替换注册代次。撤回、替换或关停先于最终准入时，旧注册不能发送请求。每次委派最多发送一次请求。标准对端可在 SSE 开始前通过 JSON-RPC 返回拒绝，工具返回对应错误和 `delivery: response_received`。发送后结果仍不明确时，工具返回 `delivery: unknown`。

`a2a_delegate` calls the `a2a/<peer-id>` Agent Capability through Zahir. The registry holds the card and endpoint. Health changes update the description, while changes affecting dispatch advance the registration generation. Withdrawal, replacement, or shutdown before final admission prevents dispatch through the old registration. A delegation sends at most one request. A standard peer can reject a request through JSON-RPC before opening SSE. The tool returns the matching error with `delivery: response_received`. When the result remains uncertain after dispatch, the tool returns `delivery: unknown`.

代码与验证入口 / Code and verification entry points [client](../../crates/aleph-a2a-outbound/src/http_client.rs) · [registry](../../src/a2a/service/card_registry.rs) · [Capability](../../src/a2a/capability.rs) · [设计 / Design](../superpowers/specs/2026-12-01-acp-a2a-capability-lifecycle-design.md) · [SDK QA](../../qa/a2a/README.md) · [验收记录 / Verification record](../superpowers/runs/2026-11-28-a2a-architecture-verification.md)
