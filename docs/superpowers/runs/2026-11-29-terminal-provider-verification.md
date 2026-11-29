# Terminal Provider verification / Terminal Provider 验收

2026-11-29 · `feat/capability-provider-lifecycle`

Core owns terminal admission, session ownership, the journal and generation publication. The independently installed Provider owns native PTY execution and VT. Tool and Gateway use the same lifecycle. The final Darwin correction is `f3e6b2c05263e755d2d68029b47e0f7111066ef0`. Independent review accepted the branch for integration and separately cleared the Darwin deadline correction.

Core 管理终端接纳、会话归属、进程日志和代际发布。独立安装的 Provider 执行原生 PTY 与 VT。Tool 和 Gateway 共用同一生命周期。最后一项 Darwin 修复是 `f3e6b2c05263e755d2d68029b47e0f7111066ef0`。独立审查通过集成验收，并复审通过 Darwin 截止时间修复。

| Platform / 平台 | Source / 源码 | Observed validation / 实测验收 |
| --- | --- | --- |
| Windows x64 | `da1cf012946d5416f20b33856ae466655158c861` packaged Release | The NSH ZIP and extracted Setup payload passed real Gateway lifecycle and history. Standalone installation exercised interruption, rollback and replacement. Edge ran the packaged WASM against the packaged Core, including drawing terminal output and closing the correct tabs for two owners without reconnecting. Synthetic Core environment data stayed outside the Provider and default shell. The three ConPTY imports appeared only in the Provider. / NSH ZIP 和 Setup 解包内容通过真实 Gateway 生命周期与历史分页。独立安装实测中断、回滚和版本替换。Edge 使用随包 WASM 与 Core，实测画布输出及双所有者标签关闭，两端均未重连。合成 Core 环境变量未进入 Provider 或默认 shell。三项 ConPTY 导入只出现在 Provider。 |
| Windows x64 | `f3e6b2c05263e755d2d68029b47e0f7111066ef0` | 112 provider unit, 15 native process and 20 IPC tests passed. / 112 项 Provider 单测、15 项原生进程测试、20 项 IPC 测试通过。 |
| macOS 27.2.1 ARM64 | `f3e6b2c05263e755d2d68029b47e0f7111066ef0` | 121 provider unit, 19 native process and 20 IPC tests passed. A paired Release build and private, ad-hoc-signed Gateway smoke started a real PTY and verified guardian, executor and terminal job exit after live disable. / 121 项 Provider 单测、19 项原生进程测试、20 项 IPC 测试通过。Release 配对构建和私有临时签名 Gateway 实测 PTY 启动，并在在线禁用后确认守护进程、执行进程和终端作业消失。 |
| Linux x86_64 | GNU and musl companion builds, plus GNU cross-check at `f3e6b2c05` / GNU、musl 伴随进程构建，以及 `f3e6b2c05` GNU 交叉检查 | A non-root Linux guest exercised GNU and musl companion installation with a server fixture, real PTY input, resize, history and cleanup. GNU cross-target test type checking passed at the Darwin correction. The full installed GNU Release pair has a separate acceptance run. / Linux 普通用户实测 GNU 和 musl Provider 安装、PTY 输入、调整尺寸、历史与回收，服务端使用 fixture。Darwin 修复提交通过 GNU 交叉测试类型检查。GNU 完整 Release 配对的安装验收另有独立运行。 |

The Windows ZIP SHA-256 was `b6f0911d1e9cbaac199d603b8e068c69aa0fb7c95e6f5163f54725c4c57b8a75`. The Setup SHA-256 was `3b21159b1abb382e372f7c6c46af982797dad90f72701ca762c657e07d4cbda7`. Setup extraction verified five payload files in a disposable directory. Machine installation and signed updates require separate acceptance. Native macOS 14, other untested macOS versions and a formally signed and notarized Mac package also require acceptance.

Windows ZIP 的 SHA-256 为 `b6f0911d1e9cbaac199d603b8e068c69aa0fb7c95e6f5163f54725c4c57b8a75`，Setup 的 SHA-256 为 `3b21159b1abb382e372f7c6c46af982797dad90f72701ca762c657e07d4cbda7`。Setup 在隔离目录解包并校验五个文件。系统安装、签名更新、macOS 14 及其他未测 macOS 版本、正式签名和公证的 Mac 包仍需各自验收。

Darwin deadline tests simulate a member observation crossing the deadline and confirm that no new signal is attempted. They verify that the error retains the unresolved operation and PID. The preceding native correction passed 66 attempts each for login-shell stop, process-group stop and natural exit. Those attempts record outcomes. The count of transient denials was unmeasured. The broad Core terminal test selection reproduced one existing static harness assertion failure on the branch and its base.

Darwin 截止时间测试模拟成员观测跨过截止时间，验证此后不会发起新的信号，并确认错误保留未解决的操作和 PID。前一版原生修复分别重复运行登录 shell 停止、进程组停止和自然退出，各通过 66 次。重复运行记录了结果，暂态拒绝的触发次数未计量。Core 广义终端测试在功能分支和基线均复现同一项既有的 harness 静态断言失败。

[Runtime contract / 运行时契约](../../reference/TERMINAL_RUNTIME.md) · [Release layout / 发布布局](../../reference/RELEASE.md) · [Design / 设计](../specs/2026-11-28-terminal-provider-process-isolation-design.md)
