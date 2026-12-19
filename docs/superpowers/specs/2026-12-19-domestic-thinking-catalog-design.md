# 国内四家模型思考档位与现役目录更新设计

- 日期：2026-12-19
- 状态：已批准（2026-12-19）
- 范围：DeepSeek、Kimi / Moonshot、MiniMax、GLM / Z.AI
- 前置契约：[思考档位与双端动作](../../reference/THINKING_LEVELS.md)、[模型目录](../../reference/MODEL_CATALOG.md)
- 参考实现：`/Volumes/TBU4/Github/Pi` 的 `thinkingFormat`、每模型 `thinkingLevelMap`、OpenAI / Anthropic 请求序列化

## 1. 目标与原因

上一轮已经把 OpenAI、Claude、Gemini 的档位解析收敛到 `ThinkingProfile`，并让 Panel 与 TUI 共用 Core 返回的可选档位。本轮沿用同一机制，不为国内厂商另建一套菜单或注册表。

当前有四类实际缺口：

1. DeepSeek 官方端点支持 `reasoning_effort`，Aleph 的端点策略却在请求发出前删除它。
2. OpenAI Chat 目前只会发送 `reasoning_effort`，不能表达 DeepSeek / GLM 的 `thinking.type` 开关；GLM 的 `clear_thinking` 也没有出口。
3. Anthropic 协议的自适应思考目前只按 Claude 处理，Kimi 与 MiniMax 已公开支持的 `output_config.effort` 没有正确入口。
4. 默认目录仍主要停在 DeepSeek V4 Flash、Kimi K3、MiniMax M3、GLM-5.2；厂商已经发布 K3.1 Pro、MiniMax M4、GLM-5.4 / 5.3 等新型号，不同代的档位和关闭能力不同。

用户已选择「映射与现役型号一起更新」：同时修正请求契约、有效菜单、型号目录、能力、价格与回退表。默认型号更新为本文列出的现役型号，旧配置不强制迁移；若后续真实账号验证发现默认型号不可用，再按验证结果调整，而不能以未验证的实测名义宣称兼容。

## 2. 目标、非目标与反目标

### 目标

- 四家厂商的档位由 `(协议, 端点, canonical model id)` 决定，菜单只暴露真实有区别的选择。
- 继承或跨模型切换时，沿用现有「正档向下找最近可用值，找不到则取最低正档」规则。
- 请求 JSON 与官方协议一致；关闭、未指定、不支持三种状态不混淆。
- 更新现役型号及其上下文、输出、视觉、价格和生命周期信息，保留可回退的旧型号。
- 不改变上一轮已确认的双端菜单、生效档位提示和重试覆盖语义。

### 非目标

- 不为所有 OpenAI 兼容聚合器推断支持；未知端点仍 fail-closed，除非操作者提供有效显式映射。
- 不修改 OpenAI、Claude、Gemini 的既有档位矩阵。
- 不重新设计 Panel / TUI，不新增第二份档位表或模型目录。
- 不把 Kimi Code 订阅端点当作 Moonshot 开放平台；其独立模型命名、配额计费和接线保持现状。
- 不在没有凭据时声称完成真实厂商 E2E，也不自动消耗用户付费额度做验证。

### 反目标

- 为避免一次 400 而向所有模型统一降成 Low / High。
- 用模型名相似性给旧型号继承新型号能力。
- 为制造菜单档位而发送多个被厂商映射到同一实际效果的请求值。
- 用估算或同源普通型号价格填充 Highspeed 等未核实价格。

## 3. 方案比较

### 方案 A：沿用现有能力猜测，只补模型名

改动最小，但会继续把 GLM 的 Medium 误当成原生档，也无法表达 DeepSeek / GLM 的关闭字段。排除。

### 方案 B：为四家厂商分别写协议特判

能最快凑出请求，但会重新产生四份菜单和回退逻辑，破坏上一轮统一目录契约。排除。

### 方案 C：扩展统一 ThinkingProfile 与协议 Wire，同时刷新目录（已选）

`ThinkingProfile` 继续是唯一档位事实源；只增加必要的协议线格式和端点能力位。型号目录仍由既有 `ModelRecord::resolve` 组装，Preset、Capabilities、Pricing、Lifecycle 各守既有职责。此方案能同时修正菜单和实际请求，且保留未知端点的保守边界。

## 4. 档位契约

下表描述厂商实际效果，不把内部 `ThinkLevel` 名称误当成线上原值。

| 厂商与型号 | 有效菜单 | 内部档位到实际效果 |
|---|---|---|
| DeepSeek `deepseek-flash` / `deepseek-v4-pro` | Off、Low、High、Max | Off=关闭；Minimal/Low→Low；Medium/High→High；XHigh/Max→Max |
| Kimi `kimi-k3` / `kimi-k3.1-pro` / 已核实的 K3.1 Highspeed | Low、High、Max | Minimal/Low→Low；Medium/High→High；XHigh/Max→Max；无独立关闭档 |
| MiniMax M4 / M4 Highspeed / M3.1 Flash | Low、Medium、High、XHigh、Max | Minimal→Low；其余同名；无独立关闭档 |
| MiniMax M3 | Off | Off=关闭；正档 Unsupported；未指定请求沿用厂商协议默认值 |
| GLM-5.4 / 5.3 / 5.3 Flash | Low、High、Max | Minimal/Low→Low；Medium/High→High；XHigh/Max→Max；无独立关闭档 |
| GLM-5.2 普通 API | Off、High、Max | Off/Minimal→关闭；Low/Medium→High；High→High；XHigh/Max→Max |

去重后由 `ThinkingProfile::choices` 产生菜单，不由界面另外写死。**逐型号显式映射优先于通用向下继承**：显式请求和继承都先查当前型号的映射，只有该内部档没有显式条目时才使用「向下找最近可用值，找不到取最低正档」。因此 DeepSeek / Kimi / GLM-5.4 的 Medium 直接得到 High，不退到 Low；GLM-5.2 的 Minimal 按厂商定义直接得到 Off，也不退到 High。默认值继承与故障转移不另设一套算法。

具体规则：

- 只有 Off 的模型不凭空提供正档。
- 永远思考的模型不展示 Off；操作者或旧会话显式携带 Off 时，解析到最低有效正档并报告 `LevelUnavailable`，不能发送厂商会拒绝的 `disabled` / `none`。
- 同一实际效果的别名只保留一个菜单项；优先保留有明确同义关系的内部档。例如 GLM-5.2 的 Low / Medium 都变成 High，只展示 High。
- 未指定 `think_level` 时不补字段，继续让厂商使用自己的默认值。
- 继承 `xhigh` 时，无 XHigh 而有 Max 的模型使用 Max；GLM-5.2 的 Low 继承得到 High，而非不存在的 Low。

## 5. 协议线格式

### 5.1 OpenAI Chat Completions

保留现有 `OpenAiEffort` 给只需 `reasoning_effort` 的模型；增加一个可复制的结构描述「effort + thinking 状态 + 可选 clear_thinking」，避免把三个字段拆到不同调用点。

| 模型 | 正档请求 | 关闭请求 |
|---|---|---|
| DeepSeek | `thinking: {"type":"enabled"}` + `reasoning_effort: low/high/max` | `thinking: {"type":"disabled"}`，不发送其不接受的 `reasoning_effort:none` |
| Kimi K3 系列 | 仅 `reasoning_effort: low/high/max`；不发送 `thinking` | 无关闭线格式，显式 Off 按 Low 调整 |
| MiniMax M4、M4 Highspeed、M3.1 Flash | `reasoning_effort: low/medium/high/xhigh/max`；需要显式状态时只用 `adaptive` | 无关闭线格式，显式 Off 按 Low 调整 |
| MiniMax M3 | 不提供正档 | `thinking: {"type":"disabled"}` + 已核实的 `none` 表达 |
| GLM-5.2 / 5.3 / 5.4 | `thinking: {"type":"enabled","clear_thinking":false}` + 对应 effort | GLM-5.2 使用 `thinking.type=disabled` 与已核实的 `none`；5.3 / 5.4 禁止关闭 |

本轮现役 Preset 的 OpenAI 接线均为 Chat Completions。Responses 只扩展官方明确支持的 MiniMax M4、M4 Highspeed、M3.1 Flash：使用 `reasoning.effort`，不复制 Chat 的 `thinking` body。DeepSeek、Kimi、GLM 的 Responses 新接线不在本轮范围内，保持 fail-closed；不得把 Chat 的 `thinking.type` / `clear_thinking` 未经验证塞进 Responses。

### 5.2 Anthropic Messages

把 Wire 的语义从「Claude 专属」拆成协议能力，而不是借用 Claude 模型名判断：

- Kimi K3 系列：发送 `output_config.effort=low/high/max`；不虚构 Claude 的 token budget，不发送未经官方确认的关闭字段。
- MiniMax M4、M4 Highspeed、M3.1 Flash：发送 `thinking.type=adaptive` 与 `output_config.effort`。
- MiniMax M3 Off：发送 `thinking.type=disabled`，不发送正档 effort。
- Claude 现有 `adaptive` / `enabled+budget_tokens` / `disabled` 行为保持不变。

`src/providers/protocols/anthropic/provider_policy.rs` 只为已核实的 Moonshot 开放平台与 MiniMax Anthropic 端点开放 `output_config.effort`。Kimi Code 订阅端点不因共享厂商名自动获得该能力。

### 5.3 端点闸与模型闸

- `crates/aleph-slot-api/src/ai_reasoning.rs` 与 OpenAI Provider Policy 继续回答「端点是否认识字段」。
- DeepSeek Native 打开 effort 能力；为官方 Z.AI / 智谱与 MiniMax 端点增加明确的已知分类或等价能力声明。
- `ThinkingProfile` 继续回答「这个型号接受哪些值」。已知端点不代表其中所有型号都支持 effort。
- 自定义未知端点默认不发送。显式 `ThinkingLevelMap` 是操作者对「该端点上的这个型号 / 协议组合」的授权：除了开放声明的合法档位，也开放该型号在本文定义的配套 Wire 模板。例如 GLM 映射会同时允许 `thinking.type` / `clear_thinking=false`，Kimi Anthropic 映射会允许 `output_config.effort`。它不开放任意自定义字段，也不能把 Chat 字段带到 Responses。Provider Policy 不得在最后一步把这份显式授权已经解析出的 Wire 静默删除；无映射的未知端点仍没有可选条目。

## 6. 现役目录与默认型号

以下为本次设计选择，不是对用户既有配置的迁移声明：

| Preset | 新默认 | Aux | 回退顺序原则 |
|---|---|---|---|
| DeepSeek | `deepseek-flash` | 同默认 | `deepseek-v4-pro`，不再把旧默认拼写放在新默认之前 |
| Moonshot Anthropic / OpenAI / CN | `kimi-k3.1-pro` | 保留较低成本 `kimi-k2.6` | K3.1 Highspeed → K3 → K2.7 Code → K2.6 → 既有旧档 |
| MiniMax Anthropic / OpenAI | `MiniMax-M4` | `MiniMax-M3.1-Flash` | M4 Highspeed → M3.1 Flash → M3 → M2.7 系列 |
| Zhipu GLM / Z.AI | 各端点官方拼写的 GLM-5.4 | GLM-5.3 Flash | GLM-5.3 Flash → GLM-5.2 → GLM-4.7 |

Kimi Code 订阅 Preset 的 `k3` / `k3-256k` 默认与回退不因开放平台发布 K3.1 而改写。既有用户配置里的旧模型 ID 原样保留；只有 Aleph 策展的默认和推荐回退更新。

### 目录数据规则

- 在 `capabilities.rs` 中把新型号放在宽泛家族前缀之前，逐项核实上下文、最大输出和视觉能力。
- K3.1 官方给出 1,048,576 上下文，`max_completion_tokens` 默认 131,072、最大 1,048,576；目录记录最大值，不能把默认值误写成最大值。
- GLM-5.4 官方给出 1M 上下文、128K 最大输出及图像输入；MiniMax M4 / M3.1 Flash 为 1M 多模态型号。实施时以对应官方模型页复核精确数值。
- 在 `pricing.rs` 中分别录入普通与 Highspeed 型号。无法从第一方价格表提取的值保持 Unknown，不以普通型号价格代替。
- K3.1 官方说明不按上下文长度分档；不得添加虚构的长上下文 tier。Batch、缓存写入等独立计费不混入标准在线输入/输出单价。
- Lifecycle 只记录有第一方退役证据的条目。K3、M3、GLM-5.2 成为上一代不等于已经退役。
- 同步更新既有 Drift 守卫，使默认、回退、能力、价格和生命周期一起接受检查。

## 7. 主要改动位置

- `src/providers/model_catalog/thinking.rs`：四家型号矩阵、协议 Wire、去重与 Off 调整。
- `src/providers/model_catalog/thinking/tests.rs`：每型号、协议、继承和输出边界测试。
- `src/providers/protocols/openai_common/reasoning_effort.rs`：保留共同解析入口，淘汰重复且不完整的旧 K3 映射职责。
- `src/providers/protocols/openai_chat/adapter.rs`、`src/providers/responses/shared.rs`：按协议序列化新 Wire。
- `src/providers/protocols/anthropic/{adapter,proto_impl,provider_policy}.rs`：Kimi / MiniMax 的 effort 与 adaptive/disabled 形状。
- `crates/aleph-slot-api/src/ai_reasoning.rs` 与 OpenAI Provider Policy：已核实端点能力。
- `src/providers/presets/registry.rs`、`model_catalog/capabilities.rs`、`pricing.rs`、`model_catalog/lifecycle.rs`：现役目录。
- `docs/reference/THINKING_LEVELS.md`、`MODEL_CATALOG.md`：更新实际契约，不保留「K3 只有 OpenAI 支持」等过期描述。

不新增模型注册表、UI 业务状态或第二套档位解析器。

## 8. 验证与验收

### 自动测试

1. **解析矩阵**：上述每个型号逐一断言有效菜单和所有内部档的实际映射；覆盖旧配置 Off / XHigh 继承。
2. **请求形状**：Chat、Responses、Anthropic 分别断言精确 JSON；重点覆盖 DeepSeek Off、Kimi 不发送 `thinking`、MiniMax M4 与 M3.1 Flash 的 adaptive+effort、GLM `clear_thinking=false`。Responses 只验收 MiniMax 的 `reasoning.effort`，并断言 DeepSeek / Kimi / GLM 不获得新 Responses 字段。
3. **关闭与未指定**：永远思考型号的 Off 有调整原因；M3 正档 Unsupported；未指定不补字段。
4. **端点边界**：官方端点通过，未知兼容端点不发送；显式映射只开放声明的合法值。
5. **去重与双端投影**：Core choices 只含有效档；现有 Panel / TUI 共享投影和「生效」提示测试继续通过。
6. **目录 Drift**：默认与回退不含退役 ID；新 ID 命中正确能力、价格与生命周期，不被宽泛前缀遮蔽。
7. **回归**：OpenAI、Claude、Gemini 既有解析和协议测试不变。

按仓库路由运行相关 `alephcore` / `aleph-slot-api` 测试、`just check-chat-actions`、格式与 lint；涉及共享菜单投影时运行对应 `shared-ui-logic` 测试。

### 真实验证边界

有可用凭据且用户另授权付费请求时，才对每家当前默认型号做最小请求，记录实际 HTTP 接受情况和返回的 reasoning 形态。没有该授权时，交付结论必须写「官方文档 + 精确序列化测试已验证，真实厂商 E2E 未运行」，不能把单元测试写成兼容性实测。

## 9. 证据来源

- DeepSeek Thinking Mode：https://api-docs.deepseek.com/guides/thinking_mode/
- Kimi Thinking Models：https://platform.kimi.ai/docs/guide/use-thinking-models
- Kimi Models / K3.1：https://platform.kimi.ai/docs/api/models-overview 、https://platform.kimi.ai/docs/guide/kimi-k3-1-pro-quickstart
- Kimi Anthropic Messages：https://platform.kimi.ai/docs/api/messages
- MiniMax Text Generation / Model Matrix：https://platform.minimax.io/docs/guides/text-generation 、https://platform.minimax.io/docs/guides/text-models-matrix
- MiniMax Model List：https://platform.minimax.io/docs/faq/models
- GLM Deep Thinking：https://docs.z.ai/guides/capabilities/thinking
- GLM-5.4：https://docs.z.ai/guides/llm/glm-5.4

## 10. 留给实施者的决定

- 新 Wire 的具体 Rust 命名和模块内拆分，以保持现有代码清晰为准，不改变本文语义。
- 为控制测试文件规模，可按协议或厂商拆测试模块，但不得复制第二份映射表。
- 官方价格页若只能在浏览器动态渲染，实施者可用浏览器读取第一方表格；仍无法核实则保留 Unknown。
- 默认型号真实可用性若与官方准入条件冲突，记录证据并回到用户处调整默认值；不得悄悄改回旧型号。
