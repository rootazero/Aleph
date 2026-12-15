# 复测说明 / Reproduction

从本报告所在提交运行 QA。使用 Windows 11、Git Bash、Rust 1.99.1、Python 3.14.7、websockets 17.4、tree-sitter 0.25.2、tree-sitter-rust 0.24.2。保留断言。所有路径选未占用的新目录。在仓库的独立工作树根执行。先用 PowerShell 检查每次构建的余量。实测脚本要求可用物理内存至少 10,000 MiB、提交余量大于 16 GiB，且没有其他 Cargo 或 rustc 进程。该余量是本机实验选择。

Use the QA revision containing this report. Keep Python assertions enabled. Run in a fresh worktree with unused paths. Before each build check available RAM, commit headroom and competing processes. The local automation used the limits above. Serialize builds and replays. The fixture uses an isolated home per server, Web v1 and synthetic requests. Never instrument a real user's traffic.

```powershell
Get-CimInstance Win32_PerfFormattedData_PerfOS_Memory | Format-List AvailableMBytes,CommittedBytes,CommitLimit
Get-Process cargo,rustc -ErrorAction SilentlyContinue
```

```bash
set -eu
export PYTHONUTF8=1 RUST_MIN_STACK=134217728 CARGO_BUILD_JOBS=1 CARGO_INCREMENTAL=0
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
out="$PWD/.superpowers/replay-round2"
mkdir -p "$out"
mkdir "$out/homes"
export TMP="$(cygpath -m "$out/homes")" TEMP="$(cygpath -m "$out/homes")"
for entry in ctl:dc13659a00 a:eec6f2c295 tc:dc13659a00 ta:eec6f2c295; do
  name=${entry%:*}
  git worktree add --detach "../r2-$name" "${entry#*:}"
done
for name in tc ta; do
  git -C "../r2-$name" apply "$PWD/qa/mode_round2/trace-base.patch"
done
git -C ../r2-ta apply "$PWD/qa/mode_round2/trace-candidate.patch"
for name in ctl a tc ta; do
  (cd "../r2-$name" && CARGO_TARGET_DIR="$(cygpath -m "$PWD/target")" cargo build --locked -p alephcore --bin aleph-server)
done
exe=target/debug/aleph-server.exe
for name in ctl a tc ta; do
  mkdir "$out/bin-$name"
  cp "../r2-$name/$exe" "$out/bin-$name/aleph-server.exe"
  declare "$name=$out/bin-$name/aleph-server.exe"
done
sha256sum "$ctl" "$a" "$tc" "$ta"
cd qa
for name in ctl a; do
  python mode_profiles_bench.py "${!name}" "$out/$name-original" --web
  python auto_mode_gateway.py "${!name}" "$out/$name-interrupt" --web --interrupts
  python auto_mode_dual.py "${!name}" "$out/$name-dual" --web
  python mode_profiles_cron.py "${!name}" "$out/$name-cron"
done
run_pairs() {
  local left=$1 right=$2 series=$3 last=$4 i
  shift 4
  for ((i=0; i<=last; i++)); do
    python -X faulthandler -m mode_round2.run "$left" "$right" "$out/$series-$i" --start "$i" --pairs 1 "$@" || {
      test "$i" -gt 0 && test -s "$out/$series-$i/samples.jsonl" || return 1
    }
  done
  python -m mode_round2.report "$out/$series-"*/samples.jsonl > "$out/$series.json"
}
run_pairs "$ctl" "$a" pairs 16
run_pairs "$ctl" "$a" search 42 --search
python -m mode_round2.run "$tc" "$ta" "$out/trace" --start 0 --pairs 10 --sessions 2 --trace
python -m mode_round2.run "$ta" "$ta" "$out/ablation" --start 0 --pairs 17 --reuse
python -m mode_round2.micro ../../r2-ctl "$out/micro"
python -m mode_round2.diagnose "$ctl" "$tc" "$out/diagnostics"
```

先复制各构建的独立二进制，保留 SHA-256。带 `test-helpers` 的 cron 测试会重新链接同名服务器。每个批次运行前后检查哈希，汇总时同一侧跨批次哈希变化会报错。无探针 A 采用 eec6f2c295，f39be4b744 在搜索实现中增加仅测试时启用的计数和让出执行权的同步点，规模和最终回归包含该提交。

Keep a separate binary per build. A cron test with `test-helpers` relinked the server under the same name. The runner checks the hash after each run and aggregation rejects a changed binary on either side across batches. Use eec6f2c295 for A measurements. Size and the final tests include f39be4b744 with test-only synchronization and counting.

启动、握手或计时错误可令命令非零。保留该目录、输出和另一侧样本。确认错误后在新目录继续后续命令。第 0 组预热，奇数组先对照，偶数组先候选。补样指定新编号，例如第 10 组候选缺少路由计时，追加第 18 组保持顺序。汇总可接多个文件。搜索组轮换 0、1、2 次查询的顺序。每轮单独会话，共用该进程。

Keep incomplete groups, errors and both sides. A command can return nonzero. Inspect the failure before running the remaining commands with fresh output directories. Group zero warms up. Odd groups run control first, even groups candidate first. Add new group numbers when expanding. Pass every file to the report. Search runs rotate three fresh sessions in the same process.

~~~bash
# Only repeat the missing orders if needed.
python -m mode_round2.run "$ctl" "$a" "$out/pairs-18" --start 18 --pairs 1
python -m mode_round2.report "$out"/pairs-*/samples.jsonl
python -m mode_round2.run "$ctl" "$a" "$out/search-43" --start 43 --pairs 1 --search
python -m mode_round2.run "$ctl" "$a" "$out/search-44" --start 44 --pairs 1 --search
python -m mode_round2.report "$out"/search-*/samples.jsonl
samples=../docs/superpowers/runs/2026-12-13-mode-performance-and-size
for series in original pairs search trace ablation b-original b-pairs b-cumulative; do
  python -m mode_round2.report "$samples/$series.jsonl.gz" > "$out/$series.json"
done
python -m mode_round2.size f39be4b744
cd ..
python -m unittest discover -s qa -p test_mode_round2.py
python -m unittest discover -s qa -p test_auto_mode_ipc.py
python -m unittest discover -s qa -p test_mode_profiles_bench.py
python scripts/capability_wiring_audit.py
nsh test interfaces/panel/modules/chat/sessionModes.test.ts
nsh test interfaces/panel/App.test.tsx --filter mode
export CARGO_TARGET_DIR="$(cygpath -m "$PWD/target")"
cargo check --locked -p alephcore --tests
cargo test --locked -p aleph-protocol --lib cron
cargo test --locked -p aleph-tui --lib mode
cargo test --locked -p alephcore --features test-helpers --test cron_probe cron_rejects_unavailable_mode_before_mutating_job
cargo test --locked -p alephcore --lib -- --test-threads=1 session_mode capability::mode operating_envelope turn_mode slash_command teams::run_mode subagent_spawner resume_coordinator tasks::cron handlers::cron cron_manage workflow:: tasks::coordination teams::dispatcher task_manage team::delegate looping:: continuation_request native_loop_batch session_snapshot set_mode_tool task_mode_preserves_member_grants the_open_batch_is_in_the_log canonical_code_worker_keeps steering_rescue gateway::handlers::chat::tests::mode workflow_tool execution_mode build_run_request_rejects_explicit_team_mode tool_search tools::scoped::deferred deferred_tools_dropped empty_deferred_set context_estimate budget::pressure turn_permissions turn_memory turn_thinking knob_stamp_tests tools::scoped::tests:: metadata_schema plugin_projection plugin_tool
cargo test --locked -p alephcore --lib -- --test-threads=1 --ignored --exact gateway::execution_engine::run_loop::inner::plugin_projection_probe::plugin_request_projection_probe
git diff --check dc13659a00
~~~

B 仅供复现实验，在单独的工作树应用补丁。增量对照为 A，累计对照为基线。计时失败保留，按需补足 16 个有效配对。 / B is an experiment only. Apply the patch in another worktree. Compare incrementally with A and cumulatively with the baseline. Keep failed runs and add groups to reach 16 complete pairs.

~~~bash
git worktree add --detach ../r2-b eec6f2c295
git -C ../r2-b apply "$PWD/qa/mode_round2/budget-trial.patch"
(cd ../r2-b && CARGO_TARGET_DIR="$(cygpath -m "$PWD/target")" cargo build --locked -p alephcore --bin aleph-server)
mkdir "$out/bin-b"
b="$out/bin-b/aleph-server.exe"
cp "../r2-b/$exe" "$b"
sha256sum "$b"
cd qa
python mode_profiles_bench.py "$b" "$out/b-original" --web
run_pairs "$a" "$b" b-pairs 16
python -m mode_round2.run "$ctl" "$b" "$out/b-cumulative" --start 0 --pairs 17
python auto_mode_gateway.py "$b" "$out/b-interrupt" --web --interrupts
python auto_mode_dual.py "$b" "$out/b-dual" --web
python mode_profiles_cron.py "$b" "$out/b-cron"
cd ..
~~~

`original` 两版各自连续运行，按组号重采样不能控制时间漂移。结论使用交替顺序的 `pairs`。报告的 `group_delta` 是组内两侧分位数之差，`delta` 是合并分位数之差。最近秩 p95，随机种子 1213，以完整进程对为单位有放回抽样 10,000 次，取差值的 2.5% 和 97.5% 分位。保留进程内相关性。不要将原始服务器日志、请求或响应正文加入版本控制。

Use alternating pairs for inference. Sequential original runs cannot control drift. Per-group and pooled differences compare quantiles, candidate minus control. Use nearest-rank p95 and a 95% percentile interval from 10,000 intact process-pair resamples with seed 1213. Keep raw logs and request or response content local.
