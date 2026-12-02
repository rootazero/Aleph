# Leptos 退役整包验证 / Leptos retirement package verification

## 同源输入 / Common source

整包源码固定为 `624984fc462fdccf50a7116d3526c216bba88077`，Git tree 为 `902e5dffebbe4cacca3e139fa39da636c54a24ce`。`plugins` 为 `b35ad47fe8eec3196b2dee70e51eadeacf3a620c`，`skills` 为 `6c90f1b707378788e62db94ee00732f7b7feaa37`。NSH `0.7.2` 和 wasm-bindgen `0.2.129` 构建了一份供三个 Core 内嵌的 Web 包。后续的归档索引和验证夹具不参与生产构建。

The packages use the pinned commit, tree and gitlinks above. NSH `0.7.2` and wasm-bindgen `0.2.129` produced the single Web archive supplied to all three Core builds. Subsequent archive indexing and verification fixtures do not participate in the product build.

| 产物 / Artifact | SHA-256 |
|---|---|
| `nsh-web-panel.tar.gz` | `a6d638160b84cb109147ef5ac5bd5c89abd0f57a88c915e8aa4a9b096eaec475` |
| 内嵌引擎 / Embedded engine `nsh.27aa41556e.wasm` | `27aa41556e13ea8296e3ec529b8cd6982fedc15828ad628ad7b754f35cb575cc` |
| `Aleph-26.9.1-macos-aarch64.tar.gz` | `2cb1ede79f1598d168936025b22af61a1b8668b6f6e5041499a8e3ece22074d2` |
| macOS Core | `a24420518eeb98b7559abf58f220e6e970c0605f5b74419a0919d694275c5438` |
| macOS Shell | `aa0fb2a4cdd03edc3f596f6aef6f376e56e40988226361912141665a41af9a30` |
| `Aleph-26.9.1-linux-x86_64.tar.gz` | `7bd989381816e19d6106227aaeb91577e6ec95a65d6f52da8e0974a5c8f79636` |
| Linux Core | `2ad0310c99806b77d2542ec13e6b446c4ed61f6fdb7458a00e7ffa958522c7e3` |
| Linux Shell | `5909890e37b68f7b8d1d82aad43e54f8c90fe514784ca8f3cb273d2a6564f809` |

## 内嵌 Web 验收 / Shipped Web acceptance

从实际 macOS tar.gz 解包并用 `codesign --verify --deep --strict` 校验，使用包内 Core 和 Terminal provider。21 项 Chromium 验证退出码均为 0。每组书签覆盖 71 个旧入口，核对规范 URL、可见页面及对应 RPC，未请求旧 Leptos 资源。私有明文回环、代理头拒绝、两个旧配置开关的四种组合及旧资源 404 独立验收。

The 21 Chromium scenarios ran against the Core and Terminal provider extracted from the verified macOS archive. Each of the four bookmark reports covers 71 legacy URLs with canonical navigation, visible rendering and route-specific RPCs. The plaintext loopback cases verify the forged-header refusals, all four combinations of the two legacy options and 404s for retired assets.

| 验证 / Check | 回执 SHA-256 / Evidence SHA-256 |
|---|---|
| 旧开关及明文回环 / Entry options and plaintext loopback | `f6172ed3234d9afaf1dc89bd46d88b523c2600e55ce5a86fc2c75bd17a954cf6` |
| Terminal 真实 PTY / Real Terminal PTY | `00065e04f484e42752167a6653a533fb62dd901024cbaf70cc303817918266e5` |
| 四组书签 / Four identical bookmark inventories | `29c1a56fd77d5226f462e1f5e9b529872f84d8256dd32a9337ee9b25641c808c` |
| 设备接续 / Device handoff, native 390 / 1100 | `fe5f040ba1356f2350ac0111eea22fbdb33fc7d4ae41cea9bf205b7194b69e70` / `b50655bc90151c08bb781eebdc30adae5ccdee8db52595e05a53eb24167cfa9f` |
| 设备接续 / Device handoff, proxy 390 / 1100 | `3231f1021230897df16199b527b886eb5c420e57a19c0c9df20534bc8f7f20e9` / `8394416bbd36a8202935b99cd15a14affc53aff58f4fc0cc98e96d6f0d602a2b` |
| 社区 DOM / Community DOM, native / proxy | `4b0c159f5a458c25759a88c0698599a86525dba443a58f659efde5652180bd5f` / `ebdac1de936df9a0b1af6811675cada0572d1d440a0f824fe0d22bb0aed29cac` |
| Canvas HTML / image upload | `62225d32fff7ae847f4c81167e698d1b644fb5bd970e812de256035444f5cfa2` / `51e9daa28acd91b97bfe68008f30529cf5934ee1026bb4908deba9ad6bb7f63c` |
| Canvas realtime / generation / annotation | `06937460001fa7b38b7937d6fc28e177469fc3ff8c0ef04df23876b79d76c73a` / `231523d6e09cc9a1a5f41ab712a2e56ed64f6aec7f9bd919ea08cf8ef7ab9ffe` / `997a95ac1744b4b2704713010adfc57755e648aad36d506ffac298ad85cc8108` |
| Viewer 实际帧和目标关闭 / Live frame and target closure, native / proxy | `95b8037fb3fc20593c8fc92e3afcfedcd15bb5f05e17c7553cb5007ddaa1b18e` / `246cf0f786b4456c211a5f30a35c00aea43f823b33a78f55becdfceaeb50bf9f` |
| Voice 实际浏览器回合 / Voice browser turn | `2f2af4987cc0f2530f6f7818311637bbae8f916bf7d38525d34d04b5b6d0dcaa` |
| 独立 `/ws` Voice 队列 / Retained `/ws` Voice queue | `3cccd7b233175422a0550cc5af6a1ad59160cb67c4d209577e2b4c6c2d8dc521` |

从仓库根目录运行 `qa/nsh_s2_shell/plain_loopback.py <core> <web> <out> --bundled --entry-options retired` 和 `qa/terminal/nsh_terminal.py <core> <web> <provider> <out> --bundled --bookmark`。对 `qa/nsh_s2_shell/tls_query_handoff.py` 分别运行 `native`、`proxy` 与 `390`、`1100` 的组合。先用 `--bookmark-inventory` 验证页面，再独立验收票据。社区、Canvas 和 Viewer 夹具使用内嵌模式，省略 `panel_web_dir`。Voice 使用本机 Chrome 和工作树外的独立输出目录，以 `--bundled --case success` 和 `--case exact-queue` 分别运行。

Run the listed loopback, Terminal and TLS scripts from the repository root. Pass the extracted Core and provider. Run a separate bookmark and ticket case at each transport and width. The Community, Canvas and Viewer fixtures omit `panel_web_dir` for this package check. Voice uses installed Chrome and a private output directory outside the checkout. The initial Viewer proxy run appended an IP SAN already present in the current harness. The successful rerun used the current proxy without that shim. Playwright's default bundled browser rejected synthetic audio capture on this machine. The installed Chrome run completed the Voice turn.

## 重跑内嵌入口 / Replay the shipped entry checks

以新建的隔离目录为输出位置。`$core` 和 `$provider` 分别指向通过摘要与签名校验的整包内 Core 和 Terminal provider，`$web` 指向同源 Web 包用于校验资源预期字节。TLS 书签和设备连续性各使用 `native`、`proxy` 与 `390`、`1100` 的四种组合，分别启动隔离 Core。/ Use new isolated output directories. Set `$core` and `$provider` to the verified binaries extracted from the package and `$web` to the matching NSH Web tree for byte comparisons. These checks serve the embedded assets and run a fresh Core for each transport and viewport combination.

```sh
python3 qa/nsh_s2_shell/plain_loopback.py "$core" "$web" "$out/loopback" --bundled --entry-options retired
python3 qa/terminal/nsh_terminal.py "$core" "$web" "$provider" "$out/terminal" --bundled --bookmark
python3 qa/nsh_s2_shell/tls_query_handoff.py "$core" "$web" "$out/routes-$transport-$width" "$transport" "$width" --bookmark-inventory
python3 qa/nsh_s2_shell/tls_query_handoff.py "$core" "$web" "$out/handoff-$transport-$width" "$transport" "$width"
```

Community DOM、Canvas 与 Viewer 的夹具生成配置省去 `panel_web_dir`，并设置 `panel_web_root=true` 以使用同一份内嵌资源。Voice 使用 `qa/nsh_voice/run.py --bundled --case success`。实际 Core 退出码随场景报告保存。/ The Community DOM, Canvas and Viewer fixtures omit `panel_web_dir` in their generated configuration and set `panel_web_root=true`. The Voice acceptance runs `qa/nsh_voice/run.py --bundled --case success`. Scenario reports record the actual Core exit status.

## macOS 原生 / macOS native

整包 Local 窗口和内嵌 NSH 就绪。原生菜单退出后，已验证所属 Core 子进程及监听端口释放。原生 Remote 使用保存的 literal loopback HTTP 地址和无凭据连接，真实 Chat 可用，夹具关闭时 Core 退出 0。原生双拼以物理按键码产生预编辑和 `你`，发送前 SQLite 只有原始测试消息，发送后多一条 UTF-8 `E4BDA0`。Save As 第一次取消，第二次保存正好 26 字节，目录中只有目标文件。macOS Remote 的这一最终整包验证覆盖明文回环，独立 TLS 验证参见入口回执。

The installed Local app opened its native window with the embedded Panel. Its native quit menu reclaimed the owned Core process and listener. The installed Remote app used a saved literal HTTP loopback target, connected without a credential and completed real Chat. The fixture shut its Core down with status 0. Shuangpin produced preedit followed by `你`; SQLite contained only the original test message before Send and one additional UTF-8 `E4BDA0` afterward. Cancel left the native Save As directory empty and Save wrote the exact 26-byte file. This installed Remote proof covers plaintext loopback. The separate TLS fixture is recorded in the [desktop entry receipt](2026-12-02-nsh-leptos-retirement-local-entry.md).

| 验证 / Check | 回执 SHA-256 / Report SHA-256 |
|---|---|
| Local window, native menu and Core reclamation | `97ec64bb0aed3f2dee38f5ed439614a6baba74caf5b467c062e339a40af397ad` |
| Saved Remote target and Chat | `6cfd4c039d30aaf55f53c5998ca3b70b73ea04a549cdb15eba5ef7eea0e4bc15` |
| Shuangpin and Core SQLite | `3ff1e73d899802a10b30d165a870346a5561b6c01a0d8642457b73590505ecdc` |
| Save As cancel, bytes and cleanup | `0aa69c4825c4322349d15f67fde0707a47ed9b7fe4d3681e9d582667f0c9858a` |
| Saved file / 文件 | `c6da9683618e71879f3674efd2eadf5428be0a97ec6db7c16c777df870e645a5` |

在默认系统信任下，正式 macOS 整包的原生 Remote 拒绝了回环自签名 TLS。夹具 Core 退出 0。报告 SHA-256 `a9c0d2796699a60d11f8bc4631db14b399f48b3cf0335d11ca0640055fd5178d`。Earlier native TLS acceptance used a phase-two build with process-local fixture trust. The final macOS package rejected the isolated self-signed loopback certificate under the default system trust policy. The fixture Core exited 0.

## Windows Local 原生 / Windows Local desktop

Windows-test 的 x64 MSVC 构建实际返回 0。`zou` 在 Console Session 1 以 Limited 计划任务打开整包 WebView2，进入中文 NSH 页面并使用 Microsoft Pinyin 预编辑、提交及发送 `你`。关闭窗口后 Core 继续健康，第二次启动恢复原 HWND 和 Shell/Core PID。夹具退出后监听关闭、计划任务移除。停机后的 SQLite 3.50.4 只读核验找到一条 UTF-8 `E4BDA0`，且没有预编辑 `ni`。源端和接收端的 DB、WAL、SHM 摘要一致。

The x64 MSVC build completed on Windows-test. The installed WebView2 rendered NSH in the unelevated `zou` console session. Microsoft Pinyin produced preedit, then committed and sent `你`. Closing the window left the Core healthy. A second launch restored the original window and processes. After fixture cleanup, the listener was closed and the task removed. A read-only SQLite check of the stopped fixture found one committed UTF-8 `E4BDA0` and no preedit `ni`. Database file digests matched at both ends.

| 验证 / Check | SHA-256 |
|---|---|
| Windows ZIP | `8b9797819133143796d323aba7597617d4cf4550813f8db4b64165f95557a650` |
| Windows Core | `05644727a0ce9fe46f4a063e74138af6edb92974be0672957cad616125a9ce15` |
| Windows Shell | `06c0f9f0953a553eb6cc0ddebb996c79149da82f23819ef52b78131203e06bc92` |
| 原生任务报告 / Interactive task report | `5f26cad256dff72959d640e110d474c862766597a00a7b8a462cd38f58b45ff7` |
| 停机 SQLite / Stopped SQLite readback | `0dc7bef65f0fd24a5f2c9f84004cc371f1207aba11fc79b154a68ee456d356de` |
| 原生另存为报告 / Native Save As report | `25a6d66b2c8bbbd18c99e1957407c28726aa6b676b9bce35f78086de792706d0` |
| 原生 Remote 报告 / Native Remote report | `065e95d4c8dd834d50f3eee1b7587c4bac4937bba535a02eecd239b765a92371` |

Local WebView2 从 NSH 打开原生另存为对话框。第一次取消后无输出，第二次成功保存 44 个字节，SHA-256 `bf1a21bef1847c986db088c3fb728489afa578ae617e92724749a17bf81deed3`，无临时文件残留。交互任务退出 0，夹具监听关闭。Local WebView2 opened the native Save As dialog from NSH. Cancel produced no file. Save wrote the 44 original bytes with the expected SHA-256 and left no temporary file. The interactive task exited 0 and the fixture listener closed.

同一 ZIP 的原生 Remote 使用已保存的 literal loopback HTTP 目标。通过实际原生控件打开会话并看到 Core 已归档的附件。SSH 在回传输出时断开。重新用固定主机密钥读取报告，核对脚本与报告摘要，确认交互工作进程退出 0、计划任务已移除、监听已关闭。The same ZIP connected from the native Remote view using a saved literal loopback HTTP target. UI Automation opened the conversation and confirmed that its Core-archived attachment was available. The SSH connection dropped during output collection. A second pinned readback verified both digests, worker exit 0, task removal and listener closure.

## Debian GTK 原生 / Debian GTK desktop

Ubuntu 24.04 amd64 构建镜像 digest 为 `sha256:bd3b1d444edb73ca9cd64dffff71a2c41337e9bda92826a4d0f3e0b02733b1f9`。Debian-test 校验源码、gitlink 和发行归档，构建退出 0，并复核本次的 12 GiB 临时 swap 已移除。GTK 在 Debian 13 未提权 UID、隔离网络与 Xvfb、D-Bus、Openbox 中运行。首次夹具把发行启动器当成诊断 CLI，真实 GUI 重跑从已校验归档启动。

The build used the pinned Ubuntu 24.04 amd64 image. Debian-test verified the Git revision, gitlinks and package, recorded build exit 0 and confirmed removal of the fixture's 12 GiB swap. The real GTK window ran on Debian 13 under the normal UID with an isolated network, Xvfb, D-Bus and Openbox. The retry launched the verified packaged entry after the first fixture invoked it as a diagnostic CLI.

| 实机检查 / Installed check | 结果和报告 SHA-256 / Result and report SHA-256 |
| --- | --- |
| Local、IBus 与 Core 回收 / Local, IBus and Core shutdown | 退出 / Exit `0`，选字提交后从 SQLite 读回一次，隐藏时 Core 保持健康，停止后回收进程及监听。/ Selected Pinyin committed once to SQLite. Closing the window left Core healthy until shutdown reclaimed the process and listener. `4185747c2cb4f321e924e354321ea10a9bd3532728d168fa74f5bc052b2704d0` |
| GTK Save As | 退出 / Exit `0`，取消无输出，保存内容 SHA-256 `063f36dc757821978b4fe896ec965cb74d9a02316ced716badd1835ad601e973`。/ Cancel produced no file and the saved bytes matched. `d921c346abd86c54c954e7922f06aa1669773f4a74a2cfa7810f9de123488259` |
| Native Remote TLS | 退出 / Exit `0`，仅给隔离夹具进程配置 CA，真实连接、配对、Chat 和重启重连通过。/ Process-local fixture CA, real pairing and Chat, saved target reconnect after restart, Core exit 0. `83f2b952e089d012ccc8f08d7ee2c9950dc3073bb334e8c66ecd417c43ff2f71` |

## macOS 开发签名预演 / macOS development-signing rehearsal

用隔离开发密钥签名 macOS 预演清单。真实 NSH updater 校验清单签名与归档内容，执行 `Installation::stage` 与 `finish`，之后用上版已验签的完整应用目录恢复。两包的 Core 都实际报告 `26.9.1`。预演信任元数据使用 `26.9.0`，用于触发 updater 的版本选择，应用二进制和发行版本不改动。继续用替换后及恢复后的实际 Core 重启验证对话、配对身份、原位回退与停机 SQLite 快照恢复。

The isolated development manifest authenticated the macOS archive through the real NSH updater. The fixture staged and replaced the complete application directory, then restored the verified S6 application directory. Both binaries reported `26.9.1`. The exercise used `26.9.0` in its private updater trust metadata to trigger version selection. It booted the actual old and new Core binaries to verify conversation history, device identity, in-place rollback and stopped SQLite snapshot restoration. This macOS preflight used a single-platform manifest.

| 验证 / Check | SHA-256 |
|---|---|
| 上版 macOS 整包 / Verified S6 macOS archive | `7aacf9376aebb91406cdadc08d2f563fb7ec3b630d601b17eba744be86b31573` |
| macOS 预演清单及签名 / Preflight manifest and signature | `63e64d9c5c4c05dacb30106304b8894b78a6724f521cd7f64e73c2b15ccf3308` / `f9add6422b3c08b5be47923b6fc497bef8014e54f4b39b3d8b0dbc0c3a743bc7` |
| 对话与停机快照 / Conversation and stopped snapshot | `47250f1612a6a2a65d8d0427ac1328b3320c5dcd75e7f2e9728da00026d37287` |
| 已有配对凭据 / Pre-existing paired credential | `6cef37ee0afb98f6c577cfa59b16eacc4ae4c398af57007560b2c7b8f052351d` |

## 三平台开发签名与回退 / Three-platform development signing and rollback

三台机器使用同一份隔离开发清单。`latest.json` SHA-256 为 `85c6b4e248b24b061d0b12bfba171d799969d51abc3e19011a55ec2c48d43fba`，`latest.json.sig` 为 `814b1a591ad4f0f1a80f8bd5744cbe2566fadad2bac58800ab80ee4a9650aaae`。三端实际 NSH updater 认证清单和各自下载包，完成 `stage`、`finish`、整目录替换及旧 S6 整目录恢复。旧 Core 和新 Core 实读版本都为 `26.9.1`。隔离夹具的当前版本元数据设为 `26.9.0`，用于触发版本选择。Windows 实装和回退对象为 ZIP，这次仅构建了 ZIP 和 Inno 脚本。

All three platforms used the same isolated development manifest and verified its signature and the archive digest. The real NSH updater staged and finished the full application replacement, then the fixture restored the complete S6 directory. The old and candidate binaries each reported `26.9.1`. The fixture's installed-version metadata used `26.9.0` to exercise version selection. The Windows build produced the ZIP and an Inno script, and the ZIP was the installed and rolled-back asset.

候选 Core 和恢复后的 S6 Core 实际启动并退出 0。三端都从同一批真实 RPC 验证旧对话、升级后的续聊、旧版读取升级数据、候选重启、已有配对成员和恢复停机快照后的读回。用各自兼容的 SQLite 检查 `quick_check` 和版本，快照是在 Core 停止后复制。PVE 首轮重放的测试夹具仍从打包提交导入已退役的 QA 帮助文件。重跑时单独部署经过摘要校验的现行 QA 文件，Windows 重放也改用实际已验签包的预期摘要，三个发行包保持原字节。

The old and candidate Core processes actually booted and exited 0. Each platform read the original conversation, continued it on the candidate, read the upgraded state with the old Core, reopened the candidate, reauthenticated the existing paired member, and verified the stopped snapshot after restore. Compatible SQLite checks recorded `quick_check` and schema versions. The PVE retries separately transferred the verified current QA helpers. The Windows replay also replaced stale fixture digest literals with the measured, signed package hashes.

| 平台 / Platform | 对话恢复报告 / Conversation recovery SHA-256 | 既有配对恢复报告 / Paired device recovery SHA-256 |
| --- | --- | --- |
| macOS arm64 | `47250f1612a6a2a65d8d0427ac1328b3320c5dcd75e7f2e9728da00026d37287` | `6cef37ee0afb98f6c577cfa59b16eacc4ae4c398af57007560b2c7b8f052351d` |
| Debian x86_64 | `5a343be8276a7ea84257d0f61e822b4ec5ab0370e0852891742a9e12a8f37cd3` | `07c655098516d237bbe3c4debc8493ed2d84ccf811cdda2094dcc92b93cbf32c` |
| Windows x64 MSVC | `a3cc6423959c90f4ac7d6c991f722b343b349f7efd1b8f6b4b459092f3f9e0bb` | `8174f7e0b0d3ef3bca833465440308d956944cb70f8c2a863d4d147f67d54e73` |

本机验证目录入口为实施 worktree 的 `.superpowers/sdd/2026-12-01-nsh-leptos-retirement/final-release-r2.stage`。其中 `signing/checksums.sha256`、`signing/result.log` 与两端 `updater.log` 包含摘要校验和整包替换记录。Debian 桌面验收在 `linux/{native-installed,save-as-final,native-remote-r5}.log`，真实状态重放在 `linux/*-r3.log` 与 `windows/*-r4.log`。macOS 状态报告通过 `macos/common-signed.stage` 定位。发行签名与回退为本地隔离演练。

The implementation worktree's `final-release-r2.stage` file points to the verification directory. Its common manifest checksums and updater logs record the successful directory replacements. The Debian desktop logs and the platform state logs retain the actual exit codes and replay evidence. This was a local development-signing rehearsal.

## Gateway 回归对照 / Gateway regression comparison

使用与基线相同的 `RUST_MIN_STACK=33554432 CARGO_PROFILE_TEST_DEBUG=0 cargo test --locked -p alephcore --lib gateway:: -- --test-threads=4`。最终切片得到 5,204 通过、7 失败、8 忽略。七个失败均出现在基线的九个失败中。聚焦验收额外核验 Web v1 19 通过、1 忽略，项目上下文 9 通过，Panel Capability 5 通过，事件准入 9 通过，项目选择 RPC 1 通过，动态 Panel 资源发布集成测试 1 通过。测试夹具改用当前项目选择处理器，并按实际契约验证禁用书签返回 404、启用的带查询书签进入 NSH 交接页。

The same Gateway command used for the baseline recorded 5,204 passes, seven failures and eight ignored. Every failing test was already in the baseline failure set. The focused checks confirmed 19 Web v1 passes with one ignored, nine project-context passes, five Panel Capability passes, nine event-admission passes, one project-selection RPC pass and one dynamic Panel asset publication integration pass. The corrected fixtures use the current selection handler and exercise the retired bookmark behavior.

广集日志 / Broad run log SHA-256 `b5f847ec62833ec94df2dc2176dccdf561ad2836ba816890bf76675bb2df14f6`. [基线 / Baseline](2026-12-01-nsh-leptos-retirement-baseline.md)

## 源码和归档检查 / Active source and archive checks

主要删除切片归档了 556 个删除文件和 48 个修改前原件，共 604 个文件、87,502,293 字节。两次生成一致，临时解包并逐项核验 Git 对象，四组小型补充归档也已单独验证。23 个 Cargo workspace 成员和 1,301 个锁定包中没有旧 Leptos Panel 及旧 Terminal UI crates。`interfaces/webchat` 与 `src/gateway/control_plane` 已从活动树删除。184 项 NSH headless 测试通过，四份 wire 审计通过。

The primary pre-removal archive contains 556 deleted files and 48 modified-file originals, totaling 604 files and 87,502,293 bytes. Two reproductions matched, temporary extraction verified every Git object, and the four smaller supplements were checked independently. Locked metadata reported 23 workspace members and 1,301 packages after removal. The 184 NSH headless tests and four wire audits passed. [Archive and reproduction commands](../../../archive/removed-leptos-panel/README.md)

从发行包解出的 Core 执行 `start --help`，结果 SHA-256 为 `e066329bb4b1d00f494a1841da68a37858b823109d2153e9facfcf0e29540195`，其中已无 `--webchat-dir` 和 `--webchat-port`。实际传入 `--webchat-dir` 返回退出码 2 和 `unexpected argument`。/ The shipped Core's `start --help` omits both standalone WebChat flags. Running it with `--webchat-dir` returned exit 2 and `unexpected argument`.
