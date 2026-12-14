# 会话清单转存与恢复第三轮实施计划 / Session checklist spill and recovery implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 量出稳定编号和版本各自增加的工作，只保留实际缩短千项写入与重连等待且不损害检索和输入的改动。 / Attribute number and stamp costs and retain only proven improvements to thousand-item writes and recovery with intact search and typing.

**Architecture:** 在同一 Rust Core 的真实提交上建立离线四格回放，用独立探针定位，用无探针服务和真实客户端决定去留。公开检索和现有来源过滤分开验收。 / Replay four offline variants of a real Core commit. Diagnose on an isolated build and decide on plain services and clients. Verify the public search tool and existing source filter separately.

**Tech Stack:** Rust, serde_json, SQLite FTS5, Python 3, websockets, macOS IPC, Swift AX, NSH, Playwright, tmux.

**Spec:** [已批准设计 / Approved design `6b4135cb5a`](../specs/2026-12-14-session-plan-spill-performance-design.md). 执行前通读两份文件。 / Read both documents before execution.

## Global Constraints

- B = `6b6dfe0374db4d478fdb7dace06a5ae22e41a3b5`。历史 A `f43154b5c9` 单列。只在本轮工作树内开发，控制树不改代码，P 只做诊断。 / Keep A separate, B immutable and P diagnostic only. Use only this round's isolated trees.
- 会话 scratchpad 是唯一范围。Core 授权并持有唯一状态。保留编号、零基工具索引、版本、审批、原子提交、备份、同步检索、双表事务、恢复和失败语义。 / Limit production scope to session scratchpads. Preserve Core authority, numbering, approvals, atomic writes, backups, synchronous dual-table search, recovery and failures.
- 不改变公开参数、门限、内容、分块、权限或清单交互。跨范围、重大或不可逆变更先确认。 / Keep public inputs, thresholds, content, chunks, permissions and interaction intact. Obtain approval before broader, major or irreversible work.
- 只有离线诊断允许删字段。服务始终同时启用私有 Desktop IPC 与独立 Gateway。各树独立 target、TMPDIR、配置、端口、数据库和用户目录。 / Field omission is offline only. Enable both transports on one Core. Isolate all runtime and build state per tree.
- 中文沟通，英文代码注释，双语文档。若选 DeepSeek 只用 Flash。主会话实施，独立只读审阅，不并行采样和构建。不得停止其他人的进程。 / Use Chinese replies, English code comments and bilingual docs. DeepSeek Flash only if used. Main session implements. Independent reviewers read only. Do not overlap sampling with builds or stop unrelated processes.
- 每次只提交列明文件。失败原位保留，原始数据仅放候选树受保护忽略目录。禁止合并、推送或清理其他树。 / Commit only named paths. Preserve failures and raw data privately in the candidate tree. No merge, push or cleanup of other trees.

## Review Focus

1. 两个完整调用 ID 的末八字符相同，文件与索引身份须分别验证。 / Distinguish file and source keys on suffix collisions (T4).
2. 多字节正文替换恰好跨配额边界，不能只比较 ASCII 字节。 / Pin Unicode replacement near quota (T4).
3. 转存后无终态清单，旧事件晚到不能恢复已清空状态。 / Missing terminal plan and delayed old event must not resurrect a clear (T2, T10).
4. 预热泄漏或两侧同时缺整组，不能获得有效判定。 / Reject warmup leakage and symmetric group loss (T1).
5. 首屏采样就命中或仍有旧草稿，不能把错行或轮询误差算成提速。 / Reject stale drafts and first-poll artifacts (T6).

---

## 执行约定与文件 / Execution and files

以下命令在 `codex/session-plan-spill-performance` 根目录分段运行。`Q` 代表 [qa/session_plan](../../../qa/session_plan/)，下文 `$Q/` 始终相对此处。新接口和命令在对应任务完成后可用。Python 测试使用 `unittest`。每项先运行具名反例，确认失败原因符合预期，再实现并重跑。 / Run sections separately in the candidate root. `$Q` always denotes the linked directory. Proposed interfaces become available in their owning tasks. Use unittest. Establish the specified red result before implementing each change.

```bash
set -euo pipefail
umask 077
C=$PWD
B=$(cd ../session-plan-spill-control && pwd)
P=$(cd ../session-plan-spill-probe && pwd)
Q=$C/qa/session_plan
BASE=6b6dfe0374db4d478fdb7dace06a5ae22e41a3b5
export CARGO_TARGET_DIR=$C/target TMPDIR=$C/target/tmp PYTHONDONTWRITEBYTECODE=1
mkdir -p "$TMPDIR"
O=$(mktemp -d "$C/.superpowers/round3/run.XXXXXXXX")
test "$(git -C "$B" rev-parse HEAD)" = "$BASE"
test "$(git -C "$P" rev-parse HEAD)" = "$BASE"
git check-ignore "$O/intent.json"
(cd "$C/.superpowers/round3" && shasum -a 256 -c discovery.sha256)
```

每个执行段复用本轮 `O`，新实验建新子目录。记录三树状态、启动与当前 main、主机和锁文件、磁盘预算、内存压力、负载、工具链和实际链接 SQLite。检查目标目录是否仍在，丢失则冻结失败、从同一提交重建并重新核验身份。不得将构建目录作为唯一证据。 / Keep one run root and exclusive subdirectories. Record tree and main identities, host, locks, capacity, pressure, load, tools and linked SQLite. Preserve build loss, rebuild and reverify if needed. Keep evidence outside targets.

| 任务 / Task | 文件责任 / Ownership |
|---|---|
| T1–T2 | `provenance.py`, `paired.py`, `experiment.py`, `run.py`, `payload.py`, `test_measure.py` 负责身份、预期和采集。 / Identity, oracles and collection. |
| T3–T5 | `probe.patch`, `diagnose.py`, `stages.py` 和新增 `factorial.py`, `test_factorial.py` 负责离线归因。新增 `search_live.py`, `test_search_live.py` 和两个 Rust 测试模块负责检索。 / Offline attribution and live retrieval. |
| T6–T8 | `terminal_latency.py`, `views.py`, `panel.cjs` 负责可见性。新增 `audit.py`, `test_audit.py` 汇总保护和判定。`check.sh` 运行固定门禁。 / Visibility, independent recomputation and gates. |
| T9–T11 | 实测后选择一个生产位置。`docs/superpowers/runs/2026-12-14-session-plan-spill-performance.md` 记录决策、复现和最终交付。 / Evidence selects one production site at a time. The run report records decisions and reproduction. |

### T1. 封存实验身份 / Seal experiment identity

**Files:** `$Q/{provenance,paired,experiment,test_measure}.py`.

**Interfaces:** 保留 / Keep `source(root)`, `verify_build(root)`, `grid(manifest)`, `validate(rows, manifest)`. 新增 / Add `experiment.expected_cells(full: bool, scenario: str | None) -> list[dict]`, `paired.validate_batches(expected: list[dict], actual: list[dict]) -> None`.

- [ ] 在 `PairedMeasurements` 中用现有 `grid` 生成完整两批，再分别注入两侧缺组、重复、错序、缺预热、预热复用正式会话、同 PID、变更哈希、零阶段和超时。 / Mutate one valid grid per case. Include missing entire scenarios and invalid warmups.

```python
def test_symmetric_missing_group(self):
    expected = [dict(batch=b, group=g) for b in range(2) for g in range(4)]
    with self.assertRaises(ValueError):
        validate_batches(expected, [x for x in expected if x['group'] != 2])
```

- [ ] `python3 -B -m unittest discover -s "$Q" -p test_measure.py -v`，先看到新校验缺失或漏拒。 / Confirm missing validation or a false pass.
- [ ] 在 `test_measure.py` 加 `test_warmup_session_must_not_reappear`，将一条预热记录的会话键复制给首个正式 trial，断言 `with self.assertRaises(ValueError): check_turns(history, 'first_read')`。 / Reject reuse of a warmup session in the first timed trial.
- [ ] 使用完整网格验证 `validate_batches`，先比较有序键行，再验证每批内的进程和预热记录。 / Compare ordered keys independently of per-batch process and warmup checks.
- [ ] 采样前写完整意图和输入摘要，按独立预期校验次序、数量、启动记录、预热和进程生存期。核对 PID 对应可执行文件及前后哈希。将新增实际导入的 QA 文件、脚本依赖和参数纳入 `scripts` 和 seal。保留原有 `distinct` 和 `require_control`。 / Seal inputs, imported drivers and parameters before sampling. Validate complete order, warmups and live process identity. Preserve existing control and candidate checks.
- [ ] 重跑上述命令，逐名确认通过。执行 `python3 -B "$Q/provenance.py" "$B"`，核对 B 的 `target/plan-build.json`、两份 release 二进制和干净状态。此脚本接收根目录位置参数。 / Verify named passes and B's release manifest, binaries and clean source.
- [ ] 仅提交上述四文件 / Commit these paths as `test(session-plan): reject incomplete experiments and stale identities`.

### T2. 真实输入、恢复与独立预期 / Real inputs and recovery oracles

**Files:** `$Q/{run,payload,test_measure,test_live}.py`, `$Q/live.py`. **Interfaces:** 保留 / Keep `turn(url, script, actions, marker, frames, key=None, *, meta=None)` and `write_samples(fixture, trials, *, only=None, restore=False, workload='first', recovery='legacy', offset=0)`. 在 `run.py` 新增 / Add `check_restore(expected: dict | None, revision: str, instance: str, history: dict, prior_calls: int, expected_calls: int) -> None`.

- [ ] 使用 `snapshots()['1000']` 独立构造预期，分别伪造两次相同错历史、异实例、错号、预读、缺字段被当作清空。 / Corrupt history independently of the expected plan. Test missing versus cleared terminal state and stale replay.

```python
def test_first_read_rejects_preload(self):
    p = snapshots()['1000']
    h = dict(plan=p, plan_stamp=dict(instance_id='i', revision='1'))
    with self.assertRaisesRegex(ValueError, 'pre-read'):
        check_restore(p, '1', 'i', h, 1, 0)
```

- [ ] 在 `test_live.py` 为 `test_clear_then_missing_then_stale` 先注入已观测的清空版本 3，接收不含快照的终态，再投递同实例旧版本 2。用 `self.assertIsNone(restored['plan'])` 和 `self.assertEqual(restored['plan_stamp']['revision'], '3')` 校验。另以有计划的版本 2 验证缺字段本身不清空。 / Pair a clear plus delayed event with a live-plan control. Assert both content and revision.
- [ ] `python3 -B -m unittest discover -s "$Q" -p 'test_*.py' -v`，确认上述反例先红。 / Confirm each new oracle fails first.
- [ ] 使用连接上真实收到的 `stream.tool_start` 到匹配 `stream.tool_end` 的原始帧时间作为旧写入指标，单列解码与验证。记录 `chat.plan.changed`、完整同版终态或转存后允许缺失的字段，核对事件、回执和历史的三种字节数。 / Preserve raw-frame receipt timing. Separate decoding and the three wire sizes. Account for legitimate omission after spill.
- [ ] 在实际发出 `chat.history` 的边界计数，按会话区分零预读和转存后一次预读，用探针服务器计数交叉核对。以独立控制会话建立实例身份。保留原总计时，分记连接、收帧、解码、校验和关闭。终态缺字段保持原状态，明确清空后拒绝旧事件。 / Count actual sends, cross-check probe counts and derive identity from a separate control session. Preserve old totals and split client phases. Reject resurrection after clear.
- [ ] 保留原始首次、重复与 `changed` 的目标变更。追加独立等长历史前缀组，三会话分别用无计划普通回合、同计划、旧目标计划预置，核对前置消息数、字节、绑定和操作语义。前缀无法配平时停止该对照并记录差异。`payload.py` 的首项状态变化单列。 / Retain original scenarios. Add matched independent prefixes. Keep the payload fixture's status change distinct from the timed objective change.
- [ ] 用完整事件、同版终态、原始文件、清单、编号和版本核对 `4` 和 `1000`。相同内容无新清单事件、版本不变，真实变化递增一次。转存文件必须在独立根内。 / Require matching artifacts, no duplicate publication and one increment on change. Rerun the unit command and both live payloads.

```bash
for n in 4 1000; do
  python3 -B "$Q/payload.py" "$B/target/release/aleph-server" "$O/payload-$n" --case "$n"
done
```

- [ ] 提交 T2 文件 / Commit `test(session-plan): distinguish first reads and validate independent receipts`.

### T3. 独立探针与真实回执 / Probe isolation and raw receipts

**Files:** `$Q/{probe.patch,diagnose.py,stages.py,test_measure.py}`. 只在 P 形成 `src/plan_probe.rs` 及探针差异。 / Materialize Rust probes only in P. **Interfaces:** `stages.decode_spans(lines, meta) -> list[dict]`, `exclusive_ns(parent, children) -> int`, 新增 / add `stages.link_spans(rows: list[dict], requests: list[dict]) -> list[dict]`.

- [ ] 添加 `test_span_overlap_and_ambiguous_request`。嵌套相交的子区间只扣一次，两个同时间请求没有身份不能强配。 / Assert union timing and ambiguity.

```python
self.assertEqual(exclusive_ns((0, 20), [(2, 9), (5, 12)]), 10)
self.assertEqual(link_spans([dict(start=3, end=7)],
    [dict(request=k, start=0, end=10) for k in ('a', 'b')])[0]['unlinked'], 'ambiguous')
```

- [ ] 重跑 T1 单测，确认关联反例失败。干净 P 上执行 `git -C "$P" apply --check "$Q/probe.patch"` 再 `git -C "$P" apply "$Q/probe.patch"`。 / Confirm red and apply the existing patch only to clean P.
- [ ] 在 P 扩展 `src/builtin_tools/scratchpad{.rs,/commit.rs,/version.rs}`, `src/builtin_tools/scratchpad_registry.rs`, `src/memory/scratchpad/manager{.rs,/numbering.rs}`。在预算前捕获完整 `ScratchpadOutput`、Value、原始回执，以及对应事件、历史和终态。仅允许隔离夹具，按进程新建文件，严禁从 marker 或逐行正文反推原 JSON。 / Capture pre-budget shapes and corresponding frames from isolated fixtures. Never reconstruct JSON from the marker or line text.
- [ ] 按设计阶段表在 P 的 `src/tool_output/{ingress,render}.rs`、`src/tools/{result_processing,result_store}.rs`、`src/context/retrieval/content_index.rs`、`src/gateway/{handlers/chat,execution_engine/event_drain,event_bus,server/connection/event_admission}.rs` 标记边界。将每次请求、调用、会话、实例、版本及进程关联到阶段。异步跨线程只记可证实的归属。 / Instrument every specified stage. Count preparation, both capacity queries, deletes, per-table executions and commit separately. Distinguish lock waits, CPU, bytes, calls, allocations, previews and queues.
- [ ] 分开计量 `read_committed`、活动/已读读取、消息分页、历史投影、完整与清单独立编码。将结果与同版 `qa/chat_session_activity.py --bench` 的 10、100、1000 条消息控制运行并列。历史样本不混入正式对照。 / Separate history stages and run same-build activity controls independently of formal plan samples.
- [ ] `diagnose.py` 每次启动独占新文件，原始记录标明时钟、进程、跨度、父跨度、形状和计量单位。保留 `outside`、`ambiguous`。比较同负载 plain/probe，禁止从正式结果扣除估计开销。 / Allocate a fresh file per launch. Keep unmatched spans. Compare perturbation without correcting production timings by subtraction.
- [ ] 复跑 T1，执行以下命令，要求四段 B/P/P/B 的实际 PID、文件、阶段与工作量齐全。 / Require complete B/P/P/B samples, unique logs and payload parity.

```bash
(cd "$P" && CARGO_TARGET_DIR="$P/target" TMPDIR="$P/target/tmp" cargo build --locked --release -p alephcore --bin aleph-server)
python3 -B "$Q/diagnose.py" --base "$B/target/release/aleph-server" --probe "$P/target/release/aleph-server" --out "$O/diag" --count 20
```

- [ ] 仅将 P 的探针源差异连同新增文件用 `git diff --cached --binary "$BASE" -- src` 导出到 `$Q/probe.patch`（先逐路径暂存）。在 B 用 `git apply --check` 只读验证。提交候选树 T3 文件 / Stage only named probe sources in P, export the patch including new files, check applicability against B and commit `test(session-plan): attribute typed output and index spans` in C.

### T4. 检索身份与故障 / Search identity and failures

**Files:** `src/tools/result_store.rs` 和 `src/context/retrieval/content_index.rs` 的 `mod tests`，新增 / new `$Q/{search_live,test_search_live}.py`, 修改 / modify `$Q/run.py`. **Interfaces:** `ToolResultStore::search_source(&self, source: &str, query: &str, limit: usize) -> Option<Vec<SearchHit>>`, `ContentIndex::index_text(&self, session_id: &str, source: &str, title_hint: &str, text: &str) -> Result<IndexOutcome, IndexError>`, `search_live.first_hit(fixture: tuple, case: dict) -> dict`.

- [ ] 在 Rust 测试内先锁定文件、实际索引键和跨会话边界。对已正确的行为保留绿测，用错误来源或陈旧正文反例验证断言可失败。 / Pin current behavior. Fail the oracle with a wrong-source fixture before trusting the positive case.

```rust
#[test]
fn spill_suffix_collision_keeps_distinct_file_identity() {
    let (a, b) = ("left12345678", "right12345678");
    assert_eq!(source_label("scratchpad", a), source_label("scratchpad", b));
    assert_ne!(blob_file_name(a, "scratchpad"), blob_file_name(b, "scratchpad"));
}
```

- [ ] 新增 `spill_source_scope_before_rank` 和 `spill_unicode_quota_and_atomic_replace`。在有竞争来源、同尾号、两个会话和父子 epoch 下断言 `hits.iter().all(|h| h.source == expected)` 且非空。用不同词区分新旧块。重复及空替换后核对两表计数和真实命中。用 `length(body)` 与 `length(CAST(body AS BLOB))` 核实配额差异。 / Exercise filtering before ranking, replacement, inherited scope, empty replacement, cleanup and multibyte limits. Characterize pre-existing inconsistencies separately.
- [ ] 在临时库分别模拟打不开、拒写、任一表执行失败和提交失败。断言 `result.is_err()`，核对旧正文、另一会话和两表事务回滚。禁索引与文件写失败时验证可见提示、回退和恢复。 / Inject isolated open, write, table and commit failures. Verify actual rollback and recovery. Do not time fault cases as wins.
- [ ] `cargo test --locked -p alephcore --lib spill_`，逐名核对新增三项，并复跑 `result_store::`、`content_index::`、`ctx_search::`。 / Require named nonzero passes on all relevant suites.
- [ ] 先为 `test_hit_must_follow_receipt_before_completion` 写伪帧试验，断言 `receipt_ns <= dispatch_ns < complete_ns`、`attempts == 1`、`source == expected`。伪造早查、错会话、错来源、首次空结果后成功和超时。执行 `python3 -B -m unittest discover -s "$Q" -p test_search_live.py -v`，新反例先红。 / Reject premature, wrong-scope and retried hits.
- [ ] 在 `run.gateway` 增加可选 `tool_turn` 回调，默认行为不变。使用真实同一授权运行，第二次 provider 请求在有界屏障等待匹配的 `stream.tool_end`，随即返回一次 `ctx_search` 工具调用。客户端持续收帧，记录提交、回执、释放、工具开始、结束、正确命中及回合结束。屏障超时或不提供工具则失败，禁止退到无会话的 `tools.invoke`。 / Use a bounded receipt barrier in the fixture provider. Issue one real search as the next tool in the same authorized run. Separate scheduling and transport from tool execution. Drain the terminal. Never fall back to unscoped invocation.
- [ ] `python3 -B "$Q/search_live.py" --server "$B/target/release/aleph-server" --out "$O/search-b"`。用可区分的首、中、末标记和干扰内容，覆盖设计检索矩阵。核对标题、编号、状态、目标、来源、块号、排名、正文、截断、重复及完整原文。复跑单测。 / Require correct live hits and recovery across the full search matrix. Keep unsupported short-query behavior visible.
- [ ] 提交 T4 范围 / Commit `test(session-plan): verify synchronous scoped search and replacement`.

### T5. 四格离线回放与归因 / Offline factorial replay

**Files:** 新增 / create `$Q/{factorial,test_factorial}.py`, 修改 / modify `$Q/probe.patch`，仅 P 增加 / P only `src/plan_probe/replay.rs`. **Interfaces:** `factorial.variants(receipt: dict) -> dict[str, dict]`, `factorial.effects(values: dict[str, int]) -> dict[str, int]`, P 内 / in P `fn replay_session_plan()` 作为 `#[ignore]` 的 crate 内测试 / as an ignored in-crate test.

- [ ] 写 `test_only_number_and_stamp_change`、`test_quartet_interaction`、`test_order_and_state_balance`。拒绝改标题、漏编号、缺格、错初始库和前序不平衡。 / Reject changed titles, partial numbers, lost cells, different database state and unbalanced carryover.

```python
self.assertEqual(effects(dict(D00=10, D10=14, D01=11, D11=18)),
    dict(number_without=4, number_with=7, stamp_without=1,
         stamp_with=4, joint=8, interaction=3))
self.assertEqual(variants(receipt)['D11'], receipt)
```

- [ ] `python3 -B -m unittest discover -s "$Q" -p test_factorial.py -v`，确认失败，再实现仅删除指定路径的深副本，保存逐字段差异、摘要和长度。 / Confirm red. Derive isolated copies by permitted path and hash every surface.
- [ ] P 内复用实际 `clean_for_ingress_of`、`apply_result_budget`、`line_preserving`、`persist`、`index_output`、`index_text` 和协议编码。通过 `PLAN_REPLAY_INPUT` 与 `PLAN_REPLAY_OUT` 传入单次清单和输出目录。D11 逐字节验证，按原生类型可表达性分开真实与合成编码。失效事件不分发，缺字段的终态不补造。 / Reuse real Rust paths via crate tests. Check D11 against captured bytes. Keep invalid event shapes synthetic and never publish them.
- [ ] `factorial.py` 从已关闭且核验过的数据库副本开始每格，空库、预填、首次打开和预热独立。每层使用 `1243 / 2314 / 3421 / 4132` 各五次，每组先求六个效应，再按顺序分层整组重采样。 / Restore each cell before timing. Separate initialization, empty, populated and warm states. Resample intact matched quartets within order.
- [ ] 对字节、字段、行、路径、有效正文、位数、20 行边界及实测预算阈值逐项构造受控对照，另跑强制与自动分支。记录实际路由、词项、分块标题、SQL 次数和磁盘变化。用同链接 SQLite 的 FTS5 tokenizer API 单测 `porter unicode61`、`trigram`，词项与隔离索引 `fts5vocab` 对照。 / Validate each design contrast, including 9/10, 99/100 and 999/1000. Separate tokenizer replay from actual table execution. Mark non-isolatable effects jointly.
- [ ] 重跑单测。P 内 `cargo test --locked --release -p alephcore --lib --no-run --message-format=json`，取 `compiler-artifact` 指向的真实测试程序，记录哈希。新增入口 / Rerun tests. Resolve and hash the release test executable from Cargo JSON. Use the new driver below to invoke that executable directly with `replay_session_plan --ignored --test-threads=1`, requiring exactly one pass per replay launch.

```bash
(cd "$P" && CARGO_TARGET_DIR="$P/target" TMPDIR="$P/target/tmp" cargo test --locked --release -p alephcore --lib --no-run --message-format=json) > "$O/replay-build.jsonl"
python3 -B "$Q/factorial.py" --build "$O/replay-build.jsonl" --capture "$O/diag" --out "$O/factorial"
```

- [ ] 逐请求比较贯通与分段耗时。残差、扰动、CPU、内存、I/O、分配及失败分母齐全。按 T3 步骤重新导出并核验最终补丁，探针代码变化后重采受影响部分。 / Check residuals, perturbation, resources and failures. Regenerate the final patch and rerun affected captures.
- [ ] 提交 / Commit `test(session-plan): isolate paired number and stamp costs`。请独立审阅者检查 T1–T5 的因果有效性与索引语义，修复并复验后才能冻结。 / Require independent measurement and persistence reviews before freezing.

### T6. 正确行可见与输入 / Visible rows and typing

**Files:** `$Q/{terminal_latency.py,views.py,panel.cjs,test_measure.py,run.py}`. **Interfaces:** 保留 / keep `interaction(fixture, binary, case, trial, out, pool)`，新增 / add `terminal_latency.bounds(start_ns: int, last_miss_start_ns: int | None, first_hit_end_ns: int) -> tuple[int, int]`.

- [ ] `test_visible_interval_includes_capture` 与 `test_wrong_draft_or_stale_row` 覆盖首帧、过期行、错草稿及轮询误差。 / Cover first hit, stale row, wrong draft and uncertain polling.

```python
self.assertEqual(bounds(10, None, 25), (0, 15))
self.assertEqual(bounds(10, 18, 32), (8, 22))
self.assertFalse(visible('1/6 ◐ #2 Check 2 5 more', 3, 'Check 3'))
self.assertFalse(matches_update('2/6 ◐ #3 Check 3 5 more\ndraft-6-10', 6, 'draft-6-1'))
```

- [ ] 用 T1 命令确认新测试先失败。`terminal_latency.matches_update(screen: str, case: int, draft: str) -> bool` 识别实际进度、目标行与完整草稿边界，拒绝 `draft-6-1` 被 `draft-6-10` 前缀误判。将每次采样开始和结束、窗口及草稿身份写入日志。更新目标须同时命中正确会话、编号、正文、进度与草稿。独立存储每批每组的截屏。 / Confirm red. Capture poll intervals and identity. Validate progress, text, draft and session together. Keep non-overwriting evidence.
- [ ] 区分 `launch_to_row`、`input_echo`、`submit_to_row`、`reconnect_to_row` 和进程内重连。保留 6/1000 项、另一连接更新 #2 → #3、同会话重启的现有计时。原生 AX 与 Web 观测相同状态，另做空历史首写。 / Keep existing remote-update and restart timers. Separate in-process recovery and fresh writes. Instrument corresponding native and Web observations.
- [ ] 重跑测试。`python3 -B "$Q/experiment.py" --mode smoke --base "$B" --candidate "$B" --scenario 6-terminal-ui --out "$O/ui-smoke"`。检查真实草稿、正确行、采样区间与完整终态，冒烟不判收益。 / Verify real terminal evidence. Smoke runs never establish gains.
- [ ] 提交 / Commit `test(session-plan): bound visible waits and verify drafts`.

### T7. 校准与判定程序 / Calibration and decision logic

**Files:** `$Q/{experiment,paired,provenance,test_measure}.py`, `$Q/check.sh`, 新增 / new `$Q/{audit,test_audit}.py`，新增计数补丁 / new counter patch `$Q/allocation.patch`. **Interfaces:** `audit.decide(result: dict, decisions: dict, resources: dict, evidence: dict) -> dict`, `audit.recompute(root: Path) -> dict`, `experiment.scenarios()` 仍产生 / still yields `(case, workload, recovery, trials)`.

- [ ] 在 `test_audit.py` 写 `test_legacy_only_fails`、`test_search_veto`、`test_unresolved_poll_interval`、`test_resource_unit_change`、`test_missing_allocation_group`。用完整通过的合成记录分别突变一项。 / Mutate one valid fixture at a time. Assert that any lost gate prevents retention.

```python
self.assertTrue(result['primary_pass'])
decisions['1000-first-first_read']['reconnect_history.p95']['gain'] = False
self.assertFalse(decide(result, decisions, resources, evidence)['retain'])
self.assertEqual(quantile(list(range(1, 31)), .99), 30)
```

- [ ] `python3 -S -B -m unittest discover -s "$Q" -p 'test_*.py' -v`，确认新反例先红。 / Verify that missing guards cannot silently pass.
- [ ] 将 T4 首查与提交到命中按首写、重复、变化 × 首中末分为九个独立场景。固定目标词、初始库与新来源，核验实际来源。将匹配历史前缀和完整 TUI 样本纳入场景全集。每个场景冻结独立 phases、输入摘要、预热、trial 和资源单位。 / Add nine independently calibrated live search scenarios, matched-prefix cases and full TUI coverage. Freeze exact phase sets per scenario.
- [ ] 将每批首查计时明确为自收到对应写入回执、立即释放屏障至收到正确首查结果。提交至命中从发起该次写入开始。另存工具起止，不得代替用户等待。 / Measure `first_query` from receipt-triggered dispatch through the correct result, `submit_to_hit` from initiating the write. Keep tool-only spans separate.
- [ ] 扩展 `experiment.sample` 和 `batch`，检索样本输出 `first_query`、`submit_to_hit`，TUI 记录上下界。保留旧指标，保守可见性比较采用 B 下界、C 上界。零下界不能算相对收益，返回精度不足。检查所有 `check_turns` 适用场景。 / Route samples by workload. Preserve old metrics and reject unresolvable UI gains.
- [ ] 按设计复算 `paired.estimate`、`freeze`、`compare`、`peak_estimate`。最近秩 p50/p95/p99，每对主量 `(C−B)/B`，启动和执行交叉四层内有放回抽样 10,000 次，种子 `20261213`，区间取排序下标 249、9749。每批四组峰值按启动顺序枚举，磁盘及可为零的资源固定绝对差。 / Recompute all estimates and margins using the approved formulas. Report pooled tails, absolute differences, ratios, wins, order medians, leave-one-group-out and process dependence.
- [ ] 在 `provenance.py` 增加 `--allocation-source ROOT --allocation-tree EMPTY_ROOT --patch FILE`，检查目标为本轮新建空目录，保留原有位置参数入口。以指定干净 ROOT 的 HEAD 创建不重名的本轮分离工作树，应用从 `probe.patch` 单独导出的 `qa/session_plan/allocation.patch`（仅计数器、读取及按进程写出，无阶段日志）。将基准 SHA、计数补丁哈希、实际源码差异、构建参数和产物哈希写入独立身份记录。计数验证只允许与补丁逐字一致的差异，普通 `verify_build` 仍要求干净。 / Create detached allocation twins. Validate only the exact counter patch against the pinned source and record both hashes. Keep ordinary clean-build checks strict.
- [ ] 在独立补丁中抽出仅含分配计数的构建模式，复用原 `GlobalAlloc` 计数逻辑。由 `provenance.py` 在本轮新建的两个诊断树分别从 B 与候选提交应用同一计数补丁，隔离目标并核对源码和补丁摘要。按每对等工作量窗口读进程累计差值。 / Separate allocation-only builds from formal binaries. Use two new isolated diagnostic trees with identical counter patches and matched process windows. Never claim per-request precision.
- [ ] 为 `control` 和 `candidate` 的原始批次各写一份 `batches.sha256`，覆盖预热、身份、完整观测、资源和摘要。最后写清单并排除清单自身，保留已有对照 `seal.json` 及其校验顺序。 / Seal both original control and candidate batches, separately from existing margin seals.
- [ ] 在 `experiment.py` 实现 `--replicate ORIGINAL_DIR`，只接受包含已封存批次 0 和 1 的同一实验目录，复核相同身份后在新输出目录按原组数和每对样本数运行第 3 批（编号 2）。单独输出复核结果，原两批校准和判定不变。用 `test_replication_preserves_original_batches` 验证 `self.assertEqual(before, fingerprints(original))`。 / Add a third-batch replication mode referencing sealed originals. Never rewrite evidence or replace the original decision.
- [ ] `experiment.py` 新增 `--allocation-only`，只接受计数构建身份，B/B 同构建，B/C 不同提交和哈希。与普通比较共享样本及校准规则，分开目录。`audit.py --control DIR --trial DIR --alloc-control DIR --alloc-trial DIR --evidence DIR --out DIR` 重读原始行、资源、峰值和封印，拒绝重复、缺失、异常或篡改。 / Recompute both independent channels. Fail closed on gaps and inconsistent identity.
- [ ] `decide` 要求 `primary_pass`、`qualified_timing`、零 `failed/indicative/regressions`、两条 legacy 主项和真实首读通过、千项两项可见收益、全部保护和功能证据齐全。两批上界均 `< −ε`、顺序中位数均负且留一组不反向才算收益。两批下界均 `> +ε` 否决。单侧候选进入组合仅要求声明主项通过、其他无实质退化和功能完整，不得等同最终保留。 / Encode separate progression and final retention decisions with per-metric B/B margins. Never infer acceptance from exit status.
- [ ] 将新具名反例加入 `check.sh`，保留全部旧具名检查。重跑单测和 `bash "$Q/check.sh"`，零命中、资源缺失、错序和篡改均必须可被负测捕获。 / Run all old and new gates, including negative fixtures.
- [ ] 提交 / Commit `test(session-plan): require first restore, search, resources and visible gains`。独立审阅计量与投递边界，修复后冻结驱动。 / Review instrumentation and delivery boundaries independently. Freeze after fixes.

### T8. 正式空对照 / Formal null controls

**Files:** 只写 `$O` 证据及双语运行报告。 / Write only private evidence and the bilingual report. **Interfaces:** T7 驱动与已审阅的样本全集 / frozen driver and grid.

- [ ] 记录新环境和冻结身份。每种比较每场景至少两批，每批四个新服务组，每组五对，每对每侧 30 次。确认没有本轮并行重负载。 / Record environment and verify the full two-batch, 4 × 5 × 30 per-side grid with independent warmups.
- [ ] 分段执行，每段先检查原始记录和 `failure.json`。首读场景也要 `--full-guards`。 / Run separately and inspect each result before continuing. Use full trial counts even for isolated first read.

```bash
python3 -B "$Q/experiment.py" --mode control --base "$B" --candidate "$B" --scenario 1000-first-legacy --out "$O/bb-primary"
python3 -B "$Q/experiment.py" --mode control --base "$B" --candidate "$B" --scenario 1000-first-first_read --full-guards --out "$O/bb-first"
python3 -B "$Q/experiment.py" --mode control --base "$B" --candidate "$B" --full-guards --out "$O/bb-full"
```

- [ ] 计数补丁独立生成并在干净 B 用 `git apply --check` 核对。运行 T7 计数构建入口，`AB` 是 B 的计数树，`AC` 是当前候选的计数树。以下命令在 T8 取 `SOURCE=$B`，T9 候选提交后取 `SOURCE=$C`，每次保存返回的绝对路径和构建清单。 / Check the standalone patch. Build one counter twin per source revision, using B in T8 and C in T9. Save the resulting paths as AB and AC respectively.

```bash
TWIN=$(mktemp -d "$C/../session-plan-spill-count.XXXXXXXX")
python3 -B "$Q/provenance.py" --allocation-source "$SOURCE" --allocation-tree "$TWIN" --patch "$Q/allocation.patch"
```

- [ ] 计数模式单独以 `--mode control --allocation-only --base "$AB" --candidate "$AB" --full-guards --out "$O/bb-alloc"` 运行，`AB` 为 T7 的 B 计数树。每条路径每项 ε 为匹配两批区间端点最大绝对值，检查四层各五对。B/B 不要求 `primary_pass`。 / Calibrate allocation counters separately. Verify five pairs per stratum. Control runs require valid seals rather than candidate gains.
- [ ] 审核时钟、负载、误差和因果残差。按诊断给出的可消除增量排序。脚本、输入、配置、硬件或方法变化时创建新目录重校准。将判定前证据与决策写入运行报告，提交 / Record calibration and falsifiers before registering candidates. Commit `docs(session-plan): record baseline and paired attribution`.

### T9. 单一候选与正式对照 / Single candidates and comparisons

**Files:** 报告与证据确定的单个热点及其直接回归测试。 / Report and one measured hotspot with direct regression tests. **Interfaces:** 保持现有函数签名、调用方和协议。 / Preserve current signatures, callers and wire contracts.

- [ ] 在首个生产修改前记录主攻 `write_receipt`、`reconnect_history` 或 `both`，路径、输入、预期消除的调用、假设及反证。若没有可消除的成本，记录无候选，跳到 T10 的 B 与最终未优化版本验收，禁止伪造 B/C。 / Preregister each hypothesis. If none is testable, retain only evidence and verify B and the final unchanged production state.
- [ ] 只选择有直接证据的一项。`src/tool_output/render.rs` 与 `src/tools/result_processing.rs` 仅考虑复用已经验证等价的表示。`src/context/retrieval/content_index.rs` 只在清单范围可隔离时消除重复分块工作。`src/gateway/handlers/chat.rs` 只复用同请求完整快照。其他结论重新说明证据，超范围先确认。 / Choose one measured site. Avoid general index changes and long-lived caches. Reassess when evidence points elsewhere.
- [ ] 选中后在同模块测试中先锁定 `assert_eq!(actual, expected)`，按路径比较完整渲染字节与围栏、两表块和命中、或完整历史含版本。加入损坏与失败反例。优化前用诊断证明具体重复工作，再用最小实现消除并复验。 / Pin exact bytes or structured results, faults and failed cases. Prove redundant work before removal. Preserve precommit decode and paired stale-terminal checks.
- [ ] 运行受影响的 T10 套件和 `git diff --check`。独立提交该项并保存差异，核实干净再 `python3 -B "$Q/provenance.py" "$C"`。 / Test and commit exactly one candidate. Preserve the diff and build only clean source.
- [ ] `R=$(mktemp -d "$O/candidate.XXXXXXXX")`。将 `PRIMARY` 设为登记值。先逐一评估两种恢复，再跑完整组。 / Set `PRIMARY` to the preregistered path. Run separately.

```bash
python3 -B "$Q/experiment.py" --mode candidate --primary "$PRIMARY" --base "$B" --candidate "$C" --control "$O/bb-primary" --scenario 1000-first-legacy --out "$R/primary"
python3 -B "$Q/experiment.py" --mode candidate --primary "$PRIMARY" --base "$B" --candidate "$C" --control "$O/bb-first" --scenario 1000-first-first_read --full-guards --out "$R/first"
python3 -B "$Q/experiment.py" --mode candidate --primary "$PRIMARY" --base "$B" --candidate "$C" --control "$O/bb-full" --full-guards --out "$R/full"
```

- [ ] 运行 T8 计数构建命令，`SOURCE=$C`、`AC=$TWIN`（赋值在新树创建后）。用 T7 的候选计数树 `AC` 运行 `--mode candidate --allocation-only --base "$AB" --candidate "$AC" --control "$O/bb-alloc" --full-guards --out "$R/alloc"`。检查完整资源证据。组合版本从原 B 重新比较，`PRIMARY=both`。 / Run separate resource comparisons. Revalidate any combination against original B with both primary endpoints.
- [ ] 证据矛盾或精度不足时按 T7 传 `--replicate "$R/full"` 并指定新的 `--out`，独立同量第三批。保留前两批，不替换失败。未过的候选仅撤回该项生产差异，保留可靠测试和测量。核验生产文件与候选父版本一致后再试下一项。 / Replicate inconclusive comparisons once. Never select favorable batches. Revert unsupported production changes and check exact restoration before another attempt.

### T10. 对照验收与审阅修复 / Matched live acceptance and repairs

**Files:** T1–T7 冻结驱动、`qa/session_plan/{deletion,recovery}.py`, `qa/chat_session_activity.py`, `qa/plan_handoff/run.sh`, `interfaces/panel/App.test.tsx`, `shared/client/src/connection/local_ipc_tests.rs`。**Interfaces:** `D` 分别为 B 和最终 C 的绝对路径，`V` 是 `$O` 内按构建新建的验收目录。 / Run once per build using absolute root `D` and exclusive evidence directory `V`.

- [ ] 每侧独立设置 `V=$(mktemp -d "$O/acceptance.XXXXXXXX")`，将根目录、二进制和预期套件写入 `$V/intent.json`。T10 所有 `cd` 在子 shell 中运行，不改变候选树根变量。 / Allocate a private per-build evidence root. Execute commands in subshells and record expected suites before launch.
- [ ] 首先核验 B 与最终 C 的 `target/plan-build.json`。在各树的子 shell 内导出本树 `CARGO_TARGET_DIR` 与 `TMPDIR`。通过相同的冻结 QA 指向两套二进制，跟踪每条命令的退出值、实际测试名、失败及跳过。一次失败不能截断其他独立验收。 / Verify builds and use per-tree environments. Run each gate independently and preserve all statuses.

```bash
cd "$D"
export CARGO_TARGET_DIR=$D/target TMPDIR=$D/target/tmp
S=$D/target/release/aleph-server
T=$D/target/release/aleph-tui
bash qa/session_plan/check.sh
SESSION_PLAN_SERVER="$S" SESSION_PLAN_RELEASE_TEST=1 python3 -B -m unittest discover -s "$Q" -p 'test_*.py' -v
python3 -B "$Q/deletion.py" --server "$S"
python3 -B "$Q/recovery.py" --server "$S" --tui "$T" --out "$V/recovery"
python3 -B "$Q/run.py" --case live --root "$D" --out "$V/live"
python3 -B "$Q/search_live.py" --server "$S" --out "$V/search"
```

- [ ] 在两端复跑 `cargo test --locked -p alephcore --lib`，逐项执行 `cargo test --locked -p PACKAGE --lib`，PACKAGE 取 `aleph-protocol`、`aleph-client`、`aleph-tui`、`aleph-nsh-shell`（另启 `--features tsx-panel` 复验），以及 `cargo test --locked -p shared-ui-logic --lib --features panel`。逐名核实 `local_panel_voice_abort_uses_exact_wire_lane_and_timeout_retires_socket`，核对设计中工具输出和检索套件。 / Require matching suite coverage, named voice execution and no hidden filter misses.
- [ ] 每侧五次独立运行 `TMPDIR=/tmp python3 -B qa/chat_session_activity.py "$S" "$V/activity-$i"`，`i` 为 1 到 5。使用私有 IPC 目录并记录首次 `/rename Activity` 结果、`plan`、assistant 与 run_id。历史失败为 3/5、4/5、5/5，整合 debug 两次成功单列。复现即暂停生产保留，独立诊断不得覆盖原结果。 / Preserve every first observation and historical denominator. Recurrence blocks acceptance pending a scope decision.
- [ ] 使用下面的构建入口。为 npm、Swift 和浏览器设置本树缓存路径，核验 Playwright 及匹配浏览器可执行文件。 / Prepare isolated native and Web tools. Record actual client versions and hashes.

```bash
npm install --prefix target/view-tools --no-audit --no-fund --ignore-scripts @playwright/test@1.58.2
swiftc qa/nsh_s2_shell/session_restart_ax.swift -o target/view-tools/session-ax
swiftc qa/nsh_s2_shell/winlist.swift -o target/view-tools/winlist
CARGO_BUILD_JOBS=3 nsh build interfaces/panel -o interfaces/panel/out-bundle
CARGO_TARGET_DIR="$D/target/native-plan" CARGO_PROFILE_DEV_DEBUG=0 cargo build --locked -j 3 -p aleph-nsh-shell --features tsx-panel
CARGO_TARGET_DIR="$D/target/panel-qa" CARGO_BUILD_JOBS=3 just panel-tsx-web
just panel-tsx-test
export NODE_PATH=$D/target/view-tools/node_modules SESSION_PLAN_TUI=$T
python3 -B "$Q/run.py" --case web-tui --root "$D" --out "$V/web-tui"
python3 -B "$Q/run.py" --case views --root "$D" --out "$V/views"
```

- [ ] 对设计列出的四个 Panel 名称分别执行 `nsh test interfaces/panel/App.test.tsx --filter "$name" -j 1`，检查实际匹配与通过数。两个菜单测试由 `macos` 和 `web` 动态生成。 / Match all four exact design names including dynamically generated desktop and Web cases.
- [ ] 在每侧为 `handoff`、`deny`、`floor` 分配未占用的独立端口和新目录，新建 `QA_ROOT` 并执行 `KEEP=1 QA_ROOT="$V/$case" GATEWAY_PORT="$gp" MOCK_PORT="$mp" bash qa/plan_handoff/run.sh "$case"`。记录实际 debug 二进制，独立于 release 统计。 / Run all three handoff modes with private ports, writable fresh roots and retained logs. Keep debug evidence separate.
- [ ] 在 `src/capability/projection_host.rs` 核对 `OwnedDelta` 保留清单，`src/gateway/server/connection/event_admission.rs` 同时保护清单与已读回执。`live.py` 实际确认成员和操作员可发现 `aleph/chat/plan`，未授权连接不能读写或收帧，授权连接有正向标记。 / Verify both admission paths, discovery distinct from access and positive delivery markers.
- [ ] 按设计逐项核对双通道 6 → 7 → 0、授权与发现、重启、漏帧、撤权、删除再建、共享别名、`/todo retry`、旧协议与 UI 矩阵。保留 IPC 182/0、激活超时、草稿、截屏、首次正确帧和采样精度。锁屏后补原生。 / Verify all design invariants with real clients. Preserve partial frames and activation failures. Native acceptance remains required.
- [ ] 分别请只读审阅者复核测量、检索持久化、授权恢复及客户端。按证据修复，先加失败回归，复跑受影响套件和实验，记录超时并补审。生产身份变化后按新构建重测。 / Obtain independent reviews by domain. Reproduce findings, fix, retest and recalibrate as needed. Replace failed reviews with recorded follow-up.

### T11. 复算、去留与交付 / Recompute, decide and deliver

**Files:** `docs/superpowers/runs/2026-12-14-session-plan-spill-performance.md`，校对 / verify `docs/reference/{FEATURE_LOCATOR,GATEWAY,TRANSCRIPT_RENDERING}.md`，新增 / add `$Q/linecount.py`、`$Q/test_linecount.py` 和 `$Q/historical-paths.txt`。**Interfaces:** T7 CLI，`linecount.py --base SHA --head SHA --paths FILE --out DIR`。

- [ ] 将 T10 各项的工具版本、期望清单、逐名状态、证据相对路径与摘要写入 `$V/acceptance.json`，缺项不得视为通过。有候选时运行 `python3 -B "$Q/audit.py" --control "$O/bb-full" --trial "$R/full" --alloc-control "$O/bb-alloc" --alloc-trial "$R/alloc" --evidence "$V" --out "$R/audit"`。核对 `retain`、每批原始复算、首读、负例及最终生产差异。 / Verify every expected record, both timing channels and the actual production diff. If no candidate exists, report controls and attribution only.
- [ ] 从只读归档的已核验副本移植 76 路径及统计器。先写 `test_recount_rejects_empty_selection`，对不存在路径 `with self.assertRaises(ValueError)`。复算时强制仓库根、非空路径、解析成功，记录 parser 版本。验证历史重分类 `43,847 → 45,210`、B `45,602`，并列旧值 `43,929 → 45,292`，不平移 82 行。 / Reject empty counts and parser failures. Reproduce archived counts without adjustment.
- [ ] 按实际差异逐行分类生产、测试、QA、文档的新增、删除和净值，分别列出未改行跨分类、生成的诊断补丁和历史固定范围。校对报告提交前后的文档行数，报告明确统计截止 SHA。 / Reconcile diff lines with full-span classification and disclose the counting cutoff.
- [ ] 单独建立历史 A 对照树复验历史回退，使用独立目标、同输入、相同可观测端点和匹配负载，旧协议缺失项标为不可比。不得用于 B/C 保留。 / Independently assess the historical gap on comparable endpoints only.
- [ ] 按设计中固定版本列出六个参考项目的源码位置及语义差异。报告基线偏移、原始分母、误差、六项四格效应、各阶段资源、实际倍数、所有候选、历史差距、未达目标和未验证平台。只修正实际过期的文档链接与验证入口。 / Publish bilingual results including negatives, review outcomes and limitations. Correct only stale references.
- [ ] 提交工具和报告，独立审阅整分支，修复并验证。`git diff --check "$BASE" HEAD`、`git status -sb`、`git rev-parse HEAD main`、`git diff --stat "$BASE" HEAD` 核对干净、范围和 SHA。P 先校验导出补丁，恢复仅本轮产生且逐字匹配的探针差异。 / Commit tools and report, review the entire branch independently and retest fixes. Verify all tree states and restore only verified probe changes.
- [ ] 对已关闭的原始样本、环境、截图、失败日志、审阅记录、补丁和构建清单生成 SHA-256，排除清单本身，在证据根执行 `shasum -a 256 -c SHA256SUMS`。记录通过数、差异和最终工作树位置。 / Hash closed artifacts, verify from the evidence root and report counts and final tree locations. No raw data enters Git.
