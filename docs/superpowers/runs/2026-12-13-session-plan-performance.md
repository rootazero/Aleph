# 会话清单性能复验 / Session checklist performance study

[设计 / Design](../specs/2026-12-13-session-plan-performance-design.md) · [计划 / Plan](../plans/2026-12-13-session-plan-performance.md) · [历史验收 / Previous run](2026-12-13-session-task-capability.md)

## 工作范围 / Scope

从启动时本地 main 的 `c5d9751621f0a4a272c134e2a583de9490da075c` 建立 B 和 C。历史 A 为 `f43154b5c9`。旧轮千项写入和重连的 p95 差距为 6.044 和 0.349 ms。两者来自合并前，不与本轮合并。合并后 `projection_host.rs` 的 OwnedDelta 仍安装清单注册，`event_admission.rs` 在同一版本检查清单和已读回执。

B and C forked from the same local main at startup. Historical A is separate. The prior pre-merge p95 gaps of 6.044 ms for writes and 0.349 ms for recovery stay outside this sample. The integrated projection still installs the checklist registration and the connection checks both plan and read-receipt delivery.

## 参考实现 / Reference implementations

在隔离源文件副本运行 Graphify 0.9.121 的 `graphify update . --no-cluster`。覆盖为含节点文件数 / 选取文件数。Aleph 遗漏 canvas_frame.html，另外两项遗漏包括本地化与说明文件。文件命中不保证符号齐全。版本、范围、缺项与日志在本机 `graphs/`。按源码列出逻辑写入，不把一次调用视为一次物理 I/O。

Graph coverage counts files represented by nodes in isolated source extracts. Aleph omitted canvas_frame.html. Other gaps include locales and prose. File coverage does not imply complete symbol coverage. Local graphs/ records revisions, inputs, omissions and logs. Writes below are logical calls, not disk operations.

| 项目 / Source · SHA · coverage | 身份与编号 / Identity | 写入 / Persistence | 分发与恢复 / Recovery | 渲染 / Rendering |
|---|---|---|---|---|
| Aleph c5d9751621 · 52/53 | 会话绑定路径、固定号 / session path, stable numbers | 有变化时替换 Markdown，另提交绑定 / replace changed document, commit binding | 完整事件、版本和历史 / full event, stamp and history | 折叠单行、按编号展开 / one line, expand by number |
| rpiv-mono 7c669d0837 · 48/63 | 会话 nextId / session nextId | 变更一次 appendEntry / one append per change | 分支重放 / branch replay | 浮层 / overlay |
| pi-tasks c820715be1 · 12/12 | 存储 nextId / store counter | 加锁读 JSON，临时文件替换 / locked reload and rename | 重新读文件 / reload | 排序再截取 / sort and slice |
| pi-cc-extensions 9c06da2226 · 44/44 | 外部 ID / supplied IDs | 渲染器无写 / none in renderer | 解析工具结果 / parse tool result | 限行 / capped rows |
| cordis 62a4329abd · 9/9 | 事件名 / event name | 事件层无清单写 / none in event layer | 多种派发模式，无清单恢复 / dispatch only | 无 / none |
| pi durable 8d91521bf5 · 103/103 | 提交序列 / commit_seq | 存储事务 / transaction | 持久任务表 / task records | 无清单视图 / no checklist view |
| deepseek-harness da0d984253 · 28/36 | 拒绝重复项 / rejects duplicates | 一次 todo/write 全量追加 / one full append | 投影折叠与宿主事件 / projection fold and host events | 全量 map / full list |

核查入口 / Source anchors — `packages/rpiv-todo/todo.ts:91`, `src/task-store.ts:161`, `extensions/renderer/tool/ccstyle-tool.ts:599`, `packages/core/src/events.ts`, `packages/durable/src/storage/store/commit.ts`, `packages/todo/tool-todo/src/index.ts:238`. 外部实现没有同时提供本项目的旧 Markdown、同名编号、共享路径所有者和版本约束，不能直接用其写入次数推导加速。 / None of these paths demonstrates equivalent legacy Markdown, duplicate numbering, shared owners and version handling together. Their call counts cannot predict speedups here.

**结论 / Verdict** · 本轮仅保留 QA、测试和文档。 / Only QA, tests and documentation remain.

## 保留判据与结果 / Decision and evidence

**撤回单次扫描。没有证实千项等待缩短。** B 与交付树的生产代码相同。实验提交 `9970fe4c53` 在遍历 Plan 时同时收集任务和编号标记，省去第二次提取与扫描，保留文档和终态两次必要校验。保留重名、Unicode、勾选省略号、乱序和重复标记的回归测试。目标是重连历史。三批相对配对差区间都覆盖零。本轮未观察到单次扫描能抵消磁盘提交、转存索引、事件和历史处理的整体等待。没有达到 100× 或生产代码减半。

**Rolled back the single pass. No proven reduction in user wait.** Production matches B. C1 scanned the Plan section once for both rows and metadata, retaining document validation and terminal receipt decoding. Regression coverage survives. All three paired intervals for the targeted reconnect metric include zero. Neither long-term target was reached.

- 本机 Apple M3 Max，14 核，36 GiB，macOS，Rust 1.99.1，Python 3.14.2，websockets 16.0。各树独立 release、数据与进程。计时期间本轮构建不并行，其他工作负载未停。启动、顺序、负载、二进制哈希、输入摘要和错误在本地证据中。 / Independent release builds, profiles and processes on one Mac. No concurrent builds from this study during timed runs. External load remained uncontrolled. Local manifests and logs capture order, loads and identities.
- 写入从匹配的 stream.tool_start 至 stream.tool_end，字节仅计结束载荷。重连含新 WS、连接、历史、解码与内容核验。legacy 在转存时先额外查一次历史，first_read 直接计首次读取。两者分别对照预期输入。终端以 tmux 取屏，轮询和进程调度都计入可见时延。 / Time matched tool boundaries, counting only end payload bytes. Reconnect includes a fresh WS through verified history. Legacy pre-reads after spill. First-read has no pre-read. TUI timing includes tmux polling and scheduling. 6 项和千项的最后取屏间隔中位数分别为 20.219 和 21.100 ms。 / Median final capture gaps were 20.219 and 21.100 ms for six and 1,000 items.
- 主测每批 4 组新进程，每组 5 对，交叉平衡启动与执行顺序，预热后每对每侧 30 次。每对取最近秩 p95，在四个顺序组合内重抽 10,000 次，列相对差中位数和 95% 区间。组内共享进程会相关，仅 4 个独立启动组，另做逐组剔除。B/B 两批区间最远端冻结为写入 13.781%、重连 48.085%。两批上界均需低于负门槛，分层方向一致，剔除一组不反转。追加一批复核歧义，未重设门槛。 / Four fresh process pairs per batch, five matched blocks each, 30 observations per side per block after warm-up. Stratify the 10,000 paired resamples by launch and execution order. Blocks within a process can correlate. Require both upper bounds beyond the negative control margin, agreement across orders and no leave-one-group-out reversal. The ambiguity replicate does not reset thresholds.
- B/B 全部 8,800，B/C1 全部 11,200 个阶段观测，均零错误。后者含主测 7,200，辅助 4,000。短输入、首次读与终端每对仅 1–3 次，独立于主测。辅助组不足以通过完整门禁。各组 p99 在每侧少于 100 次时取最大值。5 项第二批第 11 对 C1 首次计时写入 951.916 ms，其余 79 次均低于 100 ms。千项终端首批 C1 重连最大 1,176.802 ms。原因未知，均未剔除。 / No errors in either grid. Guard cells use one to three trials per side per pair. These are screens only. Small-sample p99 equals the maximum. The two unexplained outliers remain included.

### 主测 / Primary

时间单位 ms，分位为各侧合并值，倍数为左侧 p95 除以右侧 p95。配对差为右减左，负数较快。胜组按右先、左先列，各 10 对。末列依次为右先跑、左先跑、右先启动、左先启动的相对中位差（%）。每对只有 30 次，p95 为第 29 个有序值，p99 为最大值。合并分位与各对统计方向可以不同。

Times in ms. Pooled percentiles and left/right p95 ratios describe the sample. Negative paired differences favor the right side. Wins split by right/left running first, ten each. Last column shows relative medians for execution right/left first then launch right/left first. Per-block p95 and p99 are ranks 29 and 30. Pooled and paired signs can differ.

| bb=B/B · c1=B/C1 | 阶段 / Phase | n/侧 | B p50/95/99 | B₂ or C1 p50/95/99 | 倍数 / Ratio | Δ ms | Δ% [95%] | 胜 / W | 顺序 / Order % |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| bb 1000-first-legacy 1 | write_receipt | 600 | 67.976/117.023/196.728 | 68.094/126.514/188.903 | 0.925× | -4.118 | -4.5 [-13.8,+2.0] | 6/7 | -2.0/-6.8/+3.8/-10.0 |
| bb 1000-first-legacy 1 | reconnect_history | 600 | 4.358/9.302/17.501 | 4.383/9.434/15.975 | 0.986× | 1.279 | +14.2 [-10.7,+48.1] | 4/5 | +23.3/+4.0/+22.0/-0.3 |
| bb 1000-first-legacy 2 | write_receipt | 600 | 75.249/139.555/186.770 | 75.013/152.235/207.148 | 0.917× | 2.618 | +2.7 [-9.2,+11.7] | 8/1 | -12.9/+15.9/+2.7/+1.1 |
| bb 1000-first-legacy 2 | reconnect_history | 600 | 4.939/14.989/28.272 | 5.327/17.460/32.169 | 0.858× | 0.599 | +4.6 [-20.8,+45.4] | 4/5 | +4.6/+0.9/-1.2/+9.4 |
| c1 1000-first-legacy 1 | write_receipt | 600 | 60.202/79.687/89.889 | 60.037/79.669/90.962 | 1.000× | -0.212 | -0.2 [-2.0,+1.4] | 6/6 | -0.7/-0.1/-1.5/+0.7 |
| c1 1000-first-legacy 1 | reconnect_history | 600 | 3.311/4.054/4.878 | 3.247/3.909/4.883 | 1.037× | -0.147 | -3.7 [-5.7,+0.1] | 8/6 | -4.8/-1.9/-3.8/-3.7 |
| c1 1000-first-legacy 2 | write_receipt | 600 | 60.703/86.120/157.297 | 61.589/88.934/149.125 | 0.968× | -0.943 | -1.1 [-4.9,+0.5] | 6/8 | -0.7/-3.1/+0.3/-1.3 |
| c1 1000-first-legacy 2 | reconnect_history | 600 | 3.366/6.709/9.774 | 3.305/8.470/12.581 | 0.792× | -0.168 | -4.4 [-9.8,+2.2] | 6/6 | -10.2/-2.9/-6.6/-2.9 |
| c1 1000-first-legacy 3 | write_receipt | 600 | 68.192/130.507/238.650 | 67.456/128.946/249.908 | 1.012× | 2.485 | +3.1 [-1.7,+20.4] | 4/3 | +3.9/+3.1/+6.0/+0.7 |
| c1 1000-first-legacy 3 | reconnect_history | 600 | 4.390/14.005/24.028 | 4.592/13.201/19.982 | 1.061× | -0.219 | -1.9 [-11.9,+9.9] | 4/7 | +7.7/-9.4/-1.9/-0.1 |

### 资源 / Server resources

每对 30 次负载的服务进程 CPU 增量为 ms，内存和读写为 MiB，均取 20 对各侧中位数。RSS 是采样时的驻留内存，峰值 RSS 取四个退出进程的中位数。物理读数为零可能命中页缓存。分配次数与字节仅在 P 上采集，无法证明候选分配无退化。

Median per-side server deltas per block of 30, with CPU in ms and other values in MiB. Sampled RSS differs from exit peak RSS across four groups. Zero disk reads can reflect cache hits. Allocation counters are diagnostic-only. Candidate allocation non-regression remains unproven.

| 对照 / Batch | CPU | RSS | 峰值 / Peak RSS | 峰值占用 / Peak footprint | 读 / Read | 写 / Write |
|---|---:|---:|---:|---:|---:|---:|
| bb 1 | 9168.192/8695.835 | 146.188/148.148 | 164.750/166.805 | 156.040/157.681 | 7.117/11.242 | 319.193/319.033 |
| bb 2 | 11080.546/11229.560 | 152.047/151.695 | 171.805/176.961 | 156.072/156.298 | 1.504/3.373 | 316.578/318.193 |
| c1 1 | 7050.740/7006.913 | 218.203/217.680 | 247.125/244.781 | 136.782/137.822 | 0.000/0.000 | 315.055/316.914 |
| c1 2 | 7328.029/7265.966 | 209.164/205.859 | 245.055/239.406 | 134.275/136.939 | 0.000/0.000 | 316.113/317.090 |
| c1 3 | 9101.585/9456.319 | 176.805/174.844 | 190.156/187.383 | 155.306/154.814 | 0.012/0.012 | 315.080/313.896 |

### 短清单、恢复与输入 / Guard screens

| bb=B/B · c1=B/C1 | 阶段 / Phase | n/侧 | B p50/95/99 | B₂ or C1 p50/95/99 | 倍数 / Ratio | Δ ms | Δ% [95%] | 胜 / W | 顺序 / Order % |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| c1 0-first-legacy 1 | write_receipt | 40 | 25.493/27.835/29.049 | 25.153/27.820/29.245 | 1.001× | 0.180 | +0.7 [-3.0,+1.8] | 5/3 | +0.5/+0.7/+0.5/+1.0 |
| c1 0-first-legacy 1 | reconnect_history | 40 | 1.822/2.351/4.076 | 2.031/3.069/3.989 | 0.766× | 0.356 | +17.1 [+8.1,+36.5] | 3/3 | +14.6/+22.2/+2.4/+22.2 |
| c1 0-first-legacy 2 | write_receipt | 40 | 26.107/32.579/43.869 | 26.142/32.892/37.389 | 0.990× | 1.277 | +5.1 [-0.8,+7.9] | 3/4 | +5.2/+2.7/+6.8/-1.6 |
| c1 0-first-legacy 2 | reconnect_history | 40 | 2.104/4.385/13.510 | 2.141/3.755/8.641 | 1.168× | -0.086 | -4.0 [-18.9,+9.1] | 6/6 | -12.9/-1.5/-14.1/-1.5 |
| c1 1-first-legacy 1 | write_receipt | 40 | 25.447/27.965/28.774 | 26.251/28.781/178.048 | 0.972× | 0.626 | +2.5 [-0.9,+5.7] | 4/3 | +1.0/+4.4/+0.3/+5.3 |
| c1 1-first-legacy 1 | reconnect_history | 40 | 2.007/3.240/6.296 | 1.841/2.629/3.939 | 1.232× | -0.417 | -15.5 [-19.9,+0.8] | 8/5 | -20.9/-6.6/-18.0/-9.9 |
| c1 1-first-legacy 2 | write_receipt | 40 | 26.313/31.482/528.237 | 26.240/35.167/415.547 | 0.895× | -0.581 | -2.2 [-3.1,+0.9] | 7/5 | -2.3/-0.8/+1.9/-2.9 |
| c1 1-first-legacy 2 | reconnect_history | 40 | 2.014/5.112/9.740 | 2.017/4.611/5.939 | 1.109× | -0.032 | -1.6 [-16.2,+14.6] | 6/4 | -22.5/+6.3/+11.4/-7.3 |
| c1 100-first-legacy 1 | write_receipt | 40 | 26.654/52.151/142.698 | 27.780/158.703/228.066 | 0.329× | 0.146 | +0.5 [-5.0,+13.5] | 5/5 | -1.1/+0.6/-0.5/+0.5 |
| c1 100-first-legacy 1 | reconnect_history | 40 | 2.163/7.498/13.195 | 2.003/6.188/18.774 | 1.212× | -0.408 | -14.5 [-30.8,+1.1] | 6/8 | -11.9/-14.5/-12.8/-14.9 |
| c1 100-first-legacy 2 | write_receipt | 40 | 25.583/28.669/31.682 | 25.880/27.742/33.439 | 1.033× | 0.199 | +0.8 [-2.2,+5.4] | 3/6 | +3.5/-4.0/+0.8/+1.5 |
| c1 100-first-legacy 2 | reconnect_history | 40 | 1.877/2.841/4.392 | 1.993/2.937/3.179 | 0.967× | 0.193 | +10.5 [-2.8,+11.9] | 1/6 | +12.4/-5.7/+11.2/+8.3 |
| c1 1000-changed-first_read 1 | write_receipt | 40 | 58.780/129.364/203.053 | 58.461/78.850/191.205 | 1.641× | -1.078 | -1.9 [-8.8,+3.4] | 7/5 | -5.9/-0.8/-2.7/-1.9 |
| c1 1000-changed-first_read 1 | reconnect_history | 40 | 7.910/13.163/24.084 | 8.565/12.785/39.082 | 1.030× | 0.650 | +8.0 [-0.9,+15.1] | 4/3 | +5.6/+8.3/+9.7/+5.3 |
| c1 1000-changed-first_read 2 | write_receipt | 40 | 55.724/77.112/239.161 | 56.263/84.150/87.693 | 0.916× | 1.080 | +2.0 [-2.4,+4.0] | 4/3 | +1.3/+3.0/-2.7/+6.7 |
| c1 1000-changed-first_read 2 | reconnect_history | 40 | 6.146/11.001/13.352 | 7.135/12.415/13.243 | 0.886× | 0.087 | +2.0 [-3.2,+10.8] | 5/5 | +2.0/+1.8/+5.8/-1.5 |
| c1 1000-first-first_read 1 | write_receipt | 60 | 45.806/92.038/142.827 | 46.385/89.226/100.082 | 1.032× | 0.870 | +1.7 [-2.6,+9.2] | 3/5 | +5.3/-0.9/+0.3/+16.5 |
| c1 1000-first-first_read 1 | reconnect_history | 60 | 3.870/4.884/29.708 | 3.870/7.901/12.058 | 0.618× | 0.140 | +3.3 [-5.5,+11.4] | 4/3 | +3.3/+3.7/+2.9/+4.7 |
| c1 1000-first-first_read 2 | write_receipt | 60 | 49.827/95.443/143.084 | 49.690/98.957/196.533 | 0.964× | -1.422 | -3.0 [-18.9,+4.3] | 6/5 | -5.0/+0.1/+3.7/-5.0 |
| c1 1000-first-first_read 2 | reconnect_history | 60 | 4.088/7.307/30.717 | 4.228/9.512/40.428 | 0.768× | 0.257 | +3.7 [-6.9,+19.9] | 3/6 | +10.5/-5.1/+13.5/-4.0 |
| c1 1000-identical-first_read 1 | write_receipt | 40 | 44.079/114.345/151.196 | 43.400/102.442/139.032 | 1.116× | 3.129 | +5.5 [-9.4,+17.2] | 4/5 | +9.0/-1.1/+10.5/-5.0 |
| c1 1000-identical-first_read 1 | reconnect_history | 40 | 6.993/20.599/34.459 | 6.687/11.337/23.346 | 1.817× | -2.118 | -23.3 [-47.6,+26.0] | 6/7 | -23.3/-35.2/-12.4/-31.5 |
| c1 1000-identical-first_read 2 | write_receipt | 40 | 42.913/59.692/77.883 | 41.653/67.428/306.485 | 0.885× | 3.976 | +9.3 [+4.2,+24.7] | 3/1 | +5.6/+11.6/+7.4/+13.2 |
| c1 1000-identical-first_read 2 | reconnect_history | 40 | 7.561/11.217/34.280 | 6.719/11.178/16.074 | 1.004× | -0.344 | -3.9 [-15.3,+1.1] | 8/5 | -3.9/-3.7/-5.8/-1.9 |
| c1 1000-terminal-ui 1 | launch_to_row | 20 | 59.022/91.222/91.372 | 54.564/91.459/98.552 | 0.997× | -0.686 | -1.4 [-11.1,+7.0] | 5/6 | +0.4/-2.8/-4.2/-1.4 |
| c1 1000-terminal-ui 1 | input_echo | 20 | 19.432/31.427/32.158 | 17.805/23.016/23.525 | 1.365× | -1.109 | -6.2 [-18.0,-0.6] | 7/8 | -3.2/-14.4/-15.6/-3.2 |
| c1 1000-terminal-ui 1 | submit_to_row | 20 | 410.705/450.804/457.614 | 406.157/489.887/527.780 | 0.920× | -6.024 | -1.5 [-4.3,+3.3] | 7/5 | -2.7/-0.6/+0.3/-1.9 |
| c1 1000-terminal-ui 1 | reconnect_to_row | 20 | 76.259/125.194/128.196 | 76.373/156.345/1176.802 | 0.801× | -3.779 | -4.4 [-14.0,+7.2] | 6/6 | -5.9/-4.4/-7.3/-0.5 |
| c1 1000-terminal-ui 2 | launch_to_row | 20 | 63.905/87.609/91.874 | 52.457/83.001/191.851 | 1.056× | -2.393 | -4.1 [-16.0,+4.1] | 6/5 | -7.6/-0.5/-1.8/-6.3 |
| c1 1000-terminal-ui 2 | input_echo | 20 | 19.779/29.484/46.547 | 16.251/21.223/25.709 | 1.389× | -0.520 | -3.1 [-14.1,+4.0] | 7/4 | -8.4/+4.6/-8.1/+4.6 |
| c1 1000-terminal-ui 2 | submit_to_row | 20 | 401.125/432.268/440.892 | 396.488/450.553/455.283 | 0.959× | 0.679 | +0.2 [-1.1,+1.8] | 4/4 | +0.2/+0.2/-2.2/+0.6 |
| c1 1000-terminal-ui 2 | reconnect_to_row | 20 | 73.594/89.707/105.806 | 70.973/92.881/99.586 | 0.966× | -1.188 | -1.7 [-5.1,+4.4] | 5/6 | +0.9/-5.7/+1.3/-4.4 |
| c1 4-first-legacy 1 | write_receipt | 40 | 25.315/70.206/75.712 | 25.296/35.942/64.022 | 1.953× | -0.392 | -1.5 [-16.5,+3.8] | 7/6 | -3.3/-0.2/-18.1/+0.3 |
| c1 4-first-legacy 1 | reconnect_history | 40 | 1.508/2.207/13.207 | 1.550/2.164/2.297 | 1.020× | 0.011 | +0.7 [-11.1,+7.6] | 5/4 | -4.4/+2.1/-2.2/+6.1 |
| c1 4-first-legacy 2 | write_receipt | 40 | 25.279/26.788/28.283 | 25.319/27.515/29.317 | 0.974× | 0.878 | +3.4 [-2.0,+4.8] | 2/6 | +4.4/-2.2/+3.4/+3.5 |
| c1 4-first-legacy 2 | reconnect_history | 40 | 1.716/2.612/3.225 | 1.836/3.396/6.649 | 0.769× | 0.084 | +4.7 [-2.6,+18.0] | 4/5 | +13.8/+1.0/+9.5/+4.7 |
| c1 5-first-legacy 1 | write_receipt | 40 | 25.411/27.005/27.891 | 25.381/27.024/34.141 | 0.999× | -0.023 | -0.1 [-1.5,+2.2] | 4/6 | +1.1/-0.7/-0.1/-0.1 |
| c1 5-first-legacy 1 | reconnect_history | 40 | 1.839/2.678/4.255 | 1.758/2.971/3.415 | 0.901× | -0.105 | -5.5 [-14.5,+37.6] | 5/6 | -0.2/-5.6/-0.4/-5.5 |
| c1 5-first-legacy 2 | write_receipt | 40 | 25.438/36.707/40.171 | 25.282/26.519/951.916 | 1.384× | 0.042 | +0.2 [-6.4,+2.9] | 4/5 | +0.2/-0.9/-0.8/+0.2 |
| c1 5-first-legacy 2 | reconnect_history | 40 | 1.732/2.797/15.048 | 1.806/2.682/4.365 | 1.043× | 0.079 | +4.6 [-8.6,+13.5] | 4/5 | +4.6/+2.9/+23.7/-3.3 |
| c1 6-terminal-ui 1 | launch_to_row | 20 | 45.848/51.457/54.414 | 46.173/51.906/52.397 | 0.991× | 1.130 | +2.5 [-1.2,+4.4] | 5/2 | +0.4/+3.7/+1.9/+3.3 |
| c1 6-terminal-ui 1 | input_echo | 20 | 14.889/18.538/21.492 | 14.622/18.064/30.124 | 1.026× | -0.349 | -2.3 [-6.0,+3.5] | 7/4 | -3.8/+1.7/-4.1/+2.5 |
| c1 6-terminal-ui 1 | submit_to_row | 20 | 407.764/423.250/901.294 | 403.932/419.215/421.715 | 1.010× | -5.868 | -1.4 [-2.3,+0.7] | 6/6 | -1.6/-1.1/-1.8/-1.1 |
| c1 6-terminal-ui 1 | reconnect_to_row | 20 | 44.894/50.622/56.987 | 44.661/49.034/62.254 | 1.032× | 0.317 | +0.7 [-1.7,+2.6] | 5/3 | +1.0/+0.7/+2.7/-0.7 |
| c1 6-terminal-ui 2 | launch_to_row | 20 | 49.090/52.702/53.580 | 49.322/65.488/65.744 | 0.805× | 0.602 | +1.3 [-1.8,+3.0] | 5/3 | +2.4/+1.3/+8.8/-3.1 |
| c1 6-terminal-ui 2 | input_echo | 20 | 15.506/18.726/20.787 | 15.117/21.651/36.526 | 0.865× | 0.265 | +1.8 [-2.2,+5.7] | 1/6 | +4.7/-4.4/+3.2/-1.3 |
| c1 6-terminal-ui 2 | submit_to_row | 20 | 392.602/400.894/401.824 | 391.809/407.361/416.554 | 0.984× | -0.574 | -0.1 [-1.6,+1.5] | 6/5 | -0.6/+0.4/-1.2/+0.8 |
| c1 6-terminal-ui 2 | reconnect_to_row | 20 | 46.159/49.315/50.056 | 45.568/64.389/75.126 | 0.766× | -0.167 | -0.4 [-1.8,+3.4] | 5/5 | -0.4/+0.3/+2.4/-1.8 |
| c1 all_done-first-legacy 1 | write_receipt | 40 | 44.706/57.029/68.450 | 44.342/55.681/67.611 | 1.024× | -0.672 | -1.2 [-2.8,+0.8] | 5/6 | -0.2/-1.8/-3.0/+0.1 |
| c1 all_done-first-legacy 1 | reconnect_history | 40 | 3.467/4.669/5.198 | 3.321/3.965/5.387 | 1.177× | 0.045 | +1.4 [-7.2,+5.2] | 5/4 | -2.4/+3.0/-2.0/+4.3 |
| c1 all_done-first-legacy 2 | write_receipt | 40 | 44.848/54.605/55.670 | 44.098/55.810/58.614 | 0.978× | -0.170 | -0.3 [-2.9,+1.8] | 5/6 | +0.1/-1.0/-0.6/+0.3 |
| c1 all_done-first-legacy 2 | reconnect_history | 40 | 3.325/3.971/5.022 | 3.332/3.874/5.402 | 1.025× | 0.028 | +0.8 [-5.6,+3.2] | 6/3 | -3.7/+2.2/+1.3/-4.9 |
| c1 objective_only-first-legacy 1 | write_receipt | 40 | 25.919/26.683/29.109 | 25.841/26.835/27.389 | 0.994× | 0.070 | +0.3 [-1.3,+1.5] | 5/5 | +0.7/-0.4/+0.7/-0.3 |
| c1 objective_only-first-legacy 1 | reconnect_history | 40 | 1.552/3.357/3.718 | 1.555/3.783/4.129 | 0.887× | 0.030 | +1.8 [-3.6,+3.6] | 4/4 | +2.1/+1.4/+1.6/+2.4 |
| c1 objective_only-first-legacy 2 | write_receipt | 40 | 24.446/27.231/29.679 | 25.253/32.049/74.342 | 0.850× | 0.818 | +3.3 [-0.5,+8.3] | 3/4 | +3.9/+1.5/+1.5/+4.7 |
| c1 objective_only-first-legacy 2 | reconnect_history | 40 | 1.687/3.575/3.958 | 1.620/3.636/4.458 | 0.983× | -0.010 | -0.5 [-5.7,+9.2] | 5/7 | +0.8/-4.2/-1.8/+0.5 |

千项首次读两批合并 p95 都较慢，配对区间跨零。千项提交到可见也未缩短。6 项输入回显两批方向不同。独立选行微测每侧 600 个批均值，已完成缓存选行 p95 均为 1 ns，重建加选行 1,592 → 1,576 ns，不能代表端到端时延。

First-read pooled p95 rose twice with paired intervals spanning zero. Thousand-row submit-to-visible did not improve. Six-row echo changed direction. The separate selection probe used 600 batch means per side. Cached all-done p95 stayed at 1 ns and rebuild plus selection shifted from 1,592 to 1,576 ns. These are local operations only.

## 成本归因 / Attribution

独立 P 从 B 应用 [诊断补丁](../../../qa/session_plan/probe.patch)。补丁来自独立探针树相对 B 的 git diff，去除空白上下文行的空格，见 60eeab864f 和 22f45825c4。它是复现实验用的源码，不参与默认构建。B、P、P、B 顺序，各进程预热后，每格每侧 20 个样本。下表均为中位数，时间为 ms。探针使用进程级分配计数器、墙钟时间戳和文件输出。千项首写的观测中位数增加 3.555 ms，重连增加 8.387 ms。探针适合识别调用和嵌套关系，绝对时间不能替代无探针对照。诊断版改第一行状态，正式改写组改目标，两者不混算。

P applies the linked patch to a separate B checkout. Commits 60eeab864f and 22f45825c4 preserve the diagnostic source diff against B with empty context lines trimmed. Default builds exclude it. The diagnostic uses B/P/P/B, warm-ups and 20 samples per side per cell. All times below are medians in ms. Process-wide allocation counters, timestamps and file output perturbed writes by +3.555 ms and reconnects by +8.387 ms. Use the trace to locate operations and nesting. Production estimates come from uninstrumented pairs. The diagnostic changes the first status, while the formal edit changes the objective.

| 任务与写入 / Workload | 未插桩 / Plain write | 探针 / Probe write | 未插桩 / Plain restore | 探针 / Probe restore |
|---|---:|---:|---:|---:|
| 0/first | 25.764 | 31.134 | 1.429 | 2.239 |
| 4/first | 25.463 | 31.421 | 1.465 | 2.797 |
| 1000/first | 47.242 | 50.797 | 3.672 | 12.059 |
| 1000/identical | 30.547 | 35.007 | 4.725 | 14.014 |
| 1000/changed | 42.515 | 50.338 | 5.834 | 12.157 |

| 阶段 / Stage | 调用 / Calls | 首写 / First | 自身 / Self | 分配次数 / Allocs | 分配 B / Alloc B | 计量 B / Payload B | 同值 / Same | 改状态 / Edit |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| commit | 20 | 17.1595 | 0.1760 | 34,742 | 4,121,508 | 0 | 0.8730 | 12.9425 |
| write_hold | 20 | 16.9870 | 0.3520 | 33,188 | 3,883,158 | 0 | 0.6945 | 12.6270 |
| budget | 20 | 11.9960 | 2.7240 | 14,832 | 1,545,331 | 73,980 | 12.9810 | 13.4555 |
| bind | 20 | 9.7955 | 9.7955 | 170.5 | 21,357 | 0 | 0.0000 | 0.0020 |
| offload | 20 | 9.3135 | 0.2885 | 706.5 | 304,778 | 73,980 | 10.3000 | 10.7980 |
| index | 20 | 8.7200 | 8.7200 | 452 | 273,272 | 120,634 | 9.6680 | 10.2405 |
| replace | 20 | 5.5315 | 0.1365 | 22 | 25,761 | 21,970 | – | 10.6935 |
| live_write | 20 | 5.3995 | 5.3995 | 18 | 24,973 | 21,970 | – | 5.1380 |
| history | 20 | 4.0925 | 2.2940 | 32,506 | 5,278,820 | 0 | 9.2170 | 7.6155 |
| recovery | 20 | 1.1340 | 1.1340 | 23,534 | 4,172,646 | 0 | 2.1825 | 3.0375 |
| record | 20 | 0.7840 | 0.0440 | 22,115 | 2,727,750 | 0 | – | 0.8030 |
| read_committed | 20 | 0.5225 | 0.1200 | 2,150 | 183,832 | 0 | 2.9675 | 1.5700 |
| read_hold | 20 | 0.3375 | 0.0930 | 2,083 | 174,382 | 0 | 0.3415 | 0.2830 |
| persist | 20 | 0.3200 | 0.3200 | 22 | 2,028 | 120,634 | 0.2855 | 0.2745 |
| decode | 300 | 0.2605 | 0.1660 | 1,168 | 110,288 | 21,970 | 0.2435 | 0.2125 |
| publish | 2543 | 0.2510 | 0.2420 | 305 | 57,648 | 0 | 0.2100 | 0.1890 |
| format | 20 | 0.1715 | 0.1560 | 3,034 | 340,786 | 0 | 0.0200 | 0.1785 |
| decode_new | 20 | 0.1500 | 0.0200 | 1,020 | 94,737 | 21,970 | 0.1440 | 0.1410 |
| history_json | 20 | 0.1255 | 0.1255 | 6,295 | 732,882 | 0 | 0.1380 | 0.1490 |
| admit | 3359 | 0.0800 | 0.0800 | 160 | 21,226 | 256 | 0.0750 | 0.0780 |
| page | 20 | 0.0665 | 0.0665 | 160 | 71,145 | 0 | 0.0820 | 0.1015 |
| owners | 20 | 0.0635 | 0.0635 | 1,730 | 224,290 | 0 | – | 0.0555 |
| decode_old | 20 | 0.0620 | 0.0200 | 0 | 0 | 0 | 0.1595 | 0.1630 |
| markdown | 300 | 0.0470 | 0.0470 | 1,017 | 76,593 | 0 | 0.0480 | 0.0480 |
| disk_read | 280 | 0.0460 | 0.0460 | 19 | 25,228 | 0 | 0.0470 | 0.0490 |
| decode_numbers | 300 | 0.0430 | 0.0430 | 15 | 18,524 | 0 | 0.0430 | 0.0440 |
| latch | 20 | 0.0310 | 0.0310 | 786.5 | 107,618 | 0 | 0.0340 | 0.0405 |
| encode_numbers | 20 | 0.0165 | 0.0165 | 10 | 23,894 | 1,000 | – | 0.0160 |
| resolve | 20 | 0.0130 | 0.0130 | 1,001 | 42,893 | 0 | 0.0745 | 0.0775 |
| dto | 60 | 0.0120 | 0.0120 | 1,002 | 42,905 | 0 | 0.0100 | 0.0110 |
| progress | 20 | 0.0100 | 0.0100 | 13 | 47,124 | 0 | 0.0105 | 0.0115 |
| messages | 20 | 0.0065 | 0.0065 | 26 | 8,800 | 0 | 0.0120 | 0.0160 |
| event_value | 2543 | 0.0030 | 0.0030 | 35 | 3,511 | 0 | 0.0030 | 0.0030 |
| event_send | 2543 | 0.0020 | 0.0020 | 0 | 0 | 205 | 0.0020 | 0.0020 |
| event_typed | 2543 | 0.0020 | 0.0020 | 2 | 67 | 205 | 0.0020 | 0.0020 |
| preview | 2543 | 0.0020 | 0.0020 | 8 | 952 | 0 | 0.0030 | 0.0030 |
| event_json | 2543 | 0.0010 | 0.0010 | 3 | 420 | 0 | 0.0010 | 0.0010 |
| event_parse | 3359 | 0.0010 | 0.0010 | 21 | 1,665 | 256 | 0.0010 | 0.0010 |
| path_wait | 280 | 0.0010 | 0.0010 | 3 | 229 | 0 | 0.0010 | 0.0010 |
| session_wait | 300 | 0.0010 | 0.0010 | 6 | 164.5 | 0 | 0.0010 | 0.0010 |
| activity | 20 | 0.0000 | 0.0000 | 3 | 22 | 0 | 0.0000 | 0.0000 |

调用数覆盖 20 个千项首写事务，从发起运行到第一次历史核对结束。每行取该阶段单次调用中位数。自身时间仅扣除可唯一关联的已知子区间并集。并发、嵌套、未归属调用与分配不能相加。字节列表示探针所见的输入或已编码长度，0 可表示没有传长度。encode_numbers 记录项数。计数可含后台分配，跨线程重叠时尤其明显。等待分辨率为微秒，0 不代表没有工作。

Calls span 20 first-write transactions from submission through first history verification. Each row reports per-call medians. Self time subtracts the union of uniquely matched child intervals. Concurrent and nested totals are non-additive. Sizes refer to the observed input or encoding, zero can mean unrecorded and encode_numbers counts items. Other threads can allocate within each interval. Zero at microsecond resolution does not imply the operation is free.

- 提交包含文件替换和绑定持久化。相同内容没有替换，仍生成完整回执并转存。预算中的 73,980 B 是门限输入，转存和索引接收完整的 120,634 B。首写索引 8.720 ms，写转存文件 0.320 ms。索引保留以后回合的检索能力。A 也执行文件原子替换、绑定写和结果处理，不能把这一整段归为新增成本。
- 解码共 300 次。每个事务能定位旧文档、提交前新文档和恢复读盘各一次，各 20 次的中位数依次为 0.042、0.1285、0.148 ms。另 240 次无法仅凭区间归属。不能跨请求跳过磁盘校验。历史处理同时包含恢复记录、消息页和清单。空、短、长清单都走活动判断，千项首次 20 个活动区间最大 0.001 ms。这个连接的条件分支可能跳过账户查询，不能推论已登录用户的已读计算成本。
- 事件总线含其他流量。首写期间 20 个超过 50 KB 的内部事件长 55,031–55,032 B。类型复制、发送、连接准入与其中解析的中位数为 0.018、0.002、1.7975 和 0.2895 ms。在 record 内各阶段都只命中一次的 10 个窗口，预览、转值、编码中位数为 0.1015、0.235、0.0575 ms。其余窗口存在重叠。入队无法证明交付，实际订阅另验。探针只给出会话与路径共持区间，未单拆会话锁释放、备份和规范化。 / Lock-release, backup and normalization times were not isolated from their enclosing operations.

Commit includes file replacement and binding persistence. Identical writes avoid replacement and still spill a full receipt. The gate sees 73,980 B and both persistence and indexing see 120,634 B. Indexing future search costs 8.720 ms and writing the blob 0.320 ms. A already paid for atomic writes, bindings and result processing. The entire span cannot explain the historical gap. Of 300 decodes, 20 each match old input, validated output and restore. The other 240 have no unique parent. History also loads recovery records and messages. The activity branch took at most 0.001 ms here and can skip account work. Event metrics include background traffic. Twenty internal frames above 50 KB show 0.018 ms for typed copies, 0.002 for send and 1.7975 for admission including 0.2895 for parsing. Ten unambiguous record windows give 0.1015, 0.235 and 0.0575 ms for preview, value conversion and encoding. Verify actual receipt separately.

### 回执与恢复 / Payloads and recovery

| 项数 / Items | 首次、同值、改变 / First, same, edit | 结束帧 B / End | 转存 B / Spill | 订阅 B / Feed | 历史 B / History | 终态带清单 / Terminal plan |
|---|---|---|---|---|---|---|
| 4 | rev 1 / 1 / 2 | 860 / 863 / 864 | 0 / 0 / 0 | 493 / 0 / 495 | 8037 / 18607 / 29887 | 3/3 |
| 1000 | rev 1 / 1 / 2 | 770 / 778 / 774 | 120634 / 120634 / 120636 | 55075 / 0 / 55077 | 66085 / 78261 / 89583 | 0/3 |

同一 B 会话内逐轮核对，清单事件只在实质变更时出现。转存标记无法解析为带版本的终态快照，既有行为见 [事件处理](../../../src/gateway/execution_engine/event_drain.rs)。客户端仍需先订阅再读历史，缺少终态字段不等于清空。保留原有转存、检索和重连行为。

The B payload check follows each session across three turns. Only real changes publish. A spill marker cannot be parsed as a stamped terminal receipt. Missing terminal fields do not clear the plan. Keep subscribe-before-history, result retrieval and reconnect behavior.

## 旧版差距 / Historical comparison

独立 A 与 B 用 726e81d2e8 版 qa/session_plan/run.py 的 write_samples 对两侧运行，每侧每阶段 180 次，6 对各 30 次，共 720 个观测，零错误。该口径不校验 A 尚无的编号，转存后会预读一次历史，进程固定 A 先启动。只用于历史比较。胜组先列 B 先跑，再列 A 先跑，各 3 对。

A and B use the same historical write_samples from 726e81d2e8, 6 pairs of 30 per side, 720 error-free phase records. A lacks numbers. Legacy reads once before measuring spilled histories and starts A first. Use only for the historical gap. Wins split by B/A executing first.

| 路径 / Path | A p50/95/99 ms | B p50/95/99 ms | A/B p95 | B wins |
|---|---:|---:|---:|---:|
| Write | 52.750/126.919/181.143 | 61.575/145.065/184.953 | 0.875× | 1/0 |
| Reconnect | 3.243/7.283/21.853 | 3.654/9.131/28.117 | 0.798× | 1/2 |

**新增字节能精确归因，原先 6.044 ms 尚不能。** A/B/B/A 另做首次读对照，每格每侧 20 次。零项写入中位数 22.187 → 22.104 ms，首次重连 1.333 → 1.320 ms。千项 37.242 → 41.321 ms，3.263 → 3.600 ms。两版千项均转存，结束载荷中位数 789 → 785 B。转存正文 89,767 → 120,634 B，新增 30,867 B 中固定编号行占 30,783 B，实例与版次占 84 B。两版均为逐行文本，首次探测误用 JSON 解析失败，留档后按真实格式重测。历史中位数 53,258 → 66,230 B，紧凑 JSON 的千个 number 字段及分隔符占 12,893 B。去掉这些字段会改变兼容性与身份语义，未做。没有同版本剥离单项成本的因果对照，不能把全部时间差归给字节增长。

**The extra bytes are accounted for. The old 6.044 ms is unresolved.** A separate A/B/B/A first-read diagnostic used 20 samples per side per cell. Empty writes and reconnects changed by −0.083 and −0.013 ms in median. Thousand-row medians rose from 37.242 to 41.321 and 3.263 to 3.600 ms. Both spill. End payloads changed from 789 to 785 B. Of the extra 30,867 persisted bytes, number lines account for 30,783 and the stamp for 84. The first JSON attempt failed. Both files contain rendered text. History grew from 53,258 to 66,230 B in median, including 12,893 B for compact number fields and separators. No same-version ablation isolated their latency cost. Keep identity and compatibility.

| B 首次读中位数 / Client first read, n=20, ms | WS + connect | RPC 至收帧 / to frame | JSON | 关闭 / close | 核对 / verify |
|---|---:|---:|---:|---:|---:|
| 0 | 0.701 | 0.454 | 0.017 | 0.122 | 0.002 |
| 1000 | 0.961 | 2.066 | 0.364 | 0.172 | 0.080 |

RPC 含服务端和传输，未在服务端各段之外重复相加。独立 P 实验预置 0、100、1000 个其他目录绑定，4 项清单每次改目标。每格预热 2 次再测 12 次。查找共享所有者中位数顺序 0.007、0.208、1.785 ms，逆序 0.008、0.204、1.815 ms（按绑定数升序列出）。该成本随绑定数量增长。主测每组仅 150 次计时首写，不能套用千目录值。目录别名和重定向要求实时身份复核，未加跨请求缓存。

The round trip includes server time and transport. With 0/100/1000 extra directory bindings, P measured 0.007/0.208/1.785 ms for owner lookup, then 0.008/0.204/1.815 in reverse order, listed by count. Each cell used two warm-ups and twelve real four-row edits. Main groups contained 150 timed first writes each. A thousand bindings differ from a thousand rows. Live directory identity must survive alias changes.

混合压力另测 6 对，每侧每种 10 次，八种同时运行，1,920 个 RPC 阶段和 2,880 个局部选行与构建观测，零错误。千项写入 p95 为 270.238 → 299.480 ms，重连 11.132 → 15.219 ms。C1 胜组分别为 3/6、4/6。 / Eight-way stress is separate. The six pairs include 1,920 RPC and 2,880 local observations without errors. Thousand-row write and reconnect p95 rose, while C1 won 3/6 and 4/6 blocks respectively.

## 功能验收 / Functional checks

| 检查 / Check | B | C | 结论 / Notes |
|---|---:|---:|---|
| Core 选测 / selected | 200 | 201 | C1 含新增测试，C0 单独 scratchpad 125 / new test included, separate pre-change suite |
| Protocol | 469 | 469 | 同版本 / matched |
| Shared UI | 495 | 495 | 各忽略 1 / one ignored each |
| TUI | 643 | 643 | 各忽略 2 / two ignored each |
| Client | 79 | 79 | 短路径复验，首次各 78/79 / private socket rerun after initial failure |
| NSH native | 114 | 114 | tsx-panel |
| Panel | 725 | 725 | [五个历史用例](../specs/2026-12-13-session-plan-performance-design.md)逐名核对含客户端 / four Panel names plus client voice timeout verified |
| Web Node | 68 | 68 | host and viewport |
| Release QA | 38 | 38 → 39 | C0、C1 各 38，最终回退版 39 / final rollback rerun 39 |
| live, deletion, recovery | 3/3 | 3/3 | C0、C1，隔离目录 / fresh roots |
| views | 通过 / pass | 通过 / pass | Desktop IPC, Web, TUI |
| handoff, deny, floor | 3/3 | 3/3 | debug 服务 / separate debug server |
| chat_session_activity | 2/5 | C0 1/5 · C1 0/5 | 原始断言失败保留 / initial failures retained |

C0 是改动前的 `7d06c84c6b`，与回退时的源码树完全相同。C1 为单次扫描。B 与 C1 各用一个 Core，同开私有 Desktop IPC 和独立网络 Gateway，核对逐轮清单事件及同版本终态、6 → 7 → 0、固定编号、折叠和展开。Web 和 TUI 核对清空后保留草稿，TUI 收窄至 40×12，原生走辅助功能树。B、C1 和回退版共 3 次完整 views 都收到 1/2/3 版次，每轮 11 张截图，未观察到截断或窗口激活超时。Panel 两侧均逐名通过 Chat restores multiple session keyed drafts across remounts。截图和逐帧记录在 views-*。实测覆盖成员和拒绝连接、删除、丢终态、重启与恢复，未逐组合实测所有语言、设备和并发调度。客户端首次遇到工作区祖先目录权限限制，按本机现行策略只把短套接字根放到私有临时目录，未放宽准入。清单 CI 包含部分帧故障注入，182 B 帧头声明与 0 B 正文会立即报告阶段、长度和耗时。

C0 has the rollback source tree. C1 is the single pass. Each dual-channel test used one Core, private IPC and a separate network Gateway. Drain every plan and matching terminal before waiting on UI. Verify numbering, expand/collapse, cleared drafts retained on Web and TUI, narrow TUI and native accessibility. B, C1 and rollback each observed revisions 1/2/3 with eleven screenshots, zero partial frames or activation timeouts. Both Panel runs passed the multi-session draft remount test. The suite covers members, denied clients, deletion, missing terminals, restart and recovery. It does not exhaust locales, devices or schedules. A private short socket root fixed the initial client fixture path without weakening admission. CI injects a truncated 182-byte body and checks phase, length and time.

上述 15 轮都通过并发发送、独立会话、另一账户未读和回执检查，再进入 /rename Activity。失败的 12 轮 plan 都是 null，其中 8 轮已有助手消息但缺 run_id，4 轮助手尚不可见。[快速路径](../../../src/gateway/execution_engine/fast_path.rs) 在 RunFinished 之后写 run_meta_event，[会话](../../../src/session/actor.rs) 逐条写入并通知，[历史](../../../src/gateway/handlers/chat.rs) 使用元数据补运行号。这与观察到的时间窗口一致，未做同步因果实验。单独 B/C0 各 5 次在首次断言失败后只观察、不改判，各失败 2 次。4 次在 11.46–12.34 ms 后首次复查时同一 outcome 均已匹配。完整验收仍未通过，活动逻辑超出改动范围。

All 15 original runs reached the direct command after parallel session and receipt checks. Every failed row had a null plan. Eight had an assistant without a run ID and four lacked the assistant. The fast path records metadata after completion, the actor publishes record by record, and history associates the run ID via metadata. This is consistent with the timing window. In an independent five attempts each on B/C0, both failed twice. All four matched the same outcome at the first later check after 11.46–12.34 ms. The original assertions remain failed. Activity changes fall outside this task.

另一次代理观察 B、C1 各 5 次都通过。P 首轮 5 次因重启复用独占创建的探针路径而中止。改为每个进程唯一输出路径，B、C0、P 各 5 次通过。P 的 135 次活动判断中位数 0.025 ms、p95 0.079 ms、最大 0.373 ms，涵盖不同账户和重启。与千项清单连接不是同一总体。这些诊断都不抵销原始失败。 / Separate observer runs passed on B and C1 five times each. The probe initially aborted five times on restart because it creates a fresh trace exclusively. Using one file per PID gave five passes each on B, C0 and P. The 135 activity spans across accounts and restarts had median/p95/max of 0.025/0.079/0.373 ms. Keep them separate from plan timings and initial failures.

## 审阅与限制 / Review and limits

- 测量审阅核对四层顺序和 B/B 主测 4,800 条。增加缺组、错序、乱配、同一候选、转存后历史与零命中检查。现有 [Core CI](../../../.github/workflows/aleph-core-ci.yml) 调用 [check.sh](../../../qa/session_plan/check.sh)，离线 34 项通过，跳过 5 项需实服或构建的测试，清单 Rust 专项 99 项通过。没有在远端触发流水线。 / Independent measurement review checked the order cells and 4,800 primary control records. The existing CI entry point passed 34 offline checks and 99 Rust tests locally. Five additional integration checks ran in the release suite. No hosted run.
- 持久化审阅反对省掉提交前文档解码和终态双字段解码。保留两者，避免写入无法读取的文档或混用版本。独立复核 C1 认为生产谓词等价，测试辅助函数会改变畸形输入的失败方式，已随 C1 一并撤回。早期两次审阅分别超时，以上采用后续独立复核。 / Keep both validation points. The candidate review found the production predicates equivalent and noted a changed malformed-input test helper, also reverted. Two earlier review attempts timed out.
- 首次分支终审超时。另一次独立只读审阅基于全量变更统计、全部 src 差异、候选入口修复和报告摘录，结论为无阻断，未独立执行构建。三项意见已核对。诊断补丁与回退分开提交，旧报告补上复算注记，从 4ec074750b 提取的完整 check.sh 与工作树逐字一致，31 项具名 Python 检查均只有一次通过记录。 / The first branch review timed out. A fresh read-only review of the diffstat, all src changes, runner fix and report excerpts found no blockers. The reviewer did not run builds. We verified separate patch and rollback commits, annotated the prior recount and checked the complete CI script against the committed blob and all 31 named Python results.
- 构建期间 B、C 的 target 和原历史归档消失，原因未知。消失前旧清单曾核对 71 项，无法再次校验。重建并重采，缺失的原始记录不进入本文数字。恢复后的 C target/investigation 指向本树 .superpowers/recovered/investigation，原始数据不提交。单独存放 C1 和探针程序，工作树 release 入口已还原为 C0，须重新构建才可签发新基线。启动时 main 作为唯一 B，交付前 main 已到 c837250fc5，未合并或重测该版本。仅验证本机 macOS，Linux、Windows 与其他设备未验证。 / The initial targets and old archive disappeared for unknown reasons. The prior 71-entry check cannot be repeated. Rebuilt evidence excludes lost samples. Raw artifacts stay inside C via the local link. Main advanced independently and was not integrated or retested. macOS only.

## 复现与差异 / Reproduction and scope

回退提交 `c5418277aa`。CI 补强 `1924a91bbd`，统一候选入口 `4ec074750b`。固定 76 个路径重数，含注释和空行，以文件与 Rust 测试语法范围分类。前轮报告 A → 94c496cbee 为 43,929 → 45,292。本次重新分类为 43,847 → 45,210，两个绝对值均低 82 行，净增同为 1,363。旧分类脚本不可用，保留差异。B → 最终 C 为 45,486 → 45,486，生产 +0/−0。按 git diff --numstat c5d9751621..HEAD 分类，Rust 测试与 test_*.py 为 +335/−3，QA 含诊断补丁与 CI 入口 +1,434/−79，文档 +538/−3。

Rollback and CI revisions are above. Across the historical 76 paths, this recount differs by 82 lines on both historical sides and agrees on the 1,363-line delta. The earlier classifier is unavailable. Production stays at 45,486 with comments and blanks. The actual diff classes above count embedded Rust tests with Python tests and the isolated patch with QA.

在新建的隔离目录复现。B、C1、P 变量指向独立树，分别检出 c5d9751621、9970fe4c53、c5d9751621。使用本分支作为命令目录，保持各树干净。以下单场景命令复现主测双批。辅助场景换成表中名称并用各自新目录。去掉场景参数且两边都加 --full-guards 才运行足量全门禁。第三批用新目录再跑相同配置并保留全部输出。原始试验使用 9970fe4c53 的 QA 并由 candidate.py 预检。终审期间预检合入 experiment.py，脚本哈希已变，复现时重新校准。原始第三批用同一 manifest 改批号 2，由本地 replicate.py 调用 attempt。历史对照、客户端分段、绑定数和转存字段的补充脚本在本地证据目录。功能步骤见[实施计划](../plans/2026-12-13-session-plan-performance.md)。

Use separate trees at the three revisions above. From this branch, run both comparison sides with identical QA. Repeat per scenario into new directories. Omit scenario filters and set --full-guards on both for full timing qualification. Keep any extra batches. The original runner at 9970fe4c53 used a separate preflight. Recalibrate with current scripts after its integration into experiment.py. The local third batch reused the manifest with batch index 2. Supplementary historical, client, binding and payload scripts remain with the local evidence. The linked plan gives functional commands.

```bash
set -euo pipefail
B=../session-plan-perf-control
C1=../session-plan-candidate-replay
P=../session-plan-probe-replay
O=target/investigation/replay-$(date +%Y%m%d-%H%M%S)
mkdir -p target/tmp "$O" "$P/target/tmp"
export TMPDIR="$PWD/target/tmp" PYTHONDONTWRITEBYTECODE=1
for t in "$B" "$C1"; do python3 -B qa/session_plan/provenance.py "$t"; done
scenario=1000-first-legacy
python3 -B qa/session_plan/experiment.py --mode control --base "$B" --candidate "$B" --scenario "$scenario" --out "$O/control"
python3 -B qa/session_plan/experiment.py --mode candidate --base "$B" --candidate "$C1" --control "$O/control" --primary reconnect_history --scenario "$scenario" --out "$O/trial"
python3 -B qa/session_plan/payload.py "$B/target/release/aleph-server" "$O/payload" --case 1000
git -C "$P" apply "$PWD/qa/session_plan/probe.patch"
(cd "$P" && TMPDIR="$PWD/target/tmp" CARGO_TARGET_DIR="$PWD/target" cargo build --locked --release -p alephcore --bin aleph-server)
python3 -B qa/session_plan/diagnose.py --base "$B/target/release/aleph-server" --probe "$P/target/release/aleph-server" --out "$O/diagnostic" --count 20
bash qa/session_plan/check.sh
```

全部 53 批、20,000 个阶段观测已用原版 QA 从原始记录复算，结果一致。复算脚本为 audit.py、recompute.py，行数分类见 linecount.py。 / All 53 batches and 20,000 phase records matched when recomputed with the original QA. Local scripts include audit.py, recompute.py and linecount.py. 本地证据 / Local evidence — `target/investigation/{bb-primary-1,control-guards,c1-primary,c1-guards,diag3,fields,ab-payload2,client-cost,growth1,historical1,mixed1,selection1,views-final,live-final}`。逐进程探针使用全新文件名，重启用 trace-server。进入证据目录运行 `shasum -a 256 -c delivery.sha256`。 / Each probe process needs a fresh trace filename. Use the local trace-server wrapper for restarts. Verify the manifest from the evidence directory. Exclude generated selection build caches, symlinks and the verification output. The C release directory contains the verified C0 binaries. Rebuild to establish a fresh baseline.
