# NSH S2 customizable shell QA / S2 可定制外壳真机 QA

Reproduction for the S2 shell receipt
([2026-11-23-nsh-panel-s2-shell-receipt.md](../../docs/superpowers/runs/2026-11-23-nsh-panel-s2-shell-receipt.md)).
One isolated Gateway (temporary `HOME`/`ALEPH_HOME`, random port, never 18790, TLS self-signed,
`panel_web_dir` set) serves both renderers of the same TSX source in `interfaces/panel`:

- the `tsx-panel` NSH shell over Desktop IPC (macOS), and
- the Web package at `/v1/panel/` in Chrome.

S2 外壳回执的复跑装置：一个隔离 Gateway 同时服务桌面嵌入面（Desktop IPC）与 Web 包（`/v1/panel/`），两者渲染同一份 TSX 源码。不触碰已安装服务、默认端口或用户主目录。

- `run.py`: starts the Gateway, runs the shell phases (`unavailable` without an IPC target, `connected`, `sessions`, `restored` after a layout edit plus a Gateway restart on a fresh socket path), mints a pairing ticket and runs the Chrome driver. Writes `report.json`, logs and screenshots into `--out`.
- `web-panel.cjs`: Playwright driver: CSP and `nosniff` on `/v1/panel/`, pairing form, real `health`, `sessions.list` and capability data, the `agents.list` directory and manual refresh at desktop width with a 390 px rendering check, layout edit through the UI, reload restore, cookie loss back to pairing.
- `winlist.swift`: JSON lines for a process's windows, so `screencapture -l` can capture the shell window.
- `evidence/`: the run the receipt cites.

## Overview Web QA / 概览网页验收

Build the Gateway and the Panel Web package from the same checkout. Run the paired Chromium flow separately at each width, using a fresh `--out` directory. The test exercises the historical bookmarks, dashboard sections, owner and member authorization, and owner-only presence updates. / 从同一检出构建 Gateway 和 Panel Web 包，每种窗口宽度使用独立的 `--out` 目录。夹具验证历史书签、概览子页、管理员和普通成员授权，以及仅管理员可收的连接活动。

```bash
just panel-tsx-web
python3 qa/nsh_s2_shell/run.py --server target/debug/aleph-server \
  --web 'interfaces/panel/out-web/Aleph Panel' --node-modules /path/to/node_modules \
  --web-only --dashboard --scheduled-jobs --scheduled-job-toggle \
  --scheduled-job-action run --scheduled-job-editor --scheduled-heartbeat --usage --subagents \
  --viewport-width 1100 --out target/qa-overview-wide
```

Repeat with `--viewport-width 390 --out target/qa-overview-compact`. The combined fixture raises the authentication and default RPC limits in its temporary Gateway configuration. Run the log filter and severity check separately with `--gateway-logs --preview-bookmarks`. `ALEPH_BROWSER_LIVE_CHROME_PATH` can select an installed Chromium executable. / 将宽度改为 `390`，输出改为 `target/qa-overview-compact` 复跑。组合测试会在临时 Gateway 配置中提高认证和普通 RPC 上限。日志筛选和标色用 `--gateway-logs --preview-bookmarks` 单独验证。可用 `ALEPH_BROWSER_LIVE_CHROME_PATH` 指定本机 Chromium。

The Scheduled Tasks scenarios check wide and compact list and detail navigation, a Cron preset draft without a write, persisted editor changes, and Heartbeat updates from a second Protocol v1 connection. They also check that a paired member can read Heartbeat while Core denies Cron reads and Heartbeat writes. Pass `--scheduled-heartbeat` to exercise Heartbeat independently. Its missing probe is deliberate so the timer produces a deterministic local failure and the Panel must show the resulting run. / 计划任务夹具检查宽窄屏列表与详情、预设草稿不写入、编辑持久化，以及第二条 Protocol v1 连接触发的 Heartbeat 更新。夹具也检查普通成员可读取 Heartbeat，且 Core 拒绝其读取 Cron 和写入 Heartbeat。可单传 `--scheduled-heartbeat` 独立运行。夹具用一个不存在的探针触发确定性的本地失败，并检查运行记录出现在 Panel。

For paired performance measurements, build the prior and restored Web packages and pass both to the same fixture. Each width uses one disposable Gateway, eight disabled jobs with 20 scripted history rows each, and one paired Chromium context. The fixture alternates build order across 15 pairs and marks the first three as warmups in `overview-benchmark.json`. / 配对性能测量需要构建基线和恢复版 Web 包。每个宽度共用同一个临时 Gateway、同一个已配对的 Chromium 会话，以及八个各有 20 条运行记录的停用任务。夹具交替运行 15 对样本，并在 `overview-benchmark.json` 中标记前三对热身样本。

```bash
python3 qa/nsh_s2_shell/run.py --server target/debug/aleph-server \
  --web 'interfaces/panel/out-web/Aleph Panel' --overview-baseline '/path/to/prior/Aleph Panel' \
  --node-modules /path/to/node_modules --web-only --viewport-width 1100 \
  --out target/qa-overview-benchmark-wide
```

## Native restart regression

在已登录的 macOS 桌面运行。需要 Python 3.11+、`swiftc` 和运行终端的 macOS「辅助功能」权限。夹具通过辅助功能树读取状态和点击按钮。改名场景会将窗口 A 置前，用原生键盘事件粘贴标题，随后恢复剪贴板。测试无需屏幕录制。先构建当前工作区的 Gateway 和嵌入 TSX 的 NSH Shell：

```bash
just panel-tsx-bundle
cargo build --locked --bin aleph-server
cargo build --locked -p aleph-subagents-provider --bin aleph-subagents-provider
cargo build --locked -p aleph-nsh-shell --no-default-features --features tsx-panel
python3 qa/nsh_s2_shell/session_restart.py \
  --server target/debug/aleph-server --shell target/debug/aleph-nsh-shell \
  --out target/qa-session-restart
```

默认在 `file` 和 `sqlite` 上各跑三个场景。用 `--backend file` 或 `--backend sqlite` 选择后端，用 `--scenario rename`、`--scenario subagents-rename` 或 `--scenario cold-delete` 选择场景。每次指定新的 `--out` 目录。每组在独立的临时目录通过 Desktop IPC 创建会话，再用同一数据目录和新 socket 重启真实 Gateway。子智能体场景默认使用 `--server` 同目录下的 `aleph-subagents-provider`，也可用 `--subagents-provider` 指定。若 macOS 在启动时始终未提供窗口辅助功能树，夹具会重新启动该窗口一次，并在报告中记录首次启动的进程号。操作和结果断言各执行一次。

- **跨窗口改名**：A 在会话列表保存新标题，B 留在会话列表，必须自动显示新标题且旧标题消失。随后从 B 打开新标题对应的会话，验证原消息仍在。最后 A 再改一次标题，B 保持在聊天页并原地更新标题。
- **子智能体分组跨窗口改名**：重启后通过本地脚本模型和真实 companion 创建一个子任务，等它进入终态。B 打开概览的子智能体列表，A 在会话列表保存新标题。B 必须原地更新分组标题、仍显示同一子任务，并能从新标题打开对应的会话。
- **重启后直接删除**：B 打开旧聊天并确认消息已加载，A 直接删除会话。B 必须自动回到「New conversation」、移除旧消息和侧栏条目，并显示跨窗口删除提示。A 的会话列表也必须清空。单独启动这一组可避免改名事件预热归属缓存。

额外的 `--scenario workbench` 使用一个原生窗口，检查从子智能体定位并选中长列表末尾的会话、窄窗导航、键盘打开会话、输入焦点、批准前后本地副作用及 Gateway 断开。夹具使用临时工作区与本地脚本模型。

`--out/<场景>/<后端>/` 下保存 `report.json`、Gateway 日志及窗口辅助功能树，子智能体场景还有本地模型日志。任一场景失败时进程返回非零状态。此测试使用登录桌面，按需从真机 QA 运行。

## Replay / 复跑 (macOS arm64)

```bash
just panel-tsx-bundle panel-tsx-web
cargo build --locked --bin aleph-server
cargo build --locked -p aleph-nsh-shell --features tsx-panel
cp target/debug/aleph-nsh-shell /tmp/aleph-nsh-shell-tsx   # keep it from later default builds
swiftc -O qa/nsh_s2_shell/winlist.swift -o /tmp/winlist
ALEPH_BROWSER_LIVE_CHROME_PATH="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" \
python3 qa/nsh_s2_shell/run.py --server target/debug/aleph-server --shell /tmp/aleph-nsh-shell-tsx \
  --web "interfaces/panel/out-web/Aleph Panel" --winlist /tmp/winlist \
  --node-modules "$(git rev-parse --show-toplevel)/node_modules" --out /tmp/s2-shell-run
```

The shell windows open and are brought to the front for a few seconds each (Stage Manager
would otherwise capture a thumbnail). `osascript` needs Accessibility permission for the
terminal, and `screencapture` needs Screen Recording permission.

桌面阶段会依次打开并前置 Aleph 窗口数秒；终端需要“辅助功能”与“屏幕录制”权限。

For the TLS-terminating reverse proxy path, add `--web-only --reverse-proxy` and use a fresh `--out`. The runner uses Go and OpenSSL to start a loopback HTTPS proxy in front of its plaintext Gateway, then runs the same Chrome assertions.

窄屏审批使用 `--web-only --approval-only --viewport-width 390`，加 `--phone-alerts` 可另测手机通知入口。用新的输出目录以 `--viewport-width 1100` 复测宽屏。进入聊天后应能直接发送，审批后须核对工作区实际写入。若「更多」层反复出现，检查发布包 `index.html` 中 `nsh-app` 的 `history` 是否为 `false`。Panel Web 宿主管理浏览器历史，NSH 同时写入会把已关闭的菜单重新压入历史。

验证 TLS 终止反代时加 `--web-only --reverse-proxy`，使用新的输出目录。本地夹具依赖 Go 和 OpenSSL，同一组 Chromium 断言覆盖配对、模块、布局及 Cookie 丢失。

## Execution, Workspaces, and Network / 执行、工作区与网络

Use `settings_native.py` on a signed-in macOS desktop for all three settings routes over Desktop IPC. Use `run.py --web-only --preview-bookmarks --execution-settings` for the Web execution save and readback. The `tls_query_handoff.py --workspace-settings` and `--network-settings` cases exercise authenticated Web at 390 and 1100 px. / 在已登录的 macOS 桌面运行 `settings_native.py`，通过 Desktop IPC 验证三个设置页。使用 `run.py --web-only --preview-bookmarks --execution-settings` 验证 Web 执行设置保存和回读。通过 `tls_query_handoff.py --workspace-settings` 和 `--network-settings` 验证 390 和 1100 px 下的已认证 Web 页面。 [复跑命令与测量 / Replay and measurements](../../docs/superpowers/runs/2026-12-06-nsh-panel-execution-workspace-network-verification.md)

## Channels and Discord Web settings / 频道与 Discord Web 设置

Run both routes at 1100 px and 390 px against a local `aleph-server`, published NSH Web assets, and Chrome. The temporary Gateway uses its own TLS certificate, config and vault. Webhook exercises creation, secret and configuration readback after reload, pairing display, and deletion with confirmation. Discord exercises refusal of an invalid token and a server lookup on an instance that has not started.

在 1100 像素与 390 像素宽度下，用本地 `aleph-server`、发布版 NSH Web 资源和 Chrome 验证两个路由。临时 Gateway 使用独立的 TLS 证书、配置和凭据库。Webhook 场景验证创建、重载后回读配置与凭据状态、配对列表及删除确认。Discord 场景验证无效令牌和未启动实例的服务器查询被拒绝。

```sh
bash scripts/nsh_web_package.sh
cargo build --locked -p alephcore --bin aleph-server
export NODE_PATH=/path/to/node_modules # Contains @playwright/test.
for settings in channels discord; do
  for width in 1100 390; do
    python3 qa/nsh_s2_shell/tls_query_handoff.py target/debug/aleph-server \
      "interfaces/panel/out-web/Aleph Panel" "/tmp/aleph-${settings}-${width}" \
      native "$width" --external-assets "--${settings}-settings"
  done
done
```

## Session Wakeups / 会话唤醒

`verify_loop_wakeups.py --extended` exercises the real Gateway with an isolated model fixture. Its receipt covers same-session wakeups, scoped controls, independent Cron delivery, restart and interrupted-run settlement, typed task events and source withdrawal, workflow, process monitoring, native batches, and Panel's Desktop IPC route. A separate invocation pairs the packaged Web Panel and exercises create, edit, refresh, pause, resume, and stop over V1 with scope and commit notifications checked on the wire.

`verify_loop_wakeups.py --extended` 使用隔离模型和真实 Gateway，验证原会话唤醒、权限、独立 Cron 派发、重启与中断结算、类型化任务事件与来源撤销、工作流、进程监视、原生批次以及 Panel 的 Desktop IPC 路由。单独运行 Web 夹具可通过真实配对验证创建、编辑、刷新、暂停、恢复和停止，并检查 V1 的权限与提交通知。

Use a trusted installation, such as an unpacked Aleph Desktop release, with the Sandbox and Subagents companions selected under its `aleph-providers` directory. For a development build, stage and select both companion manifests beside the Gateway using the same installer routines as the package. / 使用可信安装目录，例如解包后的 Aleph Desktop 发行包，并确认 `aleph-providers` 目录中的 Sandbox 和 Subagents 已选定版本。开发构建可沿用打包脚本的安装逻辑，在 Gateway 旁安装并选择两个 Provider 的 manifest。

```bash
server=/path/to/trusted/aleph-server
uv run --with websockets python qa/nsh_s2_shell/verify_loop_wakeups.py \
  --server "$server" --out /tmp/session-wakeup-qa --extended
just panel-tsx-web
uv run --with websockets python qa/nsh_s2_shell/verify_loop_wakeups.py \
  --server "$server" --out /tmp/session-wakeup-qa \
  --panel-dir "interfaces/panel/out-web/Aleph Panel" --node-modules ./node_modules
```

Use a `node_modules` directory containing Playwright and its installed Chromium, or set `ALEPH_BROWSER_LIVE_CHROME_PATH` to a local Chrome executable. / `--node-modules` 指向含 Playwright 的目录并安装 Chromium，也可用 `ALEPH_BROWSER_LIVE_CHROME_PATH` 指定本机 Chrome。

For the Linux native path, run in a graphical session with AT-SPI enabled. Use the distribution's Python and its PyGObject and PyAT-SPI packages, plus `websockets`. The driver opens the real GTK window, selects its controls through AT-SPI, and checks the same wakeup instance through Core after each operation. On Hyprland with `grim` it can also capture the foreground fixture window. / 在启用 AT-SPI 的 Linux 图形会话里运行，使用发行版 Python、PyGObject、PyAT-SPI 和 `websockets`。脚本通过 AT-SPI 操作真实 GTK 窗口，每步都从 Core 核对同一实例。Hyprland 与 `grim` 可另存前台测试窗口截图。

```bash
just panel-tsx-bundle
cargo build --locked -p aleph-nsh-shell --features tsx-panel
native_python=/usr/bin/python3
native_site=$($native_python -c 'import sysconfig; print(sysconfig.get_path("purelib"))')
PYTHONPATH="$native_site" uv run --no-project --with websockets --python "$native_python" \
  python qa/nsh_s2_shell/verify_loop_wakeups_native_linux.py \
  --server "$server" --shell target/debug/aleph-nsh-shell --out /tmp/session-wakeup-native-qa
```

Add `--scheduled-tasks` and choose a fresh output directory to exercise Cron and Heartbeat alongside Session Wakeups in the same native window. / 用新输出目录并加 `--scheduled-tasks`，在同一原生窗口中验证 Cron、Heartbeat 和会话唤醒。

[macOS native QA prompt](../../docs/superpowers/prompts/2026-12-03-session-wakeups-macos.md) · [Windows native QA prompt](../../docs/superpowers/prompts/2026-12-03-session-wakeups-windows.md)

## PR 委托实服验收

`verify_pr_delegations.py` 复用[隔离的 MCP Provider 夹具](../mcp_provider/README.md)。先检查 `plugins`、`skills` 和构建摘要。准备带 `pr-delegation-qa` 的 Gateway `$G`、普通 Gateway `$G0`、同版已暂存的 MCP Provider `$P`，以及本次构建的 Web 包或 Linux NSH 宿主 `$S`。以下命令都只在仅有回环网卡、临时 HOME 和私有 `/tmp` 的 Bubblewrap 环境内执行。`$W` 指向工作树内的私有证据目录，每次换新子目录。保留截图、无障碍树、选定的 RPC 字段和业务账本供本机核验，勿提交原始目录。

```bash
args=(--gateway "$G" --default-gateway "$G0" --provider "$P")
python -B qa/nsh_s2_shell/verify_pr_delegations.py "${args[@]}" --work-dir "$W/web"
python -B qa/nsh_s2_shell/verify_pr_delegations.py "${args[@]}" --work-dir "$W/linux" --shell "$S"
```

Web 使用项目 Playwright 与本地 Chrome，默认加载 `interfaces/panel/out-web/Aleph Panel`，`--size 390x844 --case main` 可单跑窄屏及键盘焦点。Linux 另需私有 PID 命名空间、D-Bus、AT-SPI、`pyatspi`、`grim` 和无头 sway，设置 `WLR_BACKENDS=headless`，让 `SWAYSOCK` 位于私有 `/tmp` 下，按输出模式设置尺寸。禁止在真实桌面运行。两端均覆盖能力隐藏、授权与切换智能体、通知、过期、回包丢失、撤销和未知送达。Web 另测会员隔离、中文短期限和另一条委托结算时保留预览。可重复指定 `--case` 选择场景。

## Gateway Logs bookmark / Gateway 日志书签

Add `--web-only --gateway-logs` to open `/v1/panel/#/dashboard/logs` in a fresh 390 px viewport. The driver checks zero log requests before pairing, the administrator's `daemon.logs` responses and rendered lines, level and line-count filters, reload, and fallback for an unknown fragment. It then pairs the same browser profile as an isolated Gateway member, checks the changed subject and Core error `-32000`, and confirms that the old log lines are absent. Repeat with `--reverse-proxy` in a fresh output directory.

加 `--web-only --gateway-logs` 从 390 px 的全新浏览器配置打开 `/v1/panel/#/dashboard/logs`。夹具校验配对前无日志请求、管理员的 `daemon.logs` 回包与页面内容、级别与行数筛选、刷新和未知片段回退，再用同一浏览器配置配对为隔离 Gateway 的普通成员，校验主体变化、Core 返回 `-32000`，以及旧日志消失。使用新的输出目录加 `--reverse-proxy` 复跑。

## Agent workspace files / Agent 工作区文件

Add `--web-only --agent-files` to browse a synthetic persona file, `--agent-file-edit` to save it, and `--agent-file-create` to create a missing identity file. The driver checks requests, exact UTF-8 bytes, and Core readback at 390 px. It pairs a member in a separate browser context to verify roster access and binding denial. Add `--agent-settings --agent-catalog --agent-manage` for identity, model and access updates, Skills and team state, and create, rename, default and delete. Supply `--skills-provider` with the built provider for the catalog case. Combine `--agent-manage` with `--scheduled-jobs` to verify a Cron editor opened from a nondefault Agent and the subsequent unscoped editor.

加 `--web-only --agent-files` 浏览合成身份文件，使用 `--agent-file-edit` 保存，使用 `--agent-file-create` 创建缺失的身份文件。驱动在 390 像素宽度验证请求、UTF-8 字节和 Core 回读，并在独立浏览器会话配对普通成员，验证目录可读、绑定查询被拒绝。加 `--agent-settings --agent-catalog --agent-manage` 验证身份、模型及访问设置、技能与团队状态、创建、改名、默认项和删除。目录用例通过 `--skills-provider` 提供已构建的技能 Provider。组合 `--agent-manage` 与 `--scheduled-jobs`，验证从非默认智能体打开的 Cron 编辑器以及随后的普通编辑器。

Add `--preview-bookmarks` to check redirection from the legacy Agent files URL. / 加 `--preview-bookmarks` 验证旧版智能体文件链接的重定向。

### Native Agents replay / 原生智能体回放

Build the Core and native Shell from the same checkout. Run in an unlocked macOS desktop session with Accessibility permission. The driver uses a private Desktop IPC socket and an isolated Gateway home. `--workflows` verifies the scoped Sessions list, saves and reads back a disabled Cron job, and checks both live tool state and exact-ID replay for a real run using the loopback fixture provider. `--mutations` opens all five detail pages and exercises identity settings, exact file bytes, creation, default selection and confirmed deletion through the native UI with separate Core readback.

从同一检出构建 Core 和原生 Shell，并在已解锁且启用辅助功能权限的 macOS 桌面会话运行。夹具使用私有 Desktop IPC socket 和隔离 Gateway 目录。`--workflows` 验证会话过滤，保存并回读一个禁用的 Cron 任务，再通过回环夹具 Provider 发起真实运行，检查实时工具状态和按任务 ID 回放。`--mutations` 打开五个详情页，在原生界面验证身份设置、文件精确字节、创建、默认项和确认删除，并通过 Core 独立回读。

```bash
just panel-tsx-bundle
cargo build --locked --bin aleph-server
cargo build --locked -p aleph-nsh-shell --no-default-features --features tsx-panel
swiftc -O qa/nsh_s2_shell/session_restart_ax.swift -o target/agents-ax
python3 qa/nsh_s2_shell/agents_native.py \
  --server target/debug/aleph-server --shell target/debug/aleph-nsh-shell \
  --helper target/agents-ax --source-sha "$(git rev-parse HEAD)" \
  --out target/qa-agents-native --workflows --mutations
```

To replay at a specific window width, use `--width 1200` or `--width 390`. Add `--layout` to check that resizing keeps the selected Agent and Files page, with a persistent roster at 1200 points and a back action at 390 points. Add `--benchmark` in a separate run with a fresh `--out` for each width. The driver defaults to 10 warmups and 30 measured samples per action. It measures filtering, selecting Quality Agent from Main Agent, opening Files until `SOUL.md` is visible, and opening Channels until the binding state is visible. Latency includes accessibility lookup, input, and the wait for the expected result. On the desktop dropdown this includes opening and selecting the category. Gateway counts use a 150 ms settling window before the starting counter and after the accessible result. Both fixtures use the same temporary RPC rate limit. Compare builds using the same Gateway and AX binaries in the same display session when Core is unchanged.

使用 `--width 1200` 或 `--width 390` 在指定窗口回放。加上 `--layout` 验证调整窗口宽度后保留智能体与 Files 页，1200 点显示常驻目录，390 点提供返回入口。独立执行基准时加 `--benchmark`，每个宽度使用新的 `--out`。默认每项预热 10 次、采样 30 次。测量筛选、从 Main Agent 选择 Quality Agent、打开 Files 直至出现 `SOUL.md`、打开 Channels 直至出现绑定状态。延迟计入辅助功能元素查找、操作和等待预期结果。桌面下拉菜单计入打开和选择分类两步。每次 Gateway 计数在操作前后各留 150 毫秒的稳定窗口。两个夹具用相同的临时 RPC 限额。Core 无变更时在同一显示会话复用 Gateway 和 AX 二进制。

The Chromium replay covers the shared layout, file and settings readback, Skills and Teams, and the Agents lifecycle. It verifies that switching back to the system model and removing the last allowed user clears the two Core fields and updates the Overview controls. It pairs a separate member to verify that Core allows their roster and denies binding reads and settings writes. Pass the Skills companion so the dormant provider can start on refresh. / Chromium 回放验证共享布局、文件和设置回读、技能、团队及智能体生命周期。切回系统模型、移除最后一名获准用户后，验证 Core 清除相应字段并更新概览控件。另配对一个普通成员，验证 Core 允许读取目录并拒绝绑定读取和设置写入。传入 Skills 进程，使处于休眠状态的 Provider 可经刷新启动。

```bash
just panel-tsx-web
cargo build --locked --bin aleph-server
cargo build --locked -p aleph-skills-provider
python3 qa/nsh_s2_shell/run.py --web-only \
  --server target/debug/aleph-server --node-modules /path/to/playwright/node_modules \
  --web 'interfaces/panel/out-web/Aleph Panel' --web-source-sha "$(git rev-parse HEAD)" \
  --out target/qa-agents-web --agent-file-edit --agent-file-create \
  --agent-settings --agent-manage --scheduled-jobs
python3 qa/nsh_s2_shell/run.py --web-only \
  --server target/debug/aleph-server --node-modules /path/to/playwright/node_modules \
  --web 'interfaces/panel/out-web/Aleph Panel' --web-source-sha "$(git rev-parse HEAD)" \
  --skills-provider target/debug/aleph-skills-provider --agent-catalog \
  --out target/qa-agents-catalog
```

Run the legacy Files bookmark with `--preview-bookmarks --agent-files` and a separate output directory. / 旧版 Files 书签使用 `--preview-bookmarks --agent-files` 和独立的输出目录回放。

`--agent-catalog --skills-provider <binary>` 检查 Agent 的频道和团队范围，以及 Skills 从休眠到刷新、保存和回读的流程。从源码运行时，先用 `cargo build --locked -p aleph-skills-provider` 构建夹具要暂存的伴随程序。 / This replay checks scoped channels and teams, refreshes the dormant Skills provider, and saves and reads back an Agent skill choice. For a source build, build the companion with `cargo build --locked -p aleph-skills-provider` so the fixture can stage it.

## Task observation / 任务观察

Add `--observation` to replay the Teams board in Chromium against the isolated Gateway. The driver checks status columns on a wide screen, keeps the same scoped tasks in a list at 390 px, and verifies that a `resync_required` response triggers a cursor-free snapshot. It filters by task title and checks Core readback and persisted status after Start and Complete. At 2,000 px it drags the task between columns, verifies that cancelling a completion sends zero writes, and reads the confirmed result from Core. / 加 `--observation` 在 Chromium 与隔离 Gateway 中回放 Teams。脚本验证宽屏状态列、390 px 的同作用域列表、`resync_required` 后无游标的快照重取、标题筛选，以及任务开始和完成后 Core 回读与数据库状态。脚本另在 2,000 px 跨列拖动，检查取消完成时没有写请求，并从 Core 回读确认后的状态。

`--security-settings` 在 390 px 编辑结构化 Shell 规则与 Sandbox Read 限额，通过 Core 保存并回读，再检查隔离 Gateway 的 TOML。 / At 390 px, `--security-settings` edits a structured Shell rule and the Sandbox Read limit, verifies the Core write and readback, and checks the isolated Gateway TOML.

## Teams workspace / 团队工作台

Run `--web-only --teams-workspace --viewport-width 1100`, then repeat at `390` with a fresh `--out` directory. The isolated Gateway fixture uses strict idempotency and starts without a model provider. It opens Plan before releasing the first real `teams.list` reply, checks that no task read starts before the directory arrives, and verifies the current team in navigation across all five destinations. It also covers member counts and task rows, task timing and lifecycle readback, measured approval, replay ownership and trace journal, template default goal and creation retry, disband and deletion, and requests that should be denied. The driver saves RPC responses and screenshots of each destination. On failure it captures the current Panel and fixture RPC responses. Run `--team-task-activity` separately for the full task activity fixture.

先运行 `--web-only --teams-workspace --viewport-width 1100`，再以 `390` 和新的 `--out` 目录复跑。隔离 Gateway 启用严格幂等校验，并在没有模型供应商的情况下启动。用例在首次 `teams.list` 的真实回包交付前直接进入计划，验证目录到达前没有任务读取，并检查当前团队与五个页面。它还覆盖成员数与任务行、任务时间与生命周期回读、带实测证据的审批、回放归属与 trace 日志、模板默认目标及创建重试、解散和删除，以及应拒绝的请求。脚本保存 RPC 回包与各页截图，失败时保存当前 Panel 和夹具 RPC 回包。用 `--team-task-activity` 单独运行完整任务活动夹具。

On Linux with Wayland, `teams_native_linux.py --server … --shell … --out …` uses AT-SPI to open the same pages and verify Pause and Resume through Desktop IPC. Run `just panel-tsx-bundle`, then build the external-Gateway shell with `cargo build --locked -p aleph-nsh-shell --no-default-features --features tsx-panel`. The driver requires Python with `pyatspi` and `websockets`. If the session accessibility bus is unavailable, run the driver in `dbus-run-session` with `GTK_A11Y=atspi`, `NO_AT_BRIDGE=0`, a fresh `XDG_RUNTIME_DIR`, and the original Wayland socket's absolute path as `WAYLAND_DISPLAY`.

Linux 的 Wayland 会话可运行 `teams_native_linux.py --server … --shell … --out …`，通过 AT-SPI 打开相同页面，并经 Desktop IPC 验证暂停和恢复。先运行 `just panel-tsx-bundle`，再运行 `cargo build --locked -p aleph-nsh-shell --no-default-features --features tsx-panel` 构建连接外部 Gateway 的宿主。Python 需安装 `pyatspi` 和 `websockets`。如果会话辅助功能总线不可用，可用 `dbus-run-session` 启动驱动，设置 `GTK_A11Y=atspi`、`NO_AT_BRIDGE=0`、新的 `XDG_RUNTIME_DIR`，并将原 Wayland 套接字的绝对路径设为 `WAYLAND_DISPLAY`。

On macOS, use the same native build and run `python3 qa/nsh_s2_shell/teams_native_macos.py --server target/debug/aleph-server --shell target/debug/aleph-nsh-shell --bundle interfaces/panel/out-bundle/bundle.nshc --out <new-directory>` from the repository root. The logged-in desktop must allow Accessibility access for the driver. The report includes the Gateway, Shell, and bundle SHA-256 and the IPC task state readback.

macOS 用相同的原生构建。从仓库根目录运行 `python3 qa/nsh_s2_shell/teams_native_macos.py --server target/debug/aleph-server --shell target/debug/aleph-nsh-shell --bundle interfaces/panel/out-bundle/bundle.nshc --out <新目录>`。已登录桌面需要为驱动开放辅助功能访问。报告记录 Gateway、Shell、bundle 的 SHA-256 与 IPC 任务状态回读。

Use `--teams-board-profile` instead of `--teams-workspace` to profile the shared paths. Each run records one board opening, 30 explicit refreshes with Protocol v1 frame sizes, and one measured opening each for Plan and Replay with their RPC methods. For a paired comparison, supply the same `--server`, browser and viewport, and point `--web` at each version’s packaged Panel in turn.

将 `--teams-workspace` 换成 `--teams-board-profile` 可测量两版共有的操作。每轮记录一次看板打开和 30 次显式刷新，并采集 Protocol v1 帧大小。计划和回放各测一次首次可用时间及 RPC 方法。对照测量使用相同的 `--server`、浏览器和视口，通过 `--web` 分别指定两版 Panel 产物。

To reproduce the Plan computation comparison against `47ebd4f1b2`, run `bun qa/nsh_s2_shell/teams_plan_profile.mjs` from the repository root. / 从仓库根目录运行 `bun qa/nsh_s2_shell/teams_plan_profile.mjs`，可复现与 `47ebd4f1b2` 的计划模型计算对照。

## Memory Nebula fixtures / 记忆星云夹具

`--gateway-behavior` 在 390 px 验证外观与回复模式书签、浏览器前进后退和刷新，再检查管理员提交的 Core 写入、即时读回及隔离配置内的 `behavior.output_mode`。/ At 390 px, `--gateway-behavior` checks the Appearance and Behavior bookmarks, browser history and reload, then verifies the administrator’s write, Core readback and persisted `behavior.output_mode`.

`--provider-settings --embedding-settings --execution-settings --skill-settings --session-tool-outputs` 验证五个子页书签和浏览器返回与前进，并刷新模型供应商子页。另起夹具运行 `--memory-settings`，从禁用的记忆配置验证记忆子页书签和持久化写入。/ These flags cover five Settings bookmarks and back and forward navigation, including a reload on model providers. Run `--memory-settings` in a separate fixture so it can test the Memory bookmark and persist the toggle from an initially disabled configuration.

Add `--provider-settings` to switch the default between two synthetic model providers. The fixture verifies both Core reads, the persisted default, and omission of credential fields at 390 px.

`--browser-settings` 使用开启严格幂等模式的真实 Gateway 验证打包后的 Web Panel。脚本检查自动读取配置和运行时、无效超时、两个已配对窗口编辑不同字段、刷新回读和 TOML 落盘，以及独立的能力开关、Runtimes 跳转与成员读取拒绝。配合 `--external-assets` 使用，分别在 1100 和 390 px 运行，各用独立输出目录。 / `--browser-settings` runs the packaged Web Panel against the real Gateway with strict idempotency enabled. It checks automatic config and runtime reads, invalid timeout input, edits to different fields from two paired windows, reload readback and persisted TOML, the separate capability toggle, the Runtimes route, and member read denial. Use `--external-assets` and run at 1100 and 390 px with separate output directories.

Add `--execution-settings` to change only the execution timeout, compare the confirmed Core configuration field by field, and verify the timeout on disk. The browser also records the Core reload verdict.

Add `--memory-raw` to exercise the scoped raw-record list, search and provenance against isolated Markdown records and the real Gateway index. Chromium at 390 px verifies two nonoverlapping pages, a submitted search, and exact-partition traces with and without citing notes. The fixture also checks that a citation from a foreign partition stays hidden and that switching records removes the old citation. / 加 `--memory-raw` 验证 390 px 原始记录分页、搜索、精确分区的反向追溯、外部分区引用隔离和切换后的清理。

Add `--session-history` to verify Settings against an isolated Gateway session store and archive index. Chromium at 390 px checks 21 visible records across two pages, the archived-status filter, omission of storage paths and exclusion of a foreign session. Use `--session-preview` to verify an inclusive UTC date range, search two indexed transcripts while excluding the foreign match, and open the allowed result in the same bounded Markdown preview. `--session-tool-outputs` also checks the tool output preview and clearing the output when switching back to the transcript.

`--skill-settings --memory-settings` checks saved Gateway settings against Core readback and fixture TOML. `--chat-model` runs a separate local provider fixture and verifies that the model selected in the 390 px Chat UI reaches the provider in its request. It also checks the on-demand Context RPC, compares the rendered counts against Core, refreshes the same session, and opens a new conversation to verify that the prior counts are cleared. `--chat-reasoning` checks the first send, a saved reasoning depth after reopening the conversation, and clearing that override. `--chat-approval` verifies one authorized approval for the selected conversation and checks the exact file written in the isolated workspace after Allow once. `--chat-attachments` uses Chromium’s file chooser at 390 px, removes a selected file, rejects an oversized file, and checks the exact retained text and PNG bytes and the fixture provider's image input. Add `--conversation-files` to verify that the scoped list omits download URLs, renders literal text and formatted Markdown, and decodes the exact PNG and JPEG bytes returned by the scoped preview. The Gateway check includes the four original attachment files.

`--chat-attachments` 验证浏览器文件选择、移除和大小限制，并比对 Gateway 留存的原始字节及测试模型收到的 PNG。加上 `--conversation-files` 可验证会话文件列表、纯文本及格式化 Markdown 预览，并核对 PNG 与 JPEG 解码和 Core 返回的原始字节。

`--embedding-settings` checks the active choice in Core and in the fixture TOML, with credentials omitted from both directory responses. / `--embedding-settings` 比对 Core 和测试 TOML 中的活动嵌入供应商，并检查两次目录响应均省略凭据。

`--chat-attachments --conversation-files` also checks the shared workspace at 390 and 1320 px, including pointer and keyboard resizing, preview continuity, and focus return. Use a Gateway that advertises `workspace_tray` to replay artifact, file-picker, and draft pinning through Core, with exact-byte download and draft reuse checks. Set `ALEPH_WORKSPACE_BENCHMARK=1` to record 25 measured file-list and text-preview operations following three warm-ups. The Linux native driver accepts `--chat-workspace` to check Files, Canvas, and the owner-scoped tray over local IPC. / 同时传入 `--chat-attachments --conversation-files` 可在 390 和 1320 px 验证共享工作区、键盘与鼠标调整宽度、预览连续性及焦点恢复。使用协商出 `workspace_tray` 的 Gateway 验证会话产物、文件选择器和草稿三种固定入口，逐字节比对下载并检查草稿复用。设置 `ALEPH_WORKSPACE_BENCHMARK=1` 可在三次预热后测量打开文件列表和纯文本预览各 25 次。Linux 原生驱动通过 `--chat-workspace` 检查本地 IPC 下的文件、画布和主体隔离托盘。

Set `ALEPH_WORKSPACE_TOGGLE=1` with the restored Panel to check compact Back, wide header collapse, and Canvas creation, save, and reopening over Gateway v1. / 使用恢复后的 Panel 并设置 `ALEPH_WORKSPACE_TOGGLE=1`，通过 Gateway v1 验证窄屏返回、宽屏标题栏收起，以及白板的新建、保存和重开。

Append `--nebula normal` to the replay above. It verifies two distinct Vault pages at 390 px, excludes the foreign partition, and opens the exact address returned by the list. It also opens the sources for two notes with the same path in different admitted partitions. The driver checks the exact `memory.trace` requests, available and unavailable source rows, and removal of the previous note's sources. Repeat with `--reverse-proxy` in a fresh output directory. / 加 `--nebula normal` 验证 390 px Vault 分页、分区可见范围，以及同路径笔记的精确分区来源请求、来源状态和切换后的清理。使用全新输出目录加 `--reverse-proxy` 复跑。

Use fresh output directories with `--nebula dense` and `--nebula off` to check dense links and a mounted-but-unavailable runtime. For native interaction, compile `swiftc -O qa/nsh_s3_chat/native-view.swift -o /tmp/native-view` and pass `--native-view /tmp/native-view`. The runner then selects the exact personal note and opens its 500-note neighborhood in the dense case. `--web-only` omits the `--shell` and `--winlist` requirements and runs real Gateway + Chrome on hosts without the macOS embedding. Use `ALEPH_BROWSER_LIVE_CHROME_PATH` to name the installed Chrome and pass the package directory containing `index.html` to `--web`.

`--web-only --nebula-only --nebula {normal,dense,off}` pairs with the real Gateway and runs the selected Galaxy scenario directly. Use the full replay for the surrounding Vault routes and other Panel scenarios. / `--web-only --nebula-only --nebula {normal,dense,off}` 在真实 Gateway 配对后直接运行所选星图场景。Vault 周边路由与其他 Panel 场景使用完整回放。

Set `ALEPH_NEBULA_PAIRED_SAMPLE=1` to replay the common Galaxy path on both packages. It samples the 100-node overview and the dense fixture’s 500-node neighborhood with reduced motion enabled. Keep the same Core binary, Chrome and viewport across both runs, and supply separate output directories. The report counts Canvas 2D replay calls and samples time from `clearRect` to the final `restore`, plus browser frame intervals. Run `node qa/memory/nebula_viewport_bench.mjs --baseline <revision>` separately for projection, culling and clipping. / 设置 `ALEPH_NEBULA_PAIRED_SAMPLE=1` 可在两版产物上关闭动效并回放共通的星图路径，测量 100 节点总览与密集夹具的 500 节点邻域。使用同一 Core、Chrome 和视口，输出到不同目录。报告统计 Canvas 2D 绘图调用次数、从 `clearRect` 到最终 `restore` 的耗时和浏览器帧间隔。使用上述 Node 命令单独测量投影、裁剪和可见性计算。

加 `ALEPH_NEBULA_HOVER_SAMPLE=1` 可另测固定相机上的悬停进入与离开。 / Add `ALEPH_NEBULA_HOVER_SAMPLE=1` to separately sample pointer entry and exit with a fixed camera.

Run a separate `--nebula normal` replay against the current package with `ALEPH_NEBULA_MOTION_SAMPLE=1`. It counts idle redraws and distinct node-center frames with motion enabled and checks the pause during drag, resumption, simulated document visibility changes, reduced motion, and teardown. Add `--nebula-conflict` to cover revision conflicts and retry. Run `--memory-settings` separately with no `--nebula` argument so the fixture starts with Memory disabled. / 对当前构建另用 `--nebula normal` 和 `ALEPH_NEBULA_MOTION_SAMPLE=1` 回放，统计开启动效后的静置重绘次数与不同节点坐标的帧数，验证拖拽暂停与恢复、模拟文档可见性变化、减少动态效果以及退出星图后的停止。加 `--nebula-conflict` 验证修订冲突与重试。单独运行 `--memory-settings`，省略 `--nebula`，让设置夹具从停用 Memory 开始。

The Windows NSH development host can replay the production Canvas and search control with a synthetic graph. / Windows NSH 开发宿主可使用合成图复验生产 Canvas 和搜索控件。

```bash
nsh test qa/nsh_s2_shell/native-galaxy/App.test.tsx --target windows
```

Normal and dense fixtures put same-path notes in separate partitions. The driver checks painted pixels in the 100-note overview, samples Chrome animation-frame intervals over 12 zoom-in/out cycles, opens an actual painted node, resolves the exact personal note, verifies foreign notes are absent, and records framed graph/detail byte counts. The dense fixture also checks a painted 500-note neighborhood. The normal fixture edits the selected note, renames it, then confirms deletion through the UI. The oversized detail must return one bounded error. Animation-frame intervals include idle and vsync time. The runner uses an isolated Gateway, pairing state and note corpus.

普通与密集用例使用隔离的同路径笔记夹具。密集用例验证 500 节点聚焦画布，普通用例验证 Markdown 编辑、改名与确认删除，停用用例验证入口仍存在且读取明确失败。`--web-only` 记录浏览器路径，桌面 IPC 由独立的 macOS 阶段记录。绘图预算、拾取与相似边的快速回归可用 Node.js 22.18+ 运行：

```bash
node --test interfaces/panel/modules/nebulaViewport.test.mjs
```

`verify_cron_memory_delivery.py` 启动隔离 Core，验证真实定时器在永久失败后写入一条 Memory 告警，并核对 SQLite 任务状态。/ The isolated Core verifies one Memory alert after a permanent job failure and checks the SQLite job state.

```bash
python3 qa/nsh_s2_shell/verify_cron_memory_delivery.py \
  --server target/debug/aleph-server \
  --web 'interfaces/panel/out-web/Aleph Panel' \
  --out /tmp/aleph-cron-memory-delivery
```
