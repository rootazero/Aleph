# NSH 会话管理切片 / NSH conversation management slice

NSH 在 Core 返回的可见会话内按标题搜索。大小写不影响匹配，输入搜索词也不会触发额外查询。重命名和删除继续由 Core 检查会话归属，并使用现有变更方法。删除需确认，成功后重新读取列表。/ NSH filters the caller’s visible conversations by title without issuing more requests. Core checks ownership for rename and delete. Deletion requires confirmation and refreshes the list after Core accepts it.

真实 Chromium 使用本地回环入口发送消息，读回会话，再验证搜索、重命名、取消删除、确认删除及刷新后记录消失。浏览器探针和实际 Core 均退出 0。/ Chromium sent a message through the loopback Panel, read back the conversation, then verified search, rename, cancellation and confirmed deletion across reload. Both the probe and Core exited 0.

```sh
python3 qa/nsh_s2_shell/session_management.py "$SERVER" "$WEB_PACKAGE" "$OUT"
```

| 对象 / Object | SHA-256 |
| --- | --- |
| Core | `9e742e4764e6c07d2b9ee588cbef4b75f23df81a962e06fbe80c89d512ec18bc` |
| NSH Web Wasm | `85bf3899e444899aaeee3d59e3b67080d87eef9d62f8ea1e8671c6438c339440` |
| 浏览器回执 / Browser report | `dce303ffcbef6a9255ce7e5fb48ea956eff751cc81e0dcceb02cbc3c528edaf7` |

团队筛选、成员跨身份拒绝和最终安装整包仍由后续验收覆盖。/ Team filtering, cross-subject member denial and the installed release remain separate acceptance cases.
