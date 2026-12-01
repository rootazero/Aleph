# Aleph NSH S6 最终候选整包回执 / Final cutover package receipt

本次开发验收构建自 `9800538f591fb77d875a49a82acd77631dbbd594`，含桌面入口提交 `66acebf7e3e5c288a6ecbd00740dafe5f75d5692` 和独立 Web 默认值提交。基线 `13dd805eb5f9ca9af18d515752557de49ae6ef31` 是祖先，`plugins` 固定到 `b35ad47fe8eec3196b2dee70e51eadeacf3a620c`，`skills` 固定到 `6c90f1b707378788e62db94ee00732f7b7feaa37`。使用 NSH 0.7.2 与 wasm-bindgen 0.2.129。Windows 使用 Windows-test 的 x64 MSVC 和 `zou` Session 1，Linux 使用 Debian-test 上的 Ubuntu 24.04 x86_64 构建，在 Debian 13 上启动。Linux 编译使用的临时 swap 已移除。

The development acceptance build used `9800538f591fb77d875a49a82acd77631dbbd594`, including the independent desktop and Web selections. All builds shared the pinned plugin, skill and Web inputs. The Windows GUI ran under the unelevated `zou` session on Windows-test. An Ubuntu 24.04 x86_64 build ran on Debian 13. The Linux build's temporary swap was removed.

| 归档 / Archive | 归档 SHA-256 / Archive | 已安装 Core SHA-256 / Installed Core |
| --- | --- | --- |
| macOS arm64 | `7aacf9376aebb91406cdadc08d2f563fb7ec3b630d601b17eba744be86b31573` | `4dcbfa415058eab911c9a012f29cfc4a8bf0b126c7296c00a4f7fa7597ed77f7` |
| Ubuntu Linux x86_64 | `3b98f88c3db13ecc83cb2ec696003931eb841b10bde8c09edb138195dd27d0b1` | `686bb810c04be1fd6fd3fbd58985900b9a4244ef1377d1cc53d74f63374c5e73` |
| Windows x64 | `5ecea9041c4e48744e12988899a9ad834d1497f2b85ab4ed7a4f32369b1d4b6b` | `4997857fc580907ebb36db67d5f3c2cf6c19ec1a3aa5063d8865867de0f9953d` |

## 签名、安装及恢复 / Signing, installation and restoration

NSH 更新器核验了同一份隔离开发清单和各自完整归档，实际执行 `stage` / `finish`。每台机器把更新后的目录另存，再恢复所选前一版 `cda5c86359d014ddb00f0dbe8d9a3cd09da0152f` 的完整应用目录。读取实装 Core 时，从前一版已经配对的 member 继续连接，验证升级、原地回退和停机快照的 SQLite 数据。两个归档的盘上版本均为 26.9.1，夹具仅将更新选择的当前版本设为 26.9.0。Windows 构建输出 ZIP 和 Inno 脚本，此开发主机的打包步骤没有产出可执行 Setup。三端实际替换使用表内归档。

The NSH updater authenticated the same development manifest, verified every archive and ran the actual replacement. The fixture preserved the updated directory and restored the complete preceding `cda5c8635` application directory. Real boots verified a previously paired member and SQLite state across upgrade, in-place rollback and stopped-snapshot restoration. Both archives identify as 26.9.1 on disk. The isolated updater fixture used 26.9.0 for version selection. The Windows build produced the update ZIP and Inno project. This development run used the ZIP for installation and recovery.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Development manifest | `3679c8f8333b9a89a9a59b5a0bacd5080c9fc7d2dee5b88dae7d236d5e11e595` |
| Manifest signature | `6aace757ab49b504d5f57ef13f11a4946af5e1c589afc835fdfb60cac72ca857` |
| macOS replacement transcript | `fd8ebc9235df91b899ae8efa018ab2242d611cc47fef940e6bfe9a13c9cb827a` |
| Debian-test replacement transcript | `8c57cc159dbade0f49d74eafe9bba1dccedf9c11f24399d7eda336aac798053b` |
| Windows-test replacement transcript | `82d0b3fbbef7150a4d23e2e873a43c60fe57c8fca0c5dd2a86df2189a80700af` |
| macOS SQLite / paired transcripts | `91686fe35cf25d080df6f39dc2f3ada149a6993ed3d42cdebe538a1ae8ab0e26` / `d49b7d7bfa10cf904ffda162fa4c0dcdeb6f7b6120dab589f31978ea5b0c6cdd` |
| Debian-test SQLite / paired transcripts | `d65d6811da0313fece4b3149168efb15ab5a0eaf2e546fc0391e3ed4bf528934` / `d86f249cb1f5a903339708cd025fecbc4a6ec0176c07c14e39556a989c53d59f` |
| Windows-test SQLite / paired transcripts | `4564b96497d83f614f3ff6fbce1eadfc2461c61b8439f5543fc852746fd74233` / `52cb67a6b1e177305ac9e9ff94f92c793f1debf00c007e718cd45cae69bccd29` |

## 可见桌面与保留消费者 / Visible desktop and retained consumers

macOS 实装打开原生 Local，菜单退出清理所属 Core 与 socket。Debian 的原生 Local 窗口关闭后隐藏，退出夹具时回收 Core 和监听端口。Windows-test 实装 Local 继续走 WebView2，真实 Chat 和关闭通过。相同 Windows ZIP 打开 Remote 原生面板，使用独立 loopback Core 检查归档附件和系统 Save As。此前独立 LAN TLS 演练验证了保存目标、连接身份与重启后的读取。

The installed macOS app opened native Local and reaped its Core and socket on quit. Debian native Local hid the window on close and reaped the Core and listener on termination. Windows Local passed real Chat and close in WebView2. The same ZIP exercised the native Remote surface and system Save As with an isolated loopback Core. Earlier LAN TLS runs covered target persistence, connection identity and restart. [macOS](2026-12-01-nsh-s6-macos-remote-receipt.md) · [Windows](2026-12-01-nsh-s6-windows-remote-receipt.md)

| 验证 / Verification | SHA-256 |
| --- | --- |
| macOS Local window report | `d1fab946b7bdad7a3690ceb0a94589e393137229bf1649dd7e0e60b348379f11` |
| Windows Local WebView2 report | `05515654560e9966aa7f9375c5ce774b34f1bfd479ea6b8628679359a3c6e929` |
| Windows native Save As transcript | `f1c4d66579eb7ba94973d1895444b0797dbb9d02b3b30639fdb250dfb86f771b` |
| Debian Terminal lifecycle transcript | `bd7df10b9ed4096dd0668384762a38dcb6d315231dca53a6bc0194306a07b14a` |
| Viewer grant, frame and target close transcript | `bdcd31be379915a1fe2932300abc97aead56ba7c220276b0ca4e66a86c1c49ad` |
| Modular DOM mount and withdrawal transcript | `9c5a5f61bdf6f4652cada788be70ccab0a7febd75ab9a8ba3c243dbe29a5c8c3` |

## 最终 Web 矩阵 / Final Web matrix

浏览器从最终签封的 macOS Core 读取内嵌资产，省略两项 Web 开关和目录覆盖。390 px 和 1100 px 各使用原生 TLS 和可信 TLS 反代。四格检查默认入口、同源 Cookie 和 WebSocket、真实 Wasm、刷新和历史，四格检查已配对旧设备接续与撤销。另四格明确关掉两项开关，验证退回旧入口。逐格 58 条 URL 核对 16 个精确跳转、32 个查询或末尾斜杠变体、10 个兼容入口。明文 loopback 复验了旧入口和不可信转发头。

The browser loaded the embedded assets from the sealed macOS package with both Web flags and the directory override omitted. Real Chromium ran at 390 px and 1100 px over native TLS and a trusted TLS proxy. Cases covered the entry, scoped Cookie and WebSocket, actual Wasm, reload and history, old-device handoff and revocation, and explicit rollback. The 58-path survey per layout and transport checked 16 exact redirects, 32 query or trailing-slash variants, and 10 compatibility paths. The plain loopback check retained the legacy entry and rejected forged proxy protocol. All 17 browser and loopback runs exited zero.

| 浏览器报告 / Browser report | 直连 / Native TLS 390 | 直连 / Native TLS 1100 | 代理 / Proxy 390 | 代理 / Proxy 1100 |
| --- | --- | --- | --- | --- |
| Default | `ac7454d4c75466a645ac4774ee909be7b5af5690e02e6bf061d12d1632dc9858` | `761d28bd83937117b531b2aebd239a00a5912d21b452f7a7ecaa55993aa6d1ea` | `105374dcb9e98e36612235440ae023172801c62ecb5e4944be53095f6271123b` | `06511508fda20de4cadcfd86916c08cfeef6abdd90ffa3269898a35b3ec9d4a5` |
| Census | `6adda03806226c3655dfd590d369b4e8a9be7c846d272cb6957526c7fd6e4a9d` | `9606d4fe7345085eda5770841bd34f3abbd983f9cf20c80a0351bd4cb3cef50c` | `e38c054bb256733ed2c648c3c9b4a81e411e3c28e679486a226934f5f97c8a41` | `fb2bb2e2b6c8106d93492e9e12134ce26c244ba9bd9b35204b710fbd01563c56` |
| Device handoff | `1a3ba92559ae15f87b8dfa61622a7ab5cc515783c613d4fb9c220c8191440fb3` | `59489a10c544183a30d6d6b46c5aae085284eb6b852a00206bd2a80995702d57` | `53d82016874e6ab367a713450a5699204ac42dbaebc41693cdb2c59f15f282a6` | `c074781e19d173ccb23f44a99c4e2a544d13456ca89fb8c5422c3037936ab54e` |
| Explicit rollback | `30ad29e6d48aad89ba89c3afe645dd7cd8024c649ca333679b4ded56f6481590` | `cf1295585537e8021fad411f10d578fb338d7f7f296666f38c73de365c8b0b05` | `9e0e0ad4ce1e1e6942b2f2ecea210bc4cfc25135f69739bc23b8b9767765ce75` | `a4b7581620f0640261e71ad7f0f774ca5a3940e6ad17ff196bc6932875987970` |

Loopback report SHA-256 `6f3e06a76b26b9a9d279a8ed1aca3fcfaf3a8612bfd689a15c5afd7f4d83def6`. Embedded index SHA-256 `7a071739126422a2e0d0236139114f7d2d1995d7568c1f0f5c1857e83cbb2597`. NSH Wasm SHA-256 `b03aba5b2301500009136de32943224cf71e77b411f033700487949da6c75b88`.

## 本地切换与保留边界 / Local cutover and compatibility

`cf06637ec` 和 `3e4734f2e` 分别合入了已验收的桌面和 Web 默认值。与验收构建 `9800538f591fb77d875a49a82acd77631dbbd594` 对照，产品源码、打包接线和 gitlink 相同。显式关闭 `gateway.panel_web_root` 或 `gateway.panel_web_preview_bookmarks` 可分别回退旧首页或旧书签。默认 HTTPS 首页和 16 条精确书签使用 NSH。兼容路径、Windows Local 和明文回环仍使用发布包的 Leptos 构件。

The verified desktop and Web defaults landed independently in `cf06637ec` and `3e4734f2e`. Product source, packaging and gitlinks match the acceptance build. Each Web flag can restore its legacy route independently. The default HTTPS root and 16 exact bookmarks use NSH. Compatibility paths, Windows Local and plain loopback use the packaged Leptos assets. [入口与消费者台账 / Entry and consumer ledger](../plans/2026-11-28-nsh-panel-production-entry-ledger.md#s6-入口处置--s6-entry-disposition)
