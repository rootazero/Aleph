# 右栏统一基座研究与指南

> **时间范围**　下文的七项、五个固定模式、NSH 0.8.0 和只到 JPEG 就绪的测量均属于 2026-12-16 研究快照。实施基线 `dac5ae9c90` 的右栏已有八项，包含 Research。当前使用 NSH 0.10.0，六个固定模式另加 Auto。请从[工作台定位](../reference/FEATURE_LOCATOR.md#对话右栏工作台)查操作与源码，从[运行记录](../superpowers/runs/2026-12-17-workbench.md)查实际设备、屏幕测量和未覆盖范围。

> **性质**：研究交付和后续实施的指南，不包含实现代码。
>
> **基线**：Aleph `main` 9fdc9c0fec；openui `59610d094`（2026-12-15）；NSH 0.8.0（`~/.cargo/registry/.../nsh-*-0.8.0`）。文中所有 `文件:行号` 都以这几个检出版本为准。
>
> **前作**：[2026-10-15 右侧栏优化方案](2026-10-15-rightside-optimization-plan.md)以及阶段 1–6 的 spec 是为 Leptos/WASM 版 Panel 写的。其中 `RightPaneSlot` 注册式接口的思路仍然适用，但代码锚点已随 NSH TSX 迁移失效。本文以当前 NSH 代码为准。

---

## 0. 结论

1. 右栏的统一基座应该是一份**契约**，而不是某一个渲染容器。契约由四部分组成：Body 描述（贡献点）、三类动作、Core 持有的带版本文档、Body 之间的 context 联动。浏览器只是这份契约下的一种渲染器。
2. 三类渲染器 Aleph 都已有雏形：
   - **NSH 原生**：Canvas、文件、审批。
   - **NSH WebView**：`CommunityModule` 通过权限白名单把页面请求桥接成 RPC；`CanvasHtmlFrame` 加载固定 origin，再用 `postMessage` 把内容传进去。
   - **像素推流**：`BrowserWorkspace` 每 500 ms 取一帧 JPEG。

   基座要做的是把这三类纳入同一套注册和授权模型，而不是再造第四种。
3. 现有的 `PanelTabDescriptor`（左栏插件页签，带信任级别、权限、状态投影）就是一个现成的贡献点原型。右栏的 Body 描述应该从它扩展出来，不要另建注册表。
4. Work 和 Trade 用哪种渲染器，要看三个实验的结果：输入法组合、从输入到画面的延迟、Remote 下是否可用（见 §7）。另有几项产品决策实验回答不了，留给用户（见 §8）。

---

## 1. 问题界定

“用一个基座承载所有模式”可能指三种不同的问题：

| 候选问题 | 对应术语 | 怎么区分 |
| --- | --- | --- |
| A. 多种界面共用一个宿主，生命周期、状态、授权归谁 | 工作台宿主、贡献点 | 讨论集中在 Capability 启停、Core 权威、模式切换 |
| B. 模型如何产出可交互的界面 | 生成式 UI、组件目录 | 讨论集中在输出格式、提示词、token 数 |
| C. 内容在远端渲染、本地只负责显示 | 像素推流、远程渲染 | 讨论集中在帧率、带宽、隔离 |

本文按 **A** 处理，B 和 C 作为 A 下面的子问题。理由有两点：用户问的是“基座用什么”；openui 统一的也是契约（组件库、动作、产物渲染器），而不是容器。

---

## 2. 事实基线

### 2.1 右栏现状

| 事实 | 位置 |
| --- | --- |
| 右栏视图是写死的联合类型，共 7 种：`files`、`canvas`、`browser`、`design`、`activity`、`approvals`、`tray` | `interfaces/panel/modules/Chat.tsx:203` |
| 每个页签是否显示由内联条件决定：`filesAvailable`、`browserAvailable`、`designAvailable`、`trayAvailable` | `interfaces/panel/modules/Chat.tsx:2062-2117` |
| Design 预览要同时满足三个条件：本机浏览工作区可用、`effectiveMode() === "design"`（或存在 design 路由）、会话已就绪。模式和 Body 在这里直接耦合 | `interfaces/panel/modules/Chat.tsx:2067` |
| 宿主容器 `WorkspacePane` 已支持拖拽调宽、吸附默认宽度、键盘调宽 | `interfaces/panel/shell/WorkspacePane.tsx:19-89` |
| `MODE_SYSTEM.md` 规定：所有模式下右栏都显示本会话的产物和 Canvas | `docs/reference/MODE_SYSTEM.md:18` |
| `Chat.tsx` 共 2541 行，右栏的选择、焦点恢复、页签、渲染都集中在这一个文件里 | `interfaces/panel/modules/Chat.tsx` |

**这意味着**：每新增一种 Body，至少要改五处：联合类型、可用性条件、页签列表、标题和关闭文案、渲染分支。这和 2026-10-15 方案里记录的“7 个 touch point”是同一个问题，迁移到 NSH 之后依然存在。

### 2.2 三类渲染器已经都有实例

| 渲染器 | 现有实例 | 关键机制 |
| --- | --- | --- |
| NSH 原生 | Canvas（`CanvasEditor.tsx`）、文件、审批、活动 | 平台原生控件。Canvas 经 `canvas.apply {base_revision, ops}` 写入，版本冲突时 Core 拒绝（`docs/reference/CANVAS.md`） |
| NSH WebView（传入 HTML 字符串） | `interfaces/panel/modules/CommunityModule.tsx:186` | 使用 `<WebView html incognito onMessage>`。页面发来的请求只有在 `tab.permissions` 白名单里才会转成 `sdk.invoke`，同时在途的请求最多 32 个（`:112-178`）。权限词表写死在 `shared/protocol/src/panel.rs:209-225` |
| NSH WebView（加载固定 origin） | `interfaces/panel/modules/chat/CanvasEditor.tsx:33-45` | 先从 `aleph.canvasFrameOrigin` 取得 origin，加载 `/v1/canvas-frame`（`src/gateway/server/connection/web_v1.rs:206`），`allowOrigin` 限定为这个 origin，然后用 `postMessage` 传入 HTML |
| 像素推流 | `interfaces/panel/modules/chat/BrowserWorkspace.tsx` | 页面由 Browser Provider 里的 Obscura 或 Chromium 渲染，经 CDP 截成 JPEG，每 `FRAME_INTERVAL = 500` ms 取一帧（`:16`）。键盘只转发 `key_down`，只有单个字符且没有修饰键时才带上文本（`:241-244`） |

**更正**：上一轮分析说“Aleph 没有使用 NSH WebView”，这是错的。当时只搜了 `interfaces/panel/src`、`shell` 和 `desktop/nsh-shell/src`，漏掉了 `modules/`。`interfaces/panel/nsh.json:11` 也已经声明了 `"webview": { "hosts": [], "runtimeOrigin": true }`。

### 2.3 NSH WebView 的能力边界（0.8.0）

| 能力 | 默认 | 依据 |
| --- | --- | --- |
| 显示 WebView，按 hosts 白名单限制可访问的地址 | 需要在清单里声明 | `nsh-core-0.8.0/src/access.rs:2506-2525` |
| 加载运行时 origin（`runtimeOrigin`） | 需要声明并获得授权 | `access.rs:2550-2553` |
| 向页面注入可信输入（`sendInput`） | **默认关闭**，必须显式授权 | `access.rs:2556-2559`；测试 `trusted_web_input_needs_an_explicit_grant` |
| 摄像头、麦克风（`getUserMedia`） | 默认关闭，系统还会再询问用户 | `access.rs:2560-2565` |
| `postMessage`、`onMessage`、`evaluate`、接管下载 | 可用 | `nsh-js-0.8.0/src/declarations.rs`、`nsh-core-0.8.0/src/webview.rs` |
| 各平台后端 | macOS：WKWebView（`nsh-platform-apple`）；Linux：WebKitGTK（`webkit6`）；Windows：WebView2（`webview2-com`） | 各平台 crate 的 `Cargo.toml` |

**这意味着**：WebView 渲染器运行在本机原生引擎里，输入走系统事件，理论上能完整支持输入法组合，帧率也是本地帧率。不过这在 Aleph 里**还没有实测**，要靠 §7 的 E1、E2 验证。

### 2.4 像素推流的实测数据

数据来自 `docs/superpowers/runs/2026-12-04-native-browser-workspace-evidence.md`，测的是发行包：

| 操作 | n | p50 ms | p95 ms |
| --- | ---: | ---: | ---: |
| Obscura 取帧 | 8 | 65.35 | 91.4 |
| Chromium 取帧 | 8 | 66.0 | 84.1 |
| Chromium 暖导航 | 8 | 136.6 | 230.4 |
| Chromium 冷交接 | 1 | 1272.0 | 1272.0 |

每 500 ms 才取一帧，所以拖拽时画面最多要晚约 500 ms 再加上取帧时间才更新。按 RAIL，交互响应应在 100 ms 以内，动画每帧约 16 ms。注意，这里的取帧计时只到“收到可用 JPEG”为止，屏幕实际刷新的时间还没测过。

### 2.5 openui 值得借鉴的机制

| 机制 | 原始位置 |
| --- | --- |
| 组件库即契约：用 Zod 定义 props，系统提示词由组件库生成，模型只能输出已注册的组件 | `packages/lang-core/src/library.ts`、`docs/content/docs/openui-lang/system-prompts.mdx` |
| 生成与执行分离：界面生成之后，查询和修改直接调用工具，不再经过模型 | `docs/content/docs/openui-lang/architecture.mdx` |
| 动作分类：`@Set`、`@Reset`、`@Run` 由渲染器自己执行；`@ToAssistant`、`@OpenUrl` 和自定义 `@Name` 作为事件交给宿主 | `docs/content/docs/openui-lang/actions.mdx` |
| Artifact 的 preview / actual：同一个渲染器负责消息里的小预览和侧栏里的完整视图；按 `type` 和 `toolName` 注册；parser 不抛异常，数据不完整时返回 `null` | `docs/content/docs/agent/guides/custom-artifacts.mdx`、`agent/reference/define-artifact-renderer.mdx` |
| 按语句 id 做增量编辑 | `docs/content/docs/openui-lang/incremental-editing.mdx` |
| 组件目录演进：目录更新后，旧产物仍能渲染 | `docs/content/docs/openui-lang/evolution-guide.mdx` |
| 开放式 HTML 兜底：沙箱 iframe、CSP、禁止联网、校验跨边界消息 | `docs/content/docs/agent/guides/open-ended-html.mdx` |

**不照搬的部分**：
- OpenUI Lang 和 React 运行时：浏览器包 gzip 后约 900 KB，引入后会形成第二套 UI 栈。
- 客户端 `toolProvider` 直连后端：Aleph 的授权只能由 Core 做。
- token 效率是否值得换一种 wire 格式，本文不下结论，交给实验 E5 和决策 D6。

---

## 3. 术语表

| 术语 | 含义 | 在本方案中的位置 | 出处 |
| --- | --- | --- | --- |
| 贡献点（Contribution point） | 扩展在清单里声明往宿主哪个位置贡献什么 | Body 描述；模式只声明默认打开哪个 Body | [VS Code Contribution Points](https://code.visualstudio.com/api/references/contribution-points) |
| 文档与视图分离（Custom editor） | 文档模型由提供者持有，视图只负责呈现和编辑 | Work 的表格和文档：文档在 Core，视图在 NSH | [VS Code Custom Editor API](https://code.visualstudio.com/api/extension-guides/custom-editors) |
| 像素推流（Pixel pushing） | 远端渲染，把图像序列推到本地显示 | `BrowserWorkspace` 属于这一类 | [Cloudflare RBI](https://blog.cloudflare.com/cloudflare-and-remote-browser-isolation/) |
| 单一权威（Central authority） | 由中心节点裁定最终状态，各端只提交操作 | Core 持有文档，沿用 `canvas.apply` 的版本校验 | [Figma multiplayer](https://www.figma.com/blog/how-figmas-multiplayer-technology-works/) |
| 组件目录（Component catalog） | 用数据而不是代码表达 UI，只能引用已注册的组件 | 约束模型生成的右栏内容 | [A2UI](https://github.com/google/A2UI) |
| 扩展宿主位置（Extension host location） | 同一个扩展可运行在 local、web、remote 三类宿主 | Body 在 Local、Remote、Web、iOS 下的可用性矩阵 | [VS Code Extension Host](https://code.visualstudio.com/api/advanced-topics/extension-host) |
| UI 资源 + 沙箱 iframe | 工具声明 `ui://` 资源，宿主在沙箱中渲染，CSP 限制外部来源 | WebView 类 Body 接入 MCP 生态 | [MCP Apps](https://modelcontextprotocol.io/extensions/apps/overview) |
| 输入法组合事件（Composition events） | `compositionstart/update/end`，候选词上屏前的中间状态 | 渲染器验收项 | [W3C UI Events](https://www.w3.org/TR/uievents/) |
| RAIL 预算 | 交互响应 100 ms 以内，每帧约 16 ms | 渲染器验收项 | [web.dev RAIL](https://web.dev/articles/rail) |
| 无障碍树（Accessibility tree） | 基于 DOM 生成、供辅助技术使用的语义树 | 渲染器验收项；截图画面没有这层语义 | [MDN](https://developer.mozilla.org/en-US/docs/Glossary/Accessibility_tree) |
| 意图与上下文（Intent / Context） | 用标准动词和标准上下文数据在应用之间联动 | Body 之间联动，例如 Trade 里选中一个标的 | [FINOS FDC3](https://fdc3.finos.org/docs/fdc3-intro) |
| 少用 Webview | 只有原生 API 不够用时才用 webview | 渲染器的默认选择顺序 | [VS Code Webview 指南](https://code.visualstudio.com/api/extension-guides/webview) |

---

## 4. 专家会怎么做

这一节回答 `/sharpen` 的四个问题。

### 4.1 用户没提、但顶尖从业者会做的事

1. **先定契约，再用两个差异很大的 Body 去验证它**，之后才推广到所有模式。建议的第一对是：Work 表格（NSH 原生，文档放在 Core）和开放式 HTML（WebView）。两者都能放进同一份契约，契约才算成立。
2. **先测量，再选渲染器。** 每种渲染器在三个桌面平台上都测一遍输入法组合、从输入到画面的延迟、Remote 可用性和内存，整理成矩阵。
3. **写威胁模型。** 按内容来源分四档：可信内置、经验证的社区模块、模型生成的 HTML、任意网页。每档对应一种渲染器和一组权限。交易类动作要求二次确认、幂等键和重放保护，这些都在 Core 里实现。
4. **定义失败语义。** 停用一个 Capability，只会让对应的 Body 显示“不可用”，并让它的旧调用句柄失效，不影响整个工作台。Body 内容崩溃（例如 WebView 进程退出）时，Panel 继续可用。
5. **规定状态恢复。** 会话重开、切到 Remote、断线重连之后，每个 Body 都能从 Core 状态重建，视图层不保存唯一状态。
6. **增量迁移，并用门禁锁住。** 把 `Chat.tsx:203` 的联合类型迁到注册表，每迁一个 Body 就删掉一个分支，同时加门禁，禁止再新增写死的 Body 分支。

### 4.2 从最原始的材料出发

| 不要从这里出发 | 应该从这里出发 |
| --- | --- |
| openui 的 README 和文档摘要 | openui 源码：`packages/lang-core/src/parser`、`runtime`、`library.ts`，`packages/a2ui/src/protocol-schema.ts`，以及 `benchmarks/` 的原始数据 |
| “右栏需要表格、文档、交易视图”这类设想 | Core 的历史会话日志：按模式统计 `artifact_publish` 的 MIME 分布、`canvas` 调用、`browser_companion` 调用。从 Agent **实际产出**什么来推出 Body 目录 |
| 上一轮的分析结论 | 当前源码：`Chat.tsx:2062-2117`、`shared/protocol/src/panel.rs`、`CommunityModule.tsx`、`nsh-core-0.8.0/src/access.rs`，以及三个平台的 WebView 后端 |
| 对平台行为的推测 | 真实设备加真实输入法实测：macOS 拼音、Debian 上的 IBus + libpinyin（已有夹具，见 `2026-12-04-native-browser-workspace-evidence.md`）、Windows 微软拼音 |
| 对交易操作方式的设想 | 券商或交易所 API 的订单生命周期文档，加上现有 Capability 的审批流（`ExecutionApprovals.tsx`） |

### 4.3 方法与工具

| 方法 | 用途 | 工具 |
| --- | --- | --- |
| 渲染器探针 | 每种渲染器各做一个最小 Body，跑同一组验收 | NSH TSX 模块、`<WebView>`、现有的 `BrowserWorkspace` |
| 输入到画面的延迟测量 | 判断拖拽、画线是否在 RAIL 预算内 | 注入事件时打时间戳，与屏幕捕获帧的时间戳比对（macOS 用 ScreenCaptureKit，Linux 用 Xvfb 取帧）；按 nearest-rank 算 p50 和 p95 |
| 输入法组合回放 | 判断中文输入是否完整 | Debian 用现有的 Xvfb + D-Bus + IBus libpinyin 夹具；macOS 和 Windows 用真机 |
| 无障碍树审计 | 判断 Body 是否暴露语义信息 | macOS Accessibility Inspector；Linux AT-SPI（仓库已有用法） |
| 资源与回收测量 | 判断停用后进程和内存能否回收 | `ps` 统计后代进程和 RSS，口径与 evidence 文档的表格一致 |
| 双写冲突测试 | 判断文档权威是否在 Core | 人和模型用同一个 `base_revision` 同时写入，预期其中一方被拒绝 |
| 契约门禁 | 防止重新出现写死的 Body | 仿照 `interfaces/panel/tests/style_guard.rs` 做源码扫描测试，或用 TS 类型约束 `WorkspaceView` 只能来自注册表 |
| 目录与提示词评估 | 衡量组件目录对模型输出的约束效果 | 固定一组任务，比较 NSH 目录生成的提示词与自由 HTML 在 token 数、渲染成功率、人工修改次数上的差异 |

### 4.4 由谁来证明结果正确（除你我之外的判据）

| 要证明的结论 | 外部判据 |
| --- | --- |
| 输入法组合正确 | W3C UI Events 规定的事件序列；真实输入法上屏后，Core 恰好持久化一次 |
| 交互跟手 | RAIL 阈值；屏幕捕获帧的时间戳 |
| 无障碍 | 系统无障碍检查器能读到 Body 的名称、角色和状态 |
| 状态权威 | Core 拒绝过期的 revision；重启后重建的状态与写入前一致 |
| 生命周期隔离 | 停用 Capability 后，后代进程数和 RSS 回到基线；调用旧句柄返回明确错误 |
| 跨平台 | 三个桌面平台（Debian-test、Windows-test、本机 macOS）通过同一份验收 |
| 好用 | 用固定的 Design、Work、Trade 任务脚本请真实用户完成，记录完成时间和出错次数 |

---

## 5. 契约草案

下面只给出形状，字段名留到实施时再定。

### 5.1 Body 描述

在 `PanelTabDescriptor`（`shared/protocol/src/panel.rs:109-121`）基础上增加以下字段：

| 字段 | 含义 |
| --- | --- |
| `slot` | `main_tab`（左栏，已有）或 `workspace`（右栏） |
| `renderer` | `native`、`webview_html`、`webview_origin`、`pixel_stream`，对应 §2.2 的四种形态 |
| `document_kind` | 该 Body 编辑的 Core 文档类型，例如 canvas、sheet、doc、chart；只读 Body 留空 |
| `accepts` | 可以打开的产物 `type` 或 MIME，对应 openui 的渲染器注册 |
| `permissions` | 沿用现有权限词表，按 Body 扩展，默认拒绝 |
| `availability` | 在 Local、Remote、Web、iOS 下是否可用，由 Core 投影计算，Panel 不再写内联条件 |
| `capability` | 依赖的 Capability。Capability 停用时投影为 `disabled`，旧句柄随之失效 |
| `context` | 发布和订阅的上下文类型，例如 `instrument`、`selection`，对应 FDC3 的 context |

模式不拥有 Body，只提供**默认偏好**，例如“Design 模式默认打开 design_preview”。Auto 切换模式时右栏是否跟着跳转，见决策 D5。

### 5.2 三类动作

| 类别 | 例子 | 由谁执行 | 授权方式 |
| --- | --- | --- | --- |
| 本地界面状态 | 切换页签、筛选、缩放 | Body 自身 | 不需要 |
| 经 Core 授权的能力调用 | 写文档、刷新数据、下单 | Core | 权限白名单和 Capability 租约；高风险动作另需审批、幂等键、重放保护 |
| 回传给 Agent | “解释这张图”“按选区改写” | Agent 的下一轮 | 按普通用户消息处理，附带结构化 context |

这三类对应 openui 的 `@Set/@Reset/@Run` 和 `@ToAssistant/@Name`。区别在于，Aleph 的第二类动作必须经过 Core，不能像 openui 的 `toolProvider` 那样由客户端直连后端。

### 5.3 文档权威

所有可编辑的 Body 都沿用 Canvas 的写入方式：`apply {base_revision, ops}`，冲突时拒绝写入；人和模型共用同一个 store、同一套可见性规则、同一条事件广播。视图层可以做乐观更新，但最终状态以 Core 为准。

### 5.4 渲染器的选择顺序

1. **NSH 原生**：首选。用于组件目录内的内容，以及需要精确交互的编辑器。
2. **NSH WebView**：用于目录表达不了的内容，例如开放式 HTML、第三方模块、复杂图表库。沿用 `CommunityModule` 的权限桥接方式。必须先通过 E1、E2，才能用作 Work 或 Trade 的主编辑器。
3. **像素推流**：只用于不可信的真实网页、Agent 浏览和 Design 原型预览。这一类的价值在于隔离，不追求跟手。

---

## 6. 各模式的初步映射

| 模式 | 默认 Body | 暂定渲染器 | 取决于 |
| --- | --- | --- | --- |
| Chat | 文件、Canvas | 原生（已有） | — |
| Code | 文件、Diff、终端 | 原生（已有） | — |
| Design | 原型预览、Canvas | 像素推流（已有）+ 原生 | E2 决定是否改用本地 WebView 预览 |
| Work | 表格、文档 | 原生或 WebView，二选一 | E1、E2、E3、D3 |
| Trade | 行情图表、订单面板 | 图表用原生 Canvas 或 WebView 图表库；订单用原生 | E2、E3、D1 |

Trade 目前不在 `MODE_SYSTEM.md` 的模式列表里，是否引入它本身就是一项产品决策。

---

## 7. 实验计划

以下实验都能给出确定的答案。每项都要做原型，并根据观测结果给出推荐。

| 编号 | 要回答的问题 | 做法 | 指标与门槛 | 判据 |
| --- | --- | --- | --- | --- |
| E1 | 三种渲染器能否完整支持中文输入法组合 | 每种渲染器各做一个文本框 Body；在三个平台上用真实输入法输入 `zhongguo`，选第 1 个候选 | “中国”上屏，Core 恰好持久化 1 次；组合过程中没有提前提交 | W3C composition 事件序列；Core 的持久化记录 |
| E2 | 拖拽是否跟手 | 同一个画线 Body 分别用原生 Canvas、WebView、像素推流实现；注入 100 次拖拽 | 输入到画面的 p95 小于 100 ms（RAIL）；记录 p50 和 p95 | 屏幕捕获帧的时间戳 |
| E3 | 在 Remote、Web、iOS 下能否使用 | 每种渲染器在 Local、Remote、Web、iOS 上各打开一次 | 得到可用性矩阵；不可用时要显示明确的不可用状态，不能白屏 | 实际渲染截图和投影状态 |
| E4 | 生命周期是否隔离 | 对每种 Body 依次打开、停用、再启用；杀掉 WebView 内容进程 | 停用后后代进程数和 RSS 回到基线；旧句柄返回明确错误；Panel 不崩溃 | `ps` 采样；RPC 错误码 |
| E5 | 组件目录对模型输出的约束效果 | 固定 20 个任务，对比三种方案：NSH 目录生成的提示词、OpenUI Lang、自由 HTML | token 数、首次渲染成功率、人工修改次数 | 渲染器解析结果；人工打分记录 |
| E6 | 双写冲突能否正确处理 | 人在 Body 中编辑的同时，模型用同一个 `base_revision` 写入 | 其中一方被拒绝；重新加载后状态一致 | Core 修订日志 |

执行要求：
- 每个实验的结果写入 `docs/superpowers/runs/`，注明样本量、p50 和 p95（nearest-rank）、平台、提交号。
- 冷启动数据和暖启动数据分开报告。
- 测试机按仓库记忆里的 PVE 约定连接。Windows 测试机的 SSH 问题要先解决。

---

## 8. 留给用户的决策

以下问题实验回答不了，需要用户决定。

| 编号 | 决策 | 选项与影响 |
| --- | --- | --- |
| D1 | Trade 右栏能否直接下单 | 只读，由 Agent 发起并走审批：风险低，但操作慢。右栏直接下单加二次确认：快，但审批界面要达到交易级别 |
| D2 | 是否开放第三方或社区 Body | 只用内置 Body：安全面小。开放 `Verified`/`Trusted` 社区模块：生态更大，但权限词表和审计负担随之增加 |
| D3 | 模型生成的 HTML 能否作为 Work 的正式产物 | 只作预览：可控。作为正式产物：表达力强，但需要 CSP、离线和版本演进策略 |
| D4 | Remote、Web、iOS 的对等优先级 | 哪些 Body 必须在 Remote 下可用，这决定了 E3 的门槛 |
| D5 | Auto 切换模式时右栏是否自动跳转 | 自动跳转：少一步操作。保持不动：不打断用户 |
| D6 | 是否采用 OpenUI Lang 或 A2UI 作为 wire 格式 | E5 能给出 token 数和成功率的数据，但与外部生态互通的价值属于战略判断 |

---

## 9. 不做清单

- 不把 Browser Provider 当作所有 Body 的容器。
- 不引入 React 运行时，也不引入第二套组件栈。
- 不在视图层保存唯一状态。
- 不让模式直接拥有 Body，也不按模式写死页签的显示条件。
- E1、E2 出结果之前，不用 WebView 做 Work 或 Trade 的主编辑器。

---

## 10. 打磨后的提示词

下面的提示词可以直接交给一个新会话里的 Agent 执行，它不需要读过本对话。

```text
任务：为 Aleph 对话右栏设计并验证“统一基座”，用来承载 Chat、Code、Design、Work 以及将来的 Trade 等模式的辅助视图。本任务只做研究和原型，不改生产代码。

先读以下材料，不要依赖任何旧对话：
- 指南：docs/research/2026-12-16-right-pane-workbench-foundation.md（下文简称“指南”）
- 仓库约束：AGENTS.md、docs/reference/REDLINES.md、docs/reference/MODE_SYSTEM.md、docs/reference/CANVAS.md
- 现状源码：
  interfaces/panel/modules/Chat.tsx:203 和 :2062-2117（右栏视图及其可用性条件）
  shared/protocol/src/panel.rs（PanelTabDescriptor 和权限词表）
  interfaces/panel/modules/CommunityModule.tsx（WebView 权限桥）
  interfaces/panel/modules/chat/CanvasEditor.tsx:33-45（加载固定 origin 的 WebView）
  interfaces/panel/modules/chat/BrowserWorkspace.tsx（像素推流）
  ~/.cargo/registry/src/*/nsh-core-0.8.0/src/access.rs（WebView 权限）
- 参考实现：/Volumes/TBU4/Github/openui 的源码（packages/lang-core/src、packages/a2ui/src、benchmarks/）。要读源码，不要只看 README。

硬约束：
- Rust Core 是状态和授权的唯一权威，视图层不保存唯一状态。
- 需要动态发现和启停的能力走 Capability 契约，停用后旧句柄必须失效。
- 不引入 React 运行时，不新建与 PanelTabDescriptor 平行的注册表。
- 文档用中文写，回复用中文，代码注释用英文。

步骤：
1. 从原始材料出发：统计 Core 历史会话中各模式的 artifact_publish MIME 分布、canvas 调用和 browser_companion 调用，列出 Agent 实际产出了哪些内容类型，据此起草 Body 目录。
2. 按指南 §5 写出契约草案：Body 描述、三类动作、文档权威。说明它如何从 PanelTabDescriptor 扩展而来，并列出迁移 Chat.tsx:203 时要删除的每一个分支。
3. 用两个差异很大的 Body 验证契约：一个原生可编辑表格（文档放在 Core，沿用 canvas.apply 的版本校验），一个 WebView 开放式 HTML Body（沿用 CommunityModule 的权限桥）。原型放在独立的 worktree 里。
4. 执行指南 §7 的 E1–E6。每项都要做原型，并在三个桌面平台（本机 macOS、Debian-test、Windows-test）实测。结果写入 docs/superpowers/runs/，注明 n、p50、p95（nearest-rank）、平台和提交号，冷热数据分开报告。
5. 凡是实验能回答的选择，都根据观测结果推荐一个选项并附数据表。包括：渲染器选型；WebView 能否作为 Work、Trade 的主编辑器；Design 预览是否改用本地 WebView；目录格式在 token 数和成功率上的比较。
6. 设计一道门禁（源码扫描测试或类型约束），禁止再出现写死的右栏 Body 分支。

不要替用户决定指南 §8 的 D1–D6：Trade 是否直接下单、是否开放社区 Body、生成的 HTML 能否成为正式产物、Remote 对等的优先级、Auto 切换时右栏是否跳转、是否采用 OpenUI Lang 或 A2UI。对每一项列出选项、影响和你的实验数据，然后停下来等用户决定。

验收标准：
- 契约草案能表达现有全部 7 种右栏视图，不需要任何特例。
- E1–E6 每项都有原始数据和结论；没有测到的平台明确标为“未验证”并说明原因。
- 两个原型 Body 都通过五项验收（输入法组合、RAIL 预算、无障碍树、停用回收、双写冲突），未通过的项附上数据。
- 最终报告依次给出推荐、证据表、留给用户的决策。
```

---

## 11. 来源

外部链接均已在 2026-12-16 打开核对，确认其用法与本文一致。Airbnb 关于 server-driven UI 的文章因 403 无法访问，没有核对，已删除。

- openui：`/Volumes/TBU4/Github/openui`，提交 `59610d094`
- Aleph 证据：`docs/superpowers/runs/2026-12-04-native-browser-workspace-evidence.md`、`docs/reference/DESKTOP_SHELL.md`、`docs/reference/BROWSER_PROVIDER.md`、`docs/reference/DESIGN_WORKFLOW.md`
- 外部来源：见 §3 术语表中的链接
