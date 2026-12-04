# Aleph 原生浏览工作区与逐标签页内核回退 / Native browser workspace and per-tab engine fallback

## 目标 / Intent

让用户在 NSH Panel 的聊天工作区内直接打开和操作网页。Obscura 是默认内核，遇到已确认的渲染故障时，Chromium 只接手故障标签页。用户继续使用同一标签页，其他标签页保留各自的页面及内核。Agent 的 `browser-use` 继续执行其现有操作与审批契约，可通过既有资源机制呈现已授权的页面。

Users open and interact with pages in the NSH Chat workspace. Obscura is the default engine. On a confirmed rendering failure, Chromium takes over the affected tab while other tabs retain their pages and engines. Agent `browser-use` retains its existing execution and approval contract and can present authorized pages through the existing resource mechanism.

## 现状与参考 / Current implementation and references

| 项目 / Project | 核查要点与 Aleph 的取舍 / Finding and implications for Aleph |
| --- | --- |
| Aleph `1645f729b` | 默认 `Engine::Obscura`，Provider 内已有通用 CDP、逐页 identifier、按 profile 的切换与撤销。NSH 有 grant 驱动的 `BrowserViewer` 画面组件，但它与桌面拥有的浏览标签页是不同的入口。 / Obscura is the default. The Provider has shared CDP, page identifiers and profile-level switching. NSH has a grant-driven viewer whose entry point differs from a desktop-owned tab. |
| ego-lite `56589ea` | `package/ego-browser/src/browser-runtime.ts:441` 将 CDP 回调绑定到运行时并按所有权释放。沿用 Provider 对连接和回调的所有权。 / Release callbacks with the runtime that owns them. |
| cef-rs `3210792` | `cef/src/osr_texture_import/mod.rs:96` 显式界定离屏纹理交接。以此检查帧发布与释放边界，沿用 NSH 图像呈现。 / Make frame ownership explicit and retain NSH image presentation. |
| BrowserOS `dec4b41cef` | `packages/browseros-agent/crates/browseros-core/src/session.rs:48` 独立管理页、帧、信号；`viewport/change.rs:12` 在执行前保留旧状态。复用边界思想，按需观察并测量成本。 / Model page ownership and commit after successful preparation. |
| browser-use/desktop | 当前挂载缺少检出。历史调查记录了将同一活页面交给用户与 Agent 的路径。 / Archived source survey records human and agent access to one live page. [Survey](2026-09-06-browser-dual-engine-evidence/refs-browser-use-desktop.md) |
| wove `8a3ba437` | `emain/emain-tabview.ts:118` 有单页就绪和销毁状态；`emain/emain-wsh.ts:344` 将 CDP 绑定当前页。映射到 Provider-owned target 与 NSH 帧。 / Bind page observation to the target being displayed and dispose with the tab. |
| claude-quickstarts `4a4224b` | `browser-toolset/typescript/cdp-browser.ts:87` 提供可独立验证的单页 CDP 驱动。以同一本地页面和断言测两个真内核。 / Use a shared local fixture and identical assertions for both real engines. |

共享对话目前返回 HTTP 404。以本次明确的 Obscura 默认、CDP、Chromium 回退约定为依据。 / The shared conversation returned HTTP 404. This design follows the explicit engine and CDP decisions in the current request.

## 方案与取舍 / Approaches and trade-offs

| 方案 / Approach | 取舍 / Trade-off |
| --- | --- |
| **逐标签页交接，已选 / Per-tab takeover, selected** | 限定故障范围并保持其他页面的登录、滚动和表单运行状态。需要页面绑定代际、第二引擎按需生命周期和认领交接时的并发约束。 / Isolates the failure and preserves other tabs' live state. Requires generation-bound tab ownership, lazy secondary lifecycle and concurrency control at handoff. |
| 整个工作区迁移 / Workspace-wide switch | 可直接复用现有 `BrowserManager::switch_engine` 迁移事务，切换会重建同工作区其他页面。 / Reuses the existing switch transaction and would recreate the workspace's other pages. |
| 两内核提前打开每个页面 / Mirror every page | 接手时目标可能已就绪，平时多耗进程与内存，且可能向站点发送两份请求或触发两份效果。 / May reduce handoff delay at the cost of resident processes, memory and potentially duplicate site effects. |

## 产品入口与所有权 / Product entry points and ownership

1. 先连线现有模块。NSH Chat 的浏览入口显示标签页、地址、页面帧与加载或故障状态。用户提交地址、切换、刷新、关闭和交互都经既有 Desktop IPC 身份进入 Gateway。复用 NSH 组件、连接和帧呈现，按需扩展原生运输适配。首个端到端门槛使用 macOS 的真实 NSH Shell 与 Gateway Desktop IPC，随后沿同一原生路径验证 Linux。Windows Local 的现有宿主路径依赖 WebView2，原生 Windows 验收需具备独立可用的 Native Local 连接。浏览器内核以 Provider 管理的子进程运行。 / Wire existing modules first. The NSH Chat entry displays tabs, address, frame and loading or failure state. Navigation and input reach Gateway through the authenticated Desktop IPC path. Reuse the NSH components and transport, extending the native adapter where necessary. Verify the production path with the real NSH Shell and Gateway Desktop IPC on macOS first, then Linux. Native Windows acceptance depends on a working Native Local connection, since the current Windows Local shell uses WebView2. The engine renders in a Provider-owned subprocess.
2. Gateway 是权限与工作区所有权的权威。桌面入口基于当前经过验证的用户与工作区解析页；Provider 持有引擎、CDP 目标与所属代的资源。复用 Browser Provider Capability、现有 Viewer 的资源与生命周期能力以及现有输入词汇；只为缺失的所有者操作扩展类型化契约。Viewer grant 的 scope、确认与撤销保持现有规定；桌面拥有页的输入权从桌面身份、页所有权和当前绑定派生。 / Gateway authorizes workspace operations. Provider owns engines, CDP targets and generation resources. Extend the existing Browser Provider Capability and reuse viewer lifecycle and existing input vocabulary. Viewer grants keep their scope, confirmation and revocation rules. Desktop input requires a verified principal, tab ownership and its current binding.
3. 浏览器网络、重定向、文件与产物仍走已有 Provider 策略。工作区首轮接通常规 HTTP(S) 页，开发预览沿用已有任务级授权入口。产品入口不能通过工作区路径扩大 Agent 工具授权，也不能把裸 CDP 地址交给 UI。 / Network, redirect, file and artifact behavior use existing Provider policy. Ordinary HTTP(S) pages form the first workspace slice. Development preview continues through its existing task-bound authorization. The workspace does not grant new agent tool permissions or expose raw CDP endpoints.

## 逐页交接 / Per-tab takeover

- **身份和状态**。Gateway 和 Panel 使用稳定的逻辑标签页 ID。Provider 在一个权威记录里持有当前引擎、目标和绑定代。跨内核准备期间，各页面原有绑定仍为权威。目标准备好并取得当前页的首个有效画面后，按旧绑定代做一次提交，后到帧与输入按代拒绝。原页只在提交成功后回收；准备失败则清理目标、保留原页并展示真实原因。关闭与 Provider 停用均使未提交的交接过期，回收其临时目标。 / Use a stable logical tab ID and one authoritative, generation-bound target. Prepare the new page through its first valid frame, commit against the previous binding, reject late frames and input, then retire the old page. Preparation failure disposes the tentative target. Tab closure or Provider disable invalidates an outstanding takeover.
- **触发与结果**。Provider 在 CDP→IPC 边界保留类型化结果证据。首轮自动触发只接受当前 Obscura 目标对必需渲染操作的明确不支持或确定失败，并限于用户提交的顶层 HTTP(S) 地址这一可重新打开的入口。失败后的再次打开仍走相同导航与重定向政策。页面已经发生交互、进入重定向链后的最终地址缺乏重建依据、页面显示空白或失败原因属于断连、超时、解码或授权拒绝时，保留最后可信状态，由用户明确发起 Chromium 恢复。每个绑定代最多自动尝试一次。交接不会重放点击、键入、提交、下载或脚本。 / Preserve typed result evidence at the CDP-to-IPC boundary. The initial automatic trigger requires an explicit unsupported or failed outcome for a required rendering operation on the current Obscura target and a user-submitted top-level HTTP(S) entry URL that can be reopened. Reopening follows the same navigation and redirect policy. An interacted-with page, an unproven redirect destination, blank output, connection loss, timeout, decode failure or policy refusal preserves the last trustworthy state and requires an explicit Chromium recovery action. Allow one automatic attempt per binding generation. Never replay click, input, submission, download or script during takeover.
- **状态恢复**。尝试恢复获准重建的 URL 与 viewport，页面画面就绪后才报告交接成功。Obscura 与 Chromium 的工作区存储隔离。初版采用独立 Chromium 状态，必要时提示用户重新登录。Cookie、表单、页面存储、浏览器账户状态和后退历史留在各自的原生上下文，用户仍可从同一逻辑标签页发起恢复。旧页面的 DOM 引用和排队输入随绑定代失效。 / Restore a permitted URL and viewport, then report success only after a valid frame. The first version uses separate engine storage and may require signing in again. Cookies, form contents, page storage, browser account state and back history stay in their native contexts. Stale DOM references and queued input expire with the binding.
- **引擎生命周期**。按工作区懒启动、复用 Chromium 进程，在其内管理独立目标。只关闭发生交接的 Obscura target，最后一个使用者离开后沿用现有空闲回收。该设计同时复用现有 profile 切换的准备、验证与提交原语，逐页绑定与 profile 批量切换保持各自的调用语义。 / Start Chromium lazily per workspace and reuse it across takeover targets. Close only the replaced Obscura target and use existing idle retention after the last user. Share preparation and commit primitives with profile switching where the ownership model permits.

## 实施顺序、清理和验收 / Sequence, cleanup and verification

| 阶段 / Stage | 交付与验收 / Delivery and acceptance |
| --- | --- |
| 1. 确立基线 / Baseline | 用固定 commit、内核版本、fixture、窗口大小、采样轮数和硬件记录双内核真实数据。Provider 测试基线为 949 通过、7 失败、4 忽略。先追踪现有 Chromium argv 断言和六个 macOS Playwright 测试失败的根因。 / Record real engine versions and matched runs. Trace the seven existing Provider failures. |
| 2. 连通桌面 / Desktop wiring | 从 NSH 桌面打开本地无害 fixture，通过真实 Desktop IPC 到 Gateway 和 Provider，看到 Obscura 具体画面、完成输入后的可观察变化，验证切页、关闭和释放。复用与迁移生产调用方后清理已被替代的重复入口；用调用点与测试证明保留的 viewer 消费方。 / Verify displayed Obscura frames, input effects, tab selection, closure and release through the production desktop path. Migrate callers before removing superseded entry points. |
| 3. 逐页回退 / Per-tab fallback | 用两个 Obscura 标签页，激发一个确定的渲染失败，验证同一个逻辑 ID 出现 Chromium 的有效画面、另一个标签页持续响应且绑定不变。另验 Chromium 不可用、目标首帧失败、旧帧/输入、并发关闭、策略拒绝、结果未知后无重放。对可自动捕捉的形状优先使用类型与行为回归。 / Observe a Chromium frame on the same ID after one tab fails, while the other Obscura tab remains live. Exercise missing engines, failed preparation, stale generations, close races, policy denial and no replay after unknown outcomes. Prefer typed and behavioral regression guards. |
| 4. 实测与文档 / Measurement and docs | 表格给出首帧、暖导航、回退时间、帧延迟、进程数与内存、确认结果的样本量、p50/p95，以及前后同边界的生产代码行数和删除位置。100× 性能与 50% 减量为实测挑战目标。将当前生产链路和验证证据更新至 `FEATURE_LOCATOR.md`、`BROWSER_PROVIDER.md`、`BROWSER_LIVE_VIEWER.md`、`DESKTOP_SHELL.md` 及对应 QA 入口。 / Report matched first-frame, warm navigation, takeover, frame latency, process and memory measurements with sample counts and p50/p95. Count production code over the same boundary before and after. Update current reference docs and QA entry points with verified evidence. |

变更和提交在 `refactor/embedded-browser-dual-engine` worktree。最终审阅以生产入口、用户可见效果和可重现测试结果为准。 / Work and commits stay on `refactor/embedded-browser-dual-engine`. Final review uses the production entry points, user-visible effects and reproducible test results.
