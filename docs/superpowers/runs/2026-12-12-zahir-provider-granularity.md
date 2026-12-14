# Zahir 提供商独立注册验收 / Verification of provider lifetimes in Zahir

基线 `0960cf194f`。对照[设计](../specs/2026-12-12-zahir-provider-granularity-design.md)和[实施计划](../plans/2026-12-12-zahir-provider-granularity.md)。[功能索引](../../reference/FEATURE_LOCATOR.md)列出入口，[架构说明](../../reference/ARCHITECTURE.md)列出命名空间。

The baseline is `0960cf194f`. The links above point to the approved design, implementation plan, entry points and resource namespaces.

## 参考实现与取舍 / Reference implementations and decisions

| 代码 / Source | 原有缺口 / Gap | Aleph 中的选择 / Decision |
|---|---|---|
| Cordis `62a4329`, `packages/core/src/fiber.ts` | 旧引用能比注册活得更久。 / A cached reference can outlive registration. | 在实际调用时检查租约，已准入的请求持有凭证至完成。 / Check leases at dispatch and hold admission through completion. |
| Pi Durable `8d91521bf`, `packages/durable/src/harness/registry.ts` | 分步提交会暴露部分更新。 / Publishing entry by entry could expose intermediate state. | 在所有权写锁内校验保留、撤回和新增，提交后通知。 / Check retained, withdrawn and new bindings under the ownership write lock, then notify after commit. |
| DeepSeek Harness `da0d984253`, `packages/web/web/src/index.ts` | 来源按整组换代，自动兜底绕开逐项准入。 / Replacing a whole source invalidated its peers. Fallback bypassed per-provider checks. | 按有效输入复用实例，单独注册自动兜底，直接抓取沿用 DNS 固定。 / Reuse instances with equal effective inputs, register fallback separately and preserve DNS pinning for direct fetch. |

参考项目按指定目录提取并用 Graphify 定位后核读源码。对照只衡量 Aleph 两个版本。 / Graphify indexed selected reference subtrees for source inspection. All performance comparisons are between Aleph revisions.

## 改动和删除 / Changes and removals

- [注册表](../../../src/capability/provider_registry.rs)删除省略保留项的兼容入口。[资源集合](../../../src/capability/resource_set.rs)管理租约、运行中调用和退役。[Search](../../../src/search/handle.rs)移除整批重签，比较解析后的凭据和后端实际使用的网络策略，路由变化与实例换代分离。 / The registry requires an explicit delta. ResourceSet owns leases and retirement. Search compares resolved credentials and relevant network policy, separating route edits from provider replacement.
- [Channel](../../../src/gateway/channel_registry.rs)保留服务、平台和实例三个层级，退役中的直接发送与 Legacy 发送均拒绝新请求。旧资料只写服务且声称发现不含实例 ID。基线已有摘要资源名和操作员可见的原始 `provider_status.channel_id`。已校正[网关说明](../../reference/GATEWAY.md)和[设置说明](../../reference/CAPABILITY_SETTINGS.md)。 / Channel rejects new direct and legacy sends during retirement. Earlier documentation overlooked the existing hashed instance names and raw IDs in operator status. The gateway and settings references now distinguish service, platform and instance.
- [LLM](../../../src/thinker/llm_binding.rs)把实际实例和调用资格绑定，合并[创建和编辑](../../../src/gateway/handlers/providers/handlers.rs)的重复写入路径。[Generation](../../../src/generation/registry.rs)按主配置注册，删除时同步清理同名旧映射。[Embedding](../../../src/gateway/handlers/embedding_providers.rs)区分保存和运行。 / LLM binds admission to actual instances and shares the create/update write path. Generation uses primary names and removes shadowed legacy entries. Embedding separates saved and live entries.

[MCP](../../../src/mcp/manager/provider_resources.rs) 已经逐项绑定资源、资源模板和提示词，保留原机制。内部重试、同义别名和传输选项共享上层生命周期。平台类型表示可配置，实例状态才说明是否正在运行。[Fetch 配置](../../../src/gateway/handlers/fetch_config/source.rs)只承载保存和测试，直接抓取不会将网址转发给这些提供商。

MCP already binds resources, templates and prompts individually. Retries, aliases and transport options share their parent's lifetime. A platform entry describes configuration support. Its instances carry runtime status. Saved Fetch entries support configuration and tests. Direct fetch keeps the URL on the existing pinned transport.

原子性限于一个来源的一次内存发布。配置、Vault 和外部服务各有提交边界。已准入的调用可以完成，撤销阻止后续调用。 / Atomicity covers one in-memory source publication. Configuration, vault and external services have their own commit boundaries. Revocation blocks new calls while admitted work may finish.

## 实际更新代价 / Measured update cost

Linux x86_64，Core i9-13900H，19 GiB RAM，Rust 1.99.1。A 为基线，B 为 `54b2b5a3f3`，之后 `b1296045ef` 和 `8cb99d701b` 调整策略回执和测试。两边使用同一个[探针](../../../src/gateway/handlers/capabilities/resource_probe/provider_delta.rs)和未优化测试构建，关闭调试信息和增量编译。探针构造 Tavily 实例，使用本地凭据，无上游请求。计时覆盖 `SearchHandle::apply_config`，不含持久化。每个规模和场景每边跑五组，每组预热 5 次、采样 30 次。五组并行，每组固定两个逻辑 CPU，组内顺序 AB、BA、AB、BA、AB。其他工作树同时编译，耗时受共享负载影响。

Both arms used the same probe, local Tavily credentials and unoptimized test builds without debug information or incremental compilation. A is the baseline. B is `54b2b5a3f3`, before the policy receipt and fixture fixes. Timing covers in-memory apply only. Five pairs ran concurrently on separate two-CPU sets, alternating which arm ran first. Each cell pools 150 observations after five warmups per pair. Other builds shared this machine.

下表单位为毫秒。倍率取中位数 A/B，末列为 B 中位数更低的组数。`noop` 重放配置，`single` 轮换一个密钥，`all` 轮换全部密钥，`concurrent` 在并发读取时轮换一个密钥，`reads ×3` 是该轮三次目录读取总耗时。

Times in milliseconds. The ratio uses pooled medians. Wins count pairs with a lower B median. The cases replay a configuration, rotate one key, rotate all keys, or rotate one key alongside a reader. The last row per size sums the three reads per concurrent update.

| 数量 / N | 操作 / Case | A p50 | B p50 | A p95 | B p95 | A/B | 胜 / Wins |
|---:|---|---:|---:|---:|---:|---:|---:|
| 1 | noop | 4.3992 | 0.0498 | 7.0864 | 0.1392 | 88.32× | 5/5 |
| 1 | single | 6.1116 | 6.4230 | 7.4566 | 9.2269 | 0.95× | 1/5 |
| 1 | all | 6.4806 | 6.7427 | 7.6742 | 9.2890 | 0.96× | 2/5 |
| 1 | concurrent | 6.2024 | 5.7034 | 11.8086 | 12.4301 | 1.09× | 2/5 |
| 1 | reads ×3 | 0.1087 | 0.1172 | 0.1597 | 0.2299 | 0.93× | 2/5 |
| 100 | noop | 490.5749 | 2.0236 | 641.0013 | 2.7797 | 242.42× | 5/5 |
| 100 | single | 523.7732 | 9.0457 | 713.7734 | 11.7247 | 57.90× | 5/5 |
| 100 | all | 473.6889 | 617.1183 | 613.6973 | 771.1590 | 0.77× | 0/5 |
| 100 | concurrent | 491.7937 | 8.6879 | 602.8763 | 15.4308 | 56.61× | 5/5 |
| 100 | reads ×3 | 1.3479 | 1.3295 | 7.5272 | 4.8539 | 1.01× | 2/5 |
| 1000 | noop | 4966.3336 | 16.0120 | 6029.0701 | 27.1151 | 310.16× | 5/5 |
| 1000 | single | 5277.2260 | 27.2222 | 6681.0835 | 41.7773 | 193.86× | 5/5 |
| 1000 | all | 5989.9484 | 5551.6614 | 8368.4547 | 7795.5930 | 1.08× | 2/5 |
| 1000 | concurrent | 6630.9843 | 37.3546 | 8911.6321 | 60.3164 | 177.51× | 5/5 |
| 1000 | reads ×3 | 19.9653 | 15.5913 | 73.0313 | 42.0197 | 1.28× | 5/5 |

每边 1,800 次实测更新，实例更换和描述符版本变化均为 660,600 → 166,050，目录通知 1,800 → 1,350，失败 0 → 0。无变化时原来每次替换 N 个实例并通知一次，现在均为零。只改一个时从 N 降为 1，全部替换时仍为 N。用 `Arc::ptr_eq` 统计最终实例更换，不能据此计算临时对象分配。每边 1,350 次并发读取均等于完整旧版或新版。100× 仅在部分工作负载达到，不能外推到查询或网络延迟。

Across 1,800 measured updates per arm, instance replacements and revision changes each fell from 660,600 to 166,050. Notifications fell from 1,800 to 1,350 with zero errors. Replay replaces zero peers, one edit replaces one, and full rotation replaces all. Pointer identity counts published replacements, excluding temporary allocations. All 1,350 concurrent reads per arm matched a whole old or new snapshot. Only some workloads reached 100×. The measurements do not cover query or network latency.

100 项全量替换在并行测量中五组均退化。补测用同一对二进制只运行 `provider_delta_matrix`，固定 CPU 4、5，五对串行交替。每次收齐规模 100 的全量替换第 35 条记录后停止，单独复核行数、换代、通知和错误。另有编译负载，未隔离整机。各 150 次，中位数 461.654 → 448.428 ms，p95 513.953 → 513.048 ms，候选胜 3/5。两轮方向不一致，不能确认稳定改善或把差异归因于某个代码路径。

All five concurrent pairs regressed on full replacement at 100. A follow-up ran the same binaries one at a time on CPUs 4 and 5, alternating order over five pairs. Each process stopped after the 35th full replacement at size 100. Sample counts, rotations, notifications and errors were checked separately. Other compilation still ran. With 150 measured operations per arm, median was 461.654 → 448.428 ms and p95 was 513.953 → 513.048 ms. B won 3/5 pairs. This does not establish a stable gain or isolate the cause.

原有[发现探针](../../../src/gateway/handlers/capabilities/resource_probe/discovery.rs)也有回退。下列为相同五组运行中的样本，单位为毫秒。返回行数和字节数对照检查通过。 / Existing discovery probes also showed regressions. Selected results from the same five pairs follow in milliseconds. Row and response size checks passed.

| 操作 / Case | A p50 | B p50 | A p95 | B p95 | 胜 / Wins |
|---|---:|---:|---:|---:|---:|
| channels/describe | 2.0340 | 2.1972 | 3.6437 | 4.6262 | 3/5 |
| dense/describe | 7.4443 | 7.4887 | 12.0590 | 14.6187 | 3/5 |
| sparse/describe | 0.1543 | 0.2105 | 0.2266 | 0.6020 | 1/5 |
| empty/serialize | 0.0050 | 0.0082 | 0.0110 | 0.0201 | 0/5 |
| during_write/replace | 16.4412 | 26.2550 | 29.8756 | 56.2775 | 2/5 |

## 复测 / Reproduction

基线单独检出，将候选的 `provider_delta.rs` 复制到同路径并在 `resource_probe.rs` 加入 `mod provider_delta;`。仅移植测量模块。两边分别构建，保存各自的库测试与服务二进制，使用独立的 HOME 和 ALEPH_HOME。以下命令默认串行跑五对，已有相同格式的日志时可以省去 `--binaries` 和两个路径重新统计。

Copy just the provider delta probe to the same location in a baseline checkout and declare the module as above. Build each revision separately and preserve both test and server binaries. Use isolated home directories. The standard driver below runs pairs sequentially. Omit the binary option and its two arguments to analyze existing logs.

```bash
cargo test --locked -j 1 -p alephcore --lib --no-run --message-format=json
cargo build --locked -j 1 -p alephcore --bin aleph-server
python3 scripts/measure_resource_discovery.py .superpowers/measure --providers --pairs 5 \
  --binaries .superpowers/base-lib .superpowers/next-lib
python3 qa/zahir_provider_dual.py .superpowers/base-server .superpowers/base --baseline
python3 qa/zahir_provider_dual.py .superpowers/final-server .superpowers/final
bash qa/web_search/run.sh catalogue desktop
bash qa/web_search/run.sh catalogue gateway
```

## 服务与调用验收 / Service and dispatch verification

以下服务使用原生 Cargo 编译，候选为 `8cb99d701b`，关闭增量和调试信息，候选 Core 编译单元设为 512。两边各用五个独立的临时目录运行[双通道脚本](../../../qa/zahir_provider_dual.py)。同一个 Core 先用 Desktop IPC 启动，网络保持关闭。通过 IPC 开启 Gateway，再并发比较 IPC、操作员及成员的 WebSocket 返回。最后停用网络并用 IPC 复查。每轮包含十个状态和 40 组并发读取。

The native Cargo server builds use separate homes, no debug information or incremental compilation, and 512 code generation units for the candidate Core. Each run starts offline, enables Gateway over IPC, compares Desktop IPC and two WebSocket scopes concurrently and verifies IPC after network shutdown. The driver covers ten stages with 40 concurrent comparisons per run.

| 观察 / Observation | 基线 / Baseline | 候选 / Candidate |
|---|---:|---:|
| 离线 → 联网 → 离线 / Network sequence | 5/5 | 5/5 |
| IPC 与操作员响应相同 / Matching operator results | 200/200 | 200/200 |
| 成员可见受限条目 / Restricted rows visible to members | 0 | 0 |
| 触发上游连接 / Upstream connections | 0 | 0 |
| Browser 和 Terminal 补丁误报 Spend / Patches also reporting Spend | 10/10 | 0/10 |
| 初始目录中的 Search 类型 / Search types | 0 | 9 |
| Channel 平台类型 / Channel platform types | 0 | 19 |
| 桌面和 Gateway 目录脚本 / Desktop and Gateway catalogue checks | 7 + 4 | 7 + 4 |

五次的版本轨迹在各自组内一致。下表展示切换默认项、原样重放、只编辑 alpha、删除 alpha 和重载时 **beta** 的版本。两次运行的初始版本无须相等。 / The revision sequences match within each arm across five runs. The tracked peer is **beta**. The starting revisions may differ between arms.

| 版本 / Revision | 初始 / Initial | 切换 / Route | 重放 / Replay | 修改 / Edit | 删除 / Delete | 重载 / Reload |
|---|---:|---:|---:|---:|---:|---:|
| A | 9 | 11 | 12 | 13 | 14 | 17 |
| B | 10 | 10 | 10 | 10 | 10 | 10 |

`config.patch` 由配对的 Gateway 操作员调用。本地 Desktop IPC 未挂载此方法。 / The paired Gateway operator calls `config.patch`. Desktop IPC does not mount that method.

候选 alpha 仅在编辑时从 10 升到 12，删除时消失。禁用的频道实例创建与删除期间，其他项保持不变。测试覆盖本机 Linux，未连接外部托管服务，也未运行 macOS 专属的 iMessage 本地传输。

Candidate alpha advanced from 10 to 12 on edit and disappeared on deletion. Adding and deleting a disabled channel left all peers unchanged. The Linux tests did not contact hosted providers or exercise the macOS-only local iMessage transport.

## 验证范围与代价 / Coverage and costs

- 协议库原生测试从 459/459 增至 460/460。原生服务端 `memory_lifecycle_tests` 通过 2/2，示例 `zahir_projection_probe` 通过 8/8。 / Native protocol tests increased from 459 to 460 passing. The server lifecycle filter passed both tests and the projection example passed all eight.
- 最初的定向库测试通过 1,176 项，失败 10 项，忽略 13 项。补丁细分策略路径，避免更新 Browser 或 Terminal 时误报相邻的 Spend 策略。测试夹具补齐凭据、有效 Webhook 路径和启动条件，隔离配置目录。源码检查随模块位置读取角色表。 / The first focused run had 1,176 passes, 10 failures and 13 ignored tests. The patch now acknowledges the requested policy without reapplying siblings. Fixtures supply credentials, a valid Webhook path and launch conditions, isolate home directories and read the role table relative to its module.
- 缩小复验范围后通过 305 项、失败 1 项、忽略 7 项。剩余问题是 Core 通过测试模块导入浏览器角色表，旧路径使扫描器忽略整份文件。用真实扫描器复现失败后直接扫描编译时嵌入的提供商源文件，保留字面量断言。浏览器提供商原生测试 9/9 通过。 / The smaller rerun passed 305 tests, failed one and ignored seven. Core imports the browser role table through a test module. The old path excluded the entire source. The scanner now reads the embedded provider file, keeping its literal assertions. The isolated reproduction failed before the fix and passed afterwards. All nine native browser role tests passed.
- 本机未能构建完整 Core 库测试程序。编译触及内存和交换空间保护。定向构建使用 Cargo 的依赖和测试参数，在隔离副本中保留全部生产代码，保留 121 个目标文件的测试并屏蔽其他文件中 21,036 个测试属性。 / Local memory and swap limits prevented a full Core library test build. The focused copy used Cargo's dependencies and test arguments with all production code, preserving tests in 121 selected files and disabling 21,036 unrelated test attributes.
- 最终分两组对照原始 1,199 个用例名，交集为空，并集完整。用 `40d1ac69c4` 构建的定向程序复验 313 项，306 通过、7 忽略，原先失败的十项全部通过。其余 886 项用 `54b2b5a3f3` 测试程序按完整名称重跑，880 通过、6 忽略。后者早于策略回执修改，未在最终版本整体重跑。13 个忽略项中，三个目录探针单独实测，其他涉及外部服务、配套程序或单独基准。 / The two rerun lists partition the original 1,199 names without gaps or duplicates. The final focused build at `40d1ac69c4` passed 306 with seven ignored, including passes for all ten initial failures. Replaying the other 886 exact names on the earlier `54b2b5a3f3` binary yielded 880 passes and six ignored. Those results predate the policy receipt fix. Three ignored directory probes ran separately. Others cover external services, companion installations or separate benchmarks.
- 两侧的 Capability、RPC 和工具连线检查均通过。事件检查均报告 `SubAgentTreeUpdate has no production producer`。文档检查均为 667 项失败、24 条提示，逐条对照没有新增。改动的 Rust 文件通过 Rustfmt，Git 空白检查通过。 / Capability, RPC and tool audits passed on both sides. The same missing event producer and the same 667 documentation failures and 24 advisories remain. Changed Rust files passed formatting checks and the diff passed whitespace checks.

Graphify 最终扫描得到 178,169 个节点、420,150 条边。46 个 SQL 文件因缺少解析器未抽取。图谱用于定位，结论以源码与执行回执为准。 / The final Graphify scan reported 178,169 nodes and 420,150 edges. A missing parser excluded 46 SQL files. The graph supported navigation, with findings checked against source and execution logs.

本地回执位于隔离检出的 `.superpowers/`。主要文件为 `paired/`、`serial.log`、`{base,final}-pol{1..5}/receipt.json`、`suite-full{4,12,14}.log`、`suite-other.log`、`native10.log` 和 `extra10.log`。 / These local receipts remain in the isolated checkout, outside version control.

### 代码量 / Line counts

以交付前的 `40d1ac69c4` 为准，不含本报告。相对基线，89 个文件新增 9,781 行，删除 2,231 行。下表统一比较两侧的变更路径，缺失文件计零。Rust 以 Tree-sitter 识别测试属性、测试模块和独立测试文件，其他物理行计入产品，包含空行和注释。 / Counts through `40d1ac69c4` exclude this report. The diff adds 9,781 lines and removes 2,231 across 89 paths. Both sides use that same path set with zero for absent files. Tree-sitter separates Rust test attributes and modules alongside standalone test files. Remaining physical lines include comments and blanks.

| 类别 / Category | A | B | 变化 / Change |
|---|---:|---:|---:|
| 产品 Rust / Product Rust | 49,337 | 52,478 | +3,141 |
| 测试 Rust / Rust tests | 31,801 | 35,629 | +3,828 |
| 脚本 / QA and scripts | 233 | 559 | +326 |
| 文档 / Docs | 10,425 | 10,680 | +255 |

产品代码增加 6.37%，未达到减半目标。主要新增范围包括来源租约、调用时准入、配置与密钥变更联动、目录投影。 / Product code grew by 6.37%. The 50% reduction goal was missed. Additions cover source leases, admission at dispatch, configuration and vault changes and catalog projections.
