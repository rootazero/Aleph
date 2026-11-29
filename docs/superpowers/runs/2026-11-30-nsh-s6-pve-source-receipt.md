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

Windows 的构建、守卫及交互验收，Debian 的构建、GUI 和正式包复验各需运行回执。 / Windows build, guard and interactive checks and Debian build, GUI and release-package checks each require runtime evidence.
