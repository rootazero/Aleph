# NSH 本地入口阶段回执 / NSH local entry slice receipt

本轮将普通明文回环和 Windows Local WebView2 接到共享 NSH。在实际监听地址与对端都为回环时，Core 仅接受精确的 literal Host，并在有副作用的浏览器入口校验同源。显式转发信息或配对凭据拒绝进入明文本地通道。受信代理和原生 TLS 保持配对会话契约，Windows Local 直接打开 `/v1/panel/`。/ Plaintext loopback and Windows Local WebView2 now use the shared NSH entry. Core admits the plaintext transport only on a loopback listener with a loopback peer and exact literal Host. Browser operations require same origin, and forwarded or paired credentials cannot use local admission. Native TLS and trusted proxies retain the paired-session contract.

## 浏览器与 Core / Browser and Core

- 真实 Chromium 从内嵌资源启动。`/` 返回 307，NSH Wasm 内容与打包文件相等。Chat 在刷新后仍可见，`/v1/ws` 返回同一个本地身份。旧入口带查询与 fragment 时也可进入 Chat。明文配对请求返回 403，过程中未写 Cookie。非 literal Host、跨源、转发头和配对凭据均遭拒。浏览器与 Core 退出均为 0。/ The bundled Panel rendered and reloaded Chat with the same local identity. The legacy bookmark reached Chat, the Wasm matched the packaged bytes, and the plaintext boundary checks passed. Browser and Core both exited 0.
- 原生 TLS 与可信代理各以 390 px 和 1100 px 实测。旧设备接续四套通过。旧 `bt` 链接兑换、真实安全 Cookie、刷新、存量会话优先、票据在新会话一次兑换与重放拒绝四套通过。/ Both widths passed under native and proxied TLS. Device migration and legacy ticket handoff preserved the live session and rejected replay.
- 入口相关 Gateway 子集在浏览器本地身份绑定前完成 18 通过、1 忽略。绑定后项目选择子集 9 通过，覆盖本地与已配对设备选择隔离和所有者停用。/ The Gateway entry subset passed 18 with one ignored before the local project-selection binding. With that binding in place, all nine project-selection tests passed, including separation from paired devices and owner deactivation.

| 对象 / Object | SHA-256 |
| --- | --- |
| 内嵌资产的候选 Core / Bundled candidate Core | `d6dc699d4bca57e48e356940f014db7732be220d3499b35ae374d48038b363e1` |
| 实际加载的 NSH Web Wasm / Loaded NSH Web Wasm | `ece8e4a52236d8d1af720e9224680f2ccbe60f56611f56f5fe0142fe7fe4334f` |
| 运行报告 / Loopback report | `037e72c7c03a4b2041182139251a454c99cec951333aeef32c14e7e2ddb092be` |

使用 `just panel-tsx-web` 生成 NSH Web 产物，按发行 workflow 将产物放入 `target/nsh-web-panel/`，再以 `cargo build --locked -p alephcore --bin aleph-server --features bundled-web-panel` 构建内嵌版。/ Build the Web assets with `just panel-tsx-web`, stage them in `target/nsh-web-panel/` as the release workflow does, and build the bundled Core.

```sh
python3 qa/nsh_s2_shell/plain_loopback.py "$SERVER" target/nsh-web-panel "$OUT" --bundled
RUST_MIN_STACK=33554432 cargo test --locked -p alephcore --lib gateway::panel_project_context::tests::
```

## 已安装窗口 / Installed windows

源快照 `799d6208d048ee9b3a8f2d8defb4afd1dddaca25` 的 Git tree 为 `e461c78999ca84884729822b88189de72a645fb5`。三个整包的两个 gitlink 均匹配退役基线。/ All three installed packages use the same source snapshot, tree and baseline gitlinks.

| 平台 / Platform | 整包 SHA-256 / Archive SHA-256 | 真实效果 / Observed result |
| --- | --- | --- |
| macOS arm64 | `40db4c7824dad58ac7a2c0ff932dcfa58a082809c666ab919ed951a72fb69117` | 原生窗口显示连通；使用真实退出菜单停止子进程并释放端口。 / The connected native window stopped its child and released the listener through the quit menu. |
| Windows x64 MSVC | `d10533574fac3f1ca876f104c6497538ac87918989bc78dd7c4888a826d81f29` | `zou` Console Session 1 的 Limited 任务读取可见 NSH Chat、发送文字并确认消息出现。关闭窗口隐藏宿主且 Core 保持健康。任务退出 0，随后清理。 / The unelevated interactive task observed visible NSH Chat and a sent message. Closing hid the shell while Core remained healthy. The task exited 0 and was removed. |
| Debian 13 x86_64 | `8972917f70f84ff4b345d89d7873993387407b33b8b0def247e230465ac05216` | GTK 原生窗口经 AT-SPI 和 IBus libpinyin 实际选字，随后从 SQLite 读到仅提交一次的中文消息。隐藏窗口后 Core 保持健康，停止后检查进程与端口均已回收。构建与实装夹具均退出 0。 / The native GTK fixture selected Chinese text with IBus libpinyin and read exactly one committed message from SQLite. The hidden-window Core stayed healthy, then shutdown reclaimed its process and listener. Build and installed fixture both exited 0. |

Debian 整包在固定 Ubuntu 24.04 amd64 镜像 `sha256:bd3b1d444edb73ca9cd64dffff71a2c41337e9bda92826a4d0f3e0b02733b1f9` 内构建。首次 rustc 被内核 OOM 终止，重试使用本夹具专属的 12 GiB ext4 swap，构建完成后复核已移除。实际运行在仅隔离网络的 namespace 内启用 loopback，再用 `runuser -u zou` 保持 UID。GTK 感知和 IBus 验收复用 `qa/nsh_s3_chat/run_linux.py` 的 `exercise_ime`。真实 HTTP `/` 返回 307 并加载 NSH。Core SHA-256 `4649b872b0a5b7bf2b9f7d740b731350bf5b7e54fc2766962672e5b63406fe58`，实装日志 SHA-256 `4e8e0a68d0b57cfb458edc79ff9def613463cff5cf6d65f317b29f4ef4d45d39`。/ The pinned Ubuntu build retried after a kernel-confirmed OOM with fixture-owned swap, which was removed at exit. The installed probe kept `zou`'s UID in a private network namespace with loopback up and used the tracked GTK `exercise_ime` helper. The real HTTP root redirected to NSH.

同一 Windows ZIP 另在私有的非默认回环端口启动 Core，并从该 unelevated Console 1 原生 Remote 窗口读取真实对话附件。第一次打开归属宿主的系统 Save As 并取消，目标文件未生成。第二次保存的 44 字节与源文件 SHA-256 `bf1a21bef1847c986db088c3fb728489afa578ae617e92724749a17bf81deed3` 完全一致。测试确认临时文件已清理、监听已关闭、交互任务实际退出 0 并已移除。报告 SHA-256 `646fcff688747050699138991512a6b11550b0fcad7a546edf61e24a11956b58`。使用 S6 `signing/windows-native-save-final-v3.ps1` 的对话框验收流程，将输入固定为本表的候选 ZIP 与源快照，并核对 `/` 跳转后的 NSH 入口。/ The same Windows ZIP completed Save As from a native Remote window connected to a private literal loopback port. The first owned dialog left no file after cancellation. The second saved 44 bytes matching the source digest. The run checked temporary-file cleanup and listener closure, recorded interactive exit 0 and removed its scheduled task. The S6 Save As driver was run with the package and revision above and checked the NSH entry after the root redirect.

### Windows Local WebView2 Save As

后续实装快照 `c163045554f570cf0ad3bfb60a5adcbc7c3bb83d` 在同一基线包配方中增加 WebView2 下载处理。Gateway 对实际会话附件返回 HTTP 200 和 44 字节，WebView2 使用同源 Blob。系统对话框按进程所有者识别，即使打开时窗口不在前台。第一次取消没有生成文件，第二次保存了 SHA-256 `bf1a21bef1847c986db088c3fb728489afa578ae617e92724749a17bf81deed3` 的原始 44 字节。未留下临时文件，监听已关闭，交互任务退出 0 并移除。 / The follow-up snapshot added the WebView2 download handler to the same package recipe. Gateway served the actual conversation attachment with HTTP 200 and WebView2 downloaded a same-origin blob. The fixture located the visible system dialogs by process ownership, including when the dialog opened in the background. Cancel left no file, and Save wrote the original 44 bytes. No temporary files remained, the listener closed, and the interactive task exited 0 and was removed.

| 验证输入 / Verification input | SHA-256 |
| --- | --- |
| Windows ZIP | `fc318f6808642a7755bd30027bec76cb2025c1e7e76993dd963b54872d45a0b3` |
| Extracted Core | `acc65f65f6a7bb62c90b3a4db7ba8ba2042a8a0047393fffcfbcda64cc39c966` |
| Extracted host | `2037d00f942456fef8b0e4ea4102888e077eb98e45bca85a01c9af70cfc2d523` |
| Interactive report | `c02565a2e5f6e8c89eeeadf197cb23823235e0d2d56e4a5a33abaaba0c6f6f51` |
| Local fixture script | `2abe0f943fd43e0935cf1ad59e1686516ef66f989583e1b284f1bcd6282b807a` |

在固定 Windows-test 主机密钥下，从退役工作树的本地夹具目录运行 `python3 "$FIXTURE/run_windows_pinyin.py" "$FIXTURE/windows-phase2-local-save-diagnosis.ps1" "$FRESH_EVIDENCE_DIR"`。该脚本使用上表 ZIP，在 `zou` Console 1 的 Interactive Limited 任务中运行。ZIP 路径在远端 `aleph-nsh-retirement-local-c163045554f5-save3`，报告在 `retirement-local-save-8e754e6bb`，两者均位于 `zou` 用户目录。驱动用隔离 Core 归档附件，鼠标操作仅进入本次 WebView2，系统文件选择通过同一宿主 PID 的可见对话框验证。 / Run the command from the retirement worktree with its local fixture directory, a fresh evidence directory, and the pinned Windows-test host key. The harness uses the ZIP above and an Interactive Limited task in `zou` Console 1. Under `zou`'s home, the package stage is `aleph-nsh-retirement-local-c163045554f5-save3` and the report is in `retirement-local-save-8e754e6bb`. The driver archives an attachment on an isolated Core, uses the owned WebView2 for pointer actions, and verifies visible system dialogs belonging to the same host PID.

### Windows Local Microsoft Pinyin

在表中的原始同源 ZIP 上，夹具将聚焦消息直接投递到经过 PID、前台和坐标核验的 Aleph HWND，再核对每次 Windows scan-code 输入前的窗口和焦点。Microsoft Pinyin `0804` 像用户输入一样产生 `n`、`ni` 预编辑，空格提交 U+4F60，随后发送到真实 Chat。窗口隐藏时 Core 保持健康，夹具清理后监听关闭，交互任务退出 0 并移除。隔离 Core 停止后，`sessions.db` 及 WAL 在 Windows 读出前后 SHA-256 相同，与本地拷贝也逐个匹配。SQLite 3.50.4 以只读方式从 `session_events` 的 `user_message` 读到恰好一条 UTF-8 `E4BDA0`，无 `ni` 消息。 / The fixture routed focus activation to the verified Aleph HWND on the original same-source ZIP. Before sending each Windows scan code it checked the owning foreground window and native focus. Microsoft Pinyin `0804` produced `n` and `ni` preedit and committed U+4F60 on Space. Chat sent the committed text. Core stayed healthy while the window was hidden, and fixture cleanup closed the listener. The interactive task exited 0 and was removed. The stopped fixture database and WAL matched their Windows digests before and after transfer. A read-only SQLite 3.50.4 query found exactly one `user_message` with UTF-8 `E4BDA0` and no `ni` message.

| 验证输入 / Verification input | SHA-256 |
| --- | --- |
| Interactive report | `de06f131612f04ff9969dab8947ecbbfb02f7c66e37131fbc6bc7cc80c2a3c64` |
| SQLite query report | `4dd319f9af03a0da43c34ba2c3bab3e31305dc636277e832dc14aa0d855b501c` |
| SQLite database | `da63a52bdf62b3fc863995d79f497584be3ba97c1de4c55d1d301afbafab6cfc` |
| SQLite WAL | `3fde5febacaec999becccb427ee2eaa69a3cc185b00beb0b5a0db8c0178eb18f` |
| Local fixture script | `2a439d3cbe5963177e02c75aa59b812dc580b8f7061c9b543690bee8e15a4dda` |

在固定 Windows-test 主机密钥下，使用同一上传器运行 `python3 "$FIXTURE/run_windows_pinyin.py" "$FIXTURE/windows-phase2-pinyin-owned-pointer.ps1" "$FRESH_EVIDENCE_DIR"`。本次远端报告与 SQLite 位于私有目录 `retirement-gui-b09f8b36f`。原包 Microsoft Pinyin、Local Save As 和 Remote Save As 已在分别标明的快照上验证。Remote TLS 与最终同源回退仍待实装。原 S6 的两个显式 `false` 配置在共存阶段继续抑制各自的入口重定向。 / Run the same uploader with the pinned Windows-test key and the Pinyin driver. The report and SQLite fixture are under the private `retirement-gui-b09f8b36f` directory. Microsoft Pinyin, Local Save As and Remote Save As have installed evidence on the respective snapshots. Remote over TLS and final same-source rollback still have installed gates. The two explicit S6 opt-outs suppress their redirects during coexistence.

### Windows Local 隐藏后重开 / Reopen the hidden Local window

原始同源 ZIP 在 `zou` 的非提权 Console Session 1 中关闭后隐藏窗口，原 Core 继续提供服务。再次启动同一已解包程序，第二进程退出 0，UI Automation 确认原窗口句柄恢复可见且属于原 Shell PID，原 Core PID 2756 返回 HTTP 200。清理后监听关闭，交互任务退出 0 并移除。报告目录 `retirement-gui-30fdfb7b9`，报告 SHA-256 `50d54dd49ac413ba84454012cd0a94464034ed32d8b12d1db999ee192071b40f`。用同一上传器运行 `windows-phase2-local-reopen.ps1`，脚本 SHA-256 `869630921b170bffd04b22bcfe3daf3f4d68dbacf5a88e7521e6d05fcdde6c66`。 / Close hid the window of the original ZIP in the unelevated `zou` Console Session 1 while Core kept serving. The second launch exited 0. UI Automation saw the original window handle become visible under the original Shell PID, and Core PID 2756 returned HTTP 200. Fixture cleanup closed the listener. The interactive task exited 0 and was removed. The isolated report and the exact driver are identified above.

### Debian 原生 Remote / Debian native Remote

同一 Debian 整包在独立网络 namespace 中用 `zou` 实际 UID 启动。复用 S6 `ubuntu24-native-remote-on-debian.py`，在 namespace 内启用 loopback 并添加测试地址 `192.0.2.23/32`。`runuser -u zou` 下运行独立 D-Bus、Xvfb 和 Openbox。Core 与宿主使用夹具路径和仅该进程环境的 `SSL_CERT_FILE`，保留 HTTPS 主机名校验。首次启动从保存的地址打开原生 TokenWall，授权后连通。第二次启动复用原设备，完成真实 Chat。两次关窗均隐藏窗口，Core 保持运行。停止后安全数据库完整性通过，恰好一个设备凭据，Core 和实装夹具均退出 0。 / The same Debian package ran with `zou`'s UID in a private network namespace. The S6 driver used the test address `192.0.2.23/32`, a private D-Bus, Xvfb and Openbox, and process-local `SSL_CERT_FILE` trust with hostname verification. The saved target opened the native TokenWall on first launch, then authorized and connected. The second launch reused the device and sent a real Chat message. Both window closes hid the shell while Core stayed running. The stopped security database passed its integrity check and contained one device credential. Core and the installed fixture exited 0.

在固定 Debian-test 主机密钥下，解包上表 SHA-256 的整包，重跑 `ubuntu24-native-remote-on-debian.py <checkout>/qa/nsh_s3_chat <unpacked>/Aleph <private-run>`。驱动 SHA-256 `e07a328c805e77c8e76e5e5803038121f1cd522bbdb935ad08e82b351be19d96`，壳 SHA-256 `ec4fe13be6d454dfdff4a91ba560b80f74ed79a2dfd46112d290aefda291be80`，报告 SHA-256 `83f2b952e089d012ccc8f08d7ee2c9950dc3073bb334e8c66ecd417c43ff2f71`。报告和真实 Chat 截图位于 `zou` 目录下的 `aleph-nsh-retirement-799d6208d048-cbpbdc/debian-remote.Ss5ZDa`。 / With the pinned Debian-test key, extract the digest-verified package and run the command above inside the private display and network fixture. The exact driver, shell and report digests identify the run and its Chat screenshot.

### macOS 原生 Remote / macOS native Remote

从同一阶段源 `799d6208d048ee9b3a8f2d8defb4afd1dddaca25` 组装隔离 QA 应用，复用原阶段包的 Core 与 provider。宿主使用 S6 夹具 CA 补丁 `e6f58bc85216f5c2116e418eb8a13e04f9dbaa0ab1a35fddcab8eb0567cf179d`，`/ready` 与 Remote 连接都校验证书与 LAN 地址。系统信任设置保持原样。`codesign --verify --deep --strict` 通过。/ The isolated QA app was assembled from the same phase source and Core/provider artifacts. The S6 process-scoped CA patch verified certificates and addresses for both readiness and Remote. The app passed strict deep code-signature verification.

打包入口从独立测试 HOME 的 `.aleph/.desktop-shell-target` 加载目标。首次启动用一次性票据进入原生 Chat、发送消息并收到夹具回复。第二次启动无须再次输入票据，沿用已保存设备；独立配置验证共享 token 及重启接续，第三个配置验证 TLS literal loopback 无凭据。停机 SQLite 读到一个设备及一个哈希凭据，Core 与夹具均退出 0。窗口驱动按自身子进程收尾。/ The packaged launcher read the saved target under an isolated HOME. A one-time ticket opened native Chat and the fixture replied. The next launch reused the saved device. Separate homes exercised a shared token with restart and credential-free TLS literal loopback. The stopped SQLite store held one device and one hashed credential. Core and the fixture exited 0. The window driver terminated its own child processes.

| 对象 / Object | SHA-256 |
| --- | --- |
| QA tar.gz | `7a97a6975d6449c2016fb3635be92302609cf6c4e35ac3022c56431d2514f75b` |
| QA Shell | `118ce19f8602d272ec0626a880ab1c82f38e6355bfd27f03e363f55c1698e589` |
| Core | `982d217ca7fcb5afbbd002b925d31d5b24e749d67a4e8063e71dcfde5b920da6` |
| Installed driver | `0fb545a1cefa00c086abb9e083fb9441d6d21b31421f85b1b697f03533b0887d` |
| Report | `cff07943633b106265768588c39ad20dd3e2ee066b08e12d625835b0e41a44b7` |

报告和重跑脚本位于退休夹具 `macos-remote-live.6Fjsof/`。脚本复用 S6 `run-macos-v4.py`，每个测试 HOME 起动前写入该测试目标，调用方式仍为 `--server`、`--shell`、`--winlist`、`--out`。最终正式宿主与开发签名整包的验证属于第六阶段。/ The receipt and rerun driver are in `macos-remote-live.6Fjsof/`. The driver uses the S6 runner with saved targets and the same four options. The final release-shell and development-signed package checks belong to phase six.

### Windows 原生 Remote / Windows native Remote

同一阶段源码构建了 x64 MSVC QA ZIP，沿用原包的 Core 与 provider，并为宿主加入进程级夹具 CA。`/ready` 和 Remote 校验证书及 LAN 地址。Windows-test 使用固定 SSH 主机密钥，`zou` Console Session 1 的 Interactive Limited 任务从解包目录启动实际宿主。第一次探测因遮蔽输入框无法读回明文而失败。复跑改用票据提交按钮的启用状态和 Core 上实际配对作为判据。/ The x64 MSVC QA ZIP used the same phase source, original Core and providers, and a process-scoped CA in the shell. Both readiness and Remote verified the certificate and LAN address. Pinned SSH deployed the fixture to Windows-test, where an Interactive Limited task in `zou` Console Session 1 launched the extracted shell. The first probe failed while reading the masked edit control. The rerun verified the enabled Authorize button and successful pairing with Core.

首次连接可见原生配对页。配对后发送普通文本及 Microsoft Pinyin 消息，预编辑为 `n`、`ni`，提交字为 `你`。Core 的会话 SQLite 读回两条用户消息，且 `U+4F60` 恰好一次。重启从保存的目标重新连接，关闭窗口后窗口隐藏。任务与驱动均退出 0，任务清理通过。/ First connect showed the native pairing view. After pairing, the window sent plain text and a Microsoft Pinyin message. Pinyin showed `n` and `ni` in preedit and committed `你`. Core SQLite held two user messages, with `U+4F60` exactly once. A new launch reconnected to the saved target, and closing hid the window. The task and driver exited 0 and the task was removed.

| 对象 / Object | SHA-256 |
| --- | --- |
| QA ZIP | `a0dc887dd3e7d86d3d26dfc543d057d3956de7e9a66a6fc80b565597da9c7cb4` |
| Extracted Shell | `34aa21aef3d491b5086b039c15f2103c789e508fd9d1e7b4ba4a78708c8256d5` |
| Extracted Windows Core | `aac94364b326aa5e227c0cab7b821d9a3700578bb95c31e1f94b646986f7eb66` |
| LAN Core | `982d217ca7fcb5afbbd002b925d31d5b24e749d67a4e8063e71dcfde5b920da6` |
| Interactive worker | `9e6991718478f6962b938185a117323a74a48e5bed836e93fc56be6a513464c6` |
| Interactive report | `95ff08d101ec5639c8fada3e37ed39038ece40b0719b3330dc00fe2919f69540` |
| Core SQLite readback | `b91bb1e098027e5c7123c1c3dafc03a51cb08d668a2672fcd5bee060414db7d3` |

重跑脚本和入参在退休夹具 `windows-remote-stage.le0jm1_n/`，运行报告在 `windows-remote-live.7fGOt2/receipt/`。这次回执验证第 2 阶段的真实 Remote 行为。第 6 阶段用最终签名整包复验。/ The runner and inputs are in `windows-remote-stage.le0jm1_n/` and run receipts are in `windows-remote-live.7fGOt2/receipt/`. This run verifies phase two Remote behavior. Phase six repeats the check with the final signed packages.

## Dashboard 书签 / Dashboard bookmarks

启用 `panel_web_preview_bookmarks` 时，旧 `/dashboard/overview` 和 `/dashboard/subagents` 跳转到各自的 NSH 路由。候选 Core SHA-256 为 `01293383d78254e7e59baac56249bbd949c425d16617ec8035fb4a87017a9f18`。两条路由在实际 Chromium 首次打开和刷新后分别显示健康状态和可见会话内的子代理空态，触发真实 `health` 和 `subagent.tree` RPC，加载旧资产次数为零。上一版候选 Core 未重定向这两条路径。/ With the S6 bookmark option enabled, both old URLs reached their exact NSH routes. Chromium verified the displayed state and real RPCs on navigation and reload with zero requests for legacy assets. The preceding candidate failed the redirect check.

同一跟踪夹具用默认模式复验票据接续，用 `--dashboard-bookmarks` 独立复验路由。八套运行和各自的 Core 均退出 0。/ The tracked fixture runs ticket handoff by default and exercises the routes separately with `--dashboard-bookmarks`. All eight runs and their Core processes exited 0.

```sh
python3 qa/nsh_s2_shell/tls_query_handoff.py "$SERVER" target/nsh-web-panel "$OUT" native 390
python3 qa/nsh_s2_shell/tls_query_handoff.py "$SERVER" target/nsh-web-panel "$OUT" proxy 1100 --dashboard-bookmarks
```

| TLS / Width | 票据接续报告 SHA-256 / Ticket handoff | 书签报告 SHA-256 / Dashboard bookmarks |
| --- | --- | --- |
| Native / 390 px | `fe5f040ba1356f2350ac0111eea22fbdb33fc7d4ae41cea9bf205b7194b69e70` | `2d7c9550c9c206ac2525ab72443b0c4f51bd71e8ebd748d3115aeb710b3c5d6f` |
| Native / 1100 px | `b50655bc90151c08bb781eebdc30adae5ccdee8db52595e05a53eb24167cfa9f` | `db45a01103079bbd2f4c12bb776c9fdcad6e27c0a17dbf4e179823cfd1324b6d` |
| Trusted proxy / 390 px | `3231f1021230897df16199b527b886eb5c420e57a19c0c9df20534bc8f7f20e9` | `a05c675e7263ce25985bf89b09565927faead4a1eab6a60737b82aa26a1e26dd` |
| Trusted proxy / 1100 px | `8394416bbd36a8202935b99cd15a14affc53aff58f4fc0cc98e96d6f0d602a2b` | `de4cbbf22f4859b676f5053c74bcc210e9613fb6a293e7bb862ef9818c8d942f` |
