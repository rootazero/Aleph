# 对话正文排版实施计划

> 执行时按任务使用 superpowers:executing-plans 或 superpowers:subagent-driven-development，逐项勾选。

**目标**　提高聊天长回答的可读性，保留自定义字体、选区、流式解析、链接与操作。

**架构**　桌面 IPC 和 Gateway Web 共用 `MessageBody`。在 NSH 0.11.0 的 `TextView` 部件上设置样式，沿用内置代码复制。画布只消费已有布局与主题。

**技术栈**　NSH TSX、Canvas、`nsh test`、Python。

**设计**　[已批准的设计](../specs/2026-12-28-chat-typography-design.md)

## 约束和审查重点

只改中间对话内容，保留 15 点正文基准和等宽代码。重点检查窄列长路径、中文与英文混排、空和未闭合围栏、深色流程图、自定义字号。列表行距约 26，单行表格约 37 逻辑像素。

### Task 1: 对话正文、表格和代码

- [x] 在 `interfaces/panel/App.test.tsx` 复用 `chatGateway` 与 `openChat`，加入 `assistant reading` 用例，覆盖混排、窄表、长代码、复制和空围栏。核查 `expect(app.clipboard()?.trimEnd()).toBe(source)`、`expect(Math.abs(rowHeight - 37)).toBeLessThan(3)`，代码保留缩进。
- [x] 用 `nsh test interfaces/panel/App.test.tsx --filter 'assistant reading'` 记录修改前缺少复制操作的失败和排版基线。
- [x] 在 `interfaces/panel/modules/chat/MessageBody.tsx` 配置 `TextView` 的 `classes`、`styles` 和 `codeBlockActions`，保持 `MessageBody` 签名、`selectable` 和流式扩展条件。
- [x] 重跑新用例及 `assistant Markdown`、`open live Mermaid`、`contain fenced code`、`font size reaches`，通过后提交正文及测试。

### Task 2: 消息图标、流程图与验收

- [x] 在 `qa/nsh_s3_chat/` 复用展示夹具，核对浅深色图与横向留白同底色、箭头可辨，记录修改前固定色问题。检查窄栏和放大字号时消息操作可触达。
- [x] 在 `MessageBody.tsx` 的 `Flowchart` 中让画布使用主题和细线，在 `interfaces/panel/modules/chat/TranscriptList.tsx` 调整 `action` 笔触，保留标签、命中区、源码回退和整条复制。
- [x] 用 `nsh check interfaces/panel` 和已有聊天测试核对回归。按 `qa/nsh_s3_chat/README.md` 的双通道入口验证真实显示、流式状态和交互，比较同输入同环境结果。检查 `git diff --check`。
- [x] 更新 `docs/reference/FEATURE_LOCATOR.md` 与 `docs/reference/DESKTOP_SHELL.md` 的定位和验证说明，提交图标、流程图与文档。全分支复核验证范围及局限。
