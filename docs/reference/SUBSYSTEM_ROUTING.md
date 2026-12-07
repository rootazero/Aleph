# Subsystem Routing (Read Before Editing)

> **改动任何子系统前先查对应行。** Tier 1 只放指针；详情在这里。
>
> **FL** = [FEATURE_LOCATOR.md](FEATURE_LOCATOR.md)（`FL §x.y` 指它的正文章节）；**E.N** 指它的**附录 E** 判据分组。真机装置的**每个阶段在证明什么**见 [`qa/README.md`](../../qa/README.md)。

| 你要动的目录 | 先读 | 判据 | 真机 QA |
|---|---|---|---|
| `src/harness/` | [HARNESS_PHILOSOPHY.md](HARNESS_PHILOSOPHY.md) · [`src/harness/CLAUDE.md`](../../src/harness/CLAUDE.md) · FL §3.1 | E.0 | — |
| `src/thinker/` `src/context/` | FL §2.1 §2.3 §2.18 §2.19 §2.20 | E.1 | — |
| `src/tool_output/` | FL §2.7 §3.14 | E.2 | — |
| `src/tools/` `src/builtin_tools/` | [TOOL_SYSTEM.md](TOOL_SYSTEM.md) · [SECURITY.md](SECURITY.md) · FL §3.2–§3.14 | E.3 | — |
| `src/skill/` `crates/aleph-skills-*` | [SKILLS_CAPABILITY.md](SKILLS_CAPABILITY.md) · FL §3.11 | E.7 E.10 E.15 | [`qa/skills/provider_lifecycle.py`](../../qa/skills/provider_lifecycle.py) |
| `src/builtin_tools/file_search/` | FL §3.4 | E.0 E.3 | `qa/file_search/run.sh {floor,page,reach,steer}` · `cargo bench --bench file_search_scan` |
| `src/gateway/` | [GATEWAY.md](GATEWAY.md) · [`src/gateway/CLAUDE.md`](../../src/gateway/CLAUDE.md) · FL §4.8 §5.6 [§5.14](FEATURE_LOCATOR.md#telegram-channel) §5.18 §5.26 §6.9 | E.4 | `qa/channels/run.sh {reach,errors,approval}` · `qa/resume_boundary/run.sh {claims,denied,rewind,knobs,holes,parked,unanswered,ratchet,parallel,undecodable,attribute,tombstone}` |
| `src/gateway/btw/` | FL §4.14 的机制图 · [SECURITY.md](SECURITY.md) 只读地板 | E.4 | `qa/btw_tui/run.sh {frames,promote}` |
| `src/gateway/session_store/` `session_manager/` | FL §6.9 | E.0 | `qa/session_order/run.sh` |
| `src/gateway/pty/` `crates/aleph-terminal-provider/` `interfaces/panel/modules/Terminal.tsx` | FL §6.11 · 判据清单 §0（分派表的静默 no-op · 有损可观测量） | E.0 | [终端验证 / Terminal verification](TERMINAL_RUNTIME.md#终端验证--terminal-verification)：验证 Core 接线、真实 Gateway 与 companion 进程回收 |
| `src/gateway/mcp_face/` | [GATEWAY.md](GATEWAY.md) MCP 面 · FL §5.27 | E.4 E.9 | `qa/mcp_face/run.sh {handshake,tools,auth,list_changed,deny}`（每阶段证明什么见 [`qa/README.md`](../../qa/README.md)） |
| `src/gateway/mcp_provider/` · `src/mcp/manager/` · `crates/aleph-mcp-provider{,-ipc}/` | [MCP Capability](MCP_CAPABILITY.md) · FL §3.9 / §5.20 | E.4 E.9 | `qa/mcp_provider/run.sh` 与 Provider / IPC tests |
| `src/memory/` `src/memory/notes/` | [MEMORY_SYSTEM.md](MEMORY_SYSTEM.md) + memory/ 三分册 · FL §2.5 §2.9 §2.16 | E.5 | `qa/memory_curated/run.sh` |
| `src/providers/` | [MODEL_CATALOG.md](MODEL_CATALOG.md) · FL §3.6 §4.9 | E.9 | — |
| `src/spend/` `src/providers/metering.rs` | FL §5.22（round-7 的 per-principal 美元上限：`[policies.spend]` → `SpendLedger` → 两条执行臂）· FL §5.25（`install_ledger` / `install_policy` 两个进程级句柄——`MeteringProvider` 的生产构造点散在多个模块（普查 `rg "MeteringProvider::new\("`，剥掉测试模块），所以裁决是进程级而非构造参数穿线） | E.0 E.9 | `qa/spend_budget/run.sh`（**需要真 python3**，Windows 主机上是 UNRUN 而不是 PASS——见 [`qa/README.md`](../../qa/README.md) 该条目） |
| `src/search/` `src/builtin_tools/search.rs` | FL §3.18 | E.3 E.9 | `qa/web_search/run.sh {reach,order,degrade,empty,fanout,demote}`（SearXNG 是唯一能指向 mock 的后端，其余八个由 `src/search/providers/capability_census.rs` 在源码级覆盖）|
| `src/browser/` `crates/aleph-browser-provider*/` `src/gateway/browser_provider/` `src/builtin_tools/browser_tools/` | [Browser Provider](BROWSER_PROVIDER.md) · FL §3.12 | E.9 | [Browser QA scenarios and Linux PSS](../../qa/README.md) |
| `src/extension/` · `src/discovery/` · `src/gateway/handlers/plugins/` · `src/gateway/native_plugin/` | [插件系统 / Plugin system](PLUGIN_SYSTEM.md) · FL §3.10 | E.0 E.4 E.9 | [`qa/plugins/run.sh`](../../qa/plugins/run.sh) · [`qa/plugins/bench_ingestion.py`](../../qa/plugins/bench_ingestion.py) |
| `src/mcp/` · `src/hub/` | FL §5.20 §5.24 · [ALEPH_HUB.md](ALEPH_HUB.md) FL §5.21 | E.9 | `qa/plugins/run.sh` |
| `src/loop_graph/` `src/workflow/` · `src/identity/` | [GRAPH_LAYER.md](GRAPH_LAYER.md) FL §4.12 · [AGENT_IDENTITY.md](AGENT_IDENTITY.md) FL §5.17 | E.3 E.0 | — |
| `src/config/` `src/diagnostics/` | FL §5.8 §5.9 §5.10 §5.24 | E.8 E.3 | — |
| `src/capability/settings.rs` · `capabilities.settings.*` · CLI / NSH | [Capability activation settings / 能力启停设置](CAPABILITY_SETTINGS.md) | E.4 E.7 E.8 | `cargo test -p alephcore --lib capability_settings` · `cargo test -p aleph-cli capability_settings` · `just panel-tsx-test` |
| `src/sandbox/` `crates/aleph-sandbox-provider/` `crates/aleph-sandbox-provider-ipc/` | [SANDBOX.md](SANDBOX.md) · FL §3.7 §3.8 §3.15 · [RELEASE.md](RELEASE.md) | E.7 E.13 E.14 E.15 | [Installed lifecycle](../../qa/sandbox/release_lifecycle.py) · [Gateway cold start and live config](../../qa/sandbox/gateway_startup.py) · [Managed browser](../../qa/browser_managed/run.sh) |
| `src/orchestrator/` | [AGENT_SYSTEM.md](AGENT_SYSTEM.md) · FL §3.16 · run 的 flow 通道契约（`FlowRequest.event_tx` · `flow_event_channel` · `FlowStreamEvent::Trace`）→ FL §6.13 | E.0 E.4 | — |
| `src/a2a/` | [A2A.md](A2A.md) · FL §4.15 | E.0 · E.4 · E.9 | `qa/a2a/run.sh gateway <sdk-version>` |
| `src/agents/` `src/teams/` · `src/tasks/cron/` `src/tasks/heartbeat/` | [MULTI_AGENT_SYSTEM.md](MULTI_AGENT_SYSTEM.md) FL §4.4 §4.5 §4.13a–c（cron/heartbeat 是孪生，共用 `src/tasks/shared/{alert,delivery}.rs`） | E.0 | `qa/teamchat_rooms/run.sh` · `qa/agents_viz/run.sh {claims,panel}`（直播树 = **后台** tracker 的视图，同步 `run` 孩子不发树事件） |
| `interfaces/panel/modules/Team*` · `src/gateway/handlers/teams/` · `src/gateway/handlers/observation.rs` | [团队工作台 / Teams workspace](FEATURE_LOCATOR.md#66-团队工作台-teams-workspace) · [V1 contract / V1 契约](GATEWAY.md#teams-workspace--团队工作台) | E.0 E.6 E.7 | `nsh test interfaces/panel` · [真实 Gateway 夹具 / Live Gateway fixture](../../qa/nsh_s2_shell/README.md#teams-workspace--团队工作台) `--teams-workspace` · `--teams-board-profile` |
| `desktop/` | [DESKTOP_SHELL.md](DESKTOP_SHELL.md) · [WINDOWS_RUNTIME.md](WINDOWS_RUNTIME.md) · [LINUX_DESKTOP.md](LINUX_DESKTOP.md) · [DESKTOP_BRIDGE.md](DESKTOP_BRIDGE.md) · FL §7.1–§7.4 | E.6 | [NSH Phase10 local macOS scope](../superpowers/runs/2026-11-21-phase10-closeout.md) — amended Quit limits; physical multi-display NOT TESTED |
| `interfaces/panel/{src/terminal.rs,modules/Terminal.tsx,shell/PanelRightWorkspace.tsx,shell/TerminalSettings.tsx}` | [终端运行时 / Terminal runtime](TERMINAL_RUNTIME.md) · FL §6.11 | E.0 E.7 | `just panel-tsx-test` · `cargo test -p aleph-panel-ui --lib` · [真实 Gateway、NSH Web 及 PTY / Live Gateway, NSH Web and PTY](../../qa/terminal/nsh_terminal.py) |
| `interfaces/panel/` + `shared/ui_logic/src/{panel,prefs}/` + `desktop/nsh-shell/src/panel_{surface,host}.rs` | [DESKTOP_SHELL.md §NSH Panel migration](DESKTOP_SHELL.md#nsh-panel-migration--panel-迁移) · [S2 design](../superpowers/specs/2026-11-23-nsh-panel-s2-customizable-shell-design.md) · [S3 design](../superpowers/specs/2026-11-24-nsh-panel-s3-chat-slice-design.md) · [prefs design](../superpowers/specs/2026-11-24-nsh-panel-prefs-design.md) | E.6 E.7 | `just panel-tsx-test` · `cargo test -p aleph-nsh-shell --features tsx-panel` · [`qa/nsh_s2_shell/`](../../qa/nsh_s2_shell/README.md) · [`qa/nsh_s3_chat/`](../../qa/nsh_s3_chat/README.md) (`--continuity`: session restore and anchored scrollback / 会话恢复与翻页) · [`qa/nsh_prefs/`](../../qa/nsh_prefs/README.md) (macOS, real Gateway + Chrome) · `cargo test -p shared-ui-logic prefs` |
| `interfaces/webchat/` | [DESKTOP_SHELL.md](DESKTOP_SHELL.md) · FL §4.7 §6.8 §6.9 · [CANVAS.md](CANVAS.md) · FL §6.10 | E.7 | `qa/picker_nav/run.sh` · `cargo test -p alephcore --features test-helpers --test canvas_wire` |
| `src/gateway/voice/` · `crates/aleph-voice-provider{,-ipc}/` · `crates/aleph-generation-api/` | FL §6.5 · [Release](RELEASE.md) | E.0 E.10 E.13 E.15 | [Voice QA](../../qa/nsh_voice/README.md) · `cargo test -p aleph-voice-provider-ipc -p aleph-voice-provider` |
| `src/canvas/` + Panel canvas 视图 | [CANVAS.md](CANVAS.md) · FL §6.10 | E.7 | `qa/canvas/run.sh` |
| `src/browser/live/` + `browser.viewer.*` + Panel Browser 体 / TUI `viewer_launcher` | [BROWSER_LIVE_VIEWER.md](BROWSER_LIVE_VIEWER.md)（进行中；`BrowserLiveRuntime` composition、Panel 事件/Frames grant-launch、TUI paired/browser 接线已实现于编译/单测级；生产 viewer 仅合法 origin opt-in、默认 deny-only；受保护 Panel auth / 真实 E2E pending） | E.7 | 见文档 §4 状态表 |
| `interfaces/tui/` `interfaces/cli/` `shared/protocol/` | FL §5.4 §5.11 §5.13 §5.23 | E.0（跨 crate wire 契约） | `qa/agents_viz/run.sh claims`（无过滤连接 = TUI 的形状；没有 pty，不启动 `aleph-tui`） |
| `shared/ui_logic/` + 呈现侧信道（`protocol/src/{file_change,context_breakdown}.rs` · `src/exec/masker.rs` · `handlers/{tool_output,context_breakdown}.rs`）+ trace 镜像（`execution_engine/{agent_trace_emit_sink,run_trace_sinks}.rs`） | [TRANSCRIPT_RENDERING.md](TRANSCRIPT_RENDERING.md) · FL §6.13 | E.0 E.1 E.3 E.4 E.7 E.10 | — （2026-10-15：TUI 已消费 `reducer` / `step` / `detail` 与 `trace.tool_output`；历史阶段边界与当前验收见 TR §7.5 和 [本轮交付记录](../superpowers/plans/2026-10-14-tui-streaming-interaction-refactor-delivery.md)。Shared presentation is active in TUI; live Gateway acceptance remains pending.）|

> **对照表已做完，别重做**：openclaw · codex · hermes · pi · LangGraph · RouteLLM/LiteLLM/Bifrost · DeepSeek-Reasonix · FluidVoice/WhisperLive · SkillOpt · buzz · deepseek-harness。逐项结论与"刻意不做清单"都在对应 reference 文档里。
