# Two-column shell and preferences receipt / 两栏外壳与个人偏好回执

Real-device check of the two-column TSX Panel and its personal preferences
(appearance, shortcuts, command palette) on macOS Desktop (NSH shell over
Desktop IPC) and in Chrome (Web v1), against one isolated Gateway.

在 macOS 真机上验证两栏 TSX Panel 与个人偏好（外观、快捷键、命令面板）：Desktop（NSH 外壳经 Desktop IPC）与 Chrome（Web v1）共用一个隔离 Gateway。

- `run.py`: starts the Gateway (S2 fixture: temporary HOME/ALEPH_HOME, random
  port, self-signed TLS), runs the Desktop phases, then the Chrome driver.
  Writes `report.json`, logs and screenshots into `--out`.
  - `edit`: opens the palette with mod+k and selects Open Capabilities. Opens
    Settings with mod+, then switches Dark → Glass and checks that the footer
    menu and Appearance still work and that Glass is saved. Sets Dark, Ocean,
    Round and Large for the restore phase.
  - `restored`: with density Cozy and overrides written while the shell is
    down (palette mod+j, scheme mod+2 which steals menu entry 2, reconnect
    mod+q which macOS reserves): mod+k does nothing, mod+j opens the palette,
    Settings shows the conflict and the reserved key.
  - `offline`: Gateway stopped; mod+, still opens Settings.
  - `chat`: Chat composer focused; letters typed under the input method stay
    in the field, mod+k still opens the palette (with Chat's "Stop reply").
- `web-prefs.cjs`: pairs; edits all five appearance axes and checks the root
  font size (20px for Large); reload restores them; palette filter + Return;
  rebinding, conflict, invalid text, reset; Settings with the Gateway stopped.
- Desktop uses the shared `qa/nsh_s2_shell/session_restart_ax.swift` helper
  to select the Appearance page and controls by accessibility label.
  / 桌面自动化按无障碍标签选中外观页和控件，验证深色切换到玻璃后仍可操作设置和页签，并读取保存值。
  桌面测试使用共享辅助程序，按无障碍标签选择外观页和控件。
- `evidence/`: the report files and downscaled screenshots of one run.

The desktop run asserts that the selected values were persisted. Its screenshots
record the restored layout, the command palette, offline Settings, and Chat
input. / 桌面测试断言选中的偏好已保存，并通过截图记录恢复后的布局、命令面板、
离线设置和聊天输入。

```sh
just panel-tsx-bundle panel-tsx-web
cargo build --locked --bin aleph-server
cargo build --locked -p aleph-nsh-shell --features tsx-panel
swiftc -O -o /tmp/winlist qa/nsh_s2_shell/winlist.swift
swiftc -O -o /tmp/prefs-ax qa/nsh_s2_shell/session_restart_ax.swift
python3 qa/nsh_prefs/run.py --server target/debug/aleph-server --shell target/debug/aleph-nsh-shell \
  --web "interfaces/panel/out-web/Aleph Panel" --winlist /tmp/winlist --ax /tmp/prefs-ax \
  --node-modules "$(git rev-parse --show-toplevel)/node_modules" --out /tmp/prefs-run
```

The terminal running it needs Accessibility (keystrokes, clicks) and Screen
Recording (window captures) permission. Do not touch the keyboard or mouse
while it runs.

运行它的终端需要“辅助功能”（按键、点击）与“屏幕录制”（窗口截图）权限；运行期间不要操作键鼠。

## Channels save comparison / 频道保存对比

`channels_save_compare.cjs` runs two published NSH Web packages in the same Chromium process against the same local Protocol v1 replay. It checks the selected Telegram instance and every RPC used to save and read back an edited field. It records 20 samples per build after four warmups, the package entry hashes, and wide, compact, dark/large-text, and Chinese screenshots. The latency includes the browser and the replay, so it does not measure a real Gateway, network transport, or third-party channel service.

`channels_save_compare.cjs` 在同一 Chromium 进程中运行两个 NSH Web 发布包，并使用同一套本地 Protocol v1 回放。它校验选中的 Telegram 实例，以及保存并回读字段时的每一次 RPC。每个版本预热 4 次后采集 20 个样本，同时记录包入口哈希和宽屏、窄屏、深色大字与中文截图。耗时覆盖浏览器和回放环节，真实 Gateway、网络传输和第三方频道服务的性能需单独验证。

Linux, NSH 0.8.0 and Chromium 158.0.8127.18. The candidate saved through `config.patch` and read back through `config.get`. The baseline also refreshed instance status and both pairing lists. / Linux、NSH 0.8.0、Chromium 158.0.8127.18。候选版调用 `config.patch` 保存并通过 `config.get` 回读，基线还会刷新实例状态和两份配对列表。

| Metric / 指标 | `169fc17c1` | `8a02e368d` |
|---|---:|---:|
| Scoped RPCs per save / 每次保存的相关 RPC 数 | 5 | 2 |
| Click-to-readback median / 点击至回读中位数 | 85.08 ms | 87.23 ms |
| Click-to-readback p95 / 点击至回读 p95 | 102.83 ms | 115.81 ms |

In the candidate’s dark theme, the setup guide, Add instance, and username value each measured 18.97:1 against their local surface. The large text preference still applied at 20 px on the Channels route. / 候选版深色主题下，配置指南、添加实例和用户名输入值相对各自背景的文字对比度均为 18.97:1。频道页保留大字号设置，根字号为 20 px。

在两个检出目录分别运行 `bash scripts/nsh_web_package.sh`，再传入生成的包路径。 / Run `bash scripts/nsh_web_package.sh` in each checkout first, then pass the two resulting package paths.

```sh
NODE_PATH=/path/to/node_modules node qa/nsh_prefs/channels_save_compare.cjs \
  "/path/to/baseline/interfaces/panel/out-web/Aleph Panel" \
  "interfaces/panel/out-web/Aleph Panel" /tmp/channels-save-comparison
```
