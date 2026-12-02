# NSH 主入口书签回执 / NSH primary bookmark receipt

隔离 Gateway 上的真实 Chromium 分别从 `/chat/`、`/dashboard/`、`/projects/` 和 `/settings/` 进入内嵌 NSH 页面。在 390 和 1100 px、原生 TLS 和受信代理 TLS 四种组合中，16 次运行均验证目标地址、可见页面、Core 成功回复、刷新后恢复和零旧 Panel 资源请求。

Real Chromium opened `/chat/`, `/dashboard/`, `/projects/` and `/settings/` on an isolated Gateway with embedded NSH assets. All 16 runs across 390 and 1100 px, native TLS and trusted proxy TLS verified the target URL, visible surface, successful Core replies, reload and zero legacy Panel asset requests.

同一个 Core 使用指定 NSH 包另跑 `/agents/` 和 `/teams/`，共八次通过。两条书签分别执行 `agents.list` 和 `teams.list`。夹具显式选择独立资产目录，避免误测 Core 内嵌的旧候选包。最终发行包装入新资产后仍需复验。

The same Core used an explicitly selected NSH package for eight further runs of `/agents/` and `/teams/`, exercising `agents.list` and `teams.list` respectively. The external fixture directory identifies the package used by these checks. The final packages still require the embedded-asset gate.

| 输入 / Input | SHA-256 |
| --- | --- |
| Core | `a542202783953479f4fdc5dcb3e442a13731f83cac107c4b6ba1e222e87353ef` |
| Agents/Teams NSH index | `3b74fc3bc5de0b680418fbd3a41bb84f26c16670c721c0eb214060e6aad69558` |
| Agents/Teams NSH Wasm | `e1b91193397789db2c2bee7333e95e5084457e8d361c2eb26c2961d2905d85c0` |

```sh
python3 qa/nsh_s2_shell/tls_query_handoff.py "$CORE" "$NSH_WEB_ROOT" "$FRESH_EVIDENCE_DIR" native 390 --primary-bookmark /projects/
python3 qa/nsh_s2_shell/tls_query_handoff.py "$CORE" "$NSH_WEB_ROOT" "$FRESH_EVIDENCE_DIR" proxy 1100 --external-assets --primary-bookmark /teams/
```
