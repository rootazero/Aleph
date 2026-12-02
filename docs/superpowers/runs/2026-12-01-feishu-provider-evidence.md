# Feishu Channel Capability production evidence / 飞书 Channel Capability 生产证据

## Scope / 范围

This run compares the locked release baseline `1fd8246a1290d23e066c9bd9600e2f3a7788a2c3` and the Feishu companion cutover beginning at `816a98f57b7337d3396b3a6502cf23f0fd3c64bc`. macOS arm64 runs use the real NSH-packaged Gateway and verified companion. Lark and the model provider are loopback protocol fixtures with synthetic credentials. They make write counts, rate limits, and transport failures observable. [Design](../specs/2026-12-01-feishu-capability-provider-design.md) · [Plan](../plans/2026-12-01-feishu-capability-provider.md)

本次对照锁定依赖的发行基线 `1fd8246a1290d23e066c9bd9600e2f3a7788a2c3` 与从 `816a98f57b7337d3396b3a6502cf23f0fd3c64bc` 开始的飞书 Provider 切换。macOS arm64 使用 NSH 整包中的 Gateway 和经校验的子进程。飞书平台与模型端均为本地协议夹具，使用合成凭据，记录实际写入次数、限流及传输失败。 [设计](../specs/2026-12-01-feishu-capability-provider-design.md) · [计划](../plans/2026-12-01-feishu-capability-provider.md)

## Production paths and removals / 生产路径与退役代码

- The Gateway registers disabled or active Feishu instances through the same Bound Channel contract. Core admits ingress and owns reply provenance, the outbox, and saved intent. The companion owns the two ingress transports, REST effects, and CardKit settlement. [Gateway adapter](../../../src/gateway/interfaces/feishu/bound.rs) · [Ingress](../../../src/gateway/channel_registry/binding/ingress.rs) · [IPC](../../../crates/aleph-feishu-provider-ipc/src/lib.rs) · [CardKit](../../../crates/aleph-feishu-provider/src/card_stream.rs)
- 删除 Core 旧 Feishu 工厂路径、`api_handle` 全局缓存、进程内 WebSocket/Webhook runtime、旧发件与卡片流适配器，以及随之失去调用方的入口。Core 保留配置、授权投影和监督适配。Provider 复用平台消息解析并承担实际 I/O。 [Core module](../../../src/gateway/interfaces/feishu/mod.rs) · [Provider](../../../crates/aleph-feishu-provider/src/main.rs)
- The final runtime smoke in the release workflow runs the installed Gateway and starts and stops the verified provider. Standalone manifests carry distinct target and protocol metadata for Feishu. [Release workflow](../../../.github/workflows/aleph-app-release.yml) · [Packaging](../../../scripts/nsh_package.sh) · [Release guide](../../reference/RELEASE.md)
- 发版工作流以已安装 Gateway 验证 Provider 可启动和回收。独立安装清单包含飞书的目标平台、协议版本和二进制摘要。 [Shell 安装器](../../../scripts/install.sh) · [PowerShell 安装器](../../../scripts/install.ps1)

## Reproduction / 复验方式

```sh
cargo build --locked --release -p alephcore -p aleph-feishu-provider \
  --bin aleph-server --bin aleph-feishu-provider
cargo tree --locked -p alephcore -e normal
cargo test --locked -p alephcore --bins --test feishu_fixture_test
for suite in gateway::channel_registry gateway::inbound_router gateway::delivery_queue; do
  cargo test --locked -p alephcore --lib "$suite" || exit
done
cargo test --locked -p aleph-feishu-provider -p aleph-feishu-provider-ipc
ALEPH_FEISHU_PROVIDER_TEST_BIN="$SIGNED_FEISHU_PROVIDER_BIN" \
  cargo test --locked -p aleph-feishu-provider --test process -- --test-threads=1
ALEPH_FEISHU_7A_SERVER="$ALEPH_SERVER_BIN" \
  cargo test --locked -p alephcore --lib feishu_ -- --ignored --test-threads=1
python3 -m unittest discover -s scripts/tests -p test_nsh_package.py
python3 qa/channels/feishu_provider_lifecycle.py --server "$ALEPH_SERVER_BIN" --stage provider --round-trip
python3 qa/channels/feishu_provider_lifecycle.py --server "$ALEPH_SERVER_BIN" --stage provider --cutover
python3 qa/channels/feishu_provider_lifecycle.py --server "$ALEPH_SERVER_BIN" --stage provider --restart-outbox
python3 qa/channels/feishu_provider_lifecycle.py --server "$ALEPH_SERVER_BIN" --stage provider --media
ALEPH_SERVER_BIN="$ALEPH_SERVER_BIN" bash qa/channels/run.sh all
python3 qa/channels/measure_feishu_provider.py "$BASELINE_SERVER_BIN" "$ALEPH_SERVER_BIN" --iterations 3
```

Both packaged test drivers use a shared signed and encrypted callback fixture and verify replies at the mock platform. The lifecycle driver observes child PID and listener reclamation, request streams, and outbox rows. Use a verified installation in a location accepted by the platform's artifact trust checks. [Lifecycle driver](../../../qa/channels/feishu_provider_lifecycle.py) · [Channel driver](../../../qa/channels/run.sh)

两个整包驱动复用同一签名和加密夹具，从平台桩观察回复。生命周期驱动还核对 PID、监听回收、请求序列和持久队列。测试从符合制品信任校验的安装位置运行。 [签名夹具](../../../qa/channels/feishu_fixture.py)

The footprint driver alternates the signed baseline and candidate in three iterations. Each iteration starts disabled and enabled configurations with a fresh home and then reuses that home, for 24 startups in total. It retains the host OS cache, samples Core and child RSS together in KiB, and reports elapsed milliseconds from launch to Gateway connection and signed listener readiness. Each run checks that the listener and recorded processes are reclaimed at shutdown. [Measurement driver](../../../qa/channels/measure_feishu_provider.py)

测量脚本交替运行签名基线和候选包，共三轮。每轮分别对启用、停用配置先用全新数据目录启动，再复用该目录启动，总计 24 次。保留操作系统缓存，同一时点以 KiB 采样 Core 与子进程 RSS，并以毫秒记录启动至 Gateway 连接和签名监听就绪的耗时。每次退出均检查监听关闭和已记录进程回收。

## Evidence by checkpoint / 阶段证据

| Checkpoint / 阶段 | Witness / 见证 | Observed result / 观察结果 |
| --- | --- | --- |
| Signed baseline / 签名基线 | macOS arm64 package, signed callback drivers | Ordinary replies, CardKit, throttle retry, definitive rejection, and approval after the old 120-second deadline / 普通回复、卡片、限流重试、确定拒绝、超过旧 120 秒期限后仍可批准 |
| `816a98f57` cutover / 切换 | Signed macOS package built before authorization follow-up / 授权复核前的 macOS 包 | Webhook duplicate produced one reply. Binary WebSocket returned an ACK and reply. Durable confirmed-unsent delivery waited for exact successor route proof. Unknown outcomes and unproved legacy rows stayed in dead letters / Webhook 重复请求只回复一次，二进制 WebSocket 返回回执与回复，确认未发的持久记录等待新代精确路由证明，结果不明及旧无证明记录保留在死信 |
| `11bca06cf` admission / 撤权准入 | Locked Core test suites / 锁定依赖 Core 测试 | 266 passing cases. Committed pairing withdrawal blocked new direct sends, replay claims, and buffered dispatch / 266 例通过，撤权提交后阻止新直发、重试领取和缓冲派发 |

The cutover checkpoint also verified opaque staged Canvas attachments, one upload across a confirmed throttle, zero image message writes after an indeterminate upload, and separate text/cleanup outcomes for cards. It observed 38 platform calls, 20 IM/CardKit calls, and nine accepted message writes in the aggregate fixture. Subsequent changes require a new signed artifact before those counts can be attributed to it.

切换检查点还验证了 Canvas 附件隔离暂存、确定限流重试时只上传一次、上传结果不明后不发图片消息，以及卡片正文与清理结果分别记录。整组夹具观察到 38 次平台请求、20 次 IM/CardKit 请求和 9 次消息写入成功。

## Verified macOS candidate / 已验证 macOS 候选包

The locked NSH release build passed `codesign --verify --deep --strict`. The release tests drove the signed Gateway and its verified companion on `Mac15,10` running macOS 27.2.1. The `26.9.1` candidate covers the production code committed in `2474b5bc8`. The final Rust changes after packaging were a Rustdoc correction and two test-only fixture initializers.

锁定依赖的 NSH 发版构建通过 `codesign --verify --deep --strict`。验收在 macOS 27.2.1 的 `Mac15,10` 上运行签名 Gateway 与经校验的独立 Provider。`26.9.1` 候选包对应 `2474b5bc8` 的生产代码。打包后的 Rust 改动是 Rustdoc 修正和两处仅用于测试的夹具初始化。

| Case / 场景 | Observed outcome / 观察结果 |
| --- | --- |
| Signed Webhook and binary WebSocket / 签名 Webhook 与二进制 WebSocket | Three accepted writes in the separate round-trip scenarios. Duplicate ingress receives one reply, WebSocket receives the platform ACK, and CardKit lands as an interactive message. / 独立回环共三次成功写入。重复入站只回复一次、WebSocket 返回平台 ACK，CardKit 投递为交互消息。 |
| Live cutover / 在线切换 | 46 platform requests, 20 IM or CardKit requests, nine accepted writes. The run includes same-reference credential rotation, manifest refusal with a compatible incumbent, obsolete receipt and card fencing, and listener and PID cleanup. / 46 次平台请求、20 次 IM 或 CardKit 请求、9 次成功写入。覆盖原密钥引用内轮换、兼容旧实例下拒绝失效清单、旧回执与卡片准入栅栏，以及监听和 PID 回收。 |
| Restart and outbox / 重启与发件箱 | Zero writes before current route proof, one replay afterward, and zero rows left pending. / 重新证明当前路由前零写入，其后重放一次，待发队列归零。 |
| Canvas media / Canvas 附件 | 36 platform requests and 16 IM or CardKit requests across ordinary, throttled and uncertain delivery cases, with ten accepted writes. Request-scoped staging is reclaimed. / 普通、限流和结果不明等场景共 36 次平台请求、16 次 IM 或 CardKit 请求和 10 次成功写入。请求级暂存已回收。 |
| Wrong digest / 错误摘要 | Zero platform requests, zero IM or CardKit requests, zero writes. / 平台请求、IM 或 CardKit 请求及写入均为零。 |
| Full channel regression / 全渠道回归 | Lark's HTTP 400 throttling code resulted in two rejected attempts and one accepted reply. Plain HTTP 400 and non-JSON HTTP 403 each produced one attempt. The approval remained pending past 150 seconds and completed via the channel command. / 飞书 HTTP 400 限流码造成两次拒绝和一次发送成功。普通 HTTP 400 和非 JSON HTTP 403 各只尝试一次。审批等待超过 150 秒，随后经通道命令完成。 |
| Exact signed fixtures / 签名制品夹具 | Six trusted Core lifecycle cases passed. The first parallel companion run failed one of 18 cases during activation. The same signed binary passed all 18 in a serial rerun. / 6 项可信 Core 生命周期测试通过。子进程首次并行运行在激活阶段有 1 项失败，使用同一签名二进制串行复跑，18 项全部通过。 |

| Signed artifact / 签名制品 | Bytes / 字节 | SHA-256 |
| --- | ---: | --- |
| Baseline archive / 基线整包 | 96,858,019 | `5a41964897a2f7793b8e6a58a248d005ad446607650ef37be38dbd51ccd6ebb4` |
| Baseline Core / 基线 Core | 191,821,888 | `edaf93cd64c53d088de4d8d72bb2e451896dc8c9a32ea7ee93458e1479c7a80f` |
| Candidate archive / 候选整包 | 100,319,700 | `feb50dbf0ece8a19edb535b06856f03d258aa3ace637cc9cd529571dbe0a1a57` |
| Candidate Core / 候选 Core | 194,292,752 | `ae3bed2c43409297ca97fbedd56e0e416ead6aac99fd0a5cdc70965254cc06d6` |
| Candidate Feishu companion / 候选飞书子进程 | 6,019,104 | `a98639a8a3a1268bb0462c1e995b60809a905e25d35acab9bd50857e31952a0a` |

The locked Core suites passed 121 Channel Registry, 97 Inbound Router, 52 Delivery Queue, and 79 Reply Emitter cases. These filtered runs overlap. The server binaries passed 168 tests and the Feishu configuration fixture passed one. The companion and IPC suites passed 56 tests. The package layout suite passed 11 cases and skipped one.

锁定依赖的 Core 测试中，Channel Registry 121 项、Inbound Router 97 项、Delivery Queue 52 项、Reply Emitter 79 项通过，筛选结果存在重叠。服务端二进制通过 168 项，飞书配置通过 1 项，子进程与 IPC 通过 56 项，打包布局通过 11 项并跳过 1 项。

## Paired footprint / 配对资源测量

Medians from 24 startups. Each arrow goes from baseline to candidate. The simultaneous RSS column takes the median of the paired process sum for each run. / 24 次启动的中位数。箭头从基线指向候选包。同一时刻的进程 RSS 在每次测量中先求和，再取中位数。

| Configuration / 配置 | Core RSS (KiB) | Companion RSS (KiB) | Simultaneous RSS / 同时 RSS (KiB) | Gateway (ms) | Signed listener / 签名监听 (ms) |
| --- | ---: | ---: | ---: | ---: | ---: |
| Disabled, fresh home / 停用、全新目录 | 89,216 → 90,144 | 0 → 0 | 89,216 → 90,144 | 160 → 160 | — |
| Disabled, reused home / 停用、复用目录 | 86,672 → 87,712 | 0 → 0 | 86,672 → 87,712 | 108 → 109 | — |
| Enabled, fresh home / 启用、全新目录 | 91,328 → 91,728 | 0 → 9,344 | 91,328 → 101,040 | 160 → 160 | 131 → 191 |
| Enabled, reused home / 启用、复用目录 | 89,040 → 89,504 | 0 → 9,328 | 89,040 → 98,832 | 108 → 111 | 131 → 131 |

The disabled candidate launched no Feishu companion and opened no Feishu callback listener. All recorded processes and listeners were reclaimed. The locked Core normal dependency tree includes `aleph-feishu-provider-ipc` as its only Feishu crate. / 停用候选包时飞书子进程和回调监听均为零，退出后已记录的进程和监听全部回收。锁定的 Core 正常依赖树只包含 `aleph-feishu-provider-ipc` 这一个飞书 crate。

<details>
<summary>Individual samples / 逐次样本</summary>

Each cell is `Core RSS / companion RSS / simultaneous RSS / Gateway / signed listener`, in KiB and ms. / 每个样本依次为 `Core RSS / 子进程 RSS / 同时 RSS / Gateway / 签名监听`，单位为 KiB 和 ms。

| Run / 配置与制品 | 1 | 2 | 3 |
| --- | --- | --- | --- |
| Disabled fresh baseline / 停用全新基线 | 89872/0/89872/338/— | 89216/0/89216/159/— | 89184/0/89184/160/— |
| Disabled fresh candidate / 停用全新候选 | 89552/0/89552/159/— | 90144/0/90144/160/— | 90592/0/90592/160/— |
| Disabled reused baseline / 停用复用基线 | 86720/0/86720/108/— | 85712/0/85712/107/— | 86672/0/86672/109/— |
| Disabled reused candidate / 停用复用候选 | 87792/0/87792/109/— | 87664/0/87664/108/— | 87712/0/87712/109/— |
| Enabled fresh baseline / 启用全新基线 | 90864/0/90864/162/140 | 91328/0/91328/160/130 | 91600/0/91600/159/131 |
| Enabled fresh candidate / 启用全新候选 | 91984/9344/101328/159/191 | 91728/9312/101040/164/189 | 91680/9360/101040/160/191 |
| Enabled reused baseline / 启用复用基线 | 88832/0/88832/162/145 | 89120/0/89120/108/131 | 89040/0/89040/107/131 |
| Enabled reused candidate / 启用复用候选 | 89504/9328/98832/111/131 | 89440/9328/98768/110/130 | 89520/9328/98848/159/131 |

</details>

## Platform coverage / 平台覆盖

| Target / 目标 | Evidence / 证据 |
| --- | --- |
| macOS arm64 | Local NSH package, strict recursive signature verification, real Gateway and companion processes, and loopback Lark and model endpoints. The build uses local ad hoc signatures. / 本机 NSH 整包、严格递归验签、实际 Gateway 和子进程、本地飞书与模型夹具。制品使用本地 ad hoc 签名。 |
| Windows x64 | Companion and IPC test targets cross-checked from macOS. Native installed execution is covered by `aleph-app-release.yml` on a Windows runner. / 在 macOS 上交叉检查子进程及 IPC 的测试目标。Windows 原生整包运行由对应发版工作流运行器验证。 |
| Linux x64 | IPC test targets cross-checked. Building the companion on the macOS host requires target OpenSSL for `openssl-sys`. Native installed execution has a Linux release-workflow gate. / IPC 测试目标已交叉检查。macOS 主机交叉构建子进程需要 `openssl-sys` 的目标 OpenSSL。Linux 发版工作流设有原生安装冒烟门禁。 |

The Windows and Linux release workflows and a real Lark tenant remain external verification requirements for this run. Tenant validation requires authorized credentials. [Native release workflow](../../../.github/workflows/aleph-app-release.yml)

本次仍待 Windows、Linux 发版运行器与真实飞书租户的验证结果。租户验证需要已授权的配置与凭据。 [原生发版工作流](../../../.github/workflows/aleph-app-release.yml)
