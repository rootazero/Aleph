# 搜索供应商与频道实例 Capability 验证 / Search provider and Channel instance Capability verification

基点为 `a858b8d0063df3a298b431ddb9fbc13aa471d409`。本次保留 Agent `search` 和 Gateway 频道服务入口。搜索供应商和频道实例各有独立的 Resource ID 与分类命名空间。 / The comparison starts at `a858b8d0063df3a298b431ddb9fbc13aa471d409`. The agent `search` tool and Gateway Channel service remain the entry points. Search providers and Channel instances have individual Resource IDs and distinct namespaces. [设计 / Design](../specs/2026-12-12-search-provider-capability-design.md)

## 参考实现对照 / Reference comparison

| 检出 / Checkout | 源码观察 / Source evidence | Aleph 对应 / Aleph application |
| --- | --- | --- |
| Cordis `62a4329abdae` | `packages/core/src/reflect.ts` 发布服务，`packages/core/src/fiber.ts` 处理依赖与清理，`packages/core/tests/service-dispose.spec.ts` 测试依赖退役顺序。 / Reflect publishes services, Fiber handles dependencies and cleanup, and the disposal tests cover retirement order. | `OwnershipTree` 和 Provider 注册表共用退役边界，搜索底层在实际派发前检查绑定。 / Ownership and the Provider registry share a retirement boundary, and Search checks the binding at dispatch. |
| DeepSeek Harness `da0d9842537f` | `packages/web/web/src/index.ts` 按类型注册、发现和选择供应商，`packages/web/tool-web/src/search.ts` 执行批量查询。 / The web service registers, discovers and selects providers by kind. The tool runs batched queries. | 每个搜索实例可按 ID 寻址。沿用 Aleph 的部分成功、选项支持排序和显式供应商规则。 / Each provider is addressable by ID. Aleph retains partial success, options-aware ordering and explicit provider selection. |
| Pi Durable `8d91521bf51a` | `packages/durable/src/harness/registry.ts` 提供快照，`packages/durable/src/harness/tool.ts` 使用显式的恢复策略。 / The registry exposes snapshots and the tool runtime applies an explicit replay policy. | Core 的调用者持有快照和租约，换代后由调用者决定如何恢复。 / Core callers hold snapshots and leases and decide how to recover after replacement. |

Graphify 对参考代码和 Aleph 的相关路径分别刷新。最后一次按基点差异抽取 27 个 Rust 文件，生成 2,645 个节点、7,823 条边和 91 个社区。提取器未从 `src/search/mod.rs` 识别符号，模块导出另查源码。全仓刷新在两小时后仍未结束，已停止，统计仅覆盖改动文件。 / Graphify refreshed the relevant reference and Aleph code separately. The last run covered the 27 Rust files changed from the baseline and produced 2,645 nodes, 7,823 edges and 91 communities. The extractor found no symbols in `src/search/mod.rs`, so exports were checked in source. The repository-wide refresh was stopped after over two hours. Counts apply only to the changed files.

## 结果合并基准 / Result merge benchmark

Windows x86-64、Rust `1.99.1 (58cf8f9c3 2026-10-13)`。脚本把两版生产 `src/search/merge.rs` 分别链接到同一个 `SearchResult` 契约与 `url` 2.5.8，以 release 构建。运行顺序为前、后、后、前、前、后。每个二进制每种输入预热 20 次，采样 101 次。表中取三轮各自 P50 与 P95 的中位数，单位为毫秒。计时覆盖 `merge_by_rank_indexed`，输入克隆在开始计时前完成。每个样本校验输出数量、首条来源和重复计数。全重复表示所有来源给出同一组 URL 各自的跟踪参数。 / Both release probes ran on Windows x86-64 with Rust `1.99.1 (58cf8f9c3 2026-10-13)`, using the production merge implementations with the same `SearchResult` contract and `url` 2.5.8. Runs alternate before, after, after, before, before, after. Each case has 20 warmups and 101 timed samples per run. The table reports the median of the three run-level P50 and P95 values, in milliseconds. Timing covers `merge_by_rank_indexed`, with input cloning before the timer. Every sample checks the output count, first source and duplicate count. In duplicate cases, every source returns the same URLs with its own tracking parameter.

| 来源 × 条数 / Sources × rows | 重复 / Duplicates | 上限 / Limit | P50 前 / Before | P50 后 / After | P95 前 / Before | P95 后 / After | P50 加速 / Speedup |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 2 × 10 | 0 | 5 | 0.0810 | 0.0470 | 0.1038 | 0.0559 | 1.72× |
| 2 × 10 | 0 | 100 | 0.0665 | 0.0435 | 0.1426 | 0.0509 | 1.53× |
| 2 × 10 | 10 | 5 | 0.0639 | 0.0424 | 0.0886 | 0.0671 | 1.51× |
| 2 × 10 | 10 | 100 | 0.0639 | 0.0431 | 0.0976 | 0.1103 | 1.48× |
| 9 × 100 | 0 | 5 | 2.9416 | 1.3942 | 4.5034 | 2.3441 | 2.11× |
| 9 × 100 | 0 | 100 | 3.0061 | 1.2762 | 5.2751 | 2.1857 | 2.36× |
| 9 × 100 | 800 | 5 | 2.0143 | 1.1410 | 3.5855 | 1.8187 | 1.77× |
| 9 × 100 | 800 | 100 | 1.9791 | 1.1879 | 2.2928 | 1.6745 | 1.67× |
| 36 × 100 | 0 | 5 | 12.3947 | 5.7873 | 17.7607 | 8.0459 | 2.14× |
| 36 × 100 | 0 | 100 | 11.2938 | 5.4535 | 17.6674 | 7.2736 | 2.07× |
| 36 × 100 | 3500 | 5 | 8.8439 | 4.8141 | 12.8585 | 7.9763 | 1.84× |
| 36 × 100 | 3500 | 100 | 8.9457 | 4.6679 | 14.4556 | 7.3844 | 1.92× |

```sh
bash qa/web_search/bench_merge.sh a858b8d0063df3a298b431ddb9fbc13aa471d409
```

复跑在 `.superpowers/search-capability/merge-replay-*` 中保留二进制、源码、Cargo 锁文件与 `paired.log`。本表使用 `merge-replay-WfzTK6`。基点二进制 SHA-256 为 `885fe444861867e930aae2478f932e5a05b2f6c99b5c7102d992145930d1bb22`，候选为 `6a196d020ff42b10e4147598ee24baa54c586257a78107183a63eeb7c9dfe433`。 / The replay keeps binaries, pinned sources, the Cargo lockfile and `paired.log` under `.superpowers/search-capability/merge-replay-*`. The table uses `merge-replay-WfzTK6`. The binary SHA-256 values above identify the two measured builds. [基准脚本 / Benchmark script](../../../qa/web_search/bench_merge.sh)

12 组输入的合并 P50 加速范围为 1.48× 至 2.36×。2 × 10 全重复、上限 100 时，P95 从 0.0976 ms 增至 0.1103 ms。其余 11 组 P95 降低。未测量外部网络或模型推理耗时。这些结果不支持端到端提速 100 倍的结论。 / Merge P50 improved by 1.48× to 2.36× over the twelve cases. P95 rose from 0.0976 ms to 0.1103 ms for 2 × 10 duplicate rows with limit 100. The other eleven P95 values fell. The probe excludes external network latency and model inference. It gives no evidence of a 100× end-to-end speedup.

另用 0 至 12 个来源、80 组确定性输入、8 种输出上限（含 0 和 `usize::MAX`），对比完整结果、顺序、原来源索引、重复计数与规范化键。覆盖空来源、跟踪参数、多值参数、Unicode、IPv6、不可解析链接等。对照发现查询串前多了一个 `&`，改用 `Serializer::for_suffix` 后 8,320 组均与基点相同。非默认端口的预期差异另测。 / A differential check compared complete rows, order, original source indices, duplicate counts and canonical keys for 0–12 sources, 80 deterministic inputs and eight limits including zero and `usize::MAX`. Inputs included empty sources, tracking parameters, repeated keys, Unicode, IPv6 and malformed URLs. It exposed an extra leading `&` in query keys. With `Serializer::for_suffix`, all 8,320 cases matched the baseline. The intended non-default port change was checked separately. [差异对照源码 / Differential probe](../../../qa/web_search/merge_differential.rs)

## 代码规模 / Source footprint

物理行数含空行和注释。生产列通过 Rust 语法树排除由 `#[cfg(test)]` 标注的项和仅供测试的外部模块。各范围独立统计。 / Physical lines include whitespace and comments. The production columns exclude items marked `#[cfg(test)]` and external modules declared solely for tests, using the Rust syntax tree. Each scope is counted independently.

| 范围 / Scope | 全部前 / Total before | 全部后 / Total after | 生产前 / Production before | 生产后 / Production after |
| --- | ---: | ---: | ---: | ---: |
| Search Core 与工具 / Search Core and tool | 10,124 | 10,878 | 5,399 | 5,860 |
| 频道注册表 / Channel registry | 17,053 | 17,646 | 7,365 | 7,739 |
| Zahir Capability (`src/capability/`) | 35,853 | 36,496 | 19,059 | 19,492 |

搜索生产代码增加 461 行（8.54%），未达减半目标。清理包括合并启动与热更的 Vault 解析，去掉启动阶段的重复凭据组装，直接生成 URL 去重键并移动结果，达到输出上限后仅继续统计重复项。新增职责包括绑定、准入和换代。 / Production Search grew by 461 lines (8.54%), missing the halving target. Startup and reload share Vault resolution and the boot path drops duplicate credential assembly. The merge path builds the URL key directly and moves results. It continues counting duplicates after reaching the output limit. Added responsibilities include binding, admission and replacement.

## 回归夹具 / Regression fixtures

搜索合并模块的 9 项测试和 `aleph-slot-api` 的 9 项搜索兼容测试在 Windows 通过。Windows 基点的 Core 测试最初因测试夹具调用已经移除的 IPC `connect` 而无法编译。改用当前的 `connect_for_pid` 后，基点重跑在 LLVM 阶段耗尽内存，未生成测试结果。频道并发夹具从源码抽取实际快照与批量发布方法，复用 Tokio 锁和未改动的 `OwnershipTree`。修复前 4 项中 3 项按预期失败。修复后 4 项均通过，覆盖配置读锁排队、永久撤销、换代间隙和无关批量错误。夹具其余依赖使用测试替身。 / The 9 merge tests and 9 search compatibility tests in `aleph-slot-api` passed on Windows. The Windows baseline's Core tests first failed to compile because a fixture called the removed IPC `connect` API. After switching the fixture to `connect_for_pid`, the baseline rerun exhausted memory during LLVM compilation and produced no test results. The focused Channel fixture compiles the production snapshot and batch publication methods with Tokio locks and the unchanged `OwnershipTree`. Three of four cases failed on the pre-fix candidate as expected. All four passed after correction, covering configuration lock ordering, an existing revocation, a revocation racing publication, and unrelated batch errors. The fixture uses test doubles for other dependencies.

搜索路由另有两条隔离回归。夹具编译生产搜索路由、合并和失效分类逻辑，复用锁定的 Tokio 1.53.3 与 `aleph-slot-api`，以本地供应商替身返回空回答或配额拒绝。回退拒绝覆盖合法空回答、以及多查询聚合丢失拒绝类型均在修复前出现。修复后两项通过。 / Two focused regressions compile the production Search router, merge and admission classifier with locked Tokio 1.53.3 and `aleph-slot-api`. Local provider doubles return either an empty answer or a quota refusal. Both cases reproduce on the pre-fix router and pass after the fix. The cases cover preserving a successful empty answer and the refusal's type when every query is refused.

### 时限与端口 / Deadline and port regressions

用同一夹具分别编译基点和 `d48b7541c3` 的生产路由与合并逻辑。设置 RPC 允许 1 至 300 秒。Tokio 暂停时钟测试设置 65 秒，让本地替身在第 61 秒返回空回答。表中时间是虚拟时间。 / The same fixture compiled the production routing and merge logic at the baseline and `d48b7541c3`. The settings RPC permits 1 to 300 seconds. With Tokio time paused, the fixture sets 65 seconds and a local double returns an empty answer after 61 seconds. Durations below use virtual time.

| 检查 / Check | 基点 / Baseline | 修复后 / After |
| --- | --- | --- |
| 默认供应商 / Default provider | 60,000 ms 失败 / failed | 61,000 ms 成功 / succeeded |
| 具名供应商 / Explicit provider | 60,000 ms 失败 / failed | 61,000 ms 成功 / succeeded |
| HTTPS 默认端口与 8443 / Default HTTPS port vs 8443 | 重复键 / same key | 独立键 / distinct keys |

两版均将 HTTPS 显式 443 与默认端口视为相同地址。当前 Core 回归为 `configured_timeout_applies_to_default_and_named_provider` 和 `non_default_ports_distinguish_search_results`。 / Both versions equate explicit HTTPS port 443 with the default. The two named Core regressions cover the deadline and non-default port respectively.

## 原生验证 / Native verification

在独立 macOS arm64 检出中用本地 `target`，编译前核对 27 个 Rust 源文件与 4 个 Gateway 回放脚本的 LF 归一化 SHA-256。以测试目标的 Cargo JSON 记录定位可执行文件，SHA-256 为 `eddc91634abcc18363a0b80467d7305d810590c274272674cf86ee2b66b6532d`。最终 Windows 检出另删去 `src/search/handle.rs` 测试模块中未使用的 `AlephTool` 导入。 / The isolated macOS arm64 checkout used a private target directory. SHA-256 checks covered 27 Rust files and four Gateway replay scripts after LF normalization. The test executable came from Cargo's JSON artifact record. The final Windows checkout also removed an unused `AlephTool` import in the test module in `src/search/handle.rs`.

`cargo rustc --locked -p alephcore --profile test --lib --message-format=json-render-diagnostics -- -C debuginfo=0` 构建后，以下过滤器在同一个测试进程串行运行，重叠项只计一次。 / After the build, these filters ran together in one serial test process to count overlapping matches once.

```bash
"$binary" --test-threads=1 gateway::handlers::capabilities search:: builtin_tools::search \
  gateway::handlers::search_config gateway::channel_registry::instances \
  capability::provider_registry capability::zahir_facade channel_group_projects_each_instance \
  channel_declaration_replacement revoked_channel_replacement
```

共 374 项通过，0 项失败，3 项忽略，21,393 项未选中，运行 8.97 秒。其中 174 个通过项以 `search::` 开头。两项忽略需要真实的 Firecrawl 和 Tavily 凭据，一项是已有的 Memory 跨树作用域测试。 / The run took 8.97 s with 374 passed, zero failed, three ignored and 21,393 filtered out. Of the passing cases, 174 start with `search::`. Two ignored cases require live Firecrawl and Tavily credentials. The third is an existing Memory scope test across ownership trees.

以下结果记录 `b222d70091` 合并前的协议。后续合入的 `0960cf194f` 在所有描述中统一返回 `namespace`，包括聚合频道服务。[当前回放](../../../qa/web_search/drive_catalogue.py) 校验该服务的命名空间为 `aleph/gateway`。 / These results describe the protocol on the `b222d70091` branch before integration. The merged revision `0960cf194f` returns `namespace` on every descriptor. The [current replay](../../../qa/web_search/drive_catalogue.py) checks that the aggregate Channel service reports `aleph/gateway`.

目录模块初次回放 4 项通过、1 项失败。`special_discovery_keeps_schema_descriptor_and_cursor_from_same_capture` 发现旧 Terminal 描述多出 `namespace`。仅对两组新实例追加字段后，同一模块 5 项全部通过。`catalogue` 还要求旧聚合频道描述不含此字段。 / Initial discovery tests passed four of five. The Terminal capture regression exposed an extra `namespace` field on an existing descriptor. Adding the field only to the two new instance groups restored all five tests. The catalogue replay also checks the existing aggregate Channel descriptor omits the field.

Windows 通过 `cargo check --locked -j 1 -p alephcore --profile test --lib` 和 `cargo check --locked -j 1 -p alephcore --bin aleph-server`。`cargo test --locked -p aleph-slot-api` 全包 400 项通过、0 项失败、2 个文档示例忽略，其中含 9 项搜索兼容测试。 / The two Windows Core checks above passed. The entire slot API package passed 400 tests, including nine Search compatibility cases, with zero failures and two ignored documentation examples.

### Gateway 回放 / Gateway replay

在同一 macOS 检出用 `cargo build --locked -p alephcore --bin aleph-server` 构建。七个场景使用同一二进制、独立的临时数据目录和受控的模型响应。回放后复核二进制 SHA-256 为 `d027a7c6b5a3dd49928d9787aa24dcdc7fcf41995914498f814462acca0408dc`，31 个运行相关文件复核一致。 / All seven phases ran against the same macOS Gateway binary, with isolated data directories and controlled model responses. Post-run verification confirmed the binary digest above and all 31 runtime source and script digests.

| 场景 / Phase | 检查内容 / Check | 退出码 / Exit |
| --- | --- | ---: |
| `catalogue` | 精确分组、两个禁用频道、聚合兼容、同类型供应商热增删 / Exact groups, two disabled channels, aggregate compatibility and same-type provider addition and removal | 0 |
| `reach` | 搜索选项进入请求 / Options reach the backend request | 0 |
| `order` | 按选项支持排序与默认选路 / Option coverage and default order | 0 |
| `degrade` | 不支持的选项产生提示 / Unsupported options reported | 0 |
| `empty` | 空结果后回退 / Fallback after an empty answer | 0 |
| `fanout` | 并发、去重与来源归属 / Fan-out, deduplication and attribution | 0 |
| `demote` | 失败后的健康排序 / Health ordering following failure | 0 |

受控返回来自本机 SearXNG 替身。`order` 会用无效凭据尝试 Exa，只校验选路。未测九家在线服务的可用性，未测社交平台真实收发，也未运行全部 Core 测试。 / The controlled answers came from local SearXNG doubles. The order phase attempts Exa with an invalid key to check routing. This run does not establish live availability across nine services, live social messaging, or a full Core suite result.

## Desktop IPC 与 Gateway 补验 / Desktop IPC and Gateway follow-up

`bash qa/web_search/run.sh catalogue desktop` 使用 [Desktop 宿主夹具](../../../desktop/host/examples/search_ipc.rs) 的 `ensure_desktop_ready` 启动随包 Core。它再次请求就绪并核对 PID，调用 `bundled_desktop().connect` 绑定已验证 PID，检查 `gateway:network` 处于 `disabled`，最后通过宿主私有管道关停。测试使用临时配置，无图形窗口。另一次独立进程检查在改动前后都记录到零个 Core TCP 监听。 / The [host fixture](../../../desktop/host/examples/search_ipc.rs) starts a bundled Core through `ensure_desktop_ready`, repeats readiness to check PID reuse, connects with the verified PID and checks that `gateway:network` is disabled. The owner shuts Core down through its private pipe. This headless test uses a disposable profile. Separate process inspection found no Core TCP listeners before or after the change.

| 检查 / Check | 改动前 / Before | 改动后 / After |
| --- | --- | --- |
| `search_config.get` · `channels.list` | 成功 / OK | 成功 / OK |
| `capabilities.describe` | 两组均返回 `-32601` / Both groups unmounted | 精确匹配两组、聚合兼容、热增删互不影响 / Exact groups, aggregate compatibility and isolated hot changes |
| `channels.status` | `-32601` | 两个声明均为 `disabled` / Both declarations disabled |
| `channel.send` | `-32601` | 缺少 `to` 时处理器返回 `-32602` / Handler rejects a missing recipient |
| 3 秒慢启动夹具 / Three-second cold status fixture | 2.01 秒超时 / Timed out at 2.01 s | 正确识别已验证但没有 IPC 的进程，不重复启动 / Identifies verified Core without IPC and refuses a second launch |

实测两次冷 `status --json` 用时 7.01 秒和 4.31 秒，随后两次为 0.040 秒和 0.039 秒。旧宿主对冷进程套用 HTTP 的 2 秒限制。现在启动发现与握手复用原 40 秒总期限，单独发现上限 40 秒，HTTP 探测仍限 2 秒。三个新增的本机方法继续经过 Core 身份与授权校验，未改动 Web v1 方法表。 / Two cold status processes took 7.01 s and 4.31 s, followed by 0.040 s and 0.039 s. The previous host applied a two-second HTTP probe timeout to process startup. Discovery and handshake now share the existing 40-second startup deadline. Standalone discovery is bounded at 40 seconds and HTTP probes at two seconds. The three local mounts retain Core identity and authorization checks. The Web v1 method list is unchanged.

### macOS arm64

| 入口 / Path | `catalogue` | `reach` | `order` | `degrade` | `empty` | `fanout` | `demote` |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Desktop IPC | PASS | PASS | PASS | PASS | PASS | PASS | PASS |
| Gateway `/ws` | PASS | PASS | PASS | PASS | PASS | PASS | PASS |

七次本机回放均验证 PID 复用及退出。两条路径都在两个禁用 Webhook 实例之外增删禁用的 Telegram 声明，并核对搜索目录。`reach` 还通过 IPC 验证草稿与已保存连接的 `verified` 分别为 `false` 和 `true`。未向真实频道发送消息。 / All seven local runs checked PID reuse and shutdown. Both paths added and removed a disabled Telegram declaration alongside two disabled Webhooks and checked the Search catalogue. Desktop `reach` confirmed `verified=false` for drafts and `verified=true` for saved connections. No live channel message was sent.

回放前后 SHA-256 一致，Core 为 `c659447c50bbb8cd7c10365adc69e8f7606777b41c0005135b197e4b4d6ed6f5`，宿主夹具为 `24af1ba6a8c6067782992e5368419adb8b319f8a25d5d193a8479f5a818f67ab`。另核验 40 个源文件、清单及脚本的 LF 归一化摘要。 / Digests for Core and the host example matched before and after replay. LF-normalized digests matched across 40 source files, manifests and scripts.

`cargo test --locked -p aleph-desktop-host --features gateway-admission` 通过 12 项，忽略 4 项。单独用 `ALEPH_QA_SERVER` 对本次 Core 运行默认忽略的双宿主共用实例测试，通过。另用现有 NSH 二进制跑 `qa/nsh_desktop_ipc_smoke.py --ipc-only`，通过端点拒绝、健康检查和关停检查。 / Host tests passed 12 with four ignored. The ignored two-host sharing case passed separately against the candidate using `ALEPH_QA_SERVER`. The existing NSH binary also passed endpoint refusal, health and shutdown checks in the IPC-only smoke test.

macOS Core 测试二进制 SHA-256 为 `d078cec4d4dc6b46052dcd28812d015cf283bac4c4d4b6a4636174ce6cfb6a36`。在上文 374 项的过滤器后追加以下三项，使用 `RUST_MIN_STACK=268435456` 和 `--test-threads=1`。共 406 项通过、0 项失败、3 项忽略，用时 10.25 秒，其中 Desktop IPC 22 项通过。 / The macOS Core test binary above ran the original filters plus these three with a 256 MiB Rust thread stack and one test thread. In 10.25 seconds, 406 passed, zero failed and three were ignored. All 22 Desktop IPC tests passed.

```text
gateway::server::connection::local_ipc::
gateway::server::connection::v1_
gateway::server::connection::dispatch::v1_channel_agent_binding_respects_admin_authority
```

另跑扩展 RPC 组合时，默认线程栈在 `shell_origin_cannot_be_replayed_or_rebound` 溢出。增大线程栈后 422 项通过、1 项失败、3 项忽略。旧二进制 `0dc55ef8b0734e1eb4cb4184f47ed7994034c97bffb8d71ea009bc19c61966d7` 和本次二进制单跑 `panel_raw_delete_requires_bound_visible_owner` 都在 [同一处](../../../src/gateway/server/connection/rpc/tests.rs#L1057)返回 `PERMISSION_DENIED`（`-32008`），预期 `AUTH_REQUIRED`（`-32000`）。未绑定的 `memory.delete` 先被连接校验拒绝，绑定端又只接受成员或操作员。[既有回执](2026-12-11-standalone-desktop-ipc.md)同样记录了此项失败。本次没有修改 Memory 删除授权或断言。 / The broader RPC selection overflowed the default thread stack in `shell_origin_cannot_be_replayed_or_rebound`. With the larger stack it passed 422 tests with one failure and three ignored. Both the earlier binary and the current binary independently reproduced the same raw Memory deletion error-code mismatch at the linked assertion. An unbound delete is refused before the login check, and bound peers require a member or operator. The [earlier receipt](2026-12-11-standalone-desktop-ipc.md) records the same failure. Memory authorization and its assertion remain unchanged.

### Windows x64

默认 `cargo build --locked -j 1 -p alephcore --bin aleph-server` 用时 42 分 43 秒。交付构建 SHA-256 为 `939e85ad76662acaccc49ad4671b93597c27ee014b511108fd30e2165f2eeb34`，Gateway `/ws` 七个场景全部通过。桌面宿主 10 项通过、1 项忽略。`cargo test --locked -p aleph-client local_ipc::windows` 通过 4 项。默认 `catalogue desktop` 返回 `Desktop IPC is unavailable on this platform`，符合[现有 Windows 发行限制](2026-11-23-nsh-panel-s1b-windows-named-pipe-verification.md)。 / The default server build took 42m 43s with one Cargo job. All seven Gateway phases passed against the indicated digest. Host tests passed ten with one ignored, and all four Windows IPC client tests passed. The default desktop launch refused IPC as required by the [existing Windows release guard](2026-11-23-nsh-panel-s1b-windows-named-pipe-verification.md).

另在独立 Windows 诊断检出中临时启用命名管道。40 个交付相关文件与检出一致，唯一额外改动是诊断检出中 `shared/client/src/local_ipc.rs` 的 `AVAILABLE`。按 [QA 命令](../../../qa/web_search/README.md#running) 跑完 `catalogue`、`reach`、`order`、`degrade`、`empty`、`fanout`、`demote`，七项通过。每次验证同一 PID 复用、Gateway 网络关闭及宿主关停。回放前后 Core SHA-256 均为 `5ff293671553903b6ecbd3268e79182061313d16c412961c9e7d3a983a8dee6f`，宿主夹具均为 `b475e0e7257f860c6d55f19300ff82995a64edcba254febd14b959c635468063`。结束后恢复诊断检出的开关并隔离产物。未执行异账户测试，Windows 发行保护保持原状。 / A separate Windows diagnostic checkout temporarily enabled Named Pipes. The 40 delivery files matched. The only extra change was the diagnostic availability switch. All seven desktop phases passed on a real Named Pipe, including PID reuse, disabled Gateway ingress and owner shutdown on every run. Core and host digests above matched before and after replay. The switch was restored and artifacts isolated. Cross-account testing remains outstanding and the Windows release guard is unchanged.

更新后的局部 Graphify 图有 2,812 个节点、8,151 条边和 93 个社区。 / The refreshed scoped Graphify graph contains 2,812 nodes, 8,151 edges and 93 communities.

## 文档校对 / Documentation reconciliation

`qa/web_search` 原先将 SearXNG 绑定在 `127.0.0.1`，原生回放收到 `blocked address: 127.0.0.1`，后端记录 0 次请求。现有 SSRF 策略即使允许私网也会拒绝回环；夹具改用测试机的 RFC 1918 地址，保留生产安全策略。 / `qa/web_search` originally bound the SearXNG fixture to `127.0.0.1`. Native replay reported `blocked address: 127.0.0.1` and recorded zero backend requests. The current SSRF policy refuses loopback even with private networks enabled. The fixture uses the test machine's RFC 1918 address under the existing production policy. [夹具说明 / Fixture notes](../../../qa/web_search/README.md)

`FEATURE_LOCATOR` 曾指向已经弃用的 Webchat 搜索设置路径。当前设置入口是共享 Panel 的 `GatewaySearch.tsx` 与 `searchSettings.ts`。此前的 Gateway 文档只描述聚合频道 Resource。现在该服务与逐实例 Resource 分属两个精确匹配的命名空间。 / `FEATURE_LOCATOR` pointed to the retired Webchat Search settings path. The shared Panel's `GatewaySearch.tsx` and `searchSettings.ts` are the current entry points. The previous Gateway reference described the aggregate Channel Resource only. The service and per-instance Resources now use two exact-match namespaces. [功能定位 / Feature locator](../../reference/FEATURE_LOCATOR.md) · [Gateway](../../reference/GATEWAY.md#channel-capability--频道-capability)
