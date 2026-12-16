# 思考档位

2026-12-16 · 设计草案 · `codex/thinking-level` · `0ab30f43a6`

## 目标与已选交互

让 Panel 桌面、Web 和 TUI 用户在聊天时控制推理成本。用户选定聊天区 A 浮动列表，取消设置页入口。模型显式支持才显示 xhigh、max。交互对话初始默认 medium，后台、定时、内部辅助调用沿用原策略。以下具体实现取舍为设计建议。


## 方案

|方案|取舍|
|---|---|
|各协议分别增加一档|改动小，菜单与请求容易分叉|
|推荐 Core 统一解析|复用已有模型与会话设施，菜单、状态、请求共享规则|
|独立策略服务|可热替换，增加生命周期和每次请求协调成本|

pi 的 `packages/ai/src/models.ts` 与 `packages/coding-agent/src/core/agent-session.ts` 分开处理可用档位和默认偏好。Aleph 复用该思路，保留原始会话意图以跨模型恢复。Panel 的横向分段方案占用输入区，已弃用。原型中的两种设置控件均不实施。


## 用户操作

- 沿用 `interfaces/panel/modules/chat/ReasoningPicker.tsx` 及 `Chat.tsx`。在输入区显示「推理 · 有效档位」。浮层区分键盘光标、当前勾选和默认标识，给出本地化说明。仅明确预算模型展示实际预算。没有可调档时隐藏控件，保留偏好。若意图被调整，状态显示意图、结果及原因，默认值不可选时仍显示在「跟随默认」中。
- Panel 和 TUI 统一使用 `/thinking` 打开 A 列表。`/thinking <level>` 去除首尾空白、忽略档位大小写，精确匹配当前可选档位，成功后只改会话。错误时列出实际可选值，不写状态、不把命令发送给模型。按当前模型能力补全参数。保留 `/think` 兼容别名及旧参数，帮助与补全主推 `/thinking`。依据 pi 的 `core/slash-commands.ts`、`interactive-mode.ts::handleThinkingCommand` 和 `core/keybindings.ts`。
- 点击行或 Enter 通过 `sessions.patch` 只保存当前会话。选择「跟随默认」清除覆盖。点击「设为默认」或 Ctrl+S 同时应用高亮档位并保存为默认，成功后关闭列表。原先跟随默认的会话继续跟随，已有覆盖时更新覆盖。其他未覆盖会话从下一轮起跟随。Esc 或 Ctrl+C 取消未提交选择，禁止触发全局中断或退出。
- Shift+Tab 仅在空闲且可操作的聊天编辑区循环有效档位，最后一项回到第一项。保留终端模块、输入法组合、其他弹层和普通页面焦点导航。浮层支持方向键、焦点返回和读屏。提交中禁止重复写，失败保留已确认值并显示错误。切换会话或模型后丢弃过期结果。


## 状态和权限

1. `crates/aleph-slot-api/src/ai.rs` 为七档唯一标识来源。新增 Max，保留旧数字和其他别名。旧代码把 max 归为 high。已规范化的 high 永不升级。检查原始存储，旧版未规范化的 max 在读取旧格式时保持 high，用版本化写入区分新 max。新命令 max 明确代表独立档。不得通过改变 Rust Default 改写内部调用。
2. `src/gateway/execution_engine/turn_thinking.rs` 由请求 > 会话扩展为请求 > 会话 > 已保存的交互默认 > medium。后两项只在 Core 确认的交互根调用生效，沿用既有显式请求与会话的校验和持久化规则。按调用来源分类，未知来源保持原样。一次运行冻结意图，切换或故障转移时按实际目标重新解析。无效输入报错。未指定、off 和不支持分开表达。
3. 建议默认偏好按认证主体跨会话持久化，同一主体跨通道共享。使用 Core 受控持久化和已有身份绑定，禁止客户端指定其他主体，未能确认身份时不可写共享默认。复用既有会话访问校验和 Capability 授权。Ctrl+S 由 Core 统一校验两项写权限和版本，作为一个操作提交。失败时不留下部分变更，服务端确认后刷新。不同主体不互相影响。
4. 对外通过现有 运行时资源与 Capability 契约暴露当前会话解析结果和默认偏好读写。Core 依据真实模型、协议、端点与授权返回可选项、来源、意图、有效档、调整原因、可写权限和版本。写入携带预期版本与模型上下文，陈旧时拒绝并重读。Desktop IPC 和 Gateway 共享处理器，桌面本地不依赖网络。旧 `config.get_tool_permissions` 保持兼容静态词表，旧客户端不自动接收未知枚举。禁止把 provider `thinking_level` 当作用户默认。


## 模型映射

`src/providers/model_catalog/` 与已有 `ThinkingLevelMap` 提供能力信息。一个纯 Rust 解析器输出类型化协议参数和调整原因。端点硬限制优先，其次为经校验的模型声明、精确型号规则、保守回退。未知兼容端点不猜测支持，保留既有显式配置。旧协议的其他供应商行为用回归测试锁定。菜单仅保留有不同实际效果的档位。不可选的历史或跨模型意图向下取最近支持档，没有更低档时取最低档并提示。禁止将不能关闭标成已关闭。


|意图|OpenAI|Claude 自适应|Claude 预算|Gemini 档位|Gemini 预算|
|---|---|---|---|---|---|
|off|none|可关闭时禁用|省略|最低可用|0 或 Pro 128|
|minimal|minimal|low|1024|MINIMAL|1024|
|low|low|low|2048|LOW|2048|
|medium|medium|medium|8192|MEDIUM|8192|
|high|high|high|16384|HIGH|16384|
|xhigh|xhigh|xhigh|high|HIGH|high|
|max|max 或最高|max|允许上限|HIGH|允许上限|

表为候选映射，逐型号验证后启用。Gemini 强制推理型号隐藏 off，最低值仅作继承回退。Claude minimal 与 low 同效时保留 low。预算 max 需明确声明，受模型和请求输出限制，给回答留出空间。预算无法满足协议最小时显式报错。OpenAI Responses 用 `reasoning.effort`，Chat Completions 用 `reasoning_effort`。Claude 自适应模式配 `output_config.effort`，旧版用 `thinking.budget_tokens`。Gemini `thinkingConfig` 中 `thinkingLevel` 与 `thinkingBudget` 互斥。保留既有采样、签名重放和端点过滤约束。


参考 · [OpenAI](https://developers.openai.com/api/docs/models/gpt-5.2) · [Claude](https://platform.claude.com/docs/en/build-with-claude/effort) · [Gemini](https://ai.google.dev/gemini-api/docs/thinking)

## 双端命令与快捷键同步

用户要求 Aleph 全部斜杠命令和快捷键在 Panel、TUI 同步有效。拆成两个可独立验收的部分，先用 `/thinking` 贯通公共路径，再覆盖其他全部动作。第二部分需单独确认涉及退出等宿主行为的含义。

- 基线 `interfaces/tui/src/tui/slash.rs` 本地目录有 32 条，解析器另接受 `/compact`、`/abort`、`/resume`、`/q`、`/exit`。Panel 的 `ChatCommands.tsx` 请求 `commands.list`，`Chat.tsx` 还在本地拦截部分命令。`src/gateway/handlers/commands.rs` 按 Panel 和 Cli 分别过滤。不能用静态列表数量判断两端已经对齐。
- 汇总 Core 动态命令、插件、别名、本地分派、Panel `shell/commands.ts` 与 TUI `keys.rs` 的动作、适用上下文、参数、权限、按键及改绑。优先复用共享协议和现有命令注册。推荐同一动作标识驱动发现、帮助、补全、分派和快捷键。保持授权边界，宿主负责本地效果，不向另一端广播按键。
- 对相同权限和能力逐项比对目录与实际行为。每条命令和别名覆盖发现、参数、调用结果和错误，每个快捷键验证焦点、冲突、取消、改绑和恢复。加入自动检查，新增单端动作必须暴露差异。宿主保留键、终端无法区分的组合与无对应界面的动作需逐项列明并验证替代入口，不计为已同步。

## 审阅后明确的实施边界

- 两部分均在本次范围内。`/thinking` 由 Core 登记，两端复用目录，选择器由客户端打开。Shift+Tab 仅轮换有效档位，不经过「跟随默认」。
- 在受信聊天提交入口标记交互根调用，经内部类型传递到 `RunRequest`。禁止从任意客户端 `metadata` 推断，子调用不继承。离线 IPC 沿用已认证本机身份，缺少身份时明确拒绝保存，不退化为机器共享设置。
- `session/db_handlers/modify.rs` 仅验证元数据中的原始字符串，旧 `identity_meta.custom.think_level` 可能直接为 `max`。在存储边界区分版本，测试原始字符串、已归一化值、数字别名及重复迁移。
- 模型上限和声明集中在模型目录，预算候选值集中在解析器。以官方型号约束、夹具和本地请求捕获验收，单列未实测的厂商端点，不使用未经授权的付费调用。
- 宿主动作建议只影响发起操作的客户端，例如 `/quit` 退出 TUI 或关闭当前 Panel 客户端，Web 无法关闭标签页时断开当前客户端并提供重连。保护未保存内容，不关闭共享 Core 或其他客户端。

## 验收和清理

先连通现有会话、模型、协议、选择器，再扩展默认偏好和快捷键。删除被替代的模型判断、重复分派和失效文案。由实施者确定内部类型、存储迁移细节和资源命名。无设置页改动、无独立策略进程、无每次请求新增磁盘读取。

测试七档请求体、过滤与预算边界、旧 max、故障转移、重启、并发写、权限隔离和非交互不变。并行启动 Desktop IPC 和 Gateway，验证两端读写一致、断网本地可用、真实请求捕获。检查 Panel 宽窄布局、键盘和 TUI。记录基线与改后耗时及失败。校对 `docs/reference/FEATURE_LOCATOR.md` 中无全局默认的旧说明及 Gemini 字段描述，更新关联参考，按路径提交。
