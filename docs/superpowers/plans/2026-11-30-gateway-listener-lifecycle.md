# Gateway 监听与生命周期实施计划 / Listener and Lifecycle Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL — Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**目标 / Goal.** 让 ready、CLI 发现、生命周期 hook 和 Gateway 维护任务反映真实的开始服务与退出。 / Align readiness, CLI discovery, lifecycle hooks, and maintenance with actual serving and teardown.

**架构 / Architecture.** `GatewayServer` owns one serving run, including bound listeners and workers. `StartupResources` continues owning shutdown admission and resource cleanup. The CLI consumes one bound-address notification and uses the existing endpoint and hook APIs. / `GatewayServer` 持有单次服务运行，`StartupResources` 继续管理入站与资源收尾，CLI 消费一次实际地址通知。

**技术栈 / Tech stack.** Tokio, `CancellationToken`, Axum, axum-server 0.8, rustls, existing Unix socket and Windows pipe adapters.

**设计 / Spec.** [设计第 2 批 / Design slice 2](../specs/2026-11-30-gateway-capability-lifecycle-recovery-design.md#2-监听与生命周期--listeners-and-lifecycle)

## 约束 / Global constraints

- 保留 `run`、`run_until_shutdown`、`run_with_desktop_ipc`、健康与就绪探针契约、IPC 信任边界和 `NETWORK_DRAIN_TIMEOUT` 三秒。 / Keep the three public serving entry points, probe contracts, IPC trust boundaries, and the existing three-second drain budget.
- 在隔离工作树运行生产验证。开发配置使用独立数据目录、回环地址和测试端口。 / Run production verification in the isolated worktree with an isolated data directory, loopback, and a test port.

## 审阅重点 / Review focus

| 场景 / Case | 覆盖 / Coverage |
|---|---|
| shutdown 与首次 ready 同时到达 / Shutdown concurrent with first readiness | Task 1, shutdown-first selection |
| 仅一条必需 listener 绑定成功 / Partial required binds | Task 1, occupied port and IPC bind failure |
| 服务 future 被丢弃 / Dropped serving future | Task 1, cancellation and maintenance |
| 启动 hook 自己调用 Gateway / Start hook calls Gateway | Task 2, live probe inside hook |
| 端点原来存在，当前发布失败 / Endpoint already present and current publish fails | Task 2, existing process identity and ownership |

## Task 1 — Own listeners and maintenance / 统一监听与维护任务

**Files.** `src/gateway/server/mod.rs` (entry points and shared lifecycle), `src/gateway/server/probe.rs` (existing wire assertions), `src/gateway/server/connection/local_ipc.rs` and `src/gateway/server/connection/local_ipc/windows.rs` (existing platform listener and peer cleanup). Remove the early readiness write from `src/bin/aleph-server/commands/start/builder/agent_init/common_handlers.rs` when the serving owner is in place. Update existing server test fixtures that assert the superseded early readiness policy.

**Interfaces.** Keep the current public entry points and route them to `pub async fn run_with_desktop_ipc_ready(&self, shutdown: tokio::sync::oneshot::Receiver<()>, endpoint: Option<&std::path::Path>, ready: Option<tokio::sync::oneshot::Sender<std::net::SocketAddr>>) -> Result<(), GatewayError>`. Consumes `GatewayServer::check_network_exposure`, `network_router`, both `local_ipc::{bind, serve}` and `axum_server::Handle<SocketAddr>::listening`. Change `spawn_background_tasks` to `fn spawn_background_tasks(&self, stop: CancellationToken) -> tokio::task::JoinSet<()>` to return owned cancellable maintenance tasks.

- [ ] 在 server tests 增加 `serving_reports_bound_address_and_clears_ready_before_drain` 与 `serving_failures_and_early_shutdown_never_report_ready`。用 127.0.0.1:0 的真实 HTTP 和验证证书的 TLS 客户端断言实际地址端口非零，`/healthz` 保持 liveness，`/readyz` 返回现有状态和 header/body。Unix/Windows 使用已有测试适配器验证组合 IPC。保持请求在途时触发 shutdown，断言 `ready == false`、退出后 TCP 可重绑且四个 worker 都退出。占用端口断言 `GatewayError::BindFailed` 保留地址与 OS cause，无效 TLS、IPC bind 失败和预先关闭的 shutdown 均无 ready 通知、无启动 maintenance、此前绑定的 TCP 被释放。用同样的失效观察测试掉落 serving future。 / Exercise real listeners, probe wire shape, resource release, and cancellation. Check shutdown before ready and concurrent with it. On Windows check the named pipe can be reopened. On Unix check the acceptor closes and the CLI-owned private directory is reclaimed, with any caller-supplied path kept under its existing ownership contract.
- [ ] Run `cargo test -p alephcore --lib serving_` to exercise the lifecycle regressions. The old serving flow has no bound address notification or owned workers.
- [ ] 统一服务路径先检查暴露策略和 shutdown，准备 TLS、绑定 TCP、再绑定所要求的 IPC，任一步失败由所有者释放先前资源。用 axum-server 已支持的 prebound listener（TLS 使用 `from_tcp_rustls` 或同一 TCP listener 加 `RustlsAcceptor`），保持 `network_router` 与 connect info。并行轮询 serving 和 `Handle::listening`，确认本地 acceptor 也已绑定后，才启动四个维护任务、发布 readiness 和实际地址。启动/退出边界优先处理已经送达的 shutdown。 / Prebind both network modes, require configured IPC, and poll the ready signal concurrently with serving. Only start maintenance and publish readiness after all required endpoints are available.
- [ ] 在统一服务 owner 清除 readiness 后取消 workers 和 peers、触发网络 drain 并等待可控退出。外层 Drop 也清除 readiness 并取消相关任务，给 IPC peer 自己的清理机会。保留首个 listener 错误。删除替换掉的 `run_network`/`run_local_endpoint` 分支和 builder 的预置 ready。 / Clear readiness before cancellation and drain, handle outer drop, preserve the primary error, and remove the superseded branches and builder readiness write.
- [ ] Rerun `cargo test -p alephcore --lib serving_` and `cargo test -p alephcore --lib gateway::server::`. Verify cfg paths on each available target and use the existing platform test coverage for IPC.
- [ ] Commit `refactor(gateway): unify listener readiness and task ownership`.

## Task 2 — CLI publication and observers / CLI 发现和生命周期 hook

**Files.** `src/bin/aleph-server/commands/start/mod.rs` (production ready consumer, endpoint and hooks), `src/bin/aleph-server/commands/start/builder/startup_resources.rs` (forward the readiness sender), `src/cli/endpoint.rs` (publication identity checks, if needed). Use the existing shutdown signal in `src/bin/aleph-server/commands/start/helpers.rs`.

**Interfaces.** Extend `StartupResources::run_gateway(&mut self, server: &GatewayServer, shutdown: tokio::sync::oneshot::Receiver<()>, desktop_ipc: Option<&std::path::Path>, ready: tokio::sync::oneshot::Sender<std::net::SocketAddr>) -> Result<(), GatewayError>`. Consume `IpcEndpoint::current`, `build_endpoint_url`, `write_endpoint`, `read_endpoint`, `remove_endpoint`, and `fire_global_observer`. Preserve the CLI's existing private IPC discovery policy.

- [ ] 增加 `gateway_start_publication_follows_serving`。ready channel 未完成或被关闭时断言发现文件、启动 hook 和退出 hook 均未触发。用实际启动探针断言 `assert_eq!(published.url, expected_live_url)`、启动 hook 内部读 `/readyz` 成功，退出 hook 运行一次且读取端点已移除。额外验证发现写失败及文件被其他实例替换时保留不属于此运行的记录。 / Check the actual bound URL, hook reachability, and one stop after removal. Cover absent readiness, a failed write, and another instance's identity.
- [ ] Run `cargo test -p alephcore --bin aleph-server gateway_start_publication_follows_serving`. Expect the early-publication violation on the old path.
- [ ] 让 readiness receiver 驱动原有启动输出、端点原子写入和 `GatewayStart`。通知消费与服务 future 并行轮询，保留本次成功写入的身份供收尾核对。服务结果和 hook 生命周期各自完成后沿用共同资源收尾，随后只为已进入服务的实例发 `GatewayStop`。`StartupResources` 保留 admission、Terminal 和 ProjectionHost 操作。 / Drive publication and the start observer from the notification, poll them alongside serving, retain the identity of a successfully published record, and run stop after common teardown only for a ready instance.
- [ ] Rerun the regression and `cargo check -p alephcore --bin aleph-server`. Build with `cargo build -p alephcore --bin aleph-server`. Run `aleph-server start --help` to confirm local flags, start the built binary in an isolated data directory, probe `/healthz` and `/readyz`, verify the discovery record and observer markers, then stop via the normal console signal and verify exit, file removal, and rebind. Run `git diff --check` and get an independent slice review.
- [ ] Commit `fix(gateway): publish discovery and hooks from listener readiness`. Begin [slice 3](2026-11-30-gateway-panel-recovery.md) after the slice review.
