# Zahir 同 ID 批量替换期间的发现延迟 / Zahir discovery latency during same-ID replacement

## 目标和起点 / Goal and baseline

当写者一次替换 1,000 个同 ID Resource 时，减少 `capabilities.describe` 的自然竞争长尾，同时保护写者和调用者隔离。按[任务提示](../prompts/2026-12-12-zahir-discovery-lock-contention.md)从本地 `main` 的 `0960cf194ff23aea4e22b85c6cd7711fa5f35f82` 起步。[上轮报告](../runs/2026-12-12-zahir-wire-and-replacement.md)中首次等待减少，扫描等待增加。此次检验减少一次读取是否降低整个请求的等待。100 倍和代码减半是愿景，报告实际倍率和净行数。

Reduce tail latency for `capabilities.describe` while a writer replaces 1,000 Resource IDs in one batch. Protect writers and caller isolation. The linked task starts at the local main commit above. The previous run found less waiting on the first lookup and more on the scan. Test whether skipping a lookup lowers the whole request's wait. Report measured ratios and net lines against the 100× and half-size aspirations.

在 `target/evidence/base/` 中，`original.log` 的 test 构建每项预热 5 次、采样 30 次。无写入和并发替换时构造响应的 p95 分别为 4.237 和 12.048 ms。另一次 `trace-original.log` 中，首次获取、扫描获取、样本内合计、写锁持有的 p95 分别为 7.564 ms、375 ns、7.564 ms、7.567 ms。旧补丁聚合所有单项读取。单轮数据只用于提出假设。

The test profile in `original.log` used five warmups and 30 samples per case. Response construction p95 was 4.237 ms alone and 12.048 ms during replacement. In a separate `trace-original.log` run, p95 was 7.564 ms for the first lookup, 375 ns for scan acquisition, 7.564 ms for their per-sample sum and 7.567 ms for writer hold. The old patch groups all point lookups. These single runs motivate the hypothesis only.

## 方案选择 / Approaches

用户选择按下表顺序验证，并增加真实挂载组合对照。先写行为测试和实验，再改变生产代码。

The user selected this sequence and a control with the server's provider mounts. Add behavior tests and measurement support before changing production code.

| 方案 / Arm | 改动与取舍 / Change and trade-off |
|---|---|
| A | 保留[当前行为](../../../src/capability/zahir_facade.rs)。缺少可靠收益时交付 A 和验证工具。 / Keep the current behavior. Ship A with the checks if no candidate clears the thresholds. |
| B | `describe_browser_provider` 在关闭检查后先执行 `self.browser.as_ref()?`，来源存在时仍查目录、过滤并读取实时状态。缺席时省一次锁，扫描仍可能等待。 / Check the browser source after the closure guard. Keep lookup, scope checks and live status for mounted sources. The scan can still block. |
| C | 仅在 B 后仍有多次读取且证据指向可消除的重复等待时试验。在一次短读锁中取出必要的目录数据，锁外取动态状态。可能延长持锁并改变观测时点。 / Only test C if repeated reads remain after B and the evidence implicates avoidable waits. Copy required catalog data under one short read guard. Fetch live status outside. This can extend the hold and change observation times. |

进入 C 前，要求挂载对照的慢请求在多轮自然诊断中反复出现后续获取等待，并用两读之间的受控实验复现写者插入。若只剩一次等待或延迟主要来自写者持锁且没有重复读取的证据，停止。若试 C，直接与 A 交替比较，并报告相对 B 的差别。任何重设授权快照、锁粒度或发布机制的方案都要先展示证据并另行确认。

Before C, require recurrent waits on later acquisitions in slow mounted requests across natural diagnostic rounds. Reproduce a writer entering between reads under control. Stop if only one acquisition remains or writer hold explains the delay without evidence against repeated reads. Compare C directly with A in alternating runs and report how it differs from B. Present evidence and obtain separate approval before changing authorization snapshots, lock granularity or publication.

## 两种目录与真实服务 / Catalogs and live service

保留[原矩阵](../../../src/gateway/handlers/capabilities/resource_probe/discovery.rs)和日志格式。默认非成员未挂载三个来源。A 先查 Browser 再扫描，B 直接扫描。另用[服务器启动组合](../../../src/bin/aleph-server/commands/start/mod.rs)挂载 Voice、Browser 和 Sandbox，保持同一组 1,000 个资源和替换批次。用同一作用域比较各实现，分别校验来源可见与作用域不匹配。核对实际命中行数和字节，单列来源描述与受管行。成员跳过 Browser、Graph 和 Sandbox，Voice 弱引用失效时跳过 Voice。Special 的 cursor 保留原来源。

Keep the original matrix and log format. With no providers mounted, non-member A queries Browser then scans. B scans directly. A second fixture mounts Voice, Browser and Sandbox as the server does, with the same 1,000 resources and replacement batches. Hold scope constant across arms. Check visible and out-of-scope sources. Verify rows and bytes, distinguishing providers from owned resources. Members skip Browser, Graph and Sandbox. Expired Voice references skip Voice. Preserve the Special cursor's origin.

独立运行[真实 Channel 客户端](../../../qa/channels/measure_channel_discovery.py)。沿用 test 服务器、0、1、16、128 个实例、每项预热 20 次和采样 200 次，交替五对。报告过滤与全量发现、`channels.list`、签名回调和客户端解析完成的往返。此负载不包含 1,000 条替换。禁止据其推断并发替换的客户端收益。

Run the live Channel client separately against test servers with 0, 1, 16 and 128 instances. Alternate five pairs with 20 warmups and 200 samples per case. Report filtered and full discovery, `channels.list`, signed callbacks and round trips through client parsing. This workload cannot establish client gains during 1,000-row replacements.

## 等待归因 / Attribution

使用一次性源码副本中的[诊断补丁](../../../scripts/resource_discovery_trace.patch)，先检查补丁适用性。按轮次、场景、样本、线程、调用点和序号记录同一单调时钟下的事件。区分 Voice、Browser、Sandbox 和扫描。记录双方启动、请求、获锁、释放前后、提交、读到的注册版本、检查条目、扫描、构造、最终序列化、分配次数和请求字节。先在每个样本内合计互不重叠的目录取锁区间，再求分位数。所有权树等待单列。记录旧批、新批比例和启动偏差。插桩与受控时间不进入主指标。

Check and apply the diagnostic patch in disposable copies. Use one monotonic clock. Key events by round, case, sample, thread, site and sequence. Distinguish Voice, Browser, Sandbox and scan. Capture both starts, requests, acquisitions, release boundaries, commit, observed revisions, inspected entries, scan, construction, final serialization, allocations and requested bytes. Sum disjoint registry waits within each sample before computing percentiles. Report ownership waits, observed batch mix and start skew separately. Exclude instrumented and forced schedules from primary timings.

仅在测试中用两个线程和有超时的同步点。锁持有者等待对方在同一把锁上的非阻塞尝试返回 `WouldBlock`，再解除暂停。用事件断言顺序，记录解锁前后边界，允许对方在解锁与记录解锁完成之间获锁。超时或任一线程失败时取消等待、唤醒同伴并使测试失败。分开报告强制暂停和调度耗时。不得从日志顺序、休眠或屏障推断锁顺序。

Use two threads and bounded test-only synchronization. The holder waits for the peer's nonblocking attempt on the same lock to return `WouldBlock`. Assert event order and bracket unlock. A peer may acquire before the releasing thread records completion. Cancel and wake peers on timeout or failure, then fail the test. Report artificial pauses and scheduling separately. Logs, sleeps and a barrier cannot prove lock order.

| 场景 / Schedule | 要证明的顺序 / Required order |
|---|---|
| 写先 / Writer first | 写锁已持有，首次读受阻，写者提交并释放，读到新批。 / Writer holds, first read blocks, writer commits and releases, reader sees the new batch. |
| 读先 / Reader first | 扫描持锁，写者受阻，扫描释放，写者提交。读者看到旧批。 / Scan holds, writer blocks, scan releases, writer commits. Reader sees the old batch. |
| 两读之间 / Between reads | 首次查询释放，写者获锁，扫描受阻，写者提交并释放，扫描读到新批。多来源时在扫描前的最后一次单项读取后放行写者。 / First lookup releases, writer acquires, scan blocks, writer commits and releases, scan sees the new batch. With multiple sources release the writer after the last lookup before the scan. |

若只有一次读取，将第三种交错标为不可达。另在进入发现请求后、扫描前放行写者，作为等价边界单列。拒绝混批、非相邻版本和写后陈旧结果。受控验证在计时外核对全批 ID、内容、排序、指纹和写后全部新行。

When only the scan remains, mark the third schedule unreachable. Separately admit the writer after request entry and before the scan. Reject torn or nonadjacent batches and stale reads after publication. Outside the timed region verify every ID, payload, order, fingerprint and post-write row in controlled tests.

## 判据与交付 / Decision and delivery

以下是本设计选定的测量细节。构建固定工具链、依赖、输入与并发度的独立二进制。用[交替驱动](../../../scripts/measure_resource_discovery.py)按 AB、BA 顺序运行独立进程。每轮预热 5 次，保留 30 次。test 和优化构建各至少 5 对。两个关键竞争组各做优化构建 20 对，每端 600 样本，另以新进程独立复测至少 5 对。无写入、双读、全量、少量、空结果、Channel、初装、同 ID 替换及撤回均保留。诊断两端至少五对。记录机器负载、编译参数、CPU、峰值常驻内存、按明确计时区间计算的读写吞吐和所有反向结果。

Prebuild binaries with matched toolchains, dependencies, inputs and concurrency. Alternate independent AB and BA processes with five warmups and 30 samples per round. Run at least five pairs per profile. Run 20 optimized pairs for each key race, 600 samples per arm, plus at least five fresh replication pairs. Retain no-write, two-reader, dense, sparse, empty, Channel, install, replace and withdraw cases. Run at least five diagnostic pairs. Record load, flags, CPU, peak RSS, read and write throughput over stated intervals and all contrary results.

主指标为原矩阵优化构建 `during_write/describe` 的 p95，截止响应构造完成。挂载对照独立判定，不能混合样本或外推。报告合并 p50、最近秩 p95 和 p99、逐轮范围、逐对胜数、A 除以候选值和超过 2 ms 的次数。30 个样本的 p99 是最大值。拒绝缺号、重复、错误、输出不符和混入插桩的日志。

The primary metric is optimized `during_write/describe` p95 through response construction in the original matrix. Judge mounted results separately. Report pooled median, nearest-rank p95 and p99, round ranges, paired wins, A divided by candidate and counts above 2 ms. In 30 samples p99 equals the maximum. Reject missing, duplicate, failed, mismatched or instrumented timing runs.

只有主指标逐对更快、候选逐轮 p95 上限低于 A 的下限、独立复测也通过，且读 p99、写等待、替换总耗时、挂载对照和无竞争路径均无稳定回退，才保留生产改动。用相同的方向、范围分离与复测规则判断稳定回退。只有挂载对照独立通过才声称该路径改善。等待转移或波动覆盖收益时撤销候选。行为错误直接淘汰。

Keep a change only if every primary pair improves, the candidate's worst round p95 beats A's best, and replication also passes. Apply the same direction, separation and replication rule to detect stable regressions in read p99, writer wait, total replacement, mounted controls or uncontended paths. Any stable regression disqualifies the candidate. Claim mounted gains only if that control independently passes. Drop candidates that only shift waiting or fall within noise. Reject any semantic failure.

Rust Core 保留授权与状态权威。禁止跨调用者复用授权，禁止同步锁跨越 `await`。保持 Capability 契约、模式、路由和 Harness。按[架构红线](../../reference/REDLINES.md)核验角色、可见域、namespace、facet、动态状态与过期、原 cursor、撤回、旧 claim 和租约、换域、版本耗尽、关闭及冲突回滚。对照基线失败名称，复跑投影、接线审计、真实授权、网络、Channel 和可信飞书夹具。交付可复跑的最小测试、脚本、双语报告、[功能定位](../../reference/FEATURE_LOCATOR.md)及[架构说明](../../reference/ARCHITECTURE.md)校订。刷新相关图谱，保留本地原始证据和独立分支，不合并或推送。

Rust Core owns state and permissions. Keep authorization per caller and synchronous guards outside awaits. Preserve Capability contracts, modes, routing and Harness. Verify roles, visibility, namespace, facets, live status, expiry, original cursor, withdrawal, stale claims and leases, scope changes, revision exhaustion, closure and conflict rollback. Compare failure names with baseline. Repeat projection, wiring, live authorization, network, Channel and trusted Feishu checks. Deliver rerunnable checks, scripts, a bilingual report and reference corrections. Refresh scoped graphs. Retain raw local evidence and the branch without merging or pushing.
