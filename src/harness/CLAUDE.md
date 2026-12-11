# Harness development / Harness 开发

把认知和恢复决策交给模型。向循环加代码前，判断它是否属于脚手架、更强的模型是否仍需要它、是否已有真实消费者。依赖归属和判断示例见 Harness 设计参考。 / Leave cognition and recovery choices to the model. Before adding loop code, ask whether it is scaffolding, whether a stronger model would still need it, and which current consumers need it. See the Harness design for dependency ownership and decision examples. [Harness philosophy / Harness 哲学](../../docs/reference/HARNESS_PHILOSOPHY.md)

## 生产清单与行数预算 / Production inventory and line budget

预算测试读取完整生产源文件，测试实现放在 `tests/`。若需要扩大上限，在变更说明中回答上面的三个问题。 / The budget tests read complete production source files. Test implementations live under `tests/`. Explain any increase by answering the three questions above. [Budget tests / 预算测试](tests/budget.rs)
