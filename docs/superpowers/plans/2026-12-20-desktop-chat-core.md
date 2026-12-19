# Aleph 单聊 Agent 接续与五版对照 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 用户在原个人单聊里切换 Agent 后能接着前文聊，历史、任务与工具权限归属可核验。

**Architecture:** Core 区分稳定的聊天键、可变且带版本的当前 Agent 和单次执行键。两条发送路径共用同一套接纳判断，五版只改变历史的存取方式。Panel 仅请求、显示和校验回执，见[桌面计划](2026-12-20-desktop-chat-panel.md)。

**Tech Stack:** Rust、Tokio、Serde、现有 SQLite 与文件会话库、Gateway JSON-RPC、Python 3、现有 NSH QA。

**Spec:** [已确认的 A 版设计](../specs/2026-12-20-desktop-chat-light-design.md)，重点读两种 `@`、四项边界和实验要求。

## Global Constraints

- 代码基线 `a72b5e0df1`。普通新建固定 `main`，首发前无历史。`/new [结束主题]` 保留关闭和换代语义。群聊继续走 `teams.chat.send`。
- Core 决定账号、授权和执行身份。不能靠客户端自报来源获得独立路由。保留 `session_key.agent_id() == agent.id()` 校验。
- 只共享可移交的用户消息和可见回复，所有版本执行相同筛选和预算。不得在日志里保存真实正文、原始工具参数或凭证。
- 五版隔离开发，计时独占同机，只有胜者进入产品。100 倍提速、生产代码减半均按固定分母报告。缺数据、失败和未达标都要保留。
- 下列路径相对仓库。每个任务先记录预期失败，再提交通过的范围。只暂存该任务列出的实际改动文件，执行 `git diff --cached --check` 后按相同路径提交，禁止混入其他工作。

## Review Focus

1. 用户连续两次发送完全相同的内容，不能按文字去重，见 C2、C5。
2. 切换确认丢失后用户重连，再发同一请求只能提交一次，见 C3。
3. 暂停目标在两个执行周期之间被唤醒，不能和切换同时获准，见 C4。
4. 渠道与桌面同为 `Main` 且 Agent 相同，桌面切换不能把下条渠道消息带走，见 C3、C6。
5. 清空后旧快照或延迟工具结果返回，不能让旧正文重新出现在上下文中，见 C5、C6。

---

## 文件与依赖

C1 固定协议、数据与基线。C2 构造可移交的有序消息。C3 把当前绑定写入两种存储。C4 将切换和发送放在同一个并发边界内。C5 以这个提交为起点并行开发和比较五个可运行版本。C6 在通过资格验证的版本上验收和选取。C1 的返回结构是桌面计划 P5 的输入，P1 至 P4 可独立进行。

### C1  先固定协议与可复跑的基线

**Files:** 新建 `shared/protocol/src/chat_handoff.rs`、`qa/nsh_s3_chat/handoff_bench.py`、`qa/nsh_s3_chat/test_handoff_bench.py`，修改 `shared/protocol/src/lib.rs`，复用 `qa/nsh_s3_chat/fixture_provider.py` 和 `qa/nsh_s3_chat/motion_gateway.py`。证据索引写入 `docs/superpowers/runs/2026-12-20-chat-handoff.md`。

**Interfaces:** 输入为已有 Gateway 与隔离的假模型。输出 `SwitchAgent { session_key: String, agent_id: String, expected_revision: u64, request_id: String }`、`AgentBinding { agent_id: String, revision: u64, blocked: Option<SwitchBlock> }`。`SwitchAgent` 对应的请求只限既有聊天。`AgentBinding` 的 `blocked` 缺失或为 `null` 均表示当前快照未阻塞，发送和切换仍需重新检查。`chat.history` 对每条回复附加可选字段 `author_agent_id: Option<String>`，只有可核实的历史才填入。`SwitchBlock` 的序列化值为 `shared`、`unknown_origin`、`read_only`、`running`、`approval`、`queue`、`uncertain`、`continuation`。修订号限制在 JS 安全整数内，溢出返回错误。Python 入口 `run_case(server: Path, case: str, seed: int, out: Path) -> dict`。

- [ ] **1. 写失败测试。** Rust 在新模块内测试 `switch_wire_round_trip`。Python `test_rejects_skipped_work` 对少一条消息、作者错位、重复标识、漏启动实际执行和负耗时分别断言拒收。

```rust
assert_eq!(serde_json::to_value(SwitchBlock::UnknownOrigin).unwrap(), "unknown_origin");
assert_eq!(serde_json::from_value::<SwitchAgent>(serde_json::to_value(&request).unwrap()).unwrap(), request);
```

- [ ] **2. 确认红灯。** `cargo test --locked -p aleph-protocol --lib chat_handoff` 和 `python3 -m unittest discover -s qa/nsh_s3_chat -p 'test_handoff_bench.py'` 分别因缺少新类型和测量器失败。禁止把 0 个匹配项当通过。
- [ ] **3. 实现协议和测量器。** 类型派生双向序列化及相等性。注册新模块。脚本用隔离数据根、动态端口和独立 provider 进程，按消息标识、作者和内容摘要核对实际模型输入，记录构建标识、CPU、存储类型、种子、冷热状态、计时点、峰值内存、读写次数及字节、库大小和退出码。指定 `--baseline` 时只测旧版已有的普通发送、历史读取和新建草稿。记录基线不存在同聊切换能力。
- [ ] **4. 验证与冻结。** 重跑两组测试。用基线检出的 release 二进制执行 `python3 qa/nsh_s3_chat/handoff_bench.py --baseline --server "$BASE_SERVER" --out "$RUN/base"`。`BASE_SERVER` 指向基线 `cargo build --locked --release --bin aleph-server` 的产物，`RUN` 为本次隔离输出目录。要求普通发送确实命中 provider，空草稿未落库。冻结 C2 至 C6 命名的生产源文件清单，新增或移出的生产逻辑跟随计入，按 `git ls-files` 与同一计数脚本分别列出生产、测试、生成文件、全仓增减。旧基线代码量为零的项只报净增。
- [ ] **5. 提交** `test(chat): 固定接续协议与对照实验输入`。

### C2  按消息来源和目标权限生成可移交历史

**Files:** 新建 `src/gateway/handoff/mod.rs`、`src/gateway/handoff/projection.rs`、`src/gateway/handoff/tests.rs`，修改 `src/gateway/mod.rs`。以 `src/session/projection.rs`、`src/gateway/session_store/types.rs` 的 `MessageRecord` 和私有研究限制为输入。

**Interfaces:** 输出 `TransferRow { id: String, author: String, text: String }` 和 `project_for_agent(rows: &[MessageRecord], access: &TransferAccess) -> Vec<TransferRow>`。`TransferAccess` 由 Core 根据目标身份、来源和当前授权生成，逐条返回 `Share`、`Restricted` 或 `Omit`。测试夹具集中在 `tests.rs`。

- [ ] **1. 写 `transfer_is_ordered_and_scoped`。** 使用十轮有稳定序号的消息、两条重复正文、已授权转述、受限附件、不可分离的混合消息、工具调用及原始结果、私有研究、旧摘要和隐藏推理。

```rust
assert_eq!(ids(&projected), expected_visible_ids);
assert_eq!(projected.iter().filter(|m| m.text == "再试一次").count(), 2);
assert!(!projected.iter().any(|m| m.text.contains("RAW_TOOL_SENTINEL")));
```

- [ ] **2. 运行** `cargo test --locked -p alephcore --lib transfer_is_ordered_and_scoped`，确认缺失投影逻辑或出现哨兵文本。
- [ ] **3. 实现** `project_for_agent`。只允许已授权用户正文和可见回答，保留稳定消息标识及原作者。工具、内部消息与旧摘要跳过。限制不可拆分时整条替换为受限提示，不回退到原文。对未知来源采取保守处理。原始历史展示仍受原有可见性规则约束。新摘要只从筛选后文本生成。
- [ ] **4. 重跑** 上述测试及 `cargo test --locked -p alephcore --lib session::projection`。检查不同身份的结果、历史分页拼接顺序、预算内十轮、预算外压缩和撤权后的二次投影。
- [ ] **5. 提交** `feat(chat): 按接手 Agent 的授权筛选上下文`。

### C3  让绑定更新具备原子性与持久性

**Files:** 修改 `src/gateway/session_store/{mod.rs,types.rs,file_backend/mod.rs,file_backend/meta.rs,sqlite_backend/mod.rs}`、`src/gateway/session_manager/mod.rs`、`src/gateway/router.rs`、`src/routing/session_key.rs`。新建 `src/gateway/session_store/handoff_cas.rs` 测试。参考 `src/gateway/session_store/directory_cas.rs` 的双后端测试工厂。

**Interfaces:** `SessionStore` 提供 `async fn chat_binding(&self, key: &SessionKey) -> Result<Option<AgentBinding>, SessionStoreError>` 与 `async fn switch_chat_agent(&self, change: &SwitchAgent) -> Result<AgentBinding, SessionStoreError>`。原子记录包含来源、绑定、修订号和有界重放记录。`SessionKey::desktop_chat(agent_id: &str, chat_id: &str) -> SessionKey` 为独立聊天生成可往返键，`chat_id` 由 Core 生成。

- [ ] **1. 写 `handoff_cas` 测试。** 对两个后端运行同一组夹具。测试相同版本的不同目标竞争、请求标识复用但目标不同、回执丢失后重启重试、无关元数据并写及旧数据无来源。

```rust
assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
assert_eq!(reopened.switch_chat_agent(&winner).await.unwrap(), first_receipt);
assert_eq!(channel_key_after, channel_key_before);
```

- [ ] **2. 运行** `cargo test --locked -p alephcore --lib handoff_cas`，确认旧存储不能返回持久绑定。
- [ ] **3. 实现** 两个 trait 方法。SQLite 在一个事务中核对并写入，文件库复用已有按键同步及原子替换。匹配完整请求后才可重放。重放过期的请求返回冲突并要求重读，禁止重复生效。绑定只能经本操作更改，通用 patch 不得写入。独立个人 `main` 首发时使用服务端隔离的键空间与来源记录。验证序列化、解析、保留字碰撞、列表与外部路由互不影响。对缺少可信来源的旧键保留读写原路径，禁止原地切换，绝不批量推测来源。
- [ ] **4. 重跑** `handoff_cas`、`cargo test --locked -p alephcore --lib directory_cas` 和 `cargo test --locked -p alephcore --lib routing::session_key`。模拟文件写入中断和事务回滚，只允许出现旧完整记录或新完整记录。
- [ ] **5. 提交** `feat(session): 持久化独立聊天的版本化 Agent 绑定`。

### C4  统一切换、发送和后台任务的接纳判断

**Files:** 新建 `src/gateway/handoff/admission.rs`。修改 `src/gateway/handoff/{mod.rs,tests.rs}`、`src/gateway/execution_adapter.rs`、`src/gateway/handlers/{chat.rs,agent.rs}`、`src/gateway/busy_queue/spawn.rs`、`src/gateway/continuation_lifecycle.rs`、`src/bin/aleph-server/server_init.rs`、`src/bin/aleph-server/commands/start/builder/agent_init/{mod.rs,common_handlers.rs}`。同步 `src/gateway/{method_census.rs,method_visibility.rs,lane.rs,server/connection/mod.rs}` 及 `src/gateway/server/connection/rpc/tests.rs`。

**Interfaces:** C1 至 C3 的类型。新增 RPC `chat.switch_agent(SwitchAgent) -> AgentBinding`。`chat.history` 的 `session.agent_binding` 和 `chat.send` 成功回执的 `agent_binding` 可选。新建发送携带 `independent_chat: true` 与 `agent_id`，已有独立聊天发送携带 `session_key`、`expected_revision`。`AdmittedTurn { chat_key: SessionKey, execution_key: SessionKey, binding: AgentBinding }` 在接纳时冻结。入口 `async fn admit_turn(&self, key: &SessionKey, revision: Option<u64>) -> Result<AdmittedTurn, HandoffError>` 属于 `HandoffService`。`HandoffService` 持有聊天存储、Agent 注册表和运行管理器，在真实与备用路径共享同一个实例。切换入口 `async fn switch_agent(&self, change: SwitchAgent) -> Result<AgentBinding, HandoffError>` 必须在比较修订号前核对请求归属并识别已成功的幂等重放。错误数据 `reason` 取 `conflict`、`forbidden`、`unavailable` 或 C1 阻塞值。

- [ ] **1. 写 `handoff_admission`。** 覆盖跨账号、频道伪装、项目、子任务、只读、Agent 删除、并发切换和发送。用屏障控制任务唤醒与切换的先后。逐一检查运行、审批、排队、结果未知、定时循环、暂停目标、可恢复任务均阻塞切换。

```rust
assert_eq!(turn.execution_key.agent_id(), turn.binding.agent_id.as_str());
assert_eq!(turn.chat_key, original);
assert_eq!(started_runs_after_stale_send, 0);
assert_eq!(wake_won as u8 + switch_won as u8, 1);
```

- [ ] **2. 运行** `cargo test --locked -p alephcore --lib handoff_admission`，先确认旧路径缺少版本拒绝和切换入口。
- [ ] **3. 实现** `HandoffService`。复用 `AgentRunManager::lock_idle_session`，按稳定聊天键互斥，同一轮不得递归获取同一锁。在同一临界区重查归属、来源、可用性、任务和版本，直到切换提交或运行已登记。唤醒、入队、审批、停止、插入和重试沿用原运行身份。不得持锁等待模型。新建只接受经服务器确认的独立个人入口，`main` 不可用须显式报错。新目标重新校验模型、目录、附件、工具与权限，不复制先前审批。不具备版本的旧写入只兼容尚未切换的会话。
- [ ] **4. 注册并接线。** 在 `common_handlers.rs` 与历史入口共用管理器。真实 `handle_chat_send_with_engine` 与备用 `chat::handle_send` 均调用同一判断。注册可见性和允许调用的客户端，按既有 `chat.send` 的访问范围限制，不放宽其他方法。历史、事件及回执对外使用稳定聊天键，工具执行使用实际执行键，不向列表暴露内部键。首次切换前的旧消息沿用原可证作者，切换后的 `author_agent_id` 从已登记的执行身份产生。支持独立聊天的 Core 才在回执给出绑定，缺失时 Panel 继续原始发送并禁止切换。
- [ ] **5. 重跑** 上述用例、`cargo test --locked -p alephcore --lib method_visibility`、`cargo test --locked -p alephcore --lib method_census`、`cargo test --locked --bin aleph-server`。两个入口都必须覆盖成功与拒绝，拒绝时旧绑定、任务和队列不变。
- [ ] **6. 提交** `feat(gateway): 统一单聊切换与发送接纳检查`。记录提交作为五版共同起点，尚不发布。

### C5  并行实现五条完整历史路径并测量

**Files:** 每版隔离工作树各自修改 `src/gateway/handoff/{mod.rs,tests.rs}`、`src/gateway/execution_engine/{history.rs,run_loop/inner.rs,execute.rs}`、`src/gateway/session_store/{file_backend/mod.rs,sqlite_backend/mod.rs}`，各建自己的 `src/gateway/handoff/history.rs`。共用 `qa/nsh_s3_chat/handoff_bench.py` 和 `qa/nsh_s3_chat/fixture_provider.py`，新增 `qa/nsh_s3_chat/test_handoff_live.py`。

**Interfaces:** `async fn prepare_history(&self, turn: &AdmittedTurn, current_id: &str) -> Result<Vec<TransferRow>, HandoffError>` 与 `async fn invalidate_history(&self, key: &SessionKey) -> Result<(), HandoffError>` 属于 `HandoffService`。真实模型入口接收同一转换后的 `UnifiedMessage` 顺序。所有版本共享同一冻结测试清单，不在产品中保留五路运行时开关。

- [ ] **1. 写 `test_handoff_live.py`。** 在真实 Gateway 与可观测的假模型之间跑 `main → B → main`，按聊天键、顺序和作者比较模型实际收到的消息。覆盖重复正文、切换后第一轮和第二轮、长历史、权限变更、分页和先清空再交付迟到结果。

```python
self.assertEqual(trace.chat_keys, {initial_key})
self.assertEqual(trace.reply_agents[-2:], ['B', 'main'])
self.assertEqual(trace.model_input_ids, expected_ids)
self.assertFalse(trace.recovered_after_clear)
```

- [ ] **2. 运行** `python3 -m unittest discover -s qa/nsh_s3_chat -p 'test_handoff_live.py'`，用 `ALEPH_TEST_SERVER` 指向 C4 二进制，要求失败原因是缺少真实接续。记录工具链和源码，提交共用测试后从同一提交并行开展五版，各自执行步骤 3 至 5。产物、端口、测试数据和构建输出隔离。
- [ ] **3. 实现各自的 `prepare_history` 和 `invalidate_history`。** 保留 `build_loop_history` 原路径供未切换会话使用。新路径按消息标识排除当前输入，覆盖首次加载、连续运行和事件重放。写入时持久化每轮作者，按聊天序号去重。清除、删除、撤权和源修订变化使旧索引、摘要及副本失效。清空后落回的旧运行不得写回。

| 版本 | 唯一改变的存取策略 | 专项失败用例 |
| --- | --- | --- |
| A | 交接时完整复制合规前文，提交前不可见 | 复制中断后无半条会话 |
| B | 按 Agent 记录连续高水位，只补缺少的序号 | 断点前有缺口必须补齐 |
| C | 保存有序交接边界，按段读取并合并 | 边界落在翻页处不重读 |
| D | 共享一份有序正文，查询每轮不可变作者 | 历史归属不随当前绑定更新 |
| E | 正文外维护带权限版本和高水位的可重建快照 | 过期、损坏、撤权或清空后不能读旧快照 |

- [ ] **4. 验证。** 各版先执行 `cargo build --locked --release --bin aleph-server`，设置对应 `ALEPH_TEST_SERVER` 重跑步骤 2、C2 至 C4 和各版专项测试。模型接收、工具身份或清理有错即修复重测，保留初次失败数据。
- [ ] **5. 各版提交** `perf(chat): 实验单聊接续历史策略` 并写入版本标识。不得把五个实现同时合入。
- [ ] **6. 串行计时。** 各版本运行 `python3 qa/nsh_s3_chat/handoff_bench.py --variant "$V" --server "$ALEPH_TEST_SERVER" --out "$RUN/$V"`。固定种子 20261220，分别跑 1、10、500 轮、连续 100 次换人、双窗口竞争。两种存储分开报告。每格 5 轮，每轮预热 5 次后计 30 次，轮换版本次序。先用带有注入延迟和零有效工作的负例验证计时器。冷启动每样本重启进程并还原快照，独立报告，不声称清空系统缓存。记录从 Core 收到切换到自动下一轮上下文就绪的单调时钟差，单列中间往返、投影和存取耗时。另报普通发送、历史、真实模型首字、资源和代码量。样本失败不得作为快速成功计入。

### C6  做实际路由、生命周期和性能判定

**Files:** 修改 `qa/nsh_s3_chat/{test_handoff_live.py,handoff_bench.py}`、`src/gateway/handlers/{chat.rs,session/db_handlers/modify.rs,session/db_handlers/create.rs}`、`src/gateway/inbound_router/agent_resolver.rs`、`src/gateway/session_store/{file_backend/mod.rs,sqlite_backend/mod.rs}`、`.github/workflows/aleph-core-ci.yml` 和 C1 的证据索引。

**Interfaces:** 消费 C5 的相同测试记录。`compare_runs(root: Path) -> dict` 输出各样本数、中位数、P95、轮间范围、资源、代码量、资格和选取原因。保留实际命令、版本、脱敏原始记录位置和校验值。

- [ ] **1. 增加 `test_lifecycle_and_channel_isolation` 和 `test_inconclusive_is_not_a_win`。** 分别验证跨端会话、恢复、搜索、重命名、归档、导出、删除和噪声判定。

```python
self.assertEqual(channel_after, channel_before)
self.assertEqual(visible_history_rows, 1)
self.assertTrue(loop_survives_new_chat)
self.assertFalse(loop_survives_explicit_new)
self.assertEqual(overlapping_result['verdict'], 'inconclusive')
```

- [ ] **2. 验证红灯。** `python3 -m unittest discover -s qa/nsh_s3_chat -p 'test_handoff*.py'` 应暴露尚缺的判定逻辑。针对清理和路由，使用故意返回旧快照或错误渠道键的夹具确认用例确实能失败。
- [ ] **3. 修复所有候选的生命周期遗漏。** 普通新建不结束前一任务，`/new` 仍传结束主题并换代，渠道保持原归属，重开和搜索不出现内部执行键。核验旧客户端、原作者、权限撤销和断线。任何生产逻辑改动都重跑受影响的 C5 矩阵。
- [ ] **4. 实现 `compare_runs`。** 先剔除未满足全部正确性条件的版本。按两存储十轮热态中较慢一侧的 P95 比较，同时列出长历史尾延迟、原有功能回归与资源代价。若各轮 P95 范围重叠，追加同规模一次，仍重叠的性能结论标为未定，在功能等价且无可重复回归的候选中依次按持久状态和生产代码量择优。若无人通过，继续修复，不能默认 D。报告 A 与胜者的同功能比值、旧版与胜者的既有路径比值和全仓净变化，附计数或剖析证据。
- [ ] **5. 验证后合入胜者。** 运行 `python3 qa/nsh_s3_chat/handoff_bench.py --compare "$RUN"`，复跑步骤 2、`cargo test --locked -p alephcore --lib` 与 `cargo test --locked --bin aleph-server`。CI 加入确定性回归，机器敏感计时单列。保留可复跑的各版提交引用和清单，集成分支只包含胜者及共用检查。
- [ ] **6. 提交** `test(chat): 固化生命周期、渠道隔离与五版实测结果`。交给 P5、P6 真实桌面联测。
