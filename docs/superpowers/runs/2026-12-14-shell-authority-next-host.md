# 可信宿主启动与私有登记接线 / Trusted host launch and private enrollment wiring

本文记录 macOS 首次接线时的状态。此后 Linux 已接入自有子进程握手，核验与限制见[续办记录](2026-12-14-shell-authority-followup.md)。 / This report captures the initial macOS wiring. Linux later gained the owned-child handshake. See the [follow-up](2026-12-14-shell-authority-followup.md) for results and limitations.

2026-12-14 · macOS Apple Silicon · `codex/shell-authority-next-host` · #41A、#39、#29 · [已批准计划 / Approved plan](../plans/2026-12-13-shell-authorization-handoff.md) · [前轮记录 / Previous run](2026-12-14-shell-authority-live.md)

## 实际启动路径 / Production launch path

macOS 的 NSH 本机 TSX Panel 确认需要启动新的 bundled Core 时，才尝试读取发行证据并创建单次私有 Unix 套接字。该目录权限为 `0700`。启动器只把套接字路径交给真实子进程。复用现有 Core、开发构建和缺证明的安装继续走普通启动流程。宿主确认本机 Desktop IPC 就绪进程与所持子进程句柄一致后，才接受连接。

The macOS NSH Local TSX Panel attempts release verification and creates a one-shot Unix socket only when it needs to start a bundled Core. The socket directory is mode `0700`. The launcher passes the socket path to the child. Reused Core processes, development builds and installations without verified evidence keep the ordinary startup path. The host accepts the private connection after the ready Desktop IPC PID matches its owned child. [宿主启动 / Host startup](../../../desktop/nsh-shell/src/local_service.rs) · [子进程 / Child process](../../../desktop/host/src/local_server/desktop.rs)

Core 核对套接字的内核对端就是其父进程，宿主核对其对端就是刚启动的 Core 子进程。双方在同一端点校验发行归档成员、受保护安装、当前 OS 会话和进程身份。Core 发送随机 nonce，双方用各自得到的连接标识确认观察一致。断线、超时和停止结束交换。

Core checks that the kernel peer is its parent. NSH checks that its peer is the Core child it just started. Both ends check release members, the protected installation, the current OS session and process identity on that same socket. Core sends the fresh nonce and both ends confirm that their independently derived connection identities agree. Disconnect, expiry and shutdown end the exchange. [Core 启动 / Core startup](../../../src/bin/aleph-server/commands/start/shell_enrollment.rs) · [同一连接核验 / Same-socket verification](../../../desktop/shared/src/shell_auth/enrollment/wire/launch.rs)

证据定位固定在 `/Applications/.aleph-shell-release/`。预期文件为 `aleph-update.json`、`latest.json.sig` 及当前应用版本的 macOS 正式归档。读取沿用现有受保护路径检查、内置 updater 公钥、发布版本与归档成员约束。当前打包流程未在该位置放置证据，本轮未变更打包或安装流程。

The fixed evidence directory is `/Applications/.aleph-shell-release/`. It expects `aleph-update.json`, `latest.json.sig` and the official macOS archive for this application version. Loading uses the existing protected path checks, embedded updater public key, pinned version and archive member checks. The current packaging flow does not populate the directory. This run made no packaging or installation changes. [证据验签 / Release verification](../../../desktop/shared/src/shell_auth/identity/release.rs)

## 登记和菜单 / Enrollment and menu

私有传输第 3 版由 Core 在同一经过认证的连接发送完整范围和 Provider 代次。Core 要求宿主回执范围一致后，才读取既有配对材料并进入原登记流程。宿主菜单从该 offer 得到范围和代次，并保留同一连接和原有期限至选择。生产启动目前没有受权范围和既有配对材料的注入来源，因此握手后关闭。登记、查看、撤销和 #29 真实授权交接均未开放。Linux 和 Windows 尚缺对应生产启动及真实平台验证。

Private wire v3 carries the complete scope and provider generation from Core on the authenticated connection. Core confirms that the host echoes that scope before reading existing pairing material and entering enrollment. The native menu uses the offer's scope and generation and keeps the same socket and deadline through selection. The production launcher currently has no source for an authorized scope and the existing pairing material, so it closes after the handshake. Enrollment, inspection, revocation and live #29 handoff remain unavailable. Linux and Windows still need production launch wiring and live platform verification. [Core 登记 / Core enrollment](../../../src/gateway/desktop_capability/shell_auth/enrollment/wire.rs) · [原生菜单 / Native menu](../../../desktop/nsh-shell/src/shell_operator.rs)

## 本机验证 / Local verification

| 入口 / Entry point | 观察 / Observation |
|---|---|
| Desktop Shell Auth | 52 项通过，1 项忽略。未安装的二进制和非预期内核对端被拒绝。真实 `nc` 子进程的 PID 与内核对端一致，未收到任何 nonce。测试覆盖连接过期、标识不符和拒绝替换 Core 范围。正式签署归档用例保持忽略。 / 52 passed and 1 ignored. The uninstalled process and unexpected kernel peer were refused. A live `nc` child matched the kernel peer PID and received no nonce. Tests cover expiry, connection identity and refusal of a substituted Core scope. The official archive case remains ignored. |
| NSH 和 Desktop 启动器 / NSH and Desktop launcher | NSH `packaged-tsx-panel` 119 项通过。Desktop 启动器 12 项通过、4 项忽略。用例包括 AppKit 菜单和禁止为已存在的 Core 准备私有监听。 / NSH with `packaged-tsx-panel` passed 119 tests. The Desktop launcher passed 12 and ignored 4. Tests include the AppKit menu and refusal to prepare a private listener for an existing Core. |
| Core 启动程序源文件 / Core launcher sources | 27 项通过。独立夹具直接编译实际 CLI 和启动模块并测试正常启动、相对路径拒绝以及私有参数约束。按约定由父任务统一验证完整 Core。 / 27 passed. An isolated harness compiled the actual CLI and launch modules and checked ordinary startup, relative-path refusal and private argument constraints. The parent task owns full Core verification. |

首次组件命令缺少 Panel bundle。首次生成 bundle 使用了默认 Cargo 并行数，随后以独立目标目录和 `CARGO_BUILD_JOBS=2` 重建 bundle 并通过表中的复跑。

The first component command stopped for a missing Panel bundle. The first bundle build used the default Cargo parallelism. The bundle was rebuilt with an isolated target and `CARGO_BUILD_JOBS=2` before the runs in the table.

没有正式签署对端、真实设备登记、系统密钥或在线授权结果。本轮只使用本机，未读取现有凭据。

No signed positive peer, real enrollment, system key or online authorization result was obtained. This run used only the local machine and read no existing credentials.
