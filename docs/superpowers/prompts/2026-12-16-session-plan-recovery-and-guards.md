# 会话清单第四轮 · 恢复一致性、快速重启和验收门禁 / Session checklist round four

/skill:brainstorming

请从重启会话时最新的 Aleph `main` 开始，使用 superpowers:brainstorming、poteto-mode 和适用的 principle 技能。先用自己的话说明用户何时在等、谁拥有状态、哪些行为必须保留、哪些实测能推翻假设。按设计、独立审阅、用户批准、实施计划、确认、逐项实施、独立复审、修复和验证推进。先读 `AGENTS.md`。中文回复，代码注释英文，本任务设计、计划和报告中英双语。重大变更、扩大范围及不可逆操作先确认。若用 DeepSeek 只用 Flash。允许有独立价值的并行审阅和隔离任务，子代理用 GPT-6.3-Astra，thinking medium。写入者各用独立工作树，主负责人核实结果。审阅超时保留记录并补审。长任务给出实际阶段、分母、最近进度与预计剩余，不长时间静默。

Start from current main. Explain user waits, invariants and falsifiers before design. Obtain design approval and plan confirmation, then implement and independently review each change. Keep writers isolated. Use the language, model and reporting requirements above. Record failed reviews and repeat them independently.

## 起点与证据 / Starting point and evidence

- 在主仓库记录 `git status -sb`、`git worktree list --porcelain`、`git rev-parse main`。仅获取远端 main，先审阅分歧，有未整合变化先说明影响。不要自行修改 main、他人的树、分支、进程或缓存。确认本地已含最新主线后冻结完整 SHA 为新 B。核对 `git diff 03f3727932..main`、`git diff ace7f12d0d..main`、`git log --first-parent --oneline ace7f12d0d..main` 和下列提交可达性。任何后续主线漂移另列。
- 历史 A `f43154b5c9`，第二轮 `c02a98b31f`，第三轮冻结 B `6b6dfe0374`，功能验收 `d73c8be220`，验证构建 `595e8c895e`，仅措辞修订后 `03f3727932`。第三轮清单分支生产改动为零。独立活动修复 `cb3d4e9e49`，本地合入点 `c92c069c3b` 和 `01e45f0ac3`。整合提交 `0cec11204a` 修正 `Ok(mut page)` 对应的探针上下文，并在 `check.sh` 检查两份补丁。旧探针只与原基线配对，新实验重建并重新记录哈希。合并前最新远端为 `ace7f12d0d`。主线静态检查更新 `9fdc9c0fec`。不要把这些版本当成新 B。
- 从 B 新建 `.worktrees/session-plan-r4-{control,delivery,probe}` 和唯一同名任务分支，撞名加唯一后缀。各树独立 target、临时目录、配置、数据、依赖、端口、服务和忽略的证据目录。macOS IPC 用用户所有、0700、短的可信私有路径，参考 `qa/ipc_profile.py`。记录 OS、硬件、负载、内存压力、磁盘、编译器、Python、websockets、SQLite、Node、NSH、锁文件、子模块、构建参数及实际二进制摘要。先生成 Panel bundle，使用与锁定依赖匹配的私有 CLI，第三轮为 nsh 0.8.0 (9a8afff)，系统曾变成 0.10.0。不要替换系统安装。只提本轮本地分支，不合并、不推送。若另获授权在 Debian-test 或 Windows-test 测试，先登记专属目录、缓存、单文件与进程，结束逐项清理核验。
- 整合阶段主仓库 `target/debug/deps` 曾在编译期间消失，原因未确认。先检查空间和并发清理，关键数据在非构建目录实时保存。`provenance.py`、`run.py` 依赖每树 `target` 的固定布局。改用自定义路径时先核对所有读取者，不能只改 Cargo 的输出目录。
- 本机归档相对主仓库 `.superpowers/recovered/session-plan-20261216-03f3727932/round3/`。只读执行 `shasum -a 256 -c discovery-final.sha256`（6,057 项），在 `run.ZUf6XYVt/` 验证 `SHA256SUMS` 的 SHA-256 为 `cc1a436b58853a405b08f95b3ab2dc4560ff32fb6613acb7254bfd3e4c6f457c` 后执行 `shasum -a 256 -c SHA256SUMS`（129,554 项）。重点看 `c-gap1/`、`t6.sha256`、`acceptance.*/acceptance.json`、`short-paired/`、`depsD1.log`、`static3-*/result.log`、`act-live2/`、`t8b/`、`final-recompute8.log`、`partial8.py`、`history-final{1,2}/`、`read-only-reviews/`。旧脚本有历史绝对路径，仅在隔离副本适配。第二轮归档 `.superpowers/recovered/session-plan-20261214-c02a98b31f/` 按第三轮设计复核。缺证据就重采并标明不可比。

Freeze the actual main SHA, check ancestry and drift, and isolate baseline, delivery and probes. Keep archives read-only. Verify both manifests before replay. Never pool prior samples with new measurements. Commit only to new local task branches.

## 必读资料 / Required reading

先读三轮 `docs/superpowers/` 下的以下文件。继承其中仍适用的全部不变量、验收矩阵、具名回归、反例、统计设计、命令和交付要求。本轮优先处理下面四项。旧四行窗口、按状态移动和第二轮已撤回的 Markdown 候选均不恢复。

- [初始设计](../specs/2026-12-13-session-task-capability-design.md) · [计划](../plans/2026-12-13-session-task-capability.md) · [验收](../runs/2026-12-13-session-task-capability.md)
- [第二轮提示](2026-12-13-session-plan-performance.md) · [设计](../specs/2026-12-13-session-plan-performance-design.md) · [计划](../plans/2026-12-13-session-plan-performance.md) · [实测](../runs/2026-12-13-session-plan-performance.md)
- [第三轮设计与全部门槛](../specs/2026-12-14-session-plan-spill-performance-design.md) · [实施计划与命令](../plans/2026-12-14-session-plan-spill-performance.md) · [实测、失败与复算](../runs/2026-12-14-session-plan-spill-performance.md)
- [会话活动](../runs/2026-12-12-chat-session-activity.md) · [发现粒度](../runs/2026-12-12-zahir-provider-granularity.md) · [授权与投递](../runs/2026-12-13-zahir-provider-pass3.md)
- [子系统路由](../../reference/SUBSYSTEM_ROUTING.md) · [红线](../../reference/REDLINES.md) · [功能定位](../../reference/FEATURE_LOCATOR.md) · [Gateway 清单契约](../../reference/GATEWAY.md#session-checklist) · [渲染](../../reference/TRANSCRIPT_RENDERING.md) · [模块化](../../research/aleph_modularization_plan.md) · [Capability](../../research/Everything-externally-composable-is-a-Capability.md)

在隔离树先用 graphify 更新相关图谱，记录覆盖和遗漏，源码逐项确认。参照第三轮固定版本的 rpiv-mono、pi-tasks、pi-cc-extensions、cordis、pi durable、deepseek-harness，比对提交关联、断线恢复、订阅与启动请求。参考项目只读，缺失记录清楚。

Read the linked contracts, all three rounds and adjacent activity and authorization reports. Inherit applicable tests, thresholds and deliverables. Refresh scoped graphs in isolation and verify findings against source.

## 四项阻塞，依次验收 / Four required outcomes

### 1. 漏事件后的终态恢复 / Terminal recovery after a dropped event

第三轮 B 和交付树同轮 4→1,000 项，事件和历史到 revision 2，终态仍携带 revision 1 的四项。正常投递界面正确但终态错误。单独丢掉第二版事件，真实 TUI 三秒仍显示四项，重启才恢复。先复现失败，再追踪 `src/builtin_tools/scratchpad/{commit,version}.rs`、`src/tools/result_processing.rs`、`src/gateway/execution_engine/event_drain.rs`、`src/gateway/handlers/chat.rs`、`shared/protocol/src/plan.rs` 和 `shared/ui_logic/src/session_plan.rs`。对照提交、转存前后回执、事件、终态和首次历史的 session、run、调用、实例、版本与完整内容。验证转存后无法解析快照是否让旧快照继续被选用。

比较在本次运行内传递已验证提交结果与受版本约束的权威重读，明确并发、取消、失败、内存和协议代价。不能误用另一运行较新的清单。终态只关联本轮有效提交，snapshot 与 stamp 成对，拒绝陈旧值。缺字段不清空，显式清空和旧空快照保持兼容。不得靠重启、无界轮询、预读、盲目重试或无条件选最新掩盖。补最小红绿测试，并在正常和精确丢帧两侧验证终态及真实 UI 不重启即恢复，保留三秒观察点和首次正确可见区间。覆盖 4→5、4→清空、1,000→清空、相同重写、并发交错、别名、慢订阅者、乱序、撤权重授权、删除再建、重连、旧回复和 `/todo retry`。

Reproduce the stale terminal with and without a dropped revision. Bind recovery to the exact authorized run and commit. Prove terminal and visible state converge without restarting, including explicit clears, omissions, concurrent writers and revocation.

### 2. Panel 快速重启限流 / Immediate Panel relaunch

原生和 Web，各 6 和 1,000 项，立即重启 4/4 失败，独立等待 61 秒后 4/4 通过。逐调用记录启动、发现、订阅、历史、活动、重复挂载、连接生命周期、服务端拒绝类别和重试提示。核实 `src/gateway/rate_limiter.rs` 当前配置和实际计数范围。检查 Panel 启动请求和夹具自身消耗，隔离同一 Core 正常使用、重启、并发窗口、撤权及真实超额。先证明原因再选去重、合并或生命周期修复，不放宽限额、移除授权或规避限流。默认配置四格立即重启均须恢复正确行，61 秒组只作独立对照。保留真实超额拒绝、错误提示、输入、草稿、跨会话未读和权限隔离。

Measure actual startup RPCs and fixture overhead for both clients and sizes. Require immediate recovery in all four cells under unchanged limits. Keep delayed controls separate and verify genuine excess requests still fail.

### 3. 完整 Core 验收 / Full Core acceptance

原 B 22,043 通过、24 失败、45 忽略，交付树 22,050 通过、23 失败、45 忽略，23 项均见于 B。原二进制短私有目录串行逐名两侧均 19/24 通过。独立活动树补齐锁定 plugins、skills 后 60/60 含其中四项，静态检查在 `9fdc9c0fec` 后提取复验通过。上述复测不能替代整库。以新 B 和最终交付树各自锁定的递归子模块和同口径环境运行完整 Core。按原清单逐名核对，并做目录长度、共享环境变量、并行度、缺失依赖对照，保留所有首次失败和零命中。测试夹具与生产缺陷分开，跨范围修复先确认。要求整库零失败并列忽略项。同步回归 `cb3d4e9e49` 的直接命令首屏活动关联、缺行、错序、冲突标记、旧日志、分页、已读授权和重启。`qa/chat_session_activity.py` 两侧各至少五次独立首次断言，保留旧 B/C 的 3/5、1/5 失败和独立 debug 5/5 通过，不静默重试。

整合回归补充：`84ac4d37c2` 对齐主线扩展后的 `cwd_command_current_plan_and_reconnect_denials_clear_but_timeouts_retain` 完整用例名。整合 debug 实服首组 4/5 完成，首次在 `qa/gateway_network_live.py` 的 `stop_core` 等待 10 秒超时，未进入重启段，第二次另有 HTTP 连接重置。相同二进制独立组 5/5 完成。见上述归档 `round3/` 的上级目录中 `live3.log`、`m3-1.log`、`m3-2.log`、`act4.log` 和 `m4-*/activity.json`。复核停机、首读和重启三个阶段，区分退出等待与旧的即时读断言失败，保留首次分母。

Rerun the entire Core suite with pinned submodules and short trusted private roots on both trees. Reconcile each historical failure by name and retain all attempts. Verify activity acknowledgement and restart independently. A filtered rerun cannot certify the full suite.

### 4. 正式性能保护门槛 / Formal performance qualification

普通保护组 49/50 批，127,200 完整阶段。`1000-search_changed-middle` 第 0 批第 14 对第二侧 trial 18 后超时，1,778 条、缺 622。分配组 47/50 批，122,400 完整阶段。`1000-matched_first-first_read` 两批分别在 589、1,907 条后缺独立种子对话，`1-first-legacy` 首批 2,125 条后超时并有清理超时。合计保留 6,399 条部分记录、缺 3,201。旧版前缀失败另列。先用最小夹具重现并定位种子发布、历史可见性、时限、服务生命周期与检索阶段。补独立 CLI 前缀失败、失败帧与错误数、整组缺失、重复身份、零命中、错序和跨构建复用反例。不能只加超时、抽换失败、删场景或混算旧数据。

先做短试点和耗时、磁盘预算，再冻结驱动与参数，独立完整重跑普通和分配 B/B，千项 legacy 和真实无预读 first_read 分开。正式保护组两侧均 `--full-guards`，不带 `--scenario`，计数版另用 `--allocation-only`。按第三轮设计复核 25 个场景、每路径至少两批、每批四组独立进程各五对、每对每侧至少 30 次、预热和 AB/BA 双顺序平衡。最近秩 p50/p95/p99，分层配对 bootstrap 10,000 次、种子 20261213、双侧 95% 区间，留一组检查。两批匹配 B/B 区间端点绝对值最大值为各指标 ε。预注册后每次只测一个候选。两批主指标上界均低于 −ε，各启动与执行顺序中位数为负、留一组不反向。保护项两批下界均超过 +ε 判实质退化。精度不足按原设计另做等量独立批，仍不确定则撤回未经证明的性能改动。正确性修复与性能候选分开提交、分开判定。驱动、环境或形状变化重校准。

检查 `result.json`、原始日志、分母、哈希和 `audit.py` 独立复算。完整两组各 50/50 批才具备原设计校准资格。保护短清单、输入回显、提交到可见、重连到可见、同步首查、p99、CPU、分配、峰值内存与 I/O。真首读不得预读，UI 用最后未命中到首次正确帧的区间。正式收益须同时支持千项写入、重连、真实首次恢复和真实界面。第三轮编号增量 2.079–2.484 ms 为诊断窗口，不能等同用户等待。百倍与代码减半只是长期愿景。保留负结果，未达门槛不宣称收益。

Diagnose the four incomplete batches, add failure-preserving regressions and recalibrate production and allocation controls from scratch. Match the full design and independently replay raw samples. Never replace failed trials or certify gains from partial results. Separate correctness fixes from optional performance candidates.

## 约束与起步验收 / Invariants and checks

Rust Core 唯一权威，动态能力沿 Capability 契约。保留 `aleph/chat/plan`、绑定运行、发现与实际访问权之分、出队复核、先订阅后读历史、提交后发布、原子写、备份、回滚、零基工具索引、稳定编号、重复标题、旧 Markdown 补号和仅明确清空重置。保留完整转存、双 FTS 同步索引、分块、排名、来源、epoch、配额、超限和失败回退。真实 `ctx_search` 覆盖首中尾、Unicode、跨块、重试、清空和隔离。Panel 与 TUI 单行折叠、最小活动编号、升序展开、键鼠、窄屏、多语言、草稿、快捷键和斜杠命令一致。禁止第二份权威状态、放宽权限、删索引或转移等待。团队任务、子代理调度、通用索引重构及无关能力不在范围。

以下在各自隔离树执行，先核对 `--help` 和第三轮命令，准备匹配的原生与 Web 构建、Playwright、tmux、Swift 和同一 Core 的 IPC 与独立 Gateway。服务端和 TUI 构建身份必须可追溯。每次换新 `$O`，诊断、校准和候选分阶段审阅，不直接串跑正式实验。

```bash
set -euo pipefail
Q=qa/session_plan
export CARGO_TARGET_DIR="$PWD/target"
export TMPDIR=$(mktemp -d /private/tmp/aleph4.XXXXXX)
export ALEPH_HOME="$TMPDIR/home"
mkdir -m 700 "$ALEPH_HOME"
mkdir -p "$PWD/.superpowers"
O=$(mktemp -d "$PWD/.superpowers/r4.XXXXXX")
git check-ignore -q "$O/evidence"
git submodule update --init --recursive
cargo test --locked -p alephcore --lib -- --test-threads=4
bash "$Q/check.sh"
python3 -B "$Q/provenance.py" .
S="$PWD/target/release/aleph-server"
T="$PWD/target/release/aleph-tui"
SESSION_PLAN_SERVER="$S" SESSION_PLAN_TUI="$T" SESSION_PLAN_RELEASE_TEST=1 python3 -B -m unittest discover -s "$Q" -p 'test_*.py'
python3 -B "$Q/spill_gap.py" --server "$S" --tui "$T" --out "$O/gap"
python3 -B "$Q/search_live.py" --server "$S" --out "$O/search"
python3 -B "$Q/deletion.py" --server "$S"
python3 -B "$Q/recovery.py" --server "$S" --tui "$T" --out "$O/recovery"
python3 -B qa/chat_session_activity.py "$S" "$O/activity-1"
for mode in live web-tui views; do python3 -B "$Q/run.py" --case "$mode" --root . --out "$O/$mode"; done
for client in native web; do for n in 6 1000; do for delay in 0 61; do
  python3 -B "$Q/run.py" --case panel-timing --root . --client "$client" --items "$n" --relaunch-delay "$delay" --out "$O/$client-$n-$delay"
done; done; done
```

从 `qa/session_plan/` 核对 `payload.py`、`diagnose.py`、`factorial.py`、`stages.py`、`terminal_latency.py`、`paired.py`、`experiment.py`、`audit.py`、`linecount.py` 和关联反例。`--mode control` 两侧指向同一 B 构建，以不同目录保存 `--scenario 1000-first-legacy`、`--scenario 1000-first-first_read`、`--full-guards`、计数构建的 `--full-guards --allocation-only`。候选用 `--mode candidate --primary both`、独立的 `--base`、`--candidate`、对应的 `--control` 和全新 `--out`。核对构建身份、`primary_pass`、`qualified_timing`、`failed`、`regressions` 和各独立保护结论。

以上是入口示例。首次失败留原位，独立项目继续，实际矩阵用预登记的逐格退出码和日志，不让早退漏跑。补 `qa/plan_handoff/run.sh` 的 handoff、deny、floor，完整协议、共享 UI、客户端、TUI、原生、Web、Panel 套件及第三轮报告逐名列出的四项 Panel 与一项语音回归。保留 IPC 短帧、连接重置、截图和窗口失败。不得混用诊断和正式计时。

交付设计、计划、报告、可复现脚本、CI 反例、独立审阅与处置、四项逐项通过/失败/未验证表、固定 76 路径和实际变更分类行数、分阶段数据与原始失败分母、SHA-256 清单及工作树状态。原始数据放在受保护的非构建目录并备份，不进 Git。最后给出提交、证据路径、未验证平台和剩余风险。

Preserve Core authority, authorization, stable numbering, synchronous retrieval and both clients. Run every cell independently even after failures. Deliver the design, plan, evidence, tests, independent reviews, line counts, hashes, outstanding risks and a separate verdict for each blocker.
