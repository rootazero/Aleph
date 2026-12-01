# 发版流程 (Release Process)

> 由根 `CLAUDE.md` 的「发版流程」一行指针指向本文。

## 桌面切换与回退 / Desktop cutover and rollback

最后一个 Tauri 完整桌面版是 [v26.9.1](https://github.com/rootazero/Aleph/releases/tag/v26.9.1)。保留对应平台的整包和同名 `.sig`；不要用新版本的 Panel 或 `aleph-server` 替换旧包内的文件。这里的签名是 Tauri 更新包签名，不代表安装包已通过操作系统签名或公证。 / Keep the platform archive and its matching `.sig` from the last full Tauri release. The signature authenticates the Tauri update asset, not its OS signing or notarization status.

| 平台 / Platform | v26.9.1 回退资产 / Rollback asset | SHA-256 |
| --- | --- | --- |
| macOS | `Aleph.app.tar.gz` | `7abe7e87a5ac484ac47bc72b1c5d1d5df8bc944827c134cd30612df89dd88e48` |
| Windows x64 | `Aleph_26.9.1_x64-setup.exe` | `75329d2c1d40a0e0b15028e78f70315df2aecd7fe5b8d8022d9d9a5f364d7d21` |
| Linux x64 | `Aleph_26.9.1_amd64.AppImage` | `8c7b94e15d29333aa7261b25c6f792c627cf8237f668c1afa1d7fcefae60b8d4` |

签名格式是 Base64 封装的 minisign 文件。先核对 SHA-256，再用 [v26.9.1 标签中的宿主配置](https://github.com/rootazero/Aleph/blob/v26.9.1/desktop/shell/tauri.conf.json) 中 `plugins.updater.pubkey` 验签：对 `.sig` 和 `pubkey` 分别做 Base64 解码，将输出存为 `<asset>.minisig` 与 `key.pub`，运行 `minisign -Vm <asset> -x <asset>.minisig -p key.pub`。 / Check the SHA-256 first. Base64-decode the matching `.sig` and the tagged `plugins.updater.pubkey` before verifying with minisign.

**切换到 NSH / Move to NSH:** 在 Tauri 中选择 **Quit & Stop Aleph**，确认旧本地 Gateway 已退出，再备份 Aleph 数据目录（默认 `~/.aleph`，包括配置和会话库）。手动安装新版 NSH 完整包。两版共用数据目录；已获准的回环连接不需要启动配对。旧版自动更新不会跨到 NSH。 / Quit and stop Tauri, back up Aleph data, then install the NSH desktop package manually. NSH reuses the data directory; an authorized loopback connection does not show startup pairing. The Tauri updater does not perform this migration.

**装回 Tauri / Reinstall Tauri:** 在 NSH 中选择 **Quit Aleph and Stop Server**，确认本地 Gateway 已退出。若 Gateway 由另一进程管理，按其启动方式停止服务，再替换应用。macOS 解开旧归档，用其中的 `Aleph.app` 替换 NSH 应用；Windows 用已验签的旧安装程序重装；Linux 给旧 AppImage 加执行权限后使用它。保留现有数据，不要把卸载当作清库步骤。如果旧版无法读取升级后的数据，先另存现状，再从切换前的备份恢复；不要直接覆盖唯一一份会话库。 / Quit NSH, stop any separately managed local Gateway through its service manager, and verify the local port has closed before reinstalling the verified old package. Keep the current data. If the old version cannot read it, preserve a copy and restore the pre-cutover backup rather than overwriting the only session database.

## 构建与发布 / Build and publish

发行流程先用固定工具链构建一次 NSH Web 资产，三个 Core 构建通过 `bundled-web-panel` 内嵌同一份产物。桌面打包统一使用 `--native-panel`。Leptos 构建仍随发行 Core 提供 Terminal、Viewer、社区 DOM 和其他兼容入口。 / The release workflow builds the NSH Web assets once with pinned tools, then embeds that artifact in each Core through `bundled-web-panel`. Desktop packaging selects `--native-panel`. The release Core also includes the Leptos build for Terminal, Viewer, community DOM and other compatibility routes.

S6 在本地使用隔离开发签名清单，实装替换和回退 macOS、Linux 归档及 Windows ZIP，核对已配对设备和 SQLite 停机快照。后续公开发布遵循下方 workflow 的签名及版本规则。 / S6 used an isolated development manifest to exercise real replacement and restoration with the macOS and Linux archives and Windows ZIP. It verified paired-device and stopped SQLite snapshot continuity. Public releases follow the workflow signing and version rules below. [最终整包 / Final packages](../superpowers/runs/2026-12-01-nsh-s6-final-package-receipt.md)

1. 从上一个 release 到本次提交整理 `CHANGELOG.md`，并加入新 CalVer 小节 `## [YY.M.D]`。 / Add the release notes before bumping the version.
2. `just verify-build` 可在 `origin/main` 运行三平台构建，上传产物供验收。 / The build-only run uploads artifacts without publishing.
3. 从 `main` 运行 `just release YY.M.D`。命令核对版本与新标签，更新 `VERSION`、`Cargo.toml`、`Cargo.lock` 和 `desktop/nsh-shell/nsh.json`，提交后推送并触发同一个 workflow。 / Publishing requires a fresh tag and successful builds on all three platforms.

| 平台 / Platform | 桌面整包 / Desktop archive | 独立服务 / Standalone server | Terminal Provider |
| --- | --- | --- | --- |
| macOS 14+ arm64 | `Aleph-<version>-macos-aarch64.tar.gz` | `aleph-server-aarch64-apple-darwin` | `aleph-terminal-provider-aarch64-apple-darwin` |
| Windows x64 | `Aleph-<version>-windows-x86_64.zip` | `aleph-server-x86_64-pc-windows-msvc.exe` | `aleph-terminal-provider-x86_64-pc-windows-msvc.exe` |
| Linux x64 | `Aleph-<version>-linux-x86_64.tar.gz` | `aleph-server-x86_64-unknown-linux-gnu` | `aleph-terminal-provider-x86_64-unknown-linux-gnu` |

每个平台的 `aleph-checksums-<triple>.txt` 记录发行版本、私有协议版本以及同次构建的服务与 Provider SHA-256。安装器固定同一个 tag，校验两项下载，把 Provider 装入服务旁的 `aleph-providers/terminal/<revision>/`，保留已有版本，最后原子替换 `default-revision`。如果在替换 selector 前中断，先前默认版本仍有效。升级前会校验原默认版本的协议和摘要。 / Each platform checksum file pairs the release revision, protocol and two SHA-256 digests. The standalone installers download from the same tag, verify both artifacts, preserve installed revisions, and atomically select the new default after publishing the verified server. An interrupted installation before selector publication retains the previously verified, protocol-compatible default.

桌面 job 校验已解包的服务与 Provider。若生成 Windows `Aleph-setup.exe`，job 还会在临时目录安装并核对两项摘要。macOS 按签名后的二进制生成摘要，并在最终 bundle 上验证签名。桌面应用维持 macOS 14 最低要求。Terminal 还要求系统提供可用的身份绑定进程清理 API。 / The desktop job verifies both binaries in the archive and in the Windows Setup installation when available. macOS uses the signed nested binaries for release digests and verifies the completed bundle. The desktop minimum stays at macOS 14. Terminal also requires the native identity-bound cleanup API. [Desktop build and updates](DESKTOP_SHELL.md#构建与更新--build-and-update)

每个平台的打包步骤要求输出恰好一个该平台的发行归档，将同一个文件上传为资产并解包检验。Windows 安装器单独检验。 / Each packaging job requires exactly one release archive for its platform. It uploads that file and uses the same bytes for extraction checks. The Windows installer has a separate check.

`aleph-app-release.yml` 固定 NSH 0.7.2。`sign_candidate=true` 使用 `NSH_UPDATE_SECRET_KEY` 对列出三平台归档摘要的清单签名，并按应用公钥验签。`publish=false` 时，清单、签名、归档及安装脚本保存在 `desktop-archives-<commit>` Actions artifact。缺密钥会使签名候选任务失败。单独选择 `publish=true` 时仍支持手动下载包。 / Request `sign_candidate` to require a manifest signed with the configured updater key. With publishing disabled, the read-only preparation job stores the archives, signed manifest and install scripts in a commit-named artifact. Publishing manual downloads still works when signing was not requested. Monitor platform jobs with `python3 scripts/poll_release_run.py`. [Build workflow](../../.github/workflows/aleph-app-release.yml)

旧版 Windows NSH 0.6.0 签名更新器逐项替换整包根目录。正常完成后使用新包自带的默认 Provider，旧包目录中的并行版本会随整包替换。强制中断可能留下混合文件。恢复时先用 **Quit Aleph and Stop Server** 停止应用持有的服务，确认本地端口已关闭，再以已校验的完整包恢复应用目录。独立管理的 Gateway 按其服务管理流程停止和恢复。保留已有数据。 / The legacy Windows NSH 0.6.0 signed updater swaps root entries individually. A completed full-app update replaces the previous provider tree with the packaged default. Forced interruption can leave a mixture of old and new files. To recover, choose **Quit Aleph and Stop Server**, verify that the local port has closed and restore the app directory from a verified full package. Use the existing service manager for separately managed Gateways and preserve user data. [Rollback procedure](#桌面切换与回退--desktop-cutover-and-rollback)
