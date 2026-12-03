# NSH 手机 More 与系统提醒回执 / NSH More and system alerts receipt

真实 Chromium 从 `/more/alerts/` 进入 NSH，刷新后仍显示系统提醒空态。390 px 的运行还从 `/more` 打开提醒，并验证浏览器前进、后退。390 和 1100 px 分别通过原生 TLS 与受信代理 TLS，一共四次。真实 Core 确认 `telecom.approval.pending` 为空，关闭页面后停止轮询，浏览器请求了 NSH 引擎和零旧 Panel 资源。四次 Core 退出码均为 0。

Chromium opened the NSH alerts surface from `/more/alerts/` and kept the empty alert state on reload. At 390 px it also opened Alerts from `/more` and exercised Back and Forward. The four runs covered 390 and 1100 px over native TLS and trusted proxy TLS. Core returned an empty `telecom.approval.pending` list, and polling stopped after closing Alerts. Chromium requested the NSH engine and zero legacy Panel assets. Core exited with status 0 in all four runs.

当前生产 Gateway 中没有 `alerts.*` 发布者。`src/gateway/server/handler.rs` 中该 topic 只出现在测试输入，Cron 失败提醒另走通知通道。共享提醒投影的测试覆盖旧消息形状、排序和清除，运行探针验证生产空态。 / The production Gateway has no `alerts.*` publisher. The topic in `src/gateway/server/handler.rs` appears in test input, and Cron failure alerts use a separate notification path. Shared projection tests exercise the old payload shape, ordering and dismissal. The browser probe verifies the production empty state.

| 输入或报告 / Input or report | SHA-256 |
| --- | --- |
| Core | `a542202783953479f4fdc5dcb3e442a13731f83cac107c4b6ba1e222e87353ef` |
| NSH Web index | `7ebe83fc6f2b3d7b03c73243e8e37622755f2bfd734a55ad5a2965af8bbec448` |
| NSH Web engine | `e1b91193397789db2c2bee7333e95e5084457e8d361c2eb26c2961d2905d85c0` |
| Native TLS 390 | `d1eeafe4f60190dd2d0a88c0f7509486473dfbd488b801af85afc0daed98afae` |
| Native TLS 1100 | `18889c19586df38921ad68df906378ed9d0ad4c729a4a97bd31aefdabfb67368` |
| Proxy TLS 390 | `30e44f43aaff0ee92672a0787e7e761dbdec52cbee5010dafbbe58aa8c0edd28` |
| Proxy TLS 1100 | `66d944cc64a369d8cc03078a9098f2f33300db6dca36361b8ec8beef1634738b` |

```sh
python3 qa/nsh_s2_shell/tls_query_handoff.py "$CORE" "$NSH_WEB_ROOT" "$FRESH_EVIDENCE_DIR" proxy 1100 --external-assets --phone-alerts
```
