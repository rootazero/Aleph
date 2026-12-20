# 国内厂商思考档位与现役目录实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 修正 DeepSeek、Kimi、MiniMax、GLM 的思考档位与实际请求格式，并把四家 Preset 的默认及回退型号更新到官方现役目录。

**Architecture:** 继续由 `ThinkingProfile` 统一解析档位，新增少量结构化 Wire 类型表达「effort + thinking 开关」和「仅 output_config / adaptive + output_config」。OpenAI Chat、OpenAI Responses、Anthropic 各自序列化，Preset、Capabilities、Pricing、Lifecycle 仍通过 `ModelRecord::resolve` 汇合，不增加客户端菜单或第二份目录。

**Tech Stack:** Rust、serde_json、Cargo、Aleph Preset/Model Catalog、Just、现有 Python 双端验证脚本。

**Spec:** `docs/superpowers/specs/2026-12-19-domestic-thinking-catalog-design.md`

## Global Constraints

- 保留 `off/minimal/low/medium/high/xhigh/max` 内部语义；逐型号显式映射优先于通用向下继承。
- 不发送 vendor-default；未提供 `think_level` 时不新增思考字段。
- 不显式关闭 K3/K3.1、M4/M4 Highspeed/M3.1 Flash、GLM-5.4/5.3 的思考；Off 调整到最低有效档。
- Responses 只扩展 MiniMax 的 `reasoning.effort`，不得复制 Chat 的 `thinking` 对象。
- 未知端点默认 fail-closed；显式 `ThinkingLevelMap` 授权该型号对应的完整 Wire 模板。
- 不迁移既有配置，不改变 Kimi Code 默认；未核实价格保持 Unknown，禁止继承旧型号前缀价格。
- 代码注释使用英文，文档使用中文；不新增产品依赖。

## Review Focus

- **强制思考型号的 Off：** 用户选择 Off 时不得发出会触发 400 的 `disabled/none`，Task 1 的 `forced_thinking_models_adjust_off_to_low` 与 Task 2/3 的请求测试共同固定。
- **Responses 字段串线：** DeepSeek/GLM 的 `thinking.type`、`clear_thinking` 不得进入 Responses，Task 1 的 `responses_matrix_is_narrower_than_chat` 和 Task 2 的 Responses 测试固定。
- **未知端点与显式授权：** 无映射时没有可选档；有映射时完整 Wire 不得被 Provider Policy 最后删除，Task 1、2、3 各测一层。
- **前缀误认与错误定价：** `kimi-k3.1` 不得继承 `kimi-k3` 价格，M4/GLM-5.4 不得继承旧档价格；Task 4 的 `new_models_do_not_inherit_legacy_prices` 固定。
- **默认、继承与故障转移：** 新默认和回退模型必须走同一 Profile，且未指定档位保持省略；Task 4 的 Preset Drift 与 Task 5 的双端验证固定。

---

### Task 1: 统一型号矩阵、Wire 类型与端点授权

**Files:**
- Modify: `src/providers/model_catalog/thinking.rs`
- Test: `src/providers/model_catalog/thinking/tests.rs`
- Modify: `src/providers/protocols/openai_common/reasoning_effort.rs`
- Modify: `crates/aleph-slot-api/src/ai_reasoning.rs`
- Modify: `src/providers/protocols/openai_common/provider_policy.rs`
- Modify: `src/providers/protocols/anthropic/provider_policy.rs`

**Interfaces:**
- Produces: `OpenAiThinkingState::{Enabled, Disabled}`。
- Produces: `OpenAiThinking { effort: Option<&'static str>, state: OpenAiThinkingState, clear_thinking: Option<bool> }`。
- Produces: `ThinkingWire::{OpenAiThinking(OpenAiThinking), AnthropicEffort(&'static str), AnthropicAdaptiveEffort(&'static str)}`；既有变体保持原义。
- Produces: `EndpointClass::{MiniMaxNative, ZaiNative}`，由官方 host 检测；四类官方端点允许相应 reasoning effort。
- Consumes: 既有 `ThinkingProfile::{choices,resolve}`、`ThinkingLevelMap`、`ProviderConfig`。

- [x] **Step 1: 写失败的全矩阵测试**

在 `thinking/tests.rs` 增加 `profile_at(protocol, model, base_url)` 辅助函数及以下测试，断言精确 `choices` 和 `resolve(...).wire`：

- `deepseek_flash_chat_matrix`：`[Off, Low, High, Max]`；Medium→High，XHigh→Max；Off 为 `OpenAiThinking { effort: None, state: Disabled, clear_thinking: None }`。
- `kimi_k31_chat_matrix`：K3.1 Pro/Highspeed 均为 `[Low, High, Max]`，Medium→High，XHigh→Max，不发送 none。
- `minimax_openai_matrix`：M4/M4 Highspeed/M3.1 Flash 为 `[Low, Medium, High, XHigh, Max]`；M3 仅为 `[Off]`，所有正档 Unsupported，Off 为 disabled+none。
- `glm_chat_matrix`：5.4/5.3/5.3 Flash 为 `[Low, High, Max]`，Medium→High，XHigh→Max，正档带 `clear_thinking=false`；5.2 为 `[Off, High, Max]`，Low/Medium→High，Minimal→Off，XHigh→Max，Off 为 disabled+none。
- `anthropic_kimi_minimax_matrix`：K3.1 为 `AnthropicEffort(low/high/max)`；M4 与 M3.1 Flash 为 `AnthropicAdaptiveEffort` 五档；M3 仅 Off，所有正档 Unsupported。
- `forced_thinking_models_adjust_off_to_low`：K3.1、M4、M3.1 Flash、GLM-5.4 的 Off 均解析为 Low，不是 disabled/none。
- `responses_matrix_is_narrower_than_chat`：M4 系列保留五档 `OpenAiEffort`；DeepSeek、Kimi、GLM 在 `openai-responses` 下无新增可选档。
- `unknown_endpoint_requires_explicit_map_but_map_grants_full_wire`：无映射为空；GLM High 显式映射产生 enabled+`clear_thinking=false`，Kimi Anthropic 映射产生 `AnthropicEffort`。
- 保留并运行现有 OpenAI/Claude/Gemini 测试，防止通用矩阵回归。

- [x] **Step 2: 运行测试并确认 RED**

Run: `cargo test -p alephcore --lib providers::model_catalog::thinking::tests -- --nocapture`

Expected: 新 Wire 类型/矩阵尚未实现而编译失败，或新矩阵断言失败；既有测试不得被删除来消除失败。

- [x] **Step 3: 实现矩阵和官方端点闸**

在 `thinking.rs` 增加上述 Copy/Debug/Eq 类型，并按 Spec 第 4 节建立逐型号映射；显式映射先查，缺失时才走通用继承。OpenAI Responses 单独保留 OpenAI 既有行为和 MiniMax M4、M4 Highspeed、M3.1 Flash 的 effort，不给其他三家生成 Chat Wire。

在 `ai_reasoning.rs` 检测 `api.minimax.io`、`api.minimaxi.com`、`api.z.ai`、`open.bigmodel.cn`；在 OpenAI Provider Policy 中为 DeepSeek/MiniMax/Zai 官方端点开放 effort，其他字段仍按既有保守能力处理。在 Anthropic Provider Policy 中仅为官方 Moonshot/MiniMax Anthropic 端点开放 `output_config.effort`，不把该能力授予所有 Custom 端点。

- [x] **Step 4: 运行矩阵与 Policy 测试**

Run: `cargo test -p alephcore --lib providers::model_catalog::thinking::tests`

Run: `cargo test -p alephcore --lib providers::protocols::openai_common::provider_policy`

Run: `cargo test -p alephcore --lib providers::protocols::anthropic::provider_policy`

Expected: 全部 PASS；未知端点无映射仍为空，OpenAI/Claude/Gemini 原测试保持通过。

- [x] **Step 5: 提交**

```bash
git add src/providers/model_catalog/thinking.rs src/providers/model_catalog/thinking/tests.rs src/providers/protocols/openai_common/reasoning_effort.rs crates/aleph-slot-api/src/ai_reasoning.rs src/providers/protocols/openai_common/provider_policy.rs src/providers/protocols/anthropic/provider_policy.rs
git commit -m "fix(providers): 统一国内模型思考矩阵与端点授权"
```

---

### Task 2: 序列化 OpenAI Chat 与 Responses 请求

**Files:**
- Modify: `src/providers/protocols/openai_common/reasoning_effort.rs`
- Modify: `src/providers/protocols/openai_chat/adapter.rs`
- Test: `src/providers/protocols/openai_chat/tests.rs`
- Modify: `src/providers/responses/shared.rs`

**Interfaces:**
- Consumes: Task 1 的 `ThinkingWire`、`OpenAiThinking` 和 Profile。
- Produces: `pub(crate) fn request_wire(protocol: &str, config: &ProviderConfig, model: &str, level: Option<ThinkLevel>) -> Option<ThinkingWire>`。
- Keeps: `request_effort(...) -> Option<&'static str>` 供 Responses 使用，但只接受 `OpenAiEffort`，并解析 `openai-responses`。

- [x] **Step 1: 写失败的精确 JSON 测试**

在 Chat 测试中构造最终 request body，断言：

- DeepSeek Off：`thinking.type=disabled` 且无 `reasoning_effort`；Low：`enabled`+`reasoning_effort=low`；Medium：实际 `high`。
- GLM-5.4 High：`thinking.type=enabled`、`clear_thinking=false`、`reasoning_effort=high`。
- Kimi K3.1 High：只有 `reasoning_effort=high`，没有 `thinking`。
- MiniMax M4 XHigh：只有 `reasoning_effort=xhigh`，Off 最终为 low。
- MiniMax M3 Off：`thinking.type=disabled` 且 `reasoning_effort=none`；正档报错而不发请求。
- GLM-5.2 Off：`thinking.type=disabled` 且 `reasoning_effort=none`。
- 无 `think_level`：四家都没有新增字段。
- 未知端点无映射无字段；显式 GLM 映射保留完整 thinking 对象。
- Responses：MiniMax M4 产生 `reasoning.effort=max`；DeepSeek/GLM 不产生 `reasoning.effort`、`thinking` 或 `clear_thinking`。

- [x] **Step 2: 运行测试并确认 RED**

Run: `cargo test -p alephcore --lib providers::protocols::openai_chat::tests -- --nocapture`

Run: `cargo test -p alephcore --lib providers::responses::shared -- --nocapture`

Expected: Chat 新断言因只写 `reasoning_effort` 或未写 thinking 而失败；Responses 的协议隔离断言失败。实际 RED 中 MiniMax M4 已通过，Kimi K3.1 错发 `reasoning.effort=max`。

- [x] **Step 3: 实现协议分别序列化**

实现 `request_wire`。Chat 对 `OpenAiEffort` 保持原行为；对 `OpenAiThinking` 写入 `thinking.type`、可选 `clear_thinking` 和可选 `reasoning_effort`，DeepSeek Off 省略 effort，MiniMax M3 和 GLM-5.2 Off 明确发送 `reasoning_effort=none`。Responses 继续通过 `ReasoningConfig` 只写 effort/summary，不接收 `OpenAiThinking`。

- [x] **Step 4: 运行 OpenAI 协议测试**

Run: `cargo test -p alephcore --lib providers::protocols::openai_chat`

Run: `cargo test -p alephcore --lib providers::protocols::openai_common`

Run: `cargo test -p alephcore --lib providers::responses`

Expected: 全部 PASS；OpenAI 既有请求快照不变。

- [x] **Step 5: 提交**

```bash
git add src/providers/protocols/openai_common/reasoning_effort.rs src/providers/protocols/openai_chat/adapter.rs src/providers/protocols/openai_chat/tests.rs src/providers/responses/shared.rs
git commit -m "fix(providers): 按协议序列化国内模型思考参数"
```

---

### Task 3: 序列化 Anthropic effort 与 adaptive 请求

**Files:**
- Modify: `src/providers/protocols/anthropic/adapter.rs`
- Test: `src/providers/protocols/anthropic/adapter_tests/adaptive.rs`
- Test: `src/providers/protocols/anthropic/adapter_tests/basic.rs`
- Modify: `src/providers/protocols/anthropic/provider_policy.rs`

**Interfaces:**
- Consumes: `AnthropicEffort` 表示只写 `output_config.effort`；`AnthropicAdaptiveEffort` 表示 `thinking.type=adaptive` + `output_config.effort`。
- Consumes: 既有 `ClaudeDisabled` 可复用于 MiniMax M3 Off；`ClaudeAdaptive` 继续保留 Claude 的 `display=summarized` 行为。

- [x] **Step 1: 写失败的 Anthropic 请求测试**

断言最终 JSON：

- Kimi K3.1 Low/High/Max 只有 `output_config.effort`，没有 `thinking`；Off 最终 effort=low。
- MiniMax M4 与 M3.1 Flash 为 `thinking.type=adaptive` + 五档 effort，且无 Claude 专用 `display=summarized`；Off 最终为 low。
- MiniMax M3 Off 为 disabled 且无 `output_config.effort`；所有正档 Unsupported，不得构造 adaptive 请求。
- 未指定档位省略新字段。
- 未知端点无映射无字段；显式 Kimi/MiniMax 映射解析出的 `output_config` 经 `policy.apply` 后仍存在。
- Claude adaptive/budget/disabled 原断言保持通过。

- [x] **Step 2: 运行测试并确认 RED**

Run: `cargo test -p alephcore --lib providers::protocols::anthropic::adapter_tests -- --nocapture`

Expected: 新 Kimi/MiniMax 断言失败，既有 Claude 测试保持可运行。

- [x] **Step 3: 实现 Anthropic Wire 分支并移除最后一步的重复裁决**

在 adapter 中分别处理 `AnthropicEffort` 和 `AnthropicAdaptiveEffort`。请求字段只能由已解析 Profile 产生；Provider Policy 不再把显式映射已授权的 `output_config` 静默删除。未知端点无映射仍由 Task 1 的空 Profile 保证不发送。仅当菜单非空且 `effective` 为空时拒绝请求，保留 Claude 预算模型显式 Off 的合法省略行为。

- [x] **Step 4: 运行 Anthropic 全组测试**

Run: `cargo test -p alephcore --lib providers::protocols::anthropic`

Expected: 全部 PASS，包括 thinking replay、prefix stability 和 Claude adaptive 测试。

- [x] **Step 5: 提交**

```bash
git add src/providers/protocols/anthropic/adapter.rs src/providers/protocols/anthropic/adapter_tests/adaptive.rs src/providers/protocols/anthropic/adapter_tests/basic.rs src/providers/protocols/anthropic/provider_policy.rs
git commit -m "fix(providers): 接通 Kimi 与 MiniMax Anthropic 思考参数"
```

---

### Task 4: 更新现役 Preset、能力、价格边界与 Drift 守卫

**Files:**
- Modify: `src/providers/presets/registry.rs`
- Test: `src/providers/presets/tests.rs`
- Modify: `src/providers/model_catalog/capabilities.rs`
- 核对 `src/providers/model_catalog/record.rs`，已复用计价入口，无需修改。
- 核对 `src/providers/model_catalog/lifecycle.rs`，无新增退役证据，无需修改。
- Modify: `src/pricing.rs`
- Test: `src/providers/model_catalog/drift_tests.rs`

**Interfaces:**
- Consumes: 既有 `ProviderPreset`、`CAPABILITY_TABLE`、`ModelRecord::resolve`、`lookup_rates`。
- Produces: 私有 `UNPRICED_MODEL_PREFIXES`，在 `lookup_rates` 直接返回 None，阻止新型号落入旧前缀价格；不是配额模型列表。

- [x] **Step 1: 写失败的目录与价格测试**

在 Drift/record/pricing 测试中固定：

- DeepSeek 默认及 Aux 为 `deepseek-flash`，回退为 `deepseek-flash → deepseek-v4-pro`，不再包含旧默认 `deepseek-v4-flash`。
- Moonshot Anthropic/OpenAI/CN 默认 `kimi-k3.1-pro`，回退依次含 Highspeed、K3、K2.7 Code、K2.6；Aux 保持 `kimi-k2.6`，Kimi Code 默认不变。
- MiniMax 默认 `MiniMax-M4`、Aux `MiniMax-M3.1-Flash`，回退含 M4 Highspeed、M3.1 Flash、M3、M2.7。
- Zhipu 默认 `GLM-5.4`、Aux `GLM-5.3-Flash`，Z.AI 使用对应小写型号，回退为 5.4 → 5.3 Flash → 5.2 → 4.7。
- K3.1：1,048,576 context、1,048,576 max output、vision/tools/reasoning=true。
- M4/M4 Highspeed：1,000,000 context、256,000 max output；M3.1 Flash：1,000,000 context、512,000 max output；三者支持图像/tools/reasoning。
- GLM-5.4/5.3/5.3 Flash：1,000,000 context、128,000 max output，vision/tools/reasoning=true。
- `new_models_do_not_inherit_legacy_prices`：`kimi-k3.1-pro(-highspeed)`、`minimax-m4*`、`minimax-m3.1-flash`、`glm-5.4`、`glm-5.3*` 的 `rate_card` 与 `ModelRecord.cost` 均为 None；旧 K3/M3/GLM-5.2 价格不变。

- [x] **Step 2: 运行测试并确认 RED**

Run: `cargo test -p alephcore --lib providers::model_catalog::drift_tests -- --nocapture`

Run: `cargo test -p alephcore --lib pricing::tests::new_models_do_not_inherit_legacy_prices -- --exact --nocapture`

Expected: 新默认/能力断言失败；K3.1、M4、GLM-5.4 至少一项暴露旧前缀错误定价。

- [x] **Step 3: 更新预设、能力与价格并保持旧配置兼容**

按上述精确值更新 Preset 与能力表；保留旧型号为回退，不写配置迁移。给新型号增加精确的 unpriced 前缀短路，防止 vendor-inferred 第二遍重新定价。仅在已有官方退役证据时调整 Lifecycle 文本/ successor，不把仍提供回退的 K3、M3、GLM-5.2 标为退役。

- [x] **Step 4: 运行目录、价格和 Preset 测试**

Run: `cargo test -p alephcore --lib providers::model_catalog`

Run: `cargo test -p alephcore --lib pricing`

Run: `cargo test -p alephcore --lib providers::presets`

Expected: 全部 PASS；所有默认和回退型号均有能力与生命周期记录，新价格保持 Unknown。

- [x] **Step 5: 提交**

```bash
git add src/providers/presets/registry.rs src/providers/presets/tests.rs src/providers/model_catalog/capabilities.rs src/pricing.rs src/providers/model_catalog/drift_tests.rs
git commit -m "feat(providers): 更新国内厂商现役型号目录"
```

---

### Task 5: 更新契约文档并执行整体验证

**2026-12-20 执行记录**　勾选表示已执行。全仓验证未通过。实际契约见[思考档位](../../reference/THINKING_LEVELS.md)与[预设和计价](../../reference/MODEL_CATALOG.md#54-国内厂商预设与计价)。

- `just check`、`just check-chat-actions`、脚本 `--help` 和 `git diff --check` 通过。共享 UI 测试 438 项通过、1 项忽略，`aleph-slot-api` 402 项通过、2 项忽略。目录、协议、预设和计价定向测试 743 项通过。
- 全仓格式检查在分支未改的 7 个文件报告差异，分支改动的 17 个 Rust 文件单独检查通过。`just clippy` 在未改的 `shared/protocol/src/loop_wakeups.rs:175` 报 `clippy::large_enum_variant`。
- `just test` 在 `sessions_send_inside_the_harness_spawn_carries_the_requests_origin` 栈溢出中止。同一测试二进制设 `RUST_MIN_STACK=16777216` 补跑，原用例通过，合计 22,613 项通过、32 项失败、46 项忽略。精确复跑 32 项后仍有 28 项失败。这 28 项均在 `providers` 和 `pricing` 之外。
- 基线 `accdefe78a` 复现了全部 28 项稳定失败、相同的 7 个文件格式差异和上述 Clippy 诊断，未发现分支新增的稳定回归。其余 4 项在两边精确复跑均通过，间歇性失败原因未确定。
- 最终修复 `c3affbbb62ff` 保留精确声明优先级。缺档时按去重后的有效正档继承，自定义 MiniMax M4 菜单为 `[High, Max]` 时，Minimal 取 High。Core、Chat、Responses 和 Anthropic 的 4 项定向回归测试均通过。设置 16 MiB 线程栈后，扩大范围的 1,092 项测试全部通过，已含这 4 项。修复后未重跑全仓测试。
- 本轮核对设计中的官方文档依据与精确序列化测试。真实供应商 E2E 和双端实跑均未执行。

**Files:**
- Modify: `docs/reference/THINKING_LEVELS.md`
- Modify: `docs/reference/MODEL_CATALOG.md`
- Modify: `docs/superpowers/plans/2026-12-19-domestic-thinking-catalog.md`

**Interfaces:**
- Consumes: Tasks 1–4 的实际代码和测试结果。
- Produces: 与实现一致的四厂商档位表、协议字段表、现役默认/回退目录和验证边界。

- [x] **Step 1: 更新文档中的实际行为**

记录逐型号去重菜单、显式映射优先级、强制思考 Off 调整、Chat/Responses/Anthropic 字段差异、未知端点授权和 unpriced 边界。不得声称已做未执行的真实供应商请求。

- [x] **Step 2: 运行格式、编译和核心测试**

Run: `cargo fmt --all -- --check`

Run: `just check`

Run: `just test`

Expected: 全部 PASS；若既有无关测试失败，保留失败原文并区分基线问题，不跳过本次相关测试。

- [x] **Step 3: 运行静态与双端契约检查**

Run: `just clippy`

Run: `just check-chat-actions`

Run: `python3 qa/thinking_dual.py --help`

Run: `cargo test -p shared-ui-logic`

Expected: 静态检查、接线检查和共享 UI 逻辑测试 PASS，脚本入口可运行。`qa/thinking_dual.py --help` 只检查命令入口。脚本的 `server output` 模式使用隔离配置与回环模拟服务，本轮未运行。真实供应商验证另需授权及凭据，本轮未发起付费请求。

- [x] **Step 4: 自查 Spec 覆盖和最终 diff**

逐项核对 Spec 第 2–7 节；检查 `git diff --check`、`git status --short` 和提交列表，确认没有客户端另写菜单、没有配置迁移、没有误改 Kimi Code 默认、没有把 Unknown 价格填成旧价。

- [x] **Step 5: 提交文档和计划勾选状态**

```bash
git add docs/reference/THINKING_LEVELS.md docs/reference/MODEL_CATALOG.md docs/superpowers/plans/2026-12-19-domestic-thinking-catalog.md
git commit -m "docs: 记录国内模型思考契约与验证边界"
```
