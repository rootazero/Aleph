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

### Web TLS

真实 Chromium 在 390 px 和 1100 px 都成功加载 WASM，原生 TLS 与受控 TLS 反代均在配对前失败。Gateway CSP 拦截 NSH 0.8.0 运行时创建的内联 import map，浏览器随后无法解析 `nsh` 模块。以原工作树现有 Web 产物作为对照，在相同 Gateway 的 1100 px 原生 TLS 路径复现了同样的错误。配对 Cookie、WebSocket、旧票据和设备接续结果因此仍未得到这次 Web 运行的验证。 / Real Chromium loaded the WASM at 390 px and 1100 px, but both native TLS and the controlled TLS proxy runs stopped before pairing. Gateway CSP blocked NSH 0.8.0's runtime-generated import map, leaving the browser unable to resolve `nsh`. The existing Web artifact from the original worktree reproduced the same failure against the same Gateway at 1100 px over native TLS. These runs could not exercise pairing cookies, authenticated WebSocket, expired tickets or device continuity.

运行方式见 [QA 指南 / QA guide](../../../qa/README.md#native-desktop-browser-workspace--原生桌面浏览工作区)。 / See the QA guide for reproduction commands.
