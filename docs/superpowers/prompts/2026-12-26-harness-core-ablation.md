# Aleph 下一轮｜完成 Core 构建、长历史同条件消融与真实双端验收

从 `/Volumes/TBU/Workspace/Aleph` 的本地 `main` 开始，完整阅读并执行本文。先用中文重述目标、关键假设和能推翻判断的证据。上轮方案 B 已获批准，沿用 Superpowers、poteto-mode 和独立审查流程，在批准范围内连续执行。重大设计变化、扩大授权、真实数据出境、新增费用或不可逆操作先征得同意。中文文档，英文代码注释。长期方向为整体提速 100 倍、功能保持并减半生产代码；每轮必须说明真实收益和距离。

## 起点与工作边界

- 上轮已将 `2800bea824ac187e531362eb1cb05b62cc247917` 和原交接提交 `9642e4fc8d` 合入并推送 `40f549f8e501e3a1ea8b37a0afa99728a376a85a`。旧树及本地 `perf/harness-long-history` 已删除。本提示在主仓本地，按绝对路径读取并保留。核实当前 HEAD、上游、状态、后续差异、子模块和 worktree。由当前 main 新建 `.worktrees/harness-core-ablation` 和 `perf/harness-core-ablation`，重名取唯一名称。不得在 `~/` 建树，不改 main、其他任务树及分支，不干预其他任务进程。交付保留独立树和分支，不主动合并、推送、发布或部署。
- 保留 `811155426a` 的输入法修复，按钮、快捷键与推理选项共享组合状态，保留会话切换清除和 GTK 回退。回归应覆盖组词禁用、结束后不编辑即可点击、仅一次 `chat.send`。未确认它能解释历史 Web 禁用。**暂不采用预算候选**，在完整同条件证据成立前不改生产预算或授权读取。上轮完成 Panel 1702、定向 10、Web 63，Harness Python 跳过 2、聊天跳过 24。Core 两次编译被保护器终止，退出 −15，未进入测试。真实服务、完整矩阵与真实双端均须补齐。
- 按 `AGENTS.md`、`docs/reference/SUBSYSTEM_ROUTING.md`、`docs/reference/REDLINES.md` 执行。先按现有 Graphify 版本无 AI 串行更新代码图并回源核实。`graphify-out/` 仅图谱与缓存，临时输出 `target/qa/`，保留资料 `.superpowers/verification/`。构建、缓存、脚本、实验源码和去敏证据隔离在本轮树。macOS 按手册用私有短路径暂存可信程序及 IPC，以 trap 回收。使用已获授权的其他环境前核实范围，登记本轮专用目录、进程、独立文件和缓存，归档后逐项删除并复核，保护共享工具和其他任务。上轮未使用 Debian-test、Windows-test。

## 必读资料与证据

1. 全文读取 `docs/superpowers/prompts/2026-12-26-harness-long-history.md` 和 `docs/superpowers/prompts/2026-12-26-harness-fixed-cost.md`，继承其中全部实验、隐私、参考索引和验收条件。旧起点、旧树、交付状态与工作顺序按本文更新。重点阅读 `docs/superpowers/specs/2026-12-26-harness-long-history-design.md`、`docs/superpowers/plans/2026-12-26-harness-long-history.md`、`qa/harness/RESULTS-2026-12-26-long-history.md` 和 `qa/harness/README.md`。计划勾选情况以源码、报告和实际日志复核。
2. 对照 `docs/superpowers/specs/2026-12-26-harness-fixed-cost-design.md`、`docs/superpowers/plans/2026-12-26-harness-fixed-cost.md`、`qa/harness/RESULTS-2026-12-26-fixed-cost.md`、`qa/harness/RESULTS-2026-12-26.md`。按历史索引查 model-led、E2E、runtime-cost、NSH Liquid Glass。读 `docs/reference/HARNESS_PHILOSOPHY.md`、`docs/reference/SECURITY.md`、`docs/reference/FEATURE_LOCATOR.md`、`docs/reference/AGENT_LOOP_CONTEXT_BUDGET.md`、`docs/reference/TOOL_SYSTEM.md`、`docs/reference/SUBAGENTS_CAPABILITY.md`、`docs/reference/memory/DREAM_DAEMON.md`、`docs/reference/NSH_PANEL_ROUND_TWO.md`、`qa/nsh_s2_shell/README.md`、`qa/nsh_s3_chat/README.md`、`.github/workflows/aleph-core-ci.yml`、`.github/workflows/repo-contracts.yml`。
3. `docs/research/Freehand Harnesses 2612.02442v2.pdf` 第 3、5.2 节和 `docs/research/bitter_lesson.pdf`。若 `/Volumes/TBU4/Github/FreeHand` 可用，只读核对 `/Volumes/TBU4/Github/FreeHand/src/freehand/runtime/agent.py` 相对 `09a407e71f` 的变化。否则注明版本未核，按历史研究对照解释工具、授权、历史编辑与预算的适用边界。
4. 主仓 `/Volumes/TBU/Workspace/Aleph/.superpowers/verification/` 下只读归档 `harness-long-history-811155426a/`（99 项，已从旧树转存）及 `harness-fixed-cost-c6905536c5/`（187 项）均未推送。在各根执行 `shasum -a 256 -c SHA256SUMS`。检查 `exits.json`、`programs.txt`、`core*.log`、资源采样、`run.sh`、`guard.py`、`instrument.py`、`context-lab.patch`、`scan.py`、`budget-candidate.rs`、`budget.patch`、`equiv.rs`、`split.py` 和前轮 `tools/axes.py`、`context7/`、`startup6/`、`final-all/`、`final-summary2/`、`dual-turn5/`、`dual-turn6/`。`final-summary/` 中断不可用。只复制必要材料到新树，重建 `V` 和目录，按当前源码逐项复核。旧脚本依赖旧路径、macOS、外部工具和缺失构建缓存，勿直接整批重跑。预算补丁目标是隔离文件，先核对来源，绝不直接应用到生产。预检探针仅验证过副本改写，尚未编译。

## 执行顺序

### 1. 先取得可复验的 Core 全量与匹配服务端

- 先确认已有授权、资源余量、平台、工具链、磁盘、内存压力、交换、其他编译进程和产物来源。无权使用的机器不可自行接入。本地 M3 36 GiB 曾意外重启两次，原因未证实，禁用缓存包装器后仍停测。禁止无条件重试旧机、重跑 `resume.sh` 或放宽阈值。优先使用资源充足的已授权环境，匹配提交、锁文件、参数和摘要才复用。异平台、异参数分报，macOS 专属验证留在符合条件的 Mac。若没有合适环境，列明所缺授权或资源并继续独立核查，不能用片段日志替代验收。
- 重任务互斥，禁止并行编译、计时或 UI。单独进程组、每秒采样并记录压力等级、可用比例、交换、整组 RSS 及停止原因；禁用组外缓存包装器。`CARGO_BUILD_JOBS=1`、`CARGO_INCREMENTAL=0`，关闭调试信息。按旧 guard 核实平台和参数，不用会放宽至 14 GiB 的名称。macOS 启动时压力正常、可用至少 60%、交换已用不超过 5300 MiB，无其他 rustc。压力离开正常、可用低于 35%、交换增量超过 128 MiB 或总量超过 5350 MiB、任务组 RSS 超过 10 GiB 即停，留存日志。其他平台先确认等效保护可用。
- 核对当前 CI 和手册，准备隔离依赖、sandbox provider 与可信临时路径，配置 `ALEPH_TEST_SANDBOX_PROVIDER`、`PROPTEST_CASES=1024`。运行 `RUST_MIN_STACK=33554432 cargo test --locked -p alephcore --lib`，保留完整输出、退出码、忽略项与资源记录。仅对完整 macOS 日志执行 `python3 -B scripts/check_core_regressions.py core <完整日志> --platform macOS`，其他平台按真实平台处理。定向测试另列。追查失败并复测。按手册构建匹配的服务端、子代理、TSX 壳、Web 与探针，记录版本与 SHA-256。先复现影响比较的正确性故障，保存失败、最小修复、独立审查、复测，再冻结比较版本。

### 2. 完成授权读取与预算扫描的同条件消融

- 从 `src/harness/agent/think.rs`、`src/context/compact/request.rs`、`src/session/raw_view.rs`、`src/session/store.rs`、`src/context/compact/commit.rs`、`src/context/budget/mod.rs`、`src/context/budget/pressure.rs` 追至 Gateway 调用方和 provider 编码。区分真实 preflight 的空测量、命中复用、追加提示后失效和工具返回后的新请求。旧探针强制测量再复用，不能证明生产重复。先量化重复与可省上限。`raw_snapshot` 和 `query_rows` 的重置、退役、损坏、可跳过记录和来源检查语义不同。保留首尾授权及版本复核，来源失败不按版本变化重试。仅同一次请求、同一授权视图、同一事务且语义一致时考虑局部不可变复用。无合格重复就保留读取实现。禁止跨轮缓存、新读纪元、跨层快照及第二份可修改会话。
- 上轮 `中a` 比例 3.5 估算为 1，指定遍历 2 次降至 1 次。37,752 组文本和 6,300 组拆分后算术一致。先在新基线复现失败，再隔离验证候选，覆盖真实 `UnifiedMessage`、混合文本、推理、工具结果、图片、非正比例、舍入与阈值，跑 `cargo test --locked -p alephcore --lib context::budget`。逐例核对授权事件、版本、角色顺序、窗口、折叠、工具、分类与总 token、压力、最终请求语义。匿名关联号，正文只在内存比较，不记录密钥、身份和正文。
- 主指标固定内存 SQLite、500 轮、每条 1 KiB、32 工具的同进程暖请求，进入 `load_for_request` 至标准适配器编码完成，排除网络与模型等待。旧 4 暖中位 14.4522 ms 仅作背景。按设计覆盖文件、内存与磁盘 SQLite、活动 actor，20/100/500 轮、1/16 KiB、8/32/96/192 工具，同版本、追加一轮、摘要后、撤权后。区分冷进程、首次与热读，不清系统页缓存。交错计时开关，逐请求统计行数、字节、锁等待、授权、扫描、复用失效、编码、调用次数、独占、重叠并集、残差和范围、P50/P95。不得相加阶段中位数或重复算入既有索引、指纹复用和同秒去重。
- 固定机器、构建、锁文件、子模块、预算、夹具和顺序种子。先同二进制交错，配对重采样取加速比偏离 1 的绝对值第 95 百分位作噪声。起点、必要时修复后优化前、仅读取、仅预算分别比较，两项成立再组合。主指标与正式矩阵每版每项至少两批，每批 5 冷、3 预热、30 暖，预热单列。按编号配对，单场景取两版成功配对样本耗时中位数之比，多场景按 `qa/harness/e2e.py` 对场景中位数等权求均值再算比。两批同向、合并增益超噪声、配对 95% 区间下界大于 1、独立复测成立、语义等价才保留对应改动。逐项撤回未证实候选，正确性退化立即撤回。缺对、成功率下降或退化未解不得宣称整体收益。冷 P95 补独立样本再判断。
- 移除生产探针，重建 release 全套。按手册运行 `matrix.py`、`replay.py`、`e2e.py`、`matrix_details.py`，覆盖直接回答、读写、失败恢复、长历史、多轮、子代理、取消、撤权，自摘要单列。按批及合并报告成功率、缺对、首 token、整轮、工具、重试、用量、费用、内存与磁盘，保留失败与负例。微基准、合成回放、真实模型分报，真实模型仅在已授权无新增费用时使用。

### 3. 完成回归和真实双端验收

- 保证 Rust Core 唯一权威，能力走 Capability，宿主和 Panel 只适配协议及 I/O。模型决定策略、上下文和恢复。保留 Model、Tools、最小消费者、共享 TurnDriver、子代理协议 v1、私有续接、原文、审计、同步写入、锁、顺序、审批、沙箱、租约、预算、交付结算与显式失败。覆盖并发追加、读取中撤权、截断、删除重建、跨轮同 ID、角色工具变化、折叠提交及失败回原文、重启、父子兄弟隔离、取消使旧审批失效、相同输入新审批、安全重试、重复交付、结果未知和输出扣留。旧投影不得派发。
- 运行 `bash qa/session_order/run.sh`、`bash qa/harness/check.sh`、`cargo test --locked -p aleph-slot-api --test tool_compat`、`python3 -B scripts/check_repo_contracts.py`、CI Harness 预算、最终 Core 全量与对应清单、`just panel-tsx-test`、`nsh test interfaces/panel --filter composition`、`node --test interfaces/panel/web/*.test.mjs` 及 Harness、Shell、聊天 Python 套件。按手册配置真实服务、provider、隔离 IPC、旧版控制和 handoff-bench，Harness Python 零跳过，其他跳过逐项解释。两类临时目录验证审批、回执与磁盘。重跑 `qa/harness/benchmark.py` 前后及 `--paired`、`qa/harness/admission.py` 有无索引。
- Desktop 沿 `qa/nsh_s2_shell/session_restart.py`、`qa/nsh_s2_shell/session_restart_ax.swift`、`qa/nsh_s3_chat/run.py` 和 `desktop/nsh-shell/` 交错比较直接、包内和 NSWorkspace 启动与程序、数据、临时目录位置。记录锁屏、权限、前台、窗口、首帧、渲染、辅助功能树、IPC、输入框、草稿。历史临时包 1/8 仅 6 个节点，私有本地 0/24 失败。锁屏单列，不能自动解锁或修改权限，不据节点数断定白屏。
- Web 沿 `interfaces/panel/modules/Chat.tsx`、`interfaces/panel/shell/Shell.tsx`、`interfaces/panel/nsh.json`、`interfaces/panel/web/`、`qa/nsh_s2_shell/web-panel.cjs`、`qa/nsh_s3_chat/web-chat.cjs` 查 `route2-phone` 和 `dual-turn2` 禁用。保留 `web.history=false`、主线 Shell 授权和 `#/more` 修复。390/1100、原生 TLS/反代、普通填充/真实组合、手机提醒、重连和审批分测。采命中元素、遮挡、disabled、组合、草稿非空、配对授权、连接、运行队列、审批、流式终态、请求与回执。核对 336 token、实际写入或明确无写入。保留首次失败，禁止盲等、强点、放宽超时或重启重试掩盖。无法归因则交付分母、失败率、现场及下一判别实验。
- 最终程序或脚本变更后，按手册补齐程序参数，用两个全新目录连续两次运行 `python3 -B qa/harness/dual_channel.py --approvals`。核验桌面 IPC 无 TCP、独立 Gateway、组合输入、审批与拒绝、取消、撤权、流式、跨端历史、用量及重启。反代另验。任何失败保留，修后重新连续验收。

## 交付

每项先保存失败，再最小实现、独立审查、修正复测。审查超时缩小范围重启。分项提交可独立撤回的改动。更新定位索引、相关 reference、README、报告和链接。按相同脚本重算起点和候选行数，列生产与测试增删。上轮 Rust 2,050,553 行、Harness 7,028 行，历史目标 989,582 行。运行 `git diff --check` 与 `git merge-tree --write-tree main HEAD` 隔离预览。归档去敏原始样本、失败、环境、参数、脚本、程序摘要、资源与退出码，实际校验 `SHA256SUMS`。最后首句写任务已完成或任务未完成，逐条说明证据、保留和撤回决定、长期差距、未测和未部署范围、提交、树、报告与证据绝对路径。没有完整数据时保留输入法修复和原生产预算，明确仍缺什么。
