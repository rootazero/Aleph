# 会话清单写入与重连性能设计 / Session checklist write and reconnect performance

2026-12-13 · 方案 A 已选，设计待批准 / Approach A selected, design pending approval

[交接 / Handoff](../prompts/2026-12-13-session-plan-performance.md) · [前轮验收 / Previous run](../runs/2026-12-13-session-task-capability.md) · [协议 / Contract](../../reference/GATEWAY.md#session-checklist)

## 用户等待与范围 / User waits and scope

用户提交千项清单后要看到新进度，断线后要恢复正确的清单并继续输入。本轮只改会话 `scratchpad`。要在相同条件下复现写入和重连两项改善，保住短清单、输入、草稿、跨会话并发与未读状态。百倍加速、生产代码减半是长期目标，按相同路径与固定范围报告实绩。团队任务、子代理调度、Gateway 开关和其他能力均不改。

Users need to see progress after submitting 1,000 items and resume typing with the right checklist after reconnecting. Scope is session `scratchpad` only. Both waits must improve reproducibly while short lists, input, drafts, concurrent sessions and unread state remain intact. Report actual speed ratios and fixed-scope production line counts against the long-term 100× and half-size goals. Exclude team tasks, agent scheduling, Gateway controls and other capabilities.

## 方案 / Approaches

| 方案 / Option | 取舍 / Trade-off |
|---|---|
| **A · 用户已选 / Selected** | 先校正测量，再消除单次操作内有证据的冗余。每项可单独撤回，可能只能得到反证。 / Fix measurement first. Remove measured redundancy within an operation. Each change is reversible and the result may be negative. |
| B · 跨请求缓存 / Cross-request cache | 可避免部分重读，但需证明外部编辑、共享路径、重启和撤权后的失效正确性。 / Could avoid rereads but needs invalidation across external edits, shared paths, restart and revocation. |
| C · 更换提交边界 / Change transaction boundaries | 可重组持久化和分发，但会改变故障与兼容性边界。当前没有支撑这种改动的测量。 / Reorganizes storage and delivery with different failure and compatibility boundaries. Measurements have yet to justify it. |

B、C 两种设计超出本次授权。下文的版本 B 和候选 C 沿用交接命名。 / The other designs require separate approval. Below, B and C refer to **versions** per the handoff.

**实施边界 / Implementation boundary.** 允许在 Core、Gateway、共享客户端和各界面中修改经测量确认的清单专属逻辑。通用历史、活动、传输和渲染只测量，不调整其公共行为。一次提交或一次历史请求内可复用计算结果，返回即结束复用，不建立跨请求缓存。保持现有字段、值、顺序语义、完整快照、版本及兼容回退，允许消除内部重复编码与复制。涉及公共协议、持久化格式或授权边界的变更另行确认。 / Measured checklist-specific work may change in Core, Gateway, shared clients and views. Observe shared history, activity, transport and rendering without changing their general behavior. Reuse ends with the commit or history request. Preserve wire fields, values, ordering semantics, full snapshots, versions and fallback. Redundant internal encoding and copying are eligible. Changes to shared protocols, persistence formats or authorization require separate approval.

## 初筛证据 / Pilot evidence

B 固定为 `c5d9751621f0a4a272c134e2a583de9490da075c`。本机两个进程共用 B 的 release 二进制，启动顺序固定，每侧预热一次，六对交替，每侧每对十次。240 个观测零错误。各组十次的 p95 等于最大值。下表单位为 ms，配对差取第二侧减第一侧。

B is the pinned local main above. Two processes used the same release binary, fixed launch order, one warm-up each and six alternating pairs of ten trials per side. All 240 observations succeeded. Per-group p95 is the maximum at this size. Times are ms. Paired differences subtract side 1 from side 2.

| 路径 / Path | 汇总 p95 / Pooled p95, 1 → 2 | 第 2 侧先跑时配对差中位数 / Median difference, 2 first | 第 2 侧后跑 / 2 last |
|---|---:|---:|---:|
| 千项写入 / Write | 84.421 → 82.216 | +4.032 | −8.108 |
| 重连 / Reconnect | 3.968 → 3.595 | +0.409 | −0.566 |

一次独立实服检查中，首次、相同、改动三次千项回执均转存，版本依次为 1、1、2。首次结束帧 770 B、清单事件 55,075 B、历史响应 64,553 B，均按收到的应用消息计。旧脚本转存时先读历史再测重连。`compare` 接受只含一对写入、整段重连缺失的输入。初筛不足以判定上轮约 6 ms 差距的来源。

A separate live check spilled all three 1,000-item results, with revisions 1, 1 and 2 for first, identical and changed writes. The first end frame, plan event and history reply occupied 770, 55,075 and 64,553 application bytes. The legacy script reads history before timing reconnect on spills. `compare` accepted one write pair with the whole reconnect phase absent. The pilot cannot attribute the prior roughly 6 ms gap.

## 测量契约 / Measurement contract

1. **版本与隔离 / Versions and isolation.** B 与每个候选使用同一锁文件、release 参数、机器与输入，独立工作树、target、服务、配置和新输出目录。原版 A `f43154b5c9` 只在独立对照树量历史差距。记录 SHA、源码差异、二进制哈希、进程、负载及预热结果，暂停本轮其他重负载。卷祖先允许组写入，macOS 自动 IPC 使用 `/tmp` 私有短目录，其余目录留在本轮树。 / Match lockfile, release settings, host and inputs. Separate worktrees, targets, processes, profiles and fresh outputs. Historical A runs only in a dedicated control tree. Record revisions, diffs, binary hashes, processes, load and warm-ups. Pause other work from this run during sampling. Use a private short macOS IPC directory under `/tmp` because the volume ancestors are group-writable. Keep other data inside the new trees.
2. **主测 / Primary.** 千项独跑。每次首次写入新会话，核对会话唯一、输入摘要、运行与调用 ID。沿用接收匹配 `stream.tool_start` 到 `stream.tool_end` 的单调时钟窗口。主重连保留旧脚本转存后的先行回读，计时包括新 WS、连接、`chat.history`、解码、关闭及核验。另起独立批次测无先行回读的首次恢复，并单列先订阅后读历史至真实界面可见。不得把三者混算。 / Isolate 1,000 items. Verify unique fresh sessions, input digest, run and tool IDs. Time matched stream start to end at receipt. Keep the legacy spill pre-read for primary reconnect, including a new WebSocket, connect, history, decoding, close and verification in the timed window. Separately measure first recovery without a pre-read and actual subscribe-before-history restoration to a visible row. Never pool the paths.
3. **核验 / Verification.** 用独立预期核对目标、文本、状态、固定编号、完成位、会话与版本。转存时记录标记，核对可用的完整事件、历史和终态，避免用同一历史自证。保留旧结束帧计数，新增事件、历史、转存文件和实际请求次数，区分应用字节与磁盘、传输字节。新增观测放在窗口外或标作诊断。 / Verify objective, text, status, numbers, completion, session and stamp against independent expectations. Record spills and cross-check available events, history and terminal frames. Keep end-frame counts and separately report events, history, spill files and request counts. Distinguish application, disk and transport bytes. Keep added checks outside timing or label diagnostics.
4. **分层 / Strata.** 同会话无变化与实际变化使用独立、等长的历史前缀。另测绑定数增长、同目录别名、重名、旧 Markdown、长 Unicode、共享路径实际并发、慢订阅和漏事件。千项后分别测 0、1、4、5、100、1,000、全完成和仅目标。混跑只作压力补充。 / Match history prefixes for same-session identical and changed writes. Check binding growth, directory aliases, duplicates, legacy Markdown, long Unicode, concurrent shared writes, slow subscribers and dropped events. After isolated 1,000-item runs, test all eight listed workloads individually. Mixed runs are stress evidence only.
5. **完整性 / Completeness.** 运行前生成期望样本集合，含批次、进程启动顺序、执行顺序、版本侧、配对、输入、阶段与试次。拒绝缺整组、错配、重复、意外输入、错序及预热失败。请求失败和超时保留原位，禁止补抽替换。错误批次报告分母与原因，不用于通过判定。 / Declare the exact batch, launch order, execution order, side, pair, workload, phase and trial grid before running. Reject missing groups, mismatches, duplicates, unexpected inputs, wrong order and failed warm-ups. Preserve failed attempts and timeouts in place. Report denominators and causes. A faulty batch cannot qualify.

复用 [measure.py](../../../qa/session_plan/measure.py)、[run.py](../../../qa/session_plan/run.py) 和 [terminal_latency.py](../../../qa/session_plan/terminal_latency.py)。把校验、统计、诊断复现脚本和测试提交到 `qa/session_plan/`，CI 接入现有 `check.sh`。固定脚本、探针和被测源码的各自版本，核对实际二进制来源。选行探针与服务测量分开，单列批均值和重建成本。 / Extend the linked harness. Commit validation, analysis, diagnostic reproduction and tests under `qa/session_plan/` and reuse the existing CI entry point. Pin harness, probe and source revisions and verify binary provenance. Run selection probes separately, labeling batch means and rebuild costs.

## 预先约定的判定方法 / Proposed decision rule

以下统计细节由本设计提出。先用正式同版 B/B 校准，把数值阈值与分析版本写入证据，再采集任何候选对照。不得从候选结果反推门槛。

These statistical choices are proposed here. Calibrate on matched B/B batches, archive the numeric margins and analysis revision, then measure candidates. Never tune a threshold to candidate results.

- **重复单位 / Replication.** 正式千项 B/B 和 B/C 各两批，每批至少 20 对，每对每侧 30 次。每批分四个新服务组，每组五对，两种进程启动顺序各两组，每种各有一组从 B 先跑、一组从另一侧先跑，组内交替。两侧相同预热、会话数及绑定增长。按启动与执行顺序交叉分层。 / Run two independent batches each for B/B and B/C. Each batch has at least 20 pairs of 30 trials per side. Use four fresh process pairs per 20 pairs, five pairs per process group. For each launch order, start one group with each execution order and alternate within groups. Match warm-up, session counts and binding growth. Stratify by both orders.
- **指标 / Estimator.** 每组用最近秩 p50、p95、p99。主指标为每对 p95 相对差 `(C−B)/B` 的中位数，负值表示变快。四个顺序层等权。各层内成对有放回抽样 10,000 次，固定种子 20261213，报告双侧 95% 百分位区间、毫秒差、胜组、样本、失败和汇总分位数。另按进程组留一复核方向，组内相关会限制区间解释。每对 30 次的 p99 等于最大值，汇总尾部和重复批次另列。 / Use nearest-rank quantiles. The primary statistic is the median paired relative p95 difference, negative for faster, with equally represented order strata. Bootstrap whole pairs within each stratum 10,000 times with seed 20261213. Report two-sided 95% percentile intervals, absolute differences, wins, samples, errors and pooled quantiles. Check direction leaving out each process group. Within-group dependence limits inference. At 30 trials p99 is the maximum. Report pooled tails and replicate batches separately.
- **噪声与通过 / Noise and acceptance.** 每路径、指标的噪声带 `ε` 取匹配 B/B 两批区间端点绝对值的最大值。每批 B/C 主指标区间上界须低于 `−ε`，两种先后手及两种启动顺序各自的中位差均须为负，留一复核不反向。首次真实恢复和界面测量若未改善，明确限定收益，不能宣称用户可见等待已下降。 / Set each metric’s margin to the largest absolute endpoint across matched B/B intervals. In both B/C batches the upper bound must fall below `−ε`, medians must favor C under each launch and execution order, and leave-one-group checks must not reverse direction. Without gains in first recovery and visible timing, limit claims to the measured paths.
- **保护与撤回 / Guardrails and rollback.** 短清单、输入至回显、提交至可见、p99、CPU、峰值内存、分配和 I/O 用同口径 B/B 校准。两批中差值区间下界均超过 `+ε` 视为实质退化。证据相互矛盾、噪声掩盖目标差距或精度不足时追加等量独立批次并全量报告，仍不确定就不保留。每个候选预先指定主攻路径，必须通过该路径且另一条不退化，才能进入组合验证。最终组合必须两条主路径均通过且功能和保护项通过，未达标的生产改动撤回。 / Calibrate short lists, input echo, submit-to-visible, p99, CPU, peak memory, allocations and I/O with matching controls. Lower bounds above `+ε` in both batches indicate material regression. For contradictions, excessive noise or low precision, add a matched replication and report all batches. Revert unresolved changes. Each isolated candidate must clear its declared path and protect the other before combination. Keep production changes only if the final combination passes both primary paths and all functional and resource checks.

正式采样串行执行，按完整批次保存进度。若机器负载、平台或运行时间使指定批次无法完成，报告缺口，保留已采样本，不降低标准。若无候选通过，交付测量改进、回归测试和反证，生产差异归零，目标记为未达。 / Run formal sampling serially and checkpoint complete batches. Preserve samples and disclose incomplete runs due to load, platform or time constraints without relaxing criteria. If all candidates fail, deliver measurement improvements, regression tests and negative evidence with zero production delta and mark the goal unmet.

## 成本归因与改动边界 / Attribution and change boundaries

临时诊断构建按运行、会话、调用及版本关联，记录次数、包含和自耗时、分配次数与字节，分别报告并行工作和阻塞等待。对照探针开关扰动，最终性能必须来自无探针构建。采不到的指标报告缺口，不从总时间相减推断并行成本。

Correlate temporary probes by run, session, call and revision. Record counts, inclusive and exclusive time, allocation counts and bytes. Separate waiting from concurrent work. Compare probe-on and probe-off runs and qualify only uninstrumented builds. Mark unavailable metrics explicitly. Never derive parallel cost by subtracting totals.

| 路径 / Path | 要区分的工作 / Work to isolate |
|---|---|
| [提交 / Commit](../../../src/builtin_tools/scratchpad/commit.rs) · [存储 / Storage](../../../src/memory/scratchpad/manager.rs) | 会话和路径锁等待与持有、读文件、解析、重名与编号、规范化、格式化、备份及原子写、绑定与目录身份、快照转换。 / Session and path lock wait and hold, read, parse, duplicate matching, numbering, normalization, formatting, backup, atomic write, binding, directory identity and snapshot conversion. |
| [发布 / Publish](../../../src/builtin_tools/scratchpad/version.rs) · [终态 / Terminal](../../../src/gateway/execution_engine/event_drain.rs) | `record`、分发复制、序列化、转存、订阅准入与实际投递。 / Recording, copies, serialization, spill, subscription checks and delivery. |
| [历史 / History](../../../src/gateway/handlers/chat.rs) | 分别测 `unread_outcome`、`history_page`、`read_committed`、返回编码、WS 及客户端解码。同版活动夹具和有无清单的匹配会话交叉核验。 / Separate activity, message page, committed plan read, encoding, WebSocket and client decode. Cross-check the activity fixture and matched sessions with and without plans on the same build. |

从同次提交已验证的落盘内容出发。字节相同才可直接复用旧解码结果。实际编辑必须证明生成的 Markdown 重新解码与拟复用快照等价，包括编号与占位符。若只有无变化路径改善，不得外推首次写入。目录查找须先证明随绑定数增长，传输优化须先证明载荷占比。局部提速未改变端到端结果即放弃相应假设。探针实现、具体数据结构和候选顺序留给实施者按证据决定。

Start from verified document content within the commit. Reuse the old decode directly only for identical bytes. For edits, prove equivalence with decoding the generated Markdown, including numbers and placeholders. No-op gains cannot establish first-write gains. Require binding-count scaling for directory changes and measured payload shares for transport changes. Abandon hypotheses that fail end-to-end testing. Probe mechanics, concrete data structures and candidate order remain evidence-driven implementation choices.

## 验收依据 / Verification references

- [views.py](../../../qa/session_plan/views.py) 自动驱动 macOS 原生、浏览器与 tmux，保留截图和终端文本。锁屏时先跑 `web-tui`，原生须解锁后补验。分别记录输入到回显、远程提交到行可见、重连到正确行可见，注明轮询精度。沿用六项场景并增测千项，毫秒级差异低于采样分辨率时不得宣称提速。 / Automate native macOS, browser and tmux through the views fixture. Retain screenshots and terminal captures. Run web and TUI while locked and verify native after unlock. Separate input echo, remote submit and reconnect to a correct visible row. Retain the six-item case and add 1,000 items. Report polling resolution and avoid sub-resolution claims.
- [Panel](../../../interfaces/panel/App.test.tsx) 逐名核对 `Gateway memory uses one activation contract and shows capability group blocking`、`desktop Chat preserves session options and leaves memory policy to Core`、`desktop composer action buttons open selectable menus above the toolbar` 和 `web composer action buttons open selectable menus above the toolbar`。[客户端 / Client](../../../shared/client/src/connection/local_ipc_tests.rs) 核对 `local_panel_voice_abort_uses_exact_wire_lane_and_timeout_retires_socket`。 / Require an individual passing result for each named test.
- 固定范围取 `git diff --name-only f43154b5c9..94c496cbee` 的 76 个路径，按前轮文件和 Rust 测试区间分类，保留空行和注释。另按 B 到最终 C 的全部实际变动区分生产、测试、QA 与 CI、文档。 / Recount the 76 historical paths from that command, retaining comments and blanks and using the prior file and Rust test-span classification. Separately classify all B-to-final-C changes by production, tests, QA and CI, and docs.
- 比较 rpiv-mono `7c669d0837`、pi-tasks `c820715be1`、pi-cc-extensions `9c06da2226`、cordis `62a4329abd`、pi durable `8d91521bf5`、deepseek-harness todo 与 cordis `da0d984253`。按身份与编号、持久化次数、分发与恢复、渲染成本列出源码证据，缺失能力标为不适用。 / Compare these pinned projects on identity and numbering, persistence count, delivery and recovery, and rendering cost. Cite code and mark unsupported features as inapplicable.

## 功能验收与交付 / Functional acceptance and delivery

- Rust Core 独占状态和授权，保留 `aleph/chat/plan` 发现、绑定运行写入、先订阅后读取、提交后完整发布、版本与实例、出队复核、终态与旧协议、清空事件和历史 `null` 及旧终态显式空表。验证撤权、同键再授权、重试、删除再建、迟到回复和重启。 / Preserve Core authority, discovery, bound writes, subscription before history, full post-commit delivery, stamps, dequeue checks, legacy fallback and clear semantics. Verify revocation, reauthorization, retry, recreation, late replies and restart.
- 覆盖 Markdown、笔记、审批、提示、压缩、停机校验、零基索引、重名、首次实质编辑补号、完成与进行中的 `...`、删项不复用、明确清空重置、取消与回滚。禁止减少落盘、弱化权限、提前返回、放宽限流或缩减载荷语义。 / Keep Markdown, notes, approvals, prompts, compaction, stop checks, zero-based indices, duplicate handling, legacy numbering on real edits, active and completed ellipses, high-water numbering, explicit reset, cancellation and rollback. Preserve durability, authorization, timing of success, limits and payload semantics.
- Panel 与 TUI 保持输入框上方单行折叠、最小活动编号、完成数与总数、剩余计数、无活动和仅目标展示、固定编号升序展开、状态图标、滚动、键鼠、窄屏、中英文和草稿。真实同一 Core 同启 Desktop IPC 与 Gateway，分别验证原生、Web、远程 TUI 的 6 → 7 → 0、成员与拒绝、断线、漏终态及输入保留。逐轮读完清单与同版终态，保留帧长、时间和失败率。 / Keep the single collapsed row above input, lowest active number, progress and remaining counts, idle and objective-only states, ordered expansion, glyphs, scrolling, input methods, narrow screens, both languages and drafts. Exercise native IPC and network Web/TUI against one Core. Verify transitions, membership, denial, reconnect, lost terminal frames and input. Drain matching change and terminal frames each round and retain lengths, timing and failures.
- 在 B 和最终 C 逐名核对交接列出的 Panel 四项和客户端语音超时。跑清单 CI、受影响套件、`live`、`views`、删除、恢复、`handoff`、`deny`、`floor` 与活动夹具。B 的活动原始三次均在 `/rename Activity` 失败，另七次诊断中五次首次失败、后读匹配。保留两组分母和所有失败，不重试转绿。若仍失败，单列基线缺陷，禁止宣称完整验收通过。跨范围修复另行确认。 / Verify the four historical Panel cases and client voice timeout by name on B and final C. Run checklist CI, affected suites, all named fixtures and session activity. B failed the original activity assertion three times out of three. In a separate diagnostic, five of seven failed initially and matched later. Preserve both denominators. An unresolved failure prevents a full acceptance claim. Any out-of-scope repair needs separate authorization.
- 分开审阅测量、持久化与分发、最终差异。缺陷先复现，优先改设计或类型，再用自动测试或 lint 固化，CI 拒绝零命中。交付双语报告、参考项目差异表、可复现实验、逐项撤回记录、旧 76 路径与实际改动分类行数、文档校对和未测平台。原始数据、截图、日志和校验文件仅存候选树 `target/investigation/`。只提交本轮分支，不合并、不推送。 / Separate measurement, persistence and delivery, and final reviews. Reproduce defects and prefer design or type fixes backed by tests or lint. CI must reject empty selections. Deliver a bilingual report, reference comparisons, runnable experiments, reverts, fixed 76-path and categorized line counts, documentation corrections and platform gaps. Keep raw evidence local to the candidate. Commit only on this round’s branch without merging or pushing.
