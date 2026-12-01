# S6 Windows 原生 Remote 回执 / Windows Native Remote Receipt

Windows-test 的已授权 `zou` 在 console Session 1 运行 Limited 任务。验收壳为 NSH 0.7.2、x64 MSVC，从 `a866918b6bc95374ebe410f60c60815c1f67d8c7` 构建。隔离补丁让 `/ready` 与 Remote 连接信任同一夹具 CA，并校验服务端证书和地址。真实 LAN Gateway 在 macOS 上运行，测试不修改 Windows 的证书信任或防火墙设置。

The authorized Windows-test `zou` account ran a Limited task in console Session 1. The NSH 0.7.2 x64 MSVC shell was built from `a866918b6bc95374ebe410f60c60815c1f67d8c7`. The isolated patch gave `/ready` and the Remote connection the same fixture CA and verified the server certificate and address. The LAN Gateway ran on macOS, leaving Windows certificate trust and firewall settings untouched.

1. 在可见的连接表单中填写并提交 LAN HTTPS 地址，实际打开原生 TokenWall。 / The visible connection form submitted the LAN HTTPS address and opened the native TokenWall.
2. 确认前台窗口属于验收壳，再用 UI Automation Focus 定位密码框。输入测试票据后 Authorize 启用，提交后看到实际 Connected 状态。 / The driver verified foreground window ownership and focused the password field through UI Automation. Entering the fixture ticket enabled Authorize, and submitting it reached the Connected state.
3. 在原生 Chat 输入、发送并看到夹具消息，核对 `.desktop-shell-target` 保存 LAN 地址。随后直接重启壳，读回同一连接并复用设备凭据。 / The native Chat sent and displayed the fixture message. `.desktop-shell-target` held the LAN endpoint, and a no-argument restart reconnected using the stored device credential.
4. 原生关窗后窗口隐藏，壳进程仍在运行。调度任务和夹具以 `0` 退出。 / Closing the native window hid it while the shell kept running. The scheduled task and fixture exited `0`.

| 材料 / Artifact | SHA-256 |
| --- | --- |
| 原生壳 / Native shell | `353ca6b8958ecc654d44f642277f7263c9f0def73fbe68eb5eba3ccdb5c0d9f8` |
| Windows 验收包内 Core / Packaged Windows Core reported by the fixture | `32247e99d57cc8ff3b81c2dffa43e67bdddb1c3396b16224d0bbb9d3b91d1222` |
| 连接中的 macOS Core / macOS Core serving the Remote connection | `95229f83bdc985297bf82b4d240c25917595a190213e126fe256c176385a761f` |
| 隔离 CA 补丁 / Isolated CA patch | `e6f58bc85216f5c2116e418eb8a13e04f9dbaa0ab1a35fddcab8eb0567cf179d` |
| Windows 窗口驱动 / Windows window driver | `4988ee29854363ab711dd56f269291f9d2273230f1183046f9fefb188d1a316f` |
| `windows-native-paired-chat` 报告 / Report | `aed2a5cc596be0c60407d2c977bb5ed3765b4ff2ed5ba12a5211c9945601b3cf` |

## Microsoft Pinyin 与 Core 回读 / Microsoft Pinyin and Core readback

在同一 Limited console Session 1 复跑原生 Remote。UI Automation 用于定位输入框并核对其值。驱动确认前台壳拥有焦点、活动输入布局为 `0x0804`，以实际扫描码发送 `n` 和 `i`，观察到拼音预编辑，再用 Space 提交 `你`。Chat 发送后可见该字。退出后查询该次夹具的 Core SQLite，找到两条用户消息，其中恰有一条正文为 U+4F60。计划任务退出 `0`。

The native Remote repeat used the same Limited console session. UI Automation located the composer and read its value. The driver verified foreground ownership and the active `0x0804` input layout, sent scan codes for `n` and `i`, observed Pinyin preedit and committed `你` with Space. The character appeared in Chat after sending. After shutdown, the fixture’s Core SQLite contained two user messages, exactly one with U+4F60 as its full body. The scheduled task exited `0`.

| 材料 / Artifact | SHA-256 |
| --- | --- |
| `windows-native-pinyin-db-only/windows.log` | `b3d707fcb328136e900a38d577eb83256508b547855bc776da315ccd07cdfe25` |
| `core-readback.json` | `b91bb1e098027e5c7123c1c3dafc03a51cb08d668a2672fcd5bee060414db7d3` |
