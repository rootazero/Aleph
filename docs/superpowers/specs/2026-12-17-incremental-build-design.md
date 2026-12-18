# Aleph 增量编译优化短设计

基线 `97fadd9a70`。已确认按桌面开发入口、帧协议、客户端 RPC 的顺序推进。三个独立提交分别验收，可单独撤回。本轮不动 PDF、Prompt、Core 装配、授权、平台 API 或发布配置。

## 方案取舍

先缩短纯壳迭代的命令路径，成本最低，收益取决于现有暂存和调度耗时。其次断开有实测传播证据的协议边，收益可按重编库计数。最后减少 RPC 重复代码生成，先验证实例规模再保留改动。直接拆大 Core 涉及装配与兼容入口，暂缓。以下细节为本次设计建议。

## 1 复用本地开发服务

保留 `just nsh-dev` 完整行为。新增 `just nsh-dev-fast`，复用目标目录解析、工作目录、PATH 和 `nsh run`，不执行 `panel-tsx-stage`、服务端与九个 Provider 构建和暂存。适用于只改壳、已有兼容服务或已备齐开发产物的场景。改了服务、协议或内嵌资源后走原入口。

`desktop/nsh-shell/src/local_service.rs` 允许复用兼容服务。`desktop/host/src/local_server.rs` 从可执行文件同目录定位随附服务。保留现有发现与兼容性检查，不以 PATH 命中或某个文件缺失判定在线服务不可用。提示如何用 `just nsh-dev` 恢复，保留退出码，不自动切换服务。验证原入口、复用、缺服务、路径含空格及 Windows 可执行文件后缀。对比启动至调用 NSH 前的准备时间，并单独验证真实启动到可用，避免将应用驻留时间计入。

## 2 缩小帧协议依赖

新增仅依赖标准库的 `aleph-framing`，承接 `shared/protocol/src/framing.rs` 的常量、错误、编码、解码、拆帧与测试。`aleph-protocol` 兼容导出 `aleph_protocol::framing`，Sandbox IPC 直接依赖新库并去掉完整协议依赖。保持类型身份、字节序、大小限制、部分帧及错误映射。保留旧路径消费测试。语音类型拆分另行评估。

在同一组 `aleph-slot-api`、`aleph-voice-provider-ipc`、`aleph-sandbox-provider-ipc` 构建中，重复协议失效实验。预期非 fresh 库从 4 降至 3，Sandbox IPC 不重编。用普通依赖树确认无间接路径。变更 framing 自身仍应触发真实消费者。运行新库、协议和 Sandbox IPC 测试。

## 3 收窄异步 RPC 泛型

保持 `shared/client/src/connection.rs` 对外签名。泛型外层按原顺序选择 socket、检查就绪、分配 ID、转换参数，最后把成功的 Value 解码为 R。私有非泛型异步函数接收原 socket、方法、ID、可选 Value、超时和握手标志，负责构造并序列化请求、登记、发送、保留策略、等待和 RPC 错误映射。必须在登记前完成序列化，发送后断线不得重发。保持取消清理、握手、Send、日志脱敏及错误行为。

覆盖参数和响应类型错误、断线、超时、取消、并发和握手。验证 client、CLI、TUI 和 NSH 调用入口。比较泛型实例或 LLVM IR 以及真实下游构建耗时。若无可重复收益，撤回此步。无需为该路径增加动态分派。

## 验收

实施使用隔离工作树，各步以紧邻的前一版本作对照。固定工具链、特性、jobs 和缓存策略，独立预热。hyperfine 每组预热 1 次、至少测 7 次，导出 JSON，保留异常值并复核。记录中位秒数、秒差、百分比、倍数及 Cargo 非 fresh 的包与目标，另跑 timings。区分命令准备、模拟失效、真实编辑与最终链接。更新 `report.md`，注明样本、未验证平台和回退决定。macOS、Windows、Linux 保留原测试、构建和打包入口，未在对应环境跑过的检查不计为通过。
