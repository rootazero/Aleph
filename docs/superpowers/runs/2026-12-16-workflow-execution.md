# 多智能体协作运行记录

2026 年 12 月 19 日在 `codex/workflow-execution` 验证。**整体验收未通过。** 共享项目群聊已有普通发言时，另一位成员的动态协作命令连续三次被拒。默认文件会话计费、首条工作流命令通知、澄清回答、个人步骤降级保护及原四项核心失败均已复测通过。真实模型选角没有授权样本。

## 检出和复现

产品版本 `7e341c02d1956766ec74bbbef15faf9386e7741b`，旧版 `687f4b1e7252d2ecea41eda8be829008b2a67c8b`。受控测试与性能对照使用的两份独立调试构建的服务文件摘要分别为 `bca537bfe37cdff8acb4baf9772454951b6a9e9cc6f849a6eaa3725842bb3ea9` 和 `e71fc33eee2fa6e7f85ee49e7f6373e79e4edc4cb4ce3b61609b1af510aa6eb1`。环境为苹果芯片、macOS 27.2.1、Rust 1.99.1、Python 3.14.2、websockets 16.0、Node 26.13.1。使用本机回环地址、独立用户目录、合成任务和真实服务进程。浏览器依赖与面板构建沿用[验收命令](../plans/2026-12-16-workflow-execution.md#验收命令)。 面板使用 NSH 0.8.0，系统另装的 0.10.0 无法加载本检出的 0.8.0 依赖。群聊脚本重新构建后，保留现场的复测和重建后双宽度验证使用服务摘要 `f029ca440b8409e96b851aacbeac99bbab29f6d1908a84ed02daa69ef1e37966`。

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
bash qa/teamchat_rooms/run.sh
just panel-tsx-test
for width in 1100 390; do
  python3 qa/nsh_s2_shell/team_conversation.py "$server" 'interfaces/panel/out-web/Aleph Panel' "$out/web-$width" --width "$width"
done
cargo test --locked -p alephcore --lib
cargo test --locked -p aleph-cli capability_settings
python3 scripts/capability_wiring_audit.py
git diff --check 687f4b1e72
```

## 共享项目群聊复现

运行 `bash qa/teamchat_rooms/run.sh`。Alice 在项目群聊发言，Bob 发言并提及成员，完成审批、委派和重命名广播后，[驱动脚本](../../../qa/teamchat_rooms/drive_rooms.mjs)用 Bob 的连接发送 `/swarm research`，请求编号 `room-command-1`。前 46 项通过，随后 `teams.chat.send` 返回 `-32602` 和 `A verified original human turn with current team access is required`，未执行后面的重试、查询和控制断言。原命令两次、`KEEP=1 SKIP_BUILD=1 bash qa/teamchat_rooms/run.sh` 一次均失败。初验同一路径通过 52 项。

保留的隔离库中，`coord_launch_requests` 只有 Bob 的待处理请求，预览归属为项目，`coord_runs` 为空。相同键的 `agent:main:team_chat:508a56ff-3e61-43e7-a5ce-c541c985d581` 元数据却属于 Alice 的个人作用域。[启动检查](../../../src/workflow/launch.rs)的 `ensure_room_origin` 复用已有会话，[可见性判断](../../../src/gateway/visibility.rs)对个人会话要求所有者匹配，因此拒绝 Bob。受控样本先在新项目房间发送工作流命令，两位成员共用项目作用域并各自收到回复。两种顺序覆盖不同情形。

## 初验与修复后的差异

- `96150a4767` 默认文件会话在首次动态派发前停于预算检查，SQLite 通过。[文件存储](../../../src/gateway/session_store/file_backend/mod.rs)现在读取累计用量并保存协调计费，两个后端均完成三轮决策、两次派发。
- 初验新群聊首条工作流命令已执行，启动、摘要和后测澄清问题未发布。现在[启动逻辑](../../../src/workflow/launch.rs)先绑定消息来源，团队授权与投递归属分开。私聊和群聊的[澄清回答](../../../src/gateway/handlers/coordination/answer.rs)均能恢复流程，重发同一请求得到原回执。
- 初验副本中旧版把待处理个人步骤改成失败。现在[个人步骤标记](../../../src/tasks/coordination/store/runs_graph.rs)为 `personal_dispatcher`。停止入口后核实 11 项已完成，服务正常退出，副本无未结束尝试和持锁任务。只在副本把 `personal:explore` 恢复成待处理，保留一次历史尝试。旧版读出四条团队任务，再新建团队任务唤醒调度器。四秒后七条个人记录未变，目标仍待处理，无领取、无结果、一次尝试，模型调用为零。切回候选版后该步骤完成，尝试总数为二。未操作真实用户库。

## 十二类验收

| 场景 | 证据与限制 |
|---|---|
| 独立能力 | 六项原生来源都能发现，逐项关闭、恢复共 12 个 `applied`。关闭后重启和数据库描述符由生命周期夹具核对，日志累计启动两次、停止两次。`collaboration_sources_follow_registration` 在库内逐来源替换，检查租约、订阅和旧调用。实际子进程从 92220 切至 92255，另测崩溃与关闭。`swarm_real_runtime_personal_and_team_without_workflow` 和 `swarm_real_runtime_workflow_runs_with_swarm_stopped` 验证单独关闭另一项后的运行。其余来源未模拟成外部程序。 |
| 固定和动态编排 | 相同数字冲突输入下，固定模板保持三路及汇总。默认文件和 SQLite 均先派 `researcher`，再派 `verify`，摘要为 `QA_CONFLICT_REVIEWED`。`swarm_last_credit_is_atomic`、`nested_runs_stay_in_scope_charge_ancestors_and_reject_recursion`、`panel_reviews_approved_personal_swarm_child_workflow` 通过。两种后端的剩余轮数均为 5，剩余派发次数均为 6。 |
| 预算和跨团队隔离 | `budget_pause_survives_restart`、`swarm_real_runtime_feedback_supersedes_in_flight_model`、`swarm_real_runtime_no_notice_to_reassigned_session` 通过。双用户各自连接，第二人通过合成配对票据验证身份，个人运行和团队目录、团队运行泄露记录共 0。未在真实模型下走完预算追加。 |
| 私聊、预览和命令 | 直接命令返回真实运行。`private_swarm_reconnect_confirm_and_budget_receipt`、`personal_preview_rejects_role_replacement_and_cancelled_parent` 通过。重连以同一请求编号重发群聊命令只建一张图。未以真实模型触发预览。 |
| 角色发现和选择 | 受控模型逐个调用 `subagent`，`default`、`coder`、`explore`、`researcher`、`plan`、`verify`、`loop-auditor` 的 `agent_type` 均与子会话身份相同，工具状态成功。混合批次和项目覆盖由 `role_boundaries_survive_batch`、`role_catalog_matches_dispatch_in_project_errors_and_schema` 验证。真实模型入口因没有明确授权的服务端口与模型名退出，七题实测 0，不能评价自主选择。 |
| 三路并行与汇总 | 真实伴随进程并发执行 `explore`、`plan`、`verify`。响应屏障处三项均为 `in_progress`，汇总为 `pending`。释放后按声明顺序连接三段结果，团队目录仍为空。私聊 `725f4c35-3b7b-4b49-92d3-f706ae104617` 重启后有启动和摘要各一条。 |
| 无代理步骤 | 个人、群聊、指定团队的 `Collect` 均在真实入口完成。`collect_edges_are_real_dependencies_cycle`、`collect_preserves_source_order_repetitions_and_empty_text` 通过。另从个人及新团队入口启动 `Clarify` 后接 `Collect`，两边均显示前者暂停、后者等待。两个入口都收到问题，回答后完成汇总，重启后核对投递和普通消息重放。失败来源和归约规则由库测试验证。 |
| 成员绑定与兼容 | 未指定绑定的旧文件按成员处理。指定团队的 `main` 与汇总完成。`launch_round1_confirmed_loop_survives_pause_and_restart`、`legacy_materialization_keeps_one_settlement_path` 通过。旧版两个运行查询均返回 `-32601`。旧库正向读取成功，反向演练见上。未在真实服务中遍历全部模板往返、`/loop` 跟踪和外部执行器组合。 |
| 群聊窗口 | 1100 和 390 两个宽度均通过选择提及、发送、实时事件、持久化重读、焦点恢复、取消动态运行、审核、断线、撤权和拒绝后清理。浏览器夹具模拟身份并注入待审核产出，未完成真实端到端投递。真实双用户由另一个服务样本覆盖。任务 16c 的独立双宽度演练覆盖私聊与群聊的回答重试，首次响应丢失由夹具模拟，未覆盖页面重载后的草稿恢复。 |
| 回复与同时运行 | 两次同名 `room` 分别来自群聊和指定团队私聊，运行编号不同。通过实际审核入口拒绝过期尝试，再批准个人 `approval:draft`。补充网关样本在同一团队阻塞普通回复，发送两次 `/workflow run pair`，按聊天编号取消回复，待两份草稿进入审核后按运行编号取消第一份、按任务编号批准第二份，终态为 `cancelled` 和 `completed`。未以浏览器同时操作该组合，窗口交互另测。 |
| 恢复与权限 | `restart_does_not_replay_unknown_effects_at_claim_and_result_boundaries`、`task10_round2_settles_once_after_delayed_member_stamp`、`run_summary_replays_after_publish_loss` 通过。真实重启使用停服副本。未逐阶段强杀服务，未接外部 ACP，断线重发不等价于外部执行中断。 |
| 既有功能 | 群聊在 46 项通过后中断。命令行设置 2 项通过。Panel 全量 816 项通过，耗时 13 分 55 秒，`nsh check` 通过，Node 57 项通过。角色圆桌返回一条受控回复。旧版和候选版未配置模型时均有六个圆桌方法不可用。 |

## 测量

初验在旧检出用旧脚本跑完五组常规路径，最后无圆桌模型检查报 `-32602 !== -32603`。本次用同一份[比较脚本](../../../qa/team_coordination/run.py)交替运行两版，各五组，每组八轮，每项每版 40 个样本。表中中位数为各组中位数的中位数，第 95 百分位使用全部样本，耗时单位为毫秒。看板含 128 行。变化按未舍入数值计算。同期还在运行面板全量测试，不能据此判定变慢的具体原因。

| 路径 | 旧版中位数 | 候选中位数 | 中位数变化 | 旧版第 95 百分位 | 候选第 95 百分位 |
|---|---:|---:|---:|---:|---:|
| 任务控制 | 2.47 | 4.47 | +81.5% | 2.64 | 6.02 |
| 看板读取 | 4.21 | 5.57 | +32.2% | 4.42 | 6.41 |
| 群聊回复 | 41.26 | 41.55 | +0.7% | 45.58 | 44.45 |

初验三项旧版中位数依次为 2.64、4.32、41.47，候选版为 4.94、6.06、46.26。本次任务控制和看板读取仍较旧版慢，群聊回复的第 95 百分位略低。两版总请求数分别为 1,009 和 1,003，各有 111 次模型响应、50 条成员回复、零个比较脚本错误。候选版重开旧库读到 128 行、10 条成员回复及三条圆桌回复。

初验受控样本为 17.32 秒、53 次本地模型请求，追加同名运行和澄清后为 23.62 秒、59 次。当前样本增加回答重放、共享项目等检查，共 23.05 秒、82 次请求，含辅助请求，不能直接比较吞吐。首个停服副本中 11 条通知全部标记为已发布，初验为 9 条。所核历史中重复投递为 0。按[运行活动面板](../../../interfaces/panel/modules/chat/RunActivity.tsx)的私聊读取顺序，在一个连接上先列团队，再逐目标并发读取四个接口，含个人目标。每种规模五次，一个团队每次九次调用，中位 3.89 毫秒，四个团队每次二十一次调用，中位 9.00 毫秒。未计入渲染、跨网络延迟和多窗口竞争。

## 回归结论

初验核心全量为 22,393 项通过、4 项失败、45 项忽略。当前产品提交同一全量日志为 22,413 项通过、0 项失败、45 项忽略，耗时 819.97 秒。原四项均有成功记录。

- `tools_without_an_unconditional_schema_are_pinned` 已用[生产构造器](../../../src/executor/builtin_registry/definitions.rs)固定动态工具参数契约。
- `every_production_caller_of_ambient_actor_is_classified` 已使用[实际调用身份](../../../src/gateway/handlers/coordination.rs)核对发言和回答。
- `every_coord_task_tool_answers_the_ownership_question` 在[归属清单](../../../src/teams/scoped.rs)中记录了动态协作的验证路径。
- `personal_diamond_uses_real_children` 的[并发夹具](../../../src/tasks/coordination/personal.rs)使用独立私聊键，避免与其他测试争用同一会话的子执行许可。

能力接线审计退出 0，仍列出 `mount_with_runtime_and_events` 和 `apply_terminal_config` 两项既有无生产消费者。原生命周期脚本依赖 `TeamDispatcher` 日志，现按 `TaskScheduler` 名称核对。图谱查询的 `TeamDispatcher` 指向[测试探针](../../../qa/team_coordination/workflow_probe.rs)，生产路径是[兼容别名](../../../src/teams/dispatcher/mod.rs)与[共用调度器](../../../src/tasks/coordination/scheduler.rs)。旧文档只介绍团队模板，当前还支持角色模板的个人执行。编排图由任务库保存，和改进环的监督图分开。
