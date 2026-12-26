# 主模型故障切换与子代理选模实施计划

> **执行者** 按所选方式使用 `superpowers:subagent-driven-development` 或 `superpowers:executing-plans`，逐项勾选 `- [ ]`。

**目标** 让用户控制主模型，故障回退有边界，主 Agent 能独立为每个子任务选模。

**架构** Rust Core 先解析绑定，再约束现有 FailoverProvider 的候选，统一使用已发布的模型快照。Desktop IPC 与 Gateway 复用同一组处理器和 Panel。以下任务交付同一功能，按依赖顺序执行，各任务独立回归。

**技术栈** Rust、Tokio、serde、共享协议、TSX Panel、nsh、Python。

**规格** [已批准设计 d88b99ada9](../specs/2026-12-22-model-policy-design.md)

## 全局约束

- 在 `.worktrees/model-policy` 的 `codex/model-policy` 执行。产品基线 `915b6d1386`。文档中文，代码注释英文。每项只提交本项改动。
- 复用配置发布、Capability、目录、审批、计量和现有模型调用链。禁止平行注册表、语义打分器、竞速请求、常驻探测及每轮注入完整目录。
- 保留旧配置读取、精确绑定、已授权的数据边界与同目标重试预算。所有发生 I/O 的动作在释放发布锁后执行。仅对实际发出的尝试计量。
- 以下 Rust 命令在 `export CARGO_PROFILE_TEST_DEBUG=0` 后执行。用 `core_test() { cargo test --locked -p alephcore --lib "$1" -- --nocapture; }` 运行指定过滤器。每次确认目标测试确实执行，零匹配不算通过。

## 重点审阅

1. 手动列表全失效、重复或与主模型相同，不能扩张到其他供应商（任务 1）。
2. 模型 ID 含 `/`、同名供应商替换端点，旧授权不得随名称转移（任务 2）。
3. 仅发出工具调用增量后断线，不能重复执行工具（任务 3）。
4. 两次并发确认和过期会话提议不能覆盖用户新选择（任务 4）。
5. 父任务回退后批量委派，省略模型的子任务继承实际目标，附件撤权即时生效（任务 5、6）。

---

### Task 1: 保留用户的备用范围

**文件与接口** 在 `shared/protocol/src/providers/wire.rs` 定义 `ModelTarget { provider: String, model: String }`、`RoutingMode::{Auto, Default}`、`FallbackChoice::{Automatic, Ordered(Vec<ModelTarget>)}`，通过 `shared/protocol/src/providers/mod.rs` 导出。`src/config/types/phase6_wiring.rs` 的 `FallbackProviderToml` 增加可缺省的 `mode`、`selection` 和 `excluded`。`src/orchestrator/deps_builder/provider_chain.rs` 消费旧配置与新字段，输出 `resolve_fallback_scope(config: &Config) -> FallbackScope`，内部枚举为 `Disabled | Automatic | Ordered(Vec<ModelTarget>) | Legacy(Vec<String>)`。

- [ ] 先在 `provider_chain.rs` 的测试里复现原 `assemble_fallbacks_auto_derives_when_chain_entries_all_invalid`，记录基线通过。将其改为 `model_policy_invalid_manual_chain_stays_empty`，断言 `assert!(!auto_derived && nodes.is_empty())`。增加 `model_policy_config_roundtrip`，验证自动、关闭、手动空、重复、旧 `provider`、`chain`、`general.fallback_providers` 的优先级和配置往返。
- [ ] `core_test model_policy_` 应暴露旧链扩张。
- [ ] 先根据输入确定来源，再过滤。新字段优先，旧非空列表保留供应商梯，缺省 Auto。手动模型列表按完整目标首次出现去重，保留同供应商不同模型。关闭策略不删除已保存偏好。
- [ ] `core_test provider_chain::tests` 通过，检查现有同协议排序与兼容配置断言。
- [ ] 提交 `feat(providers): preserve explicit fallback scope`。

### Task 2: 统一可委派目录与跨端点授权

**文件与接口** 扩展 `src/providers/session_model_handle/selectable.rs`、`src/providers/session_model_handle.rs` 的 `SelectableModelsSnapshot` 发布，复用 `src/providers/model_catalog/record.rs`。在 `src/providers/model_policy.rs` 定义 `Purpose::{AutomaticFallback, ManualFallback, Delegation}` 和 `eligible(&self, origin: &ModelTarget, target: &ModelTarget, purpose: Purpose) -> Result<(), EligibilityError>`，在 `src/providers/mod.rs` 导出。在 `SelectableModelsSnapshot` 上实现上述 `eligible` 方法。`EligibilityError` 区分未知、失效、越权、冷却、能力不符。配置复用任务 1 的设置，新增分别绑定端点与身份的自动回退和委派授权、按目标存储的备注。

- [ ] 在 `src/builtin_tools/list_models.rs` 增加 `model_policy_discovery_is_not_permission`、`model_policy_replaced_mount_revokes_grant`。同端点可见，手动授权仅允许手动回退，已认证但无委派授权的跨端点模型不进入默认候选。`assert_eq!(target.model, "vendor/model")`，撤销后 `assert!(snapshot.eligible(&origin, &target, Purpose::Delegation).is_err())`。
- [ ] `core_test model_policy_` 应暴露目录和执行资格不一致。
- [ ] 发布时从现有挂载身份取得不可逆的内部标识或复用现有版本标识，不输出凭据。读取时对照最新身份、数据边界、健康状态。`list_models` 默认投影可委派项，保留 `all` 和 `refresh` 权限语义，复用价格、来源、窗口和能力，加入健康、特长与用户备注。仅投影已有可归属统计。未知值保留未知，备注不可授予能力。无刷新时不得新增网络调用。
- [ ] `core_test list_models` 和 `core_test session_model_handle` 通过，核查匿名、禁用、退役、自定义端点和同名模型。
- [ ] 提交 `feat(providers): expose scoped model profiles`。

### Task 3: 让执行链落实两种模式

**文件与接口** `src/orchestrator/harness_bridge/llm.rs` 保留 `bind_transport` 优先级。`src/providers/failover/provider.rs` 为 `candidates` 接入任务 1 的 `FallbackScope` 和任务 2 的资格检查，输出既有 `CandidatePlan`。`src/providers/metering.rs` 和 `src/providers/route_witness.rs` 沿用现有主体与实际目标。

- [ ] 在 `src/providers/failover/tests.rs` 用记录请求的假供应商增加 `model_policy_dial_matrix`。关闭后失败断言 `assert_eq!(targets, [a])`，Auto 限流后恢复断言 `assert_eq!(targets, [a, b, a])`，手动 `[b]` 失效不得调用 `c`。`model_policy_tool_delta_stops_replay` 断言只有一次尝试。在 `src/orchestrator/harness_bridge/tests.rs` 覆盖本轮选择、有效和失效 pin、Strict 与 Preferred。
- [ ] `core_test model_policy_` 应复现同供应商换模或越界回退。
- [ ] 在 `walk` 同时约束首选模型梯和备用节点。自动候选按能力、窗口、权限过滤，再按同型号、能力覆盖、原梯序、同协议和稳定 ID 排序。仅在可恢复服务故障或已知不可用时换目标。拒答、取消、输入、权限、上下文与能力错误直接返回。已有冷却、半开和预算继续有效。冻结本次顺序，每次发送前重验资格。输出或工具增量后禁止重放。删除重复的启动与实时派生分支，预览共用同一解析逻辑。
- [ ] 增加 `model_policy_attempt_accounting`，断言 `assert_eq!(charged_attempts, sent_attempts)`，覆盖失败和成功分别计量、在途超额、未知价格和原主体。核查 `ModelResolved` 终态与真实目标一致，原 pin 不变，原因码不含正文。
- [ ] `core_test providers::failover`、`core_test model_policy_`、`core_test providers::metering` 均通过。
- [ ] 提交 `feat(providers): enforce request scoped failover`。

### Task 4: 用户确认主会话模型变更

**文件与接口** 在 `src/builtin_tools/select_model.rs` 分离模型提议与用户直接写入。复用 `src/approval/tool_call.rs` 的调用身份、`src/approval/operator_requester.rs` 的审批与 `src/providers/session_model_handle.rs` 的会话版本。`ModelChangeProposal` 携带会话、调用者、版本、目标、理由和到期信息，`async fn confirm_model_change(proposal: ModelChangeProposal) -> Result<SessionModelUpdate, ModelChangeError>` 只在授权确认路径消费。

- [ ] 把工具直接写入的测试改为 `model_policy_proposal_requires_confirmation`，断言 `assert_eq!(before, get_session_model(&key))`。加 `model_policy_stale_or_duplicate_confirmation` 验证并发重复确认至多一次成功、拒绝、超时、无通道、会话变化与撤权均无写入。保留 `/model` 和直接选择器测试。
- [ ] `core_test select_model` 应复现未确认即写入。
- [ ] 按可信调用入口分流，禁止通过工具参数声明自己是用户。确认时复查当前会话、版本和精确资格，在 `update_session_model_durable` 的持久化更新路径中原子校验预期版本，写入失败不得发布或报告成功，下一次新运行生效。同步调整工具说明、返回值、`list_models` 提示。
- [ ] `core_test select_model`、`core_test model_policy_` 通过，验证直接用户命令无需二次确认。
- [ ] 提交 `feat(chat): confirm agent proposed model changes`。

### Task 5: 子任务独立绑定模型

**文件与接口** 在 `src/agents/subagent_tool/spawn.rs` 统一 `resolve_child_target(parent: &ModelTarget, requested: Option<&str>, snapshot: &SelectableModelsSnapshot) -> Result<ModelTarget, ModelSelectionError>`。`src/agents/subagent_tool/{types,loop_tool}.rs` 保持工具格式，实际派发复用任务 2 的 `eligible` 和任务 3 的精确传输。

- [ ] 在 `src/agents/subagent_tool/tests.rs` 增加 `model_policy_children_follow_serving_parent`，父请求 A 回退 B 后，批量 `[None, Some("c/v/x")]` 断言 `assert_eq!(actual, [b, c])`。覆盖前台、后台、两种模式、歧义裸 ID、排队撤权、子任务失败与父 pin 不变。
- [ ] `core_test model_policy_children` 应暴露继承或重验缺口。
- [ ] 从实际服务见证取得父目标。精确限定名保留首个分隔符后的原 ID，裸 ID 先按已发布快照解析，歧义返回候选。创建与发送前重验授权。失败向父任务返回原因和重试信息，受原预算及取消约束，禁止自动扩大范围。
- [ ] `core_test subagent_tool` 通过，检查批量取消后无额外调用。
- [ ] 提交 `feat(subagents): bind each child to an authorized target`。

### Task 6: 能力不足时安全委派附件

**文件与接口** `src/orchestrator/harness_bridge/runner_impl.rs` 的 `PendingAttachments` 分支负责绑定后的表示，`src/orchestrator/flow_spec.rs` 保留已有媒体所有权，`src/agents/subagent_tool/{types,spawn,loop_tool}.rs` 接受可选 `attachment_refs`。`AttachmentRef` 是受会话和任务限制的引用，`authorize_attachment(&self, child: &ModelTarget, reference: &AttachmentRef) -> Result<(), AttachmentError>` 复用原媒体与任务作用域。

- [ ] 在 `src/orchestrator/harness_bridge/tests.rs` 增加 `model_policy_attachment_delegation`，断言 `assert!(!parent_received_image)`、`assert_eq!(authorized_child_reads, 1)`。拒绝跨会话、已撤销、过期、取消和禁止外传的引用。无视觉候选时主会话得到可解释结果。
- [ ] `core_test model_policy_attachment` 应暴露引用缺口。
- [ ] 保留原生支持路径。缺能力时传类型、引用、任务说明，由主 Agent 显式选子任务，读取前重验权限与能力。禁止用附件路径代替授权，取消准备不写消息。
- [ ] `core_test attachment` 和 `core_test subagent_tool` 通过，含现有取消与工具参数契约。
- [ ] 提交 `feat(chat): delegate scoped attachment references`。

### Task 7: 接通设置、审批与两个传输入口

**文件与接口** `shared/protocol/src/providers/wire.rs` 新增 `ModelPolicyView` 与 `UpdateModelPolicy`，带版本、模式、备用选择、排除项、授权范围、备注。`src/gateway/handlers/providers/{mod,handlers,types,tests}.rs` 接入 `providers.model_policy.get`、`providers.model_policy.update`，只允许管理员读写完整策略。复用现有提供商能力注册、`src/gateway/desktop_capability/dispatch.rs`、`src/gateway/server/connection/mod.rs` 和 `src/gateway/method_census.rs`。`interfaces/panel/shell/GatewayProviders.tsx` 挂载 `ModelPolicySettings.tsx`，`interfaces/panel/modules/chat/ModelPicker.tsx` 与已有审批界面呈现选择与原因。

- [ ] 新增 `interfaces/panel/shell/ModelPolicySettings.test.tsx`，`model_policy_roundtrip` 断言 `expect(saved.mode).toBe('default')`，重新启用保留顺序，保存失败保留编辑，恢复自动需显式操作。Rust `model_policy_admin_only` 断言成员写入被拒，旧版本更新不覆盖新值。
- [ ] `core_test model_policy_admin_only` 与 `just panel-tsx-test` 确认缺少新入口或控件。
- [ ] 发布配置后下一次请求读取新策略。显示候选顺序、失效原因、两份授权与备注。聊天呈现实际模型、回退原因及确认提议。桌面直接经 IPC，Web 走 Gateway。成员只读允许展示的结果。扩展共享协议的序列化测试，禁止客户端另做排序或授权判定。
- [ ] `core_test model_policy_`、`just panel-tsx-test`、`cargo test --locked -p aleph-desktop-macos` 通过。实际检查桌面与窄屏的编辑、确认、拒绝、错误恢复和键盘操作。
- [ ] 提交 `feat(panel): manage model policy through both transports`。

### Task 8: 真实链路、性能对照与文档门禁

**文件与接口** 新增 `qa/model_policy/probe.py`，入口 `python3 qa/model_policy/probe.py --transport both`，基准入口 `python3 qa/model_policy/probe.py --benchmark --revision <commit>`。测试脚本在隔离工作树内用临时配置、模拟服务和真实宿主，不访问用户真实配置。扩展 `.github/workflows/aleph-core-ci.yml`，校对 `docs/reference/{FEATURE_LOCATOR,MODEL_CATALOG,MULTI_AGENT_SYSTEM}.md`。

- [ ] 编写 `test_transport_parity`，先关闭 Gateway 检查桌面独立运行，再并行驱动两个入口。断言 `assert ipc.targets == web.targets == expected`，同时核对错误、附件读者、主会话最终选择、路由事件与用量。故意让假供应商收到一个额外请求，确认断言失败后移除故障注入。
- [ ] 基线 `915b6d1386` 与分支 HEAD 各建隔离构建，固定相同编译选项、1/10/100 个候选、同一故障序列。各用例预热 10 次、采样 100 次、重复 3 轮，分别记录首选成功、全失效、目录投影、配置刷新耗时 p50/p95、峰值内存、实际请求数、错误和环境。旧版没有的行为只报告新版数据。两次 `--revision` 输出带提交号的 JSON，禁止以 Magpie 请求解析替代 Aleph 路由性能。
- [ ] `python3 qa/model_policy/probe.py --transport both` 通过。将确定性 Rust 行为测试、Panel 检查和可运行宿主的双通道测试接入 CI，发布实测报告，未达到目标照实记录。`git diff --numstat 915b6d1386` 分开统计产品、测试、文档。
- [ ] 更新 §3.6 的优先级、授权、旧配置迁移、子任务和验证入口。更正 `MODEL_CATALOG.md` 中仍称 `cost_aware` 参与当前排序的段落，保留历史标记，删除过时工具说明和反向测试。`git diff --check` 与相关测试通过后提交 `test(model-policy): verify transport parity and update references`。
