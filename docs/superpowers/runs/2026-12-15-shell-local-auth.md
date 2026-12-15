# 本机临时授权验收 / Temporary local consent

2026-12-15 · `codex/shell-trusted-operator` · [上一阶段 / Prior evidence](2026-12-14-shell-trusted-operator.md)

开发目标是让当前操作员通过 macOS 验证一次临时硬件签名，Core 复验并只放行一次。正式签署矩阵独立保留。临时验证不需要付费开发者账号，不给 Gateway、模型、远端请求或其他用途发布权限。

The development route asks the current macOS operator to authorize one temporary hardware signature. Core rechecks and releases it once. Distribution signing remains a separate acceptance matrix. No paid developer account is required for this route. It grants no Gateway, model, remote or cross-purpose access.

## macOS 复跑 / Reproduction

在支持 Secure Enclave 的已解锁 Mac 上，使用仓库匹配的 Provider 与私有 Bridge。默认执行只核对实例互斥、缺少 Provider 时拒绝、真实 Provider 释放输入后静默签名被拒。测试副本位于用户私有缓存目录，退出时清理。首次在可组写的外置卷尝试时被安装校验拒绝，未放宽目录检查。

Use an unlocked Mac with Secure Enclave and matching Provider and private Bridge binaries. The default run checks lock contention, a missing provider and denial of silent enrollment after input release. The harness removes its private user-cache directory on exit. The first attempt on a group-writable external volume failed installation checks. Those checks remain in place.

```bash
export CARGO_TARGET_DIR="$PWD/target"
cargo build --locked -p alephcore --bin aleph-server --features local-shell-auth
cargo build --release --locked -p aleph-computer-use-provider
swift build --package-path desktop/macos/bridge -c release
bash qa/sandbox/local_macos_auth.sh target/debug/aleph-server \
  target/release/aleph-computer-use-provider desktop/macos/bridge/.build/release/AlephBridge
```

只有本人在场才在上述脚本参数末尾添加 `--authorize-once`。首次认证绑定当前账户、图形会话和新公钥。Core 获取新的输入隔离并消费放行许可。第二次系统认证后，密钥工作线程签署新挑战并独立验签。Core 复验有效性、发布结果并撤销绑定。只有收据和目标均已失效、工作线程已结束且 Provider 正常关闭时，才接受退出码 0 和 `Local key use verified and retired`。认证结果未知时不重试。命令不接收密码、私钥、设备码或令牌。

Append `--authorize-once` only with the operator present. Enrollment binds the current account, graphical login and new public key. Core reacquires input isolation and consumes the release. After fresh OS authentication the key worker signs a new challenge and verifies the signature. Core checks, publishes and revokes. Require exit 0 and `Local key use verified and retired` after receipt and target invalidation, worker exit and provider shutdown. Never retry an unknown result. This command accepts no password, private key, device code or token.

## 证据范围 / Evidence scope

- 早期示例的交互尝试在 60.02 秒后超时。示例已删除。旧 release 命令行拒绝此子命令，退出 2。第一次开发版 Core 实跑通过实例锁冲突、无 Provider 和禁止静默登记。后续本人确认的成功记录见下表。 / The early example timed out after 60.02 seconds and has been removed. The ordinary release rejected the subcommand with exit 2. The first development Core passed contention, absent-provider and silent-denial checks. The subsequent operator-present run is recorded below.
- 排队等待的密钥任务在取消后曾失去等待者。单工作线程回归先失败，改为由 Core 等待任务组清空后再关闭 Provider。Desktop 389 通过、0 失败、3 忽略，另跑两项硬件负向测试通过。9 项逐名检查及 18 个负对照在本地回放通过。系统调用若持续阻塞，未证明有固定退出上限。 / A queued key task escaped cancellation tracking. The single-worker regression failed before Core began draining tracked work before provider shutdown. Desktop passed 389 with 3 ignored and 2 additional hardware negatives passed separately. Local replay accepted 9 named tests and rejected 18 controls. There is no demonstrated upper bound for a stalled OS call.
- Debian 13 的 `python3 -IB qa/sandbox/local_debian_install.py` 以 UID 1001 在新目录内安装发行库数据包 `libexo-common 4.20.0-1`。校验发行签名、索引、包摘要、5 个数据文件及私有 dpkg 库存。曾漏检数据库内额外可执行文件。修复后拒绝 7 种变更，临时根已清理。一次安装 16.862 ms，读回 4.488 ms，仅为单次观测。未走 polkit 或 Core 安装许可。 / A fresh Debian 13 root received the pinned distribution data package as UID 1001. The probe verified the signed index, package digest, five payload files and private dpkg inventory. An extra executable in the database previously went unnoticed. All seven mutations were rejected after the fix. The root was removed. One sample measured 16.862 ms to install and 4.488 ms to verify. This did not exercise polkit or a Core installation release.
- [微信发送 / WeChat delivery](2026-12-15-shell-local-delivery.md) 和 Telegram 只用回环服务。Telegram 对带 Location 的 307 曾发送两次，无 Location 的 307 曾被当作成功。受控文本及编辑现在要求 HTTP 200、成功 JSON、会话一致及有效消息编号，编辑还需原编号一致。普通发送仍按既有策略处理重定向。回环专项连续 20 轮通过，附件后续另测。第三方提交和全部流式适配器尚未覆盖。 / Loopback checks reproduced a duplicate POST on 307 with Location and a false success without Location. Guarded Telegram text and edits require HTTP 200, successful JSON, the correct chat and a valid message ID. Edits also require the original ID. Ordinary redirects retain their prior behavior. Twenty focused runs passed. See the follow-up for attachments. External commitment and comprehensive streaming coverage remain unverified.
- Windows-test 在 07:52 UTC 返回 SSH 255，连接重置。当时未取得 RDP 会话、作业对象或 Git 终态。 / Windows-test returned SSH 255 with a connection reset at 07:52 UTC. No RDP, Job Object or Git exit evidence was obtained.

## 本人临时授权 / Operator-present run

2026-12-15 17:51:07 至 17:51:39（UTC+8），本人确认在场后，以显式交互参数运行上方脚本一次。退出码 0。脚本耗时约 31.7 秒，包含准备、拒绝对照和人工等待，不计入机器延迟。未录屏或记录凭据。CLI 代码随后提交为 `42fd2a40c8`，实跑文件以摘要为准。

The operator confirmed presence for one interactive run on 15 December at 17:51 UTC+8. Exit status was zero. The 31.7 seconds included setup, denial checks and human time. Keep it separate from machine timings. No screen or credential capture was used. The CLI implementation was committed subsequently as `42fd2a40c8`. The digests identify the actual executables.

```text
PASS instance contention and missing provider
PASS live provider and noninteractive enrollment rejection
Local key use verified and retired
```

| 程序 / Binary | SHA-256 |
|---|---|
| aleph-server | `076dc66353c51a5a6d90589099eedf3e6b5789618d844ffa3cd22e5f531403e3` |
| Computer Use Provider | `0b4fb597c1bb28e660f3c4d5b33e119bcf6d72d379064c6852bc750e10ac48d4` |
| AlephBridge | `0d119ee95562fbecaea81f351e8bd2c68e657a11e9415152835b90b8636910f9` |

独立复核确认该成功行要求控制台账户与会话有效、登记临时 Secure Enclave 公钥、Core 消费一次许可、放行后再次系统认证、签署新挑战并验签。随后 Core 复核凭据和目标已失效，收回工作任务并关闭 Provider。另查临时目录和相关进程均已消失。日志无法区分使用哪种系统认证方式。命令没有创建持久配对绑定，未覆盖 Gateway 请求、正式发行者或 GitHub 登录。

Independent review confirmed the success path requires the live console account and login, ephemeral Secure Enclave enrollment, one Core release, fresh OS authentication, a new challenge signature and verification. Core checks receipt invalidation and target removal, drains the workers and shuts down the Provider. A separate check found no matching process or temporary directory. The log does not identify the OS authentication method. No persistent pairing, Gateway request, release identity or GitHub login was established.

<a id="debian"></a>
## Debian 私有安装与取消 / Disposable installation and cancellation

复跑入口为 `qa/sandbox/local_debian_auth.sh` 和 `qa/sandbox/test_local_debian_install.py`。开发命令限定 Debian 13、固定镜像索引和缓存内的数据包。使用 `qa/sandbox/org.aleph.local-install.policy` 的单次测试后已删除临时策略。桌面修复后恢复无提示测试，没有交互允许的成功回执。原生 Core 和 Provider 在 SSH 下正确拒绝。真实私有 dpkg 安装、独立库存比对和系统总线取消分别实测，不能合算为一次图形授权成功。

Use the two QA scripts above with the pinned Debian 13 index and cached package. The temporary polkit action was removed after the live checks. Noninteractive desktop checks resumed after the desktop was repaired. Core and the Provider denied the SSH caller. The real private dpkg installation, independent inventory check and system bus cancellation were separate observations. No interactive install grant was observed.

| 复核 / Review | 修复与证据 / Fix and evidence |
|---|---|
| 取消等待排队 / Queued cancellation | 单阻塞线程占满时先超时。现在异步监听取消，批准后才排队安装。 / The original timed out with one occupied worker. Async observation now precedes the blocking install. |
| 原请求未结束 / Missing terminal reply | 原先无限等候。取消和原回复并行等待最多 3 秒，无法确认时关闭专用连接。原请求先拒绝时，取消标识可以已经失效。 / The old wait was unbounded. Wait for both responses for at most three seconds and close the private connection on uncertainty. A definitive refusal can retire the cancellation ID first. |
| Debian 13 x86_64 | `367aace9de`，2 项回归先失败。修复后 Desktop 388 通过、0 失败、3 忽略。另跑真实无交互总线 10 轮通过。22 项本地门禁通过，44 个删除与忽略负对照被拒。 / Two failures reproduced before the fix. Desktop passed 388 with 3 ignored, plus 10 live noninteractive bus runs. Local replay passed 22 and rejected 44 controls. |

两批日志分别核对 49 和 33 份 SHA-256。两个临时交换文件、两个工作根及短路径已移除。没有修改其他任务或重启系统。 / SHA-256 matched for 49 and 33 evidence files. Both swap files, both working roots and the short paths were removed. No other task was modified and the system was not rebooted.

## Debian 实桌面 / Live Debian desktop

2026-12-15 UTC，Debian 13 x86_64，源码 `157658bfa2`，Xfce 会话 52。仅从已登录桌面启动无提示检查，只截取本次终端。未传入 `--authorize-once`。复跑时在唯一解锁的图形会话中使用上述脚本，参数依次是同一次构建的 server 和 Provider。先核对临时策略与仓库一致，完成后移除本轮策略。拒绝或未知时不重放，以下每行是独立预检。

Debian 13 x86_64, Xfce session 52. The existing desktop launched the noninteractive script with server and Provider paths in that order. Only the test terminal was captured. Verify the temporary policy against the checkout and remove it afterwards. Each observation below was a fresh preflight. No consent request or installation followed a refusal.

| 观察 / Observation | 结果 / Result |
|---|---|
| SSH | 拒绝 / Refused |
| 首次桌面 / First desktop | Denied，原因未证实 / Cause unresolved |
| 独立复跑 / Fresh check | 通过，仍需本人交互 / Ready, interaction still required |
| 监测期间无会话变化 / Quiet window | 5/5 ready，4.442–4.774 s，含软件包检查 / Includes package checks |
| 会话变化 / Session activity | 3/3 拒绝放行 / No grants. Unknown, Denied, Denied |

第一段 1797350213.611–1797350218.426 内有 SessionNew（1797350218.198744），独立 SSH 在 1797350218.260 记录 sshd/tty。随后两次分别与 SessionRemoved 和 SessionNew 重叠。时间重叠不能证明每一次失败的原因。监视器覆盖所有 login1 会话，无关登录也可能中止操作。采集脚本退出 0 只说明采集完成。没有实测已弹出对话框的消失时间。

The first interval ended at 1797350218.426. SessionNew preceded the sshd/tty observation. SessionRemoved and SessionNew overlapped the other two checks. Timing alone does not establish causality. The login1 subscription can conservatively cancel on unrelated activity. The collector exited zero even on refusals. No prompt dismissal latency was measured.

| SHA-256 | Artifact / 产物 |
|---|---|
| 4dd27ea1258210f96c6a9bde41c0186112b7aa27aa9e8b3e6003c25e97776a2f | server |
| 5f4a20a3067be9954f31261a0f97d0b4f536048ce7ecf729a448966284cbf0f9 | Provider |
| c246f8318896033dc25c6f8e454b3aebdf735953a19962cd919a9fe4e77bf8f3 | desktop.png |
| 8131ed53fc543d10806f3a4f21bb305dbc5ee67319eb91c9f957136768854095 | batch.png |
| d02a2b5f39e5b283c4e593ec2c2d7d0aa75672674138968571ea82b129b54bcb | race.png |

本地 `target/operator/seat/final/out/` 共 30 项摘要一致。远端工作根、临时策略和 8+16 GiB 交换已移除。 / All 30 local evidence hashes matched. The remote task root, temporary policy and both swap files were removed.

## 配对网页与受控送达 / Paired web and guarded delivery

复跑 `python3 qa/nsh_s2_shell/run.py --web-only --approval-only --server SERVER --web WEB --node-modules MODULES --viewport-width WIDTH --out NEW_DIR`。390 加 `--phone-alerts`，1100 使用 Chat。每种宽度分别不带和带 `--deny-approval`。每次使用新目录。 / Run each width twice with fresh output paths, once for allow and once for deny. Use phone alerts at 390 and Chat at 1100.

| 操作 / Action | 390 Alerts | 1100 Chat |
|---|---|---|
| 只允许一次 / Allow once | 1 个文件内容匹配 / One matching file | 1 个文件内容匹配 / One matching file |
| 确认拒绝 / Confirm denial | 无文件 / No file | 无文件 / No file |

键盘操作，决策前文件不存在。提前写入与拒绝后写入两个负对照均退出 1。四份 report.json 的 QA 提交均为 `2958f14979`，两个脚本哈希匹配，Gateway 退出 0，预构建 Gateway SHA-256 均为 `7036da6e2e528abcd72075fa90d20b825b7bfa1a1b35a6f71e637076702eb67b`。该提交标识测试脚本，不证明 Gateway 的构建来源。脚本模型配合真实 Gateway 和隔离工作区，未验证系统授权。旧综合流程在 More → Sessions 超时，独立流程未覆盖此导航。

Keyboard decisions followed a missing-file check. Early writes and writes after denial both failed the harness. Four reports in `target/operator/browser.2Jm2BuYj/` matched the QA revision and script hashes. The Gateway exited zero throughout. Its digest identifies a prebuilt binary with separate provenance. A scripted model drove ordinary approvals through the real Gateway. The old combined scenario timed out navigating to Sessions. These focused checks do not cover that navigation or native consent.

`723cd10977` 将键盘编辑纳入文本与媒体共用的内容核验。相同消息与路由下，正文和照片并存曾被接受。抽取当前 Telegram 源码配合已有 Core 库和本地 HTTP 服务，修复前 24/1，修复后 25/0。保留纯照片与纯文本，冲突与未知字段停止后续发送。未向第三方发送，未证明服务端最终提交。 / Guarded markup edits now share content validation. A mixed text and photo receipt for the same message and route previously passed. The isolated source harness went from 24 passes and one failure to 25 passes. Text and photo alone remain valid. Ambiguous or unknown content fails closed. The local HTTP server does not establish third-party delivery.

## 独立复审与集成边界 / Review and integration limits

- 复审指出动画回执合法地带有兼容 document。提交 `8984f3c37c` 仅在两个文件标识均相符时移除镜像字段，兼容缺失 MIME，异文件拒绝。抽取测试中移除处理后 24/1，恢复后 25/0。 / Independent review identified Telegram's legacy document mirror. Require both identifiers to match, support omitted MIME and reject unrelated documents. Removing the fix gave 24 passes and one failure. Restoring it passed all 25.
- `878550bc7b` 补录完整 Web 资源。首轮负对照等待审批标题超过 15 秒，未计通过。独立新目录 `target/operator/browser.amz948DH/` 四例通过，两负对照按预期失败，四份清单的 109 个资源逐项匹配。清单 SHA-256 为 `8f144618735ef01317c0d823d47c9a53ad8b887f88def05d7f721d285fb8be2f`。 / The first negative run timed out before the approval appeared. A fresh run passed four decisions and caught both injected writes. All 109 files matched in each manifest. The web build revision is unknown.
- `5f45f0d575` 通过共享分配器预留日志夹具编号。旧版七项并发测试 6/1，同号 4244 被另一个会话写入。原先的 JSON EOF 没有足够证据归因。 / The recovery fixture now reserves process IDs through the shared allocator. The old concurrent suite reproduced a cross-session collision on 4244. The original JSON EOF remains unattributed.

| 环境 / Host | 修订 / Revision | 通过 / Pass | 失败 / Fail | 忽略 / Ignored | 范围 / Scope |
|---|---|---:|---:|---:|---|
| macOS | 366e2f485e | 22136 | 0 | 45 | Core + 70 regression checks |
| macOS | 47428f0be8 | 22134 | 2 | 45 | Core, Telegram fixture and journal failure. Gate rejected / 门禁拒绝 |
| Debian 13 | 6f7ad97d35 | 22171 | 0 | 46 | Core + 69 applicable checks |
| Debian 13 | 157658bfa2 | 388 | 0 | 4 | Desktop. Separate live logind cancellation x3 / 另跑真实会话取消三次 |
| Windows x64 | ea958497e0 | 6 | 0 | — | Receipt 96234bc23f, MSVC Session 0 unit tests only / 独立分支收据 96234bc23f，仅单测 |

当前代码相对 `9fdc9c0fec` 的生产行数按前一阶段 changes.py 统计为 +4799/-914，净增 3885。未达减半。见上一阶段 `58688b65e3` 的同机 release 5 对预热和 30 对交替原始测量。整段短命令的首输出 p50/p95 从 134.110/232.777 ms 到 129.036/176.239 ms，增量读取从 7.723/18.630 到 8.967/12.565 ms。没有全局百倍收益。 / Production grew by 3,885 lines at 8984f3c37c. The previous release comparison used five warm-up and thirty alternating pairs. First output improved for short whole-output commands, while median incremental reads regressed. No overall 100x gain or halving was established. These are prior measurements, not a benchmark of the final tree.

正式安装、系统密钥、GitHub 网页授权在 macOS、Debian、Windows 上均未完成签署验收，仍为 0/9。不得据此打开生产入口。Windows 受控 Git 继续禁用。 / All nine signed combinations remain unverified and hidden. Windows controlled Git remains disabled.

## 12 月 16 日集成复验 / December 16 integration checks

Debian 13 x86_64 原生构建 `4dd52a296f`，Skills `eaf2d59234`、Plugins `b35ad47fe8`。Core 测试程序 SHA-256 为 `2a832688262bbcb3c1f31528545627468319246cf6a92f53c2c94eb6b6b747f5`。先列出 22,218 项，46 项忽略。49 个逐名门禁无忽略，全部通过。Shell 与通道 1,406 通过，4 忽略。配对 JSONL 通过 1 项。 / Native Debian build with pinned submodules. The test inventory contained 22,218 tests, including 46 ignored. All 49 named gates ran and passed. Shell and channel filters passed 1,406 with four ignored. Paired JSONL passed once.

| 同一二进制 / Same binary | 通过 / Passed | 失败 / Failed | 忽略 / Ignored | 秒 / Seconds |
|---|---:|---:|---:|---:|
| 归档缺 Git，PATH 缺录屏工具 / Archive without Git metadata or media tools | 22,160 | 12 | 46 | 511.62 |
| 补齐后定向 / Recording and worktrees | 30 | 0 | 0 | 8.91 |
| 补齐后全量 / Full rerun | 22,172 | 0 | 46 | 520.01 |

8 项录屏和 4 项 Git 夹具失败。将 Debian 软件包中的 FFmpeg、ffprobe 7.1.6 及依赖解包到隔离目录，恢复同提交浅克隆的 Git 元数据，核对源码差异和二进制摘要。全量使用独立网络命名空间、原用户、4 线程、PROPTEST_CASES=1024。69 项适用回归通过。收集的 33 个文件逐项通过 SHA-256 复算。 / Eight media cases and four Git fixtures failed initially. Extract Debian FFmpeg and ffprobe 7.1.6 with dependencies privately, restore shallow Git metadata at the same revision and verify the source and binary. Run with the original user in a separate network namespace, four test threads and 1,024 property cases. All 69 applicable regressions passed. All 33 collected file digests matched.

九组本地日志回放共 115 项、230 个删除或忽略负对照。仅 Linux Core 49 项使用本次全量日志，另 66 项来自前述各阶段，未运行托管 CI。独立复审再次核对 Telegram 动画兼容修复与四份 Web 资源清单，未发现新增阻塞。清单均含 109 项，摘要 `8f144618735ef01317c0d823d47c9a53ad8b887f88def05d7f721d285fb8be2f`。 / Local gate replay across nine groups passed 115 checks and rejected 230 controls. Only the 49 Linux Core checks used this rerun. The other 66 came from earlier stages. Hosted CI was not run. Independent read-only review found no new blocker in the animation fix or four matching 109-entry Web manifests. Neither real Telegram delivery nor Web build provenance was verified.

## macOS 集成与 release / macOS integration and release

`4dd52a296f` 的本地授权特性 Core 程序 SHA-256 为 `c65e859b75e47130ebb08900df21da65a0da030d72b4572c5f3260a0d6feb0dd`。全量 22,136 通过、0 失败、45 忽略，937.71 秒。原 70 项通过。按共享分配器占号后，日志并发七项共跑 12 轮，84 次通过。媒体 189 通过。Shell 与通道 1,702 通过、3 忽略。用本轮日志替代上节 macOS Core 五项后，回放仍为 115 通过、230 负对照被拒。 / Core with local consent passed 22,136 with 45 ignored, all 70 regressions, 12 rounds of seven journal cases, 189 media cases and 1,702 Shell and channel cases with three skipped. Replacing the previous five macOS Core results preserved the 115/230 replay counts.

`57665ff4b4` 仅增文档。release Gateway SHA-256 为 `161067d1762f1685d6574eeacdd6d88c41cab78302061ca31d72918ffa95b461`。可选测试 11 项通过。NSH 私有套接字双方 PID、摘要、健康检查及停机后拒绝通过。390 和 1100 像素网页各通过允许和拒绝，提前写入与拒绝后写入均被捕获。资源清单与上节一致，仍无法归属 Web 构建提交。 / This documentation-only revision supplied the release Gateway. Eleven optional tests passed, as did NSH peer identity, health and shutdown checks. Both paired Web widths passed allow and deny, and both injected writes failed as expected. Web assets matched the earlier manifest, with build revision unknown.

[原始样本 / Samples](2026-12-14-shell-trusted-operator/release-57665ff4b4.json) · [校验 / Validator](2026-12-14-shell-trusted-operator/release_summary.py) · [复跑 / Runner](2026-12-14-shell-trusted-operator/release_pairs.sh)

同机同 release 配置与 Sandbox Provider，每组 5 对预热后交替 30 对，13 项样本齐全。毫秒，p50 / p95。 / Same host, release profile and Sandbox Provider. All 13 metrics had five warm-up and thirty alternating measured pairs. Milliseconds, p50 / p95.

| 指标 / Metric | 9fdc9c0fec | 57665ff4b4 |
|---|---:|---:|
| `whole/short/launch_ack_ms` | 22.787 / 51.183 | 23.242 / 35.638 |
| `whole/short/first_output_ms` | 152.944 / 222.759 | 153.780 / 252.022 |
| `whole/short/incremental_read_ms` | 11.468 / 21.913 | 10.875 / 19.680 |
| `whole/staged/launch_ack_ms` | 22.770 / 54.754 | 23.410 / 30.792 |
| `whole/staged/first_output_ms` | 149.610 / 209.092 | 155.754 / 221.772 |
| `whole/staged/incremental_read_ms` | 11.799 / 32.723 | 11.025 / 23.009 |
| `streaming/short/launch_ack_ms` | 23.448 / 46.519 | 24.819 / 59.132 |
| `streaming/short/first_output_ms` | 79.245 / 126.673 | 81.347 / 152.178 |
| `streaming/short/incremental_read_ms` | 11.034 / 23.081 | 12.781 / 35.058 |
| `streaming/staged/launch_ack_ms` | 23.798 / 49.986 | 24.353 / 54.998 |
| `streaming/staged/first_output_ms` | 77.495 / 143.798 | 82.003 / 156.845 |
| `streaming/staged/incremental_read_ms` | 11.967 / 31.278 | 11.849 / 19.988 |
| `input/git/input_ms` | 24.538 / 77.186 | 23.259 / 121.106 |

[1 more lines in file. Use offset=14 to continue.]

单次冷就绪整段 1278.737 → 1206.441 ms，流式 225.099 → 274.390 ms。整段、流式、输入峰值常驻内存分别为 122880000、138280960、123256832 字节。四组首输出 p95 均上升，Git 输入 p95 增加，三组增量读取 p95 降低。无法证明全局加速。未分离正式身份、授权、原生创建与回收耗时。 / Single cold readiness improved for whole output and worsened for streaming. Peak resident bytes above apply to whole, streaming and input runs respectively. All four first-output p95 values and Git input p95 increased. Three read p95 values fell. No overall speedup was established. Signed identity, consent, native creation and cleanup remain unmeasured separately.

Debian 核对 33 份文件后已移除两处临时测试目录、关闭并移除 16 GiB 与 12 GiB 交换文件、移除本轮远端构建目录。经独立 SSH 再查，路径及交换条目均不存在。Windows 仅见控制台，未再打开 RDP，未验证前台和 Git 终态。 / After verifying 33 files, both short test directories, both swap files and the disposable Debian build root were removed. A fresh SSH check confirmed their absence and no matching swap entries. Windows exposed only the console. RDP was not reopened, and foreground ownership and Git settlement remain unverified.
