# Zahir 同 ID 替换的写锁成本 / Write-lock cost of same-ID replacement

## 目标与范围 / Intent and scope

沿用[第四轮任务及验证入口](../prompts/2026-12-12-zahir-replacement-write-lock.md)。起点 A 为本地 main `66ae72f3cfa6c699f7a8fafbc6730181abef08e8`。一名写者一次替换 1,000 个同 ID Resource，另一线程调用 `capabilities.describe`。目标是在不损害写者进度、调用总成本和原子发布的前提下，同时降低写锁持有时间与读 p95、p99。100 倍和代码减半按实测比值与净行数报告。零生产差异是有效结论。

Start at A above and follow the [round-four brief](../prompts/2026-12-12-zahir-replacement-write-lock.md). One writer replaces 1,000 same-ID Resources while a peer calls `capabilities.describe`. Reduce exclusive time and read p95 and p99 together while protecting writer progress, whole-call cost and atomic publication. Report measured ratios and net lines against the aspirations. A zero production diff is a valid result.

Rust Core 保有状态和授权。维持 Capability 契约、读取路径、作用域、模式、路由、Harness、锁序和同步发布协议。禁止跨调用者授权缓存、同步锁跨 await、后台清理和计时窗口外转移工作。若须改快照架构、锁序或发布协议，提交证据后另行确认。

Keep authority in Rust Core and preserve Capability contracts, reads, visibility, modes, routing, Harness, lock order and synchronous publication. No shared authorization cache, synchronous guard across await, deferred cleanup or work shifted outside measurement. Bring evidence for separate approval before changing snapshots, lock order or publication protocol.

## 原版观察 / Starting observations

[第三轮](../runs/2026-12-12-zahir-discovery-lock-contention.md)的默认与挂载 A/B、A/C 原始 A 端日志共 600 次，599 次 `publish` 在三个外层持锁阶段中最长。该段同时覆盖旧项处理、目录覆盖和空回调。本轮用锁定依赖重建 A，未优化诊断默认及挂载各 30 次，60 次均为 `ownership_commit` 更长。不同构建和轮次不能直接比较，候选须由本轮优化诊断和独立剖析共同支持。

In 599 of 600 historical A samples from [round three](../runs/2026-12-12-zahir-discovery-lock-contention.md), `publish` led the three outer phases, including old entries, overwrites and an empty callback. In all 60 fresh unoptimized diagnostic samples ownership took longer. Build classes and rounds differ. Use fresh optimized diagnostics with independent profiling to select candidates.

| 本轮 A，单进程各 30 次 / Fresh A, 30 per process | 默认 / Default | 挂载 / Mounted |
|---|---:|---:|
| 未插桩 release 读取 / Plain release read p50, p95, p99 (ms) | 0.979, 2.354, 2.569 | 2.472, 2.652, 2.824 |
| 未插桩 release 读取超过 2 ms / Plain release reads over 2 ms | 2/30 | 30/30 |
| 未插桩 release 替换 / Plain release replace p50, p95, p99 (ms) | 1.627, 1.853, 1.898 | 1.476, 1.635, 1.804 |
| 未插桩 test 读取 / Plain test read p95, p99 (ms) | 11.132, 11.146 | 11.072, 13.185 |
| 未插桩 test 替换 / Plain test replace p95, p99 (ms) | 6.867, 6.880 | 6.533, 8.630 |
| 诊断 test 持锁 / Diagnostic test held p95 (ms) | 7.748 | 7.814 |
| 诊断累计占比，预检 / 树 / 发布 / Diagnostic shares, preflight / tree / publish | 20.25% / 46.85% / 32.88% | 20.22% / 46.97% / 32.79% |
| 累计读等待与确定持锁重叠 / Cumulative read wait overlapping confirmed hold | 99.868% | 99.866% |
| 诊断读到旧批 / 新批 / Diagnostic old / new reads | 0 / 30 | 0 / 30 |

原版 release 使用 `opt-level=3`、`codegen-units=64`，日志为 `release-default.log` 和 `release-mounted.log`，每组一个进程，仅作起点。旧补丁在树锁取得后才启动 `tree_preflight`。逐样本从 `ownership_commit` 扣除它和 `tree_commit`，默认组剩余 1,084–3,000 ns，挂载组 1,000–3,667 ns，各占累计树阶段的 0.0481% 和 0.0474%。这些 test 样本的剩余时间包含取锁、释放与其他开销，只能给出等待上界。保持读端生产代码和注册表先于树的锁序，仍可在原锁内消除重复的键构造和查表。

Plain release logs above use `opt-level=3` and `codegen-units=64`, one starting process per fixture. The original patch starts `tree_preflight` after acquiring the tree mutex. Subtracting this and `tree_commit` from each `ownership_commit` leaves 1,084–3,000 ns default and 1,000–3,667 ns mounted, 0.0481% and 0.0474% of the respective test totals. These residuals include acquisition, release and other work and only bound waiting from above. Keep production reads and registry-before-tree order unchanged. Redundant key construction and lookups inside the original locks remain eligible.

读取计时从调用 `describe_mounted` 到响应构建完成，另计 JSON 编码。诊断的所有竞争样本都读到新批，旧批证明来自可控交错。持锁重叠可包含线程失去调度的时间。

Read latency spans `describe_mounted` through response construction, with JSON encoding separate. All natural diagnostic samples returned the new batch. Controlled scheduling supplies old-batch evidence. Hold overlap can include descheduling.

本地证据位于 `target/evidence/base/`，包括 `matrix.log`、`mounted.log`、`diag{,-mounted}.json`、`prior-stage.tsv`、`controlled.log`、`focused.log`、`failed.txt` 和真实服务日志。30 个样本的最近秩 p99 是最大值。原版全库 21,719 通过、73 失败、42 忽略。较上轮 A 新增 watcher 与 model catalog 两例，单独复跑均通过。保留完整失败集。

Local artifacts above cover raw timings, diagnostic and controlled runs, live fixtures and full failures. Nearest-rank p99 at 30 observations is the maximum. Record all 73 failures alongside 21,719 passes and 42 ignored tests. The watcher and model catalog additions relative to prior A passed individually.

## 方案选择 / Approaches

1. **按分段证据筛选，用户已选。** 在 A 上先定位读等待重叠和可避免工作。优先验证高重叠且有独立证据的最小变更。可能包括少构造一次键、减少重复查表、提前准备纯输入或同步移出旧值析构。逐项从 A 起跑，禁止叠加假设。若证据相当，先试语义变化最小者。无合格候选则交付诊断与反证。
2. **仅优化键操作。** 改动边界窄，可能错过旧值析构或树内预检主导的工作。
3. **固定增加锁外准备实验。** 可能改变排队顺序、错误优先级和内存峰值，即使阶段占比很低也需承担并发验证成本。

1. **Evidence-led selection, chosen by the user.** Rank avoidable work by overlap and independent evidence. Test minimal changes to key construction, repeated lookups, input preparation or synchronous destruction separately against A. Break ties by smaller semantic impact. Deliver evidence alone if none qualifies.
2. **Key operations only.** Narrow scope may miss destructor or tree validation cost.
3. **Always test earlier preparation.** Requires ordering, memory and interposition checks even when preparation is immaterial.

## 计时与归因 / Timing and attribution

提交可复跑的补丁、控制器、分析器、事件格式及回归测试。仅在一次性导出副本应用诊断补丁，正常路径不插桩。用符合实际输入格式的最小夹具重现两种反例。保留旧日志的复跑入口并标识缺失字段，禁止用旧日志判定新分段。按进程、夹具、样本、角色和访问序号关联事件，线程本地收集，出锁后输出。以调用方的单调时钟覆盖整个替换，包含返回前清理。单独记录批次构建和调用者替换旧令牌数组，两端计时边界一致。使用下列嵌套区间。

Commit the replayable patch, controller, analyzer, event format and regressions. Apply instrumentation only on disposable exports. Reproduce both counterexamples with minimal valid input fixtures. Retain legacy replay, label missing fields and exclude legacy data from new phase decisions. Collect thread-local events by process, fixture, sample, role and access index, emitting after unlock. Caller-side monotonic timestamps include all cleanup before return. Track fixture construction and caller token disposal separately with identical boundaries. Nest intervals as follows.

```text
call
  prepare → request → acquired
  writer hold
    match prior tokens → check descriptors, conflicts and duplicates → check revision
    tree request → acquired → validate → commit → release begin/end
    remove → overwrite and replace entries → publish callback
  release begin/end → notify → remaining local drops → return
```

按真实执行顺序记录，提前失败、空批、耗尽撤回各有独立事件集合。守卫或等价机制在每个退出路径包住真实释放，不改变局部变量的相对析构顺序。旧目录项、被丢弃的同值键、树绑定和 claims 可能在锁内释放。用粗粒度区间、分配与释放计数和独立栈采样核对，必要时用单独生命周期探针追踪最后引用。不要给每行读时钟。无法拆开的析构标为包含成本，报告对应上界与未归属时间，不从分位数相减推导单项。

Record distinct paths for errors, empty operations and exhausted withdrawals. Bracket actual release on every exit without reordering local drops. Check discarded equal keys, old entries, bindings and claims with coarse spans, allocation and deallocation counts, independent stack sampling and separate last-reference probes as needed. Avoid per-row clocks. Label inseparable drops as inclusive costs with bounds and residuals. Never subtract quantiles.

逐样本计算每次读等待与确定持锁区间及各互斥子段的交集。单报释放窗口、残差和调度不确定性。校验时间单调、嵌套、真实命中次数、提交与返回、行数、轮次和完整性。禁止把丢失的阶段计为命中。原版反例 `replay-counterexample.log` 中调用 11 ns、持锁 2 ns、内部 999 ns 仍被接受，须用自动测试拒绝。

Intersect each read wait with confirmed hold and disjoint child intervals per sample. Separate release uncertainty, residuals and descheduling. Validate ordering, nesting, actual hits, commit and return, rows and round completeness. Regression tests must reject absent stages and the accepted baseline counterexample of a 999 ns child inside a 2 ns hold and an 11 ns call.

## 正确性门槛 / Correctness gates

- 每项候选先写能暴露错误的用例，保留失败与通过记录。关闭检查在前，随后按输入顺序检查声明、既有冲突和批内重复，再检查 revision、树约束与计数器。树内无序映射不承诺多个错误的固定 ID。覆盖批末冲突、撤销、处置、过期、同 ID 换域、旧 claim 和租约、重复撤回、空批、generation 和 binding nonce 耗尽。失败回滚且无回调或通知。正常空批仍回调一次，仅变化时解锁后通知。版本耗尽仅允许撤权，保留目录、跳过回调，按实际撤权通知。Search 同步清空路由。
- 真实锁控制写者先到、扫描先到和两次读之间写入。使用有界等待、真实阻塞证据和对端 panic 唤醒测试。逐行核对 ID、顺序、版本、载荷、schema 指纹和原 cursor。只接受相邻完整批，提交后读完整新批。若提前准备，强制另一写者或撤回插入，提交处重验全部可变状态。若试移出析构，先证明旧授权在回调前失效，保持回调和通知语义，验证外部持有和最后引用两种情况，并计入返回前清理及峰值内存。
- 分别验证同树不同注册表及独立树相同首次注册。当前令牌字段无树身份，独立树计数器都从零起步。先用真实 API 复现并区分内部误用与实际调用可达性。若复现，建议单独提交内部令牌来源校验及回归，限于阻止跨树误用，维持合法调用、外部格式和授权协议。原始 A 单列，另报修复本身的成本，所有候选与同样修复的基线配对。若需改变授权或发布协议，暂停相关修改并提交证据。
- 千行探针使用空回调。原版 Search 实测一次 `office` → `ddg` 各一条，覆盖旧路由和租约失效及在途完成。另经 `SearchHandle::publish` 同名替换两个可计数后端，核对新绑定和实际新路由调用、旧路由拒绝、冲突回滚和耗尽撤权。报告实际条目数。

- Start each candidate with a falsifiable regression and retain red and green evidence. Preserve closed checks, per-input descriptor, incumbent and duplicate errors, then revision and tree checks. Do not impose an error ID order on unordered tree traversal. Cover late conflict, revocation, disposal, expiry, scope changes, stale claims and leases, repeated withdrawals, empty batches and both nonce limits. Failures roll back without callback or notification. Normal empty batches still publish once. Notify after unlock only on change. Exhaustion permits authority withdrawal only, retaining directory entries and skipping the callback. Notify only on withdrawal and clear Search routes synchronously.
- Prove writer-first, scan-first and between-read schedules with real contention, bounded waits and panic wakeup. Verify every ID, order, revision, payload, schema fingerprint and original cursor. Accept only adjacent whole batches and the full new batch after commit. Interpose a writer or withdrawal after early preparation and revalidate mutable state. Before moving drops, prove revocation before callback, preserve callback and notification semantics, check retained and final references, peak memory and cleanup before return.
- Test distinct registries on one tree and identical first registrations on independent trees. Token fields lack tree identity and counters start at zero. Reproduce through real APIs and distinguish internal misuse from reachability. If reproduced, the proposed separate fix and regression check internal token origin only, preserving legitimate calls, external formats and authorization protocols. Report original A and the cost of the fix separately, then compare each candidate against an equally corrected baseline. Bring evidence before changing authorization or publication protocols.
- Keep the 1,000-row empty callback separate from real Search. Baseline `office` → `ddg` exercises one entry on each side, old route and lease retirement and admitted completion. Exercise same-name replacement with counting backends via `SearchHandle::publish`, verifying the new binding and call, stale route rejection, rollback and exhausted withdrawal. Report actual cardinality.

## 比较与交付 / Comparison and delivery

沿用 `catalog()` 的同 ID、同作用域替换，换域仅作正确性验证。每对按现有入口各跑一次 A 和 B。默认组运行千行发现矩阵及 128 Channel 对照，无插桩时同进程附带四种规模的生命周期。挂载组只运行挂载发现矩阵。诊断两组仅运行各自的发现矩阵。全库回归单独运行。主指标只取未挂载 `during_write/describe`，排除编码、双读和无写者样本。

Keep `catalog()` IDs and visibility unchanged in timing runs. Scope transitions are correctness cases. Each pair runs each arm once through the existing entry points. Default runs include the 1,000-row discovery matrix and 128 Channel control, with all four lifecycle sizes in the same plain process. Mounted runs use only the mounted matrix. Diagnostic runs use each fixture’s discovery matrix only. Run full-library checks independently. Only unmounted `during_write/describe` contributes to the primary metric, excluding serialization, dual readers and uncontended cases.

同机、锁定依赖、相同参数和输入，两端先编译再停止竞争构建。独立进程按 AB/BA 交替，各项预热 5、记录 30。默认与挂载各跑 test 和独立诊断至少 5 对，优化无插桩各至少 20 对加独立复测各 5 对。保留 1、2、100、1,000 行生命周期、全量、稀疏、空集、双读、并发写及 128 Channel 对照。报告 p50/p95/p99、逐轮范围和胜数、A/B 比、超过 2 ms 数量、读到旧新批次数、写等待、持锁、分配次数与字节、峰值 RSS、CPU、吞吐、行数和响应字节。吞吐按完成次数除以对应时间窗口计算，区分并发窗口与单项服务时间。列出反向变化、尾部样本限制与调度偏差。

Use matched prebuilt arms, one machine, locked dependencies and identical inputs without competing builds. Alternate AB/BA processes, five warmups and 30 measurements per case. For each fixture run at least five test and five diagnostic pairs, 20 optimized plain pairs plus five fresh replication pairs. Keep all four lifecycle sizes, dense, sparse, empty, dual readers, concurrent writer and 128 Channel controls. Report quantiles, ranges, wins, A/B ratios, over-2-ms counts, old/new observations, waits, holds, allocations and bytes, peak RSS, CPU, completions per measured window, rows and wire bytes. Distinguish concurrent throughput from service time and include reversals, tail resolution and scheduling bias.

自然竞争时，读取方在计时后记录实际版本与旧批或新批标记。按夹具和读到的版本校验行数与响应字节，避免数字位数变化掩盖错误。原版默认组样本 5–7 为 428,866 字节，8–34 为 429,866 字节。旧版脚本只核对每轮字节数集合。

For natural races, record observed revision and old or new classification after timing. Validate rows and bytes by fixture and observed revision to account for decimal width. Original default samples 5–7 returned 428,866 bytes and 8–34 returned 429,866. The old script compares only per-round sets of sizes.

每轮分别计算中位数、最近秩 p95 和 p99。胜数按同一对的分位数计，平局单列。严格改善要求每组 B 的最大轮值小于 A 的最小轮值，退化反向判断。主测和复测独立判定。分开报告逐轮分位数的中位数和所有样本合并分位数。

Compute each round's median and nearest-rank p95 and p99. Count wins by paired quantile and record ties separately. Strict improvement requires the largest B round below the smallest A round within a group. Reverse this for regressions. Judge primary and replication groups independently. Label medians of round quantiles separately from pooled quantiles.

主指标为优化无插桩自然竞争默认读取 p95。保留要求主指标和读 p99 每对同向、范围分离且复测一致，诊断持锁 p95 缩短且分段可解释。挂载独列。挂载长尾、写等待、替换总延迟、无争用路径和资源开销无需改善，若出现同样稳定的反向变化则否决。对范围重叠的变化报告实测方向与不确定性，不宣称等效。语义失败、转移等待或收益不稳即撤回候选。实现者决定内部类型、采样工具和日志布局，保持两端可审计。

Primary outcome is optimized plain natural-race default read p95. Require unanimous wins, disjoint per-round ranges and replication for it and read p99, with a shorter diagnostic hold p95 explained by measured phases. Report mounted separately. Mounted tails, writer waits, end-to-end replacement, uncontended paths and resources need no improvement. Veto equally stable regressions. Report direction and uncertainty when ranges overlap without claiming equivalence. Reject semantic failures, shifted waits and unstable gains. Internal types, profiler and log layout are builder choices subject to comparable evidence.

复跑任务入口、真实授权、网络、签名回调和可信飞书夹具。RPC 按同一服务配置的 0、1、16、128 个禁用 Webhook Channel 实例各跑 5 对，单连接串行请求，预热 20、记录 200，仅作兼容性对照。全库两端保持 128 MiB 栈和 8 线程，按失败名称比较，逐个隔离新增失败。独立审阅并复核，按实际日期提交双语实测报告、复跑工具、定位与相关 reference 校订，刷新图谱。保留原始日志、命令、退出状态和哈希。仅提交工作分支，不合并或推送。

Repeat the brief's checks, live authorization, network, signed callback and trusted Feishu fixtures. Use five RPC pairs at 0, 1, 16 and 128 disabled Webhook Channel instances configured on one server, issuing serial requests over one connection with 20 warmups and 200 samples as compatibility controls. Compare full library failures by name using 128 MiB stacks and eight threads, isolating additions. Verify independent review findings. Commit dated bilingual findings, replay tools and locator and reference corrections. Refresh graphs. Retain raw logs, commands, exits and hashes. Commit only on the work branch without merging or pushing.
