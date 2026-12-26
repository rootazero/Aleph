# Aleph 下一轮任务｜量化会话持久化、上下文构建与启动固定成本

请完整阅读并执行本文件。先用中文重述目标、待验证的假设、会改变选择的证据。使用 Superpowers brainstorming 和 poteto-mode 的第一性原理及按需引入复杂度原则。调查现状后提出可比较的方案和推荐理由，重大设计或架构变更先取得我的批准。批准后连续完成计划、实现、独立审查、修正、复测和文档校对。审查超时就缩小范围重启。代码注释英文，文档中文。

## 起点和边界

- 从 `/Volumes/TBU/Workspace/Aleph` 本地 main 开始。已推送 `d544ad1ad5854e4c48cdf1465d40d150788d53ca`，父提交 `72a33c1647` 与 `d897c87635`。旧任务树及分支已删除。核对 main、上游、工作区和 worktree 清单。若 main 已前进，先审阅差异并记录实际起点。从当前本地 main 新建 `.worktrees/harness-fixed-cost` 和 `perf/harness-fixed-cost`，重名则换唯一名称。保护他人改动，不改 main、其他任务树与分支。结束后保留本轮树和分支等我安排，不自行合并、推送、发布或部署。
- 修改、构建、缓存、图谱和去敏结果均放新工作树。遵守 AGENTS.md，先按子系统路由定位约束，用 graphify 不调用 AI 的命令刷新本项目图谱，核查 graphify-out 中的参考图谱。参考仓库只读。macOS 的受信程序和 IPC 短路径按 qa/harness/README.md 临时私有暂存并用 trap 回收。不在家目录创建工作树。跨平台测试若使用 Debian-test 或 Windows-test，记录本任务创建的文件、目录、缓存和进程，在留存必要证据后按清单清理并复核，保护共享工具和其他任务。
- 长期目标为整体性能提升 100 倍、保留功能并减半生产代码、持续排除边界缺陷。按相同统计口径给出实际差距。本轮优先修复可复现的不稳定行为，再针对测出的最大成本做最小改进，删除被替代的实现与无消费者路径。重复工作脚本化，先写失败测试再修复。禁止靠移文件、跳过测试或放松检查达标。

## 资料与证据

- `AGENTS.md`、`docs/reference/SUBSYSTEM_ROUTING.md`、`docs/reference/REDLINES.md`、`docs/reference/HARNESS_PHILOSOPHY.md`、`docs/reference/SECURITY.md`、`docs/reference/FEATURE_LOCATOR.md`、`docs/reference/TOOL_SYSTEM.md`、`docs/reference/SUBAGENTS_CAPABILITY.md`、`docs/reference/AGENT_LOOP_CONTEXT_BUDGET.md`、`docs/reference/memory/DREAM_DAEMON.md`。
- `docs/superpowers/specs/2026-12-24-model-led-harness-design.md`、`docs/superpowers/plans/2026-12-24-model-led-harness.md`、`docs/superpowers/specs/2026-12-25-harness-e2e-design.md`、`docs/superpowers/plans/2026-12-25-harness-e2e.md`、`qa/harness/README.md`、`qa/harness/RESULTS-2026-12-25.md`、`qa/harness/RESULTS-2026-12-25-e2e.md`。优先看报告首段末轮复验，区分历史实验。另读 `qa/nsh_s3_chat/README.md`、`docs/superpowers/plans/2026-12-25-nsh-liquid-glass.md`、`.github/workflows/aleph-core-ci.yml`、`.github/workflows/repo-contracts.yml`。
- 复核 `docs/research/Freehand Harnesses 2612.02442v2.pdf` 第 3 节和 5.2 节、`docs/research/bitter_lesson.pdf`，对照 `/Volumes/TBU4/Github/FreeHand` 当前提交与上次 `09a407e71f`，关注 src/freehand/runtime/agent.py 的 run_turn、工具目录、历史编辑、压缩与预算。用简表说明论文、参考实现、Aleph 的差距和不采用的机制。
- 本地证据目录为主仓库 `graphify-out/verification/harness-e2e-2d0185a71d/`，只读，未推送。查看 SHA256SUMS、finalReplayF、finalReplayF-summary、reuseF、reuseRepeatF、combinedF-tests.log、approval-default.log、approval-repo.log、main-final.log 和 panel-main.log。原始脚本含旧路径，重建时以当前 README 为准。历史交接见 `graphify-out/verification/model-led-fa9a5cd20a/NEXT-ROUND.md`，其中旧任务安排只作背景。
- 本轮最新依据为 `docs/superpowers/specs/2026-12-25-harness-runtime-cost-design.md`、`docs/superpowers/plans/2026-12-25-harness-runtime-cost.md`、`qa/harness/RESULTS-2026-12-26.md`。上轮遗留的白屏与分阶段归因见报告。历史计划仅作背景。
- 主仓本地只读归档 `graphify-out/verification/harness-runtime-cost-d897c87635/` 未推送。在归档根执行 `shasum -a 256 -c graphify-out/verification/SHA256SUMS` 核对 1,015 项。归档内 `graphify-out/verification/` 的 `trial/all`、`trial/self_summary`、`repeat` 含原始行与预热、环境、分解。`isolated1`、`isolated2`、`deliverycombo1`、`deliverycombo2` 为最终四次双通道记录。`merged/all.log`、`premerge/all.log` 为收尾补跑，另存于清单外。归档是选定证据，旧路径不能直接沿用。非 AI 图谱见归档内 `graphify-out/verified-ast/graph.json`，366 个文件无符号，PermGuide.swift 第 86 行部分解析，结论回源核实。旧资料和参考图谱在主仓查找。

## 不变量

Rust Core 是状态和授权的唯一权威。外部可组合能力走 Capability。宿主与 Panel 只做 I/O 和协议适配，独立库保留 Model、Tools 和最小打包消费者。NativeControl 和 WorkerPorts 共用 TurnDriver，保持子代理协议 v1。模型自主选择工具、工作上下文、策略和恢复顺序，Harness 提供工具与可见错误。避免引入第二份可修改会话和强制恢复脚本。

执行前复核授权、沙箱、租约、审批和预算。保留隐私、审计、原始事件与私有续接数据。覆盖重复交付、安全重试、结果未知、输出被扣留、跨重启、同一 ID 跨轮、交付结算顺序、父子与兄弟隔离、取消后旧审批失效、相同输入重新申请及撤权。自摘要限定授权范围、有效版本和原角色。不得用降低安全性换取速度。

## 现有证据与研究顺序

1. 先复算上轮数据。控制循环直接回复、工具、重试中位数约 292、542、833 ns，32 次调用约 4.7 µs。暂不精简循环。上一轮仅省去锁内同秒 Active 元数据同值替换。基线与候选各 560/560，自摘要各 70/70，独立复测各 210/210。八项暖组 1.0048× [1.0028, 1.0066]，冷组 1.0036× [0.9916, 1.0194]。自摘要暖组 1.0260×，冷组 1.0266×。暖读写首测轻微退化，复测未重现，冷读写复测 P95 约 1,032 → 1,194 ms。直接回答冷测曾有 456 ms 样本，其中启动占 316 ms。历史数据不得替代新 main 基线。旧任务分支 Rust 生产文件含内嵌测试 2,040,223 行，Harness 7,028 行，历史减半目标 989,582 行。按 benchmark.py 口径重算合并后起点和候选，另列测试与生产逻辑增删。
2. 先用真实 release 服务端、配套 provider 和合成任务建立可复现基线。沿 `src/bin/aleph-server/`、`src/gateway/execution_engine/execute.rs`、`src/gateway/execution_engine/run_loop/mod.rs`、`src/gateway/session_store/file_backend/mod.rs` 和同目录 `meta.rs` 追踪真实链路，按调用关系找出上下文投影、持久队列、SQLite 和交付边界。优先复用现有事件和外部采样。确需探针时限实验环境，使用单调时钟、匿名关联号、计数和字节数，测量开关开销，去除临时诊断后再跑最终矩阵。不要记录正文、密钥或身份数据，不建全局观测系统。
3. 分开做三组实验，给出每段每任务调用次数、累计与关键路径独占耗时、P50/P95、变化范围和可节省上限。明确嵌套、并行、排队和未归因残差，不把重叠阶段相加，不直接相减不同样本的分位数。
   - **会话持久化优先**。同输入对比新建、首次激活、Idle 恢复、同秒与跨秒 Active、重启续接。分离锁等待、读取与解析、序列化、临时文件、同步和原子替换、日志追加、队列、SQLite 事务与交付结算。计数逻辑更新、实际写入与字节、同步次数，确认触发者和重复比例。用故障注入、并发和重启验证状态及可恢复性。不得降低刷盘、锁、顺序、审计或持久性保证。
   - **上下文构建**。同一常驻进程控制历史长度、消息数、工具目录及缓存状态，一次只变一项。拆出历史读取、索引、投影、权限过滤、工具描述、预算、摘要和请求编码。区分初始化固定项与随输入增长的成本，核对角色、可见历史、工具、token 和请求语义等价。
   - **启动固定成本**。分开记录父进程发起、子进程入口、配置和存储初始化、provider 就绪、IPC 或 Gateway 可服务、首次有效请求、首 token、完成与退出。对比新进程复用数据目录、新进程新目录、同进程新会话与复用会话。区分测试器准备、服务端、provider、界面和操作系统缓存。冷启动只表示新进程，注明页缓存条件。用配对差值和多档输入估算固定项，不能将全部冷暖差归给进程启动。
4. 真实模型、确定性回放和微基准分报。`qa/nsh_s3_chat/fixture_provider.py` 每次工具响应固定等待约 300 ms，保留标准矩阵，另做受控对照估计等待贡献。分别标出模型等待、授权、工具、SQLite 准入和交付。指纹复用和索引已存在，不重复计入收益。只用已授权、确认无新增费用的模型和合成数据。新增费用、权限扩大、真实数据出境先问我。没有模型就继续本地回放并注明缺测。
5. 按关键路径可节省时间、影响范围、风险、复杂度排序，比较保持现状、最小局部改动和架构调整。选最大可控项先写失败测试，单因素消融，再独立复测。预先指定目标场景，两批方向一致且配对 95% 区间下界大于 1，成功率与功能不退化才认定收益。任何场景退化单独排查，不能用均值抵消。撤回无收益改动，假设被证伪就检查下一项。证据不足时交付可复验的数据、瓶颈排序和进一步调整的触发条件，不强行重构。

## 验收与交付

- 以本轮起点重建版和最终候选对照，若先修生产正确性，增加修复后优化前对照。固定硬件、构建、版本、采样、并发、预算、夹具、工具、缓存与种子 20251225。按 README 使用 matrix.py、replay.py、e2e.py 和 matrix_details.py，八类为直接回答、读写、失败后自主恢复、长历史、多轮、子代理、取消、撤权，自摘要单列。每版每项至少两批，每批 5 冷、3 预热、30 暖，正式各 560 + 70，预热另存。保留全部失败、超时和安全停测。核查缺配对、成功率下降与负例。报告每批和合并的任务、首 token、整轮 P50/P95、配对区间、成功率、工具、重试、token、费用、内存与磁盘。每项 10 个冷样本的 P95 即最大值，关键尾延迟结论需另增独立样本。
- 按当前锁文件重建 release server、subagents、TSX 桌面壳、Web、窗口探针。上轮 Rust 1.101.0、NSH 0.11.0、wasm-bindgen 0.2.129。核对 skills/plugins 固定提交。按 README 设置 TMPDIR、CARGO_TARGET_DIR、真实服务端和 IPC。覆盖默认与规范临时目录、回执路径与磁盘事实。最终程序或验收脚本变化后用 `qa/harness/dual_channel.py --approvals` 新目录连续两轮。检查 Desktop IPC 无 TCP、独立 Gateway、审批与实际写入、取消、撤权、组合输入、流式、跨端历史、336 token 与重启恢复。原生 TLS 与反代分开验证。复查 NSWorkspace 临时包 1/8 白屏、工作区标签间歇消失与 Web 用量超时，保留首次失败、区分直接启动与临时包，不用盲目延时、重启或删断言掩盖问题。
- 上轮 macOS Core 23,270 通过、46 忽略，回归清单 70，后端 57，Python 152 无跳过，合并预览 Panel 1,671、Web 61，静态检查 13 条警告。上轮没有验证付费模型、签名分发包、Clippy、其他平台和远程 CI。按实际覆盖重新报告。
- 运行 `bash qa/session_order/run.sh`、`bash qa/harness/check.sh`、`cargo test --locked -p aleph-slot-api --test tool_compat`、`RUST_MIN_STACK=33554432 cargo test --locked -p alephcore --lib`、`python3 -B scripts/check_repo_contracts.py`、`python3 -B scripts/check_core_regressions.py core <完整日志> --platform macOS`、`just panel-tsx-test`、CI 同款 Harness 预算、相关工作区测试。按 README 设置真实服务端变量跑完整 Python 测试，核实集成用例未跳过。复跑 `qa/harness/benchmark.py` 前后与 `--paired`、`qa/harness/admission.py` 有无索引对照。记录打包、Clippy、各平台和远程 CI 实际覆盖。
- 校对 `docs/reference/FEATURE_LOCATOR.md` 和受影响的 reference、README、报告、命令和本地链接。独立审查并逐项修正复测，对最新 main 做隔离合并预览。保留去敏日志、样本、程序摘要、可复用脚本和可实际校验的 SHA256SUMS。最终给出收益、失败、未验证项、长期差距、提交、工作树与证据路径，明确已实施与尚未部署的范围。
