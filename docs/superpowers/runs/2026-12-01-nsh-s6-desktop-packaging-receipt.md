# S6 桌面候选打包 / S6 desktop candidate packaging

`nsh_package.sh --native-panel` 构建同一个 TSX Panel，并在生成的 NSH Runner 中加载主 Shell 和发行专用的小型 Cargo crate。该 crate 为 Runner 启用 native Panel feature。桌面启动注册系统 AppView 和 Panel 的 HostChannel。Windows Local 仍走受守卫的 WebView2。正式工作流在后续桌面默认值切片选择打包模式。

`nsh_package.sh --native-panel` builds the shared TSX Panel and links the Shell and a release-only Cargo crate into the generated NSH runner. The crate enables the native Panel feature for that runner. Desktop startup registers the platform AppView and Panel HostChannel. Windows Local uses the guarded WebView2 path. A later desktop default slice selects this packaging mode in the release workflow.

以 `6e0cc2cf7` 为底在 macOS arm64 用 NSH 0.7.2 执行完整打包流程。候选 Shell 与已验证的阶段 Core 一同打包。解包后外层和嵌套包通过 `codesign --verify --deep --strict`。使用空的隔离资料和无面板覆盖变量启动实际包，屏幕出现已认证的 Overview 和 Chat。包内 Core 提供私有 IPC。执行窗口菜单中的退出并停止 Server 后，实际 Core 进程、socket 与监听端口均回收。

The macOS arm64 package used NSH 0.7.2 and source based on `6e0cc2cf7`. It combined the candidate shell and a previously verified staged Core. After extraction, deep strict verification passed. With an empty isolated profile and no Panel override, the real package displayed an authenticated Overview and Chat through its bundled Core's private IPC. The Quit Aleph and Stop Server menu command reaped the owned Core, socket and listener.

| macOS 产物 / Artifact | SHA-256 |
| --- | --- |
| Full archive | `c7a42e73b20a2cb01935e3957e6dc68963f78a27aee81beaf36049de175bdb9c` |
| App runner | `375fe2d1dc061921eb2b112c144353abd608b1d81201bd97b78f9ad8d2c538b5` |
| Bundled Core after signing | `2d1f3786818abfac4bb0ae4ae82969cad021d28b54ab6d05a942af9489e3876d` |
| Runtime report | `021b518b3119b3656d7f18199ab15c636c282fc4998a7c4bd9992086f9799dbb` |

该回执验证候选打包机制。三平台同源构建、开发更新签名、目标默认值和已安装的整包回退另行走 S6 门槛。 / This receipt verifies the candidate packaging mechanism. The same-source three-platform build, development update signatures, selected defaults and installed rollback follow the remaining S6 gates.
