# Generic Webhook Provider 验证记录 / Generic Webhook Provider verification

设计将 Generic Webhook 先接入生产 Bound Channel，再将 JSON 解析与签名回调移到按实例拥有的进程。Core 保留公共路由、HMAC 验证、发送者策略、Capability 描述与生命周期授权。 / The production Bound Channel cut preceded the per-instance process cut. Core retains public routing, inbound HMAC verification, sender policy, capability discovery, and lifecycle authorization. [Design](../specs/2026-11-30-generic-webhook-provider-lifecycle-design.md) · [Implementation plan](../plans/2026-11-30-generic-webhook-provider-implementation.md)

## 实机结果 / Runtime results

- Bound 阶段使用真实 `aleph-server` 和 loopback HTTP、WebSocket、模型及签名回调。验证冷态和运行态发现、成员权限、入口签名和发送者允许列表、配对、去重、普通回复、管理员发送、Cron 主动投递、路径冲突、停止、删除及正常退出。 / The Bound executable passed discovery, authorization, signed ingress, allowlisting and pairing, deduplication, agent reply, admin send, proactive Cron delivery, route collision, stop, delete, and graceful exit. [Runtime probe](../../../qa/channels/webhook_provider_lifecycle.py)
- 隔离阶段验证了禁用时 Webhook PID 为零、启用两个实例时各有一个 Provider、停止或正常退出后 PID 回收。回调服务已收到签名请求后终止精确子进程，确认 Gateway 返回 `delivery_outcome = "indeterminate"`、只观察到一次回调且旧入口卸载。 / The isolated executable left zero Webhook PIDs when disabled and one worker per active instance. Stop and graceful exit reaped the workers. A child killed after the callback fixture received the signed request produced an indeterminate outcome, one observed callback, and route removal. [Runtime probe](../../../qa/channels/webhook_provider_lifecycle.py)
- 换版验证同一制品保留 PID、摘要或协议错误时旧实例继续服务、成功切换前旧 PID 已退出、旧代在途结果不可发布、手动停止的实例保持停止。POSIX 启动失败夹具验证回退使用新 PID，并用当前配置的新密钥签名。 / The replacement probe verified stable PID for the same artifact, incumbent delivery after digest or protocol rejection, old PID reclamation and stale-result rejection, preservation of a manual stop, and fallback with a fresh PID signing with the current rotated secret. [Runtime probe](../../../qa/channels/webhook_provider_lifecycle.py)

- 关停回归先复现 Ready Webhook 在 Core 关闭准入后仍能接收新工作，再确认已注册实例的签名入口和发送同时被拒绝。发布工作流验证了三个矩阵目标都为换版探针提供制品三元组。 / The shutdown regression reproduced a Ready Webhook accepting new work after Core closed admission, then confirmed rejection of both signed ingress and new sends. The release workflow check verified the artifact triple is in scope for the replacement probe on all three matrix targets. [Shutdown regression](../../../src/gateway/channel_registry/resource_matrix.rs) · [Release workflow](../../../.github/workflows/aleph-app-release.yml)

## 发布构建资源 / Release-build footprint

macOS arm64，同一主机、同一 Cargo release profile、同一隔离配置与 loopback 夹具，交错运行每种组合三次。启用模式配置两个实例，停用模式保留对应声明。Ready 仅读取本地 Gateway 握手时间。Core RSS 与 Webhook RSS 分别在 Ready 时采样，RSS 合计可能重复计入共享页。 / Three interleaved samples per case on the same macOS arm64 host, with the same Cargo release profile and isolated loopback fixture. Enabled cases configure two Webhooks. Disabled cases retain the declarations. Readiness is time to the local Gateway handshake. RSS is sampled at readiness, and a sum of RSS can count shared pages twice.

| 构建 / Build | 模式 / Mode | Ready 中位数（范围）/ median (range), ms | Core RSS 中位数 / median, KiB | Webhook RSS 合计中位数 / combined median, KiB | Core 直接子进程 / direct children |
|---|---|---:|---:|---:|---:|
| 原版 / Baseline `ec32aeb0c` | 启用 / Enabled | 298 (277–453) | 89,232 | 0 | 1 |
| 原版 / Baseline `ec32aeb0c` | 停用 / Disabled | 230 (223–286) | 88,928 | 0 | 1 |
| Bound `3ed5afd0d` | 启用 / Enabled | 333 (279–449) | 89,856 | 0 | 1 |
| Bound `3ed5afd0d` | 停用 / Disabled | 219 (169–233) | 90,032 | 0 | 1 |
| 隔离 / Isolated | 启用 / Enabled | 273 (222–343) | 90,448 | 17,856 | 3 |
| 隔离 / Isolated | 停用 / Disabled | 294 (222–356) | 88,736 | 0 | 1 |

全部 18 次启动均经 Gateway RPC 正常退出。数据证明停用可回收 Webhook 子进程。启用时两个 Provider 合计 RSS 中位数约 17.4 MiB。本批样本无法证明 Core RSS 或 Ready 时间有稳定改善。 / All 18 runs exited via the Gateway shutdown RPC. Disabling Webhook reclaims its processes. With two enabled Webhooks their combined median RSS was about 17.4 MiB. This sample does not establish a steady improvement in Core RSS or readiness time.

## 发版门禁 / Release gates

macOS arm64 的本地验证使用 NSH 0.7.2、原生 Swift Bridge 和 release Server/Provider 构建，采用本地临时签名。归档解包后，`codesign --verify --deep --strict` 通过，归档中的 Server 及两个 Provider 与发版校验文件匹配。解包出的 Server 通过 Webhook 启用、停用和换版测试，也通过原生 Terminal 生命周期测试。 / The local macOS arm64 build used NSH 0.7.2, the native Swift Bridge, and release Server/Provider binaries with local ad hoc signing. The extracted app passed strict recursive code-signature verification. The release asset checks matched the server and both providers. The extracted server passed enabled, disabled, and replacement Webhook probes and the native Terminal lifecycle probe. [Package assembly](../../../scripts/nsh_package.sh) · [Archive verification](../../../qa/terminal/release_install.py) · [Terminal probe](../../../qa/terminal/provider_lifecycle.py)

独立执行原有 `mounted_facade_admits_and_invokes_only_current_special_capture` 时，Bound 阶段与最终测试二进制均出现 `terminal execution journal failed`。原生 Terminal 生命周期探针另行通过。 / Running the existing `mounted_facade_admits_and_invokes_only_current_special_capture` test in isolation produced `terminal execution journal failed` on both the Bound-stage and final test binaries. The native Terminal lifecycle probe passed separately. [Special capability test](../../../src/capability/special_tests.rs)

Linux x64 和 Windows x64 的原生发版矩阵，以及正式证书签名、公证和在线分发仍待发版环境提供运行证据。 / Native Linux x64 and Windows x64 release matrix execution, production certificate signing, notarization, and online distribution remain release-environment gates. [Release workflow](../../../.github/workflows/aleph-app-release.yml)
