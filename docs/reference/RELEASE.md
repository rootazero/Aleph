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

1. 从上一个 release 到本次提交整理 `CHANGELOG.md`，并加入新 CalVer 小节 `## [YY.M.D]`。 / Add the release notes before bumping the version.
2. `just verify-build` 可在 `origin/main` 运行三平台构建，上传产物供验收。 / The build-only run uploads artifacts without publishing.
3. 从 `main` 运行 `just release YY.M.D`。命令核对版本与新标签，更新 `VERSION`、`Cargo.toml`、`Cargo.lock` 和 `desktop/nsh-shell/nsh.json`，提交后推送并触发同一个 workflow。 / Publishing requires a fresh tag and successful builds on all three platforms.

| 平台 / Platform | 桌面整包 / Desktop archive | 独立服务 / Standalone server | Terminal Provider | Webhook Provider | Graph Provider | Browser Provider | Skills Provider |
| --- | --- | --- | --- | --- | --- | --- | --- |
| macOS 14+ arm64 | `Aleph-<version>-macos-aarch64.tar.gz` | `aleph-server-aarch64-apple-darwin` | `aleph-terminal-provider-aarch64-apple-darwin` | `aleph-webhook-provider-aarch64-apple-darwin` | `aleph-graph-provider-aarch64-apple-darwin` | `aleph-browser-provider-aarch64-apple-darwin` | `aleph-skills-provider-aarch64-apple-darwin` |
| Windows x64 | `Aleph-<version>-windows-x86_64.zip` | `aleph-server-x86_64-pc-windows-msvc.exe` | `aleph-terminal-provider-x86_64-pc-windows-msvc.exe` | `aleph-webhook-provider-x86_64-pc-windows-msvc.exe` | `aleph-graph-provider-x86_64-pc-windows-msvc.exe` | `aleph-browser-provider-x86_64-pc-windows-msvc.exe` | `aleph-skills-provider-x86_64-pc-windows-msvc.exe` |
| Linux x64 | `Aleph-<version>-linux-x86_64.tar.gz` | `aleph-server-x86_64-unknown-linux-gnu` | `aleph-terminal-provider-x86_64-unknown-linux-gnu` | `aleph-webhook-provider-x86_64-unknown-linux-gnu` | `aleph-graph-provider-x86_64-unknown-linux-gnu` | `aleph-browser-provider-x86_64-unknown-linux-gnu` | `aleph-skills-provider-x86_64-unknown-linux-gnu` |

`aleph-checksums-<triple>.txt` 记录发行版本和 Terminal、Webhook、Graph、Browser、Skills 的私有协议版本。后续行依次记录服务及五个 Provider 的 SHA-256。独立安装器先校验制品，再发布服务并逐个原子替换 `default-revision`。历史版本保留在 `aleph-providers/{terminal,webhook,graph,browser,skills}/<revision>/`。安装器也接受旧的 Terminal + Webhook 和 Terminal + Webhook + Graph 清单，以及仅加 Browser 或 Skills 的清单。 / The checksum header records the release revision and the private protocol versions for Terminal, Webhook, Graph, Browser, and Skills. Digest rows cover the server and five providers. Standalone installers verify artifacts before publishing the server and replacing each provider selector atomically. Prior revisions remain on disk. The installers accept the earlier two- and three-provider manifests and manifests with either Browser or Skills as the fourth provider.

桌面包将 Provider 目录放在 macOS 的 `Contents/Resources/aleph-providers/`，Linux 与 Windows 则放在服务旁。macOS 先签 Provider 再计算摘要，组装后校验最终 bundle。CI 校验已解包的服务和各 Provider，并在有安装包时安装和验证 Windows Setup。Webhook 和 Graph 的运行时 QA 覆盖替换及进程回收。Terminal 依赖系统的进程身份校验和清理 API。 / The macOS bundle stores the provider tree under `Contents/Resources`. Linux and Windows store it alongside the server. macOS hashes the signed provider executables and verifies the finished bundle. CI checks the unpacked binaries and the Windows Setup payload when available. Runtime probes exercise Webhook and Graph replacement and process reclamation. Terminal requires the native identity-bound cleanup API. [Desktop build and updates](DESKTOP_SHELL.md#构建与更新--build-and-update)

Linux 的独立服务和 NSH 包共用紧凑 Gateway 构建。发布构建仅对 `alephcore` 使用 `opt-level=s` 和 64 个 codegen units，随后剥离待发布 Gateway 副本的符号。 / The Linux standalone release and NSH archive ship the same compact Gateway. The build applies size optimization and 64 codegen units to `alephcore` and strips the staged Gateway executable. [Build helper](../../scripts/build_release_binaries.sh) · [Memory and latency measurements](../superpowers/runs/2026-12-01-browser-provider-followup.md#compact-linux-release--linux-紧凑发布构建)

本机 `just build` 和 `just build-debug` 按制品摘要登记 Graph、Browser 和 Skills，安装位置在 Cargo 实际 target 目录的服务旁，供 `bundled` 选择。开发制品沿用相同的运行时信任校验。 / Local `just build` and `just build-debug` stage Graph, Browser, and Skills by artifact digest beside the server in Cargo's resolved target directory. The `bundled` selector follows those artifacts, and the same runtime trust checks apply. [Local staging](../../scripts/stage_development_provider.sh)

`aleph-app-release.yml` 使用固定 NSH 0.7.2。配置 `NSH_UPDATE_SECRET_KEY` 后，发布任务为最终归档生成 `aleph-update.json` 和 `latest.json.sig`。未配置密钥时发布手动下载包。 / The release also includes the standalone install scripts. Monitor platform jobs with `python3 scripts/poll_release_run.py`. [Build workflow](../../.github/workflows/aleph-app-release.yml)

旧版 Windows NSH 0.6.0 签名更新器逐项替换整包根目录。正常完成后使用新包自带的默认 Provider，旧包目录中的并行版本会随整包替换。强制中断可能留下混合文件。恢复时先用 **Quit Aleph and Stop Server** 停止应用持有的服务，确认本地端口已关闭，再以已校验的完整包恢复应用目录。独立管理的 Gateway 按其服务管理流程停止和恢复。保留已有数据。 / The legacy Windows NSH 0.6.0 signed updater swaps root entries individually. A completed full-app update replaces the previous provider tree with the packaged default. Forced interruption can leave a mixture of old and new files. To recover, choose **Quit Aleph and Stop Server**, verify that the local port has closed and restore the app directory from a verified full package. Use the existing service manager for separately managed Gateways and preserve user data. [Rollback procedure](#桌面切换与回退--desktop-cutover-and-rollback)
