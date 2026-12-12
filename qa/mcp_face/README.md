# MCP server face QA / MCP 服务端验收

## Cold WASM loopback / 冷 WASM 回环

Run `cold_wasm` from the repository root. The runner boots `aleph-server` in a scratch HOME, installs two tool-only WASM fixtures there, and serves MCP on loopback. It requires Bash, Cargo, `curl`, `timeout`, and Python 3 with `websockets` installed. / 从仓库根目录运行 `cold_wasm`。Runner 在临时 HOME 中安装两个仅声明工具的 WASM 夹具并启动 `aleph-server`，通过回环地址提供 MCP。需要 Bash、Cargo、`curl`、`timeout` 及已安装 `websockets` 的 Python 3。

```sh
bash qa/mcp_face/run.sh cold_wasm

CARGO_TARGET_DIR=/path/to/target SKIP_BUILD=1 KEEP=1 \
  GATEWAY_PORT=18901 MOCK_PORT=18902 bash qa/mcp_face/run.sh cold_wasm
```

The second command uses an existing `debug/aleph-server` under the specified target directory. Use the same invocation with each target directory to compare builds. `KEEP=1` preserves the scratch HOME, generated fixtures, and server logs at the path printed by the runner. The installation probe and protocol assertions print their receipts to stdout. / 第二条命令使用指定 target 目录下已有的 `debug/aleph-server`。比较构建时为每份产物指定各自的 target 目录。`KEEP=1` 将临时 HOME、生成的夹具和服务端日志保留在 Runner 打印的路径下。安装探针及协议断言将收据写到标准输出。

- Boot confirms `/mcp` is installed. `initialize` returns HTTP 200 with a session ID and `notifications/initialized` returns 202. / 启动确认 `/mcp` 已安装。`initialize` 返回 HTTP 200 和会话 ID，`notifications/initialized` 返回 202。
- Before and after the first admitted call, `tools/list` lists `qa_cold_probe` and excludes `qa_cold_hidden`. Calling the hidden tool returns JSON-RPC `-32602`. / 首次获准调用前后，`tools/list` 都列出 `qa_cold_probe`，并排除 `qa_cold_hidden`。调用隐藏工具返回 JSON-RPC `-32602`。
- Calling `qa_cold_probe` returns a text block with exactly `cold-probe-ok` and `isError: false`. / 调用 `qa_cold_probe` 返回内容恰为 `cold-probe-ok` 的文本块，且 `isError: false`。
- `plugin_manage disable` reports `changed: true` and `enabled: false`. In the same session, `tools/list` withdraws `qa_cold_probe` and a subsequent call returns JSON-RPC `-32602`. / `plugin_manage disable` 报告 `changed: true` 和 `enabled: false`。同一会话随后重新列出工具时撤回 `qa_cold_probe`，再次调用返回 JSON-RPC `-32602`。

The Rust loader test verifies zero guest initialization during discovery. / Rust loader 测试验证发现阶段的 guest 初始化次数为零。

```sh
cargo test --locked -p alephcore --lib tool_only_wasm_discovery_stays_cold_without_mounting_a_vm
```

## Default exposure and explicit opt-in / 默认暴露与显式启用

```sh
bash qa/mcp_face/run.sh exposure
```

The runner starts with `mcp_server.expose` omitted and verifies that an ordinary default tool succeeds while `code_worker_status` is absent from discovery and rejected by the exposure check. It then applies an explicit `expose` list through the Gateway WebSocket and repeats discovery and invocation in the same MCP session. The worker status tool becomes discoverable, and the call still requires an admitted Code turn. The same `SKIP_BUILD`, `KEEP`, and port options as `cold_wasm` apply. / Runner 在配置省略 `mcp_server.expose` 时启动，验证普通默认工具可以调用，`code_worker_status` 不出现在发现列表中，且其调用在暴露检查处被拒绝。随后通过 Gateway WebSocket 写入显式 `expose`，在同一个 MCP 会话内重新发现和调用。此时可发现 worker 状态工具，调用仍须通过 Code turn 准入。`SKIP_BUILD`、`KEEP` 和端口选项与 `cold_wasm` 一致。

## Warm call timing / 热调用计时

Set `MCP_QA_TIMING_CSV` to an absolute output path for 15 warm-ups and 75 measured `tools/call` requests after the first successful guest call. The clock runs across HTTP request and response on the same MCP session. Each sample verifies the guest text. Compare frozen binaries in alternating order and record their SHA-256 hashes. / 将 `MCP_QA_TIMING_CSV` 设为绝对输出路径，首次成功调用后执行 15 次预热和 75 次计时。同一 MCP 会话的每次计时覆盖 HTTP 请求和响应，每个样本均校验 guest 文本。交替运行冻结产物并记录其 SHA-256。

## Reproduce the guest / 复现 guest

The runner generates the same Extism guest for both manifests using only the Python standard library. Its `handler` export writes a fixed JSON result through the Extism output ABI. To generate the module separately, pass a destination to the generator. / Runner 仅用 Python 标准库为两份 manifest 生成同一个 Extism guest。其 `handler` 导出函数通过 Extism 输出 ABI 写入固定 JSON 结果。可向生成器传入目标路径以独立生成模块。

```sh
python3 qa/mcp_face/cold_guest.py /path/to/plugin.wasm
```
