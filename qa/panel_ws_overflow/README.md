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

`receipt.json` records executable and HTTP asset hashes, their comparison with the candidate distribution, and child exit codes. `frames.jsonl` records the upstream upgrade, redacted RPCs, warning and Close bytes as decoded fields, and browser observations with ordered indices and timestamps. `edge-proof.json` ties those indices to ACK replay, Core's selected history, and the recovered DOM. The Gateway test executable uses the production startup, listener, and embedded assets alongside the test-only burst; its executable hash identifies the fixture build. Use an output directory outside the source tree when keeping the evidence.

`receipt.json` 记录程序哈希、HTTP 资产和候选分发资产哈希以及子进程退出码。`frames.jsonl` 以索引和时间戳记录上游升级、脱敏 RPC、从原始帧解码的告警及关闭字段与浏览器观察。`edge-proof.json` 将这些索引与订阅 ACK、Core 选中会话历史及恢复后的 DOM 对应。Gateway 测试程序复用正式启动入口、监听器和内嵌资产，并包含测试用的批量事件发布代码，其哈希标识夹具构建。保留验收证据时，请将输出目录放在源码树之外。
