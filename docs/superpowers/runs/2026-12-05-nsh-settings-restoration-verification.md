# NSH Settings restoration verification / NSH 设置恢复验证

## Revisions / 版本

- Historical UI: `4cc118298a232ae0f442c85806f3aec70f9b0106`, immediately before the Panel tab Capability protocol. For future Teams, Memory and Agents work, start at `interfaces/webchat/src/app.rs` in that revision (`MainContent`, `DashboardRouter` and the phone routes). The original Settings sidebar and Settings overview are in `interfaces/webchat/src/components/settings_sidebar.rs` and `interfaces/webchat/src/platform/wide/views/settings/mod.rs` at the same revision. / 历史界面取自 Panel Tab Capability 协议引入前的上述提交。后续恢复团队、记忆、智能体等页签，可从同一提交的应用分发和窄屏路由查起。
- Before: `e730d24c0`. After: the Settings changes on `nsh-settings-parity`. Both builds use NSH 0.8.0 (`9a8afff`). / 对照版为 `e730d24c0`，候选版位于 `nsh-settings-parity`。两个版本使用相同的 NSH。

## Behavior and evidence / 功能与证据

The macOS native NSH shell and paired Chromium Web Panel visited all 25 routes against isolated Gateway processes. A route pass covers the selected page and route marker. The last column identifies additional checks and their boundaries. / macOS 原生 NSH 和成对认证的 Chromium Web Panel 已在隔离 Gateway 中逐页访问全部 25 项。路由通过表示页面和路由标记可见。下表列明各页的附加验证及其范围。

| Settings page / 设置页 | Current behavior / 当前行为 | Additional verification / 附加验证 |
| --- | --- | --- |
| General / 常规 | Gateway language and reload, native app login-item status and writes / Core 语言和重载，原生登录项状态及修改 | Web language save/reload; native executable returned the OS unbundled status / Web 语言保存与重载，原生宿主返回未打包状态 |
| Appearance / 外观 | System, Light, Dark and Glass with independent optional materials and accent / 四种模式、独立材质和强调色 | Native Glass and Liquid write/relaunch, Panel fixture and Rust token test / 原生保存 Glass 与 Liquid 并重启，Panel 及 Rust 色值测试 |
| Behavior / 行为 | Gateway response delivery mode with read-back / Core 回复投递模式和读回 | Save, denied re-read and stale-state clearing fixture / 保存、拒绝读回及清除过期值测试 |
| Shortcuts / 快捷键 | Host preferences, key capture, conflict and reset / 宿主偏好、按键录入、冲突和重置 | Live Web rebind, conflict and reset, plus Desktop and Web preference fixtures / Web 真实重绑、冲突及重置，另有桌面和 Web 偏好测试 |
| Tab Layout / 页签布局 | Host tab order and visibility, resolves against available slots / 宿主页签排序与显隐对齐可用槽位 | Layout edit and persisted order fixtures / 布局编辑和排序持久化测试 |
| Session History / 会话历史 | Paginated and filtered archive, preview, tool output, authorized attachments and open chat / 分页筛选、预览、工具输出、授权附件与打开会话 | Panel navigation, Core owner/refusal, Web chunk assembly and disconnect tests / Panel 导航、Core 所有权及拒绝、Web 分块下载和断线测试 |
| Model Providers / 模型提供商 | Catalog presets, create, edit, delete, test, refresh, default and supported OAuth / 目录预设、新建、编辑、删除、测试、刷新、默认与支持的 OAuth | Live Web create/edit/probe/delete against loopback chat, plus Panel DTO fixtures / Web 回环聊天新建、编辑、测试和删除，生产结构测试 |
| Embedding Providers / 嵌入 | Presets, configuration, probe, active provider and re-embedding job receipts / 预设、配置、探针、启用与重嵌入回执 | Live Web create/vault-backed probe/delete against loopback embedding, plus active and job fixtures / Web 回环嵌入新建、Vault 凭据测试和删除，启用及任务测试 |
| Reranking / 重排序 | Read by provider, update and probe via existing Core / 沿用 Core 按供应商读取、更新和测试 | Source contract and route / 源码契约和路由 |
| Generation / 生成 | Provider CRUD, default, test, voices and presets / 供应商管理、默认、测试、语音和预设 | Source contract and route / 源码契约和路由 |
| Search / 搜索 | Search and fetch backend configuration, probe and removal / 搜索和抓取后端配置、测试和删除 | Source contract and route / 源码契约和路由 |
| Memory / 记忆 | Group-effective enablement, compression and decay plus scoped diagnostics / 能力组生效状态、压缩、衰减和作用域诊断 | Panel read-back preserving sibling fields, scoped traces and diagnostics / 保留同级字段的保存读回、受限跟踪及诊断测试 |
| Channels / 频道管理 | Lifecycle, per-platform configuration, pair requests and approved senders / 生命周期、平台配置、配对请求和发件人 | Panel denied pairing fixture; external platform credentials not used / 配对拒绝测试，未使用外部平台凭据 |
| MCP | Existing server configuration editor / 沿用服务器配置编辑 | Source contract and route / 源码契约和路由 |
| Plugins / 插件 | Inventory, marketplace operations and direct source install / 清单、市场操作和直接来源安装 | Panel production-shaped install read-back and refusal fixtures / 安装读回和拒绝测试 |
| Skills / 技能 | Enable, refresh, install, remove and declared dependency actions / 启用、刷新、安装、移除和声明式依赖操作 | Panel mutation and refusal fixtures / 修改和拒绝测试 |
| ACP | Existing harness configuration, CRUD and test / 沿用 Harness 配置、管理和测试 | Panel refusal retains saved harness / 拒绝时保留已保存 Harness 测试 |
| Browser / 浏览器 | Existing browser configuration and driver runtime inventory / 沿用浏览器配置和驱动运行时清单 | Panel reports missing runtime prerequisites / 运行时前置条件缺失测试 |
| Commands / 内置命令 | Core command catalog and existing Panel presentation / Core 命令目录和现有呈现 | Source contract and route / 源码契约和路由 |
| Capability Groups / 能力组 | Revisioned configured and effective state and restart receipts / 带修订版的配置、生效状态及重启回执 | Panel conflict, denial and late receipt tests / 冲突、拒绝及迟到回执测试 |
| Policies / 策略 | Policy and standing grant list and confirmed revocation / 策略、长期授权列表和确认撤销 | Live operator/member visibility and disk-confirmed revocation; Panel refusal fixture / 真实管理者与成员可见性、撤销落盘及拒绝测试 |
| Security / 安全 | Existing credential and security configuration flows / 沿用凭据和安全配置流程 | Source contract and route / 源码契约和路由 |
| Execution / 执行 | Runtime settings patch and restart verdict / 运行时设置局部保存及重启回执 | Panel checks only the edited field reaches Core / 仅传变更字段测试 |
| Workspaces / 工作区 | Existing create, edit, archive, restore and delete / 沿用新建、编辑、归档、恢复和删除 | Source contract and route / 源码契约和路由 |
| Network / 网络 | Connection status, environments and cluster lifecycle / 连接状态、环境和集群生命周期 | Source contract and route / 源码契约和路由 |

The historical overview and channel detail route remain separate from the 25 entries. The overview issues independent readiness requests. Only the selected page owns a Settings SDK scope, and closing or disconnecting disposes its read and mutation context. The historical typing speed had no production consumer. The old memory backend switch described a choice superseded by SQLite with sqlite-vec. The renderer represents Luxe, Liquid and Aurora through semantic surface tokens. Exact OS backdrop effects and live external OAuth, plugin, skill and channel services require platform- or account-specific evidence. / 历史概览与频道详情单独计数。概览分别读取就绪状态，只有选中页持有设置 SDK 作用域，退出或断线时销毁。旧打字速度没有生产消费路径，旧记忆后端切换已由 SQLite 和 sqlite-vec 方案接替。三种材质使用语义色值由 NSH 渲染。原生背景效果及外部 OAuth、插件、技能和频道服务需各自的宿主或账户证据。

## Measurement / 实测

Use `qa/nsh_prefs/settings_routes.py` with the packaged Web directory, native shell binary, Gateway binary and AX helper built from the specified revision. The driver creates a disposable configuration and Web identity and captures binary SHA-256 values. It raises only the fixture's four rate-limit buckets to 2,000 requests per window to permit repeated navigation. / 使用指定版本的 Web 安装目录、原生宿主、Gateway 及 AX 辅助工具运行脚本。脚本创建隔离配置和配对身份，记录二进制 SHA-256。为允许连续采样，仅提高测试配置中四个限流桶的上限。

Each host and revision uses 20 warm cycles and five cold invocations on macOS 27.2.1 (26B131). Warm Web measures browser route changes in Chromium 145.0.7632.6 at 1100 × 760. Native time includes AX polling and shortcut injection. Report the sample median and nearest-rank p95 in milliseconds. Readiness markers capture visible navigation. Opening Settings in the before build lands on General in the native app and an aggregate view in Web. The after build opens the overview on both. / 每种宿主及版本在同一 macOS 上分别采集 20 轮热导航及 5 次冷启动。Web 热导航使用 Chromium 145.0.7632.6 和 1100 × 760 视口。原生耗时包含 AX 检测和快捷键注入。以中位数和 nearest-rank p95 报告毫秒数，终点为界面标记可见。旧版桌面进入常规，旧版 Web 进入聚合页，新版两端均进入概览。

| Step / 路径 | Web before / 旧版 | Web after / 新版 | macOS before / 旧版 | macOS after / 新版 |
| --- | ---: | ---: | ---: | ---: |
| Open Settings / 进入设置 | 28.24 / 43.71 | 13.38 / 18.50 | 294.60 / 316.78 | 301.34 / 313.96 |
| Select General / 打开常规 | 11.35 / 20.10 | 9.80 / 14.39 | 117.05 / 129.76 | 128.51 / 260.08 |
| Select Appearance / 打开外观 | 12.29 / 18.61 | 11.91 / 14.43 | 140.39 / 150.26 | 149.82 / 183.62 |
| Return to Settings / 返回设置 | 26.83 / 36.64 | 11.49 / 15.76 | 132.52 / 143.13 | 141.88 / 185.39 |
| Return to Chat / 返回聊天 | 16.46 / 25.92 | 14.07 / 18.97 | 221.53 / 241.70 | 225.97 / 273.39 |
| Cold launch to Settings / 冷启动到设置 | 237.42 / 239.93 | 211.54 / 213.31 | 1552.61 / 1785.48 | 1534.48 / 1614.27 |

The Web median to enter Settings improved 2.11× with the changed landing page. Native warm General p95 increased 2.00× and the other native warm medians increased 2–10%. The cold p95 improved on both hosts. / Web 进入设置的中位数缩短至原来的约 47%，同时落地页已变更。原生常规热切换 p95 增至 2.00 倍，其他原生热路径中位数增加 2–10%。两端冷启动 p95 均有改善。

A separate Web pass measured General language changes from click to the confirmed selected label, with ten changes into each locale per build. Over the 20 saves, p50/p95 were 58.23/109.72 ms before and 69.72/116.13 ms after. Both builds issued 20 `general_config.update` and 20 `general_config.get` calls. Raw samples are in `web-baseline-confirmed-saves/web-routes.json` and `web-candidate-confirmed-saves/web-routes.json`, under the receipt directory below. This is a language save measurement. / 补测 Web 常规语言，计时从点击到读回后显示选中。两版各切入中英文十次，共 20 次，p50/p95 为 58.23/109.72 → 69.72/116.13 毫秒。每版各发 20 次更新和读回。原始样本见下方回执目录中的两个 JSON。本组样本仅覆盖语言保存。

Across 20 Web returns to Settings, the previous view sent 40 requests (General and capability settings), and the overview sent 60 (model provider directory, generation directory and memory configuration). Direct General issued 20 reads per build. The first warm cycle also shows one `memory.stats` and three candidate readiness requests near the sample boundary; inspect the raw per-cycle method names for attribution. Both Appearance routes issue zero Gateway RPCs in this sample. The paired headless sidebar fixture recorded 16 render commits per build, with 3,822 → 4,032 mount items and 4,005 → 4,304 renderer operations over the whole case. The case covers the revised overview behavior, so these totals include different entry screens. / 20 次 Web 返回设置共采到 40 → 60 次 RPC，旧版读常规和能力设置，新版分别读模型、生成和记忆状态。两版常规直达均产生 20 次常规读取。首轮边界上同时采到 `memory.stats` 和三次候选就绪请求，具体归属可查逐轮记录。外观页本次未发 Gateway RPC。相同名称的无头侧栏用例各产生 16 次提交，挂载项为 3,822 → 4,032，渲染操作为 4,005 → 4,304；总量包含两个不同的设置落地页。

| Size / 大小 | Before / 旧版 | After / 新版 | Change / 变化 |
| --- | ---: | ---: | ---: |
| Settings TSX scope / 设置 TSX 范围 | 25 files, 4,102 lines | 28 files, 5,054 lines | +23.2% lines |
| Installed Web directory / Web 安装目录 | 21,202,005 bytes | 21,289,049 bytes | +0.41% |
| Native Panel build directory / 原生 Panel 产物目录 | 9,828,592 bytes | 10,421,344 bytes | +6.03% |

Source scope is physical lines in `interfaces/panel/shell/{Gateway*,Settings*,SessionArchive*,LaunchAtLogin,MemoryDiagnostics}.tsx`, including blank lines and comments. Directory sizes sum regular file bytes. The measured navigation gains and source counts fall short of the 100× and half-code targets. / 源码统计为上述文件中的物理行数，含空行和注释。目录大小按普通文件字节相加。实测导航提升和行数均未达到 100× 与减半目标。

## Receipts / 回执

- Raw output on the verification machine is under `/tmp/aleph-settings-comparison.FWwFj34e/`. `final-baseline-routes/` contains both hosts' baseline measurements. `final-candidate-routes/web-routes.json` contains candidate Web samples, and `verified-desktop-routes/settings-routes.json` contains the candidate native samples after the login-item fix. Each containing directory has screenshots. The `settings-routes.json` beside each set records full hashes. / 原始数据、各页面截图和完整产物哈希位于上述目录。
- `verified-web-effects-reconnect-2/` contains six successful effects, including language re-read after reload, model and embedding loopback probes and last-provider removal, and operator/member grant visibility plus persisted revocation. After a deliberate close of the browser's active WebSocket, the Panel reconnects and reads the same scoped grants from Core. The directory contains English and Chinese General and Policies screenshots at both viewport sizes. `verified-desktop-effects/` contains the bottom switcher round trip, native unbundled login-item receipt and restart persistence with screenshots. / Web 六项真实操作包含语言持久化、模型与嵌入探针及末项删除、授权隔离与撤销。主动关闭浏览器当前 WebSocket 后，Panel 重连并从 Core 读回同一份受限授权列表。附常规和策略页的中英文、宽窄屏截图。桌面包含底部切换、未打包登录项状态和重启持久化。
- Panel `nsh check` and 257 tests passed, native shell 99 passed, Web host adapter 51 passed. Focused Core checks passed for named last-provider deletion, the persisted Vault credential probe, connection role and event admission, incremental saves, archive ownership and re-embedding. The live Web embedding probe uses the loopback-supported Ollama preset and preserves the production HTTPS and private-address rules. / 静态检查、257 项 Panel 测试、99 项原生宿主测试及 51 项 Web 宿主适配测试通过。Core 定向验证覆盖指定末项删除、Vault 凭据探针、连接角色与事件准入、增量保存、归档所有权及重嵌入。真实 Web 嵌入探针使用 Core 支持回环的 Ollama 预设，生产 HTTPS 与私网校验沿用原规则。
- The existing `qa/nsh_prefs/run.py` passed against the same candidate binaries. The `verified-prefs-receipt/` run covers Desktop appearance persistence, restored bindings, offline Settings and Chat typing, plus Web material restoration, shortcut rebinding, conflict, rejection and reset. / 同一候选产物通过现有偏好验收。`verified-prefs-receipt/` 覆盖桌面外观持久化、按键绑定恢复、离线设置与聊天输入，以及 Web 材质恢复、重绑、冲突、拒绝和重置。
- The installed macOS launch-at-login toggle and Windows/Linux native effects were outside this machine's live receipts. Some advanced form strings still use their shared English labels. External provider OAuth, marketplace installs, channel accounts and persisted archive file export were verified only to the contract or test levels shown in the table. / 尚未在真实安装身份下切换登录项，也未验证 Windows/Linux 原生效果。部分高级表单仍沿用共享英文文案。OAuth、市场安装、外部频道账号及归档导出按表中标明的契约或测试层级验证。
