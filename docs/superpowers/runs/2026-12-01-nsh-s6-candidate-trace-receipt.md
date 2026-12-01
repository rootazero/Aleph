# S6 候选 Agent Trace / Candidate Agent Trace

## 实测结果 / Observed outcomes

从本地 `547e9ca19` 加本提交的 Trace 源码构建发布版 Core 和 NSH 0.7.2 Web 候选。Chromium 分别通过 Gateway 原生 TLS 和受信反代 TLS，在 390 px 与 1100 px 从 Overview 打开 `#/dashboard/trace`。独立 operator 与 member 使用各自的配对票据。夹具以相同 operator 身份从独立连接发起真实 Chat，Trace 接收具有同一 run ID 的实时事件并渲染模型回复。operator 通过 `trace.get` 读回六条持久记录，逐步前后移动并使用播放和暂停。浏览器返回和前进重新挂载对应页面。

Release Core and the NSH 0.7.2 Web candidate were built from local `547e9ca19` with this commit’s Trace source changes. At 390 px and 1100 px, Chromium opened `#/dashboard/trace` from Overview over Gateway-native TLS and trusted reverse-proxy TLS. Separate operator and member sessions paired with their own tickets. A separate connection for the same operator started a real Chat. Trace displayed the model reply from live events with the corresponding run ID. The operator replayed six persisted records through `trace.get`, stepped in both directions and used Play and Pause. Browser Back and Forward remounted the corresponding pages.

每组中 member 均未收到 operator 的 run 事件，`trace.get` 返回 `-32000`，页面显示权限原因。Core 测试同时覆盖缺少 run ID、无会话存储以及同一 run 的归属差异。新面板和旧页面共用 `aleph_protocol` 的 Trace 展示投影。生产旧 URL 改由正式入口验收处理。

In all four cases, the member received no event for the operator’s run. Core returned `-32000` for replay and the page displayed the permission error. Core tests also exercised missing run IDs, absent session stores, and different principals reading the same run. The candidate and legacy page use the same `aleph_protocol` Trace presentation. The formal routing gate covers the legacy production URL.

## 构建与证据 / Builds and evidence

| 项目 / Item | 结果 / Result |
| --- | --- |
| Core event admission | 9 passed, 0 failed |
| Panel and Web host | 180 and 48 passed, 0 failed on the full rerun |
| Release Core SHA-256 | `cea90f1e54593af203c632d136eb34bac0e6195320d878f1db9bc14f1f057c03` |
| Web `index.html` SHA-256 | `60a59f557bb91df6821b43342b698cd35f6a522e5fdba94bef353ef520603e9a` |
| Gateway TLS, 390 px report SHA-256 | `9bcd1744cca6c11a699a98f321f7b51fa0669a61a25b91eb4821dff9584bec49` |
| Gateway TLS, 1100 px report SHA-256 | `9bf123b3ad95884a191c6fde8c07af7d40b63a30bc53926c88df715a20b04530` |
| Trusted proxy TLS, 390 px report SHA-256 | `fb998c50feae4290982c345bfe30b4e4c2d87f06872f1a7b927710e4a5a55e65` |
| Trusted proxy TLS, 1100 px report SHA-256 | `33d7e01a98975db2ff8d9b6feed65ba184c78cdf25bb52b9a2dfb9922843e914` |

第一轮 Core 测试发现普通 `stream.agent_trace` 通知的归属元数据位于 `params`。修复后两处准入共用同一读取逻辑。第一轮 Panel 套件在既有的跨主体延迟发送测试上超时，单项重跑和随后的全量重跑均通过。四组浏览器夹具均退出 0。

The first Core run found that plain `stream.agent_trace` notifications carry their ownership metadata in `params`. Both admission checks now read the payload through the same function. The initial Panel suite timed out on the existing cross-subject late-send test. That test passed alone, and the subsequent full rerun passed. All four browser fixtures exited zero.
