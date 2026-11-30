# S6 macOS 应用包与 Terminal 回执 / macOS package and Terminal receipt

2026-11-30 · macOS 27.2.1 arm64 · `26.9.1`

原应用封装把 `aleph-providers/terminal/default-revision` 放在 `Contents/MacOS`，`codesign --verify --deep --strict` 将其视作嵌套代码，报 `code object is not signed at all`。本切片让包内 Terminal provider 和清单使用 `Contents/Resources/aleph-providers`，Core 通过现有受信路径检查解析该目录。独立 Core 和其他平台继续用可执行文件旁的 `aleph-providers`。 / The original bundle placed provider metadata in `Contents/MacOS`, where strict verification treated it as unsigned nested code. The bundle now uses `Contents/Resources/aleph-providers`, with the same trusted-path checks during discovery. Standalone Core and other platforms use the executable-adjacent provider directory.

| 对象 / Object | 可追溯值 / Provenance |
|---|---|
| 隔离源码提交和树 / Isolated source revision and tree | `3ad6def06e4a2be8f371a46c1d04ab3a901980ad` · `f38630260c727616731d85c0891094067ce2eff7` |
| Core、打包脚本和发行路径补丁 / Core, packager and release-path diff SHA-256 | `bb078cdd406e60b60df4b5c0aa7030fad2f6bbe1f52b1a765b5797704dbb42b8` |
| `Aleph-26.9.1-macos-aarch64.tar.gz` | `3da9522260973d444b04dc99fa852f74565606723ba91475ae71c3dcaf95d498` |
| 包内 Core / Bundled Core | `8db42e265a4d4ae711000c912167bc764a713b18398dd278fc96ddcece61b13e` |
| 包内 Terminal provider / Bundled Terminal provider | `9477b20540e7a6592bb2050ce0eb9952174b31b978dab79254983de4ff6f51fe` |
| 打包日志 / Packaging log | `5dc86f047a2afce9a11958957d0e57dcb20667c2dd5f8b105bddcf7efc91ccc6` |
| 安装路径 Terminal 验证日志 / Installed-path Terminal smoke log | `83ba7d2f20080cae6c4b340ab6ff0cb06e1a7a5538eb37801800844fdeac16f8` |

- 本机运行正式打包脚本，退出 `0`。从同一归档解包，provider 单独严格校验与应用 `codesign --verify --deep --strict` 均成功。签名类型为 ad hoc。 / The local release packager exited `0`. Strict verification passed for both the provider and the complete extracted app. The bundle uses ad hoc code signing.
- 从可信用户目录运行发行流程的 `provider_lifecycle.py --native-smoke`，退出 `0`。实际 Core 先报告选定版本 `26.9.1` 且冷态无 provider，然后启动 Terminal 作业，关闭能力后回收两个 provider 进程和一个作业进程。工作盘 `/Volumes/TBU4` 上的解包副本触发了安装路径信任拒绝，可信目录使用同一份归档。 / The release smoke exited `0` from a trusted user-owned install directory. Core reported revision `26.9.1` cold without a provider, then started a Terminal job and reaped both provider processes and its job when disabled. The extraction on `/Volumes/TBU4` failed the install-path trust check, so the same archive was exercised from a trusted directory.
- 本回执覆盖当前默认 Leptos 的本机 macOS 包与 Terminal 生命周期。三平台更新签名、Developer ID、正式 TSX 包、保留用户数据的升级及整包回退仍待验收。 / This receipt covers a local macOS package with the current Leptos default and the Terminal lifecycle. Cross-platform update signatures, Developer ID, the production TSX package, upgrade with existing data and whole-package rollback remain open.
