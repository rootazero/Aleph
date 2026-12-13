# Zahir 第五轮原子发布实验设计 / Round 5 atomic publication experiments

以本地 `main` 的 `f43154b5c93a1e53175a041e216a4f9f40abd7a1` 为 A。[任务、完整验收矩阵和复跑入口](../prompts/2026-12-13-zahir-atomic-publication.md)与本文共同定义实验。候选待审批。目标是让 1,000 行同 ID、同可见域 Resource 替换期间的 `capabilities.describe` 读者稳定少等，同时保护写者、授权、路由和回收。没有候选通过就保留 A。100 倍与代码减半是愿景。

A is the local main revision above. The [brief, acceptance matrix and replay commands](../prompts/2026-12-13-zahir-atomic-publication.md) apply in full. The proposals await approval. Reduce both discovery tails during 1,000 same-ID, same-scope replacements while preserving writer progress, authorization, routing and reclamation. Retain A if neither candidate qualifies. Report actual speed and net lines against the aspirations.

## 原版鉴别实验 / Discriminating baseline

同一二进制对自身，默认与挂载各 5 对，独立进程各预热 5 次、保留 30 次。下表每行 300 次，单位 ms。无插桩使用 Cargo release 全库测试入口。独立诊断使用同版源码与依赖、优化参数和独立产物目录，使用轻量测试入口。两组各自分析。构造不含 JSON 编码。p95、p99 是第 285、297 位。

Each row pools ten processes running identical A against itself, five warmups and 30 samples each. Plain uses the Cargo release library test binary. Diagnostics use a separate optimized probe entry and output directory with matching source and dependencies. Interpret each series separately. Describe excludes JSON encoding. Nearest ranks are 285 and 297. Times are ms.

| 目录与入口 / Scope and entry | 旧/新 / Old/new | 读 / Read p50,p95,p99 | 各轮读 / Round p95 range | 写 / Write p95 | 持锁 / Hold p95 |
|---|---:|---:|---:|---:|---:|
| 默认 / Default plain | 287/13 | 0.970, 1.177, 2.795 | 1.065–2.795 | 2.161 | — |
| 挂载 / Mounted plain | 2/298 | 2.610, 3.160, 3.667 | 2.701–3.726 | 2.018 | — |
| 默认 / Default diagnostic | 245/55 | 0.993, 2.818, 3.499 | 2.370–3.499 | 2.561 | 2.306 |
| 挂载 / Mounted diagnostic | 0/300 | 2.543, 3.347, 3.733 | 2.878–3.733 | 2.045 | 2.040 |

默认普通读超过 2 ms 的 13 次均为新批。第 285 位是旧批，第 297 位是新批。旧批 p95 为 1.111，新批为 3.048。30 次中有两次新批就可能使第 29 位进入慢尾。第四轮借键的 [570→595 次旧读反例](../runs/2026-12-13-zahir-replacement-write-lock.md) 在本轮仍有解释力。版本由竞争决定，仅作分层说明。无争用 1、2、100、1,000 行替换 p95 为 0.00162、0.00287、0.12729、1.51862。

All 13 default plain reads over 2 ms saw the new batch. The p95 observation saw the old batch and p99 saw the new. Within revisions, p95 was 1.111 and 3.048. Two new reads can move rank 29 of 30 into the slow group. This reproduces the sensitivity behind [round four's mix shift](../runs/2026-12-13-zahir-replacement-write-lock.md). Revision is an outcome. Stratification is descriptive. Isolated replacement p95 at 1, 2, 100 and 1,000 rows was 0.00162, 0.00287, 0.12729 and 1.51862.

逐请求取构造耗时 D、读锁等待 W、等待与确定持锁区间的交集 O。先验证 0 ≤ O ≤ W ≤ D 和互斥子段之和，再扣除各自交集并重排。默认诊断的 p95、p99 样本分别与持锁重叠 1.777、2.474。默认诊断中 55 次有重叠，挂载 300 次。下表假设其余区间固定，不能预测改动后的调度或收益。

For each call validate describe D, wait W and definite writer overlap O, with 0 ≤ O ≤ W ≤ D and disjoint contributions summing to O. Subtract per sample then rerank. Default diagnostic ranks 285 and 297 overlap by 1.777 and 2.474. Default has 55 overlapping samples and mounted has 300. Holding all other intervals fixed yields this sensitivity analysis. Scheduling can change under treatment.

| 诊断 / Diagnostic p95,p99 | D−W | D−O | 仅扣树预检 / Exclude tree checks | 仅扣目录删除 / Exclude removal | 仅扣覆盖 / Exclude overwrite |
|---|---:|---:|---:|---:|---:|
| 默认 / Default | 1.117, 1.288 | 1.128, 1.288 | 2.339, 2.976 | 2.772, 3.445 | 2.012, 2.289 |
| 挂载 / Mounted | 1.157, 1.523 | 1.173, 1.535 | 2.902, 3.194 | 3.315, 3.697 | 2.407, 2.604 |

默认诊断累计持锁墙钟中，覆盖占 45.05%，树预检（原补丁含代次写入）占 25.63%，树提交（从删除旧键起）占 8.03%，删除 2.37%，树等待 0.003%。覆盖段每批分配中位数 4,000 次、释放 14,000 次。树预检 4,002 次分配，不能把全部归于重复检查。另用 macOS `sample` 对 test 生命周期和发现混合负载采样，三次在目录替换栈下见树调用 79/170、107/225、80/178。采样时有其他编译，仅作调用路径旁证。原版两种全库配置各 21,853 通过、0 失败、42 忽略，Core 清单各 70 项通过。

Default aggregate hold wall shares are 45.05% overwrite, 25.63% preflight including the generation write in the original patch, 8.03% tree mutation starting at retirement, 2.37% removal and 0.003% tree wait. Median overwrite allocations/frees are 4,000/14,000. Only a subset of the 4,002 tree-check allocations could be redundant. Three macOS `sample` traces on the mixed test fixture found the tree call under 79/170, 107/225 and 80/178 registry replacement frames. Other builds were active during sampling. Use this only to confirm paths. Both library configurations passed 21,853 tests with zero failures and 42 ignored. Both Core checks passed 70 entries.

即使逐样本扣掉整个树预检交集，默认诊断各轮 p95 仍为 1.971–2.976，与原 2.370–3.499 重叠。扣掉删除交集为 2.336–3.445。两项都无法仅靠这组固定调度推导出稳定收益。实际改动还可能影响调度和读写 CPU 竞争，保留独立的无插桩对照。

Even subtracting the entire tree-check overlap leaves default diagnostic round p95 at 1.971–2.976, overlapping the original 2.370–3.499. Excluding removal leaves 2.336–3.445. Neither calculation establishes stable gains. Actual scheduling and CPU contention may also shift, so the plain comparison remains decisive.

## 提交边界 / Commit boundary

1. [SearchHandle::publish](../../../src/search/handle.rs) 构造注册项和按 ID 索引的 Provider，进入发布门。[Facade](../../../src/capability/zahir_facade.rs) 交给 [ProviderRegistry](../../../src/capability/provider_registry.rs)。输入构造不读当前目录。Facade 在注册表已关闭时先拒绝非空批。/ Search prepares registrations and the provider index before its publication gate. The facade rejects a nonempty batch on a closed registry before forwarding it.
2. 目录写锁内匹配本注册表旧令牌，按输入顺序验证描述符、已有 ID、批内重复和版本。目录键只含全局 ID。/ With the registry write lock, match current tokens, then check descriptor validity, existing IDs, duplicates in input order and revision capacity. Global directory identity uses ID alone.
3. [OwnershipTree](../../../src/capability/ownership.rs) 在内锁下重验签发树、绑定编号与可见域，检查生命周期、目标域冲突及两种计数容量。通过后才推进代次与编号、删除旧键、写入新绑定并清空其 claim。树锁先释放。/ Under its own lock the tree rechecks issuer, binding nonce, scope, lifetime, conflicts and both counters. Only then advance counters, retire keys, replace bindings and reset claims. Release the tree lock first.
4. 目录删除未覆盖项，按令牌 ID 取回 `pending`、设版本、取 `provider_id()`、覆盖并同步析构。回调在目录解锁前提交真实路由，解锁后通知。正常空批也回调，但不通知。不能把两个独立 HashMap 的迭代顺序当成对应关系。/ Remove unmatched entries, recover pending values by token ID, stamp the revision, obtain provider ID and overwrite with synchronous destruction. Publish routes before registry unlock and notify afterwards. A normal empty no-op invokes the callback without notifying. Never zip independent hash maps.
5. 版本耗尽拒绝新增。撤权成功仍保留目录、跳过回调，仅真实撤权通知。Search 单独退役旧路由。/ On revision exhaustion reject additions. Withdrawal retains the directory, skips the callback and notifies only on actual revocation. Search retires old routes separately.

## 方案与预测 / Approaches and predictions

- **A 原版 / Unchanged.** 普通 p95 已可能是旧批，缩短持锁能否稳定改善它仍未知。保留 A 作为默认结果。/ The plain p95 can already be an old read. Shorter holds may leave it unchanged. A is the fallback.
- **B 树预检 / Tree preflight, first.** 仅 Resource 入口以私有类型携带目录 `pending` 的唯一 ID 证明。由键导出树键，预检写入连续批次，复用同一提交逻辑。消除第二张批内去重表的插入与散列。保留当前树状态重验、撤销集合和通用入口的去重。不得接受任意迭代器声称唯一。预计每千行少 1,000 次批内哈希插入，预检持锁缩短。连续存储仍可能分配，比较字节及峰值。若需复制事务逻辑或改变对外契约，放弃。/ Pass uniqueness through a private Resource-only view of the directory map, deriving tree IDs from its keys. Collect checked entries contiguously and share the commit code. Preserve live checks, the retirement set and general-path deduplication. No unchecked iterator can assert uniqueness. Predict 1,000 fewer secondary hash insertions and shorter preflight. Measure contiguous storage and peak bytes. Reject if this duplicates transaction logic or changes an external contract.
- **C 目录删除 / Directory removal, separately from A.** 首次查 `retiring` 时记录会被覆盖的项。向树提供全部匹配令牌，提交仅删除未覆盖项。预计同 ID 批省 1,000 次 `pending.contains_key`，额外写标记可能抵消收益。比较混合改名和纯撤回。/ Mark overwrites at the first retirement lookup. Pass every matched token to the tree and delete only unmatched entries. Expect 1,000 fewer pending lookups. Flag writes may erase the gain. Include mixed renames and pure withdrawal.
- **暂不采用 / Deferred.** 快照可能移走更多覆盖工作，但需验证并发重试、双份峰值、最后引用及发送端关闭。现有数据未证明默认 p95 依赖该段。改变快照、锁序、发布协议、授权或外部契约需另行审批。不复用第四轮延后析构或借键方案。/ Snapshots may move more work but introduce retry, duplication, last-reference and sender-close questions. The evidence does not establish dependence of plain p95 on this stage. Any snapshot, ordering, publication, authorization or external contract change requires separate consent. Exclude previously rejected drop deferral and borrowed keys.

### 审阅后明确的实施选择 / Decisions following builder review

- 审批本文后再写计划。B 允许修改 `pub(crate)` 私有入参并同步迁移调用方，保留外部、跨层和通用入口的行为。C 只改目录，不删减交给树的令牌。两者都不改锁序、快照、路由或授权。/ Plan after design approval. B may change crate-private input types and migrate callers together, preserving public, cross-layer and general-path behavior. C changes only the directory and passes the full token set to the tree. Neither changes locks, snapshots, routes or authority.
- 对每个固定提交从干净导出重新生成匹配的诊断补丁。`trace` 和控制器只注入一次性副本。保存补丁、哈希、`git apply --check` 与阶段顺序校验。正式配对重新测 A 和候选。两端 `tree_check` 从获得树锁后覆盖到第一处状态变更前，代次写入归 `tree_commit`，不复用上表的旧分段。`remove` 始于目录版本处理完成后，止于覆盖前。保留零工作区间，分段不能吞掉前移或后移的工作。边界无法对齐就停止判胜。/ Regenerate and archive a diagnostic patch for each pinned clean export. Inject trace and control modules only into disposable copies. Check patch application, hashes and event order. Remeasure A and the candidate together. Both sides end tree checks before the first mutation and charge the generation write to `tree_commit`. Do not reuse the preliminary split above. Time removal from directory revision handling to overwrite. Keep empty intervals and account for displaced work. Incomparable boundaries disqualify a result.
- 在独立计数副本中要求目标操作为零，A 在千行同 ID 替换中应记录 1,000 次对应插入或反查。行为负对照分别故意漏掉目标域冲突检查、丢弃新覆盖项，确认断言失败。未变异的 A 与候选均须通过。/ Use separate counting copies to demand zero targeted operations and demonstrate failure on A with 1,000 inserts or lookups. For behavior controls omit a destination conflict check or drop an incoming replacement in disposable mutants. Require the unmutated A and candidate to pass.
- 判胜按轮。每轮 30 个样本取第 29 和第 30 位，主测 20 对和复测 5 对独立判定。合并 600 和 150 个样本仅报告分布。保留每次版本和交集，分层不作因果证据。历史轮次仅用于提出反例，`567aab256d` 已是本轮 A 的祖先。/ Decide on ranks 29 and 30 in every round of 30, independently for 20 primary and five replication pairs. Pool 600 and 150 observations only for reporting. Retain revision and overlap per sample. Strata are descriptive. Earlier runs inform counterexamples only. A already contains the issuer fix.
- 实服使用隔离本机进程与仓库签名回调夹具。飞书走私有临时安装、签名校验与可信路径检查。无需外部账号，不宣称远端投递。/ Use isolated local servers and repository signed callback fixtures. Stage Feishu privately and verify signatures and trusted paths. No external account or remote delivery claim.

### 额外反例 / Additional controls

独立审阅提出一个未验证的内部租约问题。两套独立 Facade 首次注册相同 Search ID 时，用一方签发的 `BackendLease` 向另一方做内部校验，对照本地有效、撤回及重发后的租约。记录结果，区分内部可接受性与外部可达性。发现授权问题时单独报告，改变授权边界前另行审批。

Independent review raised an unverified internal lease question. Compare validation of a `BackendLease` across two independently initialized facades publishing the same Search ID with valid local, withdrawn and republished controls. Distinguish internal acceptance from external reachability. Report any authorization issue separately and seek approval before changing that boundary.

原版调研通过现有 Search 配置入口完成 35 次千行发布，446 次竞争读中 26 次旧读覆盖 23 轮发布。有编译干扰，只验证可行性。对每轮取配置请求开始及旧读开始的最大值为下界，取配置回执及新读结束的最小值为上界。仅当同一读覆盖整个非空区间才计入。要求完整批次和写后新版本，实服目录允许其他来源推进版本。

The live pilot ran 35 updates and 446 racing reads. Twenty-six old reads bracketed publication across 23 updates. Concurrent builds restrict this to feasibility evidence. Per round bound publication below by the latest patch start or old-read start and above by the earliest patch acknowledgement or new-read end. Only count a read containing that whole positive-width interval. Require complete batches and a fresh post-update revision. Other live sources may also advance the catalogue.

## 验证与停止 / Verification and stopping

首先修复回放检验，负例为 `dense,5` 改成 999 行却误报末行、缺整组 RACE、30 ns 并发窗口缩到 18、10 ns 读外层缩到 1。旧格式仅显式回放。新日志拒绝缺失、重复、错配、跨位字节错误和不可能区间。工具变化与生产结论分列。原版实测存于本树 `target/evidence/`，含 `aa-check.log`、`stage-bound.log`、`stack-{4,5,6}.txt`、`replay-negative.log`、原始日志、二进制摘要、命令与退出状态。

First harden replay against the reproduced wrong-row diagnostic for 999 rows at `dense,5`, absent RACE series, a 30 ns window reduced to 18 and a 10 ns describe reduced to 1. Legacy replay must be explicit. Reject missing, duplicate, mismatched, rollover and impossible records. Report tooling separately. Local files above retain baseline tables, raw samples, hashes, commands and statuses.

每个候选先运行机制负对照和行为变异测试。两种目录分别强制写先、扫描先、两次读取间写入，使用有界握手和 panic 唤醒。逐行核对完整相邻批次、顺序、载荷、指纹与原 cursor，写后必新。执行任务全部隔离、冲突、耗尽、关闭、错误优先级、失败回滚、通知及 Search 真实路由用例。等价冲突不依赖随机迭代顺序。千行夹具回调为空。若准备移出锁，须在提交前插入第二写者和撤回，验证重验。保留真实锁序与同步清理。

For each candidate demonstrate failing mechanism and behavior controls. Force writer-first, scan-first and between-read orders in both directories with bounded handshake and panic wakeups. Check complete adjacent revisions, IDs, ordering, payload, fingerprints, original cursor and fresh post-commit reads. Run the brief's isolation, conflict, exhaustion, closed-state, precedence, rollback, notification and live Search route cases. Do not rely on random hash order for equivalent conflicts. The 1,000-row fixture has an empty callback. Any earlier preparation requires intervening replacement and withdrawal tests. Preserve lock order and charge synchronous cleanup.

同机同参数先编译再计时，交替 AX/XA。两目录各 test 和优化诊断各 5 对以上、优化无插桩 20 对与另起进程 5 对，均预热 5、采样 30。每轮 p99 是最大值。主测及复测默认普通读 p95 和 p99 均须全胜且候选最慢轮快于 A 最快轮。诊断持锁 p95 同样须逐对缩短、轮值范围严格分离且有机制解释。按同一反向标准检验挂载、写等待与总耗时、无争用、CPU、内存。保留全样本及原权重，分别报告阶段、释放不确定性、竞争窗口吞吐与任务要求的各项对照。正确性失败、转移成本、稳定退化或收益不稳即撤回并保存差异。

Finish matched builds before timing. Alternate AX/XA for both directories, at least five test and five optimized diagnostic pairs, 20 plain optimized pairs plus five fresh pairs, with five warmups and 30 samples. Round p99 is the maximum. In both plain series require every default p95 and p99 pair to improve with disjoint round ranges. Require every diagnostic hold p95 pair to improve with disjoint ranges and an explained mechanism. Apply the symmetric regression rule to mounted, writer wait and total, uncontended operations, CPU and memory. Preserve all observations and weights. Report stages, release uncertainty, role throughput over summed windows and all controls in the brief. Withdraw and archive any semantic failure, cost shift, stable regression or unreliable gain.

实服重放授权、网络、签名回调、可信飞书及 Channel 0/1/16/128 实例各 5 对，16 反序另 5 对，单连接 20+200。千行 Search 用现有 `config.patch`，按实读版本及请求边界证明发布落入请求窗口，单列往返，不据此推断锁等待。两种全库配置按完整失败名对比。独立审阅事务和计量，双语报告、定位、参考和图谱随结果更新。具体私有类型、采样工具和测试组织由实施者选择。

Repeat live authorization, network, signed callbacks, trusted Feishu and Channel series at 0/1/16/128 instances, five pairs each plus five reversed at 16, single connection with 20+200 calls. Use existing `config.patch` for 1,000 Search resources. Require observed revision and client intervals bracketing publication. Report round trips separately without inferring lock waits. Compare both library failure sets by full name. Independently review transactions and measurement, then update bilingual evidence, locator, references and graphs. Private type names, profiling tools and test organization remain implementation choices.
