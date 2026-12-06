# NSH Browser settings verification / NSH 浏览器设置验收

## Builds and measurement / 构建与测量

历史交互参照为 `4cc118298` 的 `interfaces/webchat/src/platform/wide/views/settings/browser.rs`。改动前的实测基线为 `e00507d76`。两版使用同一台 arm64 Mac（Mac15,10，macOS 27.2.1）、NSH 0.8.0 (`9a8afff`)、Rust 1.99.1 及 `wasm-bindgen` 0.2.129。Gateway 和原生 Shell 使用相同的 Cargo dev 配置（关闭增量编译和调试信息）。每次验收使用独立的 Gateway 数据目录。 / The interaction reference is `interfaces/webchat/src/platform/wide/views/settings/browser.rs` at `4cc118298`. The measured baseline is `e00507d76`. Both builds used the same arm64 Mac (Mac15,10, macOS 27.2.1), NSH 0.8.0 (`9a8afff`), Rust 1.99.1 and `wasm-bindgen` 0.2.129. The Gateway and native shell used matching Cargo dev settings with incremental compilation and debug information disabled. Each run used an isolated Gateway data directory.

每端在已连接的 Panel 内重复进入 Browser 设置及修改导航超时 12 次。页面读取耗时从切换页签开始，直到导航超时控件可见且收到运行时清单。保存耗时从提交动作开始，到收到 Gateway 回执；RPC 往返耗时从观察到请求帧到响应帧。请求字节数只计算紧凑 JSON 的 `params`。 / Each host navigated to Browser settings and edited the navigation timeout 12 times in an already connected Panel. Load timing starts at navigation and ends once the navigation timeout is visible and runtime inventory has replied. Save timing starts at the submit action and ends at the Gateway reply. RPC round-trip timing measures observed request to response frames. The payload byte count covers compact JSON `params`.

## Timing / 耗时

中位数，括号内为采样最小值至最大值。页面和提交耗时包含宿主自动化动作，RPC 往返不包含该动作。 / Medians with observed minimum and maximum in parentheses. Page and submit timings include host automation. RPC round trips begin at the request frame.

| 宿主、版本 / Host and build | 加载 / Load (ms) | 提交 / Submit (ms) | RPC 往返 / RPC round trip (ms) | 请求参数 / Params (B) |
| --- | ---: | ---: | ---: | ---: |
| Desktop IPC · baseline | 162.51 (157.21–205.17) | 67.95 (60.62–102.88) | 16.08 (11.32–35.16) | 324 |
| Desktop IPC · restored | 146.93 (141.13–169.13) | 134.69 (125.13–149.15) | 11.53 (11.07–20.04) | 33 |
| Native TLS 1100 · baseline | 53.30 (49.97–67.43) | 38.33 (37.21–53.29) | 14.63 (14.27–22.42) | 324 |
| Native TLS 1100 · restored | 28.59 (26.69–37.19) | 13.27 (12.38–21.15) | 10.49 (9.48–17.73) | 33 |

桌面加载和 RPC 往返的中位数分别下降 9.6% 和 28.3%。桌面提交中位数从 67.95 ms 增至 134.69 ms。基线用 AXPress 点击保存，新版用 AppleScript 发送 Tab 触发失焦，两个提交计时均包含各自的宿主输入开销。 / Desktop median load and RPC round-trip times fell by 9.6% and 28.3%. Desktop median submit time increased from 67.95 ms to 134.69 ms. The baseline uses AXPress on Save and the restored build sends Tab through AppleScript to commit on blur. Both submit timings include their respective host input overhead.

Web 的中位加载、提交和 RPC 往返耗时分别下降 46.4%、65.4% 和 28.3%。相同修改的请求参数减少 89.8%。每次打开仍发送一次配置读取和一次运行时清单查询，每次有效编辑发送一次更新。 / On Web, median load, submit and RPC round-trip times fell by 46.4%, 65.4% and 28.3%. The same edit used 89.8% fewer request parameter bytes. Each visit still sends one configuration read and one runtime inventory query, and each valid edit sends one update.

| 生产源码物理行数 / Physical production source lines | 基线 / Baseline | 恢复后 / Restored |
| --- | ---: | ---: |
| `interfaces/panel/shell/GatewayBrowser.tsx` | 174 | 305 |
| `src/gateway/handlers/browser_config.rs`（测试块之前 / before test module） | 474 | 574 |

行数包括恢复的分组控件、保存状态与复核，以及旧客户端兼容和局部更新校验。 / The counts include the restored grouped controls, save status and readback, legacy client compatibility, and partial update validation.

## Functional checks / 功能验证

| 验收 / Check | 结果 / Result |
| --- | --- |
| NSH 类型检查、全量 Panel 套件 / NSH type check and full Panel suite | 通过，298/298 / Passed, 298/298 |
| Core 浏览器配置测试 / Core Browser configuration tests | 24/24 |
| 真实 NSH 原生窗口和 Desktop IPC / Real NSH native window and Desktop IPC | 1180 × 800 窗口中完成 12 轮计时，验证无效值拦截、43 秒落盘、重进回读和策略保留。回执为 `live` / 12 timed iterations in an 1180 × 800 window verified invalid input rejection, persistence of 43 seconds, readback on reopening and preservation of policies. The receipt was `live` |
| 真实 Gateway 与 NSH Web / Real Gateway and NSH Web | 原生 TLS 和反向代理 TLS 各通过 390、1100 px 两种宽度 / Native and reverse-proxy TLS each passed at 390 and 1100 px |
| 真实旧客户端兼容 / Real legacy client compatibility | 基线 Web 客户端向新版 Gateway 发出全量更新，成功持久化并回读 / Baseline Web client sent a full update to the restored Gateway, persisted it, and read it back |

四组 Web 场景均验证了无效导航超时不会发出更新，43 秒成功落盘并在重新打开页面后回读，域名列表按行修剪且可清空，无关策略保持原值。Gateway 回执均为 `live`，成员会话的配置读取与更新都遭拒绝。1100 px 原生 TLS 场景进一步逐项操作全部 11 个可写字段。 / All four Web cases verified that invalid navigation timeouts emit no update, 43 seconds persist and survive reopening, domain lists trim lines and support clearing, and unrelated policy values survive the edits. The Gateway reported `live` and denied both configuration reads and writes for a member session. Native TLS at 1100 px additionally exercised all 11 writable fields.

额外运行 RPC 方法清单测试，1 通过、4 失败。用基线 `e00507d76` 的扫描器和生产源码复现了相同四项失败：两处动态注册无法分类、六个清单方法缺少注册，以及 `capabilities.desktop.` 权限前缀未匹配。 / The additional RPC method census had one pass and four failures. The same four failures reproduced with the scanner and production source from baseline `e00507d76`: two unclassified dynamic registrations, six census entries without registrations, and the unmatched `capabilities.desktop.` authorization prefix.

本次原始收据保存在 `/tmp/aleph-browser-settings.7PiMxX`。桌面基线为 `desktop-before-2/desktop.json`，新版为 `desktop-after/desktop.json`，同目录含无障碍树和截图。Web 基线为 `web-before-native-1100/report.json`，新版为 `web-final-{native,proxy}-{390,1100}/report.json`。 / Raw receipts for this run are in `/tmp/aleph-browser-settings.7PiMxX`. Desktop receipts are `desktop-before-2/desktop.json` and `desktop-after/desktop.json`, with accessibility trees and screenshots alongside. The measured Web baseline is `web-before-native-1100/report.json` and the restored reports are `web-final-{native,proxy}-{390,1100}/report.json`.

## Reproduction / 复现

以匹配版本的 `wasm-bindgen` 构建 Web 包。桌面包嵌入相同检出的 Panel bundle，Web 由真实 Gateway 服务。 / Build the Web package with the matching `wasm-bindgen`. The native shell embeds the Panel bundle from the same checkout and the real Gateway serves the Web package.

```sh
just panel-tsx-bundle
just panel-tsx-web
CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 cargo build --locked \
  -p alephcore -p aleph-nsh-shell --features tsx-panel --bin aleph-server --bin aleph-nsh-shell
```

使用已解锁的 macOS 会话，以及现有 NSH QA 的 Swift 无障碍和窗口工具。Web 场景需要可解析的 `@playwright/test` 和 Playwright Chromium。基线运行额外开启 `--baseline` 或 `--browser-baseline`，用于执行旧的手动读取和保存。TLS 场景在 `native`、`proxy` 以及 `390`、`1100` 上交叉运行。 / Use an unlocked macOS session and the existing NSH QA Swift accessibility and window helpers. The Web scenario needs a resolvable `@playwright/test` and Playwright Chromium. Pass `--baseline` or `--browser-baseline` for the old manual load and save flow. Run the TLS scenarios across `native` and `proxy` at `390` and `1100`.

```sh
swiftc qa/nsh_s2_shell/session_restart_ax.swift -o "$ax"
swiftc qa/nsh_s2_shell/winlist.swift -o "$winlist"
python3 qa/nsh_s2_shell/browser_settings_desktop.py \
  --server "$gateway" --shell "$shell" --web "$web" --ax "$ax" --winlist "$winlist" \
  --out "$desktop_receipts" --samples 12
python3 qa/nsh_s2_shell/tls_query_handoff.py \
  "$gateway" "$web" "$web_receipts" native 1100 \
  --external-assets --browser-settings --browser-samples 12
```
