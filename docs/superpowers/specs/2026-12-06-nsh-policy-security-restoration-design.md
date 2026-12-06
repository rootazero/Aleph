# NSH 策略与安全设置恢复设计 / NSH Policies and Security restoration design

日期 / Date: 2026-12-06\
基线 / Baseline: `4c86ef2a588ee0b7c5a13c1c84dce49a00d192b1`\
工作区 / Worktree: `.worktrees/panel-continuation`

## 1. 范围与既有决定 / Scope and existing decisions

以 `4cc118298a232ae0f442c85806f3aec70f9b0106` 的宽屏 Leptos 页面作历史产品对照，在现役共享 NSH Panel 中恢复「策略」和「安全」。不重写已合入的 RPC 连线，不恢复 Leptos/Tauri，不重复图谱刷新。上一轮已明确选择安全设置“一次提交”；本轮把这个交互决定落实到 Core 的单一锁、单次原子写替换。

Use the wide-screen Leptos pages at `4cc118298a232ae0f442c85806f3aec70f9b0106` as the historical product reference and restore Policies and Security in the active shared NSH Panel. Do not rewrite merged RPC wiring, resurrect Leptos/Tauri or repeat graph generation. The user already selected a single-commit Security save; this design carries that decision through to one Core lock and one atomic file replacement.

现役能力继续保留：撤销授权二次确认和读回核对、HOST_UNAVAILABLE 后刷新守卫、成员只读、批准电信前的过期核对，以及 Core 对 tier/mode 的校验。Rust Core 仍是业务状态、授权和持久化的唯一权威。

Preserve current grant-revocation confirmation and read-back, HOST_UNAVAILABLE refresh guards, read-only member presentation, telecom expiry checks and Core tier/mode validation. Rust Core remains the sole authority for business state, authorization and persistence.

## 2. 已证实的问题 / Confirmed defects

| 问题 / Defect | 证据 / Evidence | 后果 / Consequence |
| --- | --- | --- |
| 策略继承被显式覆盖 / Inheritance becomes pinned | `GatewayPolicies.tsx` 原样提交 overrides；历史保存过滤与 default 相同的值。 / The NSH page submits overrides verbatim; the historical save removed values equal to default. | 后续改变 default 时，旧工具不再继承。 / Later default changes no longer flow to those tools. |
| 组操作和草稿恢复缺失 / Missing group actions and draft recovery | 当前无组级 allow/deny、dirty 和 Reset。 / No group allow/deny, dirty tracking or Reset. | 历史逐动作路径中断。 / Historical action paths are incomplete. |
| 审批审计信息未接线 / Approval audit is not wired | Core 返回 `remaining_ms`、`agent_id`、`expires_at_ms`，并接受 `resolved_by`；Panel 未使用。 / Core supplies those fields but the Panel drops them. | 用户看不到剩余时间和归属，Core actor 退化为空。 / Users lose expiry/ownership context and Core loses the actor. |
| 安全更新可半保存 / Security can partially commit | `security_config.rs` 顺序调用六个独立 TOML writer。 / The handler calls six independent TOML writers. | 后续校验或 I/O 失败留下部分新配置。 / A later validation or I/O failure leaves a mixed configuration. |

## 3. 策略数据形状 / Policy data shape

`default` 是继承值；`overrides[name]` 只表示显式覆盖。工具有效权限始终是 `overrides[name] ?? default`。保存时删除所有 `value === default` 的覆盖，显式“继承”通过删除键表达，不能写入第三种权限值。未在静态 schema 中展示的既有 override 保留在同一 map 中，不因渲染列表而丢失。

`default` is the inherited value; `overrides[name]` represents only an explicit override. Effective permission is always `overrides[name] ?? default`. Saving removes entries whose value equals the default, and “inherit” deletes the key rather than introducing another permission value. Existing overrides absent from the static schema stay in the map and are not lost through rendering.

`originalDefault` 与 `originalOverrides` 只从 Core 回复或已成功保存的规范化快照更新。dirty 比较当前值与该基线；Reset 只恢复草稿，不发写 RPC。组开关沿用历史语义：组内全部有效权限为 allow 时切为 deny，否则全部切为 allow；单项仍可选 allow/ask/deny/inherit。

`originalDefault` and `originalOverrides` change only from a Core reply or a successfully saved canonical snapshot. Dirty state compares the draft with that baseline; Reset restores the draft without an RPC. The group switch preserves historical behavior: deny all when every effective permission is allow, otherwise allow all. Individual tools retain allow/ask/deny/inherit.

保存只 patch `default` 与 `overrides`，不夹带 tier/mode。每次逻辑写入创建 `idempotency_key`，同一失败载荷重试复用同一 key；Gateway 现有 lane 负责去重，不在 handler 另建注册表。

Saving patches only `default` and `overrides`, never tier/mode. Each logical write creates an `idempotency_key`, reused when retrying the same failed payload. The existing Gateway lane deduplicates it; no handler-local registry is added.

## 4. 安全的一次 Core 提交 / One Core commit for Security

保留客户端现有 `security_config.update` 方法和完整 `SecurityConfig` 载荷。Core 新写入入口接收 `ConfigPatcher` 与整份配置，并复用 `update_config_toml`：

1. 获取 `<config>.lock`，读取并解析当前 TOML。
2. 在锁内读取当前有效值，计算 `needs_restart` 和需要保留的非 Panel 管理字段。host、SSRF、shell、PII、secrets、sandbox 任一变化都需要重启，因为此 handler 不调用 `PiiEngine::reload`。
3. 在同一个可失败闭包中应用 host、SSRF、shell、PII、secrets 和 sandbox 的全部编辑；TOML 整数范围等校验也在此完成。
4. 任一编辑失败则闭包返回错误，不写文件；全部成功才序列化并 `write_atomic` 一次。
5. 写成功后才发送现有 Gateway 重载/热更新通知。写失败不发布新的配置状态。

Keep the existing `security_config.update` method and complete `SecurityConfig` payload. A new Core writer receives the `ConfigPatcher` and complete snapshot, then reuses `update_config_toml`:

1. Acquire `<config>.lock`, read and parse the current TOML.
2. Read current effective values under that lock to compute `needs_restart` and preserve fields not managed by the Panel. Host, SSRF, shell, PII, secrets and sandbox changes all require restart because this handler does not call `PiiEngine::reload`.
3. Apply host, SSRF, shell, PII, secrets and sandbox edits in the same fallible closure, including TOML integer-range validation.
4. Any error aborts without writing; complete success performs one serialization and one `write_atomic`.
5. Existing reload/hot-update notifications are sent only after success. A failed write publishes no new configuration state.

现有各 writer 的字段映射提取为纯 `apply_*_to_document` 辅助函数；独立落盘 writer 和旧的非锁定 host writer 删除，避免保留两条可能再次分叉的写路径。读写统一使用 `ConfigPatcher::config_path()`。

Extract existing field mappings into pure `apply_*_to_document` helpers. Remove independent persistence writers and the old unlocked host writer so two persistence paths cannot diverge again. Reads and writes both use `ConfigPatcher::config_path()`.

Panel 保留完整草稿和已确认快照，以结构化 dirty 比较启用 Save/Reset。Reset 恢复已确认草稿；保存复用同一 `idempotency_key` 重试。RPC 成功后必须读回 Core；读回失败沿用现有 HOST_UNAVAILABLE 和“已写入但需刷新”提示，不能把未确认草稿显示为已保存。

The Panel retains both the complete draft and confirmed snapshot, using structural dirty comparison for Save/Reset. Reset restores the confirmed draft; save retries reuse one idempotency key. A successful RPC is followed by a Core read-back. Read-back failure retains HOST_UNAVAILABLE and the existing “written but refresh required” feedback rather than presenting an unconfirmed draft as saved.

## 5. 审批契约 / Approval contract

`Approval` 显式声明 Core 已有的 `remaining_ms`、`agent_id`、`expires_at_ms`。倒计时优先使用绝对 `expires_at_ms`，缺失时以该次 pending 回复的接收时间和 `remaining_ms` 计算，避免 interval 漂移。到零后禁用决定按钮并显示过期状态；Core 仍对实际过期和授权作最终判断。

Declare Core's existing `remaining_ms`, `agent_id` and `expires_at_ms` in `Approval`. Prefer absolute `expires_at_ms` for the countdown; otherwise derive a deadline from the pending response receipt time and `remaining_ms`, avoiding interval drift. At zero, disable decision buttons and show expiry. Core remains the final authority on expiry and authorization.

列表显示 `agent_id`，只渲染 `allowed_decisions` 提供的动作。执行审批决定携带稳定重试 key，但不由 Panel 自报 `resolved_by`。Core 从 `current_caller_user()` 生成 `Panel ({user_id})` 审计 actor，忽略请求中可伪造的 `resolved_by`；保留该反序列化字段只为 wire 兼容。无 Gateway caller 的内部调用保持空 actor。

Render `agent_id` and only actions present in `allowed_decisions`. Execution decisions carry a stable retry key, but the Panel does not self-report `resolved_by`. Core derives the audit actor as `Panel ({user_id})` from `current_caller_user()` and ignores the forgeable request field; the field remains deserialized only for wire compatibility. Internal calls without a Gateway caller retain an empty actor.

## 6. 明确边界与非目标 / Explicit boundaries and non-goals

- 未知工具键：当前静态 `agents.tools_schema` 不是动态 Capability 工具注册表，不能用它把所有未知键一律判非法。本次保持 Core 对扩展/前向兼容工具 ID 的接受行为，并测试未知键不被 UI 删除；若未来引入权威动态注册表，再单独设计校验。
- Unknown tool keys: the static `agents.tools_schema` is not the dynamic Capability tool registry, so it cannot declare every unknown key invalid. This run preserves acceptance of extension/forward-compatible IDs and tests that the UI does not drop them. Validation can be designed separately if an authoritative dynamic registry becomes available.
- Voice 逐条消息朗读和实时逐段字幕需要各自已授权的会话消息合成与实时部分转写协议；不把 Voice 回合合成 RPC 错当成消息合成入口，也不由宿主伪造字幕。Canvas HTML 保存沿用既有浏览器/宿主席位，不在策略任务中新增原生协议。
- Per-message Voice playback and live partial captions require their respective authorized session-message synthesis and live partial-transcript protocols. Do not misuse turn-scoped synthesis as message synthesis or invent captions in a host. Canvas HTML saving retains its existing browser/host ownership; this Policies task adds no native protocol.
- 不以“100×”或“代码减半”为理由删除功能、校验或测试。性能只报告同条件实测，代码量同时报告生产、测试和文档。
- Do not remove behavior, validation or tests to claim 100× or a 50% code reduction. Report measured performance and separate production, test and documentation line counts.

## 7. 验证单元 / Verification units

1. **策略 NSH 行为 / Policy NSH behavior**：继承值不提交；改变 default 后继承工具跟随；显式覆盖保留；未知 override 保留；组 allow/deny；dirty/Reset；无变更不发 RPC；成功反馈和失败重试 key。
   **Policy NSH behavior:** inherited values are omitted, default changes flow through, explicit and unknown overrides survive, group actions and Reset work, clean drafts do not write, and save feedback/retry keys are correct.
2. **安全 Core 原子性 / Security Core atomicity**：以 host 改动加 `u64::MAX` sandbox window 触发后期失败，断言原 TOML 字节完全不变；覆盖全字段一次提交、 unmanaged 字段保留、canonical lock、自定义 patcher 路径、原子替换和权限。
   **Security Core atomicity:** combine a host change with a `u64::MAX` sandbox window to force a late failure and assert byte-identical TOML; cover all fields, unmanaged fields, canonical locking, custom patcher paths, atomic replacement and permissions.
3. **安全 NSH 行为 / Security NSH behavior**：整份草稿只发一次 update；dirty/Reset；非法 JSON 不发写；正则交由 Core 校验，拒绝时整份快照不写；保存成功读回；失败保留草稿；HOST_UNAVAILABLE 要求刷新。不能用 JavaScript RegExp 复制 Rust 正则语义。
   **Security NSH behavior:** one update for the full draft, dirty/Reset and invalid-JSON suppression. Core validates regexes and rejects the entire snapshot without writing; JavaScript RegExp must not duplicate Rust regex semantics. Verify read-back after save, draft retention on failure and HOST_UNAVAILABLE refresh guards.
4. **审批 NSH 行为 / Approval NSH behavior**：显示剩余时间与 agent；倒计时到零禁用；allowed_decisions 限制动作；resolve 带 session actor 和幂等 key；无 session 不伪造 actor。
   **Approval NSH behavior:** countdown and agent display, disabled expiry, offered decisions, stable idempotency and Core-derived actors that ignore a spoofed `resolved_by`.
5. **回归与真实产品 / Regression and running product**：`just panel-tsx-test`、`nsh check interfaces/panel`、Web host tests、目标 Rust tests；再经共享 NSH Web/桌面入口逐项执行策略保存/重置、组操作、安全成功/失败和审批决定，记录实际错误与证据。
   **Regression and running product:** Panel tests/typecheck, Web host tests and targeted Rust tests, followed by action-level policy save/reset/group, security success/failure and approval decisions through shared NSH Web/desktop entry points, recording actual errors and evidence.
6. **性能与代码量 / Performance and size**：同一临时配置、同一进程环境交替运行旧六写路径和新高阶整快照路径至少 5 次，报告中位数、范围、样本数和错误率。代码行数按 touched production/tests/docs 分开，不把冷编译时间当产品性能。
   **Performance and size:** alternate old six-write and new one-snapshot paths against the same temporary configuration and process environment for at least five samples, reporting median, range, sample count and error rate. Count touched production/test/documentation lines separately; cold compilation is not product performance.
