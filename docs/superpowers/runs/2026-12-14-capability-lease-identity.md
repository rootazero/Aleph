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
