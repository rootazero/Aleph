# 实机验证 / Native validation

## 范围 / Scope

候选 `1be7f66c264bf2b9273e057bb5cb7cf36c15940f`，基线 `dc13659a00f330c2cd88b5ebfa7c58a1504bd9f4`。下表服务器均不依赖后续的桌面宿主 PID 类型标注。`c077f062ef` 只收紧 R10 测试。`d2c9f15941d3195b04f6a48bfccf47365aa777bf` 增加 [QA 脚本](../../../../qa/mode_round2/)。在 Debian 13 x86_64 的独立目录中从 Git 对象检出，核对工作树、子模块、脚本与二进制。首次 Windows 传入的 fixture 有 CRLF，改用提交中的 LF 副本，完整 QA 目录与提交一致。两个构建的插件和技能分别固定为 `b35ad47fe8eec3196b2dee70e51eadeacf3a620c` 和 `eaf2d59234501b91021bd826a0f8a941b7a94da3`。Windows-test 当时 C 盘只剩 4.02 GB 且有其他 Rust 构建，未清理或复用其进程。Windows 结果来自本机 x64 MSVC。没有运行 RDP 图形界面。

The candidate and baseline above share the pinned plugin and skill revisions. The servers below do not depend on the subsequent desktop host PID annotation. We checked out Git objects on Debian 13 x86_64, verified submodules and matched the entire QA directory after replacing one CRLF copy with the tracked LF file. Windows measurements used the local MSVC host. Windows-test had 4.02 GB free and an unrelated build in progress. This run exercises protocols and processes, without a graphical RDP session.

交付核验时本地 main 已到 c1253ed882，较启动基线前进 560 个提交。本报告只覆盖列出的版本。Windows release 的 Auto 中位数下降 3.53 ms，但顺序敏感、p95 未确定且首次搜索变慢。配对 Shell 撤销清理和 Rust 工作区仍有失败。

At handoff local main had advanced 560 commits to c1253ed882. The measurements apply only to the listed revisions. Windows release Auto median fell 3.53 ms, with order sensitivity, inconclusive p95 and slower first search. Paired Shell cleanup and the Rust workspace still had failures.

## 线上模型与网络 / Online inference

本机 Windows 开发版的 SHA-256 为 `d36c7fc758ae88bceb78692e8367915216bf364fee25bea63a987cb3fbd6ad52`。这份早期构建未嵌入技能，不能代替带完整资产的 release。经配对 Web v1 实际发送 Auto，桥接到 `magpie/remote-magpie/codex/gpt-6.3-astra`。每例预启动两个独立的无工具 Pi RPC 客户端，先传合成的路由请求，执行时仅传合成用户题目，辅助请求由本机应答。未发送用户记录、仓库或工具定义。该实验覆盖线上推理和网络，但没有测 Aleph 原生供应商直连、完整系统提示、工具选择或生产流量。

The early Windows development server above lacked embedded skills. Two fresh, prestarted tool-free Pi RPC clients per case handled classification and execution over the network. A paired Web v1 client drove Core. The bridge forwarded the synthetic classification prompt and only the synthetic user question for execution. Auxiliary calls stayed local. This does not measure native provider transport, full system and tool payloads, tool selection or production traffic.

|合成请求 / Synthetic prompt|分类首段 → 完成 / Classifier first → end ms|Core 路由 / Route ms|返回 → 实际 / Raw → effective|执行首段 / Inference first ms|Web 首段 / First delta ms|
|---|---:|---:|---|---:|---:|
|加法 / Addition|3428.48 → 9966.94|5063|chat → Chat (timeout)|6649.54|13808.25|
|函数 / Function|2316.81 → 2344.65|2412|code → Code (model)|2552.01|5219.33|
|公告 / Notice|2558.69 → 2615.61|5012|work → Chat (timeout)|3573.53|10741.70|

首段从 chat.send 到同 run_id 的首个非空 delta。分类要等完整标签，模型计时从 RPC 发送开始，Core 另计时。第三例说明回调完成时间不能当作 Core 的路由时间，尚无法把差额归因给网络。3 次历史均包含预期标记，6 个客户端和 3 个 Core 均退出 0。夹具另记录 3 次 WinError 10053。先前缓冲整个答案的版本测得 9225.07、5261.35、6965.36 ms，路由分别超时、Code、Work。单独保留，不能混作流式首段或用于提速比较。初次启动缺 PYTHONPATH，下一次断言漏了空附件列表。逐段夹具测试在修复前出现 IncompleteRead，修复后通过。

The Web timer starts at chat.send and stops at the first non-empty delta for that run. Classification waits for a complete label. The model timer starts at RPC submission. The third case shows that this interval cannot substitute for Core's routing time. The gap remains unattributed. All three histories contained the expected markers and all nine subprocesses exited zero. The fixture logged three WinError 10053 disconnects. The earlier buffered experiment above is separate. Setup retries corrected PYTHONPATH and the empty attachment list assertion. The streaming test reproduced IncompleteRead before the fixture fix and passed afterwards.

## Desktop IPC、恢复与热替换 / Desktop IPC, recovery and reload

Debian 开发版 SHA-256 为 `e414be3f670c7557c7d92e167b5329fa3e4278da639d8be623dce34ce249df37`。使用真实 Core、Unix 套接字和配对 Web 客户端。除线上模型实验外，模型回复来自本地确定性夹具。首次 IPC 目录的祖先可被组写入，Core 拒绝绑定。改在真实用户目录下新建 0700 私有目录。Windows 两个 IPC 脚本均退出 1，提示 Desktop IPC is unavailable on this platform。[客户端](../../../../shared/client/src/local_ipc.rs) 的 AVAILABLE 仅在 Unix 开启。

Debian used a real Core, Unix socket and paired Web client. Model responses were local and scripted except in the online experiment. Core rejected a group-writable IPC ancestor. A fresh 0700 directory directly under the user's home worked. Both Windows scripts exited 1 because Desktop IPC is unavailable there. The client only enables the endpoint on Unix.

|场景 / Case|观测 / Observed|退出 / Exit|
|---|---|---:|
|IPC 原生回放 / Native replay|8 turns, 6 Auto + 2 fixed. Cancel 67.65 ms, 0 executions. Timeout 5380.19 ms, 1 execution.|0|
|IPC 与 Web 并行 / Concurrent clients|3 overlapping Auto pairs, 4 overlapping execution pairs|0|
|旧轮 / Legacy|missing → Chat, legacy. Saved Code. 0 routes, 1 final answer|0|
|原记录 / Control|Code → Code. Saved Code. 0 routes, 1 final answer|0|
|同进程换包 / In-process replacement|A → stale denied → B → B. 4 requested, 3 admitted and settled|0|

恢复实验在 IPC 发起 Code 请求，等执行模型被阻塞且 RunStarted 已落 SQLite 后强停测试进程（预期 −9）。旧轮只从一条事件删除 session_mode 和 mode_route_reason。对照不改事件。重启时启用自动恢复，从配对 Web 和 IPC 读取同一会话，确认逐条历史相同，只有一条用户消息，最终答复使用新 run_id，只有一个 run_finished。两端均无 mode_route。初次阻塞在策略请求时没有事件，另一次读错了 JSONL。以 sessions.db 的 session_events 为准。原轮和恢复后的工具数为 156 与 163，不据此声称工具集合相同。恢复由启动扫描触发，未验证手动恢复按钮。

The original Code request came from IPC. After execution reached the model and RunStarted was durable, the harness intentionally killed Core (−9). The legacy variant removed only two mode fields from one SQLite event. The control preserved them. Startup recovery produced one user message, a new assistant run ID, one run_finished and identical Web and IPC histories without mode_route. Early pilots blocked on strategy before persistence or looked in transcript JSONL. The event store is sessions.db. Initial and resumed tool counts differed (156 and 163). No manual resume button was exercised.

热替换用仓库的真实 Wasm guest 构造器生成同 ID 的 A、B，在旧模型请求未返回时换包，由文件监听器撤回并重新注册。旧请求的工具执行未获准入，随后两次返回 B。请求事件的 revision 依次为 5、317、317、318。旧回复到达时已记录新 revision，因此用 turn_id 关联错误与执行准入，避免仅凭版本号误判。手动开关插件会多引入一次换代，最终实验删除了这一步。另在 Core 测试中验证已准入的旧调用在进入 guest 前被拒。覆盖单个 Wasm 工具插件的换包和旧请求撤回，未覆盖所有插件种类。

The repository guest builder produced two distinct Wasm binaries under one plugin ID. A real watcher withdrew and re-registered the tool during an outstanding model request. The old response was refused before admission. Subsequent calls reached B. The request events above reflect the revision at response time. We joined errors to admissions by turn ID after a revision-only assertion failed. Manual disable and enable caused an extra generation change and were removed from the final experiment. A separate Core test covered already admitted work before guest entry. This covers a Wasm tool plugin, not every plugin runtime.

|Guest|SHA-256|
|---|---|
|A|0a9940e01c2193a58930984c9b8735c5573df50617197f1420bafd4093f5ce4b|
|B|14dd46abbed8598e9e8052fb54121d7ae46d08274329335ad16d6985fd1646a1|

## Desktop IPC 首响应 / First response over Desktop IPC

Debian 开发版在真实 Unix 套接字上运行原始 [benchmark](../../../../qa/mode_profiles_bench.py)，使用确定性模型。基线 SHA-256 为 `cff2f04eb88a8bc78218f9f8228867d790f3aef1974c19507f35579fde0d3c06`，候选沿用上表 Debian 程序。编译基线时 12.5 GiB 限制触发 OOM。将限制调到 13,000 MiB 并仅调整编译器进程的内存分配后成功，耗时 16 分 30 秒，峰值 12.6 GiB。编译参数相同。前后两次校验两份程序，8 个回放脚本均退出 0。

The Debian dev servers used the same build flags and a scripted model. The baseline compiler hit the 12.5 GiB cap. A 13,000 MiB limit and compiler-only allocator settings allowed it to finish in 16 min 30 s at 12.6 GiB peak. Both server hashes held before and after the experiment. All eight benchmark invocations exited zero.

|从发送到首个非空增量 / Send to first nonempty delta (ms)|每版样本 / n per side|基线 median, p95|候选 median, p95|
|---|---:|---:|---:|
|Auto|120|138.27, 202.32|119.27, 179.73|
|首轮 / First turn|20|198.64, 207.72|177.50, 191.16|
|后续 Auto / Later Auto|100|136.685, 148.80|116.17, 130.46|
|固定 / Fixed|40|135.80, 146.72|113.41, 122.69|
|路由子阶段 / Routing only|120|6, 8|5, 7|

四批顺序为基线先、候选先、基线先、候选先。每次调用脚本独立预热一次，再测五个新进程。以批次和批内进程序号配对，20 对 Auto 中位数均下降，合并差值 −19.00 ms，p95 差值 −22.59 ms。四批各自的 Auto 中位数依次为 138.390→118.605、140.705→119.020、138.710→119.375、134.880→119.570 ms。顺序按批切换，不能把 20 对当作 20 次独立随机化。固定模式也有改善，不能把全部差值归因于路由。每版均有 120 次分类、20 次刻意诱发的回退，固定模式零分类。提示、工具和分类提示的总字节数分别相同，为 1,496,020、25,695,620、91,780。字节数只表示大小。

Four batches alternated which binary ran first. Each invocation warmed up once then measured five fresh processes. Pairing by batch and process ordinal gave lower Auto medians for all 20 pairs. Pooled median and p95 fell by 19.00 and 22.59 ms. Order varied by batch, so these are not 20 independent randomizations. Fixed turns improved too. The change cannot be attributed solely to routing. Each side recorded 120 classifier calls, 20 forced fallbacks and zero calls on fixed turns. Aggregate prompt, tool and routing sizes matched, which alone cannot prove content identity.

在下方 Linux 复现环境执行，BASE 和 SERVER 指向固定的基线与候选程序。可通过[脱敏样本](desktop-ipc.jsonl.gz)离线重算。

Use the private Linux environment below with BASE and SERVER pointing to the pinned baseline and candidate. The last command recomputes from the archived samples offline.

```bash
for step in 1-base 1-new 2-new 2-base 3-base 3-new 4-new 4-base; do
  exe=$SERVER
  if [[ $step == *-base ]]; then exe=$BASE; fi
  python3 qa/mode_profiles_bench.py "$exe" "$out/$step"
done
python3 -m mode_round2.report docs/superpowers/runs/2026-12-13-mode-performance-and-size/desktop-ipc.jsonl.gz
```

## Windows release 首响应 / Windows release latency

**Auto 中位数下降 3.53 ms（3.98%），p95 的变化不确定。** 这是同一台 Windows 11 x64 MSVC 主机上的 Web v1 合成回放。分类本身的中位数均为 5 ms。首轮与后续 Auto 都有改善，固定模式的中位数也下降。线上三例不参与这一比较。

**The median Auto improvement was 3.53 ms (3.98%). The p95 change was inconclusive.** These are same-host Windows 11 x64 MSVC Web v1 fixture measurements. Both routing medians were 5 ms. First and subsequent Auto turns improved at the median, as did fixed mode. The three live examples are separate.

|固定服务器 / Pinned server|SHA-256|构建耗时 / Build time|
|---|---|---:|
|dc13659a00|7b357d302400cb99ca905143abd3871567faff489ac0946b49bb566bf5091788|153m 35s|
|1be7f66c26|9c408d5a883192b9f39fb8b84a36405f87b0ceff156c6362d19861a61034d147|249m 39s|

先构建候选，复制外部依赖缓存到基线的独立 target，排除 Core 和服务器产物。编译基线时另一任务也在编译，仅下调了本任务一个 rustc 进程的优先级。构建耗时不可作性能对比。两个程序均使用默认 release 配置和相同的 Cargo.lock。对每次配对回放校验哈希。测试使用同一套 QA（d2c9f15941），本机 Python 3.14.7、websockets 17.4。运行前等其他编译退出。

Candidate built first. Only external dependencies were copied to the baseline target. We lowered the priority of our baseline compiler during unrelated compilation. Build times are not comparable. The default release profile, lockfile, QA revision d2c9f15941, Python 3.14.7 and websockets 17.4 were identical. We waited for compilation to stop before replay and verified binary hashes on each paired run.

### 原始回放的失败 / Failures in the original replay

|顺序 / Order|基线 Auto median, p95 (ms)|候选 Auto median, p95 (ms)|失败 / Failure|
|---|---:|---:|---|
|[基线先 / Control first](release-original.jsonl.gz)|91.52, 136.00 (30)|80.545, 147.28 (24)|Candidate run 3, TimeoutError client.py:125, 0 turns|
|[候选先 / Candidate first](release-reverse.jsonl.gz)|85.315, 135.20 (24)|84.655, 128.87 (30)|Control run 1, ValueError auto_mode_gateway.py:54, 8 turns|

每边预热 1 次，测 5 次。原脚本按各自成功进程汇总，上表有两次非零退出。第二批基线第 3 轮的路由计时数量不符。第一批基线第 5 组第 4 轮的 1,123.47 ms 保留。上述两批不用于配对推断。

Each side warmed up once and ran five processes. This table uses each side’s successful processes as in the original script. Two invocations exited 1. The reverse control failed the route timer count check at turn three. The 1,123.47 ms outlier from the first control batch is retained. Neither batch is used for paired inference.

### 独立交替回放 / Separate alternating replay

[逐轮数据](release-pairs.jsonl.gz)覆盖每版 16 个完整进程、128 轮。每组新建进程和用户目录，排除第 0 组预热，先后顺序各 8 组。相同会话轮次与工具模式配对，保留完整进程做 10,000 次自举，种子 1213，95% 百分位区间，差值为候选减基线。12/16 组的 Auto 中位数下降。按组差值再取中位数，候选先时 −7.597 ms，基线先时 −0.307 ms，顺序敏感。两侧各调用分类器 96 次，包含 16 次刻意诱发的回退。固定模式零次。提示、路由提示和工具总字节数均为 1,383,824、73,424、20,561,360。

[Turn data](release-pairs.jsonl.gz) covers 128 turns per build. Group 0 warmed up. Sixteen fresh process pairs with isolated homes completed, eight in each order. We resampled complete pairs 10,000 times with seed 1213 and report percentile 95% intervals for candidate minus control. The median Auto time fell in 12/16 groups. The median of group differences depended on order (−7.597 ms candidate first, −0.307 ms control first). Each build made 96 routing calls including 16 deliberate fallbacks and none in fixed mode. Aggregate prompt, router prompt and tool bytes matched.

|指标 / Metric (ms)|n / side|基线 median, p95|候选 median, p95|Δ median [95% CI]|Δ p95 [95% CI]|
|---|---:|---:|---:|---:|---:|
|Auto|96|88.765, 138.88|85.235, 131.51|−3.53 [−6.645, −0.485]|−7.37 [−19.68, 58.98]|
|首轮 / First|16|128.85, 143.42|119.585, 148.95|−9.265 [−18.21, −1.735]|5.53 [−13.84, 10.07]|
|其余 Auto / Later|80|87.60, 102.78|82.725, 112.63|−4.875 [−7.745, −0.99]|9.85 [−30.65, 96.64]|
|固定 / Fixed|32|82.675, 89.53|74.075, 167.28|−8.60 [−10.515, −5.505]|77.75 [−4.02, 712.31]|
|分类 / Routing|96|5, 8|5, 20|0 [0, 0]|12 [−1, 29]|

第 2 组基线、第 5 组候选 WebSocket 握手超时，第 17 组候选读取 TLS 证书时文件缺失，均为 0 轮。保留异常并排除整对，按同序用 18、19 补齐。未补齐的前 14 对 Auto 中位数差 −3.045 ms [−5.315, 1.265]。保留候选 799.16 ms 固定轮和 338.02 ms Auto 轮。各批服务器夹具日志还出现 WinError 10053，未据此推定所有异常有同一原因。

Handshake timeouts affected group 2 control and group 5 candidate. Group 17 candidate could not find the TLS certificate. All failed before the first turn. We retained the errors, excluded both sides of each affected group and replaced them in matching order with 18 and 19. The 14 original complete pairs yielded −3.045 ms [−5.315, 1.265] for Auto. A 799.16 ms fixed turn and a 338.02 ms Auto turn remain in the data. The fixture also logged WinError 10053. A common cause is unconfirmed.

计入所有慢样本，Auto 算术均值从 96.732 降至 95.038 ms，固定模式从 81.914 升至 102.357 ms。混合 128 轮的均值从 93.027 升至 96.868 ms。中位数改善不能保证每次请求都更快。

With slow samples included, the arithmetic mean fell from 96.732 to 95.038 ms for Auto and rose from 81.914 to 102.357 ms for fixed mode. Across all 128 turns per side it rose from 93.027 to 96.868 ms. The median benefit does not extend to every request.

### 搜索与完成时间 / Search and final answers

[搜索数据](release-search.jsonl.gz)共 16 对进程，每个进程轮换执行三个新会话，搜索 0、1、2 次，所有命中摘要一致，全部进程退出 0。一次搜索的工具计时中位数增加 8 ms。两次搜索时，第一次增加 7 ms，第二次差异不确定。最终回答的中位数和 p95 差值区间均跨零。夹具会先发文本，并在工具调用前主动等待，故不能把首段时间当作搜索完成时间。

[Search data](release-search.jsonl.gz) covers 16 process pairs with rotating zero, one and two search sessions. All processes exited 0 and hit digests matched. The first invocation cost an additional 7–8 ms at the median. The repeated call and final answer differences were inconclusive. The fixture emits text before its scripted tool delay, so the first delta precedes search completion.

|指标 / Metric (ms)|基线 median, p95|候选 median, p95|Δ median [95% CI]|Δ p95 [95% CI]|
|---|---:|---:|---:|---:|
|0 次完成 / No search, answer|100.005, 138.417|98.979, 149.475|−1.026 [−23.522, 16.071]|11.058 [−20.188, 24.106]|
|1 次完成 / One, answer|670.015, 759.800|657.721, 715.461|−12.294 [−33.095, 18.547]|−44.339 [−56.115, 10.551]|
|1 次调用 / One, query|6, 41|14, 18|8 [6, 8]|−23 [−25, 10]|
|2 次完成 / Two, answer|813.986, 1092.633|803.331, 1144.404|−10.656 [−188.899, 29.94]|51.771 [−0.192, 111.74]|
|第 1 次 / Two, first|6, 10|13, 25|7 [5, 8.5]|15 [7, 17]|
|第 2 次 / Two, repeat|7, 8|6, 7|−1 [−2, 1]|−1 [−1, 0]|

资源指标也有波动。八轮进程 CPU 中位数 1468.75→1414.06 ms，峰值工作集的中位数 97.00→95.93 MiB，启动中位数 3663.91→3663.36 ms。一次搜索的 CPU p95 从 1500 增到 1546.875 ms，差值区间 [31.25, 93.75]，样本只有 16 对，p95 在这里是最大值。

For eight-turn processes median CPU time went from 1468.75 to 1414.06 ms, median peak working set from 97.00 to 95.93 MiB and median readiness from 3663.91 to 3663.36 ms. One-search CPU p95 increased from 1500 to 1546.875 ms [31.25, 93.75] for the difference. With 16 pairs this percentile is the sample maximum.

Debian 默认 release 单任务编译被内核终止，rustc 匿名常驻内存为 13,494,304 KiB。仓库的 Linux 发布设置（opt-level=s，64 个代码生成单元）和 opt-level=1、256 单元尝试也分别在 12.4、12.5 GiB 峰值触发内存限制。主动停止的 512 单元尝试没有产物。临时文件映射的独立编译实验出现 SIGSEGV，已放弃。无 Linux release 测量，未更改系统交换空间。

Debian killed the default single-job release compiler at 13,494,304 KiB anonymous RSS. Linux packaging flags (opt-level s, 64 codegen units) and a level 1 trial with 256 units also exceeded the memory budget. The 512-unit attempt was stopped. An isolated file-backed allocation experiment crashed and was discarded. There are no Linux release timings. System swap was unchanged.

在两份干净检出各自的独立 target 下执行构建，分别将服务器复制到固定路径，再在 QA 工作树执行回放。以下变量是两个服务器和新输出目录的绝对路径。第二批将原始脚本的运行顺序反转，补测使用 --start 18、17、19 各 --pairs 1，分别写入新目录。

Build in each clean tree using independent targets. Pin the two executables as absolute paths, then replay from the QA tree. Repeat the original script in reverse order with fresh output paths. Replacement groups used --start 18, 17 and 19 with --pairs 1 in separate directories.

```powershell
$env:CARGO_BUILD_JOBS = '1'
$env:CARGO_INCREMENTAL = '0'
$env:RUST_MIN_STACK = '134217728'
cargo build --locked --release -p alephcore --bin aleph-server
$env:PYTHONPATH = (Resolve-Path qa).Path
python qa/mode_profiles_bench.py $base "$out/origWB" --web
python qa/mode_profiles_bench.py $candidate "$out/origWA" --web
python -m mode_round2.run $base $candidate "$out/webW" --start 0 --pairs 17
python -m mode_round2.run $base $candidate "$out/searchW" --search --start 0 --pairs 17
$records = 'docs/superpowers/runs/2026-12-13-mode-performance-and-size'
python -m mode_round2.report "$records/release-pairs.jsonl.gz"
python -m mode_round2.report "$records/release-search.jsonl.gz"
```

## Linux 配对 Shell / Paired Linux Shell

三次均通过。每次启动新的非特权 systemd 用户服务，进程均退出 0，分别用时 0.70、0.69、0.68 秒。实测 [Core 配对入口](../../../../src/gateway/server/connection/rpc/tests.rs) 到 [固定消费者](../../../../src/gateway/execution_engine/shell_effect.rs) 的授权链。测试用进程内的配对请求和审批事件，实际启动 Sandbox Provider 与 jq 1.7。批准前和无效请求未写入有效输入，单次批准后写入 6 字节，jq 在 EOF 前返回 `{"kind":"array","count":2}`。未通过图形界面点击审批。

Each fresh unprivileged systemd unit exited zero. The test drives Core pairing and approval in process and runs the actual Sandbox Provider and jq 1.7. Rejected operations did not advance the input. A permitted write delivered six bytes and jq produced the expected result before EOF. This exercises the effect path without a graphical approval dialog.

|产物 / Artifact|SHA-256|
|---|---|
|Sandbox 26.9.1, protocol 2|c8ea41c4956e48e39585b150593639c24c01dab7c3b23f6c9f3bd8b020be180b|
|Linux test runner|2aab25a5d4ed4524261df1c526cd48bc361c0989abb1bae69ac64d16f634251c|
|Paired JSONL launcher|e59a530192d3b42a9ed796e7bc5ee5c12a8c87a6816924aeb2d4e1c9ee85edd1|

Debian 只有 13,916 MiB 内存且无交换空间。完整测试编译和只剔除其他测试函数的尝试均触发 OOM。另一次为避免与并发任务争抢内存，主动停止编译，外层返回 0 但日志为 TERM，未计成功。最终在 d2c9f15941 的独立副本屏蔽无关测试模块和函数，补回共享测试依赖后得到 122 个测试入口。逐一比对 2,198 个文件，移除这次加的 2,087 个测试模块标记和 22,129 个测试函数标记后与干净检出逐字节相同。三个目标函数体单独比对一致。只执行上述一项，另 121 项被过滤。第一次只完成 stage_provider，启动器因缺少默认版本退出 2，调用同一安装脚本的 select_provider 后通过。

Debian has 13,916 MiB and no swap. The full test build and function-only filtering hit OOM. A voluntarily stopped build returned wrapper status zero but TERM in the service log and was discarded. A separate copy of d2c9f15941 excluded unrelated test modules and functions. Restoring shared test helpers yielded 122 registered cases. Removing the added test gates reproduced all 2,198 original files byte for byte. We independently matched the three exercised function bodies. One case ran per invocation with 121 filtered out. The launcher initially exited 2 until select_provider installed the revision selector after stage_provider.

在内存充足的主机可直接用完整 Core 测试程序。SERVER 指向与 Sandbox 同目录安装的服务器，TEST_BIN 为 cargo test --locked -p alephcore --lib --no-run 生成的测试程序。以下命令还原[上次实机验证](../2026-11-26-shell-capability-jsonl-verification.md)启动器的关键步骤。

On a host with sufficient memory use the unfiltered Core test executable as TEST_BIN. SERVER must be staged with its selected Sandbox Provider. Run as the regular user with cgroup delegation.

```bash
set -eu
root=$(dirname "$(realpath -e "$SERVER")")
test -f "$root/aleph-providers/sandbox/default-revision"
runner=$(mktemp "$root/paired-jsonl.XXXXXXXX")
trap 'rm -f -- "$runner"' EXIT
cp "$TEST_BIN" "$runner"
chmod 700 "$runner"
case_name=gateway::server::connection::rpc::tests::paired_shell_approval_reaches_fixed_consumer
systemd-run --user --wait --pipe --collect -p Delegate=yes -p DelegateSubgroup=supervisor \
  -p RuntimeMaxSec=60s --working-directory="$root" --setenv=RUST_MIN_STACK=134217728 \
  --setenv="ALEPH_TEST_FIXED_JSONL_SERVER=$SERVER" "$runner" --ignored --exact "$case_name"
```

### 配对 Panel 的审批与清理 / Paired Panel approval and cleanup

这项额外测试使用 [Panel 协议夹具](../../../../tests/paired_shell_gateway.rs) 和独立的系统服务。原夹具超时，跟踪显示 Chat 资源不可用。按生产启动顺序注册 Gateway 资源后，请求到达工具层，但 Chat 下 bash 只有精简模式，未提供 jsonl_inspect。修订夹具显式选择 Work，保留原有权限、输入和最终状态断言。真实 Panel 协议请求由测试代码发出，未操作窗口。

This additional test drives the Panel protocol inside delegated services. The original fixture timed out before approval because the Chat resource was missing. Mounting Gateway resources exposed a second fixture problem. Chat supplied a reduced bash schema without jsonl_inspect. Explicit Work selection exercises the full tool while retaining all assertions. No window interaction was involved.

实测输入副本为 CRLF，SHA-256 为 `f81a7d218c65dbe897a5fa683b61aac784aaddb696411f31f18d1ee63ae92694`。统一为 LF 后与提交 `06640928c1` 中的文件逐字节相同，SHA-256 为 `ba361291e49e09119ea6fe95ced22810ced9c3bfc13f4bf184a496514b10f0a4`。同一测试源文件分别链接基线和候选的 test-helpers 产物。按 Cargo 指纹选择依赖，rustc --test 使用绝对路径引用原测试模块。两侧依赖名称相同，核对了不同的库内容与测试程序哈希。

Normalizing the CRLF test copy to LF produced a byte match with commit 06640928c1. The same source was compiled against each side’s test-helpers artifacts with rustc --test. The module paths were made absolute. Cargo fingerprints determined the dependency set. Matching artifact names were disambiguated by hashing each library and executable.

|SHA-256|dc13659a00|1f52c95552|
|---|---|---|
|alephcore rlib|7e5eb164e4f0f43b745568a46ba2ef55aecdce123d74083e81bbdeb9c5ebc21b|2a66e1f41ee1d4b8397342e16d42768be4264564545d2b2b513f6ac8631d75dc|
|Runner|d1f77f989efe8e9601975f4e36dd4f7c9c485a378def3c480ba9a77aeb4608ea|5a9e47610c3e8802e7d89a8f5e6f9a5a9ad2e355b51642d92034d1f3c923840d|

|场景 / Scenario|基线 / Baseline|候选 / Candidate|
|---|---|---|
|normal|0, 4.87 s|0, 4.82 s|
|child-exit|0|0|
|demote, device, permission, policy-reload, agent, agent-replace, session-tier, archive, workspace, stop|101 each|101 each|
|disconnect, capability, busy|101, 101, 0|0, 0, 101|
|另三轮 / 3 extra runs, disconnect|101, 0, 101|101, 0, 101|
|另三轮 / 3 extra runs, capability|101, 101, 101|101, 101, 101|
|另三轮 / 3 extra runs, busy|101, 101, 0|101, 101, 101|

首轮各 16 项，基线失败 13 项，候选失败 12 项。逐一交替复测有差异的三项，先后顺序为基线先、候选先、基线先。合计 40 次失败都先通过了待处理输入的拒绝断言，随后在第 471 行等待 Killed 时失败，外层再超时。单独跟踪 demote 时观测到正常结束 Done(0)。未证明每次都以同一种状态结束，也未证明导致这个差异的时序。保留最终状态断言，配对 Shell 的撤销清理仍未通过。

The first 16 runs per build had 13 baseline and 12 candidate failures. We repeated the three discordant cases, alternating which side ran first. In all 40 failures the pending input denial matched before the wait for Killed failed on line 471. The outer timeout followed. An isolated demotion trace observed Done with exit code 0. The other final states and event ordering remain unresolved. The cleanup assertion is unchanged and revocation cleanup has not passed.

在已选择 Sandbox 版本的同一安装目录放置该测试程序，逐例记录退出码。用上面的 TEST_BIN 运行 Core 单测，下面的 PANEL_TEST 来自 cargo test --locked -p alephcore --features test-helpers --test paired_shell_gateway --no-run。

Stage PANEL_TEST beside the selected Sandbox Provider. Build it with the command above and record each exit independently.

```bash
failed=0
for variant in normal demote device disconnect permission policy-reload agent agent-replace session-tier archive workspace capability stop child-exit busy cancelled; do
  p=$(mktemp -d "$root/../panel.XXXXXXXX")
  mkdir -m700 "$p/home" "$p/tmp"
  args=()
  if [[ $variant != normal ]]; then args+=(--setenv="ALEPH_TEST_SHELL_MUTATION=$variant"); fi
  rc=0
  systemd-run --user --wait --pipe --collect -p Delegate=yes -p DelegateSubgroup=supervisor \
    -p RuntimeMaxSec=60s --working-directory="$PWD" --setenv=RUST_MIN_STACK=134217728 \
    --setenv="HOME=$p/home" --setenv="TMPDIR=$p/tmp" --setenv="ALEPH_HOME=$p/home/.aleph" \
    "${args[@]}" "$PANEL_TEST" --ignored --exact paired_panel_queue_reaches_fixed_jq_after_once_approval \
    >"$p/result.log" 2>&1 || rc=$?
  echo "$variant $rc $p"
  if ((rc)); then failed=1; fi
done
test "$failed" = 0
```

## Rust 工作区 / Rust workspace

工作区有 44 个包。第一次 Windows 工作区编译暴露了未启用 TSX 的构建错误。只有返回 None 的分支时，编译器无法推导监听进程 ID 的类型（E0282/E0283）。[标注返回类型](../../../../desktop/nsh-shell/src/local_service.rs)为 Option<u32> 后，桌面库和测试目标通过编译。以下工作区拆分以 `1f52c955528b5ffbb5c2d854e2b1de6309ed755c` 为准。Windows 工作区整体重试在编译 Core 测试时耗尽内存，LLVM 报错，Cargo 退出 101。以下数据不能合并为一次全绿运行。

The workspace has 44 packages. With TSX disabled the only branches returned None and type inference failed on Windows (E0282/E0283). Annotating the listener PID as Option<u32> unblocked the desktop library and its tests. The split runs below use 1f52c95552. The Windows workspace retry stopped at the Core test build with LLVM out of memory and Cargo exit 101. Split runs and retries are reported separately.

### Windows Core 全量单元测试 / Windows Core unit suite

[分批记录](rust-results.json)列出测试结果、失败名称、退出码和各自原始日志的 SHA-256。原始日志留在隔离目录。编译失败的记录以 suites=0 和 build_error 标识。

[Batch records](rust-results.json) list test totals, failing names, exit codes and SHA-256 hashes of private logs. Build failures have zero test suites and a build_error field.

首次全量运行使用 1be7f66c26 的 Windows 开发测试程序。21,537 通过、51 失败、41 忽略，0 过滤，耗时 3,443.88 秒，退出 101。初次构建未嵌入完整技能。四个测试直接报告内置技能为零。R10 测试要求代码减少时同步收紧上限，实测 5,766 行低于原上限 5,784，已在 c077f062ef 收紧。其余失败包括 Windows 路径与换行、插件、服务就绪及 IPC。以下复跑按原测试名筛选，未改写首次结果。

The 1be7f66c26 Windows unit executable ran without filters. In 3,443.88 seconds it reported 21,537 passed, 51 failed and 41 ignored, exit 101. Four tests explicitly reported an empty bundled skill set. The R10 test required lowering the line ceiling from 5,784 to the measured 5,766, done in c077f062ef. Other failures included Windows paths, line endings, plugins, readiness and IPC. Reruns below do not replace those outcomes.

- 同一程序改用仓库外临时目录并启用 Git 长路径，51 项中 6 项通过，45 项失败。恢复的是 4 个 Sandbox 工作树测试、1 个 Team 工作树测试和 1 个仓库根目录测试。 / With an external temporary directory and long Git paths, six of 51 passed (four Sandbox worktree tests, one Team worktree test and one Git root test). The remaining 45 failed.
- 在权限受限的新用户数据目录单独复跑 13 项，9 项通过，4 项失败。通过的为 7 项 PTY 安装和 2 项终端配置测试。 / In a fresh private user directory, nine of 13 passed (seven PTY installation and two terminal configuration tests), four failed.
- 核对两个子模块后，在 1f52c95552 重编单独的 Core 测试。单任务、关闭增量编译和调试信息，LLVM 仍报告内存不足，退出 101，未运行测试。 / After verifying both submodules, rebuilding the Core tests alone at 1f52c95552 with one job, no incremental builds and no debug symbols exhausted LLVM memory, exit 101. No tests ran.

将 Core 的测试代码生成单元设置为 512 后，06640928c1 的整包测试编译仍耗尽内存，退出 101。该提交与 1f52c95552 只有三个集成测试文件不同。随后在独立工作树分批编译，保留两个子模块。第二个半批次也耗尽内存，因此将它一分为二。三份测试程序的测试名并集与原完整程序逐名一致。分批执行时进程状态、测试顺序和编译期可见的其他测试函数会改变，不能证明单进程运行也会得到同一结果。

At 06640928c1 a retry with 512 codegen units for Core also exhausted memory, exit 101. Only three integration test files had changed since 1f52c95552. We built separate test programs in a clean worktree with both submodules. The second half exceeded the memory budget and was split again. The union matched the original executable by test name. Process state, ordering and the other test functions visible at compile time differ from a single full run.

|文件分组 / File partition|程序 SHA-256 / Binary digest|列出 / Listed|去重后 / Selected|
|---|---|---:|---:|
|0, 2|5b01a7f652afe48d00433e80b19a8b72f2ff5fe6622cc9a918eda09ae29d4d99|10410|10410|
|1|88652e89665570aabf0174f8f35d58fca9becdd5365c725d75bf09dcc5b54107|6101|5941|
|3|7c7a9185401719bff38fd0fb0c5a588b8a41d3044850dea4c6ebfd90b38360da|5438|5278|

复现时优先运行下方完整命令。为复核这次内存受限的结果，可在额外的干净工作树、相同 Windows 工具链和单任务设置下使用以下方法。TEMP、TMP、HOME、USERPROFILE 和 ALEPH_HOME 指向仓库外的私有目录，启用 Git 长路径。设置 CARGO_PROFILE_DEV_DEBUG=0、CARGO_PROFILE_TEST_DEBUG=0、CARGO_INCREMENTAL=0、RUST_MIN_STACK=134217728。

Prefer the unfiltered commands below. To reproduce the memory-constrained run, use a separate clean worktree with the same Windows toolchain and one Cargo job. Use external private directories for the five variables above, enable Git long paths and set the four build variables as shown.

1. 对 Git 跟踪的 src 下 Rust 文件，以仓库相对路径（UTF-8，正斜线）的 SHA-256 首字节模 4 分组。使用 tree-sitter 0.25.2 和 tree-sitter-rust 0.24.2 在统一为 LF 的副本定位直接修饰函数的 #[test]、#[tokio::test] 及其带参数形式。跳过 paired_shell_approval_reaches_fixed_consumer。 / Partition tracked Rust sources under src by the first SHA-256 byte of their UTF-8 slash-separated relative path modulo four. On LF copies locate the specified function attributes with the pinned parsers and leave the named Shell test untouched.
2. 每轮在分组外的目标属性前插入 #[cfg(any())]，分别插入 11,581、16,011、16,666 次。验证去掉新增标记可还原文件原文，再执行 cargo test --locked -p alephcore --lib --no-run --message-format=json。将返回的测试程序复制到同目录独立文件名，恢复源码并确认 git status 干净。 / Gate only the selected test attributes outside each partition, verify reversibility, compile with the command shown, pin each binary under its own name in the same directory and restore a clean tree before execution.
3. 用 --list --format terse 和 --list --ignored --format terse 分别比较名称。按表中顺序用 --exact 和逐个 --skip 去重，再次列出并验证集合。每批 --test-threads=1。将名称排序后用 LF 连接、不加末尾换行，全部 21,629 项 SHA-256 为 42a3a02428d2553de649b847dc22ea2479b470e52615c9b682ad2bd11bc1f3b7，41 个忽略项为 281be966dc7a4e5bc9d1af0f6d9477ffc51e6b712e4c986c62b65f77fa44f311。 / Compare all and ignored manifests separately. Skip prior exact names, verify disjoint filtered manifests, then run serially. The digests above use sorted names joined by LF with no trailing newline.

|Core 执行 / Run|通过 / Pass|失败 / Fail|忽略 / Ignored|耗时 / Seconds|退出 / Exit|
|---|---:|---:|---:|---:|---:|
|runpart0|10366|27|17|2208.76|101|
|runpart1|5930|0|11|867.65|0|
|runpart2|5261|4|13|667.37|101|
|去重 / Disjoint total|21557|31|41|3743.78|—|

剩余 31 个失败名称均在首次 51 项中。只选择这 31 项再次串行运行，27 项和 4 项两组分别在 39.58 秒和 3.99 秒内全部再次失败，均退出 101。这两次复测仍是按组运行，不能排除组内相互影响。内置技能检查、R10 三项检查、取消搜索、跳过旧记录回退标签和已准入调用换包测试通过。

All 31 failures were present in the original 51. Rerunning just those names in two groups of 27 and four reproduced every failure in 39.58 and 3.99 seconds, both exit 101. This does not exclude interactions within each group. Bundled skill checks, all three R10 guards, cancelled search, legacy route suppression and reload during an admitted call passed.

|区域 / Area|失败数 / Failures|观测 / Observed|
|---|---:|---|
|Gateway local IPC|20|端点挂载、收发和超时等失败。Windows 客户端报告不可用。 / Endpoint startup, channel and timing failures. Windows client reports unavailable.|
|Browser, file operations|4|快照换行差异 1 项，用户目录和路径断言 3 项。 / One snapshot line-ending discrepancy and three home/path assertions.|
|Extensions|3|命令路径、Wasm 路径前缀、监听器运行数据识别。 / Command path, Wasm prefix, watcher runtime-data recognition.|
|Gateway execution, runtime, startup|4|两项项目技能为空的预期、安装终态事件及启动失败错误类型。 / Two empty project skill expectations, a missing terminal install event and a startup error mismatch.|

与 1be7f66c26 的首次运行相比，失败数减少 20 项。构建资产、临时目录、测试分组与 R10 上限同时变化，不把差额归因于单一改动。首次完整运行也已经包含模式优化，无法据此判断 31 项在优化前的 Windows 程序上是否失败。

The 20 fewer failures relative to the first 1be7f66c26 run coincided with asset, directory, grouping and R10 changes. Both runs already included the mode optimizations. This comparison cannot establish whether all 31 failed on the earlier Windows baseline.

### Debian 其余 43 个包 / Other 43 packages

`cargo test --locked --workspace --exclude alephcore --no-fail-fast` 退出 101。137 条测试结果共 5,274 通过、10 失败、34 忽略。下面复跑使用同一批二进制。

The command above exited 101. Across 137 test summaries, 5,274 passed, 10 failed and 34 were ignored. The follow-ups used the same product binaries.

|首次失败 / Initial failure|复测 / Follow-up|
|---|---|
|8 × aleph-browser-provider, NoFfmpeg|任务目录解包 Debian FFmpeg 7.1.6，限定进程 PATH 和 LD_LIBRARY_PATH。录制组 23/23 通过，30.83 s。 / Private FFmpeg and libraries, all 23 recording tests passed in 30.83 s.|
|1 × aleph-client, local_panel_voice_abort_uses_exact_wire_lane_and_timeout_retires_socket|外层超时 Elapsed，单独执行三次均通过，未确定原因。 / Outer timeout, three isolated passes. Cause unresolved.|
|1 × aleph-nsh-shell, help_returns_before_the_native_event_loop|[启动测试](../../../../desktop/nsh-shell/tests/launch_arguments.rs)要求本地模式不会启动服务，与打包版行为相反。改为分别检查本地启动或复用 Core、--connect 连接现有 Gateway 且不保存覆盖值。 / The stale blanket promise that no service starts conflicted with packaged Local. Check Local startup or reuse and the one-launch remote override separately.|

桌面程序 SHA-256 为 `cb7a7a837bd647e5723701edf1c60153f92348d8e083beffb589fefe3971230e`。用 rustc --test 分别编译修改前后的启动参数测试，指向同一个程序，7 通过 1 失败（0.32 秒）→ 8 通过（0.33 秒）。仅修改断言。可用 `cargo test --locked -p aleph-nsh-shell --test launch_arguments` 复跑。

Both rustc --test harnesses targeted that same executable. Before the assertion update, seven passed and one failed in 0.32 s. Afterwards all eight passed in 0.33 s. Only the test changed.

### Core 集成测试与文档测试 / Core integration tests and doctests

Debian 的 Cargo 清单列出 170 个集成测试目标。按默认特性每批最多 16 个，另跑需要 test-helpers 的 10 个。串行构建和测试，使用独立 HOME、TMPDIR 与真实 UID。两个 bin 都声明 test = false。表中保留第一次结果，单独重跑不回填。

Cargo metadata listed 170 integration targets. Batches of up to 16 ran serially in isolated user directories, followed by the 10 helper targets. Both binaries disable the test harness. Reruns do not replace these first results.

|Debian|目标 / Targets|通过 / Pass|失败 / Fail|忽略 / Ignored|
|---|---:|---:|---:|---:|
|Default integration|160|810|11|8|
|test-helpers, libtest|9|114|0|10|
|test-helpers, plugin_lifecycle_roundtrip|1|VERDICT PASS, 86 checks|0|0|
|alephcore --doc|1|30|0|72|

用 dc13659a00 重建、重跑其中 8 个集成目标，复现 10 个同名失败。第 11 个是依赖元数据，传入同一检出的完整 cargo metadata 后通过。下列对照不构成对未测试路径的结论。

Rebuilding eight targets at dc13659a00 reproduced ten failures by test name. The remaining dependency check passed with full metadata for the tested tree. These comparisons cover only the exercised paths.

|目标 / Target|实测 / Observation|
|---|---|
|gateway_http_probes|启动回执前服务器已置 ready，原测试连续三次期待 503 得到 200。[修订](../../../../tests/gateway_http_probes.rs)先等实际监听地址与启动回执，验证就绪，再切换标志检查 503、200。相同依赖单独编译，连续三次 2/2 通过。 / The old test expected 503 after startup had already marked the service ready. Await the bound address and receipt, verify readiness, then exercise both states. Three passes of both tests with the same dependencies.|
|modularization_import_guards|ALEPH_TASK9_METADATA_JSON 指向本次检出的完整依赖元数据后 7/7 通过。 / All seven passed with explicit metadata.|
|nostr_contract_test, nostr_protocol_test|两项预期拒绝私信，测试模式提前返回。未证明生产环境发送了私信。 / The test path returned before DM rejection. No production transmission was demonstrated.|
|panel_http_publication, panel_project_rpc|HTTP 404，发现结果多出 aleph。 / HTTP 404 and an extra aleph discovery entry.|
|qa_fixture_hygiene|README 缺 a2a，motion_native_linux.sh 直接设置 HOME。 / Missing a2a inventory entry and direct HOME assignment.|
|spec_c_invariants|doctor.rs 的数据库打开方式和 daemon.rs 的单例所有者检查失败。 / Database open and singleton ownership checks failed.|
|whatsapp_fake_runtime_test|模拟入站消息超时。单独三次均为 3 通过、1 失败，基线相同。 / Fake inbound delivery timed out. Three isolated runs had 3 passes and 1 failure each, also reproduced at baseline.|

```bash
export CARGO_BUILD_JOBS=1 CARGO_INCREMENTAL=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0
export RUST_MIN_STACK=134217728 RUST_TEST_THREADS=1
cargo test --locked --workspace --no-fail-fast
# To reproduce the split, run each command independently, preserving nonzero exits.
cargo test --locked --workspace --exclude alephcore --no-fail-fast
cargo test --locked -p alephcore --lib --no-fail-fast
cargo test --locked -p alephcore --doc
cargo metadata --locked --format-version 1 > "$out/metadata.json"
export ALEPH_TASK9_METADATA_JSON="$out/metadata.json"
python3 - "$out/metadata.json" <<'PY'
import json, subprocess, sys
p = next(p for p in json.load(open(sys.argv[1]))['packages'] if p['name'] == 'alephcore')
failed = []
for helpers in (False, True):
    names = sorted(t['name'] for t in p['targets'] if t['kind'] == ['test']
                   and ('test-helpers' in t.get('required-features', [])) == helpers)
    for i in range(0, len(names), 16):
        args = ['cargo', 'test', '--locked', '--no-fail-fast', '-p', 'alephcore']
        if helpers:
            args.extend(['--features', 'test-helpers'])
        for name in names[i:i+16]:
            args.extend(['--test', name])
        rc = subprocess.run(args).returncode
        if rc:
            failed.append((args, rc))
print(failed)
sys.exit(bool(failed))
PY
```

## QA 自检 / QA checks

四组 Python 测试（test_auto_mode_ipc、test_mode_profiles_bench、test_mode_round2、test_mode_round2_stream）分别通过 4、5、12、1 项。Capability 接线审计没有新断线。Ruff 静态检查通过，模式 QA 及其测试 13 个文件格式检查通过。共享的 [fixture_provider.py](../../../../qa/nsh_s3_chat/fixture_provider.py) 在基线和候选均未通过 Ruff 默认格式检查，保留原文件风格。重新从发布样本离线生成了 IPC、release 和搜索三组统计。

The four Python suites above passed 4, 5, 12 and 1 checks. The Capability audit found no new wiring breaks. Ruff lint passed and all 13 mode QA files passed formatting. The shared fixture failed default Ruff formatting on both baseline and candidate. Its existing style was retained. We recomputed the IPC, release and search reports offline from the published samples.

## 复现 / Reproduction

在已初始化两个子模块的候选检出中执行。用独立的绝对路径指定 SERVER。Linux 的临时目录要位于当前用户的私有路径下，在线实验用已授权且已登录的 Pi 客户端，单独选择执行。原始测试目录可能含临时配对数据，不发布。

Run from the candidate checkout with both submodules initialized. Set SERVER to the absolute path of the pinned executable. Use a private Unix path. The optional live command uses an already authorized Pi client. Keep transient pairing data in the private test directory.

```bash
set -eu
umask 077
out=$(mktemp -d "$HOME/.m2.XXXXXXXX")
export TMPDIR="$out" PYTHONPATH="$PWD/qa" PYTHONDONTWRITEBYTECODE=1
sha256sum "$SERVER"
python3 qa/auto_mode_gateway.py "$SERVER" "$out/ipc" --interrupts
python3 qa/auto_mode_dual.py "$SERVER" "$out/dual"
python3 -m mode_round2.recover "$SERVER" "$out/control" control
python3 -m mode_round2.recover "$SERVER" "$out/legacy" legacy
python3 -m mode_round2.reload "$SERVER" "$out/reload"
```

```powershell
$env:PYTHONPATH = (Resolve-Path qa).Path
python -m mode_round2.live --live $server $newOutput $piCliJs $providerAndModel
```
