# Sandbox — 进程隔离 / Process Isolation

> Where exec-class tools actually run. Introduced in the managed-agents Phase 3
> refactor. See [GLOSSARY.md](./GLOSSARY.md#sandbox) for the term's Anthropic
> meaning and its relation to the rest of the system.

## Overview

[Sandbox](../../src/sandbox/mod.rs) 是 Core 的执行接口。`WorkspaceSandbox` 管理工作区、策略、审批、代理和输出清理。内置和默认后端只有原生 Provider，支持 macOS Seatbelt、Linux bubblewrap 和 Windows 受限令牌、AppContainer 与 Job Object。用户无需安装社区包。原生 Provider 在第一次获准的原生执行时启动，负责平台检查、启动和回收。

显式目录工作区另可由本机操作员选择第三方适配器。命令按受信工作区绑定路由，失败、撤权、取消、超时或后端不可用都不会自动换后端或扩大权限。先核对[运行时状态](#provider-lifecycle--provider-生命周期)和[配置](#sandboxconfig)，再按[社区沙箱管理](#社区沙箱管理)检查授权。插件作者见[清单与安装](PLUGIN_SYSTEM.md#社区沙箱适配器)及[公开协议](#社区沙箱协议)。

```text
工具 → ScopedToolService → WorkspaceSandbox → 策略、审批与派发复核
  ├─ 原生 → SandboxProvider → 私有 IPC 5 → aleph-sandbox-provider → 平台驱动
  └─ 已选择的显式目录 + 合格前台请求 → 本机快照进程 → aleph.sandbox.v1
```

## Provider lifecycle / Provider 生命周期

[Capability 目录](ARCHITECTURE.md#capability-plane)中的 `aleph/resources/sandbox` 复用原生 Provider 的 Runtime owner、Bridge 传输和同一 `ProviderHandle`。`sandbox:native` 是 `sandbox.enabled` 的设置 ID。状态 schema 版本为 1。读取状态时先取得受管来源，释放目录读锁后采样，再复核注册令牌和 owner 身份。同 ID 已被替换时舍弃旧结果。`Cold` 或 `Disabled` 仍能描述，描述和预检均不会启动 Provider 或签发执行租约。

`capabilities.describe` exposes `aleph/resources/sandbox` with the owner’s
state, generation, selected revision, active revision and cleanup evidence.
Core acquires execution handles through its asynchronous Sandbox admission path.
Capability reads, policy summaries and preflight are passive. A cold owner starts
one verified child for concurrent admitted calls. Core binds each admitted
dispatch to that generation. If a serving provider disconnects without a
terminal cleanup receipt, Core records `Failed` with a residual error and fails
outstanding calls. Admission stays sealed for the lifetime of that Core even if
the provider process itself has exited.

禁用会先关闭新的执行准入，再取消并等待已接纳的任务与 Provider 退出。收到完整
终止证据后，状态进入 `Disabled` 或 `Stopped`。已服务的 Provider 断链时，即使观察到
进程退出，Core 仍需对应任务的终止回执才能确认清理。缺少回执时，本次 Core 进程保持
拒绝新执行。修改正在运行的版本时，Core 先通过已安装制品的信任校验和握手探测，
再排空并停止旧代。候选探测仅执行握手。 / Disable seals admission, cancels and
joins admitted work, and waits for the provider to exit. Complete termination
evidence permits `Disabled` or `Stopped`. Uncertain cleanup produces a residual
status and admission stays sealed. A live revision switch verifies the installed
candidate with a handshake-and-cleanup probe before retiring the incumbent
 generation. A serving incumbent is retained when a verified candidate reports
 that fixed configuration blocks every declared mode.

The transport uses private typed frames. Bounded command, output and control
queues preserve cancellation under load. The Linux fixed JSONL route transfers
an approved workspace reference through private IPC and repeats the native
launch prerequisites when the effect begins. See [process ownership](PROCESS_MANAGEMENT.md#sandbox-provider)
and [installed revisions](RELEASE.md#构建与发布--build-and-publish).

`Ready` confirms a configured connection can admit work. The optional
`provider_status.native` snapshot is bound to the serving generation and visible
through the existing operator discovery scope. Each declared mode has a
`preflight` state (`preconditions_checked`, `blocked` with a reason, or `unknown`)
and may gain `last_terminal` after Core validates a completion. The summary
contains spawn/reap facts, a failure category and any available native evidence.
Linux foreground and controlled shell can report the Landlock result from trusted
init. Windows can report that its launcher was assigned to a Job Object. Windows
token tier remains unknown. Closing admission withdraws the snapshot. Discovery
does not start the provider. Core requires protocol 5 and rejects older peers before admission. Native observations remain an
optional extension to the current protocol.

`Ready` 表示配置已确认、连接可准入。现有运维可见域下的 `provider_status.native`
绑定当前服务代际。每个声明模式带有 `preflight`，取值为前置条件已检查、带理由码的
阻塞或未知。Core 校验终态后可添加 `last_terminal`，其中有创建、回收、失败类别及已取得的
原生证据。Linux 前台与受控 Shell 可报告可信初始化进程取得的 Landlock 结果。Windows 可报告
启动器已分配至 Job Object，目标 token 档位仍未知。关闭准入会撤下快照，查询不会启动 provider。
Core 要求协议 5，在准入前拒绝旧版 Provider。原生观测仍是当前协议的可选扩展。

对于固定 Git 作业，Core 在审批前相对工作区目录打开 `.git` 并检查对象格式。Provider 复核仓库身份后把同一目录句柄交给隔离进程。只有全零对象查询返回 `missing` 后才能发布首个问题。收到有效终态或当前代次的清理确认后才能释放作业名额，意外断连本身无法证明已回收。

For a fixed Git job, Core opens the repository relative to the workspace before approval and checks the object format. The provider verifies the repository identity and passes that directory handle to the sandbox. The null object probe must return `missing` before input is advertised. Only a validated terminal event or a cleanup receipt for that generation releases the slot. An unexplained disconnect leaves it reserved.

## 社区沙箱管理

**信任范围包括整个工作区。** 适配器是本机第三方程序，可能具有高权限。它能看到工作区绝对路径、命令、参数、输入和所需策略，可能访问或外传数据。Core 校验来源、包和执行契约，无法证明第三方实际隔离、远端作业停止或外部系统可信。系统组件、容器引擎和虚拟机不在包摘要范围内。先使用无秘密的一次性工作区。

将 `aleph` 和 `aleph-server` 放在同一安装目录。[CLI](../../interfaces/cli/src/commands/sandbox_cmd.rs) 调用相邻的 Server，由 [Core](../../src/bin/aleph-server/commands/sandbox_admin.rs) 管理用户数据目录下的 `community-sandbox`。写操作要求本机终端的 stdin 和 stderr，检查请求后键入 `yes`。不要用管道代答。Unix 检查用户身份、状态目录归属和写权限，Windows 检查用户状态。Agent、项目配置和远程 RPC 无权修改选择。`aleph sandbox info` 与 `aleph sandbox run --network none -- /bin/echo sample`（Unix） 是独立的原生调试入口。

按[打包示例](PLUGIN_SYSTEM.md#社区沙箱适配器)准备已审核的包，并将 `ROOT` 设为现有显式目录的绝对路径。已通过插件安装时省略 `register`。

```sh
ROOT="$(cd ./scratch && pwd -P)"
aleph sandbox register ./demo/adapter.json
aleph sandbox inspect demo --workspace "$ROOT"
```

核对 `source`、`manifest`、`workspace`、`trust_notice`、`digest` 与 `revision`。`inspect` 不运行入口。把同一次预览的摘要和整数修订分别赋给 `DIGEST`、`REVISION` 后执行下列命令。遇到过期修订、工作区替换、来源换代或内容变化时，重新预览并核对，禁止自动接受新值。

```sh
aleph sandbox select demo --workspace "$ROOT" --digest "$DIGEST" --revision "$REVISION"
aleph sandbox status
```

`select` 同时授权并选择该工作区。选择跨重启保留，子目录 `cwd` 不缩小授权范围。只接受来自 `ExecWorkspace::Directory` 的普通前台 Bash 和 Python、JavaScript Code Exec。受管 worktree、后台或限时首批返回、交互输入、Shell 与 PowerShell 自动化、Code Check、浏览器伴随进程、受控 Shell 均不在社区协议范围。绑定下不支持的调用会被拒绝。未绑定工作区沿用原生路径。

| 目的 | 本机命令与前提 |
| --- | --- |
| 查看状态 | `aleph sandbox status` 返回 `revision`、`sources`、`bindings`、`running`、`cleanup_unconfirmed`、`unavailable`、`binding_errors` 和 `audit`。登记修订与原生制品版本不同。 |
| 撤销该来源在所有工作区的授权 | `aleph sandbox revoke demo` 保留绑定，阻止新执行。若要继续用该来源，重新 `inspect` 和 `select`。 |
| 解除清理阻塞 | 先人工检查本机及外部作业均已终止。仅在 `cleanup_unconfirmed` 包含该 ID 且没有运行记录时，用最新 `status` 的修订执行 `aleph sandbox ack-cleanup demo --revision "$REVISION"`。该命令记录确认，不会终止作业。 |
| 恢复某工作区的原生选择 | 等该来源空闲、清理已确认，重新读取 `status` 更新 `REVISION`，将 `ROOT` 设为 `bindings` 中保存的原路径。执行 `aleph sandbox reset --workspace "$ROOT" --revision "$REVISION"`，再查 `status`。 |

## 社区沙箱协议

[公开类型](../../crates/aleph-slot-api/src/sandbox.rs)定义 `aleph.sandbox.v1`。每次执行使用一个本机快照进程，stdin 和 stdout 双向交换以 LF 结尾的单行 UTF-8 JSON 对象，LF 前至多 1 MiB。程序日志不得混入 stdout。严格校验字段、枚举和版本，拒绝未知项。可空字段也必须发送，缺省值用 `null` 表达。变更线格式须另定双方明确支持的新版本，当前不协商降级。原生私有协议 5 和资源 schema 1 各自独立。

1. Core 发送 `{"type":"hello","protocol":"aleph.sandbox.v1","id":"demo"}`。适配器返回 `type=ready`，含相同 `protocol`、`id` 和与[清单](PLUGIN_SYSTEM.md#社区沙箱适配器)一致的 `modes`、`policy_features` 集合。能力不匹配时不发送执行帧。
2. Core 发送一个 `type=execute` 对象，字段直接位于顶层，见[完整向量](../../qa/sandbox/reference-adapter/execute.json)。`execution_id` 是不透明标识，必须原样回传。取消时 Core 发送 `type=cancel` 和相同 `execution_id`，适配器应停止作业、回收并反馈终态。
3. 未启动时可以只回 `rejected`，含 `execution_id`、`cleanup=not_started` 和 `reason`（`unsupported_policy`、`backend_unavailable` 或 `launch_failed`）。已启动时按顺序回一次 `started`、零到多次 `output` 和一次 `finished`，都含 `execution_id`。`output` 的 `stream` 为 `stdout` 或 `stderr`，`bytes_base64` 使用标准 Base64，解码每块至多 64 KiB。
4. `finished.status` 是以 `type` 区分的对象，可取 `exited`（含 `exit_code`）、`signalled`（含 `signal`）、`timed_out`、`cancelled` 或 `failed`（`reason` 为 `execution_failed` 或 `backend_lost`）。`finished` 同时包含 `cleanup`（`confirmed` 或 `unconfirmed`）、`stdout_truncated_bytes`、`stderr_truncated_bytes`、`drain_incomplete`。进程退出码不能替代作业终态。乱序、错 ID、断链或缺少终态会失败，已可能派发而无法确认回收时阻止后续执行。
5. 终态之后的退出契约：适配器发出唯一的 `finished` 或 `rejected` 后必须立即关闭 stdout，不得再追加任何字节或帧，并以退出码 0 干净退出适配器进程。Core 在同一份 3 秒清理预算内等待 stdout 到达 EOF 和适配器进程正常退出。等待超时返回 `CleanupUnconfirmed`，读到尾随字节或适配器非零退出返回 `Protocol`。两类失败均按未确认回收处理，阻塞该来源的后续执行，直到操作员核实后执行 `ack-cleanup`。只有这两项检查都通过，Core 才接受 `finished.cleanup` 的上报值。工作负载自身的退出码只写入 `finished.status.exit_code`，不得直接当作适配器进程的退出码；`rejected` 同样需要关闭 stdout 并干净退出。

| `execute` 字段 | 传输与限制 |
| --- | --- |
| `mode`、`program`、`args` | `bash` 或 `code_exec`，程序与参数数组分别传递，不在宿主另拼 shell 命令。 |
| `workspace_root`、`cwd`、`filesystem` | 绝对授权根与相对启动目录，`.` 表示根。`read`、`write`、`protected_read_paths`、`protected_write_paths` 为相对路径数组，空授权不授予访问，保护优先。`deny_read_globs` 约束读取和删除。 |
| `env`、`stdin_base64` | `env` 是完整的 `name`、`value` 对象数组，不能继承宿主环境。当前 Core 仅可传与工具名匹配的 `ALEPH_TOOL_NAME`。有限输入用标准 Base64，`null` 表示无输入，空串表示空管道。 |
| `network`、`allow_local_binding`、`spawn_subprocess` | 网络 `type` 为 `none`、`allow_all`、`allow_hosts`（非空 `hosts`）或 `loopback_ports`（非零 TCP `ports`，仅 IPv4 和 IPv6 回环）。监听回环与创建子进程各用布尔值控制。 |
| `max_memory_mb`、`cpu_quota_percent`、`max_pids`、`max_active_processes` | 分别为每进程 MiB、CPU 配额（100 为一核）、含线程的 PID 上限和活跃进程数。`null` 表示无对应限额。 |
| `remaining_ms`、`max_output_bytes` | `remaining_ms` 是首写前向下取整的剩余毫秒数，必须为正。见[社区命令计时](#社区命令计时)。总输出保留预算由两路均分，超限继续排空并报告截断，Core 负责脱敏。 |

[策略映射](../../src/sandbox/community/request.rs)要求清单至少支持 `filesystem`、`protected_paths`、`subprocess`、`resource_limits`，还需匹配请求的网络模式、输入、环境和本机监听。额外宿主路径、无法映射的链接、凭据、代理、Unix socket 授权或不可表达的原生专属要求都会导致拒绝。适配器无法执行策略时也须拒绝。

`capabilities.describe` 中社区来源的 `provider_status` 包括 `declared`、`plugin`、`enabled`、`authorized`、`selected`、`starting`、`available`、`failed`、`cleanup_unconfirmed` 和 `generation`。这是按 ID 汇总的进程状态。已选择但空闲时 `available=false` 正常，查看具体工作区用 `aleph sandbox status`。

原生和社区沙箱的资源描述符都显式使用 `revision=1`，目录批次有独立的修订号。来源换代时，Core 通过注册令牌与登记代次使旧句柄失效。社区来源的 `provider_status.generation` 是当前 Provider 句柄的运行代次，代表进程切换时会更新。它和注册表中标识安装来源的 `source.generation` 用途不同。操作员执行 `select` 或 `ack-cleanup` 应使用刚刚检查的社区注册表修订号。

### 社区命令计时

前台 Bash 和 Code Exec 选用社区来源时，[工作区路由](../../src/sandbox/workspace/routing.rs)从查找绑定前开始计时。依次取命令的 `timeout`、能力的 `timeout_secs`、工作区默认时限，第一个有值的设置生效。准备、锁等待、策略与账本操作、Guardian 自动评审、通知投递、授权复核、启动、握手和执行共用这份预算。

- [执行时钟](../../src/sandbox/exec_approval/budget.rs)只扣除 Core 在通知送达后等人答复的时间。确认和提权可以分别等待，重叠时间只扣一次。[通道通知](../../src/exec/approval/channel_bridge.rs)投递期间仍计费，操作员可通过待办答复。受命令预算限制的普通文本审批只在当次发送中重试，避免过期的 `/approve` 提示被持久队列重发。投递失败且没有已接受的决定时，按原审批策略回退或拒绝。
- [审批管理器](../../src/exec/manager.rs)登记有时限的普通审批时，按剩余时长确定单调截止点，投递不会重置期限。到达截止点即拒绝新决定。截止前已接受的决定仍可消费，答复后的调度和审计计入命令耗时。来源复核通过后，提权批准会重置连续拒绝计数，触发会话暂停的拒绝会启动结果缓存清理。
- 独立的一次性操作员审批沿用卡片的系统时间戳判断待办是否过期。[操作员请求方](../../src/approval/operator_requester.rs)消费答复时还会核对调用方的单调截止点，避免调度延迟让过期答复生效。
- 例如命令有 5 秒预算，准备和自动评审用去 1 秒，操作员等了 20 秒才答复。若其余开销忽略不计，批准后最多还有 4 秒。批准只表示审批结果，命令仍可能超时、被取消或因授权失效而拒绝。
- 同步准备无法被异步计时器抢占，Core 在返回时检查实际耗时。到达截止点后不再登记新审批、写入会话提权或派发。无法表示的截止时间按不支持处理。取消、关闭或丢弃等待会撤下未决请求，迟到答复不能恢复执行。
- [首写](../../src/sandbox/community/process.rs)在取得派发锁后重新检查工作目录和策略根。真正提交时不足 1 毫秒就不发送执行帧。首写前登记或路径复核失败时返回不可用，等锁耗尽预算时返回超时。拒绝写入导致 stdin 关闭时，后续对端退出不会覆盖已确定的原因。单独发生的提前退出仍属协议错误。终态清理另按上面的 3 秒契约执行。

### 一致性和运行验证

先跑[固定向量与取消样例](../../qa/sandbox/reference-adapter/README.md)。`sandbox_reference` 只响应固定输入，不执行工作负载。macOS 可用下列命令复核发布包。`SERVER` 指向配套安装原生 Provider 的隔离 `aleph-server`，`CLI`、`PROVIDER` 指向配套二进制，`BASE_SERVER` 指向隔离基线。启用 Python 断言。为 `gateway_execution.py` 指定全新、私有且可信的安装工作根，脚本会在其中复制并启动服务端与 Provider。`--observations both` 检查随包和替换版本均协商成功。Core 启动 Provider 时设置 `ALEPH_SANDBOX_OBSERVATIONS=1`，发布构建也支持观测。`debug_assertions` 仅限制终端能力的提供。`community_live.py` 要求 `--work-root` 位于本工作树的 `target/qa/` 内，`--receipt` 位于该工作根内。社区夹具覆盖直接登记和插件两种来源，通过 Desktop IPC 和 Gateway 发起真实工具调用，使用静态应答进程，不能证明第三方隔离。

```sh
mkdir -p target/qa
QA=$(mktemp -d target/qa/sandbox-check.XXXXXXXX) || exit 1
python3 -B qa/sandbox/release_lifecycle.py --server "$SERVER" --native --receipt "$QA/native.json"
python3 -B qa/sandbox/gateway_execution.py --server "$SERVER" --work-root "$QA/exec" --observations both --receipt "$QA/gateway.json"
python3 -B qa/sandbox/shell_interaction.py policy --binary "$SERVER" --out "$QA/policy"
python3 -B qa/sandbox/gateway_startup.py --baseline "$BASE_SERVER" --candidate "$SERVER" --work-root "$QA/startup" --receipt "$QA/startup.json" --samples 5
rustc --edition=2021 qa/sandbox/community_process.rs -o "$QA/peer"
python3 -B qa/sandbox/community_live.py --server "$SERVER" --cli "$CLI" --provider "$PROVIDER" --peer "$QA/peer" --work-root "$QA/community" --receipt "$QA/community/community.json"
```

`gateway_startup.py` 只对 `--candidate` 断言冷态。要验证基线，另用新目录、新回执，省略 `--baseline` 并把 `--candidate` 改成 `"$BASE_SERVER"`。发布前还需在各目标系统核实平台证据，交叉编译不能代替原生运行。

## Windows 首次双通道诊断

### 首次采集与只读复查

在任务树根用 Windows 原生 PowerShell 7、普通交互账户和仓库支持的 Python。先核实同版安装和摘要，`$server` 指向安装中的 `bin\aleph-server.exe`，`$qa` 是任务树 `target\qa` 下本轮私有证据目录。将本次进程的 `TEMP`、`TMP`、`TMPDIR` 指向另一个已授权的私有临时工作区。优先使用短路径，证据目录可另放。以下直接采集和下一节的 `Policy` 二选一，首次运行前不预热。

```powershell
$out = Join-Path $qa ('policy-' + [guid]::NewGuid().ToString('N'))
python -B qa/sandbox/shell_interaction.py policy --binary $server --out $out
$exit = $LASTEXITCODE
python -B qa/sandbox/shell_interaction.py inspect-policy --out $out
$inspectExit = $LASTEXITCODE
```

[policy](../../qa/sandbox/shell_interaction.py) 默认并行运行本机 Desktop IPC 命名管道和独立的配对 Web Gateway，标准构建即可。`--gateway-only` 仅辅助定位。先核对 `scope=dual_transport`，再按组和入口核对 `turns`，每端 plan、ask、auto、full 及 global、agent、ingress 三种受限 full，共 14 回合。逐次核对 `desktop_tcp_samples` 的 8 次采样均为零，另查未绑定拒绝、`live_changes`、`approval_checks`、审批次数、真实落点和拒绝零写入。采样耗时与命令耗时分开。旧 macOS 首轮的 `shell_policy_launch_failed` 和已完成列表顺序无法确定失败端，受控故障只验证分类。

两个平台均要求文件只落在当前私有夹具的 `home/.aleph/workspaces/main`。非 Windows 使用相对命令，夹具根的同名文件也会导致核验失败。Windows [审批夹具](../../qa/nsh_panel_gateway.py) 把转义后的绝对落点写进 `Add-Content`。`ask` 的完整命令超过 [200 字符](../../src/sandbox/exec_approval/action.rs)时，夹具在安排模型响应前报 `shell_policy_command_too_long`，不能据此认定产品拒绝审批。缩短私有临时根后换新输出目录。矩阵为两版 QA 在短 `-WorkRoot` 下逐样本创建临时目录并设置上述三个变量。

按以下顺序读[证据](../../qa/sandbox/policy_evidence.py)。

1. `inspect-policy` 只读，不重放。`result=complete` 且退出 0 表示成功终态、回执与事件一致，仍要核对入口范围。每个入口须有 16 次尝试，含 7 个策略回合、未绑定检查的首次请求和 4 次拒绝、2 次动态变更、2 次审批。双通道共 32 次，桌面每组前后各采样一次。`gateway_only` 只核验网关，桌面采样为空。其余非零，保留采集退出码。摘要仅列 `result`、`complete_lines`、各端 `last`、`unfinished`。定位失败仍须直接读取 `policy.json` 的 `first_failure`（若有回执）。`missing_events` 包括只有历史 `policy.json` 的情况，仍可直接读旧字段。`truncated` 表示末行未写完，`invalid_event`、`sequence_gap`、`unknown_version` 或 `invalid_receipt` 要保留原件查证。强杀可能仅留下日志，最后开始的动作不能直接判作根因。
2. `policy.events.jsonl` 每行最多 4096 字节。按 `version=1`、`run`、全局 `seq` 和单调 `elapsed_ns` 排序，在 `group` 内用 `origin`（`desktop_ipc`、`gateway_panel`）、`instance`、`attempt`、`request` 关联 `scenario`、`tier`、`denied_by`。未确定项可为空。`temperature` 按同实例请求首个 cold、后续 warm 区分。`first_install` 直接命令未指定时为空，矩阵首轮为真，不代表系统缓存已清空。`build_ref` 关联构建，准备早期可能没有摘要。
3. `policy.json` 保留 `scope`、`status`、失败时的 `failure` 等兼容字段。`diagnostic_version=1` 新增 `build`、`attempts`、`events_sha256` 等。按 `first_failure` 找最早观察到的非清理失败，分读 `accompanying`、`cancellations`、`cleanup`，检查 `errors`、`error_count` 和 `truncated`。沿 `stage`、`state` 查准备、宿主、管道或监听、连接握手和配对、请求、审批、工具、历史、文件核验与清理。工具缺块 `missing_block`、`tool_error`、`invalid_json`、`missing_success`、`invalid_success` 和显式 `failure` 分开，只有严格 JSON 对象的 `success` 为布尔真才表示工具成功。重复键、`NaN` 和 `Infinity` 都无法通过。诊断副本超过 65536 字节时记录 `oversized_content`，完整响应仍须通过业务核验。预期拒绝按场景核验未派发或工具报错、审批和零写入。

输出目录必须为空或尚未创建。日志独占创建、逐行刷新，最终回执经同目录临时文件无覆盖发布。记录或发布失败、取消、清理异常均需复查，断电持久性无保证。保留首份文件和摘要，排除磁盘、路径或安装问题后换新目录重试。只归档脱敏字段，禁止带出原始日志、异常文本、命令、聊天、工具块、路径、令牌和环境。

### Windows 分阶段复跑

使用 x64 MSVC 开发环境（含 `cl.exe`、`dumpbin`）、锁定的 Rust 工具链及离线依赖。先核对属主、继承权限和重解析点。仅在获授权的受信短路径放置隔离安装、运行和临时工作区，保持源码和归档在任务树。不得修改既有 ACL、系统策略或信任清单来通过检查。下例要求 `target\qa` 父目录已存在，`$work` 是已单独准备的当前用户独占目录，入口及子项仅允许属主访问。`Prepare` 只创建归档根及其安装副本，不会替你配置 `-WorkRoot`。

```powershell
$scriptPath = 'qa/sandbox/windows_diagnostics.ps1'
$root = Join-Path $PWD ('target\qa\win-' + [guid]::NewGuid().ToString('N'))
pwsh -NoProfile -File $scriptPath -Phase Prepare -Root $root
if ($LASTEXITCODE) { throw 'Prepare' }
if (!(Test-Path -LiteralPath $work -PathType Container) -or (Get-ChildItem -LiteralPath $work -Force -ErrorAction Stop)) { throw 'WorkRoot' }
Copy-Item -LiteralPath (Join-Path $root 'bin') -Destination (Join-Path $work 'bin') -Recurse -ErrorAction Stop
pwsh -NoProfile -File $scriptPath -Phase Policy -Root $root -WorkRoot $work
$exit = $LASTEXITCODE
$run = Get-Content -Raw -LiteralPath (Join-Path $root 'first-policy')
$out = Join-Path $root $run '01-first-candidate-1' 'policy'
python -B qa/sandbox/shell_interaction.py inspect-policy --out $out
```

[脚本](../../qa/sandbox/windows_diagnostics.ps1) 的 `-Root` 必须在任务树 `target\qa\` 下。`Prepare` 创建带 `.qa-owner` 的新私有根，默认离线构建，也可用 `-BinaryDir` 指定含 `aleph-server.exe`、`aleph.exe`、`aleph-sandbox-provider.exe` 的同版目录。复制前确认 `$work` 为空，复制后脚本比对两根的版本指针和文件。核对 `bin` 中 Server、CLI 及 `aleph-providers\sandbox\default-revision` 指向的 `dev-<Provider SHA-256>` 目录内 Provider、`manifest.json` 四份摘要与 Prepare 输出一致。清单平台 `windows-x86_64`，原生[私有协议](../../crates/aleph-sandbox-provider-ipc/src/lib.rs) 5。与社区协议和 QA 诊断版本分别核对。

`Policy` 和 `Compare` 要求独立 `-WorkRoot`。两根按同一运行名分开存放证据与运行数据。归档根下查看 `<run>\installation.json`、`matrix.json`、各样本 `process.exit` 和 `policy\`。`first-policy` 独占登记，重采须新根，缺标记时先查阶段退出码和准备条件。其余阶段沿用 `pwsh -NoProfile -File $scriptPath -Root $root`，逐次记录退出码和 JSON 摘要。

| 追加参数 | 检查与恢复 |
|---|---|
| `-Phase Compare -WorkRoot $work -BaselineSource $baseline` | `$baseline` 为独立基线源码根（本轮 `09d51edef4`），须含不同的 `qa/sandbox/shell_interaction.py`。[矩阵](../../qa/sandbox/windows_matrix.py) 在同一安装交替两版 QA，五组常规、一组双并发，另加候选逆序。按样本核对，不用于比较两套产品二进制。 |
| `-Phase Native` | 分别跑 `windows_diagnostics`、`windows_input`、`process`，保留各自 `.log`、`.exit`。`windows_input` 直达 init，核对 `ConstrainedLanguage`、私有临时目录和 EOF。另查真实 Provider Hello、配置、创建、退出码、双流和回收。 |
| `-Phase Community -WorkRoot $work` | 先核对归档根与运行根的安装摘要，再逐份核对 Server、CLI、Provider 和对端摘要。可用 `-OriginalPeer` 指定原始 Rust 对端，否则现场编译。与[固定 C 夹具](../../qa/sandbox/community_process_windows.c) 分列属主、PE 导入、准入及[直登和插件](../../qa/sandbox/community_live.py)结果。 |
| `-Phase Verify -VerifyGroup Input` | [分组](../../qa/sandbox/windows_verify.py) 默认 `All`，可选 `Input`、`Metadata`、`Audit`、`Providers`、`Core`、`Projection`、`Server`、`Cli`、`Reference`、`Python`、`Full`。单跑 `Audit` 用 `-MetadataPath` 指定本根内 Metadata 产物，`Full` 自行生成。先审查工作树夹具，Rust 测试使用任务树 `.worktrees/` 下的临时目录。`Python` 和 `All` 中的 Python 单元测试使用任务树 `target/qa/` 下独占的短路径私有目录，退出时删除空目录，避免深层运行目录使审批命令超长。 |
| `-Phase Cleanup` | 先保存脱敏证据和 SHA-256 清单到任务树 `.superpowers/verification/`。此阶段删除经过标记与权限检查的整个 `-Root`，不清理外部工作根。前后核对进程树、包目录、映射、临时配置、缓存和文件。另行只回收能证明属于本轮的新增项，新进程复查，遇联接或归属不明停止。 |

### 生命周期与进程采样

Windows [生命周期测试](../../qa/sandbox/release_lifecycle.py) 的原生、禁用及崩溃用例指定 `C:\Program Files\PowerShell\7\pwsh.exe`，用 `Start-Sleep` 本地等待后输出标记。参数仍为 `--network all`，无需访问外网，也不能证明断网策略。进程采样另从 `PATH` 调用 `pwsh`，超时 8 秒。

[Gateway 冷启动](../../qa/sandbox/gateway_startup.py) 在连接成功时记 `ready_ms`，随后采样。Windows 候选每次发现后另取[进程快照](../../qa/channels/webhook_provider_lifecycle.py)（`powershell.exe` 调用 `Get-CimInstance Win32_Process`，超时 15 秒），检查 Core 在表中且没有直接子进程 `aleph-sandbox-provider.exe`。CIM 超时应记为采样失败，不能推断 Gateway 启动超时或 Provider 已启动。快照不覆盖两次采样之间的短命进程。

### 原生回收与社区准入

- 旧虚拟机 PowerShell 空输出、`0xC0000142` 仍未确诊，不能据此指定 DLL。已定位的独立问题是强制退出可能跳过 init 的 AppContainer 配置回收。[Windows 驱动](../../crates/aleph-sandbox-provider/src/sandbox/platforms/windows/driver.rs) 保留 init 进程句柄，[InitProfileGuard](../../crates/aleph-sandbox-provider/src/sandbox/windows_init/imp/app_container.rs) 先确认进程退出，再按 PID、创建时间和本次 nonce 绑定身份，核对映射 `DisplayName` 后才删除。映射已消失可收束，仍存在但缺少标记或不匹配时记录警告 `unverified init profile ownership`，保留现场，不按名称批量删除。Job Object 归零、管道 EOF 和配置回收分别核验。
- 工作区恢复单独验收。在一次性私有根分别准备空目录和已有 `.git/own` 的目录。正常退出、取消、父断连和超预算各跑两种初态。运行期间从目标令牌读取完整包 SID，退出后和新进程复查时，对照根和后代的卷号、文件 ID、硬链接数、文件属性、强制完整性标签、属主、组、访问控制列表（ACL）的存在性、保护与继承标志、按顺序排列的访问控制项（ACE）、文件内容和占位目录。其他包的权限项单列。遇到重解析点只记录自身。
- 已知未恢复的情况包括正常退出后根目录的自动继承标志改变、已有 `.git` 的显式拒绝和子文件的继承拒绝残留。强制结束后，即使包映射已消失，仍可能留下根目录允许项及空占位目录。出现差异须保留证据并记录失败。不得按 SID 前缀批量撤权、回写旧 ACL 或按名称删除目录。
- [私有工作区与延迟写回设计](../superpowers/specs/2027-01-02-windows-sandbox-private-workspace-design.md)仍在验证，当前 Windows 原生路径继续操作原工作区。排查时分别检查目标的实际读写结果、作业活动进程数、包映射与工作区快照。命令退出码为 0 不能证明文件已生成。作业持有者退出后，单个目标退出也不能证明整个作业已清空。
- [受限令牌](../../crates/aleph-sandbox-provider/src/sandbox/windows_init/imp/mod.rs)使用低完整性级别。诊断时分开检查目录新建和已有文件编辑，还要确认原有读写权限。[按路径拒读](../../crates/aleph-sandbox-provider/src/sandbox/windows_init/policy.rs)由 AppContainer 路径执行。低完整性标签本身不提供按路径拒读。实验只标记新建的合成副本，禁止将同样的设置应用到原工作区或祖先目录。
- [当前 WindowsJob 分支](../../crates/aleph-sandbox-provider/src/sandbox/platforms/common.rs)仅在强制结束时等待作业归零。[映射守卫](../../crates/aleph-sandbox-provider/src/sandbox/windows_init/imp/app_container.rs)核验 init 退出后再清理映射。临时 Provider 在正常退出、取消和断连时均向测试父进程交付了入组、归零和映射清理三条回执。取消与断连即使回执齐全也不能写回。断连测试未读取公开终态。这项实验尚未接入 Core。
- [写回与隔离实验](../superpowers/plans/2027-01-02-windows-sandbox-private-workspace.md)中的临时测试目标仅用于本地验证。原地分块覆盖可能留下部分内容，临时文件改名覆盖会改变既有文件身份。仅按路径执行事务删除或改名也无法保证保留并发换入的文件。本机实验从卷根到目标父目录逐层持有句柄时，12 次上级目录改名均被拒绝。还须单独验证最终对象、目录成员与并发变更。进程终止实验无法证明断电完整性。核对 [Microsoft 对事务 NTFS 的存储要求](https://learn.microsoft.com/en-us/windows/win32/fileio/deploying-transactional-ntfs)，仅凭卷类型、支持直写和刷新不足以放行自动写回。
- 使用上文的 Windows 测试环境，在任务树根执行 `cargo test --locked --offline -j 1 -p aleph-sandbox-provider --test process workspace::`。这组[比较器测试](../../crates/aleph-sandbox-provider/tests/process/workspace.rs)覆盖仅标志变化、盘上 DACL 保护标志、真实继承拒绝、目录联接、树外新增硬链接、只读属性和显式中完整性切换至低完整性。测试使用 `%ProgramFiles%\PowerShell\7\pwsh.exe` 及系统目录下的 `icacls.exe`，仅改变临时夹具。比较器不枚举树外别名，无法检测链接总数不变的树外别名替换。测试通过只说明比较器能识别这些情况。上述八组退出场景和外部并发写入仍须独立验证。
- 主动终止 Provider 本身可能跳过守卫并遗留映射。即使已核对崩溃用例非零退出、无成功标记、连接关闭或 Windows 指定的退出码 15 错误，以及 Provider 进程消失，也须另查映射。故障测试前后只读比对当前账户的 AppContainer `Mappings`、包目录与进程树。按本轮 init 的 PID、创建时间和 nonce 核对名称、SID 与 `DisplayName`，确认进程已退出。发现残留先保留脱敏证据，身份不明时停止清理，不能仅凭 `aleph-sandbox-` 前缀或 PID 删除。
- 社区 `entry has an untrusted owner` 与 `unverified PE import` 分别检查[文件归属](../../src/security/windows_trust.rs)和[导入限制](../../src/sandbox/community/executable.rs)。逐个核对 `dumpbin` 实际导入、对端摘要和四组回执（直登、插件各走两端）。原始 Rust 对端若导入 `api-ms-win-core-synch-l1-2-0.dll`，须见四组均在 `install` 返回 `PeerRejected`、`unverified_pe_import`，且 `live=1`、`admission=core_unverified_pe_import`。`negative_import_ok=true` 只证明负例，原始兼容及阶段总结果仍失败。若实际导入不同，按真实准入结果记录。仅导入 `KERNEL32.dll` 的合规 C 对端独立检查 `admission=accepted`，通过也不能证明已部署容器或虚拟机。换用可信合规构建后按[本机管理](#社区沙箱管理)重新验证授权。默认原生，仅确认无绑定才走原生，失效绑定拒绝。遵循[社区命令计时](#社区命令计时)，只有真实人工等待可暂停，首写前复核授权、工作目录和策略根。

#### 复查 C 对端观测文件

每个对端独占新目录。[C 夹具](../../qa/sandbox/community_process_windows.c) 先独占新建 `observation.tmp`，写完并关闭句柄后才用 `MoveFileW` 发布 `pid`、`hello`、`request` 或 `cancelled`，不覆盖同名文件。读者只打开最终名称，空 `hello` 合法。

在已配置 x64 MSVC 的 Git Bash 中，从任务树根用私有 `target/qa` 下的新目录运行[时序探针](../../qa/sandbox/test_community_process_windows.c)。首次应退出 0，重复发布应退出 2、保留原 `pid` 和未发布的暂存内容。探针使用 CRT，PE 导入仍检查 Community 阶段的实际对端。

```bash
(
  set -e
  d=$(mktemp -d target/qa/observe-XXXXXXXX)
  cd "$d"
  export TMP=$(pwd -W) TEMP=$(pwd -W) MSYS2_ARG_CONV_EXCL='*'
  cl.exe /nologo /W4 /WX /O2 /Feprobe.exe ../../../qa/sandbox/test_community_process_windows.c
  ./probe.exe
  test ! -e observation.tmp
  rc=0
  ./probe.exe duplicate || rc=$?
  test "$rc" = 2
  printf 123 | cmp - pid
  printf replacement | cmp - observation.tmp
)
```

## Shell safety / Shell 安全

受保护操作只能使用当前工具定义列出的固定目标。策略、沙箱、入口复验、一次性审批和受控输入仍然生效。命令输出、终端提示和历史记录均不能产生原生授权。缺少执行器时保留进度，提示连接、登记或选择可信设备，继续独立工作。不得索取口令、要求用户执行提权命令或粘贴回调。无明确截止时间的等待最多 24 小时，原生尝试最多 180 秒，更短的期限优先。

`qa/sandbox/guided_consent.py` 测量未绑定目标时的双端开销。参见[原始证据与复测方法](../superpowers/runs/2026-12-24-shell-guided-consent.md)。

Bash, shell `code_exec`, and Shell or PowerShell `automation` go through the same
command policy and workspace sandbox. Automation also checks `DesktopAutomation`.
A matched destructive rule asks for a single-use human approval in enforce mode.
For a tracked call, the approval path awaits the park write attempt before asking
and the matching release write attempt before allowing spawn. Both rows use
the same call identity. A rejection, timeout, unavailable approver, or unsupported
grant produces a denied release. The shared writer treats the audit as best effort
and logs any failure to append a row.
[Destructive approval](../../src/sandbox/workspace/approval.rs) · [Session call log](../../src/session/call_log.rs)
A hard denial takes precedence. The provider applies the fixed credential-path
policy even when command matching is disabled. Linux and Windows refuse
conflicting or unverified read grants, and macOS adds explicit Seatbelt denies.
Windows requires AppContainer for the fixed-path policy. Linux continues to
refuse configured `deny_read_globs` on its mutable workspace route.

Bash、Shell `code_exec` 与 Shell 或 PowerShell `automation` 共用命令策略与工作区沙箱。
`automation` 还会检查 `DesktopAutomation`。强制模式下，已命中规则的破坏性命令须取得
人工单次批准。已跟踪调用会在 Park 写入操作返回后询问，并在同一调用身份的 release 写入操作返回后允许启动。
拒绝、超时、审批方不可用或返回不支持的授权类型，均记录 denied release。审计写入沿用尽力而为的契约，
共享写入器会记录追加失败。硬拒绝优先。即使关闭命令匹配，Provider 仍执行固定凭据路径保护。
Linux 和 Windows 拒绝冲突或无法核验的读取授权。macOS 另生成显式 Seatbelt 拒读规则。
Windows 固定路径保护要求 AppContainer。Linux 可变工作区继续拒绝配置的 `deny_read_globs`。

Background automation returns the provider-reported child PID and a same-session
Bash job ID. On Unix, an explicit log creates a new file within the authorized
workspace, rejects links and existing destinations, and writes filtered output
at completion. Other platforms return an unsupported error for explicit logs.
Live `bash read` can withhold output pending a complete record. When the active
PII policy needs the complete stream, live text can remain pending until exit.

后台自动化返回 Provider 报告的子进程 PID 和本会话的 Bash 作业 ID。Unix 显式日志仅在授权工作区
内创建新文件，拒绝链接和已有目标，在任务结束时写入过滤后的输出。其他平台的显式日志返回
不支持错误。`bash read` 可扣留上下文尚不完整的内容。PII 策略需要完整输出流时，实时文本
可能会等任务结束后再发布。

[输出缓冲区实测 / Output buffer measurements](../superpowers/runs/2026-12-16-shell-tail.md)

**交互终端的可用条件 / Interactive terminal availability**

[输入行校验](../../crates/aleph-sandbox-provider-ipc/src/lib.rs)按接收方声明的字段合并分块。只有完整行可写入。布尔、颜色和 128 字节文本由测试进程验证，生产环境未发布 example-cli。

[Line validation](../../crates/aleph-sandbox-provider-ipc/src/lib.rs) accumulates chunks against the receiver's declared field and delivers complete lines only. A test child exercises booleans, colours and 128-byte text. Production does not advertise example-cli.

[Provider 握手](../../crates/aleph-sandbox-provider/src/session.rs)只在 Linux 或 macOS 开启 `debug_assertions`、协商了观测扩展且能打开 PTY 时发布 `GitObjectType`。Core 只读取已准入的活跃连接。冷启动时查询工具定义不会启动 Provider。关闭沙箱、常规发行构建和 Windows 均不提供此终端。原有 `stdin_profile` 各自判断可用性。

The [Provider handshake](../../crates/aleph-sandbox-provider/src/session.rs) offers `GitObjectType` only on Linux or macOS with debug assertions, negotiated observations and a successful PTY probe. Schema discovery consults an admitted live connection and never starts a cold Provider. A disabled sandbox, regular release builds and Windows omit this terminal. Existing `stdin_profile` modes have separate eligibility checks.

[终端驱动](../../crates/aleph-sandbox-provider/src/session/terminal.rs)独占输入，按作业和当前状态校验每帧。Core 在提交和发布时复核权限，只把已解析的 Git 结果写入作业输出。退出和输出清理分开记录。取消或丢失读取端可能留下不完整输出。请分别核对作业状态和 `read` 返回的范围，不能从空输出推断成功。

The [terminal driver](../../crates/aleph-sandbox-provider/src/session/terminal.rs) owns the writer and validates each frame against the job and current state. Core rechecks authority at submission and publication. Only parsed Git results enter job output. Process exit and output drainage are separate. Cancellation or reader loss can leave incomplete output. Check job status and `read` ranges separately. Empty output alone cannot establish success. See [the input contract](TOOL_SYSTEM.md#code-execution).

**Windows 命令执行 / Windows command execution**

默认 [Shell 解析器](../../src/utils/shell.rs)依次查找 PowerShell 7、Windows PowerShell 和 `cmd.exe`，检查 PATH 与标准安装路径，跳过 WindowsApps 别名。包装后超过 8 KiB 的 PowerShell 脚本按指定字节数读取 UTF-8 前缀，短读失败。该管道用于传递脚本，不提供交互终端。

The default [Shell resolver](../../src/utils/shell.rs) checks PATH and standard install locations for PowerShell 7, Windows PowerShell and then `cmd.exe`, skipping WindowsApps aliases. For a wrapped PowerShell script over 8 KiB, the reader consumes an exact UTF-8 byte count and rejects a short read. This script transport provides no interactive terminal.

Windows 令牌沙箱中的 PowerShell 若未定位到进程的工作目录，启动脚本会把该目录映射到进程内的 `Aleph:` 驱动器，再执行相对路径命令。AppContainer 启动时，[驱动](../../crates/aleph-sandbox-provider/src/sandbox/platforms/windows/driver.rs)用本次私有目录补齐缺失或空的 `LOCALAPPDATA`。对 `pwsh.exe` 还补齐 `USERPROFILE`，并将 `TEMP`、`TMP` 设为本次私有目录。两个配置键各自忽略大小写匹配，优先取键名字典序最前的非空值。若 `pwsh.exe` 的包临时目录缺失，init 另建嵌套根，改写目标的 `LOCALAPPDATA`，仅为枚举向包 SID 授予该 `AC\Temp` 目录的读权限。Provider 持有外层目录以便取消后清理。其他驱动器初始化错误仍会返回。[Windows 管道测试](../../crates/aleph-sandbox-provider/tests/windows_input.rs)在强制启用 AppContainer 的条件下验证多行输入和 EOF。该测试只覆盖进程管道，Windows 仍不发布可写 PTY。

When PowerShell starts outside the process working directory in the Windows token sandbox, the prologue mounts the working directory on the process-local Aleph drive. For AppContainer launches the driver fills a missing or empty `LOCALAPPDATA` with a private per-run directory. For `pwsh.exe` it also fills `USERPROFILE` if needed and sets `TEMP` and `TMP` to the private directory. For each profile key, the lexicographically first case-insensitive match with a nonempty value wins. For `pwsh.exe` with a missing package temp directory, init redirects the target’s `LOCALAPPDATA` to a nested root and grants the package SID read access to `AC\Temp` for drive enumeration. The Provider holds the outer directory for cleanup after cancellation. Other drive initialization errors remain visible. The Windows test covers multiline input and EOF through process pipes under mandatory AppContainer isolation. Windows offers no writable PTY.

Windows 配置启用作业对象时，取消或超时会先请求终止整棵进程树。Provider 等待包装进程退出并核对作业中的活动进程数归零，然后完成管道排空。核验失败时不确认回收。

When Windows job objects are enabled, cancellation or timeout terminates the job before the final pipe drain. The Provider waits for the wrapper and checks that the job has zero active processes before confirming cleanup.

**交互发现 / Interactive discovery**

首次发现不会启动 Provider。首个受控作业后重新查询当前会话的工具定义。只有发布了具体命令才可申请交互。中断后等待两个输出流结束及回收回执。缺失证据时不能报告完整排空。

Cold discovery leaves the provider stopped. Query the session tools again after the first controlled job. Only advertised commands can request interaction. After interrupt, wait for both output streams and a reap receipt. Missing evidence leaves the drain incomplete.

[双通道和 Git 终端实测 / Transport and Git terminal results](../superpowers/runs/2026-12-16-shell-pve.md)

**复现 / Reproduction**

从仓库根目录运行。把 `BASE_SERVER` 和 `CANDIDATE_SERVER` 设为各自带配套 Sandbox Provider 的已安装服务端路径，`NEW_DIR` 设为新的输出目录。仅在两侧都支持 Git 输入的 Linux 或 macOS 环境追加 `--measure-input`。 / Set `BASE_SERVER` and `CANDIDATE_SERVER` to installed server paths with their matching Sandbox Providers. Set `NEW_DIR` to a fresh output directory and run from the repository root. Add `--measure-input` only on Linux or macOS when both installations support Git input.

```sh
python qa/sandbox/shell_interaction.py compare --base "$BASE_SERVER" --candidate "$CANDIDATE_SERVER" --out "$NEW_DIR" --warmups 5 --count 30
```

在隔离的合成数据夹具中，追加 `--streaming` 测量流式输出。追加 `--candidate-read-ms 3500` 让候选版首段读取最多等待 3500 毫秒。严格比较遇到标准错误即失败。独立的 [Windows 诊断](../../qa/sandbox/windows_shell_wait.py)使用相同的两条二进制路径和流式选项，`--out` 指向新 JSON 文件。它在两侧校正工作目录，单列已知的驱动器初始化诊断，不计入严格结果。

Use `--streaming` only with isolated synthetic data. Add `--candidate-read-ms 3500` to bound the candidate’s initial reads. Strict comparisons reject stderr. The separate Windows diagnostic takes the same two binary paths and streaming options with a fresh JSON file for `--out`. It aligns the working directory on both sides and counts exact drive initialization messages separately.

Windows 等待诊断使用独立的 [windows_shell_wait.py](../../qa/sandbox/windows_shell_wait.py)，给 `python -B qa/sandbox/windows_shell_wait.py --base "$BASE_SERVER" --candidate "$CANDIDATE_SERVER" --out "$NEW_DIR"` 追加 `--streaming --cancel-only` 可单测取消请求到同一作业确认回收的时间。两侧均预热 5 次、测量 30 次，顺序交替。若两版均支持等待式读取，追加 `--base-read-ms 3500 --candidate-read-ms 3500` 可对齐等待时间。`--record-failures` 会保留失败样本并跑完计划，出现失败仍以非零状态退出且不生成完整分布。Gateway 的 Git 输入比较会计入单次审批往返，候选版漏掉审批直接失败。协商到 Git 终端时，`gateway` 验收还会核对空轮询、分块写入、重放拒绝和中断后的子进程退出。

Use `--streaming --cancel-only` with the Windows diagnostic to time cancellation through confirmed cleanup of the same job. The runner alternates builds for five warm-ups and thirty measurements per side. When both builds support bounded reads, add `--base-read-ms 3500 --candidate-read-ms 3500` for equal wait windows. With `--record-failures`, the runner finishes the schedule, retains failed trials and exits nonzero without a complete distribution if any trial failed. Git input timing includes approval round trips. Missing one-shot approval fails the candidate. When the Git terminal is advertised, the `gateway` probe also checks empty polls, split writes, refusal of replayed input and child exit after interruption.

此命令比较 Gateway 工作负载。它不能证明桌面 IPC 可用、交互适配器已发布或系统授权已完成。 / This compares Gateway workloads. It provides no evidence of Desktop IPC availability, interactive adapter negotiation or completed OS consent.

See [approved credential and SSH operations](SECURITY.md#shell-credential-and-ssh-access--shell-凭据与-ssh-访问).

### 通道发起的 Bash / Bash from an inbound channel

Core 只接受已验证的入站回执。普通 Bash 在派发、审批等待前后、写入会话授权缓存和提交给 Provider 时复验来源。等待人员审批时不持有授权锁。Unix 受保护的启动帧必须能在当前管道中直接写入。管道忙或帧过大时拒绝提交，提交结果不确定时禁止重放。受限 Unix 作业使用 `ExecuteOnReady`。Provider 在创建进程前通过该作业的专用套接字请求确认。Core 在来源守卫内重新准入并等待创建回执，回执丢失则停用连接。Windows 缺少创建确认机制时拒绝依赖通道来源的启动。无此限制的启动沿用异步队列。

Core requires a verified inbound receipt. Ordinary Bash rechecks the source at dispatch, on both sides of the approval wait, when inserting the session grant and at Provider submission. Core releases authority locks while waiting for a human decision. On Unix a guarded launch frame must fit the pipe for immediate submission. A busy pipe or oversized frame stops submission. Do not replay an uncertain write. For restricted Unix jobs, `ExecuteOnReady` adds a per-job socket. The Provider requests confirmation immediately before process creation. Core rechecks the live source and retains the guard through the bounded creation acknowledgement. A lost acknowledgement retires the connection. Windows rejects launches requiring live channel confirmation. Other launches retain the asynchronous queue.

[受控输入与验证范围 / Controlled input and coverage](../superpowers/runs/2026-12-14-shell-authority-live.md)

## Lifecycle — per-session workspace

`WorkspaceSandbox::for_session` caches approvals by `(SessionId, PathBuf)`,
so the same session does not carry approvals across different workspace roots.
An owned worktree is validated before using its cached entry. The deterministic
on-disk fallback, used only without a trusted run workspace, is:

```
workspace_root / session_key_to_filename(session_id)
```

`session_key_to_filename` (`src/sandbox/workspace/path.rs`) SHA-256s the
JSON-serialized `SessionId` and truncates to 16 bytes (32 hex chars). That
keeps the path short and safe across every `SessionKey` variant regardless of
the characters those variants may carry.

Each `SessionWorkspace` carries:

- `cwd: PathBuf` — the materialized directory
- `baseline: SandboxCapabilities` — default `::session_baseline()` policy
- `granted_elevations: RwLock<HashSet<SandboxCapabilities>>` — per-session
  cache of approvals the user has already granted

## Execution pipeline / 执行顺序

1. **选择工作区和执行路径**。由 `SESSION_ID` 与 `ExecWorkspace` 确定策略根，审批边界记录 `ApprovalRoute`。普通原生执行先做支持性检查，`Disabled`、`BackendUnavailable` 直接拒绝。工作区的来源与绑定决定社区资格，命令的 `cwd` 无权改变选择。
2. **准备与审批**。[prepare_workspace](../../src/sandbox/workspace/prepare.rs) 处理工作区、准入钩子和目录检查。请求能力在会话基准或已有授权内时直接通过，否则交 `ApprovalGate`。审批等待中发生取消、根身份或授权代次改变时不得沿用旧请求。
3. **准备原生命令**。`prepare_environment` 管理代理、DNS 和受管命令限制，`prepare_dispatch` 复核路径并生成启动参数。受管 worktree 以 checkout 根生成策略，子目录只决定启动位置，`CARGO_TARGET_DIR` 指向该树的 `target`。代理和桥的守卫随调用保留。
4. **校验与执行**。Core 与 Linux Provider 共享 [ModeRequirements](../../crates/aleph-sandbox-provider-ipc/src/linux_preflight.rs)，双方分别检查本机。固定 Git 和 JSONL 都要求 `no_new_privs`、平台默认值、空的 `deny_read_globs` 以及可信系统 bwrap。Git 另查 Landlock 与 Git 程序，JSONL 另查 jq、cgroup 开关与委派、正 CPU 配额和 PID 上限。启动时仍须通过平台专属检查。社区路径走[独立复核](../../src/sandbox/workspace/routing.rs)，授权、来源、路径和时限通过后才派发。
5. **等待与输出**。默认超时 60 秒，输出保留总额 1 MiB，stdout、stderr 各半，可由配置覆盖。执行超时优先使用命令指定值，再取能力时限，最后取默认值。取消、超时、输出截断和清理结果分别处理。平台 stderr 特征至多产生 `denial_hint`，普通命令打印同样的文字不能制造可信的沙箱错误。
6. **反馈与审计**。Bash、Code Exec 对 `BackendUnavailable`、`UnsupportedPolicy` 分别给出 `sandbox.backend_unavailable`、`sandbox.unsupported_policy`，应检查可用性或策略兼容性。原生 `capability_ledger` 记录会话、程序、能力、退出和耗时。社区登记、选择、执行与清理另有本机审计。

**Managed Shell / 托管 Shell。** 后台及限时首批返回 Shell 仅支持原生路径，仍需通过工作区、策略和准入检查。 Only opted-in drivers accept the lifecycle control. The driver orders cancellation against spawn, owns the direct child through a wait, and bounds the remaining output drain independently of the output byte limit. The optional initial script pipe drains concurrently with output and closes at the end of the script; it is not an interactive input channel.

取消在启动前阻止 spawn。启动后，普通命令的原生驱动确认直接子进程退出。人工 PTY 和浏览器伴随进程各有独立的生命周期契约。

受控 JSONL 只在符合条件的 Linux Panel 会话中开放。WorkspaceSandbox 复用已挂载的 CommandPolicy 和 SecurityKernel，用固定启动文本加完整的已接受前缀和候选帧做等价检查；预算不足时拒绝。Bubblewrap 启动固定系统 jq，使用只读工作区、隔离网络、有上限的私有临时空间和启用 CPU、内存、PID 控制器的可委派 cgroup。首次 EOF 和每次写入均需单次操作员审批，提交时与实时撤权共同排序。 / The eligible Linux Panel route runs the mounted text policies over the fixed launch and the full accepted prefix plus candidate frame. Bubblewrap runs the system jq using a read-only workspace, an isolated network, bounded private scratch and an actively verified delegated cgroup. Each write and the first EOF require one-time operator approval followed by reauthorization at delivery. See [the wire contract](TOOL_SYSTEM.md#code-execution).

**Worktree lifetime / 工作树寿命。** Team selects its source from the authorized
project, not the daemon cwd. A project bound to a Git subdirectory must be
rebound to the checkout root; Aleph neither expands that binding nor falls back.
An explicit nested subagent worktree starts from its trusted parent's committed
HEAD. An owned checkout cannot start detached Bash jobs, browser companions,
background subagents, or resumable named-session sends. Team timeout signals
cancellation and waits up to 250 ms for Rust harness completion. If it has
not finished, Aleph aborts the Rust task and defers removal until the last
active checkout owner releases it. This does not confirm native process-tree
termination. Active-run status does not retain the checkout, and durable project
fields never contain its temporary path. Team recovery provisions a checkout
through its own scheduler rather than replaying the old path. Parent checkout
paths are not added as grants; existing approved elevations and platform scratch
rules still apply. This is not a claim of read isolation or of exclusive writes
inside a platform's pre-existing scratch area.

Team 只从已授权项目选择源目录。超时后最多等待 250 ms 让 Rust harness 响应取消，最后一个持有者退出后才清理工作树；这不证明原生进程树已回收。临时路径不写入持久项目字段，Team 恢复时走自己的调度与工作树创建流程。现有显式审批和系统临时目录规则保持不变。

`SandboxCapabilities::is_within` checks filesystem path prefixes, containment
between compatible network policies, subprocess permission, memory and timeout
limits. Network host allowlists and loopback port allowlists each use subset
checks within their own policy type. `None` for a resource limit means unlimited.

`SandboxCapabilities::is_within` 校验文件路径前缀、可比较的网络策略、子进程权限及内存和
超时上限。主机白名单与回环端口白名单各自在同类策略内按子集比较。资源上限的 `None` 表示不限。

## Capabilities

The shared types live in
[the private provider IPC crate](../../crates/aleph-sandbox-provider-ipc/src/capabilities.rs).
Core re-exports these types from `src/sandbox/capabilities.rs`.

```rust
pub struct SandboxCapabilities {
    pub fs_read: Vec<PathBuf>,
    pub fs_write: Vec<PathBuf>,
    pub network: NetworkPolicy,
    pub spawn_subprocess: bool,
    pub max_memory_mb: Option<u64>,
    pub timeout_secs: Option<u64>,
}

pub enum NetworkPolicy {
    None,
    AllowAll,
    AllowHosts { hosts: Vec<String> },
    LoopbackPorts { ports: Vec<u16> },
}
```

`::session_baseline()` is the runtime baseline. The driver combines that
baseline with the selected policy root and platform rules. Additional capabilities
requested by a tool are checked by `ApprovalGate`.

## Task-local `SESSION_ID`

Exec-class tools don't know the current session id — their
`AlephTool::execute` signature doesn't carry it. The sandbox subsystem uses a
tokio `task_local!` to thread the id without touching every tool trait:

- `crate::sandbox::context::SESSION_ID` — declared in `src/sandbox/context.rs`
- `current_session() -> Option<SessionId>` — the read helper
- **Writer:** `crate::session::invoke_with_session_trace`
  (`src/session/tool_trace.rs:17`) wraps `tool_svc.execute(...)` in a
  `SESSION_ID.scope(session_id.clone(), async move { ... })`.

This gives tools a single, narrow mechanism:
`crate::sandbox::context::current_session()` returns `Some(sid)` inside the
scope and `None` outside. Tools that need a workspace but are called outside
a session can choose their fallback policy (today they rely on the caller
having passed a `SandboxCommand { session_id, ... }` explicitly).

## `SandboxConfig`

`SandboxConfig` (`src/sandbox/config.rs`) reads `[sandbox]` with defaults. Gateway
live-applies `sandbox.enabled` (default `true`) and `sandbox.provider_revision`
(default `bundled`). `bundled` follows the installed `default-revision` selector.
An explicit revision selects its immutable installed directory. Core reports live
application after the owner accepts the selection. In `Cold`, this records the
validated selector and enable state. Installed artifact integrity and handshake
compatibility are checked on the first admitted call. For a serving generation,
Core performs those checks before accepting a replacement. A failed live
transition leaves the last accepted runtime selection visible alongside the
configured value.

Gateway 支持热应用 `sandbox.enabled` 和 `sandbox.provider_revision`。冷态回执确认
所选值和启用状态，制品与协议在首次执行时校验。其他字段
在启动时读取，包括工作区根目录、策略、超时、输出上限和平台选项。Node 与
`sandbox-debug` 各自读取本次启动的有效配置，包括显式 `--config` 路径。 /
Workspace root, policy, timeout, output budget and platform settings are
boot-time settings. Node and `sandbox-debug` read effective startup configuration,
including the explicit `--config` path when supplied.

## Factory — `build_sandbox`

Gateway 经 [build_server_sandbox](../../src/sandbox/factory.rs) 把共享 `SandboxProvider` 和 `ApprovalGate` 接入 `WorkspaceSandbox`，总开关由运行中的 owner 控制。只有 Server 装配了社区执行所需的生命周期。`build_workspace_sandbox` 接收指定驱动，独立 `build_sandbox` 在启动配置禁用时返回拒绝执行的 `NoopSandbox`。未安装审批请求方时，需审批的请求被拒绝。

`ScopedToolService` uses the same approval gate at its confirmation boundary. The pre-scoped permission chain was removed because gateway requests overrode it.

## Relation to `file_write` / `file_edit`

`file_write` and `file_edit` enforce path/scope rules inline (see
`src/builtin_tools/`); they do not spawn subprocesses, so they do not
route through `Arc<dyn Sandbox>`. The Sandbox subsystem owns the
*how-it-runs* side — workspace, capabilities, OS isolation — for tools
that do spawn processes (`code_exec`, `bash_exec`).

## Exec-class tool consumption pattern

[Bash](../../src/builtin_tools/bash_exec.rs) 和 [Code Exec](../../src/builtin_tools/code_exec.rs) 通过 `with_sandbox` 注入共享执行接口。普通前台请求携带 `ForegroundCommand` 进入 `Sandbox::execute_foreground`。`CodeExecTool` 对带生命周期控制的请求使用 `execute_controlled`，自动化入口使用原生请求。缺少执行接口或策略不兼容时返回错误，工具不能自行启动不受约束的子进程。

## Testing pattern

The sandbox stack is testable at every seam without real subprocesses or OS
sandboxing:

- **Fake OS driver** — implement `OsSandboxDriverTrait`, count `run` calls,
  return a canned `SandboxOutput`. Used by the unit tests in
  `src/sandbox/workspace/mod.rs` and the integration test.
- **Fake approval requester** — implement `ApprovalRequester` and hand the
  resulting box to `ApprovalGate::new(cfg, Some(Box::new(requester)))`. The
  unit tests use this to drive approval branches (approve / deny /
  cached).
- **`MockSandbox`** (`src/sandbox/mod.rs`, `#[cfg(test)]`) — records every
  `SandboxCommand` and returns a canned `SandboxOutput`. Used by exec-class
  tools (`bash_exec`, `code_exec`) to assert they route through the sandbox
  seam.
- **Integration** — `tests/sandbox_capability_approval.rs` drives the full
  pipeline via the public surface (`build_sandbox`, `Arc<dyn Sandbox>`,
  `SandboxCommand`) with the fake driver + fake requester wiring. Four cases:
  strict caps skip approval; network-elevated approve reaches driver; spawn
  denied returns `CapabilityDenied` without reaching driver; approval cached
  across two calls in the same session.

Tests that don't touch exec at all can skip the subsystem entirely by
constructing a `SandboxConfig { enabled: false, .. }` — `build_sandbox` then
returns `NoopSandbox`.

## Source map

| File | Role |
|------|------|
| `src/sandbox/mod.rs` | `Sandbox` trait + re-exports + `MockSandbox` test helper |
| `src/sandbox/command.rs` | `SandboxCommand`, `SandboxOutput`, `SandboxError` |
| `src/sandbox/command_policy/` | content-level command hard-filter (`CommandPolicy` + `CommandPolicyHook` + default ruleset + TOML config) |
| `src/sandbox/capabilities.rs` | `SandboxCapabilities` + `NetworkPolicy` + `is_within` |
| `src/sandbox/workspace/{mod,prepare,approval,routing}.rs` | `WorkspaceSandbox` 准备、审批、选择与执行 |
| `src/sandbox/community/{mod,snapshot,catalog,state}.rs` | 本机登记、包快照、状态与审计 |
| `src/sandbox/community/{request,dispatch,process,transport}.rs` | 策略映射、启动前复核、进程与协议回收 |
| `src/sandbox/driver.rs` | `OsSandboxDriverTrait` + `OsSandboxProfile` |
| `src/sandbox/factory.rs` | `build_sandbox` + `NoopSandbox` |
| `src/sandbox/config.rs` | `SandboxConfig` and the two live selectors |
| `src/sandbox/context.rs` | `SESSION_ID` and typed `ExecWorkspace` task-local binding |
| `src/sandbox/provider/` | Verified artifact launch, Core lifecycle owner and generation-bound dispatch |
| `crates/aleph-sandbox-provider-ipc/` | Shared private request, response and framing contract |
| `crates/aleph-sandbox-provider/src/sandbox/` | Native platform drivers and private initialization commands |
| `src/session/tool_trace.rs` | `invoke_with_session_trace` — sets `SESSION_ID.scope(...)` |
| `tests/sandbox_capability_approval.rs` | End-to-end capability approval flow |

## Desktop Bridge boundary

The Swift `AlephBridge` helper process runs **outside** the Rust sandbox: it
must hold camera, microphone, speech, and accessibility TCC grants in its own
bundle, and it calls native frameworks that cannot run inside a `sandbox-exec`
profile. Conversely, the Rust core remains sandbox-friendly because all native
API calls are proxied to the helper over stdio.

Hard rules that must not be violated by any bridge handler:

- The bridge process **must not** open any TCP or Unix domain socket. Only the
  inherited stdio pipes are used for IPC.
- The bridge **must not** read or write `~/.aleph/data/`, the `.shared_token`
  file, or any other vault path. Vault access is exclusive to the Rust core.
  Concurrent writes from a second process corrupt the encrypted vault and
  unrecoverably destroy stored API keys, OAuth tokens, and embeddings (see
  CLAUDE.md, `.shared_token` incident).
- Permission status is owned by macOS TCC; the bridge merely reflects it via
  `perm.check` and returns `PermissionGuide` in `-32001` errors. The bridge
  does not grant or revoke permissions.
- Any new bridge handler added in the future **must** include a comment
  justifying why it does not touch `~/.aleph/`. Bridge code review checks this
  invariant.

### R1 process isolation boundary / R1 进程隔离边界

Spawn-time containment lives with the parent that launches the sandboxed
child. The provider owns Windows restricted tokens, AppContainer, Job objects
and the equivalent Linux and macOS process setup. Core retains its local
process identity and lifecycle checks. Desktop UI and permission APIs use the
Desktop Bridge. See [R1](REDLINES.md).

以下加固记录保留各阶段当时的实现路径。当前原生驱动入口见上方代码表。 /
The following hardening records retain source paths from their original dates.
The source map above locates the current implementation.

## Cycle 1 hardening (2026-05-20)

Comparison against codex's three-OS sandbox (`/Volumes/TBU4/Github/codex`)
surfaced four classes of defect that Cycle 1 fixed end-to-end. See
[`docs/superpowers/specs/2026-05-20-sandbox-hardening-cycle1-design.md`][cycle1]
for the full design.

[cycle1]: ../superpowers/specs/2026-05-20-sandbox-hardening-cycle1-design.md

### Historical behavior changes (hardening cycle 1)

- **`NetworkPolicy::AllowHosts` and `NetworkPolicy::ProxyOnly` now hard-fail**
  on Linux and Windows. Both used to silently degrade — Linux fell back to
  `--unshare-net` (no network at all), Windows wrote a no-op profile line.
  Callers that depended on the silent fallback get
  `SandboxError::UnsupportedPolicy` instead; the error message points at the
  follow-up spec that will implement the feature.
- **macOS `AllowHosts` now validates each entry parses as an IP address**.
  Seatbelt's `(remote ip ...)` matcher only accepts IP literals; hostnames
  silently never matched (the rule was a no-op). The new validation rejects
  hostnames with a remediation hint to pre-resolve to IPs.

### New capabilities

- **`SandboxCapabilities.max_memory_mb`** caps the sandboxed process's
  virtual address space on all three OSes:
  - **macOS / Linux**: `setrlimit(RLIMIT_AS)` applied via `pre_exec` on the
    sandbox helper (`sandbox-exec` / `bwrap`). The limit is inherited by the
    eventual target binary through exec.
  - **Windows**: `JOBOBJECT_EXTENDED_LIMIT_INFORMATION.ProcessMemoryLimit` on
    the Job Object that contains the sandboxed process.
- **`SandboxCapabilities.timeout_secs`** is a per-call override of the
  `SandboxConfig.default_timeout_seconds` ceiling, enforced as the
  `WorkspaceSandbox::execute` wall-clock timeout. Precedence, most-specific
  first: an explicit `SandboxCommand.timeout` > `capabilities.timeout_secs` >
  the configured default. `capabilities.timeout_secs` is the only timeout
  carrier — the internal `ProcessPolicy` no longer holds a `timeout_secs`
  field, so no OS-profile timeout is derived or serialized; the
  `WorkspaceSandbox` wall-clock is the sole enforcement point.

### Historical cleanup — 937 lines of dead Windows code removed

The following modules contained stub façades pretending to implement Windows
security primitives but were verifiably never called from production code:

- `src/sandbox/platforms/windows/wfp.rs` — every method either returned a
  hardcoded `Err` or a no-op `Ok(())`.
- `src/sandbox/windows_init/imp/app_container.rs` — every method returned
  `Err("requires windows-sys 0.61+")`.
- `src/sandbox/windows_init/imp/app_container.rs` — `dacl_allows_access` had zero
  callers tree-wide.
- `src/sandbox/platforms/windows/wfp.rs` — `FilterSet` referenced only by
  its own `#[cfg(test)]` module.
- `src/sandbox/platforms/windows/elevation.rs` — `create_restricted_token` was
  imported by `driver.rs` but never invoked; the spawn path used plain
  `tokio::process::Command` with only a JobObject for protection.

Removing them follows R10's "YAGNI 撤回模式" — zero current consumers means
delete, not preserve for hypothetical future use. A future spec that
implements RestrictedToken / WFP / AppContainer can re-introduce focused,
working modules without inheriting the stub skeletons.

### Current Windows defense surface (post-SP-6)

The `sandbox-init-windows` subcommand tries the configured tiers in the order
below. Successful setup depends on the launch environment and the policy's
capability SIDs. / `sandbox-init-windows` 按下列顺序尝试已配置的档位，启动结果取决于进程环境和策略中的能力 SID。

1. **AppContainer** (SP-6, shipped 2026-05-20): per-execution unique
   profile via `CreateAppContainerProfile`; capability SIDs derived
   from `SandboxCapabilities.network`. `AllowAll` uses the individual capability
   SIDs `internetClient` (`S-1-15-3-1`) and `privateNetworkClientServer`
   (`S-1-15-3-3`). Group SIDs are excluded. `None` passes an empty list. The profile
   retains the SIDs through process creation and releases them on drop.
   Launch uses
   `CreateProcessW` with `EXTENDED_STARTUPINFO_PRESENT` +
   `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES`. The target runs in
   an AppContainer with capability-gated resource access. The Windows
   native control observed `TokenIsAppContainer=1` with Low IL (`4096`).
   The launcher deletes the profile after `wait`. An AppContainer setup
   failure falls through to tier 2 unless `require_app_container=true`.
   / 目标在 AppContainer 内按能力访问资源。`AllowAll` 使用上述两个独立能力 SID，
   不使用组 SID。配置持有它们直至创建进程完成，销毁时释放。`None` 传空列表。Windows 原生对照实测
   `TokenIsAppContainer=1`，完整性级别为 Low（`4096`）。启动器在回收后删除
   配置。建立失败时回退到第二档，`require_app_container=true` 则拒绝执行。
2. **Restricted token + Low IL** (SP-3a, shipped 2026-05-20):
   `CreateRestrictedToken(self, DISABLE_MAX_PRIVILEGE)` →
   `SetTokenInformation(TokenIntegrityLevel = S-1-16-4096)` →
   `CreateProcessAsUserW(target)`. The target uses Low IL and the
   restriction requested by `DISABLE_MAX_PRIVILEGE`. On
   `ERROR_PRIVILEGE_NOT_HELD`, the launcher falls through to tier 3 unless
   `require_restricted_token=true`. / 目标使用 Low IL，令牌按
   `DISABLE_MAX_PRIVILEGE` 创建。权限缺失时回退到第三档，
   `require_restricted_token=true` 则拒绝执行。
3. **`CreateProcessW` baseline** (cycle 1): uses the host token, observed
   at Medium IL (`8192`) in the Windows fixture. / 使用宿主令牌，Windows
   夹具观察到的完整性级别为 Medium（`8192`）。

The Job Object applies across all three tiers when `use_job_object` is enabled
(the default). It provides an active-process limit, kill-on-close, abnormal
exit handling, a virtual-memory ceiling when configured, and UI restrictions.
/ 默认启用 `use_job_object`，三档均适用 Job Object 的进程数量限制、关闭回收、
异常退出处理、按策略配置的虚拟内存上限及界面限制。

The Windows native acceptance report records the tested fallback, the
AppContainer environment and capability-SID failures, and the successful
network-denied AppContainer control. / Windows 原生验收记录了本机实测回退、
AppContainer 的环境与能力 SID 错误，以及禁止网络时成功启动的 AppContainer 对照。
[Windows native acceptance / Windows 原生验收](../superpowers/runs/2026-12-09-windows-native-sandbox-verification.md)

`windows-sys` was upgraded `0.59 → 0.61` to access the
`Win32_Security_Isolation` module which exposes the AppContainer API.

Limitations (intentional, see SP-6 spec § 1 out-of-scope):
- No WFP for per-host network filtering — `AllowHosts` returns
  `UnsupportedPolicy` from `WindowsSandboxDriver::profile_for`. SP-3b
  is deferred indefinitely (admin-only).
- Targets requiring system paths outside their workspace (`~/.gitconfig`,
  `%TEMP%`, `%APPDATA%`) remain blocked by the AppContainer SID —
  accepted limitation; users can run outside AppContainer (sandbox
  degrades to SP-3a tier).

**SP-6 v2 (2026-05-20)**: the workspace DACL grant promised by SP-6 v1
§ 2.4 is now wired. Before each AppContainer launch, the init process
adds an inheritable `GENERIC_ALL` allow ACE for the per-execution
AppContainer SID on the session workspace directory; after the target
exits, the same helper revokes the ACE (best-effort). Failure at any
step logs to stderr and continues — DACL is an enabler, not a sandbox
enforcement primitive, so the sandbox itself never blocks on it.
Targets that don't need workspace writes (computation-only) are
unaffected. Targets requiring system paths (`~/.gitconfig`, `%TEMP%`)
remain an accepted AppContainer limitation.

### Linux resource limits (SP-5 — shipped 2026-05-20)

On Linux with cgroup v2 delegated to the user, `BubblewrapDriver::run`
creates a per-execution sub-cgroup under the aleph-server process's own
cgroup and applies:

- **`memory.max`** from `SandboxCapabilities.max_memory_mb`. RSS-based,
  so `mmap(PROT_NONE)` tricks that bypass `RLIMIT_AS` are caught.
  `memory.swap.max=0` always (no swap-pressure escape).
- **`cpu.max`** from `LinuxSandboxConfig.cpu_quota_percent`. `None` →
  unlimited; `Some(50)` → 50% of one core.
- **`pids.max`** from `LinuxSandboxConfig.max_pids` (default `Some(200)`).
  Hard cap on process count — defends against fork bombs beyond what
  bwrap's active-process limit provides.

The bwrap child PID is written to `cgroup.procs` via `pre_exec` so
membership is inherited through the bwrap → sandbox-init → target exec
chain. `Drop` on `CgroupV2Scope` runs after `wait_with_output()` and
`rmdir`s the cgroup directory; no orphan accumulation.

When cgroup v2 is unavailable (cgroup-v1-only systems, containers
without delegation, non-systemd hosts), `try_create` returns `None` and
the sandbox runs anyway — `RLIMIT_AS` continues to enforce a memory
ceiling, with one `tracing::warn!` explaining the degradation. Flip
`LinuxSandboxConfig.require_cgroups = true` to escalate to a hard
spawn failure instead.

### Linux defense-in-depth (SP-2 — shipped 2026-05-20)

bwrap's namespace isolation now sits underneath two additional Linux LSM
mechanisms, applied by a hidden `aleph-server sandbox-init` subcommand
that bwrap launches inside its mount namespace:

- **Landlock** (kernel ≥ 5.13): in-process FS ACL inside the mounts that
  bwrap already gave the child. `READ_FILE | READ_DIR | EXECUTE` on
  `SYSTEM_READ_PATHS` (`/usr`, `/lib`, `/lib64`, `/bin`, `/sbin`,
  `/etc`) + `SandboxCapabilities.fs_read`; full RW + Exec on
  `SandboxCapabilities.fs_write` + the session cwd. On kernels < 5.13
  landlock is soft-skipped with a warning unless
  `LinuxSandboxConfig.require_landlock = true`.
- **seccomp-bpf** (kernel ≥ 3.5, universal in practice): syscall
  denylist returning `EPERM` for ~30 entries covering filesystem
  manipulation (`mount`/`umount`/`pivot_root`/`chroot`), kernel reload
  (`kexec_*`), module loading (`*_module`), eBPF, perf, `ptrace`,
  cross-process memory (`process_vm_readv`/`process_vm_writev` — a
  read/write primitive independent of `ptrace`, critical in the
  `allow_fork=true` shared-PID-ns path so the target cannot read
  `aleph-server`'s address space), kernel keyring, `userfaultfd`,
  io_uring, `mknodat`, swap, `syslog`, `reboot`, namespace switching,
  `clone`/`unshare` with `CLONE_NEWUSER` (nested user-ns escape), and the
  filesystem-handle escape primitives `open_by_handle_at`/`name_to_handle_at`
  (these reopen an inode from an opaque handle with no pathname, bypassing the
  **path-based** Landlock hierarchy check — denying them closes the seam
  between the Landlock and seccomp confinement layers).
  Snapshot-pinned by the `seccomp_denylist_is_frozen` unit test.
- **seccomp socket gate** (`SeccompNetworkMode`, mapping codex's
  `NetworkSeccompMode`): a type-safe three-state gate on
  `socket`/`socketpair`/`connect` argument values, derived from
  `NetworkPolicy`:
  - `Unrestricted` (`AllowAll`, raw `AllowHosts`) — no socket-family
    filtering; seccomp cannot filter by IP.
  - `UnixOnly` (`None`) — allow only `AF_UNIX`, deny `connect`, and deny
    the rest of the socket-operation surface
    (`accept`/`accept4`/`bind`/`listen`/`getpeername`/`getsockname`/
    `shutdown`/`sendto`/`sendmmsg`/`recvmmsg`/`getsockopt`/`setsockopt`)
    so a retained/`AF_UNIX` fd cannot stand up an unexpected endpoint.
    `recvfrom` stays allowed (`cargo clippy` socketpair pattern). Pinned by
    `seccomp_socket_control_denylist_is_frozen`. Mirrors codex's Restricted arm.
  - `ProxyRouted` (loopback-collapsed `AllowHosts` behind the
    netns→UDS→loopback bridge) — allow only `AF_INET`/`AF_INET6` to
    reach the local bridge, deny `AF_UNIX` socketpairs so the target
    cannot sidestep the routed bridge. `connect` stays allowed.

The init subcommand is wired into the existing `aleph-server` binary
(no separate helper artifact — R3 core minimalism); bwrap bind-mounts
the running aleph-server read-only at `/aleph-sandbox-init` inside the
namespace, then exec's it. Two new crates pulled in Linux-only:
`landlock 0.4` and `seccompiler 0.5`.

### Hostname support (macOS, SP-4 — shipped 2026-05-20)

`NetworkPolicy::AllowHosts { hosts: ["github.com", "1.2.3.4"] }` is now
accepted on macOS. The pipeline gained one new step between approval (4)
and `profile_for` (5):

- `src/sandbox/dns.rs::resolve_hosts_in_capabilities` walks the hosts list,
  leaves IP literals untouched (`1.2.3.4`, `[::1]`, `1.2.3.4:443`, bare
  IPv6), and resolves hostnames via `tokio::net::lookup_host` with a 5 s
  timeout per hostname.
- On failure (NXDOMAIN, timeout, empty result), the command is rejected
  with `SandboxError::DnsResolutionFailed { hostname, source }` — fail
  closed, matching cycle 1's P7 posture.
- The resolved IPs replace the hostnames in `cmd.capabilities.network`
  before the driver sees them, so Seatbelt's `(remote ip ...)` matcher
  sees IP-only input. Defense-in-depth: the seatbelt driver still rejects
  non-IPs if called directly, so a future caller bypassing the workspace
  pipeline can't generate malformed SBPL.
- Linux (`bwrap`) and Windows (`JobObject`-only) continue to return
  `SandboxError::UnsupportedPolicy` for any `AllowHosts` — they have no
  IP-level matcher to feed. SP-2 / SP-3b / SP-6 will plug into the same
  DNS layer when those mechanisms land.

### Deferred follow-up specs

| ID | Scope | Why deferred |
|---|---|---|
| ~~SP-2~~ | ~~Linux Landlock + seccomp-bpf~~ | **Shipped (2026-05-20)** as `aleph-server sandbox-init` subcommand invoked by bwrap. See "Linux defense-in-depth" below. |
| ~~SP-3a~~ | ~~Windows RestrictedToken + Low IL~~ | **Shipped (2026-05-20)** via `sandbox-init-windows` subcommand using CreateRestrictedToken + SetTokenInformation. See "Current Windows defense surface" above. |
| SP-3b | Windows WFP per-host network filtering | Requires admin for filter installation. Likely superseded by SP-6 (AppContainer's network capability model) for most use cases. See "Network Filtering" below. |
| ~~SP-4~~ | ~~Hostname-based filtering~~ | **Shipped (2026-05-20)** as workspace-layer DNS pre-resolution; macOS-scoped. See "Hostname support" below. |
| ~~SP-5~~ | ~~cgroups v2 Linux memory + CPU~~ | **Shipped (2026-05-20)** as host-side `CgroupV2Scope` in `BubblewrapDriver::run`. See "Linux resource limits" below. |
| ~~SP-6~~ | ~~Windows AppContainer~~ | **Shipped (2026-05-20)** as top tier of soft-degrade chain in sandbox-init-windows. See "Current Windows defense surface" above. |

## Cycle 3 hardening (2026-05-21)

Closes three follow-ups deferred from Cycle 2:

### Full macOS SBPL platform defaults

The then-current `src/sandbox/platforms/macos/seatbelt.rs` added the complete codex
`restricted_read_only_platform_defaults.sbpl` (mach-lookups to logd /
trustd / runningboard / analyticsd, IOSurface, system-mac-syscall,
firmlink ancestors, terminal/PTY/dev handles, `/tmp` scratch space,
opt-homebrew lib). The pre-Cycle-3 minimum SBPL passed sandbox-exec's
parser but caused `/bin/echo` to SIGABRT before producing output; the
new smoke test `echo_runs_inside_workspace_sandbox` pins that
regression.

### Windows protected-metadata DACL deny

`launch_with_app_container` in `src/sandbox/windows_init/mod.rs` now stamps
`DENY_ACCESS` ACEs on every existing `<workspace>/{.git,.aleph,.codex,.agents}`
subdirectory for the per-execution AppContainer SID, in addition to
the Cycle 2 workspace `GRANT_ACCESS`. Because `SetEntriesInAclW`
canonicalises ACL ordering (deny ACEs before allow), the metadata
deny pins reads-but-no-writes/delete for the AppContainer even though
the workspace root grant inherits `GENERIC_ALL` down to children. Mask
is `GENERIC_WRITE | DELETE` — read stays allowed so `git log` / `git
status` continue to work. Cycle 5 closes the absent-path gap (below).

### Network Filtering

| Mode | macOS (Seatbelt) | Linux (bwrap) | Windows (AppContainer / token) |
|---|---|---|---|
| `None` | `(deny network*)` | `--unshare-net` + `SeccompNetworkMode::UnixOnly` (allow only `AF_UNIX`, deny `connect`) | Token restricts; no inbound caps granted |
| `AllowAll` | `(allow network*)` | shared netns (`SeccompNetworkMode::Unrestricted`) | network capability granted |
| `AllowHosts(hosts)` | **Cycle 6**: managed proxy enforces hostname allowlist + Seatbelt restricts to loopback only | **Phase B (live)**: managed proxy + netns→UDS→loopback bridge; `--unshare-net` isolates the netns and the only egress is the bridge to the host proxy. `SeccompNetworkMode::ProxyRouted` narrows the target's socket surface to `AF_INET`/`AF_INET6` and denies `AF_UNIX` socketpairs | **Rejected** — pre-resolved IPs surfaced in error; Phase D (WFP, admin) deferred |
| `LoopbackPorts { ports }` | Default-deny network. Bind and accept only on the listed localhost ports | Rejected | Managed-launch policy. Production launch stays gated on AppContainer and WFP enforcement |

macOS 托管浏览器伴侣使用其已审批的一个回环端口。Seatbelt 允许该端口的监听和入站连接，端口 `0` 会被拒绝。通用 `allow_local_binding` 设置无法扩大此规则。 / A macOS managed browser companion uses its single approved loopback port. Seatbelt allows bind and inbound on that port, rejects port `0`, and keeps the port restriction when `allow_local_binding` is enabled. [Seatbelt](../../crates/aleph-sandbox-provider/src/sandbox/platforms/macos/seatbelt.rs) · [Companion policy](../../src/builtin_tools/browser_tools/companion/process.rs)

Cycle 3 lifted Linux closer to codex parity by adding seccomp-level
socket-family deny for `None` mode (defense in depth on top of
`--unshare-net`); this is now modeled as the type-safe
`SeccompNetworkMode` enum, which adds a `ProxyRouted` state (codex
`NetworkSeccompMode::ProxyRouted` parity) restricting the proxied
target to IP sockets only. Cycle 6 lit macOS up for hostname allowlists via a
managed in-process proxy (see "Cycle 6 — managed proxy" below). **Phase B
extends that proxy to Linux** via a netns→UDS→loopback bridge (a
Unix-domain socket is a filesystem object, so it crosses the
`--unshare-net` boundary when bind-mounted in): a host-side async bridge
forwards the UDS to the managed proxy, and `sandbox-init` runs a
netns-side local bridge that re-exposes it as loopback and rewrites the
proxy env vars. No elevated privileges are required. Windows enforcement
remains deferred (Phase D / WFP needs admin loopback-exemption for
AppContainer).

`AllowHosts` is now enforced on **macOS (Cycle 6)** and **Linux (Phase
B)**. On **Windows** it still hard-fails with a rejection message that
includes the exact pre-resolved IPs that would be allowed — callers can
use this to plan around the gap or fall back to `AllowAll` +
application-level filtering inside the workload. A raw, non-loopback
`AllowHosts` that reaches the Linux driver without going through
`WorkspaceSandbox` (which collapses it to a loopback proxy) also still
hard-fails: true kernel-level per-IP egress (Phase C / nftables under
CAP_NET_ADMIN) remains deferred.

## Cycle 4 hardening (2026-05-21)

A codex-vs-Aleph deep-dive of the whole `src/sandbox/` subsystem surfaced
five concrete bugs in Aleph's own code (independent of codex feature
parity). All are fixed in this cycle:

- **BUG-1 (critical) — Linux test did not compile.**
  `bwrap.rs`'s `generate_args_workspace_only_without_platform_defaults`
  test constructed `LinuxSandboxOptions` with 3 of its 8 fields, so
  `cargo test` failed to build on Linux. Replaced with
  `..LinuxSandboxOptions::default()`.
- **BUG-2 (high) — Windows job-object config was dead.**
  `WindowsSandboxConfig.use_job_object` and `max_active_processes` were
  never threaded into `WindowsSandboxOptions`; the driver always created
  a Job Object and hard-coded the active-process limit as
  `if allow_fork {32} else {1}`. Both fields now flow through:
  `use_job_object = false` skips the Job Object entirely, and the
  active-process ceiling for a forking command is `max_active_processes`
  (`.max(1)` guards a `0` misconfiguration).
- **BUG-3 (medium, security) — symlink could escape the cwd jail.**
  `WorkspaceSandbox::execute` validated the requested cwd with a purely
  lexical `starts_with(workspace_root)` check. A symlink inside the
  workspace pointing outside it passed that check. The cwd and the
  workspace root are now both `canonicalize`d before comparison; a cwd
  that cannot be resolved is denied.
- **BUG-9 (medium) — `SandboxOutput.signal` was always `None`.**
  The macOS and Linux drivers never populated it, so a child killed by
  a signal (SIGSEGV, or a SIGKILL from an rlimit / cgroup breach)
  reported `exit_code: None, signal: None`. Both Unix drivers now fill
  it from `ExitStatus::signal()`. Windows has no Unix signals, so its
  `None` is correct and unchanged.
- **BUG-10 (low) — output truncation could split a UTF-8 codepoint.**
  All three drivers sliced the captured `Vec<u8>` at a raw byte index.
  The truncation logic — triplicated verbatim — is now a single
  `platforms::common::truncate_output` helper that backs the cut off
  any UTF-8 continuation byte (project rule P7).

The same deep-dive independently surfaced that `alephcore` did **not
compile for Windows at all** — `windows-sys` 0.61 API drift in
`windows_init.rs`, plus an unconditional `libc::getuid()` in
`daemon.rs`. Those two fixes landed on `main` in parallel
(`c5f5e384b`, `c0b808ed9`) while this cycle was in flight, so Cycle 4
does not re-fix them — the merge takes `main`'s version. Installing
`mingw-w64` so `cargo check --target x86_64-pc-windows-gnu` can
cross-compile (the `ring` build script needs a Windows C toolchain)
is what let either effort verify the Windows build.

### Deferred — Linux protected-path creation gap

Closed in Cycle 5 (below).

## Cycle 5 hardening (2026-05-22)

Plans the two items deferred by Cycle 4. Item 1 is fixed in this cycle;
Item 2 is decomposed into a phased plan. Full design:
`docs/superpowers/specs/2026-05-22-sandbox-cycle5-deferred-items-design.md`.

### Linux protected-path creation gap — fixed

`push_metadata_protection_args` in `bwrap.rs` previously emitted only
`--ro-bind-try` for `.git` / `.aleph` / `.codex` / `.agents`. bubblewrap's
`--ro-bind-try` silently no-ops when the source does not exist, so for a
brand-new workspace the protection arguments did nothing and a sandboxed
process could `mkdir .git` inside the writable workspace and write into
it. macOS Seatbelt denied this regardless of existence — the platforms
were inconsistent.

The function now branches on `Path::exists()`:

- **Existing** protected path → `--ro-bind-try` remounts it read-only, as
  before, so `git log` / `git status` keep working.
- **Absent** protected path → a synthetic empty read-only directory is
  mounted (`--perms 555 --tmpfs <p> --remount-ro <p>`), mirroring codex's
  `append_empty_directory_args`. The sandboxed process sees a traversable
  but unwritable directory and cannot replace it with a real one.

The residual gap is a tiny check→mount TOCTOU window during argument
generation (before the sandboxed process runs); either outcome still
yields a protected mount on the next run. Windows had the same parallel
gap — fixed in the same cycle, see *Windows protected-path creation gap*
below.

### Linux protected-path writable-symlink TOCTOU — fixed

A second, sharper TOCTOU class survived the existence-branch fix above.
bubblewrap resolves a `--ro-bind-try <ws>/.git` source to its **current
inode at mount time**. A sandboxed process that, on an earlier turn in the
same per-session workspace, replaced `.git` (or any writable ancestor
component of it) with a symlink could redirect that read-only mount to an
arbitrary target on the next run — silently defeating the metadata
protection and, worse, surfacing out-of-workspace content under a
workspace path. `WorkspaceSandbox`'s existing symlink defense
(`workspace.rs`) only canonicalises the *requested cwd*, not the
driver-emitted bind sources, so it did not cover this.

Mirroring codex's `first_writable_symlink_component_in_path`,
`push_metadata_protection_args` now runs a fail-closed guard
(`protected_paths::first_writable_symlink_component`) over every protected
path before emitting any mount: if a component **inside a writable root**
is a symlink, profile generation aborts with a `ProfileGeneration` error
naming the hazard rather than binding an unenforceable protection. Only
components inside a writable root are checked — a symlink outside every
writable root cannot be rewritten from inside the sandbox, so it is not a
TOCTOU vector. The helper is platform-agnostic and unit-tested in
`protected_paths.rs`.

### Historical record — Windows protected-path creation gap

Cycle 5 extended deny ACLs to protected metadata paths that were absent at launch, using temporary empty directories to give those ACLs a filesystem object to bind to. The existence classifier covered all protected subpaths; creation and cleanup belonged to the driver, not callers.

After the target exits, the post-wait cleanup revokes every deny ACE and
removes every stub it created. Removal uses `remove_dir`, not
`remove_dir_all`: it only succeeds on an empty directory, so a stub the
target somehow populated is left in place rather than having data
destroyed. A real `.git` is never created over — only *absent* paths get a
stub — so the workspace is left exactly as it was found.

### Per-host network filtering — phased plan

The Cycle 5 spec decomposes enforcement into four phases:

| Phase | Mechanism | Privilege | Platforms | Status |
|------:|-----------|-----------|-----------|--------|
| A | In-process HTTP CONNECT + SOCKS5 allowlist proxy (`src/sandbox/proxy/`) | None | macOS | **DONE (Cycle 6)** |
| B | Linux netns→UDS→loopback bridge (host async + netns-side forked local bridge) | None | Linux | **DONE (Phase B, 2026-06-02)** |
| C | nftables in `CAP_NET_ADMIN` user namespace | Admin-equiv | Linux | Deferred |
| D | Windows WFP filters | Admin / LocalSystem | Windows | Deferred |

`A → B` are both shipped; C and D stay deferred until a concrete need.

## Cycle 6 — managed proxy (2026-05-24)

Phase A is **live on macOS**. `NetworkPolicy::AllowHosts { hosts }` no
longer requires hostnames to pre-resolve to IPs at the call site:
hostnames (and `*.suffix` wildcards) flow through the workspace
unchanged, are enforced inside the managed proxy, and the macOS Seatbelt
profile is collapsed to "allow loopback only".

**How it wires together** (see `src/sandbox/proxy/` and
`WorkspaceSandbox::maybe_spawn_proxy`):

```
SandboxCommand                                         OsSandboxDriver
─────────────                                          ───────────────
network: AllowHosts{["api.example.com","*.github.com"]}
        │
        ▼  WorkspaceSandbox::maybe_spawn_proxy  (macOS only)
        │  • spawn proxy::ProxyHandle on 127.0.0.1:0
        │  • cmd.capabilities.network → AllowHosts{["127.0.0.1"]}
        │  • cmd.env += HTTP_PROXY / HTTPS_PROXY / ALL_PROXY
        │                = http://127.0.0.1:<port>
        │                NO_PROXY = 127.0.0.1,localhost,::1
        ▼  dns::resolve_hosts_in_capabilities  (now a no-op: IP only)
        ▼  os_driver.profile_for                       → SBPL
                                                          (allow remote ip "127.0.0.1")
        ▼  os_driver.run                               → sandbox-exec
                                                          ⤵ HTTPS client reads HTTPS_PROXY,
                                                            sends CONNECT api.example.com:443
                                                          ⤵ proxy enforces allowlist
                                                          ⤵ proxy dials upstream
                                                          ⤵ copy_bidirectional
        ▼  drop(proxy_handle)                          → shutdown
```

The proxy supports both HTTP CONNECT (RFC 7231 §4.3.6) — for HTTPS
tunnels, and for HTTP traffic when clients honour `HTTPS_PROXY` — and
SOCKS5 (RFC 1928, CONNECT command). The first inbound byte selects the
protocol (`0x05` → SOCKS5, anything else → HTTP). Allowlists accept
exact hostnames (`api.example.com`), wildcard children
(`*.example.com` matches one extra label, browser-cookie semantics),
and IP literals (`140.82.114.4`, `::1`).

**Why macOS only this cycle (Linux landed later in Phase B):**

- **Linux**: `--unshare-net` strips the loopback the host proxy
  listens on, so a sandboxed process cannot reach `127.0.0.1:<port>`.
  Phase B (below) closes this without elevated privileges.
- **Windows**: AppContainer isolates loopback by default; enabling it
  requires `CheckNetIsolationEnableLoopback`, which needs admin /
  `SeChangeNotifyPrivilege`. Phase D will use WFP filters, also admin
  / LocalSystem. The Windows driver continues to hard-fail with an
  updated message that points at Phase D.

**Files changed:**

- New: `src/sandbox/proxy/{mod.rs,allowlist.rs,connect.rs,socks5.rs,lifecycle.rs}`
- 当前入口见 `src/sandbox/workspace/proxy.rs` (`maybe_spawn_proxy`)
- Historical comments only: `src/sandbox/platforms/{macos/seatbelt.rs,linux/bwrap.rs,windows/driver.rs}`

**Entropy reduction:** dead field `SessionWorkspace.session_id`
removed (`src/sandbox/workspace/mod.rs`).

**Verification:** 27 new unit tests in `sandbox::proxy::*` (allowlist
matcher, CONNECT parse, SOCKS5 layout, lifecycle bind/handshake/shutdown,
end-to-end happy path through a loopback upstream). 3 new workspace
tests for the proxy injection (env vars set, capabilities rewritten,
caller env wins). All existing sandbox tests (199) remain green.

## Phase B — Linux netns bridge (2026-06-02)

Phase B extends the Cycle 6 managed proxy to Linux. A Unix-domain socket
is a *filesystem* object, so it crosses the `--unshare-net` boundary when
bind-mounted into the sandbox — that is the hinge the bridge turns on.

```
target (in netns)  HTTP_PROXY=http://127.0.0.1:LOCAL
        │  connect 127.0.0.1:LOCAL
        ▼  local bridge  (forked by sandbox-init, in netns; binds lo)
        │  connect(UDS)                     [UDS bind-mounted: --bind <dir>]
        ▼  ───────────── netns boundary ─────────────
        │
        ▼  host bridge   (async task in aleph-server; UnixListener(UDS))
        │  connect 127.0.0.1:PROXY
        ▼  managed proxy (host)  → allowlist enforce → upstream
```

**How it wires together** (`WorkspaceSandbox::maybe_spawn_proxy`, the
`linux/bwrap` branch):

1. Spawn the managed `ProxyHandle` on the host loopback (as on macOS).
2. `proxy::create_proxy_socket_dir()` → a per-run 0700 dir under
   `~/.aleph/tmp`; `proxy::spawn_host_bridge(uds, dir, proxy_addr)` runs an
   async `UnixListener(uds) ↔ TcpStream(proxy_addr)` shovel. Unlike codex's
   forked host bridge, this is a Tokio task — `fork()` is unsafe in the
   multi-threaded daemon, and `copy_bidirectional` is the natural fit.
3. Collapse `capabilities.network → AllowHosts(["127.0.0.1"])` and inject
   the standard proxy env vars (host proxy URL) + a `ProxyRouteSpec` JSON in
   `ALEPH_SANDBOX_PROXY_ROUTE_SPEC` (`{uds_path, env_keys}`).
4. `BubblewrapDriver::generate_args` sees the loopback allowlist and emits
   `--unshare-net` (the netns's only egress is the local bridge on `lo`);
   `run()` reads the spec and adds `--bind <uds_dir> <uds_dir>` (read-write —
   `connect()` needs write perms on the socket inode).
5. `sandbox-init` (`activate_proxy_routes_from_env`, before landlock/seccomp)
   `fork()`s the netns-side local bridge — safe because `sandbox-init` is
   dispatched in `main()` before any Tokio runtime, so the process is
   single-threaded — which binds `127.0.0.1:0` and forwards to the UDS. It
   then rewrites each `env_keys` port to the local bridge's, strips the spec
   var, and execs the target. The forked bridge is unrestricted trusted infra
   (forked before `restrict_self`); the target inherits the full lockdown.

`ensure_loopback_interface_up` (codex's ioctl-based `lo`-up fallback) is
**not** ported: codex builds its own netns and must raise `lo` itself,
whereas bwrap's `--unshare-net` already brings `lo` up in its privileged
setup phase — so a plain `TcpListener::bind((127.0.0.1, 0))` succeeds
without `CAP_NET_ADMIN` (which `--cap-drop ALL` may have removed). Omitting
it drops ~60 lines of untestable `unsafe` ioctl.

Activation failure is **fail-closed**: `sandbox-init` exits 68 rather than
run the target with broken egress control.

**Files:**

- New: `src/sandbox/proxy/netns_bridge.rs` (host bridge + `ProxyRouteSpec` +
  socket-dir lifecycle; cross-platform `unix`, unit-tested on macOS).
- Wired: `crates/aleph-sandbox-provider/src/sandbox/sandbox_init.rs` (netns-side fork bridge + env rewrite),
  `crates/aleph-sandbox-provider/src/sandbox/platforms/linux/bwrap.rs` (`--unshare-net` + UDS bind-mount;
  the `AllowHosts` hard-fail now only guards raw non-loopback allowlists),
  `src/sandbox/workspace/proxy.rs` (`maybe_spawn_proxy` Linux branch + `ActiveProxy`
  guard).

**Entropy reduction:** Phase B updated the unsupported-policy diagnostics and replaced the duplicated proxy environment key list with `PROXY_ENV_KEYS`.
**Verification:** host bridge, route-spec round-trip, socket-dir lifecycle,
proxy-env rewrite, and the full Linux orchestration path
(`maybe_spawn_proxy` collapse + spec injection + real UDS↔TCP forwarding via
a `linux/bwrap`-reporting mock driver) are unit-tested and run on macOS
(UDS is cross-platform). The Linux-gated fork bridge + bwrap arg changes
compile only under `--target *-linux-*`; they are verified by GitHub
workflow CI build + tests (runtime netns behavior needs bwrap + a Linux
kernel ≥ 5.13, unavailable on the macOS dev host).

### Verification

`bwrap.rs` is `#[cfg(target_os = "linux")]`-gated and does not compile in
a plain macOS `cargo check`. Cycle 5 added the `cargo-zigbuild` toolchain
(`zig cc` cross-toolchain) — the Linux counterpart to Cycle 4's
`mingw-w64` — but a full in-tree `cargo-zigbuild check` of `alephcore` is
blocked by `wayland-sys`, a transitive GUI dependency that needs a Linux
sysroot for `pkg-config` (a sysroot problem, not a toolchain one).

Because the change is pure `std` (FFI-free, no `#[cfg]`), it was verified
with an isolated scratch crate holding a verbatim copy of the function:
native `cargo test` (3/3 green — branch logic) plus `cargo-zigbuild check
--target x86_64-unknown-linux-gnu` (clean Linux compile of the function
and its `tempfile`/`Vec::windows`/`format!` test patterns). The in-tree
Linux-gated unit tests still require a Linux host to run.

The Windows protected-path fix is verified **in-tree**, not via a scratch
crate: `cargo check --target x86_64-pc-windows-gnu` compiles the whole
`#[cfg(target_os = "windows")]` `imp` module clean (mingw-w64, from
Cycle 4), and `cargo test windows_init` runs all 14 `windows_init` unit
tests — including the three new `classify_protected_metadata` tests —
green natively, since the classifier is cross-platform `std`. The Win32
ACE / stub-create / stub-remove wiring only runs on a Windows host.

## Cycle 7 hardening — command-policy hard-filter (2026-05-29)

Before this cycle the only command-*content* defence was the byte-level
secret scrub on **output** (`src/sandbox/scrub.rs`); the command string
itself reached the OS sandbox uninspected, so catastrophic shapes
(`:(){ :|:& };:`, `dd of=/dev/sda`, `curl … | sh`) relied entirely on the
seatbelt/bwrap/job-object to deny the resulting syscalls — which usually
surfaces as an opaque runtime failure rather than a clear, fast refusal.

`src/sandbox/command_policy/` adds a content-level **hard-filter** in front
of the OS sandbox, modelled on clawshell's DLP `[[patterns]]` engine but
specialised for shell commands and evaluated in a single pass via
`regex::RegexSet` (Aho-Corasick-backed) instead of a sequential `Vec<Regex>`
scan. It is a CLAUDE.md R7-sanctioned hard-filter, **not** an intent
classifier: it refuses a small curated set of never-legitimate patterns and
audits a slightly larger suspicious set; it never reasons about model intent.

- **Wiring:** implemented as a `SandboxBeforeHook` (sibling of
  `RateLimitHook`) and installed by `build_sandbox` *first* in the hook
  chain, so a blocked command is refused before consuming rate-limit budget
  or reaching the driver. The workspace returns `SandboxError::CapabilityDenied`
  for a denial. A confirmation runs after workspace containment is established
  and before dispatch. The normal pre-dispatch path checks still apply.
- **Ruleset** (`rules.rs`): `Block` = fork bomb, `rm --no-preserve-root`,
  `rm -rf /` / `rm -rf /*` (bare-root wipe — catches the busybox/Alpine and
  GNU-glob shapes `rm_no_preserve_root` misses), `dd of=/dev/<disk>`,
  `mkfs /dev/…`, redirect-to-block-device, `wipefs`/`blkdiscard`/`shred` of a
  device. `Warn` (audit-only) = `rm -rf` of an absolute system path (recursive
  flag alone suffices — the split `rm -r -f` and recursive-only `rm -r` forms
  are caught, not just the combined `-rf` token), `curl|wget … | sh`,
  `chmod 777` of a system path, writes to `/etc/{passwd,shadow,sudoers}`,
  `/dev/tcp/` reverse shells, host shutdown/reboot (`shutdown`/`reboot`/
  `poweroff`/`init 0|6`/`systemctl poweroff` + Windows `shutdown /s`/
  `Stop-Computer`), `sudo -s`, and writes into `~/.ssh/authorized_keys` (SSH
  backdoor persistence).
- **Windows shapes** (added 2026-06-15, deepened 2026-07-27 — the `cmd.exe` /
  PowerShell command surface an agent reaches via `cmd /c …` /
  `powershell -c …`): `Block` = `format <drive:>` / `Format-Volume`; a
  recursive delete of a *bare drive root or registry hive root* — **one rule
  spanning both dialects** (`del`/`rd`/`rmdir /s` and `Remove-Item -Recurse`
  with every alias PowerShell resolves to it: `ri`, `rm`, `rd`, `rmdir`,
  `del`, `erase`), matched in **either argument order**; shadow-copy
  destruction (`vssadmin delete shadows` / `wmic shadowcopy delete`);
  backup-catalog destruction (`wbadmin delete catalog|systemstatebackup` —
  the other half of the ransomware precursor); raw-disk destruction
  (`Clear-Disk -RemoveData`, `diskpart … clean`, a write to
  `\\.\PhysicalDriveN`); `bcdedit /delete` and `bcdedit /set … recoveryenabled
  No` / `bootstatuspolicy ignoreallfailures`; and whole-hive
  `reg delete HKLM /f`.
  `Warn` = recursive delete of a Windows system location (`\Windows`,
  `\Program Files`, `\ProgramData`, the bare `\Users` root, `%SystemRoot%` —
  the twin of `rm_rf_system_path`); `powershell -EncodedCommand` (the wrapper
  itself, since the payload is decoded and judged separately); PowerShell
  download-execute cradles (`IEX (…).DownloadString`, `iwr … | iex`,
  `certutil -urlcache`, `bitsadmin /transfer`); disabling Defender
  (`Set-MpPreference -DisableRealtimeMonitoring`, or stopping/deleting the
  `WinDefend` service); disabling the firewall (`netsh advfirewall set …
  state off`); weakening the execution policy (`Set-ExecutionPolicy Bypass`);
  AMSI tampering (`AmsiUtils` / `amsiInitFailed`); event-log clearing
  (`wevtutil cl`, `Clear-EventLog`); local-account backdoors (`net user … /add`,
  `net localgroup administrators … /add` — the Windows twin of the
  `authorized_keys` rule); autostart persistence via `…\CurrentVersion\Run`,
  `schtasks /create`, `Register-ScheduledTask`, `sc create … binPath=`; and
  ACL takeover of a drive root (`takeown /f C:\ /r`, `icacls C:\ /grant …`).
  Precision is preserved by a leading word-boundary, a *bare-root* terminator,
  and same-segment gaps: `git log --format=`, a recursive subdir delete, a
  `reg delete HKLM\Software\App` subkey delete, and
  `del /s build\* & echo C:\` (two unrelated statements) do **not** match.
- **Normalisation** (`normalize.rs`) folds the evasions the shell would
  execute verbatim: invisible characters, cmd `^` and PowerShell `` ` ``
  escapes, empty quote pairs, and three Windows-specific readings —
  1. **Two views of `\`.** It is POSIX sh's escape *and* Windows' path
     separator, so the matching copy carries both readings (POSIX-folded and
     path-preserving) joined by a newline. Folding unconditionally is what let
     `\\?\C:\` normalise to `\?C:` and slip the floor, and what made
     `C:\Windows` unnameable by any rule.
  2. **A shell-word view of each** (2026-08-20). Quotes pose the same problem
     in the other direction: dropping them is right for `d'd'` (the shell runs
     `dd`) but *loses* the left token boundary several Windows rules anchor on
     (`del /s /q'C:\'`), so quote removal — plus `$IFS` expansion — is an extra
     view rather than a change to the folding. Emitted only when a quote
     actually *splices* a token (non-whitespace on both sides) or the text
     references `IFS`, so ordinary `-m "message"` quoting costs nothing. Views
     are additive: a reading that turns out to be wrong can only fail to match,
     never mask what another view sees.
  3. **Path-prefix canonicalisation.** `\\?\C:\` and `\\.\C:\` address exactly
     what `C:\` addresses; `\\?\UNC\srv\share` is `\\srv\share`.
  4. **`-EncodedCommand` expansion.** `powershell -enc <base64>` hid the entire
     script from every rule at once — the catastrophic floor was one base64
     away from being switched off on Windows. Payloads (and every
     abbreviation PowerShell accepts: `-e`, `-ec`, `-enc`, …) are
     base64/UTF-16LE decoded and appended to the scan text, bounded to 64 KiB
     over at most 8 payloads and 2 nesting rounds, and gated on the decode
     reading as text so a stray long argument cannot inject noise. Because
     this happens in the normaliser, ahead of the tier split,
     `enforcement = "off"` cannot restore the blind spot. **The decoded payload
     recurses through the whole pipeline** (2026-08-20): it used to be handed to
     a degraded copy that folded escapes and nothing else, so a payload kept
     exactly the two tricks that copy did not know about — the extended-length
     path prefix (`del /s /q \\?\C:\`) and a zero-width character spliced into
     `dd`. Both reached the catastrophic floor as a mere `warn`. Recursing means
     a payload is normalised exactly as hard as the text that carried it, by
     construction rather than by two authors agreeing.
- **Config** (`[sandbox.command_policy]`): `enabled`, `enforcement`
  (`block` / `warn` — global observe mode that downgrades every block to an
  audit / `off`), `use_default_rules`, and `custom_rules[]` (`{name, regex,
  action, description}`, the clawshell `[[patterns]]` analogue). A malformed
  custom regex fails **safe** — boot logs the offending rule by name and
  falls back to the curated defaults rather than running with no filter.
- **Command admission / 命令准入** — The hook requires a complete UTF-8 view of the program, arguments and script input within 512 KiB. Normalization has a separate 2 MiB ceiling. An incomplete scan denies execution. The mandatory credential rule blocks recognized password delivery such as `sudo -S`, `--stdin`, `-A` and `--askpass`. A fixed jq record is data and still goes through its separate policy check.
  命令、参数与脚本输入必须能在 512 KiB 内完整检查，归一化视图上限 2 MiB。扫描不完整或检测到上述凭据传递方式时拒绝执行。固定 jq 的数据帧单独检查。
- **Audit:** matches log to the `command_policy` tracing target (parallel to
  `capability_ledger` / `sandbox_rate_limit`) **and**, since 2026-08-20, to the
  durable `security_audit_log` table as `event_type = 'command_policy'` —
  severity `Critical` for a refusal, `Warn` for an audited pass-through, so one
  `WHERE` clause reconstructs the timeline. Until that wire existed the `Warn`
  tier's advertised "audited, not refused" contract was satisfied only by a
  `tracing` line, i.e. it existed for whoever was tailing stdout and for nobody
  afterwards. `detail` carries rule names and the program only — never the
  command text, which is where a pasted credential would be.
- **Non-breaking:** defaults block only patterns with essentially no
  legitimate workspace use; relative-path `rm -rf build/` and ordinary
  commands are unaffected. The OS sandbox remains the real enforcer.
- **Linux hardening (2026-07-27, codex-sandbox-informed):**
  - **`rm_rf_root` multi-slash / dot bypass closed.** The bare-root floor
    matched exactly one `/` + terminator, so `rm -rf //`, `///`, `//*`, and
    `/.` — all resolving to the POSIX root — slipped past the *hardline* into a
    mere tunable warn. The root target is now `/+\.?` (one-or-more slashes,
    optional dot), so every pure-root spelling blocks under **every** enforcement
    mode. A redundant-slash *subdir* (`//tmp`) is not over-blocked — it stays a
    `rm_rf_system_path` warn.
  - **Raw-device class widened** to cover LVM device-mapper nodes
    (`/dev/mapper/vg-root`) and the kernel-memory devices (`/dev/mem`,
    `/dev/kmem`, `/dev/port`), so `dd of=/dev/mapper/…` (wipe an LVM volume) and
    `dd of=/dev/mem` / `> /dev/mem` (clobber kernel memory) no longer escape the
    dd / redirect / device-wipe floor.
  - **New `Warn` rule `proc_sysrq_trigger`** — writing the magic SysRq trigger
    (`echo c > /proc/sysrq-trigger` panics the kernel, `echo b` reboots without a
    clean sync), a Linux-native host takedown that bypasses the audited
    `shutdown` path. Same reversible "host availability" tier as `system_shutdown`
    → audit, not block. Only a *write* (`>`/`>>`/`tee`) matches; reading procfs
    is clean.
  - **De-duplication (entropy reduction).** The raw-block-device alternation was
    hand-pasted in four rules and the `rm` recursive-flag prefix in two — the
    exact drift hazard behind the device-class gap. Both are now single-sourced
    (`unix_block_device!()` / `rm_recursive_prefix!()` `macro_rules!` fragments
    spliced into the patterns with `concat!`), so a newly-covered device or a
    change to "what counts as a recursive rm" lands in one place and every
    affected rule sees it.
  - Still a pure deterministic hard-filter (R7): no LLM/intent reasoning was
    added; codex's landlock+seccomp is mirrored by `sandbox_init.rs`, and its
    positive safe-command allowlist deliberately stays in the exec-tier /
    approval layer, not here.
- **Round 5 — measured bypasses (2026-08-20, re-benchmarked against codex
  `shell-command/command_safety` + `bash.rs`).** Thirteen shapes were confirmed
  *allowed* by running the shipped regexes through the shipped normaliser, and
  all thirteen now block. Full ledger in FEATURE_LOCATOR §3.8; the parts that
  generalise:
  - **The recorded reason for not porting codex's AST was wrong, and the
    correction strengthens it.** Wrapper recursion (`sudo`, `env A=B`,
    `timeout N`, `xargs`, `nohup … &`, `bash -c '…'`) was assumed to need an
    AST; measured, all six already match — precisely *because* this layer scans
    flat text and scopes nothing to argv. So an AST buys only the *readings*,
    which is the normaliser's job. Not importing `tree-sitter-bash` is therefore
    not a weight trade-off but a no-op purchase; and this repo already has two
    shell parsers, neither usable here, because both **reject** on the very
    constructs this layer most needs to read (`exec::parser` errors on a
    background `&`, on backticks, on newlines) and a fail-soft skip is not
    evidence that a command is safe.
  - **`rm` takes an operand list.** Both recursive-remove rules anchored the
    dangerous target to the first operand, so `rm -rf ./build /` wiped the root
    while reading clean. `rm_operand_gap!()` spans intervening operands with a
    token class that stops at `#` (a comment) and at `& | ; < >` (an unrelated
    following statement) — the hazard `seg!()` exists for, in the one place
    `seg!()` cannot be used because the span is by *word*, not by character.
  - **An anchored alternation makes prefixed spellings separate entries.** The
    device class sits right after `/dev/`, so having `disk` did nothing for
    `rdisk` — and on macOS `/dev/rdiskN` is the raw node every disk-imaging
    instruction names. The inverse half is pinned too: `/dev/null`, `random`,
    `urandom`, `zero`, `stdout`, `tty` must stay out, because a device list long
    enough to catch `/dev/null` has stopped being a floor and started being an
    outage.
  - **The floor had a platform-shaped hole.** It was written in POSIX device
    nodes and coreutils verbs; macOS reaches the same destruction through
    `diskutil` / `asr`, naming no `/dev/` path at all — so the project's primary
    development platform had zero native disk-destruction coverage while Windows
    carried eight rules. New floor entry `macos_disk_destruction`, new warn
    `macos_security_disable` (`csrutil disable` / `spctl --master-disable`, the
    twin of `win_disable_defender`).
  - **An unfixable false positive belongs one tier down.** The pipe-free fork
    bomb `:(){ :&:& };:` shares its shape with `up() { server & worker & }`, so
    it audits (`fork_bomb_background_recursion`) rather than joining a floor no
    configuration can switch off. The floor kept the self-*pipe* requirement and
    only relaxed its terminator, since a shell function ends as validly at a
    newline as at a `;`.

## Cycle 8 — background-exec lifecycle & the two-phase cwd gate (2026-08-10)

> 历史记录 / Historical. On 2026-11-25 the standalone `WorktreeSandbox`
> launcher was removed; the three native drivers still share the drain path.

Findings from an audit against Cloudflare `computer` (Workspace VFS +
pluggable execution backends). The portable part turned out to be contracts
and discipline, not code — see FEATURE_LOCATOR §3.15 for the full ledger,
including the explicit do-not-port list.

### Containment is two-phase

`WorkspaceSandbox::execute` validated the requested cwd at step 2 and did not
consume it until steps 4-5. Between them sits
`ApprovalGate::request_approval_for_action().await` — unbounded and
human-paced. The sandboxed process can write inside its own session
workspace, so a sibling command only has to swap one component of the
approved path for a symlink while the card sits on a screen, and step 2's
verdict is worthless.

`revalidate_cwd_containment` now re-establishes containment after the gate
and before `profile_for`. Four failure modes, all denials:

| observed | meaning |
|---|---|
| workspace root stopped resolving | refuse |
| requested path stopped resolving, or left the root | refuse |
| resolves somewhere other than what was approved | refuse |
| a component below the root is a writable symlink | refuse — contained *now* says nothing about contained one syscall from now |

Gated on **whether the call actually awaited a human**, not on whether a
requester is configured: an unconfigured gate answers instantly and a cached
session grant never asks, and neither opens a window. Messages name the
approval wait so "stopped being contained while we waited" is
distinguishable from step 2's "was never contained".

The primitive is not new — `protected_paths::first_writable_symlink_component`
already existed and its own doc names this TOCTOU class. It was wired only
into seatbelt/bwrap mount generation, never to the approved cwd.

### One drain implementation, and it now tees

`run_child_with_drain` is the single drain for all three OS drivers *and*
`WorktreeSandbox`. It gained an optional tee into a `LiveTail` ring
(`src/sandbox/live_tail.rs`), read from a fourth task-local
(`context.rs::LIVE_TAIL`) so neither `OsSandboxDriverTrait::run` nor
`SandboxCommand` changed — the alternative was measured at ~59 edit sites.

`WorktreeSandbox` had a **second** drain for the `timeout: None` case: a
hand-rolled `read_to_end` pair that buffered the whole stream before
truncating (the shared drain bounds it *while* reading) and that tee'd
nothing. Deleted; `None` maps to an explicit no-wall-clock-limit sentinel
through the shared path.

Task-locals do not cross `tokio::spawn`. The scope is therefore re-entered
**inside** the detached background task in `bash_exec::spawn_background`,
next to the existing `SESSION_ID.scope(...)`, and read into a local `Arc` in
`run_child_with_drain` **before** the two drain tasks are spawned.

### Partial output is scrubbed by the same gate as finished output

A partial snapshot is built into a throwaway `SandboxOutput` and run through
`scrub::scrub_and_gate_output` — the same function the finished path runs. A
non-empty block list **withholds the partial** rather than returning redacted
text: the completed path fails the whole call closed, so a poll must not
become a way to read what it refuses.

Residual, stated rather than hidden: a secret straddling the current read
frontier can still leak its prefix, because a pattern cannot match a value
whose second half has not been read yet.

### Deleted

`normalize_path_for_sandbox`, `path_is_allowed`, `glob_to_regex` — three
zero-consumer helpers in the then-current `src/sandbox/platforms/common.rs`. `glob_to_regex` was a
semantically weaker twin of the live `deny_globs::glob_to_anchored_regex`
(no whole-component `**`, escaped character classes instead of preserving
them, no bare-pattern-subtree rule), and `deny_globs.rs` explicitly invites a
future landlock consumer — which would have inherited a silently weaker deny
floor that passed its own tests. `path_is_allowed` was a bare uncanonicalized
`starts_with` shipped as public API where it invited being mistaken for the
sandbox path gate.

### The two path resolvers are deliberately different, and now say so

| | `sandbox::workspace::path::normalize_path` | `file_ops::path_utils::check_and_resolve_path` |
|---|---|---|
| `~` / `$HOME` / `$USER` | literal | expanded |
| relative base | workspace root | task-local `FsScope`, else error |
| `..` | popped lexically, **before** symlink resolution | canonicalized first, popped only on the non-existent tail |
| credential denylist / `/proc` | none | enforced |
| root containment | enforced by the caller, as a hard jail | none |

The exec layer is an allowlist-jail with no denylist; the file layer is a
denylist with no jail. Neither is the other's fallback, and nothing asserted
that until this cycle — so it could have been "unified" in either direction
without a test going red. Both sides now carry the mirrored doc and a pin.

## The program a sandboxed tool spawns must be one the sandbox can run (2026-09-26)

**Decision.** The shell and `python3` that `code_exec` / `bash` / `code_check`
spawn are resolved by `utils::shell::locate_runnable`: the first `PATH`
candidate lying under `sandbox::platforms::exec_read_roots()` (the driver's own
exec-root list) wins over first-on-`PATH`. The sandbox profile was not widened
for Homebrew; it was widened by one read-only grant, the Command Line Tools
developer dir (`/Library/Developer/CommandLineTools`, beside the existing
`/Applications` grant), so the `/usr/bin/python3` and `/usr/bin/git` xcrun stubs
run on CLT-only Macs.

**Trade-off.** The agent gets the system builds — `/bin/bash` is 3.2 on macOS
(no `declare -A`, `mapfile`, `${x,,}`) — including owned worktrees, which
use the same native launch path.
Homebrew tools named *inside* the shell stay unreachable under the
workspace-only profile; granting the Homebrew prefix is a user decision.

Why (measured denials), what is not covered, and the pins: FEATURE_LOCATOR
appendix D.3.39.

## 配对 Shell 输入撤销 / Paired Shell input revocation

单次审批失效只拒绝该次操作。停止进程时，[Core 生命周期](../../src/sandbox/shell_lifecycle.rs)在同一把锁下封禁新写入和已排队的提交。此时保留固定 JSONL 管道的写端，避免读取方提前遇到 EOF。显式 EOF 仍按原操作执行。

An invalid approval denies that operation. A stop fences new and queued writes under the same lock. Core retains the fixed JSONL writer until retirement so the reader cannot exit early on EOF. Explicit EOF remains a separate operation.

[Provider](../../crates/aleph-sandbox-provider/src/sandbox/platforms/common.rs) 先判定子进程已退出或已接受停止，再发送 `InputRetired`。[Core 驱动](../../src/sandbox/provider/mod.rs)释放写端并应答 `InputClosed`，驱动销毁时也释放句柄。协议 5 的确认时限为 500 ms。只有确认回收后，[注册表](../../src/builtin_tools/process_registry.rs)才发布终态。先退出保留 `Done(code)` 和正常完成通知，先停止则以 `Killed` 唤醒等待者。缺少回收证明时保留槽位。

The provider selects child exit or stop before sending `InputRetired`. The driver closes the writer and acknowledges `InputClosed`. Dropping the driver also releases the handle. Protocol 5 allows 500 ms for acknowledgement. The registry requires confirmed reaping. Exit first preserves `Done(code)` and normal completion notification. Stop first wakes waiters with `Killed`. Missing proof retains the slot.

## References

- **Spec:** `docs/superpowers/specs/2026-04-19-sandbox-workspace-design.md`
- **Spec (Cycle 1):** `docs/superpowers/specs/2026-05-20-sandbox-hardening-cycle1-design.md`
- **Plan:** `docs/superpowers/plans/2026-04-19-managed-agents-phase-3-sandbox.md`
- **Glossary:** [GLOSSARY.md](./GLOSSARY.md) — `Sandbox`, `WorkspaceSandbox`,
  `OsSandboxDriver`, `SandboxCapabilities`
