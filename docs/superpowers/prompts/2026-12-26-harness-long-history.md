# Aleph 下一轮｜长历史授权读取、预算扫描与双端间歇故障

从 `/Volumes/TBU/Workspace/Aleph` 的本地 `main` 开始，完整阅读并执行本文。先用中文重述目标、关键假设、能推翻判断的证据。使用 Superpowers brainstorming 和 poteto-mode，先调查、比较方案和风险，提出推荐。重大设计或架构调整先取得我的批准。批准后连续完成计划、失败测试、最小实现、独立审查、修正、复测和交付。审查超时就缩小范围重启。中文文档，英文代码注释。

## 起点与工作边界

- 上轮已推送 `1b2acd81ff37aabdcb96d0ed5337817a450473cc`，父提交 `ad00fcba94`、`c6905536c5`。旧任务树和分支已删除。先核对实际 HEAD、上游、状态和工作树清单，审阅后续差异。若本文仅在主仓本地，保留原件，按绝对路径读取。基于当前本地 main 新建 `.worktrees/harness-long-history`、`perf/harness-long-history`，重名时另取唯一名称。不要在 `~/` 建工作树。不要改 main、其他任务树或分支，保护已有改动。交付时保留本轮树和分支，不自行合并、推送、发布或部署。
- 遵守 `AGENTS.md`、`docs/reference/SUBSYSTEM_ROUTING.md`、`docs/reference/REDLINES.md`。只在本轮树修改、构建和记录，`graphify-out/` 专供 Graphify，先用无 AI 命令更新图谱，回源核实关键路径。缓存和去敏证据放 `target/qa/`，编译输出隔离到本树。参考仓和主仓归档只读。按 `qa/harness/README.md` 在私有短路径暂存 macOS 可信程序及 IPC，使用 trap 回收。若用 Debian-test、Windows-test，先记录本轮独占的目录、独立文件、进程、缓存，归档后逐项删除、复核，保护共享工具和其他任务。
- **资源安全优先。** 上轮 macOS M3 36 GiB 两次意外重启，原因未证实。启动前查系统内存压力、交换空间、磁盘和其他编译进程。不得重跑旧 `resume.sh`，不并行编译、计时、UI 或其他重任务，不终止别人的进程。先复用已验证且与目标提交匹配的产物，否则串行构建。参考本地归档 `tools/guard.py`，先核实它的路径和参数，单独进程组、互斥、每秒采样、`CARGO_BUILD_JOBS=1`、禁增量、关闭调试信息。建议启动时可用比例至少 60%，交换已用不超过 5300 MiB，有其他 rustc 时等待。压力等级离开正常、可用低于 35%、交换增量超过 128 MiB 或总量超过 5350 MiB、任务组 RSS 超过 10 GiB 即停，保留日志。上轮个别实验放至 14 GiB 仍未完成 Core，勿循环放宽阈值或照搬实验编译器选项。改用已获授权且资源充足的环境，或明确报告缺口，继续独立检查。不同机器和构建参数的结果分报。

## 必读资料与上轮证据

1. `docs/superpowers/prompts/2026-12-26-harness-fixed-cost.md` 为历史条件和参考索引，沿用其中隐私、安全、实验、统计、验证和交付约束。旧起点、目录、临时脚本和已完成的三轴调查仅作背景，以本文和实际检出为准。读 `docs/superpowers/specs/2026-12-26-harness-fixed-cost-design.md`、`docs/superpowers/plans/2026-12-26-harness-fixed-cost.md`、`qa/harness/RESULTS-2026-12-26-fixed-cost.md` 及 `qa/harness/RESULTS-2026-12-26.md`。本次无需无条件重做全部历史实验。
2. 读 `docs/reference/HARNESS_PHILOSOPHY.md`、`docs/reference/SECURITY.md`、`docs/reference/FEATURE_LOCATOR.md`、`docs/reference/AGENT_LOOP_CONTEXT_BUDGET.md`、`docs/reference/TOOL_SYSTEM.md`、`docs/reference/SUBAGENTS_CAPABILITY.md`、`docs/reference/memory/DREAM_DAEMON.md`、`qa/nsh_s2_shell/README.md`、`qa/nsh_s3_chat/README.md`、`.github/workflows/aleph-core-ci.yml`、`.github/workflows/repo-contracts.yml`。按需回看 12 月 24–25 日 model-led、E2E、runtime-cost、NSH Liquid Glass 的设计和计划，参见历史索引。复核 `docs/research/Freehand Harnesses 2612.02442v2.pdf` 第 3 节与 5.2 节、`docs/research/bitter_lesson.pdf` 和 `/Volumes/TBU4/Github/FreeHand` 的 `src/freehand/runtime/agent.py`，记录相对 `09a407e71f` 的变化。FreeHand 位于外接卷，交接时未挂载。若新会话仍无法访问，先用上轮设计中「研究对照」一节和本地论文，明确当前参考仓版本未核实，继续其他工作。简表对比工具、授权、历史编辑与预算，解释哪些机制不适用。
3. 主仓只读归档 `/Volumes/TBU/Workspace/Aleph/.superpowers/verification/harness-fixed-cost-c6905536c5/` 未推送。在归档根执行 `shasum -a 256 -c SHA256SUMS`，共 187 项。重点看 `context7/context_axis.jsonl`、`context7/context_axis_fold.jsonl`、`context-summary.json`、`context-lab.patch`、`startup6/events.jsonl`、`startup-summary.json`、`storage-summary.json`、`tools/axes.py`、`final-all/`、`final-summary2/`、`dual-turn5/`、`dual-turn6/`、`logs/`、`resources/`、`exits.json`。`final-summary/` 是中断样本。归档不含原树、完整构建缓存或全部失败现场。不要在归档根运行会写输出的脚本。复制必要数据到新树，按脚本重建 `V`，核对路径并复算。补丁仅在隔离源码副本先 `git apply --check`，不得进入生产。摘要数组为次数、最小值、中位数、P95、最大值、总计，时间单位毫秒。

## 工作顺序与判据

### 1. 补齐基线和回归缺口

上轮正式八项各版 560/560，自摘要各 70/70，预热各 54/54，服务器与 provider 为同一构建，四组总时长区间都覆盖 1。合并后本机 Web 63、Harness Python 156、Shell 10 通过，聊天 259 项中跳过 24 项。分支上 Panel 1671 通过，双端最终连续两次通过。**Core 全量上轮在编译阶段停测**，没有可采信的完整日志。先评估安全执行环境，按当前 CI 和 README 补 `RUST_MIN_STACK=33554432 cargo test --locked -p alephcore --lib` 及 `python3 -B scripts/check_core_regressions.py core <完整日志> --platform macOS`。只有完整 macOS 日志适用该平台标记。保留退出码、完整结果与忽略清单。定向或异平台测试单列，不能抵作全量。缺口不妨碍其余独立调查。

### 2. 首要研究长历史的授权读取和预算扫描

- 从 `src/harness/agent/think.rs`、`src/context/compact/request.rs` 的 `RequestHistory::load_for_request`、`src/session/raw_view.rs` 的 `authorized_snapshot`、`src/context/budget/mod.rs` 的 `measure_prompt` 和 `reuse_measurement` 追至实际读库、权限复核、折叠、投影、窗口、工具与 provider 编码。核对 `src/gateway/execution_engine/execute.rs`、`src/gateway/execution_engine/run_loop/mod.rs`、文件和 SQLite 路径以及真实消费者。画出一次请求和多次工具返回时每一步读取了什么、扫了多少次、为什么必须重做。先证实重复存在。
- 上轮常驻内存 SQLite、合成工具、每档首轮加 4 暖。每条 1 KiB、32 工具时 20/100/500 轮构建 P50 为 1.30/3.47/14.45 ms。500 轮读取 9.00 ms，预算 3.98 ms，请求构建 1.00 ms。100 轮、16 KiB 总计 21.22 ms。摘要 100/500 轮各 5 次为 5.82/19.01 ms，每次独立模拟摘要器。历史数据不能证明存在重复或生产收益。沿用尺寸，另测工具 8/32/96/192、同版本复读、只追加一轮、摘要后、撤权后。一次只变一项，覆盖文件及 SQLite，区分冷进程、同进程、首轮和热轮。建议先冻结 500 轮 1 KiB、32 工具的授权加载至请求就绪为主指标，真实长历史端到端为交叉验证，增大样本再判断尾部。
- 使用隔离实验探针与匿名关联号。计数读行、字节、扫描、授权复核、预算复用和失效、锁等待、序列化、调用次数、总耗时、关键路径独占时间、P50/P95、范围、残差和可省上限。计时开关交错，重叠取并集，逐样本计算差值。对照可见事件、角色顺序、版本、工具、token、预算压力、折叠和请求语义。保留安全失败，严禁记录正文、密钥或身份数据。
- 比较保持现状、单次请求内复用已验证的不可变中间结果、局部合并重复扫描；跨轮缓存须先证明额外收益和完整失效机制。分别消融授权读取与预算扫描。先写失败测试，最小修改后独立复测，测无收益就撤回。发现瓶颈来自其他阶段时报告证据和改变选择的条件。不要重复计入已有指纹复用、索引、同秒 Active 去重，不牺牲同步写入、锁、顺序和恢复保证。

### 3. 独立追查两类间歇故障

- 桌面沿 `qa/nsh_s2_shell/session_restart.py`、`qa/nsh_s2_shell/session_restart_ax.swift`、`qa/nsh_s3_chat/run.py`、`desktop/nsh-shell/` 追踪。上轮直接启动置前失败已改善，NSWorkspace 临时包仍见 1/8 仅 6 个节点，私有本地目录 24 次通过。末段目录创建采样不足以解释白屏。记录锁屏、前台、窗口、渲染、首帧、辅助功能树、IPC、输入框就绪和草稿。交错比较直接执行、包内执行、NSWorkspace、数据目录与临时目录位置，保留首次失败。锁屏与真实白屏分开统计，不能自动解锁。
- Web 沿 `interfaces/panel/nsh.json`、`interfaces/panel/shell/Shell.tsx`、`interfaces/panel/web/`、`qa/nsh_s2_shell/web-panel.cjs`、`qa/nsh_s3_chat/web-chat.cjs` 查发送按钮禁用。已修 `#/more` 重开遮挡，保留 `web.history=false` 和主线 Shell 授权入口。`route2-phone`、`dual-turn2` 曾出现禁用。区分遮挡、真实 disabled、IME 组合、草稿同步、配对授权、连接与重连、流式终态、审批和请求是否发出。覆盖 390/1100、原生 TLS 与反代、手机提醒。保留 336 token、实际写入或明确无写入断言。不得用盲等、重启、强制点击、放宽超时、重试覆盖原失败。若可复现，先修正确性再做性能比较；若无法归因，交付失败率、现场和下一步判别实验。

## 不变量与交付

Rust Core 是状态与授权的唯一权威，外部能力走 Capability，Panel 和宿主只做 I/O 和协议适配。保留 Model、Tools、最小打包消费者、共享 TurnDriver 和子代理协议 v1。模型自主决定策略、工作上下文和恢复，Harness 提供工具与可见错误。保留私有续接、原始记录、审计、审批、沙箱、租约、预算与交付结算。授权不得被缓存命中绕过。测试并发追加、读取中撤权、截断、删除重建、同 ID 跨轮、角色或工具变化、折叠提交和失败回原文、预算边界、跨重启、父子兄弟隔离、取消旧审批失效、相同输入新审批、安全重试、重复交付、结果未知和输出扣留。不得引入第二份可修改会话。

- 固定硬件、工具链、锁文件、skills/plugins、预算、夹具和种子 20251225。上轮 Rust 1.101.0、NSH 0.11.0、wasm-bindgen 0.2.129，按当前检出核实。重建 release 服务端、subagents、TSX 壳、Web 与探针。去除生产计时探针后，按 README 用 `matrix.py`、`replay.py`、`e2e.py`、`matrix_details.py` 对照新起点和候选，有生产正确性修复则增加修复后优化前版本。直接回答、读写、失败恢复、长历史、多轮、子代理、取消、撤权，自摘要单列。每版每项至少两批，每批 5 冷、3 预热、30 暖，保留失败、停测、负例与缺对。报告每批及合并的任务、首 token、整轮、工具、重试、token、费用、内存和磁盘。先测同版噪声，主场景两批同向、超噪声且配对 95% 区间下界大于 1、成功率与功能无退化才认定收益。逐项排查退化。冷 P95 仅 10 条时为最大值，尾部判断追加独立样本。真实模型、回放、微基准分开；工具夹具约 300 ms 等待保留，单因素去等待只用于诊断。仅用合成数据及已授权无新增费用模型，新增费用、扩大权限或真实数据出境先问我。
- 跑 `bash qa/session_order/run.sh`、`bash qa/harness/check.sh`、`cargo test --locked -p aleph-slot-api --test tool_compat`、`python3 -B scripts/check_repo_contracts.py`、CI Harness 预算、Core 全量与清单、`just panel-tsx-test`、Web、Shell 和聊天相关测试。真实服务端变量下完整 Harness Python 无跳过，两种临时目录审批，核对回执与磁盘。复跑 `qa/harness/benchmark.py` 前后及 `--paired`、`qa/harness/admission.py` 有无索引。最终程序或脚本变化后以全新目录运行 `qa/harness/dual_channel.py --approvals` 连续两次，验证 Desktop IPC 无 TCP、独立 Gateway、组合输入、审批、取消、撤权、流式、跨端历史、用量与重启。未覆盖项目和原因逐项列明。
- 长期目标为整体 100 倍、保功能并减半生产代码。按 benchmark.py 重算当前起点和候选，列出生产与测试增删。旧分支 2,040,223 行、Harness 7,028 行，历史减半目标 989,582 行。删除真正被替代的路径，重复工作脚本化。独立审查并修正复测，更新 `docs/reference/FEATURE_LOCATOR.md`、相关 reference、README、报告和链接。用 `git merge-tree` 做最新 main 隔离预览。保留去敏证据、失败、环境、程序摘要、可复验脚本及实际校验过的 `SHA256SUMS`。最终说明完成度、真实收益和限制、长期差距、提交、树、证据路径、未验证与未部署范围。
