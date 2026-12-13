# Zahir 第五轮 · 原子发布期间的串行工作 / Round 5 · Serial work during atomic publication

## 新会话任务 / Start here

使用 poteto-mode 和适用的 principle 技能。执行前先用自己的话说明用户遇到的问题、目标、哪些观测可以推翻假设。读完下列参考资料并检查当前代码。以实测证据提出方案，按会话要求完成设计、审阅、审批和计划，再执行实验、回归与交付。可以得出保留原实现的结论。100 倍提速、代码减半是愿景，所有收益、成本与行数都要实测。

Use poteto-mode and applicable principle skills. Before acting, restate the problem, objective and falsifying evidence. Read the references and current code, reproduce the baseline, propose evidence-backed alternatives and follow the session’s design, review, approval and planning workflow. Execute the experiments and verification through delivery. Keeping the current implementation is valid. Measure ratios and net lines against the 100× speed and half-code aspirations.

**目标**是在 1,000 个同 ID、同可见域的 Resource 批量替换中，识别目录覆盖和所有权树提交哪些工作必须串行，验证消除重复工作能否同时缩短写锁持有时间、稳定降低并发 `capabilities.describe` 的 p95 与 p99，并保护写者进度、写入总耗时、授权与生命周期。先验证串行成本能否解释用户等待。若实测热点已变，报告反证并按新证据调整候选。

**Goal.** For 1,000 same-ID, same-scope Resource replacements, identify which directory overwrite and ownership commit work requires serialization. Test whether removing redundant work shortens write holds and consistently reduces both read tails while preserving writer progress, total write latency, authorization and lifecycle. Establish whether the serial work explains observed waiting. Re-rank candidates if the hotspot has moved.

### 已知证据与反例 / Evidence and counterexamples

第四轮交付 `d5c4771a5e`，合入远端 Core、Browser 和模式改动后的集成提交为 `6e2e99bb01`。以新会话实际本地 main 为准。已保留签发树身份 `TreeIdentity`、同名 Search 发布测试和版本感知的测量工具。历史原版 73 项失败、第四轮 72 项失败仅代表当时检出，远端已加入 Core 回归检查。重新建立完整资源基线，不能沿用历史失败白名单。

Round four delivered `d5c4771a5e`. Integration `6e2e99bb01` brought in Core, Browser and mode changes. Start from the current local main. Preserve issuer identity, same-name Search publication coverage and revision-aware measurement. The historical 73 and 72 failures belong to earlier trees. Rebuild with both resources and run the new Core checks. Carry no historical failure allowance forward.

| 历史观察 / Observation | 对实验的约束 / Implication |
|---|---|
| 第一轮去掉递归 JSON 转换，第二轮锁外预留容量、直接覆盖，第三轮合并读取使挂载写 p95 在 25 对中全部变慢。 / Earlier rounds removed JSON conversions, reserved capacity and overwrote in place. Merged reads lost all 25 mounted write p95 pairs. | 保留当前读路径与写者进度对照。 / Preserve the read path and measure writer progress. |
| 第四轮优化诊断初筛中覆盖占持锁约 42%–44%，树内预检约 25%–27%，树等待约 0.003%。 / Initial optimized diagnostics attributed these hold shares to overwrite, tree checks and mutex wait respectively. | 重新分解覆盖、预检、真正树提交和析构。占比包含抢占，不能当作可消除成本。 / Separate overwrite, checks, actual tree mutation and drops again. Elapsed shares include preemption. |
| B 延后同步析构，每批多申请 784,000 B，挂载复测读 p95、p99 均 0/5 胜。 / B deferred destruction and lost both mounted read tails in replication. | 计入解锁后至返回的清理、峰值内存和最终释放。 / Charge post-unlock cleanup and measure peak memory and final release. |
| C 借用键，预检分配 4,002→2,002，默认合并 p95 2.179→0.978 ms，p95 胜 17/20，p99 胜 15/20，持锁 p95 胜 3/5。 / C borrowed keys, reducing allocations without consistent wins. | 旧批 570→595/600，超过 2 ms 的读 31→5，旧批 p95 1.005→0.971 ms。第 570 个次序统计量跨过慢样本边界。版本是竞争结果，分层只作解释。 / Race composition moved rank 570 across the slow tail. Conditioning on revision is descriptive only. |
| 16 实例过滤 RPC 两次合并 p95 均变慢，1,132.3→1,215.1 和 1,118.3→1,171.3 µs。 / Both 16-instance filtered RPC series slowed, with overlapping ranges. | 单列复测，未获证据前保留归因未知。 / Replicate separately and keep attribution open. |

不要直接重做被撤回的跳过 Browser、合并目录读取、延后析构或借用键。若新证据支持不同机制，说明新增变量和区分实验。持锁缩短而读尾不稳、收益只来自调度构成或转移等待、写者退化、内存失控或语义破坏，均可推翻候选。

Avoid rerunning the rejected Browser skip, read fusion, deferred drops or borrowed keys unchanged. Identify a distinct mechanism and a discriminating test. Unstable read tails despite shorter holds, timing shifts explained only by scheduling, displaced costs, writer regression, unbounded memory or any semantic failure can falsify a candidate.

## 执行顺序与边界 / Execution and boundaries

1. **隔离并复现。** 核对主仓库状态、所有工作树和引用，记录 SHA。在项目 `.worktrees/zahir-atomic-publication` 从本地 main 新建 `codex/zahir-atomic-publication`，重名加后缀。只操作新工作树，保留其他任务和历史证据，不拉取、合并或推送主分支。按下方入口初始化两个子模块、刷新 Graphify 并阅读相关图谱。记录机器、工具链、资源 SHA、编译选项、输入、调度、计时窗口、对照和停止条件。原版先跑完整生命周期、两种目录、全库和真实服务器。先固定判据，再看候选数据。

   **Isolate and reproduce.** Check status, worktrees and refs. Record the actual SHA. Create the named branch and project-local worktree from local main, suffixing collisions. Work only there, preserving unrelated tasks and evidence. Leave main and remotes unchanged. Initialize both submodules and refresh the three graph scopes. Record host, toolchain, resource SHAs, flags, inputs, schedules, windows and controls. Baseline lifecycle, both directories, full library and live servers before experiments. Freeze decision rules before inspecting candidate data.

2. **建立成本模型。** 从 `SearchHandle::publish` 沿 Facade、ProviderRegistry 到 OwnershipTree 画出实际顺序。区分只依赖输入的工作、须在提交边界重验的状态与对外可见的副作用。测量旧令牌匹配、重复检查、键与描述符构造、树锁等待、树预检、代次及 nonce、绑定和 claim 更新、目录删除与覆盖、`pending.remove_entry`、`provider_id()`、旧值销毁、回调、解锁、通知和返回前清理。核对每批遍历、查表、克隆、分配与释放，先用分段和独立采样定位，再细分可信热点。用真实生命周期 1、2、100、1,000 行观察规模变化，明确各阶段夹具的覆盖范围。

   **Model the work.** Trace the real publication order. Separate pure input work, state-dependent checks and observable effects. Attribute token matching, duplicates, construction, tree waits, preflight, counters, bindings and claims, removal, overwrite, pending lookup, provider access, drops, callback, unlock, notification and cleanup. Count passes, lookups, clones and allocation activity. Validate with separate profiles before adding detail. Explain scaling at 1, 2, 100 and 1,000 entries and each fixture’s scope.

3. **分离测量。** 生产代码保持无插桩。诊断补丁只应用到一次性导出，两端边界一致。保留每次调用的单调时钟、请求、取得、释放前后、线程与访问序号、真实命中、分配和释放字节。按样本求读等待与互斥子区间的交集、父段余量及释放不确定区间，包含抢占的墙钟与 CPU 分列。禁止逐行加时钟、累加分位数或把缺失事件当零。错误、提前返回、版本耗尽和无变化单列。普通测量、受控暂停、独立剖析和 RPC 不混算。

   **Separate measurements.** Instrument only matching disposable copies. Retain monotonic boundaries, lock request, acquisition and both sides of release, thread, access sequence, actual hits, allocation and free bytes. Intersect waits with disjoint stages per sample, account for residual and unlock uncertainty, and separate wall time from CPU. Avoid per-row clocks, sums of percentiles and zero-filling missing events. Cover errors, early exits, exhaustion and unchanged batches. Keep plain timing, controlled schedules, profiles and RPC separate.

4. **按证据逐项决策。** 先比较保持现有锁序和数据结构、消除重复工作，与改变提交表示或快照的收益上限、复杂度和风险，保留原实现作为对照。提出可区分的预测。候选逐个从相同 A 出发，先让针对机制和行为的最小测试在原版或负对照失败，再验证候选。若提前准备，在准备后插入第二写者或撤回，证明提交时重验，旧令牌无法撤掉新绑定。评估竞争重试、峰值双份数据、最后引用和发送端关闭。禁止把清理藏到后台或计时窗口之外。**变更快照架构、锁顺序、发布协议、授权边界或对外契约前，提交证据与方案，另行征得用户确认。**

   **Decide from evidence.** Compare the attainable savings, complexity and risks of removing duplication within the existing order versus changing publication representation or snapshots. Include unchanged A. Make distinguishing predictions. Test each candidate independently from A and demonstrate failing mechanism and behavior controls first. If preparation moves, interpose a competing writer or withdrawal before commit and revalidate state. Check retries, peak duplication, last references and sender closure. Charge all cleanup within the call. Obtain explicit approval with evidence before changing snapshots, lock order, publication protocol, authorization boundaries or public contracts.

5. **证明原子发布。** 默认和挂载目录各强制写者先、扫描先、两次目录读取间写入三种交错，用真实锁、握手、事件断言和有界等待证明顺序及 panic 唤醒。只允许完整相邻旧批或新批，写后再读必须是新批。逐行核对 ID、顺序、版本、载荷、schema 指纹及原 cursor。保留签发树、注册表、调用者、可见域、模式与路由隔离，核对跨域同 ID、重复及批末冲突、陈旧 claim、令牌和租约、重复撤回、空批、关闭、过期、版本与两种 nonce 耗尽。断言错误优先级、失败回滚、回调和通知次数与顺序。版本耗尽时仅允许撤权，保留目录，跳过回调，实际撤权才通知。千行夹具为空回调，另跑真实 Search 同名 1→1 和换名发布，核查在途完成、旧路由失效、新后端实际命中和冲突回滚。

   **Prove atomicity.** Force writer-first, scan-first and a writer between reads in both directories. Use real locks, handshakes, bounded waits, assertions and panic wakeups. Accept only adjacent whole batches and require the new batch after commit. Verify every ID, order, revision, payload, schema fingerprint and cursor. Exercise issuer, registry, caller, visibility, mode and route isolation, scope changes, conflicts, stale claims, tokens and leases, repeat withdrawal, empty, closed, expired and exhausted states. Preserve error precedence, rollback, callbacks and notifications. On revision exhaustion allow only withdrawal, keep the directory, skip callback and notify only for actual withdrawal. Pair the empty-callback benchmark with real Search same-name and renamed publication, in-flight completion, stale route rejection, new invocation and conflict rollback.

Rust Core 是状态与授权的唯一权威。动态发现、调用、替换、订阅和管理走 Capability 契约。保持 Harness、模式和调用路径，不跨调用者缓存授权，不跨 await 持同步锁。优先用设计、类型约束、Lint 或回归测试固化发现，删除实验残留和失效分支。第四轮终审遗留一项小问题，若调整回放器，以 `dense,5` 行数改为 999 却报 `channels,34` 为负例，确保拒绝时指出真实出错样本。将工具修复与性能结论分开。

Rust Core owns state and authorization. Use the Capability contract for external composition. Preserve Harness, modes and call paths. Never share authorization across callers or hold synchronous locks across await. Prefer design, types, lint and tests. Remove discarded paths. When touching the replay tool, cover the deferred diagnostic issue where corrupting dense sample 5 to 999 rows blames channels sample 34. Require accurate rejection messages and report tool fixes separately.

## 判据、复验与交付 / Decision rules and delivery

- 同机、同输入、锁定依赖和相同编译参数。先编译，再停止竞争构建。每个候选与 A 交替独立进程 AX/XA。每项预热 5、采样 30。默认与挂载（Voice、Graph、Browser、Sandbox）分别运行 test 与优化诊断各至少 5 对、优化无插桩主测至少 20 对（每端 600 次），另起进程各复测至少 5 对。保留初装、独立替换、撤回、全量、稀疏、零命中、双读、并发写和 128 Channel 对照。主指标是默认优化无插桩自然竞争 `during_write/describe` p95，JSON 编码另计。
- Match host, inputs, locked dependencies and build flags. Finish compilation before timing. Alternate independent AX/XA processes with five warmups and 30 observations per case. For default and mounted directories independently, use at least five test pairs, five optimized diagnostic pairs, 20 plain optimized pairs and five fresh replication pairs. Keep install, isolated replacement, withdrawal, dense, sparse, empty, dual reads, concurrent write and 128 Channel controls. Primary outcome is default plain racing read p95, excluding encoding.
- 按样本号和实际版本校验行数与响应字节，要求新日志有 `RACE`，拒绝缺失、乱配、重复、跨位长度错误和不可能区间。报告合并及各轮中位数、最近秩 p95/p99、范围、胜平数、A/X 比、超过 2 ms 数、旧新批次数、读写等待、持锁、总延迟、分配与释放次数和字节、CPU、峰值 RSS、行数与响应字节。读写各自按完成数除以实际并发窗口之和。明确 30 次的 p99 是最大值，报告尾部样本数与调度偏差。按版本分层列分布、强制交错作机制对照，不能丢弃慢样本或按结果重新加权判胜。
- Validate each sample’s actual revision, rows and bytes. Require RACE in new captures and reject missing, mismatched, duplicate, rollover and impossible records. Report pooled and per-round median, nearest-rank p95/p99, ranges, wins and ties, A/X, counts over 2 ms, old/new mix, waits, holds, total latency, allocations and frees with bytes, CPU, peak RSS, rows and bytes. Divide each role’s completions by summed concurrent windows. With 30 observations p99 is the maximum. Describe tail counts, scheduling and version strata. Use forced ordering for attribution. Keep slow observations and original weights.
- 主测及复测的默认读 p95 和 p99 均须每对同向、候选最大轮值小于 A 最小轮值，独立诊断持锁 p95 也须稳定缩短且分段可解释。挂载、写等待、替换总延迟、无争用、CPU 和内存独列，按同一严格反向标准检查退化。范围重叠只报告方向与不确定性。语义失败、成本转移、稳定退化或收益不稳，撤回生产候选，保留可复跑工具、反例和结论。若基线已推翻假设，报告停止依据，无须伪造候选或配对数据。
- In both main and replication series, require every default read p95 and p99 pair to improve and the worst candidate round to beat the best A round. Require consistent, explained diagnostic hold p95 improvement. Apply the symmetric regression rule to mounted tails, writer waits, replacement, uncontended operations, CPU and memory. Overlap leaves uncertainty. Withdraw on broken semantics, shifted costs, stable regression or unreliable gains. Preserve reproducible evidence. If baseline falsifies the premise, explain the stopping decision without manufacturing comparisons.
- 按第一轮真实夹具和第四轮报告重跑服务器授权、网络、Channel、签名回调与飞书可信路径。0、1、16、128 个禁用 Webhook Channel 实例，各 5 对交替，单连接串行，预热 20、实测 200，过滤与全量发现、列表和发送分列。16 实例反转起始顺序再跑 5 对。若能在隔离服务器使用真实发布入口触发千行替换，另列客户端请求与同一服务器内实际替换重叠的证据、实读版本及往返延迟。不得为实验新增生产 RPC 或绕过认证。没有该负载证据时仅声明兼容性。飞书使用私有临时运行副本，检查签名并清理，勿改卷权限。
- Replay live authorization, network, Channel, signed callbacks and trusted Feishu fixtures. Run five alternating pairs at each of 0, 1, 16 and 128 disabled Webhook instances, one serial connection, 20 warmups and 200 observations. Separate filtered and full discovery, listing and sends. Reverse initial order for five more 16-instance pairs. If feasible, measure real client requests overlapping a verified 1,000-row replacement in the same server, with actual revisions and round trips. Add no production RPC or authentication bypass. Without proof of that load, limit claims to compatibility. Use a private signed Feishu staging copy, remove it and leave volume permissions alone.
- 只在独立审阅、真实并行交付、专用环境或上下文隔离有收益时使用子代理。安排独立审阅分别检查事务语义和计量反例，主会话复核原始证据和完整差异。全库按完整失败名比较，逐项隔离新增失败。保留命令、退出状态、原始日志、哈希、候选差异与撤回理由。按实际日期写双语 `docs/superpowers/runs/YYYY-MM-DD-zahir-atomic-publication.md`，校订 FEATURE_LOCATOR、相关 reference、刷新图谱。中文回复、英文代码注释、双语文档。列明 SHA、状态、复跑入口、局限及生产、测试、工具、文档净行数。仅提交本轮工作分支，未经要求不合并、不推送。
- Use subagents only for useful independent review, parallel deliverables, specialized environments or context isolation. Independently review transaction semantics and measurement counterexamples. Verify findings and the full diff yourself. Compare full failure names and isolate additions. Preserve commands, exits, logs, hashes, rejected diffs and rationale. Deliver the dated bilingual report above, refresh locator, relevant references and graphs. Use Chinese replies, English code comments and bilingual docs. Include SHA, status, reproduction, limitations and net production, test, tooling and documentation lines. Commit only the task branch and leave integration for explicit authorization.

## 参考资料 / References

- **约束 / Constraints** — [AGENTS](../../../AGENTS.md) · [子系统路由 / Routing](../../reference/SUBSYSTEM_ROUTING.md) · [架构红线 / Redlines](../../reference/REDLINES.md) · [功能定位 / Feature locator](../../reference/FEATURE_LOCATOR.md) · [架构 / Architecture](../../reference/ARCHITECTURE.md) · [Capability 理念 / Rationale](../../research/Everything-externally-composable-is-a-Capability.md) · [Harness](../../reference/HARNESS_PHILOSOPHY.md) · [Auto 路由 / Auto routing](../runs/2026-12-12-auto-mode-routing.md)
- **注册语义 / Registration** — [设计 / Design](../specs/2026-12-12-zahir-resource-registration-design.md) · [计划 / Plan](../plans/2026-12-12-zahir-resource-registration.md) · [报告 / Report](../runs/2026-12-12-zahir-registration.md)
- **前两轮 / Rounds 1–2** — [起始任务 / Prompt](2026-12-12-zahir-discovery-performance.md) · [发现、构建及真实夹具 / Discovery, builds and live fixtures](../runs/2026-12-12-zahir-discovery-performance.md) · [Wire 与同 ID 替换 / Wire and replacement](../runs/2026-12-12-zahir-wire-and-replacement.md)
- **第三轮 / Round 3** — [任务 / Prompt](2026-12-12-zahir-discovery-lock-contention.md) · [设计 / Design](../specs/2026-12-12-zahir-discovery-lock-contention-design.md) · [计划 / Plan](../plans/2026-12-12-zahir-discovery-lock-contention.md) · [锁归因、失败对照和复跑 / Attribution, failures and replay](../runs/2026-12-12-zahir-discovery-lock-contention.md)
- **写入 / Write path** — [OwnedResource](../../../src/capability/owned_resource.rs) · [ProjectionHost](../../../src/capability/projection_host.rs) · [SearchHandle::publish](../../../src/search/handle.rs) → [ZahirFacade::replace_owned_resources](../../../src/capability/zahir_facade.rs) → [ProviderRegistry::replace_owned_resources](../../../src/capability/provider_registry.rs) → [OwnershipTree::replace_source_bindings_checked](../../../src/capability/ownership.rs)
- **读取和对照 / Read path and controls** — [describe_mounted](../../../src/gateway/handlers/capabilities.rs) · [生命周期 / Lifecycle](../../../src/gateway/handlers/capabilities/resource_probe.rs) · [自然矩阵 / Natural race](../../../src/gateway/handlers/capabilities/resource_probe/discovery.rs) · [挂载矩阵 / Mounted](../../../src/gateway/handlers/capabilities/resource_probe/discovery/mounted.rs) · [投影 / Projection](../../../examples/zahir_projection_probe.rs)
- **工具 / Tools** — [交替驱动 / Driver](../../../scripts/measure_resource_discovery.py) · [归因 / Analysis](../../../scripts/analyze_resource_contention.py) · [重算测试 / Replay tests](../../../scripts/test_measure_resource_discovery.py) · [诊断补丁 / Patch](../../../scripts/resource_discovery_trace.patch) · [交错控制 / Controller](../../../scripts/resource_discovery_contention.rs) · [接线审计 / Wiring](../../../scripts/capability_wiring_audit.py)
- **真实夹具 / Live fixtures** — [授权 / Authorization](../../../qa/gateway_authorization.py) · [网络 / Network](../../../qa/gateway_network_live.py) · [Channel RPC](../../../qa/channels/measure_channel_discovery.py) · [飞书制品 / Feishu staging](../../../scripts/stage_feishu_provider.sh) · [可信路径检查 / Trust checks](../../../src/gateway/pty/provider_install.rs)
- **第四轮 / Round 4** — [任务 / Prompt](2026-12-12-zahir-replacement-write-lock.md) · [设计与判据 / Design](../specs/2026-12-13-zahir-replacement-write-lock-design.md) · [计划 / Plan](../plans/2026-12-13-zahir-replacement-write-lock.md) · [全部实测、反例和复跑 / Measurements, counterexamples and replay](../runs/2026-12-13-zahir-replacement-write-lock.md)
- **集成后的基线 / Integrated baseline** — [Core 回归与子模块 / Core and submodules](../runs/2026-12-12-core-regression-closure.md) · [回归检查 / Suite verification](../../../scripts/check_core_regressions.py) · [Browser Provider](../runs/2026-12-12-browser-provider-verification.md) · [模式与任务路由 / Mode profiles](../runs/2026-12-12-mode-profiles.md) · [当前模式契约 / Mode contract](../../reference/MODE_SYSTEM.md)

先读上述全部资料，尤其是四轮实测、淘汰方案、真实夹具和当前 Core 回归要求。第四轮报告中的本地路径现以主仓库 `.worktrees/_evidence/zahir-round4-d5c4771a5e/target/evidence/` 为根，第三轮见 `.worktrees/zahir-discovery-locks/target/evidence/`。仅作可选只读历史资料。第四轮 `measurements.sha256` 覆盖 826 项，旁边有 `check-primary.py` 和 `plan-review/progress.md`。历史命令含原工作树绝对路径，勿直接执行。缺少本地文件时按已提交报告和下列入口重新构建，两端不得使用旧二进制。

Read all references first, especially the four reports, withdrawals, live fixtures and current Core checks. The two paths above are optional read-only archives relative to the primary checkout. The fourth-round manifest covers 826 entries. Some recorded commands use retired absolute paths. Recreate runs using committed reports and the entries below. Build both sides afresh.

## 当前检出的复跑入口 / Reproduction on the new checkout

从新任务工作树根目录使用 Bash。只在新工作树初始化子模块，核对与父仓库记录的 SHA 一致。集成时已核实两个子模块远端 main 都指向对应版本。若后续 Skills 目标仍是 `eaf2d59234` 且远端缺失，按 Core 报告先让新工作树的 Skills 克隆持有父提交，再校验并导入随附增量包，最后对齐指定提交。勿移动其他工作树的引用。每条命令保留日志与退出码，以下给出核心入口。用私有 HOME 和独立 ALEPH_HOME 运行测试，保留原 Cargo 与 rustup 工具链目录，清理时只移除本轮临时目录。

Run Bash from the new worktree. Initialize only its submodules and compare both SHAs with the gitlinks. Both upstream main refs matched their pins at integration. If Skills still points to `eaf2d59234` and that commit becomes unavailable upstream, follow the Core report to obtain its parent, verify and import the included bundle in the new clone before checking out the pin. Leave all other refs alone. Log each command and exit. Use private test homes, preserve toolchain directories and remove only this run’s temporary directories.

```bash
set -eo pipefail
git status --short --branch
git rev-parse HEAD
git ls-tree HEAD skills plugins
git submodule update --init --recursive -- skills plugins
git submodule status -- skills plugins
for path in skills plugins; do
  test "$(git -C "$path" rev-parse HEAD)" = "$(git rev-parse "HEAD:$path")"
done
for path in src/capability src/gateway/handlers src/search; do graphify update "$path"; done
export CARGO_TARGET_DIR="$PWD/target" CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0
export CARGO_PROFILE_TEST_CODEGEN_UNITS=256 CARGO_PROFILE_RELEASE_CODEGEN_UNITS=64
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
E="$CARGO_TARGET_DIR/evidence"
mkdir -p "$E"
python3 -m unittest discover -s scripts -p test_measure_resource_discovery.py
python3 -m unittest discover -s scripts -p test_check_core_regressions.py
python3 scripts/capability_wiring_audit.py
git apply --check scripts/resource_discovery_trace.patch
rustc --edition 2021 --test scripts/resource_discovery_contention.rs -o "$E/gates"
"$E/gates"
cargo build --locked -p aleph-sandbox-provider
export ALEPH_TEST_SANDBOX_PROVIDER="$CARGO_TARGET_DIR/debug/aleph-sandbox-provider"
export HOME="$(mktemp -d "$HOME/.ac-XXXXXXXX")" ALEPH_HOME="$E/home" PROPTEST_CASES=1024
mkdir -p "$ALEPH_HOME"
export RUST_MIN_STACK=134217728
cargo test --locked -p alephcore --lib --no-run --message-format=json > "$E/test.jsonl"
cargo test --locked -p alephcore --lib -- resource_timings discovery_matrix --ignored --nocapture --test-threads=1
cargo test --locked -p alephcore --lib -- mounted_contention --ignored --nocapture --test-threads=1
cargo test --locked -p alephcore --lib -- capability::zahir_facade capability::ownership capability::provider_registry capability::projection_host gateway::handlers::capabilities gateway::channel_registry search::handle capability::mode:: --test-threads=1
cargo test --locked -p alephcore --lib -- resource_resolve_does_not_mint_custom_scope_or_accept_another_tree --ignored --test-threads=1
cargo test --locked -p alephcore --example zahir_projection_probe
cargo test --locked -p alephcore --lib -- --test-threads=8 | tee "$E/core.log"
python3 scripts/check_core_regressions.py core "$E/core.log" --platform macOS
export ALEPH_HOME="$E/home-default"
mkdir -p "$ALEPH_HOME"
env -u RUST_MIN_STACK cargo test --locked -p alephcore --lib | tee "$E/core-default.log"
python3 scripts/check_core_regressions.py core "$E/core-default.log" --platform macOS
```

上述平台参数适用于 macOS，其他平台按检查脚本选择。全库两端同栈同线程，另按 Core 报告复核默认栈和默认并发。全库退出非零也要保存输出、比较失败名，并继续独立验证。第四轮报告末尾提供优化无插桩、诊断副本、受控 `controlled_discovery` 及两组配对命令。导出源码前固定对应提交，`git archive` 不含子模块内容，须将同版 Skills 和 Plugins 导出到诊断副本，确认输入一致后才运行。诊断只用独立 target。真实服务器和飞书构建、签名、运行及清理步骤见第一轮报告，按当前命令帮助核对参数。

Use the checker platform for the actual host. Match full-suite stacks and thread counts, then also check the Core report’s default stack and parallelism. Preserve nonzero results and compare failure sets while continuing independent checks. Follow the end of the fourth report for plain release, diagnostic exports, controlled schedules and paired commands. Pin each source revision. Populate both submodules at identical revisions in disposable exports because git archive omits their contents. Give diagnostics a separate target. Use the first report’s live and Feishu staging, signature, run and cleanup instructions, checking current CLI help.
