# 分端外观平台复测 / Native appearance follow-up

[第一轮验证 / Initial results](2026-12-14-surface-appearance.md) · [复现入口 / Replays](../../../qa/nsh_prefs/README.md#independent-appearance--分端外观) · [Desktop](../../reference/DESKTOP_SHELL.md#panel-appearance) · [TUI](../../reference/TUI_THEMES.md#terminal-font)

## 修复及证据 / Findings and evidence

| 场景 / Case | 原行为 / Before | 复测 / After |
| --- | --- | --- |
| Linux GTK · `d62bb1a45e` | Pango 返回全名后把已安装的 `JetBrainsMono NF` 误判为缺失。 / The installed short family name failed when Pango returned the full name. | 检查实际选中字体的 Fontconfig 别名。全名、短名及小写通过，虚构字体仍缺失。原生窗口确认应用、回退与重置。 / Full, abbreviated and lowercase names passed. The native window showed applied, missing and inherited states. |
| Windows DirectWrite · `f012d43344` | 始终显示无法验证。 / Family availability was unknown. | 使用 NSH 同一系统字体集合。真实 DirectWrite 测试接受 Segoe UI 两种大小写，拒绝虚构字体。未验证窗口绘制。 / The system collection matched both cases of Segoe UI and rejected the missing family. No window rendering claim. |
| 空闲退出 / Idle quit · `1fd88bd7b6` | Linux PTY、Windows ConPTY 输入 `/quit` 后 30 秒未收到子进程退出事件。阻塞任务仅在有事件发送时检查通道关闭。 / Both timed out because the blocking collector checked closure only on delivery. | 每次轮询前检查接收端，空闲也能结束。每平台三轮各启动两次，六次退出码均为 0。 / The collector checks before each poll. All six child exits per platform returned 0. |

Windows 上 node-pty 1.1.0 的输出线程在应用自然退出后仍可保留。系统 ConPTY 与随包 DLL 均复现。最终脚本在两次退出检查、同步写入帧和关闭回环服务后结束 Windows 驱动，保留失败状态。同一脚本在旧版返回 1，修复版三次返回 0。每轮检查 10 个画面或退出条件，涵盖主题、字体、17 pt 字号、重启恢复和拒绝未验证的跨端编辑。终端报告宿主不支持修改，未修改 Windows 终端设置。

On Windows the node-pty output worker could outlive both child processes with either ConPTY backend. The final runner closes the loopback fixture and preserves failure status after recording child exits and frames. Its negative control returned 1 on the earlier binary. Three candidate replays returned 0, with 10 checks each covering appearance, restart, denied Desktop access and exit. Unsupported typography stays saved without modifying the terminal host.

## 运行范围 / Coverage

| 平台 / Platform | 实际执行 / Evidence |
| --- | --- |
| Linux 本机 / Local | NSH `-j2` 752/752。Shell 117 通过，另跑带显示器的 GTK 用例 1/1。TUI 672 通过，2 跳过。Sway 下运行 GTK 和 foot，分别检查只指定字号、没有可恢复会话时的提示。 / 752 Panel, 117 Shell plus the separate display test, 672 TUI passed with 2 ignored. Sway covered GTK and foot host limits. |
| Linux IPC + Web | 本机已有 Core、Chrome 159、tmux，验证旧主题迁移、重启、两端同步、断网后拒绝跨端、Desktop IPC 继续工作、模型调用 0、TUI 退出 0。 / Existing local Core with Chrome and tmux verified migration, restart, synchronization and network withdrawal. IPC survived, no provider calls and exit 0. |
| Windows-test | x64 MSVC、Rust 1.99.1、NSH 0.8.0。五包测试 `e84dd54d02` 1,410 通过，`f012d43344` 1,411 通过，两侧均 0 失败、4 跳过。跳过系统凭据写入、两项需专用 Gateway 的用例和对比度报告。最终 TUI `1fd88bd7b6` 重新构建后用真实 ConPTY 验收。 / Five-crate suites ran before the idle-exit fix. The final TUI was rebuilt for the ConPTY replay. The four ignores cover a keyring write, two provisioned Gateway tests and a contrast report. |
| Windows 桌面 / Desktop | 会话查询仅有 console。按约束未在该会话驱动窗口。RDP 实窗待验收。Windows Local IPC 仍受 Named Pipe 验收限制。 / Only a console session was active. No GUI automation ran outside RDP. Local IPC remains gated. |
| macOS | 未执行。原生宿主仍报告 `unverified`。 / Pending on-device verification. Native availability remains unverified. |

当前未新增终端热切换适配器。Linux foot 重开仍要求本地、可恢复会话、可用字体和显式字号。性能和代码量目标沿用第一轮结果，本轮未重测。使用 just 1.59.0 的同口径文档审计与基线逐字节相同，仍有 648 项失败、24 项提示。 / No new hot-switch adapter. The foot prerequisites still apply. The first performance and line-count results were not remeasured. The tracked-tree audit with just 1.59.0 remained byte-identical to baseline with 648 failures and 24 advisories.

## 复现 / Reproduction

Windows 源码、构建目录及测试数据位于隔离目录 `az-appearance-e84dd54d02`。每个检出核对 Git SHA、两个未初始化的 gitlink 和五份构建资产 SHA-256。首次离线构建缺 `alloc-no-stdlib`，沿用锁文件下载缺失依赖。候选构建使用任务目录下的 libclang 18.1.1。 / Isolated Windows checkouts matched the local SHA, both uninitialized gitlinks and all five asset hashes. A locked fetch supplied the offline cache miss. The candidate used task-local libclang.

```sh
cargo build --locked -p aleph-tui -p aleph-nsh-shell --features aleph-nsh-shell/tsx-panel --bins
cargo test --locked -p aleph-tui -p aleph-client -p shared-ui-logic -p aleph-panel-ui -p aleph-nsh-shell --features aleph-nsh-shell/tsx-panel --no-fail-fast -- --test-threads=1
node qa/nsh_prefs/appearance-pty.cjs target/debug/aleph-tui.exe <new-output-directory>
```

Node 22.22.0 (Windows), node-pty 1.1.0, @xterm/headless 6.0.0. 该脚本使用回环握手夹具。完整 Core 双通道在 Linux 验证。 / The PTY fixture handles the handshake only. Real Core dual transport ran on Linux.

| SHA-256 | 文件 / Artifact |
| --- | --- |
| `e1504155aed8387928dd90efb2cfc98cfba3c49a031e91317fc440c5ea617e55` | bundle.nshc |
| `a3d79a82526772778963a35847482b3397bced893c1ddfae8d8d970dc37d9a57` | Windows Shell |
| `c08618ba36e11907c103d1c008063e56e27e98b646cc13cb0f613ea407bdfce3` | Windows TUI before |
| `82ce23ac4a246495b8b3e17c54b25cc6273423461099f893c290aeb1f6f977b3` | Windows TUI after |
| `e50b66be713018f1181ceffbc5f94fc24806bab033cb84c56d25306516d4b8ca` | appearance-pty.cjs |

本机原始记录 / Local evidence under `.superpowers/appearance/`

- Linux · `pangored3`, `pangogreen`, `linux8`, `renderalias/`, `parallel6`, `quitfix`, `idlequit.log`, `windows/linuxpty{1,7,8,9}.log`, `auditwindowsjust`
- Windows · `windows/{prepare,candidate,ptysrc,build2,build3,red3,pty3}.out`, `.err`, `.status`. VM · `replay-{red-2,v3-1,v3-2,v3-3}/frames.json`
