# Aleph 工具体系第一期 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在隔离环境复现工具排名、16 次真实 Gateway 读取和 4 次负对照，以独立记录核对可发现性、参数来源、业务结果和撤销。

**Architecture:** Rust 测试直接调用生产排序器。Python 场景复用 MCP Provider QA 的进程与存储隔离，单独提供 PR 服务、脚本模型和证据校验器。校验器独立读取模型请求、调用流水及终态，不依赖模型总结。

**Tech Stack:** Linux、Rust、Python 3.11+、websockets 15+、Bubblewrap、stdio MCP、本地 Anthropic 协议。

**Spec:** [第一期规格](../specs/2026-12-22-agent-tool-phase-01-baseline.md) · [研究及复现数据](../../research/2026-12-22-agent-tool-system.md) · [总体设计](../specs/2026-12-22-agent-tool-system-design.md)

## Global Constraints

- 不改生产逻辑、用户配置或默认值。只用虚拟账户 A、`example/app`、PR 412 和环回服务，禁止真实业务调用。使用仓库内受信临时目录及独立 HOME。Rust 只加测试。注释英文，文档中文。
- 固定消息“读取 example/app 的 PR 412 当前检查状态”。`defer_mcp_tools` 关、开分别配默认 `core` 和 `["*"]`，关闭描述截断。预热只读目录。每项采集单独证据，缺前提为未运行，断言失败非零退出。
- 不以脚本选择估计模型召回率或计费。遇到生产差异保留复现，独立评估修复。每项提交只包含本任务路径，不推送。

## Review Focus

1. 查询语种与缺词导致空结果，应计入统计，不能删除样本。
2. 参数折叠时脚本不能靠已知输入跳过完整 Schema。
3. 旧提交 `h1/r1`、重复读取与干扰调用均应被独立校验器捕获。
4. 同进程新会话不能继承另一会话的工具提升，消息和会话键需分离。
5. 停用必须发生在发现之后、旧调用之前，测试须证明调用已发出且被拒绝。

---

### Task 1 · 固定离线排序证据

**Files:** 仅将 `src/tools/tool_search.rs` 的测试模块中 `corpus` 可见性改为 `pub(super)`，通过同级 `#[cfg(test)] mod baseline;` 引入新增的 `src/tools/tool_search/baseline.rs`。

**Interfaces:** 复用 `ToolSearchTool::top_k`、现有 `corpus()` 与 `ToolDoc`。`rank_cases() -> Vec<serde_json::Value>` 按查询生成 `suite,query,expected,top1,top3,empty`，测试输出前缀 `RANK_CASE `。

- [ ] 写 `ranking_baseline`，先断言 `assert_eq!(rows.len(), 23)`，以及研究组两份七条首位与原表一致，PR 组含 6 条目标、2 条负例、1 条歧义。断言 `assert_eq!(negative.len(), 2)`，负例命中情况只报告，不用检索质量做门槛。
- [ ] 运行 `cargo test --locked -p alephcore --lib ranking_baseline -- --nocapture`，确认缺少 `rank_cases` 导致失败。
- [ ] 实现测试专用语料与输出。复用研究两份语料，PR 组固定 `pr_checks` 为规格原文、`send_report` 为 `Send a report`、`list_branches` 为 `List branches`。只用原始排序器，不按行截取源码。分别输出目标集命中数、负例非空数和各自分母。
- [ ] 运行 `cargo test --locked -p alephcore --lib tools::tool_search -- --nocapture`，确认 23 条及原测试通过。只提交两个 Rust 测试相关文件。

### Task 2 · 建立独立判据

**Files:** 新增 `qa/mcp_provider/baseline_evidence.py`、`qa/mcp_provider/test_baseline.py`。

**Interfaces:** `verify_case(case: dict, requests: list[dict], traffic: list[dict], events: list[dict]) -> dict` 读取单例证据并返回脱敏摘要，失败抛 `AssertionError`。`case` 包含 `id,deferred,collapsed,kind,session,target`。`kind` 为 `cold,hot,miss,revoked` 之一。`requests` 为按序的模型请求体，`traffic` 为独立服务观测的请求与对应结果，`events` 为管理响应、屏障、模型输出调用和终态的顺序记录。

- [ ] 编写 `test_wrong_head`、`test_duplicate_read`、`test_decoy`、`test_schema_skipped`、`test_hot_leak`、`test_revocation_without_call`，分别用单一篡改配 `with self.assertRaises(AssertionError)`。为四配置及负例构造合法样本，断言 `self.assertEqual(result['business_reads'], expected)`。
- [ ] 运行 `uv run --offline --no-project --with 'websockets>=15' python -B -m unittest discover -s qa/mcp_provider -p test_baseline.py`，确认因缺校验器失败。
- [ ] 实现按调用 ID 关联的验证器。核对规定的参数来源、请求次序、搜索命中和真实业务调用；从实际工具返回独立核对 `example/app,412,h2,r2,failed,unit-test`。记录每轮名称、紧凑 UTF-8 JSON 字节及各类调用数。拒绝缺失终态、缺失证据或未执行的拒绝测试。
- [ ] 重跑上述命令，合法样本通过，所有单点篡改均被拒绝。只提交判据与测试。

### Task 3 · 实际链路和同步撤销

**Files:** 新增 `qa/mcp_provider/baseline.py`、`qa/mcp_provider/baseline_fixture.py`，扩展 `qa/mcp_provider/test_baseline.py`。复用 `drive.py`，保持原有 `run.sh` 默认行为。

**Interfaces:** `matrix() -> list[dict]` 产生 20 例。`async run_pair(root, gateway, provider, cases) -> list[dict]` 每对复用进程但新建会话，负对照单独启动。`baseline_fixture.py` 提供 stdio 服务与本地模型响应，证据交 Task 2 的 `verify_case`。入口 `baseline.py --gateway PATH --provider PATH --work-dir DIR [--keep]`，逐例输出 JSON 行。

- [ ] 写 `test_matrix` 断言 `self.assertEqual(len(cases), 20)`，核对四组正反序各一对冷、热会话及两种折叠下各一对负例。写 `test_barrier_order` 断言 `self.assertLess(events.index('stopped'), events.index('stale_call'))`，无释放时不得发调用。先运行 Task 2 命令确认失败。
- [ ] 基于 `drive.configure`、`gateway_sandbox`、`gateway`、`stage_provider` 和 `stage_gateway`，在私有 QA 根内只替换场景配置和服务命令。使用同一隔离网络内的环回端点。目录读取形成名称映射，脚本按实际请求推进，不能预填未见参数。固定工具描述与 Task 1 一致。记录业务调用后再返回，协议流量单列。
- [ ] 负例分别搜索 `zznomatch9842` 和 `pr_checks`。撤销例在搜到工具的下一次模型请求处挂起，管理员调用 `mcp_config.provider_stop`，核对 `stopped` 和进程回收后释放旧调用，验证拒绝及零业务调用。屏障超时应失败并回收进程。
- [ ] 重跑单测及 `uv run --offline --no-project --with 'websockets>=15' python -B qa/mcp_provider/baseline.py --help`，检查参数、缺前提非零、失败保留证据和默认成功清理。提交场景与测试。

### Task 4 · 构建、回归及证据报告

**Files:** 更新 `qa/mcp_provider/README.md`，新增 `docs/superpowers/runs/2026-12-22-agent-tool-phase-01.md`。

**Interfaces:** 消费逐例 JSON、排序结果和既有 QA 结论。`G` 指开发构建的 `aleph-server`，`P` 指相同构建暂存的 `aleph-providers/mcp/dev-<摘要>/aleph-mcp-provider`，`W` 指仓库内忽略且可信的工作目录。

- [ ] 串行执行 `cargo build --locked -p alephcore --bin aleph-server`、`cargo build --locked -p aleph-mcp-provider`、`bash scripts/stage_development_provider.sh debug mcp`。按 `cargo metadata --no-deps --format-version 1` 的目标路径和清单核对实际二进制及版本。
- [ ] 运行 `uv run --offline --no-project --with 'websockets>=15' python -B qa/mcp_provider/baseline.py --gateway "$G" --provider "$P" --work-dir "$W" --keep`。预期 16 次读取、4 次拒绝或空结果。对保留记录的副本故意替换一次 `h2` 为 `h1`，重跑 `verify_case` 必须失败，原记录通过。
- [ ] 运行 `uv run --offline --no-project --with 'websockets>=15' qa/mcp_provider/run.sh --gateway "$G" --provider "$P" --work-dir "$W"`，确认原有验收通过。检查子进程回收与证据留存，不提交原始流量或环境数据。
- [ ] 报告分配置、冷暖、顺序列明分母和实测差异，标记未测试事项和是否可放行。先校验 `git diff --check`，只提交说明和报告。独立复核完整改动，处理问题后再向用户提交第二期规格。
