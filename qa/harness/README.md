# Harness 验证

## 迁移

原 `HarnessPorts::turn(session, iterations, tool_calls, cancel)` 接入者改为 `TurnDriver::advance(TurnContext { session, iterations, tool_calls, cancel })`，实现取消错误和推进方法，按需覆盖生命周期钩子。这个 Rust API 变更不兼容旧源码。子代理线协议继续使用版本 1，工具阶段必须绑定刚收到的模型回合。普通接入者直接使用 [两个接口的可运行示例](../../crates/aleph-harness-runtime/examples/minimal.rs)。`bash qa/harness/package.sh` 会用独立工作区编译它。

## 测量

在工作树根目录设置 `export TMPDIR="$PWD/graphify-out" CARGO_TARGET_DIR="$PWD/target"` 并创建这两个目录。在基线测量提交运行 `python3 qa/harness/benchmark.py --root . --label baseline`，在改动后提交使用 `--label after`。两次均用单线程 Tokio、release、每组预热 100 次再测 1000 次，原始值保存在 `graphify-out/{baseline,after}.json`。断言失败直接退出，不能把失败回合剔除后报告成功率。

脚本只测共享调度，模拟直接回答、一次成功、首次失败后新调用、连续 32 次调用和每次读取 128 KiB 历史的两轮。调用数含失败。无模型服务、持久化、审批或网络，无法推算端到端成本、token 或真实任务成功率。Rust 行数为跟踪及未忽略源文件物理行数，排除归档、独立测试、示例与基准目录，含内联测试。Harness 小计取 `src/harness`、共享库及子代理 provider 的 src。此口径和 CI 的生产行预算不同。
