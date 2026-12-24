# Harness 验证

[2026 年 12 月 25 日的验证结果](RESULTS-2026-12-25.md) 包含对照数据、测试范围和已知限制。

## 迁移

原 `HarnessPorts::turn(session, iterations, tool_calls, cancel)` 接入者改为 `TurnDriver::advance(TurnContext { session, iterations, tool_calls, cancel })`，实现取消错误和推进方法，按需覆盖生命周期钩子。这个 Rust API 变更不兼容旧源码。子代理线协议继续使用版本 1，工具阶段必须绑定刚收到的模型回合。普通接入者直接使用 [两个接口的可运行示例](../../crates/aleph-harness-runtime/examples/minimal.rs)。`bash qa/harness/package.sh` 会用独立工作区编译它。

## 测量

在工作树根目录设置 `export TMPDIR="$PWD/graphify-out" CARGO_TARGET_DIR="$PWD/target"` 并创建这两个目录。在基线测量提交运行 `python3 qa/harness/benchmark.py --root . --label baseline`，在改动后提交使用 `--label after`。两次均用单线程 Tokio、release、每组预热 100 次再测 1000 次，原始值保存在 `graphify-out/{baseline,after}.json`。断言失败直接退出，不能把失败回合剔除后报告成功率。

保留两次构建打印的 `control-<hash>` 测试程序，使用 `python3 -B qa/harness/benchmark.py --root . --paired <基线程序路径> <改后程序路径>` 交替运行 20 轮。脚本核对每个样本的调用次数，将两组原始样本写入 `graphify-out/paired.json`。

脚本只测共享调度，模拟直接回答、一次成功、首次失败后新调用、连续 32 次调用和每次读取 128 KiB 历史的两轮。调用数含失败。无模型服务、持久化、审批或网络，无法推算端到端成本、token 或真实任务成功率。Rust 行数为跟踪及未忽略源文件物理行数，排除归档、独立测试、示例与基准目录，含内联测试。Harness 小计取 `src/harness`、共享库及子代理 provider 的 src。CI 的行数预算单独枚举生产文件，包含文件内的测试与注释。

## 执行与授权

独立运行时只提供控制流。实现 `Tools` 的宿主须在每次进入处理器前验证当前授权，按作用域、会话、回合、调用 ID 保存执行凭据。不可确定有无副作用时返回 `OutcomeUnknown`，执行后不能交付时返回 `OutputWithheld`。取消会丢弃正在等待的 Future，外部写入可能仍然完成。`Sequential` 仅在同一实例内按作用域、会话、工具和输入保留未决操作。需要跨进程恢复、幂等协议或批次并发时由宿主实现 `Tools`，不要把内存记录当成持久化保证。

`bash qa/harness/check.sh` 在仓库根目录运行策略检查、SQLite 交付测试、共享库 Clippy、单元测试、子代理协议测试和打包验证。Core 测试使用 `RUST_MIN_STACK=33554432 cargo test --locked -p alephcore --lib`。macOS 全库用例需要 Git 仓库外的可信临时目录和规范化路径。先在工作树构建测试和沙箱提供程序，运行测试二进制时单独指定 `TMPDIR="$(cd "$(getconf DARWIN_USER_TEMP_DIR)" && pwd -P)"`，设置 `ALEPH_TEST_SANDBOX_PROVIDER` 指向工作树的 `target/debug/aleph-sandbox-provider`。测试目录用完清理，Cargo 缓存留在工作树内。

`python3 -B qa/harness/admission.py` 提取 [准入事务的实际查询](../../src/session/store.rs)，使用内存数据库和合成事件，单独测量查询延迟。追加 `--without-indexes` 可在内存中去掉结算、交付两个索引及对应查询提示，其他条件保持一致。每组测量前先验证未结算、成功但未交付、错误、不同回合或调用 ID 均无法解除保护。结果不含授权、落盘、索引建表或真实工具耗时。

## macOS 双通道

按 [Panel 聊天验证](../nsh_s3_chat/README.md) 准备服务器、带 TSX Panel 的 shell、Web 包、窗口探针和浏览器。原生审批操作需辅助功能权限。以下命令要求输出目录不存在。只传 `--server` 和 `--out` 可单独复跑两种 RPC。

```sh
python3 -B qa/harness/dual_channel.py \
  --server target/debug/aleph-server --shell target/panel/debug/aleph-nsh-shell \
  --web 'interfaces/panel/out-web/Aleph Panel' --winlist graphify-out/winlist \
  --node-modules node_modules --out graphify-out/dual --approvals
```

脚本先同步启动两个不同配置的 Core，检查桌面进程没有 TCP 监听且 Gateway 在预期端口监听。审批阶段用独立实例并行驱动两个真实 Panel，验证取消、会话授权和撤销、单次批准、拒绝及文件结果。桌面端还检查旧审批失效后，相同参数的新调用可重新申请审批。最后用同一个 Core 检查跨端聊天、历史和重启。测试由本地模型夹具驱动。macOS 上只有套接字使用系统认可的临时父目录，退出时自动清理。
