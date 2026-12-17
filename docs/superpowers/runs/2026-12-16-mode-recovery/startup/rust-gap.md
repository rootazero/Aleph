# Rust 复现边界 / Rust reproduction boundaries

本轮固定 `9b4680d629501444657f6cbc3a170be1f0bda725`。`compare_sources.py` 在 11 个节点记录 30 个文件或 Git 子模块的对象标识。第一次选错了测量脚本，保留 `compare1.json`，修正后的记录是 `compare2.json`。从 `f2d0323a35` 到本轮，选取范围内仅 `qa/project_cwd/{measure,test_measure}.py` 变化。源码相同不能证明运行环境或间接依赖相同。 / The startup revision is pinned above. The second manifest corrects the measurement path. Only the two project directory measurement files in this sample changed after the synchronization merge. Blob identity alone cannot establish behavioral equivalence.

## Windows 历史记录 / Historical Windows runs

`archive-windows.json` 从三片原始日志重建，按每片 SHA-256 和 `rust-results.json` 复核。逐名并集 21,629，无重复，21,557 通过，31 失败，41 忽略。`alone0` 和 `alone2` 是组内串行复测。原始 31 项的顺序和归类见 `unix-inventory.json`，`unix` 仅表示 Linux 下同名用例结果。 / Checked the three archived hashes against the published record. The disjoint union contains 21,629 names, 21,557 passes, 31 failures and 41 ignored. The old follow-ups were grouped serial trials. The `unix` column denotes only the Linux outcome for matching names.

|历史分组 / Historical group|数量 / Count|证据与待验证点 / Evidence and remaining checks|
|---|---:|---|
|local IPC|20|Windows 产品只提供 Remote。`shared/client/src/local_ipc.rs` 限制可用性，`src/gateway/server/mod.rs` 在绑定前拒绝请求。握手接收方的 RecvError 无法单独说明监听原因。 / Windows ships Remote. The production gate rejects endpoints before bind. A dropped ready channel alone does not establish why.|
|readiness|1|无效端点用例期待绑定错误，但平台拒绝更早。保留地址可复用、没有就绪事件和提前关停检查。 / The invalid-endpoint subcase expects a bind error after a platform check that can already reject the request. Keep the port, readiness and early shutdown checks.|
|browser|1|历史左值 509 字符等于 Git LF 快照，右值 518 等于工作树 CRLF 快照去除末尾 LF，9 个 CR 逐一解释差异。 / The 509-character actual result matches the LF blob. The 518-character expectation matches the checkout after stripping LF. All nine extra characters are CR.|
|file_ops|3|`homes1/result` 使用实际依赖，四次切换 HOME 或 USERPROFILE 后 dirs 6/7 都仍指向 Windows 已知文件夹，协议层跟随 HOME。需要分别检查用户主目录和 Aleph 数据目录，保留字面路径拒绝。 / The four environment changes left the system profile unchanged in dirs 6 and 7, while the protocol followed HOME. Test the profile and data directory separately and retain literal-path denial.|
|MCP|1|Windows 下 `/usr/bin/python3` 不满足 Rust 的绝对路径检查，含盘符的绝对路径满足。 / The Unix fixture fails Rust's Windows absolute-path check. A qualified drive path passes.|
|Wasm|1|`docs/file` 首次校验通过，Windows 规范化目标相对路径使用反斜杠，第二次前缀校验拒绝。两次检查均须保留。 / After canonicalization the authorized target has native separators. The repeat prefix check rejects that spelling. Retain both validations.|
|runtime installer|1|测试循环在首次 250 ms 空窗退出，需分别延迟工具查询和控制事件时序。 / One 250 ms gap stops the loop. Vary tool response latency and check event ordering.|
|watcher|1|校验现存、仅父目录缺失和多个祖先缺失时的路径拼写。 / Compare canonicalization with missing ancestors and existing parents.|
|project skills|2|`collect_project_skill_block` 是测试专用函数。需比较隔离临时目录和全局根，不能直接外推到产品。 / The collector is test-only. Compare isolated temporary and global directories before inferring any effect on production.|

`unsupported2/checks.json` 固定历史与本轮程序，各 6 次显式、自动、仅 IPC 及 Local 参数组合均退出 1 且返回平台不可用。`unsupported1` 首次缺少必要参数，保留为解析失败。未启用 Windows Local，也未验证独立账户或 RDP 场景。 / Six invocations per executable returned the explicit unsupported error with exit code 1. Preserve the first attempt with an incomplete argument list separately. This does not exercise cross-account authentication or RDP.

`underload.jsonl` 在 Debian-test 使用未改 Core，二进制 SHA-256 为 `06c485bd0a9e44b4c96e7d29200ffbdcf93ada5647a686d1a8ed6b2e573c91b4`。核验完整和忽略清单。30 个同名单例、23 项 Unix IPC 组、30 项同名串行组均全部通过。19 个同名 IPC，另一个 Windows 管道容量测试仅为 Windows 编译。32 个子进程均验证逐名结果和退出码。有无关构建负载，未测时延。 / On Debian the unmodified runner passed all matching singletons, the complete 23-case Unix IPC group and the 30-case serial group. Nineteen IPC names overlap. The pipe-capacity case is Windows-only. Verified names and exits in 32 processes under unrelated build load. No latency comparison.

## Debian 历史记录 / Historical Debian runs

`debian.inventory.json` 覆盖其他包、10 组默认集成、辅助特性集成和 Core 文档。6,228 通过、21 失败、124 忽略。忽略数分别为 34、8、10 和 72。`ready_returns_503_before_flag_flip_then_200_after` 在 `06640928c1` 已更名为 `ready_reflects_the_flag_on_a_running_gateway`，复跑单独记录映射。原报告未给出全部忽略名。 / The four historical categories total 6,228 passes, 21 failures and 124 ignored, with 34, 8, 10 and 72 ignored respectively. Record the renamed readiness case explicitly. The published historical record lacks a complete ignored-name inventory.
