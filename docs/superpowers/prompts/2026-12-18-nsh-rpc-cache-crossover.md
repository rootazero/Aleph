# 下一轮任务提示词 · NSH 调用端 RPC 回归复核

请从当前检出的 Aleph `main` 开始，作为 Rust 编译性能工程师，执行以下完整任务。用新缓存、固定路径和交叉对照判断 `09ad673019` 的客户端 RPC 抽取是否稳定拖慢 macOS 上 NSH 调用端的真实增量构建。交付可重跑工具、测试、机器证据和报告，给出保留、继续观察或提请回退的建议。未经我另行批准，不回退 RPC、不拆 Core、不改产品架构或发布配置、不合并、不推送。

## 为什么先做这一步

上轮工具与报告终点为 `b4eeca48ff`，产品测量基线为 `be07c3a554`，不能把两者当作这次 HEAD。先核对 `report.md` 第 6–12 节和 `qa/incremental_edits/summary.json`。301 个正式样本表明，三类 Core 编辑中库占服务两段探测耗时的 79.5%–90.1%。调度文件 12 次修改都还改了其他 Core 文件。授权文件 11 次中仅 1 次单改，且涉及策略锁与测试。维持现状，暂缓 `PanelRefusal::stage` 试拆和装配上移。只有出现独立拒绝原因编辑的实际需求时再评估该试点。不要把库阶段总时长当成可节省时间。

RPC 两版重编范围相同，IR 缩减没有转化为已证实的墙钟收益。NSH 调用端首轮正序、反序分别 5/7、7/7 对新版变慢，追加复核为 6/7、4/7，四组配对差中位数依次为 +0.5690、+0.3227、+0.4888、+0.1018 秒。22/28 对偏慢值得复核，但两轮均复用旧版和新版各自绑定的 target，未排除缓存、顺序和机器负载影响。优先解决这一不确定性，不重复整套 Core 矩阵。

## 起点、隔离与边界

1. 阅读仓库 `AGENTS.md`、`docs/reference/SUBSYSTEM_ROUTING.md`、`docs/reference/REDLINES.md`、`docs/reference/DEVELOPMENT.md`、`docs/reference/SERVER_DEVELOPMENT.md`、`docs/reference/DESKTOP_SHELL.md`。检查 `git status -sb`、`git worktree list`、`git log`、`git submodule status`、`cargo metadata --locked --no-deps --format-version 1`。从当前本地 main 的明确 SHA 创建独立分支和 Git worktree。保护其他任务分支、工作树、用户修改、服务、原 target、全局 Cargo 配置和原始归档。不要在用户主目录新建文件。记录磁盘、平台、资源和实际基线。
2. 先阅读 `docs/superpowers/prompts/2026-12-17-incremental-real-edits.md`、`docs/superpowers/specs/2026-12-17-incremental-real-edits-design.md`、`docs/superpowers/plans/2026-12-17-04-incremental-real-edits.md`、`docs/superpowers/specs/2026-12-17-incremental-build-design.md`、`docs/superpowers/plans/2026-12-17-03-client-rpc.md`。检查 `qa/incremental_edits/README.md`、`qa/incremental_edits/edits.py`、`qa/incremental_edits/evidence.py`、`qa/incremental_edits/run.py`、`qa/incremental_edits/analysis/report.py`、`Cargo.toml`、`Cargo.lock`、`build.rs`、`justfile`、`desktop/nsh-shell/Cargo.toml`、`desktop/nsh-shell/build.rs`、`desktop/nsh-shell/src/autostart.rs`、`desktop/nsh-shell/src/shell_operator.rs`、`shared/client/src/connection.rs`、`shared/client/src/config.rs`。上轮工具写死历史基线、版本和调度，直接执行 run 会启动全矩阵。先为新批次设计独立入口，兼容旧归档和原测试，不覆盖旧摘要。复现无需依赖本机旧目录。
3. 核实 `09ad673019^` 是 `59b61ff558`，审阅两者 connection.rs 差异并对照当前 main。若文件仍等于 `09ad673019`，只替换该文件形成旧版，证明生产代码只差 RPC 抽取。若已演进，仅在隔离副本逆向应用确认过的生产差异，保留后续修复。无法干净隔离时用历史相邻提交并标明外推限制。保持握手、并发、取消、超时、错误映射和断线不重发。Rust Core 是状态与授权唯一权威，动态能力沿用 Capability，宿主只做 I/O 与适配，复杂 UI 复用共享 Panel。

## 实验与反证

- 先写失败测试再实现。覆盖版本与缓存交叉分配、正反序、编辑方向、唯一配对键、缺项或重复、哈希不符、意外重编、锁等待、外部修改、异常恢复、证据损坏、跨批续跑及汇总。受控源码原件、唯一锚点、两种变体及 RPC 文件分别校验。独占目录并持久化事务日志，未知改动立即停机保留现场，只恢复已知状态。禁止 touch、注释、空白、回拨时间戳或 Cargo 指纹。只编译变体，不运行变体。
- 固定一个源码绝对路径，使用本轮新建、与历史无关的两个独立 target 槽位 X、Y。第一阶段 X 旧 Y 新，第二阶段 X 新 Y 旧。交换阶段只重置本轮专用构建缓存，保留原始证据，再从相同起点预构建和验证。记录每次切换成本，计时外装入版本与编辑起始态，再构建到全 fresh。不得让切换时间进入正式样本。逐阶段测两版无改动热对照各至少 7 次。
- 主场景为 `desktop/nsh-shell/src/autostart.rs` 登录项写入失败日志，沿用上轮等长 A/B 字面量。以 `shared/client/src/config.rs` 共同逻辑编辑作为传播对照。两场景均用 `cargo build --locked -p aleph-nsh-shell --features tsx-panel --message-format=json`，每阶段每场景旧→新、新→旧各至少 7 对有效正式样本，合计至少 56 对编辑和 28 次空跑。配对双方编辑方向相同，轮次交替 A→B、B→A，跨阶段平衡先后顺序。以 dep-info、变体产物和实际目标确认函数启用。若当前锚点失效，换同库安全诊断并说明可比性。不得修改 deep_link 协议、授权或控制流。
- 以 macOS arm64 原生为主要平台，尽量复用上轮 Rust/Cargo 1.99.1、Apple ld、8 jobs、dev、incremental 开、wrapper 关闭、hyperfine 2.0.0。隔离 Cargo home，离线依赖种子不含凭据，锁文件和同一份 Panel bundle 逐项校验 SHA-256。记录工具链、OS、特性、负载、磁盘和偏离条件。预构建与正式测量不并行。每个样本 hyperfine 自动预热至少一次，写入、校验和恢复放在计时外，保存分离的预热与正式 Cargo JSON、stderr、退出码、hyperfine JSON。每阶段另跑 `--timings`，用 `cargo tree -e normal` 和 `-i aleph-client` 核实传播。
- 按 package ID、target、kind 去重 `fresh=false`。热对照应为空。调用端只应重编 NSH 库和二进制，客户端必须 fresh。共同逻辑预期还包括客户端和桌面宿主。核查当前依赖后登记预期差异。检查成功结束事件、源哈希、目标完整性与锁等待。无效样本保留原因后补测，有效异常值不得删除。进度按环境、阶段、槽位、版本、场景、顺序、轮号和方向绑定，续跑从首个缺失项开始，原始证据可重新验算。

## 结论和验收

逐阶段、场景和顺序列出两版中位数、后减前秒差、百分比、前除以后倍数、逐对差及其中位数、同向数、含端点 IQR、1.5 IQR 异常和实际重编集合。分开分析槽位、时间顺序、编辑方向与版本效应。不要把两个中位数的差当作配对差中位数。仅当交换后两个阶段各自的正反序均至少 6/7 对变慢、配对差中位数同向且超过对应两版空跑 IQR 较大值，再结合编辑离散度、修改频率和实际秒数判断是否提请回退。若信号跟随槽位或顺序、未达门槛或收益过小，保留现状并写明局限。禁止用 IR、冷构建、check 或应用启动时间替代热编辑证据。

保留 `report.md` 前 12 节，追加结果。提交独立机器摘要、报告复算入口、编辑清单和复现命令，原始大日志留本轮外置目录。核对自测、归档重算与报告一致，验证恢复后产品文件逐项无差异。运行 `python3 -B -m unittest discover -s qa/incremental_edits`、`python3 -B -m unittest discover -s qa/incremental_edits/analysis`、新增测试、`bash qa/nsh_s2_shell/test_nsh_dev_fast.sh`、`cargo test --locked -p aleph-framing -p aleph-protocol -p aleph-sandbox-provider-ipc -p aleph-client`、`cargo check --locked -p aleph-cli -p aleph-tui -p aleph-nsh-shell --features aleph-nsh-shell/tsx-panel` 和 `git diff --check`，按路由补测。若使用 Debian-test、Windows-test，先查 `docs/reference/LINUX_DESKTOP.md`、`docs/reference/WINDOWS_RUNTIME.md`，记录专用目录、缓存和独立文件，结束后只清理本轮新增并复查。分平台报告，交叉检查不代替原生运行。文档和回复中文，代码注释英文。逐文件审查后按路径提交，最终列明分支、提交、证据、测试、限制和建议，等待确认。
