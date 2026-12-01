# S6 回退资产验签 / Rollback asset verification

2026-11-30，从 `rootazero/Aleph` 的 `v26.9.1` Release 重新下载三份整包及各自的 `.sig`。远端标签与本地标签均解析到 `c7ccf17496257d00c8ffdc479210368d257219dc`。以该提交的 `desktop/shell/tauri.conf.json` 中的更新公钥验签。 / On 2026-11-30, downloaded the three full packages and matching signatures from the GitHub release. The remote and local tags resolved to the same commit. Verification used the updater public key from that exact commit. [Release](https://github.com/rootazero/Aleph/releases/tag/v26.9.1) · [Release contract](../../reference/RELEASE.md)

| 平台 / Platform | 已验资产 / Verified asset | SHA-256 | `minisign -Vm` |
| --- | --- | --- | --- |
| macOS arm64 | `Aleph.app.tar.gz` | `7abe7e87a5ac484ac47bc72b1c5d1d5df8bc944827c134cd30612df89dd88e48` | 通过 / Passed |
| Linux x64 | `Aleph_26.9.1_amd64.AppImage` | `8c7b94e15d29333aa7261b25c6f792c627cf8237f668c1afa1d7fcefae60b8d4` | 通过 / Passed |
| Windows x64 | `Aleph_26.9.1_x64-setup.exe` | `75329d2c1d40a0e0b15028e78f70315df2aecd7fe5b8d8022d9d9a5f364d7d21` | 通过 / Passed |

三次验签均输出 `Signature and comment signature verified`。含标签提交、三份摘要与三条验签结果的本地 `verification.log` SHA-256 为 `5d616ffee15469f7b47f59a1b7bc3d04b32081f621235c082d6aba7b2a7d7ac5`。 / All three checks verified the signature and comment signature. The local verification log records the tagged commit, the three hashes and the signature outputs.

macOS 整包已在隔离目录解开。`CFBundleShortVersionString` 为 `26.9.1`，宿主和 `aleph-server` 均为 Mach-O arm64。`codesign -dv --verbose=3` 报 `Signature=adhoc` 和 `TeamIdentifier=not set`。`codesign --verify --deep --strict` 与 `spctl --assess --type execute` 均以 1 退出，报 `code has no resources but signature indicates they must be present`。该归档的 Tauri 更新签名验收通过，macOS 系统校验失败。 / The isolated extraction confirmed version 26.9.1 and arm64 for the host and Core. The app is ad hoc signed. Both macOS signature verification and Gatekeeper assessment returned exit 1 with the stated resource-seal error.

通过严格校验主机密钥的 SSH，把同一 `Aleph_26.9.1_x64-setup.exe` 传到已隔离的 `Windows-test`。目标机的 `Get-FileHash -Algorithm SHA256` 返回上表 Windows 摘要，`Get-AuthenticodeSignature` 返回 `NotSigned`。该文件已通过上表的 Tauri 更新密钥验签。/ On Windows-test, the installer matched the SHA-256 shown above. Authenticode reported `NotSigned`. The same file passed the Tauri update signature check.

从上述 macOS 归档抽取的 arm64 `aleph-server` SHA-256 为 `e7cee8b266745dbd4a1c9079abe9d1f4236c8d073952b50a79365c992ac0c040`，`--version` 返回 `aleph 26.9.1`。该二进制使用隔离 HOME 和配置、非默认 loopback 端口启动，`/health` 和带 Leptos 资源引用的 `/` 返回 200。收到 SIGTERM 后退出码为 0，端口关闭。验收 JSON SHA-256 为 `2dfe4d1657ba28accde0be0572af29816c82fbbd43ca226631afdd7d1546c017`。 / The arm64 Core extracted from that archive reported version 26.9.1. In an isolated home and profile at a non-default loopback port, it returned 200 for health and the Leptos root document. SIGTERM produced exit 0 and closed the listener. The recorded digest identifies the result JSON.

在 Debian-test 13.8 x86_64 重新校验上表 AppImage 的 SHA-256。原文件以 `APPIMAGE_EXTRACT_AND_RUN=1` 在隔离 HOME、Xvfb、D-Bus 与 Openbox 中运行，X11 列出 `Aleph` 窗口，包内 Core 在 loopback 的 `/health` 和带旧 Panel 资源的 `/` 返回 200，夹具清理后端口关闭。首轮遇到窗口管理器尚未初始化的竞态，第二轮等候 Window Manager 并通过。运行日志 SHA-256 为 `e5d0f586ede45c5c60e0d17f88695ec4aae2a634f12deb96e6671fa0f1622c53`。 / The exact verified AppImage launched on Debian 13.8 x86-64 in an isolated desktop session. The Aleph X11 window was visible, the bundled Core served health and the legacy Panel root, and the fixture confirmed listener cleanup. The successful retry allowed the window manager to initialize.

## 同一提交的三平台归档 / Three archives from one commit

三端复算下表归档，源码为 `a866918b6bc95374ebe410f60c60815c1f67d8c7`，插件与技能 gitlink 分别为 `b35ad47fe8eec3196b2dee70e51eadeacf3a620c` 和 `6c90f1b707378788e62db94ee00732f7b7feaa37`。三包均为当前 Leptos 默认入口的 26.9.1 发行演练件。各平台的 Core 升级、直接降级与停机快照恢复结果见下文。 / The three build hosts rehashed their 26.9.1 archives from the same pinned source. The macOS archive has an ad hoc bundle seal. Production updater signatures and signed installation or upgrade of the TSX entry are still pending.

| Asset | SHA-256 |
| --- | --- |
| `Aleph-26.9.1-macos-aarch64.tar.gz` | `b90668965979d2afe0d257b861858004dd3b53209528057ea82149b97afe8d5b` |
| `Aleph-26.9.1-linux-x86_64.tar.gz` | `f978569b479627aa26f2ce7d93ee36b15780b99a15c5bcd70bf0fe214eac39a1` |
| `Aleph-26.9.1-windows-x86_64.zip` | `a33e75faff4d8177bd12852d05d2acfa0bf6008211ea32af8951e02926821007` |

## 三平台开发签名 / Three-platform development signing

2026-12-01 使用 NSH 0.7.2 和独立开发 Ed25519 密钥为上表三份完整归档制作清单。`latest.json` SHA-256 为 `1a4126c991537c5f82fd3aea55f42fc2daeb0299280a8913613d2eb42ee13f07`，`latest.json.sig` 为 `b3bf140269b6508892d3a28a331f664c044a911ad9f081604ca55a9df745e3ab`。密钥保留在本机隔离测试目录，生产信任配置沿用仓库原值。 / On December 1, 2026, NSH 0.7.2 signed a manifest for all three complete archives with an isolated development Ed25519 key. The manifest and signature digests are listed above. The key resides in the isolated local fixture and the production configuration retains its original trust settings.

用 `nsh-updater` 0.7.2 的 `Config::check` 和 `Download` 核验每个目标的选择、大小和完整内容。以 `26.9.0` 测试配置选出 `26.9.1`，缺签名、篡改清单和同长度的归档字节篡改均被拒绝。`26.9.1` 配置跳过同版本更新。验收日志 SHA-256 `025141137adfd95bdbd61dc6da8fd6207d4ddc66e132b05584fdc4eaf7deda3f`。实际安装、升级和回退见独立实装验收。 / The updater library selected the 26.9.1 assets for a 26.9.0 test configuration and verified the size and full content for every platform. It rejected a missing signature, a changed manifest and an equal-length archive mutation, and skipped a 26.9.1 to 26.9.1 update. Installation, upgrade and rollback have separate acceptance checks.

## 开发签名整包安装演练 / Development-signed installation rehearsal

2026-12-01，macOS arm64、Debian-test 13 x86_64 与 Windows-test x64 在各自的隔离安装目录运行 NSH 0.7.2 的 `Config::check`、`Download` 和 `Installation::of`、`stage`、`finish`。验证通过后替换完整应用目录，再由夹具把先前目录移回原处。三端均检查原安装的标记随替换消失、恢复后重现，并在替换与恢复两个阶段运行各自包内 `aleph-server --version`。 / On 2026-12-01, macOS arm64, Debian-test 13 x86_64, and Windows-test x64 ran NSH 0.7.2's `Config::check`, `Download`, `Installation::of`, `stage`, and `finish` in isolated installation directories. After verification and full-directory replacement, the fixture moved the previous installation back. Every run checked that the previous installation's marker disappeared after replacement and reappeared after restoration, and ran the bundled `aleph-server --version` after both operations.

| 平台 / Platform | 安装日志 SHA-256 / Installation log SHA-256 | 退出码 / Exit |
| --- | --- | --- |
| macOS arm64 | `b803f058f66abfa7a99131eda8ce3c2b1f9f9cc5037e9e36a0ba618f92790778` | `0` |
| Debian-test x86_64 | `860051a830bf25745f7b7b4e4892f7f94944727b0d455612aea4cd46c1a590d0` | `0` |
| Windows-test x64 | `1d0164a38e02ee458f9912ed58086b4bd3c10c3197961f959f3dc81d60554473` | `0` |

夹具以 `26.9.0` 配置选中开发签名的 `26.9.1`，原目录用同一份包加标记建立。实际旧版 Tauri 包的会话和设备迁移另见下方回执。切换默认入口后须对新归档复演。 / The fixture selected the development-signed `26.9.1` using a `26.9.0` configuration and seeded the previous directory with the same archive plus a marker. The earlier Tauri release's actual conversation and device migration is recorded below. Rerun the rehearsal with the new archives after switching defaults.

## 候选签名工作流 / Candidate signing workflow

工作流 SHA-256 `8d23c71d8ebec77acfa5f3c3523d5bb45edc9afb46fc7b3e900ca1118b238116` 通过 actionlint 1.7.9。配置解析确认签名候选只需 `contents: read`，发布任务另需 `publish`。本地执行工作流的准备步骤，候选缺密钥时退出失败。 / The workflow passed actionlint. The preparation step failed when signing was requested without a key. Only the separate publication job has write access.

NSH 0.7.2 对隔离配置和三份测试字节生成清单，三项摘要全部与输入匹配。OpenSSL 按 NSH 的域前缀验证 Ed25519 签名。使用同一测试密钥配生产公钥时，NSH 拒绝签名。夹具清单 SHA-256 `85e5882a99242a9e83456215015d0db213334ee22d2cb6108849e7c55286081c`，签名文件 SHA-256 `3651c58898a6acea5d87ec0859125e76db252e24412c8cb26c115b7f0c07d3ee`。 / The isolated test manifest matched all three fixture digests and passed independent Ed25519 verification. NSH rejected the fixture key against the production public key. Hosted execution and production signing remain open.

### 平台归档选择 / Platform archive selection

本地执行发行步骤中的 Bash 归档选择代码。零个匹配和两个 macOS 归档都退出 `1`。只有一个 macOS 归档时，选择同一提交 `a866918b6bc95374ebe410f60c60815c1f67d8c7` 的实际包并复制到发行资产目录，SHA-256 `b90668965979d2afe0d257b861858004dd3b53209528057ea82149b97afe8d5b`。其他平台包和 Windows 安装器未参与该次选择。`actionlint` 含 ShellCheck 通过。

The workflow's Bash selection step exited `1` with zero or two macOS archive matches. With one match, it selected and copied the actual archive from `a866918b6bc95374ebe410f60c60815c1f67d8c7` to the release assets directory and preserved its SHA-256. The other platform archive and Windows installer did not affect selection. `actionlint` passed with ShellCheck enabled.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Workflow | `a69156ee25f50ff00c469b4512401070dae57974fd95d45ab6c945ff2d5eb3ac` |
| Bash selection test | `3e92ea5a063ea9b4763ba593571dcbc769711212698998d83505300175c52240` |

## Windows x64 Core 回退件 / Windows x64 rollback Core payload

在 Debian-test 私有目录中使用 Debian 13 的 7-Zip `25.01+dfsg-1~deb13u2` 从上表已验签 NSIS 安装器提取 `aleph-server.exe`。确认 PE32+ x86-64 后，在 Windows-test 再核验安装器及提取文件的摘要。以独立用户目录和 loopback 端口启动该 Core。`--version` 为 `aleph 26.9.1`，`/health` 与包含旧 Leptos 入口的 `/` 均返回 200，向独立控制台发送 Ctrl-C 后退出 0 且监听关闭。/ The signed NSIS archive yielded a PE32+ x86-64 Core. Windows-test rechecked both SHA-256 values, then ran the Core with an isolated profile and loopback listener. The version was `aleph 26.9.1`, health and the embedded legacy entry returned HTTP 200, and Ctrl-C stopped the process and listener cleanly.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| `aleph-server.exe` | `78990a2b126cd36d9553c239087e2d46d24cc4a0e16bc0f3afc90bf65b169ac9` |
| 提取日志 / Extraction log | `393956d3ab3ab11dcb3746bfc92ed3a3d6db37aacce19ead97c7f5958aad258a` |
| Windows 隔离探针 / Windows isolated probe | `25232d26ccb8d73618997184b85469856ad8f5e66e05f17db68d306875e545b1` |
| Windows 运行日志 / Windows run log | `481688efcd725c6ec031c676b4d03a1a617a3f2d58d92ab95975ce8f9f586c70` |

该轮证据覆盖旧安装器内的独立 Core。安装器执行、桌面启动与实装升级回退继续由整包门槛验收。/ This run covers the Core payload. Installer execution, desktop startup and installed upgrade and rollback remain whole-package checks.

## Debian 上的 Linux 整包数据与身份 / Packaged Linux Core data and identity on Debian

Debian 13.8 x86_64 使用旧版签名已验证的 AppImage（提交 `c7ccf17496257d00c8ffdc479210368d257219dc`）及 Ubuntu 24.04 x86_64 release 归档（提交 `a866918b6bc95374ebe410f60c60815c1f67d8c7`）内实际的 Core。旧版写入的会话可在升级后续写。原地降级只显示旧轮次；重新打开新版看见两轮。恢复停机快照后，旧版读回原轮次。四个阶段分别有 15、16、16、15 个 SQLite 数据库通过 quick_check，五次进程退出码均为 0。 / The extracted Cores exercised upgrade, in-place downgrade, candidate reopen and restoration of the pre-upgrade profile. Continuing the conversation preserved the original session. Its newer turn became visible again when the candidate reopened the upgraded data.

另一个隔离网络会话中，成员在旧版上完成配对。同一设备凭据在升级、原地降级、再次升级及旧版快照恢复后均通过 `users.me` 核验成员身份，五次进程正常退出。 / A member paired on the previous release before the upgrade. The original device reconnected with the same member identity across all four subsequent boots. The Linux archive uses the current desktop default. Production updater signing and installed whole-application rollback remain open.

| Evidence | SHA-256 |
|---|---|
| Tauri AppImage | `8c7b94e15d29333aa7261b25c6f792c627cf8237f668c1afa1d7fcefae60b8d4` |
| Previous Core | `0e5c4b4551a313bccd8cb980ae2f70206b108c35c2588e46f03ab0c13e2fa60e` |
| Ubuntu-built archive | `f978569b479627aa26f2ce7d93ee36b15780b99a15c5bcd70bf0fe214eac39a1` |
| Ubuntu-built Core | `14e4cff864f2a93026e2036f58382bebedcae134055531acffb92ea89a564076` |
| Conversation report | `c0552cf055ea10ebaa5846b1960c1cd789b9fb56862d44256f0136b75e4620db` |
| Conversation transcript | `83baeab84097432545db52e6ada0b86bf6b3486bf44d8fc032db44648958108a` |
| Paired-device transcript | `78c34121fde9d4606b44c563818cae64b42ac5c592a652ab0f96545110851395` |

## Windows 归档内的 Core 迁移 / Migration between packaged Windows Cores

Windows-test 使用旧版签名已验证的 NSIS 包（标签提交 `c7ccf17496257d00c8ffdc479210368d257219dc`）与同源 ZIP（提交 `a866918b6bc95374ebe410f60c60815c1f67d8c7`）内的 x64 Core。两份包与两份 Core 均在启动前核对 SHA-256。隔离配置经历五次启动。候选版读取并续写原会话，旧版在升级后的资料上只显示旧轮次，候选版再启动读回两轮。恢复升级前的停机快照后，旧版再次读回原对话。五个进程均经控制台 Ctrl-C 正常退出并释放端口。

The same conversation survived upgrade and continuation. After an in-place downgrade, the old Core displayed the original turn. Reopening the candidate showed both turns. A stopped-state snapshot restored the original history and the same 15 SQLite files and schema versions. SQLite quick checks passed on 15 files before upgrade, 16 after upgrade, 16 after the in-place downgrade and 15 after snapshot restoration. These checks cover packaged Core data compatibility. The signed desktop updater and desktop target restoration still require acceptance.

| 证据 / Evidence | SHA-256 |
|---|---|
| Previous NSIS | `75329d2c1d40a0e0b15028e78f70315df2aecd7fe5b8d8022d9d9a5f364d7d21` |
| Previous x64 Core | `78990a2b126cd36d9553c239087e2d46d24cc4a0e16bc0f3afc90bf65b169ac9` |
| Candidate ZIP | `a33e75faff4d8177bd12852d05d2acfa0bf6008211ea32af8951e02926821007` |
| Candidate x64 Core | `32247e99d57cc8ff3b81c2dffa43e67bdddb1c3396b16224d0bbb9d3b91d1222` |
| Windows five-boot report | `179afaa990aea13827d0efd6c8640be894a9dc6bccee05c401cb34d184a5be91` |
| Windows SSH transcript | `e764a29a78442e52944a0cfd43ad1c89fecccf6ffc8b2ed2da4b67b894e877f8` |

### Windows 升级前已配对设备 / Windows device paired before upgrade

Windows-test 在同一对归档中复用上表的 x64 Core，核验旧版先配对的 member 设备。测试使用隔离数据和随机 loopback 端口，按现有可信代理配置模拟远端来源，另用独立 operator Token 管理测试用户。升级、原地降级、重新升级及恢复旧快照后，仅提交同一设备凭据，`users.me` 均返回原 member ID 和角色。六次启动正常退出并释放端口，旧版与恢复快照各检查 11 个 SQLite 文件，三个中间阶段各检查 16 个。

Windows-test reused the two x64 Core binaries above. The old release paired a member device through the trusted-proxy path on a private loopback listener, with a separate operator token for fixture setup. The original device credential recovered the same member ID and role after upgrade, in-place downgrade, a second upgrade and snapshot restoration. All six processes exited cleanly and released the listener. SQLite quick checks passed on 11 databases before upgrade and after restore, and 16 in each intervening stage. This covers Core pairing state and a modeled proxy hop. Native Remote and the signed updater retain their separate acceptance criteria.

| 证据 / Evidence | SHA-256 |
|---|---|
| Fixture, verified again on Windows-test | `360327fed5fa1175373c866106f11c993382b2e5fc7179068f33d6e50142870a` |
| SSH transcript | `7eea2e5bddac38e7d51e8db8255e5698840304fc35f19f25d2f8bc16a63b4912` |
| Report extracted from the transcript | `1d7352c142d0d8c851c3a2aad0bc1723d810eef5e844688f33a263294bfae0cc` |

## macOS 归档内的 Core 迁移 / Migration between packaged macOS Cores

从旧 Tauri v26.9.1 归档和提交 `a866918b6bc95374ebe410f60c60815c1f67d8c7` 的本地 NSH 归档提取 Core，以同一个隔离账户数据目录启动五次。候选能读取旧会话并继续写入。原地降级时旧 Core 只显示旧消息，重开候选后两条消息均可见。恢复升级前停机快照后，旧 Core 能读取原会话。每次退出码均为 0，端口均关闭，四个阶段记录了 SQLite 检查结果。该结果适用于包内 Core；同版本正式签名整包的安装与更新仍待验证。

Both packaged Cores used one isolated data directory. The candidate read the original conversation and added a turn. The old Core displayed only the original turn on the upgraded state. Reopening the candidate recovered both turns. Restoring the stopped pre-upgrade snapshot recovered the original conversation in the old Core. All five processes exited cleanly and released their listeners.

| 证据 / Evidence | SHA-256 |
|---|---|
| Tauri archive | `7abe7e87a5ac484ac47bc72b1c5d1d5df8bc944827c134cd30612df89dd88e48` |
| Tauri Core | `e7cee8b266745dbd4a1c9079abe9d1f4236c8d073952b50a79365c992ac0c040` |
| NSH archive | `b90668965979d2afe0d257b861858004dd3b53209528057ea82149b97afe8d5b` |
| NSH Core | `6f23ed955d75405e0e7710580403753630f81f792ed3e3cdec8e782e4cd90c2d` |
| Five-boot report | `32c6627b4a6a3597f5ef7c902be53403c3169a564e32f98da1e73d85cfba8482` |
| Probe | `702e8eec33267bb6e8ba7128ed21337a2c2ed23de98ec95987320c8e53791ae0` |

### macOS 升级前已配对设备 / macOS device paired before upgrade

同一对 macOS 归档再次用于隔离验收。旧版先用独立 operator 初始化测试，再由已配置的可信代理路径为 member 配对。候选、原地降级、重开候选、恢复停机快照四个阶段均用原设备凭据核验 `users.me` 的 ID 和角色。六次运行正常退出，监听关闭，五个阶段分别通过 15、16、16、16、15 个 SQLite 文件的 quick check。首次夹具在旧 Core 退出时超时，最终轮保留隔离的 loopback 模型服务并使用本机缓存的 WebSocket 依赖。该轮验证包内 Core 的配对和数据，正式 updater 与原生目标恢复另有验收门槛。

The isolated fixture paired a member on the old Core through the configured trusted-proxy path. The same device credential returned the original member ID and role after upgrade, in-place downgrade, candidate restart and snapshot restoration. All six processes exited cleanly and released their listeners. SQLite quick checks covered 15, 16, 16, 16 and 15 databases. An earlier run timed out during old Core shutdown. The final run retained the fixture's loopback provider and used the locally cached WebSocket dependency. These results cover packaged Core state. The signed updater and native target restoration have separate acceptance criteria.

| 证据 / Evidence | SHA-256 |
|---|---|
| Isolated fixture | `14db330f096cfc88ebf2b413010e926e7779f4fd813cee869a517cfc8d5a73a8` |
| macOS transcript | `9864ffd80f8ffaadb683267eec3bb94b8c02ea4fc7283a1a1bba8c586f6dc6e2` |
| macOS report | `c6cb123f6afb073df8b3899832a1ed1a3176cdda4858251eb516bff759f64547` |

## 旧配对票据跨版本接续 / Pairing ticket continuity

同一对 macOS 归档的独立五次启动复验中，旧 Core 创建普通成员并签发其配对票据。新 Core 从原 SQLite 数据接续，兑换票据后 `users.me` 返回原成员 ID 与角色。再次运行旧 Core 并重启候选后，用同一设备凭据重连仍得到该成员。该例覆盖升级前签发、升级后兑换的票据；升级前已兑换的设备与桌面 Remote 链路另行验收。

The previous packaged Core issued a ticket for a fixture member. The candidate exchanged it from the same SQLite data directory and returned the original member ID and role. After the downgrade and candidate restart, the device credential reconnected as that same member. All five processes exited cleanly. Report SHA-256 `750db1f5c7ae8707c5d73a8ada6f929d6b2bceae1c5ab19d810c1bcdd608c624`, probe SHA-256 `a683fe972b5d415223dfd08078661efb3d73cd20dc5f6e3d2a0ba57c7cd41a7d`. The archive and binary digests are in the preceding section.

## macOS Core 与 SQLite 快照 / macOS Core and SQLite snapshot

在独立 macOS arm64 配置下，用上述旧归档的 Core 创建有真实回复的会话 `agent:main:main:s1`。正常退出后复制整份资料，再切到候选 Core `5c54a2c0add37ec06809ecee91c66a730c240cd2846696976f80446ec3975955`。候选读回旧消息，并在同一会话提交和读回第二轮。候选构建来源见[预览回执 / Preview receipt](2026-11-30-nsh-s6-preview-bookmarks-receipt.md)。

The Core from the old arm64 archive created `agent:main:main:s1` with a real reply in an isolated profile. After shutdown, the fixture copied the full profile and started the identified candidate Core, which read the old turn and committed and read a second turn in the same session.

- 旧 Core 直接打开升级后的资料只读到旧轮次。`security.db` 的 `user_version` 在旧版为 17，候选启动后为 19，旧 Core 直接重开后为 17。再启动候选，仍能在同一会话读回两轮。 / The old Core on the upgraded profile returned only the old turn. The observed `security.db` versions were 17 with the old Core, 19 after the candidate, and 17 after the in-place downgrade. Reopening the candidate still returned both turns.
- 保存升级后的隔离副本，再恢复升级前快照，从旧 Core 读回原会话及回复。五次进程退出均为 0，监听均释放，记录的 SQLite 文件均通过只读 `PRAGMA quick_check`，恢复后各库版本与升级前一致。 / The fixture kept the upgraded profile separately and restored the pre-upgrade snapshot. The old Core returned the original conversation and reply. All five processes exited 0 and closed their listeners. The checked databases passed read-only `PRAGMA quick_check`, and their restored user versions matched the pre-upgrade values.
- 早期试验在会话尚未提交时读到 `-32009`，另一次旧 Core 停止超时，夹具随后清理了进程。最终夹具等候已提交的回复和空闲会话。 / An early read raced session creation and returned `-32009`. A separate old-Core shutdown timed out, and the fixture cleaned up the process. The passing run waited for committed replies and an idle session.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Round-trip result | `38a34d31f8220b3d1f080e5138d7fd2d576c37c6d4141b3eeb15d13f509d426b` |
| Passing run log | `8b3358b5db59097e5122922be95075fb6770778ac09c204dda29d176ececadb5` |
| First in-place downgrade finding | `96ca06827f73f14c2f6a62fa26b83b28b777acff6be130f684e7bcd60c8ad74d` |
| Fixture Python | `f5251a3f99d43e8f7c119d7c8dfce1b0ae3925c1494d9c9cff64e0832c929d0c` |

此回执证明独立 Core 对会话与快照的行为。macOS 和 Windows 旧整包实装、正式三平台 NSH 候选验签与升级、已配对设备迁移及实装整包回退仍待验收。 / This receipt covers standalone Core behavior for the fixture conversation and snapshot. Old macOS and Windows installed launches, signed NSH upgrades across three platforms, installed device identity continuity, and installed whole-package rollback remain open.
