# Core 全库失败复核与测试隔离

本轮在 `595b4c8a4a`、`93c63acfda` 隔离两处 Python 测试的外部干扰，在 `9f218e0254` 为六个 Rust 测试设置私有目录。Rust 测试尚未重编，目录对照只证明故障触发条件。生产代码、预算、权限和真实探测均未更改。尚无同一提交的全库及平台清单通过记录，也没有可核验的同配置 release 套件，方案 B 的正式计时和双端验收仍待执行。

## 可复核的起点

从本地 `main` 的 `a5430e4fe6a4c8bdc7d45fb14dd905068a67ef2a` 创建 `fix/core-test-reliability`。父提交为 `ee5dd5a426` 和 `955ba4be1b`，树为 `84bc997c1c91e7d23eb78d69729cbf24f30bf2b5`。Rust 和 Cargo 1.101.0，锁文件 SHA-256 为 `25c3ab75694d4fa2b02110865a5ede0b422debd1e198bb97686f57f2b59806bc`。独立检出 `plugins` 的 `b35ad47fe8eec3196b2dee70e51eadeacf3a620c`、`skills` 的 `eaf2d59234501b91021bd826a0f8a941b7a94da3`。旧证据四份清单分别通过 460、276、99、187 项，构建记录的 22 项源文件一致。外部 FreeHand 检出不可用，未核对其运行时代码变动。

本地去敏证据在本树 `.superpowers/verification/core-test-a5430e4fe6/`，不随 Git 提交。先在该目录运行 `shasum -a 256 -c SHA256SUMS`。其中 `ci/` 保存已去除日志前缀的完整 Core 测试段或失败摘录，`ci/recheck` 记录下载摘要、计数和清单退出码。对照[上轮构建记录](RESULTS-2026-12-27-core-build.md)与[验证手册](README.md#macos-构建资源检查)。

## CI 的不同测试调用

[交接提交的 CI](https://github.com/rootazero/Aleph/actions/runs/52080974268) 使用 `line-tables-only`。[仓库契约](https://github.com/rootazero/Aleph/actions/runs/52080974162)通过。本轮本地提交没有推送或云端复跑。核对日志时按程序名从 `Running unittests src/lib.rs` 划出 Core 一次调用，去掉时间戳、颜色和分块字节序标记。保留完整测试名，校对唯一行数和通过、失败、忽略计数。遇到中止、过滤或调用歧义时不执行清单。

| 提交与作业 | 记录 | 清单 |
| --- | --- | --- |
| [7582212549 macOS](https://github.com/rootazero/Aleph/actions/runs/51989407214/job/160743902135) | 23,469 项，23,413 通过、10 失败、46 忽略 | 1 |
| [4b3b9c7fce macOS](https://github.com/rootazero/Aleph/actions/runs/52039058788/job/160903262841) | 23,469 项，23,414 通过、9 失败、46 忽略。9 项均在前一行出现 | 1 |
| [a5430e4fe6 macOS](https://github.com/rootazero/Aleph/actions/runs/52080974268/job/161037385229) | 23,469 个不同测试名，23,414 通过、9 失败、46 忽略。失败集合与 4b3b9c7fce 一致，Cargo 101。先前的 981 通过、5 忽略属于浏览器提供程序 | 1 |
| [40f549f8e5 Ubuntu](https://github.com/rootazero/Aleph/actions/runs/51968669348/job/160678267798) | 进入 23,429 项后栈溢出 | 无汇总 |
| [4b3b9c7fce Ubuntu](https://github.com/rootazero/Aleph/actions/runs/52039058788/job/160903262855) | 进入 23,508 项后栈溢出 | 无汇总 |
| [a5430e4fe6 Ubuntu](https://github.com/rootazero/Aleph/actions/runs/52080974268/job/161037385408) | 进入 23,508 项后栈溢出，SIGABRT，Cargo 101。978 通过、5 忽略属于前面的浏览器提供程序 | 无汇总 |

[工作流](../../.github/workflows/aleph-core-ci.yml#L410)的 Core 步骤仅在 Windows 和 macOS 导出 `RUST_MIN_STACK=33554432`。Ubuntu 日志中较早的 32 MiB 来自浏览器提供程序步骤，后面的 export 是条件脚本回显。Ubuntu Core 的实际线程栈容量未知。三次均在 `a_child_that_ignores_cancel_is_dropped_after_the_grace` 报错。[测试](../../src/agents/subagent_spawner/tests.rs#L1475)经过 `timed_out_child(false)` 调用 [spawn](../../src/agents/subagent_spawner/mod.rs#L394)。执行路径创建子取消令牌，于超时后请求取消并在宽限期内继续轮询。缺少 Linux 帧大小、构造与首次轮询的边界样本，无法归因于某个 future。下一步固定 32 MiB，分别测量构造前、构造后和首次轮询的进度，核对子任务释放及父令牌状态。不得以提高栈大小代替修复。

交接提交的运行最终失败。唯一的产物 `17968667114` 匹配 GitHub 摘要，解包只有 6,240 字节的 `summary.json`，无可执行文件。Worktree IPC 作业 `161037385447` 的 `Baseline.test.tsx` 使用 nsh 0.11.0，依赖需要 0.10.0。该步骤无法解释 Rust 预览用例的失败。

Panel 翻译检查报告 59 项，Swift Bridge 要求 6.4.0 而环境为 6.3.3，macOS 格式检查首处为 `desktop/linux/src/shell_auth.rs:1`。Loom 步骤到 30 分钟超时。这些文件或工具链不在本轮修改范围内。Windows 两次作业 `160903262708`、`161037385508` 同为 Shell 模型耗时断言失败。

## 已修复的测试

- [守护测试](test_build_guard.py)首次运行 13 项中有 1 项失败。真实 `lsof` 在 2 秒内没有返回，先于预设的指标采样异常触发了停止。注入写端超时重现相同的错误归因。指标和清理异常用例隔离写端发现，单独注入 `subprocess.TimeoutExpired`。两种失败均要求守护返回 75 且实际睡眠子进程以信号退出。保留真实孤儿与脱组测试。故障复测通过，最终 14 项通过。真实超时仍会停机，未证实与 PID 参数长度的关系。
- [Shell 模型测试](../sandbox/test_gateway_shell_interaction.py)以相同的单调时钟读数重现 `0 not greater than 0`。改为只在此模块的用例内指定发出与收回时的读数 100、137，断言相差 37 ns 以及重新准备后清空。保持[真实探针](../sandbox/gateway_shell_interaction.py)两处正耗时要求。相同故障注入通过。macOS 本机运行相关套件 58 项，57 通过，1 项依赖 Windows TCP 归属表。Windows-test 没有找到可用的独立 Python 解释器，未在 Windows 重跑。37 ns 是断言输入，不能作为性能样本。

## 配置与预览的判别条件

### 配置对照

五个浏览器检查经过 [gate_verdict](../../src/diagnostics/checks/browser_runtime.rs#L275)，缺配置且无需推迟保存时，[配置加载](../../src/config/load.rs#L390)尝试写默认文件。[测试拒写](../../src/config/save.rs#L39)比较的是当前 HOME 下的默认路径。投影检查的另一条候选路径是 [republish_plugin_projections](../../src/extension/projection.rs#L260) 在未安装 provider 时进入 [SkillSystem::init](../../src/skill/mod.rs#L262)，重扫后重建快照，在阻塞线程加载配置，`run_blocking_fs` 重新抛出 panic。旧程序回溯分别到达 `gate_verdict` 和 `SkillSystem::load_or_cached_config_value`，六项均在 `src/config/save.rs:43` 拒写。

本机现成 arm64 测试程序的 SHA-256 为 `ae05631be6cf68662c182dbc9d4097f5d274f2112874652667fe6499c3eebd89`，缺少可核验的构建来源。仅用它复现故障。`diagnose.py` 逐次校验摘要，在系统私有短路径运行，拒绝读取实际账户目录、联网和写入隔离范围以外的文件。每次使用独立目录，保持 32 MiB 栈和 1,024 个属性测试样本。

| 私有目录初态 | 六项各自独立运行 | 六项同进程单线程 | 六项同进程六线程 | 文件结果 |
| --- | --- | --- | --- | --- |
| 默认位置没有配置 | 6 次各失败 1 项 | 6 失败 | 6 失败 | 拒写，无默认文件 |
| 默认位置预置仅含注释的配置 | 6 次各通过 1 项 | 6 通过 | 6 通过 | 原文件内容未变 |
| `ALEPH_HOME` 指向新私有目录 | 未测 | 6 通过 | 6 通过 | 仅在重定向位置生成配置 |

18 组实际执行，另有 3 组因内存准入返回 75，均已回收临时目录。单独运行就会失败，触发本次拒写无需并发。浏览器用例沿用 [IsolatedAlephHome](../../src/utils/paths.rs#L125)。[投影用例](../../src/extension/projection.rs#L396)还要执行发现逻辑，沿用同时隔离 `HOME` 和 `ALEPH_HOME` 的 `IsolatedDiscoveryHome`。保留所有断言和默认路径写保护。

`check_fixtures.py` 在改动前因缺少守卫失败，之后确认六处首次等待前均已安装守卫，移除这六行后两份文件逐字匹配起点。`rustfmt --edition 2021 --check` 通过。独立审查指出私有目录不再依赖开发者已安装的运行时账本，且进程环境对未使用同一把锁的读者仍然可见。待重编后用私有空目录复测这六项并跑全库，另用私有已就绪账本复核浏览器路径。不能据旧程序对照认定改后通过。

### 预览所有权

三轮监听前置实验仅执行准入，`listener-1.jsonl` 至 `listener-3.jsonl` 合计 161 个样本，可用内存 49% 至 59%，三次均返回 75。`loopback.py` 没有启动，未获得本机监听或 HTTP 结果。

[预览夹具](../../src/projects/worktrees/tests.rs#L1760)两项返回 `readiness_unconfirmed`，拒绝主机用例缺少 `rejected-host` 文件。[就绪检查](../../src/projects/worktrees/preview.rs#L260)在请求前后核对进程组和独占回环监听。前置检查失败时根本不会发送 HTTP 请求。仅凭缺文件无法判断是否发生 Host 校验错误。预览主动建立新进程组，直接交给拒绝脱组的构建守护可能提前中止测试。需在能核验完整子树及回收的环境记录子进程存活、实际绑定地址、监听组、HTTP、回执与回收顺序。未延长超时、降低归属或主机约束。

## 构建与性能

本轮的 Harness 预算独立编译也停在准入，`budget.jsonl` 共 80 个样本，可用内存 53% 至 57%，返回 75。没有启动 rustc 或后续小样本实验。当前没有同提交的沙箱提供程序和子代理套件。未执行 `cargo test --locked -p alephcore --lib`、`context::budget`、修复后的定向测试或 release 构建。下次先按[手册](README.md#macos-构建资源检查)重新检查准入与子进程派生方式。

macOS 两次历史运行的峰值和停机分开统计。测试组峰值 7,931,488 KiB，152.55 秒后以 4,286,864 KiB 停机。release 组峰值 8,010,960 KiB，8.01 秒后以 7,144,288 KiB 停机。两次峰值至结束只观察到 Cargo 和单个 rustc，压力由 1 升至 2。采样无法区分编译前端与代码生成，也未记录全机其他进程的完整内存变化。没有最终链接、OOM 或历史重启原因的结论。

Debian-test 工具链一致，未找到完整程序。上次 Linux 隔离 release 达 10,217,576 KiB 时 PSI 已非零。Windows-test 的检出 `1b2acd81ff` 与锁文件不匹配。没有证明原条件已经改善，未重复大构建。下一项低成本实验是在同一小型编译输入上分别输出元数据与目标文件，交错记录 rustc 峰值、文件页与组外内存变化。仅作阶段判别，保持正式构建参数不变。

按 [benchmark.py](benchmark.py#L64) 原代码段复算，Rust 从 2,055,111 行增至 2,055,117 行，增加的 6 行均为内联测试。Harness 保持 7,028 行，距全仓目标 989,582 行还有 1,065,535 行。另计 Rust 独立测试路径 292,413 行，其他排除路径 27,688 行。生产代码增删为零，Python 测试新增 18 行、删除 4 行。未执行新的端到端计时、消融、正式回归矩阵及 Desktop/Web 操作。没有 100 倍加速或减半的新增证据。

## 保留与后续验收

保留三个互相独立的测试提交，暂不合并、推送或部署。没有保留或撤回任何性能候选。复查时从本工作树根运行 `python3 -B .superpowers/verification/core-test-a5430e4fe6/check_delivery.py`，它会核对留存的失败、配置对照、测试变更范围和链接。该脚本预期交接提交的 macOS 清单仍返回 1。

新测试程序先比较隔离前后的六项，再覆盖预览及取消，最后按平台核对完整日志。只有同提交全库、清单和可核验的 release 套件均就绪后，才恢复[实施计划](../../docs/superpowers/plans/2026-12-27-core-test-reliability.md)中的请求语义差分、交错配对、故障矩阵、完整 Harness 与 Panel 回归、Desktop IPC 和独立 Gateway 双通道及反代实测。