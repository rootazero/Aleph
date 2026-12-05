# Two-column shell and preferences receipt / 两栏外壳与个人偏好回执

For the four restored Settings pages, run `windows-settings.py` against Windows Remote or the packaged Chrome Panel. The runbook includes paired navigation samples, feature checks, and commands. / 四个恢复后的设置页用 `windows-settings.py` 在 Windows Remote 或打包 Chrome Panel 复测。验收记录包含成对导航样本、功能检查和命令。[运行记录 / Runbook](../../docs/superpowers/runs/2026-12-05-nsh-panel-settings-restoration-verification.md)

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
