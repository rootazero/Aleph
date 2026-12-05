# Two-column shell and preferences receipt / 两栏外壳与个人偏好回执

For the four restored Settings pages, run `windows-settings.py` against Windows Remote or the packaged Chrome Panel. The runbook includes paired navigation samples, feature checks, and commands. / 四个恢复后的设置页用 `windows-settings.py` 在 Windows Remote 或打包 Chrome Panel 复测。验收记录包含成对导航样本、功能检查和命令。[运行记录 / Runbook](../../docs/superpowers/runs/2026-12-05-nsh-panel-settings-restoration-verification.md)

Real-device check of the two-column TSX Panel and its personal preferences
(appearance, shortcuts, filter focus) on macOS Desktop (NSH shell over
Desktop IPC) and in Chrome (Web v1), against one isolated Gateway.

在 macOS 真机上验证两栏 TSX Panel 与个人偏好（外观、快捷键、过滤框焦点）：Desktop（NSH 外壳经 Desktop IPC）与 Chrome（Web v1）共用一个隔离 Gateway。

- `run.py`: starts the Gateway (S2 fixture: temporary HOME/ALEPH_HOME, random
  port, self-signed TLS), runs the Desktop phases, then the Chrome driver.
  Writes `report.json`, logs and screenshots into `--out`.
  - `edit` opens Settings with `mod+,`, focuses the filter with `mod+k`,
    and opens Appearance. It checks that the footer menu and Settings work
    after switching to Glass, then saves Dark, Ocean, Round and Large.
  - `restored` captures the restored density and the focus shortcut rebound to `mod+j`.
  - `offline` opens Settings with `mod+,` after the Gateway stops.
  - `chat` captures keyboard input in the focused composer.
- `web-prefs.cjs` pairs, checks appearance edits and reload, Settings filtering,
  shortcut rebinding, conflicts, invalid keys, reset, and offline Settings.
  / Web 回放覆盖配对、外观修改和重载、设置过滤、快捷键改绑与冲突、无效键、重置和离线设置。
- Desktop uses the shared `qa/nsh_s2_shell/session_restart_ax.swift` helper
  to select the Appearance page and controls by accessibility label.
  / 桌面自动化按无障碍标签选中外观页和控件，验证深色切换到玻璃后仍可操作设置和页签，并读取保存值。
  桌面测试使用共享辅助程序，按无障碍标签选择外观页和控件。
- `evidence/`: the report files and downscaled screenshots of one run.

The desktop run asserts that the selected values were persisted. Its screenshots
record the restored layout, the Settings filter, offline Settings, and Chat input.
/ 桌面测试断言偏好已保存，并通过截图记录恢复后的布局、设置过滤框、离线设置和聊天输入。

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
