# Aleph repository instructions / 仓库指令

- Rust Core 是应用状态与授权的唯一权威。桌面宿主、Panel 和其他接口负责 I/O 与协议适配，复杂 UI 使用共享 Panel。
- 需要被动态发现、调用或替换的能力走 Capability 契约。模型负责推理和恢复决策，Harness 提供工具与可见错误。
- 修改子系统前按路由找到适用的约束和验证入口。跨层设计遵循架构红线。 [Subsystem routing / 子系统路由](docs/reference/SUBSYSTEM_ROUTING.md) ·
  [Architecture redlines / 架构红线](docs/reference/REDLINES.md)
- 重大变更和不可逆操作先与用户确认。对可逆的实现选择，说明影响并用最小实验验证。文档路径相对仓库，验证以当前检出为准。
- 不要在用户目录~/下乱建worktree分支文件夹。
- `graphify-out/` 仅存放 Graphify 生成的图谱及其缓存。临时测试输出放 `target/qa/`，需保留的本地验证资料和交付包按任务归档到 `.superpowers/verification/`。
- 回复用中文，代码注释用英文，文档使用中文。
