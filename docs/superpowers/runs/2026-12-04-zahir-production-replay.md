# Zahir scoped replay evidence / Zahir 按权限域重放证据

Baseline `39e863d5e9b93aa3d844f7329fbc28a6a4183851`. Candidate branch `refactor/zahir-durable-runtime`. [Approved design / 已批准设计](../specs/2026-12-04-zahir-production-replay-design.md)

## Architecture mapping / 架构映射

| Reference / 参考实现 | Gap at baseline / 基线缺口 | Candidate change / 候选变更 |
| --- | --- | --- |
| Pi Durable at `8d91521bf`, `packages/durable/src/harness/tool.ts` | Pre-handler execution evidence existed in Aleph, but recovery never passed the exact effective input to the adapter. / Aleph 已在执行前记录准入，恢复时未将实际生效入参交给 adapter。 | Derive a candidate only from an exact, unsettled and attested admission. Recheck the exact evidence within the reservation transaction. / 仅从准确、未结算且附带凭据的准入派生候选，在预留事务中重新校验证据。 |
| Pi P2 and Chord at `8d91521bf`, `apps/p2/src/hosts/worker.ts` and `packages/chord/src/store/apply-batch.ts` | The canonical registry was ready before resume, but no audited builtin actually opted in. / 恢复前 canonical registry 已就绪，但没有受审计的内置 Tool 实际启用重放。 | Publish one compatible status tool through the current registry. Read the session head and retirement generation with the events in one SQLite transaction. / 经现有注册表发布一个符合契约的状态工具，会话事件、日志头和退休代次在同一 SQLite 事务读取。 |
| DeepSeek Harness at `841f76d3c5`, `packages/preset/agent-preset-registry/src/index.ts`. Cordis TS at `6b5d9a2`, `packages/core/src/fiber.ts`. Cordis Rust at `9722d68`, `crates/cordis-core/src/fiber/mod.rs`. | A captured handler could be entered with a bare claim-token string. Legacy cursors identified calls by ID alone. / 捕获的 handler 可凭裸 claim token 调用，旧 cursor 仅按 call ID 标识调用。 | Bind entry to a store-created claim, request sequence, session, current registry capture, and current Zahir owner lease. Recheck both sources at the delivery boundary. / 将入口绑定到存储创建的 claim、请求序号、会话、当前注册条目和 Zahir owner lease，并在交付边界复核后两项。 |

## SQLite query measurement / SQLite 查询测量

The probe extracted the exact `read_execution_rows` SQL from both source trees. Python drove SQLite 3.54.1 using one in-memory database at each size. The existing `(session_id, turn_id)` index was available and the probe did not run `ANALYZE`. Each database contained the specified count of unrelated historical rows plus three rows in the requested turn. Two warm-up pairs preceded twelve alternating A/B pairs. Each query returned the same three ordered tuples with zero errors. The SQLite progress handler measured virtual-machine instructions separately from wall time.

探针从两版源码提取 `read_execution_rows` 的 SQL。每个规模使用一个 SQLite 3.54.1 内存库，由 Python 驱动，已有 `(session_id, turn_id)` 索引，未运行 `ANALYZE`。每个库包含表中的无关历史行数，以及目标轮次的三条记录。先预热两对，再交替测量十二对 A/B。每次查询返回相同的三条有序记录，错误数为零。SQLite progress handler 单独统计虚拟机指令。

| Historical rows / 历史行 | Baseline SQLite VM instructions / 基线指令 | Candidate SQLite VM instructions / 候选指令 | Baseline median [min, max] µs / 基线耗时 | Candidate median [min, max] µs / 候选耗时 | Median ratio / 中位数比 |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1,000 | 5,099 | 129 | 119.007 [116.214, 202.536] | 32.126 [30.730, 90.792] | 3.70× |
| 10,000 | 50,099 | 129 | 1,187.419 [975.804, 1,404.900] | 33.803 [30.730, 142.194] | 35.13× |
| 100,000 | 500,099 | 129 | 12,664.639 [11,583.377, 15,011.681] | 47.491 [33.802, 67.605] | 266.67× |

The baseline query plan chose the primary key to deliver rows in sequence order, scanning the session and filtering candidate turns. The candidate constrains the index lookup by session and turn and sorts the matching rows. The fixture covers a three-row turn without gate markers. Wall times include the Python driver. [Store query](../../../src/session/store.rs)

基线为获得序号顺序选择主键，遍历会话并过滤轮次。候选版通过会话和轮次约束索引查找，再为匹配行排序。测试使用无 gate marker 的三行轮次。耗时含 Python 驱动。 [存储查询](../../../src/session/store.rs)

An independent Rust probe repeated the same SQL comparison with `cargo run --release`, Rust 1.99.1, `rusqlite 0.40.2` and its bundled SQLite 3.53.2, and `serde_json 1.0.154`. It timed cached lookup, row extraction and JSON decoding. Each pair matched every decoded row. The four-turn case reuses one call ID across distinct turns and runs four lookups per sample. Both versions report zero `SQLITE_STMTSTATUS_FULLSCAN_STEP` because both walk an index. The query plan and SQLite VM instruction counts distinguish the broad and scoped index walks. The probe measures the query and JSON decode outside a running Gateway.

独立 Rust 探针使用 `cargo run --release`、Rust 1.99.1、`rusqlite 0.40.2` 自带的 SQLite 3.53.2 和 `serde_json 1.0.154` 重测同两段 SQL，计入缓存语句查找、取行和 JSON 解码。每对测量逐行比对解码结果。四轮次用例在四个轮次复用同一调用 ID，每次样本查询四回。两版都使用索引，因此 `SQLITE_STMTSTATUS_FULLSCAN_STEP` 都为零。查询计划和 SQLite 虚拟机指令数能区分会话级与轮次级索引遍历。该探针在独立进程内测量查询与 JSON 解码。

Both probes use one session. Historical rows are assistant messages distributed across unrelated turns, with six rows per turn in the Rust probe. Each queried turn carries one request, one tracking event and one admission. The SQLite timing fixture uses the baseline table and indexes. The query performs row filtering and JSON decoding outside of Aleph's domain reducer.

两种探针均使用一个会话。历史记录是分散在无关轮次的助手消息，Rust 探针每轮次放六条。每个查询轮次有一条请求、一条追踪事件和一条准入。使用基线表结构和索引。查询的行筛选和 JSON 解码在 Aleph 领域 reducer 之外执行。

| Historical rows / 历史行 | Queried turns / 查询轮次 | Equal decoded rows / 相同解码行 | SQLite VM instructions / 指令 基线→候选 | Baseline median [min, max] µs / 基线耗时 | Candidate median [min, max] µs / 候选耗时 | Median ratio / 中位数比 |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1,000 | 1 | 3 | 5,103→133 | 118.451 [108.953, 176.280] | 29.054 [26.540, 38.832] | 4.08× |
| 10,000 | 1 | 3 | 50,103→133 | 1,154.758 [907.938, 1,273.069] | 29.892 [27.378, 55.594] | 38.63× |
| 100,000 | 1 | 3 | 500,103→133 | 11,971.797 [10,930.461, 14,517.237] | 45.536 [29.892, 84.368] | 262.91× |
| 100,000 | 4 | 12 | 2,000,592→535 | 49,850.728 [47,204.097, 56,736.881] | 80.455 [63.414, 117.051] | 619.61× |

The latest run boundary lookup was measured separately against the same history sizes. The partial index on live `RunStarted` and `RunFinished` rows reduced the lookup from 8,034 to 33 SQLite VM instructions at 1,000 historical rows and from 800,034 to 33 at 100,000. Both variants returned the same boundary. Creating the partial index during migration requires an initial scan of existing session events.

最新运行边界查询单独按同样的历史规模测量。针对未退休 `RunStarted` 和 `RunFinished` 行的部分索引，在 1,000 条历史记录时将 SQLite 虚拟机指令数从 8,034 降至 33，在 100,000 条时从 800,034 降至 33。两版返回同一边界。迁移创建部分索引时需先扫描已有会话事件。

The ordinary tool-response write also checks whether recovery reserved the dispatch. A join formulation made SQLite start with session events and took 1,400,055 VM instructions over 100,000 history rows with no cursor. The correlated lookup checks the cursor index first and uses 51 instructions with no matching cursor, 40 with an active or answered cursor, and 39 with a cursor whose request was retired. Both formulations returned the same decision in each case.

普通工具响应落盘时也检查恢复是否已预留该派发。最初的 join 写法让 SQLite 从会话事件开始查找，无 cursor 时扫描十万条历史记录耗用 1,400,055 条指令。关联子查询先查 cursor 索引，无匹配时耗用 51 条指令，有活跃或已回答 cursor 时耗用 40 条，cursor 对应的请求已退休时耗用 39 条。四类输入下两种写法的判定相同。

## Code size / 代码量

Across the 26 changed Rust files under `src/`, physical lines went from 41,417 to 41,675 (+258, +0.62%). Excluding Rust items gated by `test` or `test-helpers`, including the separately gated process fixture module, the count went from 24,262 to 24,703 (+441, +1.82%). In `src/session/store.rs`, that same production count went from 3,087 to 2,976 (−111, −3.60%). Counts include comments and blank lines. Test-gated source across those files went from 17,155 to 16,972 lines. The store removed the full-session replay scan, token-only cursor methods, and duplicate event indexing. The overall count includes current authorization checks, compatibility migration, and the other production wiring.

`src/` 下 26 个有变更的 Rust 文件，物理行数由 41,417 增至 41,675（+258，+0.62%）。按 Rust 语法排除 `test`、`test-helpers` 控制的条目及受此门控的独立进程测试模块后，生产代码从 24,262 增至 24,703 行（+441，+1.82%）。`src/session/store.rs` 同口径从 3,087 降至 2,976 行（−111，−3.60%）。计数包含注释和空行。上述文件中受测试条件控制的源码由 17,155 降至 16,972 行。存储层移除了重放时的全会话扫描、仅凭 token 操作的 cursor 方法及重复的事件索引写入。整体计数还包含当前授权复核、兼容迁移及其他生产连线。

## Verification / 验证

| Surface / 范围 | Observed result / 观察结果 |
| --- | --- |
| Frozen baseline example at `39e863d5e` / 冻结基线示例 | 6 passed against the pristine Core library, using the corresponding example sources and a direct `rustc --test` link. / 用对应版本的示例源码与原始 Core 库，经 `rustc --test` 直接链接执行，6 项通过。 |
| Baseline full Core test executable / 基线 Core 全量测试二进制 | The kernel OOM killer stopped `rustc` before the executable was produced. / 测试二进制生成前，内核 OOM killer 结束了 `rustc`。 |
| Exact baseline Gateway link / 精确基线 Gateway 链接 | Built the `39e863d5e` CLI sources against the pristine Core library with equivalent dev flags. The binary reports `aleph-server 26.9.1`. / 使用等效 dev 参数，将 `39e863d5e` CLI 源码与原始 Core 库链接，二进制报告 `aleph-server 26.9.1`。 |
| Candidate production and fixture type check / 候选版生产与验收构建类型检查 | `cargo check --locked --offline -p alephcore --lib --example zahir_projection_probe --bin aleph-server --features test-helpers` exited zero. / 命令退出码为零。 |
| Candidate scoped Rust runtime / 候选版局部 Rust 运行验证 | 77 tests passed: two admission probes, four SQLite store tests, 15 repair boundary tests, and 56 reduction tests. A standalone test binary compiled the candidate production session modules and linked unchanged dependencies from the baseline build. Cases covered wire compatibility, reusing a call ID across turns, exact admission, populated migration, two-connection contention, expiry, late writes, retirement, reopen, and release followed by repair. / 共通过 77 项，包括 2 项准入、4 项 SQLite 存储、15 项修复边界和 56 项归约测试。独立测试二进制编译了候选版生产会话模块，链接基线构建的未改动依赖。覆盖序列化兼容、跨轮次复用 call ID、准确准入、存量迁移、双连接竞争、租约过期、迟到响应、退休、重开库与释放后修复。 |
| Replay attestation wire regression / 重放凭据序列化回归 | Failed against the original wire representation and passed against the production types with the optional attestation. The fixture also checks that an unsupported version decodes without granting replay. / 原序列化结构触发失败，新结构通过。测试也验证未知版本可解码且不授予重放资格。 |
| Cursor schema migration / Cursor 迁移 | Executed the original table and candidate migration SQL against a populated SQLite fixture. The old token, lease, generation, and sequence fence survived. Two turns sharing a call ID could reserve different sequences, and a duplicate sequence was rejected. / 用有存量数据的 SQLite fixture 执行原表结构与候选迁移 SQL，保留旧 token、租约、代次和序号边界，允许不同轮次复用 call ID，并拒绝重复序号。 |
| Archived Gateway fixture smoke / 已归档 Gateway 验收脚本冒烟 | `denied`, `parked`, and `attribute` passed 5, 12, and 29 assertions with the archived `5076fa9d3` binary. / 用归档的 `5076fa9d3` 二进制执行 `denied`、`parked` 和 `attribute`，分别通过 5、12 和 29 条断言。 |
| Exact baseline Gateway fixtures / 精确基线 Gateway 场景 | `denied` and `parked` passed on both sides of a same-binary timing calibration with matching withheld responses and resume counters. `attribute` passed 29 assertions after staging the Gateway and the real subagents companion under a private trusted directory. / `denied` 与 `parked` 在同一精确基线二进制的两组计时校验中均通过，withheld 响应与续跑计数相同。将 Gateway 和真实 subagents companion 放入私有可信目录后，`attribute` 通过 29 条断言。 |
| Candidate Gateway executable / 候选版 Gateway 可执行构建 | The memory-bounded dev build with `test-helpers` completed in 27m17s. The kernel log recorded zero additional OOM kills during the build, and cleanup removed the temporary swap. / 带 `test-helpers` 的 dev 构建在受控内存下耗时 27 分 17 秒。构建期间内核日志无新增 OOM kill，临时 swap 已清理。 |
| Candidate Gateway compatibility / 候选版 Gateway 兼容验证 | The real `denied` and `parked` process fixtures passed 5 and 12 assertions. / 真实进程场景 `denied` 和 `parked` 分别通过 5 和 12 条断言。 |

## Memory-bounded Gateway build / 受控内存构建

The initial host OOM killed `rustc` at 11,303,060 KiB anonymous RSS. The successful retry used one Cargo job, one Rust front-end and back-end job for `alephcore`, 128 Core codegen units, and compiler-local jemalloc. The transient systemd build unit used `MemoryHigh=9G`, `MemoryMax=10G`, and `MemorySwapMax=8G`. The host already had 512 MiB of saturated swap. The retry temporarily activated a private 10 GiB swap file and removed it after the build. The kernel journal and `swapon --show` verified zero additional OOM kills and the removal of the temporary file.

先前整机 OOM 在 `rustc` 匿名 RSS 达到 11,303,060 KiB 时结束了进程。成功重试对 `alephcore` 使用一个 Cargo job、各一个 Rust 前端与后端 job、128 个代码生成单元和编译器专用 jemalloc。临时 systemd 构建单元设置 `MemoryHigh=9G`、`MemoryMax=10G`、`MemorySwapMax=8G`。宿主机原有的 512 MiB swap 已满，重试期间临时启用私有 10 GiB swap 文件，构建完成后清理。内核日志及 `swapon --show` 分别证实无新增 OOM kill，以及临时 swap 已移除。

The matched release builds used the same Rust 1.99.1 toolchain, lockfile, compiler limits, and `cargo build --release --locked --offline --config profile.release.package.alephcore.codegen-units=128 -p alephcore --bin aleph-server` command on both source trees. Default features were used. The build cgroup peaked at 9.10 GiB of accounted memory and 6.57 GiB swap, with zero OOM events and zero OOM kills. The baseline took 164m 04s from a cold release target. The candidate reused dependencies and took 77m 08s.

两版 release 源码使用相同的 Rust 1.99.1 工具链、锁文件、编译限制和 `cargo build --release --locked --offline --config profile.release.package.alephcore.codegen-units=128 -p alephcore --bin aleph-server` 命令，采用默认 features。构建 cgroup 内存峰值为 9.10 GiB，swap 峰值为 6.57 GiB，OOM 和 OOM kill 均为零。基线冷构建耗时 164 分 04 秒，候选版复用依赖后耗时 77 分 08 秒。

## Candidate Gateway crash scenarios / 候选版 Gateway 崩溃场景

Each stage used a fresh Gateway home, the real Gateway and CLI, a mock model provider, and actual process kill and restart. The recovery turn re-evaluates current Ask-tier permission. The fixture grants only `memory_runtime_status` explicitly and changes that grant to `deny` after the original Gateway dies in the denial case. Barrier markers count actual handler entry independently of committed SQLite rows. Both live-lease cases verify that a competing CLI resume reports busy before the Gateway is killed again. Each stage observes one durable answer and one resumed model turn across two restarts.

每个场景使用独立 Gateway home、真实 Gateway 与 CLI、模拟模型 Provider，以及真实进程强杀和重启。恢复轮次重新检查当前 Ask 档权限。验收配置仅显式授权 `memory_runtime_status`，拒绝场景在原 Gateway 死后把本项授权改为 `deny`。阶段标记独立于 SQLite 持久记录，统计实际 handler 进入次数。两个活跃租约场景均验证竞争的 CLI 恢复请求返回 busy，然后再次强杀 Gateway。两次重启后，每个场景均只有一个持久响应和一次模型续跑。

| Stage / 场景 | Reservations / 预留 | Replay handler entries / 重放入口次数 | Durable answer / 持久响应 | Passed assertions / 通过断言 |
| --- | ---: | ---: | --- | ---: |
| `replay-original` | 1 | 1 | Actual Memory status, Off / 真实状态 Off | 25 |
| `replay-claim` | 1 | 0 | Repair after expiry / 过期后修复 | 34 |
| `replay-entry` | 1 | 1 | Repair after expiry / 过期后修复 | 34 |
| `replay-denied` | 0 | 0 | Repair / 修复 | 25 |
| `replay-withheld` | 0 | 0 | Repair / 修复 | 26 |
| `replay-identity` | 0 | 0 | Repair / 修复 | 26 |

## End-to-end Gateway A/B / Gateway 端到端对照

The baseline production source was `39e863d5e9b93aa3d844f7329fbc28a6a4183851`. The candidate production source was `da4f986e56556711f4db5f4f137d3a92d4cd6d85`. Both builds ran on the same host. The first four fixtures used the driver from `084ed1c88`. The reused-ID and competing fixtures used the expanded driver while the release dependency build was in progress. The dev pair used Rust 1.99.1. The frozen baseline Gateway was linked against its original dev Core, and the candidate was built with `test-helpers` and 128 Core codegen units for the crash scenarios. The timing fixtures enabled no replay barriers. These dev timings include the build-configuration difference.

基线生产源码为 `39e863d5e9b93aa3d844f7329fbc28a6a4183851`，候选生产源码为 `da4f986e56556711f4db5f4f137d3a92d4cd6d85`。两版在同一主机运行，前四组使用 `084ed1c88` 的测量驱动。后续使用扩展的驱动测量复用 ID 和竞争场景，当时 release 依赖正在编译。dev 对照使用 Rust 1.99.1。冻结基线 Gateway 链接原始 dev Core，候选版沿用崩溃验收所用的 `test-helpers` 和 128 个 Core 代码生成单元。计时场景未开启重放暂停点。此组 dev 耗时包含构建配置差异。

Each fixture ran one warm-up pair and five measured pairs with alternating A/B order. Each sample used a fresh Gateway home. An independent read-only SQLite connection polled every 5 ms for committed answers after the recorded session boundary. The monotonic action clock starts at the explicit resume command for `denied` and `parked`, or the final boot for `attribute`. The boot clock starts just before Gateway exec. The long fixture inserts 100,000 valid synthetic `HookMemo` events while the Gateway is down. [Measurement driver](../../../qa/resume_boundary/measure_recovery.py)

每组先预热一对，再交替运行五对计时样本。每轮使用独立 Gateway home。只读 SQLite 连接每 5 毫秒检查一次记录边界之后已提交的响应。`denied` 与 `parked` 的操作时钟从显式 resume 命令起算，`attribute` 从最后一次启动起算。启动时钟从 Gateway exec 前起算。长会话在 Gateway 停机时插入 100,000 条有效的合成 `HookMemo` 事件。 [测量驱动](../../../qa/resume_boundary/measure_recovery.py)

| Dev fixture / 场景 | Action → last answer A / 基线 ms | Action → last answer B / 候选 ms | Boot → last answer A / 基线 ms | Boot → last answer B / 候选 ms |
| --- | ---: | ---: | ---: | ---: |
| `denied` | 60.900 [58.684, 68.247] | 58.595 [57.207, 113.372] | 1,392.556 [1,365.598, 1,468.991] | 1,488.506 [1,405.540, 2,173.355] |
| `parked` | 111.667 [99.496, 133.155] | 85.637 [58.967, 111.139] | 2,144.452 [1,687.360, 2,214.329] | 1,921.861 [1,345.265, 2,045.207] |
| `attribute` (two calls / 两条调用) | 719.223 [662.130, 747.066] | 745.418 [632.814, 912.512] | 719.223 [662.130, 747.066] | 745.418 [632.814, 912.512] |
| `parked` + 100,000 historical events / 历史事件 | 8,106.490 [7,862.662, 9,972.916] | 8,055.712 [7,811.616, 8,126.108] | 11,203.198 [10,977.560, 14,032.890] | 11,044.747 [10,892.669, 11,169.206] |
| `attribute` with one ID reused across turns / 跨轮次复用同一 ID | 1,116.391 [734.749, 1,131.089] | 959.110 [682.573, 1,070.784] | 1,116.391 [734.749, 1,131.089] | 959.110 [682.573, 1,070.784] |
| `parked` with two competing CLI resumes / 两个 CLI 请求竞争 | 116.822 [78.137, 125.330] | 132.900 [57.471, 219.842] | 2,256.843 [1,459.772, 2,315.303] | 2,268.222 [1,550.348, 2,592.768] |

Values are median [min, max] for five samples per build. All 72 fixture runs, including warm-up, passed with equal stored error contents, withholding flags and model request counts. The explicit-resume fixtures each persisted one withheld error and had one resumed model turn, zero replays, and zero receipt errors. Each `attribute` fixture persisted two withheld errors and resumed once on boot. In the reused-ID fixture, a stopped Gateway's second persisted dispatch was assigned the first dispatch's model call ID. The database check matched one answer to each original turn. In the competing fixture each run observed one winning CLI receipt, one busy receipt and one durable answer. Both fixtures exercised the repair path, and the crash stages above cover contention during an active replay claim.

数据为每版五次采样的中位数 [最小值, 最大值]。计入预热的 72 次验收全部通过，持久错误内容、withheld 标记和模型请求次数一致。显式续跑场景每次持久化一个 withheld 错误，模型续跑一次，重放次数和回执错误数均为零。两组 `attribute` 场景均落盘两个 withheld 错误，启动时续跑一次。复用 ID 场景在 Gateway 停机时将第二条持久调用的模型 ID 改为第一条的 ID，逐轮次核对各有一条匹配的响应。竞争场景每轮观察到一次成功回执、一次 busy 回执和一条持久响应。这两个场景走修复路径，上面的崩溃场景覆盖活跃重放预留中的竞争。

### Matched release builds / 同参数 release 构建

The six fixtures ran again with the matched release binaries described above, after both build jobs and temporary swap had exited. The first release run showed that the two child subagents in `attribute` could each contact the mock before their Gateway was killed. The driver now identifies the child's opening user message and counts child requests separately from the parent's original dispatches and resumed turn. Both release builds recorded exactly two child requests in every `attribute` sample, including the reused-ID variant. All 72 release runs matched the persisted answers, parent model request counts, and applicable resume receipts. Every competing run returned one winner and one busy receipt.

两版同参数 release 二进制完成构建并清理临时 swap 后，重新执行六组场景。首轮 release 验证发现，`attribute` 的两个子代理可分别在 Gateway 被强杀前访问模拟模型。驱动现在按子代理的首条用户消息独立计数，父会话只统计原始调用和恢复轮次。两版在每次 `attribute` 样本中均记录到两次子请求，复用 ID 的变体也相同。72 次 release 运行的持久响应、父会话模型请求及适用的续跑回执一致，每次竞争均得到一个胜出回执和一个 busy 回执。

| Release fixture / 场景 | Action → last answer A / 基线 ms | Action → last answer B / 候选 ms | Boot → last answer A / 基线 ms | Boot → last answer B / 候选 ms |
| --- | ---: | ---: | ---: | ---: |
| `denied` | 36.784 [29.743, 56.231] | 33.772 [32.173, 48.064] | 757.440 [718.387, 767.087] | 750.162 [746.752, 753.709] |
| `parked` | 35.199 [31.758, 40.205] | 34.138 [31.767, 39.834] | 744.286 [740.159, 762.343] | 739.417 [734.390, 770.304] |
| `attribute` (two calls / 两条调用) | 247.840 [246.234, 281.686] | 244.342 [235.123, 268.279] | 247.840 [246.234, 281.686] | 244.342 [235.123, 268.279] |
| `parked` + 100,000 historical events / 历史事件 | 1,147.425 [901.482, 1,404.007] | 1,134.151 [892.256, 1,328.711] | 2,100.679 [2,039.971, 2,491.884] | 2,084.125 [2,012.531, 2,158.245] |
| `attribute` with one ID reused across turns / 跨轮次复用同一 ID | 248.055 [216.434, 267.936] | 241.794 [230.420, 275.628] | 248.055 [216.434, 267.936] | 241.794 [230.420, 275.628] |
| `parked` with two competing CLI resumes / 两个 CLI 请求竞争 | 39.603 [35.253, 55.507] | 35.806 [34.982, 64.867] | 771.462 [759.749, 775.364] | 796.546 [707.165, 818.598] |

Values are median [min, max] over five interleaved samples per build after one warm-up pair. The action-to-answer median fell in all six fixtures. Boot-to-answer medians fell in five and rose by 3.3% with competing resumes. The measured ranges overlap for every fixture. With 100,000 historical events, the isolated SQL lookup saves about 12 ms for one scoped read, while the full Gateway boot and repair still take about 2.1 s. The process measurements establish parity on the common repair path. The separate crash stages establish the candidate's production replay behavior.

数值为每版预热一轮后五次交替采样的中位数 [最小值, 最大值]。从操作到落盘的中位数在六组中均下降。从启动到落盘的中位数五组下降，竞争场景上升 3.3%。每组的实测区间均重叠。10 万条历史事件时，单次局部 SQL 读取约节省 12 ms，完整 Gateway 启动与修复仍约需 2.1 s。端到端对照验证共同修复路径的结果一致性。候选版生产重放行为由上面的真实崩溃场景验证。

| Release binary / 可执行文件 | SHA-256 |
| --- | --- |
| Baseline / 基线 | `113bccebf890dc1f18f4d4fbf3eb8ace69614824590c964f8cb1aeca25e0eeec` |
| Candidate / 候选 | `625081f245e48ce316bf48f699e33385b00bbdd4f9f1d4046573b7ddc0d36f09` |
