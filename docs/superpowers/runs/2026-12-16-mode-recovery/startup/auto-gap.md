# Auto 分类复现记录 / Auto classification evidence

启动基线为本地 `main` 的 `9b4680d629501444657f6cbc3a170be1f0bda725`。本文记录实验，未改动产品或放宽分类条件。 / The baseline is the local startup revision above. These are experiments with unchanged product and classification policies.

## 观测边界 / What was measured

- Core 的五秒上限从构造上下文之前开始。全局截止更早时取更早者。取消、截止、推理在同次轮询均就绪时依次优先。`mode route` 在回退复验后记录整数毫秒。`elapsed_ms` 包含回退检查，不能当作计时器刚唤醒的时刻。见 `src/gateway/execution_engine/turn_mode.rs` 279–314。 / Core starts before context assembly and uses the earlier of the run deadline and five seconds. Simultaneous readiness favors cancellation, then deadline, then inference. The integer log includes fallback checks.
- 模型调用前要从一次快照取声明。完整响应返回后，路由器选择模式并复验路由器和选中模式的租约。见 `src/capability/mode.rs` 326–370 和 `src/orchestrator/harness_bridge/runner_impl.rs` 1132–1168。 / Core reads declarations from one snapshot and validates both leases after receiving the complete response and selecting a mode.
- Python 的旧计时从写入 Pi 提示前开始，到读取 `message_end` 后计算打印参数为止。同步 `print(..., flush=True)`、生成器返回、拼接、夹具日志与 HTTP 写回都在该读数之外。`qa/mode_round2/live.py` 72–107、127–153 和 `qa/nsh_s3_chat/fixture_provider.py` 129–171。 / The historical clock starts just before sending the prompt. Its end value is evaluated before flushing the diagnostic line, returning from the generator, joining, logging and HTTP response writes.
- Pi 子进程用 `hrtime`。请求体发送到首个正文之间包含上游排队、网络与内部处理，无法分解。首个正文可能没有文字。Python 网络线程、消费者和客户端同进程用 `perf_counter_ns`。Core 用 `Instant`。只在各自的时钟域内相减。转为微秒时单个时间戳向下取整，事件调度与探针扰动另计。 / Node uses its own high resolution monotonic clock. Body sent to first body includes upstream work and network. First body can precede text. Python threads share a monotonic clock. Rust uses its own clock. Timestamps are truncated to microseconds where applicable. Dispatch delays and probe effects remain. No cross-process timestamp subtraction.
- 只发合成数据，两个独立 Pi RPC 子进程关闭工具与历史。执行模型只收到合成要求。表中的工具和 Schema 只反映 Core 给本地夹具的请求，不能据此判断线上工具能力。 / Two isolated tool-free Pi RPC clients receive synthetic data only. The execution request sent upstream contains only synthetic task text. Counts at the loopback fixture do not establish online tool usability.

## 公告实验 / Announcement trials

所有时间单位均为毫秒。首段与完成采用旧计时的打印值，缺值用 `—`。执行提前量为 Python 同进程内刷新结束减去执行请求到达，正数代表重叠。 / Times in ms. First delta and completion use the historical printed clock when available. Positive lead means execution arrived before the same Python process finished flushing the classification log.

| 样本 / Trial | 首段 / Delta | 完成 / End | Core | 模式 / Result | 客户端首段 / User | 执行提前量 / Lead |
|---|---:|---:|---:|---|---:|---:|
| 旧存档 / Archived | 2558.69 | 2615.61 | 5012 | Chat timeout | 10741.70 | — |
| 旧程序复测 / Same binary, histload1 | 2456.04 | 2506.56 | 2541 | Work | 5206.913 | — |
| 旧程序注入刷新延迟 / histgate1 | 2661.43 | 2689.47 | 5009 | Chat timeout | 7694.116 | 575.745 |
| 启动版并发编译 / loaded01 | 5121.93 | 5310.12 | 5004 | Chat timeout | 7606.209 | — |
| 启动版空闲 / idle01 A | 2783.48 | 2788.21 | 2802 | Work | 5927.417 | — |
| 启动版空闲 / idle01 B | 2752.01 | 2771.96 | 2786 | Work | 5301.461 | — |
| 启动版注入刷新延迟 / maingate1 | 2819.35 | 2859.96 | 5008 | Chat timeout | 8458.693 | 715.478 |

历史程序 `d36c7fc758ae88bceb78692e8367915216bf364fee25bea63a987cb3fbd6ad52` 与 `stream3.out` 一致。启动版 `7a0cce2cc9237fd25c713b5b268e27d9d7039557bcb16afd7ce10ced6584d8c3`。除存档与空闲样本，复测时有其他任务编译。线上不是受控性能配对。 / The historical executable matches the archived hash. Retests other than idle runs coincided with an unrelated build. These online observations cannot support comparative performance estimates.

在两个真实模型延迟实验中，Pi 事件均为合法 `work`，`stop`，流式文字等于最终文字。时钟覆盖的 `message_end` 后，Python 仍阻塞于诊断刷新 3000.567 和 3000.935 ms，随后写回遇到断连。另一次非注入超时在首段到达时已跨过预算。 / In both delayed runs the upstream model returned `work` with normal termination and identical delta and final text. The imposed diagnostic flush ran after the recorded end and before a failed response write. In a separate natural timeout even the first delta exceeded the budget.

历史三条请求共出现三条 10053，其中两条在写 `message_start`，一条在读取下一条请求。旧错误缺少与 `run_id` 对应的标识。历史公告不能唯一归因，不能把 5012 减去 2615.61 解释为网络时长。 / The archived three requests have two first-event write errors and one request-read error without matching IDs. The exact historical cause is underdetermined. No network duration can be obtained by subtracting the published totals.

## 控制组与反例 / Controls and counterexamples

| 真实 Core + 脚本 / Real Core + scripted input | Windows | Debian |
|---|---:|---:|
| 仅复刻两段延时 / Timings only | Work 2632 | Work 2623 |
| 计时前加 2550 ms / Before RPC clock | Chat 5004 | Chat 5002 |
| 计时后加 2550 ms / After RPC clock | Chat 5017 | Chat 5002 |
| 拆开标签并正常结束 / Split and finish | Work 155 | Work 148 |
| 标签后迟迟不结束 / Late finish | Chat 5027 | Chat 5002 |
| 合法前缀后追加文字 / Invalid suffix | invalid_output 157 | invalid_output 146 |
| 取消后才返回 / Return after abort | 0 executions | 0 executions |

Windows 上实际运行旧 `Inference.stream` 并注入合成事件。按无阻塞、阻塞、阻塞、无阻塞顺序，打印完成 2617.47、2618.62、2617.28、2617.69，最终 Work 2633、Chat 5007、Chat 5016、Work 2631。两侧都能造出旧读数与超时共存。单独检测发现两种 `message_end` 和增量不一致的合成输入都被旧桥接作为 `work` 接受，不能提前采纳合法前缀。 / With synthetic events through the real bridge, a Windows ABBA trial isolated the synchronous output sink. Delays before or after the measured interval can reproduce the symptom. Two negative tests show the old bridge can pass `work` despite a conflicting final text. An early prefix is insufficient.

## 分段探针 / Correlated traces

完整导出 `auto-20ca8daccfef.json` 汇总 72 个唯一运行，其中 34 个保留 Core 内部分段。每个进程只发一个聊天请求。通过 `run_id` 关联 Web 确认、历史、Core 计时与客户端内容。每轮每个角色只允许一个匹配的 HTTP 请求，各 Pi 进程只允许一个匹配的流式 POST，按运行和角色限定局部编号。此关联方法不适用于共享连接并发聊天。 / The 72-run export includes 34 internal traces. Web acknowledgements, history, route logs and client text share the run ID. A single chat per process, one HTTP request per role and one streaming POST in each dedicated Pi process make local IDs unambiguous. This method does not support concurrent multiplexed chats.

Windows 插桩程序 `c20d8ace16097d05e64b7d811332c80b35fddbf0fe3e320d8c85e9cc661c1b8c`。Debian 插桩程序 `eff65cf942e32c8aad53a0c9e6d822cfc6ac7456fdb4609a4121ae8f1631b213`。两平台各通过 14 个控制用例。Debian 首批另有一次在发请求前缺失测试证书，单独复跑 3/3，完整复跑 14/14。`Gateway.https_ready` 只探测 TCP，无法保障该进程的证书已就绪。Debian 首次编译峰值 13.2 GiB 后被 OOM 终止，后续仅在探针 Core 限制后端并行、缩减 LLVM 名称及采用 512 个代码生成单元，不能拿这些产物比较产品速度。 / Both platforms passed their 14-case suites. Debian also had a pre-request certificate failure followed by three successful standalone retries and a full passing replay. TCP readiness does not prove certificate readiness. Following a Debian OOM at 13.2 GiB, compiler adjustments to the probe prevent production speed comparisons.

真实桥接 `webtrace1/0-live` 的运行标识为 `f1612750-347e-4694-94fe-bc60ec1aab7f`，本地分类和执行编号为 1、2，分类 Pi 进程的上游编号为 2。另有构建占用。 / The online announcement ran during unrelated compilation. Loopback requests 1 and 2 were classification and execution. The classifier Pi process used upstream request 2.

| 时钟 / Clock | 起止事件 / Interval | ms |
|---|---|---:|
| Core | RPC → budget | 245.482 |
| Core | context read | 0.112 |
| Core | context ready → model | 3.041 |
| Core | model → HTTP send | 4.577 |
| Node | stdin → request creation | 580.387 |
| Node | creation → body sent | 6.570 |
| Node | body sent → first response body | 3009.402 |
| Node | first body → delta write | 1137.915 |
| Python | prompt → first nonempty delta | 4743.682 |
| Python | prompt → assistant end | 5039.368 |
| Python | assistant end → join | 1.805 |
| Core | budget → expiry, no classifier headers | 5014.298 |
| Core | expiry → fallback ready | 0.320 |
| Core | fallback → execution send | 114.580 |
| Core | execution headers → first text read | 2530.174 |
| Core | first visible text → first Web frame | 1.224 |
| Core | first frame → flush | 0.385 |
| Python | client send → first text | 7923.356 |

各行有重叠，不可相加。上游 `work` 正常结束且两种正文一致，首段虽在五秒内出现，完整响应晚到，Core 在收到分类响应头之前已经回退。加法和代码分别在 3815、3738 ms 通过分类，复验分别为 0.092、0.093 ms。`visible_text` 可在首帧发送前多次到达，同一响应仅统计第一段。 / Intervals overlap. The valid Work response completed late despite an earlier first delta. Core timed out before classification headers. Arithmetic and coding succeeded in 3815 and 3738 ms, including 0.092 and 0.093 ms for revalidation. Multiple visible deltas can precede the first frame. The measurement uses the first delta.

## 可复算证据 / Recheck

在 `m3rp` 根目录运行以下离线检查。文件中仅包含计时、事件类别、哈希、模式和匿名标识等测量字段。 / Run offline from the probe tree. The export retains measurements, hashes, modes and opaque IDs without payloads.

```sh
python -B .superpowers/2026-12-15/9b4680d629/export_evidence.py baseline01 baseline02 linux1 linux2 loaded01 idle01 logs01 histload1 histgate1 maingate1 webtrace1 trace02 trace03 linuxtrace5 linuxtrace6
```

`auto-20ca8daccfef.json` 含 72 个不同运行 ID，其中 34 个有 Core 内部计时。早期导出 `auto-0b51c6ba8304.json` 为其前 38 条。保留 `trace01` 缺少运行 ID 和 `linuxtrace4` 的证书就绪失败，两者均未纳入此导出。 / The export covers 72 distinct runs including 34 Core traces. The original export contains the first 38. Missing run identity and an early TLS readiness failure remain outside this set.

`caltrace2/effect.json` 在并发构建下使用同一脚本输入、预热后 16 对 AB/BA。插桩减原始程序的客户端配对中位差 +5.936 ms，95% 区间 [−24.6715, 25.2685]，按顺序分组为 +21.6375 和 −13.019 ms。首轮 `caltrace1` 在第十对证书读取失败。此项只校验观测扰动，不能据此报告性能收益。 / With a concurrent build, 16 alternating pairs after warmup yielded a paired client median difference of +5.936 ms, with the interval and opposite order effects above. The first attempt failed reading a certificate in pair ten. This calibration does not support a speed claim.
