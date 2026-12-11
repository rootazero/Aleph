# Aleph Core 验证收口 / Aleph Core verification closure

本轮从包含 `d4c4081d3fd5d905ebb3c524af37058b49dc4b95` 的 `ddc1ca9d0c82c23894c8e072e98f607dc29be5a3` 建立隔离分支 `codex/core-verification-closure`。九项原始测试在基线各执行一次。基线输入树、命令、工具链和产物 SHA-256 见证据索引。 / The isolated `codex/core-verification-closure` branch starts at `ddc1ca9d0c82c23894c8e072e98f607dc29be5a3` and contains `d4c4081d3fd5d905ebb3c524af37058b49dc4b95`. The baseline executed each of the nine original tests individually. The evidence index records the input tree, commands, toolchain, and artifact SHA-256 hashes.

[执行计划 / Plan](../plans/2026-12-11-aleph-core-verification-closure.md) · [上一轮验收 / Previous verification](2026-12-11-aleph-composition-architecture-pass-2.md) · [基线九项名单 / Inherited failure list](2026-12-11-aleph-composition-architecture-pass-2/core-baseline-failures.csv)

## 九项复现及门禁 / Nine reproductions and guards

| Exact test | 基线 / Baseline | 候选 / Candidate | 归因与永久验证 / Cause and lasting verification |
|---|---:|---:|---|
| `agents::subagent_spawner::fork::tests::fork_kinds_track_the_prompt_builder` | FAIL | PASS | 生产缺陷与断言漂移。Fork 复制了内部调用回复，旧字面扫描只报事件集合差异。实际 prompt 对照覆盖内部回复、根调用顺序、跨回合复用 ID、旧日志和游标。 / Production defect and assertion drift. Fork replay exposed internal replies. A prompt comparison now covers internal replies, root ordering, reused IDs, legacy history, and cursor position. |
| `capability::census::tests::every_installed_global_is_a_capability_slot` | FAIL | PASS | 生产接线缺陷，违反来源契约。Skills 的弱全局查找改走登记的 Capability slot。库存守卫禁止裸安装句柄，独立进程测试初始回退、重复安装和弱句柄失效后的回退。 / A production wiring defect violated the source contract. The Skills weak lookup now uses the registered slot. The census forbids raw installation handles, and a fresh-process test covers initial fallback, duplicate installation, and fallback after weak expiry. |
| `capability::special_tests::mounted_facade_admits_and_invokes_only_current_special_capture` | FAIL | PASS | 夹具缺少条件写入 journal。实际 SQLite 会话检查根和子执行结算，保留缺失 journal、陈旧租约、撤回和无效参数断言。 / The fixture lacked a conditional execution journal. A real SQLite session verifies root and child settlement alongside missing-journal, stale, withdrawn, and invalid-input cases. |
| `gateway::mcp_face::config::tests::the_default_exposure_is_exactly_the_pinned_list` | FAIL | PASS | 生产可见性偏离已钉住的默认目录。回到 36 项目录，真实 MCP 会话验证默认调用拒绝、在线显式加入和 Code turn 授权。 / Default visibility drifted from the pinned catalog. The 36-entry catalog is restored. A live MCP session checks default denial, explicit exposure, and Code turn authorization. |
| `harness::tests::task10_wiring::per_tool_budget_overrun_recovers_as_tool_error_not_run_abort` | FAIL | PASS | 夹具和断言漂移。实际 SQLite 会话区分一次 durable admission 与等待方已超时的 `OUTCOME UNKNOWN`，并验证回合继续。 / Fixture and assertion drift. A real SQLite session verifies one durable admission, `OUTCOME UNKNOWN` on waiter expiry, and turn continuation. |
| `mcp::manager::handle::test_support::persisted_replacement_failure_keeps_old_definition` | FAIL | PASS | 夹具未发布 Ready 目录。先验证资源租约可用，再注入临时配置写失败并检查配置、binding、目录与原租约的当前授权。 / The fixture omitted the Ready catalog. It establishes a resource lease before failing the temporary config write, then checks config, binding, catalog, and current authorization of that same lease. |
| `tools::scoped::tests::every_file_that_parks_on_an_approval_also_writes_both_releases` | FAIL | PASS | 生产缺少破坏性 Shell 拒绝释放，文件清单也落后。写入标识一致的 release，并以实际工作区派发夹具验证拒绝不派发，并在派发时读到已追加的批准事件。 / Destructive shell lacked a refusal release and the file census was stale. The workspace dispatch test verifies correlated release, zero dispatch on refusal, and a visible approval row at spawn. |
| `tools::scoped::tests::every_production_approval_park_is_stamped_or_named_exempt` | FAIL | PASS | 断言漂移。将已存在的破坏性 Shell 请求入口纳入，校验同一函数内的审批停放标记。 / The guard assertion had drifted. It now includes the existing destructive shell requester and verifies the approval park stamp in its own function. |
| `tools::scoped::tests::r1a::canonical_code_worker_keeps_the_turn_and_workspace_after_admission` | FAIL | PASS | 断言漂移。规范 Tool 结果是文本封装，测试解码 JSON 后验证会话、运行、checkout、项目和 Code scope。 / Assertion drift. The canonical tool result is text. The test decodes JSON and checks session, run, checkout, project, and Code scope. |

[逐项收据 / Exact transcripts](2026-12-12-aleph-core-verification-closure/exact-tests.txt) · [对照和失败断言 / Witnesses and negative controls](2026-12-12-aleph-core-verification-closure/witnesses.txt) · [Core CI](../../../.github/workflows/aleph-core-ci.yml)

## 回归与运行验证 / Regression and runtime verification

| 套件 / Suite | 通过 / Pass | 失败 / Fail | 忽略 / Ignored | 跳过 / Skip |
|---|---:|---:|---:|---:|
| 上一轮 12 个 Core 筛选，当前基线 / Original 12 Core filters, current baseline | 1472 | 9 | 3 | 0 |
| 上一轮 12 个 Core 筛选，候选 / Original 12 Core filters, candidate | 1481 | 0 | 3 | 0 |
| 额外筛选，Workspace、Tool execution、Skills，基线 / Additional filters, baseline | 68 | 0 | 1 | 1 |
| 额外筛选，候选 / Additional filters, candidate | 69 | 0 | 1 | 0 |
| `gateway::btw::` | 31 | 0 | 0 | 0 |
| Harness 文件数、行数和依赖 / Harness file, line and dependency limits | 3 | 0 | 0 | 0 |
| Agent ablation | 3 | 0 | 0 | 0 |
| Parked-gate integration | 1 | 0 | 0 | 0 |
| Zahir projection probe | 8 | 0 | 0 | 0 |
| Harness runtime、Slot API、MCP provider，包括 doc-tests / including doc-tests | 505 | 0 | 3 | 0 |
| Skills 回退补强 / Fallback follow-up | 1 | 0 | 0 | 0 |
| 补强后的 Capability slot 普查 / Follow-up Capability slot census | 24 | 0 | 0 | 0 |
| MCP 回环 / Loopback `handshake` | 25 | 0 | 0 | 0 |
| MCP 回环 / Loopback `tools` | 10 | 0 | 0 | 0 |
| MCP 回环 / Loopback `exposure` | 9 | 0 | 0 | 0 |
| MCP 回环 / Loopback `list_changed` | 25 | 0 | 0 | 0 |
| MCP 回环 / Loopback `deny` | 8 | 0 | 0 | 0 |
| MCP 回环 / Loopback `cold_wasm` | 16 | 0 | 0 | 0 |
| MCP LAN `/health`、鉴权和目录 / Health, authentication and catalog | 8 | 0 | 0 | 0 |
| 真实 Gateway fork / Live Gateway fork | 19 | 0 | 0 | 0 |
| Repository contracts | 1 | 0 | 0 | 0 |
| Capability wiring audit | 1 | 0 | 0 | 0 |
| macOS Skills provider 生命周期 / Lifecycle | 1 | 0 | 0 | 0 |
| macOS 出站 MCP provider 生命周期 / Outbound lifecycle | 1 | 0 | 0 | 0 |
| macOS Sandbox provider 执行与回滚 / Execution and rollback | 1 | 0 | 0 | 0 |
| 上一版生成的 MCP 白名单 / Prior generated exposure list | 1 | 0 | 0 | 0 |
| 真实 Shell 审批、拒绝及写入故障 / Live approve, deny and append fault | 3 | 0 | 0 | 0 |

筛选按实际运行次数计数，组间可能重叠。基线 Skills 筛选在 macOS 上匹配零项，计作跳过。Ignored 是 libtest 按测试标记报告的结果。仓库全量 Core、Linux 专属 provider 套件和 Windows 运行时均未纳入本地验收。 / Filter counts are executions and filters can overlap. The baseline Skills filter matched zero tests on macOS and counts as a skip. Ignored cases are those reported by libtest. Local acceptance covers the listed Core filters and macOS provider fixtures. The full Core suite, Linux-specific provider suites and Windows runtime were outside this run.

冻结 Gateway 的默认暴露夹具 7 通过、2 失败。候选修复了两条默认边界断言。候选的 LAN 健康端点可达。随后实测无令牌与错误令牌均返回 401，合法共享令牌可以初始化并读取目录。上一轮的可达性故障本轮未复现。 / The frozen Gateway passed seven exposure checks and failed the two default-boundary checks. The candidate passes both. The candidate LAN health endpoint was reachable. Requests with missing and incorrect tokens returned 401, and the shared token initialized and listed tools. The prior reachability failure did not reproduce.

[命令、工具链与产物 / Commands, toolchain, and artifacts](2026-12-12-aleph-core-verification-closure/provenance.txt) · [Core 筛选 / Core filters](2026-12-12-aleph-core-verification-closure/core-filters.csv) · [筛选日志 / Filter transcripts](2026-12-12-aleph-core-verification-closure/filter-transcripts.txt) · [运行收据 / Runtime transcripts](2026-12-12-aleph-core-verification-closure/runtime.txt)

## 范围与审阅 / Scope and review

- Fork 和 `/btw` 的变化只在派生历史边界。正常模型回合的 prompt builder、调用结算与 wire 未修改。Skills 的查询仍读取同一个弱引用，缺省 MCP 列表在配置载入时派生。本轮未改变计划所指的热点路径，因此没有把筛选耗时当作性能数据。 / The Fork and `/btw` changes are in derived history assembly. The normal turn prompt builder, settlement and wire are untouched. Skills still reads the weak lookup and MCP derives the default list at config load. The changes do not alter the hot paths identified in the plan, and filter wall times are not treated as performance measurements.
- 从含有 37 项的上一版真实生成配置启动候选，逐项确认持久列表保留。由显式列表暴露的 `code_worker_status` 仍需要已准入的 Code turn。 / A real config generated by the preceding Gateway booted on the candidate with all 37 entries preserved. Explicit exposure of `code_worker_status` still requires an admitted Code turn.
- Shell 测试确认一次性批准和拒绝的事件顺序与派发边界。独立审阅指出 append 失败后仍可能执行。实机注入批准行 INSERT 失败，观察到一次警告、Park 已写入、已获单次批准的无害命令仍执行。这记录了既有 best-effort 审计语义和它的恢复边界。 / Shell tests establish ordering and dispatch for single-use approval and denial. Independent review identified that execution can proceed after an append failure. The real Gateway observed one warning, a parked record, and execution of the harmless command after explicit single-use approval when the approval INSERT was failed. This records the existing best-effort audit and its recovery boundary.
- 当前分支保留原工作树和历史证据。验收限制为上述产物与本机测试。 / The branch preserves existing worktrees and historical evidence. Acceptance is scoped to the listed artifacts and local runs.

独立复核检查了产品提交 `c18cdd3948`，裁决为 OK with notes。复核确认跨游标回执、Shell 请求顺序和出站 MCP 原租约检查均已修复，同时核对了 best-effort 审计与旧配置兼容。复核还发现 Skills 的初始回退与禁用状态都可返回空列表，补充非空临时旧目录后，测试明确区分两种状态。 / The independent review of product commit `c18cdd3948` returned OK with notes. It confirmed the cross-cursor reply fix, Shell request ordering, and original outbound MCP lease validation, and checked the best-effort audit and persisted-config behavior. Its Skills test note was addressed by seeding a nonempty legacy path so the fallback can be distinguished from the disabled provider.

[入口索引 / Feature locator](../../reference/FEATURE_LOCATOR.md) · [Subagents](../../reference/SUBAGENTS_CAPABILITY.md) · [Skills](../../reference/SKILLS_CAPABILITY.md) · [MCP](../../reference/MCP_CAPABILITY.md) · [Sandbox](../../reference/SANDBOX.md)
