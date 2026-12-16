# Auto 首块实测与差距 / Auto first-content evidence and gaps

2026-12-13 · dc13659a00f330c2cd88b5ebfa7c58a1504bd9f4 · Windows 11 28000 · Rust 1.99.1 dev, debug=0, incremental=0, jobs=1 · Web v1 · Python 3.14.7 · websockets 17.4. Main clean, 0 ahead / 0 behind at entry. See [checks.jsonl.gz](checks.jsonl.gz) for hashes. Dev measurements only. No production candidate or live model measured. 本记录仅含脚本模型与诊断实验，未测生产候选或线上模型。

## 原始基准 / Unmodified replay

运行一次预热和五个全新进程，每进程八轮。从 chat.send 到同一 run_id 的首个非空 delta，历史轮询在计时之后。每个读数为中位数 / 最近秩 p95，单位毫秒。首轮样本少，p95 等于最大值。 / One warmup and five fresh processes, eight turns each. Measure from chat.send through the first nonempty delta for that run before history polling. Median / nearest-rank p95 in ms. First-turn p95 is the maximum.

| 组 / Cohort | n | 首块 / First | 路由次数 / Route calls |
|---|---:|---:|---:|
| Auto | 30 | 159.50 / 260.83 | 30 |
| 首轮 / First | 5 | 260.68 / 390.88 | 5 |
| 后续 Auto / Later | 25 | 157.51 / 178.83 | 25 |
| 固定 / Fixed | 10 | 160.69 / 177.27 | 0 |
| 全部 / All | 40 | 159.775 / 260.68 | 30 |

Auto 计时器 8 / 12 ms。逐样本扣除此耗时后为 151.475 / 250.68 ms，仅作算术敏感性分析。百倍目标为 1.595 / 2.6083 ms。5 次畸形输出为定向注入。取消后执行 0 次，强制超时 5399.58 ms 后执行 1 次，均不在表内。 / Auto timer 8 / 12 ms. Subtracting it per turn gives 151.475 / 250.68 ms, an arithmetic sensitivity check. The 100× target is 1.595 / 2.6083 ms. Five malformed outputs were injected. Cancellation led to no execution and forced timeout to one execution after 5399.58 ms. Both are excluded above.

## 归因 / Attribution

每进程时钟单独求差。探针在 Web 路径未直接带上 run_id，回放时限定单个在途请求，以每轮唯一一条新记录关联，核验应答、首块、历史、路由计时器和模型次数。禁止用于并发归因。 / Subtract only within a process. The Web markers lack embedded run IDs. Match exactly one new trace per serial replay interval and check ack, first chunk, history, route timer and model calls. Not valid for concurrent attribution.

10 组完整配对、120 对 Auto，插桩减未插桩的中位数为 +2.19 ms，组中位数范围 −7.325 到 +14.58 ms。保留 2127.96 和 2930.67 ms 两次慢轮。 / Ten complete pairs of processes, 120 Auto turn pairs. Median paired instrumentation delta +2.19 ms. Group medians −7.325 to +14.58 ms. Retained 2127.96 and 2930.67 ms turns.

以下采用 variants/trace 八组 48 轮 Auto，统计见 [diagnostic.jsonl.gz](diagnostic.jsonl.gz)。各阶段中位数不可相加，确认应答与执行重叠。 / Eight instrumented controls, 48 Auto turns in variants. See [diagnostic.jsonl.gz](diagnostic.jsonl.gz). Medians do not add and acknowledgement overlaps execution.

| 路径顺序 / Ordered span | 中位数 / p95 ms |
|---|---:|
| Web RPC 到执行入口 / RPC to execute including dispatch | 15.51 / 32.11 |
| 执行入口到循环 / Execute to loop | 17.06 / 79.25 |
| 循环到模式决策 / Loop to mode | 5.07 / 14.24 |
| 决策全过程 / Mode decision | 12.17 / 20.41 |
| 其中上下文、模型、租约复验 / Nested context, model, revalidation | 0.745 / 2.43 · 5.962 / 10.818 · 0.081 / 0.165 |
| 工具投影与准备 / Tool preparation | 39.40 / 45.27 |
| 其中第二次定义收集后到注册结束 / Nested second collection end to registration | 24.17 / 29.42 |
| 提示装配 / Prompt assembly | 9.94 / 20.88 |
| 元数据与字节统计 / Metadata and byte counts | 14.12 / 18.23 |
| 工具 token 估计 / Tool token estimate | 13.76 / 16.75 |
| 执行请求构建，含序列化 / Execution request build including JSON | 15.92 / 22.16 |
| 发出执行请求到首文本 / Send to first text | 6.52 / 23.05 |
| 首文本到 Web 写完 / First text to Web flush | 1.02 / 1.69 |
| 客户端解码观察 / Observed client decode | 0.077 / 0.167 |

| 受控变化 / Intervention | 配对数 / Pairs | 首块差值中位数 / Median paired delta ms | 解释 / Interpretation |
|---|---:|---:|---|
| 路由加 20 ms / Router delay | 48 | +24.52 | 模型段 +21.24 / Model span +21.24 |
| 执行加 20 ms / Execution delay | 42 | +18.74 | 等待 +20.70 / Wait +20.70 |
| 辅助请求加 20 ms / Auxiliary delay | 8 first | +24.36 | 策略请求到循环 +21.14，标题请求在首块后 / Strategy to loop +21.14, topic after delta |
| 额外序列化工具八次 / Eight extra encodes | 48 | +82.57 | 工具、提示字节、调用与决策一致 / Inventory, prompt length, calls, decision unchanged |
| 放宽展示 / Wide schema | 42 | +49.76 | +109382 B，清单也变化 / Inventory also changed |
| 夹具 TCP_NODELAY / Fixture TCP_NODELAY | 48 | −0.96 | 组间方向不一致，保留 924.66 ms / Mixed signs, 924.66 ms retained |

原始 result.json 按 cal2、cal3、variants、idle 分组收录于压缩包，错误单列。连接或计时失败整组不配对。 / Per-run result.json files retain errors separately. Connection and timer failures leave unmatched runs.

未插桩同进程的第二个新会话首轮比首个会话快，12 组配对差值中位数 −82.17 ms。另做 6 对空闲对照，发消息前多等一秒的首块配对中位数变化 +14.66 ms，首块计时不包含这一秒。10 个插桩进程中，会话准备结束到首个策略模型请求开始两次分别为 54.81 和 1.56 ms。此段包括历史和调度，不可全部计为模型耗时。 / Second new session versus first in 12 uninstrumented processes, paired median −82.17 ms. Six idle-control pairs, waiting one second outside timing yielded +14.66 ms. In ten instrumented processes the post-preparation span before strategy request was 54.81 vs 1.56 ms. It includes history and scheduling.

每组一次预热。cal2 首次预热及第 8 组握手超时，cal3 第 1 组缺少 TLS 证书。variants 执行延迟组 1 缺路由计时器，宽展示组 6 握手超时。另有 Windows 10053 断连日志。 / One warmup per series. WSS timeout in cal2 warmup and group 8, missing certificate in cal3 group 1. Missing timer in exec20 group 1, WSS timeout in wide group 6. Windows 10053 disconnects logged separately.

独立 BM25 微基准复用发给模型的 152 份 Design 工具定义，和实际搜索的完整目录有差异。每种编译选项预热一次，正式 20 次。未优化构建和查询中位数 22.027 与 0.135 ms，opt-level=3 为 5.072 与 0.036 ms。 / Standalone BM25 on 152 Design tools visible to the model, a different corpus from the internal catalog. One warmup and twenty trials per setting. Unoptimized build/query medians 22.027 and 0.135 ms, optimized 5.072 and 0.036 ms. See docsample/micro.json.

## 图谱与源码 / Graphs and source checks

在隔离的 Git 快照中运行 `graphify update . --no-cluster`。Python 启动器缺少 SSL 动态库，出现 `module 'http.client' has no attribute 'HTTPSConnection'`。用系统 Python 3.14.7 加载同一 graphify 0.9.121 的 site-packages，运行 `python -m graphify update . --no-cluster` 成功。结果仅含语法树关系。逐处用源码与测试核对，未写外部工作区。 / Ran targeted updates in isolated snapshots. The bundled launcher could not load SSL. System Python with the same package completed the AST graphs. Confirmed each anchor in source and tests. External working copies were left unchanged.

| 快照 / Revision | 路径 / Paths | 文件 / Files | 节点 / Nodes | 边 / Edges |
|---|---|---:|---:|---:|
| Aleph dc13659a00 | src/{config/types/policies/session_mode.rs,capability/mode.rs,gateway/execution_engine/{turn_mode.rs,run_loop},tools/scoped,thinker,teams/run_mode.rs} | 108 | 3509 | 8164 |
| cordis 62a4329 | packages/core | 35 | 542 | 1105 |
| pi 8d91521bf | packages/{durable/src/harness,coding-agent/test/suite/virtual-models.test.ts} | 26 | 835 | 2165 |
| deepseek-harness da0d984253 | packages/{core/{tools,agent-tool-presentation,scope},plan/plan-mode} | 87 (24 JSON 未进入图谱 / JSON files omitted) | 1387 | 2470 |

## 差距 / Gaps

| 参考 / Reference | 当前与复用点 / Existing seam | 证据与取舍 / Evidence and trade-off | 验证 / Verification |
|---|---|---|---|
| Cordis 62a4329 service-dispose.spec.ts:283–302,354–445 子级清理与换绑 / Child cleanup and rebinding | src/capability/mode.rs:234–373 快照和租约 / Snapshot and leases | 复验 0.081 ms，无依据放松失效规则 / 0.081 ms revalidation, retain revocation | 模型等待中换绑、卸载 / Replace and unload during model wait |
| pi 8d91521bf virtual-models.test.ts:80–100 选择与执行分离 / Choice vs execution | src/gateway/execution_engine/turn_mode.rs:186–234 决策入口 / Decision boundary | Auto 30 次、固定 0 次，不能照搬每次重试路由 / Auto 30, fixed 0, preserve retry policy | 已存选择、取消和畸形输出 / Saved choice, cancellation, invalid response |
| pi generation.ts:572–607 恢复带原句柄 / Resume by handle | turn_mode.rs:303–324 与 session_snapshot.rs:193–212 旧记录 / Legacy records | Panel modeCommands.ts:12–24 实传 legacy 显示路由回退，未测完整恢复 / Direct legacy formatter shows fallback, full recovery untested | 同轮不重路由，区分无记录与真实回退 / No reroute, distinguish missing record from fallback |
| deepseek-harness da0d984253 core/tools/src/index.ts:481–496 作用域选择 / Scoped selection | run_loop/inner.rs:148–218 和 tools/tool_search.rs:118–216 / Per-run lookup and index | 收集后三阶段边界不同，索引及注册区间 24.17 ms / Three distinct schema views, 24.17 ms including registration | 比较中英文排名、首查、重复查、延迟披露与撤销 / Ranking, first and repeated search, promotion and revocation |
| deepseek-harness plan-mode/tests/integration.spec.ts:118–131 引导与写入 / Guidance and writes | session_mode.rs:282–306 与 tools/scoped/dispatch.rs:893–974 / Projection and dispatch | 脚本给模型 97–163 件工具，真实执行权限未由清单证明 / 97–163 visible tools, execution authority unproven by counts | 比较允许和拒绝、Code 缺上下文、任务与双客户端 / Allow and deny, Code without context, task and dual clients |

固定 57 文件 25557 行，Core 与共享协议 559002 行。此处记录实施前的审查范围。按同一排除规则扫描 898 个顶层或方法函数，676 个至少五行，仅两个七行构建器的方法体相同。四种偏好涉及八个读写方法共 173 行。均为审查范围，未计作节省。 / 25557 production lines in 57 fixed files, 559002 across Core and protocol. Scope measured before implementation. Of 898 functions and methods scanned, 676 span at least five production lines. Only two seven-line builders have identical body tokens. Eight preference I/O methods span 173 lines. These counts measure scope, not savings.

## 复核方法 / Reproduction

在候选的 qa 目录运行下面的 Python 代码。原始过程保留 0 组预热，按组号、会话和轮次匹配。这里比较每轮的差值中位数。最终候选表按整个进程对重采样两侧的合并分位数差。

Run the following Python from the candidate qa directory. Group 0 is warmup. Match the same process group, session and turn. This diagnostic table uses medians of individual differences. The final comparison resamples whole process pairs and compares pooled quantiles.

```python
from pathlib import Path
from statistics import median
from mode_round2.report import load, profiles

logs = list(load([Path('../docs/superpowers/runs/2026-12-13-mode-performance-and-size/diagnostic.jsonl.gz')]))
valid = [x for x in logs if x['group'] and not x['error']]
print(profiles([x for x in valid if x['series']=='variants' and x['variant']=='trace']))

def rows(series, variant):
    return {(x['series'], x['group'], r['session'], r['turn']): r['first_ms']
            for x in valid if x['series'] in series and x['variant']==variant
            for r in x['rows'] if r['eligible']}

def diff(series, left, right, first=False):
    a, b = rows(series, left), rows(series, right)
    times = [b[k]-a[k] for k in a.keys() & b.keys() if not first or k[-1]==1]
    print(right, len(times), median(times))

diff(['cal2', 'cal3'], 'plain+session2', 'trace+session2')
diff(['idle'], 'trace', 'trace+idle', True)
for variant in ['route20', 'exec20', 'extra20', 'repeat', 'wide', 'nodelay']:
    diff(['variants'], 'trace', 'trace+'+variant, variant=='extra20')
```
