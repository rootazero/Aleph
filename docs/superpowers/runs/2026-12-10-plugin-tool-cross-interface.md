# 插件 Tool 跨接口实测 / Plugin Tool cross-interface verification

基线为本地 `main` 的 `0ef1f162c9323e6e3a7401858217091f27b43511`。从干净工作树开始，确认 Zahir 接口收口 `d318d79b89` 经 `e84d992598` 纳入 main，静态插件通知 `3b6d93bf1f` 也已纳入。运行原版基线后建立 `qa/plugin-tool-cross-interface`。候选增加同一生命周期的协议回归和 Windows 适配入口，基线和候选共用同一组生产二进制。 / The baseline is clean local `main` at `0ef1f162c9323e6e3a7401858217091f27b43511`, containing the Zahir interface cutover `d318d79b89` through `e84d992598` and static plugin notifications `3b6d93bf1f`. Branch `qa/plugin-tool-cross-interface` was created after the original baseline. The candidate adds a same-lifetime protocol regression and a Windows adapter. Both runs use the same production binaries. [实施计划 / Implementation plan](../plans/2026-12-10-plugin-tool-cross-interface.md)

## PVE 续验 / PVE follow-up

获准使用 PVE 测试机后的独立源码、产物和运行结果见续验回执。 / The follow-up records independent source, artifact and runtime evidence from the authorized PVE hosts. [PVE 验收回执 / PVE validation receipt](2026-12-10-plugin-tool-cross-interface-pve.md)

## 生产入口 / Production path

- 全局插件 `qa-scope` 的 `.mcp.json` 声明 `mock`。安装实例 `g:qa-scope` 装配出站来源 `plugin:qa-scope/mock`。Core 接受当前连接代次的目录，bridge 发布规范 Tool `plugin_qa-scope_mock__qa_echo`。`tools.catalog` 用来源过滤观察发布结果。 / The global `qa-scope` plugin declares `mock` in `.mcp.json`. Installed instance `g:qa-scope` mounts outbound source `plugin:qa-scope/mock`. Core accepts the current connection's catalog and the bridge publishes `plugin_qa-scope_mock__qa_echo`. `tools.catalog` can observe publication through its source filter. [插件装配 / Plugin configuration](../../../src/extension/mcp_config/mod.rs) · [目录 / Catalog](../../../src/mcp/manager/provider_catalog.rs) · [Bridge](../../../src/mcp/tool_bridge.rs) · [目录 RPC / Catalog RPC](../../../src/gateway/handlers/tools_visibility.rs)
- Gateway 在合格回合准备 scoped 工具视图，Harness Act 按已有有效上下文执行模型选择。入站 `/mcp` 按当前会话和显式 `expose` 检查发现及调用，SSE 比较同一授权视图的描述符。两端调用均沿现有 scoped dispatch 执行。 / Gateway prepares a scoped tool view for eligible turns and Harness Act uses the effective context for model-selected calls. Inbound `/mcp` applies the current session and explicit `expose` to discovery and calls. SSE compares descriptors for that authorized view. Both callers use existing scoped dispatch. [Gateway 回合 / Gateway turn](../../../src/gateway/execution_engine/run_loop/inner.rs) · [Harness Act](../../../src/harness/agent/act.rs) · [MCP face](../../../src/gateway/mcp_face/mod.rs) · [Scoped dispatch](../../../src/tools/scoped/dispatch.rs)

## 同版夹具对照 / Same-fixture results

Windows x86-64 MSVC，Cargo 和 rustc `1.99.1`，Python `3.14`，`websockets 17.4`。运行分别使用独立 HOME、store 和端口。首份模型目录记录完整 Tool 名单，表中给出总数及目标 Tool 可见性。 / Windows x86-64 MSVC, Cargo and rustc `1.99.1`, Python `3.14`, and `websockets 17.4`. Each run uses an isolated HOME, store, and ports. The raw first model request records the full Tool list. The table gives its total and target Tool visibility.

| 阶段 / Phase | `main` 首份模型目录 / First model list | 候选 / Candidate | 两版 MCP Tool 列表 / MCP list on both | SSE `main` / candidate | 累计 stdio 初始化 / Cumulative inits |
| --- | --- | --- | --- | --- | --- |
| 冷态 / Cold | 159，目标缺席 / absent | 159，目标缺席 / absent | 首次 `tools/list` 是下行的发现请求 / First `tools/list` is the discovery request below | 0 / 0 | 0 / 0 |
| 首次发现 / Discovered | 165，目标可见 / present | 165，目标可见 / present | `agent_list`, `plugin_qa-scope_mock__qa_echo` | 1 / 1 | 1 / 1 |
| 停用 / Disabled | 159，目标缺席 / absent | 159，目标缺席 / absent | `agent_list` | 1 / 1 | 1 / 1 |
| 冷重挂载 / Cold remount | — | — | 保持被动订阅 / Passive subscription | 0 / 0 | 1 / 1 |
| 重新发现 / Rediscovered | 165，目标可见 / present | 165，目标可见 / present | `agent_list`, `plugin_qa-scope_mock__qa_echo` | 1 / 1 | 2 / 2 |

冷态以来源过滤后的空目录、`plan` 首份模型目录、无 stdio 流量及 SSE 静默交叉核对。启动时预配 `expose`，因此期望首次授权 `tools/list` 发现目标，实际两版均返回表中全量列表。恢复使用 `mcp_config.provider_start`。每次期待通知最多等 12 秒，再观察 300 毫秒额外帧。两版均为零超时，原始 SSE capture 各有三条通知。 / The cold checks combine an empty source-filtered catalog, the first `plan` model list, absence of stdio traffic, and SSE silence. Startup config sets `expose`, so the first authorized `tools/list` is expected to discover the tool and returns the full list in both runs. Recovery uses `mcp_config.provider_start`. Each expected notice has a 12-second deadline followed by a 300-millisecond observation window. Both runs had zero timeouts and exactly three notifications in the raw SSE capture.

| marker | 观测响应 / Observed result | `main` stdio 派发 / Dispatch | 候选 / Candidate |
| --- | --- | --- | --- |
| `qa-cross-harness` | 模型后续请求中的 `tool_result` 匹配 `tool_use_id` 且包含 marker / Follow-up `tool_result` matches `tool_use_id` and marker | 1 (PID 4716) | 1 (PID 10940) |
| `qa-cross-mcp` | 授权客户端收到回显 / Authorized client received echo | 1 (PID 4716) | 1 (PID 10940) |
| `qa-cross-withdrawn` | JSON-RPC `-32602`, `Unknown tool: plugin_qa-scope_mock__qa_echo` | 0 | 0 |
| `qa-cross-restored` | 同一授权客户端在恢复后收到回显 / Same authorized client received echo after recovery | 1 (PID 7172) | 1 (PID 4952) |

候选 Gateway 注册日志记录目标 Tool 的发布 `190`、撤回 `196`、再发布 `202`。首次试跑曾在线 patch `expose`，配置 watcher 随后触发全量 reload，形成发布、撤回与重挂载。该试跑的 `discovered` 检查收到两帧并失败。最终夹具在启动时配置 allowlist，将首次 `tools/list` 用作明确的发现动作。 / Candidate Gateway registry logs show publication at revision `190`, withdrawal at `196`, and re-publication at `202`. An earlier run patched `expose` live. The configuration watcher triggered a full reload, producing publication, withdrawal, and remount. The earlier `discovered` check received two frames and failed. The final fixture configures the allowlist at boot and uses the first `tools/list` as explicit discovery.

## 复跑命令与原始数据 / Reproduction and raw data

```sh
cargo build --locked -p alephcore --bin aleph-server
cargo build --locked -p aleph-mcp-provider --bin aleph-mcp-provider
bash scripts/stage_development_provider.sh debug mcp

# Use a trusted installation and a new QA_ROOT for each invocation.
CARGO_TARGET_DIR="$trusted_target" SKIP_BUILD=1 KEEP=1 GATEWAY_PORT="$port" QA_ROOT="$root" bash qa/plugins/run.sh scope
CARGO_TARGET_DIR="$trusted_target" SKIP_BUILD=1 KEEP=1 GATEWAY_PORT="$port" QA_ROOT="$root" bash qa/mcp_face/run.sh list_changed
# Run the last command also with handshake and tools on candidate.

install="$trusted_target/debug"
revision=$(tr -d '\r\n' < "$install/aleph-providers/mcp/default-revision")
python3 -B qa/mcp_provider/drive_windows.py \
  --gateway "$install/aleph-server.exe" \
  --provider "$install/aleph-providers/mcp/$revision/aleph-mcp-provider.exe" \
  --work-dir "$root"
```

两个 Windows 产物的 SHA-256 在每次增强运行开始时记录。Gateway `6d3b3462ceafee05a9d46cb6029e38e97b17f29a6ac66cb1e2a7d938751cfc66`，Provider `f547df25b61ebe2740d4f08231fdb48508cfc6ac8123132057e4798847c690c7`。暂存版本由 Provider 摘要派生，前缀为 `dev-`。初次 scope 运行捕获到原临时目录 DACL 不符合 Provider 安装信任要求。以受信任的隔离安装重跑通过。 / Each enhanced Windows run records the two artifact hashes at startup. Gateway is `6d3b3462ceafee05a9d46cb6029e38e97b17f29a6ac66cb1e2a7d938751cfc66`, and Provider is `f547df25b61ebe2740d4f08231fdb48508cfc6ac8123132057e4798847c690c7`. The staged revision prefixes the Provider digest with `dev-`. The initial scope run captured a temporary installation DACL that the Provider rejected. The rerun with an isolated trusted installation passed.

原始证据保留在本地 `.superpowers/plugin-tool-cross-interface/`。`main-enhanced-final` 和 `candidate-enhanced` 各有 `.command`、`.exit`、`.log`，各自目录下有 `model-requests.jsonl`、`sse.log`、`traffic.jsonl` 和 Gateway 日志。原版回归日志为 `main-windows-scope-trusted.log`、`main-windows-face.log`，第一轮增强失败记录为 `main-enhanced-01.log` 及相应 Gateway 日志。 / Raw evidence is retained locally in `.superpowers/plugin-tool-cross-interface/`. `main-enhanced-final` and `candidate-enhanced` each have `.command`, `.exit`, and `.log` files plus `model-requests.jsonl`, `sse.log`, `traffic.jsonl`, and Gateway logs in their run directory. `main-windows-scope-trusted.log` and `main-windows-face.log` contain the original regressions. `main-enhanced-01.log` and its Gateway log capture the first enhanced failure.

Graphify 0.9.121 刷新了本地 `graphify-out/graph.json`、`graph.html` 和 `GRAPH_REPORT.md`。查询命中 `plugin_tool_round_trip`、`run_plugin_cross_interface` 及 `drive_windows.py`。使用本机可用的系统 Python 和进程内索引运行增量更新，命令和输出见 `graph-candidate.command`、`graph-candidate.log`、`graph-candidate-query.log`。 / Graphify 0.9.121 refreshed local `graphify-out/graph.json`, `graph.html`, and `GRAPH_REPORT.md`. The query found `plugin_tool_round_trip`, `run_plugin_cross_interface`, and `drive_windows.py`. The incremental update used the available system Python and a process-local index. See `graph-candidate.command`, `graph-candidate.log`, and `graph-candidate-query.log`.

## 验证平台与证据层次 / Verification platforms and layers

| 验证 / Check | 结果 / Result |
| --- | --- |
| Windows 原版 `qa/plugins/run.sh scope` | 44 条断言通过，退出 0 / 44 assertions passed, exit 0 |
| Windows 原版 `qa/mcp_face/run.sh list_changed` | 25 条断言通过，退出 0 / 25 assertions passed, exit 0 |
| Windows 候选 `qa/mcp_face/run.sh` | `handshake` 25，`tools` 10，`list_changed` 25 条断言，各退出 0 / 25, 10, and 25 assertions, each exit 0 |
| Windows 增强协议夹具 / Enhanced Windows protocol fixture | 两版均退出 0 / Both exit 0 |
| Linux 原版与候选 / Original and candidate Linux runs | WSL 启动阶段退出 1，未运行 Gateway / WSL launcher exit 1 before Gateway execution |
| `cargo test --locked -p alephcore --test mcp_scope_isolation --test plugin_visibility` | 实跑 4 通过，退出 0 / Four executed tests passed, exit 0 |
| `cargo check --locked -p alephcore --lib --tests --examples` | 类型检查退出 0 / Type check exit 0 |
| `cargo test --locked -p alephcore --lib -- stage_g_ real_call_tool_denies_stale_capability_facts_without_effect_and_allows_healthy_source` | Cargo 退出 101，Windows rustc 编译测试时以 `0xc0000409, STATUS_STACK_BUFFER_OVERRUN` 退出，未执行单测。完整命令和编译日志在 `rust-unit.command`、`rust-unit.log` / Cargo exited 101. Windows rustc exited with `0xc0000409, STATUS_STACK_BUFFER_OVERRUN` during test compilation, before any unit test ran. See `rust-unit.command` and `rust-unit.log` for the full command and compiler log |
| `python3 -B -m unittest discover -s qa/mcp_provider -v`，Windows 额外诊断 / Additional Windows diagnostic | 6 通过，5 个 Linux 专属断言或假设报错，退出 1。归档的 main 在使用仅供导入的 `pwd` stub 后复现同样五条 / Six passed and five hit Linux-only assertions or assumptions, exit 1. Archived main reproduced the same five after using an import-only `pwd` stub |

Python 诊断的五条涉及 `/proc`、POSIX 信号退出码、stdio 管道 `select` 和 POSIX 文件模式，日志保存在 `python-tests.log` 与 `main-python-tests-with-dependencies.log`。定向 Ruff 语法及未定义名称检查退出 0。 / The Python diagnostic covers `/proc`, POSIX signal exit codes, `select` on stdio pipes, and POSIX file modes. See `python-tests.log` and `main-python-tests-with-dependencies.log`. The targeted Ruff syntax and undefined-name check exited 0.

本地提交钩子在全工作区 Rust 格式检查阶段退出 1，详细输出见 `pre-commit-fmt.log`。确认现有 Rust 源码、Cargo 配置和格式工具输入与 main 相同后，按钩子自带的 `--no-verify` 说明提交本次 Python 与文档改动。钩子内的 Clippy 阶段未执行。 / The local commit hook exited 1 during the workspace-wide Rust formatting check. See `pre-commit-fmt.log`. After confirming that Rust sources, Cargo configuration, and formatter inputs match main, this Python and documentation commit used the hook's documented `--no-verify` option. The hook did not reach Clippy.

- **旧目录名 / Previously published name.** Windows 协议回归实测停用后旧名拒绝、零派发，以及重挂载后新 stdio 实例成功派发。 / The Windows protocol regression observed rejection and zero dispatch after withdrawal, then a successful dispatch to a new stdio instance after remount.
- **已捕获租约 / Already-captured lease.** 现有 Core 测试覆盖陈旧 Capability facts，以及 Host 替换后的旧 façade 和精确 owner 撤回。Windows 已通过类型检查，这两组测试仍待运行。 / Existing Core tests cover stale Capability facts and the old façade and exact owner after host replacement. They type-checked on Windows, and runtime verification remains pending. [MCP regression](../../../src/gateway/mcp_face/mod.rs) · [Lifecycle regression](../../../src/extension/lifecycle.rs)
- **已派发调用 / Already-dispatched call.** Linux Provider suite 的 `crash_while_inflight` 在 stdio 已收到调用后暂停响应，再验证进程强制终止后的 outcome unknown、旧进程树回收及恢复过程中无重派发。本机 WSL 不可用，Linux procfs、pidfd、Bubblewrap 和这条回归仍待 Linux 实跑。 / The Linux suite's `crash_while_inflight` holds the response after stdio receives the call, then checks outcome unknown, reaping, and no redispatch through recovery. WSL is unavailable on this host. Linux procfs, pidfd, Bubblewrap, and this regression still await a Linux run. [Linux runner and command](../../../qa/mcp_provider/README.md)
