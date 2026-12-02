# S6 macOS 原生 Remote 回执 / macOS Native Remote Receipt

## 构建和信任 / Build and trust

在 `2800a5404c312c15e4a9422c268bb5c005d8fbfa` 的隔离 macOS arm64 检出构建 NSH 0.7.2 原生壳。验收补丁让 `/ready` 和 Remote Gateway 客户端共用进程级夹具 CA，两处均校验目标证书和地址。Gateway 使用带实际 LAN IP 和 loopback SAN 的服务端证书。夹具保留 Core 的常规配对流程，客户端凭据由 NSH Storage 保存，测试全程无需 Keychain。补丁用于这次验收构建。

The macOS arm64 NSH 0.7.2 native shell was built from an isolated checkout of `2800a5404c312c15e4a9422c268bb5c005d8fbfa`. The QA patch gave both `/ready` and the Remote Gateway client the same process-scoped CA. Both verified the server certificate and address. The leaf covered the test LAN IP and loopback. The fixture used Core’s regular pairing flow and NSH Storage for credentials throughout, with no Keychain dependency. The patch was specific to this QA build.

| 材料 / Artifact | SHA-256 |
| --- | --- |
| 原生壳 / Native shell | `1d226206da4d370e58b2f63424d42069a2f9f9d1711b22f955d4a68507873b77` |
| QA CA 补丁 / QA CA patch | `e6f58bc85216f5c2116e418eb8a13e04f9dbaa0ab1a35fddcab8eb0567cf179d` |
| `mac-run-v4/report.json` | `015528532fbbcd136c09a6eaafe8ca0859e7bdb857d16fd12cc4ae2a135ceec3` |

## 真实窗口验收 / Visible window verification

- LAN TLS 窗口显示 TokenWall。输入一次性配对票据后，窗口进入 Chat，发送夹具消息并显示回复。NSH Storage 中有设备凭据，票据未持久化。 / The visible LAN TLS window opened on TokenWall. Submitting a one-time ticket opened Chat, where the fixture message and reply appeared. NSH Storage held the device credential, and the ticket was absent from persistent storage.
- 重启 macOS 壳并沿用该身份的隔离存储后，窗口自动连回同一 LAN Gateway。独立配置用共享 Token 授权，同样通过自动重连。 / Restarting with the same isolated profile reconnected to the LAN Gateway automatically. A separate profile passed authorization with a shared token and automatic reconnect.
- 新配置通过 TLS loopback 无凭据直连。Core SQLite 最终含一条设备记录和一条 Token 记录，哈希格式均有效。 / A fresh profile connected to TLS loopback without credentials. Core SQLite contained one device record and one token record, both with valid hash formats.
- `mac-run-v4` 退出 `0`，重启通过 `--connect` 选择目标。 / `mac-run-v4` exited `0` with restarts selecting the target through `--connect`.

## 保存目标、隐藏与重开 / Saved target, hide and reopen

后续真实窗口验收先在 loopback 打开连接选择器，提交 LAN HTTPS 地址，在新的 TokenWall 完成配对并通过 Chat 验证目标。以同一隔离配置直接启动壳后，它读取 `.desktop-shell-target` 选中相同目标，并复用设备凭据。关闭窗口后独立 Gateway 仍在运行，使用 Window → Show Aleph 再次打开窗口后仍显示 Connected。整轮随后复验共享 Token、重连、免凭据 loopback 和 SQLite 哈希。退出码 `0`。

The follow-up opened the connection picker from loopback, submitted a LAN HTTPS address, paired at the new TokenWall and verified the target through Chat. Restarting with the same isolated profile selected that endpoint from `.desktop-shell-target` and reused the device credential. The independent Gateway kept running after window close, and Window → Show Aleph reopened the window in the Connected state. The run then rechecked the shared token, reconnect, credential-free loopback and SQLite hashes. It exited `0`.

后续复跑使用只带隔离 CA 补丁的原生壳，沿用同一窗口操作，五个阶段全部通过并退出 `0`。报告 SHA-256 为 `f9606e430413df7655d84a5620897f3b5117636ba10227c16a64ddf4b4def085`。 / A follow-up with only the isolated CA patch repeated the same window interactions. All five phases passed with exit `0`. The report SHA-256 is `f9606e430413df7655d84a5620897f3b5117636ba10227c16a64ddf4b4def085`.

这次壳使用同一个隔离 CA，并添加连接表单事件的诊断记录。`SubmitEditing` 在夹具中把该次事件的值写入表单状态后提交。 / In addition to the isolated CA, this fixture shell logged connection form events and committed the `SubmitEditing` event value to the form state before submission.

| 材料 / Artifact | SHA-256 |
| --- | --- |
| 诊断壳 / Diagnostic shell | `9e85b89a7173b334bd7e327056d23d16f07a514492f973c1e129841a16ac3ca3` |
| 隔离构建差异 / Isolated build diff | `47ad5a54e088f68c835637273569330dac00113f41e82c66d71a9370d7083976` |
| Gateway | `95229f83bdc985297bf82b4d240c25917595a190213e126fe256c176385a761f` |
| `mac-target-reopen/report.json` | `44e2ef8f31194281e32c0f05bf18ddcd41ebf3673335e60d8bb1abdbd7de4323` |
