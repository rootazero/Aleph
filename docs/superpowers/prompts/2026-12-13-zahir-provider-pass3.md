# Zahir 第三轮 · 发现延迟、整批替换与生命周期复用 / Zahir pass 3 · Discovery latency, bulk replacement and lifecycle reuse

## 中文启动提示词

/skill:brainstorming

请从 Aleph 当前本地 `main` 开始第三轮，按本文全部条件执行。**开始任务前先用自己的话重述我的目标、待解决的问题和成功标准。** 使用 `poteto-mode` 及适用的 principle、Superpowers 技能。先调查和实测，再提交设计与实施计划，按技能要求获得批准后实施、审查、验证、校对和提交。上轮批准只覆盖上轮。用简体中文汇报，代码注释英文，仓库文档中英双语。本文后面的参考、约束、测量矩阵和交付要求均属于任务。

愿景是让 Aleph 成为值得公开展示的作品。争取关键负载快 100 倍、相关生产代码减少一半、保留全部功能。重新审视整个方案，主动找反例、边界、错误路径和未连线的能力。每个目标分别用同口径前后数据判定，未达到就如实说明。禁止以删功能、弱化授权、减少返回、跳过测试、变更统计口径或只选有利样本换取成绩。

### 按顺序处理三个问题

1. **优先解释发现回退。** 追踪 `capabilities.describe` 从调用者、角色和可见域判定到目录读取、动态状态、投影、排序、序列化及实际往返。分别测空目录、稀疏命中、密集命中、Channel 和并发替换。核实新注册类型增加、重复取锁、无关来源遍历、快照复制、JSON 分配和调度各自的影响。分开对照相同完整产品配置和相同条目数、命中数、响应字节的合成负载。不能把第二轮的回退直接归因于锁。
2. **稳定整批替换成本。** 分开测 Search 的全量凭据轮换与 Zahir 的同 ID 资源批量替换。拆分有效输入解析、凭据解析、客户端构造、校验、锁等待与持有、发布、通知和旧实例释放。复核 100 项并行与串行结果方向相反的原因。保护相同配置重放、只改一项和路由切换的收益，额外检查单提供商开销和失败回滚。先复用现有模块，再根据剖析结果选择候选。只有可并行工作占比及资源上限有数据支持时，才对照 Tokio 或 Rayon 的有界并行方案。
3. **减少重复生命周期代码。** 画出 Search、Channel、Fetch、LLM、Generation、Embedding、MCP 的身份来源、构建、保留、准入、撤销、关闭和通知路径。优先复用 `OwnedDelta`、`ResourceSet`、`ResourceLease`、`OwnershipTree`、`ProjectionHost` 和现有调用凭证。核实可独立发现、调用、替换、订阅或管理的子项是否缺少注册。共有逻辑须有至少两个真实调用点支撑，保留各来源的真实差异。迁移后清除旧入口、重复状态、死代码和无收益的试验实现，列出删除位置。独立需求扩展先说明影响并确认。

### 架构和行为边界

- **Everything externally composable is a Capability.** Rust Core 是状态和授权的唯一权威。宿主只适配 I/O 与协议，复杂 UI 归共享 Panel。模型负责推理与恢复，Harness 提供工具与可见错误。保留既有 RPC、Capability 类型、权限和生命周期。避免第二套注册中心。只有选择 DeepSeek 模型时才适用 Flash 系列限制。
- 核实 `namespace`、`facet`、作用域、角色、排序、schema 指纹、分页和旧 cursor、动态状态、错误及脱敏。禁止跨调用者复用授权结果。成员看不到受限资源。操作员可按原契约读取实例状态中的原始 `channel_id`，资源名仍取摘要。发现不触发上游、模型或冷启动副作用。
- 原子边界是一个来源的一次内存发布。配置文件、Vault 与外部服务有各自的提交边界。读者只看到完整旧批或新批，写后读为新批。保留项的身份、版本和健康状态不变。相同输入不换代、不通知。仅改路由不轮换后端。单改只换目标。旧引用和已退役入口拒绝新调用，已准入调用或流持有凭证直至结束。同步锁不得跨 `await`。覆盖同名删除重建、并发撤权、过期、版本耗尽、冲突、候选构造或保存失败、凭据更新中途断开、关闭、丢通知及重载。区分提交前候选失败与已持久化撤权，不能因回滚重新授权失效凭据。
- 保留 Search 具名后端、类型、自动兜底的独立准入，拒绝后不能绕路。有效凭据和私网策略纳入比较，不能仅比较序列化配置。Fetch 保存和测试与直接抓取相区分，保留 DNS 固定。Channel 保留服务、平台、实例及直接和 Legacy 发送的退役保护。LLM 覆盖默认、显式链、故障转移、凭据续期和缓存引用。Generation 主配置与别名共享身份。Embedding 保存与运行分离。MCP 已逐项绑定，核实后复用。内部重试、镜像和传输选项无独立管理需求时不另行注册。

### 工作方式

1. 记录 `main` 实际 SHA、状态和 worktree 列表。确认包含 `45f1641730` 或查明等价变更。以本轮开工时 `main` 的 SHA 为 A，创建 `.worktrees/zahir-provider-pass3`、分支 `refactor/zahir-provider-pass3`，冲突时加新后缀。所有修改、构建、图谱、基线副本、原始数据和临时文件放在新隔离目录。禁止改主工作区或其他任务的工作树。保留第二轮 `.worktrees/zahir-atomic-pass2/.superpowers/` 证据，只读且不要依赖其存在。未经新授权不合并、不推送、不清理他人的文件。
2. 按下方资料先刷新 Graphify，再结合源码核对真实调用链。先给差距表，列出参考实现、Aleph 现状、证据、可复用点、备选方案和代价。由主代理负责集成与复验。实际拆给多个子代理，仅用于真正并行的独立交付、专属环境或专家审查、跨仓库或日志隔离、独立评审。每个写入者单独使用 `.worktrees/` 下的检出，主代理同步推进不冲突的工作。对齐共享契约，核实提交与回执后再集成，失败时报告并负责纠正。
3. 对照两至三种可行方案，写清先连线后扩展的步骤、基准、停止条件和风险。先复现再逐项修改，分离诊断、优化及清理。重大架构或不可逆变更先确认。每个缺陷依次考虑能否用设计消除、用类型或 lint 拦截、通过自动化测试或脚本自验、是否必须写规则。选择成本最低的长期修复，优先落进现有 CI，人工审核放在最后。独立审阅发现的问题要复现、修正并复审。
4. 交付双语设计、计划、实测报告、可复跑脚本、回归用例和最小有依据的生产改动。若效果无法复现，撤掉无收益候选并保留实验与结论。更新 `FEATURE_LOCATOR.md` 及受影响的 reference，刷新图谱，验证本地链接、格式及下列审计。代码与文档冲突时遵循实际代码，最终明确列出差异、修正和遗留项。按路径提交，列出基线、提交、分支、工作树、证据位置、未验证项与限制。区分已改、已测、已提交、已部署。

## English launch prompt

Use `brainstorming`, `poteto-mode` and relevant principle and Superpowers skills. Restate the goal, problem and success criteria before starting. Begin at the actual local `main` SHA, confirm it includes pass 2, and isolate all writes under `.worktrees/zahir-provider-pass3` on `refactor/zahir-provider-pass3` with a fresh suffix if occupied. Preserve existing evidence and worktrees. Obtain approval for this round's design and plan before implementation. Use Chinese for replies, English for code comments and bilingual repository documents. Do not merge or push without further authorization.

Investigate discovery regressions first, then full Search rotation and same-ID replacement, then duplicated lifecycle logic across Search, Channel, Fetch, LLM, Generation, Embedding and MCP. Trace authorization, lock waits, projections, allocations, serialization, actual RPCs and teardown. Separate real catalog growth from equal-output comparisons. Account for scheduling and contention. Reuse existing contracts before extending them. Consider bounded concurrency only with evidence. Preserve provider-specific behavior. Remove obsolete paths after migration. Treat 100× speed and halving production lines as measurable aspirations. Report losses and missed targets.

Rust Core owns state and authorization. Hosts adapt I/O and protocols. Use shared Panel UI and the Capability contract for externally composable operations. Models decide reasoning and recovery. Harness provides tools and visible errors. Use Flash only when choosing DeepSeek. Preserve scopes, member filtering, response shape, identifiers, sorting, pagination, dynamic state, secret redaction, DNS pinning and side-effect-free discovery. Never share authorization across callers or hold a synchronous lock across an await. Atomic publication covers a single source in memory. Keep retained revisions, health and identities, allow admitted work to finish and reject new work on revoked leases. Test complete old or new views, read-after-write, replay, routing, rotation, cancellation, expiry, rollback, failure after persistence, shutdown and same-name recreation. Exercise all actual dispatch paths including fallback, legacy sends, explicit model chains and embedding restart.

Apply the references and acceptance matrix below. Compare designs, distribute genuinely independent work and reviews to multiple subagents with separate writable checkouts, and verify their results personally. Reproduce failures before fixing them. Prefer design, types, lint and executable CI regression checks to rules or manual review. Confirm major or irreversible changes. Commit the smallest supported changes, tests, reproducible scripts and bilingual evidence. Update references and Graphify, report discrepancies, failures, limitations, exact revisions and local evidence locations.

## 资料与入口 / Required references and entry points

- [仓库约定 / Repository rules](../../../AGENTS.md) · [子系统路由 / Routing](../../reference/SUBSYSTEM_ROUTING.md) · [架构红线 / Redlines](../../reference/REDLINES.md) · [功能定位 / Feature locator](../../reference/FEATURE_LOCATOR.md) · [架构 / Architecture](../../reference/ARCHITECTURE.md) · [网关 / Gateway](../../reference/GATEWAY.md) · [能力设置 / Capability settings](../../reference/CAPABILITY_SETTINGS.md)
- [模块化研究 / Modularization](../../research/aleph_modularization_plan.md) · [Capability 原则 / Capability principle](../../research/Everything-externally-composable-is-a-Capability.md)
- [第二轮设计 / Pass 2 design](../specs/2026-12-12-zahir-provider-granularity-design.md) · [实施计划 / Plan](../plans/2026-12-12-zahir-provider-granularity.md) · [完整验收 / Results](../runs/2026-12-12-zahir-provider-granularity.md) · [早期注册 / Registration](../runs/2026-12-12-zahir-registration.md)
- [发现性能 / Discovery](../runs/2026-12-12-zahir-discovery-performance.md) · [响应与替换 / Wire and replacement](../runs/2026-12-12-zahir-wire-and-replacement.md) · [历史实验 / Prior experiments](2026-12-12-zahir-discovery-performance.md) · [受控锁交错 / Controlled contention](2026-12-12-zahir-discovery-lock-contention.md)。历史资料仅用于实验设计，分支、路径和基线按本轮确定。 / Reuse the historical methods with the current branch, paths and baseline.
- [Registry](../../../src/capability/provider_registry.rs) · [Ownership](../../../src/capability/ownership.rs) · [OwnedDelta](../../../src/capability/owned_resource.rs) · [ResourceSet](../../../src/capability/resource_set.rs) · [Facade](../../../src/capability/zahir_facade.rs) · [Projection](../../../src/capability/projection_host.rs) · [Describe](../../../src/gateway/handlers/capabilities.rs)
- [Search](../../../src/search/handle.rs) · [Fallback](../../../src/search/registry.rs) · [Channel](../../../src/gateway/channel_registry.rs) · [Fetch](../../../src/gateway/handlers/fetch_config/source.rs) · [LLM](../../../src/thinker/llm_binding.rs) · [Generation](../../../src/generation/registry.rs) · [Embedding](../../../src/gateway/handlers/embedding_providers.rs) · [MCP](../../../src/mcp/manager/provider_resources.rs)
- [Discovery probe](../../../src/gateway/handlers/capabilities/resource_probe/discovery.rs) · [Delta probe](../../../src/gateway/handlers/capabilities/resource_probe/provider_delta.rs) · [Paired measurement](../../../scripts/measure_resource_discovery.py) · [Diagnostic patch](../../../scripts/resource_discovery_trace.patch) · [Dual transport](../../../qa/zahir_provider_dual.py) · [Channel RPC](../../../qa/channels/measure_channel_discovery.py) · [Search catalogue](../../../qa/web_search/drive_catalogue.py) · [IPC and network example](../../../qa/auto_mode_dual.py)

按系统检查参考根目录，先确认挂载和真实 SHA。Linux 上次的实际挂载为 `/home/zou/mnt/Github/`。只读提取相关子树到隔离目录再刷新 `graphify-out/`，不修改参考仓库。 / Verify mounts and current SHAs. Index isolated copies and leave the originals unchanged.

| 系统 / OS | 参考根目录 / Roots |
|---|---|
| macOS | `/Volumes/TBU4/Github/` |
| Windows | `T:\Github\` |
| Linux | `/home/zou/mnt/macmini/TBU4/` 或其 `Github/` 子目录，另查 `/home/zou/mnt/Github/` |

| 参考 / Reference | 上轮版本 / Previous SHA | 核查 / Inspect |
|---|---|---|
| Cordis | `62a4329` | `cordis/packages/core/src/fiber.ts` 生命周期撤销 / Disposal |
| Pi Durable | `8d91521bf` | `pi/packages/durable/src/harness/registry.ts` 快照校验与发布 / Validate and publish |
| DeepSeek Harness + Cordis | `da0d984253` | `deepseek-harness/packages/web/web/src/index.ts` 提供商安装与撤回 / Provider effects |

## 历史线索 / Historical observations

下表为第二轮的毫秒数。A 为 `0960cf194f`，B 为 `54b2b5a3f3`，不是第三轮基线。上一轮五对并行，组内交替且同机有其他编译，不能据此定因。 / Historical milliseconds only. Five pairs shared a busy host. Rebuild the current baseline before drawing conclusions.

| 场景 / Case | 指标 / Metric | A | B |
|---|---|---:|---:|
| sparse/describe | p95 | 0.2266 | 0.6020 |
| dense/describe | p95 | 12.0590 | 14.6187 |
| channels/describe | p95 | 3.6437 | 4.6262 |
| during_write/replace | p95 | 29.8756 | 56.2775 |
| Search 100 全换 / full rotation, parallel | p50 | 473.689 | 617.118 |
| Search 100 全换 / serial repeat | p50 | 461.654 | 448.428 |
| Search 1,000 重放 / replay | p50 | 4,966.334 | 16.012 |
| Search 1,000 单改 / one edit | p50 | 5,277.226 | 27.222 |

第二轮变更路径的产品 Rust 从 49,337 增至 52,478 行。审计两侧均有 667 项文档失败、24 条提示和 `SubAgentTreeUpdate` 缺生产者。完整 Core 测试构建曾超出 19 GiB 机器容量。最终定向程序 306 通过、7 忽略，另一个早期版本 880 通过、6 忽略。第三轮重新运行并按版本分开报告，不把历史数字算作当前通过。 / Pass 2 production lines grew by 6.37%. Recheck audit debt and memory constraints. Never combine results from different binaries into a claim about one revision.

## 执行和验收 / Execution and acceptance

1. **先冻结基线。** 按开工 SHA 建立隔离 A 和候选 B。记录系统、CPU、内存、工具链、编译参数、探针版本和机器负载。先完成构建，再运行基准。A、B 使用相同输入、凭据夹具、权限、CPU 限额、构建配置和预热。每轮独立进程及私有 HOME、ALEPH_HOME、配置、Vault 和端口。保留 Cargo 与 Rustup 可执行环境。禁止访问真实账户和外部收费上游。 / Freeze the actual start SHA. Use matched builds, isolated homes, synthetic secrets and local fixtures. Separate compilation from timing.
2. **先归因。** 无插桩、诊断和真实服务分开。只在临时副本验证诊断补丁适用性。沿用受控锁实验的三种交错，用有界同步和事件证明顺序，单独记人为暂停，不能靠 sleep 推断。逐样本记录读写锁等待与持有、扫描条目、构造和序列化、分配次数与字节、CPU、峰值 RSS、吞吐及输出等价性。按样本合计非重叠耗时再取分位数。记录已发布实例变化和实际构造次数，避免把指针变化当分配量。 / Separate diagnostics from uninstrumented measurements. Prove ordering with bounded synchronization. Measure allocations, actual constructions, waits and output equality independently.
3. **对照。** 覆盖 Search 1、100、1,000 项的重放、切换默认、单改、全换、并发读写。保留发现矩阵的空、稀疏、密集、频道、无写入、双读和同 ID 替换。每项预热 5 次、采样 30 次，至少 5 对串行交替 AB/BA。另测受控并发，结果分列。关键读锁长尾沿用锁竞争实验，在优化构建争取至少 20 对、每侧 600 样本，报告样本不足。列 p50/p95/p99、每对范围与胜数、错误、通知、版本、完整快照、加速比和反向结果。按开工时事先写明的标准与独立复测判定。若只是转移等待、波动淹没收益或授权退化，撤回相关候选。 / Alternate independent AB/BA pairs. Separate sequential and parallel loads. Publish counts, distributions, uncertainty, regressions and independent repeats. Reject candidates that move costs or weaken correctness.
4. **真实路径。** 同一 Core 网络关闭启动，无须等待端口，Desktop IPC 启用 `gateway:network`，配对 Gateway WebSocket，IPC 与操作员、成员并发读取，再关闭网络确认 IPC 仍工作。每侧至少 5 轮，记录各 200 组比较，操作员响应一致、成员受限条目为零、上游连接为零。保留 Gateway `config.patch` 的策略回执检查。分别跑两条通道的目录脚本，真实 Channel RPC 另列。 / Run five offline-online-offline cycles per arm with both transports on one Core. Require matching operator results, zero restricted member rows and zero upstream effects.
5. **验收。** 优先原生构建和测试。资源有限时串行执行，记录中止原因并拆分验证，保留生产代码和断言。按提交标记每组结果，区分通过、失败、忽略和未执行。按同一变更路径、相同分类统计两侧生产 Rust、测试、脚本和文档的新增、删除与净变化。审计按失败名称逐条对照。 / Use native tests first. Record limits and revision-specific results. Compare line counts on the same paths, separating tests and documentation. Diff audit findings by name.

### 命令入口 / Command starters

在新隔离检出运行。先核对当前脚本参数和依赖。Graphify 本机命令失效时可用 `uvx --offline --from graphifyy graphify update . --no-cluster`。各版本独立构建并保留实际可执行文件路径，下面的环境变量由本轮设置。`qa/zahir_provider_dual.py` 的 `--baseline` 仅适用于第二轮之前的旧语义，第三轮 A、B 均不加。`measure_resource_discovery.py` 继承进程环境且只对 B 强校验换代计数，须为每次运行提供独立临时 HOME，并对 A 的相同不变量补校验。`$EVIDENCE/paired` 应为新目录。 / Run inside isolated checkouts. Capture paths from fresh builds. Both arms already have pass 2 semantics, so omit the legacy baseline switch.

```bash
graphify update . --no-cluster
cargo test --locked -j 1 -p aleph-protocol --lib
cargo test --locked -j 1 -p alephcore --lib --no-run --message-format=json
cargo test --locked -j 1 -p alephcore --lib -- capability:: search:: gateway::channel_registry fetch_config thinker:: providers::failover generation::registry generation_providers embedding_manager embedding_providers --test-threads=1
cargo test --locked -j 1 -p alephcore --bin aleph-server -- memory_lifecycle_tests
cargo test --locked -j 1 -p alephcore --example zahir_projection_probe
cargo build --locked -j 1 -p alephcore --bin aleph-server
python3 scripts/measure_resource_discovery.py "$EVIDENCE/paired" --providers --pairs 5 --binaries "$A_LIB_TEST" "$B_LIB_TEST"
python3 qa/zahir_provider_dual.py "$A_SERVER" "$EVIDENCE/a-dual"
python3 qa/zahir_provider_dual.py "$B_SERVER" "$EVIDENCE/b-dual"
bash qa/web_search/run.sh catalogue desktop
bash qa/web_search/run.sh catalogue gateway
python3 qa/channels/measure_channel_discovery.py --server "$A_SERVER" --namespace aleph/gateway/channels
python3 qa/channels/measure_channel_discovery.py --server "$B_SERVER" --namespace aleph/gateway/channels
python3 scripts/capability_wiring_audit.py
python3 scripts/rpc_wiring_audit.py
python3 scripts/tool_wiring_audit.py
python3 scripts/doc_wiring_audit.py
python3 scripts/event_wire_audit.py
git diff --check "$BASE_SHA" HEAD
git diff --check
```
