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

### 12 月 15 日补验 / December 15 verification

| 运行 / Run | 实测 / Observed |
|---|---|
| Debian 13 · `4692b13b65` | Core 22,159/0/46，425.30 s，原 69 项通过。Shell 与通道 1,393/0/4，逐名 38/0/0，配对 jq 1/0/0，1.16 s。三种 umask 各 2/0/0。 / All 69 Linux regressions passed. Targeted Shell and channel tests, 38 named gates, paired jq and two ownership cases per umask passed. |
| macOS · `80bf8aa2a6` | Core 22,119/1/45，865.25 s。原回归检查拒收这份失败日志。 / The regression checker correctly rejected this failing suite. |
| Windows-test · 00:54 CST | 固定 SSH 别名 30 秒超时，无法检查磁盘或取得 RDP 会话。 / The pinned SSH call timed out after 30 seconds before disk inspection or RDP discovery. |

`10186152b0` 新增两个 Unix 子进程用例。子进程确认已读取请求以后取消，迟到应答仍归原帧，下一帧得到自己的应答。写入受阻时撤权，首帧结果未知，队列中的下一帧断连，驱动回收子进程。macOS 隔离套件 7 项通过，分别移除这两处保护的变异均失败。独立复审覆盖 `9e02577345..93423556a9`，未发现阻塞项。实际 Windows 管道与第三方 HTTP 提交仍未验。

The two Unix tests in `10186152b0` synchronize with the child. After cancellation a late receipt stays with the submitted frame. Revocation during blocked submission makes delivery uncertain, disconnects the next queued request and reaps the child. All seven isolated macOS cases passed. Each of two mutations failed its corresponding test. Independent review of `9e02577345..93423556a9` found no blocker. Windows pipes and external HTTP commitment remain unverified.

macOS 失败用例将 HTTP 404 误报为限流。包装错误的随机标识 `84f282935c429cfb` 中有 `429`，旧分类器只排除了相邻数字。固定该样本后，Slot API 库复现为 287/1/0。复用已有单词边界检查后，macOS、Debian 均为 288/0/0。标准 `HTTP 404` 仍可识别，`HTTP404` 和 `status_404` 不再触发独立状态码判定。仓内未发现依赖这两种连写形式的生产者。

The macOS failure classified HTTP 404 as a rate limit because the random error wrapper ID contained 429 between letters. The fixed sample reproduced the failure in the Slot API suite (287/1/0). Reusing the word boundary check restored 288/0/0 on both systems. Standard HTTP 404 still matches. Joined strings such as `HTTP404` and `status_404` no longer count as standalone codes. No in-tree producer was found for those formats.

### Debian · `3861a76d0e`

源码提交、归档 SHA-256 及两个子模块的展开内容一致。名单最初放在测试目录上层，脚本在运行用例前退出。校验 SHA-256 后补齐路径，沿用该次 32 分 18 秒构建产生的二进制。原生网络命名空间仅隔离网络，保留 zou 的实际 UID。 / The commit, SHA-256 checks and expanded submodule contents matched. The first script stopped before running the suite because it looked for the checked list one directory too deep. After checking its digest and correcting the path, the same 32m18s build ran in a network namespace with the original UID.

- Core 22,161/0/46，420.44 s。Linux 原 69 项全部通过。Shell 和通道 1,395/0/4，包含 2 项 `shell_effect` 和 3 项 `shell_policy`。配对 jq 1/0/0，1.08 s。 / All 69 original Linux regressions passed, as did the two effect and three policy cases. Paired jq passed in 1.08 s.
- 回放 Core 40、Slot 1、Client 1、Desktop 15、Provider 与 IPC 7、打包 NSH 17。前三者分别使用本次 Core 与 Slot、前述 Linux 客户端日志，后三组使用 `553ca6708c`。81 个名称全部匹配，162 个删除或忽略的负对照均被拒绝。 / Local replay used this Core and Slot build, the earlier Linux client and the three desktop/provider logs at `553ca6708c`. All 81 names passed and all 162 removal or ignore mutations were rejected. No hosted run.
- 校验回收的运行记录后停用两份临时交换文件，等待两个 sleep 退出。核对目录、挂载和进程后仅清理本轮部署与五个短路径。复查交换为零，可用磁盘 149 GiB。 / After verifying collected logs, both swaps were deactivated. Two sleeps exited before process and mount checks and removal of the staging tree and five short paths. No active swap remained and 149 GiB was available.

### macOS · `93423556a9`

本轮 Core 的 22,169 项中，22,124 项通过，45 项忽略，0 失败，耗时 983.94 秒。原 70 项以及上次失败的 `repeating_a_genuine_failure_still_counts_as_that_failure` 通过。Shell 和通道筛选 1,382/0/3。后续 `3861a76d0e` 只改 CI 与日志回放。 / Of 22,169 Core tests, 22,124 passed, 45 were ignored and none failed in 983.94 seconds. All 70 original regressions passed, as did the previously failing refusal case. The Shell and channel filter passed 1,382 with three ignored. The next commit changed only CI and replay.

Windows-test 于 12 月 15 日 01:48 CST 再次报告 SSH 255 连接重置。没有 RDP、构建或 Git 终态证据。Debian 的 XRDP 和 polkit 服务在运行，两个已存在的 zou 用户会话均为 sshd tty，未发现 TPM 设备或 Aleph 系统服务。 / Windows-test returned SSH 255, connection reset, at 01:48 CST on December 15. No RDP, build or Git terminal evidence was obtained. Debian had active XRDP and polkit services but both pre-existing user sessions were SSH terminals. No TPM device or Aleph system service was observed.

### 清单复验成本 / Manifest verification cost

[复跑脚本 / Replay](2026-12-14-shell-trusted-operator/cache_pairs.py) 接收旧、新 Core libtest 文件及输出路径。以下是 32 个合成包，预热 5 对、交替 30 对的毫秒值，按最近秩取 p50 / p95。两侧均为测试构建，期间另一工作树在编译。 / Pass the two Core libtest binaries and output path. These are nearest-rank p50 / p95 milliseconds for 32 synthetic packages, five warm-up pairs and 30 alternating pairs. Both binaries used the test profile. Another worktree was compiling.

| 路径 / Probe | `0484e0eb26` | `93423556a9` |
|---|---:|---:|
| 冷读 / Cold | 11.331 / 22.906 | 12.658 / 23.372 |
| 命中缓存 / Warm | 2.063 / 2.905 | 3.033 / 7.311 |
| 修改一份 Skill 后重读单个包 / Single package after editing a skill | 0.357 / 0.623 | 0.400 / 0.841 |

热读 30 对的每次元数据查询均为 424 次。新实现每次还对 68 份内容复验，旧版本只检查元数据。两个版本均未重新解析清单。本次观测到热读回退。保留内容复验，防止等长替换命中旧缓存。 / Both versions recorded 424 metadata observations per warm run. Each new run also verified 68 contents, while the earlier build used metadata alone. Neither reparsed manifests on a warm hit. Warm timings regressed. Content checks remain necessary to reject same-length replacements.

### 最终 release 对照 / Final release comparison

同一台 Apple Silicon Mac、相同的 release 配置、Sandbox Provider 与工作负载。每组交替 5 对预热、30 对计入结果。13 项均收齐，没有丢弃失败的测量对。按最近秩列出 p50 / p95，单位毫秒。单次冷启动及尾部数值仅代表本次运行。 / Same Apple Silicon Mac, release profile, Sandbox Provider and workload. Each mode alternated five warm-up and 30 measured pairs. All 13 metrics were complete with no failed pair discarded. Nearest-rank p50 / p95 in milliseconds. Single starts and tails represent this run only.

| 指标 / Metric | `9fdc9c0fec` | `58688b65e3` |
|---|---:|---:|
| `whole/short/launch_ack_ms` | 18.095 / 37.666 | 19.081 / 27.210 |
| `whole/short/first_output_ms` | 134.110 / 232.777 | 129.036 / 176.239 |
| `whole/short/incremental_read_ms` | 7.723 / 18.630 | 8.967 / 12.565 |
| `whole/staged/launch_ack_ms` | 18.484 / 34.745 | 19.931 / 26.988 |
| `whole/staged/first_output_ms` | 139.589 / 175.414 | 136.431 / 167.714 |
| `whole/staged/incremental_read_ms` | 8.559 / 16.625 | 9.525 / 16.545 |
| `streaming/short/launch_ack_ms` | 22.620 / 37.396 | 23.092 / 34.320 |
| `streaming/short/first_output_ms` | 79.280 / 104.237 | 77.911 / 100.065 |
| `streaming/short/incremental_read_ms` | 11.165 / 19.934 | 11.562 / 20.153 |
| `streaming/staged/launch_ack_ms` | 23.133 / 34.036 | 23.239 / 42.040 |
| `streaming/staged/first_output_ms` | 81.137 / 102.179 | 80.250 / 111.209 |
| `streaming/staged/incremental_read_ms` | 11.718 / 19.589 | 12.251 / 17.932 |
| `input/git/input_ms` | 18.122 / 21.323 | 17.851 / 23.951 |

整段和流式 Gateway 单次冷就绪为 1583.927 → 1321.722 ms、172.719 → 161.870 ms。整段、流式、输入三组配对命令的峰值常驻内存分别为 124452864、146096128、136626176 字节。短命令整段首输出 p95 降低，分阶段流式首输出与 Git 输入 p95 上升。没有百倍加速证据。 / Single cold readiness was 1583.927 to 1321.722 ms for whole and 172.719 to 161.870 ms for streaming. Peak RSS for the three paired commands was 124452864, 146096128 and 136626176 bytes respectively. Whole short first output p95 fell. Staged streaming first output and Git input p95 rose. No 100× speedup was established.

[测量 / Runner](2026-12-14-shell-trusted-operator/release_pairs.sh) · [校验 / Validator](2026-12-14-shell-trusted-operator/release_summary.py) · [样本与构建摘要 / Samples and build hashes](2026-12-14-shell-trusted-operator/release-timings.json)

```bash
set -eu
run=docs/superpowers/runs/2026-12-14-shell-trusted-operator
bash "$run/release_pairs.sh" "$BASE_SERVER" "$SERVER" "$PROVIDER" "$NEW_OUT"
python3 -B "$run/release_summary.py" --capture-root "$NEW_OUT" --out "$NEW_OUT/timings.json"
python3 -B "$run/release_summary.py" --check-report "$run.md"
bash docs/superpowers/runs/2026-12-14-shell-authority-live/macos_optional.sh "$CORE_TEST" "$SERVER" "$PROVIDER" "$FEISHU_PROVIDER"
```

[前次样本 / Previous samples](2026-12-14-shell-trusted-operator/release-3861a76d0e.json) · `3861a76d0e`

使用前次编译的 release Gateway、两个 release Provider 和对应 Core 测试文件，三个全新临时目录均为 11/0/0，覆盖六项飞书、四项 Sandbox 和一项 Seatbelt。未放宽五秒控制时限。这不能消除早期开发构建首次预检失败的事实，也不构成正式签署安装证据。 / Three fresh staging directories using the earlier release server and providers and the corresponding Core test binary each passed 11/0/0, including six Feishu, four Sandbox and one Seatbelt case. The five-second deadline stayed in place. Earlier development first-launch failures remain on record. Release profile does not establish a signed installation.

### 复核与代码量 / Review and size

独立复审检视了 `9fdc9c0fec..3861a76d0e` 的授权条件与门禁，校验 Debian 22 份日志摘要并复跑 81 个名称、162 个负对照。未发现新增阻塞项。复审结束时本节 release 运行及服务端二进制测试尚未完成。 / Independent review checked activation and CI across the range, verified 22 Debian log hashes and replayed 81 names and 162 controls without finding a new blocker. This release comparison and the binary tests finished outside that review window.

按前述分类脚本统计同一区间，生产代码 +2,131 / −633，净增 1,498，测试 +1,693 / −39。移除早期握手流程、IRC 全局回执表与重复的数字边界扫描，共用队列提交与词边界实现。没有达到代码减半。 / The same classifier recorded +2,131 / −633 production lines (net +1,498) and +1,693 / −39 tests. The older handshake, global IRC receipt table and duplicate digit-boundary scan were removed. Queue submission and word boundaries reuse shared implementations. Code size did not halve.

### 服务端与最终门禁 / Server and final gates

`21002489cb` 仅修改测试和 CI 回放。macOS 服务端二进制先列出 166 项、忽略 0 项。两个私有登记重开测试通过，扩到全部 166 项后出现 164/2/0。基线与当前调用一致，两个旧源码断言分别漏掉语音来源，或仍认为诊断开关在末尾。按实际签名检查完整来源顺序及第七个诊断参数后，两个定向用例和全部 166 项均通过，全量 22.63 秒。隔离运行同一对断言时，把语音来源替换为 None 触发一个失败，把诊断开关写死为 false 触发两个失败，未改动样本均通过。

Only tests and CI replay changed in `21002489cb`. Both private reopen cases passed on macOS. Expanding to the 166 listed server tests exposed two stale assertions (164/2/0). The baseline and current call both pass voice and the diagnostics decision in position seven. Checking the full source order and the diagnostics argument fixed both cases. All 166 passed in 22.63 s with none ignored. Removing voice from an isolated source copy failed one assertion. Hardcoding diagnostics to false failed both. Both passed on the unchanged copy.

将四个服务端名称加入前述六组日志后，共 85 个名称通过，删除和忽略的 170 个负对照全部被拒绝。回放只验证本地日志和工作流的校验逻辑。 / Adding four server names to the previous six logs produced 85 positive matches and 170 rejected mutations. This exercises local logs and workflow checks, without running hosted CI.

本轮 release 服务端与开发版 NSH 通过私有 Unix 套接字烟测。双方文件摘要和子进程身份匹配，收到健康应答，关闭后拒绝重连。03:52 CST 再次检查，macOS 安装副本为 ad hoc，发布证据缺失，提示 0 次。Windows-test 再次返回 SSH 255 连接重置。 / The release server and development NSH passed the private Unix socket smoke test, including peer digests and IDs, a health response and refusal after shutdown. At 03:52 CST the installed macOS copy was still ad hoc with no publication evidence and zero prompts. Windows-test again reset the pinned SSH connection with exit 255.

终审确认启动测试和 85 个名称的结果。复核发现初稿制表时误把预热样本排入分位数。本表已由同一校验脚本从实测的 30 对样本直接生成。旧表触发校验错误，新表逐行匹配归档及原始记录。 / Final review confirmed the startup tests and the 85 named results. The draft table incorrectly ranked warm-up observations. The validator now renders the table directly from the 30 measured pairs. The old table failed the check. The corrected rows match the archive and raw runs.

已将表格校验加入 `repo-contracts.yml`。逐行删除或改变内容的 26 个负对照全部被拒绝。重放该工作流全部本地命令通过，未触发托管 CI。 / The repository contracts workflow now checks the table. All 26 deletion and edit mutations were rejected. Local replay passed every command in that workflow. Hosted CI was not triggered.

### Clippy 同机对照 / Matched lint check

在基线 `9fdc9c0fec` 与任务树分别运行默认配置的 `cargo clippy --locked -p aleph-nsh-shell --all-targets -- -D warnings`，两者都在 `shared/protocol/src/loop_wakeups.rs:174` 报 `large_enum_variant`。加 `--no-deps` 后，对比去除编译失败汇总的错误标题，基线 23 条、当前 20 条，当前标题均在基线中出现。默认测试构建中未使用的 Panel 和本地重启代码仍会阻断严格检查。候选本包默认库与二进制、打包配置全目标均通过。未降低 CI 要求。

The same strict default all-target check on baseline and candidate stopped at the same protocol enum. With dependencies excluded, the logs contained 23 and 20 diagnostic headings respectively, excluding compilation summaries. Every remaining heading also appeared in the baseline log. Unused panel and local restart code in the default test configuration still blocks strict linting. Package-only default library and binaries and all packaged targets passed. CI requirements remain unchanged.

<a id="macos-admission"></a>
## macOS 本机接线续验 / macOS local authorization follow-up

2026-12-15 · `98045d5cbc..677b8251c9` · [签署、打包和读回 / Signing, packaging and readback](../../reference/RELEASE.md)

**首次登记仍被拒绝，正式验收仍为 0/9。** 当前启动器创建 `ComputerUseProvider::bundled`，没有生产 `ShellAuthCapability`。空安装既没有本人的绑定，也没有可签发的用途。现有 Core 凭据名称不证明受保护消费者已就绪。不可通过配置、模拟操作员或测试签名填补这一条件。

**First enrollment remains unavailable. Signed acceptance is 0/9.** The startup path uses `ComputerUseProvider::bundled` without a production `ShellAuthCapability`. A fresh installation has neither an owned binding nor an eligible purpose. A configured credential name does not establish an authenticated consumer. Configuration, test operators and development signatures cannot supply the missing proof.

| 项目 / Work | 本轮接线及限制 / Implementation and limits |
|---|---|
| #41A / #39 | 自有 macOS 启动在已有本人绑定时，可在目录下线后走独立管理分支。校验本机已配对管理员、当前系统账户、原安装公钥及绑定代次。冷态管理不启动自动化助手，不创建密钥。 / Owned macOS launches can manage existing bindings after catalog removal. Core checks local paired admin, OS account, existing installation key and binding generation. Cold management neither starts automation nor creates keys. |
| #29 | 首次提供给模型的选项与原始发布者、代次及绑定一起保留。审批登记前再次核对。实际消费和结果发布仍须有受信执行器。 / The first model offer retains the original publisher, generation and binding. Approval registration checks them again. Execution and publication still require an authenticated executor. |
| #30 / #31 | 新安装器只处理 Aleph 自身。其他软件的 `signed_installer()` 仍返回 `Unavailable`。缺少指定密钥消费者、GitHub 正式登录和独立在线核验。 / This package installs Aleph only. The controlled software installer still returns `Unavailable`. The protected key consumer, production GitHub login and online confirmation remain absent. |
| #41B / #43 / #26 | 仅核清签署条件。Windows 固定 SSH 连接重置，未取得 RDP 或 Git 终态。没有新增第三方送达证明。 / Only the signing prerequisites were checked. Pinned Windows SSH reset without an RDP or Git receipt. No new third-party delivery proof. |

### 真实系统与复审 / Native checks and review

- 本机图形会话与审计会话一致。系统返回 `kCGSessionLoginDoneKey`，未返回 `kCGSSessionLoginDoneKey`。已安装的开发副本为 ad hoc，无固定目录收据，未找到 Developer ID Application 或 Installer 身份。没有实际签名、用户确认或密钥生成。 / The graphics and audit sessions matched. The OS supplied the login key with one S after CG. The ad hoc copy lacks the fixed-location receipt. No Developer ID Application or Installer identity was available. No production signing, user consent or key creation occurred.
- 实际 `LAContext` 无交互验证了挑战对应的动作说明和取消失效。独立复审指出隐藏窗口、代次变化、断线和身份拒绝的区别。重开只发起新尝试。关闭时不重新提交旧操作。 / A real noninteractive LAContext verified the action text and cancellation. Review distinguished hiding, retirement, disconnect and identity refusal. Reopening starts a new attempt and never resubmits the old action.
- macOS 真实套接字在对端完全关闭时，读写超时设置均返回 22，写入返回 32。先前写入错误会吞掉手动重开。修复后仅在确认挂断时改用非阻塞 I/O，读取完已有帧。空帧头前的 EOF、残帧和身份拒绝分别处理。回归连续 30 次通过。 / After full peer close, Darwin returned 22 on timeout setup and 32 on write. Manual reopen was lost. A confirmed hangup now allows nonblocking drain. Clean EOF, truncation and identity refusal stay distinct. The socket regression passed 30 consecutive runs.
- 复审后明确禁止重定位，核验四个角色的 Hardened Runtime 和签名，嵌套角色不得获得宿主权限。实际未签布局包的 14 个 BOM 成员符合所属者及权限要求。仅检查包名与版本会漏掉错误卷、位置和四处程序替换。安装读回逐个拒绝这六种差异。真实首次安装、移动副本升级、较新版本保留及正式登录仍未验。 / The package disables relocation and checks Hardened Runtime and role signatures, with no host grants on nested roles. An unsigned layout probe verified 14 BOM entries. The inventory check rejected a wrong volume, wrong location and four replaced executables missed by receipt-only matching. Signed fresh installation, moved-copy upgrades, retained newer versions and live sign-in remain unverified.

### #32 复跑 / Verification

| 产物 / Artifact | 结果 / Result |
|---|---|
| macOS `677b8251c9` | Desktop 385/0/1，packaged NSH 133/0/0。日志回放 34 项和 68 个缺失或忽略负对照。 / Desktop and packaged NSH counts are passed/failed/ignored. Local replay checked 34 names and rejected 68 missing or ignored variants. |
| macOS 包 / Package | 早期完整套件 31/0/2，含替身程序。后续 `DeveloperIdPackaging` 9/0/0，实际读回因固定位置缺失拒绝。 / Earlier packaging suite with stand-ins 31/0/2. Later DeveloperIdPackaging 9/0/0. The real readback rejected a missing installation. |
| Debian 13 `30f7ea8aed` | Core 22165/0/46，480.60 s，原 69 项通过。Shell 1399/0/4。原生配对 jq 1/0/0，1.08 s。 / Core and Shell passed, including 69 original checks and a native paired jq run. |
| Debian `eb21fd1026` | Desktop 382/0/1。回放 Core 41 和 Desktop 17，拒绝 116 个负对照。后续 Darwin 断线改动未在此构建中。 / Desktop 382/0/1. Replay checked 41 Core and 17 Desktop names and rejected 116 controls. This build predates the last transport change. |

Debian 初跑 22153/12/46。8 项缺 ffmpeg/ffprobe，4 项归档缺 Git 元数据。补齐经核对的工具及同版本浅克隆后，沿用测试二进制 SHA-256 `320c065865dd7b0a32a18956562483e3c86173f2b928c77d346929011d5f635c` 全量通过。核对 41 个收集文件，释放两份临时交换并移除任务目录。 / The first Debian run failed eight media cases and four worktree cases. Restoring the media tools and matching shallow Git metadata made the same binary pass. All 41 collected files were verified, both temporary swaps were disabled and staging was removed.

按现有 `changes.py` 分类，从 `98045d5cbc` 到 `677b8251c9` 生产代码增加 984 行、删除 213 行，净增 771 行。相对 main 净增 2269 行，未达到减半目标。 / Under the existing classifier, production changes added 984 lines and removed 213 since the previous report. Net growth is 771 for this follow-up and 2269 against main. The reduction target was missed.

macOS Core 测试构建从 `30f7ea8aed` 阶段启动，先列出用例及忽略项。定向 1695/0/3，全量 22129/0/45，973.18 s，原 70 项通过。该二进制早于后续 Desktop 修复。五组本地门禁合计 87 个通过记录和 174 个缺失或忽略负对照，未运行托管 CI。 / The macOS Core test build started at the `30f7ea8aed` stage. Listing tests and exclusions preceded 1695/0/3 targeted and 22129/0/45 full results in 973.18 seconds for the full suite. All 70 original checks passed. This binary predates later Desktop fixes. Five local gate groups accepted 87 passing entries and rejected 174 missing or ignored variants. Hosted CI was not run.

~~~bash
python3 -B qa/sandbox/replay_shell_gates.py --mac-core "$MAC_CORE_LOG" --mac-desktop "$MAC_DESKTOP_LOG" \
  --desktop "$MAC_DESKTOP_LOG" --nsh "$PACKAGED_NSH_LOG" --core "$DEBIAN_GATE_LOG"
PYTHONPATH="$PWD" python3 -B -m unittest scripts.tests.test_nsh_package.DeveloperIdPackaging
~~~

### macOS · `58688b65e3`

release 编译 47 分 39 秒。新 Gateway 和 Provider 配合前述 Core 测试程序在全新目录跑通 11 项可选用例。NSH 开发宿主用私有 Unix 套接字读到真实 Gateway 健康状态，核对双方子进程 PID 及启动前的文件摘要。关闭后旧路径拒绝连接。独立复审以 Darwin 套接字复验 7 种关闭情形，未发现断线修复中的阻塞项。此结果不包含配对后用户实际授权。上方 13 项 release 表使用本次运行数据。

Release compilation took 47 minutes 39 seconds. The new Gateway and providers passed 11 optional cases in a fresh directory with the earlier Core test binary. A development NSH host received real Gateway health via private UDS. Both child PIDs and prelaunch digests matched. The retired path refused connections. Independent review checked seven Darwin socket closure cases and found no remaining blocker in the disconnect fix. Paired user consent was not exercised. The 13 release metrics above use this run.
