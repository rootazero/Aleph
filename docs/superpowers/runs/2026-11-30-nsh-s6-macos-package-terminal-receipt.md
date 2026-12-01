# S6 macOS 应用包与 Terminal 回执 / macOS package and Terminal receipt

2026-11-30 · macOS 27.2.1 arm64 · `26.9.1`

原应用封装把 `aleph-providers/terminal/default-revision` 放在 `Contents/MacOS`，`codesign --verify --deep --strict` 将其视作嵌套代码，报 `code object is not signed at all`。本切片让包内 Terminal provider 和清单使用 `Contents/Resources/aleph-providers`，Core 通过现有受信路径检查解析该目录。独立 Core 和其他平台继续用可执行文件旁的 `aleph-providers`。 / The original bundle placed provider metadata in `Contents/MacOS`, where strict verification treated it as unsigned nested code. The bundle now uses `Contents/Resources/aleph-providers`, with the same trusted-path checks during discovery. Standalone Core and other platforms use the executable-adjacent provider directory.

| 对象 / Object | 可追溯值 / Provenance |
|---|---|
| 隔离源码提交和树 / Isolated source revision and tree | `3ad6def06e4a2be8f371a46c1d04ab3a901980ad` · `f38630260c727616731d85c0891094067ce2eff7` |
| Core、打包脚本和发行路径补丁 / Core, packager and release-path diff SHA-256 | `bb078cdd406e60b60df4b5c0aa7030fad2f6bbe1f52b1a765b5797704dbb42b8` |
| `Aleph-26.9.1-macos-aarch64.tar.gz` | `3da9522260973d444b04dc99fa852f74565606723ba91475ae71c3dcaf95d498` |
| 包内 Core / Bundled Core | `8db42e265a4d4ae711000c912167bc764a713b18398dd278fc96ddcece61b13e` |
| 包内 Terminal provider / Bundled Terminal provider | `9477b20540e7a6592bb2050ce0eb9952174b31b978dab79254983de4ff6f51fe` |
| 打包日志 / Packaging log | `5dc86f047a2afce9a11958957d0e57dcb20667c2dd5f8b105bddcf7efc91ccc6` |
| 安装路径 Terminal 验证日志 / Installed-path Terminal smoke log | `83ba7d2f20080cae6c4b340ab6ff0cb06e1a7a5538eb37801800844fdeac16f8` |

- 本机运行正式打包脚本，退出 `0`。从同一归档解包，provider 单独严格校验与应用 `codesign --verify --deep --strict` 均成功。签名类型为 ad hoc。 / The local release packager exited `0`. Strict verification passed for both the provider and the complete extracted app. The bundle uses ad hoc code signing.
- 从可信用户目录运行发行流程的 `provider_lifecycle.py --native-smoke`，退出 `0`。实际 Core 先报告选定版本 `26.9.1` 且冷态无 provider，然后启动 Terminal 作业，关闭能力后回收两个 provider 进程和一个作业进程。工作盘 `/Volumes/TBU4` 上的解包副本触发了安装路径信任拒绝，可信目录使用同一份归档。 / The release smoke exited `0` from a trusted user-owned install directory. Core reported revision `26.9.1` cold without a provider, then started a Terminal job and reaped both provider processes and its job when disabled. The extraction on `/Volumes/TBU4` failed the install-path trust check, so the same archive was exercised from a trusted directory.
- 本回执覆盖当前默认 Leptos 的本机 macOS 包与 Terminal 生命周期。三平台更新签名、Developer ID、正式 TSX 包、保留用户数据的升级及整包回退仍待验收。 / This receipt covers a local macOS package with the current Leptos default and the Terminal lifecycle. Cross-platform update signatures, Developer ID, the production TSX package, upgrade with existing data and whole-package rollback remain open.

## 同一归档的 Local 启动 / Local launch of the same archive

重新校验归档后，在用户目录解包并用独立 HOME、ALEPH_HOME 和 XDG 目录启动实际 app。严格 ad hoc 验签成功。显示名为 Aleph 的 1178 × 832 窗口，包内 Core 以该 app 的子进程运行，CLI 输出 `aleph-server 26.9.1`。`127.0.0.1:18790` 的 `/health` 和带内嵌 Leptos 资源的 `/` 均返回 200。在原生菜单选择 `Quit Aleph and Stop Server`，app 退出 0，包内 Core 和端口均清理。初次夹具缺默认 agent，Core 明确拒绝该配置。验收使用包含默认 agent 的独立配置。

After rechecking the archive, the probe extracted it under the current user and launched the actual app with a disposable HOME, ALEPH_HOME and XDG directories. Strict ad hoc verification passed. The app displayed a 1178 × 832 Aleph window and owned the bundled Core child, whose CLI reported `aleph-server 26.9.1`. Loopback `/health` and `/` with the embedded Leptos assets returned 200. The native Quit Aleph and Stop Server action exited the app with status 0 and removed its Core process and listener. The first fixture lacked a default agent and Core rejected its configuration. The passing fixture provided an isolated default agent.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Launch report | `6dd3326fae3ea31f1881ff7bf61153456b24da5c1a641c7a0239acc8ef4faf3b` |
| Run log | `a2385a6f59d16546c0041c9a14a7e541a573214196e070d8d1d505f753a6103b` |
| Code-sign verification | `061aebe6f6486be9975e2fb7461eae8cb70da355307954edbce9765a00863819` |
| Native window | `c942782f135720fc7c93e796958014367d53ba70e6930abbbcf0e7baf0a9bb52` |
| Fixture Python | `5dc1e155a8b9b056fc88ef6984857eb01faa0920d97890c18ec16d5acc581d5e` |

## 发布工作流的解包校验 / Release workflow payload verification

发行步骤将解包后的 `Aleph.app` 交给 `qa/terminal/release_install.py`。旧调用传入 `Contents/MacOS`，在读取 `aleph-providers/terminal/default-revision` 时触发 `FileNotFoundError`。校验器现在从 `Contents/MacOS` 取 Core，从 `Contents/Resources` 取 provider 与选择器。以同源提交 `a866918b6bc95374ebe410f60c60815c1f67d8c7` 的归档 `b90668965979d2afe0d257b861858004dd3b53209528057ea82149b97afe8d5b` 重新解包，严格验签、读取清单及比对发布资产全部通过。此处验签为本地 ad hoc 签名。

The workflow passes the extracted app bundle to the payload verifier. The exact archive above passed strict ad hoc signature verification and both comparisons against independently staged nested binaries. A flat CLI fixture passed with the same bytes and rejected a changed revision selector. Core SHA-256 `6f23ed955d75405e0e7710580403753630f81f792ed3e3cdec8e782e4cd90c2d`, provider `9477b20540e7a6592bb2050ce0eb9952174b31b978dab79254983de4ff6f51fe`, release checksums file `daab937d2c04e5e432d4d25d25842788868a4031bcb5a6676287de045668b460`.

## 同源三平台构建的 macOS 归档 / macOS archive from the shared build revision

`a866918b6bc95374ebe410f60c60815c1f67d8c7` 及其 gitlink `plugins` (`b35ad47fe8eec3196b2dee70e51eadeacf3a620c`) 与 `skills` (`6c90f1b707378788e62db94ee00732f7b7feaa37`) 在隔离检出构建。正式脚本生成 `Aleph-26.9.1-macos-aarch64.tar.gz`。重新解包的应用通过 `codesign --verify --deep --strict`，签名类型为 `adhoc`。 / The release script built the current desktop default from the frozen revision and both gitlinks. The extracted application passed strict verification of its ad hoc seal. Production updater signing and Developer ID notarization remain open.

隔离 Local 启动显示 1182 × 834 的 Aleph 窗口。宿主启动包内唯一的直接子进程 Core 26.9.1，`/health` 和 Leptos 根页均返回 200。点击原生菜单 **Quit Aleph and Stop Server** 后宿主以 0 退出，子进程和监听均已关闭。 / The installed archive opened a visible window, served the embedded Panel from its own Core and stopped the owned process and listener through the native menu.

| 对象 / Evidence | SHA-256 |
|---|---|
| `Aleph-26.9.1-macos-aarch64.tar.gz` | `b90668965979d2afe0d257b861858004dd3b53209528057ea82149b97afe8d5b` |
| `Aleph` | `c7d2859acf92ec64f6366e697bdd89712a219525b91165dc3465cd781e09bae6` |
| `AlephBridge` | `39d494506213a5f17ecaae06fd5ecd7d351b46497fd8ee84bb1eb0cf90fdb977` |
| `aleph-server` | `6f23ed955d75405e0e7710580403753630f81f792ed3e3cdec8e782e4cd90c2d` |
| `aleph-terminal-provider` | `9477b20540e7a6592bb2050ce0eb9952174b31b978dab79254983de4ff6f51fe` |
| `report.json` | `5eaaf59944bc65a62b9a964053c300e2eb67a26d656f3711b71ab7e1e23ea42f` |
| `window.png` | `0f6fd6b0cae37a464ba781e21d76a8f2992e2e854f9ceb98b059a69d6eced045` |

## 隔离原生入口归档 / Isolated native-entry archive

在 `589979078d9f53f96b49dff135d3f280a9fb92a7` 和上列两个 gitlink 的隔离检出，使用 NSH 0.7.2、`just panel-tsx-bundle` 与 `scripts/nsh_package.sh --target macos` 构建原生入口。检出补丁启用 `tsx-panel`。打包器生成的 Rust runner 先通过 `#[native_components(macos)]` 注册 `aleph/panel-surface`，随后宿主 `App()` 激活随包 IPC，并给内层 AppView 提供完整的 `nsh/base` 与 Aleph UI 注册表。Core 使用同一修复后的 26.9.1 构建，Terminal provider 与 AlephBridge 沿用上节的同摘要二进制。 / An isolated checkout at this revision and the two gitlinks above enabled `tsx-panel` and used the release script. NSH registers the surface through the generated runner before mounting, then the shell enables bundled IPC and supplies the full component sets to the nested AppView. The archive contains the matching repaired Core and the byte-identical Terminal provider and AlephBridge listed above.

首轮在已创建的窗口中才注册组件，日志出现 `no native component is registered as aleph/panel-surface`。第二轮窗口已创建该组件，但 Rust runner 默认只给出 `nsh/base` 核心集合，缺少 `TextView`。第三轮归档解包后通过严格 ad hoc 校验。在干净测试目录中，真实 1180 × 832 窗口显示 `Connected`、`Gateway: healthy` 和 `desktop-ipc`。Core 26.9.1 健康检查通过，无 Token 输入。原生菜单 **Quit Aleph and Stop Server** 使宿主以 0 退出，测试 Core、socket 和监听均已关闭。 / The first two launches exposed late component registration and a missing `TextView` export. The third archive passed strict ad hoc verification and rendered a connected Overview over bundled IPC in a fresh profile. The owned Core reported healthy, and the native quit-and-stop action closed the process, socket and listener.

子 AppView 日志仍有 `application` 权限提示，原生菜单退出实际成功。此回执的签名范围是 macOS ad hoc 封装，正式更新签名、公证、Remote 和其他平台原生归档另行验收。 / The nested AppView logged an application-permission warning. The native menu still completed the recorded shutdown. The seal is ad hoc. Production updater signing, notarization, Remote and the other native platform archives have separate gates.

| 对象 / Evidence | SHA-256 |
|---|---|
| 隔离检出补丁 / Isolated checkout patch | `2cebbabd169ff308ba5e069093aefb25b46e0539532553505f3eb0a7b427c684` |
| `Aleph-26.9.1-macos-aarch64.tar.gz` | `2459da3ca52047bb763e4722f3940485deccffaa67fd751d784dfd382e32debb` |
| `Aleph` | `0e9dde9913dbce9263293fd52de3a878df90033f2f85a2f677cd0f7618e083af` |
| `aleph-server` after sealing | `0953eb217c7ac2fd5cbccdf6f1c29a7c8f1f129e6b40c377116af42a6fe3e1f5` |
| Strict seal verification | `c11d64169e0a71340f9f70e1ee64db750bce97c2ae9d2a9ee909d3dcaccd24a1` |
| Build transcript | `44f6e82b47098b1d2330889399cf0ac4bb5b122b3cb6243711e34d6ea45184ee` |
| Test probe | `6e619d4b1eed1a4e018b53ffef43227b3f4010333fa279ed8cf0834b1abbce6b` |
| `report.json` | `c3068816e2285d0e47eec7e75bb019ec71f9ef80a72ec0c9a1674027bd833859` |
| `window.png` | `01637a031a149422ddc115e83838e52f5942f49680f1e896254daab9c9ae3750` |
| First and second startup logs | `99b7784a6dbca51765518c223c81ad476efcdd54083e2012ef51b0acd3f0ef0c`, `47b8ad33ddb268206c7b2462680ae14a93ab1c8839a1bb10de528ba1ea3817a1` |

### 桌面 Cargo 配置复验 / Shell Cargo config retest

沿用上述隔离原生入口补丁和内置二进制，加入 `d87eaef1f` 的桌面 Cargo 配置，在 macOS arm64 重新打包。实际解包通过严格 ad hoc 校验，1180 × 832 原生窗口显示 `Connected`、`Gateway: healthy` 和 `desktop-ipc`。从原生菜单退出后，宿主退出码为 0，随包 Core、IPC socket 和监听器均已关闭。 / The macOS arm64 rebuild reused the isolated entry patch and bundled binaries and added the shell Cargo configuration from `d87eaef1f`. The extracted app passed strict ad hoc verification. The native window showed a healthy Gateway over desktop IPC. The native quit-and-stop action exited with status zero and closed the owned Core, socket and listener.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| macOS archive | `f43fe0f39fa245299a20acef8e38fed688a4650338c4e84ef60e9a96741d3f51` |
| App executable | `9b0e0782d025ed94d7295a87aa5cc047c0f16d76b1f8601904457d78150b545f` |
| Packaged Core | `0953eb217c7ac2fd5cbccdf6f1c29a7c8f1f129e6b40c377116af42a6fe3e1f5` |
| Package transcript | `5249a10f2d28e8dabe81ab3d7fc0c37dc4b46a158e0f6e3156d778d71072025c` |
| Window report | `df9845755fc5d9021ee580260b73beb66c787a415b2c236a75d2163ad19101b2` |
| Window screenshot | `8af2dfda619192ab5afc80ea1039294e6b48d70a17918d9ec4963a20bc82c5c8` |
