# Auto 首响应与精简 / Mode Performance and Size Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox tracking.

**Goal** 缩短用户等待，减少重复生产代码。 / Reduce first-content latency and redundant code.

**Architecture** Core 保持唯一授权。搜索文档按请求保存，排名统计按需派生。偏好和预算复用现有层。 / Keep authority in Core. Derive ranking statistics on demand from request-local documents. Share preference I/O and budgeting within their existing layers.

**Tech Stack** Rust, Tokio, Python, Tree-sitter, nsh, Web v1.

**Spec** [已批准设计 / Approved design](../specs/2026-12-13-mode-performance-and-size-design.md)

## Global Constraints

- dc13659a00 是固定基线，所有版本使用独立工作树和 target。 / Pin dc13659a00 and isolate worktrees and targets.
- Windows 检查提交与物理余量，单个重构建，CARGO_BUILD_JOBS=1，CARGO_INCREMENTAL=0，CARGO_PROFILE_DEV_DEBUG=0，CARGO_PROFILE_TEST_DEBUG=0，RUST_MIN_STACK=134217728。 / Check headroom and serialize heavy builds with these settings.
- 使用当前 Auto、cron 和授权规则。保留恢复来源、错误、插件和工具边界。 / Preserve Auto, cron, authorization, provenance, diagnostics and plugin boundaries.
- 代码注释英文，双语文档，本地提交。 / English code comments, bilingual docs, local commits.

## Review Focus

1. 两个并发首查仅建一次，两者共同命中时取消不撤销成功提升。 / Concurrent queries build once and cancellation cannot undo another hit.
2. 后置钩子改写显示不改变已提交的可见性，权限独立检查。 / Hook rewrites preserve prior disclosure, subject to dispatch authority.
3. 零比例、混合语言和转义参数逐字段计费。 / Preserve zero ratio, multilingual and escaped field costs.
4. 非字符串权限、恢复与同值选择不误写。 / Preserve non-string tiers and suppress resume and duplicate writes.
5. legacy 不残留前轮路由，真实失败可见。 / Clear stale routes for legacy while retaining real failures.

### Task 1: 工具搜索 / Lazy ranking

**Files** src/tools/tool_search.rs and existing scoped dispatch tests.

**Interfaces** Keep ToolSearchTool::new and LoopTool::execute. Derive Bm25::build(docs: &[ToolDoc]) -> Self and pass the same slice for name ties.

- [x] 给未使用、空白、取消、并发查询添加断言，检查提升与结果。 / Add lazy build, blank, cancellation, overlap and hook-boundary tests.
- [x] 运行 cargo test --locked -p alephcore --lib tool_search，确认提前构建或取消失败。 / Confirm red on eager work or cancellation.
- [x] 文档留在工具，OnceLock 首查建统计，成功提升前检查取消。 / Keep documents on the tool and initialize statistics once, checking cancellation before promotion.
- [x] 核验中英文、排序、重复、限额、无匹配、Schema、提升及实际派发。 / Verify ranking, queries, disclosure and dispatch with the focused test filter.
- [x] 提交搜索改动。 / Commit search changes.

### Task 2: 预算、偏好与历史 / Budget, preferences and history

**Files** src/context/budget/pressure.rs, src/harness/agent/think.rs, src/orchestrator/harness_bridge/context_estimate.rs, src/gateway/execution_engine/{mod,turn_mode,turn_memory,turn_thinking,turn_permissions}.rs, src/gateway/session_snapshot.rs.

**Interfaces** Share tool_schema_tokens(tools: &[crate::tool_metadata::ToolDefinition], ratio: f64) -> usize. Preserve mode choice, SessionPatch and snapshot wire types.

- [x] 建立预算等价、偏好缺失或非法、恢复优先级、旧记录接续真实路由的回归。 / Pin budget parity, malformed preferences, resume precedence and legacy following a real route.
- [x] 用 cargo test --locked -p alephcore --lib session_snapshot 暴露旧记录错误。 / Reproduce synthetic fallback before changing the snapshot.
- [x] 合并估计与偏好 I/O，延迟全局读，保持特殊权限分支。 / Share estimates and preference I/O, defer global reads and retain tier semantics.
- [x] 隐去兼容回填产生的路由，核验实时和重载，必要时改客户端。 / Suppress synthetic routes and check live and reloaded clients.
- [x] 按首轮过滤器加 pressure、context_estimate、turn_permissions、turn_memory、turn_thinking 运行测试并提交。 / Run the Round 1 suite plus these filters and commit.

### Task 3: 实测和取舍 / Measurements and decisions

**Files** qa/mode_profiles_bench.py, qa/auto_mode_gateway.py, qa/mode_profiles_size.py, new qa/mode_round2.py and qa/test_mode_round2.py, docs/superpowers/runs/2026-12-13-mode-performance-and-size.md and sanitized samples.

**Interfaces** Reuse the original run JSON and eligible turn IDs. Consume the preceding commits as uninstrumented binaries.

- [x] 以乱序配对、失败组和慢样本测试统计脚本，使用 python -m unittest discover -s qa -p test_mode_round2.py。 / Test pairing, failures and outliers before implementing analysis.
- [x] 预热一次、正式五组、再交替八对，按设计扩样。补充搜索、取消、双客户端、cron 与首次请求分解。 / Run warmup, five groups and eight alternating pairs, expand per spec. Add search, cancellation, dual clients, cron and first-turn splits.
- [x] 以设计中的 B 和 C 条件逐项对照。保留有收益的实验，撤销无效改动。 / Apply B and C gates separately and revert failed experiments.
- [x] 记录端到端、质量、资源、三组规模与未测项，提交脚本、样本、结果。 / Commit reproducible evidence, quality, resources, three scopes and limits.

### Task 4: 审阅和验收 / Review and delivery

**Files** docs/reference/FEATURE_LOCATOR.md §5.16, docs/reference/MODE_SYSTEM.md and affected references, plus fixes and tests identified by review.

**Interfaces** Use task 3 evidence and full diff against dc13659a00.

- [x] 校对文档与实际契约，复跑 [首轮命令](../runs/2026-12-12-mode-profiles.md) 中适用的 Rust、协议、Panel、TUI、Python、连线审计。 / Reconcile reference docs and rerun applicable checks from the linked commands.
- [x] 独立审阅全差异，先复现发现，以设计或自动测试阻断，受影响的基准重跑。 / Review the entire branch independently, reproduce and guard findings and rerun affected benchmarks.
- [x] 提交双语文档与回归，用 git diff --check dc13659a00 和 git status 核验。 / Commit documentation and regressions and check whitespace and status.
