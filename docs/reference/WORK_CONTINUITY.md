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

真实交互需要 Python 的 `websockets` 15 或 16、`playwright` 和 Chromium，以及仓库锁定的 NSH、Node 和 OpenSSL。可用 `CONTINUITY_CHROME` 指定浏览器可执行文件，用 `CONTINUITY_PANEL_WEB` 指定本次打包的 Web Panel 目录。默认自动打包。先在工作树内构建 Gateway 和子代理执行组件。`--live` 在 file 走浏览器，在 SQLite 走桌面 IPC，两者均重启真实 Gateway，配对两个主体并重查可见性。Web 另通过本机 TCP 转发在两台隔离 Gateway 之间切换，保留同一页面并重新配对。第二个主体连接后交付原连接上延迟的真实历史响应，检查旧确认失效。无提供商时，列表和历史仍须显示旧进程子任务已中断及其模型。

```sh
cargo build --locked -p alephcore --bin aleph-server -p aleph-subagents-provider --bin aleph-subagents-provider
python3 qa/work_continuity/acceptance.py --self-test
python3 qa/work_continuity/probe.py --matrix --rounds 5 --seed 20261222
python3 qa/work_continuity/acceptance.py --live
python3 qa/work_continuity/bench.py --compare
python3 qa/work_continuity/acceptance.py --release --report "$REPORT"
```

[报告校验](../../qa/work_continuity/acceptance.py)默认核对 macOS、Linux、Windows，`--platform` 可重复指定。每个目标都需要两类机器、两种后端、八类故障点的外部观察，保存机器配置、种子、确认与读回集合、效果与回执、越权次数和脱敏日志。人工复核报告来源和原始记录。CI 手动核验通过 `recovery_report_run` 读取指定运行的 `recovery-release/report.json`。机器操作系统须与目标平台匹配，机器提交同步设置和性能样本均须为 `FULL`。仅有自测数据、空样本或不同持久等级均不能支持发布。性能比较分列原始样本、波动、同步和写入量，冷缓存无法控制时仅记录热读。每组另建一个已授权会话，测量最后一次提交确认至副本完整读回的延迟与剩余提交数、主库索引受损后的修复、主库内容损坏后的独立搜救。这些测量与全库热读分别列出。
