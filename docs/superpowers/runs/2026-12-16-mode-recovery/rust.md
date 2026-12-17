# Debian Rust 验证 / Debian Rust validation

启动版 `9b4680d629` 加 `729e45659a` 的实现和测试差异，使用独立工作目录与真实非提权 UID。以下是[首次运行](candidate/debian-workspace.jsonl.gz)，含每个程序的 SHA-256、三个命令的退出码、输出摘要和用时。保留各次结果，未以复测覆盖失败。Core 单元测试另计。

The build used an isolated checkout of `9b4680d629` with the candidate implementation and test changes through `729e45659a` under the real unprivileged UID. [First runs](candidate/debian-workspace.jsonl.gz) include executable digests, command exits, elapsed times and output hashes. Retests are separate. These counts exclude Core unit tests.

|范围 / Scope|通过 / Passed|失败 / Failed|忽略 / Ignored|
|---|---:|---:|---:|
|Core integration, default|825|2|8|
|Core integration, test-helpers|114|0|10|
|Other workspace packages|5,469|2|24|
|Core rustdoc|30|0|72|
|Other rustdoc|21|0|14|
|Total|6,459|4|128|

160 个默认目标，10 个辅助目标，102 个其他程序，另有 Core 和 36 组其他文档清单。辅助组的 `plugin_lifecycle_roundtrip` 是独立程序，退出 0 且 `VERDICT: PASS`，未作为 libtest 用例计入。Panel Rust 27 通过，TUI 681 通过、2 忽略。R10 预算测试 3/3。首次解析遇到 rustdoc 合并编译计时行，验证器报错。限定忽略该格式后，从原始清单和运行输出重新核对 36 组均匹配。

The 160 default targets, ten helper targets and 102 other executables were enumerated separately from Core rustdoc and 36 other rustdoc lists. The standalone helper `plugin_lifecycle_roundtrip` exited zero with `VERDICT: PASS` and is excluded from the libtest counts. Panel Rust passed 27, TUI passed 681 with two ignored. R10 passed 3/3. The first verifier rejected a merged rustdoc timing line. A narrow parser correction verified all 36 original groups without rerunning them.

[逐名忽略清单](candidate/debian-ignored.json)覆盖 15 组、128 项，逐组核对原始清单 SHA-256 和计数。其中 86 项来自 rustdoc，8 项来自默认集成，10 项来自辅助集成，24 项来自其他程序。配对 Panel 用例在单独的 Linux 矩阵中显式运行，仍保留原始忽略状态。Core 单元测试另有 [46 项](candidate/core20.json)。未执行的外部服务、桌面和发行资产测试不计通过。

The [ignored inventory](candidate/debian-ignored.json) preserves 128 entries across 15 groups verified against the source list hashes and counts. It includes 86 rustdoc entries, eight default integration tests, ten helper tests and 24 tests in other executables. The paired Panel case ran separately in the Linux matrix. Core lists [46 more](candidate/core20.json). Unexecuted service, desktop and release-asset cases remain excluded from passes.

## 无交换空间时的构建失败 / Build failures without swap

[内核记录与编译日志摘要](candidate/oom.log.txt)显示，Debian-test 在 13,915 MiB 内存、零交换空间、单作业条件下，6 分片的第 4 号、12 分片的第 8 号和整库分别在匿名驻留内存 13,338,344、13,327,528 和 13,372,352 KiB 时被内核终止。三次包装进程均退出 143，均没有运行测试。整库类型检查结束时 rustc 已报告 12,533 MB。启动版 22,282 个测试、46 个忽略项仅用于对照。这三次均未执行候选的固定消费者、同刻就绪的截止与取消优先级及在途插件替换测试。

[Kernel records and build log digests](candidate/oom.log.txt) show OOM kills on Debian-test with 13,915 MiB RAM, no swap and one build job. Shard 4 of 6, shard 8 of 12 and the unfiltered build reached the anonymous RSS values above. All three wrappers exited 143 before any tests ran. Rustc already reported 12,533 MB at the end of type checking in the last build. The startup inventory of 22,282 tests including 46 ignored is a reference only. These attempts did not exercise the candidate fixed consumer, simultaneous cancellation and deadline priority, or in-flight plugin tests.

## Debian Core 首轮 / First Debian Core run

[完整清单核对](candidate/debian-core.json)使用未分片的测试程序，构建耗时 37 分 13 秒，执行耗时 1399.28 秒。22,291 个名称逐一匹配，22,236 通过、9 失败、46 忽略，退出 101。使用授权的 24 GiB 临时交换文件重试后构建成功，随后已核实交换文件移除。另显式选择配对固定消费者，3/3 通过，未从忽略项中扣除。取消与截止同时就绪、审批中替换、派发前替换及发布者屏障均通过。

[The unsharded run](candidate/debian-core.json) built in 37m13s with authorized temporary swap, subsequently removed. All 22,291 names matched. In 1399.28s, 22,236 passed, nine failed and 46 were ignored, exit 101. The paired fixed consumer passed three separate explicit runs. Cancellation priority, replacement during approval and before dispatch, and the publisher barrier passed.

- 两项套接字测试仅改变 `HOME` 长度，56、41、41、56 字节各自退出 101、0、0、101。长路径均报 `SUN_LEN`。分别改变 `TMPDIR` 和 `ALEPH_HOME` 未解决。分片程序现将 `HOME` 也置于短根目录。 / Both socket cases failed, passed, passed and failed at the listed home lengths. Changing just the temporary or data directory did not resolve `SUN_LEN`. The runner now places home under the short root too.
- 两项插件元数据缓存和两项 SSH 配置快照失败。独立文件系统对照中，200 次等长改写并还原修改时间，198 次 inode 变更时间不变。195 次删除目录项未改变目录时间和大小。该对照说明元数据可能无法区分变化，不能证明每次失败的具体原因。 / Two manifest and two configuration snapshot tests failed. Of 200 same-size rewrites with modification time restored, 198 retained inode change time. In 195 deletions the directory times and size stayed constant. This shows ambiguity in metadata, without establishing every failure's cause.
- 三项新增在途插件断言错误地要求旧输出交付。处理器完成与交付授权分开验证，生产租约检查不变。 / Three new assertions incorrectly expected the old result to be released. Test handler completion separately from output authorization. Production lease checks remain unchanged.

## Debian Core 复跑与 Windows Panel / Debian Core rerun and Windows Panel

[复跑记录](candidate/core20.json)对应 `72911502b6`。Debian-test 完整编译 40 分 16 秒，执行 1,412.64 秒，进程退出 0。逐名比对 22,297 项，22,251 通过、0 失败、46 忽略。相对首轮增加六项快照测试。原九项失败均通过。复跑后已核对临时交换文件移除，交换空间恢复为零。Windows 本地 `nsh` 逐条记录 7 项会话模式和 17 项应用测试，两个进程均退出 0。首轮构建计入耗时，不能作为应用响应速度。

[Results](candidate/core20.json) for `72911502b6` include a 40m16s Debian-test build and a 1,412.64s unsharded run with exit zero. All 22,297 names matched, including six new snapshot tests. The run passed 22,251 with no failures and 46 ignored. All nine previous failures passed. Cleanup removed the temporary swap file and restored zero swap. Windows `nsh` listed seven session mode and 17 app tests, both processes exiting zero. The first duration includes compilation.

```bash
nsh test interfaces/panel/modules/chat/sessionModes.test.ts
nsh test interfaces/panel/App.test.tsx --filter mode
```

## 快照复验成本 / Snapshot verification cost

Debian-test，单作业 dev 测试程序。A 为[首次完整运行](candidate/debian-core.json)的程序，B 是 `72911502b6`，SHA-256 `9ac9e06eec9520e2b8cc80c1631a8f8005e692425b44aea1a762bbf37c6c31b8`。每种规模预热 1 对，交替运行 16 对，每次检查包数和夹具哈希。[同程序对照](candidate/manifest-aa.jsonl)和[前后对照](candidate/manifest-ab.jsonl)均保留冷、热及新实例记录。表中只统计热缓存，配对差取每对 B−A 的中位数。单位为毫秒。

Debian-test used single-job dev test binaries. A was the first full run above and B was built from `72911502b6`. Each size had one warmup pair and 16 alternating measured pairs with package count and fixture hash checks. The linked A/A and A/B records include cold, warm and fresh results. The table reports warm medians and median within-pair differences in milliseconds.

|包数 / Packages|A/A 差 / Delta|A|B|B−A|B 复验读取 / Reads|
|---:|---:|---:|---:|---:|---:|
|8|−0.010|0.782|1.206|+0.428|17|
|64|+0.008|5.970|9.158|+3.278|136|

两种规模各 16 对全部变慢。读取和元数据检查增加，原有解析读取仍为零。此项测量的是插件清单缓存，不能直接外推到用户首响应。8 轮定向复测每轮 201 通过，1 忽略，名称和状态一致。配对 Shell 固定消费者另跑 3/3 通过。

All 16 pairs slowed at each size. Verification added reads and metadata checks while parsing reads stayed at zero. This measures manifest caching only. Eight focused runs each passed 201 with one ignored, matching names and outcomes. The separate paired Shell consumer passed 3/3.

## 四个失败的对照 / Four controlled rechecks

[实测记录](candidate/debian-rechecks.json)中 `vis12`、`vis13` 用原依赖指纹重新链接单个测试，核对清单与忽略项，Core 库 SHA-256 `15851f866144def929ed15968014b945f1252fe266eeb675d2e155458dd7ec50`。 / [Rechecks](candidate/debian-rechecks.json) used the original dependency fingerprints and Core library digest above, relinking only individual tests and comparing both inventories.

- `plugin_visibility` 漏掉项目实例信任。复用精确选择器后，原可见性及跨目录拒绝断言连续通过两次。首次重链 Panel 测试缺少 `panel_http/common.rs`，补齐后 `panel_project_rpc` 连续通过两次。 / The fixture omitted trust for each exact project instance. Visibility and cross-project denial passed twice with the shared selector. Restoring a missing Panel test include allowed both Panel RPC rechecks to pass.
- `session_ui_readiness` 的错误帧先于排队票据释放。仅当被取消票据仍排在唯一后继之前时，让出执行权，保留原 15 秒总限时和后继断言。单例两版各 20/20。首次整组另见一次普通消息请求数 2 对 1，原因未定。`repeat13` 漏设栈大小，两版共 16 次栈溢出。恢复 `RUST_MIN_STACK=134217728` 后，`repeat14` 整组交替运行 8 对，原版 2/8，修改后 8/8，六次失败均为原第 1007 行。 / A visible error could precede ticket release. Yield only while the cancelled receipt immediately precedes the sole successor, retaining the 15-second bound. Both versions passed 20 isolated trials. One earlier full run also counted two ordinary sends instead of one, cause unresolved. Omitting the configured stack caused 16 aborts. With the stack restored, eight alternating full-suite pairs passed 2/8 before and 8/8 after. All six failures were the original line 1007.
- `aleph_logging` 的目录断言要求 `.aleph`。同一程序在自定义数据目录两次 23/24，在 `.aleph` 两次 24/24。生产函数支持自定义目录。 / The test expects a `.aleph` component. The same binary passed 23/24 twice with a custom directory and 24/24 twice with `.aleph`. Production accepts a custom path.

  复现旧断言后，测试改为精确核对自定义目录及默认后缀。按原依赖指纹重新链接，两个清单与原版相同，自定义、未设置、显式 `.aleph` 三组各 24/24。 / After reproducing the failure, the test now checks the exact custom location and the default suffix. The relink used the original dependencies and matched both inventories. Custom, unset and explicit `.aleph` each passed 24/24. SHA-256 `bf9c7d39e0f9dbf3556158ccdaf8bcc305f933eafac6cd11a7e9e28a7ecc5ea6`.
- `aleph_client` 的套接字临时目录经由可组写的 `.worktrees` 祖先时两次 84/85，换成用户私有的短路径两次 85/85。路径长度也变化，不能据此独立归因。未改共享权限或生产校验。 / The client passed 84/85 twice under a group-writable ancestor and 85/85 twice under a short private path. Length also changed. No shared permissions or product checks were modified.

在可信用户目录下指定尚不存在的短路径。构建目录单独指定，使用可执行的原生 rustc、cargo 和经核验的 FFmpeg。 / Supply a fresh short path under a trusted parent, a dedicated target, native toolchain binaries and verified FFmpeg.

```bash
export CARGO_BUILD_JOBS=1 CARGO_INCREMENTAL=0 RUST_MIN_STACK=134217728
export CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0
export ALEPH_QA_TMP_ROOT="$PRIVATE_ROOT/ws" PYTHONPATH=qa
python3 -B -m mode_round2.workspace "$OUTPUT" --batch 10
```
