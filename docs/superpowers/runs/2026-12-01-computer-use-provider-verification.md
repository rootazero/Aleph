# Computer Use provider verification / Computer Use Provider 验证记录

2026-12-01 · `feat/computer-use-capability-provider`

The production Gateway publishes the existing desktop tools through the canonical registry and starts a verified companion after admission. The provider owns native execution and has an independent retirement boundary. The Core owns policy, approvals, paired sessions, native reference publication, and submission receipts. / 生产 Gateway 通过统一注册表发布现有桌面工具，在授权后启动校验通过的伴随进程。Provider 承载原生执行并独立回收，Core 持有策略、审批、配对会话、引用发布及提交回执。

[Approved design / 已批准设计](../specs/2026-12-01-computer-use-capability-provider-design.md) · [Implementation plan / 实施计划](../plans/2026-12-01-computer-use-capability-provider.md) · [Current architecture / 当前架构](../../reference/DESKTOP_BRIDGE.md)

## Architecture comparison / 架构对照

| Reference / 参考 | Verified mechanism / 已核对机制 | Aleph application / Aleph 落点 |
|---|---|---|
| Pi p2 + Chord `8d91521bf` | `apps/p2/plugins/terminals/service.ts` starts a cold host on demand. `packages/chord/src/node/plugins/discover.ts` reads manifests separately from evaluation. `plugins/runtime.ts` retains the incumbent when candidate preparation fails. | 冷态可发现，验证安装清单后启动。候选验证失败时保留在任代际。 |
| Pi Durable `8d91521bf` | `packages/durable/src/harness/tool.ts` requires both stored and current replay safety. `packages/durable/README.md` documents replacement while existing calls retain their code. | 调用固定所属代际。可能已经送达的原生写入返回结果未知；不会自动重放。 |
| Cordis `6b5d9a2` | `packages/core/src/fiber.ts` captures owned disposers and awaits them in reverse order. | 将关闭收敛到单一所有者，先释放输入义务再验证进程退出。 |
| cordis-rs `9722d68` | `crates/cordis-core/src/fiber/mod.rs` serializes asynchronous fiber disposal. | 串行协调启动、换版和停用；清理取得回执后才允许下一代际。 |
| DeepSeek Harness `841f76d3c5` | `packages/core/scope/src/index.ts` quiesces before disposal and memoizes the async disposer. | 先关闭接纳，再有界排空和回收；多个等待方共享结果。 |

## Automated checks / 自动验证

- The macOS arm64 Core suite passed 335 focused tests across desktop, System aliases, paired dispatch, provider lifecycle, transport, manifests and live configuration. The final isolated rebuild passed all 33 selected Computer Use, paired dispatch and AX regression tests. The Gateway binary built, and `cargo check --locked -p alephcore --bin aleph-server` passed. / macOS arm64 首轮定向验证通过 335 项，最终独立重编后的 Computer Use、配对派发与 AX 回归通过 33 项，Gateway 构建和类型检查通过。
- The two typed framing regression tests passed on macOS arm64, Linux x64 and Windows arm64. The Linux AT-SPI transport-loss regression passed on native Linux x64. Windows x64 passed `cargo check --locked -p aleph-computer-use-provider --target x86_64-pc-windows-msvc`. / 三个原生环境均通过帧边界回归，Linux 另通过 AT-SPI 断连回归，Windows x64 通过交叉类型检查。
- `bash -n` passed for `scripts/install.sh` and `scripts/nsh_package.sh`. The native Windows PowerShell 5.1 parser passed `scripts/install.ps1` after the installer output was changed to ASCII. `git diff --check` passed. The repository-wide `cargo fmt --all -- --check` reports pre-existing differences, including `desktop/linux/tests/atspi_live.rs`. / 安装脚本在 Bash 与原生 PowerShell 5.1 下通过语法检查，变更通过空白校验。仓库全量格式检查仍有基线差异。
- The full Core run was stopped after reporting 19 failures and extended waits in the extension suite. A targeted rerun reproduced 18 failures on the exact branch base `1fd8246a1`. The final branch build used its own Cargo directory and the pinned submodules. On that build, the config-path and strategy tests passed and the remaining 17 failures were also present on the base. The skills audit still reports three `fetch` keys in the pinned `self/SKILL.md` that have no schema entry. / Core 全量测试在出现 19 项失败且扩展测试持续等待后停止。分支起点 `1fd8246a1` 复现 18 项。分支以独立 Cargo 目录和固定子模块重编后，配置路径和策略测试通过，余下 17 项也都在基线报错。固定版本的 `self/SKILL.md` 中仍有三个 `fetch` 字段无配置契约。

## Native and packaging evidence / 原生与打包证据

| Environment / 环境 | Observed behavior / 实测行为 | Coverage / 覆盖范围 |
|---|---|---|
| macOS arm64 · Gateway, standalone layout | Cold startup, passive `capabilities.describe`, and unpaired rejection each left zero Computer Use processes. Four concurrent paired permission calls activated one provider and one Swift helper. Live configuration kept the incumbent on a missing revision, then switched to a verified revision and reaped the old process tree. Disable returned the provider and helper counts to zero with no residual. Passive polling continued during a measured 300.2-second idle retirement. | 实际 Gateway 与已配对 RPC，覆盖辅助功能和屏幕录制权限查询、同批首次调用、在线换版、拒绝和回收。 |
| macOS arm64 · standalone installer and NSH 0.7.2 | Initial install, same-revision reinstall, and revision upgrade succeeded with local release assets and verified manifests. Tampering with the incumbent Swift helper caused the expected SHA-256 refusal. `scripts/nsh_package.sh` produced a local `.app` and archive. `codesign --verify --deep --strict` passed. The actual bundled Gateway started the provider from `Contents/Resources`, obtained four AX rows including an actionable reference from a disposable AppKit fixture through the paired scoped snapshot, then retired the provider. | 隔离安装目录与本地临时签名。编译出的 Rust host 通过私有 UDS 冒烟；打包 GUI wrapper 的 `--help` 探针在 20 秒后超时。 |
| Linux x64 · Arch X11 and Hyprland | Xvfb reported one display, both permission probes granted, and clean retirement. Hyprland with Xwayland exposed one display, denied Accessibility and Screen Recording probes, and returned a typed `not_available` for window enumeration. A pure-Wayland run without `DISPLAY` failed display enumeration with `Connection closed, error during parsing display string` and retired cleanly. | 原生伴随进程及 IPC；覆盖 X11 查询和当前 Hyprland 降级行为。 |
| Windows arm64 · logged-in Parallels test guest | Native companion handshake took 28.6 ms. Both permission probes reported granted. Display and window enumeration each returned one row. The child reported retirement and exited. | 登录会话中的原生伴随进程与 IPC。Windows x64 另外完成交叉检查。 |

Release gates still requiring evidence include Developer ID and installed TCC grant continuity, packaged Linux and Windows Gateway/scoped-tool/paired-RPC end-to-end exercise, and a native GUI write with controlled post-delivery loss. / 仍需补齐 Developer ID 发布包上的 TCC 授权延续性、Linux 和 Windows 安装包的 Gateway／工具／配对 RPC 端到端，以及在受控环境中观察原生写入提交后的断连。Linux 的提交后断连目前由原生单元回归和传输测试覆盖。

## macOS comparison / macOS 同场对比

One sample per build. Both binaries used the same isolated Gateway configuration and the same four concurrent permission RPCs. The baseline was a cached pre-refactor debug binary whose exact source revision was unavailable. / 每个构建各取一组样本，同一隔离 Gateway 配置和同一组四路权限 RPC。基线是重构前的缓存 debug 二进制，具体源码提交未知。

| Measurement / 指标 | Baseline / 基线 | Provider branch / 分支 |
|---|---:|---:|
| Gateway listener / Gateway 开始监听 | 448.3 ms | 315.5 ms |
| Cold Core RSS / 冷态 Core RSS | 147,161,088 B | 148,406,272 B |
| Four concurrent first permission calls / 四路并发首次权限查询 | 91.2 ms | 299.6 ms |
| Active native processes / 活跃原生进程 | 1 Swift helper | 1 provider + 1 Swift helper |
| Cold native processes / 冷态原生进程 | 0 | 0 |

This run measured 1.19 MiB higher cold Core RSS and 208.4 ms longer for the initial parallel permission burst. The branch provides a verified independent stop boundary. These samples are too small to estimate a startup-latency or RSS trend. / 这次采样中冷态 Core RSS 高 1.19 MiB，首次并发权限查询多 208.4 ms。分支验证了独立关停边界。该样本量无法推断启动时间或 RSS 趋势。
