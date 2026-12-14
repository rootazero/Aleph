# Desktop 与 TUI 独立外观实测 / Independent appearance replay

[设计 / Design](../specs/2026-12-14-independent-appearance-design.md) · [计划 / Plan](../plans/2026-12-14-independent-appearance.md) · [命令 / Commands](../../reference/TUI_THEMES.md) · [回放驱动 / Driver](../../../qa/nsh_prefs/appearance.py)

## 环境和范围 / Environment and scope

在 Windows 11 10.0.28000 上对照 `dc13659a00` 与 `f01e54e572`。旧版在仅增加设计和计划的 `926dab1049` 构建。两次均使用 debug Rust 二进制和打包的 Web 资源，NSH 0.8.0，Chromium 159.0.8154.6，Node 26.13.1，Python 3.14.7。各客户端使用独立资料目录，只有原生 Panel 和配对的 TUI 使用同一临时 Aleph 主目录。TUI 连接测试用回环 WebSocket，两个 Panel 各连接真实 Gateway。

Compared `dc13659a00` (built at docs-only `926dab1049`) and `f01e54e572` on Windows 11 10.0.28000 with debug binaries, packaged Web assets, NSH 0.8.0, Chromium 159.0.8154.6, Node 26.13.1 and Python 3.14.7. Both Panels connect to real isolated Gateways. Only the native client and its TUI peer share a temporary Aleph home. The TUI connects to a loopback WebSocket fixture.

Windows 启动 Desktop IPC 返回 `Desktop IPC is unavailable on this platform`。[传输实现](../../../shared/client/src/local_ipc.rs) 仅在 Unix 启用。原生窗口使用 Windows Remote 回环连接，浏览器使用 Gateway Web v1。Windows 的两项结果均不能证明 Unix Desktop IPC 工作正常。

Desktop IPC returned `Desktop IPC is unavailable on this platform`. The [transport](../../../shared/client/src/local_ipc.rs) enables IPC on Unix. This run covers Windows native Remote over loopback and Gateway Web v1. Unix Desktop IPC remains unverified.

## 功能证据 / Functional evidence

| 检查 / Check | 实测 / Observation |
| --- | --- |
| 原生 → TUI / Native → TUI | Panel 输入 `/config theme tui jade`，已运行的 ConPTY 客户端显示 `Theme: jade · applied`。The running peer confirmed Jade. |
| TUI → 原生 / TUI → native | TUI 输入 `/config font desktop size 19`，Panel 字号框同步显示 19。The Panel input updated to 19. |
| 重启与隔离 / Restart and isolation | 原生重启和 Web 刷新后偏好一致，重置桌面字体保留 Jade。原生、Web 和 TUI 的 `chat.send` 均为 0。Both saved states survived reload, Desktop reset preserved Jade and no client dispatched a chat message. |
| 预览 / Preview | 默认、大号、自定义 23 对应的原生样例文本框高度为 32、40、46 物理像素。Web 样例文字计算字号为 12、15、17.28 CSS px。Native sample text bounds and Web computed sizes grow across the three settings. |
| 窄屏 / Narrow layout | Web 390 × 780 下字族输入框宽度断言从失败到通过，样例标签与按钮通过命中测试。Windows 窗口请求宽度 460，截图实际为 666 × 800。Web input and preview hit tests pass. Native screenshots reflect the minimum window size. |
| 控制台 / Console | 旧版请求 22 后仍为 Consolas 8 × 16。新版回读 11 × 22，重置及退出后均恢复 8 × 16。ConPTY 同时提示由宿主控制。Only the classic console applied the change. Both reset and exit restored the baseline. |

字族测试使用缺失字体 `Missing 字体 QA`，只确认请求与回退链。浏览器日志在配对前有一次未授权连接和 NSH Tokens 警告，旧版也出现。配对后验证了实际请求。测试用 TUI 进程退出时未发送 WebSocket 关闭帧，夹具单独记录传输结束。

The missing-family test verifies the request and fallback list only. Both builds logged an unauthenticated connection before pairing and a Web NSH Tokens warning. The replay observed traffic after pairing. The TUI fixture records transport EOF on exit without a closing frame.

## 延迟 / Latency

每端每项预热 5 次，保留 30 次，单位为毫秒，表格各单元为中位数 / 第 95 百分位（第 29 个有序值）。先旧后新各用自身 Gateway，再固定新版 Gateway 反序复测。每轮原生和 Web 串行运行。四次回放共 960 个正式样本、160 个预热样本，错误均为 0。

Each cell gives median / p95 in ms (29th sorted value), with five warmups and 30 samples per surface and operation. The first pair ran old then new with matching servers. The second ran new then old with the same new server. Native and Web ran serially. All 960 measured observations and 160 warmups completed without errors.

| 指标 / Metric | 旧 / Old | 新 / New | 固定服务旧 / Fixed old | 固定服务新 / Fixed new |
| --- | ---: | ---: | ---: | ---: |
| desktop preference_read | 0.377 / 2.074 | 0.301 / 0.455 | 0.328 / 1.701 | 0.307 / 1.257 |
| desktop theme_switch | 78.958 / 101.044 | 77.912 / 101.315 | 69.806 / 89.951 | 73.176 / 104.170 |
| desktop paint | 377.723 / 492.060 | 303.476 / 372.039 | 321.832 / 614.254 | 314.624 / 422.265 |
| desktop durable_save | 65.786 / 89.135 | 61.193 / 73.098 | 63.083 / 239.005 | 62.030 / 67.702 |
| web preference_read | 4.453 / 39.185 | 9.539 / 49.540 | 4.806 / 17.423 | 5.183 / 22.224 |
| web theme_switch | 155.622 / 1019.195 | 198.259 / 981.515 | 139.529 / 248.214 | 190.162 / 404.358 |
| web paint | 182.494 / 389.431 | 215.142 / 1147.726 | 172.419 / 267.024 | 209.501 / 365.210 |
| web durable_save | 164.138 / 1016.490 | 175.146 / 920.453 | 150.174 / 300.777 | 166.470 / 339.029 |

原生读取包含文件解析，切换等待 UI Automation 选中，绘制检查截图亮度，保存等到文件可读。Web 读取含 Playwright 往返，切换等待选中，绘制再等两次动画帧回调，保存等到存储可读。这些是端到端代理指标，各项单独触发，不能相加。未测断电持久性。两组中原生绘制中位数下降，Web 的四项中位数上升。样本不支持 100 倍加速。新增跨端命令和控制台回读在旧版无对应操作。

Native reads parse a file, switches wait for UI Automation selection, paint checks screenshot luminance and saves wait for readable storage. Web reads include Playwright round trips, switches wait for selection, paint adds two animation frames and saves wait for readable storage. These independent end-to-end proxies are not additive. Power-loss durability was not measured. Native paint medians decreased and all four Web medians increased in both pairs. No 100× speedup was demonstrated. Cross-target commands and console readback have no equivalent baseline.

一次隔离实验仅从 Web 工件去掉保存中的提示。与未改动的同版对照，切换中位数为 153.224 与 156.485 ms，保存为 160.214 与 143.004 ms，绘制 p95 为 1379.600 与 374.662 ms。结果方向不一致，未将该实验改动带入产品。现有数据不能确定 Web 变慢的原因。

A throwaway Web bundle omitted the pending-save notice. Against the unmodified build, median switch was 153.224 vs 156.485 ms, median save 160.214 vs 143.004 ms and p95 paint 1379.600 vs 374.662 ms. The mixed result does not establish a root cause. The product retains the notice.

## 范围与复现 / Scope and reproduction

- 在 `dc13659a00..f01e54e572` 对 `interfaces`、`shared` 和 `desktop` 的 39 个变更文件计数，含测试和构建清单。Git 对象中换行数 44,500 → 47,422，新增 3,753、删除 831，未减半。原 TUI 调色板读取迁入共享 Rust，Panel 设置和命令复用同一偏好模型。 / Across the same 39 changed paths including tests and manifests, tracked lines rose from 44,500 to 47,422 (+3,753 / −831). The code was not halved. TUI palette loading moved into shared Rust. Panel settings and commands share the preference model.
- Rust 共享偏好 34 项通过、1 项忽略，原生存储 7 项，TUI 650 项和集成 8 项通过、2 项忽略。Panel Rust 30 项、原生外观宿主 2 项、Web 宿主 54 项、TSX 外观 15 项和回放夹具 Python 10 项、Node 2 项通过。 / Passed 34 shared preference tests (one ignored), 7 store, 650 TUI plus 8 integration (two ignored), 30 Rust Panel, 2 native appearance, 54 Web host, 15 targeted TSX, 10 Python and 2 Node driver tests.
- 中间版本 `bfb6d5af5b` 的 Panel 全套测试为 705/711。外观与 Agent 设置用例后续单独通过。最终复测的 Gateway 记忆、桌面会话选项和两项输入框菜单仍失败，逐项对照基线，失败断言一致。未取得最终分支全套通过的证据。 / An intermediate full Panel run passed 705/711. The appearance and Agent settings cases passed targeted reruns. Four targeted reruns failed with the same assertions as the baseline (Gateway memory, desktop session options and two composer menu cases). There is no final full-suite pass.

[运行说明 / Driver usage](../../../qa/nsh_prefs/README.md) · [控制台 / Console](../../../qa/nsh_prefs/console_font.py) · [Web](../../../qa/nsh_prefs/web-prefs.cjs) · [Windows](../../../qa/nsh_prefs/windows-settings.py)

本地证据位于工作树 `.superpowers/appearance/`。每份报告含实际工件的 SHA-256。新版功能验证与两轮性能测试共用的 111 个文件哈希一致。复测旧版仅替换 Gateway。 / Local evidence under `.superpowers/appearance/` includes SHA-256 manifests. All 111 shared files matched across verification and both new-build measurements. Only the Gateway changed in the repeated baseline.

| 证据 / Evidence | 本地相对路径 / Local relative path |
| --- | --- |
| 两轮原始数据 / Raw measurements | `{base-remote4,bench-final,fixed-new,fixed-old}/report.json` |
| 功能、截图与传输 / Functional replay, screenshots and transports | `verify-final/report.json`, `verify-final/{desktop,web}/`, `base-test1/desktop/gateway.log` |
| 控制台与退出 / Console and exit | `{console-old,console-new}/console.json`, `console-new/outcomes.json` |
| 测试和实验 / Tests and experiment | `fresh-core.log`, `prior-four.log`, `review-full.log`, `host-final.log`, `header-green.log`, `{patch1,normal1}/web/web-report.json` |
