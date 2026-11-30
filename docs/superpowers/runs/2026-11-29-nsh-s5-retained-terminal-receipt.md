# S5 Terminal 保留入口验收 / Retained Terminal verification

## Terminal 所有者调用点 / Terminal ownership call sites

`a14554699` 移除了旧 `pty.list` 实现及其 ambient actor 调用。保留的两个调用分别比较当前会话所有者和进程日志中退出的会话所有者。测试台账据此从三处更新到两处。使用仓库实际扫描器编译同一个守卫，旧台账复现失败，更新后的台账通过。

`a14554699` removed the legacy `pty.list` implementation and its ambient actor lookup. The two remaining uses compare ownership for an addressed session and for an exited session in the process journal. The test census now counts two. Running the same guard with the repository scanner reproduced the failure before the update and passed afterward.

A fresh Core build also passed 57 targeted visibility, Terminal and PTY handler tests. The two tests that require a native Terminal provider passed separately using the verified macOS package binary.

重新编译 Core 后，57 项可见性、Terminal 和 PTY handler 测试通过。另用已核验的 macOS 整包 Terminal provider 单独通过两项需要原生可执行文件的测试。

| 证据 / Evidence | SHA-256 |
|---|---|
| Test-only patch from `e7edea0a0` | `ca8d1b73922d0c7d3e1ee5bcf4a417bebbf8655ca6662f3e85ba3e505e418045` |
| Previous census failing | `db2653d5432a0f9ef87db8acaaf471c8dd3aa6150ba740c0175a141888ea1a30` |
| Updated census passing | `ca666dd62cabc308480d1324377b1c5b89ea879f751d85c1de2dd6a299ef4eef` |
| Fresh targeted Core suite | `9df8772a6b541381d050020b415a13e43775ae38274ab79ceae3334abf302e29` |
| Standalone provider tests | `ddc48ab2d6ef2c565f852af5edba9eace5dcc11a1d3804546a823a83e0a6b934` |
| Extracted macOS Terminal provider | `9477b20540e7a6592bb2050ce0eb9952174b31b978dab79254983de4ff6f51fe` |

## Terminal 主题守卫复验 / Terminal topic guard verification

扩大的 Gateway 回归发现 `PtyManager` 的动态事件参数让主题守卫无法解析原有两个发布点。将 `PTY_SCREEN_TOPIC` 和 `PTY_EXIT_TOPIC` 直接传给原有事件总线，沿用已有载荷、发布顺序和所有者分类。从 `692f1ba75` 应用下列补丁后重新编译，Terminal 管理器、事件分类、连接准入和 v1 路由共 70 项通过。默认忽略的一项真实 Chromium WebSocket 测试单独执行通过。

The broader Gateway suite found that the dynamic argument in `PtyManager` hid two existing publications from the source census. Both publications now pass the protocol topic constants directly to the same event bus, with the existing payloads, publication order and owner classification. A fresh build from `692f1ba75` plus the patch below passed 70 Terminal manager, event visibility, connection admission and v1 routing tests. The Chromium WebSocket test, ignored by default, passed when run separately.

| 证据 / Evidence | SHA-256 |
|---|---|
| `src/gateway/pty/manager.rs` patch | `5ba52e247c84e7bb201e6a7160754550b40b25f630334b7a7e6021d549dab818` |
| Targeted Core suite | `abf04c97b83948bb6206f62c0ce44143d16fef397211938d855007d2b289511e` |
| Live Chromium WebSocket test | `e8fbb2039869fb57009cd57269858abe98c7339444fc1b402b1bc75cf38cda95` |

## Lima ARM64 浏览器验收 / Lima ARM64 browser verification

在专用 Lima `qa-min` Ubuntu 24.04 ARM64 上，对实际 Gateway 和生产 Leptos `/terminal` 入口做了有界浏览器验收，并独立检查 Core 历史记录授权。测试使用隔离的 Gateway、HOME 和工作区，Gateway 在各轮结束时退出。/ These checks exercised the production Leptos terminal in the dedicated Lima guest and checked Core history authorization separately. Each run used a disposable Gateway, home and workspace.

| 项目 / Check | 结果 / Result |
| --- | --- |
| 保留入口 / Retained entry | Chromium 从 Chat 进入 `/terminal`，先订阅再列出终端。显式创建和关闭各产生一次 RPC。DOM 粘贴输入进入实际 PTY，Canvas 显示包含 `甲` 的输出；将窗口缩小后实际终端帧从 48×130 变为 44×112。/ Chromium painted the UTF-8 fixture output and the actual PTY frame reflected the resize. |
| 生命周期 / Lifecycle | 离开路由释放两项订阅，返回后重新列出并附接同一会话。模拟浏览器断线时保留已确认画面；恢复后换用新连接并重新绘制，离线键入没有重放。/ Leaving released both subscriptions. Route return and transport recovery reattached the same session without replaying offline input. |
| 授权 / Authorization | 用私有网络命名空间运行 `qa/terminal/history_access.py`。拥有者可读取分页和恢复主屏游标；另一个配对管理员读取返回 `-32602`，与不存在的会话一致，配对成员返回 `-32000`。/ The owner paged history and restored the primary cursor. A different paired admin saw the same rejection as for a nonexistent session, and the paired member was denied. |
| 浏览器 IME 与历史界面 / Browser IME and history UI | 完整 `qa/terminal/panel_live.py` 在首条文本注入后等待 `aleph-qa-live甲` 超时。诊断只捕获到 Enter 对应的 `pty.input`。另一次使用粘贴的诊断到达历史环节后，未找到 History 控件。合入的 Terminal 版本由 `82284ac6f` 恢复，目前接收 Canvas 的按键和粘贴。/ The unmodified full browser suite timed out waiting for the first injected text. A subsequent paste run reached the History check and found no History control. Browser IME, buffered input across unmount and History UI remain open. |

有界验收只在来宾的测试副本中使用 Canvas 粘贴事件和保留功能断言。验收后测试副本恢复，并核对 `panel_live.mjs` SHA-256 与仓库相同。/ The retained-entry run used a temporary fixture with the Canvas paste path and assertions for the retained features. The guest copy was restored and its hash matched the repository runner.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Linux `aleph-server` | `77cc5b184e7adcfd4bab2ad443dbf59b59aed340e11d693fe947aadab9a68d20` |
| 实际服务的 Terminal WASM / Served Terminal WASM | `94af8604f0d7f14e79514cda77309a34a502b631e04012588092f30b5c2434ac` |
| `/tmp/aleph-s5-terminal-retained-smoke.mjs` | `e8cc3e9dc4ccd71de6722c512306d6929ce8a635bbb23b8d0fbd50d96ab57f68` |
| `/tmp/aleph-s5-terminal-retained-smoke3.log` | `44563ac49162948d5d70410e3aab4ec8b42ebe2875ec4c08941870758a753373` |
| `/tmp/aleph-s5-terminal-access3.log` | `697bf6f7b22e2688fbfc037d8fb65c9abb440c074ee5bf50af48f7cf697f28e1` |
| `/tmp/aleph-s5-terminal-live.log` | `1449d356e9bb0ad7a43cd1f9c0fe88ac965b7a9faf9fdf3e3bcac5b7bee65073` |

## 浏览器输入修复 / Browser input repair

独立 Terminal 现在通过可聚焦的编辑控件接收浏览器文本和 IME 事件。预编辑期间不写 PTY，提交后的文本按顺序发送。每笔待发输入在发送前重新核对连接和会话。/ An editable focus target receives browser text and IME events. Only committed text enters the ordered input queue. Each pending write rechecks the connection and session before dispatch.

专用 Ubuntu ARM64 上的 Chromium 145.0.7632.0 使用本次构建的 WASM，并连接真实隔离 Gateway。一次中文提交产生一笔六字节写入，预编辑、离开页面后排队的第二笔、以及离线键入均没有写入。`--input-only` 验收还通过两次显式创建和关闭、窗口缩放、路由恢复及迟到创建结果对账。回连附接和重绘分别耗时 1,013 和 1,022 ms。/ The browser ran the rebuilt WASM against a disposable real Gateway. The input and lifecycle run verified the six-byte Chinese commit, zero preedit or replayed writes, resize, remount and late spawn reconciliation.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| 浏览器夹具加载的 WASM / WASM loaded by the browser fixture | `e6104f2bea854d07c87c4bbcc04302c52f1253bbf82930bb814bc6df72c10113` |
| `/tmp/aleph-s5-terminal-input-probe5.log` | `7fffb62c484459c6a2f2d12c2da64f0bde58dfc4647ad72fb04db799e34363c4` |
| `/tmp/aleph-s5-terminal-input-probe4.log` | `d2fcbedbde9e9c9a57896b3e7367f2dbaa95e625e00753001983ce66293c606d` |
| `/tmp/aleph-s5-terminal-input-unit.log` | `43f3605352bcf245a801934d83ee5474424af0bde30d5c343cd0c24b37fe61d9` |

本轮在浏览器启动时替换 WASM 和同次构建的 JS，Core 复用上表的 Linux 版本。正式嵌入产物须另验。完整夹具在 History 按钮处超时，64 项 Terminal 测试和 WASM 编译检查通过。/ This run supplied the rebuilt Wasm and matching JS to the browser fixture and reused the Linux Core listed above. Embedded-artifact verification remains open. The full browser run reached the missing History button. All 64 Terminal tests and the Wasm build check passed.

在完整消费者门槛通过前，保留 `/terminal`、其宿主能力及 Leptos 资源。/ Keep the standalone `/terminal` route, host capabilities and Leptos assets while the full consumer gate remains open.

## 历史输出 / Terminal history

`/terminal` 的 History 按需读取选中会话的 `pty.history`，每页至多 32 行。查看历史时保留当前页，实时输出继续更新终端状态。Older 读取 Core 返回的游标，Back to live 恢复画面和输入焦点。进入备用屏幕、切换会话或断开连接会关闭历史。/ History queries `pty.history` for the selected session on demand, retaining a single page of up to 32 rows. Live output continues to update behind the history view. Older follows the Core cursor. Back to live restores the viewport and input focus. Alternate screen, session changes and disconnects close history.

专用 Ubuntu 24.04 ARM64 上，Chromium 145.0.7632.0 使用真实隔离 Core 和从构建目录提供的 WASM 通过完整 `qa/terminal/panel_live.py`。夹具核对浏览器实际加载的 WASM 哈希，未用浏览器路由替换。覆盖中文输入、断线重连、按需历史分页、浏览时实时输出不替换历史页、备用屏幕返回、两次显式创建和关闭以及隔离 Core 退出。3 次历史读取、8 次输入，回连 1,019 ms 附接、1,025 ms 重绘。/ The full browser fixture passed on dedicated Ubuntu ARM64 against an isolated Core with build-directory assets and a verified served Wasm digest. It covered IME, reconnect, on-demand pagination, a stable history view during live output, alternate-screen exit from history, two explicit spawns and closes, and Core shutdown. The fixture recorded three history reads and eight input calls. Reconnect took 1,019 ms to attach and 1,025 ms to repaint.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Linux Core | `71c6aecedc19eed98091107a4fdb4b00a413fcea97930814bc2a37db6430466b` |
| 浏览器实际加载的 WASM / WASM served to Chromium | `19921129ef3789932bd27c1a8a783224b1d7ef3a54586b771f6da5869da6ee77` |
| `/tmp/aleph-s5-terminal-history-browser.log` | `7d57e6178e6d9c128a82901dc0fed817c08947b7a0d880c6b1fd59b67c0afdfc` |

66 项共享 Terminal 测试、1,633 项模块化 Panel 测试及两个 WASM 目标的编译检查通过。/ The 66 shared Terminal tests, 1,633 modular Panel tests and both Wasm compile checks passed.

`just wasm` 与 `just check-dist` 通过。首次使用发布版资源的浏览器运行在重挂载期间观察到第二次 `pty.spawn`。终端的 New 和 Close 事件处理现在核对与按钮一致的禁用状态。最终运行使用重新生成的发布版资源，在同一隔离 Core 上通过完整夹具。回连附接和重绘耗时分别为 940 ms 和 949 ms。共 3 次历史读取、8 次输入、2 次 `pty.spawn`、2 次 `pty.close`，Core 以 0 退出。带签名发行包仍需独立验收。/ `just wasm` and `just check-dist` passed. The first run with the distribution assets observed an extra `pty.spawn` during remount. The New and Close event handlers now check the same disabled state as the buttons. The final run passed the full fixture with the regenerated distribution assets and the same isolated Core. Reconnect took 940 ms to attach and 949 ms to repaint. The fixture recorded three history reads, eight input calls, two spawns and two closes, and Core exited with status zero. Signed distribution remains a separate gate.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| 发布版 WASM / Distribution Wasm | `10d0d6317cb93404c800113bcd96fc06db9c0dea25f0d705930236e1f7b286e3` |
| `/tmp/aleph-s5-terminal-shipping-green.log` | `68c2fe823c0469459e86c33c5f36f39bd45fdbef1d33714953d2a1c1f779fe01` |
| 同一发布资源连续两次完整复验 / Two consecutive full reruns with the same assets | `afcb8cfce28c4eb03792ea688808472839fe1df7b8174c46007a9f895054d04a` |

重新运行官方模块化构建，并用 macOS Chrome 运行宿主与协议夹具。宿主通过 HTTP 加载打包模块，通过 WebSocket 验证选中会话的历史读取和 `-32601` 兼容状态。协议夹具验证分页、备用屏幕切换时丢弃迟到读取，以及重挂载中 New 和 Close 的禁用事件。/ The standard modular build and both Chromium fixtures passed. The host fixture loaded the packaged module over HTTP and exercised the selected-session history read and `-32601` compatibility state over WebSocket. The protocol fixture verified pagination, stale history disposal on alternate-screen entry, and disabled New and Close events during remount. The Gateway for these modular checks was a test fixture.

| 模块化证据 / Modular evidence | SHA-256 |
| --- | --- |
| `manifest.json` | `6279c285d646e3a10137eb5b74568f1b86859c855152ad9c1d329bf6954999b4` |
| `terminal_bg.wasm` | `b495db15fef2cf346867f91e8e8fdb36a899181d0d53de25dfe47c47445305c8` |
| `/tmp/aleph-s5-terminal-modular-final.log` | `aed67fa4f46c59eb54deebae68f6aa94ad9e49a0a12b1af7b416de99c39322e7` |

## Ubuntu 整包中的 Terminal / Terminal from the Ubuntu archive

Ubuntu 24.04 x86_64 归档取自提交 `a866918b6bc95374ebe410f60c60815c1f67d8c7`，SHA-256 为 `f978569b479627aa26f2ce7d93ee36b15780b99a15c5bcd70bf0fe214eac39a1`。Debian 13.8 上比对包内 Core 和 provider 与 release 构建的原件，再以包内 Core 运行完整 Chromium 156.0.8078.114 用例。实际加载的 Wasm 为 `10d0d6317cb93404c800113bcd96fc06db9c0dea25f0d705930236e1f7b286e3`。两次创建与两次关闭、输入、历史和恢复均通过。重新 attach 用时 1,005 ms，重新显示用时 1,011 ms。Gateway 退出 0。 / The retained route still loaded the shared Leptos Wasm. The extracted server and provider matched the Ubuntu release build byte for byte. Chromium exercised IME, sizing, history, reattachment and close. The full run transcript SHA-256 is `5f9d68b8e584e0dfab6fa38b851329352feaa99bf6ec59d739fb325edc311329`.

## S6 Debian x86_64 保留入口 / S6 Debian x86_64 retained entry

Debian 13.8 的 Chromium 156.0.8078.114 在 `52d1a3b91542da2d5ec66907a3e3602f008dae56` 的真实嵌入 Leptos 上运行 `qa/terminal/panel_live.py` 完整用例。Core 与 Terminal provider 均来自同一锁定源码，provider 使用发行脚本相同的 `stage_terminal_provider` 与 `select_terminal_provider`。通过显式创建及关闭、IME 提交、历史页、resize、重连和授权检查。回连后 1,001 ms 重新 attach，1,015 ms 收到屏幕更新。浏览器和 Core 均退出 0。 / Chromium ran the full retained `/terminal` fixture on Debian against the pinned Core and embedded Leptos assets. The release installer helpers staged and selected the provider. The probe verified explicit spawn and close, IME, history, resize, reconnect and admission. Reattach took 1,001 ms and repaint 1,015 ms. Browser and Core exited 0.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Core | `e310ed230c0cedc36b1c5fc534282aec5fa592dd6e33c970a6e1f0bfa6cc4a0e` |
| Terminal provider | `170c40ddb6e4f8a1359d83fc893965fec3bead82b598c1270c9cfb38d8c1bc9e` |
| `manifest.json` | `0da19a06cc37881862777d1f064e3401344522d0c5093ab82bbbaba29d623328` |
| 实际 Wasm / Served Wasm | `10d0d6317cb93404c800113bcd96fc06db9c0dea25f0d705930236e1f7b286e3` |
| 完整运行日志 / Complete run log | `7e5de8663512a205787c5d78363c9a1d7be4d7ba8d5cebd57075c5a3f0f7cf41` |

早期夹具遗漏 manifest 和选中版本指针，实际 `pty.spawn` 被 Core 拒绝；最终通过发行脚本生成两者。Ubuntu 24.04 正式候选包的 Debian 实装仍待验收。 / Earlier staging attempts omitted the manifest and revision selector and Core refused `pty.spawn`. The passing run used both release helpers. Installation of the Ubuntu 24.04 release candidate on Debian remains open.
