# 语音对话 Capability / Voice Conversation Capability

## 目标与范围 / Purpose and scope

把 Aleph 的语音对话装配成一个独立、可替换的 provider。Core 在语音关闭时继续处理文字 Chat 和其他 Capability。启用但尚未使用时，仅发布可用性和配置状态。首次通过准入的语音操作启动独立进程，停用完成代表旧代语音操作和 provider 进程都已经收尾。

Ship voice conversation as a separately managed provider. Text Chat and other capabilities keep their existing Core paths. Enabled voice is cold until an authorized operation needs it. A completed stop means the outgoing generation and its process have finished cleanup.

本设计覆盖默认沉浸语音、opt-in TSX 整轮语音、现有 Gateway 语音 RPC、渠道语音消息、音频附件转写、Agent 语音生成和现有 ASR/TTS 设置与音色选择。用户已确认这些入口共用一个语音停用边界。`voice_call` 电话渠道的 Relay/PSTN 接入属于独立的电信渠道工作。该渠道保留当前显式未连接状态和受控 Relay 契约。已存在的云端与 BYO 服务继续由各自的运营方管理。

The included entry points are the default immersive Panel, opt-in TSX whole-turn Panel, current Gateway voice RPCs, audio messages on existing channels, audio attachment transcription, agent speech generation, and existing ASR/TTS and voice-selection settings. One voice toggle gates all these surfaces. The independently configured `voice_call` telephone transport keeps its existing Relay contract and unavailable state. External BYO and cloud services remain externally managed.

## 方案 / Approaches

| 方案 / Approach | 取舍 / Trade-off |
|---|---|
| 独立 provider 进程 / Separate provider process | 分离语音专用执行依赖，停用可回收进程，替换可验证握手与退出。需要版本化的流式 IPC 和三平台分发。 / Isolates execution and permits process reclamation. Requires versioned streaming IPC and three-platform packaging. |
| Core 内按需运行 / Lazy in-process runtime | 接线集中，能回收任务、连接和缓冲区。部署进程仍链接语音专用执行组件。 / Keeps integration local and frees live resources. The server binary still links voice-only execution components. |

用户已选独立 provider 进程。沿用 Aleph Skills 和 Terminal 的已验证制品解析、握手、代际准入及退出回收模式。Chord 的 `Attempt.activate` 证明接替等待与准入可分开。Cordis 和 Cordis-RS 的 disposer 证明清理归所属代，DSH `createScope` 提供同一清理完成信号。Pi Durable 的 replay 策略在这里体现为已提交的 Chat 转录可恢复，实时音频操作随连接与代终结。Pi P2 语音的 `SpeechPlayback` 代际栅栏适合现有 Panel 播放队列。

The chosen process boundary builds on Aleph's [Skills provider](../../../src/skill/provider/process.rs) and [Terminal reconciliation](../../../src/gateway/pty/provider/reconcile.rs). Chord informs takeover sequencing. Cordis and DSH inform generation-owned cleanup. Pi Durable informs the boundary between persisted Chat and live media. P2 voice playback illustrates fencing stale audio. See the [modularization survey](../../research/aleph_modularization_plan.md) and the [Capability architecture survey](../../research/Everything-externally-composable-is-a-Capability.md).

## 所有权与进程 / Ownership and process boundary

- **Core。** `ZahirFacade` 及其现有 registry/ownership 管理稳定的 `voice:conversation` Capability，使用现有 `Resource` kind 和实际支持的 facets。描述与状态观察使用同一 provider 事实源。冷热状态及故障从 `ProviderHandle` 和制品状态推导。Gateway 保留身份验证、授权、来源限制、连接/会话/回合绑定、Chat 准入以及 `voice.format` 的 LLM 调用。Core 只把已授权操作交给 provider。现有 `voice_input` 与 `chat.abort {run_id, run_only: true}` 继续保留精确的 Chat 语义。
- **Provider。** Bundled `aleph-voice-provider` 承载配置源批量 ASR、流式 ASR、语音合成和音色发现。语音专用执行组件放入 Core 不链接的实现 crate。Core 与 worker 只共享协议和通用基础设施。现有通用 `GenerationType::Speech/Transcription` 调用交给按需适配器，按 provider 名称和 operation 路由。多模态 provider 的 Image、Video 和 Audio generation 继续走当前执行路径。用 release feature 下的 `cargo tree` 证明 Core 没有 worker 实现依赖，并测试真实语音操作到达子进程。`reqwest` 和 WebSocket 传输依赖仍服务 Core 的其他子系统。
- **主机与界面。** 设备捕获和播放仍在浏览器或现有桌面 Media Bridge。Core 保留原生捕获专属授权和离线识别回退策略。平台运行时已拥有的离线识别任务接入 Core 的语音代取消和清理回执。共享 Panel 和 Leptos 兼容路由消费同一服务状态。渠道适配器把输入送给现有路由，再由共享语音入口处理。

Core owns the Capability, authorization and Chat effects. The child owns speech backend execution. Device capture and playback remain host I/O. Existing generic speech callers use the provider through a lazy adapter. Shared multimodal providers keep other generation operations in Core. Verify both the build dependency boundary and actual worker execution.

## 凭据、媒体与网络 / Credentials, media and network

- Core 每次提交操作时取得经授权的不可变后端配置快照。一条流从开始到结束使用同一快照。普通配置编辑或密钥轮换只影响新操作，保留进行中请求的现有行为。停用、显式重启、可信制品替换和授权撤销走代际关闭。秘密只随所选后端的操作通过私有 IPC 传入，日志与投影只记录经过清理的状态。
- Core 按现有授权和路径约束打开用户提供的文件、解码 data URL 或通过现有 SSRF 策略抓取输入，再以有界媒体数据发给 worker。worker 执行配置的后端请求。Core 管理本地输出写入与文件结果的归属，保留现有公开生成响应形状。对后端产物 URL 延续已有信任策略，限制大小和可用协议。
- 子进程使用清理过的启动环境，显式取得当前平台和部署已经使用的代理设置。按现有目标信任约束处理连接。代理配置及其凭据按秘密传递，覆盖直连和代理的兼容测试。

Operations capture their backend configuration at admission. A stream keeps its snapshot through completion. Ordinary key or configuration updates affect new work. Disable, restart, artifact replacement and authorization revocation close the applicable generation. Core mediates caller-owned media inputs and local output files, and the worker owns backend connections. Reuse explicit proxy configuration and preserve the existing destination trust policy.

## 启动、替换与停止 / Activation, replacement and stop

1. `[voice].enabled` 控制整个能力，缺省为 `true` 以兼容旧配置。`[voice.local].enabled` 继续只控制 BYO 选项。启用但尚未运行时，状态为 `Cold`。停用为 `Disabled`，对话、渠道语音、附件转写、Agent `speech_generate` 和所有通用 `Speech/Transcription` 入口均不启动进程。禁用的语音工具在发现时标为不可用，已发现的调用仍在执行准入处拒绝。文字 Chat 和附件原始处理沿用现有路径。连接协商、能力发现、状态查询和纯文字请求只读状态。
2. 对每个真实语音操作先判断现有授权、请求范围、大小和期限。通过准入的捕获、离线识别和格式化使用同一语音代的停用边界，按各自现有路径执行。只有实际需要独立进程内 ASR、TTS 或音色查询的调用才启动已校验的本机制品。并发调用共享一次启动和握手。状态与失败原因可观察，后续调用通过有界退避重试。
3. 子进程通过私有 stdin/stdout 接收版本化请求，支持并发操作 ID、取消与有界帧。批量媒体和流式 PCM 使用有界分块、队列和反压，保留原 Gateway `ack` 的接纳语义与 `finish` 的最终回执。阻塞和异常读写以有界超时收尾。子进程只获所选后端所需配置。
4. 管理入口沿用现有授权与配置持久化。`voice.status` 经过认证，只返回调用者可见的状态，诊断细节使用管理权限。`voice.restart` 使用现有后台管理授权，撤销当前代并回到可用的冷态。配置更新沿用 `config.live_apply` 的目标和完成回执。候选制品校验失败保留可用旧代并返回失败。停用先关闭准入，再取消旧代请求、流和捕获，通知已连接的 UI 停止当前媒体回合，等待已拥有的任务与进程清理。已接纳的 Chat run 继续遵循现有取消契约，Panel 使用所属连接和准确的 `run_id` 发送 `chat.abort`。退出或超时失败透出状态，旧代结果被拒收。Capability Groups 保持当前成员范围，语音使用自己的持久化开关。
5. 启用时空闲按需卸载，建议默认 120 秒。活动流、捕获和合成持有工作租约。卸载后入口和设置仍可用，下一次调用重新启动。Gateway shutdown 走同一收尾边界，由 `StartupResources` 等待，之后再关闭 Capability 投影。

Discovery and text Chat only read state. Authorized device capture, installed offline recognition and formatting share voice generation cancellation and use their existing execution paths. The first authorized request for worker-backed ASR, TTS or voice discovery starts the process. Cold describes the worker's inactivity. Provider-backed work acquires an active generation, then resolves and checks its executable Capability lease.

Install and discovery stay cold. One generation owns one process and all work admitted to it. Shutdown revokes admission before cancellation, waits for cleanup, and reports a failed or incomplete shutdown explicitly. Idle unload returns to `Cold`. Explicit disable persists and produces `Disabled`.

## 接线与清理 / Wiring and cleanup

1. 先列出现有入口与通用生成的调用者，固定默认 Leptos、TSX 和渠道的基线测试。为 pending、cold、ready、disabled、faulted 状态接通同一 Capability 事实源，既有 wire 方法和错误形状保留。状态可通过已经协商的事件通路刷新，带版本的旧客户端按现有 RPC 错误行为处理。
2. 把 `src/bin/aleph-server/commands/start/builder/handlers/settings.rs` 的原语音装配、`src/gateway/handlers/voice*.rs` 的语音执行、`src/gateway/voice/streaming` 的后端执行和 `src/bin/aleph-server/commands/start/builder/subsystems.rs` 的渠道语音快照接到新 provider。保留纯协议、权限、路由和回合所有权逻辑。`src/gateway/handlers/mod.rs` 的 Panel 投影从真实能力状态派生，兼容客户端也走服务端统一准入。
3. 删除重复的渠道 ASR/TTS 启动快照、无人使用的 Discord STT 注入分支、迁移后的驻留语音 provider 初始化，以及由统一生命周期替代的临时注册和清理路径。删除前通过调用者清单确认行为归属和外部兼容要求。
4. 在本地构建、桌面发行和已有的服务端发行链路中加入独立 provider 制品。使用 Terminal/Skills 的制品校验范式和平台进程守卫，制品缺失、协议不匹配时提供可诊断的错误。已有云端与本地 provider 配置可继续使用。
5. 更新 `docs/reference/FEATURE_LOCATOR.md` 的语音条目与模块图、`docs/reference/SUBSYSTEM_ROUTING.md`、语音配置/架构参考和受影响的发行及桌面文档。

Wire existing entry points first, move backend implementations behind the provider boundary, remove the duplicate paths after checking callers, and add the worker to existing release artifacts. Keep transport policies, application behavior and provider lifecycle separately testable through production entry points.

## 验收 / Acceptance

- 真实 Gateway 以无语音需求启动，能力查询和文字 Chat 前后 provider PID 不存在。禁用时跨 Panel、公开 RPC、渠道、附件和 Agent 工具验证不会启动进程，已缓存在客户端或 Agent 的语音入口返回相应不可用结果。有效并发首调只产生一个 provider 进程。
- 经过真实 Gateway 的 Panel 默认路径、TSX 整轮、配置的 BYO 和云端回退、流式结束与 WAV 回退、渠道转写与合成正常。覆盖语音设置、冷态枚举和音色真实查询、同平台原生 Media 路径。
- 停用、断线、打断、替换、进程退出与 Gateway 关停分别验证实际效果。断言麦克风/流归属释放、待处理调用结束、旧代结果被拒、子进程已回收，原连接只撤回自己已接受的 Chat run。覆盖进行中的启动和两个并发管理操作。
- `qa/nsh_voice` 作为生产入口基线。用真实子进程、受控的 ASR/TTS 服务与至少本机平台验证打包制品和停止回执。三平台门禁区分本机实测、CI 静态构建、真实设备/环境验证。运行对应 Rust 和 UI 检查，记录启动和关停的进程状态以及可复现的资源测量方法。

Verify process absence on cold boot, single start on concurrent demand, actual process reap on stop, generation fencing, compatibility and exact media/Chat ownership. Record observed platform and resource evidence with the relevant release checks.

## 实施留给方案拆解的细节 / Implementation choices left to planning

协议 crate 的布局、构建过程中可复用的 workspace 组件、测试夹具分配和日志字段由实施计划确定。保持当前公开方法和可用语音方言。`ProviderHandle`、ownership 与现有投影保持唯一事实源，新增 supervisor 只持有语音资源及其异步控制。按现有 IPC、TLS 和打包约束落实，新增依赖需由具体能力缺口支撑。

Choose file boundaries, existing reusable IPC code, and fixture layout during implementation planning. Keep current public methods and supported dialects. The supervisor owns only live voice resources and their asynchronous control.
