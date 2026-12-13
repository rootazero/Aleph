# 会话清单性能复验 / Session checklist performance study

[设计 / Design](../specs/2026-12-13-session-plan-performance-design.md) · [计划 / Plan](../plans/2026-12-13-session-plan-performance.md) · [历史验收 / Previous run](2026-12-13-session-task-capability.md)

## 工作范围 / Scope

从启动时本地 main 的 `c5d9751621f0a4a272c134e2a583de9490da075c` 建立 B 和 C。历史 A 为 `f43154b5c9`。旧轮千项写入和重连的 p95 差距为 6.044 和 0.349 ms。两者来自合并前，不与本轮合并。合并后 `projection_host.rs` 的 OwnedDelta 仍安装清单注册，`event_admission.rs` 在同一版本检查清单和已读回执。

B and C forked from the same local main at startup. Historical A is separate. The prior pre-merge p95 gaps of 6.044 ms for writes and 0.349 ms for recovery stay outside this sample. The integrated projection still installs the checklist registration and the connection checks both plan and read-receipt delivery.

## 参考实现 / Reference implementations

在隔离源文件副本运行 Graphify 0.9.121 的 `graphify update . --no-cluster`。覆盖为含节点文件数 / 选取文件数。Aleph 遗漏 canvas_frame.html，另外两项遗漏包括本地化与说明文件。文件命中不保证符号齐全。版本、范围、缺项与日志在本机 `graphs/`。按源码列出逻辑写入，不把一次调用视为一次物理 I/O。

Graph coverage counts files represented by nodes in isolated source extracts. Aleph omitted canvas_frame.html. Other gaps include locales and prose. File coverage does not imply complete symbol coverage. Local graphs/ records revisions, inputs, omissions and logs. Writes below are logical calls, not disk operations.

| 项目 / Source · SHA · coverage | 身份与编号 / Identity | 写入 / Persistence | 分发与恢复 / Recovery | 渲染 / Rendering |
|---|---|---|---|---|
| Aleph c5d9751621 · 52/53 | 会话绑定路径、固定号 / session path, stable numbers | 有变化时替换 Markdown，另提交绑定 / replace changed document, commit binding | 完整事件、版本和历史 / full event, stamp and history | 折叠单行、按编号展开 / one line, expand by number |
| rpiv-mono 7c669d0837 · 48/63 | 会话 nextId / session nextId | 变更一次 appendEntry / one append per change | 分支重放 / branch replay | 浮层 / overlay |
| pi-tasks c820715be1 · 12/12 | 存储 nextId / store counter | 加锁读 JSON，临时文件替换 / locked reload and rename | 重新读文件 / reload | 排序再截取 / sort and slice |
| pi-cc-extensions 9c06da2226 · 44/44 | 外部 ID / supplied IDs | 渲染器无写 / none in renderer | 解析工具结果 / parse tool result | 限行 / capped rows |
| cordis 62a4329abd · 9/9 | 事件名 / event name | 事件层无清单写 / none in event layer | 多种派发模式，无清单恢复 / dispatch only | 无 / none |
| pi durable 8d91521bf5 · 103/103 | 提交序列 / commit_seq | 存储事务 / transaction | 持久任务表 / task records | 无清单视图 / no checklist view |
| deepseek-harness da0d984253 · 28/36 | 拒绝重复项 / rejects duplicates | 一次 todo/write 全量追加 / one full append | 投影折叠与宿主事件 / projection fold and host events | 全量 map / full list |

核查入口 / Source anchors — `packages/rpiv-todo/todo.ts:91`, `src/task-store.ts:161`, `extensions/renderer/tool/ccstyle-tool.ts:599`, `packages/core/src/events.ts`, `packages/durable/src/storage/store/commit.ts`, `packages/todo/tool-todo/src/index.ts:238`. 外部实现没有同时提供本项目的旧 Markdown、同名编号、共享路径所有者和版本约束，不能直接用其写入次数推导加速。 / None of these paths demonstrates equivalent legacy Markdown, duplicate numbering, shared owners and version handling together. Their call counts cannot predict speedups here.
