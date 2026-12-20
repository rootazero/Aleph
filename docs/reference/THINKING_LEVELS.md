# 思考档位与双端动作

Panel 和 TUI 在聊天区输入 `/thinking` 打开浮动列表。输入 `/thinking high` 只改当前会话。档位名忽略首尾空白和大小写，必须出现在当前模型的可选项中。参数无效时，客户端列出可选值，保留原状态，命令不会发给模型。

## 选择、保存与取消

| 操作 | 效果 |
|---|---|
| 方向键 | 移动光标。当前勾选和已保存默认值各有标记。 |
| 点击档位或按 Enter | 通过 `sessions.patch` 设置当前会话覆盖。 |
| 选择「跟随默认」 | 清除会话覆盖。默认档在当前模型不可选时，仍保留原意图。 |
| 点击「设为默认」或按 Ctrl+S | 通过 `thinking.set` 保存高亮档位。原本跟随默认的会话继续跟随，已有覆盖的当前会话同时更新覆盖。其他跟随会话从下一轮使用新值。 |
| Esc 或 Ctrl+C | 关闭浮层，丢弃未提交选择。同一次按键不会继续取消运行或退出。 |
| Shift+Tab | 在空闲聊天编辑区循环有效档位，跳过「跟随默认」。输入法组合、其他弹层和终端面板保留各自按键语义。 |

正式版采用聊天区 A 浮层。原型的横向分段和设置页入口均未采用。没有可调档时隐藏选择器。提交期间防止重复写入，失败保留已确认值。会话或模型改变后，客户端丢弃旧响应。没有版本或授权时不能保存共享默认。

`/think` 是兼容别名，支持旧参数，如 `/think 3` 对应 `medium`，`/think default` 清除覆盖。新客户端写入独立 `max` 时由 Core 标记 `think_level_version=2`。旧数据和旧版无版本补丁中的 `max` 仍按 `high` 解释，旧写不能沿用上次的新版本标记。已存 `high` 保持不变。参见[别名表](../../crates/aleph-slot-api/src/ai.rs)与[兼容解码](../../src/agents/thinking.rs)。

## 意图、有效档位与授权

[交互根调用](../../src/gateway/execution_engine/turn_thinking.rs)依次读取显式请求、会话覆盖、认证主体的默认值、内置 `medium`。后台、定时任务和内部辅助调用沿用原策略。客户端不能通过元数据指定另一个主体。一次运行冻结意图，每次切换模型、端点或故障转移都按实际目标重新解析。`providers.*.thinking_level` 属于供应商配置。

[Core 资源](../../src/gateway/thinking.rs)在 Desktop IPC 和 Gateway 共用[协议](../../shared/protocol/src/thinking.rs)。`thinking.get` 返回 `choices`、兼容参数 `legacy_choices`、意图 `requested`、有效档 `effective`、来源 `source`、已存默认 `default_level` 和调整原因 `reason`。`unsupported` 表示目标不支持，`level_unavailable` 表示该档不可用，`output_limit` 表示输出受限。只有预算模型返回相应的 `budgets`。旧 `config.get_tool_permissions` 中的 `think_levels` 是兼容六档静态词表，不供新选择器判断能力。

写入携带 `session_key`、`revision`、`model_key` 和 `operation`。保存默认要求同时有会话与默认写权限。Core 一次提交两项变更。并发写入、切换端点或切换模型导致版本不匹配时，拒绝旧请求并重读。默认值按已认证主体隔离。同一主体可跨通道使用，IPC 关闭网络监听后仍可用。客户端按读取结果刷新，跨端即时推送未获验证。

## 协议映射

[模型解析器](../../src/providers/model_catalog/thinking.rs)按实际协议、端点和归一后的型号生成 `ThinkingProfile`。`choices` 按 `off`、`minimal`、`low`、`medium`、`high`、`xhigh`、`max` 排序，合并线上效果相同的条目。Panel 和 TUI 共用 Core 返回的菜单。勾选保留原意图或跟随默认，调整后的行另标「生效」。

显式请求、默认继承和故障转移都先查目标型号的映射，有效的 `ThinkingLevelMap` 声明优先于内置映射。正档缺少对应条目时才向下找最近的正档，找不到就取最低正档。强制思考的型号不展示 `off`，旧会话等带来的 `off` 调到最低可用正档，返回 `level_unavailable`。只有 `off` 可用时，正档得到 `unsupported`。协议层没有收到档位时省略思考字段，保留厂商默认行为。

| 协议 | 实际字段和限制 |
|---|---|
| OpenAI | Chat Completions 使用 `reasoning_effort`，Responses 使用 `reasoning.effort`。已知端点禁止时删除字段，自定义端点可显式声明支持。 |
| Claude 自适应 | 端点须允许 `output_config.effort`。型号决定 `xhigh`、`max` 和能否关闭。 |
| Claude 预算 | 使用 `thinking.budget_tokens`，可关闭时省略 `thinking`。原生 `minimal`、`low`、`medium`、`high` 分别为 1024、2048、8192、16384。请求输出上限可进一步收紧预算。 |
| Gemini 档位 | `generationConfig.thinkingConfig.thinkingLevel`。例如 3 Pro 支持 `LOW`、`HIGH`，3.1 Pro 还支持 `MEDIUM`。 |
| Gemini 预算 | `generationConfig.thinkingConfig.thinkingBudget` 与 `thinkingLevel` 互斥。2.5 Pro 最低 128、最高 32768，不能关闭。2.5 Flash 和 Flash Lite 可用 0 关闭，最高 24576。声明预算超过型号上限时，即使输出余量充足、有效档位未变，仍返回 `output_limit`。 |

### 国内型号的有效菜单

下表列出匹配官方端点、未自定义映射时的结果。表中未列出的同名可选档保持原值。

| 型号 | 去重后的菜单 | 其他意图的生效档位 |
|---|---|---|
| `deepseek-flash`、`deepseek-v4-pro` | Off、Low、High、Max | Minimal → Low，Medium → High，XHigh → Max |
| `kimi-k3`、`kimi-k3.1-pro`、`kimi-k3.1-pro-highspeed` | Low、High、Max | Off、Minimal → Low，Medium → High，XHigh → Max |
| `MiniMax-M4`、`MiniMax-M4-Highspeed`、`MiniMax-M3.1-Flash` | Low、Medium、High、XHigh、Max | Off、Minimal → Low |
| `MiniMax-M3` | Off | 正档不支持，Chat 和 Anthropic 在发送前拒绝 |
| `GLM-5.4`、`GLM-5.3`、`GLM-5.3-Flash` | Low、High、Max | Off、Minimal → Low，Medium → High，XHigh → Max |
| `GLM-5.2` | Off、High、Max | Minimal → Off，Low、Medium → High，XHigh → Max |

### 国内型号的请求字段

下表中 Chat 指 OpenAI Chat Completions，effort 值使用生效档的小写拼写。横线表示该组合没有国内型号模板。

| 型号组 | Chat | OpenAI Responses | Anthropic Messages |
|---|---|---|---|
| DeepSeek | 正档发 `thinking.type=enabled` 和 `reasoning_effort`，Off 只发 `thinking.type=disabled` | — | — |
| Kimi K3 / K3.1 | 只发 `reasoning_effort` | — | 只发 `output_config.effort` |
| MiniMax M4 系列、M3.1 Flash | 只发 `reasoning_effort` | 发送 `reasoning.effort`，保留 `reasoning.summary=auto`，不带 Chat 的 `thinking` 或 `reasoning_effort` | `thinking.type=adaptive` 和 `output_config.effort` |
| MiniMax M3 | Off 发 `thinking.type=disabled` 和 `reasoning_effort=none` | — | Off 只发 `thinking.type=disabled` |
| GLM | 正档发 `thinking.type=enabled`、`thinking.clear_thinking=false` 和 `reasoning_effort`。仅 5.2 关闭时发 `thinking.type=disabled` 和 `reasoning_effort=none` | — | — |

已知端点须与型号和协议匹配。未知自定义端点默认无选项并省略字段；有效 `ThinkingLevelMap` 仅授权对应组合的合法值及配套字段。例如授权 GLM 的 `high` 会一起发送 `clear_thinking=false`。支持 XHigh → Max 的型号在显式授权 `max` 后可沿用该别名。映射不能添加任意字段或将 Chat 模板带到 Responses。Kimi Code 订阅端点独立于 Moonshot 开放平台，详见[目录与预设](MODEL_CATALOG.md#54-国内厂商预设与计价)。

## 动作与快捷键冲突

`commands.list` 按权限返回命令树与[动作目录](../../shared/protocol/src/chat_actions.rs)。本地命令保留名称优先，动态命令绑定来源与内部目标。插件撤销或同名替换后，旧补全、别名和改绑不能继续调用原目标。`/quit`、`/q`、`/exit` 保护未发送草稿，只退出或断开发起客户端。Web 可重连，共享服务继续运行。

`/retry` 先核对本端已接受的纯文字输入与最新历史中的会话、运行、文字和截断位置，再撤销并重发。历史中缺少附件字段本身无法证明输入完整。来源未知、带附件、总数未知或仍有运行时，保留原记录。撤销和重发是两次调用，撤销成功后重发仍可能失败。Panel 的 `/stop` 或 `/abort` 失败时保留输入。

`/tools off` 隐藏工具行，`new` 显示开始与结束，`all` 还显示中间进度，`verbose` 默认展开详情。Panel 使用已授权的工作中标记和结果读取接口，TUI 使用工具进度和完成事件。按 Ctrl+O 或改绑键可展开或折叠工具详情，工具分组一并响应。

`mod` 在 macOS Panel 表示 Command，在其他常见桌面和 TUI 表示 Ctrl。默认键与改绑按上下文处理。冲突键不能同时触发两个动作。TUI 还保留编辑、导航与弹层按键。按键被宿主截获时可用下表入口。设备动作的界面和最终效果取决于宿主。

| 按键 | 作用和限制 |
|---|---|
| F1、Ctrl+D、Ctrl+P、mod+Shift+K | 系统帮助、收藏、打印或终端丢失 Shift 时，分别用 `/help`、`/quit`、`/requests`、`/sessions`。 |
| Ctrl+O、Ctrl+End | 展开或折叠工具详情、回到底部。浏览器可能打开文件或滚动页面，可改绑。 |
| Shift+Tab、Ctrl+S | 焦点导航或终端流控可能截获。可用 `/thinking` 和列表内的保存按钮。 |
| Ctrl+C | 浮层优先。Panel 保留文本复制，TUI 空闲时清输入或连续两次退出。停止运行可用 `/stop`、`/abort`。 |
| Ctrl+J | 编辑器换行。终端与 Enter 合并时可用反斜杠加 Enter 续行。 |
| Ctrl+R、Ctrl+X | 提供方选择器刷新、问卷取消。浏览器刷新和剪切可能冲突。可用 `/providers` 和问卷取消控件。隐藏问卷仍可重开。 |
| mod+K、mod+逗号 | Panel 聚焦过滤区或打开设置，TUI 使用调色板或配置入口。可改绑或使用 `/config`。 |
| mod+1 至 mod+9 | 设备页面槽位。Web 留给浏览器切换标签页，使用可用页面菜单。 |

`/browser` 受资源发布和设备配对限制。Desktop IPC 与未配对回环不能直接申请查看授权。配对资源访问、实际画面流和宿主物理按键分别验收。命令、按键及模拟请求覆盖范围见[验收记录](../superpowers/runs/2026-12-16-thinking-level.md)。
