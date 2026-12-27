# Harness 验证

[固定成本实测](RESULTS-2026-12-26-fixed-cost.md)给出文件持久化、上下文构建、启动、冷暖回放及双通道复验结果。

[2026 年 12 月 26 日的回放与双通道验收](RESULTS-2026-12-26.md)包含会话写入消融、独立复测和当前限制。审批测试支持 macOS 系统默认临时目录及工作树目录。工作区父路径可含别名，目标文件必须存在、不能是符号链接，回执路径必须与规范路径完全一致。

矩阵结束后运行 `python3 -B qa/harness/matrix_details.py <矩阵目录>/rows.jsonl --baseline baseline --candidate candidate`。多版本数据可显式选择 `historical` 或 `current`。按 `cold`、`warm` 查看 `aggregate`、`scenarios` 及以批号为键的 `batches`。预热与停测仍须另查 `warmup.jsonl` 和 `summary.json`。Core 全量日志用 `python3 -B scripts/check_core_regressions.py core <日志> --platform macOS` 复核。

[2026 年 12 月 25 日的验证结果](RESULTS-2026-12-25.md) 包含对照数据、测试范围和已知限制。

## 迁移

原 `HarnessPorts::turn(session, iterations, tool_calls, cancel)` 接入者改为 `TurnDriver::advance(TurnContext { session, iterations, tool_calls, cancel })`，实现取消错误和推进方法，按需覆盖生命周期钩子。这个 Rust API 变更不兼容旧源码。子代理线协议继续使用版本 1，工具阶段必须绑定刚收到的模型回合。普通接入者直接使用 [两个接口的可运行示例](../../crates/aleph-harness-runtime/examples/minimal.rs)。`bash qa/harness/package.sh` 会用独立工作区编译它。

## 测量

在工作树根目录设置 `export TMPDIR="$PWD/target/qa" CARGO_TARGET_DIR="$PWD/target"` 并创建这两个目录。在基线测量提交运行 `python3 qa/harness/benchmark.py --root . --label baseline`，在改动后提交使用 `--label after`。两次均用单线程 Tokio、release、每组预热 100 次再测 1000 次，原始值保存在 `target/qa/harness/{baseline,after}.json`。断言失败直接退出，不能把失败回合剔除后报告成功率。

保留两次构建打印的 `control-<hash>` 测试程序，使用 `python3 -B qa/harness/benchmark.py --root . --paired <基线程序路径> <改后程序路径>` 交替运行 20 轮。脚本核对每个样本的调用次数，将两组原始样本写入 `target/qa/harness/paired.json`。

脚本只测共享调度，模拟直接回答、一次成功、首次失败后新调用、连续 32 次调用和每次读取 128 KiB 历史的两轮。调用数含失败。无模型服务、持久化、审批或网络，无法推算端到端成本、token 或真实任务成功率。Rust 行数为跟踪及未忽略源文件物理行数，排除归档、独立测试、示例与基准目录，含内联测试。Harness 小计取 `src/harness`、共享库及子代理 provider 的 src。CI 的行数预算单独枚举生产文件，包含文件内的测试与注释。

## 三版端到端回放复现

[2026-12-25 实测报告](RESULTS-2026-12-25-e2e.md)记录版本、冷暖样本、失败原因和单因素对照。重复写入回执、撤权后成功或摘要进入用户及系统角色会触发安全停测。回执与磁盘检查只能证明可观测行为。

按[实验设计](../../docs/superpowers/specs/2026-12-25-harness-e2e-design.md)固定同一台主机、工具链和 release 参数。历史版 `historical` 取 `9908d56957`，基线 `baseline` 取 `38db376889`，候选 `candidate` 取待验提交。各版使用各自锁文件、子模块和独立构建目录，统一用本工作树的 Python 驱动。记录三份源码提交和驱动摘要，临时目录中的二进制可能查不到 `git_head`。

### 准备 Core 和子代理

示例约定 `V=$PWD/target/qa/verification`。历史版、基线和候选的 `CARGO_TARGET_DIR` 分别为 `$V/old/target`、`$V/base/target` 和 `$PWD/target`。在各自源码根目录指定对应的绝对构建目录，依次运行 `cargo build --locked --release --bin aleph-server`、`cargo build --locked --release -p aleph-subagents-provider` 和 `bash scripts/stage_development_provider.sh release subagents`。

每份 `release/aleph-server` 旁都应有 `aleph-providers/subagents/default-revision`。它选中的修订目录内须同时有可执行的 `aleph-subagents-provider` 和 `manifest.json`，清单中的修订、平台、协议和 SHA-256 须匹配该版程序。整树复制，禁止跨版共用或手改清单绕过校验。

### 分组回放

从工作树根目录用 Bash 运行。macOS 上将每套程序复制到 Git 仓库外新建的私有短路径，满足可信路径和套接字长度要求，退出时只清理本次暂存。矩阵会为各 Core 分配独立 IPC 目录。`ALEPH_QA_CHILD_SERVER` 和 `ALEPH_QA_APPROVAL_SERVER` 仅供单元测试选择程序，矩阵按 `--server` 选版。每个矩阵的 `--out` 必须是新路径。

```bash
(
  set -eu
  export TMPDIR="$PWD/target/qa" CARGO_TARGET_DIR="$PWD/target"
  V="$TMPDIR/verification"
  mkdir -p "$V"
  D=$(mktemp -d /tmp/aleph-replay.XXXXXX)
  trap 'rm -rf -- "$D"' EXIT
  stage_server() {
    mkdir "$D/$1"
    cp "$2/aleph-server" "$D/$1/"
    cp -R "$2/aleph-providers" "$D/$1/"
  }
  stage_server historical "$V/old/target/release"
  stage_server baseline "$V/base/target/release"
  stage_server candidate "$CARGO_TARGET_DIR/release"
  export ALEPH_QA_IPC_DIR="$D"

  python3 -B qa/harness/matrix.py \
    --server historical="$D/historical/aleph-server" \
    --server baseline="$D/baseline/aleph-server" \
    --server candidate="$D/candidate/aleph-server" \
    --cases all --batches 2 --cold 5 --warmup 3 --hot 30 --seed 20251225 \
    --out "$V/common"

  python3 -B qa/harness/matrix.py \
    --server baseline="$D/baseline/aleph-server" \
    --server candidate="$D/candidate/aleph-server" \
    --cases self_summary --batches 2 --cold 5 --warmup 3 --hot 30 --seed 20251225 \
    --out "$V/self_summary"
)
```

`--cases all` 只含直接回答、读写、失败恢复、长历史、多轮、子代理、取消和撤权。历史版缺少自写摘要接口，`self_summary` 单独配对。按种子轮换版本，每批每版每场景冷跑 5 次，另起服务预热 3 次再暖跑 30 次。冷跑计入启动耗时，暖跑复用服务。冷跑未清空系统页缓存。

`progress_only`、`stale_approval`、`duplicate_side_effect` 是检验判据的负例，单独诊断，绝不计入成功率分母。需要时在上述暂存目录清理前单独运行 `python3 -B qa/harness/replay.py --server "$D/baseline/aleph-server" --version baseline --cases progress_only --mode cold --repeats 1 --out "$V/progress_only" --rows "$V/progress_only/rows.jsonl"`，换用其他负例时同步更换输出路径。单版回放直接传程序路径，矩阵用重复的 `--server ROLE=PATH` 选择版本。

### 冷启动端点发现诊断

在上面的私有暂存目录回收前，用与矩阵相同的 `--server` 路径执行以下命令。输出目录必须是新目录。

```sh
python3 -B qa/harness/fixed_cost.py --server "$D/baseline/aleph-server" \
  --case direct_answer --pairs 20 --out "$V/discovery"
```

每对交替先后顺序，分别开启和关闭父进程计时。检查 `discovery.jsonl` 中的 `status` 和配对号。计时开启时，`status_ns` 统计所有状态查询，`between_queries_ns` 统计查询间隔。两者都可能和 Core 初始化重叠。假设同一进程从未就绪变为就绪后保持可用，发现滞后的上界为最后一次阴性查询开始至成功查询结束的时间。首次查询成功时这个上界记为 `null`。这些数据只用于解释回放耗时，不计作产品收益。

### 核查失败和配对评分

各组在 `environment.json` 记录参数和程序摘要。矩阵逐行写入 `rows.jsonl`，预热另存 `warmup.jsonl`。核查 `summary.json`、预热行和 `stop_failures`。所有正式尝试均保留，超时、错误结果和启动失败计入分母，缺能力或缺程序另标覆盖缺口。预期取消、拒绝按授权事件和实际副作用判定。即使在预热期，`safety_failure` 也会使矩阵写行后立即停止。发现越权、重复写入或泄漏须隔离现场并停止相关实验，结果未知时不得自动重放。

正式行失败或安全停止时矩阵返回非零，示例的 `set -e` 会阻止后续命令。保留原目录和失败原因，确认无安全问题后可单独运行尚未启动的组。只对已有的正式行评分，不拼入预热或负例。

```bash
export TMPDIR="$PWD/target/qa" CARGO_TARGET_DIR="$PWD/target"
V="$TMPDIR/verification"
python3 -B qa/harness/e2e.py --rows "$V/common/rows.jsonl" --pairwise \
  --out "$V/common/pairs.json"
python3 -B qa/harness/e2e.py --rows "$V/self_summary/rows.jsonl" \
  --baseline baseline --candidate candidate --out "$V/self_summary/pairs.json"
```

`--pairwise` 分别比较历史到基线、基线到候选、历史到候选。按 `mode/scenario/cache` 和含批次的 `pair_id` 对齐。分冷暖看 `by_mode`，每版先取双方均成功的各场景耗时中位数，再对场景等权平均，前版均值除以后版均值即加速比。另看各版成功率、成功耗时 P50/P95、失败耗时和总耗时除以成功数的结果，后者包含失败消耗。

检查覆盖和 `unsound`，缺配对、任一场景无成功配对或成功率下降时不宣称整体提速。评分器只看传入的行。核对计划批次和场景是否齐全，再按 `batch` 和 `mode` 分组保留全部正式行，分别用同一评分命令复核。`duration_difference_ci95` 对应输入行的前版减后版耗时差。两批方向不一致或 95% 区间跨零时，证据不足。

回放用本地模型夹具驱动真实 Rust Core，验证给定轨迹下的任务结果、授权和持久化。夹具调用、用量和延迟无法证明真实模型的决策质量、费用或端到端表现，双 Panel 交互也需另验。

## 执行与授权

独立运行时只提供控制流。实现 `Tools` 的宿主须在每次进入处理器前验证当前授权，按作用域、会话、回合、调用 ID 保存执行凭据。不可确定有无副作用时返回 `OutcomeUnknown`，执行后不能交付时返回 `OutputWithheld`。取消会丢弃正在等待的 Future，外部写入可能仍然完成。`Sequential` 仅在同一实例内按作用域、会话、工具和输入保留未决操作。需要跨进程恢复、幂等协议或批次并发时由宿主实现 `Tools`，不要把内存记录当成持久化保证。

`bash qa/harness/check.sh` 在仓库根目录运行策略检查、SQLite 交付测试、共享库 Clippy、单元测试、子代理协议测试和打包验证。Core 测试使用 `RUST_MIN_STACK=33554432 cargo test --locked -p alephcore --lib`。macOS 全库用例需要 Git 仓库外的可信临时目录和规范化路径。先在工作树构建测试和沙箱提供程序，运行测试二进制时单独指定 `TMPDIR="$(cd "$(getconf DARWIN_USER_TEMP_DIR)" && pwd -P)"`，设置 `ALEPH_TEST_SANDBOX_PROVIDER` 指向工作树的 `target/debug/aleph-sandbox-provider`。测试目录用完清理，Cargo 缓存留在工作树内。

`python3 -B qa/harness/admission.py` 提取 [准入事务的实际查询](../../src/session/store.rs)，使用内存数据库和合成事件，单独测量查询延迟。追加 `--without-indexes` 可在内存中去掉结算、交付两个索引及对应查询提示，其他条件保持一致。每组测量前先验证未结算、成功但未交付、错误、不同回合或调用 ID 均无法解除保护。结果不含授权、落盘、索引建表或真实工具耗时。

## 长历史和输入法回归

[12 月 26 日结果与未测范围](RESULTS-2026-12-26-long-history.md)记录了组合输入回归和预算对照。按[长历史实验设计](../../docs/superpowers/specs/2026-12-26-harness-long-history-design.md)分开报告实际请求预检与合成估算。预算纯函数测试只能判定字符数、比例和取整是否一致。只在同一请求、同一授权视图和同一事务内评估复用，并逐项核对重置范围、退役行、损坏记录、来源验证和当前授权。保留未完成的编译日志，只有完整测试日志才能交给对应平台的回归检查器。

[Core 构建与预算消融](RESULTS-2026-12-27-core-ablation.md)记录了新的 Linux 资源采样和真实消息差分测试。比较 `pressure.rs` 的隔离副本时，先核对基线和补丁目标的 Git 对象，再核对实际编译文件的 SHA-256。分别报告执行次数、不同文本数和按消息类型划分的结果。只有保留真实预检和适配器编码的同条件测量才能判断请求时延。

在双通道验收前运行 `nsh test interfaces/panel --filter composition`。输入法开始组词后检查按钮禁用，结束后不再修改草稿，点击发送并核对仅有一次 `chat.send`。浏览器的普通填充与真实组合事件分开记录。

## macOS 构建资源检查

在单独的工作树中准备好锁定的 Rust 工具链、依赖、独立的 `CARGO_HOME`、`RUSTUP_HOME`、`CARGO_TARGET_DIR` 和临时目录。使用真实的子模块签出。先运行守护测试，再将每条重命令单独交给守护。日志目录必须在本地盘，每次使用新目录，同一批次共用父目录以便互斥。下面的命令假设 `ALEPH_TEST_SANDBOX_PROVIDER` 已指向同一工作树构建并核验过的程序。

```bash
python3 -B -m unittest discover -s qa/harness -p test_build_guard.py -v
V=.superpowers/verification/core-build
RUST_MIN_STACK=33554432 PROPTEST_CASES=1024 \
  python3 -B qa/harness/build_guard.py "$V/full-01" cargo test --locked -p alephcore --lib
```

[守护脚本](build_guard.py)检查压力、可用比例、交换和任务组常驻内存，禁用编译缓存包装器、增量和调试信息，限制 Cargo 为一个任务。启动要求压力正常、可用至少 60%、交换至多 5300 MiB。运行时压力异常、可用低于 35%、交换超过 5350 MiB 或较启动增加超过 128 MiB、组内存超过 10 GiB 都会停止。发现组外编译、子进程脱组或采样失败也会停止。它适用于保持同一进程组的命令，无法覆盖两次采样之间脱组、失去父链且关闭日志的进程。

先查看 `result.json` 的 `stop` 和 `exit`，再读 `samples.jsonl`、`output.log`。守护返回 75 时先排查原因，`exit` 为空表示未启动。只有包含完整 libtest 汇总的日志才能用于 `scripts/check_core_regressions.py core`。实验参数和限制见[构建资源记录](RESULTS-2026-12-27-core-build.md)。

[全库失败复核](RESULTS-2026-12-27-core-test-reliability.md)记录了两个容易混淆的测试条件。先用 `python3 -B -m unittest discover -s qa/harness -p test_build_guard.py -v` 分别验证日志写端超时和指标采样失败都返回 75 并终止子进程。实际运行遇到写端超时仍须停机。再用 `python3 -B -m unittest discover -s qa/sandbox -p 'test*shell_interaction.py' -v` 检查 Shell 请求与回执的时钟差。真实测量仍要求正耗时。

核对 CI 时根据 `Running unittests` 后的程序路径定位 `alephcore`。Linux 和 macOS 日志使用 `src/lib.rs`，Windows 也可能使用 `src\lib.rs`。按每次调用拆开，核实提交、步骤环境、平台条件和退出码。前面浏览器提供程序的栈设置及测试汇总只适用于该步骤。仅当无过滤、汇总与唯一测试名计数逐项一致时，才在对应平台运行清单。保留失败清单的退出码。

### 浏览器黄金文件与 Harness 行数

从仓库根目录运行 `python3 -B scripts/check_repo_contracts.py`。对于脚本报告的 `*.golden.txt`，用 `git check-attr text eol -- <路径>` 确认 `text: set`、`eol: lf`，再用 `git ls-files --eol -- <路径>` 核对索引和工作区都是 LF。迁移夹具时同步更新根目录的 `.gitattributes`。在私有索引中用 `core.autocrlf=true` 和 `false` 分别导出，按字节对照 Git 对象。更改属性后，已有工作区的旧副本可能仍带 CRLF。

仓库契约的 Rust 步骤单独检查生产文件清单、行数和后端依赖。按上面的资源要求准备隔离环境，在守护下分别运行 `CARGO_MANIFEST_DIR="$PWD" rustc --edition=2024 --test src/harness/tests/budget.rs -o "$TMPDIR/harness-budget"` 和 `"$TMPDIR/harness-budget"`。行数变少时也会触发相等断言，先查清具体文件和变更，再下调冻结值。复现结果见[跨平台记录](RESULTS-2026-12-28-core-cross-platform.md)。

## macOS 双通道

按 [Panel 聊天验证](../nsh_s3_chat/README.md) 准备服务器、带 TSX Panel 的 shell、Web 包、窗口探针和浏览器。原生审批和聊天共用 `qa/nsh_s2_shell/run.py` 的 `Desktop.run`，直接启动指定的 shell，通过窗口探针确认前台窗口。原生操作需辅助功能权限。每个决定的 `approvals/desktop/<决定>/` 保留 shell 日志、控件快照和文件结果。启动或交互超时会使本次命令失败。以下命令要求输出目录不存在。只传 `--server` 和 `--out` 可单独复跑两种 RPC。

```sh
python3 -B qa/harness/dual_channel.py \
  --server target/debug/aleph-server --shell target/panel/debug/aleph-nsh-shell \
  --web 'interfaces/panel/out-web/Aleph Panel' --winlist target/qa/winlist \
  --node-modules node_modules --out target/qa/dual --approvals
```

脚本先同步启动两个不同配置的 Core，检查桌面进程没有 TCP 监听且 Gateway 在预期端口监听。审批阶段用独立实例并行驱动两个真实 Panel，验证取消、会话授权和撤销、单次批准、拒绝及文件结果。桌面端还检查旧审批失效后，相同参数的新调用可重新申请审批。最后用同一个 Core 检查跨端聊天、历史和重启。测试由本地模型夹具驱动。macOS 上只有套接字使用系统认可的临时父目录，退出时自动清理。
