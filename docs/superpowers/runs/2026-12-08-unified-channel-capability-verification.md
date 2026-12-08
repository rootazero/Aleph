# 统一 Channel Capability 验证 / Unified Channel Capability Verification

## 版本与方法 / Revisions and method

基线为 `2dc11e414f`。改造后的结果来自 `codex/channel-capability`。以同一台 macOS 27.2.1 arm64 主机运行，Rust 1.99.1，锁定依赖，使用 dev 构建并关闭调试信息与增量编译。每档启动一个真实 Core，使用 loopback WebSocket。发现和实例列表每档、每方法预热 20 次、采样 200 次。投递另外预热 20 次、采样 200 次，每次等待真实 Webhook companion 将消息写入本地 HTTP 接收方。结果大小取紧凑 UTF-8 JSON 对象的字节数，延迟包含客户端 JSON 解析，启动时间截至 WebSocket 握手成功。

Baseline `2dc11e414f` and `codex/channel-capability` ran on the same macOS 27.2.1 arm64 machine with Rust 1.99.1, locked dependencies, and dev builds with debug info and incremental compilation disabled. Each configuration starts a real Core over loopback WebSocket. Each discovery or list sample set has 20 warm-ups and 200 measured calls. The delivery control also has 20 warm-ups and 200 measured calls and waits for the real Webhook companion to deliver each message to a local HTTP receiver. Payload sizes are compact UTF-8 result bytes. RTT includes client JSON parsing. Startup time ends after the successful WebSocket handshake.

```sh
CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_BUILD_JOBS=6 \
  cargo build --locked --bin aleph-server -p alephcore
cargo build --locked -p aleph-webhook-provider
python3 qa/channels/measure_channel_discovery.py \
  --server "$BASELINE_SERVER" --namespace aleph/gateway/channels --companion "$WEBHOOK_COMPANION"
python3 qa/channels/measure_channel_discovery.py \
  --server "$FINAL_SERVER" --namespace aleph/gateway --companion "$WEBHOOK_COMPANION"
```

## 性能 / Performance

实测主机为 `Mac15,10`。下表中的构建来自基线与最终 Rust 源码，两个投递样本集使用同一个 Webhook companion。 / Measurements ran on `Mac15,10`. The servers below were built from the baseline and final Rust source. Both delivery arms used the same Webhook companion.

| 二进制 / Binary | SHA-256 |
|---|---|
| 基线 / Baseline `aleph-server` | `51cb385a3bdad1625283300f7f6281d12892541fc1db4b99d1f779f30f8f9124` |
| 改造后 / Final `aleph-server` | `e39680f01126c2dc08d48319c46a50bdd0f6f91b6a899c4919a1ab61dd822b28` |
| `aleph-webhook-provider` | `acae1160b1d4b9b51025c2fe6fd209082910973e00f78d2272b727b511b61813` |

每格为改造前 → 改造后。往返时间单位为毫秒。 / Each cell shows baseline → final. Round-trip times are in milliseconds.

| 停用实例 / Disabled instances | 通道发现条目 / Channel rows | 通道发现字节 / Channel bytes | 通道发现 p50 | 通道发现 p95 | 实例列表 p50 / p95 | 服务就绪 ms / Ready ms |
|---:|---:|---:|---:|---:|---:|---:|
| 0 | 0 → 1 | 49 → 646 | 0.572 → 0.557 | 0.626 → 0.614 | 0.208 / 0.258 → 0.181 / 0.204 | 648.6 → 543.1 |
| 1 | 1 → 1 | 814 → 646 | 0.634 → 0.610 | 0.675 → 0.647 | 0.223 / 0.274 → 0.238 / 0.283 | 261.9 → 261.6 |
| 16 | 16 → 1 | 12,318 → 646 | 1.528 → 0.609 | 1.664 → 0.639 | 0.564 / 0.597 → 0.569 / 0.599 | 261.4 → 261.7 |
| 128 | 128 → 1 | 98,392 → 646 | 8.268 → 0.609 | 8.654 → 0.640 | 2.930 / 3.110 → 2.858 / 2.945 | 312.2 → 312.7 |

| 对照 / Control | 结果 / Result | p50 (ms) | p95 (ms) |
|---|---:|---:|---:|
| 未过滤发现，128 实例 / Unfiltered discovery, 128 instances | 110,652 → 12,906 bytes | 9.805 → 1.770 | 10.266 → 1.896 |
| 活动 Webhook 投递 / Active Webhook delivery | 220 / 220 callbacks verified per build | 0.960 → 0.826 | 1.372 → 0.994 |

在 128 实例档，通道发现的结果字节缩至原来的约 1/152，往返 p50 提升约 13.6 倍。WebSocket 测得的延迟未达 100 倍。实例列表仍返回 128 行，停用 Webhook 的状态值从 `disconnected` 修正为 `disabled`，因此列表每行少 4 字节。空配置多出的固定发现描述符让客户端也能找到服务。投递只有一组前后样本，启动每档只记录一次，数据用于对照，无法据此推断一般性的投递或启动提速。

At 128 instances the filtered result is about 152 times smaller and its p50 RTT about 13.6 times faster. Observed RTT stays below the 100× aspiration. The instance list still has 128 rows. Correcting disabled Webhook from `disconnected` to `disabled` removes four bytes per list row. An empty configuration now has a fixed discovery descriptor clients can find. Delivery has one paired run and startup one observation per configuration, so these controls do not establish general delivery or startup gains.

## 代码体积 / Source size

| 范围 / Scope | 基线 / Baseline | 改造后 / Final | 变化 / Change |
|---|---:|---:|---:|
| `src/gateway/channel_registry/capability.rs` | 563 | 61 | −502 lines (−89.2%) |
| 本轮涉及的 9 个 Rust 文件 / All 9 modified Rust files | 28,053 | 27,597 | −456 lines (−1.63%) |

Rust 差量为新增 318 行、删除 774 行，包含这些文件内的单测。通道发现文件超过减半目标，所修改 Rust 文件的合计未达到减半。QA 三个原有 Python 文件净增 71 行，另增 147 行通用基准脚本，分开统计。行数包含空白和注释，使用 `git diff --numstat 2dc11e414f -- src qa` 和基线、当前文件总行数复核。

The Rust diff adds 318 lines and removes 774, including in-file tests. The discovery file exceeds the 50% reduction aspiration. The nine modified Rust files together are below that threshold. QA adds a net 71 lines to three existing files and 147 lines in the reusable benchmark. Counts include blank lines and comments and can be reproduced with the indicated Git diff and full file line counts.

## 功能证据 / Behavioral evidence

最终检出的受影响 Rust 套件共通过 220 项去重测试。两项新契约测试也单独通过。现有 Memory 所有权测试保持其默认跳过状态。 / The affected Rust suites passed 220 distinct tests on the final checkout. The two new contract tests also passed in a focused run. The existing Memory ownership test retained its default ignored status.

| Rust 范围 / Suite | 通过 / Passed | 默认跳过 / Default ignored |
|---|---:|---:|
| `gateway::channel_registry` | 117 | 5 |
| `gateway::handlers::capabilities` | 4 | 0 |
| `capability::projection_host` | 48 | 0 |
| `capability::provider_registry` | 1 | 0 |
| `capability::zahir_facade` | 45 | 1 |
| 私有飞书安装，单独运行 / Private Feishu install, explicit ignored run | 5 | — |

私有安装通过 `ALEPH_FEISHU_7A_SERVER` 指向本轮实际 companion，以 `cargo test --locked --lib gateway::channel_registry -- --ignored --test-threads=1` 测试。五项用例覆盖预备子进程回收、停用再启用时旧代次失效、被替换实例无法发布 Ready、失败候选回退与策略降级。 / The disposable fixture uses the actual companion via `ALEPH_FEISHU_7A_SERVER` and runs `cargo test --locked --lib gateway::channel_registry -- --ignored --test-threads=1`. It covers prepared-child cleanup, disable/enable generation fencing, superseded Ready publication, verified fallback, and policy downgrade.

| 验证 / Check | 证据 / Evidence |
|---|---|
| Core 所有权 / Core ownership | `mounted_channel_service_resolves_until_host_close` covers empty mount, duplicate mount, scope filters, concurrent cold registration, close, and stale lease rejection across remount. / 覆盖零实例装配、重复装配、范围过滤、并发冷注册、关闭及重挂载后的旧租约失效。 |
| 操作清单 / Operation contract | `mounted_channel_discovery_only_advertises_registered_rpc_methods` checks schema v1, the production method census, and single-row discovery. / 检查版本 1、生产方法目录和单行发现。 |
| 冷声明 / Cold declarations | `cold_declarations.py` exercises cold boot, cold create/list/delete, enabled/default controls, explicit-disabled rejection, malformed policy rejection, and first ingress after enablement. / 验证冷启动、冷创建与删除、启用和默认对照、停用门禁、坏策略拒绝及启用后的首条入站。 |
| Generic Webhook | `webhook_provider_lifecycle.py --stage provider` and `--replacement` exercise the real companion, signed inbound, delivery, member access, unknown callback settlement, generation replacement and one failed activation. The `--disabled` run stores a new secret, enables the instance, and verifies the resulting callback. / 真实 companion 覆盖验签、投递、普通成员权限、不确定投递、代次替换及一次激活失败。停用场景写入新凭据后启用并核对回调。 |
| Feishu / 飞书 | Real packaged companion with local platform fixtures. `--round-trip` produced three visible writes. `--cutover` checked an open card across process rotation and counted one successor card create and one settlement. `--restart-outbox` checked zero writes before proof, exactly one replay after proof, and no pending jobs. `--media` checked indeterminate upload and clean staging, alongside successful media paths. / 按安装结构启动真实 companion 和本地平台桩，覆盖双向消息、开放卡片换代、证明后唯一重放和媒体暂存清理。 |
| 真实网关 / Gateway QA | `qa/channels/run.sh reach`, `errors`, and `approval` exercise signed ingress, token use, real Feishu send, terminal errors and throttling, and approval retained after 150 seconds then resolved by a channel reply. / 验证签名入站、令牌使用、飞书发信、终止错误、限流与等待 150 秒后通过通道回复审批。 |

平台 QA 使用本地可控端点、私有安装目录和实际 companion 进程。如安装位置不满足 Core 信任检查，使用 QA 安装夹具。测试数据反映单机开发构建与本地链路。

Platform QA uses local controlled endpoints, private installation roots, and real companion processes. Use the QA staging fixture when the checkout does not satisfy Core installation trust. Measurements characterize this machine's development build and local transport.

默认测试线程栈下，ProjectionHost 的 `revoked_lease_fails_closed_on_late_completion` 在 macOS 测试进程中栈溢出。单测复用 QA 可配置线程栈的做法，以 `RUST_MIN_STACK=16777216` 重跑受影响的 Rust 套件。 / With the default test-thread stack, ProjectionHost's `revoked_lease_fails_closed_on_late_completion` overflowed on this macOS host. The affected Rust suites were rerun with `RUST_MIN_STACK=16777216`, using the same environment mechanism as the Gateway QA.

本轮已刷新和查询 `src/gateway`、dsh-im、Pi `packages/durable`、DeepSeek Harness `packages/lsp/tool-lsp`、Cordis `packages/core` 的 Graphify 图谱，以源码复查关键调用点。全仓额外扫描在相关范围复核完成后停止。两项参考架构子代理审查遇到模型服务额度限制，参考实现的源代码核对与最终差量审查由主会话完成。 / Refreshed and queried the Graphify graphs for `src/gateway`, dsh-im, Pi `packages/durable`, DeepSeek Harness `packages/lsp/tool-lsp`, and Cordis `packages/core`, then cross-checked key paths against the source. The optional whole-repository scan stopped after the relevant scopes were verified. Both reference architecture reviewers hit the model provider quota. The main session performed source verification and final diff review.

## 文档与代码校对 / Documentation reconciliation

| 改造前 / Previous description | 当前实现与修订 / Current behavior and correction |
|---|---|
| `FEATURE_LOCATOR.md` said disabled declarations were skipped before secret hydration. / 原文写停用声明会跳过凭据读取。 | Baseline had one credential resolution each for disabled Feishu and Generic Webhook. Boot now gates hydration on enablement, and QA tests zero resolutions with an enabled control. / 基线的停用飞书与 Webhook 各解析一次。接线修复并用启用实例作对照。 |
| `GATEWAY.md` described `channel.start` for a config-only ID without the enablement gate. / 仅配置 ID 的启动文档遗漏启用条件。 | Core denies a disabled instance. `capabilities.settings.set` handles enablement, and the exact `config.patch` form handles instance fields other than `enabled`. The cold QA uses these current entry points. / Core 拒绝启动停用实例。启用通过设置接口，实例配置补丁不接受 `enabled`。 |
| `ARCHITECTURE.md` retained an older Tool/Memory limit for `ProjectionHost`. / 架构文档沿用仅 Tool/Memory 的历史范围。 | Gateway boot already mounted a Channel source. The replacement owns the singleton binding through the same host lifecycle. / 启动路径原先已经挂载 Channel source，本轮由同一宿主管理统一资源的绑定。 |

The public migration is documented in [Gateway](../../reference/GATEWAY.md#channel-capability--频道-capability), [Capability Settings](../../reference/CAPABILITY_SETTINGS.md), [Feature Locator](../../reference/FEATURE_LOCATOR.md), and [Architecture](../../reference/ARCHITECTURE.md). / 公开迁移与现行用法见以上四份双语参考文档。
