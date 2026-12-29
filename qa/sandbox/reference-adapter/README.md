# 本机沙箱协议一致性样例

在仓库根目录运行以下命令。样例只通过标准输入输出交换固定向量，不启动命令、不读取工作区、不连接外部服务。它只用于验证 `aleph.sandbox.v1`，不会自动登记或选择适配器。

```sh
export CARGO_TARGET_DIR="$PWD/target" RUST_MIN_STACK=33554432
cargo build --locked --offline -p aleph-slot-api --example sandbox_reference
python3 -B qa/sandbox/test_reference_adapter.py -v
```

将静态清单与本机可执行文件放在同一个临时目录，可用下面的方式在 macOS 手动验证成功向量。

```sh
fixture=qa/sandbox/reference-adapter
package=target/qa/native-sandbox/reference-adapter
mkdir -p "$package"
cp "$fixture/manifest.json" target/debug/examples/sandbox_reference "$package/"
{
  printf '%s\n' '{"type":"hello","protocol":"aleph.sandbox.v1","id":"reference"}'
  python3 -c 'import json,sys; print(json.dumps(json.load(sys.stdin)))' < "$fixture/execute.json"
} | "$package/sandbox_reference"
```

一次进程只接收一次执行。每帧是单行 UTF-8 JSON 对象，以 LF 结束，LF 前最多 1 MiB。`execute.json` 用多行排版便于审阅，发送时需压成单行。`execution_id` 可替换为该次调用的唯一非空标识。

- 成功向量应依次收到 `ready`、`started`、两条 `output` 和 `finished`。输出按标准 Base64 编码，每块解码后最多 64 KiB。样例的 stdout 为 `00 ff`，stderr 为 `01`，退出码为 0。
- 将 `args` 改成 `["wait"]` 后，在 `started` 后发送 `{"type":"cancel","execution_id":"case-1"}`，标识须与执行帧一致。预期终态为 `cancelled`。
- 其他格式有效的请求会收到 `rejected`。错身份、错版本、乱序、错取消标识、过长帧或提前断开会让进程失败退出。进程退出码仅描述协议交互，执行结果以终态帧为准。

清单、请求和回执字段见 `crates/aleph-slot-api/src/sandbox.rs`。v1 拒绝未知字段、枚举值和版本。无法无损表达的要求在派发前拒绝。样例没有隔离能力，不应作为实际工作区的执行后端。
