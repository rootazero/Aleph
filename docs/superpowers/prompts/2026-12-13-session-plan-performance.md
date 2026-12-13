# 会话任务清单第二轮性能优化 / Session checklist performance, round 2

## 从 main 开始 / Start from main

请把本文当作新会话的执行提示词。使用 `superpowers:brainstorming`、`poteto-mode` 和适用的 principle 技能。先用自己的话复述用户遇到的等待、要保护的功能和哪些实测结果会推翻当前假设。按设计、批准、计划、实施、独立审阅、修复和验证流程推进。中文回复，代码注释用英文，仓库文档中英双语。先读 `AGENTS.md`。重大设计变更和不可逆操作先确认。若选用 DeepSeek，只用 Flash 系列。

Treat this document as the next session’s instructions. Use the named skills. Restate the user-visible delay, protected behavior and falsifying observations before starting. Follow design, approval, planning, implementation, independent review, fixes and verification. Read `AGENTS.md`. Reply in Chinese, use English code comments and bilingual docs. Confirm major changes or irreversible actions. Use only Flash if choosing DeepSeek.

**本轮目标**是消除千项清单写入和重连恢复的回退，同时保护日常短清单和消息输入体验。以实测回答新增成本在哪里、能否去掉、改动能否降低用户等待。100 倍性能、代码减半是长期愿景。保留全部功能，按相同路径和统计口径如实报告倍数、净行数及未达项。限定在会话 `scratchpad` 清单。团队任务、子代理调度、Gateway 开关和其他 Capability 优化均不在本轮范围。

**Goal.** Recover 1,000-item write and restore latency without penalizing common short lists or typing. Attribute new costs, test their removal and verify user-visible gains. Measure the 100× speed and half-code aspirations over comparable paths. Preserve all behavior. Scope changes to the session scratchpad, leaving team tasks, scheduling, Gateway configuration and unrelated capabilities alone.

1. 记录 `git status -sb`、`git worktree list --porcelain`、`git rev-parse main`、工具链及机器负载。以启动时本地 `main` 的确切 SHA 为基线 B。所有开发、探针、临时文件和对照实验只在本轮新建的 `.worktrees/` 独立工作树中进行。建议候选 C 用 `codex/session-plan-performance`，基线 B 用 `codex/session-plan-perf-control`。同名已存在时换唯一后缀。各自独立 target 和临时配置。不得修改 main、其他任务的工作树、分支、进程、产物或配置。只提交本轮分支，不合并、不推送、不清理其他工作树。

   Record Git state, exact local main SHA B, toolchain and host load. Create unique isolated worktrees for B and candidate C under `.worktrees/`, using separate build targets and temporary configs. Keep all work there. Leave main, other tasks, configurations and processes untouched. Commit only the task branch. Do not merge or push.
2. 用户授权多代理。仅在真正并行、独立环境、上下文隔离或独立审阅有收益时使用。把测量正确性、持久化与分发审阅、最终独立审阅分开。写入者各用独立工作树，主负责人同时推进不冲突的工作，负责对齐、集成、验收和纠错。性能采样时暂停本轮其他重负载，避免构建争用。不要停止别人进程。

   Delegate only for useful parallelism, specialist isolation, large evidence or independent review. Separate measurement review, persistence and delivery review, and final review. Isolate each writer. The lead integrates and verifies while doing independent work. Avoid competing builds during measurements without stopping anyone else’s tasks.

## 先读资料并核对源码 / References and source checks

- [上次验收和复现命令 / Prior report and commands](../runs/2026-12-13-session-task-capability.md#final-results) · [设计 / Design](../specs/2026-12-13-session-task-capability-design.md) · [实施计划 / Plan](../plans/2026-12-13-session-task-capability.md)。旧版本的前四行窗口和按状态移动已被单行折叠、固定编号替代。 / The final single-line, fixed-number contract supersedes earlier four-row and status-sorted designs.
- [子系统路由 / Routing](../../reference/SUBSYSTEM_ROUTING.md) · [架构红线 / Redlines](../../reference/REDLINES.md) · [功能入口 / Locator](../../reference/FEATURE_LOCATOR.md) · [会话协议 / Wire contract](../../reference/GATEWAY.md#session-checklist) · [显示 / Rendering](../../reference/TRANSCRIPT_RENDERING.md) · [模块化 / Modules](../../research/aleph_modularization_plan.md) · [Capability](../../research/Everything-externally-composable-is-a-Capability.md)。
- 合入 `f11e6a2c03` 后，先读[并发会话与已读回执](../runs/2026-12-12-chat-session-activity.md)和[资源注册与生命周期](../runs/2026-12-12-zahir-provider-granularity.md)。检查 `src/capability/projection_host.rs` 的 `OwnedDelta` 是否保留清单注册，`src/gateway/server/connection/event_admission.rs` 是否同时保护清单与已读回执。在同一版本运行 `qa/chat_session_activity.py` 和清单夹具，区分历史读取新增的会话活动开销与清单开销。跨会话并发发送、未读状态和草稿必须互不干扰。

  After integrating `f11e6a2c03`, review the linked [session activity](../runs/2026-12-12-chat-session-activity.md) and [resource lifecycle](../runs/2026-12-12-zahir-provider-granularity.md) reports. Preserve plan registration via `OwnedDelta` and both delivery checks. Exercise concurrent sends and account receipts on the same build as the checklist fixtures. Separate activity and plan costs in history reads. Protect independent drafts and unread states.
- 先在隔离副本中用 `graphify update . --no-cluster` 刷新任务范围图谱，检查 `graphify-out/` 的版本、文件覆盖及遗漏。参考项目也先刷新相关范围。macOS 从 `/Volumes/TBU4/Github/`，Windows 从 `T:\Github\`，Linux 从 `/home/zou/mnt/macmini/TBU4/` 找 `rpiv-mono` 的 pi/todo、`pi-tasks`、`pi-cc-extensions`、`cordis`、`pi` 的 durable、`deepseek-harness` 的 todo 和 cordis。若缺 `rpiv-mono`，上次用 `https://github.com/juicesharp/rpiv-mono.git` 的 `7c669d0837cd08497dc34c53a7a17fdfa1a949ee`。记录实际版本。按身份与编号、持久化次数、分发与恢复、渲染成本列差异表。图谱用于定位，以代码和实测为准。无需重复整轮 UI 设计。

  Refresh scoped Graphify maps in isolated copies before using them. Check version, coverage and omissions. Compare the listed reference projects against Aleph for identity, numbering, persistence, delivery, recovery and render cost. Record revisions. Verify against source and execution. Preserve the approved UI.

## 历史对照 / Historical controls

原版 A 为 `f43154b5c9`，上轮最终生产代码 `1cbf32c145`，验收提交 `726e81d2e8`。B 可能已包含其他合并。先检查 `git diff 726e81d2e8..main` 涉及路径。需要 A 时另建专用只读对照树。A 只衡量历史差距，B 与 C 才决定新改动的效果。上次本机归档位于主仓库 `target/session-task-20261213-726e81d2e8/task-capability-chat/target/investigation/`。从该树的归档根执行 `shasum -a 256 -c target/investigation/delivery.sha256`。归档不随 Git 分发，缺失时按报告重测。所有新证据写入本轮候选树的 `target/investigation/`。

A is the pre-feature revision. Verify how B differs from the prior delivery before measuring. Use an isolated historical control for A if needed. Use B versus C to decide whether to keep a change. Archived local evidence is optional and untracked. Verify its manifest from the archived task root or reproduce it. Write fresh evidence only under C.

合并提交 `b681aa34b4` 的功能复验使用本机开发构建，验收脚本修正见 `5bcca3f333`。Core 选测 440 项、清单专项 78 项、NSH Panel 725 项、客户端 79 项均通过。逐名确认旧 Panel 四项和客户端语音超时用例本次都通过。下轮以新测 B 为准，复发时保留日志并对照，不预先豁免。合并后尚未重测 release 性能，下表仅属于合并前的历史版本。

Functional checks on merge `b681aa34b4` used local development builds with the fixture fix in `5bcca3f333`. All 440 selected Core tests, 78 checklist checks, 725 NSH Panel tests and 79 client tests passed, including the four previous Panel failures and the voice timeout case. Rebaseline B and investigate recurrences. Release performance after integration remains unmeasured. The following table predates the merge.

| 上次同轮 p95 / Previous matched p95 | A | 上轮最终 / Prior final | 胜组 / Wins |
|---|---:|---:|---:|
| 千项写入 / Write 1,000 | 50.464 ms | 56.508 ms | 1/6 |
| 千项重连历史 / Restore 1,000 | 3.568 ms | 3.917 ms | 1/6 |
| 终端启动到可见 / Launch to row | 52.654 ms | 58.600 ms | 6/10 |
| 远程提交到可见 / Submit to row | 427.262 ms | 428.753 ms | 7/10 |

上轮最后 360 个观测零错误。更早的 `cf8b435c17` 有 19,200 个混合观测，八种输入同时测，候选先跑写入胜 36/40，后跑胜 4/40。不能跨轮混算，也不能拿千项全完成缓存选行的 328 → 1 ns 代表端到端收益，重建加选行曾需 1,989 ns。上轮固定 76 个路径生产代码 43,929 → 45,292 行，含注释和空行。

The final 360 observations had zero errors. The earlier 19,200 mixed observations showed strong ordering bias across eight concurrent workloads. Separate those runs, cached selection, reconstruction and end-to-end timing. The previous source count includes comments and blanks on 76 fixed paths.

## 实验顺序 / Experiment sequence

1. **先验证测量。** 读 [measure.py](../../../qa/session_plan/measure.py)、[run.py](../../../qa/session_plan/run.py)、[terminal_latency.py](../../../qa/session_plan/terminal_latency.py) 和 [selection_probe.rs](../../../qa/session_plan/selection_probe.rs)。先做相同实现的 B/B 空对照，验证独立进程、预热、启动顺序、配对完整性、输入和写后历史一致。区分首次与重复写、无变化与实际变化。检查千项回执是否发生转存，并量化事件与历史的实际字节。写入窗口是匹配的 `stream.tool_start` 至 `stream.tool_end`，现有字节数只含结束载荷。重连含新建 WS、连接、历史读取、解码及核验。另测提交到真实界面可见的时间。

   **Validate the harness.** Run identical B/B controls with independent processes. Check warm-up, order, pairing, matched inputs, first and repeated writes, actual edits, history equality and large payload storage. Measure bytes beyond the end receipt. Distinguish tool duration, reconnect plus decode, and user-visible latency.
2. **逐段定位。** 沿 `src/builtin_tools/scratchpad.rs` 的 `resolve_plan_items`、`scratchpad/commit.rs`、`scratchpad_registry.rs`、`src/memory/scratchpad/manager.rs` 和 `manager/numbering.rs` 追踪。分开测会话与路径锁等待和持有、文件读与 Markdown 解析、重复标题匹配和编号、格式化、原子写、绑定提交与 `owners`、快照转换。再看 `src/builtin_tools/scratchpad/version.rs` 的 `record`、`read_committed`，`src/gateway/handlers/chat.rs`、`src/gateway/execution_engine/event_drain.rs`、`src/gateway/server/connection/` 的事件复制、序列化、投递和历史恢复。记录调用次数、耗时、分配与字节，区分并行与嵌套阶段。对比探针开关的扰动。默认生产路径不保留额外日志或计时开销。

   **Attribute cost.** Trace the paths above from resolution through locks, file parsing, identity matching, formatting, durable commit, owner lookup, DTO creation, versioning, delivery and restore. Measure call counts, duration, allocations and bytes. Separate overlapping work. Quantify instrumentation overhead and remove it from normal production builds.
3. **一次验证一个改动。** 优先验证能否复用同一次提交中已经解析且与落盘内容完全一致的结果，减少重复解析、深拷贝和序列化。若热点在目录查找，先证明成本随绑定数增长并覆盖同目录别名。若在传输或转存，先证明各载荷路径的占比。把相同输入、重名、旧 Markdown、长 Unicode、共享目录多会话、慢订阅者、漏事件和并发实际写作为反例。先复用现有设施，避免另建权威状态。每个候选独立提交，未达预先确定的门槛就撤回该候选，保留复现与反证。

   **Change one variable.** Test reuse of exact committed parse results and reduction of copies or serialization only where measured. Check owner-count scaling and aliases, or transport and storage shares if implicated. Try adversarial inputs and slow or missing consumers. Reuse infrastructure, isolate candidates and withdraw unsupported changes while retaining evidence.
4. **对照和判定。** 先单独测 1,000 项，再测 0、1、4、5、100、1,000、全完成及仅目标。按 AB/BA 等量交错并分层列结果。使用相同 release 配置、依赖、临时数据、机器与负载。建议正式千项至少 20 对、每侧每对 30 次，重复独立批次。基于 B/B 噪声预先确定可接受差异。报告 p50、p95、p99、配对差、先后手胜组、错误和样本数，按对估计不确定性。样本不足时明确尾部限制。混跑作为压力补充。只有千项两条路径相对 B 的改善能复现，且短清单、尾延迟、输入和资源成本没有可重复的实质退化，才能宣称本轮目标达成。是否恢复到 A 另行报告。局部收益单列，未证实的优化不留在生产路径。

   **Compare and decide.** Start with isolated 1,000-item pairs and then cover all eight cases. Balance and stratify AB/BA with identical release settings and independent batches. Suggested confirmation uses at least 20 pairs of 30 trials per side. Predeclare tolerances from B/B. Report percentiles, paired differences, order wins, errors, counts and pair-level uncertainty. Check short lists, tail behavior, input latency and resource costs. Report recovery versus A separately. Distinguish partial gains from complete recovery.

## 不变量和验收 / Invariants and acceptance

- Rust Core 唯一持有应用状态和授权。`aleph/chat/plan` 可发现，只有绑定会话的授权运行通过 `scratchpad` 写。客户端只发现、读取、订阅、局部展开。先订阅 `chat.plan.changed` 再读 `chat.history`。保持 `plan_stamp`、实例与会话版本、提交后完整发布、终态和旧协议回退、删除再建、重启、撤权及出队复核。清空时事件和历史为 `null`，旧终态保持显式空清单。不得以跳过落盘、提前返回、弱化审批或权限、减少载荷语义、放宽限流换取数字。

  Core owns state and authorization. Preserve discovery, bound writes, subscribe-before-read, stamped post-commit delivery, legacy fallback, deletion and reuse, restart and delivery-time authorization. Preserve clear semantics, durability, approvals, payload semantics and rate limits.
- 保留 Markdown、笔记、审批、提示与压缩、停机校验、零基工具索引、重名匹配、旧文件首次实质编辑补号、已完成与进行中的 `...`。删除不复用编号，明确清空才重置。保留失败回滚、取消、共享路径隔离和同键重新获准或 `/todo retry` 后恢复。禁止旧回复恢复被删清单。

  Preserve the existing file format, notes, approval, prompt, compaction, stop checks, zero-based tool index, duplicate matching, legacy migration and ellipses. Never reuse numbers before explicit clear. Protect rollback, cancellation, shared paths and same-key recovery against stale replies.
- Panel Chat 与 TUI 输入框上方默认单行 `1/7 ◐ #2 Check 2 6 more`。多项执行取最小编号，无活动时全部计入 more，仅一项活动不显示 0 more。展开按固定编号升序，`✓ ◐ ○`，追加接历史最大编号，保留滚动、键鼠、窄屏、中英文、草稿和仅目标显示。共享逻辑见 `shared/protocol/src/plan.rs`、`shared/ui_logic/src/session_plan.rs`、`shared/ui_logic/src/transcript/chat_panel.rs`、`interfaces/panel/modules/Chat.tsx`、`interfaces/panel/modules/chat/Activity.tsx`、`interfaces/tui/src/tui/widgets/tasks_panel.rs`。

  Preserve the single collapsed row, lowest active number, correct hidden count, fixed numeric expansion, append numbering, scrolling, keyboard and mouse, narrow screens, both languages, drafts and objective-only rendering. Use the existing shared model.
- 开发与验证并行启用同一 Core 的 Desktop IPC 和独立 Gateway。本机原生 Panel 经 Desktop IPC 启动运行，Web 与远程 TUI 经网络。真实运行 `live`、`views`、`deletion.py`、`recovery.py` 和 handoff、deny、floor。核查 IPC 与 Gateway 6 → 7 → 0、成员与拒绝连接、重连、重启、丢终态及输入保留。锁屏可先用 `web-tui` 对照，解锁后仍须补原生。合入复测时，旧 `views.py` 在首次清单事件后停读 IPC，延迟 8 秒再追加可复现帧头声明 182 字节、正文读到 0 字节。保留逐轮读完清单事件和同版终态的检查。另一次 macOS 窗口激活超时后复跑通过。记录异常出现率和阶段，重现时先保留帧长度、时序和脱敏错误证据，禁止用静默重试掩盖。

  Always exercise Desktop IPC and independently enabled network Gateway on one Core. Verify native desktop, Web and TUI concurrently, including membership, rejection, missing terminals, restart, recovery and drafts. Run the real fixtures. A locked-screen Web check cannot establish native success. The earlier fixture stopped reading after the first plan event. An eight-second pause reproduced a 182-byte header declaration with zero payload bytes read. Drain and check the matching terminal and plan before UI waits. A separate macOS window activation timeout passed on rerun. Preserve sanitized timing and frame evidence on recurrence.

### 起步命令 / Starting commands

从候选树运行。将 `BASE` 改成实际独立基线树。先检查脚本参数、依赖和当前仓库命令。原生与 Web 构建、辅助工具、浏览器、tmux 和 handoff 环境见[复现章节](../runs/2026-12-13-session-task-capability.md)。各次实验使用新的输出目录。

Run from C with the real baseline path. Check current script options, dependencies and build instructions. Use separate output directories. See the linked report for native and Web prerequisites.

```bash
set -euo pipefail
BASE=../session-plan-perf-control
OUT="target/investigation/round2-$(date +%Y%m%d-%H%M%S)"
mkdir -p "$OUT"
for repo in "$BASE" .; do
  (cd "$repo" && cargo build --locked --release -p alephcore --bin aleph-server -p aleph-tui --bin aleph-tui)
done
# Run B/B first. Each side starts its own process with a separate temporary root.
python3 -B qa/session_plan/measure.py --base "$BASE" --candidate "$BASE" --gateway-case 1000 --pairs 6 --trials 10 --out "$OUT/control-bb"
# Inspect order effects and predeclare the noise tolerance before testing changes.
python3 -B qa/session_plan/measure.py --base "$BASE" --candidate . --gateway-case 1000 --pairs 6 --trials 10 --out "$OUT/isolated"
# Repeat the confirmation in a fresh output directory for each independent batch.
python3 -B qa/session_plan/measure.py --base "$BASE" --candidate . --gateway-case 1000 --pairs 20 --trials 30 --out "$OUT/confirm"
python3 -B qa/session_plan/measure.py --base "$BASE" --candidate . --out "$OUT/mixed"
python3 -B qa/session_plan/terminal_latency.py --base "$BASE" --candidate . --out "$OUT/terminal"
bash qa/session_plan/check.sh
SESSION_PLAN_SERVER=target/release/aleph-server SESSION_PLAN_RELEASE_TEST=1 python3 -B -m unittest discover -s qa/session_plan -p 'test_*.py'
python3 -B qa/session_plan/run.py --case live --root . --out "$OUT/live"
# Use a short temporary path for the macOS Desktop IPC socket.
TMPDIR=/tmp python3 -B qa/chat_session_activity.py target/release/aleph-server "$OUT/activity"
python3 -B qa/session_plan/deletion.py --server target/release/aleph-server
python3 -B qa/session_plan/recovery.py --server target/release/aleph-server --tui target/release/aleph-tui --out "$OUT/recovery"
NODE_PATH="$PWD/target/view-tools/node_modules" python3 -B qa/session_plan/run.py --case views --root . --out "$OUT/views"
```

每个缺陷先复现，再优先用设计和类型消除错误，其次用 lint、行为回归、脚本与 CI 固化，检查零命中。复跑受影响的 Core、协议、共享 UI、客户端、TUI、Panel、原生与 Web 套件。校对索引和参考文档，以现役代码为准并说明差异。交付双语报告、前后表、可运行脚本、原始样本、日志、截图、校验清单、独立审阅结论和提交 SHA。不要提交本机原始数据。检查 `git diff --check` 和干净状态，说明保留或撤回了什么、剩余风险和未验证平台。

Reproduce failures before fixing. Prefer design and type guarantees, then lint, behavioral tests, scripts and CI with nonzero test counts. Rebaseline prior failures and run affected suites. Reconcile reference docs with code. Deliver a bilingual report, before/after tables, runnable scripts, local raw evidence and checksums, independent review and commit IDs. Keep raw data out of Git. Verify diffs and cleanliness, explaining retained or reverted changes, risks and platform gaps.
