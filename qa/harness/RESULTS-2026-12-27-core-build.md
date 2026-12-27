# Core 单次构建的内存与测试记录

本轮未取得完整的 Core 测试通过记录或可用于双端验收的服务端。已定位本机测试编译峰值的主要进程。现有证据支持保留生产读取、预算、授权和输入法行为。没有上线改动。

## 对照与来源

从本地 `main` 的 `4b3b9c7fce2215e8aa924cbef3aa1339c649a9ec` 创建 `perf/core-build-resources`。对照[上轮记录](RESULTS-2026-12-27-core-ablation.md)时，实验起点 `40f549f8e5` 之后的请求组装、思考循环和聊天代码有变，本轮重取当前源码。`Cargo.lock` 的 SHA-256 为 `25c3ab75694d4fa2b02110865a5ede0b422debd1e198bb97686f57f2b59806bc`。本树的 `skills` 和 `plugins` 是独立签出，分别核对到 `eaf2d59234501b91021bd826a0f8a941b7a94da3` 和 `b35ad47fe8eec3196b2dee70e51eadeacf3a620c`，均干净。外层 `git submodule status` 的减号不能证明内容已就绪。

本机 Apple M3、36 GiB、macOS 27.3.1、`aarch64-apple-darwin`、Rust 与 Cargo 1.101.0，链接器版本 27200。具体工具版本和构建输入见证据 `input.txt`。[构建脚本](../../build.rs)还跟踪 VERSION、技能、插件、Web 包和服务端的 Info.plist。默认功能集合为空，未裁剪依赖。未发现可复验的同配置成套产物。Windows 测试机上的检出为 `1b2acd81ff`，锁文件不同。Debian 测试机无交换，已验证临时 cgroup 的内存上限和零交换上限，首次准入见外部构建后退出，未在该机启动 Core，临时目录已清理。

## 复验和峰值

[资源手册](README.md#macos-构建资源检查)给出硬限制。每个新目录保存 `samples.jsonl`、`output.log`、`result.json`。`runs.json` 汇总首个错误、峰值与末次成功采样，`commands` 对应实际命令。RSS 是各进程常驻集之和，共享页可能重复。文件页为全机值。采样间隔约一秒，无法证明极短进程从未出现。

先用 `small.sh` 生成 4,200 个函数，按默认、调整、调整、默认顺序编译同一输入。`/usr/bin/time -l` 的最大 RSS 分别为 818,249,728、646,348,800、646,430,720、845,758,464 字节。调整仅设 `_RJEM_MALLOC_CONF=dirty_decay_ms:0,muzzy_decay_ms:0`，让分配器更快释放空闲页。两组均值相差约 22%，四个目标文件的 SHA-256 相同。小样本未测得这项调整在大型编译中的净收益，及时回收也可能增加再次分配成本。

随后在 `env.sh` 中隔离缓存、工具链写入位置和临时目录，禁用包装器、调试信息和增量，Cargo 单任务。`core.sh` 中的分配器参数使下列结果仅用于诊断。测试设置 `ALEPH_TEST_SANDBOX_PROVIDER`、`PROPTEST_CASES=1024`、`RUST_MIN_STACK=33554432` 和 `RUST_TEST_THREADS=2`，运行 `cargo test --locked -p alephcore --lib`。服务端执行 `cargo build --locked --release --bin aleph-server`。重新准入仅在外部构建退场、采样修正或资源余量变化后进行。

| 尝试 | 进程组峰值 KiB | 末次压力 / 可用 / 交换 MiB | 退出与阶段 |
| --- | ---: | --- | --- |
| test1-full | 7,931,488 | 2 / 42% / 2,905.75 | 压力异常，−15。Core 测试编译 |
| release1 | 0 | 可用 59% | 未启动，守护返回 75 |
| release2 | 1,715,248 | 1 / 66% / 2,905.75 | 外部 cargo，−15，wast |
| release3 | 1,296,464 | 1 / 68% / 2,769.75 | 外部 swift-frontend，−15，依赖 |
| release4 | 2,464,128 | 1 / 67% / 1,537.88 | lsof 超时，−15，make 与 clang |
| release5 | 1,768,560 | 1 / 58% / 1,537.88 | 外部 cargo，−15，jsonwebtoken |
| release6 | 381,264 | 1 / 65% / 1,537.88 | 外部 nsh、cargo 和两个 rustc，−15，serenity |
| release7 | 8,010,960 | 2 / 44% / 1,521.88 | 压力异常，−15，Core release 库 |

`release7-server` 在连续空闲 150 秒后启动。1,326 次采样跨 1,329.84 秒，最长间隔 1.084 秒。进程组 73284 中，`rustc` 进程 81280 以 `--crate-type rlib -C opt-level=3 --cfg feature=default` 编译 `alephcore`。峰值时编译器占 7,985,200 KiB，Cargo 占 25,760 KiB。约 8 秒后压力升到 2，组内 7,144,288 KiB，文件页 5,859,408 KiB。未观察到服务端最终链接。两次 Core 停测都发生在编译库或测试程序时，内存主要由单个 rustc 持有。现有证据不支持通过调整链接器或减少并行 Cargo 任务来解决这一阶段的问题。没有同机同版本同条件的完整默认分配器对照，不能把诊断峰值与上轮未完成的峰值直接比较。

`test1-full` 的 917 次采样跨 918.6 秒。峰值时进程组 99453 中，编译 `alephcore --test` 的 rustc 进程 50623 占 7,904,640 KiB，Cargo 占 26,848 KiB。最后一次采样组内 4,286,864 KiB，文件页 5,829,520 KiB。触发停止的是全机压力。没有观测到最终链接器或测试执行，`--emit=dep-info,link` 也不足以区分编译前端与 LLVM 的贡献。不能据此宣布 OOM、解释历史重启或推算完成所需的内存。首次构建开始时守护尚未识别 `(rustc)` 这种名称，后续增加辅助检查。观察器曾遇到多行 JSON 解析错误，主采样未中断，身份另存于 `test1-full/identity`。

[构建守护](build_guard.py)用进程组、父链和仍持有专用日志的写端识别子进程。回归先复现脱组、父进程提前退出、迟到子进程、进程名带括号和清理异常等情况。`lsof` 遇到网络挂载警告，跳过阻塞式查询并核对设备号和 inode 后仍发生过超时。另测 20 次，原生查路径、全表 lsof 和只查监督者的中位耗时为 90.3、31.3 和 15.3 ms。最后一项只是缩小范围的对照。release5、6 使用启动前 PID 名册，存在编号复用空隙。现版每帧按进程年龄重新筛选，保留全表的组外编译检查和日志自检。[13 项测试](test_build_guard.py)通过，包括真实双写端排除。专用目录应保持私有，其他进程主动打开该日志写入可能被识别成任务成员。

## 同提交 CI

[工作流 52039058788](https://github.com/rootazero/Aleph/actions/runs/52039058788)使用 `line-tables-only`，和本机诊断配置分报。Ubuntu 作业 `160903262855` 进入 23,508 项测试后，`agents::subagent_spawner::tests::tests::a_child_that_ignores_cancel_is_dropped_after_the_grace` 栈溢出，SIGABRT，Cargo 返回 101。相同故障也见于旧基线作业 `160678267798`。[测试](../../src/agents/subagent_spawner/tests.rs)经 `timed_out_child(false)` 进入[子代理执行路径](../../src/agents/subagent_spawner/mod.rs)，其中有就地固定的 future。没有栈帧证据能把故障归给特定对象。未扩大测试栈或修改取消行为。Linux 缺最终汇总，未运行通过清单。

macOS 26.7.3 作业 [160903262841](https://github.com/rootazero/Aleph/actions/runs/52039058788/job/160903262841) 已取得同提交完整全库记录。首次下载遇到 TLS 连接中断，恢复后原日志 SHA-256 为 `fd9ee130b9d8a4f63c5cdb2a6bbce650f04155dd1c0d402a54d497b7144cfe59`。按首个 `alephcore` 单元测试调用提取至其完整汇总，清除时间戳、颜色和日志分块的字节序标记，核对了 23,469 个不同测试名。运行 775.83 秒，23,414 通过、9 失败、46 忽略。`Run tests` 返回 101。`python3 -B scripts/check_core_regressions.py core 160903262841.libtest --platform macOS` 对完整日志返回 1。`context::budget` 名称匹配 105 项全部通过，Ubuntu 栈溢出的用例在此通过。这些是全量中的子集，未单独调用筛选命令。忽略项和失败项分别在 `mac-ignored.txt` 和 `mac-failures.txt`。

9 项失败均出现在父提交 `7582212549` 的 macOS 作业 `160743902135` 的 10 项失败中。5 个 [browser_runtime](../../src/diagnostics/checks/browser_runtime.rs) 用例和 1 个[扩展投影](../../src/extension/projection.rs)用例触发[真实配置写入保护](../../src/config/save.rs)。浏览器诊断的 `gate_verdict` 调用 `Config::load()`，缺文件时[加载逻辑](../../src/config/load.rs)可能尝试保存默认配置。日志证实写入被拒，未证明投影用例经过同一调用路径。应先隔离这些测试的配置目录并复测，保留保护。其余 3 项来自[工作树预览测试](../../src/projects/worktrees/tests.rs)，其中两项 `readiness_unconfirmed`，一项缺少 `rejected-host` 标记。[预览](../../src/projects/worktrees/preview.rs)要先后确认监听者并检查 HTTP 就绪，现有日志无法判定哪个环节先失败。未改动这些跨子系统的行为。

该工作流中 Worktree IPC and Gateway 作业在 `nsh test Baseline.test.tsx` 返回 1，Loom 在 30 分钟后超时。产物列表中的 `worktree-summary` 只有 2,065 字节，无法提供匹配服务端。

## 保留的行为与实验边界

[原文授权](../../src/session/raw_view.rs)在读取前后验证调用方并检查分支。[SQLite](../../src/session/store.rs) 的 `raw_snapshot` 处理重置、退役见证和缺口，`query_rows` 过滤退役行。[请求组装](../../src/context/compact/request.rs)末尾重新核对版本，只有确定版本变化时才重载，不能将来源错误视为版本冲突。首尾检查之间允许并发追加和撤权，未证实有可合并的同事务读取。

[预检](../../src/context/compact/request.rs)可以不提供测量，也可能测量候选投影。[思考循环](../../src/harness/agent/think.rs)用[预算指纹](../../src/context/budget/mod.rs)判定是否重测，追加提示后重新计量。工具返回进入新请求。隔离副本更新了 `screen` 参数和 `transient_tail`，把工具计数移到计时前，从 `load_for_request` 量到标准适配器编码结束。分别记录预检调用、是否提供结果和复用时回退次数。尚无该探针本轮可执行结果，追加提示和工具后新请求也无独立样本。

`中a`、比例 3.5 的原有估算为 1，遍历次数断言先以 2 对 1 失败，隔离候选降到一次。37,752 组文本和 6,300 组拆分算术一致。真实消息差分执行 2,916 次，覆盖 6 类消息、9 种比例、46 种不同文本，分类一致。缺少包含授权、折叠、角色顺序、压力和最终编码的端到端配对。没有保留生产候选。

## 已执行的独立检查

- `scripts/check_repo_contracts.py`、`qa/harness/check.sh` 通过，Harness 预算 3 项、`tool_compat` 15 项、组合输入 10 项、Web Node 63 项、Shell Python 10 项通过。
- Harness Python 原有 156 项中通过 154 项，审批和子代理真实服务各缺一项。构建守护单独运行。聊天测试原先把回溯中的 `target/qa/isolated/` 误识别为敏感值。12 处匹配均来自路径。改用专属目录标记，保留泄漏断言。原 Swift 驱动派生新进程组被停止，按驱动输出串行执行相同前端与链接命令的副本通过 244 项，跳过 24 项，其中真实服务 19、旧版对照 3、handoff-bench 2。原始命令与副本差异见 `chat-serial.diff`。
- 沙箱 debug、子代理 release、Panel bundle 和 TSX Shell release 构建成功。子代理暂存副本与程序摘要、开发修订、macos-aarch64 和协议 1 清单一致。Shell 构建成功不代表窗口、辅助功能树或跨端状态已验证。
- `wasm-bindgen` 0.2.129 与 Web 首次构建分别遇到组外 Swift 和 Cargo。恢复空闲后 `just panel-tsx-web` 成功，生成 15.2 MB 的包，未嵌入服务端。`nsh check interfaces/panel` 无类型错误，有导出文档警告。三次 `just panel-tsx-test` 分别在 1,529、143、240 秒遇到组外 cargo、clang、nsh 与 cargo，均退出 143。另一次 `--jobs 1` 在组外 swift-frontend 出现前记录 69 项通过，未取得汇总，未计为全套通过。

## 性能与规模

两次 `benchmark.py` 统计均为 Rust 2,055,111 行、Harness 7,028 行，距历史目标 989,582 行还有 1,065,529 行。产品代码增删均为零。构建守护新增 197 行，测试增加 174 行、删除 1 行。控制程序两标签 SHA-256 都是 `ecccf5a353bfe81239e0008fcf9a7e5fed688443519ff4194f34cd944a9ee872`。`--paired` 每项每标签 20,000 次，合成历史 P50/P95 为 16,166/17,625 和 15,667/17,583 ns，只反映同程序波动。SQLite 3.50.4 内存准入 1,024 次调用、每轮一次、100 次采样，既有索引与移除索引的 P50/P95 分别为 1.327/1.466 和 65.100/67.328 ms。既有索引没有计为新增收益。

Freehand Harnesses 第 3、5.2 节的工具和历史编辑实验支持让模型选择恢复动作。外接源码不可用，未核实相对 `09a407e71f` 的变化。结合 The Bitter Lesson，保留通用能力和模型决策，由 Core 负责授权、预算、来源与审计。未增加按任务写死的策略。

## 缺失的验收

本机没有完整 Core 测试程序，未单独运行 `context::budget`。缺匹配服务端，未运行 `qa/session_order/run.sh`、两类临时目录、完整审批、故障恢复、重启和撤权矩阵。内存 SQLite 500 轮、每条 1 KiB、32 工具的主指标无有效配对。未完成独占计时、采样开关、同程序噪声、两批冷暖样本、文件与其他存储分组、正式回放、自摘要及独立复测。未运行真实计费模型。没有可报告的整体加速比。

Desktop 三种启动方式、Web 390/1100 与 TLS/反代、真实组合和手机提醒、336 token、写入与回执、两个新目录连续 `dual_channel.py --approvals` 都没有本轮有效分母。不能判定此前的禁用和辅助功能节点问题已消失。后续按[实验设计](../../docs/superpowers/specs/2026-12-26-harness-long-history-design.md)恢复。若要拆分 crate 或改变测试边界，需要单独批准。

## 复查证据

主仓三份指定归档分别核对了 276、99、187 项。本树 `GRAPHIFY_MAX_WORKERS=1 graphify update .` 无 AI 刷新得到 203,430 个节点和 497,066 条边。论文另用文本提取核对。去敏档案在本工作树 `.superpowers/verification/core-build-evidence/`，在该目录执行 `shasum -a 256 -c SHA256SUMS`。先查 `runs.txt` 和 `runs.json`，再按目录定位日志。`programs.txt` 列出可复算的程序和 Web 文件摘要。`inputs/`、`prepare.sh` 和两份重定位补丁说明如何从原始提交恢复隔离输入。归档内的路径占位符只用于复核，复跑时应另建输出目录。
