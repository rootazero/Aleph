# Desktop 与 TUI 独立外观实测 / Independent appearance replay

[设计 / Design](../specs/2026-12-14-independent-appearance-design.md) · [计划 / Plan](../plans/2026-12-14-independent-appearance.md) · [命令 / Commands](../../reference/TUI_THEMES.md) · [回放驱动 / Driver](../../../qa/nsh_prefs/appearance.py)

> 本文记录合并前的分支实测。合并后以[当前外观说明](../../reference/DESKTOP_SHELL.md#panel-appearance)为准。字号使用磅，远程原生客户端仅可修改自身类型的偏好。复现本文的旧协议请使用提交 `691ea8f53e` 的脚本和对应产物。 / These measurements predate integration. The [current appearance contract](../../reference/DESKTOP_SHELL.md#panel-appearance) uses points and limits remote native clients to their own surface. For the original protocol, use the scripts at `691ea8f53e` with matching artifacts.

## 环境和范围 / Environment and scope

在 Windows 11 10.0.28000 上对照 `dc13659a00` 与交付版本 `ea7725e4f8`，另保留中间版本 `f01e54e572` 的测量。旧版在仅增加设计和计划的 `926dab1049` 构建。两次均使用 debug Rust 二进制和打包的 Web 资源，NSH 0.8.0，Chromium 159.0.8154.6，Node 26.13.1，Python 3.14.7。各客户端使用独立资料目录，只有原生 Panel 和配对的 TUI 使用同一临时 Aleph 主目录。TUI 连接测试用回环 WebSocket，两个 Panel 各连接真实 Gateway。

Compared `dc13659a00` (built at docs-only `926dab1049`) and `ea7725e4f8` (delivery), retaining measurements from `f01e54e572` (intermediate), on Windows 11 10.0.28000 with debug binaries, packaged Web assets, NSH 0.8.0, Chromium 159.0.8154.6, Node 26.13.1 and Python 3.14.7. Both Panels connect to real isolated Gateways. Only the native client and its TUI peer share a temporary Aleph home. The TUI connects to a loopback WebSocket fixture.

Windows 启动 Desktop IPC 返回 `Desktop IPC is unavailable on this platform`。[传输实现](../../../shared/client/src/local_ipc.rs) 仅在 Unix 启用。原生窗口使用 Windows Remote 回环连接，浏览器使用 Gateway Web v1。Windows 的两项结果均不能证明 Unix Desktop IPC 工作正常。

Desktop IPC returned `Desktop IPC is unavailable on this platform`. The [transport](../../../shared/client/src/local_ipc.rs) enables IPC on Unix. This run covers Windows native Remote over loopback and Gateway Web v1. Unix Desktop IPC remains unverified.

## 参考实现与取舍 / Reference comparison

| 参考 / Reference | 既有行为 / Starting point | Aleph 的改动 / Change |
| --- | --- | --- |
| Pi、awesome-pi-themes | Pi 分离主题校验与保存，主题包分发配色数据。Aleph 的社区调色板加载器原属 TUI。Pi validates themes separately from persistence. Aleph loaded community palettes in the TUI. | 将调色板解析移入共享 Rust，让原生 Panel 和 TUI 使用同一份校验逻辑。Shared Rust now validates palettes for both native clients. |
| pi-cc-extensions | 字形降级能维持可读性，无法改变终端宿主的字体权限。Glyph fallback preserves readability within host limits. | 经典控制台回读字体。其他宿主显示配置指引。The classic console checks the applied font. Other hosts show profile guidance. |
| NSH examples | 上游检出为 0.9.0，Aleph 锁定 0.8.0。原有 Panel 与内嵌终端各有偏好。The reference uses 0.9.0. Aleph pins 0.8.0 and already separates Panel and embedded terminal preferences. | 复用设置页和原生、Web 宿主，保持内嵌终端独立。Reuse Panel settings and the native and Web hosts. Embedded terminal settings remain separate. |

## 功能证据 / Functional evidence

| 检查 / Check | 实测 / Observation |
| --- | --- |
| 原生 → TUI / Native → TUI | Panel 输入 `/config theme tui jade`，已运行的 ConPTY 客户端显示 `Theme: jade · applied`。The running peer confirmed Jade. |
| TUI → 原生 / TUI → native | TUI 输入 `/config font desktop size 19`，Panel 字号框同步显示 19。The Panel input updated to 19. |
| 重启与隔离 / Restart and isolation | 原生重启和 Web 刷新后偏好一致，重置桌面字体保留 Jade。原生、Web 和 TUI 的 `chat.send` 均为 0。Both saved states survived reload, Desktop reset preserved Jade and no client dispatched a chat message. |
| 预览 / Preview | 默认、大号、自定义 23 对应的原生样例文本框高度为 32、40、46 物理像素。Web 样例文字计算字号为 12、15、17.28 CSS px。Native sample text bounds and Web computed sizes grow across the three settings. |
| 窄屏 / Narrow layout | Web 390 × 780 下字族输入框宽度断言从失败到通过，样例标签与按钮通过命中测试。Windows 窗口请求宽度 460，截图实际为 666 × 800。Web input and preview hit tests pass. Native screenshots reflect the minimum window size. |
| 首次导入 / Initial import | 原生 Panel 连续三次启动，前两次分别保留损坏和未知版本原文。第三次导入修复后的 `Migration QA` 字族和深色模式。同一会话的模拟宿主测试中，两种无效输入的修复前写入次数各从 2 降至 0，修复后各导入 1 次。Three native launches preserved both invalid inputs and then imported the repaired preferences. Same-session retry used a simulated host. |
| 社区主题 / Community palette | 旧版在文件修复后重提相同名称仍未生效。修复后，运行中的 ConPTY 客户端应用了 `example`。After file repair, a repeat submission of the saved name now applies the theme without restarting the TUI. |
| 控制台 / Console | 旧版请求 22 后仍为 Consolas 8 × 16。新版回读 11 × 22，重置及退出后均恢复 8 × 16。ConPTY 同时提示由宿主控制。Only the classic console applied the change. Both reset and exit restored the baseline. |

字族测试使用缺失字体 `Missing 字体 QA`，只确认请求与回退链。浏览器日志在配对前有一次未授权连接和 NSH Tokens 警告，旧版也出现。配对后验证了实际请求。测试用 TUI 进程退出时未发送 WebSocket 关闭帧，夹具单独记录传输结束。

The missing-family test verifies the request and fallback list only. Both builds logged an unauthenticated connection before pairing and a Web NSH Tokens warning. The replay observed traffic after pairing. The TUI fixture records transport EOF on exit without a closing frame.

## 交付版延迟 / Delivery latency

固定同一个 Gateway，先测交付版，再测基线。原生与 Web 串行。每端每项预热 5 次，再测 30 次。480 个正式样本和 80 个预热样本均无错误。下表为毫秒中位数和第 95 百分位，后者取有序样本的第 29 项。

The same Gateway served the delivery build first and the baseline second. Native and Web ran serially. Five warmups and 30 samples per operation and surface yielded 480 measured observations and 80 warmups with no errors. Cells give median / p95 in ms, using the 29th sorted sample for p95.

| 指标 / Metric | 基线 / Baseline | 交付版 / Delivery |
| --- | ---: | ---: |
| desktop preference_read | 0.351 / 1.738 | 0.348 / 1.410 |
| desktop theme_switch | 80.109 / 90.694 | 80.843 / 103.485 |
| desktop paint | 362.679 / 472.560 | 365.507 / 462.805 |
| desktop durable_save | 65.510 / 82.530 | 65.382 / 75.447 |
| web preference_read | 7.218 / 28.940 | 7.076 / 67.536 |
| web theme_switch | 168.077 / 373.224 | 161.252 / 772.687 |
| web paint | 226.316 / 322.578 | 189.423 / 547.058 |
| web durable_save | 168.492 / 344.382 | 151.942 / 1010.004 |

原生四项中位数与基线相差均不到 3 毫秒。Web 四项中位数下降，但第 95 百分位全部上升。与中间版本的结果方向不一致，不能认定 Web 稳定提速，也没有达到 100 倍加速的证据。

Native medians were within 3 ms of baseline. All four Web medians fell while all four Web p95 values rose. Results differ across runs, so the data do not establish a consistent Web speedup or a 100× gain.

## 中间版本延迟 / Intermediate latency (`f01e54e572`)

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

原生读取包含文件解析，切换等待 UI Automation 选中，绘制检查截图亮度，保存等到文件可读。Web 读取含 Playwright 往返，切换等待选中，绘制再等两次动画帧回调，保存等到存储可读。这些是端到端代理指标，各项单独触发，不能相加。未测断电持久性。中间版本的两组中原生绘制中位数下降，Web 的四项中位数上升。样本不支持 100 倍加速。新增跨端命令和控制台回读在旧版无对应操作。

Native reads parse a file, switches wait for UI Automation selection, paint checks screenshot luminance and saves wait for readable storage. Web reads include Playwright round trips, switches wait for selection, paint adds two animation frames and saves wait for readable storage. These independent end-to-end proxies are not additive. Power-loss durability was not measured. Native paint medians decreased and all four Web medians increased in both intermediate pairs. No 100× speedup was demonstrated. Cross-target commands and console readback have no equivalent baseline.

一次隔离实验仅从 Web 工件去掉保存中的提示。与未改动的同版对照，切换中位数为 153.224 与 156.485 ms，保存为 160.214 与 143.004 ms，绘制 p95 为 1379.600 与 374.662 ms。结果方向不一致，未将该实验改动带入产品。现有数据不能确定 Web 变慢的原因。

A throwaway Web bundle omitted the pending-save notice. Against the unmodified build, median switch was 153.224 vs 156.485 ms, median save 160.214 vs 143.004 ms and p95 paint 1379.600 vs 374.662 ms. The mixed result does not establish a root cause. The product retains the notice.

## 范围与复现 / Scope and reproduction

- 在 `dc13659a00..ea7725e4f8` 对 `interfaces`、`shared` 和 `desktop` 的 39 个变更文件计数，含测试和构建清单。Git 对象中换行数 44,500 → 47,554，新增 3,887、删除 833，未减半。原 TUI 调色板读取迁入共享 Rust，Panel 设置和命令复用同一偏好模型。 / Across the same 39 changed paths including tests and manifests, tracked lines rose from 44,500 to 47,554 (+3,887 / −833). The code was not halved. TUI palette loading moved into shared Rust. Panel settings and commands share the preference model.
- Rust 共享偏好 34 项通过、1 项忽略，原生存储 7 项，TUI 652 项和集成 8 项通过、2 项忽略。Panel Rust 30 项、原生外观宿主 3 项、Web 宿主 54 项、TSX 外观 17 项和回放夹具 Python 10 项、Node 2 项通过。 / Passed 34 shared preference tests (one ignored), 7 store, 652 TUI plus 8 integration (two ignored), 30 Rust Panel, 3 native appearance, 54 Web host, 17 targeted TSX, 10 Python and 2 Node driver tests.
- 中间版本 `bfb6d5af5b` 的 Panel 全套测试为 705/711。外观与 Agent 设置用例后续单独通过。最终复测的 Gateway 记忆、桌面会话选项和两项输入框菜单仍失败，逐项对照基线，失败断言一致。未取得最终分支全套通过的证据。 / An intermediate full Panel run passed 705/711. The appearance and Agent settings cases passed targeted reruns. Four targeted reruns failed with the same assertions as the baseline (Gateway memory, desktop session options and two composer menu cases). There is no final full-suite pass.

[运行说明 / Driver usage](../../../qa/nsh_prefs/README.md) · [控制台 / Console](../../../qa/nsh_prefs/console_font.py) · [Web](../../../qa/nsh_prefs/web-prefs.cjs) · [Windows](../../../qa/nsh_prefs/windows-settings.py)

本地证据位于工作树 `.superpowers/appearance/`。每份报告含实际工件的 SHA-256。交付版功能验证与性能测试共用的 111 个文件哈希一致。基线复测仅替换 Gateway。 / Local evidence under `.superpowers/appearance/` includes SHA-256 manifests. All 111 common files matched between delivery verification and benchmarking. Only the Gateway changed in the repeated baseline.

| 证据 / Evidence | 本地相对路径 / Local relative path |
| --- | --- |
| 交付版及基线 / Delivery and baseline | `bench-last/report.json`, `pair-last/report.json` |
| 中间版本对照 / Intermediate comparisons | `{base-remote4,bench-final,fixed-new,fixed-old}/report.json` |
| 功能、截图与传输 / Functional replay, screenshots and transports | `verify-last/report.json`, `verify-last/{desktop,web}/`, `base-test1/desktop/gateway.log` |
| 控制台与退出 / Console and exit | `{console-old,console-last}/console.json`, `console-last/outcomes.json` |
| 迁移与重试 / Import and retry | `mig-pair1.log`, `mig-last.log`, `fix-panel-retry.log`, `fix-host-green.log`, `recover-c.log`, `last-tui.log` |
| 测试和实验 / Tests and experiment | `last-core.log`, `prior-four.log`, `review-full.log`, `host-final.log`, `mig-panel-green.log`, `{patch1,normal1}/web/web-report.json` |
