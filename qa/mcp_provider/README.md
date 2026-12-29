# MCP Provider production QA / MCP Provider 生产验收

The runner drives an existing Linux Gateway build using a staged MCP Provider, an isolated Gateway HOME and store, a real stdio MCP server, and a local Anthropic-protocol fixture. It requires Python 3.11+, `websockets` 15+, Linux procfs with pidfd support, and Bubblewrap. Bubblewrap sets the account home to the disposable directory, masks the installed skill directories, and gives the Gateway a read-only view of the filesystem outside the QA run. The runner copies the supplied artifacts into a private installation and uses the Provider's existing `manifest.json`. The runner has no build step. / Runner 使用已构建的 Linux Gateway、已暂存的 MCP Provider、独立的 Gateway HOME 和存储、真实 stdio MCP Server，以及本地 Anthropic 协议夹具。需要 Python 3.11+、`websockets` 15+、支持 pidfd 的 Linux procfs 和 Bubblewrap。Bubblewrap 将账号主目录指向临时目录，遮蔽已安装的技能目录，并将验收目录之外的文件系统以只读方式提供给 Gateway。Runner 将传入产物复制到私有安装目录，并沿用 Provider 的 `manifest.json`。构建在运行前完成。

For a development build, produce the staged binary and manifest with `scripts/stage_development_provider.sh <debug|release> mcp` in the build checkout. Point `--provider` at the `aleph-mcp-provider` under `aleph-providers/mcp/<revision>/`, beside the manifest. Pick a work directory with trusted ancestors if the default cache path fails the Provider's installation checks. / 开发构建可在构建 checkout 运行 `scripts/stage_development_provider.sh <debug|release> mcp`，再将 `--provider` 指向 `aleph-providers/mcp/<revision>/` 中与 manifest 相邻的可执行文件。若默认缓存目录未通过 Provider 安装信任检查，请选择具有可信上级目录的工作目录。

```sh
uv run --no-project --with 'websockets>=15' qa/mcp_provider/run.sh \
  --gateway /path/to/release/aleph-server \
  --provider /path/to/release/aleph-providers/mcp/REVISION/aleph-mcp-provider \
  --keep
```

`--keep` retains logs and fixture traffic after success. A failed run always keeps its artifacts and prints the directory. JSON lines on stdout record the completed stages and their evidence. / `--keep` 在成功后保留日志及夹具流量。失败时总是保留产物并打印目录。标准输出中的 JSON 行记录已通过的阶段及对应证据。

## PR 检查只读基线

[独立入口](baseline.py)用虚拟账户 A 读取 `example/app` 的 PR 412，模型和 stdio 服务都在本地。依赖同上，开发构建暂存还需要 Node.js。先在同一检出目录串行构建，按 Provider 摘要选择版本，避免误用其他构建留下的 `dev-*`。

### 构建前核对本地检出

先从本地仓库备齐主项目及 `plugins`、`skills` 的完整检出，准备好 Cargo 和 uv 离线缓存，再断开外网，仅保留环回。在仓库根目录用同一 Bash 会话执行以下命令。检查按主项目 `HEAD` 的 gitlink 锁定版本，兼容各自拥有独立 Git 目录的检出。缺失或不匹配时立即停止，在本地补齐后重新构建，避免沿用编译时嵌入空技能目录的旧程序。命令不会自动拉取子模块。

```bash
set -euo pipefail
export CARGO_NET_OFFLINE=true GIT_NO_LAZY_FETCH=1
root=$(pwd -P)
[[ $(git rev-parse --show-toplevel) == "$root" ]]
for name in plugins skills; do
  echo "核对 $name"
  entry=$(git ls-tree HEAD -- "$name")
  read -r mode type expected path <<< "$entry"
  [[ $mode == 160000 && $type == commit && $path == "$name" ]]
  [[ $(git -C "$name" rev-parse --show-toplevel) == "$root/$name" ]]
  [[ $(git -C "$name" rev-parse HEAD) == "$expected" ]]
  changes=$(git -C "$name" status --porcelain -uall)
  [[ -z $changes ]]
  echo "$name $expected"
done
[[ -s plugins/diagnostics/package.json && -s skills/self/SKILL.md ]]

cargo build --locked -p alephcore --bin aleph-server
cargo build --locked -p aleph-mcp-provider
bash scripts/stage_development_provider.sh debug mcp
D="$(cargo metadata --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')/debug"
G="$D/aleph-server"
SHA="$(sha256sum "$D/aleph-mcp-provider" | cut -d' ' -f1)"
P="$D/aleph-providers/mcp/dev-$SHA/aleph-mcp-provider"
W="$PWD/target/qa-live"
mkdir -p -m 700 "$W"
sha256sum "$G" "$P"
cat "$(dirname "$P")/manifest.json"
```

核对清单中的 `revision` 为 `dev-$SHA`、`sha256` 与暂存文件一致。先准备好离线依赖缓存。运行时使用仓库内可信的私有目录、独立 HOME 和仅开放环回的网络环境。`uv --offline` 只限制依赖解析。以下三项可分别执行，基线提前退出时也应独立运行原有回归。

```bash
uv run --offline --no-project --with 'websockets>=15' python -B qa/mcp_provider/baseline.py \
  --gateway "$G" --provider "$P" --work-dir "$W" --keep
uv run --offline --no-project --with 'websockets>=15' qa/mcp_provider/run.sh \
  --gateway "$G" --provider "$P" --work-dir "$W"
cargo test --locked -p alephcore --lib tools::tool_search -- --nocapture
```

基线固定输入，关闭描述截断。`defer_mcp_tools` 关、开分别配默认 `core` 与 `core = ["*"]`。每组只预热目录，再测新进程首轮和同进程新会话，反序重复，共 16 次读取。另在两种 `core` 下各测一次空搜索和停用后的旧调用。脚本只验证协议、参数来源和业务结果，不能估算自主发现率或费用。

标准输出每例一行 JSON。`failed` 或 `not_run` 均导致非零退出，`earlier_failure` 表示前一例失败后未执行。失败或使用 `--keep` 时，标准错误给出 `pr-baseline-*` 目录，失败记录可能只有摘要。

成功目录含 20 份 `pr-NN.json` 和 12 份 `ingress-pr-NN.json`。后者以该进程首例编号命名，记录从解析请求到 Gateway 和模型处理任务退出的全部入口。`seq` 从 1 开始，`summary.first_role`、`first_tools` 描述实际首包，`first_decision` 给出工具决策首包的入口序号。按固定提示和消息结构识别规划、模式选择及标题生成，不把辅助请求分摊给冷、热会话。未知请求、携带工具的辅助请求或缺少工具的决策请求均失败。

逐例 `summary.decision_requests` 只计工具决策请求。重放从脱敏记录核对名称、目标 Schema、调用历史、MCP 结果边界和业务值。`measurements` 中的原始定义和结果字节在现场测量，与进程入口及摘要交叉核对。落盘时省略工具描述、结果附加字段和错误尾文，无法从投影重新计算原始字节数。

成功后将该目录的绝对路径赋给 `E`。以下命令和基线入口共用 `replay_matrix`，检查预期文件、矩阵配置、会话摘要、入口顺序、分类计数和逐例摘要。随后改动首例内存副本的提交值，验证校验器拒绝它，再复核磁盘原件。

```bash
uv run --offline --no-project --with 'websockets>=15' python -B - "$E" <<'PY'
import sys
from pathlib import Path
sys.path.insert(0, str(Path('qa/mcp_provider').resolve()))
from baseline import load_evidence, replay_matrix
from baseline_evidence import verify_case

root = Path(sys.argv[1])
print('通过例数', len(replay_matrix(root)))
first = root / 'pr-01.json'
modified = load_evidence(first)
result = modified[1][-1]['messages'][-1]['content'][0]
result['content'] = result['content'].replace('h2', 'h1', 1)
try:
    verify_case(*modified)
except AssertionError as error:
    if str(error) != 'incorrect model or service PR result':
        raise
else:
    raise SystemExit('wrong head accepted')
print('复核原件通过例数', len(replay_matrix(root)))
PY
```

原有回归只在私有 HOME 中为两个新建的 `qa-vis` 实例设置准入，保持信任校验开启。不要提交原始流量、HOME 或日志。逐轮字节、分母和失败复验见[第一期报告](../../docs/superpowers/runs/2026-12-22-agent-tool-phase-01.md)。

## 单个 PR 委托的跨进程验收

在同一检出上先按上面的步骤核对嵌入内容、构建普通 Gateway 和暂存 Provider。先将普通 Gateway 复制到新的私有目录 `$G0` 指向的文件，再用 `cargo build --locked -p alephcore --bin aleph-server --features pr-delegation-qa` 生成 `$G`。对照 `sha256sum "$G0" "$G" "$P" "$(dirname "$P")/manifest.json"`，核实两个 Gateway 摘要不同、Provider 修订和清单匹配。

运行需要 Linux、bubblewrap、pidfd、Python 3.11 以上和 `websockets>=15`。在仅有 `lo` 的网络命名空间中使用独立的 HOME、ALEPH_HOME、TMPDIR 和技能目录。`$W` 是工作树内尚未创建的私有目录。入口会复制构建产物，隔离每个场景的数据库、配置、测试账号、回环模型、stdio 服务和本地回执进程。只在测试构建中加载测试清单。成功时 `--keep` 保留证据，失败时总是保留并非零退出。

```bash
umask 077
python -B -m unittest discover -s qa/mcp_provider
python -B qa/mcp_provider/delegation.py --gateway "$G" --default-gateway "$G0" \
  --provider "$P" --work-dir "$W" --keep
python -B qa/mcp_provider/delegation.py --work-dir "$W" --replay
python -B qa/mcp_provider/delegation_mutations.py --work-dir "$W" --copy-dir "${W}-copy"
```

`artifacts.json` 保存构建摘要，`summary.json` 列出逐例证据路径和汇总。重放按固定矩阵查找每例的 `home/.aleph/`，独立核对预期阶段、时钟输入、授权对象、尝试、终态、余额和回执。`seal.json` 绑定六份 T8 日志，`live.json` 另绑定场景、实例、控制和进程事件。两份摘要均由同一次运行写入，可发现未重算摘要的改动，无法防止同时改写日志和摘要。运行目录内含本地测试证书、会话和原始日志，禁止发布或提交。

`query` 在同一进程实际等待 60 秒，命中时并行手动直读，再由脚本模型查询脱敏状态。`hour` 的 12 次读取按 UTC 文件时钟每 300 秒一次，间隔间重启同库，保留注册身份。`fixed_ms` 记录各次时钟相对于确认的偏移，`timings_ms` 从发布输入计到取得结果，包含该步重启与屏障。`growth` 是确认后至关闭后任务库及其 WAL 等伴随文件的字节差。分开统计协议、业务、创建、等待、命中和主动查询，不用固定时钟推算真实加速比。每次启动只执行一次，失败立即中止。重放拒绝含 `startup-unavailable` 的旧记录，逐次核对启动前、监听完成和退出事件的实例、序号及进程号。`dual` 检查同一目录的第二个 Gateway 被单实例锁拒绝，首进程退出后才可接管。内部调度锁由任务 7 单独验证。

`candidate` 在发送前终止进程，两次同库重启后仍未发送，下一轮读取新提交 `h3/r3` 才可投递。`downtime` 在首次读取结算后停机，时钟越过截止才重启，检查没有补读或补发。`coexist` 在同一会话先由脚本用户明确设置无关的被动目标和普通循环，再确认委托。创建阶段单计目标和循环的 7 次模型请求。命中后核对原循环实例和迭代数、目标列表和落库内容。第二账户的独立时钟和服务流量位于 `second/`。

反证脚本要求原件仍在实测目录，副本目录须位于其外且尚不存在。脚本先核对汇总，再只复制重放所需的日志和摘要。每次改动一个事实，重算涉及的摘要，要求完整重放按具体原因失败，然后还原副本。它还会移走副本中的一份场景封印并验证整例缺失，最后逐文件复核原件摘要。可用新的副本路径加 `python -B -O` 重复运行。

## Assertions / 断言

- Read migrated server inventory and provider status, pair a member and verify the three management methods reject that role, then open an inbound `/mcp` session and SSE stream while the Provider and fixture remain absent. / 读取迁移后的 Server 清单及 Provider 状态，配对 member 并验证三个管理方法拒绝该角色，再打开入站 `/mcp` 会话和 SSE 流，确认期间没有 Provider 或 stdio 子进程。
- Send two eligible Gateway runs concurrently. Each first model tool snapshot must contain the fixture tool, and the stdio trace must show a single initialization. Require an inbound `tools/list_changed` notification and re-list the exposed tools. / 并发提交两次有权限的 Gateway 运行。两次首个模型工具快照均须包含夹具工具，stdio 记录须只有一次初始化，同时验证入站 `tools/list_changed` 通知并重新读取曝光工具。
- Invoke the Tool, discover Resource and Prompt IDs, then pass those IDs to `mcp_read_resource` and `mcp_get_prompt`. Verify fixture payloads and the received outbound operations. / 调用 Tool，发现 Resource 和 Prompt ID，再将返回的 ID 传给 `mcp_read_resource` 和 `mcp_get_prompt`，验证实际返回的夹具内容与出站操作。
- Start again and let the stdio server request Sampling. Require one Core model call with the configured token cap and no model tools. Send a resource-only change notification and require a fresh Tool, Resource, and Prompt catalog plus the authorized inbound SSE notification. Then hold a dispatched Tool call, kill the verified Provider process group, and require an unknown outcome, exactly one dispatch through recovery, and exit of the old Provider, guardian, and stdio process. / 显式重启后，令 stdio Server 发起 Sampling。验证 Core 只调用一次模型、应用 token 上限且不向模型提供工具。发出仅 Resource 的变更通知，验证 Tool、Resource 和 Prompt 目录整体刷新，并由入站 SSE 通知授权订阅者。随后让夹具收到 Tool 调用后暂停回复，终止已验证身份的 Provider 进程组，并验证结果未知、恢复前后合计仅派发一次，且旧 Provider、guardian 和 stdio 子进程均退出。
- Set `mcp_provider.enabled` to `false` via `config.patch`, check disk persistence, restart the Gateway against the same store, and require admission and dispatch to remain blocked. The inbound route uses `[mcp_server]` throughout. / 经 `config.patch` 将 `mcp_provider.enabled` 设为 `false`，检查配置写盘，再使用同一存储重启 Gateway，验证仍拒绝启动与派发。入站路由始终由 `[mcp_server]` 配置。
- Pass `--replacement-provider` with a distinct staged revision to additionally check live selection, new process ownership, incumbent retirement, and a successful invocation after re-publication. / 传入不同暂存版本的 `--replacement-provider`，额外验证在线切换、新进程归属、旧代际回收和重新发布后的调用结果。

- Boot a separate HOME with a real MCP plugin. Require passive mount and remount, discovery through the operator RPC, withdrawal on disable, one stdio initialization per mount, and complete process cleanup at Gateway shutdown. / 使用独立 HOME 启动真实 MCP 插件，验证挂载和重新挂载保持冷态、经管理 RPC 发起发现、禁用时撤回目录、每次挂载只完成一次 stdio 初始化，以及 Gateway 退出时完整回收进程。
- In one separate Gateway lifetime, follow the global `qa-scope` Tool from its source catalog to the first Harness model request and one authorized MCP session. Set the inbound allowlist at boot. The passive catalog, SSE subscription, and plan turn leave the plugin cold. The first authorized `tools/list` discovers it. Require one SSE notice and re-list on discovery, disable, and restoration. Match independent Harness and MCP markers to the stdio trace across disable and cold remount. / 在另一个 Gateway 生命周期里，从来源目录追踪全局 `qa-scope` Tool 到 Harness 首个模型请求与同一个授权 MCP 会话。入站白名单在启动时配置。被动目录读取、SSE 订阅和计划回合保持冷态，首次获准的 `tools/list` 触发发现。发现、停用、恢复各验证一条 SSE 通知并重读列表。用独立的 Harness 和 MCP marker 对照停用及冷重挂载前后的 stdio 记录。

- Patch the live inbound whitelist, then restore it. Require an authorized SSE notification for each change and zero stdio dispatches while the tool is hidden. Resolve a confirmation through the canonical operator approval RPC and verify that denial prevents dispatch. / 在线修改并恢复入站白名单。验证两次变更都通知授权 SSE 订阅者，隐藏期间没有 stdio 派发。经统一操作员审批 RPC 解决一次确认请求，验证拒绝后不派发。

- With Memory enabled in another isolated HOME, send a normal Gateway turn and require `memory.on_retrieve` to arrive exactly once at the owning plugin's stdio process. Verify that process and its Provider are reaped on shutdown. / 在另一个隔离 HOME 中启用 Memory，通过正常 Gateway 回合触发检索，确认所属插件的 stdio 进程恰好收到一次 `memory.on_retrieve`，并在 Gateway 退出时回收该进程及其 Provider。

- Register a project through the Gateway, restart it, and drive turns inside and outside the project. The first model snapshots must see only the matching MCP copy, and a disabled project copy must continue to shadow its global sibling. / 经 Gateway 注册项目并重启，再分别执行项目内外回合。首轮模型工具列表只能看到相应的 MCP 实例，停用的项目实例继续遮蔽同名全局实例。

The local suite checks actual fixture stdio, loopback HTTP/SSE framing, model-request recording, and Linux process/PSS observations. The main production journey uses stdio outbound and SSE inbound. / 本地测试验证真实夹具 stdio、回环 HTTP/SSE 帧、模型请求记录，以及 Linux 进程和 PSS 观测。主生产旅程通过 stdio 出站，通过 SSE 入站。

```sh
uv run --no-project --with 'websockets>=15' python -B -m unittest discover -s qa/mcp_provider -v
```

## Windows protocol compatibility / Windows 协议兼容

Run the same cross-interface assertions against a staged Windows Gateway and MCP Provider with Python 3.11+ and `websockets` 15+. The Provider must sit next to its manifest under the Gateway installation at `aleph-providers/mcp/<revision>/`, with a trusted Windows DACL and `default-revision` pointing to that revision. Use a new work directory for each run. The Windows adapter retains the model requests, raw SSE data frames, stdio traffic, and Gateway logs. The full Linux suite additionally verifies the sandbox, Provider and guardian process ownership, and descendant cleanup. / 使用 Python 3.11+ 和 `websockets` 15+，针对已暂存的 Windows Gateway 与 MCP Provider 运行同一组跨接口断言。Provider 及其 manifest 放在 Gateway 安装目录下的 `aleph-providers/mcp/<revision>/`，安装目录需通过 Windows DACL 检查，`default-revision` 指向该版本。每次使用新工作目录。Windows 适配器保留模型请求、原始 SSE 数据帧、stdio 流量和 Gateway 日志。完整 Linux 套件还检查沙箱、Provider 与 guardian 进程归属及子进程回收。

```sh
uv run --no-project --with 'websockets>=15' python -B qa/mcp_provider/drive_windows.py \
  --gateway C:/path/to/debug/aleph-server.exe \
  --provider C:/path/to/debug/aleph-providers/mcp/REVISION/aleph-mcp-provider.exe \
  --work-dir .superpowers/plugin-tool-cross-interface/windows-run
```

## Outbound HTTP and OAuth / 出站 HTTP 与 OAuth

Run the HTTP fixture separately with a fresh work directory. It requires `ip`, `setpriv` and unprivileged Bubblewrap network and user namespaces. Within a private namespace with no default route, the runner verifies a rejected bearer, Core OAuth refresh and credential persistence, an SSE-framed outbound tool reply, and Provider stop. With a mismatched stored issuer, it requires zero refresh requests and no tool publication. The OAuth store uses synthetic fixtures. / 使用新的目录独立运行 HTTP 夹具。需要 `ip`、`setpriv` 和 Bubblewrap 的非特权网络及用户命名空间。Runner 在无默认路由的独立网络内验证 Bearer 拒绝、Core 刷新与凭据持久化、通过 SSE 帧返回的出站工具结果，以及 Provider 停止。存储的签发方不匹配时，验证未提交刷新请求且未发布工具。OAuth 存储使用合成夹具。

```sh
uv run --no-project --with 'websockets>=15' python -B qa/mcp_provider/remote.py \
  --gateway /path/to/release/aleph-server \
  --provider /path/to/release/aleph-providers/mcp/REVISION/aleph-mcp-provider \
  --work-dir /path/to/new-work-dir
```

## Optional comparison / 可选对照测量

Supply `--base-gateway` with a pre-cutover release Gateway that supports `mcp_config.delete`. The baseline takes a quiet sample from a fresh HOME without outbound definitions, then boots a separate HOME with the same enabled stdio definition as the feature build. The configured baseline starts the fixture at boot. After the same model and consumer probes, the feature stops the Provider and the baseline deletes the connection. The report includes the feature-minus-baseline deltas for quiet, active, and stopped phases and a separate configured-boot delta. Each phase records five samples, KiB medians for Gateway and its descendant tree, and observed PIDs. Use comparable release builds on the same host. / `--base-gateway` 接受支持 `mcp_config.delete` 的切换前 release Gateway。基线先用没有出站定义的独立 HOME 采样静默进程，再以另一个 HOME 和功能版相同的已启用 stdio 定义启动，旧版会在开机时启动夹具。两组运行相同模型和消费者探针后，功能版停止 Provider，基线删除连接。报告给出静默、活跃和停止阶段的功能版减基线差值，并单列相同配置下的启动差值。每阶段记录五次采样、以 KiB 为单位的 Gateway 与子孙进程树中位数，以及观测到的 PID。请使用同机同类 release 构建。
