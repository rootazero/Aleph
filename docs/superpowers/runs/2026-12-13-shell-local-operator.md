# 本机操作员与受控 Shell 复验 / Local operator and supervised Shell verification

**受控 Git 已实测。本机授权尚不能交付。** 配对个人会话能在同一 Git 子进程中重复查询。安装、解锁和网页登录在默认宿主中均不可用。没有执行真实提权、写入凭据或签发外部授权。

**Supervised Git works in the tested macOS Gateway. Native consent is incomplete.** The bundled host has no verified enrollment endpoint or platform executor. No real elevation, credential write or external grant was exercised.

[原始比较与早期故障 / Prior runs](2026-12-12-shell-native-auth.md) · [补充设计 / Design](../specs/2026-12-13-shell-local-operator-design.md) · [计划 / Plan](../plans/2026-12-13-shell-local-operator.md) · [入口 / Locator](../../reference/FEATURE_LOCATOR.md)

## 权限边界 / Permission boundaries

1. [回合权限](../../../src/gateway/execution_engine/turn_permissions.rs)合并 Global → Agent → Channel。执行档位和硬拒绝仍有效。新的受控入口限个人配对 Panel。Channel 覆盖、项目覆盖、手动档位、恢复或无人值守请求不具备这条路由。没有以个人身份代替通道申请权限。
2. [Shell 授权](../../../src/gateway/execution_engine/shell_authority.rs)在实际效果发生时检查原请求、本轮及当前权限，还检查会话、设备、工作区、作业和能力代次。Git 仅接受当前问题的完整对象 ID，首次 EOF 需要单次批准。断线终止作业，重连或重启后拒绝旧输入和旧 EOF。
3. [本机交接](../../../src/gateway/desktop_capability/shell_auth.rs)还要核验安装、原请求人、绑定用途、操作员和交互会话。等待同意时不持有会话锁。发起提示、释放授权及发布结果前分别复核。操作员的同意不能扩大请求人权限。已交付而无法确认的结果为未知，不自动重试。

Global, agent and channel restrictions compose before Shell admission. The new route excludes mutable overlays it cannot revalidate. The effect rechecks the original, turn and live decisions. Local consent adds a binding and session check without granting the requester more access. Waiting releases the session lock. A lost result after release remains unknown.

## 可用性与证据 / What was exercised

| 层级 / Layer | 已核实 / Verified | 限制 / Limits |
|---|---|---|
| Core | 版本 19 到 20 迁移、重开、账户变更、重复登记及撤销，9 项存储测试。并发消费、替换证明、退役和 60 秒到期，2 项挑战测试。 | The challenge uses a test peer. No production peer currently creates a verified enrollment. |
| 本机交接 / Consent | 撤销先于提示时无启动。请求在操作员守卫内取消时阻止提示或释放。模拟宿主取得的令牌也发生取消。 | The test host observed cancellation. Closing a real OS prompt was not tested. |
| macOS | 已安装的 Aleph.app 通过完整性校验，签名为临时签名，离线资格探针未触发提示。真实 Git 与 Seatbelt 已验证。 | No matching signed release archive and platform identity. No protected machine-key enrollment or consent UI. |
| Debian | 真实 Git、jq 和 Provider 验证见前次记录。polkit 活跃，未检测到图形会话、pkexec 或 gh。 | No Linux Core end-to-end run. No trusted desktop service or native operation. |
| Windows | SSH 位于 Session 0，存在 gh 和 winget。常用安装路径未找到 Aleph 桌面程序。 | No interactive desktop verification. Git under AppContainer failed with `0xC0000142`. The new profile remains hidden. |

在三平台，Core 和 Panel 均无权自行认定桌面可信。仍缺少登记及撤销界面、受信安装对端的双向核验、受保护的安装密钥和系统账户复验、原生安装事务、密钥服务及网页登录执行器。也没有跨 Channel 的本机交接实证。正式发布包和测试账户是实机验收的前提，不能代替这些实现。

All three platforms still need a native enrollment and revocation UI, authenticated release peers, protected machine keys, OS reauthentication and the actual installer, credential and web-login executors. Signed packages and test accounts are prerequisites for native acceptance. They do not supply the missing code.

## 实际 Gateway / Real Gateway

基线 `3bd72ddd2b`，候选生产代码 `5fb02ab47d`，测试增强 `75114c09aa`。两端均用 macOS arm64、Rust 1.99.1、Cargo dev 和本机合成模型。Gateway、沙箱、Git 与进程管理均为真实路径。每个版本、模式、负载各 5 次预热、30 次计量，交替先后顺序。280 个作业含 40 次预热。并发编译影响时延。下表为基线 → 候选，每格 p50 / p95，单位毫秒。

Both builds used the same dev profile and a local synthetic model. Each workload has 30 measured trials after five warmups per mode and version. The 280 jobs include warmups. Concurrent builds affected timing. Values show baseline → candidate in ms, p50 / p95.

| 模式与负载 / Workload | 启动确认 / Launch | 首次输出 / First output | 游标读取 / Read |
|---|---:|---:|---:|
| 默认短命令 / Default short | 33.09 / 59.70 → 34.56 / 89.39 | 170.31 / 335.60 → 173.44 / 330.63 | 26.64 / 59.52 → 27.14 / 56.43 |
| 默认分段 / Default staged | 33.11 / 66.38 → 34.89 / 74.01 | 155.87 / 290.49 → 195.11 / 277.74 | 26.99 / 42.50 → 26.88 / 43.99 |
| 流式短命令 / Streaming short | 34.71 / 61.59 → 35.56 / 69.19 | 93.41 / 182.27 → 86.46 / 182.44 | 27.58 / 47.94 → 29.10 / 43.00 |
| 流式分段 / Streaming staged | 34.44 / 50.11 → 34.05 / 55.40 | 78.49 / 123.00 → 74.14 / 131.20 | 28.63 / 42.45 → 28.89 / 48.46 |

[默认](2026-12-12-shell-native-auth/enroll-default.json)和[流式](2026-12-12-shell-native-auth/enroll-streaming.json)冷启动各一次，分别为 477.27 → 444.62 和 524.10 → 443.18 毫秒。流式仅在隔离夹具内关闭个人信息检测。四组启动确认的 P95 均增加。没有证据表明整体加速。 / Cold start has one observation per mode per build. Streaming disables privacy filtering only inside this synthetic fixture. Launch P95 increased in every group. These measurements do not demonstrate a general speedup.

[Git 查询](2026-12-12-shell-native-auth/enroll5-gateway.json)同一进程返回 commit、tree、blob、tag、missing。随后 30 次查询的模型工具往返为 176.06 / 194.49 毫秒，含 Gateway，不含用户等待。跨会话及失效问题被拒绝。作业 2 在断线后终止，重连和重启都需要新作业。未绑定的安装、解锁和网页登录调用均被拒绝。[同一探针在旧版本](2026-12-12-shell-native-auth/base-discovery.json)发现 `bash`，但未发现 `git_object_type`。 / All five types and 30 measured queries used the same child PID. The baseline lacks this action. Cross-session input, stale prompts and all three unbound native selectors were refused. Reconnection and restart did not restore input rights.

[此前一次探针](2026-12-12-shell-native-auth/hidden-check.json)在重启阶段等待会话历史超时，[不改产物重试](2026-12-12-shell-native-auth/hidden-check-retry.json)及本轮均通过。超时根因未确认。 / An earlier history timeout on restart remains unexplained. Both the unchanged retry and the latest build completed.

## CLI 与失败对照 / CLI and negative controls

[三平台原始结果](2026-12-12-shell-native-auth/cli-platforms.json)来自相同的 [Python 夹具](../../../qa/sandbox/test_interaction_fixture.py)。每个平台通过 8 项，包含 6 项对话与 2 项 Git 检查。前者覆盖布尔、枚举、重复文本、UTF-8、拆行、截断、提前退出和取消。把取消替换为关闭输入后，接收方会发出 `partial boolean`，测试随即失败。Git 在 SHA-1 和 SHA-256 仓库的结果一致。首个 ID 加 UTF-8 BOM 时返回 missing，去掉后返回 commit。发布工作流已加入该夹具，未触发远端发布。

Each platform passed all eight standalone tests, including cancellation with a partial answer. Substituting EOF for cancellation failed the no-receipt check. Both Git object formats returned the same results. A UTF-8 BOM changed the first reply from commit to missing. The desktop release matrix now runs the fixture. No hosted CI run was triggered.

| 环境 / Host | Python | Git | 两种格式退出码 / Exit codes |
|---|---|---|---|
| macOS arm64 | 3.14.2 | 2.54.0 Apple Git-157 | 0 / 0 |
| Debian x86_64 | 3.13.5 | 2.47.3 | 0 / 0 |
| Windows x86_64 | 3.13.18 | 2.54.0.windows.1 | 0 / 0 |

这三组使用真实子进程和普通管道。产品没有公开通用布尔、枚举或文本输入。只有固定消费者可接收数据。[再跑五次 Gateway](2026-12-12-shell-native-auth/repeated-gateway.json)使用同一服务端、沙箱和清单摘要，五次均验证断线回收、重连与重启后拒绝旧输入和 EOF，且拒绝未绑定的三个原生动作。 / The platform fixtures use ordinary pipes. Arbitrary prompts are not a production interface. Five further runs of the same macOS Gateway and sandbox builds passed the disconnect, restart, replay and unpublished-action checks.

用临时 P-256 密钥签发测试证明，经真实验证器写入内存 SQLite 后撤销。错误数据库和撤销后延迟提交均被拒绝。将登记代次清零或把申请人换成操作员，[两种变异的失败输出](2026-12-12-shell-native-auth/enrollment-mutations.json)分别显示 `Stale` 和申请人不匹配。恢复后，直接编译相关源码的隔离套件 14 项通过。[签名到存储测试](../../../src/gateway/desktop_capability/shell_auth/enrollment.rs)位于 `shell_operator_` CI 筛选内。 / An ephemeral signer drove the actual verification and in-memory SQLite code. A wrong database and a stale proof after revocation both failed. Mutations to the epoch and requester failed independently. The focused source harness passed 14 cases after restoration.

## 复验入口 / Reproduction

在独立目录准备包含配套 Provider 的两份产物，使用新的空结果目录。运行以下命令时，`BASE` 和 `CANDIDATE` 指向各自的 `aleph-server` 文件。 / Use fresh output directories and set both variables to the server binaries installed with their matching providers.

```sh
python3 -m unittest discover -s qa/sandbox -p 'test_*.py'
python3 -m unittest scripts.tests.test_nsh_package.ReleaseManifestSelection
python3 qa/sandbox/shell_interaction.py gateway --measure-input --binary "$CANDIDATE" --out evidence/git
python3 qa/sandbox/shell_interaction.py compare --base "$BASE" --candidate "$CANDIDATE" --out evidence/default
python3 qa/sandbox/shell_interaction.py compare --base "$BASE" --candidate "$CANDIDATE" --streaming --out evidence/streaming
```

- [macOS Core 定向测试](2026-12-12-shell-native-auth/core-consent.json)先通过 675 项，扩大筛选后通过 684 项，前者全部包含在后者中。唯一忽略的 Seatbelt 写入边界测试用同一产物移入受信安装目录后单独通过。生产代码为 `5fb02ab47d`，含 `75114c09aa` 的测试改动。后加的签名到存储用例 `f2e53bcd4a` 单独在上述隔离套件中执行。未在 Linux 运行 Core，macOS 的空筛选记录在附件中。 / The expanded macOS Core run passed 684 tests including all 675 from the first selection. The single ignored Seatbelt test passed separately from a trusted installation directory. The later signed-store test ran in the focused harness only. Filters without a match are listed in the evidence. Linux Core was not run.
- Python QA 47 项通过。发行检查以临时签名清单验证三份归档，替换任意一份、替换公钥或改动已签名字节都会失败。没有使用正式签名密钥。 / All 47 QA tests passed. The release fixture rejected each archive substitution, a wrong public key and a changed manifest. No official signing key was used.
- macOS 宿主与 NSH 串行 129 项通过，4 项忽略。共享授权 11 项、Provider 与 IPC 172 项通过。Panel 完整套件 698 / 704，详情见前次记录。打包套件的 `test_microphone_is_declared` 仍失败，产物缺少麦克风用途声明。未更改音频权限。 / Host and NSH passed 129 serial tests with four ignored. Shared consent passed 11 and provider plus IPC passed 172. Six Panel failures and a microphone packaging failure remain open. Audio permissions were unchanged.

## 实现成本 / Change size

[统计脚本](2026-12-12-shell-native-auth/count_lines.py)比较 `3bd72ddd2b..26a0b2b3ad` 两端的同一组变更路径，计入注释与空行。生产 Rust 和 TSX 为 53,593 → 58,855（+5,262），测试 43,219 → 46,305，QA 219 → 2,751，构建与 CI 17,892 → 18,017，本次收据之前的文档和证据 15,015 → 16,384。 / Physical lines across changed paths including comments and blanks. Production grew by 5,262 lines. Neither a 100× improvement nor a reduction by half was achieved.
