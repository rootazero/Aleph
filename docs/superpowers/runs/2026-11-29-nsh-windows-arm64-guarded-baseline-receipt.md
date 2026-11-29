# NSH Windows ARM64 守卫基线 / Windows ARM64 guarded baseline

**2026-11-29 · S5 · Windows 11 ARM64 · Parallels 专用 `Windows test.pvm` / dedicated test VM**

在专用 Windows 测试副本中原生构建 release Core 和启用 `tsx-panel` 的 NSH 宿主。Core 使用已送入测试机的 `src2`，Panel 资源来自 `589f32df1`。这份回执对应下列二进制，后续 S5 提交需要各自的候选证据。/ The dedicated Windows VM built release Core and the NSH host with `tsx-panel`. Core used the staged `src2` source and the host embedded the Panel bundle from `589f32df1`. The receipt applies to the binaries below.

| 产物 / Artifact | SHA-256 |
| --- | --- |
| `aleph-server.exe` | `b18bd3a0c7ea1937cd872096baae1db77e278aac262a0772a0cefb3e225ab8c0` |
| `aleph-nsh-shell.exe` | `f4d1aaff2c21770e6dacb42b5d287ab7d0a7286632c2bc038f5e098803a7e13a` |

Rust 1.99.1、MSVC 14.44.35207 ARM64 和 LLVM 21.1.8 ARM64 构建通过。Python 3.13.9 ARM64 执行 `qa/nsh_desktop_ipc_windows.py baseline <server> <host>`，Core 与宿主均退出 `1` 并返回 `Desktop IPC is unavailable on this platform`，基线检查确认没有生产管道、profile 或锁。/ Both release binaries built using the ARM64 toolchain. The Python baseline saw exit `1` and the expected refusal on both sides. It found no production pipe, profile or lock.

日志 / Log `/tmp/aleph-s5-windows-arm64-candidate.log`。标准账户下的可见 Remote 窗口、TokenWall、Chat/IME、保存目标、重启回连和关闭流程仍待验收。Named Pipe 正向往返、异账户拒绝、并发与清理仍需获授权账户；Windows Local 生产守卫继续生效。/ The visible Remote flow still needs standard-account evidence. The Named Pipe success, cross-account denial, contention and cleanup checks need authorized accounts. The Windows Local production guard remains in force.
