# Two-column shell and preferences receipt / 两栏外壳与个人偏好回执

在 Windows 上用 `console_font.py` 验证控制台字体回读与恢复，再运行 `appearance.py --mode verify` 并提供 `--tui` 和 `--host-outcomes`。它并行检查原生 Remote 和 Gateway Web，分别用 `baseline` 与 `bench` 模式串行采样。每次指定新的输出目录。详见[独立外观实测](../../docs/superpowers/runs/2026-12-14-independent-appearance.md)。

On Windows, use `console_font.py` for console readback and restoration, then run `appearance.py --mode verify` with `--tui` and `--host-outcomes` for simultaneous native Remote and Gateway Web checks. Use `baseline` and `bench` for serial measurements with a fresh output directory per run. See the [independent appearance replay](../../docs/superpowers/runs/2026-12-14-independent-appearance.md).

当前脚本按 6–72 磅和分端存储校验。Windows Remote 与 TUI 共用用户目录时，脚本会检查两个方向的跨端写入均被拒绝。本地 IPC 的跨端验证见 [appearance_live.py](appearance_live.py)。 / The current checks use 6–72 pt and separate files. The Windows Remote and TUI replay checks that both cross-client edits are denied in a shared home. For local IPC, use [appearance_live.py](appearance_live.py).

### 复跑命令 / Replay commands

在 Windows 交互桌面中，从仓库根目录执行。先构建原生 Shell、Gateway、TUI 与 Web 包。Python 环境需有 pywinauto、Pillow、pywinpty、websockets。Node 需能解析 Playwright 并启动 Chromium。将旧版产物放在单独目录并保留原文件名。 / Run from the checkout root on an interactive Windows desktop with built Shell, Gateway, TUI and staged Web assets, the listed Python packages, Playwright and Chromium. Keep old binaries and assets separately under their original names.

```powershell
$run = ".superpowers/appearance/replay-$(Get-Date -Format yyyyMMdd-HHmmss)"
$old = ".superpowers/appearance/before"
$tui = "target/debug/aleph-tui.exe"
python qa/nsh_prefs/console_font.py --tui $tui --out "$run/console"
python qa/nsh_prefs/appearance.py --mode verify --revision HEAD --tui $tui --host-outcomes "$run/console/outcomes.json" --out "$run/verify"
python qa/nsh_prefs/appearance.py --mode baseline --revision dc13659a00 --server "$old/aleph-server.exe" --shell "$old/aleph-nsh-shell.exe" --panel-web-dir "$old/nsh-web-panel" --samples 30 --out "$run/old"
python qa/nsh_prefs/appearance.py --mode bench --revision HEAD --samples 30 --out "$run/new"
```

固定 Gateway 时先跑新版，再跑旧版。两次使用新的输出目录，旧版命令省略 `--server`。 / For the fixed-server pair use fresh output paths, run the new build first, then omit `--server` in the baseline command.

### 设置与个人偏好 / Settings and preferences

Run `settings_routes.py --models --samples 10` with packaged Web assets and the macOS NSH shell to measure route opens and persisted saves. The Providers workload edits the base URL in both revisions. Use `--model-effects` for model provider mutations and `--effects` for the full Web replay, including policy and role checks. / 使用打包 Web 产物和 macOS NSH Shell 运行 `settings_routes.py --models --samples 10`，测量设置页打开与持久化保存。前后两版均编辑 Providers 的 Base URL。使用 `--model-effects` 回放模型提供商写入，使用 `--effects` 回放完整 Web 流程，包括策略和角色检查。 [Providers 验收 / Providers verification](../../docs/superpowers/runs/2026-12-07-nsh-settings-provider-verification.md)

For the four restored Settings pages, run `windows-settings.py` against Windows Remote or the packaged Chrome Panel. The runbook includes paired navigation samples, feature checks, and commands. / 四个恢复后的设置页用 `windows-settings.py` 在 Windows Remote 或打包 Chrome Panel 复测。验收记录包含成对导航样本、功能检查和命令。[运行记录 / Runbook](../../docs/superpowers/runs/2026-12-05-nsh-panel-settings-restoration-verification.md)

Use `windows-settings.py --policy-security` for the paired Policies and Security replay. Use a fresh `--out` directory per revision and surface. The Web replay uses `zxing-cpp` to decode the local pairing QR in memory. / 策略与安全使用 `windows-settings.py --policy-security` 单独配对回放。每个版本和界面使用新的 `--out` 目录。Web 回放使用 `zxing-cpp` 在内存中解码配对二维码。[策略与安全运行记录 / Policies and Security runbook](../../docs/superpowers/runs/2026-12-06-nsh-policy-security-verification.md)

For Panel latency, run each revision with the same pinned Core binary and run Chrome and Windows serially. The drivers use isolated profiles and seed identical directories of 100 or 1,000 conversations. Redirect stdout to a separate log per revision and fixture. / Panel 延迟测试使用同一个固定的 Core 二进制，Chrome 与 Windows 串行运行。驱动使用隔离资料目录，并写入相同的 100 或 1,000 条会话。按版本和夹具分别保留标准输出日志。[Panel 恢复验收 / Panel restoration verification](../../docs/superpowers/runs/2026-12-05-nsh-panel-ui-restoration-verification.md)

- Chrome Web uses `windows-settings.py --web-benchmark --web <packaged-panel-directory> --node-modules <playwright-node-modules> --server <core-exe> --out <output>` with `--session-count 100` and `--session-count 1000` in separate invocations. Set `ALEPH_BROWSER_LIVE_CHROME_PATH` to the chosen Chrome executable. / Chrome 两次分别传入会话规模，并通过该环境变量固定 Chrome 二进制。
- macOS 使用 `native_panel_benchmark.py --server <core-exe> --shell <shell-exe> --web <packaged-panel-directory> --winlist <winlist> --ax <prefs-ax> --session-count 100 --out <output>`。基线和候选分别运行 100、1,000 条会话，使用同一个 Core 和同一份 Web 夹具路径。测量开始于无障碍驱动发起操作，结束于匹配的会话行可见。默认每次 5 次预热、30 个样本。加 `--cold-only --samples 10` 测新进程启动至首条会话可见。将标准输出保存到日志。 / Run both fixture sizes for each shell with the same Core and Web fixture path. Warm timing starts when the accessibility driver initiates the action and ends when matching rows are visible. The default is five warmups and 30 samples. Use `--cold-only --samples 10` to measure launch of a fresh shell process through the first visible conversation row. Save stdout to retain the samples.
- Windows uses `uv run --no-project --python 3.14 --with pywinauto==0.6.9 --with pillow python qa/nsh_prefs/desktop-panel-benchmark.py --shell <shell-exe> --server <core-exe> --out <output>`. The default covers both fixture sizes and all three metrics. `--warm-only` measures filtering and tab switching. `--cold-only` measures fresh-process startup. / Windows 默认覆盖两种规模和三项指标。`--warm-only` 测过滤和页签切换，`--cold-only` 测新进程启动。

## Independent appearance / 分端外观

从仓库根目录执行。两条命令各用一个新目录。先构建 `aleph-tui`，安装或复用 `node-pty@1.1.0`、`@xterm/headless@6` 和 `ws@8`。第一条使用本机伪终端和临时回环 WebSocket 夹具，检查两次正常退出、重启恢复、未验证跨端请求被拒绝以及服务端收到的方法。每步画面和退出码保存在 `frames.json`。Windows 使用 ConPTY 和 `aleph-tui.exe`。

Run from the repository root with fresh output directories. Build the TUI and supply the Node packages above through local dependencies or `NODE_PATH`. The first replay uses a PTY or Windows ConPTY and a loopback handshake fixture. It records screens, observed RPC methods and both exit codes. On Windows use the executable ending in `.exe`.

```sh
node qa/nsh_prefs/appearance-pty.cjs target/debug/aleph-tui "$OUT/pty"
uv run --no-project --with websockets python qa/nsh_prefs/appearance_live.py \
  target/debug/aleph-server target/debug/aleph-tui "$OUT/live" --web-dir "$WEB"
```

第二条在 Linux 或 macOS 通过 tmux、Desktop IPC 和 Gateway 测真实 Core，检查旧主题迁移、双窗口同步、跨端设置、撤销网络后的行为和退出码。传入打包的 Web 目录时还需 Playwright 和 Chromium。可用 `ALEPH_BROWSER_LIVE_CHROME_PATH` 指定浏览器。 / The second replay uses tmux with a real Core on Linux or macOS. It verifies migration, live sync, cross-client access, network withdrawal and exit. The optional Web directory enables a Playwright Chromium replay.

## Historical macOS recording / 旧版 macOS 回放

下方 `run.py` 的 Glass、Accent 与整份外观存储断言对应旧版，当前外观验收使用上面的回放及原生窗口检查。 / The legacy Glass, Accent and storage assertions below apply to the older Panel. Use the current replays above and inspect the native window for appearance changes.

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

Use `settings_routes.py --web-only` with the same binaries and browser path for the responsive Settings replay. It checks all 25 Settings routes at 390, 768, 1,024, and 1,440 px, then captures light, dark, and Glass in English and Chinese at the maximum text size. See `web-routes.json` and the `web-appearance-*.png` screenshots. / 响应式设置回放使用相同的二进制和浏览器路径，运行 `settings_routes.py --web-only`。它在 390、768、1,024 和 1,440 px 分别遍历 25 条设置路由，再检查中英文浅色、深色及 Glass 的最大字号并截图。结果见 `web-routes.json` 和 `web-appearance-*.png`。

## Native project room replay / 项目房间原生回放

Use the same compiled helpers to open the project room within Projects, send a fixture message through Core, and check that reopening restores the reply along with an unsent draft. The driver records screenshots and `report.json`. / 使用同一组已编译的辅助程序，在 Projects 中打开项目房间，由 Core 发送测试消息，重开后校验已保存回复和未发送草稿。脚本保存截图和 `report.json`。

```sh
python3 qa/nsh_prefs/project_room.py --server target/debug/aleph-server --shell target/debug/aleph-nsh-shell \
  --web "interfaces/panel/out-web/Aleph Panel" --winlist /tmp/winlist --ax /tmp/prefs-ax \
  --out /tmp/project-room-run
```

## Native Teams board replay / Teams 看板原生回放

Use the same compiled helpers on a macOS display with room for a window at least 1,280 points wide. The driver checks scope, drags a task through two states, confirms that cancelling leaves Core unchanged, and writes screenshots and `report.json`. / 使用同一组已编译的辅助程序，macOS 显示器需能容纳至少 1,280 点宽的窗口。脚本检查任务作用域，经拖拽验证两次状态迁移及取消确认后的 Core 状态，并输出截图和 `report.json`。

```sh
python3 qa/nsh_prefs/teams_board.py --server target/debug/aleph-server --shell target/debug/aleph-nsh-shell \
  --web "interfaces/panel/out-web/Aleph Panel" --winlist /tmp/winlist --ax /tmp/prefs-ax \
  --out /tmp/teams-board-run
```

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

## Embedding Settings native replay / 嵌入设置原生回放

`embedding.py` 在 macOS 启动发行路径使用的 NSH Shell 与真实 Gateway Desktop IPC。`--functional` 验证表单、Vault 凭据、重启前后运行状态、重嵌入的接纳与终态，以及 760 px 窄窗口返回。对比延迟时，两次运行共用一个 Gateway 二进制和相同样本数，分别传入基线和候选 Shell。 / `embedding.py` launches the native NSH Shell against real Gateway Desktop IPC on macOS. `--functional` exercises the forms, vault-backed credentials, runtime state across restart, re-embedding admission and outcomes, and compact navigation at 760 px. Pass each shell in turn with the same Gateway executable and sample count to compare interaction latency.

macOS 可能在未打包的进程上返回菜单栏而非窗口 AX 树。使用已构建的 `.app` 内的可执行文件，或用仓库的 `Info.plist` 给开发构建组装临时 bundle。 / macOS may expose the menu bar in place of the window AX tree for an unbundled process. Use the executable in a built `.app` or assemble a temporary bundle for a development build with the repository’s `Info.plist`.

```sh
replay_dir=$(mktemp -d "${TMPDIR:-/tmp}/aleph-embedding.XXXXXX")
app_contents="$replay_dir/Aleph.app/Contents"
mkdir -p "$app_contents/MacOS" "$app_contents/Resources"
cp desktop/nsh-shell/macos/Info.plist "$app_contents/Info.plist"
cp target/debug/aleph-nsh-shell "$app_contents/MacOS/aleph-nsh-shell"
swiftc -O -o "$replay_dir/embedding-ax" qa/nsh_s2_shell/session_restart_ax.swift
swiftc -O -o "$replay_dir/embedding-winlist" qa/nsh_s2_shell/winlist.swift
python3 qa/nsh_prefs/embedding.py --server target/debug/aleph-server \
  --shell "$app_contents/MacOS/aleph-nsh-shell" --ax "$replay_dir/embedding-ax" \
  --winlist "$replay_dir/embedding-winlist" --functional --out "$replay_dir/functional"
```

去掉 `--functional` 后默认预热 5 次并采集 15 次，每次保存均核对临时配置。两种模式都在输出目录生成 `receipt.json`。 / Omit `--functional` for the default five warmups and fifteen recorded samples. Each save checks the isolated config on disk. Both modes write `receipt.json` under the output directory.
