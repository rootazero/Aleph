# S6 PVE 源码接收回执 / PVE source staging receipt

2026-11-30 从本地 `main` 开始，`git merge-base --is-ancestor 13dd805eb5f9ca9af18d515752557de49ae6ef31 main` 返回 0。初始 `HEAD` 是 `405fc47988aa3fda3f30a86bf134bb909683d47f`。传输版本 `89c6435e4ce66f094abb80a0253ad2d18acf728c` 含两个本地台账提交。 / The handoff commit is an ancestor of local `main`. Both PVE guests received the later revision containing two local evidence commits.

使用 SSH 别名 `Windows-test` 和 `Debian-test`。获授权刷新后，把两台的 ED25519 主机密钥分别登记到本次验收目录，复连和传输使用 `BatchMode=yes`、`StrictHostKeyChecking=yes`。Debian 另用 `IdentitiesOnly=yes` 选择别名配置的密钥。 / After an authorized host key refresh, strict checking was used for subsequent connections and transfers. Debian used the identity configured for its SSH alias.

| SSH 主机 / Host | 复测 / Observed | 工作目录 / Workspace |
| --- | --- | --- |
| `Windows-test` | `WINDOWS11-VIRT`，Windows 11 build `28000`、x64。SSH 为管理员 Session 0，可用磁盘约 135 GiB。`quser` 仅列出 `zou` 的活动控制台 Session 1。 / Windows x64 with about 135 GiB free. SSH ran as administrator in Session 0. The only listed interactive session was `zou` in console Session 1. | `%LOCALAPPDATA%\Aleph-nsh-s6`，C: / C: drive |
| `Debian-test` | Debian 13.8、x86_64、4 vCPU、11 GiB 内存，工作盘约 184 GiB 可用。`/tmp` 是 5.9 GiB tmpfs。 / Debian 13.8 x86_64 with 4 vCPUs, 11 GiB RAM and about 184 GiB free on disk. | `~/aleph-nsh-s6`，`/dev/sda1` ext4。Cargo target 和构建临时目录亦位于该盘。 / ext4 for the checkout, Cargo target and build temporary directory. |

两端的 `source-repos.tar` SHA-256 均为 `0ed2bb8b918182d0e8b59e357d4eea17fc18f139119525b5cd3bc275e55ad036`。从压缩包内的浅层 Git 对象建立隔离检出。两端 `git fsck --full` 通过，主工作树干净，子模块 HEAD 与主树 gitlink 一致。 / Both endpoints verified the transfer digest, cloned from the included shallow Git repositories, passed `git fsck --full`, and verified clean source and the pinned gitlinks.

| 仓库 / Repository | Commit | Git tree |
| --- | --- | --- |
| Aleph | `89c6435e4ce66f094abb80a0253ad2d18acf728c` | `97803b55a05b92c5a811651407a552b6745cdec1` |
| `plugins` | `b35ad47fe8eec3196b2dee70e51eadeacf3a620c` | `c79721f2ecfa5c8a0f83ae7d478ee80dcc8d9448` |
| `skills` | `6c90f1b707378788e62db94ee00732f7b7feaa37` | `5e43b663a22c576e20b03a9caafc31acf195dc67` |

## Windows x64 工具链与 Panel 测试 / Windows x64 toolchain and Panel tests

在 Windows-test 管理员 SSH Session 0 中，独立脚本通过 `powershell.exe -NoLogo -NoProfile -NonInteractive -File` 运行，读取 Visual Studio x64 环境并直接调用实际 Protobuf 二进制。Rust 1.99.1 (`58cf8f9c3`) 与 clang 23.1.6 均报告 `x86_64-pc-windows-msvc`，`link.exe` 来自 MSVC 14.50.35717 的 `HostX64\x64`。实测 NSH 0.7.2 (`0c29b5e`)、libprotoc 36.2、wasm-bindgen 0.2.129、Node 26.13.1。SSH 默认外层 PowerShell 输出了 PSReadLine 和 fnm shim 警告，内层脚本完成了该阶段。 / The isolated Windows build script ran under a no-profile PowerShell in administrator SSH Session 0. It verified the x64 MSVC compiler and linker, loaded the required toolchain and completed the Panel checks despite warnings from the outer SSH shell.

源码为本回执登记的 `89c6435e4ce66f094abb80a0253ad2d18acf728c`。NSH 的 173 项测试和 Node Web host 的 46 项测试全部通过，`nsh check` 和 Panel Rust 模块构建也通过。 / All 173 NSH tests and all 46 Node Web host tests passed on the pinned revision. NSH check and the Panel Rust module build also passed.

| 文件 / File | SHA-256 |
| --- | --- |
| `build-windows.ps1` | `aaa8d3505599a43e037915a14a9be06c38ad8f0ddd3802874fe875fdb2acd8ce` |
| `windows-panel-tests.log` | `67a32fdb1aab006c4545aca62fe630e10595875a3efc9a7adac0fd1dd5fa1079` |

Windows 完整打包、原生 Core 和 Shell 编译、CLI 与守卫基线，以及桌面功能验收仍需各自的运行结果。 / The Windows package, native binaries, CLI and production guard, and desktop feature checks remain open.

## Windows x64 构建、CLI 与生产守卫 / Windows x64 build, CLI and production guard

在 `89c6435e4ce66f094abb80a0253ad2d18acf728c` 的固定检出，以 x64 MSVC 构建 Web、桌面 Panel、release Core 和带 `tsx-panel` 的 release Shell。编译完成后，包装脚本在 PowerShell `Get-FileHash` 管道绑定处退出 1。改用逐个 `-LiteralPath` 校验现有产物，然后运行 CLI 与基线，退出 0。 / The pinned x64 MSVC checkout built Web and desktop Panel assets, release Core and the `tsx-panel` release Shell. The wrapper exited 1 after compilation because of PowerShell `Get-FileHash` input binding. The follow-up hashed the existing outputs by literal path and passed the CLI and production baseline with exit 0.

| 产物 / Artifact | SHA-256 |
| --- | --- |
| `aleph-server.exe` | `aeca1264275ff4fcd6416ebebd3494d3476c442fcfdbfe4f20b2d85cfd4177d4` |
| `aleph-nsh-shell.exe` | `e4d7c151e00ad663d437f6daf9b52f21aa864519752f3e4fd12c755ebe804ffa` |
| `index.html` | `565ce478537c2fb427e3eca2c82b3da899ffe29bfd20bc567263c1cd6b6fa04c` |
| `nsh.8f12b044f5.wasm` | `8f12b044f530abe6bc84def14c4553614f3319d928b5482e0b71608900838d02` |
| `bundle.nshc` | `d41d0c331e284234a176ad8e3fbaa8b8a7d5c90422f64638c855d26233f00dda` |
| `windows-finish.log`（完整资产清单 / Full artifact manifest） | `433658677eab456756e7c6c2bfcc7c1be92428c2f10f0e7e4ede03e6604eab9e` |
| `finish-windows.ps1` | `d3f6eca786c7725b4cd80f5030b2b02f208869f63e21f2c04eadd198168cedcc` |

Core CLI 返回 `aleph-server 26.9.1`，Shell `--help` 列出 Remote 与诊断入口。`qa/nsh_desktop_ipc_windows.py baseline` 在管理员 SSH Session 0 验证两端均拒绝 Local IPC，且未创建 pipe、profile 或锁。可见 Remote 窗口和诊断构建的同账户/第二账户判据独立验收。 / Core reported `aleph-server 26.9.1`, and Shell help exposed the Remote and diagnostic commands. In administrator SSH Session 0, the production baseline confirmed both endpoints refuse Local IPC and create no pipe, profile or lock. The visible Remote lifecycle and diagnostic account checks have separate gates.

## Windows 同源 ZIP 及安装器 / Windows archive and installer

Windows-test 在固定提交 `a866918b6bc95374ebe410f60c60815c1f67d8c7` 和两个固定 submodule 上，以 x64 MSVC 和 NSH 0.7.2 生成 Windows ZIP。Git Bash 使用同一个已核对的 MSVC 链接器。解包后，Core 和 Terminal provider 与原构建字节一致。该包沿用此提交的 Leptos 默认入口。

主机最初缺少 Inno Setup。按官方发行 SHA-256 校验 Inno Setup 6.7.4 后，在隔离目录启用其 portable 模式，以随包生成的 `Aleph.iss` 编译安装器。在测试账户独立目录实装，核对宿主、Core、provider、manifest 和 CLI 版本，卸载后复核程序与注册项清理。安装器 Authenticode 状态为 `NotSigned`。

Windows-test extracted the shared revision's ZIP and matched its Core and Terminal provider to the x64 MSVC release output. A portable Inno Setup 6.7.4 compiler built the generated recipe. A current-user installation in a unique directory reproduced the expected shell, Core, provider and manifest. The installed CLI reported 26.9.1. Uninstall removed the installed binaries and the fixture registration. This receipt covers an unsigned rehearsal with the existing desktop default. The signed updater path and interactive Remote desktop remain separate gates.

| 证据 / Evidence | SHA-256 |
|---|---|
| ZIP | `a33e75faff4d8177bd12852d05d2acfa0bf6008211ea32af8951e02926821007` |
| Inno Setup 6.7.4 compiler distribution | `a549929319f9120716677c685535ca4671e4b937b5fdc87e2585f32d8eb30e8c` |
| Generated recipe | `a1779140698bf39e0d6d1b24de0bb2c90b2aa1dd9c4351d4e0c9798ed74712c2` |
| Aleph-setup.exe | `58315d6e4e7fde3c099f0963f288c95c969e72be83ce29d618299345bd9f9cc5` |
| Installed shell | `aa893f1065635d4d8d379afd8cabb6e58ffae25d7287afac7a36416014104775` |
| Installed Core | `32247e99d57cc8ff3b81c2dffa43e67bdddb1c3396b16224d0bbb9d3b91d1222` |
| Installed provider | `1629768f478346e56cb7d6b5cfd05b899a88adcea7d055e83c345a49d1defd7e` |
| ZIP verification log | `b9a05149d292a703d140aa200255d304ba6b71c32f009256e6f1cf3ef04afb93` |
| Installer verification log | `85fb26be8791c492953e63547a36c90de5c2966b944bd7c292761f87de034c67` |

## Windows 同源归档的可见窗口 / Visible Windows window from the same-source archive

在 Windows-test 已获授权的 `zou` 控制台 Session 1，以 Limited 运行级别从 `a866918b6bc95374ebe410f60c60815c1f67d8c7` 同源 ZIP 的独立解包目录启动。实际 WebView2 文档退出连接遮罩，显示正常状态、Main Agent 和输入框，无 TokenWall。关闭窗口后 Shell 隐藏，Core 仍返回 `/health` 200。清理后确认监听已关闭、一次性任务已移除。早期探针只检查了输入框，最终探针等待实际连接状态。独立标准账户、Remote、第二 SID 和正式签名升级各有未结门槛。

Windows-test launched the extracted same-source ZIP from `a866918b6bc95374ebe410f60c60815c1f67d8c7` under the authorized `zou` console in Session 1 at Limited run level. The WebView2 document left the connection overlay and displayed a healthy status, Main Agent and a composer without a TokenWall. Closing the window hid the Shell while Core still returned `/health` 200. Cleanup closed the listener and removed the one-off scheduled task. The final probe waited for the connected state after an earlier probe accepted the composer alone. The separate standard account, Remote, second SID and signed upgrade gates are open.

| 证据 / Evidence | SHA-256 |
|---|---|
| ZIP | `a33e75faff4d8177bd12852d05d2acfa0bf6008211ea32af8951e02926821007` |
| Desktop report | `00b9de6c29a20ba014bedcc67fb7edf93e1776da0d71902f2c5b88522586d6fe` |
| SSH transcript | `8e32dad3275d1f79dedf0d4904ad326b86623733a30a3e629d7d06a808c3e179` |
| Desktop probe | `f4e628cd61c7c0f8d99cf7ecffe8caa4181060bb10a8299c9e23a0015aeb4f79` |

复跑使用同一归档和新资料目录，输入并发送 `S6 Windows packaged Chat fixture`，文本进入聊天时间线且输入框变空。进程关闭后，以只读方式检查 `sessions.db`，`PRAGMA quick_check` 为 `ok`，恰有一条匹配的 `user_message`。操作在该测试窗口的 WebView2 中完成，IME 单列验收。

A rerun used the same archive and a new profile, entered and sent `S6 Windows packaged Chat fixture`, and observed the text in the timeline with an empty composer. After shutdown, a read-only `sessions.db` query found exactly one matching `user_message` and `PRAGMA quick_check` returned `ok`. The input was driven in the test window's WebView2. IME has a separate acceptance gate.

| 复跑证据 / Rerun evidence | SHA-256 |
|---|---|
| Chat report | `7c13a839fe955e07b79abfa6ddde24a2129d4160625de46f12f1bc127aca6ffb` |
| Desktop transcript | `59f41dc57ae17b41f94534a6e936161d247d73161c1e68ebcd6ee550c65717c0` |
| Read-only SQLite verification | `5c0916617805771a281717384ffe111c24d459c60795938908cf7a323525f2bb` |

### 桌面 Cargo 配置复验 / Shell Cargo config retest

Windows-test 使用 `a866918b6bc95374ebe410f60c60815c1f67d8c7`、相同 gitlink 和 `d87eaef1f` 的桌面 Cargo 配置，走原发行脚本重建 x64 MSVC ZIP。生成 runner 的锁文件选中仓库内的 Windows 平台修订。重新解包后，在获授权的 `zou` Session 1 使用 Limited 运行级别启动现有 Windows Local 入口。实际 WebView2 已连接，无 TokenWall，测试消息进入时间线，输入框清空。关闭隐藏窗口，Core 仍健康，之后拥有的监听关闭、一次性任务移除。独立只读 SQLite 检查返回 `quick_check=ok`，恰有一条匹配消息。

Windows-test rebuilt the x64 MSVC ZIP with the release script from `a866918b6bc95374ebe410f60c60815c1f67d8c7`, the same gitlinks and the shell Cargo configuration from `d87eaef1f`. The generated runner selected the vendored Windows platform. The authorized `zou` Session 1 opened the existing Windows Local entry at Limited run level. WebView2 connected without a TokenWall, displayed the submitted message and cleared the composer. Close hid the window and left Core healthy. Cleanup released the listener and removed the one-off task. A separate read-only SQLite check returned `ok` and found exactly one matching user message.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Windows ZIP | `fd7dabdcf3b727bbd17ae72db02ce718a043518692226c53bb3a4c05c412745f` |
| Packaged host | `160faa150306504d0ae84367584dbfc7bef522201ce23b10e4f765b5b2b9c4a6` |
| Packaged Core | `32247e99d57cc8ff3b81c2dffa43e67bdddb1c3396b16224d0bbb9d3b91d1222` |
| Package transcript | `90df7c2ad66552363e6d61b273022c2dbd9e385160d8eb402782048481c73f56` |
| Desktop report | `ea55f35f1b61bbe2efaf8d3962fd5277ddfc1ee3d247b90eb057e9a3dcc1e3cf` |
| Read-only SQLite transcript | `9205e324d382de5183a46013f6f216d7b833eca6bfd99e5eb2825d821fd366a1` |

## Windows 已授权桌面令牌 / Authorized Windows desktop token

用户指定 `zou`。临时 `Interactive` / `Limited` 任务在活动控制台 Session 1 运行无 profile 探针，`explorer` 在同一会话。令牌完整性为 Medium (`S-1-16-8192`)，管理员角色检查为 `false`，`BUILTIN\Administrators` 标记为 `Group used for deny only`。任务已注销。后续可在此会话验收 `zou` 的非提升桌面行为。独立标准账户及第二 SID 的 Named Pipe 验收继续单列。 / The user authorized `zou`. A temporary interactive task ran the no-profile probe in console Session 1 with Explorer present, a medium-integrity token and a deny-only Administrators group. The task was removed. This session can exercise unelevated desktop behavior. A separate standard account and the second-SID Named Pipe check remain separate gates.

| 文件 / File | SHA-256 |
| --- | --- |
| `windows-desktop-token.ps1` | `fb1119e3fa5d18e302d3b701cb397cb4cb80335913c6ffb6f6c2471a9563fade` |
| `windows-zou-desktop-token.log` | `f36f043ab4a7beef01de3e02bfec3ad726d31c2da887fb5841a886d178969adb` |

## Debian 13 部署后复验 / Debian 13 post-deployment preflight

用户完成工具部署后，重新以严格 SSH 主机校验连接。原隔离目录已清理，从当时本地 `main` 重新传输 `52d1a3b91542da2d5ec66907a3e3602f008dae56`，Git tree 为 `946894a04b621c2ce0a0420e1129120ceb463a50`。两子模块使用上表相同 commit 和 Git tree。接收端校验归档、三个仓库的 `git fsck --full`、检出和 gitlink。 / After deployment, strict SSH host verification was used to restage the then-current `main` in a fresh workspace. Debian verified the transfer, three Git object stores, checkout and pinned submodules.

Debian 13.8 的 Rust 1.99.1 报告 `x86_64-unknown-linux-gnu`，已安装 WASM target。确认 NSH 0.7.2 (`0c29b5e`)、Node 26.13.1、npm 11.20.0、Bun 1.3.14、wasm-bindgen 0.2.129、GTK4 4.18.6、WebKitGTK 2.54.3，以及 Xvfb、独立 D-Bus、AT-SPI Python 绑定、Openbox、IBus libpinyin 和 Chromium。`~/aleph-nsh-s6-resumed` 的源码、Cargo target 与构建临时目录均在 `/dev/sda1` ext4，可用约 178 GiB，`/tmp` 仍为 5.9 GiB tmpfs。 / The preflight verified the x86-64 and WASM Rust targets, the deployed build and GUI tools, and the ext4 source, Cargo target and build temporary directories. The disk had about 178 GiB free.

| 文件 / File | SHA-256 |
| --- | --- |
| `source-repos.tar` | `0d705793afde65b3eb7156a03dbdfaa2db6b3d3b49e7e5e212caa3bd6e755587` |
| `debian-resumed-source.log` | `d142159e98d445af7c805050372c9e22c5a6e64ca7ef37592a4389597d955554` |
| `debian-resumed-preflight.log` | `db754c729a38b966bd63cb9a46d4e4618fa68a5fce8d6c4470d734ab6653f6be` |

Debian 编译、GTK 实机运行和 Ubuntu 24.04 正式候选包复验各需运行回执。 / Debian builds, GTK runtime and the Ubuntu 24.04 release candidate on Debian each require runtime evidence.

在 `52d1a3b91542da2d5ec66907a3e3602f008dae56` 的固定检出上，`just panel-tsx-test` 通过 NSH 173 项、Node Web host 46 项和 `nsh check`。紧接的 `panel-tsx-web` 在 `zstd-sys` 找不到 `llvm-ar` 时退出 1。系统已有 `/usr/lib/llvm-19/bin/llvm-ar`，版本 19.1.7。复跑仅在隔离构建进程的 PATH 加入该目录，并成功生成 Web 包和桌面 Panel bundle。 / The pinned checkout passed 173 NSH tests, 46 Node Web host tests and `nsh check`. The subsequent Web build exited 1 when `zstd-sys` could not find `llvm-ar` by name. Debian already supplied LLVM 19.1.7. Adding its binary directory to the isolated build process PATH produced the Web package and desktop Panel bundle.

| 文件 / File | SHA-256 |
| --- | --- |
| `debian-build-missing-archiver.log` | `c0929c8a7f5716b153af3ad56c23771aa330613e2d995880dc8d0bbe4dcfc002` |
| `out-bundle/bundle.nshc` | `d41d0c331e284234a176ad8e3fbaa8b8a7d5c90422f64638c855d26233f00dda` |
| `out-web/Aleph Panel/index.html` | `678f509d1605b57d581a644d7291be6d6aa5ed4501f7649ad74601fd5c5ff3f4` |
| `nsh.2968845eec.wasm` | `2968845eecb19a77c759cf5041c3187b359e699ab3b008d2ad8f12ad8060b238` |
| `panel-assets.sha256`（125 文件 / files） | `5e790bd2936519f926633316377bac48c85be17572f41b01b26b1dcdaf3d38f8` |
| `debian-panel-assets-verification.log` | `be9ba2db6e1506c0de2f8d6fd6d245140d412b2739fba4fbc072e60064583bb4` |

首轮 release Core 编译被 Debian 内核 OOM 终止，失败日志 SHA-256 为 `25b00ce26abbb8a470fdb7874391eacfb9bc405774b9c4b44e604e42c3440638`。 / The Debian kernel killed the first release Core build for running out of memory.

## Ubuntu 24.04 构建产物在 Debian 13 的 CLI 检查 / Ubuntu-built CLI on Debian

Ubuntu 24.04 amd64 容器在提交 `a866918b6bc95374ebe410f60c60815c1f67d8c7` 及其固定 submodule 上，以 locked release 构建 Core 和 Terminal provider。Debian 13.8 x86_64 解析了两份 ELF 的全部动态库，Core 输出 `aleph-server 26.9.1`。两者最高 GLIBC 符号版本均为 2.39。 / On Debian 13.8 both Ubuntu-built executables resolved their dynamic dependencies and the Core returned its version. The desktop archive, installer, and updater signature have separate acceptance gates.

| 证据 / Evidence | SHA-256 |
|---|---|
| Ubuntu base image digest | `562111b88caa79c71391c0c4d3c2114a7d5c35915c20561fd893cb1e07929e6b` |
| Local build image ID | `bd3b1d444edb73ca9cd64dffff71a2c41337e9bda92826a4d0f3e0b02733b1f9` |
| Core | `14e4cff864f2a93026e2036f58382bebedcae134055531acffb92ea89a564076` |
| Terminal provider | `f2634fb0493f19a31cc50de351b880ef1e696cbe50da449d917bf0e1db4e4fe3` |
| Source pins, ELF and CLI transcript | `69759069cbe2d8950f9d7ac6f0c4dfbfde966c292b313d23dac5aecac8626e59` |

## Ubuntu 整包在 Debian 的桌面验收 / Ubuntu archive on the Debian desktop

Ubuntu 24.04 x86_64 从 `a866918b6bc95374ebe410f60c60815c1f67d8c7` 及其锁定子模块生成 26.9.1 归档。Debian 13.8 校验并解包，在独立 Xvfb、D-Bus、Openbox、loopback 网络和数据目录内按 desktop entry 启动。WebKitGTK 显示 Aleph Panel，Core 健康检查返回 26.9.1。AT-SPI 确认没有阻塞弹窗，实际聚焦聊天输入框，键入并读回 `Ubuntu archive composer QA`。结束夹具后监听端口关闭，退出码 0。 / The desktop entry launched the extracted Ubuntu archive on Debian. The verified window accepted text in its focused composer. The owned Core and listener stopped during fixture cleanup.

当前归档默认使用 Leptos 凭据桥。首次在空 D-Bus 会话复验，WebSocket 已连接，窗口却显示 “Server not found”。仅为该夹具启动 Debian 的 GNOME Keyring 48.0 Secret Service 后，同一归档在 loopback 免 Token 连接。NSH TSX 自身的免 Keychain 流程见下方 Debian GTK Local/Remote 回执。正式 updater 签名与安装升级门槛仍待验证。 / The shipped Leptos credential bridge needed a session Secret Service even for this loopback launch. The test extracted the distribution packages into the QA directory and started a private service. The TSX Local/Remote evidence has separate scope. Production updater signing remains open.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Ubuntu x64 archive | `f978569b479627aa26f2ce7d93ee36b15780b99a15c5bcd70bf0fe214eac39a1` |
| Extracted Aleph launcher | `7ee1fcfe840f67bd7eae53d1e20580ea83554ad9cf182d7062de60a6c453caa6` |
| Debian test driver | `e3dfec523cde494be7efe57fb229cd0102d41bfad428467925da5d76655f11c4` |
| Run transcript | `fea30f996e446c2540d68f1c4583b9d3e34d6cbb8145bb9436265661c5e3b8ec` |
| Accessibility tree | `00472b13ce2dd8c49d7510dfa1290a99207fe6bf6dd6c1665ea5af9adf512f5f` |
| Window screenshot | `048a0f24464a76292e07aa98cfad5879672d5b40ae7ea80a3f06462230827335` |

## Linux 原生入口归档演练 / Linux native-entry archive rehearsal

在 Debian-test 上用 Ubuntu 24.04 amd64 容器运行发行打包脚本。源提交为 `a866918b6bc95374ebe410f60c60815c1f67d8c7`，子模块保持该提交的锁定版本。隔离副本启用 TSX，提前注册原生组件，加载完整 UI 注册表，并让随包 Core 使用本地 IPC。归档构建退出码 0。Debian 13.8 的独立 Xvfb、D-Bus、Openbox 和 loopback 网络会话使用 GTK 4.18.6，未启动 Secret Service。缩短磁盘上的 `TMPDIR` 后，随包 Core 的 `/health` 返回成功，Panel 通过 `desktop-ipc` 显示 `Connected`。

The release packaging script ran in an Ubuntu 24.04 amd64 container on Debian-test. The isolated overlay enabled the native TSX entry on the pinned source and submodules. The package build exited 0. The extracted package ran under Debian 13.8 with GTK 4.18.6, a private Xvfb/Openbox desktop, D-Bus and loopback, and no Secret Service. A short disk-backed `TMPDIR` allowed the bundled Core to start and the Panel connected over `desktop-ipc`.

两个启动样本中，同一个 Aleph PID 同时拥有一扇空白大窗口和一扇 1 × 1 像素的窗口。手动放大后者可见 Overview，AT-SPI 可打开 Chat，读到 `Message Aleph` 和 `No messages yet`。输入探针选中了不实现 AT-SPI Text 接口的分组后失败。随后一次复测在等待启动时退出 124，按可执行文件与 `ALEPH_HOME` 确认归属后停止遗留进程。默认窗口、真实输入和正常退出验收仍待完成。

Two launches each exposed a large blank window and a 1 × 1 window for the same Aleph PID. Resizing the latter made Overview visible. The accessible Chat pane exposed the composer label and empty history. The input probe selected a grouping without the AT-SPI Text interface, and a subsequent launch timed out. The remaining owned processes were stopped after checking their paths and fixture environment. Default window presentation, input and normal shutdown remain open.

后续探针独立验证 Core 就绪和窗口呈现。Core 返回 HTTP 200，X11 树中查到两扇 1 × 1 像素的 Aleph 窗口，未出现可用主窗口，探针退出码 1。正常退出卡住后，停止了该夹具的宿主和 Core。 / A follow-up probe checked Core readiness separately from window presentation. Core returned HTTP 200. The X11 tree showed two 1 × 1 Aleph windows and the test exited 1 without a usable main window. The owned shell and Core were stopped after normal shutdown stalled.

等 Openbox 就绪后复跑同一归档，再手动放大第二扇 1 × 1 像素窗口。原生 Chat 接收键盘输入后 Send 变为可用。关闭该窗口将其隐藏，Core 继续健康。夹具随后停止其 Core 与宿主并确认监听端口关闭，退出码 0。自然启动的窗口可用性继续单独验收。 / After Openbox reported ready, the same archive accepted typing in native Chat and enabled Send after the second, 1 × 1 window was manually enlarged. Closing that window hid it and the Core stayed healthy. The fixture then stopped its Core and host, confirmed that the listener closed, and exited 0. Unassisted window presentation remains a separate check.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Isolated source patch | `1c01a3c2b9fa33ba535aa9ed8db8935de6a998ab85c34648755820c2a3825fe1` |
| Build transcript | `efec3b5759d9ba2c4002215055aed563c04b66db8404fbbc1cc1af215354d1d8` |
| Ubuntu x64 native-entry archive | `05c750b9e7bef86a8128fde66b0d249ae689451f6d8e6960cb1de9b9bd6bb919` |
| Extracted Aleph launcher | `1e1c5807fb68f70fc16038f118db6ec9059defb22c2dd2b58dbb77f11148bdfd` |
| Extracted Core | `14e4cff864f2a93026e2036f58382bebedcae134055531acffb92ea89a564076` |
| Debian measured-window transcript | `838a0b50b8b70c297b04f0bc43acb4ba7db5e5492b0a9a769f0a133588ad2d5a` |
| Debian accessible Chat | `05e68bcbdfce73982c91bc0540d7818cc5d8da59518ea92894b7dc8fadffcb35` |
| Debian screenshot after manual resize | `8f322f39c194f3107d7989127e102b5957fe10b560e2f6118d0987a61188572c` |
| Follow-up Core health response | `a7409a25a690226a923750a1449bb257c611f5abdc0b6199808fb99470647258` |
| Follow-up startup transcript | `3c99097e1921886c3ecbf987303db619a144e3adec1036d4ffa10712a68a1da3` |
| Manual recovery probe | `24c830f9a922afa3916c2757ac3488452a9b15152dcb43b4578a2acc305923a6` |
| Manual recovery transcript | `cc08d0606cae9416558b8d133b22bcc4c5ef3682fff1f51795ccdb45f6063a3b` |
| Native Chat with typed draft | `411f54f2526a2d45959b2ed01aadbac05c86e4c31562b1f92bbf3981b40f2974` |

## Linux 打包入口与内嵌窗口 / Packaged Linux entry and embedded window

在同一 `a866918b6bc95374ebe410f60c60815c1f67d8c7` 和同一组已复核的子模块提交上，保留隔离原生入口实验，并让 NSH 生成的 Cargo 工作区解析到仓库已有的 `vendor/nsh-platform-linux`。该实现对内嵌 `AppView` 使用 `with_inline_root`。上一轮生成的工作区解析到了 registry 版本。Ubuntu 24.04 x86_64 上实际打包成功，生成的 lockfile 确认 `nsh-platform-linux 0.7.2` 使用本地路径。

Debian 13.8 的隔离 Xvfb、D-Bus 和 Openbox 会话从该归档启动后，出现一个 1180 × 775 的 Aleph 窗口。AT-SPI 读到 `Connection: Connected`，同一宿主没有 Web document。按窗口坐标实际点击 Open Chat、键入草稿并观察到 Send 可用。关闭隐藏窗口时已打包 Core 仍健康，夹具停止所属宿主和 Core 后监听端口关闭。首次探针将 AT-SPI 局部坐标误作桌面坐标而退出，按窗口相对坐标复跑成功，期间未调整窗口几何。正式发行仍需将打包接线纳入正式候选并复验。

The isolated native-entry build used the same source revision and pinned submodules. Its generated Cargo workspace resolved the repository's `vendor/nsh-platform-linux` implementation, including `with_inline_root` for embedded `AppView`. The earlier generated workspace used the registry package. The Ubuntu 24.04 x86_64 package build succeeded and its generated lockfile resolved `nsh-platform-linux 0.7.2` to the local path.

The extracted archive opened one 1180 × 775 Aleph window in a private Xvfb, D-Bus and Openbox session on Debian 13.8. AT-SPI reported `Connection: Connected` and no web document. Clicking Open Chat and typing a draft enabled Send. Closing hid the window while the packaged Core remained healthy. Teardown stopped the owned host and Core and closed the listener. The first probe misread AT-SPI coordinates. The successful retry used window-relative coordinates and left the window geometry untouched. The release candidate still needs to incorporate and verify the packaging configuration.

| 证据 / Evidence | SHA-256 |
|---|---|
| Isolated source overlay | `7352222ec85020a7e4cb28c4dded87f7a4aafd167fc17cc88b5fe04bd6c2b692` |
| Unsigned Ubuntu archive | `ef559ea8b6edc6423e6b793faf2ed384d0270eefa4d85dcc529fead3886d9065` |
| Extracted GTK host | `cdb60cf41084b941ec3b5879360af4c49ed8ef35f97388484a673d03d72105bf` |
| Build transcript | `6350ebd79a71d3fe00eab0a7a5dc4eb3cd4a6cb7a03d71ba9bbd2d8bbcfa46ce` |
| Debian probe | `9f944a1d533fe95682249f4a24f9969d1e78cb70fbaa9727c0fb0ba5ee2e5a76` |
| Debian transcript | `68ed0726289ff61bd15f163c63a9505256f6f3664de763059bb647417192e4f2` |
| X11 window list | `3be7689c213608dd5d012bf245b333848c11f88813ddeef30fb45280aa2f9bbf` |
| Connected window | `91e3f4ae87c8bbe0d665fe5aebdcab676ab679bf4ecb3837cc13da496ce221c4` |
| Chat composer | `12959b78bc321d304e6cdceab1c76cb4d457fce9aae4babf7cb0aa30a0b76f9e` |

### 打包 Cargo 依赖解析 / Packager Cargo dependency resolution

桌面宿主的 `.cargo/config.toml` 将根工作区已有的三项 NSH 0.7.2 平台回移修订应用于包生成器的独立工作区。用实际生成的 Cargo 清单分别在 macOS arm64、Debian-test 上的 Ubuntu 24.04 x86_64 容器和 Windows-test x64 MSVC 运行 `cargo metadata --offline`。三组对照均从 crates.io 解析平台 crate，加入同一配置后均解析到对应 `vendor/nsh-platform-*` 路径且版本仍为 `0.7.2`。macOS 探针另外核对了三个配置路径与根清单一致。此项验收范围为生成工作区的依赖解析。

The shell's `.cargo/config.toml` applies the repository's three existing NSH 0.7.2 platform backports to the independent workspace generated by the packager. `cargo metadata --offline` ran against the actual generated manifests on macOS arm64, Ubuntu 24.04 x86_64 on Debian-test and x64 MSVC on Windows-test. Each control resolved its platform crate from crates.io. With the same config, each resolved version `0.7.2` from the corresponding `vendor/nsh-platform-*` path. The macOS probe also checked that all three paths match the repository manifest. This check covers dependency resolution in the generated workspace.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Desktop Cargo configuration | `603162848a116ca99cabc8a4719e1020d15b708992a71eea5c8333151ab666c1` |
| macOS metadata result | `27475d075b14a25b2ab957eef768a3d323b7a3d78a313fff9be3ae30e5be84f8` |
| Ubuntu metadata result | `ccca715c013d1ae097aa6cd311e3915d0dbb716c2cf6ed19d4c44ef696a9498c` |
| Windows metadata result | `287e815e56c52c883e0f1300ae07a524e34bc730ca5f30ecaf1035384dcf61cf` |

#### Ubuntu 归档复验 / Ubuntu archive retest

从 `a866918b6bc95374ebe410f60c60815c1f67d8c7` 和上节的隔离原生入口继续，移除实验用根 Cargo 配置，并用 `d87eaef1f` 的桌面配置重新打包。Ubuntu 24.04 x86_64 的发行脚本退出 0，生成锁文件解析到内置 GTK 回移修订。新归档中的 Aleph ELF 与先前通过拼音的归档逐字节一致。Debian 13.8 从新归档启动，在私有网络、Xvfb、D-Bus 与 Openbox 中自然打开一扇 1180 × 775 原生窗口。打开 Chat 后实际键入使发送按钮可用。关闭隐藏窗口并保持 Core 健康，探针确认属于本次测试的 Core 与监听器关闭后退出 0。

From `a866918b6bc95374ebe410f60c60815c1f67d8c7` with the same isolated native entry, the release script rebuilt the archive on Ubuntu 24.04 x86_64 using the desktop Cargo configuration from `d87eaef1f`. The generated lockfile selected the vendored GTK backport. The app executable matched the prior IME-tested binary byte for byte. Debian 13.8 opened one 1180 × 775 native window without resizing in a private network namespace with Xvfb, D-Bus and Openbox. Typing into Chat enabled Send. Closing hid the window and left Core healthy, and the probe exited zero after checking shutdown of its own Core and listener.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Ubuntu archive | `22c1391fe3a0a197ddb0dfe95307032e322d7f38fae8cd6c428312abb1b8333a` |
| App executable | `cdb60cf41084b941ec3b5879360af4c49ed8ef35f97388484a673d03d72105bf` |
| Packaged Core | `14e4cff864f2a93026e2036f58382bebedcae134055531acffb92ea89a564076` |
| Package transcript | `4602b4f3f6a6a6e6590843be704805117c636d6807f63dcc966f76c97797d5a7` |
| Debian window transcript | `9b5346d2c195081ad51a84db36408a8ab41be60688ad35ff4f71e924f36ca39b` |
| Debian window screenshot | `12959b78bc321d304e6cdceab1c76cb4d457fce9aae4babf7cb0aa30a0b76f9e` |

#### Ubuntu 归档的 Remote / Remote from the Ubuntu archive

Debian-test 从上节已核验的 Ubuntu x86_64 归档解包运行。在独立的网络命名空间、Xvfb、D-Bus、Openbox 和 HOME 中，用仅对测试进程生效的夹具 CA 连接真实 TLS Gateway。桌面从保存的目标启动，显示原生 TokenWall，使用短期配对票据后进入已连接状态。重启使用同一保存目标自动重连，实际 Chat 显示用户消息及流式回复。两次关闭均隐藏窗口并保持 Gateway 运行。Core 退出 0，复查无属于该归档的进程。SQLite 完整性检查通过，且仅有一个设备和一条哈希令牌记录。

Debian-test ran the extracted Ubuntu x86_64 archive from the preceding check in a private network namespace with Xvfb, D-Bus, Openbox and a clean home. The fixture CA applied only to the test processes. The desktop opened the saved TLS target, showed the native TokenWall and connected using a short-lived pairing ticket. Relaunch reconnected to the same saved target and displayed a real Chat message and streamed reply. Both close actions hid the window while the Gateway stayed up. Core exited zero and the process check found no remaining process from the archive. SQLite passed its integrity check and contained one device and one hashed token. This receipt covers the isolated Debian archive and fixture TLS configuration.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Ubuntu archive | `22c1391fe3a0a197ddb0dfe95307032e322d7f38fae8cd6c428312abb1b8333a` |
| Remote transcript | `9273bcc63a8b2b599a5b60187a894eea78395bffe3421d4ddd070ce3f70c4e0d` |
| Remote report | `83f2b952e089d012ccc8f08d7ee2c9950dc3073bb334e8c66ecd417c43ff2f71` |
| Remote Chat screenshot | `8b6a5cd92b1303d15bb71287737647eb56f0a696c0c050263f6a2b13d06081af` |
| Python probe | `e07a328c805e77c8e76e5e5803038121f1cd522bbdb935ad08e82b351be19d96` |
| Shell fixture | `fe7782d3f9a9542bdde9084b93ae41dbc72ba046b26a50efc9aaf9964aad4e5c` |

### 整包拼音输入 / Packaged Pinyin input

用 SHA-256 为 `ef559ea8b6edc6423e6b793faf2ed384d0270eefa4d85dcc529fead3886d9065` 的同一 Ubuntu x86_64 原生入口归档，在 Debian 13.8 的独立 Xvfb、D-Bus 和 Openbox 会话验证 IBus 1.5.32、GTK4 输入模块和 libpinyin 1.15.8。前几轮探针未能选定输入引擎。按原 QA 的启动顺序在 D-Bus 会话内创建 Xvfb，并读取该会话的 IBus 地址后，`ibus engine` 返回 `libpinyin`。Aleph 自然打开一扇 1180 × 775 窗口，进入原生 Chat。实际键入拼音并选词时，草稿显示「中国」，Core 和测试提供方均未收到消息。显式提交后显示回复。退出后只读查询 SQLite 得到一条内容为「中国」的 `user_message`，`PRAGMA quick_check` 返回 `ok`。关闭窗口后 Core 保持健康，最终探针确认属于该会话的宿主、Core 和监听器关闭并退出 0。

The same Ubuntu x86_64 native-entry archive was tested on Debian 13.8 in an isolated Xvfb, D-Bus and Openbox session with IBus 1.5.32, the GTK4 input module and libpinyin 1.15.8. Earlier attempts could not select an engine. Starting Xvfb inside the D-Bus session and reading its IBus address selected `libpinyin`. The archive opened one 1180 × 775 window. Actual Pinyin typing and candidate selection produced a draft containing `中国` before any Core message or provider request. Explicit submission displayed the reply. A read-only SQLite check after shutdown returned exactly one `user_message` containing `中国` and `PRAGMA quick_check` returned `ok`. Closing hid the window and left Core healthy. The probe finished with exit 0 and verified shutdown of the owned host, Core and listener.

| 证据 / Evidence | SHA-256 |
|---|---|
| Isolated packaged IME probe | `795cfc149b578d09f9f54d302f9cd95ba9710f26d95c59bf20bb26a2e47a96a2` |
| Packaged IME transcript | `f8932e29fba1a5376da590dae77d1b47a86e48420e7a3e640c8ee7c4d7dd18f4` |
| Native Chat screenshot | `07703ae1ca5b46dc3a0a99af43b41ebf72d9b8ff6844a68f5670d96ffbeaba80` |
| Loopback provider transcript | `bd0f3bc604b0e8935d423dd741eb439e97b2cf29bb6de2aa52829dc578457c04` |

## Debian x86_64 原生编译 / Debian x86_64 native build

Debian 13.8 在 `52d1a3b91542da2d5ec66907a3e3602f008dae56` 和已核对子模块上，以 Rust 1.99.1 单任务运行 `cargo build --locked --release -p alephcore --bin aleph-server` 和 `cargo build --locked --release -p aleph-nsh-shell --features tsx-panel`。Core 用时 39m 04s，宿主用时 17m 55s，两条命令均退出 0。编译期间启用隔离 ext4 临时文件的 12 GiB swap，结束后停用并删除。随后 `swapon --show` 为空。 / Debian 13.8 built the pinned Core and TSX host with Rust 1.99.1, one Cargo job and the original locked release profile. Both commands exited 0. A temporary 12 GiB swap file on ext4 was disabled and removed afterward, and `swapon --show` returned no entries.

| 验证项 / Evidence | SHA-256 |
| --- | --- |
| `aleph-server`，x86-64 ELF PIE，`aleph-server 26.9.1` | `e310ed230c0cedc36b1c5fc534282aec5fa592dd6e33c970a6e1f0bfa6cc4a0e` |
| `aleph-nsh-shell`，x86-64 ELF PIE | `e9f129a436623834f20de8e7e7a22a151d1236e66fdc3f0ff88eb718c36b9dc5` |
| `swap-release-build.log` | `50345428fc8a1cf7cf813bc1cc2ba266d69199eefd46b789ec752ff9d4de06b9` |
| `debian-swap-release-build.sh` | `4d737d17e93ec7c8c942c0d54e66f8bdb0156a927902ebdec2645a8654eb2293` |

原生 GTK 首轮的 fixture 目录允许同组写入（`0775`），Core 拒绝绑定 IPC。IME 也在设定引擎前未连上 IBus。两者各自复验中。Ubuntu 24.04 正式候选包的 Debian 实装另列。 / The first GTK fixture used a group-writable `0775` ancestor, so Core refused to bind IPC. The IME fixture also failed to connect to IBus before setting the engine. Both are being retested independently. Installation of the Ubuntu 24.04 release candidate on Debian remains a separate gate.

## Debian GTK 本地与远程交互 / Debian GTK Local and Remote interaction

以上述相同二进制在 Debian 13.8 运行四套独立的 Xvfb、D-Bus、Openbox、AT-SPI 用例，临时目录位于 ext4 且祖先目录不可组写。GTK 4.18 对选取器、模块和授权按钮报告 `button`，旧夹具只接受 `push button`。夹具现在识别两种实际角色。 / Four independent Xvfb, D-Bus, Openbox and AT-SPI cases ran the same binaries on Debian 13.8 in private disk-backed paths. GTK 4.18 exposes the affected controls as `button`. The fixture now accepts both names.

| 真实效果 / Observed effect | 退出 / Exit | 日志 SHA-256 / Log SHA-256 |
| --- | --- | --- |
| Local Chat、跨连接运行观察、观察过期后的任务板 / Local Chat, run observation across connections and task board after observation expiry | 0 | `ebb59a51551750ce09a87160f060c73adab5a2eddd4de3b182f44ee87fcba327` |
| Teams 任务状态与受限重命名、Agent 目录配置写入、项目 workspace 绑定 / Team tasks and scoped rename, Agent directory write and project workspace binding | 0 | `36c72ed95b75d16649dbef722ffb0e3b1daff412e7a4c1c9338e2642bf9c192a` |
| GTK 选取附件、发送和 Core 归档 26 字节 / Native file picker, send and 26 archived bytes | 0 | `275350c877722a0c5bf4035a12eb5dfa1c84e86ab20d1c8ddc4ebba7c97a6994` |
| Remote TLS 票据与共享 Token、Chat、重连、保存和切换目标、loopback 免凭据 / Remote TLS pairing by ticket and shared token, Chat, reconnect, saved target, target switching and credential-free loopback | 0 | `53c9bfaa1e1b7bb0353ec56f8dd68049ed0252dc1875bd9e8b290156373723b6` |

夹具补丁 SHA-256 `c551daf8c454334e6a52de94fd343b76df57bfcb64a9cea65b163b10f4b83e58`。附件 `native-fixture.txt` 的 Core 归档摘要为 `c6da9683618e71879f3674efd2eadf5428be0a97ec6db7c16c777df870e645a5`。Remote 检查同时确认 Core Token 在 SQLite 中为哈希。 / The recorded fixture patch produced these runs. The Core archive hash for `native-fixture.txt` is shown above. The Remote fixture also verified a hashed Core token in SQLite.

## Debian GTK IBus 拼音 / Debian GTK IBus Pinyin

在同一组 Debian x86_64 二进制和私有 ext4 目录中，用独立 D-Bus/Xvfb 会话及显式 IBus socket 运行 `qa/nsh_s3_chat/run_linux.py --ime`。Debian 的 `ibus engine libpinyin` 返回 1，但立即查询和实际用例均确认引擎已切换为 `libpinyin`。按键 `zhongguo`、候选 `1` 使原生输入框显示 `中国`，此时 Core 无用户消息且 provider 未被调用。Enter 后 Core 恰保存一条 `中国`，并显示 provider 回复。退出码 0，日志 SHA-256 `b349eca91965b1c303d07fb77e721f41aa37b93449bd07be90e5c3f9ed7abe86`。 / A dedicated D-Bus/Xvfb session with an explicit IBus socket ran `--ime` against the same Debian binaries. The engine setter returned 1, but both an immediate readback and the fixture confirmed `libpinyin`. Native input showed `中国` after candidate selection, with zero Core messages and provider calls before Enter. Enter then persisted exactly one matching message and produced the provider reply. The probe exited 0.

## Windows 同账户 Named Pipe / Windows same-account Named Pipe

Windows-test x64 MSVC 在独立 LF 检出的 `89c6435e4ce66f094abb80a0253ad2d18acf728c` 及固定子模块上，仅对诊断编译的 `shared/client/src/local_ipc.rs` 启用 Windows IPC。首次诊断检出受 CRLF 影响，SQLite wire 描述校验拒绝构建。新检出设置 `core.autocrlf=false`，校验 `wire.proto` SHA-256 后，两端 release 构建完成。

On Windows-test x64 MSVC, a separate LF checkout of `89c6435e4ce66f094abb80a0253ad2d18acf728c` and its pinned submodules enabled Windows IPC in `shared/client/src/local_ipc.rs` solely for the diagnostic build. The first checkout failed SQLite wire descriptor verification because Git had converted the proto to CRLF. A fresh checkout with `core.autocrlf=false` verified the wire proto hash and built both release executables.

同一 SSH 账户在隔离临时目录运行 `smoke --local-only`，退出 0。8 个实际 Win32 客户端占满管道，第 9 个返回 `ERROR_PIPE_BUSY` (231)，释放后 NSH 经本地管道读取 Core 健康响应。两轮均由受控 Ctrl-C 正常退出，已连接对端收到 EOF，已删除的管道无法连接，第二轮在相同端点成功重绑。完整默认 smoke 的 SMB 对照返回 64，候选返回 53，故本轮无法按对照证明 SMB 拒绝。运行账户为 `zou`，第二个 SID 仍缺授权。生产守卫以此前 baseline 单独验收。

The same SSH account ran `smoke --local-only` under a disposable profile and exited 0. Eight real Win32 clients filled the pipe and the ninth received `ERROR_PIPE_BUSY` (231). After closing the clients, NSH received Core health through the local pipe. Two controlled Ctrl-C shutdowns exited normally, sent EOF to an established peer and removed the pipe. A fresh Gateway rebound the same endpoint between the two rounds. The full default smoke produced SMB control error 64 and candidate error 53, so this run could not establish rejection against a working SMB control. The account was `zou`. A second SID still requires authorization. The production guard has its separate baseline above.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Diagnostic Core | `1aea26d70daad6507fb057a118fc5d992e14520c18b94b58116b0265a21178d8` |
| Diagnostic NSH | `1dfadb713096b0aa4f03c4c4e27346abdc911c518656cdb08219b7c7dbfe3a2d` |
| Local smoke probe | `4dda55844d72c93c79bd6ecbc927ce850a84bf9118aedac29789ae97df1ae607` |
| Local smoke log | `5c93101bfff1874e0017c0ed68bb0c3ddecc6c0db97de2fb5c86dfbf9fb89c7a` |
| Local Gateway log | `cb2aa80c014355710973f1fbdc164959308704018c1197ea4e3e04592092a450` |
| Diagnostic build and SMB comparison log | `4b46c4d76667b4e80b53c80d65f59581a9115ee95060a4c1d3888c3a9646db8a` |

## Windows 现有桌面会话和 loopback / Windows console session and loopback

从 SSH 在已有 `WINDOWS11-VIRT\zou` 的 console Session 1 运行临时 `Interactive` / `Limited` 任务。实测进程非提权。沿用上文 `89c6435e4ce66f094abb80a0253ad2d18acf728c` Windows x64 release 产物，启动独立配置的 loopback Core 与 `--connect http://127.0.0.1:<ephemeral>` 原生 Shell。UI Automation 找到可见 `Aleph` 窗口和已连接状态，无 TokenWall。/ SSH invoked a temporary task on the existing console session, which ran unelevated. UI Automation observed the real window connected to the isolated loopback Gateway without a token prompt.

第一次夹具误把窗口关闭等同于进程退出。第二次按实际 close-to-hide 行为验证关闭后窗口隐藏、Shell 存活且独立 Gateway `/health` 仍为 `200`。夹具结束时回收自己的两个进程，确认测试端口关闭，并注销临时任务。本轮范围是现有账户、loopback 和窗口行为。LAN TLS TokenWall、IME、保存目标、重启回连及第二账户的 Named Pipe 仍待独立验收。 / The corrected run observed close-to-hide, a live shell and an independent Gateway still responding. The fixture removed its owned processes and scheduled task and verified the listener closed. LAN TLS pairing, Chat IME, saved targets, restart recovery and a second Named Pipe identity remain separate checks.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Core x64 | `aeca1264275ff4fcd6416ebebd3494d3476c442fcfdbfe4f20b2d85cfd4177d4` |
| NSH Shell x64 | `e4d7c151e00ad663d437f6daf9b52f21aa864519752f3e4fd12c755ebe804ffa` |
| PowerShell fixture | `b778d64d40f231100413b02d5a6ae3625b136a963ced3448b19e5cc17cbc207e` |
| Session 1 report | `62af361ed87220e659c323235ee3cd2769dcdd02109e3f7cd27a4a11ba0ac2d5` |
| SSH log | `eb690d2997cfb5cdb06b5363d81d0ef1b338a70055f4ed9e8902a65d97d71237` |

## Debian GTK 会话文件预览 / Debian GTK conversation file preview

Debian 13 x86_64 使用提交 `52d1a3b91542da2d5ec66907a3e3602f008dae56` 的 release Core 与 TSX 宿主。GTK 文件选择器提交 `native-fixture.txt`，Core 在会话 `agent:main:main:s1` 归档 26 字节。在同一窗口打开会话文件并选择预览，AT-SPI 读到归档正文 `NSH desktop attachment QA`。返回列表后该文件仍可选，关闭列表后输入框可用，验证进程退出 0。原生另存和图片预览仍待验收。 / The release GTK shell submitted the 26-byte attachment through the native picker. The session file view displayed its archived text, returned to the file list, and closed back to the composer. The runner exited 0. Native saving and image previews have separate acceptance checks.

| 项目 / Item | SHA-256 |
| --- | --- |
| Core | `e310ed230c0cedc36b1c5fc534282aec5fa592dd6e33c970a6e1f0bfa6cc4a0e` |
| TSX shell | `e9f129a436623834f20de8e7e7a22a151d1236e66fdc3f0ff88eb718c36b9dc5` |
| Archived attachment | `c6da9683618e71879f3674efd2eadf5428be0a97ec6db7c16c777df870e645a5` |
| `qa/nsh_s3_chat/run_linux.py` | `a251a1ef2e65e75fe26c07d812c46c6b7a4e205d825085ac7c7f66a1a92be479` |
| GTK log | `dad119477f29312eaccbcdc08cc62795dd0ee582c5664a16ec18dfd4946021cc` |

同一组 Debian release 二进制（源码 `52d1a3b91542da2d5ec66907a3e3602f008dae56`）分别在三个独立 Xvfb/D-Bus 会话发送 PNG、JPEG 与文本。每次从 GTK 文件选择器选择，核对 Core 原始归档字节，再进入会话文件预览。图片的 AT-SPI 标签与当前窗口截图均已验证，截图含与源图解码值相符的连续采样像素（每通道容差 3）。三个用例均返回列表、输入框，关闭并以 0 退出。 / Three isolated display sessions used the same Debian release binaries. Each exercised the native picker, exact Core archive, preview, list, composer and close. PNG and JPEG checks matched the labeled preview and a strip of decoded fixture color in the window screenshot.

| 用例 / Case | 归档字节与 SHA-256 / Archived bytes and SHA-256 | 截图 SHA-256 / Screenshot | 日志 SHA-256 / Log |
|---|---|---|---|
| PNG | 243 · `b305bb5cd26f617851f90d4d8d97f49c33cdf409e1d194288ec1ae3b9ab54928` | `3e44028d0ba104817c906b38a05dd96e346a04b2876f74303621fbd8dedda6a0` | `73349f9147aeed3a344180aff6f7cb2110ea88ed6cad891d5e1d0900b1e02466` |
| JPEG | 748 · `9b5d9cec95070ed9161bd9d60cb5bfebdfb9e54b73b2b96d8102611cc68aaf39` | `4d4b90c0511f35838a4e27ba33e9af21bb935f2bb276e994d2965611ab341ff3` | `9bd5cece49215ea7afb65a926d690984b995dde876b98b0badca7914818aa749` |
| Text | 26 · `c6da9683618e71879f3674efd2eadf5428be0a97ec6db7c16c777df870e645a5` | AT-SPI 正文 / text assertion | `2977094936ea726aca3a2770b07caed11c1867f807a71a35dd29c5ea19d33cb2` |

验收脚本 / Fixture SHA-256 `e272d48080b70244a80a222a6f3c7f0dd3e75e75de58bbd7cf150f05243c192c`。
