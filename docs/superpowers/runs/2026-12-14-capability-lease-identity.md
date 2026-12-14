# 同 ID 换装核查 / Capability replacement under the same ID

[设计 / Design](../specs/2026-12-14-capability-lease-identity-design.md) · [计划 / Plan](../plans/2026-12-14-capability-lease-identity.md) · Base `226947e2de34125cbf28a218137e26725cd75d9d`. Linux x86_64.

## 来源和验收点 / Sources and checks

分组不签发租约。首次捕获前只允许兼容的调度声明。捕获后，旧请求不能转向新实现。已准入的调用遵守来源自己的结果交付规则。表中为核查入口，执行结果另列。 / Scheduling does not issue a lease. A compatible successor can be captured before binding. Once bound, a request cannot follow a successor. Sources govern delivery after admission. These are test targets, with execution reported separately.

| Kind | 来源和消费者 / Source and caller | 准入与撤回 / Admission and retirement | 核查 / Check |
|---|---|---|---|
| Tool | Tool registry → scoped dispatch, approval, replay | Canonical entry and provider generation, recheck after waiting. Cold activation has a specific rebind path. | `replacement_between_gate`, `post_effect_stale`, `cold_plugin_batch` |
| Terminal | Special registry → PTY adapter, direct call | Captured special entry, attachment and owner. Disposal is registration-specific. | `mounted_facade_admits`, `stale_special_registration` |
| Ui | Special registry → display, ack, input | Connection, surface ID and mount generation. Gateway issues a fresh UUID and generation per attach. Reusing an ID is a stronger synthetic component test. | `two_surfaces_ack`, `disable_closes_owned_surface` |
| Skill | Provider catalog → read, resource read | Validate catalog lease and process generation before access. Withdrawal must preserve the rebound owner. | `skill_catalog_withdrawal`, `skill_lease_rejects` |
| Agent | ACP, A2A, native DSH, subagent projection → delegate | Provider registration and generation. Recheck handler availability on dispatch. | `mounted_agent_delegates`, `terminal_commit_and_revoke`. These do not cover every adapter. |
| Task | Special registry → mode routing and loop control via tool or RPC | Mode capture or loop owner, revoke before route completion. | `router_replacement`, `revoked_mode`, `loop_task_provider` |
| EventSource | Loop wakeup → notification | Resolve special entry, admit per notification, roll back a failed mount. | `wakeup_mount_rolls_back` |
| Resource | MemoryResource → memory access | Weak runtime and current generation, revoked on restart. | `memory_runtime_restart` |
| Resource | McpResource → item reads | Connection key and item identity. Removed items cannot begin new reads. | `ready_connection_fences` |
| Resource | Provider → Search, channel, network | Published route or instance, withdraw before reuse. Fixed network changes require restart. | `projected_provider_retires`, `retired_telecom`, `fixed_network_uses` |
| Resource | Provider → LLM, generation, embedding, fetch | Resource registration and owner, distinguish saved and running state and aliases. MCP sampling consumes the selected LLM. | `llm_cached_binding`, `generation_alias`, `embedding_revoked`, `saved_fetch_replay` |
| Resource | Provider → sandbox, browser, voice and MCP process projections | Descriptor visibility and provider lifetime are separate from individual protocol operations. | `provider_restart`, `stale_callback_generation`. No universal RPC guarantee. |
| Subscription | Scoped event stream | Subscriber authorization on delivery. No separate production descriptor found. | `revoked_target` |
| Plugin | Lifecycle and child registrations | Plugin is a source. No standalone callable descriptor found. | `full_ready_tuple` |
| Ambient | Event fixture and kind label | No production publisher found. | Enum census |
| Hook | Kind label | No production publisher found for this kind. | Enum census |

## 基线 / Baseline

按 Git 路径冻结下列 48 个生产文件，整文件 65,297 行，含内嵌测试。独立测试文件和生成物不计入。Harness 单独统计 15 个文件、5,784 行。 / The 48 tracked production files below include inline tests, excluding dedicated test modules and generated output. Count newline characters with `wc -l`. The independent Harness budget covers 15 files and 5,784 lines.

```text
src/a2a/capability.rs
src/acp/capability.rs
src/bin/aleph-server/commands/start/builder/agent_init/mod.rs
src/capability/browser_source.rs
src/capability/descriptor.rs
src/capability/events.rs
src/capability/facade.rs
src/capability/mod.rs
src/capability/mode.rs
src/capability/owned_resource.rs
src/capability/ownership.rs
src/capability/provider_registry.rs
src/capability/resource_set.rs
src/capability/special.rs
src/capability/tool_adapters.rs
src/capability/ui.rs
src/capability/ui_surface.rs
src/capability/zahir_facade.rs
src/extension/lifecycle.rs
src/gateway/capability_ui.rs
src/gateway/channel_registry.rs
src/gateway/channel_registry/binding.rs
src/gateway/handlers/embedding_providers.rs
src/gateway/handlers/fetch_config.rs
src/gateway/handlers/fetch_config/source.rs
src/gateway/mcp_provider/mod.rs
src/gateway/native_plugin/dsh_agent.rs
src/gateway/network_access.rs
src/gateway/subagents/registration.rs
src/gateway/voice/provider/mod.rs
src/generation/registry.rs
src/looping/control.rs
src/mcp/manager/provider_binding.rs
src/mcp/manager/provider_resources.rs
src/mcp/mod.rs
src/mcp/sampling_bridge.rs
src/memory/embedding_manager.rs
src/memory/runtime/mod.rs
src/orchestrator/harness_bridge/replay_adapter.rs
src/providers/default_handle.rs
src/sandbox/provider/mod.rs
src/search/handle.rs
src/skill/provider/mod.rs
src/thinker/llm_binding.rs
src/thinker/mod.rs
src/tools/registry.rs
src/tools/scoped/dispatch.rs
src/tools/scoped/mod.rs
```

基线通过 Harness 预算 3 项、双通道脚本自测 3 项和能力接线检查。文档审计退出码 1，631 项失败、24 项提示。 / Baseline passed three Harness checks, three probe unit tests and the capability wiring audit. The documentation audit exited 1 with 631 failures and 24 advisories.

在干净快照中提供 Git 索引和同一份 just 1.59.0 后，基线审计为 648 项失败、24 项提示。直接比较工作目录会混入本地构建目录和图谱的差异。基线与修改版的逐条比较使用干净快照。

Clean snapshots use a Git index and just 1.59.0. The baseline has 648 failures and 24 advisories. Local build and graph directories affect path checks, so compare findings on clean snapshots.

原生测试使用锁文件、离线缓存、单个 Cargo 作业和独立用户目录。主机内存约 19 GiB。仅编译器将部分匿名页映射到临时文件，Core 测试包关闭调试信息。Cargo 用时 93 分 22 秒。包装脚本运行时改动引起末尾语法错误，退出码为 2。核对 Cargo 唯一单测产物与副本、重跑清单并逐字节比对后确认 22,185 项。按计划的已有测试名及补充覆盖串行执行 38 项，全部通过。

The offline build used the lockfile, one Cargo job, private homes and disabled Core test debug info. On this 19 GiB host only the compiler used a temporary file for some anonymous pages. Cargo finished in 93 min 22 s. Editing the running wrapper caused a trailing parse error and exit 2. The saved binary and a regenerated list matched the sole Cargo test artifact and its original inventory byte for byte. All 38 selected baseline tests passed serially out of 22,185 listed. See `base.jsonl`, `base.list`, `base-confirm.list` and `base-focused.log` under `.superpowers/lease/`.

| 默认模型消费者 / Default model consumer | 捕获位置和边界 / Capture and boundary |
| --- | --- |
| Harness | `src/orchestrator/harness_bridge/llm.rs` selects through a handle at turn dispatch. |
| MCP sampling | `src/bin/aleph-server/commands/start/builder/agent_init/mod.rs` captured the startup provider. Independent requests enter `src/mcp/sampling_bridge.rs`. |
| Session summaries and memory | `SessionCompactor::with_provider` and `MemoryServicesConfig.provider` receive the startup instance. Summary retries retain that instance. |
| Manual compaction | `src/bin/aleph-server/commands/start/orchestrator_init.rs` selects the floor model at construction alongside the cheap summarizer and its input budget. |
| Channel topics | `src/bin/aleph-server/commands/start/builder/subsystems.rs` installs a provider for the inbound router. `generate_topic_background` uses it for the previous session. |

后三行是独立的启动接线。缓存的绑定退役后会拒绝调用。表中记录的是静态调用关系，采样回调的结果不能证明其他服务已经热切换。

The last three rows are separate startup bindings. Retired providers reject calls. These are source traces. Sampling results do not establish hot replacement in those services.

## 对照与复现 / Comparison and reproductions

本轮保留各组件现有的安装、撤回和替换入口。没有引入统一管理接口，也没有改变首次捕获前可以选择兼容实现的行为。报告中的 A 是原实现，B 是同一 ID 下的下一次注册。

Components keep their existing lifecycle controls. A compatible successor can still be selected before first capture. A denotes the original implementation and B the next registration under the same ID.

参考 pi 提交 `8d91521bf5`。图谱按变更路径刷新，两侧抽取的源码与对应 Git 对象逐个相符，pi 17 份，Aleph 118 份。图谱用于定位，结论来自调用链与测试。 / The focused graph refresh covered 17 pi files and 118 Aleph files matched to Git blobs. Source and tests establish behavior.

| 场景 / Case | pi | Aleph |
|---|---|---|
| 调度 / Scheduling | `packages/agent/src/agent-loop.ts` prepares a tool once and invokes `prepared.tool.execute`. | 按并发声明分组，首次执行捕获后复验来源。 / Group by concurrency claim. Recheck the source after execution capture. |
| 重载 / Reload | `packages/coding-agent/src/core/agent-session.ts` rejects reload while streaming or compacting and invalidates the previous runner. | 允许独立来源换装，保留已准入调用的来源规则。 / Each source controls replacement and admitted calls. |
| MCP | A prepared JavaScript object does not identify a remote catalog revision. | Core 与 Provider 使用已有连接目录，Harness 未新增状态。 / Core and Provider reuse connection catalogs. No Harness state was added. |

| 复现 / Reproduction | 修改前 / Before | 修改后 / After | 本地证据 / Evidence |
|---|---|---|---|
| 默认模型 / Default model | 同名换装后新请求被拒绝，切换默认项后仍返回 A。 / Fresh requests failed after replacement or returned A after a default switch. | 新请求各取一次当前模型。失效的 A 不重试，B 只收到独立新请求。 / Resolve once. Do not retry retired A on B. | `native-red-{replace,switch,static,missing}.log`, `green-focused.log` |
| 同连接重装 / Same connection | 旧处理器在第 1 版捕获，移除后第 3 版重装，仍发出调用。 / An old handler dispatched after removal and reinsertion. | 旧处理器零派发，新处理器正确传递名称和参数。 / No stale dispatch. The fresh call preserves name and arguments. | `mutant-tests.log`, `green-focused.log` |
| 普通投影 / Ordinary projection | 旧投影可调用输入声明已变化的工具。 / A changed schema was accepted. | 保留兼容换装，拒绝不相等的版本或输入模式。 / Allow compatible replacement and reject changed schemas or versions. | `mcp_projection_requires_compatible_input_before_first_capture` |
| Provider 排队 / Queued call | 刷新后仍返回 `Ok(CallTool)`。 / A delayed future invoked the new catalog. | 交付新快照前、交付后才轮询旧调用，均未派发。新调用成功。 / Reject both unacknowledged revisions and delayed calls. A fresh call succeeds. | `pred.log`, `pgreen.log` |
| 刷新容量 / Refresh capacity | 早期修订即使没有提交快照也暂停派发。 / An intermediate change blocked dispatch even when submission failed. | 填满 128 个槽位后，本地拒绝保留原状态。已入队且无法确认结果时暂停，重新确认后恢复。 / Local rejection preserves the prior state. A submitted but uncertain refresh blocks dispatch until confirmation. | `admission-{red,green}.log`, `pass-focused.log` |

交付边界在 Aleph 提交操作的位置。出站处理器复用同一目录快照，`ProviderSession::enqueue` 返回后立即释放读锁。目录刷新未确认时该连接暂停派发，下一次成功同步后恢复。Provider 排队前记录已交付版本，使用工具或参数头之前再核对。需要同时更新 Core 和 Provider。Aleph 无法约束外部服务器在接收请求后自行更换实现。

The guarantee ends at Aleph's dispatch boundary. Handlers share the catalog used for registration. The read guard ends at `ProviderSession::enqueue`. An uncertain catalog blocks dispatch until a successful refresh. The Provider captures the issued revision before queuing and checks it before using the tool or its headers. Deploy both components. An external server controls its own implementation after receipt.

四项反向对照分别扩大调度约束、用新租约冒充旧租约、用新确认冒充旧确认、恢复静态采样接线，四项均按预期失败。同一轮另两项是上述真实目录与输入声明缺陷。采样启动检查是源码断言，回调测试在独立进程中覆盖缺省、显式拒绝、静态兼容、同名换装、默认切换、准入后完成、撤回和失效后不重试。

Four controls deliberately widened the scheduling claim, substituted a fresh lease or acknowledgment, or restored static sampling wiring. All failed as intended. The other two failures in `mutant-tests.log` are the real handler and projection defects above. Startup wiring is a source assertion. Isolated callback tests cover missing and declined slots, static compatibility, replacement, default switch, admitted completion, withdrawal and stale rejection without retry.

旧的嵌套采样分支在刚赋值为 `Some` 后再次匹配，移除后安装条件从 16 个变为 15 个。`gates/{base,candidate}.log` 逐项定位差异。自动检查同时要求模型初始化仍恰有一个安装与拒绝采样的条件。历史模块化方案中尚未接线的延迟激活已有工具型 WASM 的冷启动特例。定位表中的历史 `OnceCell` 现由 `CapabilitySlot` 承担。

The deleted nested check matched a value just assigned to `Some`. The inventory fell from 16 gates to 15. The census now also verifies exactly one sampling gate at model initialization. The historical modularization proposal predates tool-only cold WASM activation. The locator’s old `OnceCell` references predate `CapabilitySlot`.

## 代码规模 / Code size

以产品提交 `090f333f94` 对照 `226947e2de`。按原始清单单列结果，再把复现后新增涉及的 10 个生产文件同时纳入两侧。没有移动文件或新增生产模块。 / Compare the original inventory and the expanded scope on both revisions. No production modules were added or moved.

| 范围 / Scope | Before | Added | Removed | After |
|---|---:|---:|---:|---:|
| 冻结 48 个生产文件 / Frozen 48 | 65,297 | 420 | 61 | 65,656 |
| 追加 10 个生产文件 / Additional 10 | 6,381 | 121 | 47 | 6,455 |
| 合计 58 个生产文件 / Union, inline tests included | 71,678 | 541 | 108 | 72,111 |
| 6 个独立 Rust 测试文件 / Dedicated Rust tests | 17,279 | 334 | 28 | 17,585 |
| Harness 预算 / Harness budget | 5,784 | 0 | 0 | 5,784 |

合计增加 433 行（0.60%），减半目标为 35,839 行。整文件口径包括内嵌回归测试。删除了旧的启动实例捕获、重复的可选值分支，以及处理器调用时按名称重新选择当前目录的路径。没有用移动测试或改动统计范围抵消新增行。

The expanded inventory grew by 433 lines (0.60%). The target was 35,839. Whole-file counting includes inline regressions. Startup no longer captures a fixed model or checks an already populated option twice. Bound handlers no longer choose a new directory at call time.

测试与基准脚本另增 389 行、删 2 行，CI 增 8 行、删 1 行。5 份文档共增 469 行、删 3 行。没有提交生成物。 / QA and benchmark scripts added 389 lines and removed 2. CI added 8 and removed 1. Five documents added 469 and removed 3. No generated files were committed.

追加清单 / Additional paths (`additional.files`)

```text
crates/aleph-mcp-provider/src/binding.rs
crates/aleph-mcp-provider/src/runtime.rs
src/gateway/mcp_provider/client.rs
src/mcp/manager/mod.rs
src/mcp/manager/provider_catalog.rs
src/mcp/manager/provider_manager.rs
src/mcp/tool_bridge.rs
src/tools/adapters/mcp_adapter.rs
src/tools/handlers/mcp.rs
src/tools/handlers/registration.rs
```

## 双通道 / Live transports

两侧均由各自构建的服务端执行。每个场景先用本地 IPC 在关闭网络的 Core 上启动，经 IPC 启用 Gateway，再配对 WebSocket。两端同时操作同一个 Core。核对各自的预期结果，包括创建和删除频道确认后的首次读取。关闭网络后再读 IPC。Search 的编辑允许读到完整旧版或新版，确认后首次读取必须看到预期的新版本。客户端重叠不能证明服务端内部操作重叠。

Both builds started each scenario over local IPC with networking disabled. IPC enabled the Gateway. The paired WebSocket client and Desktop IPC shared one Core. Each response was checked against expected state, including the first read after channel creation and removal. IPC remained live after network shutdown. A concurrent Search read may return either complete revision. The first post-acknowledgment read must be current. Client overlap alone does not prove overlap inside Core.

| Receipt | Base | 090f333f94 |
|---|---:|---:|
| 并发读取 / Concurrent reads | 40 | 40 |
| 越权可见行 / Member rows | 0 | 0 |
| 意外上游连接 / Unintended upstream connections | 0 | 0 |
| 客户端重叠 / Client overlap (ns) | 1,759,061 | 1,153,078 |
| 频道创建和删除首读正确 / Correct channel first reads | 4/4 | 4/4 |
| Auto 交叠对数 / Overlapping Auto pairs | 3 | 3 |
| 执行交叠对数 / Overlapping execution pairs | 4 | 4 |
| 执行记录 / Execution records | 10 | 10 |

本地回执 / Local receipts include `dual-{a,c}/receipt.json`, `auto-{a,c}/dual.json`. Staged tool runs are archived under `qa-archive/.round1/`, with identical archived executables hard-linked after digest verification. Run `python3 qa/zahir_provider_dual.py SERVER OUT` and `python3 qa/auto_mode_dual.py SERVER OUT` with distinct output directories.

## 测量方法 / Measurement method

Linux x86_64, rustc 1.99.1, Cargo 1.99.1, Python 3.14.10. Both sides use the locked dev build with one job and Core debug info disabled. The sampling executable links the corresponding server build’s Core library. Pass `--cfg live_resolver` only for the new registration interface. The tool workload stages each server with its own Provider and the same local stdio fixture.

采样探针链接各自服务端的 Core 库，使用计数后端。每次执行先验证返回值和两个后端调用次数。旧绑定拒绝耗时只测模型准入。换装从注册返回开始计时，并单列发布和总耗时。真实工具探针先验证采样、刷新目录及刷新后首次调用，再对每个标记核对一次真实派发。独立剖析用已绑定模型、逐次解析模型、完整采样回调和工具清单读取。工具清单读取和调用的工作量不同，不能相减来推断执行成本。

The sampling probe validates responses and both backend counters. Denial measures model admission on a retired binding. Rotation timing starts when registration returns. Publication and combined time are separate. Real tool runs verify sampling, a catalog update and one fresh invocation before timing. Each echo marker must have one dispatch. Separate profiles cover a held model, per-request resolution, the sampling bridge and tool listing. Listing and calling have different workloads. Their difference cannot isolate dispatch cost.

```bash
cargo --config 'profile.test.package.alephcore.debug=0' test --locked -j 1 -p alephcore --lib --no-run
cargo --config 'profile.dev.package.alephcore.debug=0' build --locked -j 1 -p alephcore --bin aleph-server
cargo test --locked -p aleph-mcp-provider -- --test-threads=1
python3 scripts/measure_lease_identity.py --binaries "$PROBE_A" "$PROBE_C" --pairs 5 --revisions 226947e2de 090f333f94 --output "$OUT/sampling"
python3 qa/mcp_provider/measure_lease.py --binaries "$SERVER_A" "$SERVER_C" --providers "$MCP_A" "$MCP_C" --pairs 5 --revisions 226947e2de 090f333f94 --output "$OUT/tools"
```

剖析使用同一驱动加 `--profile` 和独立输出目录。 / Repeat with `--profile` and distinct output directories for profiling.

## 结果 / Results

在 5 对交替运行中，基线换装后 150 次新采样全部拒绝，后端收到 0 次请求。修改后 150 次都成功，A 和 B 各 75 次，每次只进入一个预期后端。发布后至首次成功的 p50 为 8,796 ns，p95 为 20,359 ns。计入发布后总耗时 p50 为 26,809 ns。旧绑定拒绝用例两侧均为 150 次拒绝、零后端调用。完整名称冲突的真实 stdio 对照中，基线发送 `qa_provider:qa_echo`，修改后发送预期的 `qa_echo`，见 `names-{a,c}.log`。

All 150 post-rotation baseline requests failed without a backend call. All 150 fresh candidate requests succeeded on the intended backend, split evenly between A and B. The first successful request after publication took 8,796 ns at p50 and 20,359 ns at p95. Both retired-binding controls denied all 150 requests without a backend call. The name collision probe recorded the expected unprefixed tool only on the candidate.

共 2,400 个正式观测，另有 400 个预热样本。每侧每轮 5 次预热、30 次计时，每个单元格为 p50 / p95，单位 ns。汇总百分位按 150 个样本计算，另列各轮 p50 的中位数和范围。吞吐只计串行操作计时区间。基线的 `rotate` 和 `publication_and_request` 包含拒绝，不与成功耗时比较。报告使用 `round1-{paired,profile}{,-tools}` 的原始记录和汇总文件。1 分钟平均负载采样范围为 1.26 至 1.99。

Each side ran five warmups and thirty measured iterations per round, alternating build order. Of 2,800 observations, 2,400 were timed samples after warmup. Cells show p50 / p95 in ns. Pooled percentiles use 150 samples. Median and range refer to round p50s. Rates count operations within timed sections only. Base rotation and combined rows include denials and have no valid speed ratio against successful work.

| Path (ns) | Build | 1 | 2 | 3 | 4 | 5 | Median p50 | Range p50 | Pooled | Ops/s |
|---|---|---|---|---|---|---|---|---|---|---|
| stable | base | 25351 / 32231 | 25510 / 37561 | 7465 / 11673 | 7428 / 8515 | 7307 / 7721 | 7465 | 7307–25510 | 7559 / 25994 | 65996.4 |
| stable | head | 7305 / 11826 | 7457 / 8752 | 7498 / 33797 | 7950 / 15381 | 7543 / 8578 | 7498 | 7305–7950 | 7543 / 26600 | 98064.9 |
| denied | base | 5289 / 7871 | 5416 / 5754 | 5114 / 6413 | 5250 / 5517 | 6950 / 8317 | 5289 | 5114–6950 | 5349 / 7180 | 174003.8 |
| denied | head | 5118 / 5370 | 5117 / 5433 | 5123 / 6223 | 5156 / 22860 | 5216 / 6989 | 5123 | 5117–5216 | 5148 / 16524 | 157669.7 |
| rotate | base | 23069 / 27022 | 6604 / 10160 | 6412 / 22791 | 6464 / 11116 | 6695 / 14126 | 6604 | 6412–23069 | 6626 / 23344 | 97773.7 |
| rotate | head | 8860 / 14863 | 8392 / 11782 | 9217 / 15861 | 8598 / 19303 | 8668 / 31853 | 8668 | 8392–9217 | 8796 / 20359 | 98296.6 |
| publication | base | 61768 / 73313 | 17707 / 27972 | 17532 / 61343 | 17161 / 26563 | 17699 / 34718 | 17699 | 17161–61768 | 17743 / 62576 | 36091.3 |
| publication | head | 18079 / 36940 | 17328 / 19998 | 19035 / 33340 | 17311 / 30674 | 17597 / 74882 | 17597 | 17311–19035 | 17920 / 36940 | 47780.2 |
| publication_and_request | base | 84254 / 96685 | 24376 / 35327 | 23863 / 84134 | 23590 / 33668 | 24456 / 43569 | 24376 | 23590–84254 | 24477 / 85864 | 26360.7 |
| publication_and_request | head | 27086 / 51460 | 25653 / 44106 | 28293 / 45421 | 25848 / 41879 | 26253 / 106735 | 26253 | 25653–28293 | 26809 / 51460 | 32151.8 |
| tools/call | base | 46336079 / 51276660 | 46420924 / 55031617 | 47239209 / 51651931 | 46629094 / 49209277 | 46856373 / 51768512 | 46629094 | 46336079–47239209 | 46744142 / 51768512 | 21.2 |
| tools/call | head | 48792245 / 66580555 | 45576517 / 52292407 | 46642255 / 50181301 | 47105057 / 62679358 | 46313229 / 52144371 | 46642255 | 45576517–48792245 | 47167223 / 52292407 | 20.5 |
| profile bound | base | 7089 / 9627 | 6978 / 8223 | 7141 / 11805 | 6817 / 7157 | 23473 / 30900 | 7089 | 6817–23473 | 7087 / 23589 | 92881.7 |
| profile bound | head | 6891 / 10289 | 6900 / 8379 | 7141 / 10189 | 6776 / 11362 | 6778 / 11636 | 6891 | 6776–7141 | 6896 / 10289 | 132048.2 |
| profile resolve | base | 7226 / 7573 | 7243 / 7753 | 7305 / 13938 | 7347 / 9426 | 7294 / 11880 | 7294 | 7226–7347 | 7288 / 9365 | 129898.8 |
| profile resolve | head | 7339 / 13898 | 7251 / 10193 | 7406 / 12005 | 24554 / 32236 | 6970 / 8161 | 7339 | 6970–24554 | 7378 / 24738 | 88242.6 |
| profile stable | base | 25225 / 38895 | 7421 / 11223 | 7333 / 9346 | 7329 / 11395 | 25416 / 34781 | 7421 | 7329–25416 | 7570 / 26771 | 64985.8 |
| profile stable | head | 7587 / 12923 | 7517 / 13144 | 7372 / 11041 | 26563 / 36689 | 26814 / 33683 | 7587 | 7372–26814 | 7904 / 27550 | 62536.1 |
| profile tools/list | base | 1954908 / 2605595 | 1617101 / 1835452 | 1762842 / 2177070 | 1767042 / 2243163 | 1681919 / 2234101 | 1762842 | 1617101–1954908 | 1737684 / 2275921 | 554.3 |
| profile tools/list | head | 1661046 / 2135065 | 1620517 / 1779522 | 1634433 / 1963139 | 1660483 / 2240192 | 1807589 / 2495005 | 1660483 | 1620517–1807589 | 1661046 / 2149247 | 575.0 |

稳定采样与工具调用的合并 p50 分别为基线的 99.79% 和 100.91%，均未达到 1%。基线稳定采样各轮 p50 相差超过三倍。把采样进程固定到逻辑 CPU 0，重复五对后，合并 p50 为 7,544 → 7,378 ns，p95 为 16,245 → 12,677 ns。新请求再次全部选对后端。详见 `pin-{paired,profile}`。真实调用的两侧耗时范围重叠。独立剖析没有确认可删除的重复工作或主要限速因素，未引入纯性能改动。

Stable sampling and real calls took 99.79% and 100.91% of baseline median time. Neither met 1%. Base round medians for stable sampling varied more than threefold. Five further sampling pairs pinned to logical CPU 0 yielded 7,544 → 7,378 ns at p50 and 16,245 → 12,677 ns at p95, with all backend counts correct. Real call ranges overlap. Profiling isolated no redundant work or dominant bottleneck. No speedup is claimed and no performance-only change was retained.

## 验收与限制 / Verification and limits

提交顺序 / Revisions

| Change | Commit | Evidence under `.superpowers/lease/` |
|---|---|---|
| 冻结基线 / Baseline | `36fb484bd3` | `manifest`, `base-focused.log` |
| 首次捕获与资源 / Capture and resources | `6d79257f9f`, `fd14c41672` | `t2-verified.log` (12), `t3-verified.log` (10) |
| 采样与迟到事件 / Sampling and late delivery | `889970cdf6`, `480d75e077` | `green-focused.log`, `t5-root.log` |
| 目录与队列 / Catalog and queue | `38b0c6b052`, `090f333f94` | `pass-focused.log` (40), `provider-all.log` |
| 实测与参考页 / Measurements and reference | `99d467fe03`, `6d761f06c4` | `round1.sha256`, `final-gates/` |

- Core 单测使用独立 HOME、ALEPH_HOME 和临时目录，串行运行。22,150 通过、0 失败、46 忽略，耗时 1,145.48 秒。41 个筛选条件命中 50 个用例。定向测试与全量有重叠，不累加。 / The rebuilt Core library suite ran serially in a private environment. All 41 inventory filters matched 50 tests in the full log. Focused counts overlap the suite. See `pass-full.log` and `pass-full.log.matches`.
- 首次全量的 18 个失败中，1 个揭示了过期的安装条件计数。其余涉及嵌入的技能、插件子模块、文件权限、用户目录和临时路径。测试环境补齐锁定的子模块并使用受控的根目录和设备挂载，保留生产检查。 / The initial 18 failures included one obsolete gate count. The rest required pinned submodules, private home paths, restrictive file creation permissions, a short temporary path and correct root and device mounts. Production checks remain enabled. See `full.log`, `retest-private.log`, `retest-short.log` and `run-pass`.
- MCP Provider 104 项库测试和 5 项 Linux 守护测试通过，1 个文档示例忽略。服务端构建与 `cargo check --locked -j 1 -p alephcore --bin aleph-server` 通过，仍有 64 个库警告。 / The Provider passed 104 library tests and 5 Linux guardian tests. One doctest was ignored. Server build and check passed with 64 library warnings. See `server-c.log` and `server-check.log`.
- 仓库契约、文本消融 3 项、计量脚本 29 项、双通道夹具 4 项、Harness 3 项、Rust 格式及差异空白检查通过。能力接线审计仍列出 2 个既有未连接项。CI 增加 Linux Provider 套件、两类触发路径和计量脚本发现。 / Local gates passed, including repository contracts, ablation, measurement controls, dual-transport fixtures, Harness and formatting. Wiring retained two known entries. The CI changes add Provider tests, push and pull request triggers and benchmark test discovery.
- 文档审计的基线和修改版都退出 1，648 项失败、24 项提示，逐字节相同。已有报告包含旧 WebChat 路径，也将 MCP 方法名 `tools/list`、`tools/call` 识别成文件路径。新增相对链接逐项检查，未降低门禁。 / The clean documentation audit still fails. The two reports match byte for byte, including obsolete WebChat paths and method names interpreted as paths. All newly added relative links resolved. No thresholds changed.
- 只验证了 Linux 本地构建。未运行托管 CI、macOS 或 Windows。未证明所有外部实现或所有适配器均能热换装。 / Verification covers local Linux builds. Hosted CI, macOS and Windows were not run. Coverage does not establish hot replacement for every adapter or external implementation.
