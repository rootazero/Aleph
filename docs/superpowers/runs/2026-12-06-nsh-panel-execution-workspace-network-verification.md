# NSH 执行、工作区和网络设置验收 / NSH Execution, Workspaces, and Network verification

基线为 `67030cb137`，历史行为参考 `4cc118298`。实测使用 Apple M3 Max、macOS 27.2.1、Rust 1.99.1 与 Chrome `158.0.8127.108`。桌面使用启用 `tsx-panel` 的原生 Shell 和真实 Desktop IPC。Web 使用打包的 NSH Panel 及真实 Gateway，TLS 用例分别经过 Gateway 自带 TLS 和 HTTPS 反向代理。所有写入使用独立测试目录。 / The baseline is `67030cb137` and the historical behavior reference is `4cc118298`. Measurements ran on an Apple M3 Max with macOS 27.2.1, Rust 1.99.1, and Chrome `158.0.8127.108`. Desktop used the native Shell built with `tsx-panel` and real Desktop IPC. Web used the packaged NSH Panel and a real Gateway through native TLS and an HTTPS reverse proxy. All writes used disposable fixture directories.

## 前后对照 / Before and after

| 验收项 / Check | 基线 / Baseline | 恢复后 / Restored |
| --- | ---: | ---: |
| 桌面设置进入后读取执行限制所需的额外点击 / Extra native clicks to read execution limits | 1 | 0 |
| 桌面设置进入后读取集群节点所需的额外点击 / Extra native clicks to read cluster nodes | 1 | 0 |
| 桌面 1280 px 工作区列表与详情 / Native workspace roster and detail at 1280 px | 纵向堆叠 / Stacked | 并排 / Side by side |
| 桌面 520 px 集群节点 / Native cluster nodes at 520 px | 隐藏 / Hidden | 可查看 / Visible |
| Web 进入执行页面至字段可读，中位数 / Web Execution route-to-data median | 58.002 ms | 31.028 ms |
| Web 进入执行页面至字段可读，p95 / Web Execution route-to-data p95 | 87.264 ms | 43.224 ms |
| Web 触发读取至字段可读，中位数 / Web Execution read-trigger-to-data median | 51.478 ms | 31.028 ms |
| Web 触发读取至字段可读，p95 / Web Execution read-trigger-to-data p95 | 80.476 ms | 43.224 ms |
| 每次进入执行页面的 `execution_config.get` / reads per visit | 1 | 1 |
| 执行设置加载后 3 秒内新增 RPC / Further RPCs in three seconds of idle | 0 | 0 |
| `GatewayExecution.tsx`、`GatewayWorkspaces.tsx`、`GatewayNetwork.tsx` 实体行数 / Physical lines in the three page files | 101 + 204 + 141 = 446 | 137 + 330 + 270 = 737 |

Web 的执行读数来自同机、同一 Chrome 版本、相同 390 × 844 视口下的 5 次预热和 30 次测量。基线脚本进入页面后立即点击 `Configure execution limits`，其人工等待时间为零。触发计时以该点击或恢复后的页面进入为起点。采用同一 Core 构建的配对测量。行数使用 `wc -l`，范围是表中三页。共享 `Settings.tsx`、`SettingsControls.tsx` 和 `settingsSections.ts` 合计 355 行，前后相同。 / Web execution timings use five warmups and 30 measurements per build on the same machine, Chrome version, and 390 × 844 viewport. The baseline script clicks `Configure execution limits` immediately after opening the route, with zero human delay. Trigger timing starts at that click or, for the restored build, at route entry. The paired runs used the same Core build. Line counts use `wc -l` for the three listed pages. Shared `Settings.tsx`, `SettingsControls.tsx`, and `settingsSections.ts` total 355 lines in both builds.

## 实机验收 / Real-host checks

| 环境 / Environment | 验证内容 / Observations |
| --- | --- |
| 原生 Desktop IPC，1280 × 830 与 520 × 830 / Native Desktop IPC at 1280 × 830 and 520 × 830 | 执行超时写入 125 秒并落盘。第二客户端更新工作区描述后，原生界面显示冲突并可选择 Core 当前值。第二客户端归档后原生界面可恢复并回读。真实测试节点上线、断开时列表刷新。 / The 125-second timeout persisted. A second-client description edit raised a conflict and the native UI accepted the current Core value. An externally archived workspace could be restored and read back. A real fixture worker joined and disconnected, with roster refreshes. |
| Chrome，390 与 1100 px，Gateway TLS 与 HTTPS 反向代理 / Chrome at 390 and 1100 px with native TLS and an HTTPS reverse proxy | 工作区创建、更新、归档、恢复及成员拒绝。集群登记、剪贴板命令、取消与确认注销、刷新回读及成员拒绝。POSIX 命令经 `/bin/sh` 解析验证。PowerShell 7.7.0 验证普通单引号与弯引号两组名称还原到原始参数。 / Workspace creation, editing, archive, restore, and member denial. Cluster enrollment, clipboard commands, cancellation and confirmation of deregistration, readback after reload, and member denial. POSIX arguments round-tripped through `/bin/sh`. PowerShell 7.7.0 reconstructed the original arguments for names containing straight and curly single quotes. |
| Chrome，当前 Core 构建 / Chrome with the current Core build | 执行设置进入即读、按字段提交、重启提示以及 TOML 验证。另一次测量中路由到数据中位数为 30.195 ms，p95 为 34.595 ms。 / Automatic execution read, field-specific submit, restart feedback, and TOML verification. A separate sample measured 30.195 ms median route-to-data and 34.595 ms p95. |

自动验证共通过 359 项 NSH、52 项 Web 宿主、111 项桌面宿主和 17 项 Core v1 事件及作用域测试。 / Automated checks passed 359 NSH, 52 Web host, 111 desktop host, and 17 Core v1 event and event-scope tests.

本地原始记录在此 worktree 的 `graphify-out/` 下：基线 `settings-baseline/web-execution-comparable/web-report.json`，配对实现 `settings-final/web-retry.4TqGG4/web-execution-comparable/web-report.json`，最新原生及 TLS `settings-final/acceptance.FCroQe/`，PowerShell 参数解析 `settings-final/pwsh.adzTfi/roundtrip.json`。全仓 Graphify 在提取结束后的聚类阶段消耗 90 多分钟后终止。相关子系统使用重新提取的 2,590 节点范围图验证。 / Local raw records are under `graphify-out/` in this worktree. The baseline report is `settings-baseline/web-execution-comparable/web-report.json`, the paired implementation report is `settings-final/web-retry.4TqGG4/web-execution-comparable/web-report.json`, the latest native and TLS results are in `settings-final/acceptance.FCroQe/`. PowerShell argument results are in `settings-final/pwsh.adzTfi/roundtrip.json`. The full-repository Graphify job was stopped after more than 90 minutes in clustering after extraction. A fresh, scoped 2,590-node graph verified the affected subsystems.

## 重放 / Replay

在有辅助功能权限的 macOS 登录桌面构建资产，分别提供服务器、Shell、Web 包和全新证据目录。`ALEPH_BROWSER_LIVE_CHROME_PATH` 可指定 Chrome 的实际可执行文件，`NODE_PATH` 指向包含 `@playwright/test` 的目录。 / Build the artifacts on a signed-in macOS desktop with Accessibility permission and supply the server, Shell, Web package, and new evidence directories. Set `ALEPH_BROWSER_LIVE_CHROME_PATH` to the Chrome executable if needed and `NODE_PATH` to a directory containing `@playwright/test`.

```sh
just panel-tsx-test panel-tsx-bundle panel-tsx-web
cargo build --locked --bin aleph-server
cargo build --locked -p aleph-nsh-shell --features tsx-panel
cargo test --locked -p aleph-nsh-shell --features tsx-panel
cargo test --locked --lib v1_topics_narrow_by_the_wire_frames_own_topic
cargo test --locked --lib gateway::event_scope::tests
swiftc -O qa/nsh_s2_shell/winlist.swift -o /tmp/nsh-settings-winlist
swiftc -O qa/nsh_s2_shell/session_restart_ax.swift -o /tmp/nsh-settings-ax
python3 qa/nsh_s2_shell/settings_native.py \
  --server "$SERVER" --shell "$SHELL_BIN" --winlist /tmp/nsh-settings-winlist \
  --ax /tmp/nsh-settings-ax --out "$EVIDENCE/desktop"
ALEPH_QA_EXECUTION_READ_SAMPLES=1 python3 qa/nsh_s2_shell/run.py \
  --server "$SERVER" --web "$WEB" --out "$EVIDENCE/execution" \
  --node-modules "$NODE_PATH" --web-only --preview-bookmarks --execution-settings
for setting in workspace network; do
  for transport in native proxy; do
    for width in 390 1100; do
      python3 qa/nsh_s2_shell/tls_query_handoff.py "$SERVER" "$WEB" \
        "$EVIDENCE/$setting-$transport-$width" "$transport" "$width" \
        --external-assets "--$setting-settings"
    done
  done
done
```

`WEB` 指向含 `index.html` 的包目录。复测基线时使用基线 TSX 构建产物，桌面脚本加 `--baseline`，Web 执行命令加 `ALEPH_QA_EXECUTION_LEGACY_CONFIGURE=1`。Web JSON 报告保留原始样本，桌面保存每个视口的原生辅助功能树和截图。 / `WEB` is the package directory containing `index.html`. To replay the baseline, use the baseline TSX artifacts, add `--baseline` for the native driver, and set `ALEPH_QA_EXECUTION_LEGACY_CONFIGURE=1` for Web Execution. Web JSON retains the raw timing samples. Desktop keeps the native accessibility tree and screenshot for each viewport.
