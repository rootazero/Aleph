# Aleph 会话端到端修复验收 / Aleph conversation end-to-end fix verification

本轮修复覆盖严格 CSP 下的 NSH Web 配对和流式会话，以及从 Panel 打开已授权的子代理历史。桌面与 Web 使用 NSH 0.8.0 和共享 TSX Panel。 / This follow-up covers NSH Web pairing and streaming under strict CSP, and opening authorized child history in the Panel. Desktop and Web use NSH 0.8.0 and the shared TSX Panel.

## 实际 Gateway 回放 / Production Gateway replay

在 macOS arm64 上，以 `9d4010a34b` 的产品源码编译 Core，使用实际 NSH Web 包、受信任目录中暂存的真实子代理 companion、隔离配置和本地确定性模型夹具。Chrome 直接连接 Gateway 的 HTTPS 入口和 WebSocket，保留浏览器 CSP 检查。 / The macOS arm64 build used the product sources at `9d4010a34b`, the packaged NSH Web assets, the production subagents companion staged under a trusted path, isolated settings and a deterministic local model fixture. Chrome connected directly to the Gateway over HTTPS and WebSocket with CSP enforcement enabled.

| 验收项 / Check | 修复前 / Before | 对比版 / Candidate |
| --- | --- | --- |
| 严格 CSP 启动 / Strict CSP bootstrap | 动态 import map 被拦截，NSH 模块解析失败，无法配对。 / The dynamic import map was blocked, NSH module resolution failed and pairing could not begin. | Gateway 返回的 `script-src` 含独立文档 nonce，与入口标记匹配。Chrome 配对并收到第 48 行，记录 39 个中间滚动偏移，第 27 行的锚点保持在 29.75 px，回到底部通过。 / The document nonce in `script-src` matched the entry tag. Chrome paired, reached row 48, captured 39 intermediate offsets, held the row 27 anchor at 29.75 px and returned to the bottom. |
| 后台子代理 / Background subagent | 真实 companion 的两次回放中，子代理在工具返回后约 20–29 ms 内取消，模型夹具没有收到子请求。 / Two replays with the real companion settled the child as cancelled about 20–29 ms after handoff, with no child request reaching the model fixture. | 子请求到达模型夹具，终态为 `completed`。 / The model fixture received the child request and the child settled as `completed`. |
| 子会话历史 / Child history | D6 返回会话不存在。 / D6 returned session not found. | Chrome 点击实际子节点后显示子会话的用户消息和助手回复。独立 Gateway RPC 回放 13 项通过，含 D6 对消息角色和内容的断言。 / Clicking the child in Chrome displayed its user message and assistant reply. The independent Gateway RPC replay passed all 13 claims, including the D6 role and content assertions. |

| 产物 / Artifact | SHA-256 |
| --- | --- |
| Core | `3b94df14b63370b27698ae2a1f48a62c32cca138961962d72cc7556798b5e9b5` |
| Subagents companion | `d64386197baebaa83e1b3a1dad1d2e1832a854aad278e1e7bed11d842a57fef1` |

macOS 私有夹具保留 `strict-web-cancel-final/capture/panel-boot.json`、`strict-web-cancel-final/capture/panel-result.json`、`strict-child-cancel-fixed/child-open.png`、`strict-child-cancel-fixed.result.log` 和 `agents-qa-cancel-fixed.log`。 / The private macOS fixture retains the captures and receipts at those paths.

## 自动回归 / Automated regression checks

- Web 打包检查覆盖 import map 注入、资源重新寻址、过期压缩副本清理和陌生生成器结构拒绝。发版工作流运行检查。Chrome 运动回放从真实 HTTP 响应检查 `script-src` 和 nonce。 / The release workflow runs the packaging checks for import map handling, asset readdressing, stale compressed variants and rejection of unfamiliar generator output. The Chrome motion replay checks `script-src` and the nonce on an actual HTTP response. [Packager tests](../../../scripts/tests/test_patch_nsh_web_nonce.py) · [Motion replay](../../../qa/nsh_s3_chat/panel-motion.cjs)
- 子代理以持久化 spawn 关系恢复原有授权历史。文件与 SQLite 回归覆盖旧身份反序列化、投影重放、冲突、项目成员变更和并发子会话创建。当前项目成员按 roster 授权，历史 Group 事件缺失可信创建归属时保持拒绝。 / Child history is recovered from the durable spawn relation under the existing authorization path. File and SQLite regressions cover legacy identity deserialization, replay, collisions, project membership changes and concurrent child creation. Project access follows the live roster. Legacy Group events with ambiguous creation scope remain denied. [Projection tests](../../../src/gateway/session_projector/child_history_tests.rs)
- 后台运行在已提交交接后由根会话持有。回归断言工具释放后继续运行、显式停止同一根会话，以及其他根会话不受影响。日常构建与代理验收使用同一 companion 暂存脚本。 / The root session owns the background run after the committed handoff. Regressions cover continuation after tool return, explicit cancellation by the root and isolation of other roots. Development builds and agent QA share the companion staging script. [Lifetime tests](../../../src/agents/subagent_tool/tests.rs) · [Root cancellation tests](../../../src/gateway/execution_engine/tests.rs) · [Companion staging](../../../scripts/stage_development_provider.sh)

Core 定向回归 **11 项通过**，包括 File/SQLite 子历史 **8** 项、CSP nonce **1** 项、后台取消 **1** 项和根会话停止 **1** 项。Web host **50** 项通过，nonce 打包 **2** 项通过，companion 打包套件 **3** 项通过、**1** 项跳过。 / All **11** targeted Core regressions passed, covering **8** File and SQLite child-history tests, **1** CSP nonce test, **1** background cancellation test and **1** root-session stop test. The Web host passed **50**, nonce packaging passed **2**, and companion packaging passed **3** with **1** skipped.

相邻回归也已通过。File Session Store 44 项，Web v1 20 项，原先默认忽略的浏览器测试另行运行并通过。该浏览器测试覆盖真实 HTTPS 配对、握手、成员可见性、凭证吊销和 legacy WebSocket。Web v1 整组在 macOS 调试构建上使用 `RUST_MIN_STACK=16777216`，以运行默认测试线程栈不足的语音用例。 / Adjacent coverage passed 44 File Session Store tests and 20 Web v1 tests, with the browser test run separately and passing. The browser test exercised HTTPS pairing, handshake, member visibility, revocation and legacy WebSocket. On the macOS debug build the Web v1 suite used `RUST_MIN_STACK=16777216` for the voice test that exceeded the default test-thread stack.

## Windows Local

当前 Core 的 `http://127.0.0.1:18790/v1/panel/` 通过 Windows 回环 SSH 转发实测返回 200，严格 CSP nonce 与入口匹配。Windows Chrome 在同一回环路径收到第 48 行，锚点保持在 4.75 px，回到底部通过。实际 Windows NSH 壳与 WebView2 子进程在独立配置下启动。静态夹具访问日志记录 WebView2 请求 NSH 页面、运行时、WASM 和应用模块。专用回环转发接上当前 Core 后，所属窗体截图先显示 `Gateway: healthy`。通过该窗体打开 Chat、输入 `123456` 并点击 `Send`，截图显示同一会话中的用户消息与回复 `S3 scripted response`。Core 在 Mac 上运行，本机验证对象为 Windows NSH 壳、WebView2 与回环传输。 / The current Core returned 200 with a matching CSP nonce through a Windows loopback SSH forward. Windows Chrome reached row 48 on that route, preserved the anchor at 4.75 px and returned to the bottom. The Windows NSH shell and WebView2 processes launched under an isolated profile. The static fixture access log recorded WebView2 requests for the NSH page, runtime, WASM and app module. The owned window showed `Gateway: healthy`. Opening Chat, entering `123456` and clicking `Send` produced the user message and `S3 scripted response` in that same window. Core ran on the Mac, with the Windows NSH shell, WebView2 and loopback transport on the Windows host.

此前旧 Core 的 `/` 返回 404 来自错误的验证入口。当前 Windows Local 使用 `/v1/panel/`，回放指南已更正。 / The earlier 404 probed `/` on an older Core. Current Windows Local uses `/v1/panel/`, and the replay guide now uses that route. [Windows Local replay](../../../qa/nsh_s3_chat/README.md#streaming-motion--流式出字与跟随)
