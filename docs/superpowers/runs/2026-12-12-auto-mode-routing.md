# Auto 按轮选择模式 / Per-turn mode routing

在隔离分支 `refactor/auto-mode-routing` 上对照 `1da04e12d6`。[设计](../specs/2026-12-12-auto-mode-routing-design.md) · [实施计划](../plans/2026-12-12-auto-mode-routing.md) · [模式参考](../../reference/MODE_SYSTEM.md) · [功能定位](../../reference/FEATURE_LOCATOR.md#516-会话模式--session-modes)

The comparison uses an isolated branch and the same starting revision. The design, plan and current contracts are linked above.

## 对照与架构 / Reference comparison and architecture

| 依据 / Evidence | 可取之处或缺口 / Finding | 在 Aleph 中的落点 / Application |
| --- | --- | --- |
| [OpenWork](https://github.com/different-ai/openwork/blob/c1499a132329a93dcccb2e02b7927e701ecac957/ee/apps/gateway/src/auto-router/decide.ts#L115-L148) | 一轮复用模型选择。 / Reuses a model decision within a turn. | Core 在准备工具前固定实际模式，重试沿用，恢复读取运行记录。 / Freeze the execution mode before tool assembly and reuse it on retries and recovery. |
| [Open Design](https://github.com/nexu-io/open-design/blob/5898d2fe6b4fe3696dac5b813a52a2ddeabbff45/apps/daemon/src/routes/runs.ts#L1518-L1537) | 显式 Agent 优先。 / Honors the explicit agent. | 手选跳过推理。Auto 进入 Design 后仍需用户确认才能把元素反馈放进草稿。 / Skip inference for fixed selections. Require confirmation for Design feedback. |
| [原模式解析](../../../src/gateway/execution_engine/turn_mode.rs) / Original resolution | 原先同一枚举同时表示会话选择与执行，缺省取 Work。 / One enum represented preference and execution, defaulting to Work. | `ModeChoice` 可选 Auto，`SessionMode` 只接受四种执行值。保存过的 Work 原样保留。 / Separate selection from execution. Preserve saved Work. |
| [Zahir](../../../src/capability/mode.rs) | 已有作用域、能力描述和租约。 / Scope, descriptors and leases already exist. | 受信任宿主可装卸和替换四个 ID 的配置和路由器。执行沿用验证过的配置。 / Trusted hosts can replace or remove profiles and the router. Use the validated generation for execution. |

可替换的配置包括对外用途和执行指令。既有 ID 决定工具策略。新增第五种可执行工作流仍需扩展 Rust 类型。未增加远程安装接口。Chat 缺失时，需要 Chat 的回退会明确失败。团队仍固定 Work。路由无权改变授权。

Replacement profiles provide a public purpose and execution instructions. Tool policy stays with the existing ID. Adding a fifth executable workflow requires extending the Rust type. No remote installation API was added. A missing Chat prevents fallback. Team sessions still require Work. Routing grants no permissions.

[执行入口](../../../src/gateway/execution_engine/run_loop/inner.rs) 移除了用偏好直接分区工具的路径。[模型绑定](../../../src/orchestrator/harness_bridge/llm.rs) 共用提供商和模型选择。路由只用同一实例可选的辅助模型或会话模型。执行首选实例保持不变，原有执行故障转移仍有效。[历史](../../../src/session/store.rs) 按人工输入 ID 匹配同一会话的可见问答。最多读取 12 条相关事件，每条历史文本最多 768 字符。无法确认来源时省略历史。

Tool partitioning consumes the resolved profile. Preflight uses an eligible auxiliary or session model on the same provider. Execution keeps the validated primary and retains its normal failover. The history lookup matches human turn IDs within the latest 12 eligible events, with up to 768 characters per prior text. Unknown provenance contributes no history.

## 双通道并行验证 / Concurrent transport checks

[双通道脚本](../../../qa/auto_mode_dual.py) 用独立临时目录启动本地 Core。Desktop IPC 先在网络关闭时完成一次对话，再启用 `gateway:network` 并发出配对票据。模拟 Panel 通过回环 WebSocket 接入，桌面端继续使用原 IPC 连接。每对请求必须同时到达模型服务才能继续。两端交叉回读同一所有者的两个会话。从 IPC 关闭网络时，配对连接收到关闭码 `1001`。原 IPC 仍可读取旧会话和发起新对话，进程 ID 不变。每侧三次冷启动，每次十轮。Python 3.14，websockets 16.1.1。

Each trial starts local Core with networking disabled. The desktop sends a turn over IPC, enables the network capability and pairs a Panel client over loopback WebSocket. A barrier at the model fixture verifies actual overlap. Both clients read back the same owner's sessions. Disabling networking from IPC closed the paired socket with code `1001`. The original IPC connection reads prior state and sends a new turn on the same process. Three fresh starts per revision, ten turns each. This exercises the remote protocol locally without a physical remote device.

| 指标 / Metric | 基线 / Baseline | 候选 / Candidate |
| --- | ---: | ---: |
| Desktop IPC 轮次 / Desktop turns | 18/18 | 18/18 |
| Gateway WebSocket 轮次 / Web turns | 12/12 | 12/12 |
| 执行请求重叠 / Overlapping execution pairs | 12/12 | 12/12 |
| 路由调用 / Routing requests | 0 | 24 |
| 路由请求重叠 / Overlapping routing pairs | 无 / N/A | 9/9 |
| 手选时路由调用 / Routing requests on six manual turns | 0 | 0 |
| Chat / Work / Code / Design | 3 / 27 / 0 / 0 | 12 / 9 / 6 / 3 |

候选版在 9 次有可见上文的追问中均带入本会话的前一条用户消息。6 次关闭记忆后的请求均省略前一条用户消息。脚本只使用回环网络，未测跨设备链路。并行测试有意等待另一端，不计入下文计时。

All nine follow-ups with available history included the prior user message from their own session. All six turns with memory disabled omitted it. The barrier deliberately holds requests, so the timings below exclude these tests.

~~~sh
python qa/auto_mode_dual.py "$BASE_SERVER" "$RESULTS/dual-before" --baseline
python qa/auto_mode_dual.py "$NEW_SERVER" "$RESULTS/dual-after"
~~~

## Desktop IPC 单通道计时 / Desktop IPC latency

[回放脚本](../../../qa/auto_mode_gateway.py) 启动独立 HOME、SQLite、真实 Core 和本地脚本化 Anthropic 服务。网络入口保持关闭，桌面通过 Desktop IPC 启动并发送请求。计时从发送 `chat.send` 到 Desktop IPC 收到首个非空 `stream.response_chunk`。每轮读取 `chat.history`，检查发送给执行模型的提示和工具。第八轮基线省略不支持的 `auto` 字段。回放证明调用顺序与数据传递，无法推断线上模型的判断质量、费用或网络延迟。

The script starts Core with isolated storage and a scripted loopback provider. Desktop IPC starts and runs with the Gateway network capability disabled throughout. First text measures elapsed time from sending the RPC until the first nonempty desktop response chunk. Each turn checks history, the execution prompt and tools. The baseline omits the unsupported Auto field on turn eight. These measurements cover wiring and local overhead. Hosted quality, costs and network latency remain unmeasured.

```sh
python qa/auto_mode_gateway.py "$BASE_SERVER" "$RESULTS/before" --baseline
python qa/auto_mode_gateway.py "$NEW_SERVER" "$RESULTS/after" --interrupts
```

Linux，Rust 1.99.1，两个版本均用 `cargo build --locked -j 1 -p alephcore --bin aleph-server`，开发配置、无调试符号、禁用增量编译。按基线、候选交替执行，各启动三次，每次从空会话顺序执行八轮，无预热。计时含本地服务、存储和流式传输。中位数取中间两项平均值，p95 取最近秩。样本量有限，首轮含冷启动影响。

Both binaries used the same Linux dev build with debug info and incremental compilation disabled. Three fresh sessions per revision, alternating baseline and candidate, eight sequential turns per session, no warmup. Times include local inference fixtures, storage and streaming. The median averages the two middle observations. The p95 uses nearest rank. This small sample includes cold first turns.

| 指标 / Metric | 基线 / Baseline | 候选 / Candidate |
| --- | ---: | ---: |
| 断言通过 / Turns passing assertions | 24/24 | 24/24 |
| 执行模型请求 / Execution requests | 24 | 24 |
| 路由请求 / Routing requests | 0 | 18 |
| 手选与继承 Work 的 6 轮路由请求 / Routing calls on six fixed turns | 0 | 0 |
| 全部首响中位数 / Median first text (ms) | 489.51 | 495.19 |
| 全部首响 p95 / First text p95 (ms) | 515.70 | 550.43 |
| 仅 18 个 Auto 对应位置，中位数 / Matched Auto positions, median (ms) | 489.51 | 495.19 |
| 仅 18 个 Auto 对应位置，p95 / Matched Auto positions, p95 (ms) | 601.10 | 557.35 |
| 执行请求工具声明总字节 / Execution tool schema bytes | 4,402,680 | 3,854,343 |

全体中位耗时增加 1.16%，未实现百倍提速。执行请求中 `tools` 的紧凑 UTF-8 JSON 合计减少 12.45%。此项不包含路由提示、回答或其他请求内容。基线 24 轮均为 Work，每轮 163 个工具、183,445 字节。候选按下表分布。

Median latency increased 1.16%. The 100× speed target was missed. Compact UTF-8 tool schema bytes fell by 12.45%. This excludes routing prompts, responses and other payload fields. All 24 baseline turns used Work with 163 tools and 183,445 bytes per turn.

| 执行模式 / Profile | 轮数 / Turns | 每轮工具 / Tools per turn | 每轮声明字节 / Bytes per turn |
| --- | ---: | ---: | ---: |
| Chat | 6 | 97 | 106,010 |
| Work | 9 | 163 | 183,242 |
| Code | 3 | 156 | 162,887 |
| Design | 6 | 152 | 180,074 |

每次依次执行 Design、Design、Code、Work、Chat、Work、Work、Chat。18 次判定中有 15 次脚本返回合法模式、3 次故意返回非法值，均按预期显示 `invalid_output` 并回退 Chat。另一次独立测试将分类响应挂起，`chat.abort` 后执行请求为零。等待超时只执行一次 Chat，读回 `timeout`，耗时 5,697.19 ms。故障测试不计入配对样本。

The second Design turn followed the first. The third and fourth changed topics. Three deliberately malformed outputs among the 18 calls produced three visible Chat fallbacks. Work remained selected on turns six and seven. Explicit Auto selected Chat on turn eight. Separate interruption tests held the classifier response. Aborting produced zero executions. Timeout produced one Chat execution and a timeout marker in 5,697.19 ms. These tests are outside the paired measurements.

<details><summary>服务二进制 SHA-256 与首响原始值（毫秒） / Binary SHA-256 and raw first text times (ms)</summary>

```text
base
a9761cba44a8176776b4111f29e1344a5f1bf17504836c377f58fe6a81432062
601.1, 482.2, 481.05, 477.84, 513.14, 484.69, 476.51, 485.79
515.7, 492.8, 488.37, 487.4, 483.84, 492.97, 487.76, 476.95
509.51, 492.14, 490.51, 488.51, 497.53, 490.51, 495.15, 506.89
candidate
063778cfe7694390155461483b9deeb233e65a0c0b0ad8b73c25ebfe44291915
557.35, 494.13, 497.55, 496.25, 477.86, 486.56, 477.39, 489.41
518.44, 491.95, 500.21, 488.77, 480.11, 515.25, 481.84, 483.47
550.43, 521.58, 490.4, 487.7, 499.76, 505.71, 497.32, 496.58
```

</details>

## 分类样本 / Classification sample

[24 条合成中英文输入](../../../qa/auto_mode_cases.jsonl) 均分四类。前 8 条直接提问，中间 8 条追问，末 8 条换题。单独使用 `typesafe/jev-latest` 的四选一分类接口，输入相同的模式用途、当前请求和样本历史。三组各 8/8，耗时中位数 239 ms，最近秩 p95 为 477 ms。合计 10,748 输入和 1,080 输出 token。该接口强制选项，无法测量自由文本输出非法导致的回退。样本小且由实现者编写，没有用实际部署模型做准确率或费用评估。

A separate forced-choice classifier saw the same mode purposes, current task and labeled context. Direct, follow-up and topic-switch groups each scored 8/8. Median was 239 ms and nearest-rank p95 was 477 ms, with 10,748 input and 1,080 output tokens. This small author-written set cannot measure free-text fallback or predict the serving model’s accuracy or cost.

| 期望行、预测列 / Expected → predicted | Chat | Work | Code | Design |
| --- | ---: | ---: | ---: | ---: |
| Chat | 6 | 0 | 0 | 0 |
| Work | 0 | 6 | 0 | 0 |
| Code | 0 | 0 | 6 | 0 |
| Design | 0 | 0 | 0 | 6 |

## 规模和成本 / Size and cost

统计基线与候选并集内的 Rust、TS、TSX 物理行，保留空行和注释。排除测试、夹具路径，以及 Rust 语法树中仅用于测试的项。此口径近似生产代码规模。 / Physical Rust, TS and TSX lines include comments and blanks. Test and fixture paths and Rust test-only items are excluded. This approximates production size.

| 范围 / Scope | 基线 / Before | 候选 / After | 净变化 / Delta |
| --- | ---: | ---: | ---: |
| `src/` | 803,742 | 804,826 | +1,084 |
| `shared/protocol/src/` | 20,695 | 20,711 | +16 |
| `interfaces/tui/src/` | 22,124 | 22,193 | +69 |
| `interfaces/panel/` | 41,980 | 42,043 | +63 |
| 四范围 3,021 文件 / All 3,021 files | 888,541 | 889,773 | +1,232 |
| 其中 48 个改动文件 / Edited subset of 48 | 48,022 | 49,254 | +1,232 |

未实现减半。新增成本主要来自模式能力的生命周期、路由、历史来源和模型绑定检查。 / Code size grew. The extra code covers capability lifecycles, routing, provenance and binding validation.

## 验证与限制 / Verification and limitations

**Core 构建与栈溢出 / Core build and stack overflow**

最终产品代码 `189f33020d` 的服务构建通过，耗时 867.69 秒。完整 Core 库测试在编译时触发本机内存保护，可用内存 1,922,384 KiB，退出 −15。随后复用 Cargo 的 rustc 参数及依赖，在独立源码副本上通过语法树给 21,958 个无关测试函数加上 `#[cfg(any())]`，保留生产代码和测试辅助代码。生成的 241 项中精确选择 84 项，覆盖注册表、模式安装与撤销、解析、模型绑定、运行历史和提示构建。默认栈下最终 84/84 通过。未验证全库。首次未加过滤的试跑还遇到浏览器目标控制关闭和缺少 `src/browser/page_state/roles.rs` 两项失败，未对这两项做基线归因。

The final development server built in 867.69 seconds. A local memory guard stopped compilation of the full library test target at 1,922,384 KiB available. A separate source copy disabled 21,958 unrelated test functions via syntax-tree edits and reused Cargo's compiler arguments and dependencies. Production code and helpers stayed intact. The final default-stack run passed 84 selected tests out of 241 compiled. An earlier unfiltered trial also failed on closed browser target control and a missing roles source path. Neither browser failure has baseline attribution. Full library coverage remains unverified.

修正前，默认栈逐项运行有 9 项溢出，16 MiB 栈下 84 项通过。用 `Box::pin` 将 Zahir 的调度 future 放到堆上，防止路由和超时选择反复内嵌这段状态。用 `objdump` 对照调试版的 `turn_mode::decide` 异步函数入口，栈帧预留量从 2,205,432 字节降至 16,312 字节。该数值仅代表这个函数的栈帧，不能推算运行时总内存或速度。

Before the fix, nine tests overflowed individually on the default stack and all 84 passed with a 16 MiB stack. Boxing the Zahir dispatch future keeps that state out of enclosing routing and timeout futures. The debug decision function's stack reservation fell from 2,205,432 to 16,312 bytes in disassembly. This is a frame size, separate from end-to-end latency or total memory.

Graphify 更新后记录 177,623 个节点、414,853 条边。7 份改动文档的 795 个本地链接路径均存在。 / The refreshed graph has 177,623 nodes and 414,853 edges. All 795 local path references across seven changed documents resolved.

| 检查 / Check | 结果 / Result |
| --- | --- |
| 协议和 TUI / Protocol and TUI | `cargo test --locked -j 1 -p aleph-protocol -p aleph-tui --lib`，459 通过，633 通过、2 忽略。 / 459 passed, 633 passed and 2 ignored. |
| Panel | `nsh check` 通过。模式函数 7/7。App 筛选 Auto 3/3、Chat Design 6/6、mode 16/16，筛选有重叠。Web Host 53/53。 / Type check passed. Filtered App tests overlap. |
| App 全文件 / Full App file | 中间版本 483/487。Dashboard、焦点和首发草稿在两侧单独重跑均通过。两侧同一记忆设置用例均等不到禁用文案。 / Intermediate run. Isolated retries passed on both sides for Dashboard, focus and first-send draft. The disabled-memory label still timed out on both. |
| RPC、工具、能力、Gateway / RPC, tools, capabilities and Gateway | 四项连线检查通过。 / All four wiring audits passed. |
| 配置、事件 / Configuration and events | 两侧均报告 `ComputerUseConfig`、`PermissionMatch`、`ResourceLimitConfig` 和缺少生产发送方的 `SubAgentTreeUpdate`。 / Both revisions reported the same three policy types and missing event producer. |
| 文档 / Documentation | 同等生成目录下，连线审计 694 → 687 项失败，两侧各 24 项提示。7 处过期 WebChat 路径或符号已更正，无新增。 / With matching generated directories, 7 stale references were removed, no additions. Both runs had 24 advisories. |

[Linux Core CI](../../../.github/workflows/aleph-core-ci.yml) 在集成测试后复用服务二进制运行双通道脚本和带中断的 IPC 回放。已从工作流提取该步骤，使用本地开发版服务执行通过。未运行托管 CI。

Linux Core CI reuses the server built for integration tests. The extracted workflow step passed locally with the development server. Hosted CI has not run on this branch.

**评审后的回归检查 / Regression checks after review**

- 旧逻辑在替换同名提供商后错误切换实例。绑定测试覆盖目录代次、实例变化以及执行时切换默认值。 / Binding tests cover catalog replacement, transport identity and a late change to the default provider.
- 轻量复现读取到后台的 `machine checks` 与 `automatic reply`。改后只取可确认来源的人工问答。 / Reproduction selected a machine prompt and reply. Human turn IDs exclude both.
- 未产生助手消息的失败轮次让 Panel 显示旧结果。新增测试先超时，修正后能读回当前运行。 / A failed run with no assistant message left stale feedback. The new test timed out before the fix and passed after it.
- 动态移除和重装使用真实注册表与租约代码做隔离验证。临时移除最终复验会破坏三项用例。 / Removing final lease validation in an isolated probe broke three cases.

**文档纠偏 / Documentation corrections**

旧说明将直达命令的模式写成只用于持久化。实际代码还把执行模式写入运行记录。请求类型是展开 `AgentRunParams` 的 `ChatSendParams`。当前选择器在 NSH Panel，推理深度也已有客户端入口。原来的 Work 缺省值符合基线实现，这次随行为变化一起更新。

Direct commands already recorded execution mode in addition to persisting the preference. The actual request type flattens `AgentRunParams` into `ChatSendParams`. The NSH Panel exposes both the mode picker and reasoning depth. Work was the correct baseline default and changed with the implementation.
