# 模型目录与结算实施计划 / Model Catalog and Settlement Implementation Plan

> **For agentic workers:** Use superpowers:executing-plans for in-session work and independent subagents where the user authorized a separate deliverable or review. Steps use checkboxes.

**目标 / Goal** · 让 Core 从同一份模型资料生成目录费率和实际请求结算，并在既有报表和 Panel 可核验地展示结果。 / Derive catalog and attempt pricing from shared model facts and present the settled result through existing reports and the Panel.

**架构 / Architecture** · 复用 `ModelRecord`、provider 配置、`HttpProvider` 出站观察、`MeteringProvider` 的持久化和 spend 边界、`teams.usage` 和 `team_usage`。授权、数据和计算由 Core 管理。 / Reuse catalog, provider configuration, HTTP attempt observation, metering/ledger, and authorized team reporting. Core retains authority.

**技术栈 / Tech Stack** · Rust, Serde, SQLite, Gateway JSON-RPC, shared NSH TSX Panel.

**设计 / Spec** · [Model catalog and settlement](../specs/2026-12-09-model-catalog-settlement-design.md) (`e7528e71b0`)

## 约束 / Global constraints

- 基于 `a4e8abd9b3` 的 `.worktrees/model-catalog-usage`。原生与 Web 共用 Panel，现有动态入口沿用 Capability。 / Work in the isolated checkout. Keep shared UI and Capability entry points.
- 费率范围为具体出站连接和精确模型，配置覆盖先于官方端点资料和既有参考费率。历史 trace 保留入库金额，旧可选字段缺失应可读。 / Scope pricing to the actual connection and model, preserve precedence and historical settlement, and keep old wire data readable.
- 账户额度和持久化报表汇总属于后续范围。性能和代码行变化以相同数据、机器与语义实测。 / Account quotas and persisted analytical rollups are deferred. Compare runtime and line counts on matching workloads.

## 复核重点 / Review focus

- 同 ID 的官方端点和代理端点 / Same ID on official and mirrored endpoints · Task 1 checks exact endpoint scoping.
- 配置改动与出站转换 / Configuration edits during requests and translated model IDs · Task 2 verifies captured identity, old and new requests, and streaming retry.
- 档位边界、重号、无穷与零 / Tier boundary, duplicates, nonfinite and zero · Tasks 1 and 2 exercise threshold, configuration validation and unknown coverage.
- 已包含推理、旧非包含形状与缺价 / Inclusive reasoning, legacy split, and absent rates · Task 1 regression checks.
- 历史缺字段和团队访问变化 / Absent historical fields and changing team access · Tasks 3 and 4 check compatibility and authorization.

## 1. 统一费率解析 / Unify tariff resolution

**Files** · `src/pricing.rs`, `src/providers/model_catalog/record.rs`, `src/config/types/provider.rs`, `src/gateway/handlers/providers/helpers.rs`, `shared/protocol/src/providers/catalog.rs`.

**Interface** · Core `ResolvedTariff::resolve(provider: &str, model: &str, base_url: Option<&str>, model_def: Option<&ModelDef>) -> Option<ResolvedTariff>` supplies base `RateCard`, conditional rates and scope. `estimate(self, breakdown: &TokenBreakdown) -> CostEstimate` applies exactly one tier. Keep `estimate(provider, model, breakdown)` and `rate_card(provider, model)` as existing entry points for caller and test compatibility.

- [ ] 增加并运行回归用例。100,000 入、10,000 出，精确 Opus 5.5 应为 `$0.60`，Sonnet 5.5 应为 `$0.30`。超出官方端点范围的同名连接保留适用参考费率。Sonnet 4.5 加上已包含的 2,500 推理 Token 应为 `$0.45 / Complete`。 / Pin exact tariff, endpoint scope and inclusive reasoning fixtures. Confirm coverage regressions on the baseline.
- [ ] 统一现有精确端点数据、`lookup_rates` 和配置覆盖。复用长上下文匹配器，配置档位选最高的严格超出阈值。最高档只覆盖明确字段。保持无价、部分金额与明确零的区别，清理 `merge_cost_override` 的重复合并。 / Use the existing direct facts and tier machinery, remove duplicate merging and preserve price coverage distinctions.
- [ ] 在已有配置写入边界拒绝无穷、负值、重复阈值，老配置读取按缺失处理。目录通过可选字段提供档位。用 `pricing::tests`、`model_catalog::`、provider 配置转换测试覆盖阈值本身、超出一个 Token、缺价、合法零和合并。 / Verify config and catalog behavior, including exact threshold and threshold plus one.
- [ ] 提交费率解析与契约。 / Commit the shared resolver and contract.

## 2. 连通真实出站尝试 / Wire concrete outbound attempts

**Files** · `src/providers/http_provider.rs`, `src/providers/attempt_usage.rs`, `src/providers/metering.rs`, `src/providers/mod.rs`, `shared/protocol/src/provider_usage.rs`.

**Interface** · `estimate_configured_attempt(provider: &str, config: &ProviderConfig, dispatched: Option<&str>, reported: Option<&str>, breakdown: &TokenBreakdown) -> CostEstimate`. Native `AttemptUsage` attaches its settled estimate or a typed tariff context derived from the exact request config. Legacy `observe_candidate` continues to emit compatible observations. The metering path emits one `ProviderUsageFacts` and writes the same amount to spend.

- [ ] 为现有 HTTP 夹具增加配置费率覆盖、真实出站／报告 ID、流式和非流式、可计量失败、重新配置与重试回归。不同上游 ID 只能使用受到对应连接支持的费率，未证实时为 `Unknown`。 / Extend the existing HTTP test path, including report identity conflicts and config revision boundaries.
- [ ] 就地复用 `AttemptCollector` 与 `MeteringProvider::record_usage`，为实际请求保存可用的费率依据。将观测者缺位与无有效费率分别处理。兼容调用保留原 fallback。 / Wire exact connection configuration into native attempt settlement and preserve compatibility observation.
- [ ] 跑 `providers::metering::`、`providers::http_provider::`、Gateway provider 测试及 spend 三态统计，检查 `providers.create`、`providers.update` 的现有 Admin 执行路径。 / Run focused attempt and spend verification and check the existing administrative boundary.
- [ ] 提交出站计量连线。 / Commit outbound settlement wiring.

## 3. 报表与共享 Panel / Reporting and shared Panel

**Files** · `shared/protocol/src/team_usage.rs`, `src/teams/usage.rs`, `src/resilience/database/traces.rs`, `interfaces/panel/modules/UsageMetrics.tsx` and the existing provider catalog consumer, `interfaces/panel/App.test.tsx`.

**Interface** · Existing `ProviderUsageFacts.cost`, shared `UsageCostTotal`, and `ModelUsageTotal` carry optional rate provenance when observed. Old calls retain existing counts and unknown source. The same Core report feeds RPC and mounted tool.

- [ ] 在现有聚合／Panel 测试增加不同费率来源、未知来源历史行、费用覆盖、推理作为输出子集的夹具。团队权限变化复用现有过滤查询。 / Use existing report and UI fixtures for provenance, legacy coverage, and reasoning display.
- [ ] 经持久化 trace 和 Core 聚合投影可选来源，UI 展示费率依据、状态和两种模型身份。沿用旧报表字段和值。展示目录档位信息并保持可访问性。 / Project optional provenance via trace and report, display it through existing views and expose conditional tariff context in the existing catalog surface.
- [ ] 运行团队/trace 测试、Panel 定向测试与类型检查，确认拒绝、空数据与加载状态。 / Run targeted team/trace and Panel tests, checking denied, empty and pending responses.
- [ ] 提交报表和 Panel。 / Commit reporting and Panel wiring.

## 4. 核验、更新目录与校对文档 / Verify, refresh catalog, and reconcile docs

**Files** · `src/providers/model_catalog/record.rs`, `src/providers/model_catalog/drift_tests.rs`, `qa/model_usage_gateway.py` or its focused existing fixture, `qa/model_usage_sql_benchmark.py`, `docs/reference/FEATURE_LOCATOR.md`, `docs/reference/MODEL_CATALOG.md`, necessary routing links, `docs/superpowers/runs/2026-12-09-model-catalog-settlement-verification.md`.

- [ ] 核对已有精确模型证据，统一可验证的条目、刷新规则与 drift 检查。依赖实时资料的条目标注证据日期。 / Reconcile vetted official endpoint records and test inventory/rate drift against checked-in evidence.
- [ ] 在隔离状态通过 Gateway 与同一共享 Panel 验证真实请求夹具、重启、旧 trace、跨团队拒绝，记录桌面和 Web 各自成功验证的环节。 / Exercise a synthetic upstream via normal RPC, restart, older traces, and authorization. Record verified Web and desktop paths.
- [ ] 用固定数据和语义对比当前基线结算与报表 p50/p95、行数及产物大小。仅提交有实测收益的宽查询优化。 / Compare matched before and after p50/p95, code lines and artifact sizes. Carry broad-query changes only when measured.
- [ ] 校正 `FEATURE_LOCATOR.md`、`MODEL_CATALOG.md` 的旧锚点和说法。记录未核验的数据源、测试结果与性能对照。跑格式、目标测试、diff 检查并提交。 / Reconcile reference docs, record evidence/limits, run formatting, focused tests and diff checks, and commit.
