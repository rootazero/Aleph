# 原生浏览工作区双内核验证 / Native browser workspace dual-engine evidence

## 路径与环境 / Path and environment

基线为 `1645f729b00fb9ddc50e8f510cdd3a1644208ec8`。该版本没有原生工作区入口或 `browser.workspace`，因此无法在同一入口、同一操作下测量改造前延迟。以下测量比较新工作区内的两种引擎与冷热启动阶段。 / The base revision predates both the native workspace entry and `browser.workspace`, so it has no latency baseline for the same entry point and operation. The measurements below compare the engines and launch stages within the new workspace.

Apple M3 Max，macOS 27.2.1 arm64，Rust 1.99.1，NSH 0.8.0，Obscura 0.2.7，Google Chrome 158.0.8127.108。Gateway 与 Browser Provider 使用本工作树的 dev 构建。QA 使用独立 Home 和回环 HTTP fixture，按安装器契约校验并装配私有 Provider 目录。 / The run used dev builds from this worktree on Apple M3 Max with macOS 27.2.1 arm64, Rust 1.99.1, NSH 0.8.0, Obscura 0.2.7 and Google Chrome 158.0.8127.108. The fixture uses an isolated home and loopback HTTP server, and stages the private Provider through the installer contract.

## 行为 / Behavior

| 检查 / Check | 结果 / Result |
| --- | --- |
| macOS Gateway Desktop IPC，真实 Obscura 和 Chrome / macOS Gateway Desktop IPC with real engines | 通过。拒绝 `file:`，Obscura 打开两页，显式交接其中一页，保持逻辑 ID、增加绑定代并拒绝旧代输入。点击在 Chromium 页内导航，仍可读取 Obscura 兄弟页，关闭后列表为空。 / Passed. The fixture rejects `file:`, opens two Obscura tabs, hands one off under the same ID with a new generation, rejects input for the old generation, follows a click in Chromium, reads the Obscura sibling and closes both tabs. |
| macOS 原生 NSH 窗口 / macOS native NSH window | 通过。通过真实窗口从 Chat 进入浏览工作区，输入回环地址，查看 Obscura 画面，点击 Chromium 恢复后验证页面内链接，返回 Chat。夹具向本次 Shell 发送 SIGTERM，实际退出码为 −15。 / Passed. The real window opened Browser from Chat, entered the loopback URL, displayed the Obscura page, recovered into Chromium, followed a page link and returned to Chat. The fixture sent SIGTERM to its own Shell process, which exited with −15. |
| macOS Gateway 停机 / Gateway shutdown | 同一生产构建的独立 IPC 演练中，SIGTERM 后 0.055 s 探测到监听关闭，0.106 s 观察到 Core 退出，实际退出码为 0。 / In an isolated IPC run of the same production build, the listener closed within 0.055 s of SIGTERM and Core exited with status 0 within 0.106 s. |
| 自动交接 / Automatic handoff | 真实 Provider 状态机配脚本化 CDP。生成精确的 `Page.captureScreenshot` `-32601`，验证无效候选回收、保留原页、一次尝试、有效候选提交、旧代失效和原目标回收。 / The production Provider state machine uses scripted CDP to generate the exact unsupported response and verify candidate cleanup, retained source, a single attempt, commit with a valid frame, stale generation rejection and source retirement. |
| Provider 全量库测试 / Full Provider library suite | 基线 949 通过、7 失败、4 忽略。改造后 951 通过、7 失败、4 忽略，同一组失败。 / 949 passed, 7 failed, 4 ignored at baseline. 951 passed, 7 failed, 4 ignored after the change, with the same failing cases. |
| 协议与 Desktop IPC 库测试 / Protocol and Desktop IPC library tests | 浏览器协议测试 10 通过。`aleph-client` 的 `local_ipc` 组在基线和改造后均 8 通过、1 失败，同一语音取消测试在 5 s 内未收到预期响应。 / All 10 browser protocol tests passed. The `aleph-client` `local_ipc` suite returned 8 passes and 1 failure on both revisions. The same voice-abort test timed out at 5 s. |

七个基线失败涵盖 Chromium 启动参数断言与 macOS Playwright 托管会话测试，后者受平台进程 containment 约束。 / The seven baseline failures cover a Chromium argument assertion and macOS managed Playwright tests affected by process containment requirements.

## 测量 / Measurements

计时从 QA 客户端提交动作到 SDK 线上的首个可用 JPEG 返回。单帧计时为 Desktop IPC 往返加快照和传输，最终屏幕刷新时间需要单独测量。冷样本指该次运行首次启动对应引擎，样本量为 1，宿主文件缓存可能已热。p95 使用 nearest-rank，小样本的 p95 为最大观测值。 / Measurements span the fixture's Desktop IPC request through a usable JPEG reply. Frame capture measures RPC round-trip, capture and delivery. Screen paint would require a separate measurement. Cold means the first launch of the engine within the run and contains one observation. Host caches may be warm. The nearest-rank p95 is the maximum for these sample sizes.

| Desktop IPC 操作 / Desktop IPC operation | 样本 / n | p50 (ms) | p95 (ms) |
| --- | ---: | ---: | ---: |
| Obscura 冷启动首帧 / Cold first frame | 1 | 135.2 | 135.2 |
| Obscura 暖引擎新页首帧 / New tab on a warm engine | 8 | 23.25 | 24.4 |
| Obscura 暖导航到首帧 / Warm navigation through first frame | 8 | 19.45 | 20.1 |
| Chromium 暖导航到首帧 / Warm navigation through first frame | 8 | 48.55 | 67.1 |
| Obscura 单帧 / Frame capture | 8 | 13.05 | 13.3 |
| Chromium 单帧 / Frame capture | 8 | 27.65 | 56.8 |
| Chromium 冷交接 / Cold handoff | 1 | 969.7 | 969.7 |
| Chromium 暖交接 / Warm handoff | 7 | 165.5 | 582.0 |

首次 provision 后的一次独立运行中，Obscura 冷首帧为 5,562.1 ms。上表后续运行的冷样本为 135.2 ms。两次宿主缓存状态未知，分别保留观测。 / A separate run immediately after provisioning recorded 5,562.1 ms to Obscura's first frame. The later run above recorded 135.2 ms. The host cache state was unknown, and the observations are recorded separately.

| 阶段 / Phase | Gateway 后代进程 / Descendants | RSS 合计 / Summed RSS (KiB) |
| --- | ---: | ---: |
| Obscura 一页 / One Obscura tab | 3 | 208,992 |
| 交接后 Obscura 与 Chromium 各一页 / One tab per engine after handoff | 15 | 1,180,944 |

每阶段各一个 `ps` 快照，包含 Provider 和引擎后代，排除 Gateway 本身。RSS 求和会重复计入共享页。 / One `ps` snapshot per phase includes the Provider and engine descendants and excludes Gateway. Summed RSS counts shared pages in each process that maps them.

计时样本保存在隔离夹具目录 `target/browser-baseline/native-workspace-verified-1/metrics.json`，SHA-256 为 `d25ff1244cb0af093562f6845dab946f13fc798694653d8c36eefdb55060f92d`。独立停机报告 `target/browser-baseline/ipc-shutdown-verified/shutdown.json` 的 SHA-256 为 `14308ec3a6c657fa634915fa0c16b87ddae09deefdd4a3804a158f56ea627e65`。 / The fixture retained the timing samples and independent shutdown report at the paths and hashes above.

## 代码计数 / Code count

按相同触及路径比较 Rust、TypeScript 与 TSX 文件的物理行，含注释、空行和内联测试，新文件基线为 0。独立 QA、文档和锁文件不计入。 / Physical lines in the same touched Rust, TypeScript and TSX paths include comments, blank lines and inline tests. New files start at zero. Standalone QA, documentation and the lockfile are outside the count.

| 区域 / Area | 路径 / Paths | 基线 / Before | 改造后 / After | Δ |
| --- | ---: | ---: | ---: | ---: |
| Provider 与接口 crate / Provider and wire crates | 11 | 10,591 | 11,392 | +801 |
| 共享协议 / Shared protocol | 2 | 177 | 246 | +69 |
| Core Gateway | 6 | 10,668 | 10,739 | +71 |
| Desktop host | 1 | 919 | 934 | +15 |
| NSH Panel | 4 | 1,332 | 1,580 | +248 |
| 合计 / Total | 24 | 23,687 | 24,891 | +1,204 |

复用 CDP 目标创建、截图、输入和 ProfileManager。`cdp_backend/tabs.rs` 将目标创建提为共用路径，工作区扩展仍增加了生产路径的代码量。100× 速度目标缺少同路径基线，50% 减量目标未达成。 / The workspace reuses CDP target creation, screenshots, input and ProfileManager. `cdp_backend/tabs.rs` extracts the common target-creation path. The workspace adds code to the measured production paths. The 100× speed goal lacks a like-for-like baseline, and the 50% line reduction was not reached.

## 同源打包与 Web 对照 / Same-source packages and Web control

生产功能以 `396845b63fa5e1ae280fa9624cc6db7ac78f94bd` 为打包点，Git tree 为 `37a77d9177df1f66f9e09d39464eae5f3f8f4a5a`。两台 PVE 主机以固定 SSH 主机密钥核对源码对象、Git tree、子模块对象和输入资产。 / The production package inputs are pinned to that commit and tree. Both PVE hosts verified the source objects, tree, submodule objects and input assets using pinned SSH host keys.

| 输入 / Input | 固定值 / Pinned identity |
| --- | --- |
| Plugins gitlink | `b35ad47fe8eec3196b2dee70e51eadeacf3a620c` |
| Skills gitlink | `6c90f1b707378788e62db94ee00732f7b7feaa37` |
| Source Git objects tar SHA-256 | `50bd881df6a0027eb6ee9911cecc63c6a77c9c39c1122532adda8a0ea43949ca` |
| NSH Web tar SHA-256 | `eb9e449f1cbe269d9754bfbd8eb21dc719875d01b7f0e32b4c5b7d623677a64f` |
| Ubuntu 24.04 amd64 build image ID | `sha256:bd3b1d444edb73ca9cd64dffff71a2c41337e9bda92826a4d0f3e0b02733b1f9` |
| Ubuntu 24.04 amd64 base image ID | `sha256:562111b88caa79c71391c0c4d3c2114a7d5c35915c20561fd893cb1e07929e6b` |
| Linux Obscura 0.2.7 archive SHA-256 | `11b53d27cd743e00e196e216920e7f3f794cf378e3f1792b8d25d3beabaf9cad` |

### macOS arm64 发行包 / macOS arm64 package

使用本地隔离签名生成 `Aleph-26.9.1-macos-aarch64.tar.gz`，SHA-256 为 `a68a7862a99f333220383aba26cf661621c92022f7f264647376a8bd608ec4f6`。解包后通过 `codesign --verify --deep --strict`，原生 Shell 经打包默认 Local 发现真实 Desktop IPC，完成 Chat 打开浏览器、Obscura 首帧、Chromium 恢复、页面链接点击及返回 Chat。独立菜单夹具从自身拉起 Core，经 `Quit Aleph and Stop Server` 正常退出，监听端口在 0.890 秒关闭，Shell 在 0.953 秒退出，Core PID 已回收。 / The locally signed archive passed strict recursive signature verification. The unpacked native Shell discovered real Desktop IPC through bundled Local and exercised Chat, the Obscura frame, Chromium recovery, a page link and return to Chat. In a separate fixture the Shell started its own Core and quit through the native menu. The listener closed in 0.890 seconds, the Shell exited in 0.953 seconds and the Core process was reaped.

`nsh-updater` 0.8.0 通过隔离开发签名清单完整替换 App，验证候选和回退 App 签名。分别以真实 Gateway RPC 读取旧对话、续写候选对话并确认原配对设备身份。回退、重新装入候选及恢复停机 SQLite 快照后再次读取，两组夹具各五次 Core 均以 `0` 退出。快照检查使用 Core 锁定的 SQLite 3.53.2。 / With an isolated development signing manifest, `nsh-updater` 0.8.0 replaced the full app and verified signatures on the candidate and restored app. Real Gateway RPC read the earlier conversation, continued it on the candidate and identified the original paired device. Both fixtures repeated the reads after rollback, candidate reinstall and stopped SQLite snapshot recovery. Each fixture recorded five clean Core exits. The SQLite snapshot was inspected with the Core-pinned 3.53.2 build.

发行包数据取同一回环页面和固定 viewport，单位为 ms。端口与 Core 在独立停止夹具分别于 0.050 秒和 0.104 秒结束，Core 退出码 `0`。 / Release measurements use the same loopback page and viewport. In the stop-pipe fixture the listener closed in 0.050 seconds and Core exited with code `0` in 0.104 seconds.

| 发行包项目 / Release measurement | n | p50 | p95 |
| --- | ---: | ---: | ---: |
| Obscura 冷首帧 / Cold first frame | 1 | 140.4 | 140.4 |
| Obscura 暖首帧 / Warm first frame | 8 | 19.7 | 20.0 |
| Obscura 暖导航 / Warm navigation | 8 | 15.8 | 16.3 |
| Chromium 暖导航 / Warm navigation | 8 | 65.9 | 67.2 |
| Obscura 取帧 / Frame | 8 | 11.05 | 12.3 |
| Chromium 取帧 / Frame | 8 | 49.0 | 49.8 |
| Chromium 冷交接 / Cold handoff | 1 | 814.6 | 814.6 |
| Chromium 暖交接 / Warm handoff | 7 | 152.6 | 588.4 |

发行包单引擎与双引擎快照分别为 3 与 15 个后代进程、201,184 与 1,171,552 KiB RSS。 / The release snapshots recorded 3 and 15 descendants with summed RSS of 201,184 and 1,171,552 KiB, respectively.

以下文件位于本地 `target/browser-baseline/pve-source-396845b63/`。 / The following files are retained under the local fixture directory above.

| 实机证据 / Evidence | SHA-256 |
| --- | --- |
| `macos-bundled-routing-2/metrics.json` | `47050905e1d21d81945e07619b0733f77c5a7a3ad78a69b3b364877634d41e5d` |
| `macos-bundled-routing-2/shutdown.json` | `699291db07dd37407fecb8e11f6a19e6fb1c193ece611645371997e4f2aa050a` |
| `macos-menu-verified.json` | `2d792d30cf17eb29de539121444358caca5ac3cccb51fca3d1e3dea2589aa4f6` |
| `updater-ref/macos-replacement.log` | `f7f4169d7b056ea9f6a240f215e30f302df118e377ee605ed353f2102f574516` |
| `updater-ref/macos-chat.log` | `66b7321eccd5e93f3702b6eead18d73bfa344d6c5503c2c46c0137e31534b799` |
| `updater-ref/macos-devices-exact.log` | `a26b1637a2864ace7152482d73976642abd717e73d77932b4772eb6c724dfc04` |

### Debian 13 x86_64 发行包 / Debian 13 x86_64 package

Ubuntu 24.04 amd64 构建镜像为 `sha256:bd3b1d444edb73ca9cd64dffff71a2c41337e9bda92826a4d0f3e0b02733b1f9`，基础镜像为 `sha256:562111b88caa79c71391c0c4d3c2114a7d5c35915c20561fd893cb1e07929e6b`。构建子进程退出码 `0`，归档 `Aleph-26.9.1-linux-x86_64.tar.gz` 的 SHA-256 为 `df29a6ede2e9ed155affa0c9477a18db67066e4b2eafdbc12a3b259e5a8f48f6`，本地和远端均核对一致。构建后复查本次临时 swap 已移除。 / The pinned Ubuntu amd64 build exited `0`. Local and remote archive hashes matched, and a follow-up check confirmed the fixture swap was removed.

在保留 `zou` 实际 UID 的独立网络命名空间内，以 Xvfb、D-Bus、Openbox 和 AT-SPI 验证真实 GTK 窗口。在原生 Chat 内打开浏览工作区，展示 Obscura 和恢复后的 Chromium 页面并返回 Chat。真实 Core、Shell 和浏览验证子进程均以 `0` 退出，监听关闭用时 0.051 秒，Core 实际退出用时 0.151 秒。独立签名替换夹具完整安装候选、回退和恢复停机快照，真实 RPC 和 SQLite 3.53.2 验证对话与配对身份，三项子进程结果为 `0`。外层 Bash 监控在收集子结果后因运行期间脚本被更新退出 `2`，保留该退出码。 / The native GTK window exercised Chat, both engines and return to Chat inside an isolated network namespace that preserved the real `zou` UID. The Core, Shell and browser driver exited `0`. The separate signed replacement fixture verified complete application replacement, rollback, stopped snapshot recovery, conversations and pairing identity with real RPC and SQLite 3.53.2. All three replay children exited `0`. The Bash monitor retained exit `2` after its file was updated during execution.

IBus 复测先建立独立 D-Bus 会话，再启动 Xvfb，向 D-Bus 激活环境同步显示和运行目录，通过私有 IBus socket 选择 `libpinyin`。夹具以普通回环 HTTP 启动打包 Local，待 Openbox 就绪后启动 Shell。按键 `zhongguo` 和选择 `1` 在实际 GTK 输入框中组合出「中国」，Enter 后 Core 恰好持久化一条。浏览器、IBus 和总体验收退出码均为 `0`。`debian-results/linux-validation-v4.log` 的 SHA-256 为 `4be5102b65376edf2f2f391f44f03ad9dda25e7e6a1ef9d9ce467a1101d05df5`。 / The passing IBus run created D-Bus before Xvfb, synchronized the display and runtime directory with D-Bus, and selected `libpinyin` on a private socket. The bundled Local fixture used plain loopback HTTP and waited for Openbox. Physical keys composed `中国` in GTK, and Enter persisted exactly one message in Core. The browser, IBus and aggregate drivers each exited `0`.

| 发行包项目 / Release measurement | n | p50 ms | p95 ms |
| --- | ---: | ---: | ---: |
| Obscura 冷首帧 / Cold first frame | 1 | 124.4 | 124.4 |
| Obscura 暖首帧 / Warm first frame | 8 | 107.4 | 164.7 |
| Obscura 暖导航 / Warm navigation | 8 | 72.6 | 96.7 |
| Chromium 暖导航 / Warm navigation | 8 | 136.6 | 230.4 |
| Obscura 取帧 / Frame | 8 | 65.35 | 91.4 |
| Chromium 取帧 / Frame | 8 | 66.0 | 84.1 |
| Chromium 冷交接 / Cold handoff | 1 | 1272.0 | 1272.0 |
| Chromium 暖交接 / Warm handoff | 7 | 277.9 | 333.5 |

单引擎和双引擎样本分别为 2 与 14 个后代进程，RSS 合计 67,232 与 1,179,716 KiB。原始数据保存在本地 `debian-results/validation.djqo8yP1/browser/`，`metrics.json` SHA-256 为 `36b7a50bf046dc3a4a69fbd3d0961d3daf588997c851823abc55b1dde78b2961`，`shutdown.json` 为 `b7a658182c024f5e07377f8538a023799471c36a1305c0208cced77b043814f1`。 / The engine snapshots captured 2 and 14 descendants with 67,232 and 1,179,716 KiB summed RSS. The raw measurements and shutdown timings are stored at the stated hashes.

### Windows x64 MSVC 发行包 / Windows x64 MSVC package

`Windows-test` 使用 Visual Studio x64 开发环境及 `x86_64-pc-windows-msvc` Rust 1.99.1 构建。`windows-build.exit` 记录 `BUILD_EXIT=0`，`zou` 的 `Interactive` / `Limited` 构建任务结果为 `0`。外层 `Start-Process` 的子进程退出码文件为空，保留该文件和构建脚本自身的结果。ZIP 发行资产 `Aleph-26.9.1-windows-x86_64.zip` 的本地、远端 SHA-256 均为 `8a5e388e701f6dde175e403748db516e54f6ac4a9a7aee37433a5cfa28b20e4e`。产物还包含 Inno Setup 源文件 `Aleph.iss`。 / The Visual Studio x64 development environment built with Rust 1.99.1 targeting `x86_64-pc-windows-msvc`. The build script and the interactive Limited task reported success. The outer worker's exit-code file was empty and is retained alongside the build script's own result. The release ZIP matched at both ends. The output also contains the Inno Setup source file `Aleph.iss`.

在本机对 ZIP 生成隔离开发签名清单，`Windows-test` 使用 `nsh-updater` 0.8.0 验证签名，完整替换和回退安装目录。通过真实 RPC 和 Core 锁定的 SQLite 3.53.2，验证升级前对话、候选续写、回退后可读、重新装入候选、恢复停机快照以及原配对设备继续可用。替换和两项数据回放均以 `0` 退出。 / A locally generated development signing manifest authenticated the ZIP. `nsh-updater` 0.8.0 replaced and restored the full installation. Real RPC and Core-pinned SQLite 3.53.2 verified conversation and paired identity across upgrade, rollback, candidate reinstall and stopped snapshot recovery. The updater and both data replays exited `0`.

原生交互任务在 `quser` 确认的 Console Session 1 内运行，检查 `zou`、非提权和前台窗口拥有者，再发送实际按键。经 GUI 兑换一次性票据后打开 Remote Chat，确认浏览工作区入口隐藏。Microsoft Pinyin 的实际预编辑为 `ni`，空格提交「你」，发送后由 SQLite 3.53.2 读取且仅出现一次。通过原生 Win32 Save As 先取消，再保存，验证对话框的拥有者、原始字节及目录无临时文件。Core 驱动和计划任务退出码均为 `0`，监听关闭与 Core 退出均在 0.516 秒内观察到。关闭窗口成功，随后夹具清理仍在后台驻留的 Shell，记录进程退出值 `-1`。 / The native interaction ran in the active, unelevated `zou` console session with foreground ownership checks before input. After redeeming a one-use ticket in the GUI, Remote Chat kept the workspace entry hidden. Microsoft Pinyin produced a real `ni` preedit and committed `你` on Space. The pinned SQLite build found exactly one sent event. The owned Win32 Save As dialog was canceled and then used to save the original bytes, leaving only the expected file. The Core driver and scheduled task exited `0`. Listener closure and Core exit were both observed at 0.516 seconds. The window closed and fixture cleanup stopped the resident Shell, whose process exit was recorded as `-1`.

初轮扩展检查曾发现 Sessions 搜索框按 ArrowDown 后仍持有焦点。该键盘导航检查独立于本次 Pinyin 和 Save As 验收，首轮日志保留。数据库复测使用 `mode=ro` 读取仍存在的 WAL。Windows 原生浏览工作区依赖可用的 Native Local 路径。 / An extended first run found that the Sessions search field retained focus on ArrowDown. Its log preserves the separate keyboard-navigation finding. The database rerun used `mode=ro` so it could read the existing WAL. The Windows native browser workspace depends on a working Native Local path.

| Windows 实机证据 / Evidence | SHA-256 |
| --- | --- |
| `windows-build-result.log` | `2cb2395ca4ed3d5f9cb6ada2db36e4c693647ea05544d54440d017744e56fee2` |
| `windows-results/native-report.json` | `77cffd8d2f0b54718ce2958a557d958c063c8a8738dd9d956560bb698cc919d3` |
| `windows-results/core-report.json` | `61b1caa88355adda47aa56c3d942ff87590bc52337c127c12ecaaef69de4bf66` |
| `windows-results/native-chat.png` | `814cef9a3732f1a666a09cfbb48c910bd6647b19587566cf7eaac44c4177ef71` |
| `windows-results/receipt.exit` | `62298264ecd73f658ebbfeb36edc768b8c81fd84c51658139109e16506f3defb` |
| `windows-release-replacement.log` | `f981b6e3a5d5debf242506004aa2631cd9691047602fcc1286823ec0b4f650bd` |

保留在同一隔离目录的 Windows 重跑入口为 `python3 rerun-windows-native.py windows-native-replay`。它校验上传的 UI 和 Core 夹具摘要后通过固定 SSH 主机启动交互计划任务。签名替换入口为 `bash sign-pve-archive.sh windows`，随后 `python3 windows-package-run.py "$PWD"`。PVE 夹具布局与重建步骤见[原 PVE 构建与实机回执](2026-11-30-nsh-s6-pve-source-receipt.md)和[三平台整包回执](2026-12-01-nsh-s6-final-package-receipt.md)。 / The same private fixture retains the native replay and archive signing commands. Native replay verifies the uploaded UI and Core drivers and starts the Limited interactive task over pinned SSH. The original PVE receipts describe the fixture layout and reconstruction.

### Web TLS

本机 Web 初测中，Chromium 加载 WASM 后，Gateway CSP 拦截 NSH 0.8.0 运行时创建的内联 import map，随后无法解析 `nsh`。原工作树产物在相同 Gateway 的 1100 px 原生 TLS 路径复现此故障。 / In the initial local Web run, Chromium loaded WASM before Gateway CSP blocked NSH 0.8.0's generated import map, leaving `nsh` unresolved. The original worktree artifact reproduced that failure at 1100 px over native TLS on the same Gateway.

Debian 同源整包以仅安装到夹具 NSS 存储的 CA 验证主机名。真实 Chromium 在原生 TLS 和受信反代各 390 px、1100 px 四格完成会话协议测试，退出码均为 `0`。各格记录过期和已用票据 `401`、配对 `204`、旧凭据冲突 `409`、旧协议正常请求 `204`、匿名 WS 拒绝、新 WS 保持同一身份，以及同源 `Secure`、`HttpOnly`、`SameSite=Strict` Cookie。同一整包的独立 Web UI 四格均超时，首个断言位于旧凭据页面等待。原始日志分别保存在 `debian-results/tls.bDveLsiq/` 与 `debian-results/tls.8xxcrzoC/`。 / The exact Debian package passed the browser-level session protocol in four cells with hostname validation and a CA trusted only by the fixture NSS store. The cells covered native TLS and trusted proxy at 390 and 1100 px. They recorded expired and reused tickets, pairing, legacy credential handling, anonymous WebSocket rejection, identity continuity and the same-origin cookie attributes. The separate Web UI driver timed out in all four cells while waiting for the legacy credential page. The two log sets are retained separately.

运行方式见 [QA 指南 / QA guide](../../../qa/README.md#native-desktop-browser-workspace--原生桌面浏览工作区)。 / See the QA guide for reproduction commands.
