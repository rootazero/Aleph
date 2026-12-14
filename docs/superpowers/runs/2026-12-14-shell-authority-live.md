# Shell 执行权限与本机登记续办 / Shell authority and enrollment follow-up

2026-12-14 · `91e22d2a7b71d6b3c5fcac8ca82524fe8c48fe45` → `codex/shell-authority-live` · [交接 / Handoff](../plans/2026-12-13-shell-authorization-handoff.md) · [本机操作员设计 / Operator design](../specs/2026-12-13-shell-local-operator-design.md) · [原生授权设计 / Native authorization](../specs/2026-12-12-shell-native-auth-design.md)

**发布判断 / Release decision**

现有配对个人 Panel 保留固定 Git 和 Linux jq 输入。新代码增加失效检查。没有开放社交通道交互、任意标准输入、PTY、Windows 固定 Git、原生提权或自动登录。三平台的安装、密钥和网页登录均缺官方安装与已接通的执行器，九个组合全部保持隐藏。没有在测试机安装软件、登记真实操作员或提交在线授权。

Only the existing eligible paired personal Panel retains fixed Git and Linux jq input. New checks reject stale work. Interactive social channels, arbitrary stdin, PTYs, Windows fixed Git, privilege elevation and automatic login remain unavailable. None of the nine native platform and purpose combinations has a signed end-to-end run. No real operator enrollment, package installation or online authorization was performed.

## 实际执行边界 / Where checks run

| 路径 / Path | 保证 / Checked boundary | 尚缺 / Remaining work |
|---|---|---|
| #26 配对交互 / Paired dialogue | `f6048c879c`、`ff6ed4014d`、`7fc3ab304a` 在发布、逐次写入和首次 EOF 复验。Git 等待后重查首问和回复，jq 检查输入前缀与管道。 / Recheck before publishing approvals, writing a frame or sending first EOF. Recheck Git after the wait and pin the jq input prefix. | 只有经核验的个人 Panel 可以发起，保留原先的拒绝。 / Original Panel restrictions remain. |
| #26 普通通道 Bash / Ordinary channel Bash | `f5dd00e8c9`、`d7a2e04691`、`947c98f259` 绑定真实入站回执、同名通道实例、策略、成员、Agent、会话元数据。Unix 在容量等待后持锁直接写入 Provider，见 `e9329340d0` 和 `432a01f430`。 / Core retains ingress, instance, policy, account, Agent and session identity. Guarded Unix launch writes directly after waiting for capacity. | 传输提交与 Provider 子进程创建存在时间差。Windows 的普通启动仍排队。外部审批通知、异步送达与真实进程创建尚缺全程竞态证明。 / Provider spawn follows transport submission. Windows still queues ordinary launches. Deferred approval notifications, final delivery and spawn lack complete race evidence. |
| 后台完成 / Background completion | `38ce9bea2d`、`d63026c500` 在广播、重试和进入运行态复验。缺明确来源的旧日记记录不跨重启补发。 / Recheck before broadcast, retries and transition to running. Old journals with unknown provenance cannot restore delivery. | 有意牺牲重启后的自动通知，不能由同名会话认领。 / Losing the live source suppresses automatic delivery after restart. |
| #41A、#39 登记 / Enrollment | 安全库 v21 撤销已删除账户的绑定，v22 为角色或状态变化分配新修订。私有连接第 2 版校验两端、设备、管理员、代次、签名和 60 秒期限。 / The store retires bindings on user deletion and revises identity on role or status changes. Private v2 verifies both peers, device, admin, generation, signature and a 60 s deadline. | 缺官方启动器提供的同一连接、已验证发行归档和系统身份。 / The signed launcher must supply the same verified endpoints, release and OS identity. |
| #29 授权交接 / Handoff | `06854bf876` 响应后复验，放行后失联或撤销记为未知，禁止自动重放。Panel 只接受公开字段。 / Recheck returned consent. A lost or retired operation after release is unknown and cannot replay. Only public fields reach the Panel. | 仅测试宿主实现 `ShellAuthCapability`。 / Only a test host implements the capability. |
| #30 安装 / Installation | `abcbc77cbf` 固定来源、包、版本、摘要、依赖、脚本、目标和权限。获准后锁定并重验，独立读回库存。 / Bind the source, artifact, version, digest, dependencies, scripts, destination and privilege. Lock and revalidate after consent, then independently inspect inventory. | `signed_installer()` 返回不可用，仍需三种系统安装后端。 / All three OS backends remain absent. |
| #31 密钥和 GitHub / Key and GitHub | `75ebc23b5f` 限定用途、操作员、时效、github.com、账户、权限和安全存储证据。空 hosts、明文回退和过时回执均拒绝。 / Check purpose, operator, freshness, domain, account, scopes and protected storage. Reject empty hosts, plaintext fallback and stale evidence. | 仍需系统密钥服务、官方网页启动和授权后的独立在线读回。 / OS key-service calls, official browser launch and live service readback remain unwired. |

### 可信登记与恢复 / Trusted enrollment and recovery

[Core 接收端](../../../src/gateway/desktop_capability/shell_auth/enrollment/wire.rs)先在专用连接核对对端和 Computer Use 代次。授权设备必须绑定当前管理员。Core 排空普通桌面活动，再允许宿主访问机器密钥。登记可以创建密钥。查看、撤销只能使用原密钥。撤销指定非零绑定代次。只有先撤销才允许替换。提交回执丢失后要重新查看状态。签名与身份验证失败均不能降级为网页配对。宿主核验仍可能在数据库事务和代次守卫内等待平台服务，正式启用前要实测并收窄此窗口。

The [native menu](../../../desktop/nsh-shell/src/shell_operator.rs) keeps the original authenticated link and deadline through selection. Core checks the paired administrator and Computer Use generation, drains ordinary desktop activity and then allows key access. Inspection and revocation must reuse the key. Revocation targets a nonzero generation and precedes replacement. Inspect after a lost commit receipt. Failed trust checks cannot fall back to browser pairing. Platform revalidation may still block under the store transaction and generation guard. Measure and narrow that window before production enablement.

[平台身份 / Platform identity](2026-12-13-shell-live-peer-platform.md) · [Linux 活体镜像 / Running image](2026-12-13-shell-linux-broker-running-image.md) · [请求端 Panel / Request-side Panel](2026-12-13-shell-authority-live-panel.md) · [安装 / Install](2026-12-13-shell-native-install-readback.md) · [登录 / Login](2026-12-13-shell-native-login-readback.md)

### #41A 平台证据 / Platform evidence

| 平台 / Platform | 已实现 / Implemented | 实际验证 / Exercised | 未验证 / Open |
|---|---|---|---|
| macOS | 本机套接字、安装映像、系统会话与密钥接口 / Local socket, images, OS sessions and key API | 实际进程对端、断线、临时签名拒绝、AppKit 菜单夹具 / Kernel peer, disconnect, ad hoc refusal and menu fixture | 正式签署进程与受保护的密钥生成、轮换及撤销 / Signed peers and protected key lifecycle |
| Debian 13 | 本机套接字、logind、系统服务客户端 / Local socket, logind and broker client | pidfd、断线、服务运行映像及身份负对照 / pidfd, disconnect and broker process controls | 未提供受信服务和 TPM，未验证锁屏与密钥操作 / No trusted broker or TPM. Lock transitions and key operations remain open. |
| Windows x64 | 命名管道、发布者、交互账户及密钥接口 / Named pipe, publisher, interactive principal and key API | 原生 MSVC 测试包含管道传输。另以 GNU 交叉编译桌面测试和检查 NSH。 / MSVC suite with pipe tests, plus GNU cross-build and NSH check | 可信安装、实际桌面重认证、机器密钥及授权助手 / Trusted installation, desktop reauthentication, protected key and helper |

`28e0c9060d` 只按仓库 Rust 2021 版重排了五个文件的导入。81 个 Rust 文件通过格式检查，macOS Desktop 在重排后复跑。Windows 交叉检查仍报告未改动的 `desktop/shared/src/bridge/client.rs:925` 中 `owned` 未使用。

Commit `28e0c9060d` only sorts imports in five files. All 81 changed Rust files passed the edition 2021 format check. macOS Desktop was rerun afterwards. The Windows cross-check still warns about the unused variable in the unchanged bridge file above.

## #41B 正式签署矩阵 / Signed acceptance matrix

| 平台 / Platform | 安装 / Install | 密钥 / Key | GitHub | 真实前置条件 / Required evidence |
|---|---|---|---|---|
| macOS | 未验 / Open | 未验 / Open | 未验 / Open | 官方 Developer ID、受保护的应用与助手、Secure Enclave、本机未锁屏账户。当前安装为临时签名。 / Official Developer ID, protected app and helper, Secure Enclave and unlocked console. Current installation is ad hoc. |
| Debian 13 | 未验 / Open | 未验 / Open | 未验 / Open | 受信安装、系统服务、TPM、polkit 和唯一未锁定图形会话。当前只有 sshd 和 greeter。 / Trusted installation, broker, TPM, polkit and a unique unlocked graphical session. Only SSH and greeter observed. |
| Windows | 未验 / Open | 未验 / Open | 未验 / Open | 受信发布者、受保护安装与 CNG 密钥、双向验证管道、唯一活动交互会话及 UAC 助手。 / Trusted publisher and protected installation, CNG key, verified pipe, unique interactive session and UAC helper. |

每格都需在专用环境分别记录允许、拒绝、取消、撤销、超时、恢复、重复提交、断线、脱敏和独立结果读回。须使用对应操作系统的真实同意界面。需要批准的固定包和版本、测试密钥用途或指定 GitHub 测试账户与最小授权范围。恢复从新的权限检查开始。未知结果只读核验。当前探针只采集分项证据，无法发起正式授权。

Each cell needs allow, deny, cancel, revoke, timeout, recovery, duplicate, disconnect, redaction and independent readback evidence using real OS consent. Supply an approved immutable package, test key purpose or designated GitHub test account and minimal scopes. Revalidate on recovery. Reconcile unknown results read-only. Current probes collect partial evidence and cannot launch official authorization.

## 集成验收 / Integration evidence

表内数字依次为通过、失败、忽略。不同筛选集有重叠，不相加。 / Counts are passed, failed and ignored. Filter sets overlap and must not be summed.

| 平台和入口 / Platform and suite | 结果 / Result | 范围 / Scope |
|---|---:|---|
| macOS Core 全量 / Full library | 22,045 / 0 / 43 | `cad9f84ddd`，22,088 项，单线程、128 MiB 测试栈、1,517.01 秒，原 70 项回归均通过。 / Single thread and a 128 MiB stack, including all 70 named regressions. |
| macOS Core 定向 / Targeted | 517 / 0 / 0 | `cad9f84ddd`，含安全存储、原生交接和审批。 / Security store, native handoff and approval. |
| macOS 通道、作用域、工作区与审批 / Channels, scopes, workspace and approval | 750 / 0 / 6 | 同一构建。九项 `shell_channel` 单独通过。五项需飞书配套程序，一项需已安装的 Sandbox Provider。 / Same build. The nine shell_channel tests passed separately. Five need a Feishu companion and one needs an installed Sandbox Provider. |
| macOS 可选用例 / Opt-in tests | 11 / 0 / 0 | 飞书 6、Sandbox 4、Python Seatbelt 1，分组执行两轮。 / Two runs of six Feishu, four sandbox and one Python Seatbelt case. |
| macOS Desktop | 47 / 0 / 1 | 正式发行归档测试需提供发行目录，错误归档负对照按预期失败。 / The release case requires official artifacts. Invalid release input failed as expected. |
| macOS Provider + IPC | 172 / 0 / 0 | 授权分支复跑。独立 Windows 分支的 macOS 测试见下文。 / Authorization branch rerun. See the separate Windows branch below. |
| Debian 13 Core 定向 / Targeted | 528 / 0 / 0 | 含 Linux 专属 shell_effect、shell_policy。 / Includes Linux-only shell_effect and shell_policy. |
| Debian 13 通道与作用域 / Channels and scopes | 632 / 0 / 5 | 早于归档版本固定、通道测试扩展及审批缓存修正，范围小于最新 macOS 组。 / Narrower than the last macOS run, before version pinning, expanded channel coverage and grant cache checks. |
| Debian 13 配对 jq / Paired jq | 5 / 0 / 0 | 真实 Provider、systemd 委派子组，忽略项单独执行五次。 / Real Provider and delegated systemd subgroup, five runs of the opt-in case. |
| Debian 13 Desktop | 49 / 0 / 1 | 版本固定后，缺正式归档。 / After the version check, without an official release. |
| Windows x64 MSVC Desktop | 39 / 0 / 1 | 40 项命中，正式归档用例单独忽略。SSH Session 0，不证明桌面同意。 / 40 selected. Only the official archive case was ignored. Session 0 provides no interactive consent evidence. |
| Panel、Web Host、样式 / Panel, Web host, style | 730、54、4 | 全部通过。真实 Chrome 夹具覆盖 1024 × 844 和 390 × 844、键盘、状态播报及错误恢复。 / All passed. Chrome fixtures exercised both viewports, keyboard, live region and recovery. |
| macOS NSH Shell | 102 / 0 / 0 | TSX Panel 未嵌入 Core，另测 AppKit 菜单点击。无真实签署授权窗口。 / TSX Panel without embedded Core, plus an AppKit menu fixture. No signed consent UI. |
| macOS TUI | 643 / 0 / 2、8 / 0 / 0 | 库与二进制分别计数。会话计划检查也通过。 / Library and binary respectively. The session plan check also passed. |
| macOS Python QA、打包 / Sandbox QA, packaging | 71 / 0 / 2、23 / 0 / 2 | 独立测试集。Debian 原生探针子集 33 / 0 / 4。 / Separate suites. Debian native probe subset 33 / 0 / 4. |

macOS `cad9f84ddd` 测试二进制 SHA-256 为 `b423ad8e9fbc86c5c522e8357ee956f7c2c33cdff2106e1951ea13f29f2523fc`。Debian 的 Core 测试和 Provider 分别为 `355440581cb634c4ccc8e2f2e86d8308a131d0e2a5c6caee661a6dfbe9739350`、`f9594089bc11059686b78bb825e2d8b2136b22060b3333118d47d54fd5af8ace`。已取回 Debian 日志，确认交换文件、临时进程和任务目录已清除。macOS 测量部署目录也已清除。

The three SHA-256 values above identify the cad9f84ddd macOS test executable, Debian Core tests and Debian Provider respectively. Debian logs were retrieved. Temporary swap, processes and the remote working directory were removed. The macOS measurement deployments were removed as well.

Windows 原生测试产物 SHA-256 为 `fa4121b5ef0b00515937009885da453adefeceb3fc46fdb48a76bcca813ece7b`。设备目录删除前核对输入包摘要和运行进程，删除后确认目录不存在，剩余 4,840,394,752 字节。全套没有在 Windows 启动已签署 Core 与桌面宿主。原生测试覆盖命名管道传输，缺正式双向登记。macOS 独立暂存 Feishu v4 后用六项忽略用例复跑两次，均为 6/6。没有联系线上飞书账户。

The Windows executable hash identifies the MSVC Desktop test harness. The cleanup verified the input digest, zero active processes and removal of the task directory. The tests covered pipe transport without starting a signed Core and host pair. The six opt-in macOS Feishu tests passed twice against a separately staged v4 provider without a live social account.

### 真实 Gateway 与受控输入 / Live Gateway and controlled input

原始样本中的 `git-candidate25` 通过本机 Gateway 和已配对客户端读取 commit、tree、blob、tag 和缺失对象。旧问题、错误行、其他会话、未配对和无人值守请求都被拒绝。首次 EOF 消耗一次批准，重复关闭不再弹卡。断线后旧作业为 killed，重新连接和重启后旧输入与 EOF 失效。没有绑定的安装、解锁和 GitHub 登录都被拒绝。探针验证工具结果中没有测试标记，未验证真实授权窗口或生产凭据。

The `git-candidate25` sample used a live Gateway and paired client. It read four Git object types and a missing object, rejecting superseded prompts, malformed lines, other sessions, unpaired callers and unattended starts. First EOF consumed one approval. Repeated close needed no new prompt. Disconnect killed the old job. Reconnect and restart invalidated its input and EOF. All three unbound native actions were rejected. No canary appeared in tool results. This exercise did not involve production secrets or a real native authorization window.

### #43 独立分支 / Separate Windows investigation

`codex/shell-windows-receipt` 的 `50d533cd9f` 保留独立报告，该文件只在此分支存在。托管等待成功后先记录回收，再排空两个输出并逐个发送 EOF，最后发送一次 Finished。等待失败保留首个错误。macOS Provider 与 IPC 合计 177 通过，随后单独复跑进程套件 8 通过。Windows 原生 MSVC 的非提权 WinSta0 取消用例中，首个缺帧为 Hello。单次读取等待 10.0056426 秒，启动至超时 33.771022 秒，尚未发送 Configure。外层监视器返回 212。没有证据表明此轮已进入作业取消或证明了历史 Git 清理故障的根因。计划任务、临时目录和匹配进程均已清理。保留 AppContainer、生产超时和 Windows 固定 Git 拒绝。

On the separate branch, read `git show 50d533cd9f:docs/superpowers/runs/2026-12-13-shell-windows-receipt.md`. The supervisor records reaping after managed wait succeeds, drains both streams, sends one EOF per stream and emits Finished once. Wait failures retain their original cause. macOS passed 177 Provider and IPC tests and a later eight-test process run. The non-elevated native Windows cancellation case timed out waiting for Hello before Configure. The outer monitor returned 212. This did not exercise cancellation or establish the historical Git cleanup root cause. The scheduled task, directory and matching processes were removed. AppContainer, production deadlines and the Windows Git refusal remain intact.

### #26 审批缓存与 CI 验证 / Grant cache and CI verification

本轮 `cad9f84ddd` 在请求审批前、等待结束后和写入会话授权缓存时复验。回归测试在缓存写入被阻塞时撤销来源，确认没有写入授权，驱动调用次数为零。该提交晚于 Debian 和 release 性能对照。最后两项测试在 macOS 实测。Linux 复查时，另一项编译占用 13,591,768 KiB，可用内存仅 138 MiB，未再启动完整构建。

Commit `cad9f84ddd` checks authority before requesting approval, on return and while publishing a session grant. Retiring the source while the cache writer was blocked left no grant and zero driver calls. This change follows the Debian build and release measurements. The last two regressions ran on macOS. Another compiler on Debian used 13,591,768 KiB and only 138 MiB was available, so no further full build ran there.

CI 命令在本机读取 Debian Core 和 Desktop 日志，补入 macOS 新增用例的真实输出。14 项 Core 和 4 项 Desktop 精确名称全命中。依次分别删除与改成忽略，共 36 组对照均失败。未运行托管 CI。

The local CI check consumed Debian Core and Desktop results supplemented by macOS results for the two new cases. It found all 14 required Core and four Desktop passes. All 36 removal and ignore mutations failed. Hosted CI was not run.

## 复核、失败对照与限制 / Review, controls and limits

独立复核指出过期审批、Git 等待后结果发布、通道提交边界、后台恢复、Linux 服务进程身份和登记锁的风险。已把检查落到输入管道、Git 作业、账户修订、会话记录和提交点。下表列出实际观察到的差异。隔离测试使用真实模块和替代周边依赖。先前审阅后还有提交，补充审阅被平台拒绝，未取得最终独立通过意见。

Independent review covered stale approvals, Git publication, channel submission, background recovery, the Linux service process and enrollment locks. Tests now cover the input pipe, Git job, account revision, session record and commit boundary. Isolated tests exercise real modules with substitute dependencies. Changes followed earlier reviews. The platform declined the additional review request. No final independent approval is claimed.

| 失效点 / Invalidated source | 对照 / Control | 结果 / Observed outcome |
|---|---|---|
| jq 问题已失效 / Stale jq input | 在快照后写入、EOF 或退役 / Change prefix, EOF or retire after snapshot | 旧路径仍提示一次，新路径不发布。 / One stale prompt before, zero after. |
| Git 作业 / Git job | 等待期间移除作业或替换仓库 / Retire job or replace repository | 不继续发送或恢复旧问题。 / No send or restoration of the old question. |
| 账户及会话 / Account and session | 删除后重建或切换权限再恢复 / Recreate account or restore changed authority | 旧许可失效，标题修改不使会话失效。 / Old authority fails. Title edits preserve the session. |
| 登记 / Enrollment | 删除账户修订、代次或提交保护 / Remove account revision, generation or commit check | 对应回归失败。 / Corresponding tests fail. |
| 后台结果 / Background result | 移除提交保护并在运行态前撤销 / Remove protection and retire before running | 隔离测试从 23 项通过变为 22 项通过、1 项失败。 / Isolated pass count falls from 23 to 22 with one failure. |
| 审批返回 / Approval response | 移除等待后的检查 / Remove post-wait validation | 已撤销请求得到会话批准。恢复检查后返回不可用。 / A retired source gets session approval. Restoring validation returns unavailable. |

## 性能与失败样本 / Measurements and failed runs

同一台 Apple Silicon Mac，Cargo release，Rust 1.99.1，基线 `91e22d2a7b` 对候选 `c9836a3980`。同一份 Sandbox Provider，SHA-256 为 `a84fe03b2367e96fae4ca8b6b35c2e4c4823b557a713d4e53e53d50974891241`。每侧预热 5 次，交替测量 30 对。每格为 p50 / p95。取整只用于展示。两个 Gateway 二进制的摘要、执行顺序、两次输入对照及失败样本见 [原始测量 / Samples](2026-12-14-shell-authority-live/samples.jsonl)。组件测量候选为 `32ef8972f8`。未计人工等待。

Same Apple Silicon Mac, Cargo release, Rust 1.99.1, base `91e22d2a7b` and candidate `c9836a3980` with identical Sandbox Provider. Each side used five warmups followed by 30 alternating pairs. Values are p50 / p95, rounded only for display. Component timing used candidate `32ef8972f8`. Human wait time is excluded. Samples retain binary hashes and execution order.

| 指标 / Metric | 基线 / Base | 候选 / Candidate |
|---|---:|---:|
| 新 Gateway 进程就绪 / Fresh process ready, ms | 158.02 / 166.96 | 160.73 / 210.89 |
| 短作业启动确认 / Short job acknowledged, ms | 20.87 / 28.95 | 20.88 / 26.84 |
| 短作业首次输出 / Short first output, ms | 136.03 / 153.46 | 142.53 / 152.36 |
| 短作业增量读取 / Short incremental read, ms | 10.04 / 11.56 | 10.31 / 11.28 |
| 分段首次输出 / Staged first output, ms | 142.31 / 160.29 | 141.88 / 151.76 |
| 分段增量读取 / Staged incremental read, ms | 10.86 / 16.19 | 10.74 / 14.15 |
| Git 输入第一轮 / Git input, initial pair set, ms | 16.18 / 39.00 | 16.60 / 47.36 |
| Git 输入统一夹具后 / Git input, shared fixture, ms | 17.35 / 20.88 | 17.22 / 24.74 |
| 批准 EOF 至收到关闭回执 / Approval resolution to closed, ms | 23.67 / 25.33 | 23.55 / 28.60 |
| 回收后 Core 常驻集 / Post-close Core RSS, KiB | 138320 / 140512 | 136736 / 140928 |
| 权限判定均摊 / Amortized permission predicate, ns | 0.387 / 0.402 | 0.440 / 0.485 |
| 就绪助手一次放行 / One ready-waiter release, ns | 1542 / 2542 | 1750 / 2667 |
| 临时签名拒绝 / Ad hoc rejection probe, ms | — | 430.45 / 488.97 |

**没有全局提速证据。** 启动和两轮 Git 输入的 p95 都变慢。权限微测每个样本循环 90,000 次，仅覆盖判定表达式，放行微测只计就绪等待者的一次同步操作。签名耗时包括探针开销。冷启动为新进程、新目录，未清系统缓存。EOF 测量在回执后额外读取终态并确认 Git 子进程消失，耗时不包含这两次检查。测量期间有其他构建，未作性能归因。

**No overall speedup was demonstrated.** Startup and both Git input p95s increased. The predicate is amortized over 90,000 evaluations per sample. The release microbenchmark times one synchronous handoff to a ready waiter. Signature timing includes probe overhead. Each startup used a fresh process and home with OS caches intact. EOF timing ends at the receipt. The subsequent terminal read and child absence checks are independent assertions. Other builds overlapped. No causal attribution is claimed.

初始测量因安装目录权限、工具链自动下载或首读失败而中断。使用非组可写目录并统一两种测试夹具的运行时环境。首次 EOF 尝试在模型阶段超时。复用会话的两轮均在第 16 次启动时收到策略拒绝，符合每会话 60 秒 10 次加 5 次突发的默认限制。正式 EOF 测量为每对两侧分别创建新会话与进程，没有修改产品限制。基线重启和候选长输入各出现一次模型超时。候选整链有一次含 30 次输入的通过记录，修改夹具后独立跑输入对照与整链也通过，不能据此排除间歇超时。

Initial runs encountered installation permissions, toolchain provisioning or missing first reads. Both fixtures now share runtime settings and use a protected deployment directory. The first EOF trial timed out at the model. Two persistent-session runs were denied on launch 16, consistent with the 10 plus 5 burst default per session per minute. Fresh-process EOF trials preserved production limits. A baseline restart and a long candidate input run timed out at the model. A prior complete candidate run included 30 inputs. Running the input comparison and functional exercise separately passed with the revised fixture. Intermittent timeouts remain unresolved.

## 变更量与保留行为 / Change size and retained behavior

[按路径及 Rust 测试语法统计](2026-12-14-shell-authority-live/changes.py)，基线为 `91e22d2a7b`。授权分支统计到 `28e0c9060d`，排除本报告、原始样本和同次参考文档修改。Windows 分支单独统计到 `50d533cd9f`。每格为新增 / 删除行数。 / Counts use path categories and Rust test syntax, relative to the same baseline. The authorization count ends before the report, sample data and accompanying reference edits. Windows is independent. Cells show additions / deletions.

| 分支 / Branch | 生产 / Product | 测试 / Tests | QA 自动化 / Automation | 构建及 CI / Build and CI | 文档及证据 / Evidence and docs | 总计 / Total |
|---|---:|---:|---:|---:|---:|---:|
| Shell | 7,692 / 604 | 3,887 / 119 | 841 / 29 | 60 / 4 | 574 / 2 | 13,054 / 758 |
| Windows #43 | 66 / 20 | 467 / 19 | 0 / 0 | 0 / 0 | 189 / 0 | 722 / 39 |

生产净增 7,088 和 46 行。普通状态文本不再足以签发登录成功证据。旧的未签名撤销入口仅保留在测试中。Git 审批和写入共用同一个作业存活检查。两个 Gateway 测量夹具共用运行环境设置。没有实现代码减半。

Product code grew by 7,088 and 46 lines respectively. A status string alone no longer proves login. Unsigned revocation is test-only. Git approval and write share the same job check, and the two Gateway fixtures share runtime configuration. The code-size target remains unmet.

## 复跑与判定 / Reproduction and interpretation

在仓库根目录使用 Cargo.lock 和已初始化的子模块。以下命令以 POSIX 环境为例。先列出筛选器和忽略项，任何预期测试零命中均应停止对应结论。CI 从完整输出核对 14 项 Linux Core 和 4 项 Desktop 的精确通过行，删除命中或改为忽略的对照均失败。

Run from the repository root with locked dependencies and initialized submodules. These commands use a POSIX shell. List cases and ignored tests first and reject zero hits for each expected suite. CI requires exact passes for 14 Linux Core and four Desktop cases. Removing or ignoring a required case failed the check.

```bash
set -eu
export CARGO_TARGET_DIR="$PWD/target/shell-replay" RUST_MIN_STACK=134217728
cargo build --locked -p aleph-sandbox-provider
export ALEPH_TEST_SANDBOX_PROVIDER="$CARGO_TARGET_DIR/debug/aleph-sandbox-provider"
set -- shell_channel sandbox::workspace sandbox::exec_approval channel_registry inbound_router tools::scoped process_journal process_announce session_store::file_backend event::global_bus
cargo test --locked -p alephcore --lib -- --list "$@"
cargo test --locked -p alephcore --lib -- --ignored --list "$@"
cargo test --locked -p alephcore --lib -- --test-threads=1 "$@"
cargo test --locked -p alephcore --lib -- --list
cargo test --locked -p alephcore --lib -- --ignored --list
cargo test --locked -p alephcore --lib -- --test-threads=1
cargo test --locked -p aleph-tui -- --list
cargo test --locked -p aleph-tui -- --ignored --list
cargo test --locked -p aleph-tui -- --test-threads=1
cargo test --locked -p aleph-desktop --lib -- --list shell_auth
cargo test --locked -p aleph-desktop --lib -- --ignored --list shell_auth
cargo test --locked -p aleph-desktop --lib -- --test-threads=1 shell_auth
python3 -B -m unittest discover -s qa/sandbox -p 'test_*.py'
python3 -B -m unittest discover -s scripts/tests -p 'test_nsh_package.py'
python3 -B qa/sandbox/native_identity.py --live-peer-probe
```

Apple Silicon 使用[可选用例复跑脚本](2026-12-14-shell-authority-live/macos_optional.sh)。从仓库根目录给出 Core 测试程序、服务器和两个 Provider 的绝对路径。脚本按本次发行版本 26.9.1 创建临时目录，核对摘要与命中数，退出时删除。Core 测试程序需要从未安装 Feishu 的目录启动降级用例。系统 Python 用原开发工具环境。原生工作区写入测试则从已暂存 Sandbox 的目录启动。

On Apple Silicon supply absolute executable paths from the repository root. The script stages version 26.9.1 in a disposable directory, checks digests and case counts and removes the directory on exit. Run the downgrade test with a Core binary outside the Feishu installation, the Python test with the original developer environment and the workspace write test with Core next to an installed Sandbox Provider.

```bash
bash docs/superpowers/runs/2026-12-14-shell-authority-live/macos_optional.sh \
  "$CORE_TEST" "$SERVER" "$SANDBOX_PROVIDER" "$FEISHU_PROVIDER"
```

首次在组可写卷上运行工作区测试，安装检查拒绝。把测试程序全部迁到同一个目录后，飞书降级用例不再满足缺失安装的条件，系统 Python 也在替换 HOME 后失败。脚本开发中另有两次飞书首次预检失败，原因未确定。调整为分阶段暂存后，原超时不变，连续两次 11/11。Debian 的 jq 用例使用暂存同版 Sandbox Provider 的测试服务器和 Core 测试程序运行 [paired_jsonl_linux.sh](../../../qa/sandbox/paired_jsonl_linux.sh)。

The first workspace test rejected the group-writable installation path. Staging all executables together invalidated the missing-installation precondition. Python failed with a substituted HOME. Two initial Feishu preflights also failed while developing the script. Their root cause remains unknown. Staging in phases passed twice with unchanged deadlines. On Debian use the linked jq script with the staged server, matching provider and Core test executable.

下列性能命令需要两个隔离、不可由组写入的 release 部署和相同的 Provider。BASE、CAND 指向各自的 aleph-server，BASE_TREE 指向基线源码，OUT 指向新建的空目录。 / Supply two isolated non-group-writable release deployments with the same Provider. BASE and CAND are the two aleph-server paths. BASE_TREE names the baseline checkout and OUT is a fresh empty directory.

```bash
set -eu
run=docs/superpowers/runs/2026-12-14-shell-authority-live
python3 -B qa/sandbox/shell_interaction.py compare --base "$BASE" --candidate "$CAND" --count 30 --warmups 5 --out "$OUT/read"
python3 -B qa/sandbox/shell_interaction.py compare --measure-input --base "$BASE" --candidate "$CAND" --count 30 --warmups 5 --out "$OUT/input"
python3 -B qa/sandbox/shell_interaction.py gateway --binary "$CAND" --out "$OUT/functional"
python3 -B "$run/close_pairs.py" --base "$BASE" --candidate "$CAND" --count 30 --out "$OUT/close.json"
python3 -B "$run/component_pairs.py" --base "$BASE_TREE" --candidate . --target "$OUT/target" --ad-hoc-app /Applications/Aleph.app --out "$OUT/components.json"
python3 -B "$run/changes.py" HEAD
```

[归档检查 / Release verification](../../reference/RELEASE.md) 说明了正式归档输入。只有在已确认临时签名的 Mac 上才使用 `--ad-hoc-app` 负对照。安装探针使用 `qa/sandbox/native_install.py --native --binary "$CAND" --out "$OUT/install" --package "$PACKAGE" --version "$VERSION"`，登录探针使用 `qa/sandbox/native_login.py --native --binary "$CAND" --out "$OUT/login"`。只读探针预期退出 2，无法通过官方验收。不得传入认证秘密。

The release reference lists the archive inputs. Use the ad hoc negative control only on a Mac with a confirmed ad hoc installation. The native install and login commands above collect read-only evidence. Exit 2 means the signed end-to-end result remains unverifiable. Never supply private authentication material.
