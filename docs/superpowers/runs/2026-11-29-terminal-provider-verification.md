# Terminal Provider verification / Terminal Provider 验收

2026-11-29 · `feat/capability-provider-lifecycle`

Core owns terminal admission, session ownership, the journal and generation publication. The independently installed Provider owns native PTY execution and VT. Tool and Gateway use the same lifecycle. The final Darwin correction is `f3e6b2c05263e755d2d68029b47e0f7111066ef0`. Independent review accepted the branch for integration and separately cleared the Darwin deadline correction.

Core 管理终端接纳、会话归属、进程日志和代际发布。独立安装的 Provider 执行原生 PTY 与 VT。Tool 和 Gateway 共用同一生命周期。最后一项 Darwin 修复是 `f3e6b2c05263e755d2d68029b47e0f7111066ef0`。独立审查通过集成验收，并复审通过 Darwin 截止时间修复。

| Platform / 平台 | Source / 源码 | Observed validation / 实测验收 |
| --- | --- | --- |
| Windows x64 | `da1cf012946d5416f20b33856ae466655158c861` packaged Release | The NSH ZIP and extracted Setup payload passed real Gateway lifecycle and history. Standalone installation exercised interruption, rollback and replacement. Edge ran the packaged WASM against the packaged Core, including drawing terminal output and closing the correct tabs for two owners without reconnecting. Synthetic Core environment data stayed outside the Provider and default shell. The three ConPTY imports appeared only in the Provider. / NSH ZIP 和 Setup 解包内容通过真实 Gateway 生命周期与历史分页。独立安装实测中断、回滚和版本替换。Edge 使用随包 WASM 与 Core，实测画布输出及双所有者标签关闭，两端均未重连。合成 Core 环境变量未进入 Provider 或默认 shell。三项 ConPTY 导入只出现在 Provider。 |
| Windows x64 | `f3e6b2c05263e755d2d68029b47e0f7111066ef0` | 112 provider unit, 15 native process and 20 IPC tests passed. / 112 项 Provider 单测、15 项原生进程测试、20 项 IPC 测试通过。 |
| macOS 27.2.1 ARM64 | `f3e6b2c05263e755d2d68029b47e0f7111066ef0` | 121 provider unit, 19 native process and 20 IPC tests passed. A paired Release build and private, ad-hoc-signed Gateway smoke started a real PTY and verified guardian, executor and terminal job exit after live disable. / 121 项 Provider 单测、19 项原生进程测试、20 项 IPC 测试通过。Release 配对构建和私有临时签名 Gateway 实测 PTY 启动，并在在线禁用后确认守护进程、执行进程和终端作业消失。 |
| Linux x86_64 GNU | `e9b6b9a50a8eb2f866c2b09fd9095a8edd9e475a` paired Release | Native Rust built the locked pair in 63m46s under Ubuntu 24.04 GNU userspace in an offline Linux guest. The production installer installed both verified binaries as UID 1000 using local release assets. Real Gateway lifecycle, owner-scoped history pagination and primary cursor restoration passed. Paired admin and member requests were denied, and the installed Core and Provider process checks passed. / 在断网 Linux 客体的 Ubuntu 24.04 GNU 用户态中，原生 Rust 用时 63 分 46 秒构建锁定依赖的 Release 配对。正式安装器从本地资产以 UID 1000 安装并校验两个二进制。真实 Gateway 生命周期、所有者历史分页和主游标恢复通过，配对管理员和成员请求均被拒绝，已安装的 Core 和 Provider 进程检查通过。 |
| Linux x86_64 | GNU and musl companion builds, plus `f3e6b2c05263e755d2d68029b47e0f7111066ef0` GNU companion / GNU、musl 伴随进程，以及 `f3e6b2c05263e755d2d68029b47e0f7111066ef0` GNU 伴随进程 | A non-root Linux guest exercised GNU and musl companion installation, real PTY input, resize, history and cleanup with a server fixture. At `f3e6b2c05`, the companion built in native GNU Release and GNU cross-target test type checking passed. / Linux 客体中的普通用户搭配服务端 fixture 实测 GNU 和 musl 伴随进程安装、真实 PTY 输入、调整尺寸、历史与回收。`f3e6b2c05` 的伴随进程通过原生 GNU Release 构建和 GNU 交叉测试类型检查。 |

The Linux installed Core and Provider hashes were `a7feec3aadd92c51ba9b35856ae4e002d4bca72b92b47496c40bd12cce2eef5e` and `81deca247edef42ec989d989ccae8e16bc028c99924e8481aea39c2fd935fde5`. The guest initially lacked `ip`. The successful history run used the same installed binaries, verified offline Ubuntu packages, the original QA script and a loopback-only network namespace. The `f3e6b2c05` GNU Release companion hash was `2facb71fe431d9412f7e67dd00f45fc01b667ee5401c983409c9a5ae01b2ac72`.

Linux 安装后的 Core 与 Provider 哈希分别为 `a7feec3aadd92c51ba9b35856ae4e002d4bca72b92b47496c40bd12cce2eef5e` 和 `81deca247edef42ec989d989ccae8e16bc028c99924e8481aea39c2fd935fde5`。客体最初缺少 `ip`。历史复验使用相同的已安装二进制、验证过的离线 Ubuntu 软件包、原 QA 脚本和仅回环的网络命名空间。`f3e6b2c05` 的 GNU Release 伴随进程哈希为 `2facb71fe431d9412f7e67dd00f45fc01b667ee5401c983409c9a5ae01b2ac72`。

The Windows ZIP SHA-256 was `b6f0911d1e9cbaac199d603b8e068c69aa0fb7c95e6f5163f54725c4c57b8a75`. The Setup SHA-256 was `3b21159b1abb382e372f7c6c46af982797dad90f72701ca762c657e07d4cbda7`. Setup extraction verified five payload files in a disposable directory. Machine installation and signed updates require separate acceptance. Native macOS 14, other untested macOS versions and a formally signed and notarized Mac package also require acceptance.

Windows ZIP 的 SHA-256 为 `b6f0911d1e9cbaac199d603b8e068c69aa0fb7c95e6f5163f54725c4c57b8a75`，Setup 的 SHA-256 为 `3b21159b1abb382e372f7c6c46af982797dad90f72701ca762c657e07d4cbda7`。Setup 在隔离目录解包并校验五个文件。系统安装、签名更新、macOS 14 及其他未测 macOS 版本、正式签名和公证的 Mac 包仍需各自验收。

The Windows Release Core working set, sampled once at each lifecycle checkpoint, was 129,359,872 bytes cold, 137,261,056 active and 149,585,920 after stop. The active Provider used 6,705,152 bytes. Process observation found no Provider at cold start and confirmed the Provider and its jobs exited after stop. Core working set stayed above the cold sample after teardown.

Windows Release Core 在各生命周期阶段各采样一次，冷态、活跃和停止后工作集分别为 129,359,872、137,261,056 和 149,585,920 字节。活跃 Provider 工作集为 6,705,152 字节。冷态没有 Provider，停止后确认 Provider 及其作业退出。Core 停止后的工作集仍高于冷态采样。

Darwin deadline tests simulate a member observation crossing the deadline and confirm that no new signal is attempted. They verify that the error retains the unresolved operation and PID. The preceding native correction passed 66 attempts each for login-shell stop, process-group stop and natural exit. Those attempts record outcomes. The count of transient denials was unmeasured. The broad Core terminal test selection reproduced one existing static harness assertion failure on the branch and its base.

Darwin 截止时间测试模拟成员观测跨过截止时间，验证此后不会发起新的信号，并确认错误保留未解决的操作和 PID。前一版原生修复分别重复运行登录 shell 停止、进程组停止和自然退出，各通过 66 次。重复运行记录了结果，暂态拒绝的触发次数未计量。Core 广义终端测试在功能分支和基线均复现同一项既有的 harness 静态断言失败。

[Runtime contract / 运行时契约](../../reference/TERMINAL_RUNTIME.md) · [Release layout / 发布布局](../../reference/RELEASE.md) · [Design / 设计](../specs/2026-11-28-terminal-provider-process-isolation-design.md)
