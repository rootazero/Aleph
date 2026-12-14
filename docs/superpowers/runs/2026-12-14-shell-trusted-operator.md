# Shell 本机操作员与送达复验 / Local operator and delivery verification

2026-12-14 · `9fdc9c0fec25137e0c1630a731281672aebee636` · Skills `eaf2d59234` · Plugins `b35ad47fe8` · [设计 / Design](../specs/2026-12-13-shell-local-operator-design.md) · [上轮 / Previous](2026-12-14-shell-authority-followup.md) · [通道 / Channels](2026-12-14-shell-channel-fence.md)

**正式验收 0/9。** 未注册生产签发者，三个原生入口保持隐藏，Windows 受控 Git 保持禁用。下文的编译、测试与开发程序不构成真实系统授权。 / **Signed acceptance 0/9.** The production issuer is absent. All native purposes remain hidden and Windows controlled Git stays disabled. Development runs do not establish user consent.

| 平台 / Platform | 安装 / Install | 系统密钥 / OS key | GitHub 网页 / Web | 本轮可核实的前提 / Observed prerequisites |
|---|---|---|---|---|
| macOS | 未验 / Open | 未验 / Open | 未验 / Open | 已安装副本为 ad hoc。活体探针核对了双向 PID、账户、审计会话和断线，正式身份为否，提示 0 次。 / The installed copy is ad hoc. Peer and disconnect checks passed with zero prompts and no verified release identity. |
| Debian 13 | 未验 / Open | 未验 / Open | 未验 / Open | 仅 greeter、SSH 和用户服务，无已核实 XRDP 桌面，未发现 /dev/tpmrm0。 / Only greeter, SSH and user services were observed. No verified XRDP desktop or TPM resource manager device. |
| Windows | 未验 / Open | 未验 / Open | 未验 / Open | 固定别名连接重置或超时。未取得 RDP 快照，未运行 Git。 / The pinned SSH connection reset or timed out. No RDP snapshot or Git run. |

每格独立保留以下缺口。正式签署安装、真实系统同意、允许、拒绝、取消、撤销、超时、断线、恢复、重复提交、状态变化、脱敏和独立结果全部未验。复跑时先核实发行链、当前运行的 Core、宿主与助手、唯一解锁的操作员会话和受保护机器密钥，再按[计划](../plans/2026-12-12-shell-native-auth.md)逐格执行。真实授权只在可信系统界面完成。安装后读独立库存，密钥核对指定用途的受保护消费者，GitHub 核对服务端、存储、账号、权限与最早到期时间。任一不明均不得自动重放。

Every cell lacks independent proof of signed installation, real system consent, allow, deny, cancel, revoke, timeout, disconnect, recovery, duplicate submission, changed state, redaction and independent results. Verify the release chain, live Core, host and helper, unique unlocked session and protected machine key first. Follow the [plan](../plans/2026-12-12-shell-native-auth.md) for each cell. Use only trusted system UI for real consent. Read back inventory, purpose-bound key use or GitHub server and protected storage state including account, scopes and earliest expiry. Never retry an uncertain effect automatically.

本页记录同一基线的多轮运行。后续修复与复测见[续验](#followup)。较早的失败保留作复现依据。 / See the [follow-up](#followup) for fixes and retests. Earlier failures remain for reproducibility.

## 接线与限制 / Wiring and limits

- **#41A / #39** 自有 Unix 启动保留私有连接。协议第 5 版在 Core 就绪后读取受保护的本机配对凭据，Core 校验管理身份、唯一会话，按当前用户和具体用途生成选择。账户重建或代次失效会拒绝旧选择。查看和按代次撤销来自本人存量绑定，不依赖目录继续发布目标。仅登记可创建密钥。整个选择集共用一次许可和原 60 秒期限。当前最多列出 32 个现有绑定，超出 64 个选项或用途歧义时不提供新增项。同一自有进程可显式重开，接管既有 Core 时没有此入口。 / Owned Unix launches retain the private link. Protocol v5 waits for Core readiness before loading protected local pairing. Core checks the administrator and unique session, then issues explicit requester and purpose choices. Account recreation and retirement invalidate old choices. Owned bindings remain inspectable and revocable by generation after catalog removal. Only enrollment may create keys. One permit and the original 60 seconds cover the menu. Up to 32 existing bindings are shown. Overflow or ambiguity suppresses new choices. Explicit reopening requires the same owned launch. An adopted server has no such entry.
- **#29 / #41B** Core 需要平台签发者持有本机认证隔离直至系统界面关闭。持有者、实时管理守卫、可信三方与正式用途未齐时拒绝。菜单接线无法单独完成授权。 / Core requires the native issuer to retain isolation until the OS closes its surface. Missing platform owners, management guards, verified peers or approved purposes prevent authorization.
- **#30 / #31** 安装等待、放行、结算及库存探测共享更短的截止时间。GitHub 读回不能延长原授权。签署安装助手、真实密钥消费者与网页登录执行器仍缺。 / Installation propagates the shorter release deadline through settlement and inventory. GitHub readback cannot extend a grant. Signed installers, real key consumers and web login executors remain unavailable.
- **#26** 审批取消先注销对应代次再关闭本地镜像。飞书 IPC 取消唤醒写入器。IRC、XMPP、Nostr 在出队后逐次复验来源。受限写入阻塞时每 250 ms 唤醒复验，不延长授权。零提交取消保留连接。TCP 已接收字节或 WebSocket 已接受消息后，中断会关闭该连接，第三方结果未知。普通写入不加定时器。未做外部发送，未证明全部适配器的远端提交。 / Cancellation unregisters the exact approval before mirror expiry. Feishu wakes parked writes. IRC, XMPP and Nostr recheck after dequeue and every 250 ms while blocked. This does not renew authority. Cancellation preserves untouched sockets. Interrupting a submitted TCP or WebSocket write closes that connection with an uncertain external outcome. Ordinary writes have no recheck timer. No external sends or complete remote commit verification.
- **#43** 独立分支 `codex/shell-win43-rdp` 的 `ea958497e0` 记录探针与 7 个回归。原 97.421 秒 Hello 来自控制台，尚未 Configure。真实非提权 RDP 下的退出码、输出、取消、Job、无残留、终态与不重放证据仍缺。 / See the independent branch for the probe and seven regressions. The historical 97.421 s Hello came from a console before Configure. Exit status, drainage, cancellation, Job teardown, terminal receipt and no replay remain unverified on non-elevated RDP.

## #32 基准与复跑 / Measurements and replay

同机 release，预热 5 对后保留 30 对，最近秩 p50 / p95。组件对照基线和 `5aa26deea3` 分别编译，剔除早期共用目标目录的结果。测试时另有编译任务，不能推断端到端加速。 / Same-machine release builds with separate targets, five warm-up pairs and thirty measured pairs, nearest-rank p50 / p95. The shared-target run was discarded. Concurrent builds prevent an end-to-end speed claim.

| 项目 / Metric | 基线 / Base | 候选 / Candidate |
|---|---:|---:|
| 策略批次摊销 ns / Amortized policy ns | 0.48056 / 1.40093 | 0.48009 / 1.08750 |
| 单次放行 ns / One-use release ns | 4000 / 6709 | 3792 / 6417 |
| ad hoc 拒绝 ms / Rejection ms | — | 588.945 / 916.944 |
| 允许时就绪、创建确认、终态 ms / Ready, creation ack, terminal ms | — | 0.501 / 3.563 · 0.255 / 0.538 · 11.306 / 14.980 |
| 拒绝时就绪、终态 ms / Denied ready, terminal ms | — | 0.518 / 2.111 · 0.837 / 2.404 |

真实 Provider 创建测试 70 条，全部结束。组件与创建命令最大驻留分别为 582156288 和 176979968 字节，包含构建工具。无百倍提速或代码减半证据。 / All 70 provider samples terminated. Peak RSS including build tools was 582156288 and 176979968 bytes for components and process creation respectively. Neither a 100× speedup nor a 50% code reduction was demonstrated.

```bash
python3 -B docs/superpowers/runs/2026-12-14-shell-trusted-operator/test_samples.py
python3 -B docs/superpowers/runs/2026-12-14-shell-authority-live/component_pairs.py --base ../shell-operator-baseline --candidate . --target target/operator/perf --out target/operator/components.json --ad-hoc-app /Applications/Aleph.app
cargo test --locked --release -p aleph-sandbox-provider --test process -- --exact --ignored shell_channel_measure_spawn_receipts --nocapture
python3 -B qa/sandbox/replay_shell_gates.py --core "$CORE_LOG" --desktop "$DESKTOP_LOG" --ipc "$IPC_LOG"
```

## 源码比较 / Source comparison

在任务目录对四个仓库的相关源码快照运行 `graphify update .`，再回查以下源码。节点数只描述子图覆盖，未对外部项目做性能排名。 / Ran Graphify on isolated source snapshots and verified the following paths in source. Node counts describe the extracted subset only. No cross-project performance ranking was measured.

| 项目与版本 / Revision | 相关节点 / Nodes | 可复核的差别 / Observations |
|---|---:|---|
| Aleph `9fdc9c0fec` | 7631 | `src/tools/scoped/dispatch.rs` 和 `src/sandbox/provider/transport/spawn.rs` 绑定来源、创建确认及未知终态。只有合格的配对个人 Panel 可以逐帧批准固定交互。/ Source binding, creation acknowledgement and unknown outcomes remain separate. Only eligible paired personal Panel sessions can approve fixed interactions frame by frame. |
| Codex `3ce49efb21` | 2621 | `codex-rs/core/src/tools/handlers/unified_exec/write_stdin.rs` 和 `unified_exec_tests.rs` 以会话延续进程，完成事件保留原执行调用信息。Aleph 未开放任意输入或 PTY。 / Session continuation retains the originating execution metadata at completion. Aleph does not grant arbitrary stdin or PTY. |
| cc-safety-net `deaf9af305` | 3467 | `src/hosts/hook/pre-tool-use.ts` 处理调用前准入，`src/core/redaction.ts` 处理诊断隐私。排队后仍需在效果点验证。 / Pre-call decisions and diagnostic redaction leave post-queue authorization to the effect owner. |
| clawshell `bf285bdf63` | 1337 | `src/app.rs` 与 `src/dlp.rs` 对正文执行扫描和脱敏。Aleph 要求系统秘密只在可信系统界面处理。 / Body scanning and redaction cover data in transit. Aleph keeps protected user input inside trusted OS UI. |

## 回归与复审 / Regression and review

各轮使用不同提交。下面的计数不能相加或推及其他平台。 / Results refer to different revisions and cannot be added together or extrapolated to another platform.

| 范围 / Scope | 通过 / 失败 / 忽略或跳过 · Pass / fail / ignored or skipped |
|---|---|
| macOS arm64 · `0484e0eb26` | Core 22115 / 0 / 45，原 70 项逐名通过。Shell 与通道等交叉筛选 1375 / 0 / 3。 / All 70 original cases passed. The filtered run overlaps the full suite. |
| macOS Panel | 初轮 729 / 1 / 0，Runtimes rescan 超时。单跑 1 / 0，完整复跑 730 / 0。 / One initial timeout, followed by a successful isolated run and full rerun. |
| macOS Session Plan | `qa/session_plan/check.sh` 通过。Python 34 / 0 / 5，Rust 分组通过 15、1、25、22、15。 / Script passed including the Core log gate. |
| macOS Desktop · NSH · desktop-host | 377 / 0 / 1 · 120 / 0 / 0 · 2 / 0 / 0 |
| macOS Sandbox、Feishu IPC / Sandbox and Feishu IPC suites | 195 / 0 / 1 |
| macOS TUI · Browser Provider | 643 + 8 / 0 / 2 · 977 / 0 / 5，原 10 项通过 / all ten mapped cases passed |
| Python Sandbox QA · NSH 打包夹具 / package fixtures | 76 / 0 / 2 · 26 / 0 / 2，未签发应用 / no signed app |
| Web host · Web 包 / bundle | 54 / 0 / 0，构建 13.1 MB。Chrome 1440×900、390×844 未配对页均有配对输入和两个禁用按钮，窄屏 Tab 动作完成。未验证配对后权限或真实系统提示。 / Both accessibility trees exposed the pairing field and disabled actions. Narrow Tab completed. Post-pairing permissions and real OS prompts remain unverified. |
| 仓库契约 / Repository contracts | 本地依次执行 repo-contracts 工作流，文本消融 3、发现测量 27、双提供方 3、Harness 3 通过，接线检查无新增断路。 / Local workflow replay passed 3 ablation, 27 discovery, 3 dual-provider and 3 Harness tests. Wiring audit passed. |
| Debian · `7daf39f2db` | 1386 / 0 / 4，门禁 28 / 0 / 0，删除和忽略负对照 56 项均拒绝。 / 28 gated cases passed and 56 mutations were rejected. |
| Debian 13 x86_64 · `9fdc9c0fec` | 54 / 0 / 0，含原生 shell_effect 和 shell_policy / native effect and policy checks included |
| Debian · `0b62bf2f37` | 224 / 0 / 1，另跑适配器和权限 1157 / 0 / 3，含 Telegram 130、Feishu 34、XMPP 95、IRC 72、Nostr 66。真实 jq 1 / 0 / 0，使用委托 cgroup、已安装开发 Provider 和 Core 测试进程，未启动完整服务器。 / Separate adapter and permission run includes the counts at left. Live jq ran under a delegated cgroup with the development provider and Core test process, without a standalone server. |
| Debian · `c6feae1a77` | 226 / 0 / 1 |
| Debian · `8fb1ac8e0f` | 1387 / 0 / 4，逐名 29 项及原生 jq 通过。 / 29 named gates and the native jq run passed. |
| Debian · `0484e0eb26` | 1388 / 0 / 4，30 项门禁无忽略，配对 jq 1 / 0 / 0，耗时 1.10 s。 / All 30 gates and the paired jq run passed. |
| Windows 任务树 / Windows worktree | macOS 只读探针测试 7 / 0 / 0。21:10 CST 再查固定别名仍超时 30 秒。 / Seven local probe tests. Pinned SSH timed out again after 30 seconds. |

本地按 Linux 工作流回放 30 个 Core、14 个 Desktop、7 个 Provider 与 IPC 用例。共 51 个名称全部通过，逐一删除或改为忽略的 102 次负对照均被拒绝。未运行托管 CI。

The local Linux workflow replay checked 30 Core, 14 Desktop and 7 provider and IPC names. All 51 passed. The gate rejected each of the 102 deleted or ignored results. Hosted CI was not run.

独立复审使用 `magpie/remote-magpie/codex/gpt-6.2-sol`。 / Independent reviews used the same designated model.

1. `0b62bf2f37` 后增加平台隔离持有者、停机撤销和存量绑定管理。没有平台持有者时拒绝签名。 / Added platform ownership of isolation, shutdown cancellation and management of existing bindings. Signing requires a platform owner.
2. 至 `c6feae1a77` 的复审后，切换页面取消工作线程，提交与停机共用短时守卫，库存探测收到实际期限。真实助手能否按时退出仍需验证。 / After the second review, view retirement cancels worker selections, shutdown serializes with commit and inventory receives the effective deadline. Helper compliance is unverified.
3. 至 `2d4ddcf784` 的复审复现了零字节背压取消、单独撤权不唤醒和切换页面后旧回调。修复后四个独立传输测试通过，NSH 全组通过。页面离开若晚于 Core 最终复验，仍可能收到已提交结果，需要重新查询。 / Reproduced cancellation before the first byte, blocked writes that missed revocation and stale UI callbacks. Four isolated transport cases and the NSH suite passed after fixes. Departure after the last Core check may race a committed result. Inspect state before any further action.

4. 至 `ef8d5363b0` 的复核确认前三种修复的行为，另发现关闭主窗口实际只隐藏窗口，及 Nostr 缓冲取消可能中断普通确认。两项新增测试均在修复前失败。结果弹窗改为检查所属窗口可见性。Nostr 先等同一连接上更早的确认，再接收受限帧进入 WebSocket 缓冲。等待期间保留 FIFO 顺序，可能推迟后续普通帧，仍受原有 30 秒总期限约束。修复后 NSH 120 项和隔离传输 5 项通过。 / The fourth review verified the previous fixes and found hidden-window alerts and disrupted relay acknowledgements. Both regressions failed before the fix. Alerts now require a visible owner. Nostr drains prior acknowledgements before buffering guarded frames. FIFO waiting can delay later ordinary frames within the existing 30-second total deadline. All 120 NSH and five isolated transport cases passed.

5. `f77466dc1a` 的复审发现，断线时单次连接拥有的暂存项会提前销毁。向本机中继发送 A、暂扣确认、取出受限 B 后断线，原实现在重连时丢失 B 的等待端。`ca69da7154` 使队首与接收队列同寿命。A 返回未知且不重放，B 重新验权后发送并确认。用当前源码直接编译中继、配置和队列，修复后 21 项通过，其中本机断线用例另跑 5 轮通过。第六轮只读复核通过。随后增加重连前撤权分支，21 项通过。在隔离副本移除写前复验后，中继收到被撤权的 B，断言预期普通消息 C，测试失败。 / Review of the final FIFO change found that reconnect dropped the untouched head. A local relay withheld the acknowledgement for A and disconnected after taking B from the queue. The test failed before the fix. Only the untouched head now remains queued. A returns unknown without replay. B is checked again before submission and receives its acknowledgement. The isolated suite passed all 21 tests plus five reconnect repetitions. The sixth read-only review passed. A subsequent revocation variant passed in the 21-test suite. Disabling the final guard in an isolated mutant exposed B instead of the expected ordinary C.

预期失败有日志的项包括多选协议、飞书写入和刷新取消、安装及 GitHub 期限、库存期限、切页取消及回调、套接字背压和门禁选错测试。旧版 Core 单独构建因内存压力停止，未取得挑战超时、同名重建和审批取消的旧版失败结果。 / Failure logs cover menu framing, Feishu cancellation, install and GitHub deadlines, inventory, view cancellation and callbacks, blocked sockets and gate selection. Memory pressure stopped the old Core build before negative runs for challenge expiry, requester recreation and approval cancellation.

`9fdc9c0fec..0484e0eb26` 的 [分类脚本](2026-12-14-shell-authority-live/changes.py) 统计生产代码 +1193 / −447，净增 746，测试 +882 / −20。移除了旧的宿主握手顺序和 IRC 全局回执表，IRC 与 XMPP 共用写入逻辑。Windows 独立分支新增 292 行测试、探针和记录。 / The classification script counted 746 additional production lines and 862 additional test lines. The old host exchange order and global IRC completion map were removed. IRC and XMPP share a writer. The Windows branch added 292 lines of tests, probe code and evidence.

## 真实开发程序 / Development binaries

macOS 在临时安装根目录运行实际 Gateway、NSH 与 Sandbox Provider。私有 IPC 核实双向进程和文件摘要、健康应答、退出后拒绝。Chrome 和 NSH 均未使用真实凭据。原生窗口 AX 读取到 1286×852 连接等待状态，520×750 失败后显示服务器地址、连接按钮和本机服务入口。未对系统同意窗口、登记后权限或辅助技术全路径验收。真实 Git 测试覆盖非配对拒绝、跨会话输入拒绝、提示替换、无效行、一次批准关闭、重连及重启后旧输入与 EOF 拒绝。未绑定的安装、密钥和 GitHub 登录全部拒绝。

The isolated macOS run used the development Gateway, NSH and Sandbox provider. Private IPC checked both process identities and digests, a health reply and refusal after shutdown. Neither browser nor native UI used real credentials. Accessibility exposed the connecting state at 1286×852 and address, connect and local recovery controls after failure at 520×750. Signed consent, post-enrollment permissions and full assistive navigation remain unverified. The live Git test covered unpaired and cross-session rejection, superseded prompts, invalid input, a single approved close and refusal of stale input and EOF after reconnect or restart. All three unbound native operations were refused.

下表是候选 dev 构建的绝对值，每种负载预热 5 次后计 30 次，单位 ms。每组 70 个样本均有回执。整段输出在作业完成后读取，流式使用隔离的合成数据。两个模式的进程就绪单次观测为 10240.98 和 517.09 ms，命令最大驻留 222461952 和 211746816 字节。输入另测 30 次，p50 / p95 为 43.951 / 58.689 ms。未取得同配置的整机 release 配对、正式签署身份、人工等待或独立回收耗时对照。

Absolute development measurements in ms, five warm-ups then thirty per workload. All seventy samples per mode returned receipts. Whole output waits for completion. Streaming uses isolated synthetic data. One readiness sample per mode measured 10240.98 and 517.09 ms, with command RSS peaks of 222461952 and 211746816 bytes. Thirty input round trips separately measured 43.951 / 58.689 ms. Matched full release runs, signed identity, human wait and separate cleanup comparisons remain open.

| 负载 / Workload | 启动应答 / Launch p50, p95 | 首输出 / First output p50, p95 | 增量读取 / Read p50, p95 |
|---|---:|---:|---:|
| 整段短任务 / Whole short | 35.93, 55.34 | 193.85, 308.92 | 29.11, 48.52 |
| 整段分阶段 / Whole staged | 35.49, 74.08 | 195.54, 365.05 | 28.44, 46.89 |
| 流式短任务 / Streaming short | 37.29, 58.53 | 112.02, 186.86 | 30.10, 54.63 |
| 流式分阶段 / Streaming staged | 39.57, 58.63 | 103.45, 198.12 | 31.17, 45.22 |

样本仅保存耗时和三个构建摘要。 / The [replay script](2026-12-14-shell-trusted-operator/gateway_timings.py) reads timings and three build digests from the stored fixture.

```bash
python3 -B qa/sandbox/shell_interaction.py gateway --binary "$SERVER" --measure-input --out "$RUN/live-gateway"
python3 -B qa/sandbox/shell_interaction.py baseline --binary "$SERVER" --out "$RUN/whole"
python3 -B qa/sandbox/shell_interaction.py baseline --binary "$SERVER" --streaming --out "$RUN/streaming"
python3 -B docs/superpowers/runs/2026-12-14-shell-trusted-operator/gateway_timings.py
```

## 首轮未通过的检查 / Initial failures

### macOS 飞书首次启动 / First Feishu launch

本轮早期 Core 与新 Gateway 的 11 项另跑通过。最终 Core 的完整可选脚本在五个新目录都停在飞书预检。保持原 5 秒控制期限不变。对同一目录交换两个 Core 的运行次序，最终版先跑一次失败，较早版先跑两次也失败。三次交换后，同一个目录的第二次调用都通过。用 release Feishu Provider 加 dev Gateway 另测一次，首轮仍失败。单独记录首次失败后，同目录顺序跑完 Seatbelt 1、飞书 6、Sandbox 4。这个结果不能消除首次预检失败。

The earlier Core passed eleven opt-in tests with the new Gateway. With the final Core, five fresh directories stopped at Feishu preflight. The five-second control deadline was unchanged. Alternating the two Core executables in a shared installation failed when the final binary ran first once and when the earlier binary ran first twice. All three second calls succeeded. A release Feishu provider with the development Gateway also failed once on a fresh installation. Recording the initial failure separately allowed all eleven cases in that directory to complete. Cold preflight remains unresolved.

空输入探针使用相同开发 Provider，不传业务帧。两个新测试应用目录第一次进程退出用时 3.920 和 3.915 秒，再次运行 0.007 和 0.006 秒，均按预期返回非零。普通临时目录的首次运行耗时 0.180 至 0.401 秒。该对照说明安装布局和首次运行影响等待，不能据此断定 5 秒预检失败的系统原因。

An empty-input probe using the same development provider, with no business message, took 3.920 and 3.915 seconds on first exit in two fresh test application directories and 0.007 and 0.006 on reuse. All returned the expected nonzero exit. A plain temporary directory took 0.180 to 0.401 seconds on first use. Layout and first use affected elapsed time. The underlying cause of the missed five-second deadline remains unknown.

### Debian 原生全量 / Native Debian library suite

仅使用原生 Debian 13、非提权测试进程及回环网络命名空间。最初 `8fb1ac8e0f` 为 22116 / 35 / 46。已在任务目录解包 Debian FFmpeg 7.1.6、恢复匹配的浅 Git 对象、隔离 HOME 与配置并限定私有目录权限。同一测试二进制复跑失败清单 33 / 2。最终源码 `0484e0eb26` 的归档 SHA-256 为 `b3d9dd9c30fe74e1f03b3df99689f64f69a3e36c563308832a1885baa0170bed`。首次全量 22141 / 11 / 46。显式选择已安装工具链后 22148 / 4 / 46。该轮有一个 Linux 代理测试的本机套接字路径过长。

Only native Debian 13 was used, with an unprivileged test process and a loopback-only network namespace. The initial suite returned 22116 / 35 / 46. After unpacking FFmpeg 7.1.6 in the task directory, restoring the matching shallow Git objects, isolating configuration and making directories private, 33 of the 35 failures passed on the same executable. The SHA-256 above identifies the final delta archive. The final source returned 22141 / 11 / 46 initially and 22148 / 4 / 46 with the installed toolchain selected explicitly. One Linux proxy socket path still exceeded the OS limit.

| 短路径连续 10 轮失败次数 / Failures across ten runs with short paths | `9fdc9c0fec` | `0484e0eb26` |
|---|---:|---:|
| `cached_package_tracks_component_bytes_and_preferred_manifest` | 0 | 0 |
| `an_in_place_rewrite_with_a_restored_mtime_invalidates_the_entry` | 9 | 10 |
| `proxy_injects_route_spec_and_host_bridge_on_linux` | 0 | 0 |
| `replacement_and_in_place_modification_invalidate_pinned_files` | 10 | 9 |

两版均出现文件变更后仍读旧清单、以及文件变更断言未通过。没有修改这两个任务外的模块或放宽断言。 / Both revisions returned a stale manifest and failed the file-change assertion. Neither out-of-scope module nor its assertions were modified.

最终把隔离的 HOME 也放在短路径后，Debian 全量 **22150 / 2 / 46**，418.70 秒。只剩表中两个有失败的用例。Linux 映射的原回归 69 项各有一次通过记录。全量仍有失败，`check_core_regressions.py` 正确拒绝该日志。 / With a short isolated HOME, Debian finished at **22150 / 2 / 46** in 418.70 seconds. Only the two cases with failures in the table remained. The 69 mapped Linux regressions each had one passing record. The full-library gate correctly rejected the failed run.

### Debian 文件内容回归复验 / Debian file content regression follow-up

在 Debian 13.8 x86_64 的私有 tmpfs 目录中，用 Rust 1.99.1 离线编译最小测试夹具。夹具直接编译清单输入观察、缓存和 SSH 配置模块，并用最小适配器驱动清单缓存。所有配置和清单均为合成文件。传输前后核对归档和各文件的 SHA-256。 / A minimal Rust 1.99.1 harness ran offline in a private tmpfs directory on Debian 13.8 x86_64. It compiled the manifest observation, cache and SSH configuration modules directly and drove the cache with a minimal adapter. All manifests and configurations were synthetic. SHA-256 checks covered the transferred archives and their files.

| 用例 / Case | `32662dc064ea` 通过 / Passed | 修复后通过 / Passed after fix |
|---|---:|---:|
| `an_in_place_rewrite_with_a_restored_mtime_invalidates_the_entry` | 0/20 | 20/20 |
| `replacement_and_in_place_modification_invalidate_pinned_files` | 0/20 | 20/20 |
| 清单和 SSH 的两项新增元数据碰撞测试 / Two new manifest and SSH metadata-collision tests | 各 0/1 · 0/1 each | 各 20/20 · 20/20 each |

清单输入同时核对路径元数据和实际读取字节的 SHA-256。SSH 解析使用在固定的描述符上读取的字节快照，并在返回前复核同一描述符的字节及路径绑定。修复后夹具共通过 16 项。完整 Core、实际清单适配器和其他平台未在此复验。 / Manifest observations verify path metadata and the SHA-256 of bytes actually read. SSH resolution parses a snapshot read from a pinned descriptor and rechecks that descriptor's bytes and path binding before returning. All 16 harness tests passed. The full Core suite, production manifest adapters and other platforms were outside this replay.

- 归档 SHA-256 / Archive SHA-256: 原版 / baseline `00dbeae868ed29e8177cad64ad2f80bd051c3c3d7eaf8a6004258c443bed1f7e`，修复 / fixed `bd877afc13d4ec796606881aea0c5356b4c895d5bd1cb5e95a4c2647d1753fe9`，基线负对照 / baseline with new tests `3ec0d6472e4b73d1606dbe9913a9e6e115df801166ebffd075ba8988b5aa1645`。

## 变更定位 / Change index

| 范围 / Scope | 可复查提交 / Selected commits |
|---|---|
| Unix 私有登记和生命周期 / Unix enrollment and lifetime | `1d8a6b5a1b` · `07799daa25` · `86263528c1` · `fa2c3e774d` · `2517e6b4ed` · `f83472790f` · `3f496bad42` · `063a03a0ec` |
| 视图关闭、安装和登录 / View retirement, install and login | `2e57d6ba08` · `ef8d5363b0` · `dcd4c441b9` · `c6feae1a77` · `5aa26deea3` · `c3bd745bfe` |
| 通道写入和取消 / Channel writes and cancellation | `5f85bc830c` · `351c18b5b5` · `6610cf804b` · `2d4ddcf784` · `7daf39f2db` · `8fb1ac8e0f` · `ca69da7154` · `0484e0eb26` |
| CI、测量和回放 / CI, measurements and replay | `0b62bf2f37` · `cdd6f98478` · `9c07944ca0` · `93cc24c716` · `68661d48d5` |

Debian 已停用两份 8 GiB 临时交换文件。清理前发现两个仍以本任务源码为工作目录的 `sleep 60` 进程。等待其自行退出，再核对进程、挂载点与交换清单后删除本任务源码、构建产物、临时工具及短路径目录。复查两处目录不存在，活动交换为空，磁盘可用 75 GiB。Windows 本次未创建计划任务。 / Both 8 GiB swap files were deactivated. Two remaining one-minute sleep processes exited before cleanup. After checking processes, mounts and swap, the Debian staging tree and short temporary directory were removed. Both were absent on verification, no swap was active and 75 GiB was available. No Windows tasks were created.

<a id="followup"></a>

## 续验 / Follow-up

### 登记与执行 / Enrollment and execution

- **#41A #39** 自有 Unix 启动在首次握手后可再次收到本机明确请求。每轮重建私有连接、随机数与 60 秒有效期。首次就绪后凭据读取失败、解锁迟到或对端先关闭时，只留下手动重开入口。离开 Local、隐藏窗口和子进程退出都会使旧选择失效。接管既有 Core、QA、远端和缺少正式签发者的启动均没有授权入口。 / On an owned Unix launch, each explicit request after the initial handshake uses a fresh connection, nonce and 60-second window. A failed protected lookup, delayed unlock or early EOF after readiness can retain only manual reopening. Leaving Local, hiding the window or losing the child invalidates the old selection. Adopted servers, QA, remote targets and launches without an approved issuer cannot grant authority.
- **#29 #30 #31** `703121cc54` 在消费时复验安装身份，`ec269ec043` 将不可公开的读回证明保留到发布复验。Linux 在新请求中重连 Secret Service。离线测试用独立总线验证两次连接，父进程校验防止环境变量误跳过。把预期次数改为三次，旧版错误通过，新版实测为二并失败。恢复断言后 Linux 客户端 80/0/0。未读取实际用户凭据。 / `703121cc54` checks installation identity at consumption. `ec269ec043` retains private readback proof through publication. Linux reconnects to Secret Service on a new request. An isolated bus test binds its child to the spawning test. Changing two expected connections to three used to pass silently. The revised test failed with two observed connections and passed after restoration. Linux client 80/0/0. No real credentials used.
- **#26** 飞书交付文件名之前完成临时图片写入。Telegram 受限回复的续段或附件失败后不继续发后续段。两者均未向外部账号发送消息。 / Feishu flushes staged images before passing a path. Restricted Telegram delivery stops after a failed continuation or attachment. Neither test sent to an external account.
- **#43** 2026-12-14 23:52 CST 固定别名再次等待 30 秒超时，未创建交互任务。 / The pinned SSH alias timed out again after 30 seconds at 23:52 CST. No interactive task was created.

### 复审修复 / Review fixes

初次复审后又检查了就绪探测与重启竞争、取消后重开、受保护存储失败、解锁跨过期限、视图切换与旧结果。窗口隐藏后立即重新显示，以及 Core 在 NSH 截止前先关流，两项定向测试修复前均失败。修复 `a6131d55ef` 后打包 NSH 132/0/0，默认宿主与 NSH 共 146/0/4。打包配置的 16 个逐名门禁全部通过，删除或忽略的 32 个负对照全部被拒绝。默认库和二进制以及打包配置的所有目标分别通过本包 Clippy。包含依赖的检查仍在未修改的 `shared/protocol/src/loop_wakeups.rs:174` 报 `large_enum_variant`，未放宽检查。 / Follow-up reviews covered restart races, cancellation, protected storage failure, delayed unlock and stale view results. Hiding and immediately showing the window and Core closing before the host deadline both failed before `a6131d55ef`. Packaged NSH passed 132/0/0, default host and NSH 146/0/4. All 16 named checks passed and all 32 removal or ignore controls failed as required. Package-only Clippy passed for default library and binaries and all packaged targets. Dependency-inclusive Clippy still reports `large_enum_variant` at unchanged `shared/protocol/src/loop_wakeups.rs:174`. The check remains enabled.

独立复核又指出 NSH 首次报告前的空状态与移动窗口造成的重复更新。新增用例在旧分支以 `first report not received yet` 失败。`553ca6708c` 只订阅可见性变化。首次报告前保留但不发布选择，移动窗口不会重装菜单。NSH 响应式运行时测试通过，打包库 133/0/0，默认宿主与 NSH 147/0/4，门禁 17 项、负对照 34 项。未用真实正式签署窗口验证。 / Independent review identified the unreported initial window state and redundant notifications during motion. The new case failed with `first report not received yet`. In `553ca6708c` only changed visibility updates the menu. Until the first report, offers remain private and unpublished. The NSH reactive runtime passed, packaged library 133/0/0, default host and NSH 147/0/4. All 17 named gates and 34 negative controls behaved as expected. No signed window was exercised.

### Debian 原生复测 / Native Debian reruns

| 提交 / Revision | 实测 / Results |
|---|---|
| `a6c2556b6b` | Core 22157/0/46，572.65 s，Linux 原 69 项通过。Shell 和通道交叉筛选 1391/0/4。配对 jq 一次通过，1.06 s。 / Core plus all 69 Linux regressions passed. The filtered selection overlaps the suite. Paired jq passed in 1.06 s. |
| `553ca6708c` | Desktop 380/0/1，打包 NSH 129/0/0，Host 2/0/0，Provider 与 IPC 187/0/4。未运行正式归档用例。 / Packaged NSH and host ran with the indicated desktop and provider suites. Signed archive acceptance was not run. |

逐名回放当时的 Core 36、客户端 1、Desktop 15、Provider 与 IPC 7、NSH 17。76 项全部匹配，删除与忽略 152 项负对照全部被拒绝。 / The local replay matched all 76 named results across Core, client, Desktop, providers and NSH. All 152 removal and ignore controls were rejected.

### Webhook 进程写入 / Webhook child writes

`4692b13b65` 让独立进程驱动在排队期间保留受限来源。旧驱动在撤权后仍写出 Send，测试子进程收到的第一帧应为编号 1 的 Shutdown。修复后，零提交的取消不占用编号。已提交的帧保留其应答，部分写入中断会结束连接，结果未知，不重放。 / The old driver wrote Send after revocation. The test child expected Shutdown as its first request with ID 1. The updated driver carries authority through the queue. Skipped writes consume no ID. A submitted request owns its reply. Interrupted partial writes retire the stream without replay.

独立复审确认 Tokio 1.53.3 的 Windows 管道可能先接受字节再由后台写入。容量为一的阻塞管道与缓冲写入器在修复前报 `flush finished before pipe drained`。修复 `9e02577345` 后刷新也受撤权与取消约束。macOS 和 Debian 各通过 5 个隔离测试。隔离测试编译实际队列和子进程驱动，安装查找以不可调用的占位函数代替。Windows 实际写入和第三方 HTTP 提交未验证，已交给后台的字节无法承诺撤回。 / Review identified asynchronous Windows pipe submission in Tokio 1.53.3. A buffered writer with a blocked one-byte sink reproduced premature success. Flush now remains guarded. Each Unix host passed five isolated cases using the real queue and child driver, with unreachable installation lookup stubs. Windows writes and external HTTP commits remain unverified. Already submitted bytes may still arrive.
