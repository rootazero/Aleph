# NSH 团队会话回执 / NSH team conversation receipt

真实 Chromium 通过明文回环连接带本地测试 Provider 的 Core。会话列表可按团队名称筛选，且不显示独立所有者的团队。第一支团队收到一条消息，Core 返回消息 ID 并发出团队消息事件。切换到第二支团队时，实际历史中没有这条消息。刷新后重新打开第一支团队，Core 读回了同一条持久化消息。探针记录一次发送、零旧 Panel 资源请求，浏览器和 Core 均以 0 退出。

Chromium connected over literal plaintext loopback to Core with a local fixture provider. The conversation list filtered by team name and excluded a team owned by another subject. Core returned a message ID and emitted a team message event for the first team. The second team's transcript excluded that message. After reload, Core returned the persisted message when Chromium reopened the first team. The probe observed one send and zero legacy Panel asset requests. Chromium and Core both exited with status 0.

| 验证输入 / Verification input | SHA-256 |
| --- | --- |
| Core | `a542202783953479f4fdc5dcb3e442a13731f83cac107c4b6ba1e222e87353ef` |
| NSH Web engine | `e1b91193397789db2c2bee7333e95e5084457e8d361c2eb26c2961d2905d85c0` |

```sh
python3 qa/nsh_s2_shell/team_conversation.py "$CORE" "$NSH_WEB_ROOT" "$FRESH_EVIDENCE_DIR"
```

原生 TLS 与受信代理 TLS 各在 390 和 1100 px 跑过同一探针。四次均通过旧票据建立浏览器会话，Core 与 Chromium 退出码均为 0。390 px 两次从会话历史选择团队后进入 Chat，四次均读回持久化消息并验证团队间隔离。团队回复取消仍待独立验证。 / The same probe passed at 390 and 1100 px over native TLS and trusted proxy TLS. All four runs paired using a legacy ticket and both Core and Chromium exited with status 0. At 390 px, selecting a team from conversation history opened Chat. Each run verified the persisted transcript and isolation between teams. The team reply stop action still needs separate verification.

```sh
python3 qa/nsh_s2_shell/team_conversation.py "$CORE" "$NSH_WEB_ROOT" "$FRESH_EVIDENCE_DIR" --transport proxy --width 390
```
