# 启动版 Rust 复测 / Startup Rust trials

固定版本 `9b4680d629501444657f6cbc3a170be1f0bda725`。`deb-run1-summary.jsonl` 逐次记录目标、命令、程序哈希、环境开关、返回码、实际测试名和用时。复核每个单例选中且只选中一个目标。所有对照只更换实验条件或临时测试调用方，生产库保持不变。 / Each row records the invocation, artifact digest, environment controls, exit, observed tests and elapsed time. Singletons must select exactly one test. Counterfactuals vary the environment or temporary caller only.

|Debian 单例 / Singletons|首次失败数 / Initial failures|控制实验与边界 / Controls and limits|
|---|---:|---|
|Browser|8/8|隔离安装并验证 FFmpeg 7.1.6 和依赖库，测试编码器也要能启动 rustc。只补 FFmpeg 仍失败 7 项，补齐工具路径后 23/23。 / FFmpeg alone left seven failures. Adding rustc to PATH for the encoder produced 23 passes.|
|modularization_import_guards|1/1|缺少 `ALEPH_TASK9_METADATA_JSON`，同检出完整离线元数据 7/7。 / Fresh full offline Cargo metadata restored the suite.|
|panel_project_rpc|1/1|先出现内置 aleph，更新临时清单后仍无 project-a。只改变精确实例信任，未授权、授权、授权、未授权依次退出 101、0、0、101。 / After accounting for built-in aleph, only exact directory instance trust enabled project discovery. Base policy remained unchanged.|
|panel_http_publication|1/1|为生产路由注入同一个令牌管理器后两次通过含轮换的断言。 / Supplying the same token manager to the router passed twice including rotation.|
|nostr_contract_test, nostr_protocol_test|2/2|模拟路径提前返回成功。真实路径源码在发布前拒绝。未发送外部消息。 / Test mode reported synthetic success before the production refusal. No external publish was attempted.|
|whatsapp_fake_runtime_test|1/1|临时夹具仅改变接收策略，Pairing/Open/Open/Pairing 返回 101/0/0/101。默认配对策略保留。 / Fixture admission explains the difference. Preserve the pairing default.|
|qa_fixture_hygiene|2/2|`qa/a2a/run.sh` 缺少目录登记，`qa/nsh_s3_chat/motion_native_linux.sh` 手工设 HOME。 / Missing fixture index and direct HOME setup.|
|spec_c_invariants|2/2|`commands/doctor.rs:66` 只读打开绕过统一入口。`daemon.rs:11` 命中导入扫描，文件中有真实锁调用。需要同时核对所有权和行为。 / Read-only SQLite bypass and a lock import with an actual acquisition require contract review.|
|gateway_http_probes, aleph_client, launch_arguments|0/3|就绪测试已更名，其余两项本轮单例通过。未确定历史失败原因。 / One renamed readiness case and two passing retries. Historical causes remain open.|

`deb-counter1-results.jsonl` 中 7 项反向检查单独和组内均通过。`deb-startupguard1-results.jsonl` 中模式能力 10、回合模式 9、末轮快照 17、Zahir 35、Shell 2 共 73 项通过。测试程序以 SHA-256 固定，核对完整和忽略清单后按精确名称串行运行。仅覆盖 Linux 的所列路径。 / Seven controls passed individually and together. A further 73 tests passed across mode capabilities, turn routing, last-run snapshots, Zahir and shell effects. Pinned Linux binaries were checked against both inventories and run serially with exact names. These checks do not establish desktop or cross-revision parity.
