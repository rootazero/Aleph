# Aleph 的 Agent 工具体系：从一次调用到跨会话委托

2026-12-22 · 研究基线 `915b6d1386` · [路线图](../superpowers/specs/2026-12-22-agent-tool-system-roadmap.md)已批准，保留原研究对照

## 结论与适用范围

建议让 **MCP 成为一等外部互操作协议，Capability 继续作为内部契约**。判断一个工具是否好用，要看用户委托能否以合理成本完成，遇到中断后能否查明结果，授权结束后能否停止。协议名称只说明双方如何通信。

“一等”有可以检查的含义。用户能识别服务来源和权限，模型能发现并按需理解能力，Core 能在调用、恢复、撤销时执行同一授权规则，运行时能如实说明服务支持哪些交互、哪些只能降级。一个只提供同步调用的 MCP 服务可以正常使用。一个原生工具也能提供状态、长任务或事件。没有证据支持全局切换浏览器后端、强制原生能力经过 MCP 或给所有函数配数据库。

研究起点是用户提供的《从 CLI 回到 MCP：今天我们该如何为 Agent 设计工具》。本文采用其中“做、存、推”的问题划分，独立检查其前提。厂商采用率、推文、节省比例以及所有模型都会以同样方式丢失前缀缓存的说法，均不作为决策依据。本文区分代码事实、既有测量、本次隔离实验与待验证假设。未采集生产用户请求，未对外部账户执行写入。

## 1. 用一次委托检查整条链路

设用户说“盯着这个 PR 到明晚。检查失败时告诉我原因，别替我修改或重跑”。这是研究案例，未假定 Aleph 已完整支持该场景。

| 时刻 | 应该发生什么 | 独立验收依据 |
|---|---|---|
| 接受委托 | 确认仓库、PR、截止时间、时区及可读范围。缺少标识时再澄清 | 委托记录可重建范围，写入权限没有随读权限增加 |
| 首次读取 | 返回当前提交、检查状态、最近变化和详情引用 | 与服务端同一版本的检查记录对照 |
| 等待期间 | 优先使用可用的变更通知，否则由有界后台查询观察。正常进度不消耗推理 | 模型请求数、后台请求数分别计量 |
| 失败到达 | 关联提交和运行编号，确认事件仍然有效，按需取失败片段 | 旧提交的迟到失败不能被说成当前失败 |
| 重启与重复投递 | 恢复仍有效的委托，识别已处理事件。无法回放时重新查当前状态 | 对照服务端事件表、通知记录和本地进度，标出不可恢复的历史缺口 |
| 到期或撤销 | 停止新查询和唤醒，拒绝迟到事件触发新动作，清理订阅 | 到期后新增模型调用和新授权操作均为零，清理失败可追踪 |

再把委托改成“我确认后重跑一次”。如果服务端已受理而连接断开，本地超时只能说明没收到结果。先按远端操作标识或幂等键查证。既无法查证也无法安全重试时，保留结果未知并告知用户。不能因为模型重新生成了调用编号就再发一次。这个分支把发现、业务副作用、用户授权和可靠交付四个问题分开了。

## 2. 当前 Aleph 的真实边界

下表是源码与仓库文档走查，不能代替在线验收。每一行都给出后续可以观察的边界。

| 环节 | 已有机制与证据 | 尚需验证的问题 |
|---|---|---|
| 发现 | [回合入口](../../src/gateway/execution_engine/run_loop/inner.rs#L236)合并 MCP 与呈现配置延迟集合。[配置](../../src/config/types/tools.rs#L267)默认关闭 `defer_mcp_tools`。[搜索工具](../../src/tools/tool_search.rs#L202)对名称和描述做 BM25 排序，返回命中并共享提升状态 | 模型是否知道该搜什么，提升后下次真实请求的工具数组、缓存和调用成功率如何变化 |
| 契约与准入 | [Capability 架构](../reference/ARCHITECTURE.md#capability-plane)规定来源持有契约。[作用域派发](../../src/tools/scoped/dispatch.rs)处理调用。目录可见性、可调用性和执行授权需要分别验收 | 同名替换、临时授权到期及跨会话恢复时，旧绑定是否仍能触发新操作 |
| MCP 双向接入 | [MCP Capability](../reference/MCP_CAPABILITY.md)区分 Gateway 向外暴露与 Provider 向内接入。[桥接代码](../../src/mcp/tool_bridge.rs#L390)协调工具发布。[连接实现](../../crates/aleph-mcp-provider/src/connection.rs#L721)有多轮请求处理，[能力声明测试](../../crates/aleph-mcp-provider/src/modern/mod.rs#L334)未声明 Elicitation | 能处理部分多轮请求不能推出已支持用户审批。工具目录变化通知也不能代替业务事件 |
| 结果进入上下文 | [结果准入](../../src/context/fabric/tool_admission.rs#L150)和[旧结果裁剪](../../src/context/budget/cheap_passes/tool_result_pruning.rs#L87)提供通用入口与预算控制 | 压缩后能否根据引用重新取得获准的同版本事实，错误和截断能否区分 |
| 执行结算 | [执行日志](../../src/tools/execution_journal.rs)与[持久执行边界](../reference/TOOL_SYSTEM.md#L150)按回合和调用记录受跟踪尝试，允许超时后由执行方补回执 | 本地一次准入不能证明第三方只写一次。需要独立比对外部效果 |
| 等待与唤醒 | [会话唤醒](../../src/looping/wakeups.rs#L23)已有定时、任务、进程、工作流和批次原因，另有准入、暂停、结算与预算。现有测试覆盖暂停、重开和多个到期时段 | 外部事件如何绑定委托，如何处理断线缺口、来源撤销和通知重复 |
| 浏览器 | [Browser Provider](../reference/BROWSER_PROVIDER.md)承载多个后端。[等待探针](../../crates/aleph-browser-provider/src/browser/wait_probe.rs)已把部分条件等待移到确定性代码。[CLI 后端](../../crates/aleph-browser-provider/src/browser/playwright_cli_backend.rs)封装命令 | 对比同一动作语义下的后端差异。现有 Chrome DevTools MCP 与 Playwright MCP 是不同实现 |
| 程序组合 | [QuickJS 运行时](../../src/capability/codemode/runtime.rs)已有脚本执行路径。[既有基准](2026-12-05-code-mode-verification.md)比较了逐项返回和脚本聚合 | 对实际 MCP 子调用，需同时核对逐项授权、部分失败和取消后的剩余副作用 |

### 一个容易混淆的成本问题

既有 Code Mode 记录中，同样 17 次宿主操作，结果 JSON 从 132,240 B 降到 623 B，本地中位耗时从 212 µs 增到 1,925 µs。该结果来自既有文件夹具，本次没有重跑。它支持“在源头聚合可以缩小返回数据”，没有测到模型计费、远端延迟或权限检查的完整成本，也没有减少宿主操作次数。对单次短查询应保留直接调用路径。

## 3. 设计原则与职责归属

### 3.1 给模型决策权，给工具确定性责任

[架构红线 R7、R10](../reference/REDLINES.md#L19)要求模型掌握意图判断和决策，渐进披露由模型发起。工具可以验证版本、等待页面、批量读取、检查状态转换、返回可选动作。决定是否退款、是否合并、发生冲突后是否改变目标，仍由模型在用户授权范围内判断。禁止用关键词替模型选服务，也不要把某个供应商的业务流程写进通用循环。

| 责任方 | 应持有的事实或决策 | 不能推导的权力 |
|---|---|---|
| 用户与模型 | 用户定目标和授权边界，模型选方法、解释歧义、决定恢复策略 | 知道某个命令不产生执行许可 |
| Rust Core | 身份、作用域、准入、撤销、审计、委托生命周期、推理预算 | 本地超时不能判定远端写入失败 |
| Harness | 驱动模型回合，传递当前可用能力、结果、错误和等待信号 | 不解释特定订单、仓库或邮箱的业务规则 |
| 领域提供者与上游系统 | 权威业务事实、约束、版本、动作结果、可查询历史与可观察变化 | 服务提示、只读标注和事件内容均不能提升 Core 权限 |
| Panel、桌面及其他入口 | 展示来源、待确认事项、进度、停止入口和未知结果 | 客户端展示状态不能成为授权依据 |

### 3.2 按实际需要组合动作、状态和通知

**做。** 让动作尽量返回可验证的后置状态。浏览器点击后可附页面变化与新引用，页面稳定不等于业务提交成功。多步跨系统写入不能承诺不存在的原子性，应逐步记录已完成、未完成、可补偿和未知部分。批量执行不扩大授权。外部 `<hint>` 只作带来源的数据，结构化结果与提示分开，敏感授权在可信交互面完成。

**存。** 上游持有订单、提交、邮件等业务事实。Core 持有本地委托和执行证据。[Memory](../reference/MEMORY_SYSTEM.md)适合长期偏好、决策依据和跨系统关联。会话上下文只保存当前推理需要的材料。建议引用至少能辨认来源、账户作用域、对象、版本或观测时间。模型补充的“为什么”单独标明作者与时间，不能覆盖工具观测的“发生了什么”。没有历史接口时，本地只能记录观察到的片段，不宣称历史完整。只留任务所需内容，尊重删除、脱敏和留存策略。

**推。** 用事件提示变化，用权威读取核对当前状态。普通进度留在运行时，已授权的明确条件可以由确定性代码观察，需判断的情况再交给模型。每项临时订阅关联委托、来源、截止条件和预算。推进游标前确保持久接收，消费端独立处理重复。跨系统退订失败时先在本地停止准入，再追踪远端清理。

### 3.3 让能力可理解，控制常驻信息

以查询需求决定细节层级。活跃委托可以展示有时间戳的摘要和待办，目录给出对象、版本和摘要，需要证据时才读具体切片。若对象已变化，应明确说明版本漂移。挂载服务本身不触发全量状态注入。衡量成本时同时计算工具定义、搜索结果、提升后的定义、原始返回和重复读取。

[Skills](../reference/SKILLS_CAPABILITY.md)传授可复用的方法与经验，易变状态由提供者读取。[Sandbox](../reference/SANDBOX.md)承接需要隔离的计算，不能因脚本运行在隔离环境就把所有服务凭据暴露给脚本。CLI 适合成熟本地命令与管道，MCP 适合标准化跨宿主接入，原生 Provider 适合需要直接控制资源生命周期的能力。Code Mode 可以组合已有能力，每个子调用仍须可追溯。

## 4. MCP 能承诺什么

- [Tasks 官方说明](https://modelcontextprotocol.io/extensions/tasks/overview)给出轮询间隔、任务生命周期和可选状态通知。目标是等待时无需模型反复查询。服务端不推送时，后台轮询有请求、限流和能耗成本，应单列统计。
- [Events 概览](https://modelcontextprotocol.io/extensions/events/overview)和 [SEP-3415](https://modelcontextprotocol.io/seps/3415-events-extension)允许事件类型缺少回放能力。空游标不能作为恢复凭据。重新取得当前状态也无法证明离线期间没有发生过短暂异常。
- 服务端要求补充输入、用户批准某项动作、Core 重新验证权限是三件不同的事。恢复时应核对原操作、对象版本、授权人和有效期。审批期间目标已改变就重新展示变化。尚无真实端到端验收前不对用户承诺支持。

因此建议按连接协商结果展示能力。只有同步接口就按同步语义工作，缺少可靠恢复机制就明示限制。不可因 MCP 标签自动赋予优先级、可信度或后台运行权。

## 5. 本次小实验：延迟发现的漏召回与误召回

**问题。** 给英文工具描述补一条中文说明，能否独立解决发现困难？

**方法。** 在基线抽取生产分词、BM25 和 `top_k`，使用同文件 `corpus()` 的 Slack 发消息、GitHub 建 Issue、浏览器导航三个工具。仅在对照组给 GitHub 描述追加“提交缺陷报告”。不执行任何命中项。下面的“无”表示没有正分候选。

| 查询 | 原始首位 | 增补后首位 |
|---|---|---|
| `github issue` | GitHub | GitHub |
| `file a bug` | 无 | 无 |
| `提交缺陷报告` | 无 | GitHub |
| `报告故障` | 无 | GitHub |
| `github` | GitHub | GitHub |
| `create ticket` | GitHub | GitHub |
| `发送报告` | 无 | GitHub |

“发送报告”如果指向发送消息，新增描述导致一个误导候选。`file a bug` 与原始术语没有足够词面重合。这个反例支持把无匹配、近义表达、歧义和负例一起纳入评测。它无法估计真实成功率，模型可能主动改写搜索词，三项小目录也不能代表实际规模。**暂时保留默认配置，把当前 BM25 作为比较基线。** 在看到留出集与真实请求之前，不据此引入向量检索或切换全局默认值。

### 复现

在仓库根目录用 Bash 执行，确保 `target/` 是可信的本地目录。脚本先定位已安装的系统 `rustc` 或用 `rustup which rustc` 解析代理，再隔离 `HOME` 和 `TMPDIR`。固定研究基线，以空值替代排序不读取的 JSON Schema，保留原始名称和描述。仅编译临时程序，没有执行 Aleph Gateway、权限检查、Schema 提升或模型请求。

```bash
(
set -euo pipefail
compiler=$(command -v rustc)
if command -v rustup >/dev/null && [[ "$compiler" -ef "$(command -v rustup)" ]]; then
  compiler=$(rustup which rustc)
fi
mkdir -p target
work=$(mktemp -d "$PWD/target/rank.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
export HOME="$work/home" TMPDIR="$work/tmp"
mkdir -m 700 "$HOME" "$TMPDIR"
{
  echo 'type Value=(); macro_rules! json {($($t:tt)*)=>{()}}'
  git show 915b6d1386:src/tools/tool_search.rs |
    awk 'NR==18||NR==19||NR>=28&&NR<=168||NR>=202&&NR<=226||NR>=328&&NR<=346' |
    awk '/fn top_k/{print "struct ToolSearchTool {docs: Vec<ToolDoc>,index:OnceLock<Bm25>} impl ToolSearchTool {"}1'
  echo 'fn main(){for add in [false,true] {
    let mut docs=corpus();
    if add { docs[1].description.push_str(" 提交缺陷报告"); }
    let s=ToolSearchTool{docs,index:OnceLock::new()};
    for q in ["github issue","file a bug","提交缺陷报告","报告故障","github","create ticket","发送报告"] {
      println!("{add} {q} {:?}",s.top_k(q,1).first().map(|(i,_)| &s.docs[*i].name));
    }
  }}'
} | "$compiler" --edition 2021 - -o "$work/rank"
"$work/rank"
)
```

### 一期复核与实际读取

[正式排序](../superpowers/runs/2026-12-22-agent-tool-phase-01.md#离线排序)在两个目录都复现了上表 7/7 个首位结果。PR 组明确目标的首位和前三名均命中 5/6，漏掉“合并请求的流水线咋样了”。

[本地 Gateway 对照](../superpowers/runs/2026-12-22-agent-tool-phase-01.md#gateway-实际读取)中，脚本模型 16 次均读对 PR。正常组 8 个进程共收到 92 次请求，其中 44 次用于工具决策，48 次用于规划、模式选择和标题生成。各进程首包均为无工具的规划请求。按单次读取的工具决策链比较，默认折叠下搜索替代补取参数，两组各用 3 次决策请求，延迟组少传 2,045 B 工具定义。关闭折叠后，直接组用 2 次决策请求，延迟组用 3 次，多传 166,551 B 工具定义。首轮定义字节不足以预测全程成本。未测自主选词和费用，保留默认值。见[构建、复跑与重放](../../qa/mcp_provider/README.md#pr-检查只读基线)。

### 二期对照：单个 PR 委托

[隔离委托](../reference/FEATURE_LOCATOR.md#单个-pr-委托)把重复检查交给 Core。用户主动查询仍可直读，查询委托状态只查已有记录。两次观察之间的短暂失败可能漏掉，因此还要看读取次数、间隔和观察缺口。

[跨进程实验](../../qa/mcp_provider/README.md#单个-pr-委托的跨进程验收)使用同一提交 `bdcb713fb6` 的 Gateway、MCP Provider 和脚本。35 例中，模型入口在创建、等待、命中、主动查询阶段分别收到 7、0、0、5 次 HTTP 请求。创建阶段的 7 次来自 `coexist` 设置独立目标和循环，查询阶段的 5 次来自 `query` 查询脱敏状态。[独立计量](../../qa/mcp_provider/delegation_fixture.py)先记录请求再解析正文，等辅助任务完成、连接排空后才切换阶段。[重放](../../qa/mcp_provider/delegation_evidence.py)核对请求序号和阶段边界，截断或晚到的请求不能被忽略。

`hour` 用文件时钟模拟一小时，每五分钟读一次，间隔间重启。12 次读取之外另有 48 次协议请求，任务库及伴随文件增长 811,640 字节。等待期间没有模型请求，仍有服务和存储开销。该样本无法推算真实延迟、模型费用或加速比。各轮构建和复核结果见[二期运行记录](../superpowers/runs/2026-12-23-agent-tool-phase-02.md)。

### 排序耗时诊断

[`top_k`](../../src/tools/tool_search.rs#L202)首次收到含有效词项的查询时建索引，已有的 `OnceLock` 允许同一实例复用。下表只计 `top_k`，含分词、按需建索引和排序。每轮取单次查询平均耗时，表列七轮中位数（最小至最大），单位 µs。低负载复测 `target/benchmark-final/results.log` 使用 rustc 1.99.1，测量进程 CPU 1.995 s、墙钟 2.000 s。旧样本 `target/rank-cost.log` 受并行编译干扰，CPU 2.897 s、墙钟 2.942 s，单列供核对。

| 目录大小 | 复用 | 每次重建 | 旧样本复用 | 旧样本每次重建 |
|---:|---:|---:|---:|---:|
| 3 | 0.198（0.197–0.203） | 1.968（1.944–1.989） | 0.267（0.234–0.392） | 2.781（2.273–3.221） |
| 300 | 5.886（5.763–6.028） | 278.366（277.169–281.079） | 7.585（7.015–10.432） | 364.441（340.845–425.610） |
| 3000 | 59.598（58.648–60.333） | 3027.162（2980.491–3087.229） | 73.315（71.623–155.964） | 4645.831（4306.598–5809.512） |

先跑一遍完整程序，再取第二遍。每种规模预热一轮，逐轮对调先后，查询交替命中和落空。进程时间含预热与断言，单次计时排除清空索引、断言和释放结果。单线程合成目录省略 Schema、模型和服务调用，无法据此归因真实服务耗时或宣称产品提速。

<details>
<summary>在 Linux 上用 Bash、Python 3 和 rustc 复跑排序诊断</summary>

在仓库根目录独立执行，确保 `target/` 可信。先解析已安装的系统或 rustup 工具链，再用私有 `HOME` 和 `TMPDIR` 编译、运行。输出键依次为目录大小和是否重建，耗时依次为最小值、中位数、最大值。

```bash
(
set -euo pipefail
compiler=$(command -v rustc)
if command -v rustup >/dev/null && [[ "$compiler" -ef "$(command -v rustup)" ]]; then
  compiler=$(rustup which rustc)
fi
mkdir -p target
work=$(mktemp -d "$PWD/target/rank-cost.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
export HOME="$work/home" TMPDIR="$work/tmp"
mkdir -m 700 "$HOME" "$TMPDIR"
git show c12538d864:src/tools/tool_search.rs > "$work/search.rs"
python3 -I - "$work" "$compiler" <<'PY'
from pathlib import Path
import subprocess, statistics, resource, sys, time
here = Path(sys.argv[1])
src = (here / 'search.rs').read_text()
start = src.index('/// One searchable tool:')
end = src.index('/// Ranked discovery tool',start)
method = src.index('    fn top_k(')
code = '''use std::{collections::HashMap,sync::OnceLock,hint::black_box,time::Instant};
pub type Value=();
''' + src[start:end] + '''struct ToolSearchTool { docs:Vec<ToolDoc>,index:OnceLock<Bm25> }
impl ToolSearchTool {
''' + src[method:src.index('\n#[async_trait]',method)] + '''
fn main() {
  for size in [3, 300, 3000] {
    let docs = (0..size).map(|i| {
      let (name, description) = match i {
        0 => ("pr_checks".into(), "Read pull request checks for a repository"),
        1 => ("send_report".into(), "Send a report"),
        2 => ("list_branches".into(), "List branches"),
        _ => (format!("catalog_item_{i}"), "List items in a workspace catalog"),
      };
      ToolDoc { name, description: description.into(), schema: () }
    }).collect();
    let mut s = ToolSearchTool { docs, index: OnceLock::new() };
    for round in 0..=7 {
      for cold in [round % 2 == 0, round % 2 != 0] {
        let n = if cold { 60000 / size } else { 600000 / size };
        if !cold { s.top_k("pr_checks", 1); }
        let mut ns = 0;
        for j in 0..n {
          if cold { drop(s.index.take()); }
          let q = if j % 2 == 0 { "pr_checks" } else { "zznomatch9842" };
          let t = Instant::now();
          let result = black_box(s.top_k(black_box(q), 1));
          ns += t.elapsed().as_nanos();
          if j % 2 == 0 { assert!(matches!(&result[..], [(0, score)] if *score > 0.)); }
          else { assert!(result.is_empty()); }
        }
        if round > 0 { println!("{size} {cold} {n} {ns}"); }
      }
    }
  }
}
'''
exe = here / 'rank-cost'
subprocess.run([sys.argv[2], '--edition', '2021', '-C', 'opt-level=3', '-o', exe, '-'],
               input=code, text=True, check=True)
for phase in ('profile', 'measurement'):
    t = time.monotonic()
    before = resource.getrusage(resource.RUSAGE_CHILDREN)
    data = subprocess.check_output([exe], text=True)
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    wall = time.monotonic() - t
    cpu = after.ru_utime - before.ru_utime + after.ru_stime - before.ru_stime
    samples, count = {}, 0
    for row in data.splitlines():
        size, cold, n, ns = row.split()
        count += int(n)
        samples.setdefault((size, cold), []).append(int(ns) / int(n) / 1000)
    assert count == 1556940 and len(samples) == 6
    print(phase, 'wall', round(wall, 3), 'cpu', round(cpu, 3), 'checks', count)
    if phase == 'measurement':
        for key, values in samples.items():
            assert len(values) == 7
            print(key, 'us/query', *(round(f(values), 3) for f in (min, statistics.median, max)))
PY
)
```

</details>

## 6. 怎样用实验决定技术路线

每次只改变一个因素。先记录同一用户目标、授权、初始状态和独立成功判据，再冻结模型、工具目录、环境和超时策略。配对交替顺序，分开冷启动与热态，在隔离测试账户或本地夹具运行。记录失败样本、样本数与波动。没有模型或服务端证据的项目保持未验证。先核对正确性、权限与可恢复性，再在可接受的候选中比较成本。

| 决策 | 最小对照与复用入口 | 会使建议改变的观察 |
|---|---|---|
| 是否默认延迟 MCP | 固定同一份获准目录，比较直接暴露、现有 BM25、带精简领域目录的按需搜索。分开评估固定查询与模型自主选词。用中英混合、同名服务、无匹配和未见改写作留出集 | 如果任务成功率下降、漏掉关键工具或提升后费用反增，保留直接暴露或按任务配置。只有词面不足持续主导失败时再测混合检索 |
| 浏览器是否切换后端 | 复用 [browser_dual](../../qa/browser_dual/) 和 [browser_managed](../../qa/browser_managed/)，先固定后端比较分步与操作后观察，再固定语义比较可用后端。专门评估 Playwright MCP 需单独接入实验适配器 | 若收益只来自等待和观测，优先改共享动作。若同等语义下其他后端在可靠性和资源成本上优势稳定，再提切换 |
| 何时用 Code Mode | 复用 [现有基准](../../qa/code_mode_bench.py)，加一组同结果的多对象读取、一次子调用拒绝和中途取消 | 若减少返回字节却丢失错误、改变权限或放大重试，拒绝该路径。短任务无收益则保留直调 |
| 如何托管长任务与人工输入 | 扩展 [MCP Provider 夹具](../../qa/mcp_provider/README.md)，模拟受理后掉线、审批中撤权、迟到回执和进程重启。用独立效果表计数 | 发生重复写入、撤权后新执行或把未知误报成功即阻止扩大范围。没有远端查证能力时返回未知 |
| 如何接入外部事件 | 用同一状态序列分别测试带回放通知、无回放通知和差量轮询，加入重复、倒序、短暂离线和到期。对照[现有唤醒测试](../../src/looping/wakeups.rs#L580) | 若事件丢失无从查证，降低可靠性承诺。若后台开销或误唤醒过高，缩小订阅范围或降低频率 |
| 摘要应放在哪里 | 用同一项目比较全量状态、活跃委托摘要、纯按需读取。制造版本变化并切换会话，要求指出原始依据 | 若摘要让模型采用过期事实或跨越账户边界，收紧范围。若重复探路主导成本，再增加相关摘要 |

评测至少保留四类原始证据。第一类是脱敏的真实模型请求和计费用量，区分缓存命中与未命中。第二类是工具尝试、等待时间与结果大小。第三类是独立的服务端最终状态和副作用次数。第四类是委托、撤销、唤醒与终止时间线。模型自述“完成”不能充当成功判据。缺少计费字段时只报告测得的字节与延迟。

发现层分别统计正确候选进入前 k 位的比例、无合适工具时返回误导候选的比例、模型实际选对并成功调用的比例。任务层统计成功率、每个成功任务分摊的总成本（包括失败尝试）、端到端延迟、等待期间模型调用和后台请求。错误写入、越权与静默丢失逐例公开，不能用平均值抵消。

## 7. 路线图需要回答的决策

| 可行起点 | 首个能交付的结果 | 代价和盲区 |
|---|---|---|
| 发现与呈现优先 | 在同一批真实任务上量化是否应改变工具暴露方式 | 易复用现有机制，但无法证明离线委托可靠 |
| 有期限的持续委托优先 | 用一个只读 PR 观察任务贯通授权、等待、恢复与停止，保留直接查询对照 | 更快暴露跨层问题，需要可控事件源和重启夹具 |
| 外部协议扩展优先 | 先让指定 MCP 服务完成长任务或补充输入的互操作验证 | 能尽早验证生态兼容性，但单个服务的协议特性可能被误当成平台需求 |

研究建议采用第二条，以第一条的直接查询和发现测量为对照。已有明确用户目标和结束条件，可以检验整条链路，同时把永久订阅和主动发现机会的产品选择留给用户。若最紧迫的目标是解决大目录选错工具，第一条更合适。若已有必须接入且具备明确扩展能力的服务，第三条才具备优先理由。

**已选边界**为 B，允许在明确授权的领域内主动发现并建议，新增的长期目标须用户确认。C 的跨域关联与自主建目标仍未开放。能否主动通知与能否主动写入要分别决定。技术实验可以判断哪种实现更可靠，无法代替用户决定希望被打扰到什么程度。

后续规格应逐期列出用户可见变化、非目标、复用边界、状态与失败语义、权限、验证夹具、退出条件及回退办法。每期保留直接路径作为对照，只有证据支持时才扩大默认行为。本文没有批准新增通用事件总线、替换 Memory、变更浏览器默认值或启用后台订阅。
