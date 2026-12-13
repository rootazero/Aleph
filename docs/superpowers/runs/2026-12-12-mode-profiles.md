# 执行模式验收 / Mode profile verification

2026-12-12–13 · Windows 11 10.0.28000 · `feature/auto-mode` · [设计 / Design](../specs/2026-12-12-mode-profiles-design.md) · [模式契约 / Contract](../../reference/MODE_SYSTEM.md) · [逐轮数据 / Per-turn data](2026-12-12-mode-profiles.csv)

两版都已有默认 Auto。此次变动集中在任务模式、恢复、工具呈现及模式声明的一致性。同路径测量未达到百倍加速或代码减半。 / Both revisions already default to Auto. The change aligns task selection, recovery, tool presentation and profile declarations. Neither the 100× latency goal nor the 50% size goal was met.

## 环境与样本 / Environment and samples

| 版本 / Revision | Git | `aleph-server.exe` SHA-256 |
|---|---|---|
| 基线 / Before | `ef5a27fed3` | `688fef537f7b4f901e24b88dac2e5e259f4f66c58a63fff6fec110bbbe11f568` |
| 候选 / After | `880f195464`（仅测试随后调整 / test-only edits after build） | `1d075dcbfc0b72bc81f6b2d7fc84a59ca8bc5365c02f4c89a54a8eab1e20ebce` |

构建树 / Build tree `397f683af4625b303b7665688e91903834825890`. Rust/Cargo 1.99.1, dev, debug=0, incremental=0, Python 3.14.7, websockets 17.4. [Benchmark](../../../qa/mode_profiles_bench.py) SHA-256 `56b02a8c6e67255923023ecf48d7f48390c83f96fc1476df7db645c973a15a13`. 两组 `summary.json` 的九个夹具哈希一致。构建时曾跨工作树复用旧版协议缓存，重新编译 `aleph-protocol` 后构建成功。复测请分开目标目录。 / All nine fixture hashes matched. An initial build reused a stale protocol artifact across worktrees. Rebuilding `aleph-protocol` resolved the error. Use separate target directories for replication.

本机通过 Web v1 TLS 回环连接实际 Core，使用本地脚本模型。先基线再候选，各预热一次，五次正式运行各使用新目录，每次 8 轮。首响应从请求开始计至首个流式内容块。路由耗时取 Core 记录。独立的取消和超时测试未计入分布。 / Real Core, TLS loopback and a scripted provider. Baseline then candidate, each with one excluded warmup and five fresh eight-turn runs. First response measures request to first content chunk. Routing time comes from Core. Forced interrupts were separate. The measurements do not establish production model latency or statistical significance.

## 结果 / Results

| 指标 / Metric | 基线 / Before | 候选 / After | 基线 ÷ 候选 / Before ÷ after |
|---|---:|---:|---:|
| 路由中位数 / Routing median, ms (30) | 10 | 9.5 | 1.053× |
| 路由 / Routing p95, ms | 17 | 12 | 1.417× |
| Auto 首响应中位数 / Auto first median, ms (30) | 190.50 | 192.54 | 0.989× |
| Auto 首响应 / Auto first p95, ms | 286.59 | 302.98 | 0.946× |
| 全部首响应中位数 / All first median, ms (40) | 187.255 | 183.345 | 1.021× |
| 全部首响应 / All first p95, ms | 281.48 | 275.64 | 1.021× |

| 计数与大小 / Counts and sizes | 基线 / Before | 候选 / After |
|---|---:|---:|
| 正式运行失败 / Failed measured runs | 0/5 | 0/5 |
| Auto 路由调用 / Calls per eligible turns | 30/30 | 30/30 |
| 手动路由调用 / Calls per fixed turns | 0/10 | 0/10 |
| 注入无效回答后回到 Chat / Forced invalid replies → Chat | 5/30 | 5/30 |
| 执行提示总字节 / Execution prompt bytes (40) | 431,645 | 426,885 |
| 路由提示总字节 / Routing prompt bytes (30) | 22,945 | 22,945 |
| 工具定义总字节 / Tool schema bytes (40) | 6,425,425 | 6,425,425 |
| 变更的 Rust 生产文件 / Changed Rust production lines | 25,202 | 25,556 (1.014×) |
| Core 与协议生产行 / Core and protocol lines | 558,120 | 558,474 (1.00063×) |

p95 取最近秩。字节统计使用 JSON 序列化，提示含系统消息与对话。每组刻意注入一次无效回答，16.67% 仅描述本夹具。规模比取候选除以基线。[计数脚本](../../../qa/mode_profiles_size.py) 两侧都限定 `src` 和 `shared/protocol/src`，排除空行、注释、测试、夹具和生成目录。 / Nearest-rank p95. Prompt bytes include serialized system and message fields. One injected invalid response per run explains the 16.67% fallback rate. Size ratios use after divided by before. The parser excludes blanks, comments, test items, fixtures and generated directories on both sides. It measures Rust in the two specified roots only.

[32 个标注请求](../../../qa/auto_mode_cases.jsonl) 以 `jev-latest` 独立评测一次，去除 `expected` 后按四种公开用途选择，32/32 一致。两版用途相同。实际部署模型的正确率、费用和 token 数未测。 / A separate `jev-latest` choice evaluation matched 32/32 labels using the four unchanged descriptions, with `expected` withheld. It used the primary requested outcome and recent context for follow-ups. Deployed-model accuracy, cost and token usage remain unmeasured.

## 行为回归 / Behavior checks

两版取消后均为零次执行，超时后均用 Chat 执行一次。两名配对客户端各版都产生三对重叠的 Auto 路由与四对重叠的执行，按会话核对上下文、模式与历史。Windows 运行桌面回放时基线直接返回 `Desktop IPC is unavailable on this platform`，与 [Unix 平台限制](../../../shared/client/src/local_ipc.rs) 一致。此次未覆盖 Unix Desktop IPC 与 Web 同时在线。 / Both servers executed zero times after cancellation and once in Chat after timeout. Two paired Web clients exercised three overlapping route pairs and four execution pairs on each server. Context, modes and history were session-specific. The Windows run covers Web only. Unix Desktop IPC plus Web was not exercised.

[定时任务回放](../../../qa/mode_profiles_cron.py) 通过真实 Gateway 观察模型收到的执行提示。基线未声明时为 Work。候选依次观察到 Chat（省略）、Work（修改后重命名）、Design（再次修改）、Chat（清空），均未调用路由。`auto`、未知 ID 和数字错误均返回 `-32602`，旧值保留。一次本地 HTTP 夹具在 `message_stop` 后写入结束块时收到 WinError 10053。四条任务记录均为 `ok`，模式和调用次数断言全部通过。 / Cron used Work by default on the baseline. The candidate ran Chat → Work → Design → Chat after edits and clearing, with zero classifications. Invalid updates preserved the saved value. A fixture socket closed while writing the final HTTP chunk after the stop event. All four runs recorded success and passed the provider checks.

## 自动化验证 / Automated checks

| 范围 / Scope | 结果 / Result |
|---|---|
| Rust Core | 1,047 通过 / passed, 0 failed, 1,304 filtered in the focused binary |
| 协议、定时集成、TUI / Protocol, cron integration, TUI | 3 + 1 + 38 passed |
| Panel | 7 picker + 16 App cases passed |
| Python | 4 IPC + 5 benchmark cases passed |

Windows 单体测试链接前，编译器占用约 27 GB 提交内存，剩余不足 2 GB 时终止旧验证进程。在临时副本保留生产代码和测试助手，通过条件编译排除 19,825 个无关测试函数，再按下面的名称筛选。用 128 MiB 测试线程栈重跑，解决定时任务用例在较小栈上溢出的问题。完整源码通过 `cargo check --locked -p alephcore --tests`，能力连线审计通过。 / The initial monolithic test build was stopped under memory pressure. The disposable checkout disabled 19,825 unrelated test functions with conditional compilation, keeping production code and helpers. The filters below ran with a 128 MiB test thread stack after a smaller stack overflowed in the cron case. The unfiltered source check and capability wiring audit both passed. This is a targeted test run.

独立审阅后补齐迟到输入恢复、Code 专属工具准入和工作流导入字面量的回归。基线两项斜杠命令检查漏掉新队列入口和互斥分支。另一个测试单独执行时缺少会话服务，先运行定时任务会掩盖这一点。候选测试自己初始化服务，独立进程复跑由失败变为通过。 / Independent review led to regression coverage for late steering, Code-only tool admission and workflow literals. Two baseline source checks missed queue variants and mutually exclusive model-pin paths. A third test depended on the preceding cron test to install its session service. The candidate installs its own service and passed in a fresh process.

## 复现 / Reproduction

在两个工作树分别构建，用候选版的脚本测两个服务器。设置 `BEFORE`、`AFTER` 为各自服务器绝对路径，`OUT` 为尚未使用的输出目录。 / Build each revision in its own worktree. Run the candidate scripts for both absolute server paths with a fresh `OUT` directory.

```bash
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=1
cargo build --locked -p alephcore --bin aleph-server
export PYTHONUTF8=1
for variant in BEFORE AFTER; do
  python qa/mode_profiles_bench.py "${!variant}" "$OUT/$variant" --web
  python qa/auto_mode_gateway.py "${!variant}" "$OUT/$variant-interrupt" --web --interrupts
  python qa/auto_mode_dual.py "${!variant}" "$OUT/$variant-dual" --web
done
python qa/mode_profiles_cron.py "$BEFORE" "$OUT/cron-before" --legacy
python qa/mode_profiles_cron.py "$AFTER" "$OUT/cron-after"
# Requires tree-sitter 0.25.2 and tree-sitter-rust 0.24.2.
python qa/mode_profiles_size.py ef5a27fed3 HEAD

git diff --check ef5a27fed3
python scripts/capability_wiring_audit.py
python -m unittest discover -s qa -p test_auto_mode_ipc.py
python -m unittest discover -s qa -p test_mode_profiles_bench.py
nsh test interfaces/panel/modules/chat/sessionModes.test.ts
nsh test interfaces/panel/App.test.tsx --filter mode
cargo check --locked -p alephcore --tests
cargo test --locked -p aleph-protocol --lib cron
cargo test --locked -p aleph-tui --lib mode
cargo test --locked -p alephcore --features test-helpers --test cron_probe cron_rejects_unavailable_mode_before_mutating_job
export RUST_MIN_STACK=134217728
cargo test --locked -p alephcore --lib -- --test-threads=1 \
  session_mode capability::mode operating_envelope turn_mode slash_command teams::run_mode \
  subagent_spawner resume_coordinator tasks::cron handlers::cron cron_manage workflow:: \
  tasks::coordination teams::dispatcher task_manage team::delegate looping:: continuation_request \
  native_loop_batch session_snapshot set_mode_tool task_mode_preserves_member_grants \
  the_open_batch_is_in_the_log canonical_code_worker_keeps steering_rescue \
  gateway::handlers::chat::tests::mode workflow_tool execution_mode build_run_request_rejects_explicit_team_mode
```
