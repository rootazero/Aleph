/skill:brainstorming

# Aleph · Zahir 第十轮 · 原版到达分布与独立验证 / Round 10 · Stock arrival schedules and held-out validation

请完整阅读本文件及下列参考资料，从启动时最新的本地 `main` 开始，按审批点执行。先回答一个可反驳的问题。在完全不改生产代码的情况下，仅改变预排的错峰读取到达分布，能否使两种真实生产条件中的前一批和本批在全新进程及两个半段都有足够支持，并使两尾的独立 A/A 校准合格？

**本文件只启动原版 A 的研究。** 选参、未参与选参的验证、正式 A/A 是三批不同数据。两条件都过关且校准合格后，另行决定是否实施 E。第七至九轮授权不延续。未获单独批准前禁止写 E、构建 E、试跑 E 或用 E 的任何结果选参。任何必需证据不足，保留 A，交付反例与不确定性。

Start from the actual local main at launch. Test whether changing only scheduled read arrivals can preserve batch support in both production conditions and yield reproducible stock-versus-stock calibration. Separate selection, held-out validation and calibration. Keep A on failure. E would move an existing serde_json::Value into the standard success envelope after middleware. It requires a separate decision even if every prerequisite passes.

## 1. 启动与边界 / Start and scope

- 先记录本地 main、当前 HEAD、origin/main、状态、工作树、双向提交差及时间。核对第九轮起点 `15aa5d6f7e860067140fcd7d584723334064ccff`、测量登记 `d787b0f7e86fdee74c9626b830c90a3c2159eef5`、无写控制修复 `b111e358b07a0bf64c5334a8c21c3856ea7c0162` 和已合入主线的交付 `d5addf5b3a3b7fd51fc3d3737974192ae1cd6624` 的祖先关系与后续漂移，逐项审查影响。历史 SHA 只用于复核。不要先 pull 或回退。固定启动 SHA，结束另报漂移。
- 主仓与独立检出都核对 plugins 和 skills 的 gitlink、实际 HEAD、状态。上次分别为 `b35ad47fe8eec3196b2dee70e51eadeacf3a620c` 和 `eaf2d59234501b91021bd826a0f8a941b7a94da3`。按当前 gitlink 在新工作树独立检出，禁止重置主仓和其他检出。
- 创建 `.worktrees/zahir-arrival-distribution`、分支 `codex/zahir-arrival-distribution` 和同级私有证据目录 `.worktrees/zahir-arrival-distribution-lab`，任一重名时三者加同一唯一后缀。只在新任务分支按路径提交，最终保留供审阅。不合并、不推送、不清理其他任务，不修改旧证据、其他工作树、分支、构建、进程或未提交内容。
- 按 AGENTS、子系统路由、架构红线、poteto-mode、适用的 principle 和 Superpowers 技能执行，记录原则对取舍的影响。中文回复、英文代码注释、双语文档。选用 DeepSeek 时仅 Flash。单一写入者，授权设计与终审各两路独立只读审阅，分别覆盖协议、授权、事务与生命周期，以及性能、统计、因果与选择偏差。逐条复核处置。
- 保持 Rust Core 的状态与授权权威、Capability 契约、Panel 与宿主分工、错误、事务、版本、所有权、锁序、发布确认及可见性。禁止顺带改 Search 持久化、原子发布、B/C/D、缓存、依赖、线程、授权或协议。重大结构或不可逆操作另请批准。

Pin the launch commit in a fresh local branch and independent worktree. Keep raw evidence outside the checkout and build directories. Verify nested repositories without changing any existing checkout. Leave the branch for review. Use two independent read-only reviews per gate and one writer. No production changes during this phase.

## 2. 先读并复验 / Required reading and reproduction

以下为完整任务契约的组成部分。先完整阅读第九轮四份文档及其引用，继承[第九轮任务](2026-12-15-zahir-gateway-value-reuse.md)第十节**全部**资料、目录、补丁、自测、脚本、历轮引用和第七、八轮封存核验命令。逐项追踪至现行定义。第九轮第一至十一节的工程、环境、语义、反例、辅助矩阵、回归、统计、审批、报告与停止要求继续适用。本文件替换轮次、起点、目录、试点选参和验证流程。旧审批与历史路径不构成新授权或写入目标。不要递归执行旧任务。遇冲突先列明，不能静默降低门槛。

- [第九轮设计](../specs/2026-12-15-zahir-gateway-value-reuse-r9-design.md) · [阶段一计划](../plans/2026-12-15-zahir-gateway-value-reuse-r9-phase1.md) · [完整报告](../runs/2026-12-15-zahir-gateway-value-reuse-r9.md)。尤其复核设计中的支持量、到达可比性和评审补充条件，计划 T1–T10，报告中的原始失败和证据复算。
- [仓库指令](../../../AGENTS.md) · [路由](../../reference/SUBSYSTEM_ROUTING.md) · [红线](../../reference/REDLINES.md) · [架构](../../reference/ARCHITECTURE.md) · [定位](../../reference/FEATURE_LOCATOR.md) · [Gateway](../../reference/GATEWAY.md) · [安全](../../reference/SECURITY.md) · [会话服务](../../reference/SESSION_SERVICE.md) · [MCP](../../reference/MCP_CAPABILITY.md)。
- 全读[第九轮工具与测试](../../../scripts/zahir_gateway_value_reuse/)，包括 records9.py、service.py、ledger.py、history.py、statistics9.py、campaign.py、replay.py、check.sh 和七个 test_*.py。核对[第八轮工具](../../../scripts/zahir_gateway_response/)、[第七轮工具](../../../scripts/zahir_staggered/)、[真实服务 QA](../../../qa/channels/) 及对应测试。
- 沿启动装配、Channel 实例注册、[确认](../../../src/gateway/channel_registry/publication.rs)、[投影](../../../src/capability/projection_host.rs)、[版本推进](../../../src/capability/provider_registry.rs)、[作用域](../../../src/capability/zahir_facade.rs)、[Search 应用](../../../src/search/handle.rs)、[发现](../../../src/gateway/handlers/capabilities.rs)、[连接](../../../src/gateway/server/connection/)、[分发](../../../src/gateway/server/connection/dispatch.rs) 到编码、发送、幂等、Voice 预算的实际调用链复核。检查 Cargo.lock、serde_json 特性、版本和编译参数。以当前源码为准。

Read the entire Round 9 brief, design, plan and report. Its §10 reference inventory, including inherited reading, and §§1–11 acceptance requirements are incorporated here. Apply the new launch, worktree, tuning and validation protocol. Do not execute earlier tasks or carry forward approvals.

### 只读封存 / Immutable archive

从主仓根记录 B 的绝对路径。B 是第九轮证据，R 为其 phase1-02。进入新工作树后仍使用原 B。核读 B/FAILURES.md、approval、closing/review 下两路意见和处置、closing/attribution.tsv、closing/core-reparse1.json、closing/semantic1.log、recheck9.sh、attribution9.py、control-check9.py、portable-control9.py、independent9.py、derive9.py、secondary10.py、aux-report9.py。核读 R/register、controls、pilot、freeze、tables、derived1、audit-independent、secondary、secondary10、aux、qa、regression、dual-window、current 里的证据与失败，保留原始组。

| B 下清单 / Manifest | 条目 / Files | SHA-256 |
|---|---:|---|
| APPROVAL.sha256 | 1,903 | 8e4c6d898c3ac1510738c4b3c39fd06545b5e554c4b47b6ae0f194e9993505a6 |
| SUPPLEMENT-01.sha256 | 154 | 90b3439a6465a9c23b8680d5bb60323a675a971846a0dbd3f2fb1b77276a36b8 |
| FINAL.sha256 | 4,755 | 4bbb702bd3ea269a209299963379a0719cf810e82804fcd2c1a5f698251c8eca |

先比对三份根哈希，再在完整检出根用独立 Python 3.14.2、websockets 16.0 和完整 qa 依赖执行。首次在主仓根设定 B 和 OUT，复算输出只写新私有目录。若源码指纹漂移，从第九轮交付提交导出独立完整快照复核旧表，另外验证当前源码。缺失材料明确报告并独立重测，不能改写旧证据。旧脚本只作回放，禁止调用指向旧路径的启动和封存创建命令。

~~~sh
set -eu
umask 077
B="$PWD/.worktrees/zahir-gateway-value-reuse-lab"
OUT=$(mktemp -d)
export PY=$(command -v python3) PYTHONDONTWRITEBYTECODE=1
(cd "$B" && shasum -a 256 -c - <<'HASHES'
8e4c6d898c3ac1510738c4b3c39fd06545b5e554c4b47b6ae0f194e9993505a6  APPROVAL.sha256
90b3439a6465a9c23b8680d5bb60323a675a971846a0dbd3f2fb1b77276a36b8  SUPPLEMENT-01.sha256
4bbb702bd3ea269a209299963379a0719cf810e82804fcd2c1a5f698251c8eca  FINAL.sha256
HASHES
)
"$PY" -B "$B/approvalseal.py" check APPROVAL
"$PY" -B "$B/approvalseal.py" check SUPPLEMENT-01
"$PY" -B "$B/seal9.py" check
bash "$B/recheck9.sh" "$OUT/full" all
"$PY" -B "$B/core-index9.py" > "$OUT/core.json"
cmp "$B/closing/core-reparse1.json" "$OUT/core.json"
"$PY" -B "$B/attribution9.py" > "$OUT/attribution.tsv"
cmp "$B/closing/attribution.tsv" "$OUT/attribution.tsv"
~~~

Verify all manifests and recompute from a complete checkout. Expect 22 tests, 480 independently matched quantiles, 17 inventory and diagnostic tables, 4,800 measured assignments and 60 checked warm-ups. Reproducing known failures does not make those tests pass. Preserve the Round 7 and 8 replays and the old 423-frame counterexample.

## 3. 决策依据与审批 / Evidence and approvals

第九轮原版 A 的两种条件已实测可控。四个自然试点按 P0、P1、P1、P0 运行，本批分别为 449、443、521、203 次，每进程 1,200 次。最后一个 P0（PID 40126）完整、前半、后半的前一批/本批分别为 997/203、480/120、517/83。相邻各半有效样本量（ESS）674.64、384、286.07，低于 800、400、400。各层原始数量合格，全层权重也合格，无法抵消各半失败。P1 过支持量不代表跨环境稳定。未测任何正式 A/A 噪声或 E 收益。

3,577/4,800 次迟发超过 1 ms。110% T 位置四进程本批为 105、111、117、48（各 120 次），P0 写中位数从 266.036 增至 299.916 ms，负载峰值从 10.56 增至 37.28。不能据此区分进程顺序、环境、调度与条件的作用。诊断服千行重建 42,009 次分配或重分配、申请 4,859,300 B 是机制证据，不能换算读尾收益。旧数据只提出假设和回放反例，不进入本轮选参、权重、T、验证、噪声或比较。

1. 先只读调查、复验历史、建立当前原版构建与回归基线。用 brainstorming 比较到达方案和保留 A 的停止选项，写双语设计、两路只读复审，展示反证、成本、样本预算及失败路径。申请我明确批准生产条件、版本归属、调参空间、选取规则、独立验证、全部统计与停止门槛。审批前仅允许原版探索与隔离诊断，探索样本永久隔离。
2. 获批后用 writing-plans 写第一阶段双语计划，等我确认才按 TDD 实施版本化工具、试点、验证和 A/A。先用负例证明能失败。不得更改旧回放语义或用旧 campaign 的 pilot 直接签发新准入。
3. 只有两个条件全部通过独立验证与首批独立 A/A，才提交冻结结果、反证、最小 E 设计、字节验证与最终实服判据，重新两路审阅后单独请求我批准 E 及判据。批准后另写第二阶段计划，等我确认后才启动 TDD。不能因准入合格自动实施。未进入的阶段记录未执行及原因。

Round 9 stopped on equal-weight support alone. Neither the order nor the load data establish causation. Get explicit design approval and plan confirmation before running the new protocol. Eligibility merely allows a separate request for E. Failed eligibility routes directly to stock regressions, independent review and reporting.

## 4. 锁定生产条件与可判历史 / Fixed conditions and attributable histories

- 每个进程用同参数、同锁文件的优化无内部插桩 aleph-server。单独构建优化诊断副本，计时前结束全部编译。隔离短路径 HOME、独立 ALEPH_HOME、TMPDIR、端口、配置、持久化、可信签名夹具和 target。记录真实 Git、OS、大小写、CPU、内存、工具链、特性、线程栈、优先级、负载、换出和压力。只用本地合成数据和授权连接，不访问外部 Search 或平台，不用真实凭据。
- P0/P1 在正式配置中分别为 0/128 个禁用但实际绑定并发布的本地 Webhook，保留 Channel 服务、类型、同一发布者和确认。反序启动、撤销、重建，交叉核对配置、登记、Published 与 Bound 的版本、完整有序 describe、Search 和 Channel 过滤、channels.list、角色、身份、作用域及状态。复验新增、重映射、并发、失败重试、撤权、立即读回及零实例后续发布。确认须同一挂载且 applied ≥ target，区分 Search 绕行。第九轮全目录 1,040/1,168 行、19 个类型、Search 1,000 行 563,139 B、cursor 9 是历史观测，当前差异须逐项解释。保留工具行原序、随机 trace 与每项摘要，不能排序或删字段掩盖差异。
- 每进程四条独立已授权经典 WS，Operator 同域，一写三读。1,000 个互异 Search 后端，预写 99，随后 100/101 交替，每次 1,000 项有效差异。每次读仅一次 Search namespace 过滤发现。验证实际路径经过中间件后标准成功出口。窗口外四连接盘点、预写后和排空后锚点。窗口内禁止额外观察请求。若要测启动版本，在独立控制或获批的新协议中预写前实测，不能从模板中取 10。
- 每次写保留请求 ID、同连接发送顺序、有效差异、应用回执、提交序号、版本来源与完整快照摘要。每读保留计划关联写、候选批次与判据、实际观测版本向量、有序 ID、原始字节及摘要、cursor、归属和证据。逐写版本若由锚点推导必须标为推导，不能冒充直接回执。复核同进程内联 FIFO、每有效批一次推进、无额外推进、每次完整读回及全局时序相容。若这些前提改变，重建可审计的全局判定后才可继续。
- 按同一单调时钟及误差、确认下界和可能提交上界验证完整历史。多解、未解释跳号、证据不足或预算耗尽均为未知，整体无解为违规，两者均停止。不能靠轮号、ACK 顺序、交替值、cursor、另一个诊断进程或区间内随意整数补证。保留旧 21 对 22/23 案例为未知。重跑穷举对照、合法多轮积压、后继可见、乱序 ACK、同值异代、过期、未来、混批、漏行、并发、失败回滚、重启及局部合法整体成环等反例。
- 定义 k = 读到的实际批次提交序号 − 计划关联写的实际提交序号。前一批 −1、本批 0、更早及后续每个 k 分列。控制交错与自然错峰分开，不能重配关联写，保留所有自然读。仪器日志校验、时钟、CPU、RSS、身份和重复键等完整要求沿用第九轮。新测量先测试跨组污染、篡改计划/标签/冻结哈希、缺层、新层、边界、权重、提前查看验证结果及失败后越级继续均被拒绝。

Use fresh optimized stock processes and separate diagnostic copies. Reestablish both real bindings and acknowledgements, four authorized classic sockets and one thousand effective changes per write. Require same-run evidence for every assignment. Keep measured revisions distinct from inferred ones. Verify the entire history and fail closed on ambiguity, invalid data or protocol drift.

## 5. 全新到达试验 / Fresh arrival experiment

以下是供审批的具体设计建议。第九轮固定检查和联合门槛必须保留，新增选参和验证规则须在看到本轮选参数据前批准并登记，登记后禁止改动。

### A. 冻结选择方法 / Preregister selection

- 每条件用全新 A 进程独立预热 5 写并测 30 写，以实际写耗时中位数 T（偶数中间两项均值）生成整数纳秒时间表，舍入最近偶数。写间隔 max(3T, 80 ms)。预留负偏移，按零基轮次与读者槽 [0,3,7] 循环取十个偏移，连接号 1/2/3 与槽分开。预热、正式轮连续开环排程，不等前次完成。两条件共用预注册的相对偏移方案，各自固定 T。验证、A/A 和随后各臂都不得重估 T 或按结果移动到达。
- 建议用五个可反证的百分比向量，保留早到、边界和较晚到达。对照 [−10,5,40,85,96,99,100,102,110,150]。其余四例为 [−10,5,40,85,96,99,100,110,130,150]、[−10,5,40,85,96,100,110,125,140,150]、[−10,5,40,85,99,105,120,135,150,165]、[−10,5,40,85,100,120,135,150,165,180]。比较轻移边界、提高晚到比例和拉开晚到时点对支持与读写重叠的代价。仅用本轮新 A 实测。若需替换向量，先在设计中解释可控变量、生成规则和反证。
- 每方案每条件至少两个新进程，每进程预热 5 轮、正式 400 轮、1,200 次正式读取。预先平衡方案和条件先后，第二遍反向，区分进程序位、时段和负载，保存逐偏移、每读者、每半段的本批占比、积压、重叠和迟发。预注册代表性约束和本批占比跨进程漂移容差，写明依据及拒绝规则。禁止把所有读移到发布后或只挑尾延迟好看的方案。按实际原始数据报告同步、无写、旧向量与新向量的区别，不外推线上分布。
- 建议以每条件选参阶段两进程的全部正式读合并频数冻结该方案全层权重，每层 count/2400，禁止重算验证组权重。用最差条件、进程和窗口的支持余量选一个共同方案。先排除任一必要层、固定构成、稳定性或代表性未过的方案。在合格方案中最大化两种固定构成所有完整及半段 ESS/门槛的最小值，并预注册同分时依次选择本批占比极差小、与对照偏移总绝对差小、预定序号小的方案。不得用读尾改善选时点。合格集为空即停止。正确性、日志完整性或身份错误停止整项，不能借筛方案绕过。

Use a finite preregistered set including a fresh original schedule. Change read offsets only. Select a single shared schedule using the worst support margin across conditions, processes and windows. Predeclare representativeness, drift limits, ordering, sample budgets and deterministic ties. Reject the study on correctness failure. Do not select on latency.

### B. 独立验证 / Held-out validation

- 选定后先封存并校验源码、二进制、夹具、T、到达向量、种子、顺序、完整分层与有理权重、规则、门槛、环境排除和选择轨迹，之后才启动验证。建议另用每条件至少两个全新 A 进程，交替起跑，5+400 轮同规格，重复所有窗口和两种固定构成检查。逐进程判定并比较选参和验证的本批占比、迟发、重叠、漂移及条件顺序。不能按合并结果掩盖失败进程。
- 验证组不参与选参、T 估计、权重、门槛或噪声。失败立即保留 A，不试次优方案，不补读、不换权、不把验证组改称试点。验证完成并封存通过后才能开始 A/A。所有阶段在开始时和回放时检查前序清单、二进制、PID、启动身份、样本唯一性和阶段状态。阶段间绝不复用进程、样本或校准结果。

Seal the selected protocol before starting any held-out process. Use independent processes in both conditions. A failed holdout ends this experiment. Never choose a runner-up, retune on validation, pool away a failed process or reuse validation as noise data.

## 6. 不可放宽的联合门槛 / Joint gates

### 支持与分位 / Support and quantiles

1. 自然分布全部读取等权，含所有积压。相邻固定构成严格保留 k=−1 和 0 各 50%。全层固定构成按条件冻结覆盖全部实际 k 的共同权重。各臂同权，禁止合并稀疏层、插补、赋零权重或删除非相邻读。冻结后出现新层或缺少必要层即停。
2. 每个条件、进程、完整 400 轮及前后各 200 轮分别检查。每个必要层完整至少 60、每半至少 30。两种固定构成各自 ESS = 1 / Σ(wₖ²/nₖ)，完整至少 800、每半至少 400。以精确有理数判定，等号合格。仅有相邻两层时，ESS = 4 n₋₁ n₀ / (n₋₁ + n₀)，故 1,200 次中本批需 254–946 次，每 600 次中需 127–473 次。用 253/254、126/127 及对称边界做测试。存在其他层时按实际层数重新算，不能套区间。ESS 只衡量权重集中程度，不代表独立样本量或 p99 功效。
3. 单进程自然分位用最近秩。固定构成取加权经验分布首次达到 q 的最小耗时，禁止平均层分位。报前 100、前 200、后 200 和完整 400 轮，前 100 仅描述，缺层标未知。按进程及合并报告 p50/p95/p99、层数、支持、范围、逐对效应及不确定性。主指标是实际调用 send 到完整响应解析完成的单读时延。另报计划发起至解析、迟发超过 1 ms、全部在途、错失、失败及积压，不混合服务器与客户端时钟。

Retain all natural reads and both fixed mixes. Test support per process and window using exact rational weights. The equal-weight bounds above assume exactly two strata. Report individual and planned-clock distributions separately. The experimental unit for inference is an independent process pair.

### 独立 A/A / Independent noise cohort

- 通过独立验证后每条件 5 对全新进程，固定 A₁、A₂ 标签，物理顺序和条件顺序逐对反转，5+400 轮每进程。共 20 个进程，24,000 次正式读、8,000 次正式写，排除组另记。先验收所有身份、完整性、历史归属、代表性及支持量，再评估噪声。
- 每条件 × p95/p99 × 自然/相邻各半/全层固定，以同对同窗实际口径 r=A₂/A₁。完整、前半、后半各自 median(|r−1|) ≤ 5%，各至少 4/5 对 |r−1| ≤ 10%。前 200 对 400、前后半配对中位比之差绝对值各 ≤ 0.05。每标签五进程的 median(|Q后半/Q前半−1|) ≤ 10%。相同二进制不要求方向性胜出。逐格冻结完整窗噪声，报告逐对留一范围和 10,000 次配对自助区间，不能据此宣称等效。
- 两臂迟发率绝对差 ≤5 个百分点且迟发 p95 绝对差 ≤1 ms，须同对同时满足，每条件至少 4/5 对，20 对时 16/20。各阶段都执行，报告绝对迟发率。预注册 Python 版本和固定种子，沿用 Python 3.14.2 Random(20261215)，每阶段重置，按 P0、P1 顺序分别抽进程对索引，条件内各尾和构成共用，最近秩 2.5%/97.5%。
- 记录编译竞争、负载、优先级、压力和换出。仅预注册的环境事故如确有 cargo/rustc 编译竞争、换出增长、严重内存压力或配置不匹配，且已排除正确性错误时，允许按原规则保留整对再整对重跑，最多两次。工具版本探测不算编译。选参与独立验证默认不重跑。缺压力或身份记录、版本不明、漏发、超时、失败、缺层、支持不足、漂移或自然慢请求不得用重跑消除。保存所有原始组、排除理由与退出码。

Require every endpoint, composition and half to pass. Report paired absolute deviations, drift, arrival imbalance, bootstrap intervals and leave-one-out sensitivity. Do not impose directional wins on A/A. A failed condition, tail, mix or required window blocks E. Treat genuine environmental exclusions separately from data or correctness failures.

## 7. E 的后续决策，当前未授权 / Future E decision only

首批 A/A 合格后展示每格噪声、未解释成本、反证和风险，单独申请审批。仅允许研究标准成功的 jsonrpc、result 和 id 所有权转移，保留错误、非标准组合、回退和 traceparent 同级位置。复核所有入口与绕行。用第九轮第三节完整变异集、真实 WS/Web v1/IPC、全字节对照、分配和析构诊断验证等价、无隐藏克隆及成本转移。不得放宽授权、生命周期、租约、错误优先级或发布确认。

若另获批准并确认第二计划，只准一次 E 初筛。每条件初筛 5 对、正式 20 对、独立复测 A/A 噪声 5 对、全新复测 5 对。各阶段独立，第二噪声组同门槛。P0/P1 的 p95、p99 四项在自然及两种固定构成都要通过。E/A 比小于 0.99 为胜，0.99 至 1.01 含端点为平，大于 1.01 为负。胜数各至少 4/5、16/20、4/5。正式与复测各格 1−median(E/A) ≥ max(10%, 2×首批噪声, 2×复测噪声)，10,000 次配对自助 95% 区间上界 <1。前 200、后 200、完整 400 的配对中位比都 <1，前 200 与 400 中位比差绝对值 ≤0.05。完整计划口径中位比 ≥1 或构成方向冲突即否决。写 p95、单位工作服务 CPU、峰值 RSS、同步读、各小型与相邻 RPC 双尾的中位回退分别 ≤5%。任一协议、授权、完整性、正确性或保留门槛失败，停止并保存候选 diff、源码、二进制、原始数据及淘汰原因，撤回生产改动并重验 A。

No E work is authorized. A future approval must cover the minimal success path, byte equivalence and final service criteria. Require both conditions, both tails, all three mixes, fresh noise cohorts and independent replication. Do not substitute diagnostic timings, pooled samples or one favorable endpoint for this decision.

## 8. 回归、封存与最终答复 / Regression, evidence and handoff

- 按第九轮任务第三至八节和计划 T10 完整执行适用的原版基线、最终回归、辅助矩阵、历史机制和真实服务验收，即使在试点停止也要完成。当前原版和最终版本先跑下列两种 Core 配置。分别保存 stdout、stderr、退出码、测试二进制哈希、用例名与忽略项，每份日志跑检查器，失败后继续另一配置及独立验收，保留首次错误和同二进制隔离复现。按实际平台检查，未测平台明列。不得靠零用例、加忽略、放宽断言或超时变绿。

~~~sh
RUST_MIN_STACK=134217728 cargo test --locked -p alephcore --lib -- --test-threads=8
env -u RUST_MIN_STACK -u RUST_TEST_THREADS cargo test --locked -p alephcore --lib
# Run for each captured stdout log on macOS.
python3 -B scripts/check_core_regressions.py core "$LOG" --platform macOS
~~~

- 复核第九轮六份检查器退出 1。大栈八线程起点 22,195/4/45、最终 22,196/3/45，串行补测 22,197/2/45，短路径区分大小写并行 22,194/5/45。两次默认栈 sessions_send 溢出 SIGABRT。逐项复查 Seatbelt 目录、大小写、Unix socket、Runtime 终止事件、EOF、bind 与 PoisonError、历史数据库 I/O。另列旧网络 restart_required 对 applied、项目目录双入口完成后回复可见性。不能预设故障同因或已修复。
- 执行历史及新增 Python 自测、测量脚本、tree-sitter 0.25.2 与 tree-sitter-rust 0.24.2 的模式测试、MCP Provider、Projection 示例、专项探针、两项 wiring audit、fmt 与 Clippy。所有补丁在隔离副本 git apply --check 并核验实际 hunk、编译与非空用例。复跑 0/1/16/128 Channel、Search 全矩阵、同步与无写、固定载荷有无 trace、直接与持久化构造次数、租约与回滚、角色轮换和重绑、幂等、真实 Web v1 Voice 预算边界、签名 Webhook、飞书可信往返、网络实时启停与绑定。辅助格至少 5+30，30 样本 p99 即最大值。诊断不替代主测。
- 按实际日期创建唯一双语 specs、plans、runs，更新相关架构、定位与 Graphify 并逐一对照源码。持久保存命令、退出码、原始请求响应、时钟、环境、构建、哈希、规则、选参轨迹、验证封存、各批表、失败与排除、审阅处置。清单 SHA-256 及所有派生表在全新进程从独立完整检出复算，回放不能依赖本轮工作树路径。按生产、测试、工具与诊断、文档统计文件及增删行。
- 最终先答哪个到达方案因何入选、各条件每个进程的前后半和完整窗支持量、未参与选参的验证是否通过、独立 A/A 各格噪声与漂移、哪些反例推翻结论、能否申请 E。逐项回答第九轮第八节问题，未运行写原因，未测值写未知。附完整 SHA、工作树、分支、main 漂移、回归及所有原始失败、证据和清单、复跑命令、设计、计划、报告与下一步。保留 A 同样是有效交付。

Complete all applicable stock acceptance work even after a stop. Preserve initial failures, excluded groups and negative results. Verify manifests and regenerated tables from a separate checkout. Deliver bilingual records, paths, full commit identities, limitations and a clear eligibility decision. Leave the local worktree and branch for review.
