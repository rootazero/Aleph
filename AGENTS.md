# Aleph repository instructions / 仓库指令

- Rust Core 是应用状态与授权的唯一权威。桌面宿主、Panel 和其他接口负责 I/O 与协议适配，复杂 UI 使用共享 Panel。/ Rust Core owns application state and authorization. Hosts and interfaces adapt I/O and protocols. Use the shared Panel for complex UI.
- 需要被动态发现、调用或替换的能力走 Capability 契约。模型负责推理和恢复决策，Harness 提供工具与可见错误。/ Expose dynamically composable operations through the Capability contract. The model decides how to reason and recover. The Harness provides tools and surfaces errors.
- 修改子系统前按路由找到适用的约束和验证入口。跨层设计遵循架构红线。/ Use the subsystem routing to find the applicable constraints and verification path. Follow the architecture redlines for cross-layer changes. [Subsystem routing / 子系统路由](docs/reference/SUBSYSTEM_ROUTING.md) · [Architecture redlines / 架构红线](docs/reference/REDLINES.md)
- 重大变更和不可逆操作先与用户确认。对可逆的实现选择，说明影响并用最小实验验证。文档路径相对仓库，验证以当前检出为准。/ Confirm significant changes and irreversible actions with the user. Explain reversible trade-offs and verify uncertain assumptions with a focused experiment. Use repository-relative documentation links and validate in the current checkout.
- 回复用中文，代码注释用英文，文档中英双语。DeepSeek 仅使用 Flash 系列。/ Respond in Chinese, use English code comments, and write bilingual documentation. Use only Flash models when selecting DeepSeek.
