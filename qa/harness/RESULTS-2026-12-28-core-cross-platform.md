# Core 跨平台复核（2026-12-28）

本轮在 `22bd639e30` 上修正浏览器黄金文件的检出规则和 Harness 行数测试。两项修改后的提交为 `b31e15d4de`。尚无该提交完整 Core 全库与对应平台清单通过的记录，也没有来源可核验的匹配 release 套件。正式消融、性能比较和双端验收仍未开始。

## 两个独立的失败

### Windows 检出换行

[提供程序](../../crates/aleph-browser-provider/src/browser/page_state/build.rs)和 [Core](../../src/browser/page_state/build.rs) 用 `include_str!` 嵌入[同一夹具](../../crates/aleph-browser-provider/src/browser/page_state/fixtures/thirteen-node.golden.txt)。`bca2110592` 已删除旧副本，根目录的 Git 属性仍匹配旧位置。两个 Windows 作业都在提供程序的 `the_thirteen_node_fixture_renders_the_golden_tree` 失败。预期文本仅去除尾部 LF，留下八个内部 CR 和一个末尾 CR，足以解释 518 与 509 个字符的全部差异。

在 macOS 使用独立 `GIT_INDEX_FILE`，用 `git read-tree HEAD` 读入索引。每次用 `git -c core.autocrlf=<值> checkout-index --prefix=<空目录绝对路径含末尾斜线>/ -- <夹具路径>` 导出后按字节读取。原始两份 CI 日志分别去除控制符、分块 BOM 和时间戳，再解码断言的左右值。

| 检出版本 | `true` 字节数 / CRLF 数 | `false` 字节数 / CRLF 数 | 与两个 Windows 作业的断言对照 |
| --- | --- | --- | --- |
| `22bd639e30` | 523 / 9 | 514 / 0 | `true` 等于右值，`false` 等于左值 |
| `4ce888f113` | 514 / 0 | 514 / 0 | 两种导出都等于左值 |

`4ce888f113` 把 [LF 规则](../../.gitattributes)移到现用目录，保留渲染器、夹具和断言。两次导出的 SHA-256 均为 `f3ebb0843001f70c9bd9cae247c7fa42be2c06b32b9466b42742c53d78d70449`。[仓库检查](../../scripts/check_repo_contracts.py)在旧规则下退出 1，修正后退出 0。私有索引将夹具移到含空格和中文的目录时，脚本报出新路径，恢复后通过。脚本检查所有 Git 跟踪的 `*.golden.txt` 属性，内容验证另用字节对照。未在真实 Windows 或本机重编提供程序，定向用例和完整库仍待复测。

### Harness 冻结行数

[仓库契约作业](https://github.com/rootazero/Aleph/actions/runs/52147704712/job/161251139706)中两项通过、一项失败，退出 101。`a7460d2d8e` 在 [think.rs](../../src/harness/agent/think.rs) 将事件错误提前传播，新增两行、删除三行。相对 `f4335ce061`，清单内只有这个文件改变。独立核对 23 个文件得 7,027 行，原冻结值仍为 7,028。`b31e15d4de` 仅将[测试常量](../../src/harness/tests/budget.rs)下调一行，严格相等、依赖检查和运行时预算保持原样。

Debian 上已有的 23 个文件及预算测试与本地起点的摘要相同。首次准备独立编译时发现外部 `cargo` 和 `cc1`，退出 75。之后 42 次双机采样均有外部编译进程，未中断他人任务。macOS 两次独立编译也均未获准启动。`rustfmt --check` 和源码计数通过，修正后的 Rust 三项测试仍未实际运行。

## 按提交核对 CI

[交接提交的 Rust Core](https://github.com/rootazero/Aleph/actions/runs/52127445286) 与[实际起点的 Rust Core](https://github.com/rootazero/Aleph/actions/runs/52147704777) 均取第 1 次尝试。以下为 2026-12-28 02:56（UTC+8）查询的快照，两个作业集合均早于本轮修复。CI 调试配置为 `line-tables-only`，本机守护设置为 0。

| 平台或作业 | `f4335ce061` | `22bd639e30` |
| --- | --- | --- |
| Windows | `161186169693` | `161251139821` |
| Ubuntu | `161186169514` 提供程序 978 通过、5 忽略。Core 声明 23,508，只有 487 个不同名称结束，486 通过、1 忽略。取消测试栈溢出，SIGABRT，无汇总 | `161251139729` 仍在 Run tests |
| macOS | `161186169793` 仍在 Run tests，未取得完整日志 | `161251139760` 取消 |
| Worktree IPC 与 Gateway | `161186169799` 的 `nsh test Baseline.test.tsx` 退出 1。归档 `17988141186` 摘要匹配，仅有 `summary.json`，`complete=false` | `161251139844` 取消 |
| 仓库契约 | [通过](https://github.com/rootazero/Aleph/actions/runs/52127445162) | Harness 行数失败 |

两个 Windows 作业的 Shell 均通过 57 项，跳过一项 POSIX shell 测试，原零耗时用例通过。浏览器提供程序均为 961 个不同名称，955 通过、1 失败、5 忽略，Cargo 退出 101，未到 Core。清单检查器的 5 项自测通过。以上日志均不符合完整 Core 清单输入条件。

两版 Loom 均在 30 分钟超时。Panel 翻译检查分别有 59、119 项。交接提交的 Swift 需要 6.4.0，运行器为 6.3.3。旧 Ubuntu 与新 Windows 格式检查的首处均为 `desktop/linux/src/shell_auth.rs:1`。[旧 Security Clippy](https://github.com/rootazero/Aleph/actions/runs/52127445264/job/161186169771) 首错是 `shared/protocol/src/team_usage.rs:43` 的 `bool::then` 闭包。[旧 Rust Doctor](https://github.com/rootazero/Aleph/actions/runs/52127445176) 和[新 Rust Doctor](https://github.com/rootazero/Aleph/actions/runs/52147704747) 均报告模块解析不完整。上述结果均未用于判定本轮修复成功，未修改相应生产文件或工具链。

## 编译阶段与环境

从本地 `main` 的 `22bd639e30` 建独立工作树。相对交接版本已有 183 个文件变化。Rust/Cargo 1.101.0，锁文件和两个子模块与交接一致。五组本地归档 1,315 项摘要复验通过。输入清单 113 项中 14 项已变化，旧摘要可在交接提交复原。FreeHand 外接检出不可用。本机找到的旧 arm64 测试程序摘要仍为 `ae05631be6cf68662c182dbc9d4097f5d274f2112874652667fe6499c3eebd89`，缺少构建来源，未用于新版本验收。Windows 测试机已有检出和锁文件不匹配。

macOS 守护首次以可用内存 57% 拒绝图谱更新。升至 60% 后，`GRAPHIFY_MAX_WORKERS=1 graphify update .` 在守护下无 AI 增量更新成功，峰值 6,029,376 KiB。对照源码核实了 16 个节点的位置。图谱工具缺少 `pypdf`，两份研究 PDF 另用 `pdftotext` 提取。随后编译独立预算测试时可用比例为 48%，守护退出 75，未启动 rustc。回环探针首次也因可用比例 53% 未启动。

Debian x86_64 在临时 systemd 控制组实测 `memory.max=10737418240`、`memory.swap.max=0`，使用 4,200 个函数的同一合成输入，以 `rustc --edition=2024 --crate-type lib -C debuginfo=0` 交错运行。36 条记录中系统可用比例最低 92.23%，内存 PSI 的 some、full 两项 avg10 始终为零。组外 RSS 合计在 1,398,816 至 1,399,128 KiB 之间，该合计可能重复计算共享页。

| 执行顺序 | 输出 | 每秒采样峰值 KiB | `wait4` 进程峰值 KiB | 退出码 |
| --- | --- | ---: | ---: | ---: |
| 1 | metadata | 266,204 | 271,996 | 0 |
| 2 | obj | 784,896 | 885,388 | 0 |
| 3 | obj | 686,880 | 873,504 | 0 |
| 4 | metadata | 186,836 | 276,052 | 0 |

同类输出各自摘要一致。目标文件编译峰值更高，逐秒采样在这四次都漏掉了短峰。样本不含完整 Core 或最终链接，无法证明原构建停止的具体原因，也不足以支持原参数重跑。临时目录、控制组已回查。

## 关联检查与未验证项

| 检查 | 通过 | 跳过与原因 |
| --- | ---: | --- |
| 构建守护 | 14 | 0，含脱组、孤儿、采样失败及写端超时 |
| Web Node 单测 | 63 | 0 |
| Shell Python | 57 | 1 项依赖 Windows TCP 归属表。首次使用系统 Python 缺少 `websockets`，换用已装解释器复测 |
| Harness Python | 168 | 2 项需要真实 release 服务端、IPC 目录和子代理，未达到零跳过 |
| 聊天 Python | 256 | 19 项需要真实服务端、3 项需要旧版对照、2 项需要 handoff-bench。首次外层命令在 50 秒中断，保留现场后用足够长的执行窗口完整重跑 |

- 配置隔离的五项浏览器诊断与一项扩展投影尚无新程序实测。`managed_cli_path` 先查 PATH，再查私有运行时账本中的 Ready 条目。`IsolatedAlephHome` 和 `IsolatedDiscoveryHome` 只能约束遵守同一锁的参与者。仍需空目录、预置配置、独立 `ALEPH_HOME`、Ready 并发读者和回收对照。
- 三项预览测试未执行。预览主动创建独立进程组，构建守护会因脱组停止。在实证多组监管和回收前，不能用缺少 `rejected-host` 判断 Host 检查出错。下一步先记录回环监听、`lsof` 返回与进程组、HTTP 到达和回收。
- Ubuntu 的 32 MiB 环境值只在提供程序步骤得到确认。[Core 步骤](../../.github/workflows/aleph-core-ci.yml)仅对 macOS 和 Windows 条件导出。需要固定 Linux 测试栈后，分别测 `timed_out_child(false)`、`spawn` 的构造和首次轮询，保留取消、宽限期释放和父子隔离断言。
- 未执行 `context::budget`、完整 Core、平台清单、release、请求复用与语义差分、正式配对矩阵、故障注入、`session_order`、`harness/check.sh`、`tool_compat`、Panel TSX 与输入法组合测试。未操作真实 Desktop IPC、Web Gateway、TLS 反代和两次 `dual_channel.py --approvals`。未更改生产授权、会话或预算。

按 [benchmark.py](benchmark.py) 的原计数段，Rust 2,066,787 行，独立测试路径另计 305,312 行，其他排除路径 27,688 行。距 989,582 行还差 1,077,205 行。相对本轮起点生产代码增删均为零，Rust 测试增删各一行，Python 契约检查增 13 行、删 1 行，Git 属性文件增 2 行、删 19 行。不计任何端到端加速或生产代码缩减。
