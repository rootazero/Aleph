# 主线集成复验 / Integration checks

[12 月 18 日最终源码复验 / Final-source recheck](recheck/README.md) 补齐 Debian 未分片清单，并更新 Windows 编译、RDP、线上和双会话结果。The follow-up covers the final Debian binary and updates Windows build, RDP, live and dual-session results.

对照为 `83464d9b95`，候选为 `27876dc2f9`。早期结果见[上一轮](../../2026-12-16-mode-recovery/README.md)。所有计时均为毫秒。`early` 表示旧候选 `72911502b6` 对 `6194261dd5`，含主线改动。`integrated` 表示当前主线对集成后的候选。两组均为 Debian 13 x86_64、单任务、无调试符号的开发构建。

The control is `83464d9b95` and the candidate is `27876dc2f9`. The early comparison includes intervening main changes. The integrated comparison isolates this branch on the new base. Debian measurements used serial development builds without debug symbols. All times are in milliseconds.

## 授权与监听 / Authority and listeners

`da004cb378` 后，成员启动 Bash 需要单独审批。[初次矩阵](launch.txt)仅 4/66 通过。逐张核对启动与写入审批后，[第二次](stamp.txt)通过 64/66。普通请求两次均在读游标时报会话授权失效。全局 Work 且省去首次偏好写入的对照成功。保留显式 Work 后，Core 允许首次仅含模式的默认身份写入，继续比较实际授权字段。身份清空、来源或身份标识变化会撤销旧授权，恢复原值不复活旧授权。[首个修复](scope.txt)和[最终矩阵](final.txt)各 66/66，[固定消费者](consumer.txt)通过 3/3。原有拒绝、Killed、游标和 EOF 断言保留。

After `da004cb378`, member launches require a separate approval. Checking the launch and input cards independently moved the matrix from 4/66 to 64/66. Both normal runs then lost their cursor lease. Global Work without a preference write passed. Keeping explicit Work, Core now permits a mode-only first default identity stamp while checking authority fields. Clearing identity or changing its source or identifier revokes the lease even after restoration. Both subsequent matrices passed 66/66 and the fixed consumer passed three times.

`e4c9b1f385` 在[双向跨账户验证](../../2026-12-16-shell-accounts.md)后开放 Windows Desktop IPC。旧版测试 `unsupported_dual_releases_address` 在集成后稳定失败。现已删除测试专用入口，原生管道通过正式入口。TCP 被占用时 Dual 必须返回地址占用错误且不发布就绪，仅 IPC 必须完成同账户及 PID 握手。本轮没有重做跨账户或 RDP 交互验收。

Main enabled Windows IPC after the linked account checks. The old unsupported-platform expectation failed reproducibly. Native tests now use the production listener. With TCP occupied, Dual must fail without readiness and IPC-only must authenticate the account and PID. Cross-account and interactive RDP checks were not repeated.

## Debian

`linux-early.json.gz` 和 `linux-integrated.json.gz` 的测试名、忽略集逐名相同，各 22,325 通过、46 忽略、0 失败。首次重跑因临时目录已存在而未开始，改用独立新目录后以同一二进制复核两份清单再运行。两次 Core 源码分别为 `b7b00fb6e8` 和 `5fd5548356`。后续 `27876dc2f9` 删除了测试专用 IPC 路径并恢复主线监听实现，Debian 未重编该提交。测试使用临时交换文件，使用后已移除。

Both Linux inventories matched by name and ignored status with 22,325 passes, 46 ignored and zero failures. A reused temporary path prevented one launch. A new private directory and the same verified binary were used for the retry. The Linux builds precede the final restoration of main's listener code. Temporary swap files were removed.

|构件 / Artifact|SHA-256|
|---|---|
|主线 / Main|`57308c1a258be00e23bce4b7e26d73b6fb83ecd88b58e8b992098eccde924c18`|
|候选 / Candidate|`ce91dfa51a15fd2458aae65d061e54f34f484989005ab2cce78c93fd206154d2`|
|沙箱 / Sandbox|`a822718203f7fec617c258ac203b910cf5cdd68ab9ec3dd19cfc603db926f679`|
|配对测试 / Paired runner|`4e6e46effac0b9063890cc4d0796a612d0b259fc75487d781e77ecc9b18e346b`|

|路径 / Path|有效进程对 / Pairs|p50|p95|Δ p95 95% CI|
|---|---:|---:|---:|---:|
|早期 / Early IPC|20|119.255 → 187.545|183.62 → 248.71|[62.57, 69.02]|
|当前 / Integrated IPC|20|187.985 → 184.475|252.69 → 249.98|[−23.29, 15.60]|
|当前 / Integrated Web|19|193.105 → 191.850|262.03 → 259.06|[−7.64, 6.69]|

早期 Web 第 1 组 Schema 不同，拒绝配对。当前 Web 初始 17 组中，第 0 组预热，第 4、7、16 组失败，保留并追加 6 对。IPC 为四批各预热一次再测五对。当前两条路径的 p95 区间均跨零。跨主线的 IPC 回退仍在，不能归为本分支的独立影响。`*-stats.json.gz` 保留分组结果。`integrated-corpus.jsonl.gz` 有 32/32 个合格样本。旧轮恢复和中断对照均通过。早期换包 2/3，失败时 Rustup 在监听目录生成临时文件并触发额外重载，旧投影被拒绝。PATH 前置 `rustup which rustc` 所在目录后 3/3，未放宽换包断言。

The early Web comparison was rejected on a schema mismatch. Integrated Web retained warmup 0, failed groups 4, 7 and 16 and six additional pairs. IPC used four batches of one warmup and five measured pairs. Both integrated p95 intervals include zero. The cross-revision IPC regression remains visible. All 32 corpus cases were eligible. Both recovery controls passed. A Rustup temporary file triggered another reload in one early plugin run, invalidating the projection. With the installed toolchain first on PATH, all three reloads passed unchanged.

## Windows 在线复测 / Windows live replay

`live-index.jsonl` 记录同一服务端、CLI 和两个桥接脚本的哈希。`live.json` 有 16 对，每次三题，使用 `magpie/remote-magpie/codex/gpt-6.3-astra`。A 为启动脚本，B 为集成脚本。32 个进程中 5 个失败，运行时另有构建负载。两侧有效原始标签分别正确 45/45 和 42/42，观察到路由结果 47 和 41，超时 5 和 4。9 次超时中有 7 次可读到首个非空增量，均晚于 5 秒。另两次缺首增量时间。不能据此认定质量等价或提速。

The live replay pinned one server and CLI for the initial and integrated bridges. Five of 32 processes failed under concurrent build load. Correct raw labels were 45/45 and 42/42. Among 47 and 41 observed routing outcomes, five and four timed out. Seven timeouts had a measured first delta beyond five seconds. Two lacked that timestamp. These observations do not establish equivalence or speedup.

客户端 IPC 13/13。TUI 680 通过、2 忽略。系统 NSH 0.10 与项目不兼容，隔离使用官方 NSH 0.8.0 Windows x64 ZIP，SHA-256 `fb6fcd2b3822572dfbfe55170c3b1013b41209948bc19a164e53e102bd5d5761`，模式模块 7/7、应用筛选 17/17。Python 模式 81/81、目录 21/21，Capability 接线通过。

Client IPC passed 13/13. TUI passed 680 with two ignored. The isolated NSH 0.8.0 CLI matched the project, passing seven module tests and 17 application tests. The system 0.10 CLI was incompatible. Python mode and directory suites passed 81 and 21 tests and the wiring audit passed.

## 构建与失败记录 / Build and failure records

`Cargo.lock` 的 Git / Debian SHA-256 为 `3d5001899877cb85285b4bce92d5a6aac90e9709d7e39d8f2722cbcdcfa0ace9`，Windows 工作副本为 `a48c5fc34bdddc8d5c74a3d29d13604ab6786bee4a400776cbf37382d16d7d37`。独立检出的 `plugins`、`skills` 均与 Git 链接一致，分别为 `b35ad47fe8eec3196b2dee70e51eadeacf3a620c`、`eaf2d59234501b91021bd826a0f8a941b7a94da3`。两端使用 `CARGO_BUILD_JOBS=1 CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 RUST_MIN_STACK=134217728`，Cargo 使用 `--offline --locked`。三个临时交换文件均已移除。线上进程 01-B 等待消息超时，03-B、04-B、07-A、11-B 握手超时。Windows-test 复查一次在 SSH 建连时关闭，一次超过 25 秒，缺少 RDP 前台交互证据。

The lockfile hashes above distinguish repository bytes from the Windows checkout. Both independent plugin and skill clones matched their gitlinks. Builds used the listed environment and locked offline dependencies. All three temporary swap files were removed. Live trial 01-B exceeded the message deadline. Four other trials failed the handshake. Windows-test closed one SSH connection and another check timed out after 25 seconds. Interactive RDP foreground evidence remains missing.

## 复算 / Recompute

在仓库根使用下列命令。生产行数见 `sizes.json`，同主线变更并集 9,268 → 9,401，固定 57 个文件 26,082 不变，Core 加共享协议 577,955 → 578,088。没有达到减半或 100 倍目标。

Run from the repository root. Production counts grew by 133 lines against current main. The fixed 57 files were unchanged. Neither stretch goal was reached.

```sh
D=docs/superpowers/runs/2026-12-17-windows-acceptance/integration
PYTHONPATH=qa python -B -m mode_round2.report "$D/integrated-desktop.jsonl.gz"
PYTHONPATH=qa python -B -m mode_round2.report "$D/integrated-web.jsonl.gz"
python -B -m unittest discover -s qa -p 'test*mode*.py'
python -B -m unittest discover -s qa/project_cwd -p 'test_*.py'
python -B scripts/capability_wiring_audit.py
git diff --check 83464d9b95 HEAD
```
