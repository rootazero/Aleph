# Workspaces 与 MCP 设置验收 / Workspaces and MCP settings verification

用 Chromium 在原生 TLS 和受信代理上分别以 390 px 和 1100 px 访问旧书签。八个用例均进入 NSH，旧资源请求数为零，浏览器和 Core 都退出 0。旧候选 Core 的对照用例停在原书签。

Chromium opened the original bookmarks at 390 px and 1100 px over native TLS and trusted proxy TLS. All eight cases reached NSH. Each recorded zero Leptos asset requests and exit code 0 for the browser and Core. The prior Core stayed at the original bookmark in the control runs.

- Workspaces 实际创建、部分编辑、确认归档、刷新读回及恢复。独立成员会话读取列表被拒绝。 / Workspaces verified creation, partial edits, archive confirmation, reload and restore. An independent member session was denied access to the list.
- MCP 实际创建、修改、刷新与删除实例，服务端回读遮盖测试密钥。独立成员会话读取列表被拒绝。 / MCP verified creation, editing, reload and deletion. Core masked the fixture secret on readback. An independent member session was denied access to the list.

Core SHA-256 `93816c2cc96efd950b5559586cde373b182cd1931afbebd62e1bff404da73b77`。两个 Web 包的 NSH 引擎 SHA-256 相同 / Both Web packages used NSH engine SHA-256 `0726aeebf21555fcf8e8b8014464f72d3f198cd52bc89e9a0cb0865d032664a4`.

| TLS / Width | Workspaces report SHA-256 | MCP report SHA-256 |
| --- | --- | --- |
| native / 390 | `f6a36d68c49ec6fae0a8846de04cd1ecdef2ee88f633b5f6b48185ffe9d69649` | `de1ce99db82f9763438ebb799aacdb7ef4db3dd15ce5c652782d694dc4cb7af1` |
| native / 1100 | `2c5032b38495c1a4d8e46a5d22e909581be2b3d3053bf22eee8cbd7f4a455b76` | `cbb76e8c5ecb2e79a75ab3e0345753d54baf7f9f23664ed7e6fed60be2d6372b` |
| proxy / 390 | `e7766fbd6ec02c3dc3c12c2f654449461a7b6d3c92ecbf9ce85459afb1915ac6` | `8fc29298ef7b2a09b7ffbcd6f65c1fd7c1f10403dd8b3d13ee92dcb435adbd7b` |
| proxy / 1100 | `e986018a8f84cbe8180ab8dc99dfc2ef99365fdb7bd2d282f2d4980706b51ffc` | `39839e4d0ad70e43fb94422a47a21c3172ead850ab7573c55f3b03aa4803a3e5` |

复跑每一组合 / Repeat each combination with `python3 qa/nsh_s2_shell/tls_query_handoff.py <core> <web-assets> <new-output> <native|proxy> <390|1100> --external-assets <scenario>`, using `--workspace-settings` or `--mcp-settings`.
