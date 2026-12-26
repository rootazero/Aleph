# Model Catalog — 预设 Provider 与模型参考数据

> 对应 [FEATURE_LOCATOR.md §5.4](FEATURE_LOCATOR.md)。本文是**模型参考数据层的契约文档**：四张表怎么分工、怎么 join、什么时候允许陈旧、漂移由谁守。
> 内含 **openclaw / opencode / kimi-cli / pi 对照表（Gap Analysis）**——**改这一层之前先看那张表，不必重做一遍对比**。
>
> **当前运行时状态（2026-10）**：主 LLM 组合通用子代理；没有固定 MoA 扇出或语义模型路由。provider/model/session/`BrainRef` 绑定必须显式，provider 配置的 `model_ladder` 只用于失败后的 fallback。历史 typed MoA traces 仍可解码；旧 `[moa]`、`[route]`/`[routing]` 表和 AgentDef 的 `model_hint`/`provider_hint` 会容忍并诊断，但不会驱动 live runtime。
>
> 本文只把模型参考数据、provider catalog 和 failure-only fallback 讲清楚；它不再定义 per-turn 的语义选模策略。

---

## 1. 问题陈述

Aleph 的模型参考数据是**编译期静态表**：升级二进制才更新。这是刻意的（R3 核心轻量化：不为低信号功能引入远端依赖），但它有一个必然后果——**表会漂移，而且是各自独立地漂移**。

漂移不是假设。2026-07-17 的刷新轮记录得很清楚：pricing 已经到 V4/K2.6/GLM-5.x，registry 的默认模型还停在上一代；Doubao 在 `capabilities` / `pricing` / `canonical_provider_id` / `infer_vendor` 四处**全无条目**；deepseek-v4-pro 曾超收约 4 倍。那一轮靠人工把四张表并排读了一遍。

2026-07-25 这一轮的判断是：**并排读表这个动作本身应该是代码**。

---

## 2. 四张表 + 一个 join 点

| 表 | 位置 | 回答的问题 | 缺失时的后果 |
|----|------|-----------|-------------|
| Presets | `src/providers/presets/registry.rs` | 每个 provider 默认用哪个模型、备选链、廉价 aux 档 | 开箱不可用。`fallback_models` 同时是 picker roster、`list_models` roster **与 failover 的模型游走梯**（**`presets::model_ladder` 唯一合并点**：failover 以 operator `models` 为 base、catalog `roster` 字段以 operator `models`（空则默认）为 base，把 operator 未列出的档位接在后面；operator 改过 `base_url` 则不接） |
| Capabilities | `src/providers/model_catalog/capabilities.rs` | 窗口 / max-output / vision / tools / reasoning | 回落 `CONSERVATIVE_CONTEXT_WINDOW` (128K) ⇒ **过早压缩**（§2.2 消费方 `derive_token_budget`） |
| Pricing | `src/pricing.rs` | USD/Mtok（含长上下文 tier） | `CostStatus::Unknown`；成本只用于诊断与账务投影，不选择 live provider/model |
| Lifecycle | `src/providers/model_catalog/lifecycle.rs` | 厂商还在不在服务这个 id | 模型被推荐一个已下线 id ⇒ 下一轮不透明 400 |

**目录记录由 `src/providers/model_catalog/record.rs::ModelRecord::resolve` 组装。目录和 HTTP 请求结算都使用 `src/pricing.rs::ResolvedTariff`。** / `ModelRecord::resolve` assembles the catalog record. The catalog and HTTP attempt settlement share `ResolvedTariff`.

```
ModelRecord {
    provider, model,
    capabilities: Option<ModelCapabilities>,   // None = 未记录，不是零
    cost:         Option<RateCard>,            // Base rates and their provenance
    cost_tiers:   Vec<RateTier>,               // Optional conditional rate overrides
    endpoint:     EndpointKind,                // Local | Cloud
    lifecycle:    ModelLifecycle,              // 永不为 None（Active 是默认答案）
    source:       ModelSource,                 // 调用方提供的来源标注
}
```

### 契约住在协议 crate，不在 handler 旁边（2026-08-13）

四张表的 **wire 投影**（`ModelCapabilities` / `RateCard`+`RateBasis` / `ModelLifecycle`+`ModelStatus` / `ModelSource` / `DiscoveredModel`）与整个 `providers.*` RPC 形状定义在 `shared/protocol/src/providers/`，`alephcore` `pub use` 回来。理由是**说这条 wire 的 crate 有四个，其中两个按设计不许依赖 `alephcore`**（`aleph-cli` / `aleph-tui`，它们的 `Cargo.toml` 用大写写着这句话）。各持一份手抄的代价已经付过：`al providers list` 读 `type`/`default` 而服务端只发过 `provider_type`/`is_default`（两列自写下之日起每行都是破折号）、`providers get` 读顶层而不是 `provider` 信封（**每一行**都是破折号）、`providers add`/`test` 发扁平 body 而 handler 要 `{name, config:{…}}`（**每一次调用都是 `INVALID_PARAMS`**，从来没成功过）。

表的字面量仍在 `alephcore`（`ModelLifecycle` 的 `&'static str` 改 `Cow<'static, str>` 之后表照旧是 `const`），但**类型只有一个**，所以表与 wire 结构上不可能描述不同的东西。

⚠️ **响应要用契约类型 build，不只是用它 parse**：解析只能证明响应是**超集**（serde 忽略未知键），超发在那个方向上结构性不可见。守卫 `the_catalog_response_speaks_only_the_contracts_vocabulary` 的期望键集**由契约类型序列化派生**——写一张字面量清单只是把同一个漂移挪高一层。

### 为什么必须是一个点

重构前，`capabilities_for` + `rate_card` + `endpoint_kind_for_base_url` 这个三元 join 被**手抄了三处**：`builtin_tools/list_models.rs::enrich`、`src/gateway/handlers/providers/handlers.rs` 的 preset 行、同文件的 custom provider 行。加第四个维度（本轮的 lifecycle）会接上其中两处、漏掉第三处——而漏掉的那处不会报错，只会少一个字段。

定价是目录数据；当前 provider 绑定和仅失败时回退的规则见 [FEATURE_LOCATOR §3.6](FEATURE_LOCATOR.md#36-providermodel-binding-and-failure-only-fallback-current)。

这是 opencode 用**有序插件**（`modelsDev(0) → env(10) → account(20) → provider(30) → config(40) → discovery(50)`，每层 mutate 同一份 draft）买到的性质。Aleph 只取那个不变量（"只有一个函数知道记录怎么组装"），不引入插件总线——四张静态表不需要一条消息总线。

### `roster` 是记录不是标量数组（2026-08-13）

`CatalogEntry.roster` 从 `Vec<String>` 改为 `Vec<RosterModel { id, source, lifecycle }>`。把一列记录投影成一列标量的那一刻，`source` 与 `lifecycle` 对**每一个渲染器同时消失**，而丢弃发生在生产者里，所以每张脸单独看都是对的。picker 要的正是这两样：一个刚从 `/models` 抓回来的 id 没有策展窗口与价格（空的能力列此时是**诚实**而不是坏掉），一个已退役的 id 要能被标出来并报出 successor。

仓内唯一读者与这次改动同批修改，所以**不留扁平旧字段**——为兼容而留的旧表述如果有第二个作者，它就会漂。

### `ModelSource`：来源不是从 id 推得出来的

`source` 由枚举方提供，不由 `resolve` 推断：

| 值 | 含义 |
|----|------|
| `preset_default` | preset 的 `default_model` |
| `preset_fallback` | preset 策展的 `fallback_models` 之一 / An automatic fallback rung |
| `preset_catalog` | 仅供参考的已核实第一方条目 / Verified first-party reference row only |
| `preset_aux` | preset 的廉价 `default_aux_model` |
| `configured` | operator 写在 `[providers.<id>] models` 里的 |
| `discovered` | 刚才从 provider 的 `/models` 拿到的 |

两类受众都需要它：operator 想知道这一行是自己配的还是 Aleph 建议的；LLM 应该能区分"厂商策展的备选"和"从 live 端点扒下来的裸 id"。

---

### 选模与委派

`src/providers/session_model_handle.rs` 发布可用快照。`chat.models.list` 供成员选择器使用。`list_models` 按需返回可委派模型，`all` 可浏览目录，`refresh` 发起发现。发现、可选择、可委派与暂时冷却是不同状态。档案提供来源、能力、窗口、价格依据、端点本地性、生命周期和健康摘要。用户备注以供应商和原始模型 ID 为键，不能提升能力或扩大授权。

当前选择和旧链迁移见 [FEATURE_LOCATOR §3.6](FEATURE_LOCATOR.md#36-providermodel-binding-and-failure-only-fallback-current)。`CARGO_PROFILE_TEST_DEBUG=0 cargo test --locked -p alephcore --lib -- builtin_tools::list_models model_policy_` 覆盖目录投影、授权和端点替换。

## 3. 生命周期契约 (`lifecycle.rs`)

```rust
enum ModelStatus { Active, Preview, Deprecated }
struct ModelLifecycle { status, successor: Option<&str>, note: Option<&str> }
struct LifecycleRow { provider: Option<&str>, prefix: &str, life: ModelLifecycle }
```

**解析顺序**：本 provider 的 scoped 行 ▸ 厂商级（`provider: None`）行 ▸ id 的 preview 后缀（`-preview` / `-exp` / `-experimental` / `-beta` / `-alpha` / `-rc`）▸ `ACTIVE`。

设计要点：

- **兄弟表，不是新字段**。只放非 `Active` 行，`CAPABILITY_TABLE` 的字面量零改动。同款 pattern：`pricing::TIER_TABLE` 傍 `PRICE_TABLE`。
- **preview 是词法派生，不进表**。厂商在 id 里自己写了 `-preview`；这跟剥尾部日期戳同一类（关于命名的事实），不是对模型的推断。
- **不返回 `Option`**。"没记录"和"正常在服务"对每个消费者都是同一个答案，`Option` 只会把这个塌缩推给五个调用点。

### 3.1 退役是有作用域的 (2026-08 round-2)

> **这张表长期只有 2 行，原因不是厂商不下线模型，而是它知道的退役里有一半"说不出口"。**

`llama-3.3-70b-versatile` 在 **Groq 上**退役、在 Together / Cerebras / DeepInfra 上活得好好的；`deepseek-v3` 从 DeepSeek 自家 API 消失、在所有托管开放权重的地方仍在服务。只按 model id 记，等于在"记下一条真事实顺带记下一条假的"（全局行 ⇒ `select_model` 的硬拒会拒掉能用的 id）和"什么都不记"（守卫恒空转）之间二选一。**两个都不是答案。**

于是行带一个可选 `provider` scope：

| scope | 含义 | 判据 |
|-------|------|------|
| `None` | **厂商自己的话** —— 这个模型在任何地方都不该再用 | 该 vendor 自家 catalog 标了 deprecated |
| `Some(preset_id)` | **某一家宿主对自己目录的话** | 只有转售商 catalog 标了 deprecated |

scoped 行**先查**，所以一家宿主可以早于厂商退役某个 id 而不与全局行打架。

反例同样重要：**三家转售商**（Novita / NVIDIA / opencode）把 `minimax-m2.7` 标为 deprecated，而 **MiniMax 自己的文档仍把它列为在售**——所以表里没有这一行。若按转售商的话写成全局行，`select_model` 会拒掉 `minimax` preset **自己的 aux 模型**。

匹配是**精确比较** provider id（不走别名、不做 substring），由 `lifecycle_scopes_name_a_real_preset` 守卫兜底：scope 打错字 ⇒ 那一行**永远不会触发**，而且是静默的。

### 3.2 provider 必须一路带到查询点

`lifecycle_for(provider, model)` 的四个调用点全都手里有 provider——但 `select_model::refuse_unusable_model` 曾经把它丢掉（同一个函数体两行之后的 `caveat_for_model` 又用了它）。丢掉的后果不是少一个字段，而是**这一类退役整个查不出来**：给 Groq 钉一个必定 404 的 llama id 会一路放行。

### 消费面

| 面 | 行为 |
|----|------|
| `select_model` | 弃用 id **硬拒**，消息里报 `successor` |
| `list_models` | 每行带 `status` / `successor` / `status_note`，汇总行提示有几个弃用 id |
| `providers.catalog` RPC | `lifecycle` 字段（默认模型的） |
| Panel picker | 弃用的默认打 `retired` 角标，tooltip 给 successor |
| 漂移守卫 | 任何 preset 的默认或 fallback 命中弃用 id ⇒ **编译期测试失败** |

最后一条是这张表最大的价值：`deepseek-chat` 于 2026-07-24 下线，当时的唯一发现途径是人注意到。现在它是一个失败的测试。

---

## 4. 定价契约 (`pricing.rs`)

### 4.1 Historical: `RateBasis` — 为什么聚合器以前恒 `Unknown`

`PRICE_TABLE` **按 vendor 分节**（anthropic / openai / google / deepseek / xai / mistral / moonshot / zai / qwen / minimax / doubao 共 11 节），但查表**按 provider id 门控**。于是所有"不是厂商自己在服务"的 provider——openrouter、groq、together、fireworks、deepinfra、siliconflow、novita、chutes、github-copilot、**amazon-bedrock**——`canonical_provider_id` 一律返 `None`，恒 `CostStatus::Unknown`。

叠加 2026-06-26 引入的 `unpriced_cost(Cloud) = u64::MAX`（该条本身正确：成本未知 ≠ 零），结果是 **`cost_aware` 路由把常常最便宜的那一档一律排在最后**。路由语义被静默反转了一个月。

> **第三次反转，同一个函数（2026-07-27，修在 §3.6 那一轮）**：价表这次是对的，错的是喂给 `unpriced_cost` 的 **tier**。默认（auto-derived）失败链的候选是**运行时派生**的，而派生路径没有节点可抄 tier，一律填 `EndpointTier::Unknown` ⇒ 走 `u64::MAX` 分支 ⇒ 真正免费的自托管端点排最后。教训与前两次同形：**`unpriced_cost` 的正确性完全取决于它的输入，而这个输入在两条装配路径上是分别产生的**——静态链从 `node_for` 拿，live 链现在从 `with_tier_catalog` 拿同一份 `provider_tier` 派生。给这个函数加分支之前，先确认**每一条**能到达它的路径都供得出真 tier。

现在 `lookup_rates` 两趟：

1. **Direct** — provider id 归一到某个有价的 vendor，且该节有匹配行。
2. **VendorInferred** — 否则按**模型 id 自己的 vendor**（`infer_vendor`）回退。

`RateBasis` 随 `RateCard` / `CostEstimate` / `list_models.price_basis` 一路暴露，转售溢价**可见**而不是被当成报价。`CostEstimate.basis` 是 `#[serde(default)]`，旧的 run summary 照常反序列化。

### 4.2 刻意不定价：开放权重

`groq` / `together` / `fireworks` 上的 Llama **仍然 unpriced**，并且这条限制被测试钉死。理由：Meta 不卖 Llama 推理，各宿主价差极大（Groq / Together / Cerebras / Fireworks 全不一样），编一个"Meta 价"比 `Unknown` 更糟——`Unknown` 至少是诚实的，且 `unpriced_cost` 仍按 endpoint tier 给它一个位置。

同理**刻意不定价：订阅制端点**。Kimi Code（`api.kimi.com/coding`）按套餐额度计费，其文档给的是**消耗倍率**（highspeed 3x）而不是费率——**没有一个 USD/Mtok 数字可记**。开放平台的 `kimi-k3` 按 token 计费，正常定价。

⚠️ **"不写 rate 行"不等于"不定价"**。`PRICE_TABLE` 是前缀扫描：它能说"这个 id 值 $X"，说不出"这个 id 根本没有单价"。`k3` / `k3-256k` / `k2p5` 恰好不匹配任何前缀，于是看起来没问题；而 `kimi-for-coding` / `kimi-for-coding-highspeed` / `kimi-code` 以 `kimi` 开头，**落进开放平台的 K2 时代家族兜底行，被报成 $0.60/$2.50** ——一个订阅用户根本不会被收的价。前缀表表达不了否定，所以这条事实只能显式写出来：单一源 `pricing::QUOTA_BILLED_MODELS`，在两条查找路（provider-keyed 与 vendor-inferred）**之前**短路。**按整串精确匹配**，所以永远不会遮蔽开放平台的 `kimi-k3` / `kimi-k2.6`。

⚠️ **那张表在 `canonicalize_model` 之后被读，所以条目必须写成 canonical 形式**（2026-08-13 round-3）。`k2p5` 是**线上**拼法，归一会把 Fireworks 式 `<digit>p<digit>` 还原成 `k2.5` —— 写线上拼法就是一行**从写下之日起从未命中**的规则。同一个 id 在 `reasoning_effort::is_other_moonshot` 里被字面比较且**是对的**（那个模块另一套归一：小写 + 剥日期戳，不折分隔符），把它跨过那条边界抄过来正是成因。端到端测试看不见这件事：`k2.5` 恰好也不匹配任何价格前缀，所以结论对而理由错。守卫 `quota_billed_ids_are_stated_in_lookup_form` 钉在表自身上。

该端点的模型报告 `CostStatus::Unknown`。未知价格单列，不按免费结算。当前回退按故障和授权范围执行，价格不参与候选排序。历史 `cost_aware` 的排序见 §4.1。该 preset 整体不定价，`advertised_models_of_priced_vendors_have_rates` 通过 `vendor_is_priced` 跳过它。保留逐 ID 豁免会掩盖误加的费率。`ENDPOINT_LOCAL_ALIASES` 只处理能力信息。

### 4.3 长上下文 tier

`TIER_TABLE` 在**输入 token 轴**上覆盖基础价。当前覆盖：`gemini-3.1-pro`、`gemini-2.5-pro`、`claude-sonnet-5`、`claude-sonnet-4`（均 >200K 阈值）。

**刻意不做**：`claude-opus-4-6/7/8` 与 `claude-fable-5` 同样是 1M 窗口，但其 >200K 倍率没有可核实的公开值。把 Sonnet 的 2x/1.5x 外推上去是**编数据**；它们保持平价，并在表内注明这是一个已知的低估。

`kimi-k3` 也是 1M 窗口但**同样不设 tier，理由相反**：厂商明确说明 >200K 不加价，费率在整个 1,048,576 窗口内是平的。两种"没有 tier"要分清——一种是查不到，一种是查到了且确实没有。

---

## 5. id 归一 (`alias.rs::canonicalize_model_id`)

顺序：剥已知 vendor tag（循环，处理嵌套）→ **剩余 host 路径折成末段** → 剥 `:tag` → 剥尾部 8 位日期戳 → **`<数字>p<数字>` 还原为 `<数字>.<数字>`**。

第二步是 2026-07-25 那一轮新增的。`VENDOR_TAGS` 只认识它被写下来时存在的 tag，而宿主一直在发明新形状：`deepseek-ai/…`、`accounts/fireworks/models/…`、`@cf/meta/…`。每一种没列进去的形状都**同时**落空能力表（⇒ 保守 128K ⇒ 过早压缩）和价格表（⇒ Unknown ⇒ `u64::MAX`）。折末段是把固定表泛化，而不是继续追着它补。

最后一步是 2026-08 round-2 新增的：**Fireworks 把版本分隔符写成 `p`**（id 同时是 URL path 段），`kimi-k2p6` 就是 Kimi K2.6、`glm-5p2-fast` 就是 GLM-5.2 Fast。这和折 host 路径是同一类事实（某一家宿主怎么拼这个 id），后果也同一类：`glm-5p2-fast` 曾越过 `glm-5.2` 掉进 GLM-4 家族兜底（**约三分之一的真实价格**），`kimi-k2p6` 越过 `kimi-k2.6` 掉进 Moonshot 旧价。只在**两个数字之间**触发，所以 `-pro` / `gpt-oss` / `-preview` 一律不动。

> **安全边界**：该函数的产物**只做查表 key**，永远不回到线上。出站请求始终携带 operator 的原始 model id，所以折叠 host 路径不可能把请求发错地方。

### 5.1 点号 vs 短横的代际拼写：折叠在**比较**时，不在 canonicalise 里

同一个模型，Anthropic 写 `claude-opus-4-8`，GitHub Copilot 写 `claude-opus-4.8`。**canonicalise 两个方向都不能统一它们**：全局 `.`→`-` 会让 `gpt-5.6` / `glm-5.2` / `kimi-k2.6` 这些**表里就是点号**的前缀集体失配；全局 `-`→`.` 会毁掉数字间的横杠**不是**版本分隔符的 id（`llama-3-70b` 是 Llama 3 的 70B，不是 Llama 3.70）。

解法是把折叠放到**比较**那一刻——`alias.rs::prefix_matches`，比较时 `.` ≡ `-`，零分配，四张表全部保留厂商自己发布的拼写（这正是它们能对着厂商文档肉眼核对的前提）。

> **round-2 记的解法是错的，勿沿用**：那里写的是"把三张表改成最长前缀命中"。最长前缀命中**解决不了这个问题**——`claude-opus-4.8` 在任何排序规则下都不 `starts_with("claude-opus-4-8")`，那一行从来没进过候选集，改"哪个候选赢"没有意义。同时它也**不需要**推翻 prefix-shadow 守卫：守卫改用同一个谓词即可（见 §7）。

无条件等同这两个字符（而非只在数字之间）是安全的：`.`/`-` 在同一位置互换从未指代过不同的模型，而且表被禁止依赖这个区分——只差分隔符的两行是折叠相等的，prefix-shadow 守卫（用同一个谓词）会拒绝它们。

**它咬人的程度比 round-2 估计的重**（下列为实测值，非推演）：

| id | 折叠前 | 应为 |
|---|---|---|
| `claude-opus-4.8` 上下文 | 200K / 32K | 1M / 128K |
| `claude-opus-4.8` 计价 | $15 / $75 | $5 / $25（**3 倍**） |
| `llama-3-3-70b-instruct` 上下文 | 8K | 128K（**16 倍低报**） |
| `gemini-2-5-pro` 长上下文档 | 不命中 | 命中 |
| Copilot `gpt-5-4-mini` 退役 | 看不见 | 已退役 |

round-2 判断"今天不咬人"的依据是"Aleph 自己广告的 id 里没有点号代际拼法"——那句话本身没错，但**广告面不是唯一入口**：按需 `/models` 发现（§6）会把宿主自己的拼写交到用户手里，而 `llama-3-3-*` 这一族是托管方的常规拼法，压根不需要 Copilot 参与。

### 5.2 ⚠️ 同一个模型两套 id：归一解决不了，得靠线上翻译

Kimi 是目前唯一一个把**同一个模型**放在两套 id 命名空间下的厂商：开放平台（`api.moonshot.ai`）叫 `kimi-k3`，Kimi Code 订阅端点（`api.kimi.com/coding`）叫 **`k3`**，后者还多一个开放平台没有的 `k3-256k`。`canonicalize_model_id` **对此无能为力**——两个 id 不是同一个字符串的装饰变体，没有可剥的 tag。

后果分两侧，都要处理：
- **表侧**：四张表按前缀查，所以 `k3` / `k3-256k` / `kimi-k3` 各要一行。`k3-256k` 必须排在 `k3` 之前（前者以后者为前缀）；`kimi-k3` 必须排在宽泛的 `kimi` 行之前，否则这个 1M 模型会被当成 200K，上下文过早压缩。
- **线上侧**：唯一的翻译点是 `anthropic::provider_policy::normalize_kimi_coding_model_id`——它是请求出门前的最后一道关。该函数历史上写作"一切都变成 `kimi-for-coding`"（当时端点确实只有一个 id），**这个形状在 K3 之后是致命的**：折叠掉 `k3` 不会报错，只会让预设、picker、能力表都说 K3，而每一次请求跑的是 K2.7 Code。守卫测试因此断言的是"四个原生 id 逐字节穿过"，不是"函数被调用了"。

**推论**：往任何"单一 id 端点"加第二个 id 之前，先看它的归一/翻译函数是不是写成了折叠式。

### 5.3 端点授权与型号档位

端点策略确认协议字段是否可用，[ThinkingProfile](../../src/providers/model_catalog/thinking.rs) 按实际目标的协议、端点和归一后的完整型号选择档位与请求字段。仅端点支持 effort 不足以让新型号继承旧型号的菜单。故障转移时按新目标重算，客户端沿用 Core 给出的去重选项。

例如 Moonshot 开放平台的 K3 / K3.1 支持 Low、High、Max，Off 调到 Low。Chat 发 `reasoning_effort`，Anthropic 发 `output_config.effort`，Responses 不套用这两种模板。未知兼容端点默认不发；有效 `ThinkingLevelMap` 可授权对应型号和协议的合法值及配套字段。详见[逐型号菜单和协议字段](THINKING_LEVELS.md#国内型号的有效菜单)。

### 5.4 国内厂商预设与计价

[预设表](../../src/providers/presets/registry.rs)的回退列表首项就是默认型号。下表完整列出顺序。更新预设不迁移已有配置，上一代型号是否退役依厂商公告判定。

| 预设 | 默认及后续回退顺序 | 辅助型号 |
|---|---|---|
| `deepseek` | `deepseek-flash` → `deepseek-v4-pro` | `deepseek-flash` |
| `moonshot`、`moonshot-openai`、`moonshot-cn` | `kimi-k3.1-pro` → `kimi-k3.1-pro-highspeed` → `kimi-k3` → `kimi-k2.7-code` → `kimi-k2.6` → `kimi-latest` → `moonshot-v1-128k` → `moonshot-v1-32k` → `moonshot-v1-8k` | `kimi-k2.6` |
| `minimax`、`minimax-openai` | `MiniMax-M4` → `MiniMax-M4-Highspeed` → `MiniMax-M3.1-Flash` → `MiniMax-M3` → `MiniMax-M2.7` → `MiniMax-M2.7-highspeed` | `MiniMax-M3.1-Flash` |
| `zhipu` | `GLM-5.4` → `GLM-5.3-Flash` → `GLM-5.2` → `GLM-4.7` | `GLM-5.3-Flash` |
| `zai` | `glm-5.4` → `glm-5.3-flash` → `glm-5.2` → `glm-4.7` | `glm-5.3-flash` |

Kimi Code 订阅预设 `kimi-for-coding` 保留默认 `k3` 和首个回退 `k3-256k`，沿用独立命名和套餐配额。开放平台的 K3.1 映射不授予订阅端点相同能力。

下列型号在目录中都支持视觉、工具和推理。表中输出为最大 token 数，厂商请求默认值可能更低。GLM-5.3 普通版有能力记录，预设回退使用 Flash 版。

| 型号 | 上下文 | 最大输出 |
|---|---:|---:|
| Kimi K3.1 Pro、K3.1 Pro Highspeed | 1,048,576 | 1,048,576 |
| MiniMax M4、M4 Highspeed | 1,000,000 | 256,000 |
| MiniMax M3.1 Flash | 1,000,000 | 512,000 |
| GLM-5.4、5.3、5.3 Flash | 1,000,000 | 128,000 |

这八个型号缺少已核实的在线单价。[计价入口](../../src/pricing.rs)对直连及带厂商前缀的路由查询均保持未定价（`rate_card` 和 `ModelRecord.cost` 均为 `None`）。`Unknown` 表示费用未知，不能按免费、上一代价格或普通版价格估算。K3、M3、GLM-5.2 的已有价格继续有效。[漂移测试](../../src/providers/model_catalog/drift_tests.rs)固定预设顺序、能力与未定价例外，新增变体须单独核实。

---

## 6. 实时发现与成员选模 / Live discovery and member selection

| 入口 / Surface | 权限 / Access | 行为 / Behavior |
|---|---|---|
| `list_models { refresh: true }` | 工具调用者 / Tool caller | 优先读取 300 秒内同作用域的清单；过期才请求。 / Reuses fresh same-scope inventory before fetching. |
| `providers.modelsRefresh` | Admin | 强制刷新；可指定供应商单独诊断。禁用供应商的诊断结果不会发布为可选。 / Forces refresh, optionally naming one provider for diagnostics without making a disabled provider selectable. |
| `providers.catalog` | Admin | 展示配置、进程内发现结果和策展参考，不请求供应商。 / Reads config, process-local inventory and reference rows without requesting the vendor. |
| `chat.models.list` | Member | 只读已发布可选快照，返回精确供应商、模型 ID 和显示名。 / Reads the published selectable snapshot and returns only exact provider/model IDs and labels. |

`src/providers/model_catalog/discovery.rs` 共用同一个发现入口，使用当前配置推导 listing URL、协议与凭据；禁止 HTTP 重定向。作用域包含有效端点、协议、凭据、供应商资格与配置代次。对同作用域的并发刷新单飞；写入与发布前重检代次。成功的空数组清除发现项；非空且没有合法 ID 是响应格式错误。网络失败可返回同作用域旧清单并标为 stale，缓存命中和 stale 均不重新发布。没有磁盘权威、后台定时器、models.dev 运行时依赖或 picker 网络探测。

Discovery derives the listing URL, protocol and credential from current configuration, disables redirects, coalesces in-flight requests within scope, and checks the revision before accepting a result. A valid empty list clears discovered rows; a nonempty malformed list does not. Failure can read the prior same-scope inventory as stale. Neither stale results nor cache hits republish. Discovery inventory is process-local, with no restart recovery or background polling.

`src/providers/session_model_handle.rs` 发布 `providers/pinnable-set`。成员投影不读取凭据库或磁盘；只有已认证、可用的供应商才出现在选择器中。发现项还必须与启动时认证的实际 serving transport 匹配。端点、协议、凭据变化或禁用、删除会立即撤销受影响供应商的选择资格（包括配置项），排队的显式选择会在派发前重新验证。只更改模型名单会立即更新配置项，不会清空同一范围的发现结果；更改端点则需要重启并重新挂载。OAuth 自动换发对同一账户串行执行，拒绝与已挂载端点或协议不一致的配置，且只有访问凭据与刷新授权都仍未变化才提交。次级 ChatGPT 的命名路由与显式回退槽共用凭据挂载，但不改变回退顺序。后台续期和状态查询仍可换发；派发重试不从错误文本推断失败凭据。网关令牌轮换与凭据写入串行，只重加密相同凭据，不撤销绑定。目录发现不提供账号权限证明，也不改默认或自动回退梯。

The member projection reads only the immutable publication. Fresh discovery can add rows only for a verified serving transport. Changes to the route, credential, or enabled state also withdraw configured choices; dispatch rechecks queued explicit selections. Roster-only changes update configured choices immediately and preserve discovery in the same scope. Restart to mount and certify a changed endpoint. OAuth renewal serializes requests for the account, rejects changes to the mounted endpoint or protocol, and commits only if both the access credential and the refresh grant still match. The secondary ChatGPT named route and explicit fallback slot share its credential mount without changing fallback order. Background renewal and status polling still refresh; dispatch retries do not infer a credential identity from error text. Gateway token rotation serializes with credential writes and re-encrypts the same credentials without withdrawing choices. Availability, inventory, operator metadata and automatic fallback are separate.

### 6.1 精确绑定、元数据与策展 / Exact bindings, metadata and curation

- Web composer 只覆盖当前轮；会话 pin 是独立操作。TUI `/pick-model [query]` 读取成员投影，`/providers` 仍为管理入口。RPC `Raw` 是字面 ID（含 `/`）；仅 `/model` 解释 `provider/model` 简写。显式选择入队前验证，最终绑定时在同一个变更闸门下复查资格并取得精确传输。失效会话 pin 整对忽略、不改保存值；由实际绑定发出 `ModelResolved` 并注明被忽略的原模型。 / The Web composer override is per-turn; the session pin is separate. TUI member and admin commands stay distinct. RPC `Raw` is literal; slash shorthand belongs only to `/model`. Final binding checks eligibility and acquires the exact transport under one mutation fence. The runner reports the initial binding in `ModelResolved`, names any ignored saved pin, and leaves the saved preference untouched.
- Harness 绑定模型后才为当前轮准备附件表示；准备期间取消，不写入本轮用户消息。初始 `ModelResolved` 使用一次主路由快照；若成功请求走了不同路由，则在终态前更正，并保留被忽略的 pin。 / The harness prepares attachments after binding the model. Cancellation during preparation leaves the user message unwritten. The initial `ModelResolved` uses one primary route snapshot; a successful dial on another route corrects it before the terminal event and preserves the ignored pin.
- `ModelRecord::resolve` 合并精确 `model_defs` 与静态事实。窗口优先级：正的供应商覆盖 → 正的精确模型定义 → 静态模型事实 → 原有未知处理；显式 token budget 优先。服务模型只可收紧启动链预算。 / A positive provider window wins over a positive exact model definition and then static facts. Explicit token budgets take precedence; serving refinement can only tighten the startup chain budget.
- `preset_catalog` 只供管理目录与模型工具查阅，不自动变成成员可选、当前默认或 fallback。只在对应第一方端点和协议展示，见 [verified source record](../superpowers/runs/2026-11-25-direct-model-catalog-evidence.md)。 / Curated rows are first-party reference data only, not a readiness assertion or fallback policy.

---

## 7. 漂移守卫 (`drift_tests.rs`)

本轮真正的交付物。它把"人工并排读四张表"写成了测试。

| 守卫 | 抓什么 |
|------|--------|
| `every_preset_declares_a_default_model` | 空默认值且未声明 `requires_explicit_model()` |
| `byo_model_presets_do_not_also_ship_a_default` | 自相矛盾的 BYO 声明 |
| `no_preset_defaults_to_a_retired_model` | **`deepseek-chat` 那一类** |
| `no_preset_lists_a_retired_fallback` | 备选链里的死 id（白烧一次重试） |
| `fallback_chain_leads_with_the_default_model` | 改了默认忘了改链（新旗舰被降为第二选择） |
| `advertised_models_have_capability_rows` | 缺能力行 ⇒ 128K 保守窗口 ⇒ 过早压缩 |
| `advertised_models_of_priced_vendors_have_rates` | 已定价 vendor 的新模型没补价格行 |
| `aux_model_is_not_pricier_than_the_default` | 廉价档比主模型贵（**抓出了 grok-3-mini 的 5 倍超收**） |
| `no_preset_points_its_aux_model_at_a_retired_id` | **aux 槽此前无人守** —— 摘要/分类跑在死 id 上，在没人看的后台路径失败 |
| `lifecycle_scopes_name_a_real_preset` | scope 打错字 ⇒ 那一行永远不触发，且静默 |
| `declared_aliases_resolve_to_their_profile` | 别名展开断裂 |
| `exemptions_still_name_something_real` | 豁免比它豁免的东西活得久 |

另有**五个 prefix-shadow 守卫**（分散在 `pricing.rs`（rate + tier）/ `capabilities.rs` / `alias.rs` / `lifecycle.rs` 各自的测试模块里，因为表是私有的）：查表是"首个前缀命中者胜"，一条广义行插在特化行之前会让后者**永远不可达**——它照常编译、读起来也对，只是从不执行。

**五个守卫必须全部用 `prefix_matches` 比较，即查表自己用的那个谓词**（§5.1）。用裸 `starts_with` 的守卫对折叠后才出现的遮蔽是瞎的（一条 `gpt-5-6` 行藏在更早的 `gpt-5.6` 行后面），会在查表已经跳过某行时报告"表是干净的"。`MODEL_VENDOR_PREFIXES` 与 `LIFECYCLE_TABLE` 这两张表**此前根本没有守卫**，2026-08-03 补上；lifecycle 那个**按 scope 分桶**——`groq` 行遮蔽不了 `github-copilot` 行，跨 scope 比较会错杀正确的表。

### 表里的**数字**过期了怎么办（2026-08-13 round-4）

漂移守卫抓的是**内部一致性**（默认指向退役 id、缺能力行、aux 贵过主模型…），它**结构性地看不见**「这一行的数字与厂商现在收的钱不一致」——那需要一个外部来源。本轮建立的做法：

1. **取一份可核实的快照**，不靠记忆。models.dev 的 `api.json`（184 provider / 6293 模型，含 `limit` / `cost` / `reasoning` / `attachment` / 发布日期 / `status`）是 openclaw 目录自己的上游，一次 curl 就是全量。**它只当离线源**——§9 第一条禁的是把它做成运行时依赖，不是禁止拿它当刷新素材。比对脚本留在 scratchpad：进仓就是第二个真源，且它需要网络才跑得动。
2. **比对必须复现查表语义**。逐行比对会报出上千条「分歧」，因为宽行按设计覆盖了大量本仓从不广告的变体。正确的形状是**拿上游的每一个模型走一遍 Aleph 的查表**（canonicalise → 首个前缀命中者胜；价格先按 vendor 分桶），再把结果收敛到**被广告的 id**（default / fallback / aux）——那才是承重的集合。2026-08-13 那次：1385+722 → 266 → **37**。
3. **每一条候选先读它自己的注释**。`claude-sonnet-5` 那一行写着为什么它是 $3/$15 而不是上游的 $2/$10（launch promo 的 durable 价）；那条理由指向一个外部事实，而那个事实**已被厂商作废**（定价页现在写 $2/$10「is now the standard price」、原定涨价「will not occur」）。**上游不自动正确，注释也不自动正确——判据是注释里的理由指向的那个事实**。
4. **分辨"修数字"与"加数据"**。修一个已存在的行是低风险的；新增档位表行、抬高会被别处当预留用的字段、改默认 id，都是别的动作，各有各的判据。

### 怎么加豁免

两张显式清单，都带理由，且被 `exemptions_still_name_something_real` 钉住：

- `UNCATALOGUED_FAMILIES` — 按 preset id。"这家的窗口我们没有可核实的数据"。删一条是进步；加一条要写清为什么核实不了。这张表本身就是"哪些 provider 在 picker 里不会显示上下文窗口，以及为什么"的答案。
- `ENDPOINT_LOCAL_ALIASES` — 按模型 id。只存在于某一个厂商端点、没有公开能力/价格数据的别名。**当前一条：`k2p5`**（`kimi-for-coding` 链仍在广告它，厂商没公布窗口）。目标状态是空——删一条是进步；而 `exemptions_still_name_something_real` 保证它一旦不再被任何 preset 广告就必须被删掉，所以这张表不会变成一份坟场。

> **回退链默认要求可定价性一致。** `advertised_models_of_priced_vendors_have_rates` 按实际计价结果判断。只要同一供应商有型号能定价，其他推荐型号原则上也应能定价。对经逐型号核实仍缺少可靠单价的型号，守卫按完整型号列出例外，并断言 `rate_card` 为 `None`（见 §5.4）。新增变体须单独核实。

---

## 8. 对照表 (Historical Comparisons)

> **改这一层之前先看这两张表**。逐维度标注「映射 / 对齐 / 超越 / 有意不移植」。

### 8.1 openclaw（2026-08 round-2）

openclaw 把整份目录放在每个 provider 插件的 `openclaw.plugin.json` 里：`modelCatalog.providers.<id>.models[]`，每条带 `contextWindow` / `maxTokens` / `reasoning` / `input[]` / `cost{}`，**以及 `status: "deprecated"` + `replacedBy`**；另有 provider 级 `suppressions[]`（Google 全靠它记退役）。40 个 provider roster。

| 维度 | openclaw | Aleph | 裁决 |
|------|----------|-------|------|
| 退役数据的**位置** | 与模型条目同处一行，加模型时不可能不看到它 | 兄弟表 `LIFECYCLE_TABLE` | **映射数据，不映射结构**。同处一行是 JSON 目录才有的便利；Rust 侧把它塞进 `CAPABILITY_TABLE` 会让 60+ 条 `Active` 字面量全部长出一个恒为 `None` 的字段 |
| 退役的**作用域** | 天然按 provider（条目住在 provider 目录里） | `LifecycleRow.provider: Option<&str>` | **映射**（见 §3.1）。这是本轮真正的架构补齐——此前结构上说不出"Groq 退役了、Together 没有" |
| 厂商话 vs 转售商话 | 不区分（每个 provider 各说各的，天然隔离） | `None` = 厂商，`Some(id)` = 宿主 | **超越**：Aleph 是单张表，必须显式区分，否则会把转售商的话当厂商的话（`minimax-m2.7` 就是那个反例） |
| 目录规模 | 40 provider roster，`status` 覆盖 48 条 | 53 preset，`LIFECYCLE_TABLE` 24 行 | **对齐**（Aleph 只记非 Active 行） |
| `p` 分隔符（Fireworks） | 每个 provider 自带 id 表，不需要归一 | canonicalise 还原（§5） | **映射到归一层**——Aleph 是共享前缀表，必须归一 |
| 同一模型的多种拼写 | 每个 provider 目录各写各的 | 单一前缀表 + 比较时折叠分隔符 | **已闭合**（§5.1，2026-08-03） |
| 价格粒度 | `cost{input,output,cacheRead,cacheWrite}` | 同上 + reasoning 独立费率 + 长上下文 tier | **超越** |
| 订阅端点的 `cost: 0` | 照登 `0` | 记 `None`（未记录） | 未知价格单列，避免误报免费 |
| 远端目录 overlay | `remote-overlay.ts` / `remote-refresh.ts`（可拉线上目录覆盖本地） | 无 | **有意不移植**（R3，见 §9） |

### 8.2 opencode / kimi-cli（2026-07-25 round-1）

| 维度 | opencode | kimi-cli | Aleph | 裁决 |
|------|----------|----------|-------|------|
| 目录数据源 | models.dev 远端 JSON（5min TTL 磁盘缓存 + 60min 后台刷新 + 跨进程 flock + 编译期快照兜底 + env 覆盖源） | 每平台 `{base_url}/models` 实时拉，`/model` 触发写回 config `managed:` 命名空间 | 编译期四张静态表 + **按需** `/models` 发现 | **有意不移植** models.dev（R3）；**映射** kimi-cli 的按需拉取 |
| 目录合成 | 有序插件层，逐层 mutate draft | `managed:` 命名空间隔离托管/自定义 | `ModelRecord::resolve` 单一 join 点 | **映射不变量**，不映射机制 |
| 模型生命周期 | `status: alpha/beta/deprecated/active`，`available()` 排除 deprecated | 刷新时删下线 id，默认回退列表首个 | `ModelStatus{Active,Preview,Deprecated}` + successor + note | **映射**；Aleph 额外把它接到 `select_model` 硬拒与漂移守卫上 |
| 价格结构 | `cost[].tier{type:context,size}` + `context_over_200k` + cache read/write | 不做 | `PRICE_TABLE` + `TIER_TABLE`，另有 reasoning 独立费率 | **超越**（结构更细） |
| 价格覆盖 | models.dev 全量 | n/a | 11 个 vendor 分节 + `RateBasis::VendorInferred` 回退 | **对齐**（覆盖面靠回退而非全量表） |
| 转售/聚合器定价 | 由 models.dev 的 provider-scoped 条目天然覆盖 | 不做 | vendor-inferred 回退 + `basis` 标注 | **超越**（区分了"厂商报价"与"按 vendor 推断"，opencode 不区分） |
| 模型 id 归一 | provider-scoped 存储（id 只在 provider 内唯一） | 原样 | 剥 tag → 折 host 路径末段 → 剥 `:tag` → 剥日期戳 | **对齐**（用归一化取代 provider-scope 的存储分层） |
| 能力矩阵 | tools + modalities in/out 数组 | context_length / reasoning / image_in / video_in | window / max-out / vision / tools / reasoning | **对齐**；模态数组是**尚未闭合**项 |
| 发布日期 | `time.released` | 无 | 无 | **尚未闭合**（低信号：目前没有消费者需要按发布日期排序） |
| 选模校验 | branded ID + `NotFound` | `default_model` 必须存在于 models 表（config 层校验） | 弃用硬拒 + 未知/不可用/未鉴权/不支持 拒绝并保留旧 pin | **对齐** |
| 模型可见面 | `catalog.model.available()` | `/model` 列出全部刷新后的模型 | `list_models` 给 default + fallback 链 + aux + configured + discovered | **对齐** |
| 漂移防护 | 单一远端源，结构上无从漂移 | 每次刷新覆盖托管命名空间 | `drift_tests.rs` 十条交叉守卫 + 两条 prefix-shadow 守卫 | **超越**（静态表 + 编译期守卫，是"不引远端依赖"的对价） |
| 并发 | 单次 models.dev 拉取 | 顺序 for 循环逐平台 | `JoinSet` 并发扇出 | **超越** |

### 8.3 pi（`@earendil-works/pi-ai`，2026-08 round-3）

pi 的目录是**生成期 hydrate**：模型生成脚本（审计时 2762 行）从 models.dev / OpenRouter / Vercel AI Gateway 三源拉数据，叠加散在脚本里的裸常量修正，烧进每 provider 一个 JSON shard 随包发布；运行时另有 per-provider `fetchModels` overlay。与 Aleph 的编译期四表是**同一代际的两种打包方式**，可比的维度如下。

| 维度 | pi | Aleph | 裁决 |
|------|-----|-------|------|
| 目录打包 | 生成期三源在线 hydrate + JSON shard（非 strict 模式源失败**静默降级为空目录**） | 编译期静态四表 | **维持 Aleph**（R3；静默空目录比静态陈旧更糟） |
| 人工修正的结构 | 裸常量 + 内联 if 散在生成器里，靠注释日期自觉 | 四表声明式 + 13 条编译期守卫 | **Aleph 超越** |
| 模型生命周期 | ❌ 无；旧模型下次生成时静默消失，用户配置悬空无提示 | `lifecycle.rs` + scoped 行 + `select_model` 硬拒 + 守卫 | **Aleph 超越** |
| 并发 refresh 去重 | per-provider `inflightRefresh ??=` 共享 promise | `REFRESH_LOCKS` per-provider 锁 + 赢家清单直接服务 | **映射**（round-3 补） |
| 刷新失败回退 | 恢复持久化快照 + 静态基线 | 磁盘旧快照（stale 标注），两个触发面都接 | **映射**（round-3 补） |
| 条件请求 | `ModelsStoreEntry` 预留 etag/lastModified 字段**无人写入**，纯 schema | 无 | **有意不移植**（pi 自己也没实现；厂商 `/models` 基本不发 ETag） |
| 订阅端点定价 | 隐含定价（用等价 API 费率回填） | `QUOTA_BILLED_MODELS` 显式 Unknown | Aleph 按实际调用估算费用，缺失的价格单列（§4.2） |
| reasoning 档位 | `thinkingLevelMap` 三态（原生值/null/缺省）+ 就近夹取 | `supported_efforts` + `clamp_effort`，空集 fail-closed（§5.3） | **对齐** |
| 长上下文跳档 | `tiers[].inputTokensAbove` 整请求跳档 | `TIER_TABLE` 输入轴 | **对齐** |
| 故障回退 | 网关处理请求体中的路由偏好 | `Auto` 或 `Default`、授权范围、冷却与断路器 | 见 [FEATURE_LOCATOR §3.6](FEATURE_LOCATOR.md#36-providermodel-binding-and-failure-only-fallback-current) |
| 溢出检测 | 20+ provider 的错误文案正则库（`utils/overflow.ts`） | 无 | **评估为不移植**：属错误分类层（§2.x 语境），非目录层；且正则启发式与 R8 的适用范围有张力 |
| 模型可见性过滤 | `filterModels(credential)` + `getAvailable()` | `list_models` 默认按当前委派范围过滤 | 可发现、可选择与可委派分开判断 |

pi 侧独有但**本轮明确不收**的：`compat` 能力矩阵（30+ 字段的"同 API 不同方言"行为差异）——那是协议实现层的关注点，Aleph 的对应物是 `src/providers/protocols/openai_common/provider_policy.rs` 的 `PayloadPolicy`，不进目录层。

#### 8.3b pi 的选择面（2026-08-13 round-5 delta）

round-3 比的是**目录数据**；这一轮比的是**人怎么挑**，因为用户报的正是那一半。锚点：`packages/coding-agent/src/modes/interactive/components/{model-selector,scoped-models-selector}.ts`、`model-search.ts`、`packages/tui/src/fuzzy.ts`、`interactive-mode.ts::completeProviderAuthentication`。

| 维度 | pi | Aleph（本轮后） | 裁决 |
|------|-----|----------------|------|
| link 后取模型 | `completeProviderAuthentication` 成功即按 provider 网络刷新（15s abort） | 保存成功且 `discoverable && has_credential && enabled` ⇒ fire-and-forget 窄化刷新 | **映射**（此前 Aleph 三个写入终点都不引用 `model_catalog`） |
| picker 打开时刷新 | 先画缓存快照，再后台刷新，三种状态各自成句 | catalog 直接带上缓存里的 discovered id；刷新是**显式按钮**，不在打开时自动发网 | **有意不同**：打开一个设置页不该是一次对外拨号 |
| 选择器搜索 | `fuzzyFilter` 子序列打分（连跑/间隙/词边界/位置） | 顺序保留子串 + 分层排序 | **有意不移植**（见 §9 round-5；策展顺序有意义） |
| 两份搜索文本 | picker 与 autocomplete 各一份，把裸 id 排到最后以抵消位置惩罚 | 不需要 | **不适用**（那是 fuzzy 的补丁） |
| 多选 | `ScopedModelsSelectorComponent`，`EnabledIds = string[] \| null`（null = 全开）、**有序**、可重排、enable-all/clear-all 作用于当前过滤集，保存写全局 `settings.enabledModels`（glob pattern） | `[providers.<id>] models`（**已经是**有序 `Vec<String>`，同时是 failover 梯与"不指定时用哪个"），Panel 给它一个有序多选 UI | **形状映射，载体不同**：Aleph 不建平行的 pattern 层（§9 round-5） |
| 未认证 provider 的模型 | 不进 `/model`（`getAvailable()` = 目录 ∩ 已配置凭据） | `providers.catalog{view}` 三档；发现出的 id 只在有凭据时才有缓存条目 | **对齐** |
| provider 搜索 | `OAuthSelectorComponent` 对 `getProviders()` fuzzy 过滤（`/login <ref>` 精确优先） | Panel 设置页搜索框 + TUI `/providers`，共用同一个 `rank_entries` | **映射**（此前 Aleph 两个面都没有过滤） |
| 失败降级措辞 | 一律"保留上次的列表并说出来"，且区分 404/501（无端点）与请求失败 | `stale: true` + `DiscoveryFailureKind` 六态 + `discoverable` 位 | **Aleph 超越**（pi 的区分只在内部，UI 仍是一句话） |
| 生成期 vs 运行期 | 同 round-3 结论 | — | 不重复 |

#### 8.3c pi 的数据面（2026-08-15 数据刷新轮 delta）

round-3/8.3b 比的是**机制**；本轮比的是**数字本身**。pi 的目录是生成期 hydrate（`generate-models.ts` 从 models.dev / OpenRouter / Vercel 拉取，烧进 JSON shard 随包发布 + CI 定时重生成），本轮拿它当「models.dev 的加工视图」、并另取 models.dev 原始 `api.json`（185 provider / 6293 模型）逐条复核后刷新四表。**pi 的两个生成器抉择值得记录**：① `OPENAI_SHORT_CONTEXT_CAPPED_MODEL_IDS` 把 gpt-5.4/5.5/5.6 系的 `contextWindow` 压到 272K——那是**让请求默认停在便宜档的计费选择，不是窗口事实**（models.dev 原始值 1.05M）；Aleph 的窗口字段喂压缩预算，故采 1.05M、把 272K 档位留在 `TIER_TABLE`。② 弃用模型在生成期被静默滤掉（无 lifecycle 概念），所以「pi 没列」不能用作退役证据——本轮零条 lifecycle 变更。具体采纳与存疑项见 §9 的 round-5 补记与 FEATURE_LOCATOR §5.4 本轮条目。

### 8.4 Historical / Superseded: RouteLLM / vLLM semantic-router / Bifrost（2026-08 round-4）

> This comparison is retained for architectural history. Its semantic, cost-aware,
> and tier-aware routing guidance is superseded; current provider selection uses
> explicit bindings and failure-only configured fallback.


三个参考项目讲的主要是**运行时路由**（§3.6 C 层），目录层可比维度比前三个项目少；逐项裁决如下。注意 `/Volumes/TBU4/Github/semantic-router` 的实际检出是 **vLLM Semantic Router**（Go + Rust candle bindings），不是 aurelio-labs 的 Python 库。

| 维度 | 参考项目 | Aleph | 裁决 |
|------|---------|-------|------|
| 模型目录 | RouteLLM **为零**（`MODEL_IDS` 是 MF embedding 行索引，加模型=重训）；vLLM SR `ModelParams`（pricing+capabilities+ctx，无生命周期）；Bifrost datasheet 远端 24h 同步+DB，~100 字段 LiteLLM schema | 编译期策展四表 + 单一 join 点 + 生命周期 | **Aleph 领先**；Bifrost 的远端同步与字段膨胀不移植（同 models.dev 判据，R3） |
| 路由决策分层 | RouteLLM score→threshold→binary；vLLM SR Signals→Decision→Selection 三层 + SLO-then-score；Bifrost 插件 PreRequestHook 决策、core 执行 | capability_gate 剪枝 → route_policy 排序 → failover walk，已是同构三层 | **已对齐** |
| 选型审计 | vLLM SR `SelectionResult` 必带 method+confidence+reasoning | `route_status` 快照 + `route_witness` + failover 事件 | **已对齐** |
| 成本语义 | RouteLLM 无成本表（threshold 只对应"%强模型调用"）；vLLM SR 互斥桶计价；Bifrost `CalculateCost` | pricing.rs + `RateBasis` + 实际尝试计量 | **Aleph 领先**（真实美元 vs 调用占比代理） |
| 故障韧性 | RouteLLM **无 failover**（异常透传）；vLLM SR 静态 weight 无健康信号；Bifrost 重试+key轮换+fallback，**无断路器/EWMA** | 断路器 + 双层 cooldown + EWMA + 游走梯 | **Aleph 领先** |
| key 池 | Bifrost 401/402/403=死 key 请求内不复活免 backoff，429=本轮排除保留 backoff | 单 key per provider | **有意不移植**（个人 runtime，key 池=多租户税） |
| 流式带内错误 | Bifrost `CheckFirstStreamChunkForError`：HTTP 200 流内错误载荷→重试/fallback | `ProviderDelta::Error` 基建早有（Anthropic/Responses 已接），**OpenAI 兼容 SSE 未接** | **缺口，round-4 连线**（`src/providers/protocols/openai_chat/sse.rs`） |
| live 目录并发 | Bifrost `live.UpsertIfCurrent` generation counter；keyconfig 变更=不可变 snapshot 整体换 | 单飞 + stale 回退；**缓存未绑端点指纹** | **缺口，round-4 补** base_url 指纹；generation counter 评估为不需要（单飞串行化同进程写，多进程本被 doctor 禁止） |
| picker/消费面一致性 | — | roster 合并曾在**前端**重实现，且缺 base_url-moved 守卫（中继端点推荐必 400 的 id） | **缺口，round-4 收编**：`presets::model_ladder` 成为 picker/failover 共用 leaf |

RouteLLM 可提炼的三条资产——score→threshold 决策契约、"阈值=目标升级比例"的分位数校准、阈值扫描 cost-quality 曲线评估——属于**未来若做难度信号路由**时的参考，本轮不落地（Aleph 的 N 元游走梯已是其强弱二元对的超集）。

**round-5 补记（2026-08-06，C 层运行时路由视角复核同三个项目，详见 FEATURE_LOCATOR §3.6 round-5）**：上表裁完「差距在参考项目侧」之后，本轮回身修自己——**8 个内部缺陷 + 3 个增强**，三个增强各对应表里的一行：

| 增强 | 对位的参考项目事实 | Aleph 落地 |
|------|------------------|-----------|
| 滑动窗口限流计数 | LiteLLM/Bifrost 用固定分钟桶，边界清零是它们已知的坑——Aleph 在 round-2 立 `rate_limits` 时把**同一个坑**也继承了（`over_limit` 边界 99%→0% 抖动） | `load_stats.rs::RateWindow` 双桶加权：当前窗口 + 上一窗口 × 剩余时间比例，占用率逐秒线性衰减不跳零 |
| 限流文本词表 | Bifrost `IsRateLimitErrorMessage` 的 22 个模式——限流不一定以干净 429 到达 | `llm_retry.rs::RATE_LIMIT_TEXT_PATTERNS` 补 12 个真空缺模式（`throttled`/`tpm exceeded`/`concurrent requests limit` 等），**拒 6 个**（`requests per`/`limit exceeded`/`usage limit`/`rate increased` 等误伤面，理由写在常量 doc）；`classify` 与 `classify_exhausted` 的词表从此同源（顺带根治了两臂漂移的 F1） |
| 后台健康探测 | 参考项目普遍带后台探测循环（LiteLLM `background_health_checks`、Bifrost 健康检查）——**Aleph 缺这一块**：熔断只能等真实流量 half-open 或手动 `providers.test` | `src/gateway/health_prober.rs`：`[route] health_probe_interval_secs`（**默认关**，探测花真实请求；Panel 路由页与 `route_config` 工具两张脸都能拨），只探 circuit-open **且 operator 未停用**的 provider，绿色探测只清断路器、不碰限流 cooldown |

本轮新裁决（追加进 §9 的同款判据）：**hedging（并行对冲请求）不移植**——并行对冲是拿双倍请求钱买尾延迟，多租户网关的流量形态才值这个价；Aleph 的 failover walk 是顺序链，断路器 + 双层 cooldown + EWMA 已覆盖慢/死端点，个人 runtime 无此需求。**key 池维持 round-4 裁决**（多租户税）。**metrics 导出（Prometheus/OTel exporter）不移植**——可观测性的答案已经有 `route_status` 快照（含 `next_order` 与 `config_problems`）+ doctor，独立导出器是新依赖加新常驻面（R3），真出现外接监控需求时单独立项。**run 粒度 witness 键（E3①）不做**——`RequestPayload.metadata` 只有 `session_id` 没有 run_id，跨 harness↔gateway 穿一个 id 的代价对 best-effort 诊断不成比例；溢出全清抹在飞 run 的那一半已修（LRU 淘汰 + 写入刷新年龄，`route_witness::BoundedWitnesses`）。

### 8.5 grok-bot-0.18-reconstructed（2026-09-02 round-6）

一个 Cursor/Codex 后端的 TypeScript 助手，`README` 里把「Inference Router」列为一等子系统——但它的 router 是**一个 `settings.json` 枚举**（shared inference-router 模块，默认 `cursor`，每会话在三处各读一遍磁盘），韧性全部住在 turn runner 里（`host/runner/*`）。它的重试边界**自述为 dormant**（`host-runner-composition.ts:1593-1605`：那条装配从未在生产里通电），所以下表把它的设计一律读作**意图**，不读作证据；能对标的只有「运行时路由与降级」这一族维度，目录层没有可比面。落地记录见 FEATURE_LOCATOR §3.6 round-6。

| 维度 | grok-bot（参考） | Aleph | 裁决 |
|------|-----------------|-------|------|
| provider 选择 | 一个枚举，默认 `cursor`，每会话三处各读一遍磁盘 | `RouteHandle`（ArcSwap）+ `effective_fallback_names` 单一派生，热重载 | **Aleph 领先**——那个三处重读正是 round-1/2 拆掉的形状 |
| 候选链 / failover | **无**（单后端，无链、无跨 provider 推进） | 有序游走 + 四道闸 + 每 provider 模型梯 + 嵌套 pinned 链 | **Aleph 领先**（参考项目无对应物） |
| 断路器 | **无** | `FailoverHealth` 三振 / `Permanent` 即开 + HalfOpen 加倍 + `MAX_COOLDOWN` 600s | **Aleph 领先**；但**已吐字**的两条出口此前零记账 → round-6 T3 补上（共用 `decision::strike_for` 一处派生） |
| 冷却 / 节流 | 只有 MCP 重连常量（与推理无关） | 双层 `ModelCooldown` + `ProviderCooldown`，只延长、成功即清 | **Aleph 领先**；`ProviderCooldown` 窗口与等待上限此前分头派生 → **round-6 T8 已修**：等待只在 `remaining <= MAX_OVERLOAD_RETRY_DELAY`（120s）时**整段花掉**，超出就一秒不睡直接拨（`min()` 夹取买来的是一次等不完窗口的睡眠 + 花光的 120s 轮次看门狗）；「最后一根候选永远拨」不变 |
| 重试 / 退避 | equal jitter `[exp/2, exp]`，interactive 3 次 / automation 4 次（`transient-stream-error.ts:50-99`） | `backoff_delay` + `apply_jitter(0.25)`，`OVERLOAD_RETRY_BUDGET 1`，上限 30s / 120s | **已对齐**；抖动形状属化妆，interactive-vs-automation 分档**拒绝**（新旋钮，零需求） |
| 服务端节流提示 | 只认秒数（Connect trailer），加 0–50% 抖动，硬上限 30s | `retry_after_header_secs` 认秒数**与** HTTP-date，honour 到 `MAX_COOLDOWN` | **Aleph 领先**（超集）；给等待加抖动**不移植**（单用户无羊群） |
| 错误分类 | errno / 子串表 + 递归 `cause`/`AggregateError` 遍历 + `terminal` 否决 | `classify` / `classify_exhausted` / `is_permanent_failure` + `has_status_code` 邻位守卫 + `ACCOUNT_SCOPE_PATTERNS` 否决 | **Aleph 领先**（HTTP 栈上）；Node errno 词表**不移植**（死模式） |
| token 上限分类 | ~18 条 `includesAll` + typed 标志优先；另有 `OutputTokensLimitExceededError` | `CONTEXT_OVERFLOW_PATTERNS` + 413 → `CompactAndRetry` | **已对齐**；剩余模式与输出上限判决**不做**（窄表闸着 `CompactAndRetry`；后者零消费者） |
| HTTP 200 里的带内错误 | codex 路 `throw` 裸 JSON；proto 客户端把 `responseInfo.errorMessage` 当**值**返回、流照样 "ok" 结束（`chat-inference-proto/client.ts:257-271`） | 适配器映射成 `ProviderDelta::Error`；`HttpProvider` 只在**无内容**时升级为 `Err`，有半截内容时返回 `Ok` | **同款 bug，且 Aleph 这半更贵**（多一层健康表 / 冷却 / witness 被擦干净）→ **round-6 T3 修**（`provider_error` 字段 + walk 成功臂先读它；三判决收在 `TerminalFrames::classify`——无内容 `Fatal` / 故障收尾 `Charged` / 故障后还来 `Done` 的 `Advisory` 不记账） |
| 吐字后掉线 | 同后端断点续传，generation 门控的持久化（`stream-attempt.ts:18-86`） | `EmissionGuard` 两根位：**任何内容** → 链路终局；**用户可见文本**（`ProviderDelta::is_user_visible`）→ 才盖章 | **Aleph 层次更对**；断点续传**不移植**（R10）；用户已看到半截时终局 `Err` **带着**「已吐字」事实（`failover::PARTIAL_OUTPUT_EMITTED` 写进渲染出的 message，`classify_harness_error` 第一道就读它 → `FlowError::Internal`），网关不再重投；只吐了 tool-call delta（截断的 tool call）屏幕仍是空的 → **不盖章**，保留网关重投 → **round-6 T4 修** |
| 原地重试 vs 已花光的窗口 | 首字停顿 deadline 按重试次数 `×2^retries` 加宽，明确说每次重试是一个**新窗口** | typed `Timeout`（TTFB 60s / SSE 间隔 60s / 原生 ollama 的整体 300s）此前经报文串 `"timed out"` 落进网络词表 ⇒ `RetrySame(300ms)`，两个窗口就吃光默认 120s 的轮次看门狗 | **原则采纳、策略反转** → **round-6 T5 修**：把停顿**显式记账**这条对，但对单用户正确的做法是换 provider 而不是加宽窗口——`decide` 按 **typed 变体**（永不按词面）短路成 `NextProvider(Transient)`，只在还有后续候选时；末位候选保留 `max_retries` 原地预算 |
| 负载均衡 | **无** | 六种策略，全部只吃硬信号（`route_policy.rs`） | **Aleph 领先**；加权随机维持 round-4 裁决（不做） |
| 状态 / 诊断面 | 推理侧**无**；`errors/registry.ts` 只有有界遥测标签 | `route_status`（链 / `next_order` / 每 provider 健康与负载 / 冷却中的模型 / `config_problems`） | **Aleph 领先**；但这一面此前**与 walk 不同源** → **round-6 T7/T9 修**：`preview_order` 返回 `RoutePreview{steps, route}`（表头与顺序同一代），两个跳过标记从 `CandidatePlan` 派生，链上类型收窄成 `RouteGate`（不可达渲染臂变编译错误）；链成员只有 `chain_composition` 一处具现（此前从 boot fallback 向量 `find`，一次 `providers.setDefault` 就让两张脸对同一个 provider 说两个 tier）；`rate_limited` 更名 `has_rate_ceiling` 并与 `assess`/`config_problems` 共用 `effective_ceiling` |
| 分层纪律 | 韧性住在 turn runner（checkpoint / resume / transcript） | C 层（链 / 健康 / 节流）与 harness（压缩 / 轮次预算）由 R10 分开 | **Aleph 领先**；唯一漏点是 walk 的睡眠不看调用方的轮次预算——T5/T8 拆掉了两个具体饿死点，原则版（把剩余预算带进 walk）见 FEATURE_LOCATOR §3.6 round-6 未落地 ⑦ |
| 可安全重试的谓词 | `!outputProduced ‖ resumable` | `EmissionGuard::has_emitted` | **已对齐**（概念早已采纳） |
| 时钟偏斜守卫 | 不可信的跨时钟时长打标丢弃、绝不夹取（`clock-skew-guard.ts`） | C 层只用单调 `Instant`（`load_stats.rs:32-45`） | **不移植**——没有跨时钟接缝可挂；原则本来就成立 |
| 用量记账（含 cache） / Usage accounting | 五个计数、bigint→safe、饱和合并 / Five counts and saturating merges | `TokenUsage` 的推理为生成输出的子集；`billed_tokens` 计入缓存以供 TPM 计算。 / Reasoning is a subset of generated output. `billed_tokens` includes cache for TPM. | 协议按字段存在性归并，在同一请求尝试结算。 / Protocols merge fields by presence and settle usage within the attempt. |
| per-provider 终身台账 | `recordInferenceUsage` 落盘（请求数 + 四个 token 计数 + `lastUsedAt`），失败静默不计、有重复计数风险 | 无（只有 60s 加权滑窗 + 每请求 trace 事件） | **不做**（零消费者；理由见 §9 round-6） |
| 路由配置热重载 | **无**——每会话从磁盘重读（那正是三处重读的由来） | `RouteHandle` ArcSwap + `route_config.update` + `live_apply` | **Aleph 领先**；round-6 前只有专用 RPC 那一面重算 `config_problems` → T2 收敛到执行器一处 |
| 降级对用户可见 | `"retrying"` UI 状态 + `sand.retry_count` trace 属性 | `RouteWitness` → 四个面的 `ModelResolved{is_fallback}` 横幅 | **Aleph 领先**；witness 锚在**候选计划的头**（`CandidatePlan::anchor`，round-6 T6 修）——断路器 / 限流让位 / pacing 都发生在拨号之前，锚在第一次拨号会让持续故障读成"什么都没偏离" |
| 配置可达性 | env + `settings.json`，无 RPC | `route_config.get/update` + `update_config` 工具 + Panel 两张脸 | **Aleph 领先**；`health_probe_interval_secs` 曾是 server-only，Panel 每存一次就把它抹掉 → **round-6 T1 修**（整段替换语义 + 三条守卫） |
| 韧性层的测试 | 分类器有单测，整条重试边界自述 dormant | 2429 行 walk / 排序测试（注入 mock）+ 快照 schema lock + wire 形状守卫 | **Aleph 决定性领先**——所以本轮把参考项目的设计一律当意图读 |

本轮新裁决（同款判据追加进 §9）：**per-provider 终身用量台账不做**、**resume-from-checkpoint 不移植**、**首字停顿窗口指数加宽不采纳**（与 Aleph「60s TTFB + 换 provider」正相反）、**interactive/automation 重试分档不加**、**`Retry-After` 抖动不加**、**Node errno 词表不并入**、**输出 token 上限判决与 `StopReason::ProviderError` 变体不加**、**故障报文不喂给模型**（属 harness 的错误压缩侧，R10）、**clock-skew 守卫无接缝可挂**、**借云审批不做每会话记忆**（T8 拿掉的是白弹的那一次；拉长一次已授权的作用域是安全相邻的裁决）、**EWMA 不改用首字延迟采样**（要给 `EmissionGuard` 挂时间戳，且流式/非流式两张脸得先裁定怎么共用一个排序键而不变成一个字段两种单位）、**pacing 窗口等不完时不改成拒绝**（没有任何 handler/工具能清 `ProviderCooldown`，拒绝就是一道没人能开的闸；改成的是"不花那次花不完的等待"）。

---

## 9. 刻意不做清单

改这一层之前请先读；这些都是评估过的决定，不是遗漏。

- **拉 models.dev 全量目录** — R3：不让第三方服务成为核心子系统的 load-bearing 依赖。
- **后台定时刷新** — 悄悄常驻的网络行为是意外，不是功能。**每一个触发面都必须由一次用户动作发起**（2026-08-13 新增的两个也是：按行刷新按钮、保存成功后的一次窄化刷新；`providers.catalog` 只读当前配置和进程内清单，不发网络）。
- **给开放权重宿主编"Meta 价"** — Meta 不卖 Llama 推理，各宿主价差极大。保持 unpriced，并在测试里把这条限制钉死。
- **外推 opus-4.6+/fable-5 的 1M tier** — 无可核实的公开倍率，外推属于编数据。
- **按记忆重猜 `github-copilot` / `azure-*` / `siliconflow` 等的默认 id** — 聚合器/中继陈旧问题的正解是 discovery，不是往表里塞更多猜测。
- **`select_model` 拒绝未知模型 id** — provider/model roster 以启动与 provider reload 的实际配置、发现和可路由状态为准；选择层拒绝不在该 roster 中的未知、歧义、未认证或不可用目标，并保留旧 pin。配置中明确声明的自定义 model id 可以通过，即使策展 metadata 未收录；策展表不是可用性事实源。
- **让 discovery 覆盖窗口/价格** — `/models` 响应基本不带这些；用它去覆盖策展数据是拿低质量数据换高质量数据。
- **给 `providers.modelsRefresh` 单独加 RPC 权限层** — Gateway 的 RPC 面没有 per-method tier（授权即 operator，见 `method_authz.rs` 的模块注释）；它和 `providers.catalog` / `providers.healthcheck` 同在一道墙后。

以下是 2026-08 round-2 评估后**明确不做**的（不是遗漏）：

- **移植 openclaw 的远端目录 overlay**（`model-catalog/remote-overlay.ts` + `remote-refresh.ts`）— 与"拉 models.dev"同一条理由：R3。
- **照抄 `cost: 0`** — 订阅制端点（`kimi-for-coding` / NVIDIA NIM 免费档 / Qwen Token Plan）在 openclaw 目录里价格全是 `0`。那是"未公布"，不是"免费"，而 `unpriced_cost` 会把真正的 `0` 当成最便宜的候选排第一。这些一律记 `None`。
- **改 `novita` / `github-copilot` / `stepfun` 的 `base_url`** — openclaw 用的是 `api.novita.ai/openai/v1`、`api.individual.githubcopilot.com`、`api.stepfun.ai`，与 Aleph 现有的三个都不同。两边都可能是对的（这几家都有多条并存的兼容路径），而改 preset 默认 `base_url` 是**唯一一类能把已经在工作的配置弄坏**的改动。只刷新模型 id，端点不动。
- **改 `xai` 默认** — Venice 转售 `grok-4-5`、openclaw 的 suppressions 提到 `grok-4.20-*`，但 openclaw 自己 xAI 那条链的 `targetModel` 仍然是 `grok-4.3`，和 Aleph 一致。没有比现状更强的证据，就不动。
- **升级 `siliconflow` / `hunyuan`** — openclaw 没有对应 provider 条目（Tencent 那条走的是另一个 `tokenhub` 端点），凭猜测把默认改到 `deepseek-v4` / `hy3` 就是把"陈旧但能用"换成"可能 404"。
- **允许回退链任意混用已定价和未定价型号** — 仅对经逐型号核实的未定价例外保留 `Unknown`。`advertised_models_of_priced_vendors_have_rates` 继续检查其余型号的定价一致性（§7）。

以下是 2026-08 round-3（对标 pi）评估后**明确不做**的：

- **给 cohere 补价目** — openclaw 目录里 `command-a-plus-05-2026`（现旗舰）与 `north-mini-code-1-0` 的 cost 全是 `0`＝未公布；唯一有价的 `command-a-03-2025` 已退役。加任何一行都会触发守卫 10（同 preset 内可定价性必须同质），而退役行的价没有消费者。**2026-08-15 补记**：models.dev 现在给旗舰报了 $2.50/$10——「无 accepted 源」已不成立，但 `north-mini-code-1-0` 仍是 `0/0`，同质守卫依旧会红。解锁条件：fallback 链摘掉 north-mini-code（改链是另一件事），或它有价。
- ~~**给 perplexity 补价目**~~ — **2026-08-15 数据刷新轮改判，已补**。原裁定写下时 openclaw 的 perplexity 插件没有 `modelCatalog`、models.dev 无价目；models.dev `perplexity` 节现报全族官价（`sonar` $1/$1、`sonar-pro` $3/$15、`sonar-reasoning-pro`/`sonar-deep-research` $2/$8），新 `perplexity` vendor 节已落地。⚠️ `sonar-reasoning`（广告 fallback 档）在上游**没有自己的条目**，解析到 `sonar` 行——记录在此，下轮不必重新发现。这是又一条「刻意不做的理由会过期」：复查 DEFER 时先复查它引用的外部事实。
- **订阅用量**　保留 `QUOTA_BILLED_MODELS` 显式 Unknown。等价 API 费率无法证明订阅实际支出（§4.2）。
- **ETag / Last-Modified 条件请求** — pi 当时的目录缓存类型预留了这两个字段但**没有任何代码写入它们**（纯 schema 预留）；且各家 `/models` 端点基本不发 ETag。300s TTL + 单飞已覆盖实际需求。
- **pi 的溢出检测正则库**（`utils/overflow.ts`）— 那是"这一轮请求失败了没有"的错误分类层（§2.x/§3.6 语境），不是"这个模型是什么"的目录层；如需引入应在 failover/compaction 那侧单独立项评估。
- **改 `hyperbolic` / `huggingface` 的默认模型**（仍是 Llama-3.3 时代）— 与 round-2 对 siliconflow 的判断同款：没有 accepted 源给出"应该改成什么"，`Llama-3.3-70B-Instruct` 是真实可用的 id（这两家是托管方不是厂商）。陈旧但能用 > 可能 404。
- **pi 的 per-model `compat` 矩阵** — 协议方言差异属 `src/providers/protocols/openai_common/provider_policy.rs` 的 `PayloadPolicy` 层，不进目录层。

以下是 2026-08 round-4（对标 RouteLLM / vLLM semantic-router / Bifrost）评估后**明确不做**的：

- **多 API key 池 / key 轮换**（Bifrost 的 dead-vs-used 双集合语义）— 那是多租户网关摊配额的方案；Aleph 是单 key 个人 runtime，引入 key 池是纯税。401/403 的正确处置已有：断路器 + `Permanent` 分类不再重试。
- **训练管线与 embedding/ML 路由**（RouteLLM 的 MF/BERT/causal-LLM 打分器，vLLM SR 的 18 条信号管线与 KNN/SVM/MLP 选择器）— R3（core 无重依赖）+ R8/R10（意图路由归 LLM，智能住在 prompt，零中间件税）。score→threshold 契约与分位数校准若未来做难度信号再单独立项。
- **Bifrost 的 CEL 治理引擎 / virtual key 层级 / 9 种定价 override 作用域** — 多租户 SaaS 网关需求，非个人 runtime。
- **Bifrost datasheet 的远端 24h 同步 + DB 缓存** — 与"拉 models.dev"同一条理由：R3。
- **discovery 的 generation counter**（Bifrost `live.UpsertIfCurrent`）— 评估为不需要：per-provider 单飞锁已串行化同进程写者，多 aleph-server 进程本就被 doctor 的 duplicate-instance 检查禁止；跨写者竞态不存在，counter 无洞可补。端点搬迁的正确解法已用 base_url 指纹落地（§6）。
- **整数权重截断**（Bifrost `int(weight*100)`，0.005 静默变 0）— 若未来做加权选择，用别名法 O(1) 或前缀和，别抄截断。

以下是 2026-08-13（契约收敛 + 链接后取模型 + 多选轮，对标 pi 的 `/model` 选择器）评估后**明确不做**的：

- **给 `providers.catalog` 加 `query` / `limit` / `offset`** — 目录是几十行，**三个**客户端（Panel / TUI / CLI）都过滤服务端已经发下来的行（`aleph_protocol::providers::search`）。服务端过滤会是一个零消费者的抽象（R10），而且会开出第二个"哪些行匹配"的答案。行数上到四位数再回来。**同理 `providers.list` 也没有 `query` 参数**（round-2 给 CLI 加的 `al providers list [query]` 是客户端过滤）。
- **移植 pi 的 `fuzzyFilter`**（`packages/tui/src/fuzzy.ts`）— `model_picker` 有一条记录在案的裁定：顺序保留的子串过滤，**刻意不 fuzzy 排序**，因为 catalog 的行序与每行的 roster 都是策展过的，按子序列质量打分会把它们洗成近似字母序。本轮只叠加分层排序（精确 id > id 前缀 > 别名 > display_name > 仅 model-id 命中），那是 TUI 命令面板已经付过学费的教训（输入 `mode` 选中 `/tools`）。**连带也不需要 pi 的"两份搜索文本"**（`model-search.ts` 把裸 id 排到最后）——那是给 fuzzy 位置惩罚打的补丁，不用 fuzzy 就没有这个问题。
- **建 pi 式的全局 `enabledModels` glob 集**（`settings-manager.ts:122`，minimatch 模式 + 可选 `:thinkingLevel` 后缀）— 会成为 `[providers.*] models` 之外**第二个**"哪些模型可用"的真源。Aleph 的多选落在 operator 配置轴上，且那条轴同时是 failover 梯（顺序即语义），一个平行的 pattern 层会和它对同一个问题给两个答案。
- **会话固定**　每个会话只保存一个目标。用户直接选择保留原作用域。`select_model` 提议经用户确认后生效。管理员通过模型策略维护备用链。
- **TUI 做多选配置编辑器** — provider 配置写面属 R2（业务配置 UI 归 Panel）。ladder 是 operator 装机配置，不是聊天客户端该有的写面。**仍然成立。**
- ~~**TUI 接 `providers.modelsRefresh`**~~ — **2026-08-13 round-2 改判，实现了**。原裁定与上一条**捆在同一行**，而给出的理由只覆盖上一条：`modelsRefresh` **不写任何配置**（它刷的是读穿缓存），所以 R2 对它不成立。另两条理由也各自站不住：「TUI 没有承接 per-provider `kind` 行的地方」——有，就是 transcript 里的系统消息，TUI 报告其他每一个 RPC 结果都用它；「目录已经折入缓存里的 discovered id，够用」——**只有在别人刷过缓存的前提下才够用**，而无头 server + 终端这个部署形态里没有别人。现 `/providers` 里 **Ctrl+R**。⚠️ 记这一条是因为**它示范了一个形状**：一条把两件事捆在一起的裁定，理由通常只为其中一件写的，而另一件是搭车过去的——**拆开数一遍，比引用它便宜**。
- **给 `CatalogEntry` 加 `is_preset` 位** — Panel 的新分区（订阅登录 / 已配置 / 其余）比旧的"预设 vs 自定义"更贴用户实际在问的问题；为了复原旧分区去加一个字段是倒着走。

以下是 2026-08-13 **round-2**（一个匹配器管全部预设 + 兄弟族契约）评估后**明确不做**的：

- **generation provider 的实时 `/models` 发现** — 44 个预设里绝大多数是 `fal` / `bfl` / `suno` / `cartesia` / `deepgram` / `azure_speech` / `google_veo` 这类**厂商私有 API**，没有 OpenAI 兼容的列表端点。要做就得写 ~44 个 vendor 专用客户端进 core（违 R3），而它们各自的"模型"语义还互不相同（一个 voice id 和一个 checkpoint 不是同一种东西）。这一族的答案是**搜索 + 策展 `default_model` + signup 链接**——本轮把后两者接通了。
- **给 embedding（5 个预设）/ rerank 加搜索框** — 五行不需要过滤。加了是零收益的第二处 UI，且下一个读代码的人会以为那里有什么值得找的东西。判据是**列表长度**，不是"别处有所以这里也要有"。
- **把 children 建进 `Searchable`** — 只有 `CatalogEntry` 有 roster。给一张没有子项的列表一个"有没有匹配的子项"的接口，就是让它必须回答一个它没有词汇的问题，而"没有子项"与"没有匹配的子项"会在那一刻永久合流。`MatchRank::ChildOnly` 对 `rank_rows` **结构性不可达**，并有守卫钉着。
- **给 `DiscoveryFailureKind` 加 `Disabled` / `NotConfigured` 变体** — 它是普通外部标签枚举（无 `#[serde(other)]`，unit enum 也用不了），加一个变体会让旧客户端**整行**解析失败而不只是丢一个字段（`#[serde(default)]` 只管缺失、不管非法），而 "Panel-lite 连局域网内老 server" 是有记录的部署形态。两种新情形都折进既有词汇：不可行动的用 `Unsupported`，可行动的用 `MissingCredential`（"先链接它"）。
- **给 generation 预设行加 `discoverable` 位** — 那一族里这个概念不存在（上一条已说明），发一个恒 `false` 的字段只会引来一个永远不该出现的刷新按钮。

以下是 2026-08-13 **round-3**（零消费者裁决 + 探测面收敛）评估后**明确不做**的：

- **给 `ProviderHealthRow` 新增跳过原因枚举** — 跳过有两个理由（operator 关了它 / preset 声明 `/models` 答不了这一问），而 `enabled` 已经把它们分开了。加一个外部标签 unit enum 会让旧客户端在遇到新变体时**整行**解析失败（同 round-2 对 `DiscoveryFailureKind` 的裁定，`#[serde(default)]` 只管缺失不管非法）。
- **把 `providers.healthcheck` 合并进 `providers/connectivity`** — 两者答的问题不同：前者是一张带延迟的表，后者是整个诊断引擎的一部分（散文式 finding + 总停机闸 + `fix_hint` 路由）。它们该共用的是**探测**与**探测判据**（`probe::probe_provider_bounded` / `probe::probe_disposition`），不是输出形状。
- **复活 `providers.needsSetup`** — 零客户端，且是"agent 能不能作答"这个问题的**第三个答案**（Panel 清单一个、它一个、真相一个）。判据落在 Panel 的 `usable()` 上：`enabled && (has_api_key || verified)`。
- **把 `usable()` 提到协议 crate** — `needsSetup` 撤回之后它只有一个消费者；为一个调用者建跨 crate 抽象就是 R10 要撤回的那种。

以下是 2026-08-13 **round-4**（数据刷新 + 真机 QA）评估后**明确不做**的：

- **按上游报的 `limit.output` 抬高 `max_output_tokens`** — 这个字段的实际消费者是 `derive_token_budget` 的**输出预留**（`usable = window − reserve`），而上游报的是**厂商上限**，很多家等于窗口本身。照抄 kimi-k2.6（262144/262144）、mistral-large-2512（262144/262144）、step-3.7-flash（256000/256000）会让 reserve == window，可用预算塌到 `MIN_USABLE_BUDGET`；deepseek-v4（65536 → 384000）、glm-4.7（8192 → 131072）、minimax-m2（16384 → 131072）、claude-sonnet-4-6（64000 → 128000）是同一类，只是没那么极端。**只采向下的修正**（既减少 400 风险又还回预算）。根因是一个字段被 doc（「模型一次能吐多少」）和消费者（「该给回答留多少」）各答一问——收敛它需要拆字段，是独立一件事，不该搭在数据刷新里做。
- **按 models.dev 改 `qwen3.6-plus` / `qwen3.6-flash` 的费率** — 上游 `alibaba` 报 $0.50/$3.00 与 $0.1875/$1.125，Aleph 表里是 $0.115/$0.688 与 $0.029/$0.287（人民币价换算的量级）。**两边都可能是对的**：Aleph 的 `qwen` 预设 `base_url` 指的是 `dashscope.aliyuncs.com`（中国站），而 models.dev 另有 `alibaba-cn` 条目，说明它的 `alibaba` 大概率是国际站。同一个模型两个区两套价，改之前要先确定这条预设服务的是哪一个区——那是一次 endpoint 语义的裁定，不是一次数字修正。
- **按 cerebras 的 40960 改 `gpt-oss` 的 max-output** — Groq 报 65536、Cerebras 报 40960，**这是宿主差异不是漂移**，而能力表是全局前缀表、说不出「在谁家上」。Aleph 现有的 65536 与 Groq 一致（`groq` 预设的默认就是它）。要表达这一维得给能力表加 provider scope（`LIFECYCLE_TABLE` 那样），成本远大于收益。
- **退役 `grok-4-fast` / `grok-3-mini` / `moonshot-v1-*` / `kimi-latest`** — 它们都不在各自厂商的上游 roster 里，但**「上游没列」比「上游标了 deprecated」弱一档**，而本表 doc 的规则是按后者写行。唯一的旁证是 `zenmux`（一家转售商）标了 `grok-4-fast` deprecated，按规则那只够写一条 scoped 行，而 Aleph 没有 `zenmux` 预设可以 scope。更实际的理由：退役 `grok-4-fast` 会连带逼着改 `xai` 的 aux 槽（`no_preset_points_its_aux_model_at_a_retired_id`），而**改默认/aux 是本轮明确划在范围外的一类**。这四个是**候选**，需要第二个来源。**2026-08-15 复核**：models.dev xai 节依旧只列 grok-4.3/4.5/4.6/4.20-*/build-0.1，grok-4-fast 与 grok-3-mini 仍无第二来源，维持裁定；同批 xai 节新增 grok-4.5/4.6（500K 窗口、$2/$6、>200K tier $4/$12）已入行。
- **改 `qwen` 的默认模型** — `qwen3-max-2026-01-23` 不在上游 `alibaba` 的 roster 里（上游有 `qwen3-max` / `qwen3.7-max` / `qwen3.8-max`），即它可能是个**已经不存在**的日期快照 id 而不只是陈旧。仍不动：范围裁定同上，且「阿里保留历史快照 id」与「这个 id 已经 404」在没有第二个来源时分不开。记在这里是为了让下一轮不必重新发现它。**2026-08-15 复核**：`alibaba-cn`（与预设 `dashscope.aliyuncs.com` 同区）roster 现有 `qwen3.7-max` / `qwen3.8-max` / `qwen3.7-plus` / `qwen3.7-flash`，但仍无该日期快照 id——同一来源的再次缺席不构成第二来源，维持裁定；若下一来源（如 openclaw 或厂商控制台）确认该 id 404，直接跳到 `qwen3.8-max` 并同步 fallback 链。
- ~~**给 `minimax-m3` / `grok-4.3` / `gpt-5.6` 系补长上下文档位行**~~ — **2026-08-15 数据刷新轮已采纳**：本条当初记下的确切数字（M3 >512K→$0.60/$2.40、grok-4.3 >200K→$2.50/$5.00、gpt-5.4/5.5/5.6 系 >272K 各档）经 models.dev 原始 `tiers` 复核后全部落进 `TIER_TABLE`（含 `gpt-5.4-mini`/`nano` 两条否定行——否则广义 `gpt-5.4` 档会按前缀误吞它们双倍计费；grok-4.5/4.6 同批补档）。⚠️ 原注「minimax-m3 修正后短提示准确、>512K 低估 2 倍」至此闭合。


### Historical: round-6 路由裁决

以下是 2026-09-02 **round-6**（对标 grok-bot-0.18-reconstructed 的 inference router，§8.5）评估后**明确不做**的：

- **per-provider 终身用量台账**（参考 `recordInferenceUsage`：请求数 + 四个 token 计数 + `lastUsedAt` 持久化）— 它要答的两问 `route_status` 已经答了一半（`failure_count` / `last_error` / `breaker_cooldown_remaining_secs` / `rpm_used` / `tpm_used`，加每请求 trace 事件），另一半的唯一消费者是"人读 JSON"；代价是每 provider 六个原子 + 一个新快照对象 + 它自己的 schema lock。真出现「哪个端点在扛我的流量」这一问时，三个字段（`requests_total` / `failures_total` / `last_used_secs_ago`）够用，**不要 token 台账**（参考实现自己还带着失败静默不计与重复计数两个坑）。
- **resume-from-checkpoint 重试**（`stream-attempt.ts`：同后端断点续传 + generation 门控持久化）— turn/transcript 层的事（R10）；Aleph 对同一个担忧的答案是 `EmissionGuard`「吐字之后就是终局」，更便宜且在对的层。何况参考项目自己把这条边界标注为 dormant。
- **首字停顿窗口按重试次数指数加宽**（150s→300s→600s）— Aleph 的答案是 60s TTFB + 换 provider，对单用户严格更好；round-6 定位的缺口恰是**反方向**（别再为一个已经花光的 idle 窗口原地重试），两条一起采纳会自相矛盾。
- **interactive / automation 两套重试参数** — 一根新的会话级旋钮加全套 R8 接线，零真实需求（P6）。记录为已评估。
- **给 `Retry-After` 等待加 0–50% 抖动** — 抖动是给多会话惊群用的，单用户 runtime 没有羊群；照服务端说的等（上限 `MAX_COOLDOWN`）是更忠实的读法。
- **照抄 Node errno / undici 瞬态词表**（`ECONNRESET` / `socket hang up` / `premature close` / `[unavailable]`）— hyper/reqwest 栈上是死模式（判据「列举法只覆盖立法当天的世界」）。
- **把参考项目剩余的 token-limit 模式并进 `CONTEXT_OVERFLOW_PATTERNS`**（`payload too large` / `request size cannot exceed` / `maximum prompt length`）— 那张表闸的是 `CompactAndRetry`，一次误报废掉一整条 walk；没有观测到的漏判就不加。
- **单独的 output-token-limit 判决**（`OutputTokensLimitExceededError` → "请求短一点的输出"）— 今天零消费者；真正的消费者在 harness 压缩那侧（R10 三问）。
- **`StopReason::ProviderError` 新变体** — `StopReason` 在 15 个非测试文件里被 match，含 R10 锁住的 harness 侧；`Unknown` 已经就是"无法担保的收尾"。等到有消费者需要把"故障"与"不认识的厂商词"分开再立项。
- **把 provider 的故障报文喂给模型** — 那是 turn 面/harness 的决定（12-factor A2 落在 harness 的错误压缩侧，R10 不许 failover 层写模型读的东西）。⚠️ **本条原先给出的第二个理由（「C 层这一侧的诚实信号是把默认 `EndTurn` 降级成 `Unknown`」）已撤回，两半都不成立**：(a) 三个判决里只有「`Charged` 且从没有 `Done` 到过」那一格会降级，`Charged` 跟在 provider 亲口说出的 `Done` 之后保留原停止原因，`Advisory` 与一次干净轮次完全无法区分；(b) `StopReason::Unknown` 今天**不是模型可见的**——全部消费者是 `ProviderResponse::validate` 里一句 `tracing::warn` 与 OpenAI 兼容面把它映射成 `"stop"`。现状是**账全记在 operator 面**，模型侧没有信号；「要不要造一个」是独立一轮的题，别再引用这句当已有事实。
- **中间件 / 装饰器链**（`PromptExecutor` + `BaseMiddleware`）— Aleph 已有同构的 `ThinkLevel→Metering→ModelOverride→Failover→Http`（R10/P6）；链里那个 continuation-injector 属 prompt 侧（R9）。
- **clock-skew 守卫**（`sanitizeCrossClockDurationMs`）— C 层只用单调 `Instant`，没有跨时钟的接缝可挂；"绝不把不可信时长夹进 EWMA"这条原则已经成立。
- **给借云审批做每会话 / 每轮记忆** — 审批闸今天每候选、每请求各弹一次；round-6 T8 拿掉的是**白弹的那一次**（正在冷却的候选先被跳过闸让位，不再先问人）。把一次已授权的作用域拉长会改变审批的语义边界（SECURITY.md 的 ApprovalGate），是安全相邻的裁决，要单独评审，不搭车。
- **把 EWMA 的延迟采样改成首字延迟**（而不是整轮往返）— `LatencyAware` 今天按调用方决定的输出长度排序，偏差是真的；但改法要给 `EmissionGuard` 挂时间戳，并先裁定流式与非流式两张脸怎么共用一个排序键而不变成「一个字段两种单位」。`latency_aware` 是 opt-in、默认 `Ordered`，等能把它当独立一轮做完时再做。
- **pacing 窗口等不完时改成一次拒绝**（round-6 T8 的原方案）— `ProviderCooldown` 上限 600s，而 `src/gateway/handlers` 与 `src/builtin_tools` 里没有任何动词能清它（`FailoverHealth::reset` 刻意不碰限流窗口），拒绝就是**一道没人能开的闸**；何况那句错误文案含 "rate limit" / "retry in"，会被 `is_transient_harness_message` 读成瞬态、由网关重投三次外加两条横幅——一次诚实的拒绝变成三次。落地的是「只在睡得完时才睡」，且「最后一根候选永远拨」这条不变量不动。

---

## 9b. 目录维护轮 round-7 delta（2026-09-24，对标 pi.dev/models 数据面的最小打磨）

> 本节是 §9「刻意不做清单」的姊妹条目——一个列**评估后不做**的事，本节列**评估后做了**的事。A 方案，零核心逻辑改动（`record.rs` / `pricing.rs` / `capabilities.rs` 一行未改），3 commit / +218 行（其中 +160 是测试、+34 是 `discovery.rs` 的 forward-compat 字段名 + 22 是 `alias.rs` 一个 `#[cfg(test)] pub(super)` helper），全部测试 + clippy `-D warnings` 净。

| 改动 | 位置 | 何以是「维护」 |
|------|------|---------------|
| `alias_double_path_covers_same_vendor_set` | `drift_tests.rs` | 把「`MODEL_VENDOR_PREFIXES` 与 `canonical_provider_id` 双路径必须同步」这条原本靠人读两份表的契约，变成 build-time 信号。历史上漂过两次（`llama→meta` 漏；minimax / cohere / perplexity / stepfun 一齐缺），下次再漂会被测出来。 |
| `capabilities_for_handles_empty_input` | `drift_tests.rs` | `""` / 纯空白 / 控制字符 / `"x".repeat(1_000_000)` 四子断言——`canonicalize_model_id` 内部 `.to_ascii_lowercase()` 在 1M 输入上分配 ~2MB（实测 < 100ms），记录在测试 doc；任何走更重路径的将来重构需要降规模才能在内存受限 CI 上跑。 |
| `lookup_rates_vendor_inferred_resolves_aggregator_id` | `drift_tests.rs` | 扩展 `record.rs::aggregator_gets_vendor_inferred_cost_not_unknown` 模式到 Bedrock + Groq：openrouter+claude-sonnet-5 → `VendorInferred`；bedrock+anthropic.claude-sonnet-5 → `VendorInferred`；**groq+llama-3.3-70b-versatile 显式拒绝 `VendorInferred`**——Meta 不卖 Llama 推理，Groq 不该拿 Meta 价 sheet 当转售报价。 |
| `parses_ollama_shape_with_details` | `discovery.rs` | `parse_listing` 的 `context_window` 字段名 lookup 数组追加 `"details.context_length"`。**今天 Ollama `/api/tags` 不发这个字段**——`details.{parameter_size,family}` 已走 `name` 路径解析出来（Ollama 用 `name` 而非 `id`，同 Gemini 同样以 `models[]` 为外层但子字段不同）。**刻意不发明 Ollama 没发的字段**——Ollama 真发的那天就是这条测试需要更新的那一刻。 |
| `UNCATALOGUED_FAMILIES` 三桶分类注释 | `drift_tests.rs` | 10 行豁免按 reason 散在 inline 字符串里。const 上方加 doc 分三桶：`relay`（BYO）/ `uncatalogued-vendor`（厂商窗口未在英文文档发布）/ `self-hosted`（窗口取决于部署）。**不动表内容、不动行 reason**——分类写在注释里、理由仍在 inline 字符串里（两者分别承担文档与可执行解释两个角色）。 |

**刻意不做（与 §9 同款判据延伸）**：① 没改 `record.rs::ModelRecord::resolve`（R7 单一 join 点，零消费方诉求就别动）。② 没补任何 const 表的新行——数据刷新是另一轮（§5.4 round-1/2 那种规模：数十条新行 + prefix-shadow 重排 + drift 守卫逐条红过）。③ 没把 Ollama shape 测试写成乐观断言（Ollama 现在不发，乐观断言只会制造"绿着过时"的恒绿脸，§2）。④ 没改 `discovery.rs::refresh_models` 解析流程——`details.context_length` 加在 lookup 数组里是 forward-compat slot，不是改解析流程。⑤ 没引入 models.dev codegen（与 §9 同款：R3，第三方服务不当核心 load-bearing 依赖）。⑥ **`Alias double-path sync` 守卫目前覆盖 `MODEL_VENDOR_PREFIXES` ⊆ canonical_provider_id 一向；反向**（canonical_provider_id 接受的拼写 ⊆ 前缀表）今天**还没钉**——`claude` / `vertex-anthropic` / `glm` 等拼写都不直接走模型名前缀表，但它们是 alias path 的合法输入而非真"vendor 名"。所以反向断言**做了反而错**：保留"前缀表 ⊆ 别名表"这一向作为同步契约。

**与 pi.dev/models 的关系**：pi 的目录维护**靠生成期 hydrate**（`generate-models.ts` 2762 行每运行一次从 models.dev / OpenRouter / Vercel 拉三源，烧进 JSON shard 随包发布），无运行时不变量。**Aleph 取 pi 不取的部分**——编译期守卫把"内部一致性"做成 build-time 信号（§5.4 round-1 立下的方法学）；**Aleph 取 pi 不做的事**——不动生成期 codegen（§9 刻意不做清单已有同款判据）。本轮新增的 4 guard 是同款方法学的**最小成本延续**：一次遍历的成本是 +160 行测试，避免的是下一次出现"两路漂移"或"Ollama shape 静默漏接"那种需要整支审查才能找到的问题。

**与 §8 对照表的增量**：对照表本身（§8.1-§8.5）覆盖了 openclaw / opencode / kimi-cli / pi / RouteLLM / vLLM-SR / Bifrost / grok-bot 的目录与运行时机制——本轮不触及其中任何一项的边界，只在 Aleph 自己这一侧的**维护深度**上加码。下一次若真要把 pi 的 `generate-models.ts` 模式或 openclaw 的 `modelCatalog.providers.<id>.models[]` 形态移植进 Aleph，本节就是那个 PR 的"我们试过轻量版，结论是 X"那一段。

---

## 10. 常见修改的落点

### 请求用量与计价 / Request usage and pricing

协议适配器将模型输出归一成包含推理的生成量，并保留独立的缓存读写计数。`HttpProvider` 按实际出站连接与协议结算每次有用量的尝试，同时保留派发和上游报告的模型 ID。上游报告不同模型时，使用该连接的明确配置或它所支持的直接费率。`MeteringProvider` 将同一估算写入用量记录和支出账本。历史记录保留原金额与覆盖状态。 / Adapters normalize output to include reasoning and preserve cache read and write counts. `HttpProvider` settles each observed attempt against the actual connection and protocol and retains the dispatched and reported model IDs. A different reported model requires configured or direct rates supported by that connection. `MeteringProvider` sends the same estimate to the trace and spend ledger. Historical amounts and coverage remain readable. [协议契约 / Usage contract](../../crates/aleph-slot-api/src/ai_response.rs) · [计量 / Metering](../../src/providers/metering.rs) · [定价 / Pricing](../../src/pricing.rs)

配置中的价格覆盖对应字段，余下字段沿用适用的官方精确费率或参考费率。`input_tokens_above` 与未缓存输入、缓存读取和写入的总和做严格大于比较，只应用最高的匹配档位，省略项沿用有效基础费率。目录 `cost_tiers[].min_input_tokens` 表示包含下界，`cost` 和档位给出 USD／百万 Token 及其来源。 / Configured prices override the specified components and inherit eligible exact endpoint or reference rates for the rest. Configured tiers compare total uncached, cache-read, and cache-write input against `input_tokens_above`. The highest qualifying tier supplies its stated overrides. Catalog `cost_tiers[].min_input_tokens` is inclusive. Base and tier rates are in USD per million tokens and carry provenance.

只有费率单列推理价格时才从已有生成量拆出推理。缺少部分费率时保留可计价小计，所有非零收费项均缺价时，记录未知且金额为空。团队报表分别汇总配置价、直接价和厂商参考价，并兼容缺少来源的历史数据。 / A separate reasoning rate splits its tokens out of generated output. Partial coverage retains the priced subtotal. Usage with no applicable rate has an unknown status and an absent amount. Team reports count configured, direct, and vendor-inferred estimates and accept historical rows without provenance. [验证记录 / Verification](../superpowers/runs/2026-12-09-model-catalog-settlement-verification.md)

| 想做的事 | 改哪儿 |
|---------|--------|
| 加/改预设别名 | `presets/registry.rs`（别名是**解析键不是展示行**：枚举面只迭代 `canonical_profiles()`；别名→canonical 归一走 `canonical_preset_id()`，别再在 handler 里硬编码特例） |
| 某模型支不支持 vision/tool-use | `src/providers/model_catalog/capabilities.rs` + `capability_gate.rs` |
| 本地还是云端 | `src/providers/model_catalog/endpoint.rs` |
| 成本 / Cost | `src/pricing.rs::ResolvedTariff` 供模型目录与 HTTP 请求结算共用，第一方精确模型资料见 `src/providers/model_catalog/record.rs`。 / The model catalog and HTTP settlement share `ResolvedTariff`. Exact first-party facts live in `record.rs`. |
| 按失败后的 provider/model fallback ladder | provider 的 `models` / `model_ladder` 与 `src/providers/failover/`；只在当前尝试失败后按配置顺序 retry/fallback，并受 cooldown/circuit 状态约束 |

| 单 provider 内的 failover 游走梯 / picker roster | preset `fallback_models` 即游走梯；**唯一合并点 `presets::model_roster`**（operator `models` → curated rungs → discovered ids，带 `source` 与 `lifecycle`；operator 改过 `base_url` 则不合 curated rungs，**但仍合 discovered**——那些 id 正是从那个端点拿回来的）。`model_ladder` 是它把出处投影掉的那个投影，failover 用它，传空 `discovered` 逐字节复现旧梯。前端 picker 纯渲染不再自算 |
| 这条 wire 的形状 / 加一个响应字段 | **`shared/protocol/src/providers/`**，不在 handler 旁边——四个说它的 crate 里有两个不许依赖 `alephcore`。**用契约类型 build 响应，不只是 parse 它**（解析只证明超集，超发看不见） |
| provider / 模型搜索的排序规则 | `shared/protocol/src/providers/search.rs`（Panel 与 TUI 共用；顺序保留子串 + 分层，**不是 fuzzy**） |
| **给一张新的预设列表加搜索** | **实现 `search::Searchable`**（`search_id` / `search_display_name`；别名有默认实现），然后 `rank_rows` / `filter_rows` —— **不要写 `.contains()`**。有子项的列表只有 `CatalogEntry`，它走 `rank_entries`；`MatchRank::ChildOnly` 对无子项列表**结构性不可达**是有意的（把 children 建进 trait 会让"没有子项"与"没有匹配的子项"分不开）。守卫 `both_halves_agree_on_identity_ranking` 拿目录自己的行两边各排一次断言相等 |
| generation 预设行的形状 | **`shared/protocol/src/providers/generation.rs::GenerationPresetRow`**，服务端**从它 build**。这一族只有一个客户端，所以 `signup_url` 被 serde 静默丢弃了一整程——**一个客户端不等于不需要契约** |
| **给模型记录加一个新维度** | **`model_catalog/record.rs::resolve` 一处**。`presets::model_roster` 是 round-4 补上的第五个消费者——它此前伸手直接调 `lifecycle_for`，只带走作者那天要的那一维，于是 roster 有生命周期而没有窗口和价格 |
| **窗口 / 价格要在 picker 上看得见** | 它们在 **`RosterModel.capabilities` / `.cost`**（逐 id），**不在 `CatalogEntry` 上** —— 挂在 provider 行上时它们描述的是 `default_model`，而那一行的工作是让你挑**另一个**，所以三轮下来上了线也没有任何渲染者。数字的拼法归契约（`ModelCapabilities::context_window_short` / `RateCard::io_per_mtok_short`，同 `ModelStatus::as_str` 的先例），摆放归各面；**`None` 是“策展表没有这一行”，不是 0 也不是免费**，渲染成空白 |
| **给一个 vendor 链接加渲染** | Panel 三处共用 `components/external_link.rs::safe_external_link`（http(s) 才成 `<a>`，其余渲染成纯文本而不是丢弃）。此前 skills 页有 scheme screen、provider 详情页的 `signup_url` 没有——**一个问题两个文件，没挡的那份才是要紧的那份** |
| **某模型被厂商下线** | **`lifecycle.rs::LIFECYCLE_TABLE` 加一行，`provider: None`（带 successor）** |
| **某模型只在一家宿主上下线** | **同表，`provider: Some("<preset id>")`** —— 别写成全局行，那会拒掉别处能用的 id（§3.1） |
| 某宿主用了别的 id 拼法 | `alias.rs::canonicalize_model_id`（host 路径折末段 / `p` 分隔符）；点号-短横见 §5.1 |
| **默认模型过期了？** | **先跑 `cargo test -p alephcore --lib drift_tests`** |
| **想一次看完所有 provider 通不通** | `al providers health`（`providers.healthcheck`）。`al doctor` 是更宽的那一问。**「要不要拨这个 provider」只有 `probe::probe_disposition` 一处派生，「拨号」只有 `probe::probe_provider_bounded` 一个出口**（`probe_provider` 自 round-6 起私有，于是 `PROBE_TIMEOUT` 是结构属性不是约定）——别在这里数调用者，census 是 `grep -rn probe_provider_bounded src/`；后台健康探测（§8.5 / FL §3.6 round-6）就是它第三张脸，且只认 `Disabled` 一臂 |
| **给 `QUOTA_BILLED_MODELS` 加一条** | 写 **canonical** 形式（表在 `canonicalize_model` 之后被读），线上拼法留注释；守卫 `quota_billed_ids_are_stated_in_lookup_form` |
| **要一个表里没有的新模型** | **`list_models { refresh: true }` 或 `providers.modelsRefresh`** |
| 子代理 / provider/model 绑定 | Generic subagents receive explicit provider/model/session/`BrainRef` binding; provider fallback occurs only after failure. Historical MoA/provider-routing notes below are retained for traceability and are not live guidance |
| **某模型的 API 会不会自己丢掉早先轮次的 thinking / 会不会把 thinking 绑到对话前缀** | 模型事实：`src/providers/model_catalog/capabilities.rs` 的 `STRIPS_PRIOR_TURN_THINKING(_EXACT)` / `PREFIX_BOUND_THINKING`（经 `strips_prior_turn_thinking` / `binds_thinking_to_prefix` 读，与 `capabilities_for` 同一套 id 归一）。主机能不能接对应的请求控制是协议策略的问题，见 §11 |
| **某个目标该收到哪段历史推理** | `providers/reasoning_replay.rs::ReasoningReplay::for_target` 一张表，见 §11。**别在 adapter 或 harness 里另加一条规则** |

## 11. 推理回放与服务端上下文编辑 (Reasoning Replay & Server Context Editing)

> 上下文瘦身轮（2026-09-25/26）引入；缘由与逐项裁定见 [FEATURE_LOCATOR §2.21](FEATURE_LOCATOR.md)。
> Introduced by the context-slim round; rationale in FEATURE_LOCATOR §2.21.

**分工 · Who decides what**：harness（`harness/agent/prompt.rs::reconstruct_assistant_blocks`）只产出**事实**——每个持久化 thinking 块、它的签名、它是否属于更早的用户轮（`ContentBlock::Thinking.earlier_turn`）。**策略**在线上：failover 选定目标之后，`HttpProvider::outbound_messages` 调 `message::transform_messages(msgs, &ReasoningReplay)`，这是唯一的出站前咽喉（在 PII / 泄漏扫描之前）。估算侧（context budget、compact-to-fit 地板、记忆余量、上下文 gauge）用同一个投影 `ReasoningReplay::projected`，所以压力数的就是目标收到的推理。推理的来源从签名形状派生（`ThinkingOrigin::of`：无签名 / Anthropic 签名 / Responses 的 NDJSON 加密 item），**不持久化**。

**一张表 · The one table** —— `ReasoningReplay::for_target(protocol, base_url, model)`，`protocol` 取 `ProtocolAdapter::wire_family()`（YAML `extends` 协议上报其基协议的族，不是用户起的名字）：

| 线协议族 (`wire_family`) | 主机 / 模型 | 策略 | 收到什么 |
|---|---|---|---|
| `anthropic` | 任意；`strips_prior_turn_thinking(model)` 决定 `strip_earlier_turns` | `AnthropicSigned` | Anthropic 签名的 thinking，只在调用工具的 assistant 轮；模型的 API 会自己丢掉早先轮次 thinking 时，早先轮次的不发 |
| `openai-responses` | 任意 | `ResponsesEncrypted` | Responses 加密推理 item，只在调用工具的轮 |
| `openai` | `EndpointClass::DeepSeekNative` | `ReasoningContent { fill_missing: true }` | 无签名推理作 `reasoning_content`，**每个** assistant 轮；没有推理的轮补空值（带工具时缺任何一轮都是 400；空值填充本身未见文档） |
| `openai` | `EndpointClass::MoonshotNative` | `ReasoningContent { fill_missing: false }` | 同上，不补空 |
| 其余 | — | `Drop` | 不发推理 |

另两条规则写在投影里（`project_message`），与策略无关：只有推理、没有正文的 assistant 轮**整条不发**；只有 assistant 消息会变。未列在表上的目标保持它协议在策略出现之前的行为——**不多给，也不少给**（U1）。

**Anthropic 协议的主机事实 · Host facts**（`protocols/anthropic/provider_policy.rs::AnthropicCapabilities`，按 `AnthropicEndpointClass` + 主机子族解析）：

| 位 | 为真的主机 | 驱动什么 |
|---|---|---|
| `requires_reasoning_content_in_tool_input` | 未验证的 Anthropic 兼容代理（Kimi / MiniMax / Kimi Coding / 未知 base_url）——**服务真 Claude 的 1P / Bedrock / Vertex / Azure AI Foundry 为假** | 把前面的签名 thinking 复制进同一 assistant 轮每个 `tool_use.input.reasoning_content`（那条错误不是 Anthropic 的，读起来像 Moonshot 系；不确定的厂商保持现状） |
| `supports_thinking_block_binding` | 仅 1P（Claude API） | 与模型事实 `binds_thinking_to_prefix` 相与、且不在 OAuth 身份路径上时，`build_beta_headers` **只发** beta 头 `thinking-binding-controls-2026-08-01`（单独发头即选中 beta 默认 `drop_block`，`thinking` body 不变）。被丢掉的回放 thinking 由响应的 `input_transformations` 报告，SSE `message_start` 处记 info 日志 |
| `supports_context_editing` | 仅 1P | 见下 |

**自适应模型的关闭选项**由[档位解析器](../../src/providers/model_catalog/thinking.rs)根据 `AnthropicProtocol::requires_thinking` 决定。强制思考的型号不提供关闭选项，允许关闭的型号可发送 `disabled`。

**服务端上下文编辑 · Server-side context editing**（默认关，U3）：

```toml
[providers.my-claude]
server_context_editing = { enabled = true }   # 或 server_context_editing = true
```

- 一个推导 `AnthropicProtocol::server_context_editing_applies(config, caps)` = 开关 × `supports_context_editing` × 非 OAuth。它同时驱动：body 的 `context_management.edits: [{type: clear_tool_uses_20250919}]`（只发策略类型，其余用 API 默认值）、beta `context-management-2025-06-27`（与其它 beta 合并）、`ProtocolAdapter::clears_tool_results_server_side`。
- 为真时本地让位：`context::budget::preflight::default_pipeline` 只留 `HistoricalUserImageStrippingStage`（不再本地改写旧工具结果），`ContextBudget::set_server_clears_tool_results` 冻结校准。
- 开了但不生效（非 1P 主机、OAuth 路径）时在构建 `HttpProvider` 那一刻 warn（`server_context_editing_unhonoured`），不在配置校验层——那一层看不见 vault 注入的 key，也看不见 YAML 协议的基协议。
- Panel 的 provider 表单不展示也不写这个键（`ProviderConfigJson` 闭集）；从 Panel 改别的字段会保留它（守卫在 `gateway`）。

**转发 · Forwarding**：`AiProvider::reasoning_replay()` / `clears_tool_results_server_side()` 是 leaf-only 默认；每个仍在使用的包装型 provider（failover、metering、think-level、model-override）都要转发。历史 MoA wrapper 说明保留在变更记录中，不代表当前生产实现；`providers::forwarding_census` 从源码派生，发现未转发且不在具名 leaf 名单上的生产 impl 按名字红。

**已知缺口**：见 FEATURE_LOCATOR §2.21「刻意不做 / 延后」（`redacted_thinking`、Responses 历史 item、Claude Platform on AWS 的绑定分类、Opus 5 / Sonnet 5 请求 Off 仍会思考、推理来源是派生的等）。
