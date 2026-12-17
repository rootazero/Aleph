# 对话右栏实施计划 4 · Trade 模式与模拟账本

> 执行者须先使用 `superpowers:subagent-driven-development` 或 `superpowers:executing-plans`，按任务逐项勾选 `- [ ]`。沿用[第一篇的提交和双端命令](2026-12-17-workbench-01-foundation.md)。

**目标**　用户可在多端共享同一份模拟行情和账本，独立移动各自的图表视口，确认后才能提交模拟订单。

**架构**　由现有 `ModeHost` 提供 `trade` 候选。Core 在[第二篇的事务与回执](2026-12-17-workbench-02-resources.md)内提交行情、订单与余额。每份模拟记录只有一个 Core 播放进度，Panel 不撮合。

**技术栈**　Rust、Tokio、SQLite、NSH 0.10.0、现有模式路由和 Zahir 所有权树。

**设计**　[设计第 78 至 85、140 至 155、164 至 189 行](../specs/2026-12-17-right-pane-workbench-design.md)。

## 全局约束

- 明示“模拟交易”。仅单币种现货和虚拟初始余额，无实盘账户、资金、下单连接、借贷、卖空、费用、滑点或流动性模拟。Agent 只读、建议和预填，无确认或推进权限。
- 按主体、会话、模拟记录隔离。交易只用带时间戳和来源的示例或导入行情。更换数据集创建新的记录。不会从蜡烛图视口推导撮合进度。
- 固定、Auto、偏好、任务和授权保持现有优先级。禁用模式不得复活旧执行句柄。切换模式不创建记录、不播放、不下单。

## 审阅重点

1. 第三笔委托试图花掉前两笔已经冻结的钱，必须拒绝。见任务 14。
2. 限价穿过开盘价时采用更优开盘价，不能偷用本根行情。见任务 14。
3. 暂停或撤单与下一根同时到达，只能产生一个有效顺序。见任务 15。
4. 历史记录里的 Trade 已停用，显示旧记录但拒绝重新执行。见任务 16。
5. 远程查看历史时本机继续推进，过期确认不能按新版价格下单。见任务 17。

---

## 文件分工

`src/workbench/trade.rs` 实现纯账本计算，`playback.rs` 管订阅和时钟。`src/capability/mode.rs` 继续决定有哪些模式。`interfaces/panel/modules/chat` 只处理图表、预填和确认。交易的用户操作在 Core 定义独立枚举，不加入模型可调用的通用编辑集合。

### 任务 14　验证行情与固定精度模拟撮合

**文件**　新增 `src/workbench/trade.rs`、`src/workbench/trade/tests.rs`、`shared/protocol/src/workbench/trade.rs`。修改 `src/workbench/mod.rs`、`shared/protocol/src/workbench.rs`。示例数据放 `qa/workbench/market.csv`，与产品示例使用相同导入器。

**接口**　`ResourceKind::Simulation` 对应 `Body::Simulation(Simulation)`。`import_bars(bytes: &[u8]) -> Result<Vec<Bar>, TradeError>` 接收 `symbol,timestamp,open,high,low,close,volume`。`Simulation::apply(&mut self, command: TradeCommand) -> Result<TradeDelta, TradeError>`。`TradeCommand::{Place,Cancel,Advance,Play,Pause}`。价格与数量各用 8 位十进制定点，金额保存两者精确乘积的 16 位小数，`i128` 检查运算，跨端传十进制字符串。超精度拒绝，不隐式舍入。

- [ ] 写 `frozen_funds_cannot_be_reused`、`next_bar_only`、`gap_budget_releases`、`checked_import`。初始 100，买入冻结 40 和 50 后 `assert_eq!(free_cash, 10)`，再冻结 11 失败。数量 2、预算 20、下一根开盘 11 时拒单，`assert_eq!(frozen, 0)`。限买 10 开 9 成交 9，限卖 10 开 11 成交 11。重复时间、负量、非法高低价、零数量、溢出和超精度都失败。
- [ ] 运行 `cargo test --locked -p alephcore --lib workbench::trade`，先证实缺少账本运算。
- [ ] 按标的验证时间严格递增和开高低收关系，按时间合并推进。下单时冻结市买最高总预算、限买价乘数量、卖单对应持仓。仅在该标的下一根及以后按受理序号计算。市价单按开盘价整单执行，市买超预算拒绝。限买在 `low <= limit` 时取 `min(open, limit)`，限卖在 `high >= limit` 时取 `max(open, limit)`，其余挂起。成交、拒绝、撤单均结清冻结，缺下一根保留待撤状态。
- [ ] 重跑单测，逐步验证可用量加冻结量等于总量，持仓和余额不为负。覆盖同一时间多标的、缺一根、重复撤销和卖出超过未冻结持仓。
- [ ] 提交「feat: 实现按下一根行情结算的模拟现货账本」。

### 任务 15　接通用户命令、单一时钟和重放保护

**文件**　新增 `src/workbench/playback.rs`。修改 `src/workbench/{mod,store,trade/tests}.rs`、`src/capability/workbench.rs`、`src/gateway/{handlers/workbench,server/connection/cleanup}.rs`、`src/builtin_tools/workbench.rs`、`qa/workbench_dual.py`。按任务 7 的注册和方法分类清单加入 `workspace.trade`。

**接口**　`TradeRequest { key, request_id, base_revision, dataset_id, cursor, command }` 用同一 `Receipt` 与错误约定，`command` 为已验证的用户命令。`Playback::attach(&self, key: ResourceKey, connection: String) -> ViewerLease`，按连接和视图实例释放。`tick(key: &ResourceKey, generation: u64, cursor: u64) -> Result<Receipt, WorkbenchError>` 仅由 Core 当前播放任务调用。`workspace.trade` 的 `attach` 与 `detach` 只增减可见观察者，断线由 Core 回收。用户动作与内部 tick 分开解码。模拟的创建只接受数据集与初始余额，拒绝直接传入成交、进度和持仓。`workspace.apply` 拒绝更改模拟账本。

- [ ] 写 `cancel_races_advance`、`pause_invalidates_queued_tick`、`last_viewer_pauses`、`replay_after_restart`、`agent_cannot_place`。断言 `assert_ne!(filled, cancelled)`、`assert_eq!(cursor_after_late_tick, paused_cursor)`、`assert_eq!(active_clocks, 1)`、`assert_eq!(after_restart.fills, before_restart.fills)`、`assert!(!after_restart.playing)`。
- [ ] 先跑 `cargo test --locked -p alephcore --lib workbench::playback` 和 `cargo test --locked -p alephcore --lib workbench::trade`，确认未接入时钟和用户校验。
- [ ] 将模拟记录绑定现有能力代次。只允许有权连接的用户明确提交、暂停、播放、步进或撤单。工具和生成组件均不得构造这些调用。执行前先核授权和回执，再核基版、数据集及进度。把行情推进、冻结余额、成交、修订和回执置于一次事务。无观看者时不计时。停用、最后查看者离开或重启后暂停并作废旧代次。相同键重新打开也须显式播放。
- [ ] 重跑两组测试及 `cargo test --locked -p alephcore --lib census`。核验双端 `ledger`，在两端交换抢先顺序，断开最后一个观看端、重启后重放原请求，账本一致且不产生额外成交。验证无权者拿不到同一回执。
- [ ] 提交「feat: 由 Core 串行提交模拟行情和用户确认的订单」。

### 任务 16　将第六种固定模式接回同一目录和路由

**文件**　`src/config/types/policies/session_mode.rs`、`src/capability/{mode,mode/tests}.rs`、`src/gateway/execution_engine/turn_mode/tests.rs`、`src/gateway/handlers/{config,commands}.rs`、`src/builtin_tools/sessions/set_mode_tool.rs`、`interfaces/panel/{App.test.tsx,modules/chat/sessionModes.test.ts}`、`qa/{auto_mode_cases.jsonl,auto_mode_dual.py,workbench_dual.py}`。核对 `src/config/types/tools.rs`、`src/gateway/execution_engine/turn_mode.rs` 和 `src/tools/scoped/dispatch.rs` 的现有专用限制。

**接口**　`SessionMode::Trade` 的 `id()` 为 `trade`，追加到 `SessionMode::ALL`。`ModeChoice::Auto` 仍独立。`ModeHost::installed_modes()` 和 `require_mode` 继续决定可用性，`/trade` 与 `/mode trade` 来自 `builtin_modes()`。`ModeProfile` 只描述分析、建议和预填。

- [ ] 写 `trade_removed_during_route`、`trade_history_after_disable`、`task_mode_keeps_precedence`。断言 `assert_eq!(SessionMode::ALL.len(), 6)`、`assert_eq!(SessionMode::from_id("trade"), Some(SessionMode::Trade))`、`assert!(host.require_mode(SessionMode::Trade).is_err())`、`assert_eq!(history_mode_id, "trade")`。补模式切换后零资源创建、零订单。
- [ ] 运行 `cargo test --locked -p alephcore --lib mode` 确认缺失。
- [ ] 同步固定模式、设置、历史、命令别名和工具描述，复用现有模型路由。禁用时不再候选，显式选择失败，撤销中的迟到结果不可执行。保留任务声明、父任务、Chat 顺序及空输入和路由失败的 Chat 回退。Work 仍只面向办公，Research 原暂停和恢复不变。复用已安装目录发布模式，任务 17 接入图表后再发布视图声明。
- [ ] 重跑模式过滤测试、`nsh test interfaces/panel/modules/chat/sessionModes.test.ts`、双端 `trade-mode` 和第一篇的 Auto 脚本。核对模型实际可见候选、团队固定、历史、个人偏好和临时选择，不新增意图关键字路由。
- [ ] 提交「feat: 将模拟交易纳入可启停的模式目录」。

### 任务 17　提供跨端可操作图表和确认单

**文件**　新增 `interfaces/panel/modules/chat/{TradeChart.tsx,TradePanel.tsx,TradePanel.test.tsx}`。更新 `interfaces/panel/modules/chat/Workbench.tsx`、`shared/protocol/src/workbench.rs`、`src/gateway/handlers/panel_capabilities.rs`、`src/workbench/trade.rs`、`qa/workbench_dual.py`。

**接口**　`TradePanel` 接收 `sdk, key, readOnly`。`TradeChart` 接收已发生的行情、视口、画线和 `onPricePreview(price: string): void`。确认卡固定标的、买卖方向、类型、数量、限价或预算、进度和基版。`TradeProposal` 只允许填充字段，用户再次确认才构造任务 15 的请求。

- [ ] 写 `history is local`、`stale confirmation refuses`、`drag never submits`。断言 `expect(commandsDuringDrag).toEqual([])`、`expect(ordersBeforeConfirm).toHaveLength(0)`、`expect(ordersAfterStaleConfirm).toHaveLength(0)`、`expect(playheadAfterPan).toBe(playhead)`。
- [ ] 运行 `nsh test interfaces/panel/modules/chat/TradePanel.test.tsx`，先确认交互缺失。
- [ ] 按 E1 至 E4 的实测结果挂载图表。提供示例与导入、虚拟初始余额、来源和时间、播放、步进、标的、平移、缩放、十字光标、画线、拖限价和数量。市买预填最近收盘价乘数量，可改预算。始终显示“模拟交易”，确认与取消分开。展示余额、冻结、持仓、成交、待撤及等待数据。旧价确认须更新后重新确认。视口变化不发推进命令，未知结果查回执。
- [ ] 重跑 NSH 用例并核验双端 `trade`。本机播放、Remote 回看和暂停，Web 提交与撤单，截屏核对两端进度、冻结和余额。复测实际图表 E2，确认没有实盘调用或真实账户配置。
- [ ] 提交「feat: 接通模拟图表交互与跨端订单确认」。
