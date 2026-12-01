# S6 候选扩展管理 / S6 candidate extension management

## 使用与权限 / Operation and authority

NSH Overview 的 Extensions 打开 `#/extensions`。目录搜索和安装复核使用 Core 的 `extensions.catalog` 与 `extensions.disclosure`，安装、启停和移除后通过 `extensions.installed` 读回。填写的敏感配置使用受遮挡的输入字段；未知写入结果要求先刷新。六个方法保留 Core 既有管理员权限。

The NSH Overview opens Extensions at `#/extensions`. Core provides catalog search and installation disclosure. The view reads back the installed list after installing, toggling or removing an extension. Sensitive configuration uses masked inputs, and an uncertain write requires a fresh read. The six methods keep their existing Core administrator scope.

## 实测 / Live verification

同一个 NSH Web 包与隔离 Core 在 Chromium 390 px 和 1100 px 通过原生 TLS 和受信 TLS 反代。四格均使用本地测试市场中同一个合法插件。独立 operator 和 member 与 Gateway 配对。Operator 读到真实披露、确认风险、安装、停用、启用，刷新后读取持久状态，再移除并重载页面。Member 读取已安装列表和目录都收到 Core `-32000`。四个 Core 均正常退出。

The same NSH Web package and isolated Core passed all four Chromium cases with a local marketplace extension. A separately paired operator reviewed the disclosure, accepted the risk, installed, disabled and enabled the extension, read the persisted state after reload, then removed it and reloaded. A member received Core `-32000` on both installed and catalog reads. All four Cores exited cleanly.

首轮浏览器点击进入了搜索结果重绘期间的停用按钮。恢复后的探针等待过滤响应和可用控件，再使用真实指针点击。/ The initial browser click landed during the disabled search redraw. The passing driver waited for the filtered response and enabled control, then used pointer input.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Core executable | `8ede339267cc875d9fa6521ce6cbd2726dae4b40010a7c0e537c0bea972cb2ab` |
| NSH Web index | `ae38e691112035c7c80d4bcd97071b7bdc437f9f4877c41edc1b1be5b24087b8` |
| Native TLS · 390 | `634dc526eae2bc3e565a7e82b4ee5b57685943bd1301c3d307c379cd505b946b` |
| Native TLS · 1100 | `d861b6a7ec8a0f2b8e3f6c51f8acf7d071322ccef347cb965d8fbfecd933789b` |
| Trusted proxy TLS · 390 | `3dec4d12128fa8675d4fd8a9507113b6b60cce9dd8a87e4352ef74311bb07338` |
| Trusted proxy TLS · 1100 | `c2a80b7c4f466fe66394567d6dbba6aac6ce6df2d7acf16cbdeefb3e2efae0bc` |

隔离构建以 `1523b1c6c` 为底，集成时合并了后来新增的 Tasks 导航。已有的扩展更新标识继续由 Core 提供，原位升级和发布物撤回的记录仍以 S5 的独立验证为准。公开 `/extensions` 与 `/settings/plugins` 仍提供旧页面和模块消费者。

The isolated build is based on `1523b1c6c`. Integration preserved the later Tasks navigation. Core continues to supply the update indicator, and the separate S5 evidence covers in-place upgrades and publication withdrawal. The public `/extensions` and `/settings/plugins` provide the legacy pages and modular consumers. [S5 receipt](2026-11-29-nsh-s5-viewer-dom-receipt.md)
