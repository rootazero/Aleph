# NSH Browser settings verification / NSH 浏览器设置验收

本页保留 Linux 验收记录。独立的 macOS 构建和基线见另一份记录。 / This page preserves the Linux verification record. The independent macOS run used a separate build and baseline. [macOS 验收 / macOS verification](2026-12-06-nsh-browser-settings-verification-macos.md)

## Scope / 范围

The UI comparison uses the Tauri Panel at `4cc118298` to identify the settings and interactions to restore. The execution comparison uses the pre-change NSH Web package at `41a93bd5931708ff209d44cde9665f10564db8e7` and the restored NSH package. The [design](../specs/2026-12-06-nsh-browser-settings-restoration-design.md#gap-analysis--差距分析) maps the Tauri settings, Noop settings groups and NSH Gallery inputs to the shared Aleph Settings shell.

界面对标以 `4cc118298` 的 Tauri Panel 为准，用来确认要恢复的字段与交互。执行对比使用 `41a93bd5931708ff209d44cde9665f10564db8e7` 的旧 NSH Web 包与恢复后的 NSH 包。[设计记录](../specs/2026-12-06-nsh-browser-settings-restoration-design.md#gap-analysis--差距分析)列出 Tauri 字段、Noop 设置分组和 NSH Gallery 输入控件到 Aleph 共享设置框架的映射。

## Measurement method / 测量方法

- Run each package on the same isolated Gateway build with strict mutation idempotency, using fresh Gateway state and a paired operator for each run at 1100 px and 390 px. The primary window opens Browser settings, tries a zero timeout, sets the navigation timeout to 43 seconds and reloads the page. Count explicit load and save actions separately from editing gestures. The restored package also changes the action timeout in a second paired window, then checks the separate Capability switch, Runtimes navigation and member read denial. Exclude those additional checks from the primary window's comparison.
- 两个包使用相同的 Gateway 构建，启用严格写入幂等校验。每次以独立 Gateway 状态、已配对的操作员身份运行，覆盖 1100 px 和 390 px。主窗口打开 Browser 设置，尝试提交零秒，改为 43 秒，再重新加载页面。显式加载和保存动作独立于输入动作计数。新版另外验证第二个已配对窗口同时编辑操作超时、独立的 Capability 开关、Runtimes 跳转及成员读取拒绝。主窗口对比排除这些附加用例。
- Count `browser_config.get`, `browser_config.update` and `runtimes.list` from the actual WebSocket messages. Count writable settings separately from payload metadata. Count physical lines in the affected production files with `git show` for the baseline and the worktree files for the result. Exclude tests, QA fixtures and documentation, including the Rust handler's inline test module.
- 从真实 WebSocket 消息统计 `browser_config.get`、`browser_config.update` 和 `runtimes.list`。分开统计可写设置和请求元数据。以 `git show` 读取基线文件并对比工作树中的生产代码物理行数，排除测试、QA 夹具和文档，Rust handler 的内联测试模块也排除。

## Web reproduction / Web 复跑

Build the Web package with `just panel-tsx-web`. Run the fixture below with the branch Gateway binary. Set `width` to `1100` or `390` and choose a fresh `output` directory for each run. The fixture enables strict idempotency and starts its own isolated configuration and Gateway process.

用 `just panel-tsx-web` 构建 Web 包，再用分支的 Gateway 二进制运行下方夹具。`width` 取 `1100` 或 `390`，每次使用新的 `output` 目录。夹具开启严格幂等，使用独立配置并自行启动 Gateway 进程。

```bash
python3 qa/nsh_s2_shell/tls_query_handoff.py \
  "$server" 'interfaces/panel/out-web/Aleph Panel' "$output" native "$width" \
  --external-assets --browser-settings
```

## Web results / Web 实测

The baseline and restored packages passed at both 1100 px and 390 px on the same build of the strict Gateway. Both widths produced identical counts for the primary window's navigation timeout edit.

旧版与恢复后的 Web 包在同一严格 Gateway 构建上均通过 1100 px、390 px 回放。两个宽度的主窗口导航超时编辑得到了相同计数。

| Primary-window measure / 主窗口指标 | Baseline / 基线 | Restored / 恢复后 |
| --- | ---: | ---: |
| Explicit load and save actions / 显式加载和保存操作 | 4 | 0 |
| `browser_config.get` | 3 | 2 |
| `browser_config.update` | 1 | 1 |
| `runtimes.list` | 2 | 2 |
| Total of these RPCs / 上述 RPC 合计 | 6 | 5 |
| Writable fields per request / 每次请求的可写字段 | 11 | 1 |
| Payload keys including idempotency / 含幂等键的载荷键数 | 12 | 2 |

At both widths, the restored panel sent zero writes for a timeout of 0 and saved navigation and action timeouts of 43 and 17 seconds from two pages in the same paired browser session. Reload recovered both values, and the captured navigation timeout receipt reported `live`. The separate Browser Capability toggle persisted `policies.browser.enabled = false`. The Runtimes link opened the expected route, and a member session received the expected denial for both configuration and Capability reads. The four traces, run logs and screenshots are in `graphify-out/browser-final-matrix.vDOcuE/`

两个宽度下，新版在输入零秒后均未发送写入。同一已配对浏览器会话中的两个页面分别将导航超时和操作超时保存为 43 秒和 17 秒，刷新后均可读回。采集的导航超时回执标为 `live`。独立的 Browser 能力开关持久化了 `policies.browser.enabled = false`。管理运行时打开对应路由，成员会话读取配置和 Capability 均收到预期拒绝。四组跟踪结果、运行日志和截图位于工作树的 `graphify-out/browser-final-matrix.vDOcuE/`。

## Gateway write latency / Gateway 写入延迟

The same strict loopback Gateway received a full legacy update and a one-field update that made the same navigation-timeout change. Each run alternated the starting order of 40 paired samples after eight warm-up pairs. The probe restored the starting value between samples and verified the written value with a separate read. Only the request-to-receipt time is included in the table.

在同一个启用严格幂等的本地 Gateway 上，完整旧载荷和单字段载荷提交相同的导航超时改动。每轮预热 8 对后采集 40 对样本，逐对交替先后顺序。每个样本之间恢复起始值，并用独立读取验证写入结果。表中只统计请求到回执的时间。

| Run / 轮次 | Full median [IQR] / 完整载荷中位数 [四分位区间] | Sparse median [IQR] / 单字段中位数 [四分位区间] | Median paired change / 配对差值中位数 |
| --- | ---: | ---: | ---: |
| During compilation / 编译期间 | 22.847 ms [15.857–27.584] | 22.934 ms [16.949–32.252] | +0.756 ms |
| After compilation, 1 / 编译完成后第 1 轮 | 14.475 ms [13.247–21.352] | 15.680 ms [13.443–22.701] | −0.236 ms |
| After compilation, 2 / 编译完成后第 2 轮 | 14.614 ms [13.923–18.824] | 14.417 ms [13.701–16.142] | −0.528 ms |

Compact JSON parameters decreased from 324 to 80 bytes (75.3%). The latency distributions overlap across all runs. These samples establish the payload reduction and do not establish a stable improvement in write latency. Raw samples are under `graphify-out/browser-payload-rtt.{1g0fv7h0,srxa398c,jajg0gtb}/` in the worktree.

紧凑 JSON 参数从 324 字节降到 80 字节，减少 75.3%。三轮延迟分布均有重叠，实测证实了载荷缩减，尚未观测到稳定的写入延迟改善。原始样本位于工作树的 `graphify-out/browser-payload-rtt.{1g0fv7h0,srxa398c,jajg0gtb}/`。

## Panel checks / Panel 检查

| Check / 检查 | Result / 结果 |
| --- | --- |
| `nsh test --jobs 1 --filter 'Gateway Browser' interfaces/panel` | 3 passed / 3 通过 |
| `nsh test --jobs 1 interfaces/panel` | 298 passed / 298 通过 |
| `nsh check interfaces/panel` | Passed / 通过 |
| `node --test interfaces/panel/web/host.test.mjs` | 51 passed / 51 通过 |
| `just panel-tsx-web` and `just panel-tsx-bundle` | Passed / 通过 |

## Linux desktop IPC / Linux 桌面 IPC

The native `aleph-nsh-shell` build with `tsx-panel` opened Settings → Browser against the isolated branch Gateway with strict idempotency enabled. AT-SPI read 30 seconds from the editable navigation timeout, matching `browser_config.get`. Toggling Browser updated `configured_enabled` to `false` on Desktop IPC readback and wrote `policies.browser.enabled = false` to TOML. The Manage runtimes button opened the Runtimes workspace and exposed its Rescan runtimes button. The run used a private D-Bus session and captured both views at 933 × 1106 px. Evidence in the worktree is under `graphify-out/browser-native-transport.aoN4MU/result/`.

启用 `tsx-panel` 的原生 `aleph-nsh-shell` 通过开启严格幂等的隔离分支 Gateway 打开「设置 → 浏览器」。AT-SPI 从可编辑的导航超时控件读到 30 秒，与 `browser_config.get` 一致。关闭 Browser 后，Desktop IPC 回读 `configured_enabled = false`，TOML 写入 `policies.browser.enabled = false`。点击「管理运行时」打开 Runtimes 工作区，可访问其 Rescan runtimes 按钮。本次使用独立 D-Bus 会话，两张截图均为 933 × 1106 px。工作树内证据在 `graphify-out/browser-native-transport.aoN4MU/result/`。

## Compatibility / 兼容性

A Serde probe compared the two sparse request definitions from the review. The amended definition rejects explicit `null` for all seven fields that required a concrete value in the old full request. Omitted fields, empty domain lists, `false`, and explicit `null` for legacy optional fields retain their expected meanings. A paired operator then sent all seven invalid cases to the built Gateway with a valid field in the same request. Each returned `-32602`, with the readback and TOML unchanged. A valid sparse update carrying `null` for legacy optional fields still persisted. Evidence is in `graphify-out/browser-null-live.ezvmoout/summary.json`.

Serde 定向实验对比复核前后的稀疏请求定义。修正后，旧完整请求中要求具体值的七个字段均拒绝显式 `null`。省略字段、空域名列表、`false`，以及旧可选字段的显式 `null` 保持原语义。已配对的操作员随后向构建后的 Gateway 提交七种无效值，每笔请求也包含有效字段。七笔均返回 `-32602`，回读和 TOML 保持原值。旧可选字段为 `null` 的合法稀疏更新仍成功持久化。证据见 `graphify-out/browser-null-live.ezvmoout/summary.json`。

## Provider policy check / Provider 策略检查

The cached pre-change Core test binary returned `restart` in the old in-process manager fixture, which expected `live`. Since `48dcd7994`, the supervised Provider owns the live manager. The replacement test sends a Browser settings update through the handler and checks both a matching Provider IPC acknowledgement and a mismatched acknowledgement. These cases distinguish an applied configuration from a durable update that still needs runtime reconciliation.

旧版 Core 缓存测试二进制在进程内 manager 夹具中返回 `restart`，旧用例预期 `live`。从 `48dcd7994` 开始，受监督的 Provider 持有管理实际运行的 manager。替代用例通过 handler 提交 Browser 设置，分别检查 Provider IPC 回执匹配与不匹配的情况，以区分运行时已应用与已持久化、仍需运行时协调的状态。

The Provider fixture uses a private temporary directory under the sticky `/tmp` directory. A temp directory in this worktree inherited a group-writable ancestor and correctly failed the existing Provider installation trust check. The Capability settings revision fixture also returned `apply_failed` in the cached baseline. It now registers the Terminal source before building the router, so the fixture can verify a live policy receipt and revision conflict.

Provider 夹具使用位于带 sticky 位的 `/tmp` 下的私有临时目录。工作树内的临时目录继承了组可写祖先目录，触发了现有的 Provider 安装信任检查。Capability 设置修订冲突夹具在缓存基线中同样返回 `apply_failed`。修正后先注册 Terminal source 再构建路由，使夹具能够验证实时策略回执和修订冲突。

The final Core test binary passed 22 targeted checks, covering the Browser handler, the live Provider acknowledgement fixture, and the keyed Capability settings write and stale revision case. The adjacent Terminal cold-start test was probed separately and failed with `terminal execution journal failed` on both the cached baseline and the final build. The targeted result is recorded in `graphify-out/logs/browser-core-verified.log`.

最终 Core 测试二进制通过 22 项定向检查，覆盖 Browser handler、运行中 Provider 的回执，以及带幂等键的 Capability 设置写入和过期修订。额外试跑的相邻 Terminal 冷启动用例在缓存基线与最终构建均出现 `terminal execution journal failed`。定向结果记录在 `graphify-out/logs/browser-core-verified.log`。

## Production code size / 生产代码行数

| File / 文件 | Baseline / 基线 | Restored / 恢复后 | Delta / 变化 |
| --- | ---: | ---: | ---: |
| `GatewayBrowser.tsx` | 174 | 306 | +132 |
| `browser_config.rs` (production / 生产部分) | 474 | 450 | −24 |
| `capability_settings.rs` | 51 | 59 | +8 |
| `Settings.tsx`, `Shell.tsx`, `capabilitySettings.ts`, `connection/mod.rs` | 3,617 | 3,629 | +12 |
| Total / 合计 | 4,316 | 4,444 | +128 |

The page adds field-level validation, write recovery and runtime status. The Browser handler is 24 lines shorter, and the measured production footprint grows by 128 lines across seven files. The fixture counts operator actions, RPC calls and write fields.

页面增加了字段校验、写入恢复和运行时状态。Browser handler 减少 24 行，七个生产文件合计增加 128 行。夹具度量操作次数、RPC 调用量与写入字段数。

## Structural graph / 结构图谱

| Checkout / 检出 | Nodes / 节点 | Edges / 边 | Communities / 社区 | Edges with missing endpoints / 缺端点边 |
| --- | ---: | ---: | ---: | ---: |
| Aleph initial / 开工前 | 171,218 | 398,747 | 4,522 | 0 |
| Aleph restored / 恢复后 | 171,243 | 398,721 | 4,552 | 0 |
| noop `74a2b35` | 2,790 | 7,577 | 146 | 0 |
| NSH `575f6d804` | 92,238 | 276,954 | 1,381 | 0 |

Graphify refreshed supported source files and preserved existing semantic nodes. The final graph resolves `GatewayBrowser`, `BrowserConfigUpdate` and `setCapabilitySetting` to their implementation files. The Aleph scan reported 46 SQL files without extraction because the local installation lacks `tree_sitter_sql`.

Graphify 刷新支持的源码文件并保留既有语义节点。最终图谱中 `GatewayBrowser`、`BrowserConfigUpdate` 和 `setCapabilitySetting` 均定位到对应的实现文件。本机缺少 `tree_sitter_sql`，Aleph 扫描报告有 46 个 SQL 文件未提取。
