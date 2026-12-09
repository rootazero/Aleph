# 模型目录、请求结算与用量显示 / Model catalog, attempt settlement, and usage display

日期 / Date · 2026-12-09

实施基线 / Implementation baseline · `a4e8abd9b3`

## 目标 / Intent

模型选择与设置应展示实际适用于该连接的模型能力和费率。实际出站请求应按同一份模型资料结算，报表和界面应解释金额如何得出、覆盖了哪些请求，以及历史数据中哪些字段未知。模型资料的刷新、用量授权和计价由 Rust Core 管理，共享 Panel 渲染 Core 的结果。

Model selection and settings show the capabilities and rates applicable to the connection. Outbound attempts settle from the same model facts. Reports and UI explain the basis of the amount, which attempts it covers, and which historical fields are unknown. Rust Core owns model facts, usage authorization, and pricing. The shared Panel renders Core results.

## 现状与对照 / Current behavior and reference comparison

| 主题 / Area | Aleph 当前实现 / Current Aleph | 本地 Pi 1.8.0 / Local Pi 1.8.0 |
|---|---|---|
| 模型目录 / Catalog | `ModelRecord::resolve` 合并精确端点资料、策展表和配置覆盖。`model_roster` 和 `providers.modelsRefresh` 管理可见模型与发现。 / `ModelRecord::resolve` combines endpoint facts, curated data, and configured overrides. `model_roster` and `providers.modelsRefresh` handle inventory. | 模型运行时按 provider 维护模型和刷新存储，`ModelRegistry` 委托运行时，`calculateCost` 直接读取有效模型的 `cost`。 / The runtime manages per-provider model inventories and refresh storage, and `calculateCost` consumes the active model's `cost`. |
| 计量 / Metering | `HttpProvider` 观察真实出站尝试。`MeteringProvider` 当前用独立的静态费率查找，端点精确行和配置覆盖无法一路传到计量。 / `HttpProvider` observes concrete attempts. A separate static lookup in metering loses endpoint-specific and configured rates. | `calculateCost` 汇总输入、输出、缓存读取与写入，并支持长上下文档位、长时缓存写入和图像输出的差异计价。 / Pricing handles separate token categories, context tiers, long-lived cache writes, and image output. |
| 报表与显示 / Reporting and display | 持久化请求尝试及模型身份。`teams.usage` 与 `team_usage` 共用授权聚合。现有 UI 区分最近请求水位与最近回合累计。 / Durable attempt traces feed shared, authorized team reports. UI distinguishes context occupancy from turn totals. | `usage-totals.js` 归并会话历史及按模型的金额。`pi-cc-extensions` 的 footer 另外显示上下文与会话累计。 / Pi groups historical session usage and costs by model. The extension footer presents context and session totals separately. |

以当前检出的 `src/pricing.rs` 与 `src/providers/model_catalog/alias.rs` 跑隔离 Rust 探针，输入 100,000、输出 10,000。`claude-opus-5-5` 当前结算为 USD 0.75，同一用量按目录列出的精确端点费率为 USD 0.60（用本机 Pi `calculateCost` 复算）。`claude-sonnet-4-5` 补充 2,500 个已计入输出的推理 Token 时，金额维持 USD 0.45，状态从完整降为部分。自定义模型夹具返回 `Unknown`，数值内部为零，公开金额应为空。探针直接执行当前费率逻辑，端到端验证由实施阶段完成。 / The isolated Rust probe ran the checked-out pricing and alias code. The exact endpoint Opus tariff yields USD 0.60 for the fixture, versus USD 0.75 from metering. Adding already-included reasoning changes Sonnet 4.5 coverage from complete to partial without changing the USD 0.45 total. An unknown custom model has no public price. End-to-end validation belongs to implementation.

在相同的 200,000 条合成 trace、SQLite 3.50.4、macOS arm64、11 次重复下，当前基线中两名 Agent 全历史 p50/p95 为 0.317/0.342 ms，1,000 名 Agent 全历史为 285.314/300.054 ms，包含 15,053 次授权请求的团队报表 SQL 为 56.263/59.251 ms。 / This is the current baseline for the repeatable synthetic SQL workload. The selected phase will compare against this checkout, with matching data, output and query scope.

指定 `/Volumes/TBU4/Github` 未挂载，`pi.dev/models` 的访问失败。参考范围为本地 Pi 安装产物及 `pi-cc-extensions` 的 footer 源码。独立的 `pi-usage` 实现仍未取得。Graphify 已刷新并查询 Aleph 模型与用量相关的 24 个文件和 Pi 的 7 个本地参考文件。 / The named checkout and live Pi site were unavailable. The comparison uses the installed Pi artifacts and extension footer, with no claim about standalone `pi-usage`. The focused Aleph and Pi graphs were refreshed and queried.

当前文档与代码有两处需要一起校对。`docs/reference/MODEL_CATALOG.md` 的单一汇合点已经覆盖目录投影，实际计量仍单独查询费率。`src/providers/model_catalog/record.rs` 的注释称具备费率档位感知的路由会直接读取 `ModelCost::tiers`，当前检出的使用处仅做配置与 Wire 字段转换。实施以现有 failure-only fallback 为准，用结算和目录读取路径接通配置档位。 / The documented catalog join covers the projection, while metering uses a separate lookup. A catalog code comment describes a tier-aware routing consumer for `ModelCost::tiers`, while the checked-out references only convert configuration and wire fields. Keep failure-only fallback and connect configured tiers through settlement and catalog paths.

## 已选方案 / Selected approach

1. **统一模型资料与结算 / Unify model facts and settlement.** 用户选定。使用现有目录、配置、发现、计量和报表设施，使模型能力、费率及结算一致。基准结果决定是否值得调整宽范围 SQL。 / User selected. Reuse existing catalog, configuration, discovery, metering and reporting. Let measured results drive any broad-query optimization.
2. **同时维护历史汇总 / Add persisted historical rollups.** 有望改善大范围查询，代价是新写路径、重建与授权验证，作为后续范围。 / Could help broad reports at the cost of an additional write path, rebuilds, and authorization checks. Deferred.
3. **同时接入供应商账户额度 / Add provider-account quotas.** 属于账户凭据、刷新和授权独立的接口，作为后续范围。 / Quotas bring a separate contract for account credentials, refresh, and authorization. Deferred.

## 请求与费率 / Attempts and rates

- 由 Core 的一个费率解析入口生成有效费率，供 `ModelRecord` 展示投影和实际请求结算调用。输入保留具体连接、协议和出站模型 ID。优先使用该连接经验证的明确配置覆盖，再用该官方端点的精确模型资料，最后沿用适用的既有参考费率。先验证字段再合并。遇到明确缺失的收费组成时保留未知部分，运营者明确配置零费率时保留零。已有模型、供应商和费率档位维持原有可用范围。 / One Core resolver supplies catalog and settlement, scoped to connection, protocol and dispatched model. Apply validated explicit overrides, exact official endpoint facts, and applicable existing reference tariffs in that order. Preserve zero and missing amounts distinctly, with existing model and tier coverage.
- 从发出请求的同一份 provider 配置解析费率。同次尝试的流式、非流式和可计量失败路径使用相同语义。配置更新在后续请求生效。已有尝试归并与终态处理继续复用。 / Resolve rates from the request's own provider configuration. Streaming, nonstreaming, and failed attempts with observed usage share settlement semantics. Concurrent changes apply to later attempts. Reuse existing attempt collection and finalization.
- 配置中的费率档位以 `input_tokens_above` 的严格大于语义生效，比较范围为未缓存输入、已读缓存和写入缓存的总和。选最高的匹配阈值，档位省略字段沿用相同类别的有效基础费率。保留已策展费率的边界语义。新配置拒绝非有限、负数和重复阈值，旧的异常配置在运行时按缺失处理并给出诊断。目录需要能呈现有条件费率及其来源；仅有基础费率的旧客户端继续读取原字段。 / Configured tiers apply strictly above `input_tokens_above`, measured over uncached input plus cache read and write. The highest qualifying threshold wins, with omitted categories inheriting the effective base rate. Preserve curated tier boundaries. Reject nonfinite or negative rates and duplicate thresholds on writes. Treat invalid legacy entries as absent with a diagnostic. Expose conditional rates and their provenance additively while preserving the existing base-rate fields.
- 保留实际请求和响应报告的两个模型身份。上游报告另一模型时，只有同一实际连接可证明的费率与模型关系才可取代已派发模型的费率，歧义保留为未知。继承自公开厂商价或其他参考的数据保留其依据。当前阶段接受的是 Core 估算，后续供应商发票或账户额度接入另立设计。 / Keep dispatched and reported identities. A conflicting upstream identity can replace dispatch pricing only with support scoped to the actual connection. Otherwise record unknown. Preserve the basis of inherited vendor rates.
- 当前请求结算金额供持久化 trace、回合、团队报表和现有 spend ledger 消费。延续 `Complete`、`PartialMissingPrice`、`Unknown` 三态与 spend 的无价格处理。实际出站连接的配置可参与结算，Gateway 仍使用 `providers.create` / `providers.update` 的 Admin 权限，认证来源及适用连接由 Core 识别。已存金额和长期数据按原格式可读，配置变化后历史金额照原样显示。 / Settle once for trace, turn, team reporting and the existing spend ledger. Keep coverage and unpriced-spend semantics. Only the actual connection's configuration can supply an override, with existing Admin authorization on provider writes and Core control of the active connection. Historical amounts remain as recorded.
- 规范化输出已包含推理时，只有费率单列推理的情况下才从输出拆分计费。若输出已计价且费率未单列推理，保留完整覆盖。缓存读写、独立推理或长上下文缺价时按实际可计价项评估。有金额覆盖的缺价调用保留小计和部分状态，所有非零项均无价时金额为空。仅把协议已报告且来源已核验的维度纳入精确计价。 / Inclusive reasoning is split out only when priced separately. Evaluate coverage over billable components. Mixed coverage preserves the priced subtotal, and all-unpriced nonzero usage has no amount. Exact charging uses fields supported by the protocol and source evidence.

## 模型数据与呈现 / Model data and presentation

- 继续通过现有发现、人工覆盖和策展入口更新模型。策展更新需有可复查的官方端点、协议、精确 ID 和来源记录。动态列表只应确认模型存在性及可证明元数据，模型 ID 本身无需推导费率。先合并能共享的精确端点资料与重复判定，再按当前可核实的证据更新模型条目。 / Use current discovery, overrides and curation entry points. Record sources for exact endpoint, protocol, and model facts. Availability alone supplies no tariff. Consolidate overlapping endpoint facts before editing verified records.
- 配置与动态发现继续沿用现有 Core 授权、刷新缓存和失效边界。保留现有外部入口和 `team_usage` Capability。现有契约能表达的字段直接复用。确实缺失的来源或覆盖字段使用可选协议字段，并验证旧快照。 / Preserve authorized refresh/cache behavior and existing surfaces, including the mounted `team_usage` Capability. Reuse wire fields and add optional provenance or coverage only where required.
- 用量界面使用 Core 的事实和金额，展示请求／报告模型、费率依据和缺价覆盖。复用现有水位、回合与团队报表。修复输出含推理时的叠加或误导性标签。桌面与 Web 共用 Panel，沿用现有加载、错误和授权反馈。 / The Panel presents Core amounts, request/reported models, tariff basis, and coverage. Reuse context, turn and team views, correct display of reasoning as a subset of output, and preserve shared error and authorization handling.

## 实施顺序与验收 / Sequence and acceptance

1. 锁定基线并补上能重现差异的回归检查。先连通精确端点和配置覆盖，再处理已包含推理及未知费率。统一入口生效后移除重复路径。 / Lock the baseline and add checks for the measured discrepancies. Wire exact endpoint and override rates first, then correct reasoning and unknown status. Remove superseded logic.
2. 刷新有证据的目录数据。将需要新增的契约字段送入现有 Core 报表和共享 Panel。校对 `FEATURE_LOCATOR.md`、`MODEL_CATALOG.md` 和必要的引用说明。 / Update vetted data. Thread needed fields through existing reports and Panel, and verify reference docs against shipped paths.
3. 用本地合成 provider 经正常 Gateway 入口核对请求模型、金额、覆盖、重试、配置变更、旧 trace 和重启。用可用的桌面／浏览器验证同一 Panel 显示。检查跨团队授权。 / Use a local synthetic provider through Gateway to verify identity, amount, coverage, retries, configuration changes, legacy traces, restart, and authorization. Verify the shared UI in available desktop and web surfaces.
4. 对相同数据及输出重复测量结算路径和用量查询 p50/p95，记录新增／移除代码行及所有验证边界。宽查询优化若不能证明收益，保留基线结果和解释。100 倍与减半用实际数据核验。 / Measure p50/p95 and added/removed lines on matching workloads, record verification limits, and report measured outcomes against the speed and code-size goals.
