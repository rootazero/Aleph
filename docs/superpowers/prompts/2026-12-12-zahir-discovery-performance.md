# 下一会话启动提示词 / Next-session prompt

## 中文

请从本地 `main` 开始，调查并优化 Aleph 的 Zahir 大规模 Resource 发现路径。目标是降低 `capabilities.describe` 的真实延迟和分配成本，同时保持现有权限、生命周期和 RPC 契约。先用自己的话重述目标和待验证的问题，再按 `poteto-mode` 和仓库约定执行。用中文汇报，英文代码注释，双语文档。

1. 记录 `main` 的实际 SHA 和工作区状态，在 `.worktrees/zahir-discovery-perf` 新建独立分支 `codex/zahir-discovery-perf`。若名称已占用，选新后缀。保护已有改动。阅读下方参考文件，刷新相关范围的 Graphify 图谱，文档与实现冲突时以当前代码为准并记录偏差。沿用 Rust Core 的状态和授权权威。范围限于发现路径，保留四种模式、路由器和 Harness 的现有行为。
2. 先复现，再归因。上一轮在 macOS arm64 未优化 test profile 上用 1,000 个合成 Search Resource 测得发现 p50 从 14.346 ms 到 14.278 ms，五轮范围重叠。`resource_timings` 计到 `describe_mounted` 构造 RPC 响应，包含 JSON 值转换，未计最终字节序列化和传输。这是历史对照。请在当前机器和提交重新测量，不假定瓶颈。保留可重跑的测量脚本和原始结果位置。
3. 最小化测试插桩，分别测量目录扫描与过滤、所有权检查、描述符复制和排序、Channel 状态关联、schema 与 wire descriptor 构造、JSON 值转换。将最终字节序列化及真实 RPC 往返独立报告。用采样或计数器核实 CPU、分配和锁等待。记录检查条目数、返回行数和响应字节数。避免嵌套计时重复相加，用无插桩版本复核总耗时。
4. 先跑原探针，再用相同目录对比全量命中、少量命中、零命中、并发读与同 ID 替换。把编译与计时分开。相同硬件、profile、输入和并发度下至少五轮交替 AB/BA，报告预热、样本量、p50、p95、各轮范围和旧值除以新值。用优化构建复核候选方案，分表报告。先写判定标准，若波动覆盖收益就停止宣称提速。100 倍和代码减半是愿景，按实测交付。
5. 用证据比较保留现状和最小改动。若耗时集中在结果构造，先验证减少复制或重复转换。若主要是扫描，再验证缩小候选集。只有授权检查成为主因时才研究批量校验。检查写入代价、内存和失效成本。先展示数据和方案，重大架构变化按仓库要求确认。没有可靠收益就保留测量工具与结论，撤掉无收益的实验代码。
6. 先写会暴露回归的行为测试。逐项对照内容、排序、schema 指纹、可见性、角色、命名空间、facet、动态状态和原有 cursor 语义。覆盖撤销后不可见、旧租约失效、同 ID 重装、迟到撤回、版本耗尽、关闭、冲突回滚和并发读取完整批次。禁止跨调用者复用授权结果，不跨 await 持有同步锁。把断言放在计时区间外，补查每个规模的事件数及撤回后结果。验证初始冲突不改变版本、不残留前项、原冲突项仍可解析。
7. 重跑下方检查和真实服务器夹具，按失败名称与本轮基线对照。提交有依据的最小改动、回归测试、可复跑基准和双语实测报告。行为或入口变化时同步校订参考文档。汇报证据、限制、净代码变化、提交和工作区状态。未经要求不合并、不推送。

## English

Start from local `main`. Measure and reduce Zahir Resource discovery latency and allocations without changing authorization, lifecycle or RPC behavior. Restate the goal first. Use poteto-mode, record the exact starting SHA and create a fresh branch under `.worktrees/`. Read the references below, refresh the scoped graph and verify the current code. Leave modes, routing and the Harness alone.

The previous unoptimized arm64 run for 1,000 synthetic Search resources moved from 14.346 to 14.278 ms p50 with overlapping ranges. It ended at RPC response construction. Measure final serialization and transport separately. Reproduce the baseline, then attribute time, allocations and lock waits to filtering, ownership, copying, sorting, live Channel joins, schema construction and JSON conversion. Cross-check uninstrumented totals. Track input, output and bytes.

Compare dense, sparse and empty results plus concurrent reads and replacement. Alternate at least five matched pairs. Report warmups, sample counts, p50, p95, ranges and ratios by profile. Verify optimized builds separately. Define the decision rule up front. Keep only measured improvements after checking memory, write costs and invalidation. Present the data before major architecture decisions. If results are inconclusive, retain the reproducible investigation and remove unsuccessful experiments.

Test exact output, role and scope isolation, cursor semantics, revocation, stale leases, replacement, repeated withdrawal, exhaustion, close, atomic reads and conflict rollback. Check event counts, empty results after withdrawal and incumbent survival outside timed regions. Never share caller authorization results or hold synchronous locks across await. Run real fixtures, compare failures to this session's baseline and commit the focused changes with tests, measurement tools and a bilingual report. Update affected references. Report limits and commits. Leave merging and publishing to the user.

## 必读与定位 / References and entry points

- [上轮实测与已知失败 / Evidence and known failures](../runs/2026-12-12-zahir-registration.md) · [设计与不变量 / Design and invariants](../specs/2026-12-12-zahir-resource-registration-design.md)
- [子系统路由 / Routing](../../reference/SUBSYSTEM_ROUTING.md) · [架构红线 / Redlines](../../reference/REDLINES.md) · [功能定位 / Locator](../../reference/FEATURE_LOCATOR.md) · [Capability Plane](../../reference/ARCHITECTURE.md) · [Capability 理念 / Rationale](../../research/Everything-externally-composable-is-a-Capability.md)
- [RPC 与编码 / RPC and encoding](../../../src/gateway/handlers/capabilities.rs) `describe_mounted`, `wire_descriptor`, `encode_descriptions` → [ProjectionHost](../../../src/capability/projection_host.rs) → [ZahirFacade](../../../src/capability/zahir_facade.rs) `describe_owned_resources`, `owned_resource_visible` → [ProviderRegistry](../../../src/capability/provider_registry.rs) `map_entries` + [OwnershipTree](../../../src/capability/ownership.rs) `registration_generation`.
- [资源类型 / Resource types](../../../src/capability/owned_resource.rs) · [Resource 探针 / Probe](../../../src/gateway/handlers/capabilities/resource_probe.rs) · [Tool 对照 / Control](../../../examples/zahir_projection_probe.rs)
- [Channel RPC](../../../qa/channels/measure_channel_discovery.py) · [授权 / Authorization](../../../qa/gateway_authorization.py) · [网络实时切换 / Live switching](../../../qa/gateway_network_live.py)

## 起跑命令 / Baseline commands

在新工作树根目录运行。真实进程所需的服务器和伴随程序见实测报告，飞书测试需要独立的受信安装。 / Run from the new worktree. See the report for server and companion fixtures. Feishu needs a disposable trusted install.

```bash
export CARGO_TARGET_DIR="$PWD/target" CARGO_PROFILE_TEST_DEBUG=0 RUST_MIN_STACK=33554432
cargo test --locked -p alephcore --lib -- resource_timings --ignored --nocapture --test-threads=1
cargo test --locked -p alephcore --lib -- capability::zahir_facade capability::ownership capability::provider_registry capability::projection_host gateway::handlers::capabilities gateway::channel_registry search::handle --test-threads=1
cargo test --locked -p alephcore --example zahir_projection_probe
python3 scripts/capability_wiring_audit.py
```
