# Research 模式交付记录 / Research mode verification

2026-12-15 · `feat/research-mode` · [设计](../specs/2026-12-15-research-mode-design.md) · [计划](../plans/2026-12-15-research-mode.md) · [入口](../../reference/MODE_SYSTEM.md#research)

## 2026-12-17 合入前验收 / Pre-merge verification

实测提交 `f7bad638680b476f2de1dd50e65b2cda20579819` 已包含本地 `main` 的 `d5331f6a68aa3da65ed94f3cb91249d1ba4b0eee`。以下结果覆盖 Linux Core 和脚本化客户端。后文的界面与性能测量保留原始版本。 / The tested commit includes the local main revision above. These results cover Linux Core and scripted clients. UI and performance measurements below retain their original revisions.

| 检查 / Check | 结果 / Result |
|---|---|
| aleph-server | 72 min 18 s · 42 warnings · SHA-256 `0dd42dfe70eb92ab8da8a7922a4fc66ac5dffe66ef039b724e24b80564344518` |
| alephcore --lib | 201 min 16 s build · 372.38 s run · 22,507 passed · 0 failed · 47 ignored · 0 filtered |
| Desktop IPC + Gateway WebSocket | 11/11 · Research × 9, Auto, Workflow · Python fixtures 11 + 5 |

首轮在旧基线上运行，22,499 通过、1 失败、47 忽略。侧会话增量读取前的隐私查询只执行 `SELECT EXISTS`。`65f8db6d18` 将该调用补入测试清单，保留唯一写回路径断言。同步主线新增 7 项测试。最终全量通过后，又单独复跑侧会话和注册表大小检查，2/2 通过。 / The first run had one failure. The test census now includes the read-only privacy query and still enforces a single write path. Main added seven tests. The side-session guard and registry size check also passed a separate rerun.

实服测试使用同一服务和配套 Sandbox、Subagents。两轮并发修改各有一次成功，跨会话拒绝 2 次，关闭网络后 IPC 继续可用。批准后仅发出确认的查询，拒绝和历史恢复各发出 0 次。实验报告显示均值 10 和 8，输入隔离未经验证，状态为部分完成，无胜者。 / Both concurrent edits produced a single winner per race. Two cross-session requests were rejected and IPC remained usable after network shutdown. Only the approved query was sent. Denial and history recovery sent none. The experiment reported means of 10 and 8 with partial status and no winner because input isolation was unverified.

执行 `cargo build --locked --release -j1 -p alephcore --bin aleph-server` 和 `cargo test --locked --release -j1 -p alephcore --lib --no-run`，在隔离 HOME 中运行测试程序 `--test-threads=2 --quiet`。关闭 LTO、调试信息和增量编译，依赖使用优化级别 1 和 128 个代码生成单元。KVM 内的 Core 和服务端使用级别 0 和 512 个单元。宿主进程组上限 7 GiB，峰值 6,083,362,816 字节，宿主交换峰值 0，虚拟机另有 24 GiB 独立交换空间。 / This functional build used the commands above with release overrides, LTO, debug info and incremental compilation disabled. Dependencies used opt-level 1 with 128 codegen units. Core and server used level 0 with 512 units in KVM. The host group peaked at 6,083,362,816 bytes under a 7 GiB cap with zero host swap. The guest had 24 GiB of private swap.

本地证据 / Local evidence in `.superpowers/research/acceptance/` · `resumed.log` · `resources` · `first/full.log` · `full.log` · `focused.log` · `live3/`

## 2026-12-15 交付边界 / Original scope

基线 `2fade89bb831f4e6e19912d30029a12a11dcc42e`。当日最后一笔产品变更 `0058bbf5db74b38bca6ea63dccb4f5ca943b449b`。后续只修改测试与文档。**服务端集成与性能数字截至 `ecaa99990d`**。其后的两项 Core 修订阻止无类型的旧授权生效，并将 Shell 实验标为未核实。二者通过独立测试，当日服务端构建受内存限制未完成。Panel 使用含 `84bdb26222` 的版本。测试使用 Linux、本地脚本模型和受控资料。模型路由回放验证协议行为，不代表线上模型准确率。 / Baseline and last product revision are listed above. Server integration and performance numbers apply to `ecaa99990d` only. The final Core changes to untyped grants and experiment interpretation passed focused tests only. The initial build hit its memory limit. Panel includes `84bdb26222`. Local scripted replies on Linux exercise the protocol. No live model accuracy is inferred.

- Core 在现有模式目录中注册 Research，保持 Auto、个人偏好、任务声明与授权分离。沿用既有搜索、正文读取、文件、实验执行与产物工具，保留 `research-paper` 团队模板。 / Core uses the existing catalog, tool dispatch and team template. Auto routing, user preference, task declarations and permissions remain separate.
- 会话内的独立研究记录用修订号和命令 ID 处理并发。来源正文变化后保留旧版证据，依赖旧版的结论和报告需要复核。暂停和恢复保留预算。 / Each study persists separately. Revisions and command IDs handle races and retries. Superseded text remains available for review. Pausing preserves usage.
- 公开报告可原样发布。仅在存储明确失败后重试。私有报告保留在原会话，单独导出复查引用。私有检索按供应商与实际查询确认，抓取按完整网址确认。仅本地限制检索与抓取，推理仍使用当前模型。实验须确认命令、工作目录、顺序、指标和预算。 / Only a confirmed store failure permits retrying the unchanged public report. Private export rechecks citations. Private searches require a provider and exact terms, fetches require the URL. Local-only scope limits retrieval. The selected model still handles inference. Measurements require confirmation of the specific plan.
- 委派路径尚不能共享研究预算，研究内拒绝此类派发。清理涉及模式别名、目录数量断言和过期帮助。修正原先参考页中允许模型主动建议切换的说法，与 [工具描述](../../../src/builtin_tools/sessions/set_mode_tool.rs) 对齐。 / Research rejects delegation without shared budgets. Updated alias lists, catalog checks and help. The old reference also suggested proactive mode changes. The tool description only allows switching on user request.

## 规模 / Size

[计数脚本](../../../qa/mode_profiles_size.py) 使用 Tree-sitter，按相同规则计量两个提交的生产 Rust。66 个有变化的文件从 31,046 行增加到 34,211 行，其中 16 个新文件增加 2,684 行。整个计量范围从 574,251 增至 577,416 行。代码量未减半。 / Under the same Rust production-code filter, 66 changed files grew by 3,165 lines. New files account for 2,684 lines. This falls short of the 50% reduction goal. See `size12.json`.

## 五种失效计算 / Five invalidation algorithms

[统一基准](../../../qa/research_invalidation/src/bench.rs) 覆盖五类依赖图，每类 32、256、2048 个结点。每个算法每组 30 次，固定单核和自由调度各一次。每份输出均与参考结果比较。表中倍率为 15 组中各组全扫描中位数除以该实现中位数，再取中位数。内存为测试进程的最大常驻集。 / Five graph families, three sizes and 30 samples per case per variant. Repeat with and without CPU affinity. Check the affected IDs against the reference. Ratios are medians of the 15 per-case ratios of medians. Peak resident set size includes the test process.

| 实现 / Variant | 单核倍率 / Pinned ratio | 最快组数 / Wins | 峰值 / KiB | 逻辑行 / Logic lines |
|---|---:|---:|---:|---:|
| 全扫描 / Rescan | 1.000× | 0 | 4388 | 47 |
| 逐轮传播 / Rounds | 1.195× | 0 | 4388 | 39 |
| 按需反向索引 / Transient reverse index | 4.883× | 15 | 4556 | 42 |
| 维护索引 / Maintained index | 1.358× | 0 | 4544 | 57 |
| SQLite 递归查询 / Recursive query | 0.197× | 0 | 6304 | 74 |

[采用按需索引](../../../src/research/evidence.rs)。它在两次调度下都赢得 15 组，未绑核中位倍率为 5.03。固定单核时只有两组达到百倍，2048 个结点的长链从 317,992,516 降至 473,643 ns，菱形图从 205,158,834 降至 528,867 ns。两组候选的 p95 分别为 3,633,143 和 3,844,710 ns。代码行含校验，排除导入、空行和注释。其余算法只留在 QA。 / The transient index won all 15 under both schedules. Only the 2048-node chain and diamond exceeded 100× with CPU affinity. Logic counts include validation and exclude imports, whitespace and comments. The alternatives live only in QA. Raw CSV and summaries are under `../rmode-graph/.superpowers/research/t2/`.

## 单项读取 / Point reads

[测试入口](../../../src/research/control/tests.rs) 对比任务内的全历史读取和 `444282e867` 的定点读取。旧版 Aleph 没有 Research。相同 SQLite 测试库布局，每条无关研究含 8192 字节日志。8 对交替次序，每次去掉首次预热，各保留 31 次并逐次断言快照相同。结果为 Core 调用本地 SQLite 的耗时，排除网络、模型和界面。 / Compare two implementations within this branch. Each unrelated study has an 8192-byte log. Eight alternating pairs, one discarded warm-up and 31 timed reads per run. All 248 snapshots per cell matched. The measurement excludes the model, transport and UI. Raw samples are in `paired-point2.log`.

| 历史条数 / Studies | 扫描 / Scan p50 · p95 ns | 定点 / Point p50 · p95 ns | p50 倍率 / Ratio |
|---:|---:|---:|---:|
| 1 | 60,439.5 · 147,349 | 35,113.5 · 83,991 | 1.72× |
| 16 | 587,179 · 658,711 | 32,105.5 · 43,497 | 18.29× |
| 128 | 4,355,823 · 4,630,757 | 32,225.5 · 41,535 | 135.17× |
| 512 | 23,365,453.5 · 24,692,366 | 32,399.5 · 42,495 | 721.17× |

## 验证条件 / Conditions

Linux 7.3.6-17-omarchy x86_64 · i9-13900H · rustc 1.99.1 (58cf8f9c3) · Python 3.14.10 · Node 26.15.0 · Chrome 159.0.8154.58。两树的 plugins 和 skills 均未初始化，指针相同。原始结果保存在本工作树的 `.superpowers/research/`，未提交二进制、个人配置或诊断日志。 / Both trees have matching uninitialized submodule pointers. Raw evidence is local to the task worktree. The repository excludes binaries, personal profiles and diagnostic logs.

| 检查 / Check | 结果 / Result | 本地证据 / Local evidence |
|---|---|---|
| Research 独立测试 / Isolated suite | 112 passed, 1 ignored | units13.log |
| 协议 / Protocol | 470 passed | protocol.log |
| TUI | 681 passed, 2 ignored | tui.log |
| Panel | 修订前全量 812 passed，修订后研究定向 23 + 4 passed / Full suite before the draft edit fix, then targeted retests | ts6.log · draft-green2.log · `81dea7e99a` |
| Panel 类型检查与 Web 构建 / Type checking and Web build | exit 0 | ts-check.log · webbuild13.log |
| Web 宿主 / Web host | 57 passed | panel-web.log |

Python 测试通过 Research 11 项和 Auto 5 项。 / Research and Auto Python suites passed 11 and 5 tests.

独立测试编译实际研究模块，替换了事件发布和运行时等依赖。它不能验证整个 Core 的连线。Panel 中两个异步测试先在既有等待方式下超时，改成等特定 RPC 进入后再执行下一步，保留超时和原断言。 / The focused harness uses the actual study code with stand-ins for runtime dependencies and event delivery. Its results are separate from integrated execution. Two asynchronous Panel fixtures now wait for their specific outstanding RPC. The deadlines and original assertions remain in force.

## 独立审阅后的修订 / Changes after independent review

- 恢复研究时读取当前会话历史。用本地测试服务复现了先公开研究、再补充私有备注后，早期版本直接发出一次查询。恢复后统一要求私有查证授权。即使搜索供应商也叫 web_fetch，它的授权和抓取网址仍然分开。旧记录没有目标类型时必须重新确认。 / Resumption now treats current history as private. Search and fetch have separate authorization keys even for identically named destinations. Legacy untyped grants cannot authorize requests.
- 文件正文的版本和摘录分开记录。对照实验只接受工作目录中已读的普通输入文件，至多 32 个，合计 8 MiB。在执行前后核对文件内容和选定的进程环境变量。即使校验通过，Shell 实验也只报告观测均值，标明输入隔离未经验证，不判胜负。未声明的依赖、外部状态以及两次检查之间改动又恢复的内容仍无法验证。新报告仅附有效引用的实验。 / File version and excerpt identity are separate. Each sample checks declared inputs and selected process environment variables before and after execution. Undeclared inputs, external state and transient changes remain outside this check. Shell samples yield observed means with unverified input isolation. No winner is selected. Only cited, valid experiments enter a new report.
- 追问可引用上一份已完成或部分完成的记录，沿用问题和来源限制，重新确认授权。编辑中的首次草稿变更发起暂停，若此时工具刚结算造成版本冲突，就在同一运行的新版本重试暂停。保存等待结算。补齐能力清单中缺少的 3 项操作。 / Follow-ups can reference a completed or partial study by revision without inheriting grants. The first draft change pauses research. A conflicting pause is retried only when that run advances. Save waits for settlement. The capability now lists all 15 actions.
- 公开报告只有存储明确失败时才可重试。未能确认上次结果时仍阻止重复提交，可能需要核对已发布产物。 / Uncertain publication outcomes remain blocked to avoid duplicates. The user may need to check the artifact list.

## 从入口到交付 / End-to-end checks

下表各项在 `ecaa99990d` 的 Linux 可执行文件上回放。除实验外，搜索、来源与模型均使用受控测试数据。 / All rows use the Linux server built from this product revision. Model and search responses come from local fixtures. The experiment actually executes two commands.

| 场景 / Case | 结果 / Observation | 脚本 / Driver | 记录 / Evidence |
|---|---|---|---|
| 中英文 Auto / Bilingual Auto | 6 轮，4 份研究，2 次关联追问，退出到 Chat 和 Work，未固定偏好 / Six scripted turns, four studies with two linked follow-ups and two exits without pinning | [routing](../../../qa/research_routing.py) | routing11.log |
| 运行中输入 / Busy input | 排队后新轮、原轮引导、强制插入后暂停，3 项预算不变 / Queued successor, live steering and targeted interruption, no additional study usage | [busy](../../../qa/research_busy.py) | busy11.log |
| 中断与重启 / Restart | 两次重启，修复前产生 3 份研究，修复后 1 份，1 条命令回执，未自动执行。普通导出留占位，删除后两表归零 / Two restarts, three studies before the fix, one paused study and one receipt after. Successful deletion purges both | [restart](../../../qa/research_restart.py) | restart3.log · restart11.log |
| IPC 与配对 Web / Concurrent edits | 两次同版本竞写，各成功 1 次、冲突 1 次、两端各收到 1 个通知。拒绝 2 次跨会话访问，断线重连可回读，关网后 Web 关闭码 1001，IPC 仍可停止 / Two races, one commit, one conflict and one notification per client per race. Two cross-session rejections. Reconnection and offline IPC stop passed | [dual](../../../qa/research_dual.py) | dual11/receipt.json |
| 私有检索 / Private queries | 未确认和拒绝后均无检索请求。历史中新增私有资料后恢复，未确认外发 1 → 0 次。编辑并同意后只有新词发给指定提供商 / Zero search requests before approval and after denial. Only the edited terms reached the approved destination | [consent](../../../qa/research_consent.py) | deny11.log · consent11.log · history11.log |
| 公开报告 / Publication | 1 份产物，从 Core 回读标题和结论 / One published artifact with matching title and finding | [publication](../../../qa/research_consent.py) | publish11.log |
| 对照实验 / Experiment | 批准前计数 0，之后执行 `head -n 1 fixture-scores.txt`、`tail -n 1 fixture-scores.txt`，退出码均为 0。私有报告单独导出一致。该版本会判候选胜出，最终修订取消判胜 / Zero attempts before approval, two successful commands after. The private export matched the report and cited both measurements. This binary selected the candidate. The final revision removes that verdict | [experiment](../../../qa/research_experiment.py) | exp11/receipt.json |

将 `exp11/receipt.json` 内两条真实样本直接交给最终 `Receipt::compare` 和报告模块，得到均值 10 和 8、部分完成、未验证、无胜者，见 `receipt-replay.log`。此次离线回放不包含派发与持久化。 / The final isolated comparison and report code replayed the recorded samples, yielding means 10 and 8, a partial report and no winner. This replay excludes dispatch and persistence.

按 `ecaa99990d` 中的实验断言执行。当前脚本要求结果为部分完成且不判胜，旧二进制不满足该断言。 / The experiment used the assertions at `ecaa99990d`. The current driver requires a partial report with no winner, which this earlier server does not provide.

一次脚本化的“资料不足”报告从提交至读回用时 5,793.01 ms。模型进行了五次工具调用，无外部检索、抓取或实验。此时 Core 自启动以来常驻内存峰值 317,792 KiB，研究库及其辅助文件共 28,672 字节。样本仅一次，内存包含启动成本。实验中的 10 和 8 是预设的输出值，只验证命令执行和引用。 / One insufficient-evidence report took 4,588.91 ms across five contributions without retrieval or experiments. The process high-water mark includes startup. Storage includes database sidecars. A single observation cannot characterize latency. The numeric fixture verifies execution and provenance only.

旧版重启失败源于通用恢复协调器重新派发中断的请求。修复保留对话修复步骤，将继续执行交给研究原有的版本化命令。强制中断时本地模型线程可能向已关闭的连接写入，测试记录中可见 `BrokenPipeError`。断言以进程退出状态、消息归属和 Core 持久化状态为准。 / Generic recovery used to redispatch interrupted requests. Transcript repair now leaves resumption to a revision-checked command. Intentional interruption can close the fixture stream during a response. The drivers check delivery and persisted state after the disconnect.

## 两个 Panel 宿主 / Panel hosts

- 本机 Linux 使用 `nsh build interfaces/panel -o interfaces/panel/out-bundle` 打包，`cargo build --locked -j1 -p aleph-nsh-shell --no-default-features --features tsx-panel --bin aleph-nsh-shell` 构建原生窗口。在隔离的 Sway 和 D-Bus 下，通过 AT-SPI 操作实际窗口，打开右栏、回读报告、添加问题。Desktop IPC 回读版本 4 → 5，原报告待复核，研究暂停。前后均断言网络关闭。截图及命令在本地 `native12/`、`native.py` 和 `native.sh`。初次测试缺少无障碍注册服务，启动独立注册服务后通过。终止测试窗口时出现 `gtk_widget_unparent` 警告，未验证正常退出和其他操作系统。 / A real Linux shell connected over native IPC with networking off. The captured study revision advanced and the old report became stale. An isolated accessibility registry was required. Forced teardown logged a GTK warning. Normal exit and other operating systems were not checked.
- Web 使用同一份 Panel 源码，英文 1360×844 和中文 390×844。检查会话选择、键盘提交、报告回读、失效后隐藏导出、刷新与另一端的修改。未加探针的页面通过两次回读，版本为 5、6。首次高频采样触发限流。改用更新返回的修订，在计时区间外间隔 4.2 秒。30 次记录全部对应新版本，最终为 20、36。依次测量两个窗口，不能据此推断宽度对延迟的影响。 / The uninstrumented Web checks covered report access and edits. A burst initially exceeded the normal RPC limit. Reusing returned revisions and pacing writes outside the measured interval preserved the limits. The two sequential viewport runs do not isolate screen width. See `ui13` and `webview13`.

- 在运行中的 Web 研究首次键入新问题，保存前 Desktop IPC 回读已暂停、修订 2、仍为一个问题。按 Enter 后修订 3，问题已添加，仍暂停。前两次脚本误选已结束的会话标题或重复点击已经打开的右栏，改为识别活动会话和实际展开状态后通过。 / Draft typing paused the run before saving at revision 2. Enter added the question at revision 3 without resuming. The corrected driver identifies the active conversation and checks whether the pane is already open. See `draft13.log`, `draft14.log` and `draft15.log`.

## 现有路径对照 / Existing paths

[旧模式基准](../../../qa/mode_profiles_bench.py) 预热一次后各执行 5 组，每组 8 轮。两端均通过，30 次自动路由、10 次手动固定、手动路由请求 0 次、无效回复触发预期回退 5 次。路由耗时中位数从 6 增至 9 ms，p95 从 13 增至 18 ms。路由提示中位字节数从 764 增至 893，执行提示为 10,586 不变，工具清单从 181,604 增至 182,119。原始数据在 `baseprofiles12` 和 `profiles12`。 / Both binaries completed 40 recorded turns after one warm-up run. Manual turns bypassed classification. Each side saw five expected fallbacks. Fixture hashes matched. Routing median and p95 increased from 6 and 13 ms to 9 and 18 ms. Median prompt and tool sizes are reported in bytes.

[交替基准](../../../qa/research_bench.py) 对每种传输做 8 对冷启动，同一进程内第一轮为冷样本。路由和执行请求计至本地提供商收到请求，首段计至客户端收到第一段非空内容。回退和手动行同样计至首段。[检索](../../../qa/research_search_bench.py) 在 Work 下从脚本发出工具调用到收到携带结果的下一次模型请求，包含本地检索和中间处理。[界面](../../../qa/research_panel.cjs) 从浏览器宿主收到通知计至下一次动画帧能在 `innerText` 读到对应版本和问题。未测显示器出光。旧版没有研究界面。 / Alternate before and after order across eight process pairs per transport. Time from submission to provider arrival or first nonempty chunk. Search includes the tool round trip. Panel latency ends when a frame sees the new text and revision. The baseline has no Research pane.

| 范围 / Boundary | 每端样本 / n | 基线 / Before p50 · p95 ms | 集成版 / Integrated p50 · p95 ms |
|---|---:|---:|---:|
| IPC 就绪 / Ready | 8 | 930.69 · 1300.60 | 922.92 · 982.77 |
| IPC 冷首段 / Cold first chunk | 8 | 587.29 · 659.28 | 643.28 · 672.79 |
| IPC 热路由请求 / Warm router request | 32 | 22.06 · 48.20 | 23.94 · 40.99 |
| IPC 热执行请求 / Warm execution request | 32 | 506.74 · 546.69 | 506.25 · 534.66 |
| IPC 热首段 / Warm first chunk | 32 | 510.26 · 549.39 | 510.88 · 542.69 |
| IPC 回退 / Fallback | 8 | 499.77 · 527.30 | 498.48 · 537.39 |
| IPC 手动 / Manual | 16 | 508.44 · 533.69 | 502.44 · 519.58 |
| Web 就绪 / Ready | 8 | 870.63 · 948.71 | 871.28 · 919.41 |
| Web 冷首段 / Cold first chunk | 8 | 589.23 · 658.50 | 588.25 · 655.92 |
| Web 热路由请求 / Warm router request | 32 | 25.66 · 38.80 | 22.54 · 32.17 |
| Web 热执行请求 / Warm execution request | 32 | 513.02 · 535.57 | 511.02 · 539.94 |
| Web 热首段 / Warm first chunk | 32 | 517.64 · 541.52 | 515.72 · 549.03 |
| Web 回退 / Fallback | 8 | 510.31 · 537.68 | 511.50 · 548.66 |
| Web 手动 / Manual | 16 | 504.37 · 520.88 | 510.10 · 533.53 |
| IPC 检索 / Search cold | 8 | 915.20 · 937.86 | 914.93 · 967.38 |
| IPC 检索 / Search warm | 32 | 779.74 · 791.08 | 777.37 · 800.21 |
| Web 1360px 通知 / Notification | 15 | — | 40.00 · 79.70 |
| Web 390px 通知 / Notification | 15 | — | 23.00 · 42.70 |

上表使用 `ecaa99990d` 服务端。IPC、Web 和本地检索各 8 对，均无失败。IPC 冷首段中位数增加 55.99 ms，IPC 热首段增加 0.62 ms，Web 热首段降低 1.92 ms。热检索中位数降低 2.37 ms，p95 增加 9.13 ms。Web 就绪单独取两组中位数相差 0.65 ms，逐对作差的中位数为 −5.33 ms，8 对中 2 对变慢。早先三个批次的 23 个有效配对中 17 对变慢。服务启动、配对、系统负载均未单独控制，不据此断定原因。现有端到端路径均未达到百倍提速。 / All eight pairs per series completed. IPC cold first chunk regressed by 55.99 ms at the median. Search p95 rose by 9.13 ms. Two of eight paired Web starts were slower this time, compared with 17 of 23 across three earlier series. Startup and pairing are included and system load varies. These observations do not establish causality or a 100× end-to-end speedup. See `bench12`, `web12`, `search12` and `webview13`.

初次 IPC 和 Web 各有 1/8 对失败。第二次 IPC 有 1/8 对失败，Web 为 0/8。两次 IPC 失败均发生在 8 轮结束后，日志脱敏将运行 ID 的连续数字组替换为 `[CREDIT_CARD]`。用实际 [日志组件](../../../shared/logging/src/pii.rs) 和两个 ID 复现，见 `timer-mask.log`。修正 [采集器](../../../qa/auto_mode_gateway.py) 仅接受唯一对应的计时。Web 基线首次配对时超时，未确定原因。保留 `bench5`、`web5`、`bench6`、`web6`，未将缺失样本当成零。 / Initial IPC and Web series each lost one pair. The second IPC series lost one pair to redacted IDs. The second Web series passed. The first baseline Web timeout remains unexplained. Earlier runs are retained separately and missing measurements never count as zero.

## 2026-12-15 验证缺口与对照 / Original verification limits and controls

- 早期服务端构建单次并发，物理内存上限 8 GiB，交换空间上限 3.5 GiB。首次在持续换页、读取 443,043,979,264 字节后停止。重试开启分配器即时回收和 60 GB 读取上限，内存峰值 8,589,934,592 字节，交换峰值 3,082,960,896 字节，系统报告一次 OOM 终止。 / Under the same hard limits we stopped one build due to paging. A retry with aggressive allocator reclamation and a read watchdog reached the memory cap and was killed. See `core12.io`, `core13.resources`.
- 12 月 15 日的全量 Core 库测试没有结果。单任务编译达到 8 GiB 限额附近，系统交换空间耗尽，11 分 03 秒内磁盘读取达到 57,469,767,680 字节。主动终止这次构建，未继续提高上限。早期编译试验中有进程被杀，磁盘映射试验因写入过高而停止。交付对照均未使用磁盘映射。 / The full Core library test target did not finish compiling. We stopped it after 11m03s under memory and swap pressure. Earlier killed builds and the abandoned file-backed compiler experiment supplied no comparison results. See `lib10.resources`.
- 相同目录条件下的文档审计两端均有 650 项失败、24 项提示，输出逐字节相同。事件审计均报告 SubAgentTreeUpdate 缺少生产端，能力审计各有 2 项既有断连。文档和事件审计返回非零，能力审计列出断连后返回 0。 / Matched source snapshots yielded identical documentation diagnostics. Both event audits lack a SubAgentTreeUpdate producer. Both capability audits report the same two disconnected entries. The capability script returned 0 despite the findings. See `doc12.log`, `event_wire.12` and `capability_wiring.12`.
- 未运行 macOS、Windows、托管 CI、外部搜索服务或线上模型。 / macOS, Windows, hosted CI, external search providers and live models remain untested.
- 新增追问操作后，独立测试测得 `research_contribute` 参数结构 1,832 字节，较初版 1,625 字节多 207 字节。描述 318 字节。该轮未运行注册表断言，12 月 17 日已通过。 / The measured contribution schema grew from 1,625 to 1,832 bytes after adding the reference operation. The description has 318 bytes. The registry ceiling test passed on December 17. See `schema11.log`, `units13.log` and `check-reg2.log`.

## 复现 / Reproduction

两树使用相同锁文件和开发配置。依次构建，每次使用独立的进程组，`MemoryHigh=8032M`、`MemoryMax=8G`、`MemorySwapMax=3584M`、`CPUQuota=160%`。关闭调试信息与增量编译。常规配置曾被内存限制终止。用于对比的包装脚本只对 alephcore 和 aleph_server 附加 `-Ztime-passes -Zmir-strip-debuginfo=all-locals -Zfewer-names=yes`，仅 rlib 再加 `-Zhint-mostly-unused=yes`。通过限定这两个 crate 的 RUSTC_BOOTSTRAP 开启。对比数据只适用于此开发配置，未修改仓库构建设置。 / Both sides used identical low-memory development settings and compiler flags on the named crates only. Stock attempts hit memory limits. The comparison is specific to these dev builds. No release-build speed or size is inferred.

| 版本 / Revision | 编译时间 / Build | 峰值内存 / Peak B | 交换峰值 / Swap B | 服务端 / Server B |
|---|---:|---:|---:|---:|
| `2fade89bb8` | 19m12s | 8,572,911,616 | 3,485,949,952 | 838,162,056 |
| `ecaa99990d` | 19m23s | 8,502,874,112 | 3,604,418,560 | 841,162,464 |

- `before9` · SHA-256 `773d71d9a745c261246cd684ada52b6777cf8bcf7c5e97d452c2e2f64da39240`
- `after11` · SHA-256 `0bc8de4f30a44d4fc0eae51466e2753e4bba2ed67dc3f55b016cfd6a425dea94`

[基准脚本](../../../qa/research_bench.py) 接受两端的服务端绝对路径和新的输出目录。Python 环境需 websockets，浏览器需要 Chrome、Playwright 及同版本的 Panel Web 构建。 / Set BEFORE, AFTER, OUT and PANEL to absolute paths. Use a fresh output directory, Python with websockets, Chrome and Playwright.

```bash
python3 -B -m unittest discover -s qa -p 'test_research*.py'
for test in routing busy restart dual experiment consent; do
  python3 -B "qa/research_${test}.py" "$AFTER" "$OUT/$test"
done
python3 -B qa/research_consent.py "$AFTER" "$OUT/deny" --deny
python3 -B qa/research_consent.py "$AFTER" "$OUT/publish" --publication
python3 -B qa/research_consent.py "$AFTER" "$OUT/history" --resume-history
python3 -B qa/auto_mode_dual.py "$AFTER" "$OUT/auto"
python3 -B qa/mode_profiles_bench.py "$BEFORE" "$OUT/profiles_before"
python3 -B qa/mode_profiles_bench.py "$AFTER" "$OUT/profiles_after"
python3 -B qa/research_bench.py "$BEFORE" "$AFTER" "$OUT/bench12"
python3 -B qa/research_bench.py "$BEFORE" "$AFTER" "$OUT/web12" --web
python3 -B qa/research_search_bench.py "$BEFORE" "$AFTER" "$OUT/search12"
python3 -B qa/research_panel.py "$AFTER" "$PANEL" "$OUT/webview13"
python3 -B qa/mode_profiles_size.py 2fade89bb8 0058bbf5db
```
