# Windows Edge `/ws` overflow QA / Windows Edge `/ws` 溢出验收

This opt-in QA runs the real Gateway `/ws` and an embedded Panel candidate in Edge against a private loopback provider. The first scenario disconnects an active run and holds the actual component subscription ACK and history response while live text arrives. The second asks the ignored Windows binary test to publish 2,048 fixture events on Gateway's bus after the old Panel socket has subscribed. The TCP observer forwards the Gateway's warning and 1008 Close frame bytes in order. It holds the next Panel `connect` until the provider releases the completed suffix and Core reports durable history.

此验收显式运行，在 Windows Edge 上用独立的本地模型夹具检验真实 Gateway `/ws` 和内嵌 Panel 候选构建。第一段在活动运行断线后扣留真实订阅 ACK 与历史响应，并验证新增流式文本。第二段在旧 Panel 连接订阅后，由显式运行的二进制测试在 Gateway 总线上发布 2,048 条夹具事件。TCP 观察器按序转发 Gateway 生成的告警与 1008 关闭帧原始字节。后续 `connect` 等待模型释放末尾文本且 Core 确认已持久化。

## Run / 运行

From the repository root, build or obtain the candidate distribution with the Panel runtime QA marker (`ALEPH_PANEL_RUNTIME_QA=1 just wasm`). Build the normal `aleph-server` for pairing and the ignored test executable from the same checkout and distribution. Cargo's `compiler-artifact` record has the fixture executable path under `target.name == "aleph-server"` and `profile.test == true`. Use an existing QA installation of `playwright-core` and `ws` and the installed Windows Edge browser.

在仓库根目录构建或取得带 Panel runtime QA 标记的候选分发资产（`ALEPH_PANEL_RUNTIME_QA=1 just wasm`）。使用同一检出和资产构建配对用的普通 `aleph-server` 与测试程序。Cargo 的 `compiler-artifact` 记录中，`target.name == "aleph-server"` 且 `profile.test == true` 的 `executable` 是夹具路径。使用已有的 QA `playwright-core`、`ws` 及本机 Edge。

```text
cargo build --jobs 2 --features rust-embed/debug-embed --bin aleph-server
cargo --config profile.test.package.alephcore.debug=0 test --jobs 2 --features rust-embed/debug-embed --bin aleph-server --no-run --message-format=json
python qa/panel_ws_overflow/run.py --fixture PATH_TO_ALEPH_SERVER_TEST_EXE --pair-binary PATH_TO_ALEPH_SERVER_EXE --dist interfaces/webchat/dist --node-modules PATH_TO_QA_NODE_MODULES --out NEW_EVIDENCE_DIRECTORY
```

`receipt.json` records executable and asset hashes, child exit codes, cleanup actions and cleanup errors. A passing receipt requires Edge to close through Playwright, Gateway to exit with status zero within eight seconds of the stdin shutdown request, and the isolated workspace to be removed. The runner attempts cleanup for every child even if another cleanup fails.

`frames.jsonl` records independent hashes of `Sec-WebSocket-Accept` from the upstream TCP upgrade and Edge CDP. The hash joins each Tap socket with Edge's CDP request ID. The Panel's console message is a page-level observation. `edge-proof.json` uses those records to tie the old warning, 1008 and browser close to the same connection and to identify the new connection's first `connect`. The order checks use the first running snapshot and first history request for the selected session. Replay compares the old and new acknowledged topic selectors with sorted, deduplicated `except` patterns. The logs redact bearer credentials. Use an output directory outside the source tree when keeping the evidence.

`receipt.json` 记录程序和资产哈希、子进程退出码、清理动作及错误。验收通过要求 Playwright 关闭 Edge、Gateway 收到 stdin 关闭请求后八秒内以状态码零退出，并移除隔离工作目录。单个进程清理失败时，运行器仍尝试清理其余进程。

`frames.jsonl` 分别记录上游 TCP 升级响应和 Edge CDP 中 `Sec-WebSocket-Accept` 的哈希，以此关联 Tap 连接与 Edge 的 CDP 请求 ID。Panel console 日志是页面级观察。`edge-proof.json` 据此将旧连接的告警、1008 和浏览器关闭对应到同一条连接，并确定新连接的首个 `connect`。时序检查使用首个运行快照请求与首个选中会话历史请求。重放检查比较新旧连接确认的主题选择器及排序去重后的 `except` 列表。记录中的 bearer 凭证已脱敏。保留验收证据时，请将输出目录放在源码树之外。

## Evidence and separate `/v1/ws` check / 证据与独立 `/v1/ws` 检查

The dry run on the earlier embedded candidate reproduced ordinary active-run recovery in Edge with matching TCP/CDP handshakes, subscription replay, and the first-request order above. The earlier Gateway had no burst fixture. The dry run reached the overflow trigger and timed out waiting for the real warning and 1008. A complete `/ws` receipt requires building and running the ignored Windows fixture against the final candidate assets. This run observes the desktop Panel subscriptions. Any nonempty carve-out coverage depends on the subscriptions the Panel actually sends.

旧版内嵌候选在 Edge 试跑中复现了活动运行的普通断线恢复，TCP/CDP 握手、订阅重放和首个请求顺序均通过。旧版 Gateway 没有总线突发夹具，试跑到达触发步骤后，等待实际告警与 1008 超时。完整 `/ws` 回执需使用最终候选资产编译并运行 Windows 显式夹具。此运行观察桌面 Panel 的实际订阅。非空 `except` 的覆盖取决于 Panel 实际发出的订阅。

The `/v1/ws` overflow test has its own prior receipt. Run it on the final checkout and capture its result separately from the Edge `/ws` receipt.

`/v1/ws` 溢出测试已有先前回执。请在最终检出上重新运行，并与 Edge `/ws` 回执分别记录。

```text
cargo test --lib v1_event_bus_overflow_warns_and_closes
```
