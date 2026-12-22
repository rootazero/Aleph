# Aleph 全局界面国际化 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让所有 Aleph 自有用户界面和通知共享同一套翻译，使 TUI 固定英语，并让用户独立设置模型回复语言。

**Architecture:** 从领域 JSON 一次解析生成 Rust、TS、JS 静态资源，按展示端选择语言。Core 管理设置和执行快照，Panel 按实例响应式渲染，协议保留旧文本。

**Tech Stack:** Rust Cargo workspace、Node.js、NSH TSX、JavaScript、JSON、CLDR。

**Spec:** [已批准的设计](../specs/2026-12-22-unified-ui-i18n-design.md)

## Global Constraints

- `locales/` 是唯一人工翻译来源。首批 `en`、`zh-Hans`，缺译回退 `en`。保留 `null`、`en`、`zh` 写入兼容。生成物提交入库，纯 Cargo 构建无需 Node。
- TUI 的界面固定英语。用户、第三方及模型内容、历史文本、机器标识和日志不翻译。不得将本地化摘要注入模型输入。
- Rust Core 唯一持有应用状态与授权。保持旧客户端、旧队列及离线启动能力。只在展示边界格式化与转义。
- 每个提交仅暂存该任务实际修改的路径，含对应资源及生成物。每个任务先读设计与 `docs/reference/SUBSYSTEM_ROUTING.md` 中对应约束。下列命令在仓库根目录运行。

## Review Focus

1. 旧配置首次清空界面语言，重启后模型应沿用修改前的偏好（任务 4）。
2. 连接 A 的迟到回读不可覆盖连接 B 的语言或草稿（任务 5）。
3. 用户名包含 `{count}` 或 HTML 时只插值一次，显示为文本（任务 2、3）。
4. 同一终止事件在中文 Panel 和英语 TUI 并发显示时互不影响（任务 6）。
5. 周期任务跨重启重试与下一次执行应分别使用旧、新语言（任务 9）。

---

## 文件分工与顺序

`tools/i18n/` 负责校验、生成和盘点，`shared/i18n/` 提供无上层依赖的 Rust 库，`interfaces/panel/i18n/` 持有生成 TS 和实例翻译器，`interfaces/panel/web/` 只加载宿主所需的 JS。`src/config/` 管理持久化，`src/gateway/`、`src/tasks/` 处理消息边界。先完成任务 1–6 的完整链路，再执行 7–9，最后由 10 验收。每次扩充资源后运行 `node tools/i18n/generate.mjs` 并复核生成差异。

### Task 1: 生成可校验的资源目录

**Files:** 新建 `locales/manifest.json`、`locales/{en,zh-Hans}/{common,chat,settings}.json`、`tools/i18n/{catalog,generate,catalog.test}.mjs`、`tools/i18n/fixtures.json`、`tools/i18n/cldr/plurals.json` 和同目录来源及许可证。

**Interfaces:** `readCatalog(root: string): Catalog` 返回 `locales, keys, templates, rules`。`generate.mjs [--root DIR] [--check]` 的 root 指仓库或临时镜像。检查只读，差异退出 1。

- [ ] 在 `catalog.test.mjs` 写 `rejects_invalid_catalog`，逐例断言 `assert.throws(() => readCatalog(root), /duplicate|collision|alias|placeholder|plural|missing|empty|extra/)`，覆盖重复原始 JSON 键、路径冲突、非法或重复标签、参数名和类型、空译文、缺键、多键、无 other、规则缺失、花括号错误。另测未发布语言缺键允许回退。
- [ ] 运行 `node --test tools/i18n/catalog.test.mjs`，确认缺模块失败。
- [ ] 实现解析器，保留原始键用于检测重复，模板编译成文本、参数及复数分支。按设计样例加入 `chat.send`、`chat.message_count`，清单记录 `tag, aliases, configValue, nativeName, pluralRule, published`。固定 CLDR 版本并收录完整整数基数规则数据，生成时只选已注册语言。生成排序稳定、无时间戳的 `tools/i18n/catalog.generated.json` 作为检查和盘点索引。
- [ ] 再跑上述测试并连续生成两次，`node tools/i18n/generate.mjs --check` 返回 0。临时修改索引后检查返回 1 且文件未被覆盖。
- [ ] 提交 `git commit -m "feat(i18n): 校验领域资源和翻译参数"`。

### Task 2: Rust 类型与离线运行库

**Files:** 修改 `Cargo.toml`、`Cargo.lock`、`tools/i18n/generate.mjs`，新建 `tools/i18n/rust.mjs`、`shared/i18n/{Cargo.toml,src/lib.rs,src/generated.rs,tests/contract.rs}`。

**Interfaces:** 消费任务 1 的 `Catalog`。库 `aleph-i18n` 导出 `Locale::resolve(tag: &str) -> Locale`、`Locale::tag(self) -> &'static str`、`chat::message_count(locale: Locale, count: u64) -> String` 及同模式领域函数。外部输入先校验 `0..=9007199254740991`，生成库暴露 `checked_count(value: u64) -> Option<u64>`，大于上限返回 `None`。

- [ ] 在 `contract.rs` 写 `catalog_contract`，读取共享样例。断言 `assert_eq!(chat::message_count(Locale::resolve("en-US"), 1), "1 message")`。覆盖 0、2、`ZH_cn`、未知标签、超范围参数拒绝、Unicode、转义花括号、重复参数、调序和参数值原样保留。用编译失败文档测试覆盖错误参数类型。
- [ ] 运行 `cargo test -p aleph-i18n`，确认包尚不存在。
- [ ] 接入 workspace 并生成函数、标签映射与复数分派。精确标签优先于别名及基础语言。回退时以英文规则重新选择分支。测试专用模板只从夹具生成。更新锁文件并排除无关版本漂移。
- [ ] `cargo test --locked -p aleph-i18n` 含文档测试通过，`cargo check --locked --offline -p aleph-i18n` 在依赖已缓存时通过。
- [ ] 提交 `git commit -m "feat(i18n): 生成独立 Rust 翻译库"`。

### Task 3: TS、JS 与迁移基线

**Files:** 新建 `tools/i18n/{javascript,audit,audit.test}.mjs`、`tools/i18n/baseline.json`、`interfaces/panel/i18n/{generated.ts,index.ts,contract.test.tsx}`、`interfaces/panel/web/{i18n.generated.js,i18n.test.mjs}`。修改 `tools/i18n/generate.mjs`、`interfaces/panel/tsconfig.json`（仅在需要包含新目录时）。

**Interfaces:** `resolveLocale(tag: string): Locale`、`createTranslator(current: () => Locale): Translator`，`Translator` 按键映射必填命名参数，JS 同语义。`node tools/i18n/audit.mjs [--inventory]` 输出路径、展示位置、领域和稳定指纹。

- [ ] 写 `catalog_contract` 复用任务 2 样例，断言 `t("chat.message_count", {count: 2}) === "2 messages"`，参数 `"{count}<b>王</b>"` 保持原样。写 `audit_detects_copy`，断言 `assert.equal(findings.length, 4)`，输入双语 helper、英文按钮、中文无障碍标签、Rust 通知，另含日志和测试夹具。添加未知键和缺少 count 的负例。
- [ ] `node --test tools/i18n/audit.test.mjs interfaces/panel/web/i18n.test.mjs` 确认缺实现失败。
- [ ] 生成静态模块和 TS 参数映射，导出 `MessageRef = { [K in keyof Args]: { key: K, args: Args[K] } }[keyof Args]`，其中 `Args` 为生成的键到参数对象映射，无参键对应 `undefined`。JS 静态检查调用参数。运行时不用 Intl 或文件系统。扫描生产展示调用、JSX、宿主失败页及 Rust 文案，排除归档、生成物、测试和非展示内容。人工核对清单，按业务领域记录迁移项，后续只能减少。对照发布构建记录迁移前包体、冷启动时间和测量条件。
- [ ] 重跑 Node 测试、`nsh test interfaces/panel --filter catalog_contract`、`nsh check interfaces/panel`、`node tools/i18n/audit.mjs`，均通过。分别引入错误键和错误参数确认类型检查会失败，再还原负例。
- [ ] 提交 `git commit -m "feat(i18n): 生成 Panel 和 Web 翻译器并登记存量文案"`。

### Task 4: 独立模型回复偏好与原子迁移

**Files:** 修改 `src/config/types/general.rs`、`src/config/{patcher,validate}.rs`、`src/gateway/handlers/general_config.rs`、`src/bin/aleph-server/commands/start/orchestrator_init.rs`、`src/orchestrator/harness_bridge/prompt_build.rs` 及 `Cargo.toml`。

**Interfaces:** `GeneralConfig.response_language: Option<String>`，`effective_response_language(&self) -> Option<&str>`，`freeze_response_language(&mut self)`。RPC 增加 `response_language`，`"auto"` 表示模型自动决定。

- [ ] 写 `i18n_legacy_clear_then_restart`，旧 `zh-Hans` 经 RPC 和补丁各清空一次界面设置、重载后 `assert_eq!(cfg.general.effective_response_language(), Some("zh-Hans"))`。覆盖旧英语、自定义标签、空值、显式 auto、仅改回复语言、旧客户端部分写入及落盘失败。用相同请求比较界面切换前后的模型输入字节。
- [ ] `cargo test --locked -p alephcore --lib i18n_` 确认缺字段或方法失败。
- [ ] 区分旧数据缺字段和新建配置默认 `Some("auto")`。在覆盖前从旧值继承，和变更一次提交，失败回滚并返回错误。逐项核对其他写入口及直接序列化，保留无关字段。验证器用清单替代固定语言列表。编排器只读独立偏好，auto 转 `None`，回读暴露有效值。核实模型配置重载时机并供任务 5 使用。
- [ ] 重跑上述测试及 `cargo test --locked -p alephcore --lib general_config`、`cargo check --locked -p alephcore --bin aleph-server`，通过且无意外配置漂移。
- [ ] 提交 `git commit -m "feat(config): 分离界面和模型回复语言"`。

### Task 5: Panel 启动与两个独立设置

**Files:** 修改 `interfaces/panel/i18n/index.ts`、`interfaces/panel/{App.tsx,App.test.tsx}`、`interfaces/panel/shell/{Shell,FirstAIWizard,GatewayGeneral}.tsx`、`locales/{en,zh-Hans}/{settings,common}.json`。

**Interfaces:** 在 `interfaces/panel/i18n/index.ts` 中实现 `createPanelI18n(hostLocale: () => string)` 返回 `{locale: () => Locale, t: Translator, setGatewayLanguage: (value: string | null) => void}`。沿用 `general_config.get/update` 和幂等键。

- [ ] 在 `App.test.tsx` 写 `i18n_settings_isolation`，`openPanel` 使用 `en-US` 宿主、中文网关，断言 `app.shows("界面语言")` 和 `app.shows("模型回复语言")`。切到 B 后让 A 的请求迟到，断言 B 的语言、草稿、弹窗不变。另测离线向导、保存失败重试、系统语言、自动回复和自定义旧值。
- [ ] `nsh test interfaces/panel --filter i18n_settings` 确认缺新设置失败。
- [ ] 在实例内创建响应式语言，清单生成选项。分别只写修改字段，成功回读后刷新，失败保留已确认值，必要时显示重启提示。临时从新 locale 派生旧组件所需布尔值，任务 7 删除。保存提示用键和参数。
- [ ] 重跑定向测试和 `just panel-tsx-test` 全通过。
- [ ] 提交 `git commit -m "feat(panel): 独立选择界面和回复语言"`。

### Task 6: 同一终止事件跨端展示

**Files:** 修改 `shared/protocol/{Cargo.toml,src/terminate.rs}`、`shared/ui_logic/src/transcript/affordance.rs`、`interfaces/tui/{Cargo.toml,src/tui/app/events.rs,src/tui/app/mod.rs}`、`interfaces/panel/App.test.tsx`、任务 3 清单中终止原因的 Panel 消费点及 `locales/{en,zh-Hans}/errors.json`。

**Interfaces:** 保持 `terminate::label` 及已有 token 的协议契约，增加生成的 `errors::run_stopped(locale: Locale, reason: &str) -> String`。TUI `halt_notice(token: &str) -> String` 固定英语。

- [ ] 写 `i18n_same_stop_event`，Rust 和 Panel 共用同一已知 token，分别断言 `assert!(halt_notice(token).starts_with("Run stopped: "))` 与 `app.shows("运行已停止：" + reason)`。覆盖未知 token、首帧、中文环境下的进度词、中文模型原文。
- [ ] `cargo test --locked -p aleph-tui i18n_same_stop_event` 应因旧签名失败。
- [ ] 复用机器码按展示端取译文，去除 TUI 的环境分支，保留其他消费者需要的共享接口。检查其余 TUI 系统提示，生成资源替换手写原因表，保持现有静态返回类型兼容。
- [ ] 运行 `cargo test --locked -p aleph-protocol -p shared-ui-logic -p aleph-tui` 和 `nsh test interfaces/panel --filter i18n_same_stop_event`，验证中英文环境结果一致。
- [ ] 提交 `git commit -m "feat(tui): 固定英语并共享终止原因键"`。

### Task 7: 按领域迁移 Panel 与宿主

**Files:** `tools/i18n/baseline.json` 中 `interfaces/panel/{shell,modules,ui,src,web}/` 和 `desktop/{host,shared,macos,linux,windows,nsh-shell}/`的逐文件路径，`interfaces/panel/{App.tsx,App.test.tsx,web/host.js,web/host.test.mjs}`、`locales/{en,zh-Hans}/<领域>.json`。每批从清单锁定同一领域的生产路径及对应测试。

**Interfaces:** 消费任务 5 的 `t`，临时状态用 `MessageRef`（由任务 3 键与参数映射生成的可辨识联合），渲染时解析。Web 宿主按实际加载方式引用生成 JS。

按启动与宿主、聊天、代理与团队、记忆、设置及清单其余领域依次重复以下五步，每批独立评审。

- [ ] 写 `i18n_<domain>_switch`，对该领域现有真实控件和无障碍名称断言两次切换。聊天样例 `app.shows("发送")` 后切英语 `app.shows("Send")`，保持草稿。宿主另测加载失败页文本及 HTML 转义。
- [ ] `node tools/i18n/audit.mjs --inventory` 确认该批仍有存量项，删除对应基线豁免后 `node tools/i18n/audit.mjs` 必须失败。
- [ ] 迁移双语函数、三元式、单语标签和含变量整句。按参数语义核对已有 `label(zh,en)` 与 `t(en,zh)` 顺序，复用同义键。必要时由同一生成器输出宿主静态资源。最后一批移除 `chinese()` 及过渡属性。
- [ ] `just panel-tsx-test`、`node tools/i18n/audit.mjs` 通过，库存中该批清零。在桌面和 Web 窄屏验证长文本、重连、未关闭弹窗和焦点。
- [ ] 每批执行 `git commit -m "feat(panel): 迁移当前业务领域文案"`，提交说明中写实际领域名。

### Task 8: Core 系统消息及渠道

**Files:** 修改 `src/gateway/{i18n,channel_approval,delivery_queue}.rs`、`src/gateway/inbound_router/{executor,command_handler}.rs`、`src/gateway/reply_emitter/config.rs`、`src/gateway/busy_queue/durable.rs`、清单中的渠道发送端及对应协议类型、`locales/{en,zh-Hans}/{notifications,errors}.json`。

**Interfaces:** `resolve_delivery_locale(stamp: Option<&str>, configured: Option<&str>) -> Locale`，优先快照，再取配置，两者缺失用 `zh-Hans`。旧文本旁可选 `message_id: String`、`message_args`，仅含允许的展示参数。

- [ ] 写 `i18n_delivery`，断言 `assert_eq!(resolve_delivery_locale(None, None).tag(), "zh-Hans")`，未知显式值为 `en`。覆盖旧队列 `zh`、新标签、未知码、审批、直接回执、旧客户端反序列化、第三方诊断原样保留及敏感字段不出现在参数中。
- [ ] `cargo test --locked -p alephcore --lib i18n_delivery` 确认缺解析函数失败。
- [ ] 保留 `Msg` 业务分派，替换手写词表和仅支持两种语言的队列匹配。优先复用现有结构字段，仅对缺少机器标识的多端消息加可选字段。分批迁移直发通知，区分用户摘要和模型载荷，按渠道格式转义。旧文本无标识时原样呈现。
- [ ] 重跑上述测试和 `cargo test --locked -p alephcore --lib gateway::i18n`，跨端测试验证旧文本、新消息、并发接收及机器字段稳定。按批核销基线。
- [ ] 提交 `git commit -m "feat(gateway): 统一系统消息和渠道回执"`。

### Task 9: 周期执行语言快照

**Files:** 修改 `src/tasks/cron/{executor,history}.rs`、`src/tasks/shared/{delivery,alert}.rs`、`src/gateway/delivery_queue.rs`。

**Interfaces:** 每次执行记录与投递负载携带兼容缺省的 `locale: Option<String>`，消费任务 8 的解析函数。任务定义不保存通知语言。

- [ ] 写 `i18n_cron_retry_restart`，执行 A 开始后切换设置、序列化并恢复重试，再执行 B，断言 `assert_eq!([first, retry, next], ["zh-Hans", "zh-Hans", "en"])`。旧记录无字段仍可读，旧已格式化内容不变。
- [ ] `cargo test --locked -p alephcore --lib i18n_cron` 确认快照缺失导致失败。
- [ ] 在每次执行开始时读取最新配置，入队前固定标签，恢复及重试透传。无快照的旧执行首次恢复时确定并保存。验证共享投递逻辑不改变其他任务的路由或授权。
- [ ] 重跑上述测试及 `cargo test --locked -p alephcore --lib tasks::cron` 通过。
- [ ] 提交 `git commit -m "feat(cron): 每次执行独立锁定通知语言"`。

### Task 10: 发布门禁与第三语言实验

**Files:** 修改 `.github/workflows/{aleph-core-ci,aleph-app-release}.yml`、`justfile`、`scripts/nsh_web_package.sh`、`tools/i18n/audit.mjs`，新建 `tools/i18n/expansion.test.mjs`、`locales/README.md`，移除临时基线。

**Interfaces:** `just i18n-check` 执行生成检查、审计、Node 契约测试。打包与发布在读取产物前运行只读检查。

- [ ] 写 `third_language_round_trip`，临时镜像仅加入 `fr` 清单和资源后生成，断言 `assert.equal(t("chat.send"), "Envoyer")`。切换、保存、重启及渠道回执均选 `fr`，TUI 仍为英语。未发布缺键回退英文，标记发布后缺键检查失败。验证源码差异仅含资源和生成物。
- [ ] `just i18n-check` 确认入口尚不存在。用过期生成物、孤立键、新英文硬编码和参数错误各验证一次失败。
- [ ] 接入 CI、打包和发布，审计动态引用映射及理由明确的例外。删除临时迁移清单，记录翻译工作流和回滚顺序。实验使用隔离临时目录并自动清理。
- [ ] 运行 `just i18n-check`、`node --test tools/i18n/expansion.test.mjs`、`just panel-tsx-test`、`just panel-tsx-web`、`just panel-tsx-bundle` 和任务 2、4、6、8、9 的 Rust 验证命令。确认各命令成功、迁移库存为零、无未解释冗余键。对比同环境包体和冷启动数据，附桌面/Web/TUI 验收记录与未验证项，确认无测试译本进入发布包。
- [ ] 提交 `git commit -m "ci(i18n): 校验资源同步与第三语言扩展"`。
