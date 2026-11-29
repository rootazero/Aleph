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

Windows 完整打包、原生 Core 和 Shell 编译、CLI 与守卫基线、交互会话验收仍需各自的运行结果。Debian 的构建、GUI 和正式包复验也需运行回执。 / The Windows package, native binaries, CLI and production guard, and interactive session remain open, along with Debian build, GUI and release-package checks.
