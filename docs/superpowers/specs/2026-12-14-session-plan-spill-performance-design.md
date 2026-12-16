# 会话清单第三轮性能实验 / Session checklist performance, round 3

## 要决定什么 / Decision

千项清单提交后，用户多久能看到正确任务、收到工具结果并查回原文？重新连接后，多久能看到正确行并继续输入？在同一版本中分离固定编号和 `plan_stamp` 的增量。只保留可重复缩短实际等待且完整保留功能的改动。100 倍加速和生产代码减半是长期目标，按实报告倍数和未达项。

Measure time to the correct row, tool receipt and searchable original after a 1,000-item edit, then time to the correct restored row and input echo on reconnect. Isolate the costs of stable numbers and `plan_stamp` on one build. Keep changes only with repeatable user benefits and preserved behavior. Report actual speedups and progress toward the long-term goals of 100× speed and half the production code.

仅限会话 scratchpad。Rust Core 持有状态和授权，接口投影同一份提交。排除团队任务、子代理、网络开关、其他能力优化及通用索引重构。跨范围或不可逆变更先提交实测、影响、兼容性和备选方案，另行批准。

Scope is session scratchpads. Rust Core owns state and authorization. Clients project the same commit. Exclude team tasks, subagents, network switches, unrelated capabilities and general index redesign. Seek separate approval with measurements, impact, compatibility and alternatives for wider or irreversible changes.

### 已选路线 / Approaches

| 路线 / Approach | 取舍 / Trade-off |
|---|---|
| **已选 A，分层配对，贯通复核，实服和界面验收 / Selected A, paired stages, whole-path replay, live services and UI** | 可以分别解释新增工作与等待，需额外核对探针开销及数据一致性。 / Separates added work from waiting time. Requires probe calibration and input checks. |
| B，贯通回放优先 / Whole-path replay first | 总量易得，初始化、缓存与阶段交互难分。 / Quick totals obscure initialization, caches and interactions. |
| C，先采样慢请求 / Slow requests first | 接近实际负载，容易把已有成本归给新增字段。 / Realistic load can confound existing work with new fields. |

已确认沿用公开 `ctx_search`，来源过滤直接验收现有 `ToolResultStore::search_source`。不增加公开参数。下文的样本构造、精度判据与补测规则是本设计提议。候选代码由测量结果决定。

The approved search boundary keeps the public tool unchanged and exercises the existing store filter directly. The fixture, resolution and replication rules below are proposed choices. Measurements determine candidate code.

## 证据起点 / Starting evidence

B 固定为本次启动时本地 `main` 的 `6b6dfe0374db4d478fdb7dace06a5ae22e41a3b5`。相对 `6b6dfe0374` 无差异，第一父链也无新增提交。相对 `c02a98b31f` 有 305 文件、+29,525/−1,596，含锁文件、工具分发、会话元数据与 [ProjectionHost](../../../src/capability/projection_host.rs) 的变化。`OwnedDelta` 仍安装清单。[投递检查](../../../src/gateway/server/connection/event_admission.rs) 同时处理清单和已读回执。重新验证发现、授权和活动读取。历史 A `f43154b5c9` 仅在独立树同口径复测旧差距，不能参与 B/C 判定。

B is the exact local main above. There was no subsequent first-parent commit at capture. The delta from round 2 touches the lockfile, tool dispatch, session metadata and projection. Plan registration and admission for both plans and read receipts remain present. Retest discovery, access and activity. Only a separate matched comparison with historical A can establish recovery of the old gap. Never pool revisions or rounds.

[上轮报告](../runs/2026-12-13-session-plan-performance.md)的归档校验通过 7,010 和 72 项。冻结脚本复算 53 批共 20,000 个阶段观测，C1 已撤回。历史全文索引 8.720 ms 包含已有工作，约 6.044 ms 的旧差距未归因。历史探针使恢复中位数从 3.672 增至 12.059 ms。不得沿用其噪声带。

Both archive manifests passed. Recalculation matched all 53 batches and 20,000 phase observations. The scan candidate was reverted. Historical indexing included existing work. The old gap remains unexplained. Probe overhead materially affected restoration. Recalibrate all margins.

| 归档样本 / Archived specimen | A | 上轮 B / Previous B | 差 / Delta |
|---|---:|---:|---:|
| 转存字节 / Spill bytes | 89,767 | 120,634 | 30,867 |
| 行 / Lines | 3,008 | 4,010 | 1,002 |
| 按现行规则推算非空块 / Expected nonempty chunks | 151 | 201 | 50 |
| 成功双表插入的预计执行次数 / Expected insert executions on success | 302 | 402 | 100 |

编号行 30,783 B，版本两行 84 B。去掉后逐字节等于 A。历史预算输入 73,980 B，转存为逐行文本。历史响应 53,258 → 66,230 B，其中编号贡献 12,893 B。工作量推算需用实际 SQL 计数确认。

Removing 30,783 bytes of number lines and 84 bytes of stamp lines exactly restores A. Distinguish budget input, rendered text and history JSON. Numbers account for 12,893 bytes of the historical response increase. Verify predicted statement counts against live counters.

## 用户能观察到什么 / Observable boundaries

| 路径 / Path | 同一客户端单调时钟上的起止点 / Endpoints on one client monotonic clock |
|---|---|
| 原有写入 / Existing write | 收到匹配 `stream.tool_start` 原始帧至收到 `stream.tool_end` 原始帧，另记解码与验证。 / Matching raw start frame to raw end frame. Record decoding and validation separately. |
| 提交与可见 / Submit and display | 提交输入至正确行实际出现，另记事件、工具回执、同版终态到达。 / Submit to first correct visible row. Separately timestamp event, receipt and corresponding terminal frame. |
| 即时检索 / Search readiness | 独立实服样本收到回执后立即发出首次检索，记录首查耗时与提交至正确命中。 / In separate live samples query immediately on receipt. Measure first query and submit-to-hit. |
| 恢复 / Restore | 保留新连接至关闭的旧总计。分记连接、请求到收帧、解码、验证、投影、关闭。另从重连动作计到可见。 / Preserve the old connection-through-close total. Split connect, request to raw reply, decode, verify, project and close. Time reconnect to visible independently. |
| 输入 / Typing | 实际按键至同一会话的草稿回显，校验清单行与焦点。 / Key input to draft echo with the correct session, row and focus. |

`legacy` 在转存后预读一次，`first_read` 在新连接首次恢复前零次读取。核对出站请求和服务计数，禁止在计时前用历史验真。界面先订阅再读历史。独立观测不向正式计时流插入探测请求。跨进程按身份关联，不相减未校准时钟。每次更新消费完整事件和同版终态。显式清空、缺失和重复内容分别判定。

Legacy pre-reads once after spill. First read allows no prior history call. Check client requests and server counts. Never validate via early history. UI subscribes before reading. Keep extra probes outside timed runs. Correlate identities across processes without subtracting unsynchronized clocks. Drain complete changes and matching terminal frames. Distinguish clear, omission and unchanged content.

## 同版本因果实验 / Within-build attribution

从同一千项真实提交捕获预算前的完整结构化回执、事件、终态和完整历史，固定标题、顺序、状态、目标、文本、其他元数据及标识映射。每种载荷单独保存规范化前后摘要、长度、字段和形状。离线派生四格，逐路径断言只有下列差异。D11 必须重放出生产原文和结构。对合法可选字段使用实际类型和编码器。

Capture a single real commit before budgeting, with its event, terminal and full history. Hold all other metadata, item order, text and identifier mappings constant. Hash raw and normalized artifacts by surface. Assert exact path differences. D11 must reproduce production content and structure. Use the actual types and encoders wherever the variants are valid.

| 离线输入 / Offline input | `items[*].number` | `plan_stamp` |
|---|---|---|
| D00 | 无 / absent | 无 / absent |
| D10 | 有 / present | 无 / absent |
| D01 | 无 / absent | 有 / present |
| D11 | 有 / present | 有 / present |

[PlanChanged](../../../shared/protocol/src/plan.rs) 强制版本。缺版本的事件只测离线字段构造及编码，标为合成结果。缺清单的转存终态不补造字段。提交前的锁、编号分配、落盘和授权投递仅做完整路径诊断，不从删字段反推其因果成本。客户端合成解码与真实显示分列。生产、正常恢复和正式 B/C 均保留全部字段。

PlanChanged requires a stamp. Restrict invalid event shapes to synthetic offline field assembly and encoding. Never inject missing plan fields into a spilled terminal. Measure locks, number assignment, disk commits and authorized delivery on intact paths. Downstream omission cannot identify their upstream cost. Separate synthetic client decoding from real display. Production and all formal comparisons retain complete semantics.

每个状态层做平衡轮换的四元组，同一格不继承上一格的库。提议每层至少 20 组，以 D00、D10、D01、D11 为 1 至 4，按 `1243 / 2314 / 3421 / 4132` 四种次序各五组，覆盖位置和前序。以四元组为单位按次序分层重采样，沿用下文的种子、次数和区间。先逐组计算 `D10−D00`、`D11−D01`、`D01−D00`、`D11−D10`、`D11−D00` 及交互 `D11−D10−D01+D00`。报告差值分布、区间与顺序敏感性。贯通回放核对总量和未解释时间，禁止相减独立总体分位数或相加嵌套耗时。

Use at least 20 matched quartets per state, five per balanced order covering position and predecessor effects. Use the four orders above on D00, D10, D01 and D11 respectively indexed 1 through 4. Resample whole quartets within order using the seed, count and interval below. Restore identical starting data for each cell. Compute both conditional effects per factor, joint change and interaction within each quartet as above. Report distributions, uncertainty and order sensitivity. Check end-to-end replay against residual time. Never subtract unrelated percentiles or sum nested spans.

### 打散相关因素 / Breaking correlations

| 对照 / Contrast | 控制与证伪 / Controls and falsification |
|---|---|
| 字节与字段 / Bytes and fields | 分别在 JSON 和渲染文本边界配平 UTF-8 字节，改变字段数或换行数。等行数改变路径长度，等块数改变有效正文长度。 / Match UTF-8 bytes at each relevant boundary. Vary field or line counts, path length at fixed lines and body size at fixed chunk count. |
| 位数和边界 / Digits and boundaries | 保持标题和状态，只变编号位数，覆盖 9/10、99/100、999/1000。测 20 行倍数前后、预算实际阈值下/等/上，分别跑自动与离线固定分支。 / Hold text and status. Cross digit, chunk and budget boundaries. Compare automatic routing with fixed offline paths. |
| 数据库 / Database | 未初始化、已开空库、同体量预填库，独立进程冷开和同进程预热分层。验证初始库、日志、行数和摘要。不声称清空 OS 页缓存。 / Distinguish first open, initialized empty and matched populated stores. Separate fresh processes and warm handles. Verify database and journal state. OS cache remains uncontrolled. |
| 身份与增长 / Identity and growth | 新会话、长会话、共享压力，新来源、替换、同调用重试、不同调用同正文、空替换。独立控制绑定数、目录别名、历史前缀。 / Cross session age and shared pressure with insert, replace, retry, distinct calls with identical text and empty replacement. Control bindings, aliases and history separately. |

固定执行清单先验收每个对照的实际字节、行、块、词项、分支和调用次数。填充可能改变分词及标题，无法隔离时报告联合效应。若增量由首次打开、既有库、门限、提交、磁盘、绑定、事件或网络解释，则调整优先级。历史差距仅报告可解释部分和残差。

Validate bytes, lines, blocks, terms, routing and counts before analysis. Padding may change tokenization and titles. Label inseparable effects jointly. Reprioritize on evidence of initialization, existing data, routing, commits, disk, bindings, events or transport. Report any unexplained historical residual.

## 阶段和证据 / Stage evidence

| 边界 / Boundary | 分开记录 / Separate spans |
|---|---|
| [提交](../../../src/builtin_tools/scratchpad/commit.rs) / Commit | 会话和路径锁等待及持有、读取解码、重名匹配及编号、构造与提交前解码、备份和原子替换、绑定、共享所有者、快照、回执转换及复制。 / Session and path lock wait and hold, read, decode, duplicate matching, numbering, construction and validation, backup, atomic replace, binding, owners, snapshots, receipt conversion and copies. |
| [入口](../../../src/tool_output/ingress.rs)、[渲染](../../../src/tool_output/render.rs)、[预算](../../../src/tools/result_processing.rs) / Ingress, render and budget | 对象到 Value、紧凑编码、清洗压缩、原文选择、估算、再解析、遍历、路径与叶子构造、围栏、摘要和恢复提示。 / Value conversion, compact encoding, cleaning, compression, original selection, token estimates, reparsing, traversal, path labels, leaves, fences, summary and recovery marker. |
| [转存](../../../src/tools/result_store.rs) / Store | 目录、文件、实际写入、索引首次打开与初始化、失败回退。核对模型可见文本、保存文件和传入索引正文。 / Directory, file, writes, lazy open, initialization and fallback. Compare model text, saved bytes and actual index input. |
| [索引](../../../src/context/retrieval/content_index.rs) / FTS5 | 输入上限、行扫描、分块复制、标题、锁、来源与会话各自容量查询、配额、事务、双表删除、准备、逐表执行、提交和预览。 / Limits, line scan, chunk copies, titles, lock, separate source and session totals, quota, transaction start, both deletes, prepare, per-table execute, commit and previews. |
| [事件](../../../src/gateway/event_bus.rs)与[历史](../../../src/gateway/handlers/chat.rs) / Delivery and history | 活动、已读、消息分页、`read_committed`、文件解码、投影、Value、调试预览、编码、排队、授权出队、发送。分别保留 `stream.tool_end`、`chat.plan.changed`、终态、全历史和清单独立编码。 / Activity, receipts, paging, committed read, file decode, projection, Value, debug preview, encoding, queues, admission and send. Record tool frame, change, terminal, full history and isolated plan bytes. |

按请求记录结构、字节、行、调用次数、单调时长、可归属的 CPU 和分配。用进程、会话、run、调用、实例、版本和请求身份关联，每进程新日志，列出歧义和未归属量。父区间扣除子区间并集。等待和锁持有可重叠，单独呈现。分配、系统调用和资源采样另跑同负载。只报告能观测到的粒度，记录进程峰值、读写量、数据库和日志变化及写放大。双表执行包含分词与维护，另用同版 SQLite 分词器独立回放验证词项及成本，不把执行时间全部算给分词。

Record shapes, bytes, lines, calls, monotonic spans and attributable CPU and allocations. Join by process, session, run, tool, instance, revision and request. Rotate logs per process. Report ambiguous and unmatched spans. Subtract the union of child intervals and show overlapping waits separately. Collect allocation and system profiles on matched separate runs. Preserve measurement granularity, peak memory, I/O, database and journal changes and write amplification. Independently replay the same SQLite tokenizers. Table execution also includes index maintenance.

## 检索与恢复契约 / Search and recovery contract

- 实际 [ctx_search](../../../src/builtin_tools/ctx_search.rs) 以 `query`、`queries`、`limit` 检验首中末、目标、状态、编号、同名上下文、跨块、标点、中英文、长数字和多字节文本。比对排名、来源、块号、标题、片段、截断和重复标记。短词受分词器限制时，核实原文恢复并报告无法直接命中的查询。
- Exercise the public tool for first, middle and last items, objective, statuses, numbers, duplicate context, cross-chunk terms, punctuation, both languages, long digits and Unicode. Check rank, source, section, title, text, truncation and repeats. Verify recovery and report unsupported direct queries.
- 直接调用 `search_source`，用高排名干扰来源、同来源不同会话和允许的父 epoch 验证先限定再排名。文件名使用清洗后的完整 ID，索引标签使用工具名和末八字符。验证实际键，单列同尾号碰撞。检查同来源替换和空替换无陈旧块，删除清理按原有生命周期执行。清空当前计划不能复活旧状态，独立历史工具原文仍遵循原有保留策略。
- Exercise store filtering with distracting high-ranked sources, same labels across sessions and allowed parent epochs. Verify actual keys including suffix collisions. File names retain sanitized full IDs while source labels use eight trailing characters. Verify replacement, empty replacement and cleanup. Clearing the plan prevents resurrection while independent historical artifacts retain existing lifetimes.
- 保留 20 行分块、首个非空行标题、`porter unicode61` 和 `trigram`、同步双表事务及权限。核对字节、行数和会话配额上下界，尤其是 SQLite 文本长度与 Rust 字节长度。禁用、打开失败、任一表失败、提交失败、文件失败均做故障对照，检查旧块、回滚、提示和恢复。故障模式不能作为速度样本。
- Preserve 20-line chunks, first nonblank titles, both tokenizers, synchronous transactions and authorization. Test byte, section and session limits, especially SQLite text lengths versus Rust bytes. Inject disabled indexing and open, table, commit and file failures. Verify prior rows, rollback, messages and recovery. Exclude fault tests from speed claims.

## 正式比较 / Formal comparisons

### 样本身份 / Sample identity

使用 [provenance.py](../../../qa/session_plan/provenance.py) 的锁定 release 构建和 [experiment.py](../../../qa/session_plan/experiment.py) 入口。B/B 由同一构建启动两个独立进程。B/C 要求不同树、提交、服务二进制，且使用相同冻结驱动、依赖、参数和硬件。探针只进 P，单独比较有无探针的扰动。不得在正式路径加计时、日志或分配。

Use locked release builds and the existing formal driver. Run identical B binaries in independent processes for calibration. B/C needs distinct worktrees, revisions and server binaries with matched scripts, dependencies, flags and hardware. Apply instrumentation only to P. Measure perturbation separately. Keep formal binaries free of diagnostic work.

预先冻结预期样本全集，含构建、脚本、探针、依赖、二进制和输入哈希，以及场景、批、组、PID、顺序、配对、试次、阶段、预热和独立预期结果。启动后绑定实际 PID 并核验可执行文件。缺组、重复、错序、错输入、预热失败、重启、错误、超时、零命中或证据不匹配均使对应实验失败。保留原位、完整分母和缺失原因。历史不能自证。独立核对 DTO、编号、版本、磁盘、事件、终态、历史及查询。

Freeze the expected grid and identities before sampling. Bind actual PIDs and executable identities on launch. Validate every warmup, cell, phase and ordering. Reject incomplete, duplicate, reordered, restarted, invalid, timed-out or zero-match runs. Keep failures and missing cells in the denominator. Check DTOs, numbers, stamps, files, frames, history and search against independent expectations.

先单跑千项 `1000-first-legacy`，再单跑 `first_read`。完整保护覆盖 0、1、4、5、100、1000、全完成、仅目标、千项重复写与真实变化，以及 6 和 1000 项终端。混跑只测压力。另做等历史前缀配对，三个独立会话分别准备无清单、中间态和相同清单，统一前置回合数、消息数及可控内容长度，实测前缀字节。首写用等长无清单回合占位。保留原始空历史首写作单独对照。无法配平的存储差异分层报告，不能从不同前缀直接推导字段成本。

Run the isolated thousand-item legacy case first and true first read separately. Full guards cover the listed sizes, completed and objective-only states, identical and changed writes, and both terminal sizes. Keep mixed stress separate. Add independent matched-history sessions for first, changed and identical writes. Equalize preceding turns, message counts and controllable lengths with a neutral no-plan turn for first write. Verify prefix bytes. Retain empty-history first write separately. Stratify unavoidable state differences.

### 统计与决策 / Statistics and decision

| 项 / Item | 预先约定 / Rule |
|---|---|
| 规模 / Size | 每正式场景每种比较至少两批，每批四组新服务，每组五对，每对每侧 30 次，预热另计。启动和执行先后交叉平衡，负载、绑定增长和会话数匹配。 / At least two batches per formal cell, four fresh service groups per batch, five pairs per group, 30 trials per side per pair plus warmups. Balance launch and execution order, load, bindings and sessions. |
| 估计 / Estimate | 最近秩 p50、p95、p99。主量为每对 p95 的 `(C−B)/B` 的中位数。报告毫秒差、比值、胜组、两类顺序和汇总尾部。每对 p99 等于最大值。 / Nearest ranks. Use the median paired relative p95 change. Report absolute differences, ratios, wins, orders and pooled tails. Per-pair p99 is the maximum. |
| 区间 / Interval | 按启动与执行交叉四层，层内整对有放回抽样 10,000 次，种子 `20261213`，双侧 95%。组内样本相关，另做留一组检查。 / Resample intact pairs within four crossed strata with replacement, 10,000 draws, seed 20261213, two-sided 95%. Report within-group dependence and leave-one-group-out sensitivity. |
| 校准 / Calibration | 每路径每指标 ε 取匹配 B/B 两批区间端点绝对值的最大值。脚本、输入、硬件、配置、参数或测量方式变化重校准。磁盘量和可为零的资源指标预先固定绝对差单位。 / Use the maximum absolute endpoint across two matching B/B intervals per metric and path. Recalibrate on any relevant change. Freeze absolute units for disk and zero-capable resources. |
| 收益 / Gain | 两批区间上界均 `< −ε`，两种启动和两种执行顺序各自中位差均负，留一组不反向。 / Both upper bounds below negative ε, all four marginal order medians negative and no reversal after removing any group. |
| 保护 / Protection | 两批区间下界均 `> +ε` 为实质退化。短清单、输入回显、提交及重连到可见、p99、CPU、峰值、分配、I/O 同口径校准。资源按实际采集单元统计。 / Both lower bounds above positive ε constitute material regression. Calibrate short lists, echo, visible waits, p99, CPU, peaks, allocations and I/O at their observed units. |

检索首查及提交至正确命中也适用正式保护门槛。单独按千项首写、重复和真实变化采样，固定查询、分词、来源、预期片段和初始数据库，轮换首中末查询并分别校准。只接受首次请求的正确结果，额外轮询不能抵消失败。两批出现实质退化即否决。

Protect first-query and submit-to-hit latencies using the same full calibration and regression veto. Separate thousand-item first, identical and changed writes. Match queries, tokenization, sources, expected snippets and database state. Rotate and calibrate first, middle and last targets separately. Later polling cannot rescue a failed first query.

峰值按每批四个独立进程对、启动顺序内枚举重采样，报告范围和有限精度。进程累计量按等工作量窗口比较。分配保护使用独立匹配的计数构建做 B/B 和 B/C，与无探针时延分列。资源缺失或不可比不能判通过。

For peak memory enumerate resamples within launch orders over four process pairs per batch. Report range and limited precision. Compare process totals in matched work windows. Calibrate allocation counters in separate matched builds. Never mix them with plain timing. Missing or incomparable resources preclude a pass.

校准后登记候选、主攻路径、改动边界及分析规则。每次只验证一项，优先同请求内消除重复工作。独立提交并保存差异、哈希和结果。单项须主攻通过、另一条无实质退化且功能完整才可进入组合。最终相对原始 B 重新验收，千项 legacy 写入与恢复、无预读首次恢复均按收益规则通过。候选不得靠改门限、异步延迟、弱化持久化、少检索、减少内容或新增权威缓存获得收益。

Register each candidate, primary path, scope and analysis after calibration. Prefer eliminating repeated work within one request. Test one change per commit and retain its diff, hashes and outcome. Only combine individually successful candidates with intact semantics and no material regression on the other path. Revalidate the combination against original B. Require gains on thousand-item legacy write and restore and true first restoration. Preserve thresholds, synchronous completion, durability, search, content and one authority.

正式全量两侧都用 `--full-guards` 且不带 `--scenario`。复算原始记录，检查 `primary_pass`、`qualified_timing`、`failed`、`regressions`、首读和独立资源及界面证据。旧 `primary_pass` 只覆盖 legacy。证据冲突或精度不足时追加一批同规模独立复核，保留原两批判定，不挑选有利批次。仍不确定或组合未过则撤回生产候选，保留可靠测试、工具和反证。没有可检验的生产假设时报告无候选，不制造空差异。

Run full guards without a scenario filter on both comparisons. Recompute from raw rows. Check all result fields, first read, resources and UI independently of legacy primary status. For conflict or insufficient precision add one equal independent batch without replacing original decisions. Revert unsupported changes. Retain valid tests, tools and negative evidence. Report absence of a viable hypothesis honestly.

## 真实验收 / Live acceptance

B 和最终 C 各自在一个 Core 同时启用 Desktop IPC 和 Gateway。原生 Panel 走 IPC，Web 和远程 TUI 走网络。提议以真实 TUI 的千项提交、重连到正确行作为正式界面收益指标，两者按同一收益规则判断。原生和 Web 同场景采样验证方向和保护，正式收益声明同样须满足样本量。记录上一帧错误到首帧正确的时间区间、轮询空档和截图。按最不利端点复核方向，低于采样分辨率不记收益。任何端的矛盾均须复核。锁屏先跑 Web/TUI，解锁补原生。

On each build run one Core with concurrent Desktop IPC and Gateway. Native Panel uses IPC, Web and remote TUI use the network. Proposed primary UI endpoints are real thousand-item TUI submit and reconnect to the correct row. Require both gains. Collect matched native and Web direction and guard evidence. Apply full sample requirements to formal claims. Bracket visibility between the last incorrect and first correct frames, record poll gaps and screenshots, and test worst-case endpoints. Unresolved changes below resolution earn no gain. Investigate contradictions on any surface. Complete native checks after unlock.

沿用 [真实终端夹具](../../../qa/session_plan/terminal_latency.py) 的两项操作。`submit_to_row` 从调度另一连接提交状态变化开始，到已打开的 TUI 从 `#2 Check 2` 切到 `#3 Check 3` 且草稿仍在。`reconnect_to_row` 从重启同一会话的 TUI 进程到看到 `#3 Check 3`，包含进程启动。进程内断线恢复、空历史首写和本机输入回显单独记录。不得将重启当作无预读 RPC 或进程内重连。可见时间按上一未命中采样开始至首个正确采样结束定界，首帧即命中时下界为动作起点。保守比较使用 B 下界与 C 上界，若方向不能确定则补测或提高精度后重新校准。

Use the existing live terminal operations. Start submit timing before dispatching an update from another connection. Stop on the transition from row 2 to row 3 with the draft intact. Restart the TUI on the same session and include process startup through row 3 for the second endpoint. Track in-process recovery, empty-history first write and local echo separately. Bound visibility by the start of the last missed capture and the end of the first hit, using action start if the first sample hits. Compare B lower to C upper bounds. Replicate or improve resolution and recalibrate when direction remains ambiguous.

- [清单协议](../../reference/GATEWAY.md#session-checklist)保留 `aleph/chat/plan` 发现、成员和操作员可见性与访问权的区别、仅绑定授权运行写入、审批、配额及限流。验证双通道 6 → 7 → 0、拒绝连接、撤权后出队、再授权、慢读、漏帧、乱序、换会话、同键删除重建、断线、重启、旧协议、遗失终态和 `/todo retry`。终态必须成对解析并拒绝陈旧版本。旧回复不能复活清单。
- Preserve discovery, role visibility distinct from access, authorized bound writes, approvals, quotas and rate limits. Test the dual-transport sequence, denial, revocation at dequeue, reauthorization, slow consumers, loss, reordering, switching, key reuse, reconnect, restart, old peers, missing terminal and retry. Parse terminal pairs together and reject stale state.
- 固定编号与零基工具索引分离。重名、旧 Markdown 首次实质编辑、完成及进行中的省略号、目标、笔记、提示、审批、压缩、停机校验保持原义。删除不复用，追加接历史最大值，明确清空才重置。验证共享目录、符号链接、别名、多会话并发、备份、失败回滚与取消。保留 UTF-8、围栏、字段路径和深度上限。
- Preserve stable display numbers and zero-based actions, duplicate matching, legacy migration on real edits, ellipses, objectives, notes, prompts, approval, compaction and stop checks. Never recycle deleted numbers before explicit clear. Test shared directories, symlinks, aliases, concurrent sessions, backups, rollback and cancellation. Preserve UTF-8, fences, paths and depth limits.
- Panel/TUI 输入框上方单行折叠，如 `1/7 ◐ #2 Check 2 6 more`。多活动取最小编号，无活动全计入剩余，隐藏零剩余。展开按固定编号升序，保留 ✓、◐、○、滚动、键鼠、窄屏、中英、仅目标、草稿、跨会话输入和未读隔离。
- Keep a single collapsed row above the composer. Pick the lowest active number. Count all when none is active and hide zero remaining. Expand by stable number with status symbols. Verify scrolling, keyboard and mouse, narrow layouts, both languages, objective-only state, drafts, concurrent typing and unread isolation.

运行 [check.sh](../../../qa/session_plan/check.sh)、release unittest、`deletion.py`、`recovery.py`、`run.py` 的 live/views/web-tui、`qa/plan_handoff/run.sh` 的 handoff/deny/floor、受影响的 Core、输出、索引、协议、共享 UI、客户端、TUI、原生及 Web 套件。逐名检查以下历史回归，零命中失败。

Run the listed QA entry points and affected suites on both sides. Require actual execution of each named regression.

- `Gateway memory uses one activation contract and shows capability group blocking`
- `desktop Chat preserves session options and leaves memory policy to Core`
- `desktop composer action buttons open selectable menus above the toolbar`
- `web composer action buttons open selectable menus above the toolbar`
- `local_panel_voice_abort_uses_exact_wire_lane_and_timeout_retires_socket`

同版并列运行 [活动夹具](../../../qa/chat_session_activity.py) 与清单夹具。`/rename Activity` 即时断言历史失败 B 3/5、C0 4/5、C1 5/5，后续两次 debug 通过。提议本轮每侧至少五次独立原始检查。保留 `plan=null`、assistant 和 run_id 的首次读证据，延后观察只作诊断。复现时单列，不得宣称完整通过。保留 IPC 短帧（含 182/0）、激活超时等脱敏日志及分母。

Run activity and plan fixtures on the same version. Preserve the historical failure denominators above and both later debug successes. Perform at least five independent immediate checks per side. Record the first read including absent plan, assistant and run identity. Later observations cannot turn a failure green. Recurrence prevents full acceptance. Retain redacted transport and window failures with denominators.

已知活动问题即使在两侧都复现，也不能仅凭失败率相近而豁免。保留性能判定与失败证据，暂停生产保留决定，先提交影响和兼容性供用户决定是否扩大修复范围。若最终仍未解决且无另行批准，撤回生产候选。候选独有的回归先修复并重验，未通过则撤回。

Similar failure rates on both builds do not exempt the activity issue. Preserve timing decisions and failure evidence, hold production acceptance and present impact and compatibility before any wider repair. Revert production changes if the issue remains unresolved without separate approval. Fix and retest candidate-only regressions or revert.

## 交付边界 / Delivery

`session-plan-spill-{control,performance,probe}` 工作树各自隔离构建、临时、配置、端口、服务、数据库及用户目录。macOS IPC 使用 [短私有目录](../../../qa/ipc_profile.py)，保持路径信任检查。采样期间暂停本轮构建和重负载。记录系统、负载、存储、内存压力、实际链接 SQLite 及工具链。候选树受保护的 `.superpowers/round3/` 保存分次不可覆盖的原始证据、日志、截图、构建身份与 SHA-256。只提交本轮分支，不提交原始数据，不合并推送。

Isolate each worktree and use trusted private macOS IPC paths. Suspend this investigation's builds and heavy jobs during measurement. Record machine state, linked SQLite and toolchain. Keep raw evidence, screenshots, manifests and hashes in distinct protected directories outside build cleanup. Commit only to this local branch. Do not commit raw data, merge or push.

实施前批准设计并确认计划。分别独立审阅因果测量、持久化与检索、授权恢复及跨端行为，最终整合再审。保留失败或超时并补审。可自动识别的问题优先用结构、类型、行为回归或 CI 捕捉。报告对照六个参考项目的实际版本与语义、每个候选去留、倍数、限制、未测平台、SHA、差异及干净状态。校对 [功能定位](../../reference/FEATURE_LOCATOR.md)、相关 reference 及验证入口。

Obtain design approval and plan confirmation before implementation. Review measurement, storage and search, authorization and recovery, clients and final integration independently. Retain and replace failed reviews. Encode findings in structure, types, tests or CI. Report reference versions and semantics, candidate decisions, ratios, limits, untested platforms, commits and clean checks. Verify reference docs and validation entry points.

参考对照以本轮读取的 `rpiv-mono 7c669d0837`、`pi-tasks c820715be1`、`pi-cc-extensions 9c06da2226`、`cordis 62a4329abd`、`pi durable 8d91521bf5`、`deepseek-harness da0d984253` 为准。逐项对照身份、写次数、转存、索引、检索、分发、恢复、渲染和输入，缺少相应语义时明确标记。

Use the six pinned revisions above. Compare identity, write count, spill, indexing, retrieval, delivery, recovery, rendering and input. Identify features that have no equivalent.

固定历史 76 路径按仓库根目录复算，旧口径 `43,929 → 45,292`，重分类 `43,847 → 45,210`，均净增 1,363。旧分类差 82 行的原因未证实。重分类 B 为 45,602。另按实际改动路径报告生产、测试、QA 和文档各自增删与净值，保留范围变化说明。

Recount the historical 76 paths from the repository root. Preserve both series above and their shared net increase. The 82-line offset remains unexplained. Report production, tests, QA and docs separately for the actual changed paths, including scope changes.
