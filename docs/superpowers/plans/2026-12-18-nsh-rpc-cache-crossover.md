# NSH 调用端 RPC 缓存交叉实验实施计划

> 执行者须按所选方式使用 superpowers:executing-plans 或 superpowers:subagent-driven-development，逐项跟踪复选框。

**目标**　用固定路径和交换后的新缓存复核 macOS 上 RPC 抽取对 NSH 热编辑的影响，交付可复算证据与建议。

**架构**　独立 Python 包生成确定性调度表。运行器独占工作树和归档，按事务写入变体，复算器独立读取原始证据。旧入口、旧摘要与产品保持原样。

**技术栈**　Python 3 标准库、Git、Cargo JSON、hyperfine、macOS arm64。

**设计**　[已批准设计](../specs/2026-12-18-nsh-rpc-cache-crossover-design.md) · [原始验收要求](../prompts/2026-12-18-nsh-rpc-cache-crossover.md)

## 全局约束

- 仅在分支 perf/nsh-rpc-cache-crossover 的独立工作树执行，产品基线 c3f9d9beb6392188d27cd3c02216b31d9ad57af4。保留主目录、原 target、服务、历史归档和其他工作树。禁止修改产品架构、推送、合并或回退 RPC。
- Rust/Cargo 1.99.1、Apple ld、hyperfine 2.0.0、dev、8 jobs、增量开、wrapper 关闭。离线专用 Cargo home 无凭据，同一份 Panel 和 Cargo.lock 逐文件校验。仅串行构建，不运行变体，不碰 Cargo 指纹或时间戳。
- 从仓库根执行，以下 D=qa/incremental_edits/crossover，A 为初始化输出的新归档绝对路径。每项提交前审查本项文件并只按所列路径暂存、提交。代码注释英文，文档中文。

## 审查重点

1. 同轮同序在两个阶段重复出现时，配对仍分离，反序仍计算新减旧。
2. 写入后进程退出且用户又改文件时，不得覆盖未知内容。
3. 交换中途失败、目录被换成链接时，不得删除外部文件或已完成证据。
4. 正式成功但预热锁等待、空跑缺少目标时，不能计为有效样本。
5. 两个中位数之差与配对差中位数不一致，或恰等于噪声门槛时，不得误判。

## 任务一　冻结调度与编辑清单

新增 D/__init__.py、D/matrix.py、D/test_matrix.py。使用现有 edits.py 的锚点与 variants，单独从指定 Git 对象取源码，避免调用绑定旧基线的 manifest。

- [ ] 写 test_balance、test_inputs、test_keys。断言 len(schedule()) == 140，每阶段热对照每版 7 次，N、C 各正反 7 对，首轮 N正 C反 N反 C正，第二阶段同轮倒排，槽位与方向反转。缺成员、重复、跨阶段错配、错误哈希和非唯一锚点均抛 ValueError。
- [ ] 运行 python3 -B -m unittest qa.incremental_edits.crossover.test_matrix，确认因缺少实现失败。
- [ ] 在 matrix.py 实现 schedule() -> list[dict]、manifest() -> dict、validate_rows(rows: list[dict]) -> None。按设计左旋，热对照独立编号，成员键包含阶段、场景、顺序、轮号、方向、槽位和版本。核对父提交、两个 blob、生产与测试差异和三个文件各态 SHA-256。
- [ ] 重跑同一测试全绿，核查 56 对与 28 次空跑后提交本项文件。

## 任务二　隔离环境和事务恢复

新增 D/storage.py、D/test_storage.py。输入为 manifest() 与归档根目录 Path。

- [ ] 写 test_recover、test_swap、test_identity。模拟原子替换前后退出、未知修改、双开、符号链接、交换清空 X 后中断、环境或 UUID 改变。断言仅恢复日志内已知状态，外部哨兵和封存证据逐字节不变，已开始第二阶段时拒绝重置。
- [ ] 运行 python3 -B -m unittest qa.incremental_edits.crossover.test_storage，确认失败。
- [ ] 实现 init(parent: Path, panel: Path) -> Path、exclusive(archive: Path) 上下文管理器、install(archive: Path, states: dict) -> None、restore(archive: Path) -> None、swap(archive: Path) -> None。工作树与归档双锁，写前持久化意图并校验目录身份，原子替换后持久化结果。交换须持有阶段一复算通过标记，按槽记录进度。
- [ ] 初始化生成 aleph-nsh-rpc-<UUID>，校验产品树、工具、脚本、锁文件与 Panel 全量清单，记录系统、资源、环境白名单。只导入离线依赖种子，拒绝配置与凭据。将不可变清单摘要与 UUID 绑定。
- [ ] 重跑本项测试全绿后提交本项文件。

## 任务三　运行与原始证据验证

新增 D/run.py、D/proof.py、D/test_run.py。使用前两项接口和 qa/incremental_edits/evidence.py 的 validate。

- [ ] 写 test_hooks、test_artifacts、test_resume。断言预热和正式均为相同起终态，锁等待、截断、退出非零、错误目标、客户端未 fresh、产物标记缺失均拒绝。模拟半对中断、文件损坏和混入别批记录，分别整对重测、停机、拒绝拼接。
- [ ] 运行 python3 -B -m unittest qa.incremental_edits.crossover.test_run，确认失败。
- [ ] 在 proof.py 实现 verify(attempt: Path, row: dict, identity: dict) -> float、replay(archive: Path, phase: int) -> list[dict]。复验清单、源码和产物证明、预热与正式原始文件、退出码、hyperfine 单值、成功结束事件及精确重编集合。每项尝试保存不可覆盖的原始证据和摘要，预热和正式分别保存 Cargo JSON、stderr 和退出码。按完整包 ID、目标名和 kind 去重。
- [ ] 在 run.py 实现 sample(archive: Path, row: dict) -> None、run(archive: Path) -> None 及 preview、init、run、restore 子命令。计时命令固定为 cargo build --locked -p aleph-nsh-shell --features tsx-panel --message-format=json。用 hyperfine --warmup 1 --runs 1 及计时外 prepare/conclude 分离日志、复原起始态并构建到全 fresh。记录切换耗时、负载、dep-info、库内标记及真实目标。
- [ ] 每阶段两版先串行预构建，保存正常依赖树、反向客户端树及两场景 --timings。预登记热对照为空、N 两目标、C 四目标。首缺项续跑，连续两次无效暂停，集合异常立即停，阶段一 replay 通过后交换。处理信号和崩溃恢复。
- [ ] 重跑本项测试及 python3 -B -m qa.incremental_edits.crossover.run preview，验证无写入、140 条正式记录后提交本项文件。

## 任务四　离线统计与判定

新增 D/report.py、D/test_report.py。输入为 replay 返回的有效记录，复用 evidence.stats 的含端点四分位数。

- [ ] 写 test_paired、test_gate、test_rebuild。旧值 [1,2,100] 与新值 [3,101,101] 的配对差中位数为 2，中位数差为 99。另用 7 对含极值样本核对含端点 IQR 和异常值保留。断言反序符号不变，任一 N 组 5/7、差等于阈值时拒绝，四组均 6/7 且严格超过才通过。C 不改变门槛。缺失或重复数据拒绝生成完整报告。
- [ ] 运行 python3 -B -m unittest qa.incremental_edits.crossover.test_report，确认失败。
- [ ] 实现 summarize(rows: list[dict]) -> dict、render(summary: dict) -> str 和 python3 -B -m qa.incremental_edits.crossover.report ARCHIVE OUTPUT。输出 manifest.json、summary.json 和 section.md。逐组列两版分布、差、百分比、倍数、逐对差与同向数、IQR、异常值和实际目标。分层显示槽位、先后位置、方向及版本，保留时间线。固定基线 Git 历史记录文件与独立诊断编辑频率、区间和口径。
- [ ] 重跑本项测试全绿，核验输出确定性后提交本项文件。若分组缺少一个阶段，replay 仅供阶段内核查，禁止提前出具最终结论。

## 任务五　原生测量、验收与交付

新增 D/README.md、D/manifest.json、D/summary.json，仅追加 report.md。记录实际命令和归档位置。

- [ ] 执行 python3 -B -m unittest discover -s qa/incremental_edits/crossover，全部通过后以 python3 -B -m qa.incremental_edits.crossover.run init /Volumes/TBU/Workspace ../Aleph/interfaces/panel/out-bundle 创建归档。检查磁盘、离线依赖、工具链与输入清单。
- [ ] 执行 python3 -B -m qa.incremental_edits.crossover.run run "$A"，确认每阶段 28 个有效对及 14 次热对照，恢复产品后再做其他构建。失败按设计保留现场并记录偏差。
- [ ] 两次执行任务四复算命令至独立输出目录，以 diff -ru 比较结果。提交清单与摘要，将 section.md 追加至报告，核对前 12 节与基线逐字节一致、旧摘要不变。结合频率、离散度和绝对秒数写建议。
- [ ] 依次运行 python3 -B -m unittest discover -s qa/incremental_edits、python3 -B -m unittest discover -s qa/incremental_edits/analysis、独立新增测试和 bash qa/nsh_s2_shell/test_nsh_dev_fast.sh，检查退出码为零。
- [ ] 使用独立验收 target 和隔离 Cargo home 运行 cargo test --locked -p aleph-framing -p aleph-protocol -p aleph-sandbox-provider-ipc -p aleph-client，再运行 cargo check --locked -p aleph-cli -p aleph-tui -p aleph-nsh-shell --features aleph-nsh-shell/tsx-panel，记录结果及路由补测。
- [ ] 执行 git diff --check，核对基线至当前的产品差异为空，审阅并按路径提交四个交付文件。报告分支、提交、证据、测试、限制和建议，等待确认。
