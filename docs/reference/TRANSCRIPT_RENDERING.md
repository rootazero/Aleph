# TRANSCRIPT_RENDERING.md — 转录呈现：文件变更侧信道与共享渲染核

> **Tier 2**。落点索引在 [FEATURE_LOCATOR.md](FEATURE_LOCATOR.md) **§6.13**；判据触发器在它的**附录 E.0 / E.1 / E.3 / E.4 / E.7 / E.10**。
> spec 母本：[`docs/superpowers/specs/2026-09-06-cc-style-transcript-rendering-design.md`](../superpowers/specs/2026-09-06-cc-style-transcript-rendering-design.md) ·
> 计划：[`docs/superpowers/plans/2026-09-06-cc-render-phase-a-wire-and-shared-core.md`](../superpowers/plans/2026-09-06-cc-render-phase-a-wire-and-shared-core.md) ·
> 逐 Task 台账（裁定 / 更正 / 残余）：.superpowers/sdd/2026-09-06-cc-render-phase-a-wire-and-shared-core/progress.md——实施期的本机工作笔记，
> `.superpowers/` 被 `.gitignore` 排除，**不在仓库里**；下文提到「台账」处，可核对的只有本文复述的那部分。
> 脱敏信任模型全文在 [SECURITY.md](SECURITY.md)；工具输出 ingress / 预算级联在 [FEATURE_LOCATOR §3.14](FEATURE_LOCATOR.md)；prompt 预算与截断在 [§1.2](FEATURE_LOCATOR.md)。
>
> ⚠️ **本文不复制代码拥有的事实**（判据 §1）。每个常量、每个枚举成员、每条顺序都带着**它的所有者**（符号 + 文件）出现；
> 读到与代码不一致时**代码是权威**。行号是**对当前 HEAD 的断言**，最会腐烂——引用前重读。
>
> 🛑 **§0–§6 描述 Phase A 的交付**：**服务端线路 + 共享渲染核**。A→B→C 的顺序是用户自己裁定的，不是遗漏。
> **更新（2026-09-11）**：Phase B（TUI）已完成，`shared/ui_logic/src/transcript/` 不再是零调用者——
> 见 §5.1 的已偿注记。Phase C（Panel）仍**没有建**。
> B 侧的现状不在本文，在 `docs/superpowers/plans/2026-09-11-cc-render-phase-b-tui.md`。
> **更新（2026-09-23）**：§7 记录按迭代折叠的 Phase S（服务端单管道 + `ReasoningEmitted` + 共享核 Step/reducer），
> 它的 spec 母本是 [`2026-09-23-stepwise-transcript-folding-design.md`](../superpowers/specs/2026-09-23-stepwise-transcript-folding-design.md)（裁定的真源），
> 并且又开了一段**有日期的零消费者区间**（§7.3）。

---

## 0. 这一层在解决什么 / What this layer is for

一次 `file_edit` 在今天的转录里只留下一句 `Replaced 1 occurrence in src/a.rs`。人看不到改了什么；
要看只能自己去开文件，而那时文件已经是改后的样子。Claude Code 式转录的核心不是配色，是
**工具结果除了模型要读的那段文本之外，还带一份给人看的结构化呈现**——而这两份必须是**同一次调用的两个面**，
不是两次各自计算的结果。

Phase A 交付三样东西，各自独立可验证：

| 交付 | 是什么 | 落点 |
|---|---|---|
| **呈现侧信道 Presentation side-channel** | 文件变更工具把一份结构化 `FileChange` 挂在结果上，**模型看不到**，两条腿把它送到人面前 | `shared/protocol/src/file_change.rs` · `src/builtin_tools/file_ops/diff.rs` · `src/exec/masker.rs` |
| **两个读面 RPC** | `trace.tool_output`（一次工具调用的**未截断**输出，分页）· `context.breakdown`（这个会话**上一次真正发出去的** prompt 由什么占着） | `src/gateway/handlers/{tool_output,context_breakdown}.rs` · `src/thinker/prompt_size_registry.rs` |
| **共享渲染核 shared core** | 折叠 / 摘要 / 分组 / diff 行 / markdown 前处理 / 上下文行——**data → data**，两端各自绘制 | `shared/ui_logic/src/transcript/`（Phase A 的模块，§4 逐个列出） |

**按迭代折叠（Phase S，2026-09-23）** 在同一目录加了 `step` / `detail` / `reducer`，并把服务端的 trace 镜像改成单管道、加了 `ReasoningEmitted`——见 §7。

**熵减的一半也在 Phase A 里**：`ToolResult` 的网关孪生（`src/gateway/event_emitter/types.rs`）曾是一个手写副本，
带一个 `metadata: Option<Value>` 字段——**零写者**，`skip_serializing_if` 让它一次都没上过线。
它被**删除**而不是搬进 `aleph_protocol`（协议 crate 不收投机字段），网关侧现在是 `pub use aleph_protocol::ToolResult;`，
`StreamEvent::ToolEnd` 与线上帧因此不可能再漂。

---

## 1. 呈现侧信道 (Presentation Side-Channel)

### 1.1 类型与所有者

全部住在 `shared/protocol/src/file_change.rs`，由 `aleph_protocol` 顶层再导出：

| 类型 | 语义 | 备注 |
|---|---|---|
| `Presentation` | 工具结果能携带的 UI 侧信道。`#[serde(tag = "kind")]`，今天只有 `FileChanges { changes: Vec<FileChange> }` | **闭集**：第二种（比如表格）是一次刻意的添加，不是一个 `_` 臂 |
| `FileChange` | `{ path, kind, hunks, added, removed, unavailable }` | 一次调用改了几个文件就有几条；单次编辑是长度 1 的 `Vec` |
| `FileChangeKind` | `Created` / `Modified` / `Deleted` | 由 `(before, after)` 的 `Option` 组合派生，见 §1.2 |
| `Hunk` | `{ old_start, new_start, lines }`，两个起点都是**1-based** | |
| `HunkLine` | `{ tag, text }` | ⚠️ `text` **逐字携带文件内容**——这是脱敏必须走到它的原因，见 §2 |
| `LineTag` | `Ctx` / `Add` / `Del` | 线上是 snake_case（`ctx` / `add` / `del`），由 `wire_key_names_are_locked` 钉住 |
| `Unavailable` | **为什么没有 hunk**。见 §1.3 | |
| `CONTEXT_LINES = 4` | 每侧保留的上下文行数 | 与 pi `edit-diff.ts` 同 |
| `MAX_HUNK_LINES = 400` | 线上携带的 hunk 行总数上限，超出降级为 `TooLarge` | 也是 §2 第二遍脱敏扫描的代价上界 |
| `PRESENTATION_KEY = "_presentation"` | 工具放进自己 JSON 的键名 | 派发层 hoist 之后**移除**它 |

`ContextBreakdown` / `ToolOutputPage` 那一组在 `shared/protocol/src/context_breakdown.rs`，见 §3。

### 1.2 谁生产它

**唯一的 `similar` 调用点**（alephcore 范围内）是 `src/builtin_tools/file_ops/diff.rs`：

- `compute_file_change(path, before: Option<&str>, after: Option<&str>) -> FileChange` —— `before == None` ⇒ `Created`，
  `after == None` ⇒ `Deleted`，两者皆有 ⇒ `Modified`，**两者皆无是编程错误**并产出 `Unavailable::ToolFailed`。
- `presentation_for(changes) -> Presentation` —— 包一层。
- `MAX_DIFF_INPUT_BYTES = 2 MiB` —— 超过就不 diff。

三个工具通过 `AlephTool::mutates_file_content() -> true` 声明自己会改文件内容，并各自挂上 `_presentation`：
`file_edit`（`src/builtin_tools/file_ops/edit.rs`）· `file_write`（`src/builtin_tools/file_ops/write.rs`，为此**新读一次 pre-image**）· `apply_patch`（`src/builtin_tools/file_ops/apply_patch.rs`）。
`plan_delete` 的 pre-image 读取是 **best-effort**：读不到就发 `PreImageUnavailable`，**不会**把一次删除变成失败
（这是 fail-closed 的方向：少一个 diff，不是少一次删除）。

⚠️ `AlephToolDyn::mutates_file_content` 的默认实现是 `false`，这**只**对手写的 dyn 实现（MCP adapter / 测试替身）生效——
`T: AlephTool` 的 blanket impl（`src/tools/traits.rs`）转发真实答案。若那条转发缺失，每个 builtin 都会答 `false`，
而 §5.4 的普查会变成一个**永远不可能变红**的谓词（判据 §2）。

### 1.3 `Unavailable` 是一个闭集：渲染器**说出理由，从不猜**

枚举自己的 doc 就是这条契约的所有者。今天五个成员，**每一个都有生产者**：

| 成员 | 什么时候 | 生产者 | `added` / `removed` |
|---|---|---|---|
| `Binary` | 任一侧不是合法 UTF-8，或嗅探窗口里有 NUL | `diff::read_pre_image` | 0 |
| `TooLarge` | hunk 行数超 `MAX_HUNK_LINES` / 输入超 `MAX_DIFF_INPUT_BYTES` / diff 跑超 `DIFF_TIME_BUDGET` | `diff.rs` 三处 + `read_pre_image` | ⚠️ 见下 |
| `PreImageUnavailable` | 真正的 I/O 错误（含 `metadata` 失败但不是 NotFound——**不知道它存不存在，就不许说它是新建的**） | `diff::read_pre_image` | 0 |
| `ToolFailed` | 工具自己失败，什么都没写 | `apply_patch` / `compute_file_change` 的 `(None, None)` | 0 |
| `Redacted` | 一个密钥模式**跨了不止一行 hunk**，整份 diff 被扣下 | `exec::masker::mask_file_change` | **仍然精确** |

⚠️ **`Encoding` 已被删（2026-09-07）**。它的语义是「文本解出来了但按行切分失败（例如孤立代理项）」——
那是 UTF-16 的问题：Rust 的 `String` 天生合法 UTF-8，`str::lines()` 不会失败，所以这个工作区里
**任何生产者都产不出它**。一个闭集里不可达的成员会教渲染器去处理一个到不了的情形（判据 §2）。
真要回来，必须和它的生产者在同一笔改动里回来。
同批修的是另一半：`file_write` 与 `apply_patch(delete)` 此前各用一个 bool / 一个 `Option` 把
**三种原因**（超字节上限 / 二进制 / I/O 错误）压成一个 `PreImageUnavailable`，所以 `Binary`
的生产者数目实际上是 0——现在两条路共用 `diff::read_pre_image`，原因即线上词。

**为什么不复用一个现成成员**（`Redacted` 的存在理由，也是这个枚举扩展机制的示范）：
`Redacted` 那一刻**没有失败、没有过大、内容解码正常**——拿其中任何一个当标签都是**一个错的标签**，
而闭集契约里错的标签比缺的贵（判据 §17）。新增一个成员会让 `shared/ui_logic` 的穷尽 match 编译不过，
**那是机制在工作，不是障碍**。

**⚠️ `TooLarge` 下的 `0 / 0` 永远读作「没算」，绝不读作「没变化」**（`diff.rs` 的 `MAX_DIFF_INPUT_BYTES` doc 是这条不变量的所有者）：
`Modified` 那一侧的行数各自都不是真实统计量，所以被硬置 0；而 hunk 行数的那道上限**只会在一个真有变化的 diff 上跳闸**，
所以真实统计量下 `TooLarge + 0/0` 不可达。`transcript::diff_view::stats_label` 就是靠这条不变量在那种情况下渲染
「diff 不可用」而不是 `+0 -0`。第三个生产者（`DIFF_TIME_BUDGET`）遵守同一条：**一个零变化的 diff 花不掉 250 ms**。

**⚠️ 有界的 Myers（2026-09-07）**：`compute_file_change` 现在走
`TextDiff::configure().deadline(..)`，`DIFF_TIME_BUDGET = 250ms`。字节上限只挡「比 2 MiB 大」的输入，
2 MiB 以内两份差异极大的 ~40k 行文本仍是 O(N·D)，而它**同步跑在 tokio worker 上**、
`MAX_HUNK_LINES` 又是**算完之后**才裁——一份注定被丢弃的 diff 会被先足额付一遍。
选 250 ms 的理由：能活过 `MAX_HUNK_LINES = 400` 的 diff 本身就是个小编辑脚本，
即便在 2 MiB 输入上也只要个位数毫秒；而 `apply_patch` 是**每个文件调一次**，上限得给这个乘数留余量。
⚠️ **超时之后 `similar` 不报错**：它停止寻找 middle snake，改吐一份**合法但非最小**的脚本
（整段删 + 整段插），`TextDiff` 上**没有任何「我被截断了」的标志位**。所以代码在**构造之后立刻问时钟**：
过了 deadline 就一律降级为 `TooLarge` + `0/0`，**不报一个自己没算出来的数**。
误判窗口是「刚好在 deadline 前几微秒算完」，落在 fail-closed 一侧。

### 1.4 它怎么到达客户端，以及为什么模型看不到

```
工具返回 JSON: { …, "_presentation": {…} }
      │
      │  src/tools/scoped/dispatch.rs::apply_layer_two
      ▼  result_processing::hoist_presentation(&mut out.value)  ← #[must_use]，取走并 REMOVE 那个键
ToolOutput.metadata.presentation : Option<Presentation>          （src/session/events.rs）
      │
      ├──► session_events（SessionEvent::ToolResult.output）——落盘，重放腿的源头
      │
      └──► HarnessCallback::on_tool_call_done 的带外 `presentation` 参数
             （orchestrator/harness_bridge/callback.rs：`result.and_then(|o| o.metadata.presentation.clone())`）
                   │
                   └──► StreamEvent::ToolEnd → ToolResult.presentation → 线上 `stream.tool_end`
```

**hoist 必须发生在扁平化之前**：`out.value` 一旦 `to_string()`，`_presentation` 就变成模型要读的那一坨 JSON 里的
几千字节噪声（R9）。`hoist_presentation` 因此带 `#[must_use]`——它**修改**入参并返回**唯一一份**被取走的东西，
丢掉返回值就是静默丢掉一个工具的 UI diff 而编译器一言不发（它的孪生 `hoist_inline_images` 一直有这个属性）。

**presentation 骑在 `output` 旁边，从不回折进 `output`**（`event_drain.rs` 的注释与
`tool_end_carries_the_presentation_beside_the_plain_text_output` 一起钉住）。回折会让线上出现两份 diff
并毁掉那句给人读的纯文本 `output`。

---

## 2. 两条腿，一处派生 (Two Legs, One Derivation)

同一份 diff 会经**两条完全不同的路**到达**同一个人**：

| 腿 | 面 | 代码 | 源 |
|---|---|---|---|
| **实时** | `stream.tool_end` 帧 | `gateway::event_emitter::RedactingEmitter`（`redacting.rs`） | 内存里的回调 |
| **重放** | `trace.by_runs` 的 `tool_call_completed` | `gateway::handlers::trace_replay::{handle_by_runs, presentations_for_session}` | `session_events` 事件日志 |

两条腿**共用同一个走查**：`crate::exec::masker::mask_presentation`。这不是洁癖——
**一份打了码的拷贝加一份没打码的拷贝不叫脱敏**：同一个人从两条路看到同一次调用，其中一条泄露就等于泄露。

`mask_presentation` / `mask_file_change` 逐层**不带 `..` 地解构**，变体 match **没有通配符**：
`Presentation` / `FileChange` / `Hunk` / `HunkLine` 上任何一个新的**带文本字段**都是编译错误。
这条轴是调用方的臂级穷尽性够不到的——`presentation` 正是作为**一个已存在变体内部嵌套类型上的新字段**到达的
（`redacting.rs` 自己的注释说它的穷尽 match 保证「新变体是编译错误」，而这次来的是**新字段**）。

### 2.1 为什么跨行的密钥要扣下**整份** diff

`src/exec/secret_patterns.rs` 里**只有一个多行模式**：PEM 私钥
（`-----BEGIN[A-Z ]*PRIVATE KEY-----[\s\S]*?-----END…`），它要求 BEGIN 与 END 在**同一个字符串**里。
一个 `.pem` 写下来是每行一段 base64，**逐行扫描永远匹配不到**；
而 `file_write` 的 `output` 只有一句 `Wrote N bytes to <path>`，所以那份密钥的正文**只存在于 hunk 里**。

处置是 **DEGRADE，不是 join-mask-split**：

1. 先逐行 mask（单行模式在这里被处理掉，行数与 hunk 边界完好）；
2. 把**已经打过码的**那些行 join 起来再 mask 一次；
3. 第二遍有变化 ⇒ 说明匹上了一个多行模式 ⇒ `hunks.clear()` + `unavailable = Some(Redacted)`。

**不能把 join 后的结果切回去**：PEM 的替换文本**本身含换行**，切回去会改变行数，
于是 `old_start` / `new_start` / `added` / `removed` 全部开始撒谎。
**统计量保持精确是因为它们本来就还是真的**——「我有计数但不能给你看 diff」是渲染器说得出口的一句话，
一份被悄悄改坏的 diff 不是。

两个边界，都是刻意的：

- **join 的范围是整个 `FileChange`，不是每个 `Hunk`**——一把中段作为未改动上下文存活下来的密钥会被切进两个 hunk，
  两个被显示的半截都在泄露；按 hunk join 恰好漏掉**编辑**这个场景。跨 hunk 的误报代价是一份被扣下的 diff，那是 fail-closed 的一侧。
- **`hunks.is_empty()` 提前返回**，所以一个已有的理由不会被一个假的 `Redacted` 覆盖掉。
  这是**完整**而不是部分的：全仓产地已枚举——`src/builtin_tools/file_ops/diff.rs` 在设 `TooLarge` 的同一口气里 `hunks.clear()`，
  其余一律经 `FileChange::unavailable(..)`（构造出来就没有 hunk），所以「有理由且有 hunk」这个状态不可达。
- 第二遍扫描的成本上界是 `MAX_HUNK_LINES = 400`，与第一遍同阶，且 hunk 为空时整段跳过。

⚠️ `FileChange.path` **也被 mask**，而这不是 Phase A 的判断——它沿用孪生腿早就付过账的那条裁定
（`src/gateway/execution_engine/unattended_redacting_sink.rs` 的模块 doc）：**没有白名单，不对「哪个字段算自由文本」做判断**，
identifier 形状的字段只花一次不会命中的正则，比一条需要人对每个新字段重新分类的规则便宜。
而且「一个路径永远不像凭据」**不是我们能替运维承诺的**——`[[security.mask_patterns]]` 允许装任意正则。

### 2.2 缝：脱敏住在哪一侧，为什么两侧不一样

`trace.by_runs` 的两个来源**在相反的两侧**脱敏，而这是**自洽的**（`trace_replay.rs::presentations_for_session` 的 doc 是它的所有者）：

| 来源 | 在哪脱敏 | 为什么 |
|---|---|---|
| `task_traces` 行（handler 吐出的其余一切） | **写时**，`execution_engine::unattended_redacting_sink::mask_trace_event` | 那些行还要喂 channel 推送和 WS `agent_trace` 镜像——在**产地**打一次码覆盖所有消费者 |
| `session_events`（**只有** presentation 这一张 map） | **服务时**，在 handler 里 | 事件日志是**模型的上下文**，写时打码会毁掉模型读回来的东西（12-factor A2） |

**两个方向都明令禁止**：给 `session_events` 写时打码（毁模型上下文）· 给 `task_traces` 服务时再打一遍码
（冗余，且掩盖了是哪个产地在担保）。任一动作都是拿两个派生换掉一个正确的派生。

### 2.3 ⚠️ attended / unattended 的不对称——已知开口

写时那条脱敏**只包 unattended run**，两处读的是**同一个** `unattended` 布尔：trace sink 一侧在 `src/gateway/execution_engine/run_trace_sinks.rs` 的 `redact_if`（`src/gateway/execution_engine/run_loop/inner.rs` 只把这个 bool 传给 `RunTraceSinks::build`，它同时包住 run 自己的链与子代理的 harness 链），**event emitter** 一侧仍是 `src/gateway/execution_engine/run_loop/inner.rs` 的 `if unattended`。
所以纠正过的不变量是：

> **unattended run 在实时帧与写盘两处都脱敏；attended run 两处都不脱敏。**

推论两条，都要写下来：

1. `trace.by_runs` 在这个计划碰它之前，就已经在为 attended run 服务未脱敏的工具文本。**既存的、归属在别处的，不是 Phase A 的**。
2. §1 那个缺陷（同一帧上 `output` 打了码而 `presentation` 没有）**只在 unattended run 上存在过**，
   所以它的修复对它的作用域是完整的。

而重放腿**无条件**脱敏，因为**重放拿不到 attended/unattended 信号**——没有任何东西把它记在行上或会话上，
「按写时的规则来」在这里不可实现，fail-closed 是唯一可用也是正确的选择：泄露不可逆，打码可逆。

**被接受的后果，并在调用点连同成因一起注释**：对一个 attended run，重放出来的 presentation 是打过码的，
而**同一条**重放事件上的 `result.output` 没有，实时帧上两者都是明文。这是 §1 那个缺陷符号翻转过来的样子。
实际代价比这句话听起来小——masker 只匹凭据形状的字符串，所以 attended 用户看到的是**自己 diff 里恰好坐着一个凭据的那一处**被打码，
不是一份被打码的 diff。

**⚠️ 别用「把这处 masking 删掉」来消解这个不一致。** 正解是把 attended/unattended 标记记到 trace 行（或会话）上，
让重放能对齐写时——那是 schema + 写路径的改动，Phase A 明令禁止。
**重访触发条件**：任何人因为别的理由要往持久化的 run 状态里加 attended/unattended 信号时，顺手把这条关掉；
以及任何人在 Phase B/C 里觉得这个不对称碍事时，来这里而不是去删那行 masking。

---

## 3. 两个新 RPC

两个都是**寻址面**：调用方点名一个 session，那个 key 经 `visibility::session_visible` 做 KeyChecked，
拒绝复用 `visibility::not_found_response`，所以一个别人的 key 与一个不存在的 key **逐字节同形**。
两个都进了 `method_census.rs`（`Class::Open`）与 `method_visibility.rs::SCOPED_METHODS`（`Treatment::KeyChecked`）。

### 3.1 `trace.tool_output` —— 一次工具调用的未截断输出，分页

`src/gateway/handlers/tool_output.rs`。

线上 `tool_end` 帧和 `messages` 投影携带的都是**模型面**的那份拷贝：`apply_result_budget` 在溢出时
把值换成预算内文本、把原文卸载到 blob。所以「把整段输出给我看」诚实的答案有**三种形状**，
而这个方法**说出**是哪一种（`aleph_protocol::ToolOutputSource`），不假装它们一样：

| `source` | 含义 | `truncated` |
|---|---|---|
| `Inline` | 结果本来就在预算内，事件日志里那段就是全部 | 只由分页决定 |
| `Persisted` | 溢出过，沿 `[Full output persisted: <path> …]` marker 读到了 blob | 只由分页决定 |
| `Expired` | 溢出过，但 blob 被扫走（7 天 TTL）或**被拒**——预算内文本是仅存的东西 | **恒 true，且治不好** |

`truncated` 是**一个 bit 覆盖两件事**（协议类型自己的 doc 定义了这个析取）：后面还有页 **OR** 剩下的永久没了；
`source` 是分辨它们的那一半。

**被拒有三条路，一条都不许读成「这里有些字节」**（判据 §8）：文件不在了 · 在 store root 之外 · **是为另一次调用写的**。
第三条是 Phase A 新加的绑定，理由是**混淆代理**：marker 住在工具文本里，而工具文本是**工具打印的任何东西**——
一次读到攻击者所写文件的 `file_read`、一次 echo、一个抓来的网页，都能含一行 `[Full output persisted: `，
而 `persisted_paths` 扫描每一行（Layer-2 可能在真 marker 上方插一段错误摘要）。`trace.tool_output` 按顺序尝试候选，
每个候选都经存储目录、会话作用域和调用归属校验，其中第一个通过校验且成功读取的 blob 用于分页。
结果预算必须容纳完整 marker，trace 才能沿它回读。/ Trace tries candidate markers in order. Each candidate goes
through store containment, session scope, and call ownership checks. The first readable, authorized blob supplies the page.
Recovery through a marker requires the result budget to hold it intact.
所有 session 的 blob 共用一个 root，所以只有 containment 的话，session A 输出里一行伪造 marker 就能把服务端的读引到 session B 的 blob 上。

其余机制：`MAX_TOOL_OUTPUT_PAGE_BYTES = 2 MiB` 是**天花板**；**地板**（`limit: 0`，客户端发得出且上游不拦）住在 `page()` 里，
因为**声称自己会推进的是它**——`page` 的 `end` 向上取整到一个完整字符边界，并返回**真实的起点**而不是被请求的那个，
于是协议自己写下的 `offset + text.len() < total_bytes ⇒ truncated` 才真的成立。
**脱敏在分页之前**：一个跨页边界的凭据在逐页 masker 眼里是两个匹不上的半截，而页的两端正是逐页 masker 的盲区。

⚠️ **`SessionEvent::ToolError` 不被服务**：一次失败的工具调用发的是 `ToolError { error: String }` 而不是 `ToolResult`，
所以拿一个失败调用的 id 来问会得到 `RESOURCE_NOT_FOUND` 而不是错误正文。这是**刻意划在范围外**的——
`ToolOutputSource` 没有对应的臂，硬造一个会让 `source` 撒谎。**触发条件**：哪天某个渲染器真的想分页一次失败，
那就是要做的**协议**改动，而不是把 handler 悄悄放宽。

### 3.2 `context.breakdown` —— 上一次真正发出去的 prompt 由什么占着

`src/gateway/handlers/context_breakdown.rs`，背后是 `src/thinker/prompt_size_registry.rs`。

**为什么是登记簿而不是重新渲染一遍**：「这个会话的 prompt 里有什么」只有一个诚实的答案——
**在那些字节被产出的那一刻记下来的那个**。事后重新派生等于拿此后已经移动过的输入（一个轮后焊上去的 strategy、
一个新装的 skill、一条刚写的记忆）重跑一遍管线，然后把结果当成「发出去的那份」报出来。
那正是 `prompt_build.rs` 里那个被删掉的 per-session prompt LRU 的缺陷形状。

**一轮一次写，整条记录替换**：`PromptSizeRegistry::record_turn(session_key, Option<PromptLayout>, tools)` 是**一轮的唯一写者**（轮号、layout、tools）。
两个写者加一条合并规则，会产出一条**带着上一轮的 layers 和这一轮的 tools、却标着旧轮号**的记录——
一份描述了一个从未存在过的 prompt 的记录。替换**取消了交错本身**，所以没有规则可以搞错。
`layout` 是 `Option` 因为「这一轮压根没建系统 prompt」是关于这一轮的**事实**，不是把它写成空表加零的理由。
`MAX_TRACKED_SESSIONS = 256`，逐出用登记簿自己锁下的单调 `write_seq` 而不是毫秒时钟（同毫秒内 256 次插入会让
`min_by_key` 在随机的 HashMap 序上挑一个）。

同一条记录还带着另外两个事实（一个会话一条记录，不是三张同键的表）：`messages` 由这一轮的 `ContextBudget`
每次量 prompt 时经 `record_messages(key, stamp, split)` 写入，**盖着它所属那次 `record_turn` 的戳**（全登记簿单调、
永不复用——逐出后重建的记录轮号从 1 重来，按轮号比会让逐出前绑定的 run 写进新记录），记录已换到别的轮就丢弃——
迟到的写入没法和下一轮的 layers 并排；`record_turn` 把它清成 `None`；会话分裂（`ContextBudget::record_split`）也清掉它并解绑，
子会话的对话不会记到父会话名下。`tool_output` 是会话级的，由 `record_tool_output` 在分发点累加，`record_turn` **沿用**它
和它的起算时刻 `counting_since`。两个写者都**不创建记录**：没有量过的轮，就没有可以并排报告的 layout 和 tools，
凭空建一条空的等于说「这一轮没建 prompt」。每次写都刷新记录在逐出序里的位置，正在写的会话不会被当成最陈旧的逐出。

**一个字段刻意留空而不是填上**：

- `provider_reported` —— 这个方法**永远**发 `None`。它测的是 **prompt**，而 provider 的计数只有 provider 的响应带得来，
  拿本地算的总数冒充是一句自信的谎（同 Task 8 对 `reconcile` 的裁定）。
  ⚠️ **客户端前置条件**：`shared_ui_logic::transcript::reconcile` 在这个字段为 `None` 时返回 `total: None` / `percent: None`，
  所以**照原样渲染服务端响应会得到没有总数、没有百分比条的一排行**。客户端必须先从它已经在收的实时 `ContextGauge` 把这个字段填上，
  再调 `reconcile`。这句话同时写在**协议类型**、**`reconcile` 自己的 doc** 和 handler 的 doc 上，因为那些才是客户端作者会读的东西（判据 §7）。
**另外两个字段来自同一条记录**：

- `messages`（取代了从未被填过的 `messages_tokens`；**换键不换型**，还把 `messages_tokens` 当数字解析的旧客户端照样能解析）——
  这一轮**最后一次真正发出去的** prompt 里对话那一半的 token，按 `tool_results` / `reasoning` / `other` 拆开。
  由 `ContextBudget::before_turn` / `note_compaction_effect` 在 prompt 发出时量：preflight 裁剪与压缩**之后**、
  按目标 provider 的 reasoning 投影（`ReasoningReplay::projected`）**之后**，用的是**唯一那个**逐消息估算器
  （`estimate_message_tokens_split`；`estimate_message_tokens_aware` 就是它的 `total()`，`harness_bridge::context_estimate`
  用的也是它——两者量的是不同的**集合**：运行前的日志 vs 真正发出去的 prompt，不是两个估算器）。
  reasoning 只记**边际成本**（两边用合并文本上测出的同一个密度，边际不会被夹成 0），三项之和等于总估算。
  这一轮还没量过 prompt 时为 `None`。⚠️ 它只在 run 建了 `ContextBudget` 时才有——上下文管理默认开（缺段即开），只有 `[context_budget] enabled = false` 时 `messages` 恒缺、TUI 不出那几行（见 [FEATURE_LOCATOR §2.21](FEATURE_LOCATOR.md)）。它是**未校准的估算**：`reconcile` 把它标成估算行（TUI 前缀 `~`），
  矛盾判定只看**实测**行（layers + tools）；估算行超出 provider 计数留下的余量时按比例缩进去，行之和等于总数。
- `tool_output` —— 这个会话自 `since_unix_ms` 起的工具输出入口账：`calls` / `produced_tokens`（Layer 2 之前的输出）/
  `in_context_tokens`（`ProcessedResult::tokens_in_context`）/ `offloaded`（**只算 Layer 2**；Layer 3 按轮预算事后溢出的结果
  不在其中，它的 token 仍算在 `in_context_tokens` 里）。在 `scoped/dispatch.rs::apply_layer_two` 记账；
  被委派的角色（`identity::current_actor()` 有值）**不记**——它跑在父会话的 service 与 `TURN_CONTEXT` 下，
  但它的结果进的是子会话的上下文。标签的「从何时起」**由 `since_unix_ms` 派生**（TUI：`tool output at ingress since HH:MM`），
  什么会让它重新起算只写在 wire 类型的 doc 上一处。
- 子代理会话**没有记录**：`subagent_spawner` 走 `build_system_prompt_parts` 的 Basic 路径，从不 `record_turn`，
  所以对子会话的 `context.breakdown` 仍是 `RESOURCE_NOT_FOUND`，它的 `ContextBudget` 也无处可写。

**⚠️ layer 行是 trim 之前的组装**：`layers` 把字节归给发出它们的那一层，而这种归属**只在
`prompt_budget::fit_dynamic_suffix_with_content` 头尾裁剪 dynamic 尾巴之前存在**——裁完之后没有哪一层拥有被裁掉的字节。
于是对一个超预算的会话，行**高估**了模型收到的东西，而那恰恰是这个功能存在的那一个场景。
`dynamic_bytes_sent` 因此上了线，**它而不是那些行才是 dynamic 半边的权威尺寸**：

- 比 dynamic 行**小**：trim 咬到了；
- 比 dynamic 行**大**：`src/thinker/prompt_builder/cache.rs` 在层被测量**之后**焊进了一个后管线的 `<strategy>` 块，没有哪一层拥有那些字节。
  （今天 Cached 路径上不可达——只有 `subagent_spawner` 调 `with_strategy` 而那是 Basic 路径、不记录——
  但那是**关于现有调用方的陈述，不是关于这个函数的性质**，而那处焊接离测量点五行。判据 §5。）
- stable 前缀是 trim 从不碰的**受保护地板**，所以 `Σ(stable 行) + dynamic_bytes_sent` 就是**真正发出去**的那个 prompt 的大小。
- `None` 只意味着「这条记录根本没有 prompt 测量」（那一轮没建系统 prompt），**从不**意味着「什么都没裁」。

**记录点是调用方，不是 `build_system_prompt`**：那个函数有**两个**调用方，只有一个是真回合——
`runner_impl.rs` 的那个是回合，`estimate_context` 那个建的是一份**刻意弱化**的 prompt
（`TurnEnvelope::none()`、无摘要、无 manifest、无工作区、空 query）用来给可缓存开销定价，**而且它传的是真的 session id**。
在那里记录会让估算路径覆盖掉真实记录并推进 `turn`，把一份弱化的拷贝**当作那个 prompt** 发布出去，
而且那条路一点都不冷门——它喂着上下文仪表。所以 `build_system_prompt` **返回**尺寸、什么都不记，
由**知道自己要的是哪一种构建**的调用方去记。

**没有记录的东西**：只有主循环的 prompt。子代理的 prompt（`Basic` 组装路径，`subagent_spawner`）被测量、被 trace，
但**从不写进登记簿**，所以一个子代理的 session key 会**永久**答 `RESOURCE_NOT_FOUND`，而不是「还没测，待会再问」。
这是诚实的，但它**不是暂时的**——接上它需要在 spawner 那边加一个写者。

**R9 中性性是被测试的**：这个功能要求测量与组装是同一次遍历，于是 Phase A 把 `prompt_pipeline.rs` 的**五条**遍历
（`execute` / `execute_with_mode` / `execute_stable_with_mode` / `execute_dynamic_with_mode` / `layer_breakdown`）
塌成一条私有的带测量遍历，五个公开签名全部不变。
`the_collapsed_traversal_matches_a_direct_append` 保留一份 `#[cfg(test)]` 的**塌陷前**参考实现，
在真实 `default_layers()` 上跨 `AssemblyPath` × `PromptMode` **全叉积**断言字节相等；
路径与模式列表**由类型经穷尽 match 派生**，所以加一个变体会让测试编译不过而不是悄悄收窄扫描面（判据 §5）。

---

## 4. 共享渲染核 `shared/ui_logic/src/transcript/`

**data → data，没有渲染、没有 signal、没有终端。** 两端各自绘制这些函数**决定**的东西，
所以它们不可能对一次折叠、一份摘要、一个 hunk 或一个颜色角色产生分歧。
**必须在 `default-features = false` 下编译**（TUI 构建）——这里任何东西都不许 feature 门控、不许伸手去够 leptos / web-sys。

| 模块 | 回答什么 | 关键导出 |
|---|---|---|
| `theme_tokens` | 两端共用的**语义颜色角色**唯一名册（Panel 映到 CSS 变量名，TUI 映到 `ratatui::Color`） | `SemanticColor` · `ALL_SEMANTIC_COLORS` · `mix_rgb` |
| `fold` | 把工具结果正文折成几**物理**行——**先 wrap 再数**（一行 minified JSON 就是六十行终端；数逻辑行会全给你看） | `fold` · `wrap_physical` · `FoldPolicy` · `DEFAULT_COLLAPSED_ROWS` |
| `summarize` | 工具在行上**叫什么**（Aleph snake_case → Claude Code 词表；其余 humanize；MCP 是 `Server · Tool`），以及哪个参数值一行 | `DISPLAY_NAMES` · `display_name` · `summarize` · `CallSummary` |
| `group` | 把连续的只读工具行并成一条 `Explored N calls` | `group_entries` · `MIN_GROUP` · `MAX_GAP_TEXT`（Phase S 加的 step 内孪生见 §7.1） |
| `view_model` | 转录作为数据：条目按时间顺序，一条工具行**自成一个条目**（Claude Code 把工具与文本交错） | `TranscriptEntry` · `ToolRow` · `ToolGroup` · `RowStatus` · `READ_ONLY_DISPLAY_NAMES` |
| `diff_view` | 从线上 `FileChange` 到可绘制的行；成对 Del/Add 上做第二次 token LCS 标出改动的词，带预算 | `diff_rows` · `stats_label` · `word_spans` · `COLLAPSED_DIFF_ROWS` |
| `md_enhance` | markdown 前处理（admonition / 裸 URL / `name.ext:NN` / mermaid 围栏），**不引正则 crate** | `enhance` · `find_path_refs` · `linkify_bare_urls` · `Block` |
| `affordance` | 两端逐字共用的小呈现决定（时长、spinner、动词、locale） | `fmt_duration_ms` · `spinner_frame` · `verb` · `Locale` |
| `context` | 把 `ContextBreakdown` 变成 `/context` 视图的行，含 provider 对账与显式 `Other` 余量 | `reconcile` · `ContextRow` · `PROVIDER_TOLERANCE` |
| `turn_summary` | `Ran 3 commands, read 2 files, edited 1 file · 42s`——存成**数据**，绘制时再成文 | `summarize_turn` · `MIN_TOOLS_FOR_SUMMARY`（Phase S 加的导出见 §7.1） |

三条在别处会被「统一」掉、所以写在这里的裁定：

- **`settle_resumed` 从不伪造 `Ok`**：任何 `Running` 行恢复后落到 `Pending`。少报，绝不多报。
- **`summarize_turn` 的时长与分类计数都只累计 `is_terminal()` 的行**，全部非终态时整条返回 `None`——
  一个全零的条目渲染成「Ran 0 commands」是在断言什么都没发生，而真相是**不知道**。
  `ToolGroup::headline` **刻意**不跟它对齐（它在活着的行旁边现绘，"N calls" 复述的是读者自己数得出来的东西）；它的绘制现状见 §5.6。
- **`reconcile` 在 provider 总数**小于**各部分之和且超出 `PROVIDER_TOLERANCE` 时，`total` 与 `percent` 都报 `None`**，
  保留逐项行、不发 `Other` 行。两个测量互相矛盾时「这个上下文有多满」诚实的答案就是不知道。
  **不对称是刻意的**：各部分**低于**总数时保留 `Other` 行。
- **`READ_ONLY_DISPLAY_NAMES` 里没有 `"Files"`（`file_ops`）**：那个工具把只读与破坏性动作复用在一个名字上
  （`src/security/dangerous_tools.rs`），一次删除会被渲染成被动的探索。丢掉这一条是 fail-closed 的方向
  （一次只读的 `file_ops` 只是没被折进分组）；把 `is_read_only` 改成认动作则要把原始参数穿过 view model 送进两端。

### 4.1 NSH Chat / NSH 会话

NSH 原生 TSX 与 `/v1/panel/` 共用 [Chat](../../interfaces/panel/modules/Chat.tsx) 和一个虚拟列表。Core 从同一条授权事件流发出正文与最小化工具增量；[Rust Panel 模型](../../shared/ui_logic/src/transcript/chat_panel.rs) 保持到达顺序并按 `(run_id, tool_call_id)` 更新工具行。完成后先用 `chat.history` 确认正文，再按 run 合并独立返回的 `chat.transcript_details`；已见工具行在这两次读取之间保持稳定，不伪造精确的历史正文/工具交错顺序。

原生与 Web 共用虚拟列表。[Rust 分组投影](../../shared/ui_logic/src/transcript/chat_panel_groups.rs) 从同一 run 内连续且合格的只读调用生成可展开组。快照传入可见顺序，live 与前插补丁提供 `visibleSplices`、`groupUpsert` 和 `groupRemove`。组头展示失败、未知和运行中的数量，保留已展开成员及输出阅读器。结构化编辑单独显示。 / Native and Web share the virtual list. The Rust projection groups adjacent eligible read-only calls within a run and sends order splices and group updates. Group headers show failed, unknown and running counts, while keeping expanded members and readers visible. Structured edits remain directly accessible.

[结构化差异](../../shared/ui_logic/src/transcript/diff_view.rs) 共用来源行数上限、行号、词级标记与隐藏行计数。双栏只在同一 hunk 内对齐增删。Panel 的 Auto 从字体缩放后 800 px 起用双栏，Split 从 480 px 起用双栏，其余空间使用单栏。设置存为 `aleph.panel.prefs.v1` 的 `diffViewMode`。 / The shared typed diff bounds source rows, aligns changes within a hunk, and preserves numbers, word spans and hidden counts. Panel Auto and Split use two columns from 800 and 480 font-scaled pixels respectively. Narrower layouts fall back to unified. The appearance preference is stored as `diffViewMode`.

消息行使用 NSH 系统剪贴板复制当前正文。复制完成后显示 NSH 返回的状态。会话操作中的**清除草稿**清空文本，保留附件。**清空对话记录**需要确认并由 Core 执行。 / Message rows copy the current source text through the NSH system clipboard and show the returned status. **Clear draft** removes the draft text and retains attachments. **Clear conversation history** requires confirmation and runs in Core. [TranscriptList](../../interfaces/panel/modules/chat/TranscriptList.tsx) · [Chat](../../interfaces/panel/modules/Chat.tsx)

Fullscreen switches the Panel layout while keeping the same mounted list and call identity. While reading earlier rows, the list counts newly appended live entries. Row updates and history prepend preserve the anchor. The jump control and Ctrl+End return to the newest row. An acknowledged local send also resumes following. Load older messages prepends up to 200 projected rows by stable ID. / 全屏沿用同一列表与调用身份。向上阅读时仅统计 live 新增条目，流式更新与历史前插保留锚点。按钮、Ctrl+End 与已确认的本地发送可恢复跟随。

- **会话活动 / Conversation activity.** Panel and TUI render [PlanView](../../shared/ui_logic/src/session_plan.rs) above the composer. Authorized `chat.history` and `chat.plan.changed` provide stamped snapshots. Legacy runs can use inline tool receipts and `RunSummary.plan` when present. A missing terminal snapshot does not clear a list. Both clients use [the shared scoped child projection](../../shared/ui_logic/src/subagent_tree.rs) with `subagent.tree` and `run.subagent_tree`. A settled event received during an older snapshot can trigger a follow-up read. Panel switches to the child only after `chat.history` authorizes and returns its history. If the child session projection is missing, Panel leaves the parent visible. A new send or draft edit invalidates a pending child navigation. / 会话清单默认一行显示完成进度、活动编号与标题及 N more。展开后按编号升序。双端归并已授权历史和版本化事件，旧协议可使用内联工具回执和终态摘要。终态缺少快照不表示清空。子代理树归并作用域快照和事件，快照进行期间收到未知子节点的终态会触发补读。Panel 在 Core 的 `chat.history` 成功返回子会话历史后切换，会话投影缺失时保留父会话。新发送或编辑草稿会作废正在等待的子导航。

- **详情与边界 / Details and limits:** `chat.transcript_details` 每批最多 12 个 run，仍只在最近 500 行内检查 run 归属。明确的空工具组与未获准、读取失败或被裁剪的详情分开；旧页正文不依赖该读取。 / A verified empty group means no tools; omitted or limited details do not suppress older prose. `trace.tool_output` 按会话、run、工具调用地址懒加载，按脱敏后 UTF-8 字节偏移分页；客户端最多保留 256 KiB 预览。过期或不可证明 run 归属的输出不返回正文。旧 blob 存储以会话与调用为命名边界，V1 不额外承诺旧存储的逐次字节来源证明。`trace.by_runs` 不挂载到 V1；不重新读取工作文件来造 diff。 / Pages are masked and byte-bounded; the reader displays saved diffs, not a fresh file read. V1 does not expose raw legacy trace replay.
- **正文 / Markdown:** [NSH TextView](../../interfaces/panel/modules/chat/MessageBody.tsx) alone parses assistant Markdown, including callouts and bare links. Only explicitly pressed HTTP(S) links open; HTML and remote images do not render. Settled Mermaid uses a bounded typed flowchart scene; unsupported syntax, excessive size and cycles fall back to source. / Mermaid 仅支持有限 TD/LR 流程图，不加载第三方渲染器，也不执行围栏内容。
- **Context:** [`panel_context_view`](../../shared/ui_logic/src/transcript/context.rs) separates sent System Prompt bytes, pre-trim Skill attribution (part of System Prompt), measured bytes by Tool schema, and estimated Tool result tokens. Provider input is unknown without correlated measurements. / 面板读取最新实测请求，不把估算、裁剪前归因或未知值相加当作实时占用。

Reattach can miss unpersisted live deltas and marks that gap. An idle history snapshot alone does not prove completion. After an interrupted preview and an idle status check, Resume composing is an explicit user action: it keeps the old turn as unconfirmed and never resends it. Up to eight unconfirmed previews retain their prompt and reply until matching committed history arrives. Late frames can still update the labeled preview; a fresh Gateway status can reattach it. A completion-triggered history read may make one delayed follow-up if that exact run remains unconfirmed. Refresh history is also available explicitly. The list skips raw tool-role history. A file card says “No recorded diff” only for a uniquely matched result without change metadata; an unproved or withheld diff is marked unavailable.

重连不补发未持久化增量；历史里没有活跃 run，不等于已发送的 run 结束。预览中断且状态检查确认空闲后，用户可显式恢复输入；旧轮次仍标为未确认，不会自动重发。最多保留八个未确认轮次的提问与回复；迟到的帧仍可更新已标记的预览，Gateway 新状态可重新接回该轮次。该终态轮次仍未确认时，面板至多延后补读一次；也支持手动刷新。列表不渲染历史中的原始工具正文；仅能唯一匹配且没有变更元数据的结果才显示「无记录 diff」。真机复测入口 / QA: [S3 Chat](../../qa/nsh_s3_chat/README.md) · [2026-12-04 实测 / Measurement](../superpowers/runs/2026-12-04-conversation-presentation-verification.md).

---

## 5. Phase A **没有**做的事 / 已知开口

> 一份只描述顺利路径的参考文档，正是 Phase A 整天在花钱避免的那个东西。以下每一条都是知情的开口，不是遗漏。

### 5.1 🛑 `shared/ui_logic/src/transcript/` 没有渲染器——**一笔有日期的债，不是沉默**

> **已偿（2026-09-11，Phase B B1–B8，全阶段完成）**：`aleph-tui` 现在是这棵树的客户端——`theme_tokens` /
> `view_model` / `fold` / `affordance` / `summarize` / `md_enhance` / `turn_summary` / `context`
> 都有生产调用点。`context.breakdown` 的第一个客户端是 `/context` 覆盖层
> （`interfaces/tui/src/tui/{app/context_view.rs,widgets/context_overlay.rs}`）。
> **`trace.tool_output` 仍然零客户端**——下面这份测量对它依然成立。Panel（Phase C）未动。
> **2026-09-23 起本节的形状复现在 §7.3**（reducer/step/detail 的零消费者区间）——同一形状、新的日期，不是同一笔债。
> 保留原文是因为它是一次带谓词和 commit 的测量，不是一句会过期的断言（判据 §18）。

**测量（2026-09-07，在本分支 HEAD 上）**：`transcript::` 在 `interfaces/` 里**一次都没有出现**；
`aleph-tui` 与 `aleph-panel` 都依赖这个 crate，但用的是它的**别的**模块（`markdown_stream`、
`connection`、`state::SessionKnobs`、`state::chat_scroll`），从来不是这一个。
`src/` 那侧唯一的引用是 `src/tools/presentation_census.rs` 里的一条 `#[cfg(test)]` 依赖
（它调真的 `display_name`，见 §5.4）。整棵树 11 个模块 / 2 272 行 / **60 条 `#[test]`**，**零调用者**。
⚠️ 那个 60 是 `grep -c "#\[test\]" shared/ui_logic/src/transcript/*.rs` 数出来的，谓词是「这棵树里的测试函数」；
台账里那个 **144 是 `shared-ui-logic` 整个 crate `--lib` 的通过数**，谓词不同——两个数都对，别互相替代（附录 C.1）。

⚠️ **台账（`progress.md` 判据 §17 那条）只点名了 `diff_view.rs`；实测的范围更宽——是整个 `transcript/` 树。**
`diff_view` 之所以被单独点出来，是因为它是 `Unavailable` 闭集契约**唯一的**渲染器：
`stats_label` 里那几个 `Some(Unavailable::…)` 臂就是「说出理由，从不猜」这句话在代码里的全部落实，
而它今天没有人调用。（**别在这里维护成员个数**——上一版写着「六个」，`Encoding` 一删就静默变假了；
数目的所有者是枚举自己。）
⚠️ **同一句话在共享核里被复现过一次，Phase A 修掉了**：`diff_rows` 只遍历 `change.hunks`，
于是一个 `Redacted` / `TooLarge` 的 change 与一次真正的空编辑返回**逐字节相同**的值，
理由只活在 `stats_label` 这个**另一个函数**里——正是 `Redacted` 那条裁定要防的形状
（「一个空 hunk 列表读起来像『这次改动什么都没碰』」）被搬到了上一层。
现在 `diff_rows` 返回 `DiffView::{Rows, Unavailable}` 这个**和类型**：拿不到 rows 就必须先匹配另一条臂，
忘记问理由的渲染器**编译不过**，而不是「显示空白且什么都不说」。修法刻意不是加一条注释——
**两个函数之间的约定**正是这次失效的东西。

**这是被批准的，不是违规**：A→B→C 的顺序是用户自己裁定的（Phase A = 服务端 + 共享核，B = TUI，C = Panel），
共享核比它的渲染器早落一期就是计划在正常运行。但判据 §17 要求一份「展示用」的东西必须指得出渲染它的那一行，
指不出就是 CUT 而不是「以后再接」。**这里诚实的形态是一笔带关闭条件的、有日期的债**：

> **关闭条件**：Phase B（TUI）或 Phase C（Panel）任一落地，即为本条关闭。
> **若 B 与 C 都不发生**，`transcript/` 就是一棵带着完整测试套件、没有消费者的死代码树，届时**删除**它比重新推导便宜——
> 但前提是有人被告知它在这里。

### 5.2 ⚠️ blob 归属绑定是**名字前缀**，不是集合成员

`ToolResultStore::blob_belongs_to_call` 判的是文件名是否以 `{sanitize(tool_call_id)}_` **开头**
（那个函数自己的 doc 是这件事的所有者，含完整的可达性分析）。**前缀不必停在名字边界上**：
一个本身是别的 id 的**结构性前缀**的 `tool_call_id` 会吃下它下面的一切——用 `toolu` 去问会匹上
`toolu_01ABC…_bash.txt`，也就是 store 里每一次 Anthropic 形状的调用。

- **经仓内任何 id 生成器都不可达**：三个生成器全是定长形状加一个新鲜 uuid nonce
  （`src/providers/delta.rs` · `src/providers/ollama.rs` · `src/providers/protocols/gemini/sse.rs`），攻击者**缩短不了自己的 id**。
- **上游逐字透传 id 时可达**：`src/providers/protocols/openai_chat/proto_impl.rs` 原样带过 `tc.id`，
  Gemini 的 `sse.rs` 在载荷点名时也一样，而 Aleph 支持任意 `base_url`。
  一个敌意的「OpenAI 兼容」端点因此可以自己发 `id: "toolu"`。`tools.invoke` 不接受调用方给的 id。
- **正解是精确匹配**（`stem == format!("{}_{}", sanitize(call), sanitize(tool))`，`tool` 从同一次调用的
  `SessionEvent::ToolCallRequested.name` 读），**它是被阻塞的，不是被忘了**：
  `browser_tools::offload_full_content` **刻意**把 blob 归在**调用方**工具而不是快照工具名下，
  而 `src/builtin_tools/browser_tools/exec.rs` 有一条断言逐字钉住这一点。不先处理那个例外就上精确匹配，
  等于拿一个窄泄露换来**一整类**浏览器结果的假 `Expired`。
- **交给用户的开放决定**（2026-09-07 裁定：Phase A 只修注释不修谓词）。仍需衡量的是那个取舍，而衡量需要测量。
  ⚠️ Phase A 之前**根本没有任何绑定**，所以发出去的东西严格优于原状。

### 5.3 ⚠️ canonicalize 关不掉硬链接——一个**断言开口仍然开着**的测试

`ToolResultStore::read_call_blob` 一次 canonicalize、两道闸（containment + ownership）。
**符号链接是关掉的**：解析出来的名字是受害者的，ownership 因此拒绝。
**硬链接关不掉**：硬链接**没有目标可解析**，两个名字是同一个 inode 的对等目录项，
`canonicalize()` 原样返回你递给它的那个名字——于是 ownership 闸读到的是**攻击者挑的名字**，而字节是受害者的。
**任何基于名字的检查都修不了它。**

这个残余被 `a_hardlink_is_not_closed_by_canonicalization` 钉住——**一条断言这个开口开着的测试**，
所以哪天真把它关上了，测试会**按名字变红**并强制在同一笔改动里改掉那份 doc。这是「一个已知的洞被记在一句会腐烂的注释里」的反面。
边界也被诚实地圈了出来：造出那条链接需要 store root 内的写权限，而那已经意味着能直接读受害者的文件。所以是残余，不是升级。

⚠️ 它的孪生 `a_symlink_is_judged_by_what_it_resolves_to` 在**这台主机上未被证明**：
`New-Item -ItemType SymbolicLink` 要管理员权限（Developer Mode 关着），所以那条测试尝试建链接、
失败时打印 `SKIPPED … The branch is unproven here.` 然后返回。它在 Linux/macOS 和任何带
`SeCreateSymbolicLinkPrivilege` 的 Windows CI runner 上是一条真断言（判据 §2：一条在这里不可能失败的测试没有假装自己能）。

### 5.4 `_presentation` 普查覆盖了什么、明确没覆盖什么

`src/tools/presentation_census.rs`（`#[cfg(test)]`）。三条方向，**不对称是刻意的**，代码里有注释请后来者别去「统一」它们：

- **A（ghost 方向，严格）**：每个 `DISPLAY_NAMES` 键都必须被 `src/` 下某个 `const <IDENT> … = "<key>"` 声明匹上，
  **源码派生**而不是问一个运行时注册表实例——`BuiltinToolConfig::default()` 建的注册表**不含**
  `tool_search` / `memory_search` / `note_manage` / `subagent`（它们由别的子系统注册或需要记忆后端），
  用它做判据得到的是关于**夹具**的谓词而不是关于那张表的。两条**否定探针**（`"shell_exec"` / `"web_search"` 必须解析不出来）
  是「这条派生仍然抓得住旧派生抓到过的东西」的唯一凭据。
- **B（标签方向，宽松且**只会漏抓、不会误报**）**：`registered ∪ DISPLAY_NAMES 键` 里每一个都渲染出非空标签。
  它刻意用运行时注册表——覆盖不全，但那种窄只会让它**没抓到**，而 ghost 方向在同样的窄下会**误报**。
  配一条非空性探针（`display_name("__")` 确实渲染成空）证明这个谓词能开火。
- **C**：三个改文件内容的工具（`file_edit` / `file_write` / `apply_patch`）经**真注册表**端到端执行、
  断言 `_presentation` 键在场；`apply_patch` 的夹具经 `tokio::task_local` 的 `FsScope`（`src/tools/fs_scope.rs`）
  解析相对路径，**不是** `std::env::set_current_dir`（那会和这个二进制里其余每一条测试竞争）。

**明确记录在案的洞**（写在扫描器自己的 doc 里，不是这里发明的）：
① const 扫描证明的是「某个 const 持有这个字符串」，不是「这是一个工具名」——一个死键若恰好与某个无关的具名字符串 const 同拼，会通过；
② 并集仍然漏掉一个**既未在本配置注册、又没有显式标签**的工具（那约 95 个走 humanize 的之一）；
③ 那约 95 个 humanize 标签**没有人审过**——一个新工具的自动标签读起来难看也照样发货。
这条是刻意换来的：把 95 个名字列进一张豁免表，就是把这个模块存在的理由原样搬了个家。

### 5.5 ⚠️ `capability::census` 红了一条，**是从 main 继承的**

`src/capability/census.rs::every_installed_global_is_a_capability_slot` 在分支起点 `40a3579a8` 就是红的，
差**恰好一条**——这既由推导预测（Task 18 只新增了一个生产 `CapabilitySlot`，即
`src/thinker/prompt_size_registry.rs` 那个；`TEST_REGISTRY` 在 `#[cfg(test)]` 下被 `production_text` 剥掉）
也由**直接测量**证实（2026-09-07 在 `40a3579a8` 上真跑的失败集合里就有它）。

**这个字面量做的是相对 +1（48 → 49），刻意不去「修」成 50。** 把它调绿会让这道闸开始撒谎——
main 上某处加了一个生产 `CapabilitySlot` 而没有推这个数字，而闸现在说的是实话。
**关闭它的办法是找出那个没入账的句柄，不是编辑这个数字**（判据 §2 / §17）。
断言消息自己也这么说，因为**失败的断言不是在 commit message 里被读到的**。

### 5.6 其他仍然开着的东西

- **`trace.tool_output` 还没有客户端，也没有哪一期拥有它**：Phase B 发货时没接它，
  [spec 2026-09-23 §13](../superpowers/specs/2026-09-23-stepwise-transcript-folding-design.md) 写明 S/T/P 也不接。
  `context.breakdown` **已有一个**（2026-09-11，Phase B B7：`/context` 覆盖层），它的客户端在调 `reconcile`
  **之前**先从实时 `ContextGauge` 填上了 `provider_reported`（§3.2）——那句要求写在这里、写在 wire 类型上、
  也写在 `reconcile` 上，三处都在对一个当时不存在的客户端说话，而**没有一处说得出应该由谁来做**。
  ⚠️ 「两个新 RPC 都还没有客户端」这句话曾同时住在**四个**地方（CLAUDE.md 路由行、§5.1、本行、本文顶部横幅）；
  B7 改了前两处就以为改完了，剩下两处由 B8 的扫查找到。一个事实住在四个地方时，
  **数出来的那个数目本身就是要被证伪的东西**（判据 §1 / §6）。
- **drain 的错误臂无条件丢弃 `presentation`**（`event_drain.rs`），零生产者：三个错误调用点全都传 `result: None`，
  而 `presentation` 是从 `result` 派生的，所以 error 有值时 presentation 结构性为 `None`。
  ⚠️ 更窄也更准的说法：一个**跑了但返回 `success: false`** 的工具走的是**成功**分支（`Some(&output)`、`error: None`），
  所以 `Unavailable::ToolFailed` 在 `tool_end` 上**已经可达**。错误臂只服务 harness 级失败（工具压根没跑、被护栏拦下、或中止），
  那里根本没有 `ToolOutput`，也就没有 diff 可丢。**重访条件**：哪天某条 harness 错误路径开始携带 `ToolOutput`。
- **`ConnectionFailure::Timeout` 是零生产者、五消费者**（Panel 侧五处 match 臂）。Phase A 保留了这个变体并附上诚实的
  「今天没有路径产出它」注释，**没有**写计划里建议的那句点名产出路径的注释——那句会是假的。
  Phase C（连接 UX）必须二选一：把真实超时分类进它，或连同那五处一起 CUT。
- **兄弟仓 Aleph-plugins 里 plugins/diff-viewer 的 CUT 只记了一条笔记，没有执行**：`plugins/` 是指向兄弟仓 Aleph-plugins 的 git submodule，
  从这个 worktree 里删要么对上游毫无作用、要么弄坏 submodule 指针，而 `include_dir!` 在编译期嵌入那棵树。
  CUT 晚一轮，落在它该落的那个仓里。
- **`ToolGroup::headline` 无条件数 `rows.len()`**，而它的时长求和只算终态行（§4）。TUI 自 Phase B 起原样绘制它
  （`interfaces/tui/src/tui/widgets/tool_row.rs` 调 `headline()`）；Phase S 的 `group_tool_rows` 是 `ToolGroup` 的第二个生产者（§7.1）。
- **`src/tools/result_processing.rs` 那处不是 rustfmt-clean 的行**（`hoist_presentation` 的畸形载荷断言，`:998`）
  在本分支上被**两个不同的实施者各拒绝过一次**，理由相同且正确：为一个装饰性收益去重排别人的活行会招来冲突。
  它由 Phase A 末尾一次格式化清理关闭（提交 `0834d7dae`，与另外九个文件一起）。两位实施者都称它「pre-existing」，
  而它其实只是「不是我的」：在分支起点 `40a3579a8` 上它是干净的，所以归属本分支的更早一个任务。
  **「pre-existing」不报出它对照的那个基线时不成立**——同一句话在「相对我的任务」和「相对 main」两种读法下真假相反。
  留下的规则是：单跑 `rustfmt --edition 2021 <file>`，**不要** `cargo fmt -p alephcore`
  ——它跟着 mod 树走，会把树里既有的漂移一并卷进你的改动（[FEATURE_LOCATOR 附录 C.6](FEATURE_LOCATOR.md)）。

---

## 6. 改这一层之前 / Working notes

- **「diff 没显示出来」先问是哪一段断了**：工具挂没挂 `_presentation`（普查 C 方向）· hoist 有没有跑
  （`apply_layer_two`）· 哪条腿（实时帧 vs `trace.by_runs` 重放）· 还是**这个客户端根本没有渲染器**（§5.1：TUI 自 2026-09-11 起经 `interfaces/tui/src/tui/widgets/tool_row.rs` 调 `diff_rows`；Panel 至 2026-09-23 仍没有——在 Panel 上这是最可能的答案）。
- **要给 `Presentation` / `FileChange` / `Hunk` / `HunkLine` 加字段**：`mask_presentation` 会编译不过。
  那是设计好的机制——把新字段**加进那个走查**，不要加 `..`。
- **要给 `Unavailable` 加成员**：先答两句——「现有的哪一个都不是真的，为什么」，以及「**谁产它**」。
  第二句答不出就是下一个 `Encoding`（写下来、没有生产者、一年后被删）。
  加了之后 `shared/ui_logic` 的穷尽 match 编译不过，那是第二道机制。
- **别在 handler 里「统一」脱敏**：两侧不对称是自洽的（§2.2），两个方向都明令禁止。
  ⚠️ 但这句**不豁免一条把工具 JSON 原样返回的新面**：`tools.invoke` 就是那样一条
  （不过 `apply_layer_two`，所以 `_presentation` 还挂在对象上），它在自己的 handler 里调
  **同一个** `mask_presentation`。脱敏的面现在是**三个**，普查是 `mask_presentation` 的调用点，不是这句散文。
- **别把 `context.breakdown` 改成读时重新派生**——那正是它存在的理由的反面（§3.2）。
- **别调 `capability::census` 的那个数字**（§5.5）。
- **改了 `shared/ui_logic/src/transcript/` 就跑 `just test-shared`**：共享核的测试（reducer、G2、step 的性质测试）由它与 CI 的
  `Run shared crate tests` 步骤跑，alephcore 的命令编译不到它们——为什么见 `scripts/test-shared.sh` 的头注释。
- **数字带谓词**：本文里每一个计数都写了它数的是什么、以及测于哪个 commit。复述之前重数一遍，包括重数我的
  （附录 C.1）。

---

## 7. 按迭代折叠：Step · reducer · 单管道 · `ReasoningEmitted`（Phase S，2026-09-23）

> English summary: Phase S of the stepwise-folding design
> ([spec 2026-09-23](../superpowers/specs/2026-09-23-stepwise-transcript-folding-design.md) — the rulings live there;
> this section says where they landed). Server: the agent-trace mirror publishes on the run's own broadcast
> channel (`FlowStreamEvent::Trace`) through a weak sender, so `agent_trace` frames take their `seq` from the
> same serial drain as text and tool frames; the harness emits `ReasoningEmitted { iteration, text }` beside
> `TextEmitted{Final}`, which `task_traces` persists and `trace.by_runs` replays unchanged; a subagent's
> harness events stop at the subagent boundary. Shared core: `TranscriptEntry::Step` (one Think→Act
> iteration), `step_headline` (thinking → text → tally), `DetailLevel`, and the pure `Transcript` reducer
> whose live and replay legs meet in one `apply_trace`. **The TUI now consumes it** (2026-10-15; §7.5); Panel chat migration remains separate.
> Numbered after §6 on purpose, so section numbers stay monotonic.

### 7.1 交付了什么

| 交付 | 是什么 | 落点 |
|---|---|---|
| **一条管道** | `AgentTraceEmitSink` 不再自起 mpsc + 排水任务；`on_trace` 同步 `send` `FlowStreamEvent::Trace` 进 run 自己的 broadcast 通道，drain 原地取 `seq`（`event_drain.rs` 的 `FlowStreamEvent::Trace` 臂；排水循环是 `helpers.rs::run_dispatch_and_drain_classified`，`Lagged` 在那里只记一条 warn）。sink 只持 `broadcast::WeakSender`、每个事件 upgrade 一次——它**从不拥有**通道。通道由 `src/gateway/execution_engine/run_loop/inner.rs` 用 `orchestrator::flow_event_channel()` 创建，强 sender 按值移进 `FlowRequest.event_tx`、初始 receiver 当场 drop；`dispatch` 有 `event_tx` 则 `subscribe`，无则自建 | `src/gateway/execution_engine/agent_trace_emit_sink.rs` · `src/orchestrator/dispatch.rs` · `src/gateway/execution_engine/run_loop/inner.rs` · `src/gateway/execution_engine/{event_drain.rs,helpers.rs}` |
| **`ReasoningEmitted`** | `LoopTraceEvent` / `AgentTraceEvent` 各加一个变体（`kind = "reasoning_emitted"`）；`think.rs` 经私有的 `emit_reasoning` 在 `TextEmitted{Final}` 的两个生产点（正常 Think 轮、grace 轮）旁各发一次，只记**非空白**的 thinking；无人值守时 `mask_trace_event` 写前脱敏（守卫 G3：`reasoning_emitted_is_masked_before_persistence_on_unattended_runs` · `trace_replay.rs::a_reasoning_row_replays_masked_on_the_by_runs_leg`）；`is_step_event` 放行上线；`task_traces` 落盘、`trace.by_runs` 原样回放。这是模型 thinking 的一份新的持久化拷贝，attended run 上它在实时帧与落盘两处都**不**脱敏——§2.3 的不变量原样适用于它。消费契约（一个迭代可以有两条，追加不替换）写在协议变体自己的 doc 上 | `src/harness/{trace.rs,agent/think.rs}` · `src/gateway/trace_protocol.rs` · `src/gateway/execution_engine/unattended_redacting_sink.rs` · `shared/protocol/src/{events.rs,trace_presentation.rs}` |
| **子代理边界** | 子代理的 harness 事件不再进父 run 的 `agent_trace` 帧与 `task_traces` 行（子代理 harness 链终于 `NoopTraceSink`；它保留 scratchpad 推送，经 `ScratchpadProgressSink::sharing_queue` 与 run 共用一条队列，父子两边的进度行按一个顺序到达通道）；子代理的 `MeteringProvider` 仍握父链，`ProviderUsage` / `CacheHealthDegraded` 照旧落在父任务下（`teams.usage` 与 doctor 读它们），但后台子代理在 run 结束之后的这两种帧只落库、不上线（→ spec §5.4）。一个构造点决定两条链 | `src/gateway/execution_engine/run_trace_sinks.rs`（`RunTraceSinks::build` · `ChildTraceSinks`） |
| **Step 与 reducer** | `StepEntry` · `step_headline` / `first_sentence` / `step_tally` / `HEADLINE_MAX_COLS` · `DetailLevel` / `effective_open` · `Transcript::{apply_live, apply_replay, finish_replay}` 与 `Change`；step 内的只读分组 `group_tool_rows` → `StepTool`（`group_entries` 的孪生）与 step 的工具汇总 `summarize_rows`（`summarize_turn` 的孪生）；`trace_result_to_wire` 从 TUI **搬**进 reducer（TUI 现在 import 它，不再各持一份） | `shared/ui_logic/src/transcript/{step.rs,detail.rs,reducer/,group.rs,turn_summary.rs}` |

### 7.2 裁定住在 spec 里——这里只指路

这一层有几条会在别处被「统一」掉的裁定。**正文只在 spec 里写一次**（判据 §1），这里给名字、守卫与指针：

- **两条腿一处派生是结构性的，不是纪律性的**：`apply_live` 收到的 `StreamEvent::AgentTrace { event }` 与 `trace.by_runs` 的行是同一个 `AgentTraceEvent`，两条腿都进 `shared/ui_logic/src/transcript/reducer/mod.rs` 的 `apply_trace`。守卫 G2 `the_live_leg_and_the_replay_leg_fold_to_the_same_entries`（`shared/ui_logic/src/transcript/reducer/tests/g2.rs`，去掉时钟后比整份条目）→ spec §6 · §5.3。⚠️ 它的两条腿都是**手工构造的 fixture**：真 drain 帧对真 `trace.by_runs` 行的集成层 G2 推迟到 Phase T 的 qa/transcript_fold（计划中的 QA 装置，尚未落地；spec §5.3 的修订段）。
- **`iteration: None` 永不被追认**、**记录是权威的**（`ReasoningEmitted` 之于 thinking、`TextEmitted{Final}` 之于文字）、**没有记录覆盖的流式文字是临时的** → spec §4 · §5.2。
- **`RunSummary.loops` 是终局闸**，`NeedsResync` 之后客户端怎么做 → spec §5.1 · §9。

### 7.3 历史测量：零消费者区间（2026-09-23）

下列是 Phase S 交付时的历史状态，不能用作当前 TUI 的消费者普查；TUI 接线见 §7.5，Panel 聊天迁移仍未由本轮完成。

**测量（2026-09-23，在 `4cdbee4d2` 上）**，三条命令即谓词：

```
grep -rn -E "\bTranscript\b|transcript::Change|step_headline|first_sentence|step_tally|DetailLevel|effective_open|StepEntry" interfaces --include=*.rs
grep -rn "TranscriptEntry::Step" interfaces --include=*.rs
grep -rn "ReasoningEmitted\|reasoning_emitted" interfaces --include=*.rs
```

- **reducer / step / detail**：`interfaces/` 里零调用者。谓词是：第一条命令的每一个命中都是注释、一句 UI 文案，或 Panel 自己 tool card 的 `effective_open` 测试——**没有一个是 reducer / step / detail 的调用者**，所以零消费者区间成立（这里刻意不写命中数：它随无关的注释变，复核时重跑命令、按这条谓词逐条读）。reducer 模块里唯一有生产调用者的是 `trace_result_to_wire`——它是从 TUI **搬**来的，TUI `interfaces/tui/src/tui/app/trace.rs` 仍用它画自己的工具行，这不算 reducer 的消费者。
- **`TranscriptEntry::Step`**：TUI 里只有编译臂（`interfaces/tui/src/tui/widgets/chat_area.rs` 两处、`interfaces/tui/src/tui/app/tests.rs` 一处），没有生产者。
- **`AgentTraceEvent::ReasoningEmitted`**：TUI `app/trace.rs::append_trace_debug_entry` 里是 `=> {}`（直播 thinking 已经经 `StreamEvent::Reasoning` 画过一次；重放与非流式轮次在 Phase T 之前**不显示** thinking）；Panel 聊天转录的 `chat/events.rs::apply_trace_event` 按 `kind` 分派，落进 `_ => {}` 静默忽略；Panel 的 agent-trace 检查视图（`agent_trace_model.rs::map_node_type`）把它映成 Thinking 节点——那是调试面，不是转录。
  第三条命令**看不见**的那一层：共享 presenter（`shared/protocol/src/trace_presentation.rs` 的 `present_agent_trace_event*` 族）是这一行文字 `[Reasoning] iter N: <截断的文字>` 的唯一生产者（标签 `AgentTracePresentationLabels.reasoning_emitted`）；它的消费者就是调用它的每一处（普查：`rg present_agent_trace_event interfaces`），调用点里不出现变体名，所以按名字 grep 找不到它们。其中 TUI 算出了这份 presentation 但在上面那条 `=> {}` 臂丢弃；CLI `aleph trace show`（`trace_cmd.rs`）打印它；Panel 检查视图用它做节点正文。后两者同样是调试面，不是转录。

这是 spec §11 裁定的顺序（S → T → P）；形状见 [FEATURE_LOCATOR 附录 E.7](FEATURE_LOCATOR.md)「一个共享核比它的渲染器早落一期」。
**关闭条件**：Phase T（TUI）落地即关闭 reducer/step/detail 与 TUI 那一臂；Phase P 关闭 Panel 聊天那一臂。
**若 T 与 P 都不发生**，reducer 是一棵带测试、没有消费者的树——届时删除它比重新推导便宜，前提是有人被告知它在这里（就是这一段）。

### 7.4 这一层的不变量与没做的

- **发送端寿命不变量**：drain 要等**每一个强 sender** 都消失才收到 `Closed`，emit sink 只持弱半边。守卫：`no_sender_outlives_dispatch`（`src/orchestrator/tests/dispatch.rs`）· `a_live_sink_does_not_keep_the_channel_open`（`agent_trace_emit_sink.rs`）。机制与重访条件的所有者是 `FlowRequest.event_tx` 的 doc、emit sink 模块 doc 的「Why it holds a `WeakSender`」与 `src/gateway/execution_engine/run_loop/inner.rs` 创建通道处的注释；判据全文 → [FEATURE_LOCATOR 附录 D.4.51](FEATURE_LOCATOR.md)。
- **顺序守卫是两条**：G1a `on_trace_publishes_onto_the_flow_channel_before_returning`（`agent_trace_emit_sink.rs`）· G1b `trace_frames_keep_their_place_in_the_run_seq_order`（`src/orchestrator/harness_bridge/tests.rs`）。为什么缺一不可 → spec §5.3 的修订段；判据全文 → [FEATURE_LOCATOR 附录 D.0.196](FEATURE_LOCATOR.md)。
- **老 run**（2026-09-23 之前录的）在 `task_traces` 里没有 reasoning——冷加载时那些 step 的标题退到 text 首句 / 工具计数，不回 session 日志去猜（spec §13）。
- **`TranscriptEntry::Reasoning` 兼容形状仍在**：本轮 TUI 生产流转由 Step reducer 接管；旧历史/测试与其他界面尚可使用旧变体，不能仅因 TUI 迁移就删除共享协议形状。
- **Phase S 交给 T / P 的清单**在 spec §7 末尾，不在这里重抄。

### 7.5 TUI 消费共享 reducer（2026-10-15）

English: The TUI now owns one shared `Transcript`, renders Step entries, and stages completed-session recovery before replacing the visible transcript. Active replay/live merging still requires a server watermark; missing data remains explicit.

- **阅读布局 / Reading layout.** `/diff auto|unified|split` 存在 `<ALEPH_HOME>/tui-diff-view`。Auto 和 Split 的双栏最低分别需要正文区域 100 与 64 格，同时为行号、标记和宽字符留出空间。短终端优先给输入、问卷和转录留出空间，再分配任务与子代理区域。焦点选项的预览随宽度并排或堆叠。 / The local `/diff` command persists the layout. Auto and Split require at least 100 and 64 body cells respectively, with room for gutters and wide characters. Short terminals reserve space for input and transcript before sizing activity docks. The focused question option displays its preview beside or beneath the choices.

- **状态与渲染**：`interfaces/tui/src/tui/app/events.rs` 将属于当前会话的帧送入 `Transcript::apply_live`；`interfaces/tui/src/tui/app/trace.rs` 保留 usage、context、plan 等旁路观测。`interfaces/tui/src/tui/widgets/chat_area.rs` 渲染 Step，工具分组在 Step 内发生，末尾答复保持展开；`/detail brief|full` 与 `step_overrides` 控制显示。兼容旧命令的入口不拥有另一份转录。
- **活动接入**：`Transcript::adopt_live_run` 幂等接纳已在执行的 run；向 live 状态直接 apply_replay/finish_replay 会返回 `NeedsResync`。`interfaces/tui/src/tui/app/hydration.rs` 仅从完成历史构建替换稿。当前 `trace.by_runs` 没有与 live 帧共享的回放水位，因此不能按正文相似度去重拼接活动前缀；结束后刷新整份已加载会话。
- **恢复与公平性**：`commands::acquire_session_snapshot` 获取会话和 traces，`apply_acquired_session` 检查会话/代次并应用；`rpc_jobs.rs` 承载有界背景请求，`shared/client::stream_continuity` 从独立计数器报告队列溢出或解码丢失。继续使用 `try_send`，不能让慢 TUI 堵住 WebSocket 的 RPC 响应路由。
- **终端所有权（2026-10-16）**：独立 `aleph-tui` 在 `main.rs` 调用 `aleph_logging::init_component_file_logging`，保持轮转、脱敏和日志级别过滤；文件初始化失败只在全屏绘制前报告，之后不安装控制台 writer。`keys.rs` 让输入框与聊天焦点下的 PageUp/PageDown 翻阅转录；滚轮通过同一动作派发，覆盖层保留自己的按键路由。`shared/client::classify_frame` 仅将 Gateway census 豁免的 `stream.session_updated` / `stream.running_set_changed` 视为无关通知，其余未知或损坏的聊天帧仍报告丢失。

  English: The standalone TUI uses rotating, scrubbed file logging so asynchronous diagnostics cannot overwrite ratatui. Composer paging and wheel input scroll the transcript. Only the two exact Panel notifications exempted by the Gateway census bypass stream-loss recovery; malformed supported events and unknown stream methods remain visible transport faults.
- **范围**：本轮不迁移 Panel 聊天，不改变 attended/unattended reasoning 的脱敏政策。共享 reducer fixture 等价测试与真实 drain→数据库→回放验收是两种证据；未执行后一种时不得声称已通过。
