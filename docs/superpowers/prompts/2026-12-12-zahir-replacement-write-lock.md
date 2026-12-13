# Zahir 第四轮 · 同 ID 替换的写锁持有时间 / Round 4 · Write-lock duration during same-ID replacement

## 新会话任务 / New session task

使用 poteto-mode 及适用的 principle 技能。先用自己的话重述目标、用户遇到的问题和推翻优化假设的证据，再执行下列任务。按当前本地 main 重建基线。读完参考资料后提出有证据的候选，遵守当前会话的设计审批要求。完成实验、实现、验证、独立审阅和交付。无需旧会话记录。

Use poteto-mode and the relevant principle skills. Before acting, restate the goal, the user-visible problem and what would falsify the hypothesis. Rebuild the baseline from current local main. Read the references, propose evidence-backed candidates and follow the session’s design approval requirements. Carry the experiment through implementation, verification, independent review and delivery. No prior chat is required.

**目标**是在 1,000 个同 ID Resource 批量替换期间，缩短 ProviderRegistry 写锁独占目录的时间，验证能否降低真实并发 `capabilities.describe` 的 p95 和 p99，同时保护替换总成本、写者进度与原子发布语义。允许保留原实现。100 倍提速、代码减半是愿景，逐项报告实测比值和净行数。

**Goal.** During a 1,000-Resource same-ID batch replacement, determine whether a shorter ProviderRegistry write hold improves concurrent discovery p95 and p99 while protecting total replacement cost, writer progress and publication semantics. Keeping the original implementation is valid. Treat 100× speed and halving code as aspirations. Report measured ratios and net lines.

### 已知证据 / Prior evidence

第三轮交付 `49931f3a05`。启动时记录实际 main SHA，后续提交可能改变基线。第二轮已把两个临时表的容量预留移出写锁，并直接覆盖保留的键。第三轮拒绝了跳过缺席 Browser 查询和合并目录读取两个候选。挂载 B/C 读 p50 从 2.339 降至 1.015 ms，替换 p95 从 1.619 升至 2.193 ms，含复测的 25 对中后者的写 p95 全部更慢。不要复做读端合并。

Round 3 landed locally at the commit above. Record the actual start SHA. Round 2 already moved capacity reservations for two maps outside the guard and overwrote retained keys directly. Round 3 rejected skipping the absent Browser and merging reads. In mounted B/C, faster median reads came with slower replacement p95 in all 25 pairs including replication. Keep the original read path as the control.

第三轮 A/B、A/C 各诊断组中，累计读等待的 99.12%–99.41% 与写者确定持锁区间重叠。下表仅为 A/B 默认目录的 A 端诊断数据。所有权提交包含树锁等待等工作，发布包含回调。阶段嵌套，不能相加分位数。重叠也包含线程被抢占的时间。

Across A/B and A/C diagnostics, 99.12%–99.41% of cumulative read wait overlapped a known writer hold. The table shows only A from the default A/B diagnostic run. Ownership includes tree contention and publication includes the callback. Do not sum quantiles or nested stages. Overlap can include descheduling.

| 阶段 / Stage | p50 µs | p95 µs | p99 µs | 分配次数中位数 / Median allocations | 申请字节中位数 / Median requested bytes |
|---|---:|---:|---:|---:|---:|
| held | 1,396.94 | 1,794.12 | 1,937.83 | 14,003 | 1,768,292 |
| ownership_commit | 513.15 | 593.21 | 684.92 | 6,003 | 1,579,692 |
| publish | 604.04 | 864.04 | 933.00 | 4,000 | 126,800 |

## 执行顺序 / Execution order

1. **隔离工作区。** 核对 main、其他工作树和未提交文件。仅从本地 main 新建 `.worktrees/zahir-replacement-write-lock`，分支 `codex/zahir-replacement-write-lock`，重名时加后缀。保留已有证据和工作树。所有代码、构建和日志留在新工作树。先刷新相关 Graphify 范围，读下方历史报告和架构约束。只为真并行或独立审阅使用子代理，主会话复核原始证据。

   **Isolate.** Inspect local main, worktrees and pending changes. Create the named worktree and branch from local main, suffixing occupied names. Preserve existing evidence and worktrees. Keep edits, builds and logs in the new tree. Refresh the relevant Graphify scopes and read the reports and constraints below. Delegate only independent parallel work or review and verify the underlying evidence yourself.

2. **先复现。** 记录环境、构建参数、输入、调度与成功及停止条件。跑原始生命周期、默认和挂载矩阵、行为回归和真实服务器基线。分开无插桩计时、独立诊断副本与客户端往返。原千行探针传入空回调。另沿 SearchHandle 的真实发布入口走一次非空回调，核对绑定、旧路由退役与新路由可见性，记录真实条目数。标明每个夹具覆盖什么。

   **Reproduce first.** Record environment, build flags, input, scheduling, acceptance and stop rules before testing changes. Run lifecycle, default and mounted matrices, regressions and live baselines. Keep uninstrumented timings, disposable diagnostics and client round trips separate. The 1,000-row probe uses an empty callback. Also exercise the real Search publication path with a nonempty callback, checking binding, old route retirement and current route visibility. Record actual cardinality and coverage.

3. **逐样本拆解写侧。** 用单调时钟记录调用开始、锁外准备、请求与取得写锁、旧令牌匹配、声明和重复项预检、版本检查、OwnershipTree 互斥锁等待与持有、树内预检和提交、目录增删与覆盖、回调、解锁前后、通知、旧值及临时容器析构、调用返回。按实际代码核对析构位置。用低扰动分段、分配计数和独立剖析验证热段，避免给每一行加时钟。给出父子阶段、未归属时间、读等待与各阶段的逐样本交集。错误、提前返回和版本耗尽单列，不得缺失释放事件。现有补丁的 `held`、`publish` 与 `ownership_commit` 无法直接区分这些成本，先核对覆盖再扩展。

   **Attribute writer cost per sample.** Record monotonic timestamps for entry, preparation, write request/acquisition, retiring-token checks, descriptor and duplicate preflight, revision checks, tree mutex wait/hold, tree validation and commit, entry removal/overwrite, callback, release brackets, notification, temporary and old-value destruction, and return. Verify drop locations. Use low-overhead phase spans, allocation counts and independent profiling. Avoid a clock call per row. Show nesting, residual time and intersections with read waits. Separate errors, early exits and exhaustion while recording releases. Audit coverage before extending the existing coarse diagnostic patch.

4. **按证据选择最小候选。** 先定位可避免的成本，再逐个试验。可能的方向有提前准备只依赖输入的数据、减少重复键构造和查表、缩短旧值销毁占锁时间。每项先写能失败的行为用例，再与 A 单独比较。状态相关校验仍在提交边界完成。移动析构前证明旧授权已失效，检查最终引用释放、回调顺序、内存峰值及调用总时间。不要靠延迟清理、后台队列、放宽校验或把成本移到计时窗口外获得收益。若需要更改快照架构、锁顺序或发布协议，先带证据征求确认。

   **Select the smallest measured candidate.** Test one change at a time against A, starting with failing behavior coverage. Input-only preparation, fewer repeated key operations and shorter in-lock destruction are hypotheses. Revalidate mutable state at commit. Before moving drops, prove old authority is revoked and check last-reference release, callback order, peak memory and full-call latency. Count all cleanup. Avoid deferred queues or weaker validation. Present evidence and seek approval before changing snapshot architecture, lock order or publication protocol.

5. **证明原子性和隔离。** 沿用写者先到、扫描先到、两次读取间插入写者三种可控交错。用真实锁、事件断言和有界等待。补上对端 panic 唤醒已阻塞同伴的回归。若把准备提前，强制在准备后、提交前插入另一写者或撤回，证明过期令牌无法删除新绑定。核验重复 ID、批末冲突、不同注册表、同 ID 跨可见域、旧 claim 和租约、重复撤回、空批、关闭、过期、版本与 nonce 耗尽。保留错误优先级、回调和通知次数、冲突回滚及版本耗尽时的撤回特例。核对每行 ID、顺序、版本、载荷、schema 指纹和原 cursor。并发仅读相邻完整旧批或新批，写后读新批。

   **Prove atomicity.** Preserve writer-first, scan-first and between-reads schedules using real locks, event assertions and bounded waits. Test peer panic waking a blocked waiter. If preparation moves earlier, interpose a competing writer or withdrawal and prove stale tokens cannot delete a new binding. Check duplicates, late conflicts, foreign registries, scope changes, stale claims and leases, repeated withdrawal, empty batches, close, expiry and revision or nonce exhaustion. Preserve error order, callbacks, notifications, rollback and the withdrawal exception at exhaustion. Verify every ID, order, revision, payload, schema fingerprint and original cursor. Accept only adjacent complete batches and require the new batch after commit.

6. **比较与归因。** 固定机器、输入、参数与并发度，先编译，停止竞争构建，再交替独立进程 AB/BA。每轮每项预热 5 次、采样 30 次。test 与独立诊断各至少 5 对。优化无插桩默认和挂载组各至少 20 对，每端各 600 个样本，另各复测至少 5 对。保留 1、2、100、1,000 行初装、独立替换和撤回，全量、稀疏、零命中、双读、并发写和 128 Channel 对照。报告 p50/p95/p99、逐轮范围、胜数、旧值/新值、超过 2 ms 数量、分配次数与申请字节、峰值 RSS、CPU、读写吞吐、条目和响应字节。保留反向数据，说明尾部分位的样本限制与调度偏差。

   **Compare matched processes.** Prebuild both arms and alternate independent AB/BA processes without concurrent builds. Warm up 5 and record 30 per case per round. Run at least five pairs each for test and diagnostic builds. Run at least 20 optimized uninstrumented pairs per key fixture, default and mounted, 600 samples per arm each, then five fresh pairs per fixture. Retain small and large lifecycle cases, dense/sparse/empty, dual readers, replacement and Channel controls. Report quantiles, ranges, wins, ratios, counts over 2 ms, allocations, memory, CPU, throughput, rows and bytes. Include reversals, tail resolution and scheduling bias.

7. **预先判定去留。** 主指标为优化构建、自然竞争、默认目录读取 p95，挂载目录独立列出。改善须每对同向、逐轮范围分离、复测一致。按相同标准检查读 p99、写等待、替换总延迟、无竞争路径和资源开销的反向变化。报告写锁持有 p95 和分段变化能否解释结果。若仅缩短诊断持锁、转移等待、破坏语义或自然竞争收益不稳定，撤回无收益的生产差异，保留可复跑工具和结论。保持 Rust Core 授权与状态权威、Capability 契约、调用者和作用域隔离、模式、路由及 Harness。禁止跨调用者缓存授权或跨 await 持有同步锁。

   **Declare retention before measurement.** Primary outcome is optimized natural-race default discovery p95. Report mounted separately. Require wins in every pair, disjoint ranges and independent replication. Check read p99, writer wait, total replacement, uncontended cases and resource costs for stable regressions under the same rule. Explain whether hold p95 and its components support the change. Revert unsupported changes, including improvements confined to diagnostics or shifted waiting. Preserve Core authority, Capability contracts, caller and scope isolation, modes, routes and Harness. Never share authorization across callers or hold synchronous guards across await.

8. **验证与交付。** 复跑下方检查、真实授权、网络、Channel、签名回调和飞书夹具。RPC 按 0、1、16、128 个实例跑 5 对，预热 20 次、采样 200 次，单列往返。未在服务器并发替换千行时，只作为兼容性对照。全库按失败名称对照本轮基线。第三轮 71 → 72 项失败，额外模型目录用例在原程序也能并发复现。保留日志并逐项隔离新增失败。优先用类型、测试或低成本自动检查固化发现。独立审阅后复核并提交最小差异、复跑脚本与双语报告，校订 FEATURE_LOCATOR 和相关 reference，刷新图谱。列明 SHA、状态、证据路径、限制与净代码变化。未经要求不合并、不推送。

   **Verify and deliver.** Repeat baseline checks and live authorization, network, Channel, signed callback and Feishu fixtures. Report RPC separately for 0, 1, 16 and 128 instances, five pairs with 20 warmups and 200 measurements. Limit claims to tested workloads. Compare full library failures by name against a fresh baseline. Round 3’s additional model catalog failure also reproduced on the old binary. Isolate new failures and preserve evidence. Prefer automated regression checks. Verify independent review findings. Commit the smallest justified diff, rerunnable scripts, bilingual report and reference updates. Refresh graphs and report SHAs, status, evidence, limits and net lines. Do not merge or push without a request.

## 参考资料 / References

- **约束 / Constraints** — [AGENTS](../../../AGENTS.md) · [子系统路由 / Routing](../../reference/SUBSYSTEM_ROUTING.md) · [架构红线 / Redlines](../../reference/REDLINES.md) · [功能定位 / Feature locator](../../reference/FEATURE_LOCATOR.md) · [架构 / Architecture](../../reference/ARCHITECTURE.md) · [Capability 理念 / Rationale](../../research/Everything-externally-composable-is-a-Capability.md) · [Harness](../../reference/HARNESS_PHILOSOPHY.md) · [Auto 路由 / Auto routing](../runs/2026-12-12-auto-mode-routing.md)
- **注册语义 / Registration** — [设计 / Design](../specs/2026-12-12-zahir-resource-registration-design.md) · [计划 / Plan](../plans/2026-12-12-zahir-resource-registration.md) · [报告 / Report](../runs/2026-12-12-zahir-registration.md)
- **前两轮 / Rounds 1–2** — [起始任务 / Prompt](2026-12-12-zahir-discovery-performance.md) · [发现、构建及真实夹具 / Discovery, builds and live fixtures](../runs/2026-12-12-zahir-discovery-performance.md) · [Wire 与同 ID 替换 / Wire and replacement](../runs/2026-12-12-zahir-wire-and-replacement.md)
- **第三轮 / Round 3** — [任务 / Prompt](2026-12-12-zahir-discovery-lock-contention.md) · [设计 / Design](../specs/2026-12-12-zahir-discovery-lock-contention-design.md) · [计划 / Plan](../plans/2026-12-12-zahir-discovery-lock-contention.md) · [锁归因、失败对照和复跑 / Attribution, failures and replay](../runs/2026-12-12-zahir-discovery-lock-contention.md)
- **写入 / Write path** — [OwnedResource](../../../src/capability/owned_resource.rs) · [ProjectionHost](../../../src/capability/projection_host.rs) · [SearchHandle::publish](../../../src/search/handle.rs) → [ZahirFacade::replace_owned_resources](../../../src/capability/zahir_facade.rs) → [ProviderRegistry::replace_owned_resources](../../../src/capability/provider_registry.rs) → [OwnershipTree::replace_source_bindings_checked](../../../src/capability/ownership.rs)
- **读取和对照 / Read path and controls** — [describe_mounted](../../../src/gateway/handlers/capabilities.rs) · [生命周期 / Lifecycle](../../../src/gateway/handlers/capabilities/resource_probe.rs) · [自然矩阵 / Natural race](../../../src/gateway/handlers/capabilities/resource_probe/discovery.rs) · [挂载矩阵 / Mounted](../../../src/gateway/handlers/capabilities/resource_probe/discovery/mounted.rs) · [投影 / Projection](../../../examples/zahir_projection_probe.rs)
- **工具 / Tools** — [交替驱动 / Driver](../../../scripts/measure_resource_discovery.py) · [归因 / Analysis](../../../scripts/analyze_resource_contention.py) · [重算测试 / Replay tests](../../../scripts/test_measure_resource_discovery.py) · [诊断补丁 / Patch](../../../scripts/resource_discovery_trace.patch) · [交错控制 / Controller](../../../scripts/resource_discovery_contention.rs) · [接线审计 / Wiring](../../../scripts/capability_wiring_audit.py)
- **真实夹具 / Live fixtures** — [授权 / Authorization](../../../qa/gateway_authorization.py) · [网络 / Network](../../../qa/gateway_network_live.py) · [Channel RPC](../../../qa/channels/measure_channel_discovery.py) · [飞书制品 / Feishu staging](../../../scripts/stage_feishu_provider.sh) · [可信路径检查 / Trust checks](../../../src/gateway/pty/provider_install.rs)

## 起跑命令 / Baseline commands

以下从新工作树根目录运行。每项保留日志与退出状态。完整测试程序路径可从 Cargo JSON 的 executable 字段获取。全库对照直接用该程序运行，设置 `RUST_MIN_STACK=134217728` 和 `--test-threads=8`。第三轮使用 32 MiB 跑全库曾栈溢出。诊断补丁只对一次性源码副本应用，按第三轮报告执行 `controlled_discovery` 和独立诊断驱动。若候选令补丁不适用，先修复并核对两端插桩边界。

Run at the new worktree root. Log commands and exit statuses. Obtain the libtest executable from Cargo JSON. Run full comparisons directly with the larger stack and eight threads above. Round 3 overflowed a 32 MiB stack in the full run. Apply the diagnostic patch only to a disposable export and follow Round 3 for controlled tests and diagnostic runs. Reconcile instrumentation boundaries if the patch needs adjustment.

```bash
export CARGO_TARGET_DIR="$PWD/target" CARGO_PROFILE_TEST_DEBUG=0 RUST_MIN_STACK=33554432
mkdir -p target/evidence
graphify update src/capability
graphify update src/gateway/handlers
graphify update src/search
git apply --check scripts/resource_discovery_trace.patch
python3 -m unittest discover -s scripts -p test_measure_resource_discovery.py
rustc --edition 2021 --test scripts/resource_discovery_contention.rs -o target/evidence/gates
target/evidence/gates
python3 scripts/capability_wiring_audit.py
cargo test --locked -p alephcore --lib -- resource_timings discovery_matrix --ignored --nocapture --test-threads=1
cargo test --locked -p alephcore --lib -- mounted_contention --ignored --nocapture --test-threads=1
cargo test --locked -p alephcore --lib -- capability::zahir_facade capability::ownership capability::provider_registry capability::projection_host gateway::handlers::capabilities gateway::channel_registry search::handle capability::mode:: --test-threads=1
cargo test --locked -p alephcore --lib -- resource_resolve_does_not_mint_custom_scope_or_accept_another_tree --ignored --test-threads=1
cargo test --locked -p alephcore --example zahir_projection_probe
```

第三轮历史原始数据保留在主仓库根目录下的 `.worktrees/zahir-discovery-locks/target/evidence/`，含 `measurements.sha256`、`pairs{,-c,-bc}/`、`forced{,-c}/`、`build.py`、`panic_check.rs` 和 `full-{a,final}/failed.txt`。只读参考，勿复用旧二进制作为新基线。缺少本地制品时使用第三轮报告的完整 Cargo 入口，两端使用同一构建方式。飞书可信路径检查拒绝组可写的非粘滞父目录，沿用报告中私有临时运行副本并清理，不修改卷权限。实测报告写入 `docs/superpowers/runs/YYYY-MM-DD-zahir-replacement-write-lock.md`，使用实际日期。

Historical artifacts at the main checkout path above are optional and read-only. Rebuild both arms identically, using the portable Cargo commands in the third report if local artifacts are absent. For Feishu, use and remove a private runtime copy when a group-writable non-sticky ancestor fails trust checks. Keep volume permissions unchanged. Use the actual date for the report path above.
