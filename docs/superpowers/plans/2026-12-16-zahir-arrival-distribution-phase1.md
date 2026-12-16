# Zahir 第十轮原版到达实验

> **执行方式** 确认后由同一写入者使用 superpowers:executing-plans 逐项执行，以复选框跟踪。

**目标** 只改变预排读取时点，检验同一方案能否在 P0/P1 通过支持、独立验证和双尾 A/A。

**架构** 独立入口复用第九轮无状态原语。分批封存，离线判断历史、精确选参并独立回放。停止后继续原版验收和报告。

**技术栈** macOS arm64, Rust/Cargo 1.99.1, Python 3.14.2, websockets 16.0, tree-sitter 0.25.2, tree-sitter-rust 0.24.2, unittest, Fraction, SHA-256.

**依据** [批准的设计](../specs/2026-12-15-zahir-arrival-distribution-design.md)原提交 `721a788c2cf927b43ef3b88108c684489fa593e7`、[本轮任务](../prompts/2026-12-15-zahir-arrival-distribution.md)、[第九轮第 1–11 节](../prompts/2026-12-15-zahir-gateway-value-reuse.md)和[第九轮任务 10](2026-12-15-zahir-gateway-value-reuse-r9-phase1.md)。中文整理版保留原审批范围，已登记实验仅按历史快照复算。

## 全局约束

- 确认后单一写入者按测试驱动开发。仅在 `.worktrees/zahir-arrival-distribution` 的 `codex/zahir-arrival-distribution` 分支操作，起点 `0ab30f43a670b6e4883afa134bd06345eb3be177`。不改主线、生产或依赖，不合并、推送、访问外部或实施 E，旧授权不延续。
- Rust Core 保持状态、授权、所有权、事务、发布、锁序与错误语义。保持 Capability、宿主、Panel、Search、Channel、持久化、缓存、线程、协议和 B/C/D 不变。代码注释用英文，文档和沟通用中文。如用 DeepSeek 仅选 Flash。
- 无插桩原版固定 SHA-256 d76a851b7c1fe9746daf40a439fb2c824ca88f46592c3664df4fdb278cb41b25，独立诊断 2c6f429ed2ad7425aa758ebbc76803ef6302b6319ef50ee669caf585f2cde1e1。锁定发布优化级别 3、64 个代码生成单元、关闭增量、serde_json 1.0.154 alloc/default/float_roundtrip/raw_value/std、8 个 Tokio 工作线程、栈 268435456 B、nice 0。计时期间禁止编译，旧数据、替身和探索进程不参与准入。
- 按设计第 2–6 节固定条件、向量、次序、阈值及事故规则。新进程串行，隔离短 HOME、ALEPH_HOME、TMPDIR、状态、端口与已验签本地夹具。保留第九轮逐字节回放，禁止换标签、重调、静默回退或替样。

## 审阅重点

1. 负偏移与半纳秒舍入跨越预热边界仍须连续，避免重复舍入（T1）。
2. 伪造新目录、重签旧数据仍须拒绝（T2、T8）。
3. 握手缺主体 ID 时禁止把运行 UUID 当授权（T3）。
4. 同连接响应顺序与跨连接完成顺序不同，按计划标识划窗，排空后归属（T4、T5）。
5. 双臂同向漂移或两项迟发分别通过时须检测联合失败（T7）。

---

## 执行约定与文件

在独立工作树根运行，复用以下变量。L 为私有同级目录，B 为只读旧证据。R 只选一次新编号，路径另存，前序验证后才能继续，不得另建目录绕过停止。

~~~sh
umask 077
W=$PWD
L=$W-lab
B=$(dirname "$W")/zahir-gateway-value-reuse-lab
R=$L/phase1-01
Q=scripts/zahir_arrival
P=scripts/zahir_gateway_value_reuse
PY=$L/py/bin/python3
export PYTHONDONTWRITEBYTECODE=1 PYTHONPATH="$W/$Q:$W/$P:$W/qa/channels:$W/qa"
~~~

T1–T9 在 Q 下创建同名模块和 test_ 前缀单测。修改对应边界前阅读 P 下 service.py、records9.py、ledger.py、history.py、statistics9.py、campaign.py、replay.py。保持 P 不变，新模块独立命名。

| 单元 | 职责 |
|---|---|
| schedule10.py, seals10.py | 冻结时间表及阶段身份 |
| capture10.py, ledger10.py | 实服记录、授权、因果归属 |
| support10.py, select10.py, calibration10.py | 构成、共同选择、独立校准 |
| campaign10.py, replay10.py | 状态转换与异地复算 |
| R/development, R/stages, R/regression, R/qa, R/reviews | 红绿记录、原始组、失败、终审 |
| docs/superpowers/runs/YYYY-MM-DD-zahir-arrival-distribution.md, docs/reference/ARCHITECTURE.md, docs/reference/FEATURE_LOCATOR.md | 按实际交付日期唯一命名，中文报告与定位 |

测试类用 unittest.TestCase，异步用 IsolatedAsyncioTestCase。以下为对应测试的方法或断言。合成夹具由本模块确定性生成，不用登记根。登记前在 L/development 保存命令、两路输出、退出码、UTC 时间、环境和输入哈希，登记时复制到 R/development。模块不存在不足以证明行为失败，可先建空接口，再验证失败并实现。非法输入抛 ValueError，有效证据返回结构化结果。保留失败。T1–T9 在 W 用以下函数，每次只提交两个文件。

~~~sh
check_unit() { "$PY" -B -m unittest -v "test_$1"; }
commit_unit() {
  git add -- "$Q/$1.py" "$Q/test_$1.py" &&
  git diff --cached --check -- "$Q/$1.py" "$Q/test_$1.py" &&
  git commit -m "test(zahir): $2" -- "$Q/$1.py" "$Q/test_$1.py"
}
~~~

**数据约定** 纳秒与计数用整数，内部用 Fraction，序列化为互质的 [分子,分母]，分母为正，k 用规范有符号十进制字符串。原字节取哈希，派生记录用 UTF-8 确定性编码，仅排序对象键，保留数组次序。每组记录阶段、条件 0/128、向量 0–4 或空、标签、遍次、逻辑对、尝试、身份、证据摘要、读写。每读保留 round、socket、id、write、plan、enqueue、start、returned、received、end、write_start、write_end、k、backlog、length、resolution 和原帧与批次证明引用。保留预热。决策含状态、原因和指标。无效输入停止采集，退出 0 仍需验证语义。验证日志放在封存输入外，服务环境用白名单，不继承凭据。

**数据流** T3 返回清单、视图、配置快照、原帧、事件、时间表、资源及启停记录。T4 按 (run,socket,id) 关联帧和归属，以 read.write 关联写 ID。无写时写字段为空，估计时读数组为空。T5 列 full、first、last、prefix 四窗的计数、两种 ESS、p、in_flight、after、lag_rate、lag_p95_ns 和各口径分位。T6 返回状态、胜者、权重、分数、理由及胜者四组引用。T8 加前序摘要、分条件 T 与向量冻结。T6 验证和 T7 校准只用冻结对象及验证过的组引用。每条件映射五个有序 (A1,A2) 对。采集与回放共用决策，T9 独立验算。

### 任务 1 · 时间表与进程次序

**文件** 新建 `$Q/schedule10.py`，测试文件为 `$Q/test_schedule10.py`.

**接口** 使用 设计第 3 节，提供 `period(ns: list[int]) -> int`, `slots(origin: int, t: int, vector: int, mode: str) -> list[dict]`, `order(stage: str) -> list[tuple]` （向量或 None、条件、遍次或对号、标签）。

- [ ] **第 1 步 · 红例** 先写 `test_continuous_grid` 和第 3 步中的变异用例。

~~~python
self.assertEqual(period([99]*5 + [100]*15 + [101]*15), 100)
a = slots(500_000_000, 100_000_000, 0, 'natural')
self.assertEqual(len(a), 1620)
self.assertEqual(a[0]['plan'], 490_000_000)
self.assertEqual(next(x['plan'] for x in a if x['round']==5 and x['socket']==1), 2_099_000_000)
s = order('selection')
self.assertEqual([x[:2] for x in s[10:]], [x[:2] for x in reversed(s[:10])])
~~~

- [ ] **第 2 步 · 验红** 执行 `check_unit schedule10`，确认目标行为失败。
- [ ] **第 3 步 · 实现** 按设计第 3 节录入五向量。用 Fraction 精确计算，各边界仅舍入一次，正中取偶。35 写剔除前 5。延迟与估计复用 service.schedule（4 轮 60 ms、35 轮 100 ms）。自然、同步、无写各 405 轮，沿用帧 ID。核对同刻顺序、偏移、间隔，五向量三读者每偏移全窗各 40、半窗各 20。核对选参、验证 P1/P0/P0/P1 和交替 A/A，拒绝非法 ID 和长度。
- [ ] **第 4 步 · 验绿** 执行 `check_unit schedule10`，确认实际执行、通过且无跳过。
- [ ] **第 5 步 · 提交** 执行 `commit_unit schedule10 'freeze open-loop arrival schedules'`.

### 任务 2 · 封存边界

**文件** 新建 `$Q/seals10.py`，测试文件为 `$Q/test_seals10.py`.

**接口** 使用 records9.file_hash(path), records9.parse(raw)，提供 `seal(root: Path, previous: str, expected: set[str]) -> str`, `verify(root: Path, previous: str, expected: set[str], digest: str) -> None`, `claim(seen: dict, arm: dict) -> None`.

- [ ] **第 1 步 · 红例** 先写 `test_resealed_swap` 和第 3 步中的变异用例。

~~~python
h = seal(root, prior, {'frames'})
verify(root, prior, {'frames'}, h)
(root/'frames').write_bytes(b'changed')
with self.assertRaises(ValueError): verify(root, prior, {'frames'}, h)
claim(seen, arm)
with self.assertRaises(ValueError): claim(seen, dict(arm, label='A2'))
~~~

- [ ] **第 2 步 · 验红** 执行 `check_unit seals10`，确认目标行为失败。
- [ ] **第 3 步 · 实现** 临时根仅含 frames，prior 为固定 64 位十六进制根，seen 为空。从登记次序和结果推导预期文件与标签，不信任清单自身。独占创建、相对 POSIX 路径、独立外部根，严格核对 JSON 类型与重复键。测试链接、越界、多文件、缺尝试、换摘要、重复 PID、启动身份、UUID 及换标签复用原始证据。部分阶段一律阻断。
- [ ] **第 4 步 · 验绿** 执行 `check_unit seals10`，确认实际执行、通过且无跳过。
- [ ] **第 5 步 · 提交** 执行 `commit_unit seals10 'bind acquisition to verified predecessors'`.

### 任务 3 · 实服记录

**文件** 新建 `$Q/capture10.py`，测试文件为 `$Q/test_capture10.py`.

**接口** 使用 T1 slots, service.dispatch, service.inventory, records9.check_frame 和 T2 封存，提供 `async capture(spec: dict, out: Path) -> None`, `read(root: Path, spec: dict) -> dict`, `authority(run: dict) -> list[dict]`.

- [ ] **第 1 步 · 红例** 先写 `test_no_fabricated_principal` 和第 3 步中的变异用例。

~~~python
self.assertEqual(len(authority(run)), 4)
self.assertIsNone(authority(run)[0]['principal_id'])
self.assertEqual(authority(run)[0]['role'], 'operator')
run['inventory']['roles'][1]['socket'] = 0
with self.assertRaises(ValueError): authority(run)
~~~

- [ ] **第 2 步 · 验红** 执行 `check_unit capture10`，确认目标行为失败。
- [ ] **第 3 步 · 实现** 以四个 authorized=true 的 operator 握手和前后四视图构造合成记录。按设计 P1/P3 和旧夹具在 Q 适配 service.capture 与 records9.read_run，独立 r10-v1 格式。保留连接、端点、角色、范围依据、原字节、状态版本、时钟、进程启动身份、程序、摘要、资源和配置。窗内不增观测，按验证协议重建。测试闲置写端通知、发送失败、20 秒超时、ID 互换、授权或范围变化、重复键、时钟乱序、跟踪篡改、PID、优先级和数量。部分采集也须验证清理。
- [ ] **第 4 步 · 验绿** 执行 `check_unit capture10`，确认实际执行、通过且无跳过。
- [ ] **第 5 步 · 提交** 执行 `commit_unit capture10 'capture and verify independent stock sockets'`.

### 任务 4 · 排空后归属

**文件** 新建 `$Q/ledger10.py`，测试文件为 `$Q/test_ledger10.py`.

**接口** 使用 T3 read 和 ledger.receipt, vector, snapshots, history.judge(ledger, budget=1_000_000)，提供 `prove(run: dict, budget: int = 1_000_000) -> dict` （判定、归属、见证、冲突）, `analyze(root: Path, spec: dict) -> dict`，仅唯一可判时返回已验证组。

- [ ] **第 1 步 · 红例** 先写 `test_drained_history` 和第 3 步中的变异用例。

~~~python
self.assertEqual(prove(delayed)['verdict'], 'unique')
self.assertTrue({-3,3} <= {a['k'] for a in prove(delayed)['assignments']})
self.assertEqual(prove(gap)['verdict'], 'unknown')
self.assertEqual(judge(cycle)['verdict'], 'violation')
with self.assertRaises(ValueError): prove(noop)
~~~

- [ ] **第 2 步 · 验红** 执行 `check_unit ledger10`，确认目标行为失败。
- [ ] **第 3 步 · 实现** 构造四轮延迟、末锚点多推进、全局环和正式槽无效写。环直送 history.judge，合成账本不可进采集。复用旧历史模型，按 T1 重验 ledger.live。独立核验正文、回执、千行原序、快照、游标、跟踪、差异与持久化。按 P2 从预写 99 后编号，保留推导标记、先进先出与 ±ε。排空后包括预热和早于确认的读。无写锚点不变且无 k。小历史对照 test_history.oracle，含预算耗尽、重复事件、同值异代、提交后旧读、未来、混批、缺行、重启、并发回滚恢复和历史 21 歧义。无效证据不触发环境重试。
- [ ] **第 4 步 · 验绿** 执行 `check_unit ledger10`，确认实际执行、通过且无跳过。
- [ ] **第 5 步 · 提交** 执行 `commit_unit ledger10 'prove same-process stock histories'`.

### 任务 5 · 分层与窗口

**文件** 新建 `$Q/support10.py`，测试文件为 `$Q/test_support10.py`.

**接口** 使用 T4 arm, statistics9.quantile(rows, weights, q), ess(counts, weights)，提供 `windows(arm: dict) -> dict`, `support(counts: dict, weights: dict, half: bool) -> bool`, `metrics(arm: dict, weights: dict) -> dict`，含整窗、两半和前百。

- [ ] **第 1 步 · 红例** 先写 `test_boundaries` 和第 3 步中的变异用例。

~~~python
for n, b, ok in [(1200,253,False),(1200,254,True),(600,126,False),(600,127,True)]:
    for x in (b,n-b):
        self.assertEqual(support({-1:n-x,0:x}, HALF, n==600), ok)
self.assertTrue(support({-1:600,0:540,1:60}, HALF, False))
self.assertEqual(quantile([(-1,2),(0,8),(1,99)], HALF, F(99,100)), 8)
~~~

- [ ] **第 2 步 · 验红** 执行 `check_unit support10`，确认目标行为失败。
- [ ] **第 3 步 · 实现** 从 statistics9 导入 HALF 与 Fraction 别名 F。按轮和连接排序，5–204、205–404，前百只描述。各域计数 ≥60/30 且 ESS ≥800/400，并集独立检查。按设计第 4–5 节列 k、偏移、连接、窗口、迟发、积压、重叠、两口径 p50/95/99、写趋势、负载和资源。测试乱序、第三层、前百缺层、同秩、2ε、半窗在途 119/120、写后 59/60、严格 >1 ms、无写与同步。
- [ ] **第 4 步 · 验绿** 执行 `check_unit support10`，确认实际执行、通过且无跳过。
- [ ] **第 5 步 · 提交** 执行 `commit_unit support10 'enforce exact support and overlap'`.

### 任务 6 · 共同方案与验证

**文件** 新建 `$Q/select10.py`，测试文件为 `$Q/test_select10.py`.

**接口** 使用 T5 metrics，提供 `select(arms: list[dict]) -> dict`, `validate(frozen: dict, held: list[dict]) -> dict`, `comparable(left: dict, right: dict) -> bool`，比较整窗迟发。

- [ ] **第 1 步 · 红例** 先写 `test_winner_and_drift` 和第 3 步中的变异用例。

~~~python
f = select(equal)
self.assertEqual(f['winner'], 0)
self.assertEqual(f['weights'][128][0], F(1,2))
self.assertEqual(validate(f, good)['status'], 'pass')
self.assertEqual(validate(f, drift)['status'], 'stop')
self.assertEqual(select(empty_eligible)['status'], 'stop')
~~~

- [ ] **第 2 步 · 验红** 执行 `check_unit select10`，确认目标行为失败。
- [ ] **第 3 步 · 实现** 建立 20 个独立合成组，起始 600/600、代表性合格且迟发相同，逐项改变。逐条件冻结 count/2400。核验 20%/10% 下限、本批和在途跨进程极差及半段差 ≤10 个百分点。各比较同时满足迟发差 ≤5 个百分点、p95 差 ≤1 ms。按 24 个精确 ESS 比值最小值的相反数、最大条件内整窗 p 极差、距 V0 绝对和、编号排序。测试所有同分、尾值置换、条件分歧、并集不足、空集与无效证据中止。四个验证进程逐个累计，同条件各与两次选参及彼此比较，记录有符号分差。新层、61/600 漂移或迟发失败即停，未完成不能算通过。
- [ ] **第 4 步 · 验绿** 执行 `check_unit select10`，确认实际执行、通过且无跳过。
- [ ] **第 5 步 · 提交** 执行 `commit_unit select10 'freeze one schedule and reject failed holdouts'`.

### 任务 7 · 独立噪声

**文件** 新建 `$Q/calibration10.py`，测试文件为 `$Q/test_calibration10.py`.

**接口** 使用 T5 metrics, T6 comparable, statistics9.draw(), stable(ratios)，提供 `calibrate(frozen: dict, held: list[dict], pairs: dict) -> dict`，逐格返回比值、噪声、区间与理由。

- [ ] **第 1 步 · 红例** 先写 `test_joint_veto` 和第 3 步中的变异用例。

~~~python
self.assertEqual(len(draw()[0]), 10_000)
self.assertTrue(stable([F(21,20)]*3+[F(11,10),F(6,5)]))
self.assertEqual(calibrate(f, held, balanced)['status'], 'pass')
for case in (split_lag, common_drift, last_tail):
    self.assertEqual(calibrate(f, held, case)['status'], 'stop')
~~~

- [ ] **第 2 步 · 验红** 执行 `check_unit calibration10`，确认目标行为失败。
- [ ] **第 3 步 · 实现** 每条件五对，基准合成等值。split_lag 在不同对分别使两迟发指标失败，联合只过 3/5。common_drift 两标签后半均增 11%。last_tail 仅 P1 全层后半 p99 中位增 6%。先验身份唯一、累计支持、代表性及漂移。按标签 A₂/A₁ 验 36 窗，4/5 含 10% 边界，中位绝对偏离 ≤5%，两项中位比差 ≤0.05，各标签半段绝对漂移中位 ≤10%，拒绝零分母。全过才存 12 格整窗噪声。记录五比值、留一范围、10,000 次共用整对抽样第 250/9750 位，每阶段重置 20261215，先 P0 后 P1。测试奇偶反转和 1 ns 越界。
- [ ] **第 4 步 · 验绿** 执行 `check_unit calibration10`，确认实际执行、通过且无跳过。
- [ ] **第 5 步 · 提交** 执行 `commit_unit calibration10 'gate all labeled stock pairs'`.

### 任务 8 · 阶段准入

**文件** 新建 `$Q/campaign10.py`，测试文件为 `$Q/test_campaign10.py`.

**接口** 使用 T1–T7 与 campaign.monitoring(path), environment(series)，提供 `advance(root: Path, stage: str, lab: Path) -> int`, `retry(attempt: int, reasons: set[str], valid: bool) -> bool`。命令见 T10。

- [ ] **第 1 步 · 红例** 先写 `test_no_preview` 和第 3 步中的变异用例。

~~~python
with self.assertRaises(ValueError): advance(unfrozen, 'holdout', lab)
with self.assertRaises(ValueError): advance(failed, 'aa', lab)
launcher.assert_not_called()
self.assertTrue(retry(1, {'swap'}, True))
self.assertFalse(retry(2, {'swap'}, True))
self.assertFalse(retry(0, {'swap'}, False))
~~~

- [ ] **第 2 步 · 验红** 执行 `check_unit campaign10`，确认目标行为失败。
- [ ] **第 3 步 · 实现** 在临时目录模拟未封存和已失败前序，替换本模块 capture。按 T10 次序及预期标识执行。登记 T9 已提交 HEAD，生产、锁、子模块与旧工具相对起点零差异。使用 L/baseline/server、L/combined-build/server 及 L/helper-target/release 下核验过的提供方。验签并创建新夹具，不用历史 HOME。冻结向量、路径、测试和控制配方。读取不建阶段。退出 0 为完成、2 为科学停止、1 为无效或错误，保留失败。启动和回放每次核验 T2 根、源码、角色、环境、前序和无未来样本。验证首败停止。仅 A/A 原尝试 0 后可立即原序整对重跑至多两次，仅限其余有效且编译竞争、换出增长、压力 4 或优先级、线程、栈不匹配确证。测试查版本、缺压力、自然慢请求、错误程序、提前文件、伪造次序、中断和次数耗尽。停止后独立回归。
- [ ] **第 4 步 · 验绿** 执行 `check_unit campaign10`，确认实际执行、通过且无跳过。
- [ ] **第 5 步 · 提交** 执行 `commit_unit campaign10 'block cross-stage contamination and retries'`.

### 任务 9 · 可搬迁复算

**文件** 新建 `$Q/replay10.py`，测试文件为 `$Q/test_replay10.py`.

**接口** 使用 T1–T8 离线函数，不启动采集，提供 `replay(root: Path, roots: Path, out: Path) -> int` 与命令 `replay10.py --root DIR --roots FILE --out NEW`.

- [ ] **第 1 步 · 红例** 先写 `test_relocated_replay` 和第 3 步中的变异用例。

~~~python
self.assertEqual(replay(moved, roots, fresh), 0)
self.assertEqual((fresh/'decision.json').read_bytes(), expected)
with self.assertRaises(ValueError): replay(tampered, roots, other)
with self.assertRaises(ValueError): replay(moved, roots, fresh)
~~~

- [ ] **第 2 步 · 验红** 执行 `check_unit replay10`，确认目标行为失败。
- [ ] **第 3 步 · 实现** 为全过、空集、验证中止、失败重试建小夹具，验收用足量记录。仅用相对证据或按内容寻址的副本，不依赖旧路径、实验目录导入或服务启动。从原帧和登记输入重建结果、时序、账本、选参、验证、拒绝、校准及表。回归与辅助证据单独设根。忠实复现有证停止时退出 0 并标停止，缺证则失败。逐字节核对缺失状态和文件全集。独立按精确累积质量和最近秩验分位。保留第七至九轮回放及三次未知。测试旧根、伪造通过、路径越界、旧 r9-v1 和已存在输出。
- [ ] **第 4 步 · 验绿** 执行 `check_unit replay10`，确认实际执行、通过且无跳过。
- [ ] **第 5 步 · 提交** 执行 `commit_unit replay10 'regenerate evidence from sealed bytes'`.

### 任务 10 · 登记与分批执行

**文件** R/stages/{register,controls,estimate,selection,freeze,holdout,validated,aa,eligibility}、L/phase1-01.roots.json、R/development。每次用 `"$PY" -B "$Q/campaign10.py" --root "$R" --stage STAGE --lab "$L"` 执行一阶段，根文件另存 R 外。仅退出 0 且前序完整核验才可继续。退出 1 或 2 保留失败转 T11，不再采集主测。封存损坏时在树外记命令和最后有效前序，回放必须拒绝。T11–12 不改变准入。

- [ ] 核对 W、HEAD、主线差、版本和嵌套仓库。执行 `git status -sb && git submodule status && git rev-list --left-right --count main...origin/main` 与 `(cd "$L" && shasum -a 256 -c PRECHOICE.sha256)`。工作树干净、子模块一致、1,208 项通过。记录漂移，复核 design-review/SHA256SUMS、构建参数、特性、程序签名、夹具和磁盘，不符即停。
- [ ] 执行 `"$PY" -B -m unittest discover -s "$Q" -p 'test_*.py' -v`，替换为 P 再跑。要求非空且通过，含第九轮 22 项。新目录重做任务第 2 节，先验三根，再核对历史表和归属零差异。保留命令日志，六份旧 Core 检查预期均退出 1。
- [ ] **register** 独占新 R，绑定 HEAD、干净树、设计与计划哈希、输入和测试清单、身份、程序、夹具、监控、排程、控制、次序、门槛、种子及执行器。控制前外存根。拒绝旧数据。
- [ ] **controls** 新私有路径重做设计 P1–P3。仅适配登记时已核验的 L/exploration 夹具、探测、重映射、盘点与角色副本。保留 0/128/128/0 和反序、1/16、重映射、独立启动观测、角色拒绝与撤权。检查全部视图、同挂载 applied ≥ target、Search 绕行、千行、状态和摘要。按 P0,P1,P1,P0 强制四轮延迟，实见 ±3 且归属唯一。另回放旧 21 反例。完成前不计时。
- [ ] **estimate** 先 P0 后 P1，各验 35 次有效写，封存 T 并在选参前重建时间表。
- [ ] **selection** 按 T1 顺序执行 20 个新进程，正式 24,000 读、8,000 写。保留每个尝试和被淘汰方案。完整性、身份、环境或归属异常立即停止。
- [ ] **freeze** 验证 T6 轨迹、并集、正有理权重、胜者及全部门槛。空集停止，验证启动前先核外部摘要。
- [ ] **holdout** P1,P0,P0,P1，最多 4,800 读、1,600 写。逐进程验历史与对照后才可启动下一个，禁止替换或预看。
- [ ] **validated** 独立复算 T6 并封存通过凭据。校准前核对 T、向量、权重不变及有符号余量和跨阶段比较。
- [ ] **aa** 按设计第 3 节交替五组，固定标签，双条件合计 24,000 读、8,000 写，尝试另记。所有准入通过前不看噪声。
- [ ] **eligibility** 逐格复算 T7，留存 36 项判断或缺失状态。全过也仅能在 T11–12 后另提方案，禁止实施 E。

### 任务 11 · 无条件验收

**文件** R/regression、R/qa、R/aux、R/secondary。依照 T3、T4、T9、设计第 6 节及第九轮 T10。每命令独立留存两路输出、起止、程序哈希、用例、忽略项、状态和环境。失败仍做独立检查，保留失败判定。

- [ ] 最终检出先跑以下两组。下次构建前复制各程序，中止也跑检查器。对照基线 22,196/3/45、默认栈 SIGABRT、两检查器 1。逐项隔离，不能留下未解释的新增回归。同程序比较默认与 8 MiB 栈、私有 HOME、区分大小写的短 TMPDIR、SUN_LEN、EOF、绑定与锁中毒、运行时事件及数据库 I/O，列未测平台。

~~~sh
mkdir "$R/regression"
RUST_MIN_STACK=134217728 cargo test --locked -p alephcore --lib -- --test-threads=8 >"$R/regression/eight.out" 2>"$R/regression/eight.err"
"$PY" -B scripts/check_core_regressions.py core "$R/regression/eight.out" --platform macOS
env -u RUST_MIN_STACK -u RUST_TEST_THREADS cargo test --locked -p alephcore --lib >"$R/regression/default.out" 2>"$R/regression/default.err"
"$PY" -B scripts/check_core_regressions.py core "$R/regression/default.out" --platform macOS
~~~

- [ ] 新路径重跑第九轮第 6 节、L/checks/*.cmd、L/isolate.sh 的非空专项、116 个历史 Python 测试及第九、十轮自测、解析器版本、两项接线审计和 `cargo fmt --all -- --check`。执行 `cargo test --locked -p aleph-mcp-provider -- --test-threads=1` 和 `cargo test --locked -p alephcore --example zahir_projection_probe`，基线 102 通过、1 个文档测试忽略，示例 8 通过。执行 `cargo clippy --locked -p alephcore --lib --tests`，替换包名为 aleph-mcp-provider 再跑。保留警告与退出码。
- [ ] 独立副本执行 git apply --check、实际应用、反向检查、核验新增文件与差异、强制重编及非空探针。覆盖 L/patch-check 十组和三项 Channel 探针，先原版后诊断，核对特性，生产不插桩。计时前结束编译。
- [ ] 按第九轮第 3–4 节和 T10 覆盖 Channel 0/1/16/128、Search 空/1/100/1,000、变更类型、并发发现、跟踪开关、嵌套/小型/错误 RPC、直接与持久化计数、租约、回滚、诊断 CPU/分配/析构。每格至少 5+30，30 条 p99 即最大值。各条件另用封存 T 及胜者或缺省 V0 跑同步与无写各 5+400。无 T 记阻断，禁止替代。排空无写通知，仅比较实际观测。
- [ ] 用新可信夹具和输出执行[第八轮实服命令](2026-12-15-zahir-gateway-response.md)第 300–311 行。含经典 WS/Web v1/IPC、角色轮换、随机数、重绑、重放拒绝、幂等命中和冲突、Voice 1,048,575/1,048,576 B 成功及再加 1 B 返回 too_large、签名 Webhook、飞书、网络启停与绑定、旧回执和双入口项目历史可见性。核对内层退出码与原始变异，保留失败，不改断言。

### 任务 12 · 独立复算、双路终审与交付

**文件** R/reviews、R/SHA256SUMS、按日期命名的报告及两份参考文档。使用 T9 命令与 T10–11 的源码和结果。

- [ ] 另一完整独立检出及固定子模块，重设 PYTHONPATH，禁止依赖原工作树。以两个新 OUT 分别执行 `"$PY" -B scripts/zahir_arrival/replay10.py --root "$R" --roots "$R.roots.json" --out "$OUT"`。要求退出 0、决策相同、各确定表同原件 diff -qr 无差异。独立复算拒绝尝试、回归、辅助记录和停止状态。
- [ ] 按本轮第 8 节和第九轮第 8 节全部 16 问写中文报告。先答选择、逐进程整窗与半段支持、独立验证、噪声、漂移、反例及 E 资格。列未执行原因、未知项、因果限制、首错、排除组、命令、摘要、审阅、版本与主线漂移。架构和定位仅写核实事实。隔离更新相关 Graphify 并核对源码。
- [ ] 针对确切差异和报告并行两路只读终审，分别覆盖协议、授权、事务、生命周期和性能、统计、因果、选择偏差。保留意见和处置，逐项核对证据。修正并重验受影响项，不改门槛、不复用数据重新准入。
- [ ] 封存相对路径清单，自身排除，根另存。新进程执行 `(cd "$R" && shasum -a 256 -c SHA256SUMS)`，另行重复 T9 表核验。报告提交标识放在自引用哈希外。
- [ ] REPORT 取实际日期报告路径。执行 `git add -- "$REPORT" docs/reference/ARCHITECTURE.md docs/reference/FEATURE_LOCATOR.md` 和 `git commit -m 'docs(zahir): report stock arrival decision and limitations' -- "$REPORT" docs/reference/ARCHITECTURE.md docs/reference/FEATURE_LOCATOR.md`。核对干净状态、`git diff --check 0ab30f43a670b6e4883afa134bd06345eb3be177 HEAD`，分类统计生产（零）、测试、工具与诊断、文档的文件及增删行。保留本地工作树和分支，止于 E 之前。
