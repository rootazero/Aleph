# Windows 沙箱与双通道诊断实施计划 / Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在 Windows 原生环境保留首次双通道故障的脱敏证据，验证受限命令与社区对端的实际行为和退出清理。

**Architecture:** 保留 Rust Core 的授权和状态职责。Python QA 单写者以尝试号串联事件，兼容原回执。原生执行、诊断、社区兼容性分别取证，只有实测证明 QA 缺少必要信号或存在生产缺陷时才修改对应生产路径。

**Tech Stack:** PowerShell 7、Windows x86_64 MSVC、Rust 1.101.0、Python 3.14.7、unittest、现有 QA 和 Cargo 工具链。

**Spec:** [已批准设计](../specs/2026-12-31-windows-sandbox-diagnostics-design.md) · [任务书及第六节完整命令](../prompts/2026-12-30-windows-sandbox-diagnostics.md)

## Global Constraints

- 起点 `09d51edef4`，任务树 `.worktrees/windows-sandbox-diagnostics`，分支 `feat/windows-sandbox-diagnostics`。只在任务树提交所列路径。不要合并、推送、部署或覆盖安装。
- 原生协议 5，审批和超时规则不变。拒绝失效绑定和未验证导入，保留网络和资源隔离。生产变更先取得同输入失败证据，重大架构变化、扩大授权、不可逆操作另行确认。
- 每阶段由一名新子代理实施，规格与质量分别独立审阅。主会话复核差异及实测，修正后同输入复验，最后跨阶段复审。各阶段更新下述归档中的取舍清单，不提交机器私有材料。
- 在任务树根运行命令。每次在 `target/qa/` 下建立独有的私有根 `$qa` 并写入所有权标记。隔离临时目录、安装、配置、模型、端口、管道和缓存。归档根为 `.superpowers/verification/2026-12-31-windows-sandbox/`。每条原生命令分别保存输出和退出码，脱敏后才可归档。Prepare 仅创建新根，Policy 和 Compare 在已验证根内为每次新运行另建唯一子目录。
- 首轮原始测试、五轮输入结果、受控回执及 PE 导入证据见归档的 `baseline-88377c747c/`。首次真实双通道冷运行尚未发生，不得预热该安装或复用输出目录。
- 代码注释用英文，文档用中文。所有更改均清理被替代逻辑，不引入外部服务或运行时依赖。每个任务按实际改动的文件路径执行 `git add -- <路径>`，提交命令同样限定路径。

## Review Focus

1. 进程在写下一行中途退出，检查器应保留此前所有完整记录并拒绝报告成功。
2. 两个采集进程争同一目录，仅有一方可写。清理或重试不能改变第一份证据。
3. 工具响应已到达，历史查询却超时，两个事实都应可见，不能改称启动失败。
4. 异常组夹带路径和凭据，随后发生兄弟取消和清理失败，报告应分别归因且不回显原文。
5. Windows 目录在首次写入前被替换，拒绝执行后目标目录应保持不变，回收不能跨越联接点。

---

## 文件分工与顺序

`qa/sandbox/windows_diagnostics.ps1` 负责隔离和重复运行。原生测试沿用 `crates/aleph-sandbox-provider/tests/windows_input.rs`，新检查放在同目录的 `windows_diagnostics.rs`。`qa/sandbox/policy_evidence.py` 管理事件格式和读写。`qa/sandbox/shell_interaction.py` 管理 CLI、运行和收束。`qa/nsh_panel_gateway.py` 管理单回合，桌面和 Gateway 辅助函数只上报可观测阶段。`qa/sandbox/community_live.py` 保留原有 macOS 准入条件并补 Windows 等价入口。按 Task 1 至 6 依次实施，串行修改共享脚本，独立的只读核查可以并行。B 的读写契约先于回合接入。

### Task 1 · 可重复的 Windows 原生基线和独立安装

**Files:** 新增 `qa/sandbox/windows_diagnostics.ps1`、`qa/sandbox/test_windows_diagnostics.py`，复用 `qa/sandbox/release_lifecycle.py`、`qa/sandbox/windows_release_rollback.py` 和 `scripts/install.ps1` 的安装契约。

**Interfaces:** 脚本接受 `-Phase Prepare|Native|Policy|Community|Compare|Verify|Cleanup` 以及 `-Root <目录>`。Prepare 建立新根，其余阶段仅接受该账户持有且标记匹配的根。输出独立安装的 `bin/aleph-server.exe`、`bin/aleph.exe`、Provider、清单和脱敏阶段回执。各阶段在对应任务加入。

- [ ] 在 `test_windows_diagnostics.py` 编写 `test_private_install_and_cleanup`，断言 `self.assertEqual(manifest["protocol"], 5)`、`self.assertEqual(manifest["sha256"], digest)` 和 `self.assertTrue(outside_marker.exists())`。另测重复根、非属主可写和标记不符时返回非零，外部文件不变。
- [ ] 运行 `python -B -m unittest discover -s qa/sandbox -p test_windows_diagnostics.py -v`，先确认缺少 Prepare 和 Cleanup 行为。
- [ ] 实现 Prepare 和 Cleanup。建立前后快照，检查每层重解析点、继承和所有者。用 `cargo build --locked --offline -p alephcore --bin aleph-server`、`cargo build --locked --offline -p aleph-cli -p aleph-sandbox-provider` 构建。按 `dev-<provider_sha256>` 写入 revision、default-revision 与真实平台清单。独立核对四份摘要，清理只处理本轮可归属的新增项。
- [ ] 同命令验证全部通过。用未修改的 QA 在专用基线安装首次调用 `python -B qa/sandbox/shell_interaction.py policy --binary $server --out $out`，先保存这次退出码、脱敏回执及缺失项，再诊断。保留起点 QA 的隔离副本供同机对照，候选首次运行另用全新安装。
- [ ] 按路径提交 `git commit -m "test(sandbox): 隔离 Windows 安装与验证目录" -- qa/sandbox/windows_diagnostics.ps1 qa/sandbox/test_windows_diagnostics.py`，新文件先按相同路径暂存。

### Task 2 · A 原生进程边界

**Files:** 新增 `crates/aleph-sandbox-provider/tests/windows_diagnostics.rs`。复用 `tests/windows_input.rs` 和 `tests/process.rs` 中的真实启动方式。扩展脚本的 Native 阶段。

**Interfaces:** `fn exit_status(code: i32) -> (i32, String)` 保留有符号值及八位大写十六进制。Native 阶段输出阶段、系统状态、流长度、截断、EOF、耗时和资源差异。

- [ ] 编写 `empty_output_keeps_status`，断言 `assert_eq!(exit_status(-1073741502), (-1073741502, "0xC0000142".into()))`。用真实非零退出且无输出的进程证明原断言不能定位失败。历史状态码转换单测不算历史事故复现。
- [ ] 跑 `cargo test --locked --offline -p aleph-sandbox-provider --test windows_diagnostics -- --nocapture`，验证缺失的诊断检查失败。
- [ ] 实现最小状态采集，宿主和隔离分别使用相同 PowerShell、参数、输入和账户，按单变量比较工作目录、环境、位数、目录可见性和句柄。独立经过 Provider Hello 及配置，再验证相对路径、受限语言、拒绝零写、双流、取消、断连、并发、崩溃和回收。已有检查直接复用。
- [ ] 复跑上述命令及原始 `cargo test --locked --offline -p aleph-sandbox-provider --test windows_input -- --nocapture`。要求实际语言模式为 `ConstrainedLanguage`、私有目录可见且退出后消失、findstr 三组输入符合预期。对照 `release_lifecycle.py` 与 `gateway_execution.py` 验证超时、配置失败、切换、回滚、禁用和失效拒绝。未复现的异常不推断具体 DLL。
- [ ] 按路径提交 `git commit -m "test(sandbox): 保留 Windows 启动和退出诊断" -- crates/aleph-sandbox-provider/tests/windows_diagnostics.rs qa/sandbox/windows_diagnostics.ps1`。若发现生产缺陷，先观察并保留失败检查，再独立提交该检查和经同输入验证的最小修复。

### Task 3 · B 事件文件、隐私与只读检查

**Files:** 新增 `qa/sandbox/policy_evidence.py` 和 `qa/sandbox/test_policy_evidence.py`，修改 `qa/sandbox/shell_interaction.py` 的子命令分派。

**Interfaces:** `PolicyJournal(out: Path)`、`emit(self, stage: str, state: str, **fields) -> int`、`finish(self, evidence: dict) -> None`、`inspect_policy(out: Path) -> int`、`classify_tool(block: object) -> str`。事件以版本、运行号、全局序号、相对单调时间、组、实例、入口、尝试号、请求序号、冷热、策略、场景、阶段和结果关联。构建摘要由运行级事件提供。

- [ ] 编写 `test_killed_writer_keeps_complete_lines`、`test_exclusive_output`、`test_private_nested_failures` 和 `test_inspect_rejects_inconsistent_receipts`。断言 `self.assertNotEqual(inspect_policy(out), 0)`、`self.assertEqual(first_bytes, original)`、`self.assertNotIn(secret, all_outputs)`、`self.assertLessEqual(len(line), 4096)`。覆盖末行截断、内部坏行、缺号、未知版本、旧回执、目录竞争和异常字段。
- [ ] 运行 `python -B -m unittest discover -s qa/sandbox -p test_policy_evidence.py -v`，确认日志和检查入口缺失。
- [ ] 实现单写者独占创建 `policy.events.jsonl`，逐行刷新。字段使用白名单，错误树最大深度 4、每次尝试 16 项、每行最多 4096 字节，超限显式标记。最终回执用同目录临时文件无覆盖发布。任何记录失败都停发新请求、保留清理、非零退出。新增 `inspect-policy --out` 只读验证日志与回执，拒绝未收束、损坏或不一致的成功声明。
- [ ] 同命令验证通过。用真实子进程强杀测试验证此前完整行可读。对完整成功样本执行 `python -B qa/sandbox/shell_interaction.py inspect-policy --out $out`，要求返回 0，前后文件摘要一致。
- [ ] 按路径提交 `git commit -m "feat(qa): 增量保存脱敏策略事件并支持只读检查" -- qa/sandbox/policy_evidence.py qa/sandbox/test_policy_evidence.py qa/sandbox/shell_interaction.py`。

### Task 4 · B 双通道与并发错误归因

**Files:** 修改 `qa/nsh_panel_gateway.py`、`qa/nsh_desktop_ipc_smoke.py`、`qa/sandbox/shell_interaction.py`、`qa/sandbox/gateway_shell_interaction.py`、`qa/sandbox/test_gateway_shell_interaction.py`、`qa/sandbox/test_shell_interaction.py`。仅在连接内部才能观察到的就绪状态使用 `qa/nsh_s2_shell/desktop_ipc.py` 和 `qa/sandbox/gateway_startup.py` 的实际信号。

**Interfaces:** 复用 Task 3 的记录器。为 `capture_policy`、`shell_policy_turn`、`check_live_ingress`、`shell_policy_desktop` 增加可选关键字 `journal=None`，原有入参和返回值保持兼容。为每个入口独立分配尝试上下文，发起调用前落盘。

- [ ] 编写 `test_tool_result_classes`，对缺块、报错、缺 success、false、畸形 JSON 断言 `self.assertEqual(len(set(reasons)), 5)`，补充非对象、缺内容、超限、整数 1 和布尔真。编写 `test_history_timeout_after_tool`、`test_parallel_errors_and_cleanup`，断言 `self.assertIn("tool_received", stages)`、`self.assertEqual(primary["stage"], "history")`、`self.assertEqual(len(secondary), 1)`，检查取消和清理独立留存。
- [ ] 运行 `python -B -m unittest discover -s qa/sandbox -p 'test*shell_interaction.py' -v`，确认当前错误折叠和第二项丢失。
- [ ] 在 policy 创建记录器，覆盖构建、夹具、监听或管道等待、连接、配对、请求、审批、工具响应、历史、文件效果、清理和收束。对轮询只记阶段和计数。实际验证首写目标与拒绝零副作用，保留预期拒绝语义。对每端任务先记录异常再传播，按序保留首次独立失败，去重异常组，区分取消与清理。兼容原顶层错误码，不保存任意异常文本。
- [ ] 同命令验证通过。再注入写盘故障、单端断连、拒绝后会话撤权、仅清理失败、异常退出，断言失败回执非零且没有敏感标记。正常完成时保持原矩阵完整。
- [ ] 按实际变更路径暂存和提交 `git commit -m "fix(qa): 保留双通道各阶段与并发故障" -- qa/nsh_panel_gateway.py qa/nsh_desktop_ipc_smoke.py qa/sandbox/shell_interaction.py qa/sandbox/gateway_shell_interaction.py qa/sandbox/test_gateway_shell_interaction.py qa/sandbox/test_shell_interaction.py`，连接辅助函数有变化时将其一并列出。

### Task 5 · C 社区兼容性与 Windows 真实对端

**Files:** 修改 `qa/sandbox/community_live.py`、`qa/sandbox/test_community_live.py` 和验证脚本。原始夹具为 `qa/sandbox/community_process.rs`，Core 测试位于 `src/sandbox/community/tests/process.rs`。仅在无合规替代且原始夹具遭拒时新增 `qa/sandbox/community_process_windows.c`。

**Interfaces:** 沿用 `community_live.py --server --cli --provider --peer --receipt --work-root` 的六个路径参数。Windows 复用 Task 1 安装和命名管道实现，macOS 保留原有安装及验证行为。Community 阶段分别记录原始与合规对端。

- [ ] 编写 `test_windows_package_and_transport`，断言 `self.assertEqual(server.name, "aleph-server.exe")`、`self.assertEqual(manifest["platform"], "windows-x86_64")`。补 `test_replaced_directory_before_write`，断言 `self.assertFalse(marker.exists())` 且拒绝原因与目录变更相符。
- [ ] 运行 `python -B -m unittest discover -s qa/sandbox -p test_community_live.py -v`，定位现有 darwin 限制。原样运行 `cargo test --locked --offline -p alephcore --lib -- sandbox::community::tests::process`，保留 Rust 对端真实结果，分别核对所有者和 PE 导入。
- [ ] 补齐 Windows 的平台清单、命名管道、固定安全标记操作和进程存活检查。禁用 Python 优化模式下的无断言验收。若需独立 C 夹具，只实现固定测试协议，不执行收到的任意程序。按原允许集合和所有者规则检查。保留不可信所有者、未验证导入、目录替换等拒绝测试。
- [ ] 同命令复验。运行 `pwsh -NoProfile -File qa/sandbox/windows_diagnostics.ps1 -Phase Community -Root $qa`，要求 Desktop IPC 与 Gateway 各完成直登、插件两条路径，核对握手、审批预算、撤权、目录替换、超时、取消、回收、禁用和审计。未通过的原始兼容性项单列，不能用 C 对端通过抵消。
- [ ] 按路径提交 `git commit -m "test(sandbox): 验证 Windows 社区对端与拒绝边界" -- qa/sandbox/community_live.py qa/sandbox/test_community_live.py qa/sandbox/windows_diagnostics.ps1`，新增夹具另列精确路径。

### Task 6 · 双通道实测、性能与文档交付

**Files:** 扩展 `qa/sandbox/windows_diagnostics.ps1`、`qa/sandbox/test_windows_diagnostics.py`。校对 `docs/reference/FEATURE_LOCATOR.md` 和 `docs/reference/SANDBOX.md`，按实际影响同步同目录下的 `SUBSYSTEM_ROUTING.md`、`ARCHITECTURE.md`、`CAPABILITY_SETTINGS.md`、`GATEWAY.md`、`PLUGIN_SYSTEM.md`。

**Interfaces:** Policy、Compare、Verify 复用 Task 1 的根及退出码契约，读取 Task 3 和 4 的文件。外部复查保留 `python -B qa/sandbox/shell_interaction.py policy --binary $server --out $out` 原入口。

- [ ] 编写 `test_matrix_is_not_a_retry_sum`，断言 `self.assertEqual(len(turns), 14)`、`self.assertEqual(samples, [0] * 8)`、`self.assertEqual(denied_effects, 0)`，重复或缺少策略组合及危险清理必须失败。
- [ ] 运行 Task 1 的 unittest，确认没有收集完整矩阵的行为。
- [ ] 实现 Policy 和 Compare。候选使用新安装与未使用过的输出目录。执行至少五轮独立冷启动，保留各实例暖请求，另外改变启动顺序并施加并发负载。每轮检查两端审批次数、拒绝效果、目标文件、无绑定、动态变更和撤权。用 `windows_shell_wait.py` 的计时边界区分监听采样与执行开销。基线和候选交替，按相同负载分别报告冷暖样本、P50、P95、吞吐、内存和增量诊断成本。
- [ ] 实现 Verify，先检查全量套件的 Git 工作树夹具，再逐条执行任务书第六节的 metadata、接线审计、Rust 定向套件、sandbox_reference 构建、Python 全套及 `cargo test --locked --offline -j 4 --no-fail-fast`。限制夹具在任务树的 `.worktrees/`。分别保留每项失败、跳过、样本数和平台限制。
- [ ] 重跑 Task 1 的 unittest，再依次执行 `pwsh -NoProfile -File qa/sandbox/windows_diagnostics.ps1 -Phase <Policy|Compare|Verify> -Root $qa`。逐轮核查两类回执、首个故障未覆盖、证据脱敏及恢复命令。任何未达项保留实际退出码并继续独立验证。
- [ ] 在参考文档记录真实入口、协议、默认值、恢复命令与限制。按任务书固定版本对四库的 Windows 隔离、握手、执行入口、时限、审批、取消、诊断、回收列文件证据。按起点三目录 56,219 行及跨目录生产、测试差异报告规模。取舍清单逐项列选择、备选、代价与证据。
- [ ] 运行受影响格式与链接检查、`git diff --check 09d51edef4`，按变更路径提交验证脚本及文档。独立复核完整分支，修正后重跑对应检查。执行 Cleanup 并从新进程复查，归档脱敏材料和 SHA-256 校验清单，保留分支及任务树。
