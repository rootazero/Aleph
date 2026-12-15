# Aleph 模式系统第三轮 · 超时、撤销与跨平台回归 / Round 3 · Timeouts, revocation and platform regressions

## 新会话启动 / Start from a fresh session

在本地 `main` 的仓库根目录发送以下内容。 / Send this from the repository root on local `main`.

```text
/skill:brainstorming 请完整读取并执行 docs/superpowers/prompts/2026-12-15-mode-timeouts-and-recovery.md。先用自己的话复述目标、用户痛点、不可破坏的行为和能推翻初始假设的证据。使用 poteto-mode、适用的 principle 技能和 graphify。以启动时本地 main HEAD 为真实基线，只在新建的 .worktrees/ 独立工作树中实验和修改。按顺序完成线上 Auto 分类超时归因、配对 Shell 撤销生命周期、Windows IPC 与剩余 Rust 失败、最新 main 兼容性验证。先给实测基线、差距分析和方案，书面设计获我批准后持续实施到独立审阅、修复、复测、双语文档及本地提交。保留固定基线全部证据、失败和负结果。不依赖旧会话，不擅自修改 main、合并、推送或清理其他任务。
```

## 基线与证据 / Baselines and evidence

先记录 `git status -sb`、`git rev-parse HEAD`、`git worktree list`、`git submodule status` 和 `git rev-list --left-right --count main...origin/main`。保留未推送提交，不重置。核对下表的父子关系，缺失的对象或资产要标明。启动时本地 `main` 是本轮基线，历史版本只作对照。不要把今天的提交数当作下一次启动时的事实。

Record the commands above, retain unpublished commits and check ancestry and assets. Pin the local startup `main` as the new baseline. Recheck counts at startup. Use historical versions only for comparison.

| 对象 / Revision | 用途 / Use |
|---|---|
| `dc13659a00` → `1be7f66c26` | 第二轮固定对照和 release 候选。扩展验证另含 `1f52c95552`、`06640928c1`。 / Fixed control and release candidate. The extended runs used additional revisions. |
| `37cf5edf84` | 冻结的第二轮分支和实机报告。 / Archived round 2 branch and hardware report. |
| `c1253ed882` → `8d90ae21d0` | 前者比固定基线多 560 个提交，后者合入模式分支。重点复核渠道 Shell 同一会话快照与写回、宿主注册及 PID。 / The first contains 560 later commits. The second integrates the mode work. Recheck single-snapshot channel authorization, write suppression, host enrollment and PID handling. |
| `02cd0daac0` → `f2d0323a35` → `85496540c6` | 远端另增 179 个提交，含项目目录、租约隔离和 Zahir 测量。后两者为合并和 Windows 测量脚本兼容修复。 / A separate 179-commit remote delta includes project directories, lease isolation and Zahir measurements. The last two commits merge it and make host load reporting portable. |

把 [第二轮任务及其全部参考资料](2026-12-13-mode-performance-and-size.md)、[已批准设计](../specs/2026-12-13-mode-performance-and-size-design.md)、[计划](../plans/2026-12-13-mode-performance-and-size.md)、[性能报告](../runs/2026-12-13-mode-performance-and-size/README.md)、[基线](../runs/2026-12-13-mode-performance-and-size/baseline.md)、[复现方法](../runs/2026-12-13-mode-performance-and-size/reproduce.md)、[实机与失败记录](../runs/2026-12-13-mode-performance-and-size/pve.md)、[Rust 明细](../runs/2026-12-13-mode-performance-and-size/rust-results.json) 和同目录 16 份压缩数据作为只读证据。沿用原任务的架构、测量、隔离、审批和交付条件。本轮顺序以本文为准。新样本按日期和 SHA 分目录，禁止覆盖旧结果。不要混入 `55e5ca635f` 中已失效的混合二进制样本。

Read the linked assignment and all its references, design, plan, baseline, reports, reproductions, Rust records and 16 compressed datasets. Preserve the original architecture, measurement, isolation, approval and delivery conditions. Follow the order below. Keep new evidence separate by date and SHA. Exclude the mixed-binary samples from `55e5ca635f`.

## 启动约束 / Before implementation

- 先读 [AGENTS.md](../../../AGENTS.md)、[子系统路由](../../reference/SUBSYSTEM_ROUTING.md)、[架构红线](../../reference/REDLINES.md)、[架构](../../reference/ARCHITECTURE.md)、[功能定位 §5.16](../../reference/FEATURE_LOCATOR.md)、[模式系统](../../reference/MODE_SYSTEM.md)、[会话偏好](../../reference/SESSION_KNOBS.md)、[会话服务](../../reference/SESSION_SERVICE.md)、[工作流](../../reference/WORKFLOW_TEMPLATES.md)、[桌面宿主](../../reference/DESKTOP_SHELL.md)、[安全](../../reference/SECURITY.md) 和 [MCP](../../reference/MCP_CAPABILITY.md)。核实链接、现行契约和源码。 / Read these repository, architecture, mode, session, workflow, desktop, security and MCP references and verify the current code.
- 在 `.worktrees/` 下查重并新建独立基线、候选和必要的探针副本。每个写入者独占工作树。图谱、源码快照、构建、实验和文档均隔离。先用 `graphify` 刷新 Aleph、Cordis、pi、deepseek-harness 对应范围，沿第二轮列出的路径和锚点核对当前 SHA、研究资料和源码。记录覆盖缺口，资源不足时定向刷新并以源码验证。 / Create new baseline, candidate and probe trees under `.worktrees/`, one per writer. Refresh relevant graphs in isolated snapshots, check the prior reference paths and revisions, and document gaps and direct source checks.
- 先扫描并复现，提交差距分析、调用时序、至少两种可证伪方案和维持现状的同口径对照，写明反例、代价、停止和回滚条件。先确认方向，再让用户审批书面设计。批准前只做隔离复现、探针和设计。批准后按计划连续执行。 / Reproduce before proposing changes. Compare at least two falsifiable options against the status quo, including costs and stop conditions. Obtain direction and written design approval before production edits. Continue through delivery after approval.

## 依次验收 / Work in this order

### 1. 线上 Auto 分类超时 / Online Auto timeouts

历史 Pi RPC 桥接只测了 3 条合成请求，2 次超时。公告分类首段 2558.69 ms、完成 2615.61 ms，Core 路由 5012 ms 并回退 Chat。加法首段 3428.48 ms、完成 9966.94 ms，另一次 Code 正常。不能从独立计时器推导网络耗时或把桥接等同原生供应商。先检查 [决策](../../../src/gateway/execution_engine/turn_mode.rs) 中上下文读取、`min(deadline, start + 5s)`、取消和超时优先级、[ModeHost](../../../src/capability/mode.rs)、[HTTP](../../../src/providers/http_provider.rs) 与 [桥接夹具](../../../qa/mode_round2/live.py)。

用 `run_id` 和请求标识贯穿排队、上下文、路由预算建立、桥接入队与出队、实际请求发出、首字节、首个非空内容、完整标签、流结束、桥接写回和刷新、Core 读取解析、租约复验、取消或截止决策、执行请求和用户首个有效内容。只在同一时钟域计算单调耗时，标明重叠和误差。以可控分段、延迟结束、边界竞争、取消和迟到响应逐项消融，校准探针。分开固定夹具、获授权的线上桥接和可用的原生供应商。只发合成数据，不记录凭据、原文、仓库、用户历史或工具载荷。若桥接占主导就修正测量归因。不得靠放宽超时、提前接受可能无效的标签或跳过分类达标。

The synthetic bridge had two timeouts in three trials. A Work result completed at 2615.61 ms while Core recorded 5012 ms and used Chat. Trace the full queue, context, deadline, network, stream, bridge flush, Core parse, lease, decision and first useful output path with correlated IDs and per-process monotonic clocks. Separate bridge, fixtures and authorized native providers. Calibrate probes, vary chunk and end timing and test late and cancelled responses. Keep payloads private and preserve timeout and label validation.

### 2. 配对 Shell 撤销 / Paired Shell revocation

先读 [Linux 实机回放](../runs/2026-12-13-shell-pve-replay.md)、[当前授权链](../runs/2026-12-14-shell-authority-live.md)、[后续约束](../runs/2026-12-14-shell-authority-followup.md) 和 [Windows 回执](../runs/2026-12-13-shell-windows-receipt.md)。复用 [Panel 夹具](../../../tests/paired_shell_gateway.rs)、[生命周期](../../../src/sandbox/shell_lifecycle.rs)、[Provider](../../../src/sandbox/provider/mod.rs) 和 [进程注册表](../../../src/builtin_tools/process_registry.rs)。固定消费者正常路径历史 3/3。Panel 两版首批各 16 项失败 13 与 12，含复测共 40 次先拒绝输入再等待 `Killed` 失败。单次 `demote` 看到 `Done(0)`，原因仍待验证。

按实机报告复跑普通路径和全部 16 种变体，含 EOF 撤销、自然退出、断连、忙碌和取消。分别运行 `paired_shell_approval_reaches_fixed_consumer` 与 `paired_panel_queue_reaches_fixed_jq_after_once_approval`。先核对 `--list` 和 `--ignored` 真正选中目标，每个不可逆变体独立进程。保留 `Work` 工具面、当前版本 Sandbox Provider 和真实委派的 systemd 子组。用可控屏障重放竞态，关联同一授权、进程、运行与事件序号，追踪撤销生效、输入拒绝、管道关闭、EOF、取消、终止请求、子进程退出码、回收确认、注册表终态与客户端通知。先确定哪一事件决定终态，再以测试证明拒绝后无新输入、无遗留进程、终态唯一且可观察。区分自然完成、确认终止和结果未知。保留原有拒绝与终态断言，禁止通过改成接受任意终态、延长等待或只查外层退出码消除失败。

Replay all 16 variants under the documented Linux supervisor. Correlate consent, denial, pipe closure, EOF, cancellation, exit, reaping, publication and observation. Use deterministic barriers to test competing orders. Prove that no further input is accepted, no process leaks and only one truthful terminal outcome is observable. Preserve assertions and distinguish natural exit, confirmed termination and unknown outcomes.

### 3. Windows IPC 与 Rust 失败 / Windows IPC and Rust failures

从 `rust-results.json` 的 Windows `runpart0..2` 去重建清单。历史为 21,557 通过、31 失败、41 忽略，20 项涉及 local IPC。先查 [客户端可用性](../../../shared/client/src/local_ipc.rs) 与宿主实际支持范围，再对每项做固定基线、启动 main、候选的单例及分组复现，列明命令、断言、原因和最小回归。分开平台契约、实现缺陷、过期断言、夹具和环境问题。检查 CRLF、路径、权限、资源嵌入、工作目录、监听和退出时序。需要新增 Windows 传输时先提交边界与授权设计。保留不支持场景的明确错误和 Unix 正向测试，禁止只改 `AVAILABLE`、整组跳过或把 Web 当 IPC。

跟进 Debian 其余包、集成、文档和 `test-helpers` 全部失败及忽略项，核对 FFmpeg、Cargo metadata 和初次失败的复跑。重新枚举当前 workspace 和测试目标。分片时核对测试名集合、重复和缺漏。编译 OOM、未运行、忽略、失败、重试通过分列。

Rebuild the 31-case Windows inventory including 20 local IPC failures. Check support contracts, implementation, assertions and environment with isolated and grouped comparisons. Preserve explicit unsupported errors and real Unix coverage. Review all Debian failures and ignored cases. Re-enumerate workspace targets and compare shard inventories by name. Separate build failures, skipped tests and reruns.

### 4. 最新 main 兼容性 / Integration on current main

分别比较固定对照、`c1253ed882` 与 `8d90ae21d0`、`02cd0daac0` 与 `f2d0323a35`、启动 `main` 与最终候选。以同夹具和必要的测试适配单独验证 560 个历史提交、179 个远端提交及之后的增量。重点检查 [目录切换](../runs/2026-12-14-desktop-project-cwd.md)、[租约隔离](../runs/2026-12-14-capability-lease-identity.md)、[跨接口插件实测](../runs/2026-12-10-plugin-tool-cross-interface-pve.md)、[错峰测量](../runs/2026-12-14-zahir-staggered-reads.md)、撤销、旧轮恢复、审批期间换包与工具披露。保留同一 Agent 与会话授权快照，恢复不写回，执行档位只能收紧。

复跑真实模型和网络、Windows 与可行的 Linux release、Desktop IPC、Linux 配对 Shell、插件热替换、跨客户端中断恢复、完整 Rust 清单，补 Panel、TUI、Python、Capability 接线和 `git diff --check`。分别报告原始 1+5 与至少 8 对交替运行，不确定时扩至 16 对。固定二进制并核对 SHA-256、子模块、锁文件和构建参数，防止 `test-helpers` 重链混样。按完整进程配对自举，报告样本数、p50、最近秩 p95、95% 区间、顺序效应、失败和异常值。分别列首轮、后续轮、新会话、固定模式、零次、首次和重复搜索与最终完成时间。历史 Windows release Auto 中位数 88.765→85.235 ms，p95 未确证，首次搜索 6→14 ms。Linux IPC 中位数 138.27→119.27 ms。均需新版本实测。

Use the revision pairs above to isolate each integration delta, especially project directories, leases, tool visibility, recovery and revocation. Repeat the seven extended validations and interface checks. Pin artifacts, replay the original warmup plus five groups and at least eight alternating pairs, extending uncertain results to sixteen. Bootstrap complete process pairs. Report median, nearest-rank p95, confidence intervals, order effects, failures and first-search tradeoffs separately from historical results.

## 可复跑入口 / Reproduction entry points

在新建的候选工作树根目录使用已安装依赖的环境。以下命令仅复算历史样本和执行自检。实机执行、隔离参数、模式中断、双客户端、cron、Shell 变体、分批 Rust 及退出码检查按上面的复现方法和实机记录执行。每次先核对当前 `--help`、可用资产和源码，缺少私有夹具时从仓库脚本重建。 / Run in the new candidate worktree with dependencies available. These checks only replay historical evidence and self-tests. Follow the linked reports for live runs, compare the current CLI and rebuild missing fixtures from source.

```sh
python -m unittest discover -s qa -p 'test*mode*.py'
python -m unittest discover -s qa/project_cwd -p 'test_*.py'
python scripts/capability_wiring_audit.py
git diff --check
cd qa
python -m mode_round2.report ../docs/superpowers/runs/2026-12-13-mode-performance-and-size/release-pairs.jsonl.gz
python -m mode_round2.report ../docs/superpowers/runs/2026-12-13-mode-performance-and-size/pairs.jsonl.gz
```

## 不变量、环境与交付 / Invariants, environment and delivery

- Rust Core 独占状态和授权。动态组合能力走 Capability，保留 Zahir 作用域与租约、薄 Harness 和 R10。Auto 默认，合格新用户轮最多一次模型决策，保留四模式分工、固定偏好、上下文与记忆、附件、取消和可见回退。新任务按声明、显式委派、Chat 选择，不读个人偏好或路由。重试、同轮恢复和迟到输入保留模式与来源。覆盖 cron、团队、工作流、循环、子代理、ACP 和旧记录。模式不授予权限。守住 Code 执行上下文、工具搜索、MCP、审批、沙箱、插件同代语义和多用户隔离。 / Keep Core authority, Capability composition, Zahir leases, thin Harness, mode precedence, recovery provenance, tool and approval boundaries and client isolation.
- 用 [QA](../../../qa/mode_round2/) 和第二轮列出的基准及分类样本，报告分类质量、自然和强制回退、调用、提示和 Schema 字节、工具实际可用性、CPU、内存和规模。同路径 100× 与生产代码减半仍是挑战，耗时用基线除以候选，规模用候选除以基线。统一解析器，列本轮变更并集、首轮固定范围、Core 加共享协议。保留首次搜索代价和负结果。 / Retain both stretch goals, the same parser and three scopes. Show classification quality, calls, real tool availability, bytes, resources, cost transfers and negative results.
- PVE 仅用 SSH 别名 `Debian-test`、`Windows-test`，复用已授权密钥和 known_hosts，严格主机校验及 `IdentitiesOnly=yes`。先核对空间、工具链、缓存、源码、端口和哈希。每个任务独立配置、用户数据、输出和端口。仅清理确认废弃的本任务产物。SSH 用于部署，桌面产品走 RDP。Debian 13 x86_64 用系统工具链和真实 `zou` UID，RDP `10.10.10.34`，按需 Xfce、Xvfb、D-Bus、Openbox、AT-SPI 和 IBus。冲突时隔离网络，禁用 `unshare -Urn`。Windows 用 x64 MSVC，RDP `10.10.10.45`，`Interactive/Limited` 进入已登录 `zou` 的非提权会话，动态确认会话、窗口与前台 PID，保留系统环境。 / Use only these authorized SSH aliases with strict host verification. Isolate fixtures and use the specified real-user desktop sessions. Verify artifacts and process outcomes.
- 每台主机一次一个重构建，先检查内存、提交余量与磁盘。`CARGO_BUILD_JOBS=1`、独立 `CARGO_TARGET_DIR`，按需 `RUST_MIN_STACK=134217728`。SIGKILL 先查 OOM、磁盘和并发。仅选 DeepSeek Flash 系列。 / Serialize heavy builds per host. Check resources and diagnose SIGKILL. Use only Flash variants if selecting DeepSeek.
- 先复现失败，优先用设计、类型、Lint、回归或 CI 阻止复发。只在真并行、专项环境、上下文隔离或独立审阅有收益时使用子代理，主 Agent 验收集成。删除自己的无效实验与死代码。完整差异独立 Code Review，修复后复测。更新 `FEATURE_LOCATOR.md` 和相关 reference，提交脱敏脚本、逐轮数据、哈希、双语文档和本地提交。英文代码注释，简体中文汇报前后表、复现命令、失败与未测项。未获新授权，不改 `main`、合并、推送或触碰其他任务。 / Reproduce failures first, automate prevention, isolate writers, independently review all changes and retest. Deliver local commits, sanitized evidence and bilingual references. Report in Simplified Chinese and leave main and other tasks untouched.
