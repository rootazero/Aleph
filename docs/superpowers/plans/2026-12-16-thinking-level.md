# 思考档位与双端命令同步实施计划

> 执行者按任务使用 `superpowers:subagent-driven-development` 或 `superpowers:executing-plans`，逐项勾选并提交。

**目标**　在 Panel 和 TUI 用同一套命令与按键控制真实推理请求，并将一致性检查扩展到全部命令和快捷键。

**架构**　Rust Core 持有授权、偏好、动作定义与模型决策。共享协议传输可用动作及当前状态，Panel 和 TUI 接入各自已有输入系统。供应商适配器只序列化已经核准的请求策略。

**技术栈**　Rust、Serde、Tokio、SQLite 与文件会话后端、NSH TSX、Crossterm、Python 双通道夹具。

**设计**　[已批准的思考档位设计](../specs/2026-12-16-thinking-level-design.md)，基线 `729baee384`。先完成任务 1–5 的思考档位，再用任务 6–7 覆盖全部动作。两部分均须交付。

## 全局约束

- 仅在 `.worktrees/thinking-level` 的 `codex/thinking-level` 分支操作。文档使用中文，代码注释使用英文。每项先写回归，记录预期失败，修复后重跑同一命令，按路径提交。
- 交互对话默认 `medium`，`xhigh` 和 `max` 仅显式支持时提供。聊天区采用 A 浮层，设置页不增加入口。不得让模型名推断覆盖端点硬限制。
- 在任务 1 改代码前建立基线。执行 `mkdir -p graphify-out` 和 `export RUN=$(mktemp -d "$PWD/graphify-out/thinking.XXXXXXXX")`，记录 `RUN` 到验收日志。执行 `cargo build -p alephcore --bin aleph-server`，从 `cargo metadata --format-version 1 --no-deps` 的 `target_directory` 取 `debug/aleph-server` 绝对路径赋给 `SERVER`，执行 `cp "$SERVER" "$RUN/baseline-server"`。保存基线双端命令与键位源文件 `git archive 729baee384 interfaces/panel interfaces/tui shared/protocol > "$RUN/baseline.tar"`。后续基线测试只读该快照和基线二进制。
- 保持 Desktop IPC 离线可用，Gateway 与其并行验证。使用隔离的临时身份和本地模拟供应商，不调用付费服务。每次请求不得为读取默认值新增磁盘读取。

## 审查重点

1. 旧客户端向已经迁移的会话再写 `max` 时，不得改变旧语义或复用残留版本标记。
2. 模型切换到同名不同端点时要重新计算能力，不能沿用旧缓存。
3. 两个客户端交错执行保存和清除时，只有匹配当前版本的写入成功。
4. 输入法组合期间或关闭选择器后的同一按键不能发送消息、触发取消任务或退出。
5. 插件卸载后，补全结果、别名与快捷键均不得继续执行已撤销的能力。

## 任务 1　统一七档和旧数据解释

文件 `crates/aleph-slot-api/src/ai.rs`、`crates/aleph-slot-api/tests/ai_compat.rs`、`src/agents/thinking.rs`、`src/gateway/handlers/session/db_handlers/modify.rs`、`src/workflow/compile.rs`。同步更新任务 2 中使用 `dispatch_think_level` 的调用点，保持编译闭合。

- [ ] 增加 `thinking_ids_round_trip`，断言 `ThinkLevel::ALL.map(|x| x.id()) == ["off","minimal","low","medium","high","xhigh","max"]`。`legacy_max_is_high` 断言旧 `max` 为 High，`4` 为 High，`5` 为 XHigh，新命令 `max` 为 Max，枚举默认仍是 Minimal。
- [ ] 运行 `cargo test -p aleph-slot-api`，确认缺失 Max 或档位数失败。
- [ ] 增加 `ThinkLevel::Max` 并补齐序列化、名称、分派和穷举匹配。新增 `src/agents/thinking.rs::stored_level(raw: &str, version: Option<u8>) -> Option<ThinkLevel>`，版本 2 采用新解析，缺省按旧别名。客户端不能直接写版本字段，旧写入口先规范化再持久化。保持旧 `config.get_tool_permissions` 词表兼容，测试旧写覆盖新写与清除重建。
- [ ] 重跑上述测试及 `cargo test -p alephcore --lib thinking`，要求新旧往返和工作流编译通过。
- [ ] 按路径提交 `feat: 统一七档思考标识并兼容旧会话`。

## 任务 2　让菜单与请求共用模型策略

新增 `src/providers/model_catalog/thinking.rs`，修改同目录 `mod.rs`、`record.rs`、`capabilities.rs`，以及 `src/providers/protocols/{openai_chat,anthropic,gemini}/proto_impl.rs`、各自 `adapter.rs`、`src/providers/protocols/openai_common/reasoning_effort.rs`、`src/providers/responses/shared.rs`、`src/providers/think_level_provider.rs`。在同模块及 `src/providers/protocols/openai_responses/tests.rs` 测试。

- [ ] 写 `thinking_wire_matrix`，遍历设计表七行。断言 `GPT-5.2 × max → xhigh`、强制思考的 Gemini 2.5 Pro 不列 off、Flash off 预算 0、Claude 旧版 medium 8192、adaptive 不同时传预算、无能力端点不发字段。同名模型不同端点、别名、模型映射覆盖、输出不足、未知模型与其他厂商各一例。
- [ ] `cargo test -p alephcore --lib thinking_wire_matrix` 应在旧 Gemini 预算或端点过滤处失败。
- [ ] 提供 `ThinkingProfile::resolve(&self, requested: ThinkLevel, output_limit: u32) -> Result<ResolvedThinking, ThinkingError>` 与 `choices(&self, output_limit: u32) -> Vec<ThinkLevel>`。`ResolvedThinking` 包含 `effective: Option<ThinkLevel>`、`reason: Option<Adjustment>` 和 `wire: ThinkingWire`。后者区分省略、OpenAI 努力值、Claude 关闭或自适应或预算、Gemini 档位或预算。按端点限制、校验后的 `ThinkingLevelMap`、型号规则顺序计算。按最终参数去重，优先保留原生档位。两种预算模型采用 1024、2048、8192、16384，高档按设计表及输出上限计算。原意保留至实际目标选定，故障转移重新解析。
- [ ] 清除重复的等级排序与预算分派。重跑矩阵及 `cargo test -p alephcore --lib providers::`，核对 Chat 的 `reasoning_effort`、Responses 的 `reasoning.effort`、采样限制和签名重放回归。
- [ ] 按路径提交 `refactor: 由模型目录统一解析思考能力和协议参数`。

## 任务 3　持久化与交互轮次

修改 `src/gateway/session_store/{mod.rs,sqlite_backend/mod.rs,file_backend/mod.rs}`、`src/gateway/session_manager/ops/modify.rs`、`src/gateway/execution_engine/{mod.rs,turn_thinking.rs,turn_mode.rs,slash_command.rs}`、`src/gateway/handlers/agent.rs`。新增 `src/gateway/session_store/thinking.rs` 集中实现存储契约和跨后端测试。

- [ ] 写 `thinking_preference_contract`。两个主体共享进程，各自初始 medium。保存 high 后重启，另一个主体仍 medium。测试同版本的保存和清除只有一个成功、写入失败重启不出现半次变更、旧数据重复迁移不变。`thinking_turn_origin` 覆盖伪造 metadata、子任务、定时、辅助、恢复、排队、斜杠快速路径和显式 off。
- [ ] `cargo test -p alephcore --lib thinking_`，核实旧路径无交互默认。
- [ ] `SessionStore` 新增 `async fn save_thinking(&self, change: ThinkingChange) -> Result<ThinkingSnapshot, SessionStoreError>`。变更携带服务端主体、会话、期望版本、模型标识及 `SetSession(Option<ThinkLevel>)` 或 `SaveDefault(ThinkLevel)`。版本覆盖主体偏好和会话覆盖。SQLite 在同一事务检查并写入，文件后端在现有写锁内持久化恢复日志、原子替换并在启动开放读取前完成恢复。失败注入覆盖每个写入边界。偏好在启动加载，提交成功后才更新内存快照。
- [ ] `turn_thinking.rs` 提供 `resolve_intent(requested: Option<ThinkLevel>, stored: Option<ThinkLevel>, interactive: bool, default: Option<ThinkLevel>) -> Option<ThinkLevel>`。复用 `turn_mode::is_human_turn`，增加可信入口及身份条件，仅 Panel、Web、TUI 用户根请求走后两级。清理客户端伪造标记，不将默认值回写到会话。运行中冻结意图。
- [ ] 重跑 `cargo test -p alephcore --lib thinking_` 和 `cargo test -p alephcore --lib session_store::`，要求双后端、竞态及来源用例通过。
- [ ] 按路径提交 `feat: 持久化主体偏好并隔离后台推理策略`。

## 任务 4　共享动作、授权和思考资源

修改 `shared/protocol/src/{lib.rs,commands.rs}`、`src/gateway/handlers/{commands.rs,agent.rs,session/db_handlers/modify.rs}`、`src/gateway/server/credential_rpc.rs`，新增 `shared/protocol/src/thinking.rs`、`src/gateway/thinking.rs` 并在 `src/gateway/mod.rs` 接线。沿用 `src/gateway/network_access.rs` 的资源注册方式，禁止通过全局配置写入用户偏好。

- [ ] 写 `thinking_resource_contract`，断言 `commands.list` 两端均发现 `/thinking`，`/think` 解析到同一动作。缺少身份、跨主体、无会话权限、模型切换后旧版本写入均拒绝且状态不变。检查未建立会话时可读取当前模型并通过已有会话创建流程首次设置。
- [ ] `cargo test -p alephcore --lib thinking_resource_contract` 应在缺少资源或命令时失败。
- [ ] 注册 `aleph/chat/thinking` 资源。共享 `ThinkingView` 字段 `choices, requested, effective, source, default_level, reason, can_save, revision, model_key`，档位使用规范字符串。读取和写入均复核会话归属与实际目标。写入只接受会话、预期版本、模型键和操作，不接受主体。`sessions.patch` 的新会话档位写入也走任务 3 的变更路径。旧接口保持原授权，未知版本拒绝。新增共享命令动作 `thinking.select`，裸命令打开列表，参数按可用集合精确匹配，非法值返回可选项。
- [ ] 重跑资源测试和 `cargo test -p alephcore --lib gateway::handlers::commands`，确认授权、过滤和插件可见性通过。
- [ ] 按路径提交 `feat: 发布受权思考资源与统一命令入口`。

## 任务 5　Panel 与 TUI 完成同一交互

修改 `interfaces/panel/modules/{Chat.tsx,chat/ReasoningPicker.tsx,chat/ChatCommands.tsx}`、`interfaces/panel/App.test.tsx`、`interfaces/tui/src/tui/{slash.rs,commands.rs,keys.rs,app/mod.rs,widgets/status_bar.rs}`。新增 `interfaces/tui/src/tui/widgets/thinking_picker.rs`，在同目录 `mod.rs` 导出。新增 `qa/thinking_dual.py`，复用 `qa/auto_mode_dual.py` 的隔离进程和 `qa/project_cwd/dual.py` 的请求捕获方式。

- [ ] 两端加入 `thinking_picker` 行为用例。`/thinking HIGH` 只改会话，错误参数不发消息，Shift+Tab 末档回首档，Enter 只改会话，Ctrl+S 更新默认和已有覆盖，跟随者不变成固定档。取消、输入法、焦点恢复、双击保存、迟到响应、无可用项、模型降档再恢复均有断言。
- [ ] `just panel-tsx-test` 和 `cargo test -p aleph-tui thinking`，核对新增用例因无选择器行为失败。
- [ ] 两端消费 `ThinkingView`。光标、当前值和默认标识分离。鼠标与 Enter 走 `SetSession`，跟随默认传空值。Ctrl+S 和同名按钮走 `SaveDefault`，失败保持已确认值。TUI 同时识别 BackTab 和 Shift+Tab，事件只消费一次。沿用聊天区 A，不修改设置页。补全、状态栏、帮助、读屏使用同一结果。
- [ ] 重跑双端测试，`cargo build -p alephcore --bin aleph-server` 后运行 `python3 qa/thinking_dual.py "$SERVER" "$RUN/thinking"`。任务 3 的存储结果 `ThinkingSnapshot` 只含原始偏好、会话覆盖和版本，由资源层合并任务 2 的解析结果生成 `ThinkingView`。并行 IPC 与 Gateway，核对同主体同步、不同主体隔离、离线、重启与各协议捕获。实际检查桌面、窄屏 Web、TUI 浮层和焦点。
- [ ] 按路径提交 `feat: 双端接入 thinking 命令和会话选择器`。

## 任务 6　全量命令、别名和快捷键

新增 `shared/protocol/src/chat_actions.rs` 和 `qa/chat_action_parity.py`。修改 `shared/protocol/src/lib.rs`、任务 4 的命令目录、`interfaces/panel/shell/{commands.ts,Shell.tsx,ShortcutEditor.tsx}`、任务 5 双端分派入口和 `interfaces/tui/src/tui/command_tree.rs`。保留原有宿主实现，删除被公共定义替代的静态副本。

- [ ] 写 `action_parity`，从实际注册和分派生成双端清单。覆盖全部 32 条 TUI 本地命令和 `/compact /abort /resume /q /exit`，反向覆盖 Panel 独有动作、快捷键、Core、插件和运行时别名。断言 `panel_ids == tui_ids`，逐项核对权限、参数、上下文、按键、真实副作用和错误。插件撤销后旧补全与旧按键均失效。
- [ ] `python3 qa/chat_action_parity.py "$RUN/baseline-server" "$RUN/before" --sources "$RUN/baseline.tar"` 使用基线构建，记录未对齐动作和实际冲突。不得把仅显示帮助视为成功。
- [ ] 共享 `ChatActionSpec { id, names, argument_hint, contexts, default_keys, target }`，`target` 区分本地交互与授权调用。合并静态定义与授权后的动态目录，阻止别名覆盖保留动作。同一动作驱动帮助、命令树、参数补全和分派。焦点优先级为输入法及终端透传、弹层、编辑区、全局。沿用用户改绑和冲突检测。退出只作用于发起客户端，Web 不能关闭时断开并显示重连。保护未保存内容。
- [ ] 重建并运行 `cargo test -p aleph-protocol`、`cargo test -p aleph-tui`、`just panel-tsx-test` 和 `python3 qa/chat_action_parity.py "$SERVER" "$RUN/after"`。隔离测试退出动作并证明其他连接仍可用。宿主截获的按键逐项记录，验证替代入口，不能计入已同步。缺失处理器、死别名和未解释差异使检查失败。
- [ ] 按路径提交 `feat: 统一双端动作目录与按键分派`。

## 任务 7　回归、性能和文档

修改 `justfile`、`docs/reference/FEATURE_LOCATOR.md`、`docs/reference/SUBSYSTEM_ROUTING.md`，新增 `docs/reference/THINKING_LEVELS.md`、`docs/superpowers/runs/2026-12-16-thinking-level.md`。验收脚本沿用任务 5、6。

- [ ] 给一致性检查注入缺失动作、同键冲突、插件残留三组负例。`python3 qa/chat_action_parity.py --self-test` 必须逐个检测到，移除负例后正例通过。将检查接入仓库现有双端验证入口。
- [ ] 同一机器、相同构建配置、独立临时数据目录对比基线和改后，每通道预热 50 次，记录 1000 次会话读取与 100 次本地模拟请求的样本量、失败数、中位数和 P95。确认默认读取没有新增磁盘访问，列出与基线不同的失败。
- [ ] 汇总前六项检查，运行 `cargo fmt --all -- --check`、`git diff --check 729baee384`。校正旧文档关于无全局默认、Gemini 字段、静态词表和 `/think` 的描述，列明端点约束、快捷键冲突、原型与正式行为差异及未验证环境。核查引用路径与命令。
- [ ] 按路径提交 `test: 固化双端一致性检查并更新思考档位参考`。报告提交、未解决项与测量数据，不合并或推送主分支。
