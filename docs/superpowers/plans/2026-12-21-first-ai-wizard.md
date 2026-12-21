# Aleph 首次 AI 接入 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Panel 可交互后只自动展示一次首次接入弹窗。接通后引导第一次对话，后续故障在原对话内修复，不再自动弹窗。

**Architecture:** Rust Core 决定接入状态、权限和配置保存。保留现有会话选模、健康检查和故障转移策略。Gateway 输出无密钥的结构化结果。共享 Panel 负责弹窗、聊天内提示和用户操作，沿用现有模型选择、聊天发送和授权路径。

**Tech Stack:** Rust、Tokio、Gateway JSON-RPC、NSH TSX、Python、Hyperfine。

**Spec:** `docs/superpowers/specs/2026-12-21-first-ai-wizard-design.md`

## Global Constraints

- 只在 `.worktrees/first-ai-wizard` 的 `feature/first-ai-wizard` 工作。基线 `4169b52262`。下文列名为拟新增接口，先核对现有等价类型并复用。每项通过后按路径提交，避免夹带其他修改。
- 不阻塞首屏，不自动安装或下载，不后台试用收费模型，不将密钥传入聊天、持久化前端存储或日志。沿用现有 Capability 和授权契约。保留旧客户端兼容性。
- 每个分片先运行新增测试确认预期失败，再实施并重复同一命令。仅在独立交付、隔离环境或独立审阅时使用子代理。不同写入者使用独立 `.worktrees/` 子分支，主执行者验收并合并。

## Review Focus

1. 用户开始输入后才收到首次状态，不能盖住草稿。
2. 两个窗口同时接入，较慢的结果不能覆盖先成功的默认值。
3. 模型测试有文字回复但未验证工具时，不能承诺可修改设置。
4. 普通 429 不得误报余额耗尽。
5. 旧会话迟到的失败和重连重复事件不能污染新对话。

---

### 任务 1　首屏基线与延迟激活

文件 `qa/nsh_panel_launcher.py`、`qa/test_nsh_panel_launcher.py`、`interfaces/panel/shell/Shell.tsx`、`interfaces/panel/App.test.tsx`。新增 `qa/first_ai_startup.py`。

- [ ] 在改产品前保存基线产物、提交号、工具版本和环境。增加 `test_first_ai_requires_render_and_input`，断言 `ready` 不能替代实际呈现，检测时间必须晚于呈现和输入可用两个事件。增加 `firstAI_does_not_interrupt_draft`，延迟状态返回时先输入，断言焦点、草稿不变。
- [ ] 运行 `python -m unittest qa.test_nsh_panel_launcher` 和 `just panel-tsx-test`，确认新增断言能识别缺失事件与提前激活。
- [ ] 实现 `canOfferFirstAI(state: PanelReadiness): boolean`，要求普通可见界面、实际呈现、交互可用、连接就绪、无冲突对话及输入。建立异步入口，启动路径不导入向导实现。增加 `qa/first_ai_startup.py --variant baseline --mode warm` 和 `--mode cold` 单样本命令，复用现有启动器并记录原始事件及进程退出状态。
- [ ] 重跑上述测试，检查挂起任务不阻断输入。固定同一测试驱动，基线使用未加入向导的产品。提交 `记录首屏基线并延迟首次引导激活`。

### 任务 2　日常故障只在原对话修复

文件 `interfaces/panel/modules/Chat.tsx`、`interfaces/panel/App.test.tsx`。复用现有 `RunError.error_code`、重试和设置入口。

- [ ] 增加 `firstAI_repair_stays_inline`。对已接通用户模拟凭据失效、明确余额耗尽、普通 429、离线、其他错误、重复事件和旧会话迟到事件。断言只更新对应消息、保留草稿、无自动弹窗、无自动重发、普通 429 不提示余额耗尽。
- [ ] 运行 `just panel-tsx-test`，确认测试能暴露缺失或错误的恢复入口。
- [ ] 实现 `repairAction(code: string | undefined): "login" | "usage" | "retry" | "check"`，仅按现有明确错误码提供对话内操作。原因未知时提供检查连接入口，保留已有手动选模入口。用户主动操作前不改变模型，不增加候选健康检测、会话默认模型规则或自动路由。
- [ ] 重跑上述测试。提交 `在原对话提供接入故障修复入口`。

### 任务 3　首次状态与本地发现

新增 `src/gateway/handlers/wizard/first_ai.rs`、`src/providers/local_discovery.rs`。修改 `src/gateway/handlers/{wizard,mod}.rs`、`src/bin/aleph-server/commands/start/mod.rs`、`src/providers/mod.rs`、`src/providers/model_catalog/discovery.rs` 和 `src/gateway/{method_admin,method_census}.rs`。

- [ ] 增加 `first_ai_offer_once`、`first_ai_local_discovery`。覆盖并发窗口唯一领取、展示确认、跳过后重启、老用户、读取失败、非管理员和远程连接零探测。模拟两类列表、空列表、拒绝、慢响应、超大响应、重定向和取消。断言仅请求允许的本机地址。
- [ ] 运行 `cargo test --locked -p alephcore --lib first_ai_`，确认首次状态和探测行为缺失。
- [ ] 实现 `wizard.firstAIStatus` 返回 `Eligible | Offered | Connected | Repair | Restricted`。Core 以用户和服务为键原子领取展示资格，渲染确认后持久记录，未展示释放占用。连接身份从可信会话获取。手动入口不依赖自动展示资格。
- [ ] 实现 `wizard.discoverLocal`，调用 `discover_local() -> Vec<LocalServiceResult>`。仅并行访问回环端口 11434 的 `/api/tags` 和 1234 的 `/v1/models`，禁代理、禁重定向、限时限量。复用列表解析并区分服务结果。重跑测试和方法权限检查，提交 `按用户记录首次展示并发现本机模型`。

### 任务 4　接通、验证与保存

文件 `src/gateway/handlers/wizard/first_ai.rs`、`src/gateway/handlers/providers/{handlers,helpers,tests}.rs`、`src/providers/probe.rs`、`src/gateway/handlers/oauth.rs`、`src/wizard/flows/onboarding.rs` 和任务 3 的注册入口。

- [ ] 增加 `first_ai_connect_verified_snapshot`。用模拟服务验证工具调用、仅文字、用户确认先聊天、无效凭据、冷启动超时。注入保存失败、密钥失败、热加载失败、回滚失败、并发改写和登录取消。断言原默认不丢失、秘密不进日志、两次提交只有一个生效、重启后仍能使用。
- [ ] 运行 `cargo test --locked -p alephcore --lib first_ai_connect` 复现缺口。
- [ ] 实现 `wizard.connectFirstAI`，输入所选服务、模型、认证方式、配置版本及仅聊天确认，返回 `Connected | ChatOnlyConfirmation | Conflict | RecoverableFailure`。调用无副作用的工具验证，复用现有配置和密钥提交路径，校验快照，写入、热加载、确认实际默认绑定，按写入所有权补偿失败。账号登录独立保留，失败时不冒充接通。
- [ ] 核查旧 `wizard.*` 客户端与测试，兼容必要协议，移除虚假成功及失去调用方的旧引导代码。重跑上述测试及 `cargo test --locked -p alephcore --lib wizard`，提交 `验证并持久化首个 AI`。

### 任务 5　居中弹窗与首次对话

新增 `interfaces/panel/shell/FirstAIWizard.tsx`。修改 `interfaces/panel/shell/{Shell,GatewayProviders}.tsx`、`interfaces/panel/modules/Chat.tsx`、`interfaces/panel/App.test.tsx`。

- [ ] 增加 `firstAI_modal_paths` 和 `firstAI_handoff_once`。覆盖首次弹窗、切换入口时迟到结果、取消、Esc、焦点还原、无模型、多模型、安装帮助、在线密钥与登录、工具验证失败、接通后的第一条消息恰好发送一次。断言后续失效只出现聊天内提示。
- [ ] 运行 `just panel-tsx-test`，确认新增测试失败在缺少弹窗或交接行为。
- [ ] 接入任务 1、3、4。使用共享弹窗与表单组件，复用预设、登录和模型选择逻辑。按设计提供官方入口、费用与凭据提示、安装说明和重试。成功后关闭并进入空白聊天，使用现有发送函数，保留原草稿。补齐中英文、键盘、窄屏和错误恢复。
- [ ] 重跑 `just panel-tsx-test`、`cargo test --locked -p aleph-panel-ui --test style_guard`。使用真实 Panel 演练桌面和窄屏，记录截图与失败证据。提交 `首次接入使用居中弹窗并引导第一条对话`。

### 任务 6　回归门禁与交付

文件 `qa/first_ai_startup.py`、`qa/test_nsh_panel_launcher.py`、`docs/reference/{FEATURE_LOCATOR,MODEL_CATALOG,DESKTOP_SHELL,SUBSYSTEM_ROUTING}.md`、`docs/superpowers/specs/2026-09-29-wizard-onboarding-scope.md`。

- [ ] 增加 `test_first_ai_startup_rejects_early_probe` 和 `test_first_ai_startup_detects_regression`，注入提前探测和人为退化，验证 `python -m unittest qa.test_nsh_panel_launcher` 能发现后再接入已有性能判据。
- [ ] 同机同构建交替执行 `hyperfine --warmup 3 --runs 20 --export-json .superpowers/first-ai-warm.json 'python qa/first_ai_startup.py --variant baseline --mode warm' 'python qa/first_ai_startup.py --variant candidate --mode warm'`。反序再跑一轮，冷启动改用 `--warmup 0`、`--mode cold` 和隔离配置。每个场景分别保存结果。进程总时长只作辅助，以实际事件的首帧、输入、引导时刻为主。报告样本、异常值、P50、P95 和相对变化。
- [ ] 重跑各分片，检查无响应服务、已有 AI、首次用户、零回复故障和重启。核对增删行与死代码，独立审阅分支，发现回归先补自动测试再修复。
- [ ] 校订文件定位、首次接入、故障恢复入口、权限、首次时序和验证命令，标记旧范围说明已替代。运行 `git diff --check 4169b52262`，提交 `固化首次接入回归检查并同步参考文档`。报告实测与未覆盖环境，未经授权不合并 main。
