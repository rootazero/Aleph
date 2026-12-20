# 多智能体协作运行记录

2026 年 12 月 20 日在 `codex/workflow-execution` 完成[三项合并复验](#三项合并复验)。本页按执行顺序保留历史故障和各阶段数据。真实模型的三轮[选角复验](#真实模型选角复验)在选角修复后执行，合并时核查原始请求和结果，未再次调用真实模型。

## 检出和复现

历史产品版本 `e6b62001169b7fe2a5ba6ea5c3980d0fdfc788ff`，旧版 `687f4b1e7252d2ecea41eda8be829008b2a67c8b`。受控测试与性能对照使用的两份独立调试构建的服务文件摘要分别为 `3e0c5cd1039150a1773da20309198bb46774856c0dddce7b8c3b288a5147ef6e` 和 `e71fc33eee2fa6e7f85ee49e7f6373e79e4edc4cb4ce3b61609b1af510aa6eb1`。环境为苹果芯片、macOS 27.2.1、Rust 1.99.1、Python 3.14.2、websockets 16.0、Node 26.13.1。使用本机回环地址、独立用户目录、合成任务和真实服务进程。浏览器依赖与面板构建沿用[验收命令](../plans/2026-12-16-workflow-execution.md#验收命令)。面板使用 NSH 0.8.0，系统另装的 0.10.0 无法加载本检出的 0.8.0 依赖。

在两个检出分别执行以下构建，旧版只需第一条构建命令。不要共用目标目录。

```bash
export CARGO_TARGET_DIR="$PWD/target" RUST_MIN_STACK=16777216 RUST_TEST_THREADS=4
cargo build --locked --bin aleph-server
cargo build --locked -p aleph-subagents-provider
just panel-tsx-web
```

以下命令在本次检出执行。各次测试使用新目录，失败项单独运行。`BASELINE` 启用副本回滚演练。[受控脚本](../../../qa/team_coordination/collaboration.py)将同一轮的执行、审核、投递、进程与断言写入各自目录的 `result.json`。旧版预期在能力发现处失败。只在已授权本地模型服务提供兼容 `/v1/messages` 的回环入口时设置 `ALEPH_QA_LIVE_PORT` 和 `ALEPH_QA_LIVE_MODEL`。真实选角入口只转发合成任务与子代理工具定义，执行反馈由夹具提供。

```bash
export BASELINE="$(cd ../workflow-baseline-687f4b1e72 && pwd)/target/debug/aleph-server"
server=target/debug/aleph-server
out=$(mktemp -d)
python3 qa/team_coordination/collaboration.py --server "$BASELINE" --out "$out/old" --mode controlled
python3 qa/team_coordination/run.py "$BASELINE" "$out/comparison" --candidate "$server" --runs 5 --rounds 8
python3 qa/team_coordination/collaboration.py --server "$server" --out "$out/controlled" --mode controlled
python3 qa/team_coordination/collaboration.py --server "$server" --out "$out/live" --mode live
python3 qa/team_coordination/lifecycle.py "$server"
python3 qa/subagents/provider_lifecycle.py --server "$server" --companion target/debug/aleph-subagents-provider --artifact-dir "$out/provider"
SKIP_BUILD=1 bash qa/teamchat_rooms/run.sh
just panel-tsx-test
for width in 1100 390; do
  python3 qa/nsh_s2_shell/team_conversation.py "$server" 'interfaces/panel/out-web/Aleph Panel' "$out/web-$width" --width "$width"
done
cargo test --locked -p alephcore --lib -- --test-threads=4
python3 -m unittest discover -s qa/team_coordination -p test_collaboration.py
cargo test --locked -p aleph-cli capability_settings
python3 scripts/capability_wiring_audit.py
git diff --check 687f4b1e72
```

## 共享项目群聊的历史故障与复验

`7e341c02d1` 上，[群聊驱动](../../../qa/teamchat_rooms/drive_rooms.mjs)在普通发言、委派和项目重命名后，由 Bob 发送 `/swarm research`，三次均在前 46 项通过后返回 `-32602`。请求属于共享项目，主会话却保留 Alice 的个人作用域，导致 Bob 的提交被拒。

`e6b6200116` 的[普通广播](../../../src/teams/broadcast/mod.rs)、[群聊入口](../../../src/gateway/handlers/teams/canvas.rs)和[命令启动](../../../src/workflow/launch.rs)使用[同一套项目会话选择规则](../../../src/teams/room_session.rs)。同项目行可复用。已有个人会话时另选项目键，保留真实团队编号与原私有历史。读取失败、未知作用域和其他项目冲突仍拒绝。原脚本 52 项通过，Bob 重试同一请求只得到一次运行，没有普通聊天扇出，Alice 无法读取 Bob 的个人回执。另用任务 16f 的临时夹具预置旧个人元数据，55 项通过。该补充夹具未提交，私有历史保护另有库内测试。

## 初验与修复后的差异

- `96150a4767` 默认文件会话在首次动态派发前停于预算检查，SQLite 通过。[文件存储](../../../src/gateway/session_store/file_backend/mod.rs)现在读取累计用量并保存协调计费，冲突样本在两个后端均完成三轮决策、两次派发。
- 初验新群聊首条工作流命令已执行，启动、摘要和后测澄清问题未发布。现在[启动逻辑](../../../src/workflow/launch.rs)先绑定消息来源，团队授权与投递归属分开。私聊和群聊的[澄清回答](../../../src/gateway/handlers/coordination/answer.rs)均能恢复流程，重发同一请求得到原回执。
- 初验副本中旧版把待处理个人步骤改成失败。现在[个人步骤标记](../../../src/tasks/coordination/store/runs_graph.rs)为 `personal_dispatcher`。停止入口后核实 12 项已完成，服务正常退出，副本无未结束尝试和持锁任务。只在副本把 `personal:explore` 恢复成待处理，保留一次历史尝试。旧版读出四条团队任务，再新建团队任务唤醒调度器。四秒后八条个人记录未变，目标仍待处理，无领取、无结果、一次尝试，模型调用为零。切回候选版后该步骤完成，尝试总数为二。未操作真实用户库。

## 十二类验收

| 场景 | 证据与限制 |
|---|---|
| 独立能力 | 六项原生来源都能发现，逐项关闭、恢复共 12 个 `applied`。关闭后重启和数据库描述符由生命周期夹具核对，日志累计启动两次、停止两次。`collaboration_sources_follow_registration` 在库内逐来源替换，检查租约、订阅和旧调用。实际子进程从 30093 切至 30097，另测崩溃与关闭。`swarm_real_runtime_personal_and_team_without_workflow` 和 `swarm_real_runtime_workflow_runs_with_swarm_stopped` 验证单独关闭另一项后的运行。其余来源未模拟成外部程序。 |
| 固定和动态编排 | 固定模板按预定三路执行并汇总。早期服务夹具仅按步骤数提案。当前默认文件和 SQLite 各用同一目标跑两次，协调器读取 `researcher` 已完成步骤的 `result`。收到 `4,6` 时追加 `verify`，验证后摘要为 `QA_CONFLICT_REVIEWED`。收到 `4,4` 时直接汇总为 `QA_AGREEMENT`。两个后端合计十轮提案。库内另有 `swarm_adapts_once_to_conflicting_evidence`。`swarm_last_credit_is_atomic`、`nested_runs_stay_in_scope_charge_ancestors_and_reject_recursion`、`panel_reviews_approved_personal_swarm_child_workflow` 通过。冲突样本剩余轮数和派发数分别为 5 和 6，一致样本分别为 6 和 7。 |
| 预算和跨团队隔离 | `budget_pause_survives_restart`、`swarm_real_runtime_feedback_supersedes_in_flight_model`、`swarm_real_runtime_no_notice_to_reassigned_session` 通过。双用户各自连接，第二人通过合成配对票据验证身份，个人运行和团队目录、团队运行泄露记录共 0。未在真实模型下走完预算追加。 |
| 私聊、预览和命令 | 直接命令返回真实运行。`private_swarm_reconnect_confirm_and_budget_receipt`、`personal_preview_rejects_role_replacement_and_cancelled_parent` 通过。重连以同一请求编号重发群聊命令只建一张图。未以真实模型触发预览。 |
| 角色发现和选择 | 受控模型逐个调用 `subagent`，`default`、`coder`、`explore`、`researcher`、`plan`、`verify`、`loop-auditor` 的 `agent_type` 均与子会话身份相同，工具状态非空且全部成功。两种模式均分别记录选角和执行是否成功。[回归测试](../../../qa/team_coordination/test_collaboration.py)覆盖选角正确但工具失败、无状态和混合状态。混合批次和项目覆盖由 `role_boundaries_survive_batch`、`role_catalog_matches_dispatch_in_project_errors_and_schema` 验证。早期受控演练没有接入真实模型，后续独立选角结果见文末。 |
| 三路并行与汇总 | 真实伴随进程并发执行 `explore`、`plan`、`verify`。响应屏障处三项均为 `in_progress`，汇总为 `pending`。释放后按声明顺序连接三段结果，团队目录仍为空。私聊 `bc2788d7-90f9-49f6-b9aa-d914af28a861` 重启后有启动和摘要各一条。 |
| 无代理步骤 | 个人、群聊、指定团队的 `Collect` 均在真实入口完成。`collect_edges_are_real_dependencies_cycle`、`collect_preserves_source_order_repetitions_and_empty_text` 通过。另从个人及新团队入口启动 `Clarify` 后接 `Collect`，两边均显示前者暂停、后者等待。两个入口都收到问题，回答后完成汇总，重启后核对投递和普通消息重放。失败来源和归约规则由库测试验证。 |
| 成员绑定与兼容 | 未指定绑定的旧文件按成员处理。指定团队的 `main` 与汇总完成。`launch_round1_confirmed_loop_survives_pause_and_restart`、`legacy_materialization_keeps_one_settlement_path` 通过。旧版两个运行查询均返回 `-32601`。旧库正向读取成功，反向演练见上。未在真实服务中遍历全部模板往返、`/loop` 跟踪和外部执行器组合。 |
| 群聊窗口 | 1100 和 390 两个宽度均通过选择提及、发送、实时事件、持久化重读、焦点恢复、取消动态运行、审核、断线、撤权和拒绝后清理。浏览器夹具模拟身份并注入待审核产出，未完成真实端到端投递。真实双用户由另一个服务样本覆盖。任务 16c 的独立双宽度演练覆盖私聊与群聊的回答重试，首次响应丢失由夹具模拟，未覆盖页面重载后的草稿恢复。 |
| 回复与同时运行 | 两次同名 `room` 分别来自群聊和指定团队私聊，运行编号不同。通过实际审核入口拒绝过期尝试，再批准个人 `approval:draft`。补充网关样本在同一团队阻塞普通回复，发送两次 `/workflow run pair`，按聊天编号取消回复，待两份草稿进入审核后按运行编号取消第一份、按任务编号批准第二份，终态为 `cancelled` 和 `completed`。未以浏览器同时操作该组合，窗口交互另测。 |
| 恢复与权限 | `restart_does_not_replay_unknown_effects_at_claim_and_result_boundaries`、`task10_round2_settles_once_after_delayed_member_stamp`、`run_summary_replays_after_publish_loss` 通过。真实重启使用停服副本。未逐阶段强杀服务，未接外部 ACP，断线重发不等价于外部执行中断。 |
| 既有功能 | 本轮群聊 52 项通过。沿用界面和命令行未改动时的全量记录，命令行设置 2 项通过，Panel 全量 816 项通过，耗时 13 分 55 秒，`nsh check` 通过，Node 57 项通过。角色圆桌返回一条受控回复。旧版和候选版未配置模型时均有六个圆桌方法不可用。 |

## 测量

初验在旧检出用旧脚本跑完五组常规路径，最后无圆桌模型检查报 `-32602 !== -32603`。本次用同一份[比较脚本](../../../qa/team_coordination/run.py)交替运行两版，各五组，每组八轮，每项每版 40 个样本。表中中位数为各组中位数的中位数，第 95 百分位使用全部样本，耗时单位为毫秒。看板含 128 行。变化按未舍入数值计算。下表采用核心全量结束后单独复跑的对照。首轮与核心编译并行，任务控制、看板和群聊的中位数分别增加 123.7%、41.4% 和 2.4%，任务控制第 95 百分位从 3.83 增至 31.38 毫秒。两轮均观察到耗时增加，无法据此确定原因。

| 路径 | 旧版中位数 | 候选中位数 | 中位数变化 | 旧版第 95 百分位 | 候选第 95 百分位 |
|---|---:|---:|---:|---:|---:|
| 任务控制 | 2.82 | 5.12 | +81.7% | 3.68 | 8.55 |
| 看板读取 | 4.66 | 6.58 | +41.3% | 5.49 | 8.60 |
| 群聊回复 | 47.96 | 51.98 | +8.4% | 56.37 | 72.00 |

初验三项旧版中位数依次为 2.64、4.32、41.47，候选版为 4.94、6.06、46.26。上一轮三个中位数增幅为 81.5%、32.2%、0.7%。本轮单独复跑时两版总请求数分别为 1,007 和 1,031，各有 111 次模型响应、50 条成员回复、零个比较脚本错误。候选版重开旧库读到 128 行、10 条成员回复及三条圆桌回复。

初验受控样本为 17.32 秒、53 次本地模型请求，追加同名运行和澄清后为 23.62 秒、59 次。上一轮增加回答重放、共享项目等检查，共 23.05 秒、82 次请求。本轮加入反馈对照，共 33.47 秒、88 次请求，含辅助请求，不能直接比较吞吐。首个停服副本重启后，逐项核对六次运行的 13 条通知，均已发布。按运行编号与版本对照团队历史及全部个人会话记录，每条恰好投递一次，重复与缺失均为 0。该统计只含此副本。按[运行活动面板](../../../interfaces/panel/modules/chat/RunActivity.tsx)的私聊读取顺序，在一个连接上先列团队，再逐目标并发读取四个接口，含个人目标。每种规模五次，一个团队每次九次调用，中位 5.46 毫秒，四个团队每次二十一次调用，中位 11.12 毫秒。未计入渲染、跨网络延迟和多窗口竞争。

## 回归结论

初验核心全量为 22,393 项通过、4 项失败、45 项忽略。上一轮 `7e341c02d1` 的全量日志为 22,413 项通过、0 项失败、45 项忽略，耗时 819.97 秒。本轮按四线程重跑，22,413 项通过、0 项失败、45 项忽略，测试耗时 908.63 秒，含构建共 21 分 17 秒。原四项均有成功记录。

- `tools_without_an_unconditional_schema_are_pinned` 已用[生产构造器](../../../src/executor/builtin_registry/definitions.rs)固定动态工具参数契约。
- `every_production_caller_of_ambient_actor_is_classified` 已使用[实际调用身份](../../../src/gateway/handlers/coordination.rs)核对发言和回答。
- `every_coord_task_tool_answers_the_ownership_question` 在[归属清单](../../../src/teams/scoped.rs)中记录了动态协作的验证路径。
- `personal_diamond_uses_real_children` 的[并发夹具](../../../src/tasks/coordination/personal.rs)使用独立私聊键，避免与其他测试争用同一会话的子执行许可。

本轮库测试编译有 38 条告警，服务链接器报告 `__eh_frame section too large`。沿用的 Panel 日志中有 Node `MODULE_TYPELESS_PACKAGE_JSON` 告警。1100 宽度首次等待会话按钮启用时超过 5 秒，原样重跑通过。核心全量结束后两个宽度再串行执行均通过。

能力接线审计退出 0，仍列出 `mount_with_runtime_and_events` 和 `apply_terminal_config` 两项既有无生产消费者。原生命周期脚本依赖 `TeamDispatcher` 日志，现按 `TaskScheduler` 名称核对。图谱查询的 `TeamDispatcher` 指向[测试探针](../../../qa/team_coordination/workflow_probe.rs)，生产路径是[兼容别名](../../../src/teams/dispatcher/mod.rs)与[共用调度器](../../../src/tasks/coordination/scheduler.rs)。旧文档只介绍团队模板，当前还支持角色模板的个人执行。编排图由任务库保存，和改进环的监督图分开。

## 终审修复复验（2026-12-20）

本节记录 `300cf437f561cc9598a0c28c0a4edc9cf9667533` 之后的修复。产品检出为 `278e30b67f89f5b9723fbf8a7d71e010f18375e3`，最终服务 SHA-256 为 `b47f39dc5b11a38db5cd2b5ca856d373be0ac1d81b9686b90c1f43a0e1b383b3`。基线沿用 `687f4b1e72` 及上文摘要。复验使用本工作树 `target`、四个测试线程和 16 MiB 栈。上文旧轮次的数据保留作历史对照。

- **停用和恢复**　[运行时测试](../../../src/tasks/coordination/runtime_stop_tests.rs)在修复前复现两次失败。Teams 重开后无步骤的 Swarm 能自行取得第二轮，10,001 条已完成任务后的新步骤仍为待执行。修复后，重新开库保持暂停和已用轮次，非发起人不能恢复，重复恢复不重复计费。工作流经实际状态和控制处理器恢复已归属的步骤，保留依赖、已有单独暂停、澄清和未核实派发。另用[组合测试](../../../src/swarm/tests.rs)验证在途子任务不会被父运行恢复。首次全量有 22,417 项通过、1 项失败、45 项忽略，暴露普通任务缺少停用提示。修复后原断言及相关 7 项均通过。
- **回执和界面**　[真实群聊](../../../qa/teamchat_rooms/drive_rooms.mjs)通过 61 项。同一用户的三个连接均使用 JSON-RPC 编号 1，相同和不同命令各自启动，同连接重发读回原回执。显式 `request_id` 仍供重连复用。Panel 在最终普通任务提示修复前已通过 817 项、类型检查、57 项宿主测试及 Web 打包，后续未改界面。最终服务在 1100 和 390 宽度分别通过浏览器检查。浏览器使用模拟身份和注入的审核数据，真实连接由群聊脚本独立验证。澄清与运行暂停并存时的按钮操作由 [Panel 测试](../../../interfaces/panel/App.test.tsx)覆盖。
- **服务和降级**　两项生命周期脚本通过。冷启动未打开任务库，两个调度器均已停止。受控演练耗时 26.09 秒，含辅助调用共 89 次，七个指定角色匹配并完成，13 个通知版本各投递一次，越权记录为零。降级副本中 8 条个人任务记录不变，旧服务派发零次，恢复新服务后尝试次数从 1 变为 2。单独用旧服务运行新版受控脚本时，运行列表方法按预期返回 `-32601`。未接入真实模型，七个角色的自主选择质量仍未验收。
- **范围**　单次状态、控制与确认查询缩小到匹配记录，状态和控制保留上级授权检查。受控样本单团队刷新仍需 9 次请求，中位数 5.44 毫秒，四团队 21 次，中位数 13.08 毫秒。多团队列表合并与未发布通知的有界重试仍待处理。普通后台任务保留活动记录，只有受监督的成功派发额外保存可用于恢复的输出。既有旧行没有回写。未扩大到 Windows、非回环公网或外部执行器实测。

最终 Core 四线程全量为 22,418 项通过、0 失败、45 忽略，测试耗时 903.84 秒。命令行设置 2 项、受控夹具反例 3 组均通过。接线审计没有新增断线，仍报告上文两项既有无生产消费者。库测试有 38 条告警，服务链接仍有 `__eh_frame section too large` 告警。

**最终对照**　旧版与最终服务交替运行 5 次，每次 8 轮，每条路径每侧 40 个样本。表内单位为毫秒，中位数为各次中位数的中位数，变化按未舍入数据计算。旧数据库重开后保留三条圆桌回复。三项中位数均增加，任务控制约为旧版两倍。此对照包含整条分支的变化，不能据此分摊到某一修复，也不能推断真实模型延迟。

| 路径 | 旧版中位数 | 最终中位数 | 变化 | 旧版第 95 百分位 | 最终第 95 百分位 |
|---|---:|---:|---:|---:|---:|
| 任务控制 | 2.44 | 4.87 | +100.0% | 2.60 | 6.84 |
| 看板读取 | 4.13 | 5.66 | +37.2% | 4.37 | 6.30 |
| 群聊回复 | 40.86 | 41.71 | +2.1% | 43.75 | 45.97 |

## C1　批准后、子运行创建前停用（2026-12-20）

[专项测试](../../../src/swarm/tests.rs)先批准 Swarm 提出的 Workflow，选出子调用并准备启动，再通过[运行时](../../../src/tasks/coordination/runtime_stop_tests.rs)停用并重新启用能力。原版四项回归全部失败，已选中的调用在停用后仍能提交。修复后团队运行分别切换 Tasks、Swarm、Workflow、Teams，个人运行分别切换前三项，均在重开库后保持暂停。非发起人恢复被拒绝。发起人恢复后，调度器取回相同的提案，重试只创建一个子运行。个人运行不受 Teams 停用影响。嵌套等待、延迟失败、暂停期间授权失效和最后一轮批准也通过验证。

使用 16 MiB 线程栈执行 `cargo test --locked -p alephcore --lib -- admin_stop_approved admin_stop_nested runtime_stop_tests nested_runs_stay_in_scope task14_round1 --test-threads=4`，26 项通过。随后四线程 Core 全量 22,422 项通过，0 失败，45 项忽略，耗时 916.24 秒。

重新构建服务和子代理组件后，受控协作耗时 33.23 秒，含辅助调用共 88 次，13 个通知版本各投递一次，越权记录为零。两个生命周期脚本均通过。专项窗口由 Rust 测试在实际存储和调度调用之间确定性插入停用操作，服务演练没有在进程外捕获该竞态，未验证真实模型自主选角。

## 真实模型选角复验

2026 年 12 月 20 日，`codex/gpt-6.3-astra` 在 `0a3e7ee91f` 首测显式命中 4/7，整轮 38.08 秒。`default`、`researcher`、`verify` 均省略 `agent_type`，实际创建 `default`。七题工具状态均成功。默认角色即使碰巧正确，省略参数也计为未命中。

更新生产工具说明和可选角色契约后，用同一回环服务及原合成题连续启动三轮，每题独立网关和临时身份。三轮各 7/7，整轮分别为 38.78、39.15、38.77 秒。每题均只有一次选角请求，模型 `agent_type` 和实际创建角色均为首列，工具状态均为两条 `succeeded`。下表为模型 HTTP 往返秒数，21 次中位数 3.61 秒。整轮还包括网关启停和派发，复验期间并行编译 Core，耗时不用于推断性能变化。

| 角色 | 第一轮 | 第二轮 | 第三轮 |
| --- | ---: | ---: | ---: |
| default | 3.47 | 2.82 | 2.78 |
| coder | 3.48 | 3.92 | 4.02 |
| explore | 3.89 | 3.61 | 3.25 |
| researcher | 3.73 | 3.57 | 3.42 |
| plan | 4.37 | 4.40 | 4.36 |
| verify | 3.35 | 3.45 | 4.16 |
| loop-auditor | 3.79 | 3.77 | 3.42 |

真实模型只收到合成委派请求和生产 `subagent` 工具定义。真实服务执行派发并创建子会话，子执行回复由夹具控制。每轮 `result.json` 留存 `model_inputs`、`request_seconds`、`actual`、`status`，`tool-0.json` 至 `tool-6.json` 留存所发工具定义。未测真实子执行质量、其他模型或未见任务，重复同一组样本无法保证未来命中率。

## 多团队刷新复验（2026-12-20）

[对照脚本](../../../qa/team_coordination/activity.py)用基线 `e1a3d90649` 在同一团队上创建两个不同私聊的运行，再为每个规模复制相同数据给两个服务。[客户端夹具](../../../qa/team_coordination/activity.mjs)通过真实 WebSocket 调用 [Panel 读取函数](../../../interfaces/panel/modules/chat/readActivity.ts)。每组 7 次，含首次读取，统计实际发出的方法和往返耗时，不计建立连接与界面绘制。旧服务走兼容路径。表中时间单位为毫秒。

| 团队数 | 旧版请求数 | 新版请求数 | 旧版中位数（最小至最大） | 新版中位数（最小至最大） |
| --- | --- | --- | --- | --- |
| 1 | 9 | 5 | 3.374（2.917–9.460） | 1.922（1.530–18.276） |
| 4 | 21 | 5 | 6.988（6.393–34.401） | 2.328（2.162–16.213） |
| 16 | 69 | 5 | 25.325（21.608–33.881） | 2.268（1.720–8.235） |

每个私聊只读到本会话的一条记录。新版汇总内容与显式指定团队的原查询一致。停用 Swarm 时 Workflow 仍可见，停用 Teams 时团队运行消失，恢复后重新可见。把团队所有者改成另一临时身份后，目录和汇总均不再展示原团队。旧版首次恢复 Teams 时曾出现事件积压导致连接关闭，复验等配置重载一秒后测量。并行编译会影响延迟，单团队新版首次读取慢于旧版。请求数量固定，目录大小与当前会话的记录数仍会影响耗时。

`python3 qa/team_coordination/activity.py --baseline "$old" --server target/debug/aleph-server --out "$out"` 使用新的证据目录，两个服务旁需有配套的 `aleph-subagents-provider`。本轮使用 Node 26.13.1 直接加载 TypeScript。`collaboration.py --mode controlled` 另一次端到端运行中三组也均为 5 次请求。Panel 运行活动测试 26 项通过。1100 和 390 像素浏览器均通过断线恢复、审批、取消、撤权和拒绝后清除重试状态检查。

## 三项合并复验

2026 年 12 月 20 日，产品提交 `11aecae12e` 包含显式选角、私聊汇总和通知退避。使用本工作树 `target`，四线程、16 MiB 线程栈。重新构建的 `aleph-server` SHA-256 为 `9b39fa0a6332ebe34cc9bfef2f7144a0020eb8dd103b544bf56bfb622d2141a7`。历史构建的结果和耗时仅用于各自阶段。

- Core 全量 22,427 项通过，0 失败，45 忽略，测试耗时 838.93 秒。Panel 全量 820 项通过，0 失败，14 分 37 秒。Web 宿主 57 项、Python 验收 3 项通过，`nsh check` 和 Web 打包成功。
- 真实服务使用隔离身份和合成数据。受控协作耗时 31.02 秒，含辅助调用共 88 次受控模型请求，七项指定角色通过，13 个通知版本各投递一次，越权记录为 0。使用 `687f4b1e72` 读取副本，原数据未变。双用户群聊经真实连接通过 61 项，耗时 20.60 秒，模型回复由夹具生成。
- 真实选角沿用上文的三轮样本，逐一对照基线题目、工具定义、模型输入、子会话和工具状态。21 次请求均显式命中，每题仅请求一次。旧服务 `e1a3d90649` 的文件摘要与这三轮记录一致。合并复验未评估真实模型执行子任务的质量，也未重跑历史双宽度浏览器专项。

### 通知积压与等待

运行 `cargo test --locked -p alephcore --lib notice_capacity -- --nocapture`。使用真实 SQLite、调度和收据逻辑，模拟渠道与调度时间。[容量测试](../../../src/tasks/coordination/store/delivery.rs)从 1,024 条启动通知开始，其中 1,000 条初始被拒绝。测试耗时 1.29 秒，38 轮处理累计 1,136.176 毫秒，2,090 次尝试，1,026 次外发，无重复、缺失或未发布项。

| 轮次 | 尝试次数 | 累计外发 | 合计处理毫秒 | 观察 |
| --- | ---: | ---: | ---: | --- |
| 1–16 | 1,024 | 24 | 166.809 | 每轮 64 条，末尾健康通知第 16 轮送达 |
| 17–18 | 0 | 24 | 0.148 | 追加同一运行的后续版本，重启前后均未提前尝试 |
| 19 | 64 | 24 | 9.447 | 模拟第 60 秒再次拒绝，下一次退避 120 秒 |
| 20–34 | 937 | 961 | 862.978 | 恢复授权，插入的新通知等待 14 个整轮后送达 |
| 35 | 0 | 961 | 0.047 | 其余队首仍在退避 |
| 36–37 | 65 | 1,026 | 96.702 | 模拟第 180 秒先发 64 条，再发同一运行的后续版本 |
| 38 | 0 | 1,026 | 0.046 | 队列清空 |

旧版首轮能触及队尾，新版限定每轮工作量，排在后面的正常通知可能要多等几轮。表中计时不含建库、重开、断言和调度等待。授权拒绝从 60 秒开始，暂时错误从 5 秒开始，同类失败间隔翻倍，上限 300 秒。实际重试还要等信号或默认 60 秒的周期唤醒。单轮逐条投递，异步尝试逐条设 30 秒超时，慢渠道会拖延后续通知。合成渠道的处理时间不能推算真实外发延迟。详见[重试与收据规则](../../reference/MULTI_AGENT_SYSTEM.md#运行通知重试)。

### 同库对照与旧服务断线

[原脚本](../../../qa/team_coordination/activity.py)对每个规模复制同一份种子库。默认并发的前三次实验均在旧端 16 团队的第二个私聊中断。旧端日志分别记录事件转发积压丢失 5、2、6 个事件，连接关闭，Node 等待未完成，以 13 退出。两端首次采样前各加一秒等待、两端各用四个 Tokio 工作线程分别复跑，仍在旧端中断。保留上述失败，不将其混入完整对照。

将两端 Tokio 工作线程均设为 1 后，原脚本 49.779 秒通过。复现命令为 `TOKIO_WORKER_THREADS=1 python3 qa/team_coordination/activity.py --baseline "$old" --server target/debug/aleph-server --out "$out"`。`old` 指向 `e1a3d90649` 服务，`out` 使用新目录。每组连续七次，含首次读取，表内为每次实际请求数及中位毫秒数（最小至最大）。耗时只代表该并发配置。

| 团队数 | 旧版请求数 | 合并版请求数 | 旧版毫秒 | 合并版毫秒 |
| --- | ---: | ---: | ---: | ---: |
| 1 | 9 | 5 | 3.721（3.348–5.652） | 1.955（1.837–4.903） |
| 4 | 21 | 5 | 9.131（9.014–12.317） | 2.208（2.047–12.426） |
| 16 | 69 | 5 | 29.264（28.973–32.267） | 2.033（1.896–4.838） |

两端各会话只收到本会话的运行。停用 Swarm 后仍能读到 Workflow，停用 Teams 后看不到团队记录，恢复后重新可见，撤权后结果为空。默认并发的独立受控协作在三个规模下也均发出 5 个请求，中位耗时分别为 5.617、6.113、3.657 毫秒。

为核对默认并发的新服务，另用临时副本仅反转两端的测量顺序。合并版完成所有规模、第二会话、能力切换和撤权断言，三个规模均为 5 个请求，中位耗时分别为 1.648、1.515、1.784 毫秒。随后旧端在 16 团队时丢失 3 个事件，整次命令失败。默认并发下未得到完整的新旧配对，无法据此断言事件积压问题已经消失。

### 活动读取脚本复审复测（2026-12-20）

基线 `66e58f0418756175d12aa308b4e6239d3a8955be`。复用原有新旧服务，证据另存于 `D=/tmp/aleph-polish.0yE8Th/final-qa`。先用临时 WebSocket 观察器记录两端的请求参数、响应字段和错误，`probe` 退出 0。两端停用时均返回 `-32099` 和 `Collaboration source or dependency unavailable`，具体调用如下。

- 停用 Teams 时，只有 `teams.list` 返回该错误。`workflow.pending`、`workflow.list_runs`、`swarm.pending`、`swarm.list_runs` 均只传当前 `session`，成功返回本夹具的空数组。脚本逐项核对原始响应，避免过滤后的空列表掩盖错误。
- 停用 Swarm 时，`teams.list` 成功列出 16 个团队，只有 `swarm.pending` 和 `swarm.list_runs` 返回该错误。Workflow 的两项读取成功，仍能看到当前会话的目标运行。旧端追加每个团队两项 Workflow 读取，共 37 次请求，新端合并读取，共 5 次。

`node --test qa/team_coordination/activity.test.mjs` 首轮仅抽出可测试入口，1 项通过、4 项失败、1 项因等待无响应取消（`red.log`）。修复后 6 项通过（`green.log`）。追加错误码和迟到回复检查时，错误码不符虽被拒绝，但先触发了无方法名的快照断言，5 项通过、1 项失败（`green2.log`）。调整检查顺序后 6 项全部通过（`green3.log`）。关闭后发送、等待中断开和超时均须报出方法名。实际 RPC 超时为 5 秒，负测用 15 毫秒并检查计时器清理和迟到回复。

加载 `source /tmp/aleph16/env` 并设置上述 `D` 后执行 `TOKIO_WORKER_THREADS=1 python3 qa/team_coordination/activity.py --baseline /tmp/aleph-polish.0yE8Th/activity/old --server "$server" --out "$D/pair"`，退出 0。每端 9 组，每组 7 次，覆盖 1、4、16 团队、第二会话、两项能力分别停用和恢复、撤权。三个规模的旧端请求数为 9、21、69，中位耗时为 4.164、10.610、31.425 毫秒，新端均为 5 次，中位耗时为 2.058、1.979、5.795 毫秒。

上述配对运行期间调整了断言顺序，因此用最终脚本在独立目录 `$D/pair-final` 重跑同一命令，退出 0。`$D/check.py` 核对两次完整结果的组数、每组样本数、请求数和运行标识均通过。最终旧端三个规模的中位耗时分别为 4.271、9.219、29.259 毫秒，新端分别为 1.961、1.986、2.112 毫秒。两次均限定单个 Tokio 工作线程，先前默认并发下的旧端断线结论仍保留。`graphify update .`、`graphify query measureActivity` 和 `graphify query readActivity` 均退出 0。
