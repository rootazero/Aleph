# NSH Panel Skills 设置恢复实施计划 / NSH Panel Skills Settings Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 恢复原生 NSH Skills 设置的浏览、状态、配置和管理体验。/ Restore browse, readiness, configuration, and management in native NSH Skills settings.

**Architecture:** 共享设置外壳提供导航和偏好。Skills 模型组织 Core 的目录与变更回执，启停复用 Capability 修订写入。/ The shared settings shell supplies navigation and preferences. A Skills model coordinates Core catalog reads and receipts, with activation using revisioned Capability writes.

**Tech Stack:** NSH 0.8 TSX/QuickJS, Aleph Gateway JSON-RPC over Desktop IPC, Python and Playwright QA.

**Spec:** [2026-12-05-nsh-skills-settings-design.md](../specs/2026-12-05-nsh-skills-settings-design.md), `310cf080b`.

## Global Constraints / 全局约束

- 在 `nsh/restore-panel-skills` 的 `.worktrees/nsh-restore-panel-skills` 工作。对照 `4cc118298` 的交互与 UI、`f9e798497` 的当前实现与性能。/ Work in `.worktrees/nsh-restore-panel-skills` on `nsh/restore-panel-skills`. Use `4cc118298` for the UI baseline and `f9e798497` for prior behavior and performance.
- 读写使用现有 Core 契约。`skills.status` 被动，`skills.refresh` 显式，现代启停通过 `capabilities.settings.set`，仅方法不支持时使用 `skills.update` 做旧版启停。/ Use existing Core contracts. Read passively with `skills.status`, refresh explicitly with `skills.refresh`, and use `capabilities.settings.set` for current activation, falling back to `skills.update` only on method unsupported.
- 跟随共享系统、浅色、深色、玻璃主题、字体比例及中英文。保留原生 Desktop IPC 和 Web 书签。代码注释用英文，文档双语。/ Follow shared system, light, dark, and glass themes, font scaling, and English and Chinese. Preserve native Desktop IPC and Web bookmarks. Use English code comments and bilingual docs.
- 独立工作仅在有单独交付物、专家或独立审阅视角时分派。产品代码、QA 脚本、文档各自确保单一写入者，主会话亲自联调和验收。/ Delegate independent deliverables, specialist work, and fresh reviews. Keep one writer per checkout and have the parent integrate and verify results.

## Review Focus / 审阅重点

1. 提供者 dormant，打开页面或收到配置事件时仍保持被动。/ A dormant provider stays passive on open and on a config event. Task 1, `Skills opens passively before loading Capability settings`.
2. 同一技能在请求期间被外部修改或替换，旧回执和不同连接的响应无法覆盖当前目录。/ External edit or source replacement outlives an older receipt or connection. Task 1, `Skills reconciles changes on the current connection`.
3. Capability 方法存在但缺少对应条目，错误和并发冲突不会降级成非修订写入。/ An absent row or conflict on a modern Gateway cannot cause an unrevisioned write. Task 1, `Skills activates with the observed Capability revision`.
4. 依赖返回成功的 RPC 帧但 `result.success` 为 false，页面保留最后确认值并显示失败。/ RPC transport success with `result.success: false` retains confirmed state and shows failure. Task 2, `Skills manages requirements and credentials using Core receipts`.
5. 关闭详情、切换技能或语言时，旧凭据草稿、错误或确认无法跨技能遗留。/ Closing details, switching rows, or changing locale keeps drafts and feedback scoped to their original skill. Task 2, `Skills manages requirements and credentials using Core receipts` and `Skills renders catalog, readiness, and sources in English and Chinese`.

---

### Task 1 · 目录与修订写入 / Catalog and revisioned activation

**Files:** Create `interfaces/panel/shell/skillSettings.ts`. Modify `interfaces/panel/shell/GatewaySkills.tsx`, `interfaces/panel/shell/CapabilityActivation.tsx`, and `interfaces/panel/shell/Settings.tsx`. Test `interfaces/panel/App.test.tsx`.

**Interfaces:** Consumes `PanelSdk.active`, `invoke`, `invokeOnConnection`, `on`, and `createCapabilitySettings`. Produces `type SkillStatus`, `type SkillScope = "system" | "tool" | "standalone" | "disabled"`, `createSkillSettings(sdk: PanelSdk)`, and `GatewaySkills(props: { sdk: PanelSdk; chinese: () => boolean })`. The model exposes `catalog()`, `skills()`, `busy()`, `issue()`, `refresh()`, `activation`, `setEnabled(skill: SkillStatus, enabled: boolean)`, `setScope(skillId: string, scope: SkillScope)`, `saveApiKey(skillId: string, apiKey: string)`, `install(source: string)`, `installDependency(skillId: string, specId: string)`, and `remove(skillId: string)`. Mutations complete asynchronously; views render confirmed state from model accessors.

- [ ] 写被动打开测试 `Skills opens passively before loading Capability settings`。夹具先返回 `catalog: "dormant"`，断言当前连接只有一次 `skills.status`，`config.changed` 后仍无 `skills.refresh` 或 `capabilities.settings.list`；点击刷新、Core 返回 `ready` 非空后才读取 Capability。/ Write the passive-entry test with the named fixture and exact request assertions.
- [ ] 写 `Skills activates with the observed Capability revision`。断言写入收到 `{ id: "skill:fixture-skill", enabled: false, revision: "fixture-revision" }`；读回冲突时看到 Core 当前值；缺行和失败均无 legacy 写入，只有 `-32601` 触发旧启停。/ Write the revision test with the observed ID and revision, conflict readback, and fallback restricted to `-32601`.
- [ ] 写 `Skills reconciles changes on the current connection`。通过已挂起的读写夹具断言单条合法回执即时生效，外部 `tools.changed` 在待处理时合并后读回，过期响应从未覆盖当前行。零事件时单条写入无额外目录读取。/ Use controlled promises to check receipt projection, coalesced external-event readback, stale-response rejection, and no extra catalog fetch for a complete row receipt without a concurrent event.
- [ ] 运行 `nsh test interfaces/panel/App.test.tsx --filter 'Skills opens passively'`，确认旧代码在被动打开或请求次数断言失败。/ Confirm a baseline failure at passive open or request count.
- [ ] 实现 `createSkillSettings`。启动时读 `skills.status`；解析 `{ skills, catalog? }`，旧响应视作已加载目录并提供显式刷新；已加载空目录与 `dormant`、`disabled`、`unavailable` 分开呈现。失败保留已确认目录。Skill 写入沿用 `newIdempotencyKey()` 与连接绑定；目标回执字段不足才读取一次目录，安装和删除读回目录，依赖按 `result.success` 判定。用一个读取／写入协调流程处理刷新、外来变更及 SDK 失效，用请求时的连接和版本检查延迟响应。/ Implement the model using existing methods, preserving confirmed data, checking receipts, and coordinating reads, writes, scoped events, and connection invalidation.
- [ ] 把 Skills 传入 `props.chinese` 并在 Skills 专属生命周期启动共享激活模型。检查 `createCapabilitySettings` 的公开入口，若使用 `canLoad` 条件，须同时覆盖初始、事件重载和失效。只有可管理的非空目录读取 Capability，现代开关匹配 `skill:<id>` 并检查可编辑状态。/ Pass the locale and defer shared activation loading through the Skills lifecycle. Cover initial, event-triggered, and stale reads with the same readiness gate.
- [ ] 更新既有 `Gateway skills confirm each administrator change from the current status` 场景以使用被动打开和明确刷新，并运行 `nsh check interfaces/panel`、`nsh test interfaces/panel/App.test.tsx --filter 'Skills'` 与 `nsh test interfaces/panel/App.test.tsx --filter 'Gateway skills confirm each administrator change'`。三项回归和既有管理操作均通过。/ Adapt the existing administration fixture to passive entry and explicit refresh. Run the type check, the three regressions, and the existing test.
- [ ] 提交目录与 Capability 连线。/ Commit catalog and revision wiring.

### Task 2 · 共享设置体验 / Shared settings experience

**Files:** Modify `interfaces/panel/shell/GatewaySkills.tsx`, `interfaces/panel/shell/skillSettings.ts`, and `interfaces/panel/shell/panelLook.tsx` only if a missing shared primitive is reusable. Test `interfaces/panel/App.test.tsx`. Use existing `Settings` and `SettingsSidebar` primitives for page layout.

**Interfaces:** Consumes `GatewaySkills` and the model from Task 1. Produces `projectSkills(skills: readonly SkillStatus[])` in `skillSettings.ts`, returning counts and ordered source groups for All, Ready, Needs Setup, and Disabled. Keep translation keys and user-facing copy local to the page unless an existing shared component supplies them.

- [ ] 写 `Skills renders catalog, readiness, and sources in English and Chinese`。使用一个已禁用但同时缺 env 的技能、一个待配置和一个就绪，断言计数为 3/1/1/1；就绪筛选只显示就绪技能，来源分组遵循历史顺序，切换语言后筛选、控件和空态使用中文。/ Add the 3/1/1/1 status, filter, source order, and locale regression.
- [ ] 写 `Skills manages requirements and credentials using Core receipts`。验证 `skills.update` 作用域与凭据写入、`skills.install` 的 `url` 参数、依赖 `skills.install_dep` 的不成功结果、受保护来源、移除确认及取消。用合成凭据检查关闭详情后草稿清除，确认界面面向用户的状态只有 `api_key_set`。/ Test scope and key writes, the `url` parameter for source installation, unsuccessful dependency results, deletion guards and confirmation, and clearing the synthetic credential on detail close.
- [ ] 运行 `nsh test interfaces/panel/App.test.tsx --filter 'Skills renders catalog'`，确认历史缺口表现为计数页签或分组断言失败。/ Confirm the test fails on missing counted tabs or groups.
- [ ] 实现 `projectSkills`。按一份快照计算分类、四类计数与来源分组。禁用优先，缺失 bins/env/config/os 或 Core 不符合条件即待配置；分组按 Official、Aleph、Agents、Claude、Workspace、其余来源稳定排列。/ Derive states, counts, and stable source order from one catalog snapshot.
- [ ] 实现 `GatewaySkills` 页头、计数页签、列表、详情和添加流程。复用 `PANEL_HEADING`、`PANEL_FIELD`、`PANEL_CONTROL` 和语义主题值。显示调用提示、适用依赖、缺失项、作用域及安全主页链接。凭据使用 `nsh/base` 的 `Input` 遮蔽能力；按历史交互提供清楚的提交、取消和验证失败反馈，从 `global` 或 `workspace` 才能发起移除。用本地化的控件文本和可访问性标签反映同一个状态，清理已替代流程。/ Build the shared-style page and details, localize both labels and actions, and use a masked input and HTTP(S) link validation.
- [ ] 运行 `nsh check interfaces/panel` 及 `nsh test interfaces/panel`，确认通过；对新增回归检查错误失败在状态或 RPC 断言上。/ Pass the full NSH suite and inspect regressions for meaningful state and request assertions.
- [ ] 提交界面恢复。/ Commit the restored UI.

### Task 3 · 真实链路与基准 / Real transports and benchmark

**Files:** Create `qa/nsh_prefs/skill_settings.py` for the focused native Desktop IPC journey if the existing harness needs a new entry point. Modify `qa/nsh_s2_shell/web-panel.cjs` and `qa/nsh_s2_shell/run.py` only where the restored flow changes assertions. Evidence goes in `docs/superpowers/runs/2026-12-05-nsh-skills-settings-verification.md`.

**Interfaces:** Reuse `qa/nsh_s2_shell/run.py` `Gateway` and `Desktop`, `qa/nsh_s2_shell/session_restart.py` `desktop_rpc(endpoint)`, `session_restart_ax.swift`, and the `--skill-settings` Web fixture. If a driver is necessary, use `--server`, `--shell`, `--winlist`, `--ax`, `--samples` and `--baseline`; accept the same catalog fixture and machine across runs. Subagent QA preparation can run read-only or in its own checkout while product code is implemented.

- [ ] 用真实 manifest 夹具打开 Skills。记录 dormant 与显式刷新，原生窗口操作启停和作用域，Desktop IPC 读回 Capability 与 Skills，重新打开或重启后读回 TOML 持久值。按系统、浅色、深色、玻璃和中英文检查宽窄布局、左栏、右栏和字体比例。/ Drive the native window and verify real IPC plus persisted configuration for the same flows. Capture navigation and theme evidence.
- [ ] 使用 `just panel-tsx-bundle panel-tsx-web` 生成可验证产物。按 [原生 QA 构建入口 / native QA build entry](../../../qa/nsh_prefs/README.md) 构建 Core、`aleph-nsh-shell` 与辅助程序；执行原生验收脚本，输出带源码 SHA 的证据。/ Build the checkout and run native acceptance with source SHA in the evidence.
- [ ] 运行 `python3 qa/nsh_s2_shell/run.py --server "$SKILLS_QA_SERVER" --web "$SKILLS_QA_WEB" --node-modules "$SKILLS_QA_NODE_MODULES" --web-only --skill-settings`。确认旧路由、窄栏、`capabilities.settings.set` 修订参数和 Core 持久化。/ Run Web compatibility against the actual Gateway and confirm routes, revisioned activation, and persistence.
- [ ] 同机、同目录规模、同 Core 启动条件交替运行基线/新版本，记录预热、样本数、中位数及高分位、往返次数、执行各项的实际命令，按相同生产路径统计源码行数。两版可比操作使用同一界面完成条件。新增功能单列。/ Alternate matched baseline and candidate runs. Use the same visible completion criterion for common actions, separate newly available actions, and report measurements for time, requests, and code size.
- [ ] 写验收表，列明各项是否达到 100 倍加速和代码减半的愿景、覆盖到的系统以及实际局限。加入真实 Gateway 输出／截图证据的可复核位置。/ Write the receipt with results, comparisons, coverage, and reproduction evidence.
- [ ] 提交 QA 与验收记录。/ Commit QA and evidence.

### Task 4 · 参考文档与独立审阅 / References and independent review

**Files:** Modify `docs/reference/FEATURE_LOCATOR.md` §3.11, `docs/reference/DESKTOP_SHELL.md`, and `docs/reference/SKILLS_CAPABILITY.md`.

**Interfaces:** Reference actual owner paths from Tasks 1–2 and verification commands from Task 3.

- [ ] 校对中英文入口、Skills 状态与 Capability 启停职责、凭据和来源规则、原生与 Web 兼容路径，并验证相对链接。/ Update and verify bilingual entry points, ownership, source and credential rules, and verification links.
- [ ] 让 GPT Sol 或 Kimi 3.1 Pro 独立审阅分支差异，重点查过期回复、修订绕过、兼容响应、凭据保留和测量可比性。主会话复现并处理发现，优先在结构、类型或测试中阻止复发。/ Request independent final review and have the parent reproduce and fix material findings.
- [ ] 提交文档修订。/ Commit reference updates.
- [ ] 运行 `git diff --check f9e798497...HEAD` 和最终受影响验证，确认工作树干净且提交位于隔离分支。/ Run final checks and confirm the isolated branch is clean.
- [ ] 交付分支、提交、验收记录及未验证范围。/ Report the branch, commits, evidence, and any verification limits.
