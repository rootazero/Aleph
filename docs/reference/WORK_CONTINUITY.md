# 中断后找回工作

在原工作区输入 `/resume`，选中会话并展开恢复依据。桌面、Web 与 TUI 共用会话列表和历史。浏览不会派发任务。切换远端、工作区或用户后重新选择，原页面上的确认随之失效。远端历史由持有数据的 Core 判定可见性。

| 看到的状态 | 可以做什么 |
| --- | --- |
| 已确认输入或结果 | 在历史中核对。草稿、流式预览和排队中的消息没有相同的提交保证。 |
| 有未覆盖记录 | 按来源查看副本覆盖点、积压和最早未覆盖时间。主库已确认的尾部可能还没进入副本。 |
| 可继续 | 检查父运行和每个子任务最后确认的提供商、模型、工作模式、思考设置、依赖与进度。显式继续后看回执，`effect_confirmed` 表示仅核实了外部效果。 |
| 缺少模型、签名、授权或工作区证据 | 保留历史，恢复原条件后重新读取。当前默认模型和待绑定意图都不能证明上次实际调用。 |
| 子任务中断 | 由原调度器核实领取资格。`interrupted_by_restart` 表示先前进程已终止。普通后台子代理没有自动重派权，查看已确认进度后再决定是否重新委派。 |
| 可搜救 | 先只读核实来源、冲突和缺口。确认后可创建独立会话，原证据不会自动执行。 |

[会话视图](../../src/gateway/resume_coordinator/view.rs)从 `sessions.list` 的 `recovery` 和 `chat.history` 的 `session.recovery` 返回。客户端只显示 `actions` 允许的操作。`agent.resume` 提交 `session_key`、`incarnation`、`revision`，遇到 `recovery_state_changed` 时重新读取。`agent.rescue` 只读，`agent.rescue.create` 另需核实摘要和确认。停止沿用原停止入口。

`revision` 是完整的位置对象。`visibility` 为可见性代，`session`、`task`、`child`、`queue`、`process` 分别记录各来源的提交位置，`members` 按任务记录 `task_id`、`head`、`visibility`。位置用十进制字符串传输，来源不可读时标记 `unavailable`。客户端原样回传整个对象，不换算为数字，也不把游标相加。旧数字版本、缺字段或过期版本无法确认继续，历史仍可浏览。回退或压缩后需要重新核对。

`aleph-server resume <session-key>` 先通过带管理员凭据的 `POST /v1/admin/resume/inspect` 读取当前确认信息，再将结果提交给 `POST /v1/admin/resume`。两个请求都由管理员认证保护，执行时 Core 在会话占用期间重新校验。仅提交会话键的旧请求会被拒绝，状态变化后需重新发起命令。

队列在重命名前同步临时文件。Unix 还要求同步日志目录及其父目录，失败时拒绝确认。Windows 没有等效的目录同步保证，进程重启测试不能证明整机断电安全。

## 配置

[配置定义](../../src/config/types/resume.rs)默认如下。省略的类型按 B 处理。

```toml
[resume]
enabled = true
replica_enabled = true
max_age_secs = 86400
max_attempts = 3
max_concurrent = 2

[resume.by_kind]
chat = "B"
child = "B"
task = "B"
team = "B"
swarm = "B"
workflow = "B"
wakeup = "B"
tool = "B"
```

A 等待人工继续，B 只接续可证明安全的工作，C 还可核对可信回执。父子策略取较严格者。[恢复判定](../../src/session/continuity/policy.rs)保留暂停、预算、审批、租约和取消。自动恢复达到时间或尝试上限即停。关闭 `enabled` 仍允许读取、修复与显式继续。`replica_enabled` 控制副本发布。关闭 Memory、模型或外网不影响已获授权的本地读取。

## 运行证据与副本容量

如果用户输入已保存，运行还没开始，Core 会核对同一轮输入提交前记录的模型、提供商、执行设置和目录。策略 A 或关闭自动接续时也可以手动继续。旧记录缺少这些证据时会提示 `seed_confirmation_required`，需要先核实设置并重新提交。`model_unavailable` 表示原模型无法使用，恢复时不会替换为当前默认模型。运行开始后，模型以该次运行最后一次确认的实际调用为准。

成员任务按已核实的父会话、任务和派发 ID 关联。无法核实的旧任务会缺少运行绑定。成员重派的权限受原权限上限和当前政策共同限制。回退或压缩之后，新来源只在新的可见性版本内计数，旧来源的内容不会随新记录重新发布。

当前单个副本代的文件总量上限为 128 MiB，单段最多 64 MiB，清单最多 16 MiB。达到上限后，恢复详情在对应来源显示 `replica_limit_exceeded`。其他发布错误显示 `replica_publication_failed`。此前成功发布的清单仍可读取，滞后的部分只在主库中确认。该来源再次发布成功后清除错误标记。历史段的校验开销仍随历史增长。

<a id="clear-replica"></a>
## 清空会话与副本保护

Unix 上首次注册本地副本与清空可能使用不同的 SQLite 连接。注册、退役前检查和准备恢复均通过 `revocation::has_recovery_bindings` 查询当前事务可见的 `main.sqlite_schema`。主库的 `session_recovery_bindings` 表名按 SQLite 的 NOCASE 规则匹配。临时库和附加库的同名对象不能证明主表存在。主库只有同名非表对象或查询失败时，调用方返回错误。

退役前仍需核对授权目录、绑定、可见性和待完成的撤销。授权仍在却缺少对应的绑定时，清空应当报错。退役事务提交后的清理失败要单独核实持久化状态。参见[回执语义](GATEWAY.md#chat-clear)和[双连接回归与实测](../superpowers/runs/2026-12-28-nsh-liquid-glass-phase-7-clear.md)。

## 离线检查

Unix 上使用原设备受保护副本目录的绝对路径。命令向标准输出写 JSON，无需启动 Gateway。`--id` 精确匹配完整键，`--workspace` 和 `--keyword` 限定检索范围。示例中的变量由操作员设置。

```sh
aleph-server recovery list --root "$REPLICA_ROOT"
aleph-server recovery inspect --root "$REPLICA_ROOT" --id "$SESSION_KEY"
aleph-server recovery export --root "$REPLICA_ROOT" --workspace "$WORKSPACE" --keyword "$KEYWORD"
```

[离线读取](../../src/bin/aleph-server/commands/recovery.rs)只提供可核实的脱敏证据。导出仍可能含工作内容，须获授权后再分享。清单遗失时的候选记录不能用于直接切库。可读、历史完整、允许切库、可继续执行分别判断。删除或重置后旧代失效，独立分叉按自身归属核验。假定原设备目录未整体回滚，导入数据须重新核验。

## 发布证据

[核验清单](../superpowers/plans/2026-12-22-work-continuity-recovery.md#t17-发布核验)和[设计](../superpowers/specs/2026-12-22-work-continuity-recovery-design.md)分别记录操作步骤和保证边界。只在隔离测试目录执行。进程强杀、虚拟机关机、专用设备物理断电分开报告。缺少后两类外部证据时阻止对应平台的断电保证发布，禁止在开发机上执行断电试验。

### 本机复验

在仓库根目录隔离 `HOME`、`ALEPH_HOME`、`TMPDIR`、端口与服务。以下两项仅用 Python 标准库，合成数据只验证校验器。

```sh
python3 qa/work_continuity/acceptance.py --self-test
python3 -m unittest discover -s qa/work_continuity -p test_acceptance.py -v
```

进程矩阵与性能脚本会调用 Cargo。真实交互需要 Python 的 `websockets` 15 或 16、`playwright`、Chromium、NSH、Node 和 OpenSSL。可用 `CONTINUITY_CHROME` 指定浏览器，用 `CONTINUITY_PANEL_WEB` 指定本次打包的 Web Panel 目录，默认自动打包。记录被测提交、构建来源和随机种子。

```sh
cargo build --locked -p alephcore --bin aleph-server -p aleph-subagents-provider --bin aleph-subagents-provider
python3 qa/work_continuity/probe.py --matrix --rounds 5 --seed 20261222
python3 qa/work_continuity/acceptance.py --live
python3 qa/work_continuity/bench.py --compare
```

- [进程矩阵](../../qa/work_continuity/probe.py)核对故障点和重启读回。[真实交互](../../qa/work_continuity/live.py)覆盖 file 浏览器、SQLite 桌面 IPC、Gateway 重启、无提供商历史与子任务模型。Web 在同一页面切换两台隔离 Gateway，重新配对后交付旧历史响应，检查旧确认失效。`--live` 还要通过 Panel 和 Web 测试，超时或跳过须单列。
- [性能比较](../../qa/work_continuity/bench.py)从 `target/work-continuity/baseline-*/warm.json` 读取指定基线提交的样本。分列原始分布、波动、同步、写入量、全库热读、授权会话副本延迟与积压、索引修复和独立搜救。无法控制冷缓存只报告热读。没有足量同条件、同持久等级的对照或收益未超过波动时，不报告提速倍数。

### 整机外部证据

在独立于故障机的持久盘上预建报告包目录 `$PACKAGE` 和日志父目录。每个组合由单一写入者使用包内新的相对路径 `$REL`，不得越出报告包。外部观察者每收到一条真实脱敏记录，就把该 JSON 对象赋给 `$JSON` 并执行一次下列命令。[记录器](../../qa/work_continuity/observer.py)逐行写入、刷新并 `fsync`，事件采集和故障触发由外部系统负责。

```sh
python3 qa/work_continuity/observer.py --root "$PACKAGE" --log "$REL" --event "$JSON"
```

每份日志采用 JSONL，每行一个对象并以换行符结尾，只含 `event` 和下表所列的同级字段。每组以 `start` 开始，以 `restart_readback` 结束。

| `event` | 字段与时序 |
| --- | --- |
| `start` | `commit` 为被测完整提交，`observer` 为 `external`，另有 `platform`、`kind`、`backend`、`point`、整数 `seed` 和 `machine` 对象。`machine` 含 `os`、`filesystem`、`device`、`cache`、`sync`，系统须匹配平台，提交同步为 `FULL`。 |
| `ack`、`effect`、`receipt` | 每条只带一个非空字符串 `id`，分别记录确认、服务端效果和回执。同类 ID 不重复，回执须已有对应效果。 |
| `fault` | 控制器确认实际触发时记录一次，`kind` 和 `point` 必须与 `start` 相同。故障后到读回前只可补记故障前已生效动作的 `receipt`，不得新增 `ack` 或 `effect`。 |
| `restart_readback` | `visible` 为重启可见 ID 数组，`refusals` 为拒绝原因数组（可空），数组元素均为非空字符串。`unauthorized_reads` 为整数且须为零。 |

在被测提交的检出中逐份回放，把每次输出的完整对象（含相对路径 `log`）放入 `$PACKAGE/report.json` 顶层 `observations` 数组。`acknowledged`、`visible`、`effects`、`receipts` 各自非空且无重复，确认项须全部可见，效果与回执的 ID 集合须相等。顶层还需同一 `commit` 和 `performance` 对象，后者的 `before`、`after` 各含 `durability` 值 `FULL` 和至少五个有限正数的 `samples` 数组。

```sh
SHA=$(git rev-parse HEAD)
python3 qa/work_continuity/observer.py --root "$PACKAGE" --log "$REL" --commit "$SHA"
```

组包完成后执行[发布校验](../../qa/work_continuity/acceptance.py)，它将报告和每份日志的提交与检出 HEAD 比对，并回放核对每一行观察结果。

```sh
python3 qa/work_continuity/acceptance.py --release --report "$PACKAGE/report.json"
```

默认覆盖 `macOS`、`Linux`、`Windows`。可重复传 `--platform` 限定目标，例如仅含 Linux 的包加 `--platform Linux`。每个平台的 `kind`、`backend`、`point` 各取下列值，每个组合须恰好出现一次。

- `kind` 取 `vm_power_off` 或 `physical_power_loss`。
- `backend` 取 `sqlite` 或 `file`。
- `point` 取 `input`、`tool`、`projection`、`publication`、`deletion`、`migration`、`switch` 或 `recovery`。

[Core CI](../../.github/workflows/aleph-core-ci.yml) 在 Linux 构建前运行校验器单测，常规检查含自测与进程矩阵，定时运行 `--live`、随机多轮矩阵和 `--compare`。手动触发时填写 `recovery_report_run`，`recovery-release` 作业检出 `github.sha`，下载指定运行的同名工件。工件根目录须有 `report.json` 和按相对路径存放的日志，按默认全平台校验。**人工验源**仍须核对报告来源、观察者独立性、原始记录、故障控制器记录和性能采样条件。自动回放只能验证一致性，无法证明真实断电。
