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
