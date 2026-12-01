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
- `mac-run-v4` 退出 `0`。本轮重启通过 `--connect` 固定目标，因此从 UI 改址后的保存和自动选择需要另一次实际窗口验收。 / `mac-run-v4` exited `0`. Restarts in this run selected the target through `--connect`, so saving and reselecting a target edited in the UI needs a separate visible run.
