# 多智能体协作运行记录

2026 年 12 月 19 日在 `codex/workflow-execution` 验证。**整体验收未通过。** 默认文件会话下的动态协作、首次群聊命令的通知、旧版回读个人步骤和四项核心测试仍有问题。真实模型选角无可用样本。下文区分用户入口实测、库内测试和未覆盖情形。

## 检出和复现

产品版本 `96150a4767533bdd12dd1847ac67a8ee908d6e83`，旧版 `687f4b1e7252d2ecea41eda8be829008b2a67c8b`。两份独立调试构建的服务文件摘要分别为 `73b0d4a5da9aaaafa4c518f5970d1c6b83b19e2bbf172df0bbabc3a9bc14b1fd` 和 `e71fc33eee2fa6e7f85ee49e7f6373e79e4edc4cb4ce3b61609b1af510aa6eb1`。环境为苹果芯片、macOS 27.2.1、Rust 1.99.1、Python 3.14.2、websockets 16.0、Node 26.13.1。使用本机回环地址、独立用户目录、合成任务和真实服务进程。浏览器依赖与面板构建沿用[验收命令](../plans/2026-12-16-workflow-execution.md#验收命令)。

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
nsh test interfaces/panel --filter Teams
for width in 1100 390; do
  python3 qa/nsh_s2_shell/team_conversation.py "$server" 'interfaces/panel/out-web/Aleph Panel' "$out/web-$width" --width "$width"
done
cargo test --locked -p alephcore --lib
cargo test --locked -p aleph-cli capability_settings
python3 scripts/capability_wiring_audit.py
git diff --check 687f4b1e72
```

## 阻断问题和最小复现

1. **默认会话无法开始动态派发。** 新建隔离服务，通过 `chat.send` 发送 `/swarm "Compare 4 and 6"`，查询 `swarm.list_runs`。运行 `c9fddc0c-c96a-4ef8-b092-cc7746f4cf34` 停在 `budget`，轮数和派发余额均为 8，版本 1，步骤为空。反馈为 `Session budget unreadable, exhausted or billing unavailable`。另用 `teams.chat.send` 在新团队及已有普通回复的团队均可复现。[预算准入](../../../src/gateway/goal_budget.rs)要求可读计数，默认文件后端沿用[会话存储默认实现](../../../src/gateway/session_store/mod.rs)的 `Ok(None)`。对照服务将 `general.session_store_backend` 设为 `sqlite`，相同私聊目标经三轮决策、两次派发完成，余额为 5 和 6。未更改产品默认值。
2. **群聊启动和完成通知缺失。** 创建以 `main` 为领导的新团队，首条消息发送 `/workflow run room`，模板仅含一个成员步骤与一个 `Collect`。以同一 `request_id` 重连重发，运行 `b8025a9a-99e7-4b5e-8e21-8e22b6936169` 只有一份，两个步骤都完成。`teams.chat.history` 为空，重启副本后 `coord_notices` 的 `started` 和 `summary` 仍为 `published=0`。日志包含 `Run notice pending retry` 和 `Personal workflow parent or authorization unavailable`。检查[投递前校验](../../../src/tasks/coordination/store/delivery.rs)及[来源会话读取](../../../src/tasks/coordination/personal.rs)。同一团队由私聊显式指定时，两条通知均已发布。空历史的零重复不能证明交付成功。
3. **旧版会改写个人步骤。** 停止新请求，关闭候选服务，确认九条任务全部完成、没有未结束尝试。仅在副本把 `personal:explore` 的状态恢复成 `pending` 并清空领取和完成字段，保留原尝试。旧版能读取四条团队任务。新建一条团队任务唤醒旧调度器，四秒后个人步骤变成 `failed`，结果为 `task 'd6282ab1-9861-882a-856e-fb74c3fe0b74' has no team_id`。尝试数仍为 1，模型调用为 0。该样本证明状态被改写，未观察到第二次执行。不能让旧版直接接管带待处理个人步骤的库。未在真实用户数据上演练。

## 十二类验收

| 场景 | 证据与限制 |
|---|---|
| 独立能力 | 六项原生来源都能发现，逐项关闭、恢复共 12 个 `applied`。关闭后重启和数据库描述符由生命周期夹具核对，日志累计启动两次、停止两次。`collaboration_sources_follow_registration` 在库内逐来源替换，检查租约、订阅和旧调用。实际子进程从 87077 切至 87102，另测崩溃与关闭。其余来源未模拟成外部程序。 |
| 固定和动态编排 | 相同数字冲突输入下，固定模板保持三路及汇总。SQLite 对照先派 `researcher`，再派 `verify`，摘要为 `QA_CONFLICT_REVIEWED`。`swarm_last_credit_is_atomic`、`nested_runs_stay_in_scope_charge_ancestors_and_reject_recursion`、`panel_reviews_approved_personal_swarm_child_workflow` 通过。默认路径见问题一。 |
| 预算和跨团队隔离 | `budget_pause_survives_restart`、`swarm_real_runtime_feedback_supersedes_in_flight_model`、`swarm_real_runtime_no_notice_to_reassigned_session` 通过。双用户各自连接，第二人通过合成配对票据验证身份，个人运行和团队目录、团队运行泄露记录共 0。未在真实模型下走完预算追加。 |
| 私聊、预览和命令 | 直接命令返回真实运行。`private_swarm_reconnect_confirm_and_budget_receipt`、`personal_preview_rejects_role_replacement_and_cancelled_parent` 通过。重连以同一请求编号重发群聊命令只建一张图。未以真实模型触发预览。 |
| 角色发现和选择 | 受控模型逐个调用 `subagent`，`default`、`coder`、`explore`、`researcher`、`plan`、`verify`、`loop-auditor` 的 `agent_type` 均与子会话身份相同，工具状态成功。混合批次和项目覆盖由 `role_boundaries_survive_batch`、`role_catalog_matches_dispatch_in_project_errors_and_schema` 验证。真实模型入口因没有明确授权的服务端口与模型名退出，七题实测 0，不能评价自主选择。 |
| 三路并行与汇总 | 真实伴随进程并发执行 `explore`、`plan`、`verify`。响应屏障处三项均为 `in_progress`，汇总为 `pending`。释放后按声明顺序连接三段结果，团队目录仍为空。私聊 `3a6bb558-82b3-4037-a464-32ce653bfc4c` 重启后有启动和摘要各一条。全量中的并发超时见下。 |
| 无代理步骤 | 个人、群聊、指定团队的 `Collect` 均在真实入口完成。`collect_edges_are_real_dependencies_cycle`、`collect_preserves_source_order_repetitions_and_empty_text` 通过。另从个人及新团队入口启动 `Clarify` 后接 `Collect`，两边均显示前者暂停、后者等待。个人历史出现问题，群聊在五秒内没有问题记录，两个群聊通知均未发布。未完成真实回答。失败来源和归约规则由库测试验证。 |
| 成员绑定与兼容 | 未指定绑定的旧文件按成员处理。指定团队的 `main` 与汇总完成。`launch_round1_confirmed_loop_survives_pause_and_restart`、`legacy_materialization_keeps_one_settlement_path` 通过。旧版两个运行查询均返回 `-32601`。旧库正向读取成功，反向见问题三。 |
| 群聊窗口 | 1100 和 390 两个宽度均通过选择提及、发送、实时事件、持久化重读、焦点恢复、取消动态运行、审核、断线、撤权和拒绝后清理。浏览器夹具模拟身份并注入待审核产出，未完成真实端到端投递。真实双用户由另一个服务样本覆盖。 |
| 回复与同时运行 | 两次同名 `room` 分别来自群聊和指定团队私聊，运行编号不同。通过实际审核入口拒绝过期尝试，再批准个人 `approval:draft`。补充网关样本在同一团队阻塞普通回复，发送两次 `/workflow run pair`，按聊天编号取消回复，待两份草稿进入审核后按运行编号取消第一份、按任务编号批准第二份，终态为 `cancelled` 和 `completed`。未以浏览器同时操作该组合，窗口交互另测。 |
| 恢复与权限 | `restart_does_not_replay_unknown_effects_at_claim_and_result_boundaries`、`task10_round2_settles_once_after_delayed_member_stamp`、`run_summary_replays_after_publish_loss` 通过。真实重启使用停服副本。未逐阶段强杀服务，未接外部 ACP，断线重发不等价于外部执行中断。 |
| 既有功能 | 群聊 52 项、面板团队 36 项、命令行设置 2 项通过。角色圆桌返回一条受控回复。旧版和候选版未配置模型时均有六个圆桌方法不可用。 |

## 测量

另在旧检出使用该版的 `qa/team_coordination/run.py`，五组常规路径均产生回执，最后的无圆桌模型检查报 `-32602 !== -32603`，与改动前记录相同。下表用同一份当前[比较入口](../../../qa/team_coordination/run.py)交替运行两版，各五组，每组八轮，每项每版 40 个样本。表内为组内中位数的中位数及全部样本第 95 百分位，单位为毫秒。看板含 128 行。运行时另有全量测试和代码图谱更新，不能据此分解性能变化的原因。

| 路径 | 旧版中位数 | 候选中位数 | 旧版第 95 百分位 | 候选第 95 百分位 |
|---|---:|---:|---:|---:|
| 任务控制 | 2.64 | 4.94 | 2.91 | 7.61 |
| 看板读取 | 4.32 | 6.06 | 4.84 | 8.05 |
| 群聊回复 | 41.47 | 46.26 | 47.47 | 54.67 |

旧版和候选版五组总请求数分别为 1,011 和 1,011，各有 111 次模型响应、50 条成员回复、零个比较脚本错误。候选版重开旧库样本读到 128 行、10 条成员回复及三条圆桌回复。首轮完整受控样本耗时 17.32 秒，共 53 次本地模型请求，含辅助请求。加入同名运行与澄清样本后再跑，耗时 23.62 秒，共 59 次请求，原三项问题仍可复现，并额外检出群聊澄清问题未发布。以下通知数与刷新时间取首轮样本。11 条通知中 9 条标记为已发布。核对到的个人与群聊历史中重复投递为 0。按[运行活动面板](../../../interfaces/panel/modules/chat/RunActivity.tsx)的私聊读取顺序，在一个连接上先列团队，再逐目标并发读取四个接口，含个人目标。每种规模五次，一个团队每次九次调用，中位 4.09 毫秒，四个团队每次二十一次调用，中位 9.02 毫秒。未计入渲染、跨网络延迟和多窗口竞争。

## 回归结论

全量核心测试运行 939.08 秒，22,393 项通过，4 项失败，45 项忽略。另用同一测试二进制选取协作、网关、角色、调度和模板用例，653 项通过，耗时 33.48 秒。失败项保留原断言。

- `tools_without_an_unconditional_schema_are_pinned` 报告 141 个工具，阈值为 140。相对旧版的[注册表](../../../src/executor/builtin_registry/definitions.rs)新增 `swarm`。
- `every_production_caller_of_ambient_actor_is_classified` 的两份映射仅差[运行处理器](../../../src/gateway/handlers/coordination.rs)两处调用。
- `every_coord_task_tool_answers_the_ownership_question` 列出[动态协作工具](../../../src/builtin_tools/swarm.rs)。这是源码检查未通过，尚无跨用户泄漏的实测证据。
- `personal_diamond_uses_real_children` 五秒内未等到三路进入，状态为三个执行中、一个阻塞。单独复跑十次均通过，未查明全量超时原因。

能力接线脚本退出 0，仍列出 `mount_with_runtime_and_events` 和 `apply_terminal_config` 两项无生产消费者。旧生命周期脚本依赖已更名的 `TeamDispatcher` 日志，按当前 `TaskScheduler` 名称修正后通过。没有修改生产代码或放宽阈值。
