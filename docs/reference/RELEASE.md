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

发行流程先用固定工具链构建一次 NSH Web 资产，三个 Core 构建通过 `bundled-web-panel` 内嵌同一份产物。桌面打包统一使用 `--native-panel`。Terminal、Viewer、社区 DOM 和迁移书签使用同一份 NSH Web 包。恢复旧整包时使用已校验的完整发行资产，历史源码见 [退役归档](../../archive/removed-leptos-panel/README.md)。 / The release workflow builds the NSH Web assets once with pinned tools, then embeds that artifact in each Core through `bundled-web-panel`. Desktop packaging selects `--native-panel`. Restore with a verified complete release artifact. The archive preserves historical source.

S6 在本地使用隔离开发签名清单，实装替换和回退 macOS、Linux 归档及 Windows ZIP，核对已配对设备和 SQLite 停机快照。后续公开发布遵循下方 workflow 的签名及版本规则。 / S6 used an isolated development manifest to exercise real replacement and restoration with the macOS and Linux archives and Windows ZIP. It verified paired-device and stopped SQLite snapshot continuity. Public releases follow the workflow signing and version rules below. [最终整包 / Final packages](../superpowers/runs/2026-12-01-nsh-s6-final-package-receipt.md)

1. 从上一个 release 到本次提交整理 `CHANGELOG.md`，并加入新 CalVer 小节 `## [YY.M.D]`。 / Add the release notes before bumping the version.
2. `just verify-build` 可在 `origin/main` 运行三平台构建，上传产物供验收。 / The build-only run uploads artifacts without publishing.
3. 从 `main` 运行 `just release YY.M.D`。命令核对版本与新标签，更新 `VERSION`、`Cargo.toml`、`Cargo.lock` 和 `desktop/nsh-shell/nsh.json`，提交后推送并触发同一个 workflow。 / Publishing requires a fresh tag and successful builds on all three platforms.

| 平台 / Platform | 桌面整包 / Desktop archive | 独立服务 / Standalone server | Terminal Provider | Computer Use Provider | Webhook Provider | Graph Provider | A2A Provider | Feishu Provider | Browser Provider | Skills Provider | Subagents Provider | Sandbox Provider | Voice Provider | MCP Provider |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| macOS 14+ arm64 | `Aleph-<version>-macos-aarch64.tar.gz` | `aleph-server-aarch64-apple-darwin` | `aleph-terminal-provider-aarch64-apple-darwin` | `aleph-computer-use-provider-aarch64-apple-darwin` | `aleph-webhook-provider-aarch64-apple-darwin` | `aleph-graph-provider-aarch64-apple-darwin` | `aleph-a2a-provider-aarch64-apple-darwin` | `aleph-feishu-provider-aarch64-apple-darwin` | `aleph-browser-provider-aarch64-apple-darwin` | `aleph-skills-provider-aarch64-apple-darwin` | `aleph-subagents-provider-aarch64-apple-darwin` | `aleph-sandbox-provider-aarch64-apple-darwin` | `aleph-voice-provider-aarch64-apple-darwin` | `aleph-mcp-provider-aarch64-apple-darwin` |
| Windows x64 | `Aleph-<version>-windows-x86_64.zip` | `aleph-server-x86_64-pc-windows-msvc.exe` | `aleph-terminal-provider-x86_64-pc-windows-msvc.exe` | `aleph-computer-use-provider-x86_64-pc-windows-msvc.exe` | `aleph-webhook-provider-x86_64-pc-windows-msvc.exe` | `aleph-graph-provider-x86_64-pc-windows-msvc.exe` | `aleph-a2a-provider-x86_64-pc-windows-msvc.exe` | `aleph-feishu-provider-x86_64-pc-windows-msvc.exe` | `aleph-browser-provider-x86_64-pc-windows-msvc.exe` | `aleph-skills-provider-x86_64-pc-windows-msvc.exe` | `aleph-subagents-provider-x86_64-pc-windows-msvc.exe` | `aleph-sandbox-provider-x86_64-pc-windows-msvc.exe` | `aleph-voice-provider-x86_64-pc-windows-msvc.exe` | `aleph-mcp-provider-x86_64-pc-windows-msvc.exe` |
| Linux x64 | `Aleph-<version>-linux-x86_64.tar.gz` | `aleph-server-x86_64-unknown-linux-gnu` | `aleph-terminal-provider-x86_64-unknown-linux-gnu` | `aleph-computer-use-provider-x86_64-unknown-linux-gnu` | `aleph-webhook-provider-x86_64-unknown-linux-gnu` | `aleph-graph-provider-x86_64-unknown-linux-gnu` | `aleph-a2a-provider-x86_64-unknown-linux-gnu` | `aleph-feishu-provider-x86_64-unknown-linux-gnu` | `aleph-browser-provider-x86_64-unknown-linux-gnu` | `aleph-skills-provider-x86_64-unknown-linux-gnu` | `aleph-subagents-provider-x86_64-unknown-linux-gnu` | `aleph-sandbox-provider-x86_64-unknown-linux-gnu` | `aleph-voice-provider-x86_64-unknown-linux-gnu` | `aleph-mcp-provider-x86_64-unknown-linux-gnu` |

`aleph-checksums-<triple>.txt` 首行记录发行版本及 Terminal、Computer Use、Webhook、Graph、A2A、Feishu、Browser、Skills、Subagents、Sandbox、Voice、MCP 的协议版本。随后依次列出服务和十二个 Provider 的 SHA-256 与制品名。macOS 末行列出已签名的 `aleph-bridge-aarch64-apple-darwin`。独立安装器校验制品后发布服务，再逐个原子替换使用 `default-revision` 的 Provider 选择器。历史版本保留在 `aleph-providers/<kind>/<revision>/`。回退发行版时使用该版安装器。 / The header records the release and the twelve provider protocol versions. Digest rows cover the server and the Terminal, Computer Use, Webhook, Graph, A2A, Feishu, Browser, Skills, Subagents, Sandbox, Voice, and MCP providers in that order, followed on macOS by the signed Swift helper. Installers verify the payloads before installing the server and atomically replacing each applicable `default-revision` selector. Earlier revisions remain under `aleph-providers/<kind>/<revision>/`. Use the installer for the destination release when rolling back.

独立安装器仅在显式 `ALEPH_VERSION` 精确匹配已存在的 GitHub 标签，且该标签的源树早于 MCP Provider IPC 时接受缺少 MCP 的历史清单。默认安装及包含 MCP IPC 的版本均要求 MCP 制品和摘要。 / A standalone install accepts a manifest without MCP only for an explicit `ALEPH_VERSION` that resolves to an existing GitHub tag whose source tree predates the MCP Provider IPC crate. Default installs and revisions containing that crate require the MCP payload and digest.

A2A Provider 与 Core 同一发行版本交付，安装在 `aleph-providers/a2a/<release>/aleph-a2a-provider`（Windows 带 `.exe`），不使用独立的 provider 修订号。发行流程对可执行文件签名后再计算摘要；运行时握手拒绝版本不匹配的安装。该伴随进程不随服务预启动，只在获准的出站委派、显式添加或显式刷新 peer 时按需拉起。 / The A2A Provider ships with the same release as Core into `aleph-providers/a2a/<release>/aleph-a2a-provider` and does not use an independent provider revision. The pipeline signs the executable before hashing it, and the runtime handshake rejects a mismatched installation. The companion is not pre-started with the server; it starts on demand for an authorized outbound delegation, an explicit peer add, or an explicit peer refresh.

macOS Computer Use 的版本目录内含 `AlephBridge`，`manifest.json` 同时记录 provider 的 `sha256` 和 helper 的 `helper_sha256`。签名先于摘要计算。 / The macOS Computer Use revision directory contains `AlephBridge` alongside its companion. The manifest verifies both signed payloads. [Desktop bridge](DESKTOP_BRIDGE.md#computer-use-provider--computer-use-提供器)

桌面包将 Provider 目录放在 macOS 的 `Contents/Resources/aleph-providers/`，Linux 与 Windows 则放在服务旁。macOS 先签 Provider 再计算摘要，组装后校验最终 bundle。CI 校验已解包的服务和各 Provider，并在有安装包时安装和验证 Windows Setup。Sandbox 的归档验证检查摘要、被动查询和 Gateway 冷态。macOS 和 Windows 还执行本地命令并核对实际进程映像。Windows 分别终止测试 Core 和 Provider，验证运行中的原生启动进程退出。 / The macOS bundle stores the provider tree under `Contents/Resources`. Linux and Windows store it alongside the server. macOS hashes the signed provider executables and verifies the finished bundle. CI checks the unpacked binaries and the Windows Setup payload when available. The Sandbox archive probe checks the digest, passive reads and cold Gateway state on all three platforms. The macOS and Windows probes also run a local command and identify the installed process image. Windows terminates the fixture Core and provider in separate runs and verifies that the native launcher exits. [Desktop build and updates](DESKTOP_SHELL.md#构建与更新--build-and-update) · [Sandbox archive probe](../../qa/sandbox/release_lifecycle.py)

Sandbox 安装清单与私有 IPC 使用协议 5。Core 与 Provider 必须配套部署，固定 Git 请求携带审批时的仓库身份和管道读端。原生观测仍为可选扩展。 / The Sandbox manifest and private IPC require protocol 5. Deploy matching Core and provider builds to transfer the reader and verify the repository approved for a fixed Git request. Native observations remain optional. [Sandbox lifecycle](SANDBOX.md#provider-lifecycle--provider-生命周期)

Linux 普通沙箱执行要求 `bwrap` 解析到 root 所有的可执行文件，规范化路径上的各级目录也须由 root 所有，且文件与目录均不可由组或其他用户写入。过去仅依赖用户可写 `PATH` 目录中副本的部署需要改用受信的系统安装。Fixed JSONL 继续要求规范化路径位于 `/usr` 下。 / Ordinary Linux sandbox execution requires `bwrap` to resolve to a root-owned executable. Every directory on its canonical path must also be root-owned, and neither group nor other users may write to the file or those directories. Deployments relying on a copy in a user-writable `PATH` directory need a trusted system installation. Fixed JSONL continues to require a canonical path under `/usr`. [Linux backend selection](../../crates/aleph-sandbox-provider-ipc/src/platform.rs)

Linux 的独立服务和 NSH 包共用紧凑 Gateway 构建。发布构建仅对 `alephcore` 使用 `opt-level=s` 和 64 个 codegen units，随后剥离待发布 Gateway 副本的符号。 / The Linux standalone release and NSH archive ship the same compact Gateway. The build applies size optimization and 64 codegen units to `alephcore` and strips the staged Gateway executable. [Build helper](../../scripts/build_release_binaries.sh) · [Memory and latency measurements](../superpowers/runs/2026-12-01-browser-provider-followup.md#compact-linux-release--linux-紧凑发布构建)
本机 `just build` 和 `just build-debug` 按制品摘要登记 Graph 与 Sandbox，安装位置在 Cargo 实际 target 目录的服务旁，供 `bundled` 选择。开发制品沿用相同的运行时信任校验。 / Local `just build` and `just build-debug` stage Graph and Sandbox by artifact digest beside the server in Cargo's resolved target directory. The `bundled` selector follows that artifact, and the same runtime trust checks apply. [Local staging](../../scripts/stage_dev_provider.sh)

本机 `just build` 和 `just build-debug` 在 Cargo 实际 target 目录的服务旁按摘要登记 Graph、Feishu、Browser、Skills、Sandbox 和 MCP，按 Aleph 发行版本登记 A2A 和 Voice。开发制品沿用运行时信任校验。 / Local `just build` and `just build-debug` stage Graph, Feishu, Browser, Skills, Sandbox, and MCP by artifact digest and A2A and Voice by Aleph release next to the server in Cargo’s resolved target directory. All use runtime trust checks. [Graph, A2A, Sandbox, and Voice staging](../../scripts/stage_dev_provider.sh) · [Feishu staging](../../scripts/stage_feishu_provider.sh) · [Browser, Skills, and MCP staging](../../scripts/stage_development_provider.sh)

每个平台的打包步骤要求输出恰好一个该平台的发行归档，将同一个文件上传为资产并解包检验。Windows 安装器单独检验。 / Each packaging job requires exactly one release archive for its platform. It uploads that file and uses the same bytes for extraction checks. The Windows installer has a separate check.

`aleph-app-release.yml` 固定 NSH 0.10.0。`sign_candidate=true` 使用 `NSH_UPDATE_SECRET_KEY` 对列出三平台归档摘要的清单签名，并按应用公钥验签。`publish=false` 时，清单、签名、归档及安装脚本保存在 `desktop-archives-<commit>` Actions artifact。缺密钥会使签名候选任务失败。单独选择 `publish=true` 时仍支持手动下载包。 / Request `sign_candidate` to require a manifest signed with the configured updater key. With publishing disabled, the read-only preparation job stores the archives, signed manifest and install scripts in a commit-named artifact. Publishing manual downloads still works when signing was not requested. Monitor platform jobs with `python3 scripts/poll_release_run.py`. [Build workflow](../../.github/workflows/aleph-app-release.yml)

签名产物上传前，[校验脚本](../../scripts/verify_nsh_release.py)使用桌面应用配置的公钥验证原始清单，再逐项核对应用 ID、版本及三个平台归档的文件名、大小和 SHA-256。脚本从同一个文件句柄读取归档，要求桌面宿主和 Core 各有一份非空常规文件，输出每个程序的 SHA-256。该结果仅描述归档内容，不能单独启用本机授权。

Before uploading signed artifacts, CI checks the exact manifest bytes against the configured application key. It checks the app ID, version and all three archive names, sizes and SHA-256 digests. From each verified file handle it requires one nonempty regular file per executable and reports the SHA-256 of the desktop host and Core. Archive measurements alone cannot identify a live peer or enable native authorization.

#### macOS 本机授权候选包 / macOS native authorization candidates

在同版本的 macOS 构建机上，给 `scripts/nsh_package.sh --target macos --out "$OUT"` 同时传入 `--developer-id "$CERT_SHA1" --provision-profile "$PROFILE"`。前者是有效 Developer ID Application 证书的 40 位十六进制指纹，后者是 Apple 签发给该应用的描述文件。脚本检查证书、团队、应用 ID 和有效期，只有宿主获得该应用的默认钥匙串访问组。脚本先签嵌套程序，再记录摘要，最后签宿主。两份 AlephBridge 复用同一签名。签名要求时间戳和强化运行时，失败即停止。两个参数都省略时沿用 ad hoc 开发打包。当前托管发布工作流未提供这两个参数，签过更新清单也不能证明 Developer ID 身份。

On a matching macOS builder, add both `--developer-id "$CERT_SHA1" --provision-profile "$PROFILE"` to `scripts/nsh_package.sh --target macos --out "$OUT"`. Supply the 40 hexadecimal digits of a valid Developer ID Application certificate fingerprint and the Apple profile for this app. The script checks certificate, team, application ID and expiration. Only the host claims the app's default keychain group. Sign nested code before computing digests, reuse the signed AlephBridge for both locations and sign the host last. Signing requires a timestamp and hardened runtime. Failure stops the build. Omitting both inputs retains ad hoc development packaging. The hosted release workflow currently omits both. Updater signing alone cannot establish Developer ID identity.

完成三平台更新清单签署后，在具备同团队 Developer ID Installer 身份、支持 `pkeyutl -rawin` 的 OpenSSL 和 Python 3.11 以上版本的构建机上运行以下命令。输入是含签名清单、分离签名和原始 macOS 归档的目录。指定证书完整通用名，输出路径必须尚不存在。 / After signing the three-platform updater manifest, use a builder with the same team's Developer ID Installer identity, OpenSSL supporting `pkeyutl -rawin` and Python 3.11 or later. Supply the directory containing the signed manifest, detached signature and original macOS archive. Use the installer's full certificate common name and a new output path.

~~~bash
python3 -B scripts/nsh_macos_installer.py "$RELEASE_DIR" --installer "$INSTALLER_CN" --out "$OUT/Aleph.pkg"
~~~

此命令用仓库固定的更新公钥复验暂存副本，按实际签名证书复验宿主描述文件和钥匙串权限，逐一检查宿主、Core、Computer Use Provider 和私有助手的标识与签名团队，并比对两份助手，调用 `pkgbuild` 构建并用 `pkgutil` 验签。它只生成 Aleph 自身的候选安装包。系统公证、部署、本机授权验收以及 Shell 受控安装其他软件的助手均需单独处理。 / The builder verifies staged bytes against the repository's updater key, rechecks the profile and keychain entitlements against the actual host signer, verifies the identifiers and signing team for the host, Core, Computer Use Provider and its private helper, compares both helper copies, builds with `pkgbuild` and checks the package signature with `pkgutil`. It produces a candidate installer for Aleph itself. Notarization, deployment, native authorization acceptance and the Shell helper for installing other software remain separate.

使用固定位置安装包后，发布验收端保留独立的原始发行目录，以相同的安装器证书名称运行下列只读检查。首次安装、已有移动副本和保留较新版本的升级分别执行。检查系统收据、安装位置、签名清单及四个落盘程序的摘要、签名与强化运行时。嵌套程序不得携带宿主权限。应用和证据版本不匹配时停止，不能凭收据恢复授权。运行时仍须复验路径保护和活体进程。 / After installing the fixed-location package, keep a separate copy of the original release and run this read-only check with the same installer identity. Check a fresh install, an upgrade with a moved copy, and an upgrade that retains a newer app separately. It compares the system receipt, location, signed manifest and four installed executables, including digests, signatures and Hardened Runtime. Nested executables must carry no grants. Stop on mixed versions. Runtime path and live process verification remain mandatory.

~~~sh
python3 -B scripts/nsh_macos_installer.py "$RELEASE_DIR" --installer "$INSTALLER_CN" --verify-installed
~~~

受信安装器须把 `Aleph.app` 和 `.aleph-shell-release` 并排放在 `/Library/Application Support/Aleph`，也可使用符合相同保护条件的 `/Applications`。不得放宽或修改系统父目录权限。所有路径分量必须由 root 持有、组和其他用户不可写、通过访问控制列表检查。交互用户必须能读取证据、遍历目录并运行应用。不能直接沿用暂存目录的私有权限。Core 和宿主必须来自同一个根目录。

The trusted installer places `Aleph.app` and `.aleph-shell-release` side by side under `/Library/Application Support/Aleph` or an equally protected `/Applications`. Leave system parent permissions intact. Each path component requires root ownership, no group or other writes and acceptable access control lists. Ensure the interactive user can read evidence, traverse directories and execute the application. Private staging permissions alone do not provide this. Core and host must share a root.

准备 Shell 安装证据时，使用额外的单平台暂存命令。选择 `macos-aarch64`、`linux-x86_64` 或 `windows-x86_64`，输出父目录必须尚不存在。暂存仅在副本通过签名、版本、摘要和平台成员检查后完成，原发布流程仍需验证全部平台。受信安装程序负责把证据目录放入安装根目录，与应用并列，并设置系统保护。运行时会重新核验。暂存不执行归档内容，也不安装或激活授权。

For Shell installation evidence, run an additional per-platform staging pass with a new output parent. The verifier checks the staged signature, version, digest and required peers before publishing the directory. Keep full release verification for all platforms. The trusted installer must protect the evidence directory alongside the application and runtime identity checks still apply. Staging neither runs the payload nor activates authorization.

```bash
python3 scripts/verify_nsh_release.py "$RELEASE_DIR" --stage-shell "$PLATFORM" --out "$STAGE"
export ALEPH_SHELL_RELEASE_DIR="$STAGE/.aleph-shell-release"
```

在对应平台使用同版本检出和正式签名产物目录，单独复跑 Shell 归档检查。目录需要包含 `aleph-update.json`、`latest.json.sig` 和该平台的原始归档。先用 `--list` 确认恰好命中一项。该检查调用生产校验器，要求版本与编译进应用的 NSH 配置完全一致，并核对本平台定义的成员。Linux 还需要身份服务成员。Windows 尚未定义受信安装助手成员，不能据此验收 UAC。

Run the Shell archive check on the target OS from a matching checkout. Set `ALEPH_SHELL_RELEASE_DIR` to the directory containing the signed manifest, signature and original platform archive. Confirm a single match first. The production verifier requires the exact embedded NSH version and the platform's declared members. Linux also requires the identity broker. Windows has no declared installer helper yet. This check cannot validate UAC.

```bash
test -n "$ALEPH_SHELL_RELEASE_DIR"
export ALEPH_SHELL_RELEASE_DIR
archive_case=shell_auth::identity::release::tests::shell_auth_official_archive_members
cargo test --locked -p aleph-desktop --lib -- --list --ignored --exact "$archive_case"
cargo test --locked -p aleph-desktop --lib -- --ignored --exact "$archive_case"
```

旧版 Windows NSH 0.6.0 签名更新器逐项替换整包根目录。正常完成后使用新包自带的默认 Provider，旧包目录中的并行版本会随整包替换。强制中断可能留下混合文件。恢复时先用 **Quit Aleph and Stop Server** 停止应用持有的服务，确认本地端口已关闭，再以已校验的完整包恢复应用目录。独立管理的 Gateway 按其服务管理流程停止和恢复。保留已有数据。 / The legacy Windows NSH 0.6.0 signed updater swaps root entries individually. A completed full-app update replaces the previous provider tree with the packaged default. Forced interruption can leave a mixture of old and new files. To recover, choose **Quit Aleph and Stop Server**, verify that the local port has closed and restore the app directory from a verified full package. Use the existing service manager for separately managed Gateways and preserve user data. [Rollback procedure](#桌面切换与回退--desktop-cutover-and-rollback)
