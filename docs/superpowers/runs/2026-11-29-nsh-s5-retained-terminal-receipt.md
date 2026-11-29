# S5 Terminal 保留入口验收 / Retained Terminal verification

在专用 Lima `qa-min` Ubuntu 24.04 ARM64 上，对实际 Gateway 和生产 Leptos `/terminal` 入口做了有界浏览器验收，并独立检查 Core 历史记录授权。测试使用隔离的 Gateway、HOME 和工作区，Gateway 在各轮结束时退出。/ These checks exercised the production Leptos terminal in the dedicated Lima guest and checked Core history authorization separately. Each run used a disposable Gateway, home and workspace.

| 项目 / Check | 结果 / Result |
| --- | --- |
| 保留入口 / Retained entry | Chromium 从 Chat 进入 `/terminal`，先订阅再列出终端。显式创建和关闭各产生一次 RPC。DOM 粘贴输入进入实际 PTY，Canvas 显示包含 `甲` 的输出；将窗口缩小后实际终端帧从 48×130 变为 44×112。/ Chromium painted the UTF-8 fixture output and the actual PTY frame reflected the resize. |
| 生命周期 / Lifecycle | 离开路由释放两项订阅，返回后重新列出并附接同一会话。模拟浏览器断线时保留已确认画面；恢复后换用新连接并重新绘制，离线键入没有重放。/ Leaving released both subscriptions. Route return and transport recovery reattached the same session without replaying offline input. |
| 授权 / Authorization | 用私有网络命名空间运行 `qa/terminal/history_access.py`。拥有者可读取分页和恢复主屏游标；另一个配对管理员读取返回 `-32602`，与不存在的会话一致，配对成员返回 `-32000`。/ The owner paged history and restored the primary cursor. A different paired admin saw the same rejection as for a nonexistent session, and the paired member was denied. |
| 浏览器 IME 与历史界面 / Browser IME and history UI | 完整 `qa/terminal/panel_live.py` 在首条文本注入后等待 `aleph-qa-live甲` 超时。诊断只捕获到 Enter 对应的 `pty.input`。另一次使用粘贴的诊断到达历史环节后，未找到 History 控件。合入的 Terminal 版本由 `82284ac6f` 恢复，目前接收 Canvas 的按键和粘贴。/ The unmodified full browser suite timed out waiting for the first injected text. A subsequent paste run reached the History check and found no History control. Browser IME, buffered input across unmount and History UI remain open. |

有界验收只在来宾的测试副本中使用 Canvas 粘贴事件和保留功能断言。验收后测试副本恢复，并核对 `panel_live.mjs` SHA-256 与仓库相同。/ The retained-entry run used a temporary fixture with the Canvas paste path and assertions for the retained features. The guest copy was restored and its hash matched the repository runner.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Linux `aleph-server` | `77cc5b184e7adcfd4bab2ad443dbf59b59aed340e11d693fe947aadab9a68d20` |
| 实际服务的 Terminal WASM / Served Terminal WASM | `94af8604f0d7f14e79514cda77309a34a502b631e04012588092f30b5c2434ac` |
| `/tmp/aleph-s5-terminal-retained-smoke.mjs` | `e8cc3e9dc4ccd71de6722c512306d6929ce8a635bbb23b8d0fbd50d96ab57f68` |
| `/tmp/aleph-s5-terminal-retained-smoke3.log` | `44563ac49162948d5d70410e3aab4ec8b42ebe2875ec4c08941870758a753373` |
| `/tmp/aleph-s5-terminal-access3.log` | `697bf6f7b22e2688fbfc037d8fb65c9abb440c074ee5bf50af48f7cf697f28e1` |
| `/tmp/aleph-s5-terminal-live.log` | `1449d356e9bb0ad7a43cd1f9c0fe88ac965b7a9faf9fdf3e3bcac5b7bee65073` |

## 浏览器输入修复 / Browser input repair

独立 Terminal 现在通过可聚焦的编辑控件接收浏览器文本和 IME 事件。预编辑期间不写 PTY，提交后的文本按顺序发送。每笔待发输入在发送前重新核对连接和会话。/ An editable focus target receives browser text and IME events. Only committed text enters the ordered input queue. Each pending write rechecks the connection and session before dispatch.

专用 Ubuntu ARM64 上的 Chromium 145.0.7632.0 使用本次构建的 WASM，并连接真实隔离 Gateway。一次中文提交产生一笔六字节写入，预编辑、离开页面后排队的第二笔、以及离线键入均没有写入。`--input-only` 验收还通过两次显式创建和关闭、窗口缩放、路由恢复及迟到创建结果对账。回连附接和重绘分别耗时 1,013 和 1,022 ms。/ The browser ran the rebuilt WASM against a disposable real Gateway. The input and lifecycle run verified the six-byte Chinese commit, zero preedit or replayed writes, resize, remount and late spawn reconciliation.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| 浏览器夹具加载的 WASM / WASM loaded by the browser fixture | `e6104f2bea854d07c87c4bbcc04302c52f1253bbf82930bb814bc6df72c10113` |
| `/tmp/aleph-s5-terminal-input-probe5.log` | `7fffb62c484459c6a2f2d12c2da64f0bde58dfc4647ad72fb04db799e34363c4` |
| `/tmp/aleph-s5-terminal-input-probe4.log` | `d2fcbedbde9e9c9a57896b3e7367f2dbaa95e625e00753001983ce66293c606d` |
| `/tmp/aleph-s5-terminal-input-unit.log` | `43f3605352bcf245a801934d83ee5474424af0bde30d5c343cd0c24b37fe61d9` |

本轮在浏览器启动时替换 WASM 和同次构建的 JS，Core 复用上表的 Linux 版本。正式嵌入产物须另验。完整夹具在 History 按钮处超时，64 项 Terminal 测试和 WASM 编译检查通过。/ This run supplied the rebuilt Wasm and matching JS to the browser fixture and reused the Linux Core listed above. Embedded-artifact verification remains open. The full browser run reached the missing History button. All 64 Terminal tests and the Wasm build check passed.

保留 `/terminal`、其宿主能力及 Leptos 资源。/ Keep the standalone `/terminal` route, host capabilities and Leptos assets while the full consumer gate remains open.
