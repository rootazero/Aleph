# NSH Panel 执行、工作区与网络设置实施计划 / Execution, Workspace, and Network Settings Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking. Follow the operator's model tiers and delegate only independent work, specialized verification, or clean review.

**Goal:** 在共享 NSH Panel 恢复执行、工作区、网络与集群的设置体验。 / Restore execution, workspace, network, and cluster settings in the shared NSH Panel.

**Architecture:** 共享 `PanelChrome` 和 `SettingsControls` 承担外壳呈现，目标页通过 `PanelSdk` 使用现行 RPC 和实时事件。Rust Core 持有状态与授权，Desktop IPC 与 Web 宿主沿用现有契约。 / `PanelChrome` and `SettingsControls` own shared presentation. The pages use existing RPCs and events through `PanelSdk`. Rust Core owns state and authorization, with existing Desktop IPC and Web contracts.

**Tech Stack:** NSH TSX, native QuickJS, Rust Gateway and Desktop IPC, authenticated Web Panel, `nsh/test`, and S2 QA fixtures.

**Spec:** [已批准设计 / Approved design](../specs/2026-12-06-nsh-panel-execution-workspace-network-design.md) · `6ec2ac515`

## 全局约束 / Global constraints

- 工作树与分支为 `.worktrees/nsh-panel-execution-workspace-network` 和 `nsh-panel-execution-workspace-network`。历史基准 `4cc118298`，实施基准 `67030cb137`。 / Use the named isolated worktree and branch, historical reference `4cc118298`, and implementation baseline `67030cb137`.
- 保留三个既有路由和 11 个业务 RPC、Capability 启停、Core 授权、字段级更新和写入回读。使用现有紧凑断点和中英文切换。 / Preserve the three routes and 11 business RPCs, Capability activation, Core authorization, field-level updates, and readback. Use the existing compact breakpoint and language switch.
- 当前连接、筛选、选择和页面生命周期决定异步回包能否更新 UI。每个列表同时最多一个请求，期间的失效事件合并为一次后续读取。 / Connection, filter, selection, and page lifetime gate reply application. Keep one request in flight per list and coalesce invalidations into one follow-up.
- 超时为 60 至 604800 秒，迭代为 5 至 10000。节点接入支持 POSIX shell 和 PowerShell。以实测报告速度和代码量。 / Timeout is 60–604800 seconds and iterations are 5–10000. Node join commands support POSIX shell and PowerShell. Report measured performance and code size.

## 文件与职责 / File map

| 文件 / Files | 职责 / Responsibility |
|---|---|
| `interfaces/panel/shell/{Shell,Settings,SettingsSidebar,PanelChrome,SettingsControls}.tsx`, `settingsSections.ts` | 现有 Tab 外壳、共用控件和目标分组入口。保留独立业务内容。 / Existing tab shell, controls, and settings navigation. Domain content remains in its view. |
| `interfaces/panel/shell/{GatewayExecution,GatewayWorkspaces,GatewayNetwork}.tsx` | 三个目标页。处理草稿、作用域、事件失效与失败反馈。 / Three target pages, with drafts, scope, event invalidation, and failure feedback. |
| `interfaces/panel/shell/nodeJoinCommand.ts` | 解析已知直连端点或显式中心地址，并按选定 Shell 生成参数。仅在与网络页分离能减少页面职责时保留独立文件。 / Parse known direct endpoints or explicit center addresses and format arguments for the chosen shell. Keep a separate file when it separates command formatting from the view. |
| `interfaces/panel/App.test.tsx`, `interfaces/panel/shell/nodeJoinCommand.test.ts` | NSH 回归和命令参数边界。 / NSH regressions and command argument boundaries. |
| `qa/nsh_s2_shell/{run.py,web-panel.cjs,tls_query_handoff.cjs,README.md}` | 隔离原生和 TLS 夹具、前后对照数据。原生输入与窗口尺寸复用 `qa/nsh_s3_chat/native-view.swift` 和 `qa/nsh_s2_shell/session_restart_ax.swift` 的已有驱动。 / Isolated native and TLS fixtures and comparison evidence. Reuse the existing native input and window-sizing drivers. |
| `docs/reference/{FEATURE_LOCATOR,DESKTOP_SHELL,CLUSTER}.md` | 校对页面入口、实时与授权契约、验证和节点接入。 / Reconcile entries, live and authorization contracts, verification, and node join guidance. |

## 审查重点 / Review focus

- 地址前缀、IPv6、wss、引号和前导 `-` 必须保留 CLI 参数边界。Web `/v1/ws` 无法证明节点侧 `/ws` 可达。由任务 3 验证。 / Preserve argument boundaries for prefixes, IPv6, wss, quotes, and leading hyphens. Web `/v1/ws` does not establish node-side `/ws` reachability. Task 3 pins these cases.
- 上一次连接、筛选或列表选择的迟到响应不能覆盖最新数据。由任务 2、3 验证。 / Late replies from an older connection, filter, or selection must leave current data intact. Tasks 2 and 3.
- 工作区草稿、外部同字段更新和归档事件同时发生时，保留草稿并阻止未经确认的覆盖或归档后保存。由任务 2 验证。 / Keep drafts through same-field external edits and prevent unconfirmed overwrite or saves after an external archive. Task 2.
- 执行保存确认后若回读失败，显示待确认并保留重试路径。范围边界和零变化保存按 Core 契约处理。由任务 1 验证。 / Acknowledged execution writes with failed readback remain unconfirmed and retryable. Respect range edges and no-change saves. Task 1.
- 非管理员和更换连接后，节点列表及操作随服务端授权收回。突发事件期间，列表在请求结束后能追上最新状态。由任务 3、4 验证。 / Node data and controls follow server authorization after denial or reconnect. Event bursts still converge to current state. Tasks 3 and 4.

---

### 任务 0 — 锁定基线与比较夹具 / Task 0 — Pin the baseline and comparison fixtures

**Files / 文件:** `qa/nsh_s2_shell/{README.md,run.py,web-panel.cjs,tls_query_handoff.cjs}`. 只在现有收据缺少可比计时或请求计数时扩展证据字段。 / Extend evidence only where current receipts lack comparable timing or RPC counts.

**Interfaces / 接口:** `just panel-tsx-test`, `python3 qa/nsh_s2_shell/run.py --execution-settings`, `python3 qa/nsh_s2_shell/tls_query_handoff.py ... --workspace-settings|--network-settings`. `run.py --execution-settings` 现有设置动作发生在 Web 阶段，原生设置操作由任务 4 补齐。 / The existing execution-settings actions run in the Web phase. Task 4 adds native settings interaction.

- [ ] 验证待测源与 `67030cb137` 一致，保存测试版本、构建模式、测试机器、截图视口和夹具参数。基线已有 356 项 NSH 和 52 项 Web 宿主测试通过。 / Verify source parity with `67030cb137` and record revision, build mode, machine, viewport, and fixture parameters. Baseline already has 356 NSH and 52 Web host passes.
- [ ] 固定重叠动作和计时边界。以触发读取的动作到首份 Core 数据呈现为可比延迟，另记路由到数据与交互次数。记录 30 次预热后样本的中位数、p95、读写 RPC 次数和固定空闲窗口请求数。旧版缺失的紧凑集群与事件刷新单列功能证据。 / Pin overlapping actions and timing boundaries. Compare from the action that requests data to first Core-backed display. Record route-to-data and interaction counts separately. Collect 30 measured samples after warm-up, median, p95, RPC counts, and requests in a fixed idle window. Report newly available compact cluster and live refresh separately.
- [ ] 依据 [S2 Replay](../../../qa/nsh_s2_shell/README.md#replay--复跑-macos-arm64) 构建本地 Shell、Gateway 和 Web 资产。先保存基线收据与图像，再更改产品文件。 / Build local Shell, Gateway, and Web assets using S2 Replay. Capture baseline receipts and screenshots before product changes.

### 任务 1 — 共用设置外壳与执行 / Task 1 — Shared settings chrome and execution

**Files / 文件:** `interfaces/panel/shell/{Settings,SettingsSidebar,PanelChrome,SettingsControls,GatewayExecution}.tsx`, `interfaces/panel/shell/settingsSections.ts`, `interfaces/panel/App.test.tsx`, and `qa/nsh_s2_shell/web-panel.cjs`.

**Interfaces / 接口:** `GatewayExecution(props: { sdk: PanelSdk; chinese: () => boolean })`. `Settings` passes its existing `chinese` accessor. Keep `execution_config.get(null)` and the partial `execution_config.update` payload already in use. Shared `PaneFrame`, `NavigationRow`, `SettingsGroup`, `SettingsRow`, `SettingsInput`, and `SettingsButton` keep their existing call signatures where possible.

- [ ] 更新现有 `Settings sends only the changed execution limit and shows the Core restart verdict` 用例。点击 Execution 后直接等待字段，验证 `90` 秒有可读时长，更新只发送 `{ default_timeout_secs: 905 }`、总读两次、显示重启提示。新增单一边界用例验证 `59`、`604801`、`4`、`10001` 和非整数不向 Core 写，`60`、`604800`、`5`、`10000` 可保存，未变化不写，ACK 后回读失败不显示成功。 / Adapt the existing execution test and pin the exact calls, valid and invalid boundaries, no-op save, and failed readback.
- [ ] 运行 `nsh test interfaces/panel --filter 'execution'`，确认新增断言能复现现有手动加载和提示缺口。 / Run the focused test and observe the new automatic-read and feedback assertions fail on the baseline.
- [ ] 复用设置分组与输入组件，连接就绪且页面挂载时自动读一次，保存沿用现行 patch 和核实。删除 `Configure execution limits` 的中间展开状态，保留失败重试。恢复 `Services & Cluster`、`Network & Cluster` 的中英文标题与可访问名称，保持原设置路由。核对 Chat、任务、工具与设置的已有共享外壳入口和宽窄导航。 / Reuse shared controls and add one connected read on mount. Keep patch and confirmation behavior, remove the intermediate Configure state, restore localized network navigation, and audit shared shell entry points across the tabs.
- [ ] 更新 Web 执行夹具至直接等待表单。 / Update the Web case to wait directly for the form.
- [ ] 运行 `nsh test interfaces/panel --filter 'execution'` 和 `nsh check interfaces/panel`，验证已有 Capability 卡及直接访问路由。 / Pass the focused test and type check with the Capability card and direct route still present.
- [ ] 提交 `feat(panel): restore execution settings and shared settings navigation`。 / Commit the slice.

### 任务 2 — 工作区名录、详情与并发 / Task 2 — Workspace roster, detail, and concurrent edits

**Files / 文件:** `interfaces/panel/shell/{GatewayWorkspaces,Settings}.tsx`, `interfaces/panel/App.test.tsx`, and `qa/nsh_s2_shell/tls_query_handoff.cjs`.

**Interfaces / 接口:** `GatewayWorkspaces(props: { sdk: PanelSdk; chinese: () => boolean })`. Retain `workspace.list({ include_archived })`, `workspace.get({ id })`, `workspace.create`, `workspace.update`, `workspace.archive`, and `workspace.unarchive`. Use SDK `connectionScope()` and `on("workspace.changed", handler)` with the existing cleanup contract. Read `data.workspace_id` from the existing Core payload.

- [ ] 添加 `Workspace settings merges external edits and holds conflicts for confirmation` 与 `Workspace settings ignores stale reads and preserves selection in compact layout`。用 `app.host.send("aleph.event", ...)` 触发当前 Core 事件形状，断言不同字段同步、同字段明确处理后才保存、外部归档阻止写入，延迟旧筛选/旧选择回包不改变当前内容。跨宽窄窗口保留草稿，窄窗返回后能重新打开所选详情。 / Add the two focused tests using the existing host event shape. Assert disjoint merges, explicit same-field resolution, external archive handling, discarded stale reads, and retained selection and draft through compact navigation.
- [ ] 运行 `nsh test interfaces/panel --filter 'Workspace settings'` 并确认缺失行为被捕捉。 / Run and confirm the regression tests detect the missing behavior.
- [ ] 用选中 ID、上次 Core 详情和草稿管理详情。只在显式选中后请求详情，按连接与筛选确认名录回包。收到事件时重查相关详情，未修改字段采纳最新值，冲突的字段保持草稿直至明确选择。保留创建、清空可选字段、归档确认与恢复。应用 `PaneFrame` 和设置控件形成共用界面。 / Manage detail with selected ID, last Core detail, and draft. Fetch detail on explicit selection, gate roster replies by scope and filter, reconcile live detail against the draft, preserve mutations, and compose the view from shared chrome and controls.
- [ ] 扩展现有 TLS 夹具的第二客户端与归档断言。 / Extend the existing TLS scenario with second-client updates and archive assertions.
- [ ] 运行 `nsh test interfaces/panel --filter 'Workspace settings'` 与 `nsh check interfaces/panel`，两者均通过。 / Pass the focused tests and type check.
- [ ] 提交 `feat(panel): restore workspace roster and reconcile live edits`。 / Commit the workspace slice.

### 任务 3 — 服务连接、集群实时与接入 / Task 3 — Service connection, live cluster, and node join

**Files / 文件:** `interfaces/panel/shell/GatewayNetwork.tsx`, `interfaces/panel/shell/nodeJoinCommand{,.test}.ts`, `interfaces/panel/App.test.tsx`, `qa/nsh_s2_shell/tls_query_handoff.cjs`.

**Interfaces / 接口:** Preserve `GatewayNetwork(props: { sdk: PanelSdk; onReconnect: () => void; chinese: () => boolean })`, `environments.list(null)`, `cluster.enroll({ node_name, idempotency_key })`, `cluster.deregister({ node, idempotency_key })`, and SDK events `node.connected`, `node.disconnected`, and `connection.stale`. Command formatting accepts `nodeCenterBase(input: string) => string | null` and `nodeJoinCommand(center: string, name: string, shell: "posix" | "powershell") => string | null`. Keep endpoint suggestion local to the network view and separate from validated explicit input.

- [ ] 添加 `Network settings reads and refreshes cluster in compact layout` 与 `Network settings clears nodes and actions after denial or a new connection`。断言自动读、事件风暴下的单次补读、出页停止订阅、权限变化时旧数据消失、登记复用与注销确认。命令测试覆盖 `wss://[2001:db8::1]/fleet`、Web `/v1/ws`、loopback、带查询或认证信息的地址和包含前导 `-`、引号、空格、Unicode 的名称。对两种 Shell 核对实际 CLI 参数。 / Add focused NSH tests for loading, bursts, lifecycle, denial, reconnect, reuse, and confirmation. Verify center parsing, rejected or unsuggested endpoints, and exact CLI arguments for both shells.
- [ ] 运行 `nsh test interfaces/panel --filter 'Network settings'` 和 `nsh test interfaces/panel/shell/nodeJoinCommand.test.ts`，确认新用例先失败。 / Run and confirm the initial failures.
- [ ] 接通列表的连接和事件生命周期，恢复节点元数据、从未连接及相对时间。直接使用已有 Core 授权错误与重连，删除紧凑布局隐藏分支。沿用幂等和未知写入结果处理。登记成功按 ID 回读名称。仅从明确连接的 Desktop 远程 `/ws` 预填可编辑中心基址，其余要求输入工作节点可达的基址。按用户选定的 Shell 生成复制文本。 / Restore reads, events, metadata, relative time, compact access, authorization feedback, and existing write handling. Resolve enrolled names by ID and generate a command from a confirmed center and chosen shell.
- [ ] 更新真实 TLS 夹具的登记、标签、拒绝、注销和断线断言。 / Update the TLS scenario for enrollment, tags, denial, deregistration, and disconnection.
- [ ] 运行上述两组测试与 `nsh check interfaces/panel`，三者均通过。 / Pass both test groups and type checking.
- [ ] 提交 `feat(panel): restore live cluster settings and node join guidance`。 / Commit the cluster slice.

### 任务 4 — 真实宿主验收、度量与引用 / Task 4 — Real host verification, measurement, and references

**Files / 文件:** `qa/nsh_s2_shell/{run.py,README.md}`, `docs/reference/{FEATURE_LOCATOR,DESKTOP_SHELL,CLUSTER}.md`. Amend existing fixtures from tasks 0–3 when needed.

**Interfaces / 接口:** Reuse `Desktop.run(..., action=...)` and the current TLS scenarios. Proposed native QA flag `--native-gateway-settings` drives all three native settings routes. Keep `--execution-settings` exercising the existing Web patch and TOML persistence. Use independent fixture output directories.

- [ ] 在原生夹具加入这三个实际 UI 动作并记录断言。执行在 NSH Shell 经 Desktop IPC 修改一个字段，夹具直接读 Core 和 TOML。工作区从第二客户端产生更新与归档。集群用夹具节点真实上下线，在窄窗保留操作，并在当前授权下显示状态。复用现有 macOS 辅助功能、窗口大小和截图驱动。 / Add three native UI exercises. Change one execution field over Desktop IPC and inspect Core and TOML. Produce workspace updates and archives from another client, and actual test node connect/disconnect events. Exercise compact actions and verify authorization-dependent rendering with the existing macOS drivers.
- [ ] 运行 `just panel-tsx-test` 及 `cargo test -p aleph-nsh-shell --features tsx-panel`。以 `just panel-tsx-bundle panel-tsx-web`、`cargo build --locked --bin aleph-server`、`cargo build --locked -p aleph-nsh-shell --features tsx-panel` 重建验收资产。用 S2 Replay 命令加 `--execution-settings --native-gateway-settings`。 / Pass full Panel and host suites, rebuild the release-path assets, and run the native and execution S2 cases together.
- [ ] 按现有 TLS 夹具参数，在 1100 与 390 宽度分别运行 `tls_query_handoff.py ... native <width> --external-assets --network-settings` 和 `--workspace-settings`。检查成功报告、Core 回读、非管理员拒绝和同视口截图。 / Run both TLS cases at widths 1100 and 390. Verify success receipts, Core readback, non-admin denial, and matching-viewport screenshots.
- [ ] 按任务 0 的方法测量实施版本，记录请求数、可比延迟与空闲请求。按同一文件清单以 `wc -l` 核对三个页面 446 行基线，用 `git diff --numstat 67030cb137..HEAD -- interfaces/panel` 另列共享和净变化。不把缺少基线或环境阻塞的项目登记为通过。 / Repeat the baseline measurements and count code using the same file lists. Report shared and net changes, and identify unavailable baselines or environment blockers in the receipt.
- [ ] 核对并更新三个参考文档的相关段落，检查活动路径中的旧按钮、旧隐藏条件、重复控件和失效链接。 / Reconcile the three references and check active paths for obsolete UI and broken links.
- [ ] 提交 `test(panel): verify native and web gateway settings`，用 `git status --short` 和 `git diff --check 67030cb137..HEAD` 确认最终工作树和差异。 / Commit verification and docs, then check branch cleanliness and whitespace.
