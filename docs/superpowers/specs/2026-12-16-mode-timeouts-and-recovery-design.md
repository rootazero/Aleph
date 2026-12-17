# 模式超时、撤销与跨平台恢复设计 / Mode timeouts, revocation and cross-platform recovery

2026-12-16 · `mode/m3rc` · 方向已选 B/B/B，书面设计待批准。 / Directions selected, written design awaiting approval. [任务及参考资料 / Brief and sources](../prompts/2026-12-15-mode-timeouts-and-recovery.md) · [架构红线 / Redlines](../../reference/REDLINES.md) · [子系统路由 / Routing](../../reference/SUBSYSTEM_ROUTING.md)

## 目标与范围 / Intent and scope

让用户在相同分类质量下尽早收到正确模式的有效内容，撤销后不能再输入，客户端能够区分自然结束、确认停止和未知结果。修复当前支持范围内的跨平台回归。保留完整行为、相同测量口径及 100 倍加速和生产代码减半的挑战。禁止用放宽时间、取消检查、搬移代码或缩小样本换取达标。 / Deliver the first useful content in the right mode without losing classification quality. Deny input after revocation and distinguish completion, confirmed stop and unknown outcomes. Repair regressions within supported platforms. Keep the 100× and half-size challenges with unchanged paths, features, checks, budgets and denominators.

Rust Core 独占应用状态与授权。可发现、调用、替换、订阅和管理的能力遵循 Capability，保持 Zahir 作用域和租约、薄 Harness、R10。探针只读观测。宿主只适配协议，复杂界面复用 Panel。Windows 仍只发行 Remote。本轮不开放 Windows Local，不引入新模式、路由关键词、协议版本或额外模型请求。 / Core alone owns state and authorization. Preserve Capability composition, scoped Zahir leases, thin Harness and R10. Observers cannot decide routes. Hosts adapt protocols and share Panel. Windows ships Remote only. No new mode, keyword router, protocol revision or extra inference.

## 基线与证据缺口 / Baselines and gaps

固定启动 `main` 为 `9b4680d629501444657f6cbc3a170be1f0bda725`。仅在新建 `.worktrees/` 下工作。`m3rb` 基线，`m3rp` 探针，`m3rc` 候选，`m3rf`、`m3rh` 历史复现。各自 `.superpowers/2026-12-15/9b4680d629/` 保存本地原始证据。下列文件名分别指探针和基线的该目录。最终提交脱敏副本及复算入口，禁止依赖临时工作树交付。 / Pin startup main above. Keep separate baseline, probe, candidate and historical trees. The following evidence names refer to task-local archives. Publish sanitized data and reproducible checks in the final local commits.

|证据 / Evidence|观测与边界 / Observation and limit|
|---|---|
|`m3rp` `auto-20ca8daccfef.json`, `auto-gap.md`|72 个唯一运行，34 个 Core 时序。旧公告 2615.61 ms 完成却 5012 ms 回退。启动版空闲两次 Work 2802/2786 ms。真实线上注入日志阻塞后完成 2859.96 ms、Chat 5008 ms。另一次完整结束 5039.368 ms，Core 截止时未收到分类响应头。 / Two distinct mechanisms reproduce timeouts. Historical causality is underdetermined. The bridge is not a native provider measurement.|
|`m3rp` `caltrace2/effect.json`|有其他编译负载，16 对客户端配对中位差 +5.936 ms，95% 区间 [−24.6715,25.2685]，顺序效应相反。 / Loaded calibration with opposite order effects. No speed claim.|
|`m3rb` `shell-gap.md`, `batch5`, `free1`, `frozen1` 对应 `*-shell.json`|固定消费者 3/3，原 Panel 1/31。驱动至审批后 10/30，20 次 Done(0) 违反 Killed。仅冻结子组 30/30。6 次 FIFO 空队列 HUP 早于退出观测 279–2939 µs。 / One poll can stall before approval. Closing the writer races delivery of Cancel. Observation gaps are not syscall times.|
|`m3rb` `archive-windows.json`, `rust-gap.md`|历史 21,557 通过、31 失败、41 忽略。20 个 IPC 及另一个 readiness 涉及平台门槛。Windows 拒绝检查 12/12，Linux 同名 30/30，IPC 23/23。 / Rejection and Unix passes cannot certify Windows transport. Windows full compilation hit LLVM OOM. Three-revision singleton and group runs remain open. Windows-test SSH closed before deployment.|
|`m3rb` `rust-startup.md`, `deb-run1-summary.jsonl`|Debian 历史 21 个失败目标首次 18 个失败，工具补齐后浏览器 23/23、元数据 7/7。73 个定向 Core 测试通过。文档清单编译被 OOM 终止，PID 91283，匿名 RSS 13,400,652 KiB，外层退出 0 不算通过。 / Browser and metadata controls passed. Docs, helpers and complete ignored lists require verification.|

四图使用 SHA 对齐的相关源码快照和 AST。按 Aleph、Cordis、pi、deepseek-harness 顺序为 4154、265、920、421 个节点。图谱用于定位。Cordis 服务退出、pi 模型绑定、deepseek-harness 目录与工具投影的做法仅作为参照。实际决策回读本仓库源码。 / Four scoped AST graphs aid navigation. Service disposal, model binding and tool projection are reference patterns only. Verify decisions against Aleph source.

## 方案比较 / Approaches

用户分别选定三项 B。A 为原始程序及原始断言，另列仅修正观测夹具的控制组，C 只在触发条件成立后重新设计并取得批准。 / The user chose B on each axis. Preserve untouched controls and separate fixture-only controls. Escalation to C requires new design approval.

|领域 / Area|A 保持现状 / Control|B 选定 / Selected|C 扩展条件 / Escalation|
|---|---|---|---|
|Auto|同步打印可阻塞写回 / Synchronous logging delays replies|完整校验后优先写回，分离日志，代价是观测队列和收尾检查 / Validate then reply before telemetry, with bounded collection and drain checks|若原生和桥接证据都指向跨层预算损耗，再评估截止传播和流式重构，涉及取消兼容 / Consider budget propagation only with measured cross-layer losses and cancellation compatibility.|
|Shell|关闭写端与 Cancel 竞争 / EOF races Cancel|立即封禁输入，复用现有退休握手，承担断连清理成本 / Fence input and coordinate retirement with disconnect cleanup|若无法证明唯一终态或无残留，再设计带身份的终止事务和协议迁移 / Consider versioned termination transactions only if ownership or terminal uniqueness cannot be proven.|
|Windows|宿主拒绝使传输断言不可达 / Host refusal masks transport checks|分别验证产品拒绝与真实管道，增加测试装配成本 / Split product and real pipe tests with test-only setup|正式开放 Local 需另立安全设计和独立账户验收，本轮排除 / Shipping Local requires separate security design and independent-account validation.|

## 一、分类与首响应 / Classification and first content

1. `src/gateway/execution_engine/turn_mode.rs` 保留先建立预算再读上下文，取全局截止和开始后五秒的较早者。同次就绪按取消、截止、推理处理。`src/capability/mode.rs` 同一快照提供候选声明，完整响应后复验路由和选中模式的租约。回退也复验并保留原因。 / Preserve the earlier deadline, cancellation priority, snapshot and post-inference lease validation including checked fallback.
2. 在 `qa/mode_round2/live.py` 的分类路径收齐非空文本片段，要求同一请求、模型、正常结束原因、最终文本和累计片段一致，按现有合法标签规则校验。冲突、空响应、错误或迟到响应按现有错误路径处理，不能将合法前缀提前当结果。执行模型的增量流不缓存到结束。 / Check request and model identity, normal completion, final text agreement and valid complete labels. Reject partial, inconsistent or late responses. Preserve streaming execution.
3. 优先采用每请求有界事件记录和独立收尾器。`qa/auto_mode_gateway.py`、`qa/nsh_s3_chat/fixture_provider.py` 在分类写回前只追加内存事件，先发送并刷新完整响应，再序列化日志。线程汇合不能等待日志接收方。按请求隔离分类、辅助调用及执行。断连、取消、写入失败均记结果。队列满时记录缺失计数并令该样本验收失败，绝不阻塞路由或静默丢证据。退出时核对入队和落盘，收尾失败使运行非零。禁止更改安全审计和业务持久化顺序。 / Buffer bounded measurement events per request. Flush replies before telemetry serialization. Joining must not depend on the log sink. Distinguish auxiliary calls, classification and execution. Overflow, disconnect and drain errors remain observable. Missing measurements invalidate the run without blocking routing. Preserve durable audit semantics.
4. 关联 `run_id`、请求和尝试编号。记录排队、上下文、预算、桥接入队出队、上游发送、首字节、首正文、首个非空文本、完整标签、结束、写回刷新、Core 读解析、租约复验、决策、执行请求和客户端首个有效块。只在同进程单调钟内作差。共享内核钟另列校准误差，跨域仅用因果顺序和边界，不相减。不可观测字段记缺测，网络与上游无法拆分时合报。不存原文、仓库内容、历史、载荷和凭据。 / Correlate run, request and attempt across the listed stages. Subtract only within a clock domain, calibrate shared clocks, annotate overlap and unknowns, and keep upstream plus network combined where necessary. No sensitive payloads.
5. 复跑两平台脚本，固定 2558.69 + 56.92 ms、计时前后各加 2550 ms、日志延迟 3000 ms、分段、尾缀、延迟结束、最终正文冲突、4900/5000/5100 ms 及取消。另用受控时钟确定同次就绪优先级。日志阻塞对照必须在有足够余量时仍返回 Work，原始程序要能复现超时。真实迟到仍应回退，取消后无执行。若桥接等待未消失、分类退化、泄漏或丢证据则拒绝该改动。 / Replay the listed controls with deterministic tie tests. A stalled log sink must no longer change an otherwise timely classification. Real overruns still fall back. Reject regressions, leaked work or lost data.

### 分类质量与保留条件 / Quality and retention criteria

独立审阅提出线上波动的判定问题。以下为本设计提出的验收口径，沿用第二轮配对区间规则。 / The builder review raised online variability. These proposed gates extend the prior paired-interval rules.

- 冻结 `qa/auto_mode_cases.jsonl` 的 Git 内容，SHA-256 `7251767e7a465a9635918ae7ab82f19dd7554848cecafa71c4cfa543082d5298`。32 条中 Chat 9、Work 8、Code 8、Design 7。固定合法响应逐条核验标签、来源、调用次数、执行提示、工具与 Schema 指纹。固定非法响应、超时和取消核对原因及执行次数。任何非预期差异都阻止保留。日志阻塞被消除、冲突标签被拒绝是明确预期变化。 / Freeze the 32 cases and compare each scripted outcome, origin, calls, prompt and tool fingerprints. Require exact negative controls. Only removal of log-induced timeouts and rejection of inconsistent labels are intended differences.
- 真实线上使用同一模型版本、配置和合成输入，按预先固定顺序配对交替。分别给出完整有效标签准确率、全部合格请求最终选择正确率、无效响应率和自然超时率，逐模式和总计均列分子分母。回退碰巧选对不能算模型分类正确。强制注入与自然失败分表，失败、缺失、取消逐条登记，不能只看成功配对。 / Pair online inputs at fixed model and settings. Report overall and per-mode counts for valid-label accuracy, final selection across eligible requests, invalid replies and natural timeouts. A lucky fallback cannot count as a correct classification. Separate injected failures and retain incomplete attempts.
- 候选减基线，按完整进程对重采样。总体或任一模式的准确率差 95% 区间上界低于零，或无效率、自然超时率差下界高于零，撤回对应改动。单例逆转先用相同分段和顺序重放，若可归因于候选则立即阻断。跨零、顺序反转或覆盖不足扩至至少 16 对，仍不明确则标未证实，不宣称等价。另要求纯性能改动的对应阶段及首响应 p50 或 p95 有改善证据，另一项无可重复退化。正确性修复与性能收益独立验收。 / Bootstrap whole process pairs. Roll back if the 95% interval for accuracy change lies below zero overall or in any mode, or invalid or natural timeout rates rise above zero by that rule. Block reproducible candidate-caused regressions immediately. Extend inconclusive or order-sensitive samples to at least 16 pairs. Unresolved differences remain unproven. Speed claims require a faster affected stage and better first-content median or p95 without reproducible regression in the other. Assess correctness separately.

## 二、配对 Shell / Paired Shell

**拒绝一次输入与终止整个进程分开处理。** `tests/paired_shell_gateway.rs` 的大部分变体要求拒绝后仍可看到 Running 和原输出，然后显式调用 kill。Busy、单次取消或授权失效不能擅自转为终止命令。 / Denial of an operation and stopping a job are distinct. Preserve the original live-output check before explicit kill. Do not turn a busy or cancelled attempt into a process stop.

- 修复夹具时用实际审批编号、进程、会话及运行关联。持续驱动至对应审批发布，暂停待决输入，完成变更再恢复。保留首次 Pending 检查、精确拒绝原因、原输出、30 秒外限和 5 秒等待。账户重新激活不得放行旧对象或发新卡。检查 `src/tools/scoped/dispatch.rs` 和会话守卫的错误优先级，保留未授权调用方的不可见性。 / Drive until the matching card, park, mutate then resume. Preserve exact denials, timing and output. Reactivation cannot revive stale calls or reveal restricted tools.
- `src/sandbox/shell_lifecycle.rs` 在现有互斥保护下让终止令牌立即使新输入和已排队写入失效。提交写操作前在同一保护下复验。把运行中固定管道的写端转为仅待关闭，不能再写。显式 EOF、未启动拒绝、模糊写入和普通非固定流分别保留原有安全处理。禁止持锁跨 await。 / Invalidate writes under the existing fence. Retain only a non-writable retiring handle for an active fixed pipe. Keep explicit EOF, pre-spawn refusal, ambiguous write and ordinary streams distinct. Do not await under the lock.
- `src/sandbox/provider/mod.rs` 每个 job 至多发送一次 Cancel。Provider 在 `crates/aleph-sandbox-provider/src/sandbox/platforms/common.rs` 先确定已退出或已接受停止，再通过现有 `InputRetired` 要求释放写端。Core 幂等关闭后回复 `InputClosed`。沿用协议 5 和现有 500 ms 确认边界，执行严格子组终止、回收和输出收尾。重复、跨 job、晚到事件不能重定向或覆盖状态。 / Send Cancel once per job. Let the supervisor select exit or stop before retiring the pipe. Close idempotently and acknowledge. Retain protocol 5, the 500 ms bound, group teardown and output drain. Reject stale or misrouted events.
- 连接丢失、发送失败、握手失败或任务销毁时，独立清理路径封禁并释放本地写端，验证 Provider 断开清理和子组回收。不能因持有退休句柄无限等待。证据不足则保留未确认槽位和既有错误，不产生虚假完成。无法证明无残留时阻止交付。 / On disconnect, send failure, failed handshake or task drop, release the local handle and verify provider cleanup. Retain unconfirmed slots on uncertain reap. A leaked group blocks acceptance.

|决定事件 / Decision|注册表与客户端 / Registry and clients|
|---|---|
|Provider 先观察真实退出，已确认回收 / Exit first, reaped|保留 Done 与真实退出码和输出，仅正常完成广播一次。 / Preserve Done, code and output. Publish completion once.|
|Provider 先接受停止，已确认回收 / Stop selected, reaped|Killed 唤醒等待者，保留原始退出证据，不伪造信号、不广播正常完成。 / Wake waiters with Killed, keep native status separately, no normal completion broadcast.|
|只有请求或缺少回收确认 / Request only or reap unknown|Stopping 或现有未知错误，不能写 Done 或 Killed。 / No terminal verdict until confirmed.|

`process_registry.rs` 只允许一个终态提交。复测固定消费者、Panel 普通路径及全部 16 变体，每次独立进程。先核对完整和忽略清单。两种顺序重放，包含 EOF、断连、忙碌、取消、主动退出、取消与退出同时就绪、丢确认、重复停止和多等待者。非消费观察 FIFO、pidfd、空子组、输出字节、日志和客户端事件。正常调度同样必须通过，冻结仅作反事实控制。 / Verify unique settlement with the complete matrix, both orders, normal scheduling, lost acknowledgments and multiple waiters. Check actual IPC, child group, bytes, journal and client outcomes. Freezing is diagnostic only.

## 三、Windows 与 Rust / Platform and Rust contracts

`shared/client/src/local_ipc.rs` 的可用性及 `GatewayServer::serve_listeners` 的生产门槛原样保留。产品测试覆盖 CLI、Dual 和仅 DesktopIpc，在绑定前返回明确错误，无就绪通知、无残留端点，地址可复用。Unix 仍验证真实绑定失败和正向行为。 / Keep product availability and gateway admission unchanged. Test explicit pre-bind rejection, no ready signal or leaked endpoint and reusable addresses. Retain Unix bind errors and real positive tests.

测试专用入口在产品门槛下层装配现有 `src/gateway/server/connection/local_ipc.rs` 真实 bind、serve 和 Gateway 生命周期。优先抽取私有共享实现，生产仅经原检查调用，测试装配仅在 `cfg(test)` 可用。不得添加运行时绕过开关、伪造对端或替换认证。逐一映射全部 20 项及独立 readiness，验证 PipeAccount、PID、ACL、匿名和错误所有者拒绝、无残留模拟令牌、首实例、连接上限及恢复、取消清理、协商、转录所有权、幂等、设计预览、语音与事件。保留四项客户端原生测试。独立账户缺失要标明，不推导产品支持。 / Use a test-only assembly below the unchanged gate, invoking the same private listener and gateway machinery with real named pipes. No runtime bypass or fake identity. Map every original assertion and four client tests. Verify identity, limits, lifecycle, transcript ownership, voice and event negotiation. Missing independent-account evidence remains a gap.

其余问题先用同程序单例、串行分组和受控并发复现，以下是待验证的工程选择。 / Confirm each hypothesis with pinned singleton, grouped and concurrency controls before changing behavior.

|范围 / Area|处理与反例 / Change and falsifier|
|---|---|
|Windows 其余 10 项 / Remaining ten|只对文本 golden 固定换行。区分系统主目录和 Aleph 数据目录，使用合法平台绝对路径。Wasm 用组件比较并保留规范化前后双检，覆盖相邻前缀、逃逸与链接。运行时检测区分单次空轮询和总截止，Watcher 验证缺失祖先，项目目录验证盘符与边界。 / Isolate newline, home and path fixtures. Preserve both Wasm checks. Test sibling paths, links, missed polls, missing parents and drive boundaries.|
|Debian|显式提供核验过的 FFmpeg、rustc 与完整 metadata。绑定测试路由令牌管理器，精确信任临时插件实例。分别检查 Nostr 模拟拒绝、WhatsApp 配对和合法收信。不得放宽真实接收策略。修正 QA 登记和临时目录，保持 SQLite 只读且不创建数据库，确认 daemon 停止路径单实例锁的唯一所有权。 / Supply verified tools, metadata and scoped fixtures. Keep production pairing and plugin trust. Preserve read-only DB semantics and singleton ownership.|
|全部 / All|逐名保存原始失败、原因、最小回归、命令、哈希及返回码。区分缺资产、环境污染、过期断言、真实缺陷和未复现。编译失败、未运行、忽略、重试通过单列。 / Record every case with cause, regression, command, hash and exit. Separate environmental issues, stale expectations, defects, unreplicated failures, OOM, skips and retries.|

## 四、集成与验收 / Integration and acceptance

保持 Auto 默认，合格新用户轮最多一次决策，固定偏好及 Chat、Work、Code、Design 各自职责不变。保留附件、上下文、记忆、取消和可见回退。新任务按声明、显式委派、Chat 选择，不读取个人偏好、不重新路由。重试、同轮恢复和迟到输入继承模式与来源。覆盖 cron、团队、工作流、循环、子代理、ACP 和旧记录。模式不授予权限。 / Preserve default Auto and at most one eligible decision, fixed preferences, four profiles, attachments, memory, cancellation and visible fallback. New tasks use declaration, explicit delegation then Chat without personal routing. Preserve provenance for retries, recovery and late input across all listed callers. Modes grant no authority.

|比较 / Comparison|隔离目标 / Purpose|
|---|---|
|`dc13659a00` → `1be7f66c26`，另列 `1f52c95552`、`06640928c1`、`37cf5edf84`|固定性能、夹具和扩展报告分别核验 / Separate fixed performance, fixture and extended evidence.|
|`dc13659a00` → `c1253ed882`，`c1253ed882` → `8d90ae21d0`|先分离 560 个提交、633 个路径，再测模式合入。 / Isolate local history before measuring the merge.|
|`c1253ed882` → `02cd0daac0`，`02cd0daac0` → `f2d0323a35`，另比 `8d90ae21d0` → `f2d0323a35`|179 个远端提交、233 个路径，分别验证两个合并方向。 / Separate remote history and both merge perspectives.|
|`f2d0323a35` → `85496540c6` → `9b4680d629` → 候选 / candidate|测量兼容修复与交接共 2 个提交、3 条路径。候选收益只对启动版计算。 / Keep measurement changes separate. Use startup main for candidate comparisons.|

路径数来自 Git 差异，不代表行为等价。各组用同夹具，记录必要适配，分别验证项目目录、同一 Agent 与会话快照、授权撤销、租约隔离、工具披露和搜索、MCP、Code 工作目录、审批时换包、旧租约与新代替换、恢复不写回和执行档位只能收紧。 / File counts do not establish parity. Reuse fixtures and record adapters. Verify project cwd, stable agent and session snapshots, revocation, tool discovery, MCP, Code context, plugin generations during approval and read-only recovery with privilege narrowing.

1. 真实模型网络按授权只用合成输入，桥接、原生、回环分列。DeepSeek 仅 Flash。 / Synthetic online inputs only. Separate bridge, native and loopback. Flash only for DeepSeek.
2. Windows 与可行的 Linux release，开发版单列。先 1+5，再至少 8 对 AB/BA，证据不稳扩到 16 对。固定进程为配对自举单位，报告 p50、最近秩 p95、95% 区间、顺序效应、失败和异常。分别报告冷启动、首轮、后续轮、新会话、固定模式、零次、首次和重复搜索、完成时间、分类质量、自然及强制回退、调用次数、提示与 Schema 字节、真实工具可用性、CPU 和内存。 / Separate release and dev. Bootstrap paired whole processes, retain all attempts and report the listed strata, quality and resource costs.
3. Desktop IPC 使用真实受支持桌面，Windows 分列拒绝与真实管道验证。 / Real supported desktop IPC, separate Windows gate and pipe evidence.
4. Linux 配对 Shell 用真实授权、委派子组和当前匹配的 Sandbox Provider，按上述矩阵。 / Use real authorization and the matching provider on delegated groups.
5. 插件热替换覆盖旧名、已捕获租约、已派发调用、审批中换包和新发现。 / Separate old names, captured leases, dispatched calls, pending approvals and fresh discovery.
6. 真实双客户端中断恢复与旧记录，核对模式来源、首内容和权限。 / Interrupt and recover across clients, checking provenance, first content and access.
7. 全量 Rust 重新枚举 workspace、集成、文档、test-helpers、忽略项。按实际程序 `--list` 和 `--ignored --list` 核对，分片逐名去重、无缺漏，哈希校验。补 Panel、TUI、Python、Capability 接线、R10、`git diff --check`。 / Rebuild inventories and verify disjoint coverage, exit codes and hashes. Include interface and architecture checks.

按同一解析器报告变更并集、首轮固定范围及 Core 加共享协议。提速为基线时间除候选时间，规模为候选除基线。历史 release 中位数 88.765→85.235 ms、未确证 p95、首次搜索 6→14 ms 只作参照。 / Use identical parsers and all three scopes. Report baseline/candidate time and candidate/baseline size. Historical numbers are context only.

## 执行与退出条件 / Execution and rollback

严格 SSH 别名 `Debian-test`、`Windows-test`，复用 known_hosts、密钥，严格检查主机与 IdentitiesOnly。SSH 部署，桌面走指定 RDP。Debian 13 保留 zou UID，使用 Xfce、Xvfb、D-Bus、Openbox、AT-SPI、IBus，禁用 `unshare -Urn`。Windows 使用 x64 MSVC，Interactive/Limited 计划任务核验真实会话、窗口与前台 PID。各主机一次一项重构建，隔离端口、配置、数据、输出和目标目录，`CARGO_BUILD_JOBS=1`。核对提交、子模块、锁、资产、参数、SHA-256、内存与磁盘。 / Use the authorized aliases and strict identity checks. Deploy via SSH and verify real logged-in desktops via RDP. Isolate resources, serialize builds and pin inputs and binaries before helper relinks.

具体类型名、文件拆分、队列容量与测试调度由实施者按现有接口及压力测试确定。先复现再改，优先用状态设计、强类型、Lint、测试和 CI 固化。每个领域独立提交。任一授权、模式、终态或分类质量退化即停止相应候选，在隔离分支撤回本轮相关提交并复跑对照。不改主分支，不合并、不推送。审批后先写实施计划，完成后独立全差异审阅，修复复测，更新 `FEATURE_LOCATOR.md` 与相关双语 reference。明确缺测、失败和未达挑战，不用编译或夹具替代产品验收。 / Builders choose type names, module boundaries, capacities and scheduling under measured load. Reproduce first and encode prevention. Keep reversible local commits. Roll back affected changes on contract regression and replay controls. Plan after approval, independently review the full diff, retest and update bilingual references. No main edits, merges or pushes. Report gaps without substituting fixture success for product acceptance.
