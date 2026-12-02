# Terminal idle unloading verification / Terminal 空闲卸载验收

## Windows native Gateway / Windows 原生 Gateway

The disposable Gateway used `aleph-server.exe` and `aleph-terminal-provider.exe` from the same `26.9.1` build. The fixture drove the actual WebSocket RPCs and checked Windows process creation identities. / 一次性 Gateway 使用同一 `26.9.1` 构建的 `aleph-server.exe` 与 `aleph-terminal-provider.exe`。脚本调用真实 WebSocket RPC，并核对 Windows 进程创建标识。

| Check / 验证点 | Observation / 观测 |
| --- | --- |
| Cold reads and authorization / 冷态查询与授权 | The member was denied `config.get`. The administrator read status and listed sessions with zero companion processes. / 普通成员的 `config.get` 被拒。管理员查询状态及会话列表时 companion 进程数为零。 |
| Detached session / 断连会话 | After a live patch to two seconds, the open shell and its original companion survived across that interval without a connected client. / 实时设置两秒超时后，断连超过该时长，Shell 和原 companion 均继续运行。 |
| Idle cleanup / 空闲回收 | After the final Close, generation 1 returned to `Cold` and companion PID `7984` exited. Its sampled working set before cleanup was `6,795,264` bytes. The shell's process identity also disappeared. / 最后一次 Close 后，generation 1 回到 `Cold`，companion PID `7984` 退出。回收前单次工作集采样为 `6,795,264` 字节，Shell 进程标识也已消失。 |
| Demand restart and shutdown / 按需恢复与关停 | Further reads left zero companions. The next authorized Spawn started generation 2 as PID `10608`. `daemon.shutdown` reclaimed the new companion and shell, and the Gateway exited with status 0. / 后续查询期间 companion 进程数仍为零。下一次获授权的 Spawn 启动 generation 2，PID 为 `10608`。`daemon.shutdown` 回收新 companion 和 Shell，Gateway 正常以状态码 0 退出。 |

The same run also passed the existing viewport, concurrent Spawn, owner-filtered exit, live disable, provider crash, natural exit, explicit Close and Core death scenarios. The script exited with status 0. / 同一轮也通过既有的视口、并发 Spawn、所有者事件过滤、在线禁用、provider 崩溃、自然退出、显式 Close 和 Core 异常退出场景。脚本退出状态码为 0。

The companion and IPC regression binaries passed 147 tests on Windows, including 15 native process lifecycle tests. / Windows companion 和 IPC 回归共通过 147 项，其中 15 项覆盖原生进程生命周期。

## Windows native replacement / Windows 原生版本替换

A separate run used the same Gateway and a companion built with revision `26.9.1-alt`. It verified cold selection from the installed default, rejected digest, invalid selector and incompatible Hello, and successful replacement after verified incumbent cleanup. Rejected revisions and `self_config` rollback preserved the original PID, generation and live session. Explicit disable reaped the incumbent and the private candidate. The script exited with status 0. / 另一次运行使用同一 Gateway 和内嵌 `26.9.1-alt` 版本的 companion。验证覆盖冷态默认版本选择、拒绝错误摘要及 selector、拒绝不兼容 Hello、确认旧进程收尾后切换版本。拒绝候选和 `self_config` 回滚时保留原 PID、generation 和活跃会话。显式禁用回收 incumbent 与私有候选，脚本退出状态码为 0。

## Reproduce / 复验

```sh
cargo --config profile.dev.package.alephcore.debug=0 build --locked --jobs 2 -p alephcore --bin aleph-server
cargo build --locked --jobs 2 -p aleph-terminal-provider --bin aleph-terminal-provider
uv run --no-project --python 3.13 --with 'websockets>=15,<17' python qa/terminal/provider_lifecycle.py --server target/debug/aleph-server.exe --companion target/debug/aleph-terminal-provider.exe --revision 26.9.1
```

In a Bash shell on Windows, build the alternate and incompatible companion fixtures for the replacement run. / 在 Windows Bash 环境构建替换验收所需的备用版本和不兼容 companion。

```sh
ALEPH_TERMINAL_PROVIDER_REVISION=26.9.1-alt CARGO_TARGET_DIR=target/terminal-alt cargo build --locked --jobs 2 -p aleph-terminal-provider --bin aleph-terminal-provider
cargo build --locked --jobs 2 -p aleph-terminal-provider --example incompatible_terminal_provider
uv run --no-project --python 3.13 --with 'websockets>=15,<17' python qa/terminal/provider_lifecycle.py --server target/debug/aleph-server.exe --companion target/debug/aleph-terminal-provider.exe --revision 26.9.1 --replacement target/terminal-alt/debug/aleph-terminal-provider.exe --replacement-revision 26.9.1-alt --incompatible target/debug/examples/incompatible_terminal_provider.exe
```

[Fixture / 脚本](../../../qa/terminal/provider_lifecycle.py) · [Runtime reference / 运行参考](../../reference/TERMINAL_RUNTIME.md) · [Design / 设计](../specs/2026-12-01-terminal-capability-idle-unloading-design.md)
