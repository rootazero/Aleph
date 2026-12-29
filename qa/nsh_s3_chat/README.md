# S3 chat vertical slice — real-machine QA / S3 会话纵切真机 QA

Drives the TSX Chat module (`interfaces/panel/modules/Chat.tsx`) against one isolated Gateway on macOS:
the NSH desktop shell over Desktop IPC, and Chrome over Web v1 (`/v1/ws`, `/v1/panel/`). The Gateway has
no provider, so Core runs the simulated engine and streams real `stream.*` frames. Receipt:
[`docs/superpowers/runs/2026-11-24-nsh-panel-s3-chat-receipt.md`](../../docs/superpowers/runs/2026-11-24-nsh-panel-s3-chat-receipt.md).

在 macOS 上对一个隔离 Gateway 驱动 TSX Chat 模块：桌面壳走 Desktop IPC，Chrome 走 Web v1。Gateway 无
provider，Core 使用模拟引擎推送真实 `stream.*` 帧。使用 `--rich` 时改用临时回环脚本模型；写入和编辑仍由真实 Core 工具执行。

<a id="clear-live"></a>
## 真实服务清空回归

在独立测试环境使用与检出版本匹配的 `aleph-server`、私有 HOME 和合成会话。以下命令从仓库根目录运行。Unix 夹具会在 `/tmp` 下创建短路径，限制树外写入时使用已隔离的测试机和私有短路径。没有设置 `ALEPH_TEST_SERVER` 时，真实服务用例会跳过。

```bash
export ALEPH_TEST_SERVER="$PWD/target/debug/aleph-server"
test -x "$ALEPH_TEST_SERVER" && PYTHONPATH=qa:qa/nsh_s3_chat python3 -B -m unittest -v \
  test_handoff_live.LiveTests.test_clear_discards_queued_message \
  test_handoff_live.LiveTests.test_send_after_clear_while_old_model_is_held \
  test_handoff_live.LiveTests.test_clear_preserves_other_session
```

分别核对 file 和 sqlite 子用例。前两项在旧模型挂起时立即清空，检查队列与新发送。第三项从 Gateway 两次清空同一会话，用 Desktop IPC 复查两份历史。首次应有退役事件，再次应为零，另一会话内容始终不变。Windows 的连接方式以夹具实际支持为准。详见[实测和限制](../../docs/superpowers/runs/2026-12-28-nsh-liquid-glass-phase-7-clear.md)。

## 玻璃实窗与设备验收

- `glass_macos.py` 和 `glass_scenes.py` 默认按 macOS 系统侧栏检查。系统侧栏与玻璃分列，聊天常规、弹窗、关闭共 10、11、10 个原生玻璃视图。旧版玻璃侧栏宿主加 `--v2`，通透场景保留旧计数。标准模式为零。
- Windows 和 Linux 用 `glass_desktop.py` 采集每个新进程的 6 次滚动、20 键输入和 3 次模型弹窗。只点窗口内唯一的“选择对话模型”。`response.json` 保留每次注入、抓图起止、变化像素和首次过阈时间。首像素包含采样开销，不能代表可操作时间或显示帧率。另用 `--record` 录像。
- Linux 和 Windows 在临时西湖会话上加 `--model-fixture` 启用本地回环提供方。除 `--record` 录像外，计时结束后经同一服务查询 `chat.models.list`，写入 `catalog.json` 和 `response.json`。页面与 Core 的结果须一致，开启夹具时还必须有可选模型。运行前先打包并编译带 TSX 的宿主，再执行 `python3 -B qa/nsh_s3_chat/glass_desktop.py --verify-bundle interfaces/panel/out-bundle/bundle.js --shell "$shell"`。在隔离目录和独立 X11 会话中按下例采集。Windows 在已登录、解锁且可获得焦点的用户桌面上直接运行下方 Python 命令，使用本机路径和相应的引号。去掉 `--model-fixture` 并更换输出路径可复测无提供方的对照。
  ```sh
  LIGHT_XVFB=1 xvfb-run -a -s '-screen 0 1440x960x24' dbus-run-session -- \
    python3 -B qa/nsh_s3_chat/glass_desktop.py --server "$server" --shell "$shell" \
    --out "$out" --material frosted --expect-floating --model-fixture
  ```
- `glass_desktop.py --summary` 后依次传入同版本、同材质、同结果的各轮 response.json。错误、空列表、可选列表和无分类的旧档分开复算。`popup_ms` 记录像素过阈的可见延迟。加载中只可通过 `summarize(runs, diagnostic=True)` 诊断，普通采集与汇总拒收。可选列表只识别合成的 `qa-s3` 提供方。每次通过“关闭模型选择”按钮关闭并复查触发器位置。带 `catalog_required` 的新档须通过内嵌目录校验。启动直开、输入滚动后首开和同进程热开另用独立进程做单击试验。用 [glass_picker.py](glass_picker.py) 核对请求代际、稳定矩形和首次画面区间。按注入操作的实际起止时间报告，复查选中标签、关窗和重开状态。步骤和证据边界见[第六轮实测](../../docs/superpowers/runs/2026-12-28-nsh-liquid-glass-phase-6.md)。首次操作始终进入总分位。`repeat` 只含每轮扣除前两键、第一次滚动或第一次弹窗后的对应样本。
- 仅在已隔离的 API 36 ARM64 模拟器上运行 `python3 -B qa/nsh_s3_chat/glass_android.py --avd "$AVD" --serial "$ANDROID_SERIAL"`。预先设置 ANDROID_HOME、ANDROID_AVD_HOME、PATH、ANDROID_SERIAL 和独立 ADB_SERVER_SOCKET。PATH 中首先匹配的 adb 和 emulator 必须分别位于该 SDK 的 `platform-tools` 与 `emulator` 目录，Windows 使用 `.exe`。按[组件说明](../../packages/nsh-liquid-glass/README.md)分两次采集。每个目录单独执行 `python3 -B qa/nsh_s3_chat/glass_platform.py --platform android --verify-geometry --folder "$folder"`。原场景的 16 对轮廓须全部通过。另查 `refracted` 和两侧的位移、相关及增益，保留非零退出码、标准错误和原图。

### Linux 模型选择器单击与画面复算

在仓库根运行 `python3 -B -m unittest discover -s qa/nsh_s3_chat -p 'test_glass_picker*.py'`。用 [frame_bounds](glass_picker.py) 分开计算首次变化、250 像素过阈、首行与关闭按钮可辨区间。没有真实显示时间戳时，只报告抓屏区间。

[assess_click](glass_picker_trace.py) 分别返回注入是否准时、最终选择结果和按下归因。用同一单调时钟记录动作，每次点击独立启动。按实际注入开始落在 `[d,d+1)` 毫秒分组。按下缺样或位置变化时保留结果，归因记为未知。重开核对提供方与模型，采集结束后再读目录。`summarize_matrix` 按场景、延迟和轮次配对，拒收后整对补测。原始事件、诊断副本与离线复算方法见[第七轮实测](../../docs/superpowers/runs/2026-12-29-nsh-liquid-glass-phase-7-linux-picker.md)。

## Run / 运行

```sh
just panel-tsx-bundle panel-tsx-web
cargo build --locked --bin aleph-server
cargo build --locked -p aleph-nsh-shell --features tsx-panel
swiftc -O qa/nsh_s2_shell/winlist.swift -o <scratch>/winlist
python3 qa/nsh_s3_chat/run.py \
  --server target/debug/aleph-server \
  --shell target/debug/aleph-nsh-shell \
  --web "interfaces/panel/out-web/Aleph Panel" \
  --winlist <scratch>/winlist \
  --node-modules <repo>/node_modules \
  --out <new evidence dir> [--rich] [--continuity]
```

- Reuses the S2 fixture (`qa/nsh_s2_shell/run.py`): temporary `HOME`/`ALEPH_HOME`, random port (never 18790),
  self-signed TLS. It never touches an installed service.
- The desktop phase sends keystrokes with `osascript`, so the terminal needs Accessibility permission. Under a
  Chinese input method the first Return may commit the composition; the second sends. An IME may also transform
  the fixture's prefix. Chrome finds the stable ASCII suffix and verifies the exact committed row appears once.
- `web-chat.cjs` talks to `run.py` over stdout/stdin: it prints `RESTART_GATEWAY`, and `run.py` restarts the
  Gateway and writes back one fresh pairing ticket. After a restart the browser must pair again (cookie bindings
  live in Gateway memory).

Use `--continuity` to check same-process Settings restore, native and Chromium scrollback, and Chromium reconnect without another send. After the first desktop send, the harness stops its isolated Gateway and seeds a 205-row legacy prefix ahead of the real desktop messages. It checks that the oldest marker is initially absent, that prepending leaves the original visible message in place, and that scrolling can reach the oldest marker. Native pixels are measured using Vision OCR on captures of the fixture's own window; Chromium uses its DOM bounds and verifies the Web v1 request. This mode requires Screen Recording and Accessibility for the terminal. / `--continuity` 验证桌面设置返回、桌面与浏览器真实翻页和视口位置，以及浏览器断线复配后不重发。205 行只写入已停止的隔离 Gateway 投影。原生以窗口 OCR 位置为证据，浏览器检查 DOM 与实际 Web v1 帧；终端需要屏幕录制和辅助功能权限。

Use `--rich` to execute a real Desktop IPC Write/Edit and reopen its durable cards in Chrome. The fixture holds the final provider response for a native screenshot of the live run. Chrome checks recorded changes, tool hover, fullscreen/Escape and keyboard focus return, Markdown, Context, and Jump to bottom. It also sends a separate Write and verifies text → tool → text while the provider response is still open. Set `ALEPH_BROWSER_LIVE_CHROME_PATH` to a local Chrome binary if Playwright's Chromium is not installed.

`--rich` 的同一条回复包含中文标题、表格、行内代码、TypeScript 代码块和 Mermaid 流程图。对照 `desktop-rich-complete.png` 和 `web-rich-markdown.png` 判断首列对齐、横线、复制入口和图底色。Chrome 从表格拖选到代码后的段落，读取剪贴板，检查源码和前后文均保留且没有语言标签。`web-rich-markdown-dark.png` 记录深色主题。`web-rich-markdown-compact.png` 记录 390 像素窄窗下指定 Georgia 后的效果，随后恢复系统字体。浏览器检查声明的字体，缺少 Georgia 的系统可能回退。运行 `nsh test interfaces/panel/App.test.tsx --filter "assistant reading"` 可检查流式围栏完成前后、两种复制操作、列表和表格行距、放大字号后的标签位置。

`--rich` 不联网调用模型，不读写真实工作区。Desktop IPC 驱动真实写入/编辑，在终态前截图。Chrome 重开历史验证变更、悬停、全屏退出与焦点归还、Markdown、Context 和跳到末尾，并单独发起一次真实写入，在完成前断言正文 → 工具 → 正文顺序。可用环境变量指定本机 Chrome。

`--restoration` 使用回环脚本模型和两个 Agent。原生壳通过 Desktop IPC 自由选员建群，加载团队交付物并进入 Aleph Hub。配对 Chromium 读取原生历史，检查系统剪贴板，并通过 Web v1 创建群聊和取回等待草稿。`--native-composer baseline|restored` 单独测七次原生工作目录菜单，并保存输入框截图。 / `--restoration` uses a loopback scripted model and two agents. The native shell creates a group from the roster over Desktop IPC, loads team deliverables, and opens Aleph Hub. Paired Chromium reads native history, verifies the system clipboard, creates a team, and recovers a waiting draft over Web v1. Run `--native-composer baseline|restored` separately to measure seven native directory-menu opens and capture the composer. [第二轮验收 / Second-pass verification](../../docs/superpowers/runs/2026-12-08-nsh-chat-restoration-pass2-verification.md)

## P6 桌面对话 A 版稳态采集与离线复验

在对应平台的隔离测试会话中运行。将 `SERVER` 和 `SHELL_BIN` 指向同机的 `aleph-server` 和 `aleph-nsh-shell`。每次采集使用新的 `RUN` 目录。`--theme` 可选 `light` 或 `dark`，默认 `light`。程序会拒绝主机系统与 `--platform` 不符的请求。

macOS 使用原生桌面会话。Linux 使用独立的 Xvfb 和 D-Bus 会话。

```sh
python3 qa/nsh_s3_chat/desktop_light.py --platform macos --server "$SERVER" --shell "$SHELL_BIN" --theme light --out "$RUN"

LIGHT_XVFB=1 xvfb-run -a dbus-run-session -- python3 qa/nsh_s3_chat/desktop_light.py --platform linux --server "$SERVER" --shell "$SHELL_BIN" --theme light --out "$RUN"
```

Windows 在活动控制台会话内使用 PowerShell 7。两个可执行文件名均带 `.exe`。

```powershell
python qa/nsh_s3_chat/desktop_light.py --platform windows --server $env:SERVER --shell $env:SHELL_BIN --theme dark --out $env:RUN
```

离线复验时，将 `ACTUAL` 指向 `geometry.json` 中 `trace.frames[trace.frame].file` 对应的原始 PNG。将 `REPLAY` 指向另一个新目录，保留采集时的 `report.json` 和原图。

```sh
python3 qa/nsh_s3_chat/desktop_light.py --compare-only --geometry "$RUN/geometry.json" --actual "$ACTUAL" --out "$REPLAY"
python3 -m unittest discover -s qa/nsh_s3_chat -p 'test_desktop_light*.py'
```

`desktop_light_scene.json` 固定西湖四条消息和 1200 × 815 逻辑像素基准。输入框外宽为 758.39，末条操作行底边至功能排顶边为 48.17，容差为 2 个逻辑像素。保留完整截图和原生外框记录，客户区与外框尺寸分列。不要裁图、补边或改用主机信息行的顶边。尺寸不符或跨机转发 Gateway 的样本不能通过主基准。

查看 `report.json` 的 `passed`、`checks` 和 `error`。退出码 1 表示采集或比较失败。尺寸检查失败时不会生成叠图和差异图。`--compare-only` 始终写入 `native_passed=false`。实机采集通过只说明本次稳态几何检查通过，构建来源、视觉细节和动态交互需另行验证。

## P6 Linux X11 原生对话交接

在隔离的 Linux 会话中准备同一版本的 `SERVER` 和 `SHELL_BIN`，将 `RUN` 指向尚不存在的目录。使用现有 Linux 采集环境和交接夹具，确保 `python3` 能导入 `pyatspi`、`gi`、`websockets.sync`，且 `PATH` 包含 Openbox、`wmctrl`、`xdotool` 和 ImageMagick 的 `import`。主题可选 `light` 或 `dark`。

```sh
LIGHT_XVFB=1 xvfb-run -a -s '-screen 0 1680x1050x24 -nolisten tcp' dbus-run-session -- \
  python3 -B qa/nsh_s3_chat/desktop_light_handoff_linux.py "$SERVER" "$SHELL_BIN" "$RUN" light
```

命令用鼠标和键盘发出首条消息，输入 `@explore` 切换 Agent，连续发送两条消息，再新建聊天发送第四条。成功时 `handoff.json` 记录四次模型请求的工作区 Agent 和消息、三次历史读回结果以及进程和窗口 ID。核对 `build.json` 中两个二进制的 SHA-256。各阶段保留同名 AT-SPI 快照和 PNG。

## macOS native attachment / macOS 原生附件

使用 `--attachment png` 或 `--attachment jpeg` 验证系统选取框、归档和预览像素。这两种模式需要 Pillow，可用 `uv run --with Pillow` 运行。 / The PNG and JPEG modes compare the archived file and both color bands in the native preview. Run these modes with Pillow installed.

`--attachment` 运行独立的原生夹具。通过系统 Open 面板选择临时文件，提交后检查 Core 恰好归档一次，并比较原始字节。沿用上面的 `--server`、`--shell`、`--web`、`--winlist` 和 `--out` 参数，运行时保持桌面会话和屏幕可用。/ `--attachment` runs a native-only fixture. It selects a temporary file in the system Open panel, submits it, and verifies a single Core archive with byte-for-byte equality. Supply `--server`, `--shell`, `--web`, `--winlist` and `--out` as above, and keep the desktop session and display active.

## macOS native Remote TokenWall / macOS 原生远程授权

Build the current release Core and `aleph-nsh-shell --features tsx-panel`, then compile the window enumerator and run the isolated non-loopback Gateway fixture in a new output directory. The terminal needs Accessibility and Screen Recording. / 构建当前 release Core 与 TSX NSH shell，编译窗口枚举器，再用全新输出目录运行隔离的非 loopback Gateway 夹具；终端需要辅助功能与屏幕录制权限。

```sh
swiftc qa/nsh_s2_shell/winlist.swift -o /tmp/aleph-s5-winlist
python3 qa/nsh_s3_chat/run_remote_macos.py \
  --server target/release/aleph-server \
  --shell target/release/aleph-nsh-shell \
  --winlist /tmp/aleph-s5-winlist \
  --out /tmp/aleph-s5-macos-tokenwall
```

运行器验证原 Tauri TokenWall、ticket/shared token、两种自动重连、真实 Chat 和空存储 loopback 免 token；临时 CA 使用唯一 Subject CN 并在结束后精确删除，token 不使用 Keychain。Core `security.db` 仍只保存哈希 token。/ The runner verifies the original TokenWall, ticket/shared tokens, both automatic reconnects, real Chat and credential-free loopback. The temporary CA has a unique Subject CN and is deleted exactly afterward; tokens never use Keychain. Core SQLite still stores only hashed tokens.

## Linux GTK Local Chat / Linux GTK 本地会话

[run_linux.py](run_linux.py) 的 `is_connected` 供本地、远程和动效采集共用，接受 `Connected`、`Connection: Connected` 和含活动会话数的完整英文标签。控件名缺失、断开或正在连接时继续等待。标签只说明 UI 的连接状态，真实验收还要确认 IPC 健康、交互结果和历史。

第七轮在独立显示器内另用本地夹具组合 GTK 的 `exercise` 与 [Web 阶段](run.py) 验证富文本。下方常规命令没有执行浏览器和剪贴板步骤。实测调用、截图与失败记录见[第七轮汇总](../../docs/superpowers/runs/2026-12-29-nsh-liquid-glass-phase-7.md)。

On a Linux system with the GTK shell build dependencies and `xvfb`, `xauth`, `dbus`, `openbox`, `wmctrl`, `xdotool`, `at-spi2-core`, and `python3-pyatspi`, build the bundle and both binaries with the commands above. Run the native slice inside its own X11 display and session bus. / 在装有 GTK 构建依赖和上述工具的 Linux 上构建 bundle 与两个二进制，在独立的 X11 显示和会话总线中运行。

```sh
xvfb-run -a -s '-screen 0 1440x1080x24' dbus-run-session -- \
  python3 qa/nsh_s3_chat/run_linux.py \
  --server target/debug/aleph-server --shell target/debug/aleph-nsh-shell
```

The runner prints the isolated evidence directory. It verifies one titled Aleph window, Local IPC health, keyboard input and send, a reply visible while the provider holds the stream open, the final Write/Edit result, and hide on close. / 脚本输出隔离证据目录，核验单主窗口、本地 IPC 健康、键盘发送、流未结束时可见的回复、写入与编辑结果，以及关窗后隐藏。

加 `--observation` 后，运行器还经两次真实 IPC 连接检查同一运行的持久化开始和结束，并在 GTK 验证任务游标超出保留窗口后的刷新。/ Add `--observation` to check the same run’s durable start and finish across separate IPC connections and refresh the GTK task board after its cursor expires.

加 `--team-details` 后，运行器验证已授权任务的描述和结果、切换任务时清除旧字段，以及团队重命名后的目录和 SQLite 读回。/ Add `--team-details` to verify authorized task details, clearing the previous task’s data on selection change, and directory and SQLite readback after a team rename.

加 `--agent-file` 后，运行器打开 Agent 目录与详情，编辑隔离 Agent 的测试文件，并核对界面回读与磁盘内容。/ Add `--agent-file` to open the Agent directory and detail, edit a fixture file, and compare the Panel readback with the contents on disk.

也可加 `--attachment`，在 GTK 原生 Open 面板选择文件、确认草稿并核对 Core 的单份归档与原始字节。这个模式使用附件专用回执。/ Add `--attachment` to select a file through the native GTK Open panel, confirm the draft, and verify a single byte-identical Core archive. This mode uses a dedicated attachment reply.

加 `--ime` 后，在独立 X11/DBus 会话安装 `ibus`、`ibus-libpinyin`、`ibus-gtk4`、`fonts-noto-cjk`，启动 `ibus-daemon --daemonize --xim --panel=disable`，导出 `IBUS_ADDRESS="$(ibus address)"`。运行 `ibus engine libpinyin` 后，用 `ibus engine` 确认已选中 `libpinyin`，再启动验证器。候选选择必须只更新草稿，单独按 Enter 后 Core 应恰好持久化一条「中国」。/ For `--ime`, install these packages, start IBus in the isolated X11 and D-Bus session, export its address, and verify the selected `libpinyin` engine before starting the runner. Selecting a candidate must only edit the draft. A separate Enter must persist exactly one `中国` message.

Add `--project-workspace` to exercise the scoped project directory, file preview, and binding and unbinding a Gateway folder. / 加 `--project-workspace` 可验证项目目录权限、文件预览、绑定和解绑 Gateway 文件夹。

## Linux GTK Remote Chat / Linux GTK 远程会话

In an isolated Ubuntu X11 session with `python3-pyatspi`, Openbox, Xvfb, `xdotool`, `wmctrl`, and OpenSSL, run:

```sh
NO_AT_BRIDGE=0 dbus-run-session -- xvfb-run -a -s '-screen 0 1600x1000x24' \
  /usr/bin/python3 qa/nsh_s3_chat/run_remote_linux.py \
  --server /path/to/aleph-server --shell /path/to/aleph-nsh-shell
```

运行器用独立 HOME、D-Bus 会话及临时证书，通过非 loopback LAN 地址按原 Tauri TokenWall 验证 ticket 交换、共享 token、NSH Storage 自动复连、流式会话、托盘切换和按保存目标重启；不使用 GNOME Keyring。另一个空存储客户端通过 `127.0.0.1` 验证免 token 连接。最后核对 Core `security.db` 中只有一个 64 位哈希设备 token。 / The runner uses a private home, D-Bus session and temporary certificate to verify the original Tauri TokenWall over a non-loopback LAN address, automatic reconnect from NSH Storage, streaming Chat, tray switching and saved-target relaunch without GNOME Keyring. A separate empty-storage client verifies credential-free loopback. It also checks that Core SQLite holds exactly one 64-character hexadecimal device-token hash.

## Streaming motion / 流式出字与跟随

### macOS 原生窗口

在仓库根目录运行。需要允许终端使用辅助功能，录制窗口还需要屏幕录制权限。回放操作独立测试窗口并写入临时数据，输出目录必须不存在。每次重新构建 Panel 后再构建桌面壳，确保二进制嵌入当前版本。

```sh
qa=qa/nsh_s3_chat
just panel-tsx-bundle
cargo build --locked --release -p alephcore --bin aleph-server
cargo build --locked --release -p aleph-nsh-shell --features tsx-panel
out=$(mktemp -d /tmp/aleph-motion.XXXXXX)
python3 "$qa/motion_native_macos.py" capture Final "$out/Final-rows-video" --motion rows \
  --shell "$PWD/target/release/aleph-nsh-shell" --server "$PWD/target/release/aleph-server"
python3 "$qa/motion_video.py" "$out/Final-rows-video/window.mov" "$out/frames.json" --crop 16 418 322 98
python3 "$qa/motion_score.py" "$out/frames.json" --refresh-ms 8.3333
```

示例裁剪对应 1180 × 800 窗口的两位行号。先确认实际位置与刷新率。窄区域保留数字笔画，宽区域按行取平均亮度。检查 `frames.jsonl` 的采集缺口，抽帧核对末行、反向和大位移。`events.jsonl` 的可访问性标记可能先于绘制，不能直接当作画面到位。只分析持续运动区间，单列换行、历史替换和主动滚动。`--motion interaction` 会在正文超出视口后上翻、输入并返回底部。`--help` 列出其他夹具。

`--speed` 接受 50 至 400、步长 10，默认 100。用 `--motion zh100000 --speed 400 --timeout 360 --no-record` 检查长文完整落库及末尾可见性。原生驱动和网关通过 `desktop_long_history` 协商长正文读取。短时交互采样请保留录像并使用浅色主题。

```sh
ALEPH_QA_INPUT_TIMING=1 python3 "$qa/motion_native_macos.py" capture Final "$out/Final-typing" \
  --motion typing --shell "$PWD/target/release/aleph-nsh-shell" \
  --server "$PWD/target/release/aleph-server" > "$out/typing.log"
python3 "$qa/motion_latency.py" "$out/Final-typing" "$out/typing.log"
```

`typing` 在出字期间发出 20 次数字 1 的物理按键事件。设置 `ALEPH_QA_IME=1` 改发 M 键，记录输入法预编辑。两组分开统计。驱动检查前台进程后发送，运行时保持目标窗口在前台。对每个按键，用输入框裁剪区中至少 50 个像素灰度变化超过 50 的首帧确定回显，要求下一键前仅有一次这样的变化。先逐帧核对裁剪位置和输入内容，输入法选词窗、字号或布局变化时需重新校准。将上例的 `typing` 换为 `rows` 可测粘贴和回复首字。时间分别从注入按键、注入粘贴和夹具发出首包开始，输出中的 `interval_ms` 是命中帧与上一采样帧的间隔。采集缺口、窗口尺寸不符或时间戳不唯一时，检查原始记录后重测。

资源实验单独加 `--no-record`，所有版本使用同样的 `--tail`。同场景在一个目录下先运行 `V0-rows-noise-01-a` 和 `V0-rows-noise-01-b`，再交错运行 `V0-rows-first-01` 和 `Final-rows-first-01`，交换顺序复测 `repeat`。每组编号 01 至 05，使用对应版本二进制和 `capture` 标签。用 `python3 "$qa/motion_compare.py" compare "$out"` 对照同一回复摘要的配对差。异常轮保留原始记录，分析时说明是否剔除及理由。

```sh
python3 -m unittest discover -s "$qa" -p 'test_motion*.py'
node --test "$qa/motion_contract.test.mjs"
hyperfine --warmup 3 --runs 10 --export-json "$out/bench.json" \
  "node $qa/motion_bench.mjs /path/to/baseline" "node $qa/motion_bench.mjs $PWD"
```

Node 需支持直接加载 TypeScript。对比前分别执行回放并检查 `delivered`、`frames` 与 `sha256`。这里只测控制器计算，无法据此推断桌面帧率或 Markdown 排版耗时。

### Web Panel

Build the Web Panel with `just panel-tsx-web`. The isolated fixture serves the same six bursts and 48 numbered rows to the Panel and TUI. Start a separate fixture for each surface when comparing traces. / 使用 `just panel-tsx-web` 构建 Web Panel。隔离夹具给 Panel 和 TUI 发送相同的六批、共 48 个编号段落。对比回放时，每端启动独立夹具。

```sh
python3 qa/nsh_s3_chat/motion_gateway.py target/debug/aleph-server \
  'interfaces/panel/out-web/Aleph Panel' /tmp/aleph-motion-web --tls
```

In another terminal, install `playwright-core` in a disposable prefix and set `ALEPH_BROWSER_LIVE_CHROME_PATH` to the installed Chrome executable. / 在另一终端把 `playwright-core` 安装到临时目录，并把 `ALEPH_BROWSER_LIVE_CHROME_PATH` 设为本机 Chrome 可执行文件。

```sh
npm install --prefix /tmp/aleph-motion-deps --no-audit --no-fund playwright-core@1.58.2
export NODE_PATH=/tmp/aleph-motion-deps/node_modules
export ALEPH_CHAT_MOTION_CERT=/tmp/aleph-motion-web/certificate
node qa/nsh_s3_chat/panel-motion.cjs \
  "https://127.0.0.1:$(< /tmp/aleph-motion-web/port)/v1/panel/" \
  /tmp/aleph-motion-web/ticket /tmp/aleph-motion-web/capture
```

For Windows Local, start the loopback fixture with `--port 18790` in a fresh directory. Launch the Windows debug shell with `packaged-tsx-panel`, `ALEPH_SHELL_PANEL=tsx`, and scratch `ALEPH_HOME`, `APPDATA`, `LOCALAPPDATA`, and `WEBVIEW2_USER_DATA_FOLDER` paths. Set `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS` to `--remote-debugging-address=127.0.0.1 --remote-debugging-port=18265`. Run the same capture against `http://127.0.0.1:18790/v1/panel/`, pass `-` for the ticket, and append `http://127.0.0.1:18265` for CDP. / Windows Local 使用全新的夹具目录，启动时传 `--port 18790`。启动带 `packaged-tsx-panel` 的调试壳时，设 `ALEPH_SHELL_PANEL=tsx`，并使用临时 Aleph 与 WebView2 配置和上述回环调试参数。回放使用 `http://127.0.0.1:18790/v1/panel/`，票据参数传 `-`，最后传入 CDP 地址。

For the TUI, start a fresh loopback fixture without `--tls`. Install `node-pty@1.1.0` and `@xterm/headless@5.5.0` in the disposable prefix. Pass the fixture port and profile to the PTY runner. / TUI 使用不带 `--tls` 的新回环夹具。在同一临时依赖目录安装这两个 PTY 包，再向回放脚本传入夹具的端口和配置目录。

```sh
node qa/browser_live/tui-chat-motion.cjs target/debug/aleph-tui \
  "ws://127.0.0.1:$(< /tmp/aleph-motion-tui/port)/ws" \
  "$(< /tmp/aleph-motion-tui/profile)" /tmp/aleph-motion-tui/frames.json
```

The browser probe records frame-by-frame offsets, text progress, composer position, and the reveal edge. The PTY runner saves rendered terminal screens and verifies the ordered markers, scrollback, and resize. To stop either fixture, create a `stop` file in its output directory. / 浏览器回放逐帧记录滚动偏移、出字进度、输入框位置和渐变。PTY 回放保存终端画面并检查行序、上翻与改宽。运行结束后在夹具输出目录创建 `stop` 文件，即可停止夹具。

### Linux release replay / Linux 发行包回放

Use the exact amd64 archive built in the pinned Ubuntu 24.04 image. On Debian 13 x86_64, prepare a mode `0700` evidence directory below the replay user's private home. Pass the archive checksum, its source `Cargo.lock`, and the `sqlite3` subdirectory of the matching `libsqlite3-sys` crate from the build cache. Install the GTK Local Chat dependencies above, plus `ibus`, `ibus-libpinyin`, `ibus-gtk4`, `fonts-noto-cjk`, `scrot`, `x11-utils`, `fuse3`, a C compiler, and the system Python `websockets` package. GTK animations are enabled in the private fixture settings. / 在 Debian 13 x86_64 上使用固定 Ubuntu 24.04 镜像构建的同一个 amd64 归档。证据目录须位于回放用户的私有主目录下，权限为 `0700`。传入归档校验文件、对应源码的 `Cargo.lock` 以及构建缓存中匹配的 `libsqlite3-sys` 的 `sqlite3` 子目录。除 GTK Local Chat 的依赖外，还需安装上述 IBus、截图、X11、FUSE、编译及 Python WebSocket 依赖。回放在私有 GTK 设置中启用动效。

```sh
bash qa/nsh_s3_chat/motion_native_linux.sh \
  "$archive" "$archive_sha256" "$cargo_lock" "$sqlite_source" "$private_evidence_dir"
```

If the default Local port is occupied, enter a disposable network namespace, bring up loopback, and run the same command with `runuser` under the replay user's real UID. / 若默认 Local 端口已占用，进入一次性的网络命名空间，启用 loopback，再经 `runuser` 以回放用户的实际 UID 运行同一命令。

```sh
sudo -n unshare --net bash -ec 'ip link set lo up; exec runuser -u "$1" -- bash "${@:2}"' bash \
  "$USER" "$PWD/qa/nsh_s3_chat/motion_native_linux.sh" \
  "$archive" "$archive_sha256" "$cargo_lock" "$sqlite_source" "$private_evidence_dir"
```

The runner records native GTK and AT-SPI geometry, verifies IBus composition and the committed message in SQLite, then checks both complete replies over live RPC. It records separate listener and Core exit times. / 运行器记录原生 GTK 与 AT-SPI 位置，验证 IBus 组字并在 SQLite 中核对提交的消息，再通过实时 RPC 核对两次完整回复。监听关闭与 Core 进程退出分别计时。

For 60 Hz X11 pixel samples, compile the probe and pass its absolute path in `ALEPH_QA_X11_TRACE` in the replay process. When using `unshare` and `runuser`, pass the value with `env` after `runuser ... --`. / 要以 60 Hz 获取 X11 像素样本，请编译探针，并在回放进程中将 `ALEPH_QA_X11_TRACE` 设为其绝对路径。经 `unshare` 和 `runuser` 启动时，在 `runuser ... --` 后用 `env` 传入该变量。

```sh
cc -std=c11 -Wall -Wextra -Werror -O2 qa/nsh_s3_chat/x11-motion-probe.c \
  -o "$private_evidence_dir/x11-motion-probe" -lX11
```

## Evidence / 证据

The selected output directory holds `report.json`, `web-report.json`, fixture-provider decisions and screenshots. See the [R6 continuity receipt](../../docs/superpowers/runs/2026-11-25-nsh-panel-r6-continuity-receipt.md) and the [rich transcript receipt](../../docs/superpowers/runs/2026-11-25-nsh-chat-transcript-receipt.md) for the evidence boundaries. / 输出目录保留报告和截图；验证范围见第六轮会话连续性和富转录收据。
