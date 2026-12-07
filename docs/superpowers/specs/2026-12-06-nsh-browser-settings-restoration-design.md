# NSH Browser settings restoration / NSH 浏览器设置恢复

## Goal / 目标

Restore **Settings → Browser** to the interaction baseline in Tauri Panel commit `4cc118298`. Keep the shared NSH Panel for the Web and desktop, and keep Browser Capability activation under Rust Core. This change covers the Browser settings route. It uses the existing Settings navigation and workbench layout.

以 Tauri Panel 提交 `4cc118298` 为交互基线，恢复「设置 → 浏览器」。Web 和桌面继续使用共享 NSH Panel。浏览器能力启停仍由 Rust Core 管理。本次改造覆盖浏览器设置路由，沿用现有设置导航与工作台布局。

## Gap analysis / 差距分析

| Area / 范围 | Evidence / 证据 | Decision / 选择 |
| --- | --- | --- |
| Page and input / 页面与输入 | Tauri rendered four cards and eight editable fields. NSH has those fields plus three credential protection switches. / Tauri 有四张卡片和八项可编辑设置，NSH 还提供三项凭据保护开关。 [Current page](../../../interfaces/panel/shell/GatewayBrowser.tsx) | Restore the four cards inside Settings with all eleven current fields. / 在设置内恢复四张卡片，保留当前十一项设置。 |
| Shared components / 共享控件 | noop groups settings rows into a card and uses a native radio group for exclusive choices. The NSH Gallery's form uses native input focus and submit events. / noop 用卡片组织设置行，用原生单选组表达互斥项。NSH Gallery 表单使用原生输入的焦点和提交事件。 [NSH Gallery](https://nsh.dev/gallery/) · [App Stories](https://nsh.dev/apps/) | Adopt the grouping and input behavior with Aleph's existing controls and theme tokens. / 用 Aleph 现有控件和主题变量实现分组与输入行为。 |
| Transport and ownership / 传输与状态归属 | ADR-001 assigns saved state to Core and drafts to views. The current Protocol v1 supports live events. / ADR-001 将持久状态交给 Core，将草稿交给视图。当前 Protocol v1 提供实时事件。 [ADR](../../research/NSH_ADR-001~009.md) · [Protocol](../../research/NSH_PROTOCOL_V1.md) · [Feasibility](../../research/2026-11-28-nsh-panel-wasm-replacement-feasibility.md) | Use the scoped Panel SDK. Read from Core on entry and after an uncertain write. / 使用有作用域的 Panel SDK，进入页面和写入结果不明时从 Core 读取。 |

The historical source is `interfaces/webchat/src/platform/wide/views/settings/browser.rs` and its `browser_runtime_banner.rs` sibling at `4cc118298`. Local reference checkouts are noop `74a2b35` (`app/ui/settings.tsx`, `app/ui/sidebar.tsx`) and NSH `575f6d804` (`examples/gallery/demos/Form.tsx`).

历史源码位于 `4cc118298` 的 `interfaces/webchat/src/platform/wide/views/settings/browser.rs` 和同目录的 `browser_runtime_banner.rs`。本地参考版本为 noop `74a2b35` 的 `app/ui/settings.tsx`、`app/ui/sidebar.tsx` 和 NSH `575f6d804` 的 `examples/gallery/demos/Form.tsx`。

## Approaches / 方案

| Approach / 方案 | Trade-off / 取舍 |
| --- | --- |
| Extend `browser_config.update` with field-level writes / 扩展 `browser_config.update`，支持按字段写入 | Proposed. Reuse the current read projection, profile mapping, authorization, and provider receipt. Existing full payloads still work. / 拟采用。复用读模型、profile 映射、授权和 Provider 回执，兼容现有完整载荷。 |
| Save the whole form per edit / 每次编辑保存整页 | The RPC can stay as-is. A stale form can overwrite unrelated edits from another window unless both sides adopt version checks and retries. / 沿用现有 RPC。另一个窗口的独立改动仍可能被旧表单覆盖，需要引入版本检查与重试。 |
| Use the generic `config.patch` route / 使用通用 `config.patch` | It already merges fields. The Panel would need to translate its choices into TOML profile keys and distinguish their creation rules. / 已支持字段合并。Panel 需要把选择翻译成 TOML profile 键并处理 profile 创建规则。 |

## Page behavior / 页面行为

```text
Settings navigation               Browser
                                  Runtime readiness and link to Runtimes
                                  Default browser mode: 3 radio choices
                                  Browser engine: headless and 2 timeouts
                                  DevTools: 2 profile radio choices
                                  Security: 4 switches and 2 multiline lists
                                  Browser Capability activation
```

The settings rail and compact back navigation come from the shared Settings shell. Show a single page heading. In both English and Chinese, show loading, a retryable read error, and runtime readiness for the configured driver. Open the existing Overview → Runtimes route when the operator follows the runtime link. The browser page describes headless profile overrides from Core.

设置侧栏和窄屏返回动作沿用共享 Settings 外壳。页面只显示一个主标题。中英文均提供加载状态、可重试的读取错误和当前 driver 的运行时就绪状态。「前往运行时」打开现有的「概览 → 运行时」页面。页面显示 Core 返回的无头模式 profile 覆盖信息。

Save a radio or switch change when selected. Save a timeout or domain list on field commit. The NSH input commits on blur, with Enter available for the timeout. Multiline inputs keep Enter for a new line and trim blank entries on commit. Keep numeric drafts during editing and validate positive whole seconds on commit. Runtime state and save status stay distinct. A failed save preserves its draft. The operator can retry a definite rejection after correcting the value. After a possible lost reply, the next action reads the current configuration before the operator can repeat the write.

单选和开关在选定时保存。超时值和域名列表在字段提交时保存。NSH 输入框失焦时提交，超时输入也能按 Enter 提交，多行输入的 Enter 保留换行功能。提交域名列表时去掉空行和行首尾空白。编辑期间保留数字草稿，提交时检查是否为正整数秒。分别展示运行时状态和保存状态。写入失败时保留草稿。明确拒绝后，操作员可修正并再试。若可能丢失写入回执，先回读当前配置，再允许操作员重复写入。

## Core contract / Core 契约

Keep `browser_config.get` and the existing update receipt. Update only fields supplied in the request. An empty domain list explicitly clears the list. A report-only field cannot change stored state. Reject requests with no writable fields and report invalid input before persistence. Keep authorization and idempotency at the existing Gateway boundary.

保留 `browser_config.get` 与现有写入回执。仅更新请求明确携带的字段。空域名列表表示明确清空。只读字段无法改变持久数据。拒绝没有可写字段的请求，并在持久化之前报告输入错误。授权与幂等校验继续由现有 Gateway 边界处理。

Apply each patch under the Core config write lock. Build and preflight a candidate before assigning it to shared state. On save failure, restore the previous value before releasing the lock. Submit the provider change only after persistence and report actual application separately. The Panel reads the reply for the submitted fields. A late result cannot discard another control's draft. The same field waits for its prior write to settle, and independent fields can submit without copying each other's values. Keep Capability activation beside the form with its existing scope and revision contract. [Browser handler](../../../src/gateway/handlers/browser_config.rs) · [Capability contract](../../reference/CAPABILITY_SETTINGS.md)

每次更新在 Core 配置写锁内合并。构造候选配置并完成预检后，再替换共享状态。保存失败时在释放锁前恢复旧值。持久化成功后提交 Provider 变更，单独报告实际应用结果。Panel 只用回执处理本次提交的字段，迟到的回复不能覆盖其他控件草稿。同一字段等待先前写入结算，独立字段提交时互不携带对方的值。能力启停继续放在同一页面，沿用现有作用域与修订号契约。 [浏览器设置处理器](../../../src/gateway/handlers/browser_config.rs) · [能力启停契约](../../reference/CAPABILITY_SETTINGS.md)

## Acceptance / 验收

1. Pin the current tests and the historical control inventory. Update the shared Panel behavior test and the browser settings replay in `qa/nsh_s2_shell/tls_query_handoff.cjs` after restoration.
2. Verify operator access, denied access, default and changed driver status, unknown readiness, timeout validation, cross-window field isolation, cleared lists, persisted readback, and Capability activation independence. Check that a preflight rejection preserves both memory and disk. Verify narrow and wide routes in the packaged Web Panel with an isolated Gateway. Run the desktop-target checks the local host supports.
3. Compare control and action counts and RPC behavior using the same scenarios. Report repeatable performance measurements and their scope when available. Update `FEATURE_LOCATOR.md`, `BROWSER_PROVIDER.md`, and the QA entry point with observed behavior.

1. 固定当前测试基线并盘点历史控件。恢复后更新共享 Panel 行为测试与 `qa/nsh_s2_shell/tls_query_handoff.cjs` 的浏览器设置回放。
2. 验证操作员访问和权限拒绝、默认与变更后 driver 的运行时状态、未知就绪状态、超时校验、跨窗口字段隔离、清空列表、持久化回读和能力启停独立性。核对预检拒绝后磁盘与内存均保留原值。用隔离 Gateway 验证打包 Web Panel 的宽窄路由，并运行本机支持的桌面验证。
3. 在同一场景下比较控件数量、操作次数与 RPC 行为。能重复测量时记录性能数据并说明测量范围。按实测结果更新 `FEATURE_LOCATOR.md`、`BROWSER_PROVIDER.md` 和 QA 入口。
