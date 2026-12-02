# Phase9 runtime QA / 运行时 QA

当前 Gateway 夹具从 `/v1/panel/index.html` 读取 NSH 清单，保留实际引擎和应用资源字节，退出前复验它们的摘要。下方旧 receipt 注入步骤记录早期比较实验。可从[退役归档](../archive/removed-leptos-panel/README.md)恢复对应源码。

The current Gateway fixture reads the NSH manifest at `/v1/panel/index.html`, saves the served engine and app bytes, and verifies their digests again at exit. The old-receipt injection below records the historical comparison. The [retirement archive](../archive/removed-leptos-panel/README.md) contains the corresponding sources.

This suite opens real macOS native windows hosting the production Panel. The deterministic model endpoint replaces only the model protocol; it does not supply Gateway RPC replies, artifact values, or UI projections. / 本套件实际打开 macOS 原生窗口并托管生产 Panel；模型夹具只替代模型协议，Gateway、存储与 UI 仍走生产实现。

## Inputs and ownership / 输入与所有权

Build the NSH host and `aleph-server` into the same task target on macOS. Use the memory gate before each Cargo command, and use `--offline --locked --jobs 1` with the task-specific `CARGO_TARGET_DIR`. / 在 macOS 上把 NSH 宿主和 `aleph-server` 构建到同一任务目录。每次 Cargo 调用先过内存门禁，并使用任务专用目录离线串行构建。

The commands and inputs for the historical old-receipt injection are preserved in the [retirement archive](../archive/removed-leptos-panel/README.md). Use `just panel-tsx-stage` before building a Core with `bundled-web-panel`, then use the [NSH desktop and browser probes](nsh_s2_shell/) for current runtime acceptance. The collector invocation below documents the historical Phase 9 evidence format. / 旧 receipt 注入的命令和输入保存在退役归档。当前构建用 `just panel-tsx-stage` 暂存资源后构建 `bundled-web-panel`，运行 NSH 桌面与浏览器探针验收。下方采集命令记录 Phase 9 的历史证据格式。

The Python schema dependency is `jsonschema==4.25.1`. Once explicitly fetched, use the offline environment:

```sh
uv run --offline --no-project --with jsonschema==4.25.1 python qa/nsh_panel_launcher.py \
  --repo-root . --target-dir .phase9-target \
  --fixture-root qa/fixtures/nsh-panel-parity \
  --gateway-binary .phase9-target/debug/aleph-server \
  --timeout-seconds 90 --runs 1 \
  --receipt docs/superpowers/runs/phase9-runtime-local.json
```

`--gateway-binary` owns a new loopback Gateway, a model endpoint and their private filesystem root. Both children are joined during cleanup. An alternative `--gateway-receipt` must identify an already isolated loopback Gateway and its binary digest; it does not transfer lifecycle ownership of that external process. / 自动模式只管理本次新建的子进程；传入现有回执不会接管外部 daemon。

NSH receives debug-only `ALEPH_NSH_QA_URL` and `ALEPH_NSH_QA_NONCE`. The collector binds stdout observations to the nonce. / NSH 通过仅调试构建支持的环境变量接收隔离地址和 nonce，采集器用 nonce 关联标准输出。

## Evidence boundaries / 证据边界

The shared driver submits through the existing composer. It observes actual `connect`, `sessions.list`, `chat.history`, `chat.send`, `artifacts.list` and wire stream events. `session.artifact` remains an invalidation; refreshed data must arrive through `artifacts.list`. Queued is never counted as accepted. / 共用脚本只观察并操作真实输入框，不编造 RPC 成功。

In the historical Phase 9 comparison, after a real disconnect/reconnect and fresh snapshots, the old-epoch challenge invoked the retained stale receipt through the same Panel notification ingress used by production. It also invoked a current-receipt positive control. Foreign-session, malformed-topic and duplicate frames reached the actual current WebSocket event handlers. Rendered Chat/artifact values were compared across two animation frames. A changed projection recorded `projection-violation`. / 旧 epoch 必须实际调用持有旧 receipt 的入口，并通过当前 receipt 的正向控制；不能用无接收器的 socket no-op 冒充拒绝证据。

The current Gateway fixture retains the identity-encoded HTTP bytes for the NSH index with its app descriptor, the engine and the app code, then rechecks the same digests at exit. This is required because a debug RustEmbed Gateway serves worktree assets rather than binding them exclusively into the executable. The live verifier checks those retained payload hashes in addition to binary/log hashes. Raw served payloads are local evidence, not a downloadable release bundle. / debug Gateway 的二进制摘要不能替代实际 HTTP 产物摘要；运行前后资源变化必须失败。

The collector launches the NSH host through public NSWorkspace in its own application coalition, saves each raw LaunchServices listing and the exact per-PID RSS/thread measurements, and verifies aggregate sums. Bare coalition IDs denote singleton membership; a controlled fork/join experiment must precede accepting that output shape. Host identity is published through a nonce-bound QA PID rendezvous and independently matched to the NSWorkspace result. A first real resource sample releases the debug-only startup gate; native events and samples use public `CLOCK_MONOTONIC` nanoseconds so startup and terminal coverage share one time axis. Samples remain subject to the unchanged 50–175ms interval/coverage checks. / NSH 宿主通过公开 NSWorkspace 独立启动；coalition 决定归属，名称只检查角色完整性。保留原始成员、逐 PID 数值和统一单调时间轴，不以全机差值或父进程树替代 WebKit 归属。

Public kqueue `NOTE_EXITSTATUS` records the actual native host status, separately from helper exit. All observed coalition PIDs must reach terminal state; settlement is observed immediately after native closure, before waiting for the helper's own bookkeeping. The helper, owned Gateway/provider, and fixture root must also settle normally. Native capture files are written to local OS temp and archived after shutdown to avoid external-volume I/O blocking the application. Saved events must exactly match nonce/run-bound markers reparsed from verified stdout. / 宿主的真实退出码、全部已观测成员终态、helper 和 fixture 清理分别验真；不把 helper 成功当宿主成功，也不回填假终态采样。

`runtime-valid.json` is a **protocol fixture**, never live proof. `--runtime-json` validates a saved observation but requires verified capture provenance for a live PASS. / 纯夹具只验证格式与关联，不能冒充开窗证据。

## Metrics / 指标

The current launcher records reconnect timing through the history application witness and subsequent rendered frames, peak aggregate RSS, maximum aggregate threads, and time to all-member settlement. Use one isolated run for smoke verification. For release acceptance, use the [R7 cutover receipt](../docs/superpowers/runs/2026-11-27-nsh-r7-cutover-receipt.md). / 单次隔离运行适用于冒烟检查，采集历史应用与渲染见证、RSS 峰值、线程峰值和全成员退出用时。发布验收见 R7 回执。

The retired dual-host comparison used 10 warmups and 30 measured iterations per host. The [archived Phase 9 guide](https://github.com/rootazero/Aleph/blob/fe979a1d7e4dea2653698df6443e6e138a065434/qa/phase9_runtime.md) preserves the matrix procedure and original performance thresholds. / 历史双宿主对比为每端 10 轮预热和 30 轮测量，归档指南保留原流程与阈值。
