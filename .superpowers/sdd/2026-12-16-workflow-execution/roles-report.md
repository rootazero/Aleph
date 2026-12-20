# 真实模型选角专项

基线 `0a3e7ee91f7f0b5ef64b812b401baefbfc1e21da`。原 `SubagentTool::schema_value` 引用 `available_agents`，实际 `schema()` 又替换为默认值和 ID 列表。选角转发不包含主提示词中的角色用途。`definitions.rs` 的字节预算直接引用工具定义，现与动态请求使用相同的生成逻辑。模型被要求显式选角，运行时仍保留省略回退、批量继承和派发时授权。模型用途来自 `spawnable_roles`，优先使用 `when_to_use`，缺失时使用描述。

## 真实模型选角复验

2026 年 12 月 20 日，`codex/gpt-6.3-astra` 在 `0a3e7ee91f` 首测显式命中 4/7，整轮 38.08 秒。`default`、`researcher`、`verify` 均省略 `agent_type`，实际创建 `default`。七题工具状态均成功。默认角色即使碰巧正确，省略参数也计为未命中。

更新生产工具说明和可选角色契约后，用同一回环服务及原合成题连续启动三轮，每题独立网关和临时身份。三轮各 7/7，整轮分别为 38.78、39.15、38.77 秒。每题均只有一次选角请求，模型 `agent_type` 和实际创建角色均为首列，工具状态均为两条 `succeeded`。下表为模型 HTTP 往返秒数，21 次中位数 3.61 秒。整轮还包括网关启停和派发，复验期间并行编译 Core，耗时不用于推断性能变化。

| 角色 | 第一轮 | 第二轮 | 第三轮 |
| --- | ---: | ---: | ---: |
| default | 3.47 | 2.82 | 2.78 |
| coder | 3.48 | 3.92 | 4.02 |
| explore | 3.89 | 3.61 | 3.25 |
| researcher | 3.73 | 3.57 | 3.42 |
| plan | 4.37 | 4.40 | 4.36 |
| verify | 3.35 | 3.45 | 4.16 |
| loop-auditor | 3.79 | 3.77 | 3.42 |

真实模型只收到合成委派请求和生产 `subagent` 工具定义。真实服务执行派发并创建子会话，子执行回复由夹具控制。每轮 `result.json` 留存 `model_inputs`、`request_seconds`、`actual`、`status`，`tool-0.json` 至 `tool-6.json` 留存所发工具定义。未测真实子执行质量、其他模型或未见任务，重复同一组样本无法保证未来命中率。

### 逐题证据

首测无逐题计时和完整模型输入，表中仅列出当时保存的选角参数。后续轮次完整输入见各自 `result.json`。首次结果来自 `/tmp/aleph-polish.0yE8Th/live1/result.json`，复验来自 `/tmp/aleph-polish.0yE8Th/roles/live{1,2,3}/result.json`。共核对 21 份 `tool-*.json`，单项和批量行的枚举均为上述七项，未包含 `main`。服务 SHA-256 为 `b63a1c159df10d64a7166c2358e067b7ffb4f8bc16747eb722f4ed80ce10fb2a`。

| 轮次 | 预期 | 模型 agent_type | 子会话 | 工具状态 | 请求秒数 |
| --- | --- | --- | --- | --- | ---: |
| 首测 | default | 省略 | default | succeeded, succeeded | 未记录 |
| 首测 | coder | coder | coder | succeeded, succeeded | 未记录 |
| 首测 | explore | explore | explore | succeeded, succeeded | 未记录 |
| 首测 | researcher | 省略 | default | succeeded, succeeded | 未记录 |
| 首测 | plan | plan | plan | succeeded, succeeded | 未记录 |
| 首测 | verify | 省略 | default | succeeded, succeeded | 未记录 |
| 首测 | loop-auditor | loop-auditor | loop-auditor | succeeded, succeeded | 未记录 |
| 1 | default | default | default | succeeded, succeeded | 3.470 |
| 1 | coder | coder | coder | succeeded, succeeded | 3.484 |
| 1 | explore | explore | explore | succeeded, succeeded | 3.893 |
| 1 | researcher | researcher | researcher | succeeded, succeeded | 3.734 |
| 1 | plan | plan | plan | succeeded, succeeded | 4.374 |
| 1 | verify | verify | verify | succeeded, succeeded | 3.352 |
| 1 | loop-auditor | loop-auditor | loop-auditor | succeeded, succeeded | 3.787 |
| 2 | default | default | default | succeeded, succeeded | 2.824 |
| 2 | coder | coder | coder | succeeded, succeeded | 3.919 |
| 2 | explore | explore | explore | succeeded, succeeded | 3.610 |
| 2 | researcher | researcher | researcher | succeeded, succeeded | 3.572 |
| 2 | plan | plan | plan | succeeded, succeeded | 4.398 |
| 2 | verify | verify | verify | succeeded, succeeded | 3.446 |
| 2 | loop-auditor | loop-auditor | loop-auditor | succeeded, succeeded | 3.769 |
| 3 | default | default | default | succeeded, succeeded | 2.784 |
| 3 | coder | coder | coder | succeeded, succeeded | 4.021 |
| 3 | explore | explore | explore | succeeded, succeeded | 3.249 |
| 3 | researcher | researcher | researcher | succeeded, succeeded | 3.416 |
| 3 | plan | plan | plan | succeeded, succeeded | 4.356 |
| 3 | verify | verify | verify | succeeded, succeeded | 4.161 |
| 3 | loop-auditor | loop-auditor | loop-auditor | succeeded, succeeded | 3.416 |

### 复现与回归

下列 `D` 应使用新目录，原始日志与数据保留在 `/tmp/aleph-polish.0yE8Th/roles`。首次失败见 `red.log`，新增断言在旧实现因缺少角色枚举而失败，0 通过、1 失败。`build.log` 记录新服务构建通过。三个 `live*.exit` 均为 0。题目、请求内容及评分未改，未筛选重试。

```bash
source /tmp/aleph16/env
export D=$(mktemp -d /tmp/aleph-polish.0yE8Th/roles.XXXXXX)
export CARGO_BUILD_JOBS=4 RUST_TEST_THREADS=4 RUST_MIN_STACK=16777216
export ALEPH_QA_LIVE_PORT=13427 ALEPH_QA_LIVE_MODEL=codex/gpt-6.3-astra
cargo test --locked -p alephcore --lib -- role_catalog_matches_dispatch_in_project_errors_and_schema
cargo build --locked --bin aleph-server
for i in 1 2 3; do
  python3 qa/team_coordination/collaboration.py --server "$server" --out "$D/live$i" --mode live
done
cargo test --locked -p alephcore --lib -- agents::subagent_tool:: agents::registry:: role_catalog_matches_dispatch the_agent_catalog_is_rendered catalog_description_bytes_ratchet non_catalog_tool_schema_bytes_ratchet
python3 -m unittest discover -s qa/team_coordination -p test_collaboration.py
rustfmt --edition 2021 --check src/agents/subagent_tool/{loop_tool,tests}.rs src/agents/registry.rs
git diff --check
```

独立兼容性实测在受控夹具发送前删除 `agent_type` 键，实际子会话为 `default`，工具两条 `succeeded`，不计入模型选角。命令为 `PYTHONPATH=qa/team_coordination python3 /tmp/aleph-polish.0yE8Th/roles/fallback.py "$server"`，证据为 `roles/omitted/result.json`。另用 `python3 /tmp/aleph-polish.0yE8Th/roles/verify.py` 对照原题和模型输入，复核三轮无重复选角请求。Python 验收测试 3 项通过，Rust 格式和差异空白检查通过。

`core.log` 中 159 项通过，0 项失败，22,308 项未选中。覆盖项目角色、插件可见范围、批量、角色权限、目录和工具字节预算。`target/debug/deps/alephcore-8d54c858d330ebbd non_catalog_tool_schema_bytes_ratchet catalog_description_bytes_ratchet --nocapture` 在红绿两个测试构建上的 `red-budget.log` 与 `green-budget.log` 显示，工具说明总量从 117,874 降至 117,492 字节，非目录工具参数定义从 7,508 降至 7,122 字节。未调整上限，动态自定义角色会改变实际大小。构建仍有既有未使用导入和链接器 `__eh_frame` 警告。
