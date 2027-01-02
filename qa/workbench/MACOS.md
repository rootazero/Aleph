# macOS 工作台 M0 实测

M5 的[发布与只读降级复测](#模拟应用发布与只读降级复测)使用下方 Python 环境和配套服务，[受管应用探针复测](#受管应用探针复测)独立使用已有环境。单独复测 M1 或 M2 时，先完成“固定环境与提交”，然后按目标跳至 [M1 结构化回答复测](#结构化回答复测)或 [M2 表格选区回传复测](#表格选区回传复测)。下文 M0 的连续操作要求仅适用于 M0。

本流程只给出复现方法。Desktop IPC 本机窗口和 Gateway 配对的 Chrome 分开判定，Windows 另需硬件加速交互桌面。[宿主边界](../../docs/reference/DESKTOP_SHELL.md)与[功能入口](../../docs/reference/FEATURE_LOCATOR.md#对话右栏工作台)供人工核对。

## 固定环境与提交

在独立工作树根目录开一个 Bash 会话，顺序执行以下全部代码块，任何一步中止后都不要跳到下一段。使用 macOS 14 或更高版本的专用测试桌面、Metal GPU、Xcode 命令行工具和 Swift、仓库匹配的 Rust 与 wasm32-unknown-unknown、NSH 0.12.0（现场版本为 `7b4d3a7`）、Just、Node、Git、标准安装的 Google Chrome，以及带 pip 的 Python 3.12 或更高版本。预先核实屏幕录制、辅助功能、输入事件权限和硬件加速。权限、可用屏幕空间或硬件不足时记录阻塞，不改系统安全设置，不关闭其他进程，不降低画质或阈值。

使用无个人数据和生产凭据的测试账号。脚本创建独立配置、临时 Gateway 和浏览器资料。只允许测试进程及其前台窗口。**一旦失焦、窗口归属不符或输入源变化，立即停下**，保存现场，不抢回焦点继续。全程同机、同屏幕缩放、同版本工具链与观测器，测量时停止安排构建和其他负载。

表格测试在点击时绑定 `sample-sheet` 工作区的 `A 1` 输入框。每个数字和回车前核对同一原生 AX 对象、进程和窗口，或同一可见、已连接且聚焦的 Web 输入节点和所属工作区。发生替换、失焦或识别失败时停止本批，禁止手动续输。

首次准备需要下载依赖。使用独立发行目录中的 NSH，先解析符号链接，再复制到本批目录。只给副本补装 Web 组件。Python 包安装到本批的 `python` 目录，Playwright 复用系统 Chrome。预先备好 Rust 的 `wasm32-unknown-unknown` 目标和 `llvm-ar`，可来自匹配工具链的 `llvm-tools-preview`、PATH 或 Homebrew 的 `llvm@22`。

```bash
set -euo pipefail
test "$(uname -s)" = Darwin
test -z "$(git status --porcelain)"
for tool in git swiftc rustc cargo nsh just node python3
do
  command -v "$tool"
done
python3 -c 'import sys
if sys.version_info < (3, 12):
    raise SystemExit(1)'
mkdir -p target/qa
batch=$(mktemp -d target/qa/m0.XXXXXXXX)
printf '%s\n' "$batch"
deps="$PWD/$batch"
nsh_root=$(python3 -c 'from pathlib import Path
import sys
print(Path(sys.argv[1]).resolve().parents[1])' "$(command -v nsh)")
test -d "$nsh_root/runtime"
cp -R "$nsh_root" "$deps/nsh-local"
"$deps/nsh-local/bin/nsh" --version | grep -E '^nsh 0\.12\.0 '
"$deps/nsh-local/bin/nsh" component add web
python3 -m pip --isolated install --target "$deps/python" \
  Pillow==12.3.0 psutil==7.2.2 playwright==1.58.0 websockets==16.0 websocket-client==1.9.2
```

以下导出在构建、采集、比较和组合输入期间持续生效。不要另开终端或用单次赋值覆盖 `PYTHONPATH`。预检同时检查 Web 组件状态和 Wasm 归档器，缺任一项就停止。不要设置外部 Cargo 目标目录、编译器或编译参数覆盖。

```bash
export PATH="$deps/nsh-local/bin:$PATH"
export PYTHONPATH="$PWD/qa/workbench:$deps/python"
test "$(command -v nsh)" = "$deps/nsh-local/bin/nsh"
nsh --version | grep -E '^nsh 0\.12\.0 '
nsh component list --offline 2>&1 | grep -E '^web[[:space:]]+installed[[:space:]]'
python3 -c 'import adaptive, PIL, psutil, playwright.sync_api, websockets.sync.client, websocket'
wasm_lib=$(rustc --print target-libdir --target wasm32-unknown-unknown)
test -d "$wasm_lib"
rust_host=$(rustc -vV | awk '/^host: / {print $2}')
llvm_ar="$(rustc --print sysroot)/lib/rustlib/$rust_host/bin/llvm-ar"
if ! test -x "$llvm_ar"
then
  if command -v llvm-ar >/dev/null
  then
    llvm_ar=$(command -v llvm-ar)
  elif command -v brew >/dev/null
  then
    llvm_ar="$(brew --prefix llvm@22)/bin/llvm-ar"
  fi
fi
test -x "$llvm_ar"
export AR_wasm32_unknown_unknown="$llvm_ar"
"$AR_wasm32_unknown_unknown" --version
old=ad00fcba942f4d159c7a2316086412bfcedd5696
base=e44d232b89484814590d24f4dd1be9b05d17cc35
candidate=756180f2f478a08cb92e4a2c8c09371afa30c898
git rev-parse HEAD > "$batch/observer.commit"
for rev in "$old" "$base" "$candidate"
do
  git cat-file -e "$rev^{commit}"
done
```

这里依次固定旧版、分支从 main 集成的起点与现场实测的产品候选。缺历史先补齐。测新候选时换成实际完整提交号，另开新批次。不要混用不同机器、版本或重试的样本。

## 只归档和编译，不启动 GUI

使用 [adaptive.py](adaptive.py) 的归档与生产构建入口。每版单独构建一次，保留 `source`、`archive.commit`、`mac-release.json` 和构建日志。收据同时约束服务端、桌面外壳及 Web 产物。失败时查 `archive-test.log`（若生成）、`release.log` 和 `shell.log`，不要手工补收据。

```bash
for rev in "$old" "$base" "$candidate"
do
  dest="$batch/build/$rev"
  mkdir -p "$dest"
  python3 - "$rev" "$dest" <<'PY'
import sys
from pathlib import Path
import adaptive
revision = adaptive.resolve(sys.argv[1])
source = adaptive.archive(revision, Path(sys.argv[2]).resolve())
adaptive.prepare_mac_release(source, revision)
adaptive.mac_build(source, revision, None)
PY
done
```

## 两端串行采集

每次 `capture` 使用新空目录，两端通过 `ALEPH_QA_MACOS_RELEASE` 复用各自提交的同一归档。脚本记录每次退出码。`adaptive.validated` 自动复核每份记录。退出 1 仅在证据完整、复核成功且 `passed` 为假时继续独立采集，保留判据未达的结果。遇到异常、缺样本、错帧或复核失败就终止本批。不要用重试补行或拼批。

```bash
for rev in "$old" "$base" "$candidate"
do
  for host in macos web
  do
    out="$batch/$rev/$host"
    mkdir -p "$batch/$rev"
    mkdir "$out"
    rc=0
    ALEPH_QA_MACOS_RELEASE="$batch/build/$rev" python3 qa/workbench/adaptive.py capture \
      --revision "$rev" --host "$host" --stage 1 --out "$out" || rc=$?
    printf '%s\n' "$rc" > "$out/exit-code"
    python3 - "$out" "$rc" <<'PY'
import sys
from pathlib import Path
import adaptive
run = adaptive.validated(Path(sys.argv[1]).resolve())
print(sys.argv[1], {k: run.get(k) for k in ('complete', 'passed', 'errors', 'limitations', 'timing_passed', 'notification_load_verified', 'drag_resolution')})
if (run['errors'] or run.get('review_pending') or run['complete'] is not True
        or type(run['passed']) is not bool or int(sys.argv[2]) != int(not run['passed'])):
    raise SystemExit('采集异常或不完整，停止本批')
PY
  done
done
```

`capture` 返回 0 对应 `run.json` 的 `passed`。`complete` 只说明记录完整，仍需查 `timing_passed`、`workbench_get`、`drag_resolution` 和 `notification_load_verified`。本机驱动侧可见不证明客户端收到通知，因此原生端可完整却退出 1。Web 也需单独检查实际接收证据。分开记录冷启动 10 次、暖展开、连续更新及拖拽各 100 次的结果，检查首个正确画面、错帧、丢帧、读取次数、隐藏开销与资源释放。正确拖拽上屏 p95 应小于 100 ms。

原生拖拽的 `lower_p95_ms` 为 `null`。截图可能取自缓存，只用正确帧完成时间作上界。上界小于 100 ms 可确认达标，否则产品判定为 `indeterminate`，仍保留原始计时超限结果。Web 使用原合成帧校时。

更新与突发以同帧的 A 1 数字和完整保存修订为准，复核从归档 PNG 重新识别。只查历史像素时，先核对 `shot` 的 `sha256`，用 `validate_operation` 核对预期值和目标修订，Web 按 `conditions.window` 经 `css_frame` 还原，再调用 `adaptive.validate_sheet_frame(row, image, {})`。无法识别或不匹配的样本记为缺证。保留旧归档，历史像素检查不代替新版 `validated` 和同版重采。

## 同端比较并人工复核

保留归档原位。在同一观测器下分别比较旧版与候选、集成起点与候选。`compare` 会重新核对输入与实物。返回 0 只表示存在可比项，返回非零时先查对应 `comparison.json` 的 `error`、排除原因和原始证据，不能用其他宿主替代。

```bash
for host in macos web
do
  for before in "$old" "$base"
  do
    delta="$batch/delta/$before/$host"
    mkdir -p "$batch/delta/$before"
    mkdir "$delta"
    python3 qa/workbench/adaptive.py compare --before "$batch/$before/$host" \
      --after "$batch/$candidate/$host" --out "$delta"
    python3 -m json.tool "$delta/comparison.json"
  done
done
```

逐项查 `comparable`、`passed`、`excluded_scenarios`、`exclusion_reasons`、`latency`、`lines` 和拖拽分辨率。对照两端 `run.json` 的条件、样本、错误及限制，核对 `build.json`、哈希、截图和日志。按渲染、等待、事件和观测开销拆解失败。候选绝对 p50/p95、历史倍率和同职责行数变化分别报告。路径不同或仅驱动侧可见的场景保留排除记录。保留完整失败目录，需要长期保存时按批归档到 `.superpowers/verification/`，复核前不要移动原件。

## Web 组合输入

在同一会话中复用候选归档。位置参数是相对 `target/qa` 的构建目录。两种模式都测配对 Chrome，视口高度固定 844。CDP 注入组合事件，原生模式由 [Swift 助手](workspace_ime.swift) 向测试 Chrome 发送按键。原生模式要求测试账号当前输入源已为系统简体全拼或小鹤双拼，首选为“你好”。助手不会切换输入源。逐段运行，任一失败先停下复核。

```bash
composition_matrix() {
  for width in 390 1320
  do
    for locale in en zh-Hans
    do
      python3 qa/workbench/workspace_composition.py "${batch#target/qa/}/build/$candidate" \
        "$width" --locale "$locale" --branch both "$@"
    done
  done
}
composition_matrix
```

```bash
composition_matrix --native-ime
```

按终端打印的 `target/qa/workspace-composition/` 下唯一目录逐次核对 `composition.json` 和分支截图。选字期间点击工作区，提示应可读且不遮模型按钮和输入框，焦点不移、工作区不开。确认后草稿为“草你好容”，取消后为“草容”。提示消失后重新打开文件并返回，草稿保持，`chat_send` 为零且帧有效。失败时核对 `failure`、`results`、重叠区域和最后一张截图，分别报告输入源、权限、焦点、布局、草稿和发送问题。CDP 结果不能替代原生输入法验证。

## 默认样本入口复验

正式采集结束后，在同一专用测试桌面沿用上述环境和权限，串行复核同一生产归档。每条命令只启动一个宿主，保持窗口前台并等待退出。原生中文窗口为 1180 × 800，配对 Chrome 英文视口为 1320 × 844。

```bash
python3 qa/workbench/macos_routes.py target/qa/m0/candidate macos
python3 qa/workbench/macos_routes.py target/qa/m0/candidate web
```

每次在 `target/qa/routes-<宿主>-*/` 保存截图、入口与标题记录和 `routes.json`，不生成正式性能 `run.json`。`completed` 仅表示入口、标题和返回检查完成。原生检查 14 项和 Gateway 退出，Web 检查 12 项、草稿保留与零发送。需另看截图确认内容错误和空状态。

## Web 重连与会话草稿

沿用配对 Web 的生产归档和专用测试桌面，串行运行。下例目录分别为起点和候选的构建根目录，按实际路径替换。脚本在英文 1320 视口反复展开、收起工作区，重启自己启动的 Gateway，再配对并核对连接、会话实例、输入框和发送次数。

```bash
python3 qa/workbench/macos_reconnect.py target/qa/m0/start
python3 qa/workbench/macos_reconnect.py target/qa/m0/candidate
```

分别记录退出码，首条失败后单独运行第二条。检查每次输出的 `target/qa/reconnect-*/reconnect.json`。`complete` 只表示流程完成，还需 `draft_result=same` 才退出 0。两版[实测](../../docs/reference/INTELLIGENT_UI_MACOS.md#web-重连与会话草稿)均为 `empty`，退出 1。此检查不替代网络中断或原生断线测试。

## 可选的拖拽观测开销诊断

仅在正式采集结束后单独运行。沿用上面的环境、权限和专用测试桌面，在仓库根目录指定已完成生产构建的归档目录。脚本校验归档提交、源文件、构建收据和产物，复用原有 Swift 观测助手的编译与权限预检，不重建产品。

```bash
python3 qa/workbench/macos_drag_probe.py target/qa/m0/candidate
```

两组各启动独立宿主，跳过冷启动、热启动和表格批次，保留工作区准备与原有 100 次拖拽。`control` 沿用原采样。`serialized` 在每次拖拽取得初始位置帧后暂停条带截图，直到按住鼠标的首次移动成功返回，等待超过 2 秒即中止。两组使用同一个助手，失焦检查和输入路径保持原样。

新建的 `target/qa/drag-diagnostic-*` 保留构建身份、日志、逐次截图和帧时间。`summary.json` 中的 `press`、`move`、`visible`、`total` 分别给出起点至按下确认、确认至移动返回、移动返回至首个正确像素、起点至首个正确像素的 p50 和 p95（毫秒），`wrong` 和 `dropped` 按原规则累计错帧和丢帧。总耗时包含等待，是首次可见时延的观测上界。串行采样可能跳过中间画面，只能辅助判断共享锁争用，不能用两组差值或推算下界声称渲染改善。诊断不生成 `run.json`，不参与性能验收。

## Windows-test 预检与测试

2026 年 12 月 30 日通过 SSH 在 Windows-test 虚拟机用 Git bundle 对齐独立的 `.worktrees/intelligent-ui-macos`。从当前工作树根目录运行，先用 `git rev-parse HEAD` 核对提交。Python 首批使用 `134e803fc6`，后续使用 `e219de1947` 和 `8e57e0400c`，分批保存结果。环境为 Python 3.14.7、pywin32、Node 26.13.1、NSH 0.11.0、WinRT OCR `zh-Hans-CN`、Noto Sans SC、Python Playwright 1.58、`target/task20/node_modules` 下的 playwright-core 1.56.1 和 Chrome for Testing 145.0.7632.6。

仅在专用 QA PowerShell 进程中将 `LOCALAPPDATA` 指向独立目录，事先将同一受信测试版的完整浏览器文件放在该目录的 `Google\Chrome\Application` 下，供 Chrome 通道发现。本次未全局安装。下例使用工作树内的 `target\qa\windows-local`，若实际目录不同须对应修改。`--chrome` 只接受本机固定磁盘上的绝对路径，路径各级不得含重解析点。预检核对 Google Chrome 或 Google Chrome for Testing 的版本资源，不验证签名，也不能防止并发替换。只用来源可信、受控的文件。

```powershell
git rev-parse HEAD
$originalLocalAppData = $env:LOCALAPPDATA
$env:LOCALAPPDATA = Join-Path $PWD 'target\qa\windows-local'
$chrome = Join-Path $env:LOCALAPPDATA 'Google\Chrome\Application\chrome.exe'
python -B qa/workbench/windows_preflight.py --chrome $chrome
$preflightCode = $LASTEXITCODE
Write-Output "preflight=$preflightCode"
```

[预检脚本](windows_preflight.py)向标准输出写 JSON。每次调用后立即保存 `$LASTEXITCODE`，独立运行的 PowerShell 脚本可用 `exit $preflightCode` 回传。退出码 1 表示未就绪。0 仅表示活动会话的可见默认输入桌面和 DXGI 硬件适配器满足初筛，仍需检查 `errors`。可省略 `--chrome`，无头诊断不参与 `ready` 判定，`performance_verified` 始终为假。SSH 会话 0 或仅有软件渲染时停止性能采集。改在已解锁的交互桌面复查窗口归属、权限、宿主与有界面 Chrome 的实际加速，再分别采集，不能与 macOS 拼接计算倍率。

自动化测试可独立复现。PowerShell 可能把 unittest 的标准错误流显示为错误记录，逐条核对退出码和测试汇总。

```powershell
python -B -m unittest discover -s qa -p 'test_workbench*.py' -v
$unitCode = $LASTEXITCODE
python -B -m unittest discover -s qa/workbench -p 'test_*.py' -v
$workbenchCode = $LASTEXITCODE
node --test interfaces/panel/web/host.test.mjs
$hostCode = $LASTEXITCODE
Write-Output "unit=$unitCode workbench=$workbenchCode host=$hostCode"
```

在 `e219de1947` 复跑 NSH 前，先在上述会话中执行 `$env:LOCALAPPDATA = $originalLocalAppData`，或另开保留原 `LOCALAPPDATA` 的 PowerShell，回到工作树根目录。

```powershell
nsh test interfaces/panel/App.test.tsx --filter workspace
$workspaceCode = $LASTEXITCODE
nsh test interfaces/panel/App.test.tsx --filter 'Web workspace waits for Message composition'
$imeCode = $LASTEXITCODE
Write-Output "workspace=$workspaceCode ime=$imeCode"
```

逐条核对退出码为 0、匹配数非零且全部通过。工作区应命中 101 项，其中包含第二条命令的 8 项，不累加。匹配 0 项即使显示 0 失败也无效。保留 NSH 警告。

在保留原 `LOCALAPPDATA` 的 PowerShell 中复核 Rust 工作区和桥接读取授权。

```powershell
cargo test --locked -p shared-ui-logic --lib --no-default-features --features panel panel::workbench
$workbenchRustCode = $LASTEXITCODE
cargo test --locked -p aleph-panel-ui --lib workbench_dispatch_requires_current_read
$bridgeCode = $LASTEXITCODE
Write-Output "workbench=$workbenchRustCode bridge=$bridgeCode"
```

`e219de1947` 分别通过 26 项和 1 项。各批测试与显示设备复查见[交接记录](../../docs/reference/INTELLIGENT_UI_MACOS.md#windows-test-追加验证12-月-30-日)。

## 结构化回答复测

版本与历史结果见 [M1 开发记录](../../docs/reference/INTELLIGENT_UI_ANSWERS.md)。在干净工作树检出 `8129a54e53` 后运行下列检查。该提交修正了文档测试所检查的链接，观测脚本沿用 `d730cb6b83`，下方两套生产归档的版本不变。继续使用上面的 Bash、NSH Web 组件、Python 环境、Node、Swift、系统 Chrome 与测试桌面权限。Python 测试还调用 Node，矩阵依赖 `websockets`，像素检查依赖 Pillow。保留 `PYTHONPATH`，不要关闭 Python 断言。运行完整 `qa/workbench` 套件时，另记依赖 Windows Chrome、OCR、Noto Sans SC 或 UIA 的跳过项。先跑不启动宿主的检查。

```bash
export RUSTC_WRAPPER='' CARGO_BUILD_JOBS=2 CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
python3 -m unittest discover -s qa -p test_workbench_docs.py
python3 -m unittest discover -s qa/workbench -p test_catalog_matrix.py
python3 -m unittest discover -s qa/workbench -p test_chat_answer.py
node --test interfaces/panel/web/host.test.mjs
cargo test --locked -p aleph-protocol --lib workbench::answer
nsh test interfaces/panel/modules/chat/ChatAnswer.test.tsx
nsh test interfaces/panel/modules/chat/CatalogView.test.tsx
```

在独立 Windows 测试工作树按上节准备 Rust 环境，检出 `4490002787`，确认 PowerShell 中 `Test-Path Env:RUST_MIN_STACK` 为假。依次复测单例和原筛选组。每次检查 `$LASTEXITCODE`、通过数、忽略数和子进程退出状态。换提交需另记数据。

```powershell
cargo test --locked -p alephcore --lib workbench_catalog_requires_live_negotiated_root_across_tool_owner -- --nocapture --test-threads=2
cargo test --locked -p alephcore --lib -- workbench chat_answer history_answers answer_stamp guarded_answer run_meta workspace_document chat_presentation catalog_version_matrix registry_schema_bytes_ratchet catalog_description_bytes_ratchet --nocapture --test-threads=2
```

回到 macOS 的同一 Bash 会话，以下命令按旧、新两套版本各自构建配套生产归档。`--version` 指定预期行为，不能把新版 Core 传 1 当成旧版。归档输入应有完整 Git 历史。各场景单独运行并保留退出码，失焦或失败先保留现场，后续独立场景另起记录。

生产归档拒绝外部编译覆盖。先清除上面仅用于测试的三个变量，保留并发限制。

```bash
unset CARGO_PROFILE_TEST_DEBUG CARGO_PROFILE_DEV_DEBUG CARGO_INCREMENTAL
mkdir -p target/qa/m1
answers=$(mktemp -d target/qa/m1/pair.XXXXXXXX)
v1=$(git rev-parse 756180f2f4^{commit})
v2=$(git rev-parse 17cdb814d8^{commit})
git rev-parse HEAD > "$answers/observer.commit"
for rev in "$v1" "$v2"
do
  mkdir "$answers/$rev"
  python3 - "$rev" "$answers/$rev" <<'PY'
import sys
from pathlib import Path
import adaptive
rev = adaptive.resolve(sys.argv[1])
source = adaptive.archive(rev, Path(sys.argv[2]).resolve())
adaptive.prepare_mac_release(source, rev)
adaptive.mac_build(source, rev, None)
PY
done
```

```bash
for version in 1 2
do
  rev=$v1
  if test "$version" = 2; then rev=$v2; fi
  probe=(python3 qa/workbench/chat_answer.py --archive "$answers/$rev" --version "$version")
  "${probe[@]}" --host macos
  for width in 390 1320
  do
    for locale in zh-Hans en-US
    do
      "${probe[@]}" --host web --width "$width" --locale "$locale"
    done
  done
done
```

[探针](chat_answer.py)每次打印独立的 `target/qa/m1/answer-*`。对照 `report.json`、两次 `history-*.json`、终态及截图。旧版须三次明确拒绝未知 `present_answer`，无回答块。新版回执修订应为 1、1、2，仅两次有效快照。核对输入节点与焦点、表值、折线归零和恢复、历史同一轮及伪控件文字。Web 要求一次发送，桌面 `send_attempts=null` 表示未观测。两版均需检查退出码、`errors` 和 `automated_checks_passed`。新版完成自动检查仍为 `diagnostic=true`、`passed=false`，需人工复核。此探针不覆盖独立无工具回答、系统输入法候选窗或性能验收。

当前分支的原生 v2 另有离线检查 `python3 -m unittest discover -s qa/workbench -p test_chat_answer_macos.py`。在 macOS 上会编译并执行 Swift 拒绝用例，不启动应用。实测时仅允许在观察器登记的前台窗口内按下可用且中心直接命中的 `chat-bottom`。探针通过系统私有符号 `_AXUIElementGetWindow` 核对 AX 焦点窗口，符号不可用、窗口跨屏、图表越界、与 AX 行不符或未对齐物理像素时停止，不回退到键鼠操作。

原生 v2 的 `final`、`trial-0`、`trial-3` 各有一份 `<阶段>-chart.json`。按 `frames` 顺序读取三张原始 PNG，转为 RGB，用 `crop` 的物理像素左、上、右、下边界裁切（右、下不包含），按 `scale` 用 BOX 缩至 `bounds` 的宽高。逐帧以 `value` 调用 `verify_chart_pixels`，后两帧返回值必须相同。对照各阶段末帧，归零应改变像素，恢复后应与 `final` 一致。`<阶段>.png` 是另采的整窗概览，不参与这些断言。

另行串行运行跨版本目录检查。它另建调试 Core，交叉两版生产宿主并单测显式授权，未启动 GUI。核对 `matrix.json` 中两组服务端、各两组客户端、两通道实际协商及协议结果。必须退出 0 且 `status=passed`，退出 2 的 `pending-production-v2` 仍待补证。

```bash
python3 qa/workbench/adaptive.py matrix --before "$v1" --after "$v2" --out "$answers/matrix"
```

## 表格选区回传复测

[操作、版本和失败记录](../../docs/reference/INTELLIGENT_UI_ANSWERS.md#从回答进入表格)与 M1 分开。复现 `ddf1df53ce` 时在该提交的干净工作树运行，沿用“固定环境与提交”的 Bash 和依赖。复测后续修复时以待测提交为 `HEAD`，确保探针、Panel、Core 来自同一提交。不要复用 M1 的 `v2` 归档。`--sheet-feedback` 只支持 macOS 上的 `--host web --version 2`，原生和 v1 会拒绝该开关。原生需单独人工走相同步骤，并记录 Desktop IPC 证据。

```bash
python3 qa/workbench/chat_answer.py --help
python3 -m unittest discover -s qa/workbench -p test_sheet_feedback.py
python3 -m unittest discover -s qa/workbench -p test_chat_answer.py
export RUSTC_WRAPPER='' CARGO_BUILD_JOBS=2
unset CARGO_PROFILE_TEST_DEBUG CARGO_PROFILE_DEV_DEBUG CARGO_INCREMENTAL
mkdir -p target/qa/m2
pair=$(mktemp -d target/qa/m2/pair.XXXXXXXX)
rev=$(git rev-parse HEAD)
printf '%s\n' "$rev" > "$pair/observer.commit"
mkdir "$pair/$rev"
python3 - "$rev" "$pair/$rev" <<'PY'
from pathlib import Path
import sys
import adaptive
rev = adaptive.resolve(sys.argv[1])
source = adaptive.archive(rev, Path(sys.argv[2]).resolve())
adaptive.prepare_mac_release(source, rev)
adaptive.mac_build(source, rev, None)
PY
```

四种组合各自保留退出码和打印的 `target/qa/m2/answer-*`。失焦立即停止，保留失败目录，重新确认环境后单独补跑余下组合。

```bash
probe=(python3 qa/workbench/chat_answer.py --archive "$pair/$rev" --version 2 --host web --sheet-feedback)
for width in 390 1320; do
  for locale in en-US zh-Hans; do
    status=0
    "${probe[@]}" --width "$width" --locale "$locale" || status=$?
    printf '%s\n' "$status" > "$pair/$width-$locale.exit"
    test "$status" = 0
  done
done
```

逐项对照[操作脚本](chat_answer.py)、[核对逻辑](sheet_feedback.py)、截图、帧与持久化结果。仅 `--sheet-feedback` 在隔离样本 s120 核对会话键、所有者 `u-owner` 和未设置范围后写入 `scope_id=personal:u-owner`。共享样本与无范围时的权限拒绝保持原样。

1. 回答完成，倍率 3 → 0 → 3，核对表值与图表。点“继续分析”后资源仍为空。倍率 3 另存一张表，来源含原轮次、消息序号、修订和系列。改 A1 为固定标识 `qa-a1-271e49ca1f404723b3ab0b0c17fd46e9` 并回车保存。回原消息，再开最新表格，内容与修订 2 不变。
2. 从 A1 扩展到 B2，填 `Review` 并返回。须同时看到消息框原文和 `A1:B2 · v2` 附件。宽屏输入框一直可见也须等待。`B 2 v2`、错版、空说明都不合格。编辑为 `Review-` 加 12 位随机十六进制串，显式发送前只有首轮发送、无历史注记。
3. 写操作依次为 `chat.send`、`workbench.create`、`workbench.apply`、`chat.send`。两次发送键不同，同一实例同一表的变更通知仅修订 1、2 各一次。首轮和追加轮各有一次无工具、`max_tokens=128`、`tool_choice.type=none` 的 Auto 路由，`current` 必须是本轮说明，路由不得带选区。首轮随后四次执行按顺序带回 0 至 3 个工具块。追加轮随后仅一次执行，含精确来源和 `[["qa-a1-271e49ca1f404723b3ab0b0c17fd46e9","60"],["B","120"]]`。`feedback_calls=2` 包含追加轮路由。
4. 回复为 `Reviewed successfully`，草稿清空，表格仍为同一份。六条工具记录的 `observed_through` 每页须相同、为正 u64、覆盖可见来源序号，追加后可前进。其余原历史不变，仅新增用户说明及其 `workspace_feedback` 和助手回复，无格值副本、无活动或待处理轮次。首次打开核对固定样本文本，重进同一会话等待回复并核对说明旁的只读注记为 1 个区域、4 个单元格，中文换行不影响计数。

提供方检查仅豁免本轮三个唯一 ID 依序匹配的助手 `workspace_document` 工具调用，要求动作 `present_answer` 和完整输入逐项一致，前两个块未完成，最后一个完成。其余字段检查选区前缀、A1 标识、原始行与试算行的标签数值组合，包括嵌套字段、跨内容块、带普通前缀及一层转义的 JSON。孤立标签或数值可以出现。此检查按固定样本保守配对，无关字段组合可能触发拒绝，无法证明任意编码或自然语言均无额外披露。

退出码 0、`report.json` 的 `scenario=sheet-feedback`、`errors=[]` 和 `automated_checks_passed=true` 只说明自动检查通过。v2 仍是 `diagnostic=true`、`passed=false`。`ddf1df53ce` 的旧探针可能漏检提供方额外数据、无关资源读取和多余写入字段，异常通知载荷也可能进入失败报告。旧记录须单独复核，分享前检查并脱敏。

**运行期核验。** 当前探针在内存中检查观察到的请求和通知、提供方选区块及额外结构中的夹具行。先独立检查反馈后的普通历史，再比对带 `scrollback: {}` 的本机历史，要求逐条增加唯一的 `message_id`。重进后仅匹配新连接上同会话的 `scrollback: {}` 请求，按请求 ID 核对成功响应中的完整消息与本机滚动历史一致。页面计数另行检查。这些检查不能证明页面内部使用了哪次响应，也不能排除任意编码的数据披露。

**归档复核。** `answer-*` 目录保留截图和选区操作前的 `history-0.json`、`history-1.json`。成功报告中的 `feedback_calls`、`web_history_matched`、`history_ranges`、`history_cells` 是核验摘要。报告不含完整往返帧、提供方请求或反馈后的历史。人工逐项核对请求范围、历史响应和重进结果时，须在运行期间另行采集相关帧、请求与历史，或独立交互复测。采集资料仅在本地保留，分享前脱敏。

另测移除或取消不发送、预检中移除再恢复、换主体或会话实例、撤权、旧响应迟到、版本变化和未知回执。检查原请求不会重复入队。旧服务明确拒绝时草稿应保留，提供方反馈请求为零。上述负例不能由一次成功发送替代。

## 研究证据四连接复测

在仓库根目录用上述 Python 环境和配套服务，保留断言。`commit` 是脚本检出版本，服务另记来源和摘要。

```bash
set -e
server="$PWD/target/release/aleph-server"
mkdir -p target/qa/m5
out=$(mktemp -d target/qa/m5/research-feedback-XXXXXX)
echo "$out"
shasum -a 256 "$server" > "$out/server.sha256"
python3 qa/workbench_dual.py "$server" "$out" --case research-feedback
cat "$out/result.json"
```

[脚本](../workbench_dual.py)先从 Desktop IPC 发送、Gateway Web 回读，再反向执行。每个方向同一主体各开四条连接，两端各一条协商 `workspace_selection_v4`、一条不协商。两端共用请求预算，每批最多 85 次。每个方向在撤权前等 62 秒，换向再等 62 秒，共等待 186 秒，另留启动和轮询时间。

退出 0 且 `result.json` 的 `passed` 为真。核对 `runs` 的 `origin` 依次为 `ipc`、`web`，每项 `rpc_batches` 两批，`stage` 到 `teardown`，`history_hosts` 为 4，`selected` 和 `model_calls` 各为 1，`same_session`、`unchanged`、`revoked` 均为真。[负例](research_feedback.py)中未协商连接发送和重放均应拒绝（`ungranted`、`denied_replays` 为 `-32008`），错误选区 `rejected` 为 `-32602` 或 `-32009`。撤权后四端历史不再显示定位，重发不增加模型调用。

脚本非零退出时直接查上面打印的目录，核对顶层 `error`、`stage`、可选 `rpc_code` 与末次 `runs`。若停在 `feedback_history`，对照 `last_poll.users`、`active`、`pending` 和模型调用数。首次 `real305-study-wire.log` 中 Web → IPC 仅见 1/2 条，既无在途运行也无排队请求，原因未明。另存每次复跑，见[实测记录](../../docs/reference/INTELLIGENT_UI_WORKSPACE.md#验证与缺口)。

## 原生研究选区回传复测

在已配置辅助功能和屏幕录制权限的测试桌面运行。下例使用已有生产归档，复测新版本时将 `archive` 指向 `target/qa` 下配有 `archive.commit` 和 `mac-release.json` 的对应归档。两轮分别使用独立配置，运行中保持测试窗口聚焦且无遮挡。

```bash
archive=target/qa/m1/production-4c554efe5322
python3 qa/workbench/study_native.py --archive "$archive" --locale en-US &&
python3 qa/workbench/study_native.py --archive "$archive" --locale zh-Hans
```

每轮在 `target/qa/m5/native-study-*` 保存实际窗口尺寸、截图、辅助功能树与 `result.json`。检查两条同名来源中第二条回到草稿后未发送，主动发送一次后界面引用计数为 1，历史回执精确对应第二条，模型只收到该摘录且研究不变。`passed` 仅代表这项诊断。

## 模拟应用发布与只读降级复测

在仓库根目录使用上面的 Python 环境，保留断言。准备与检出版本一致的 `aleph-server`，下面以本地 release 路径为例。使用新的输出目录，另记二进制来源和摘要。`result.json` 的 `commit` 记录脚本所在检出的 HEAD。

```bash
set -e
server="$PWD/target/release/aleph-server"
test -x "$server"
mkdir -p target/qa/m5
out=$(mktemp -d target/qa/m5/applications-XXXXXX)
shasum -a 256 "$server" > "$out/server.sha256"
python3 qa/workbench_dual.py "$server" "$out" --case applications
cat "$out/result.json"
```

[脚本](../workbench_dual.py)在隔离配置下启动一个 Core，同一主体经 Desktop IPC 和配对 Gateway 各连两次，每端一条协商应用、一条不协商。中途为请求预算等待 62 秒。核对退出码 0、`passed` 为真、`runs[0].peers` 四个不同连接及 `runs[0].steps` 六步结果。失败时另查本次输出目录中的 `result.json`。依次为新建、跨端重放、两次未协商拒绝、更新和旧基版冲突。累计版本数应为 1、1、1、1、2、2。核对[回执](applications.py)的 `session_instance`、键、请求和版本，检查数据库、历史、追踪、迟到通知、本机 `runtime_unavailable` 与远程 `remote_read_only`。`5a8b1ed54c` 对 `4c554efe5322` 在实例回执断言失败，旧冒烟通过不满足这项检查。对该旧服务预期非零退出，核对失败点确为 `session_instance` 缺失。`d55d86e5f14d` 已通过新版检查，见[应用实测](../../docs/reference/INTELLIGENT_UI_APPLICATIONS.md)。

界面另按[查看已发布的版本](../../docs/reference/INTELLIGENT_UI_APPLICATIONS.md#查看已发布的版本)操作。用已有多版样本在 390、1320 宽分别切换中英文，核对列表、目录、最近项和窄屏标题栏各自的返回目标。观察重开旧版只增加一次该版读取，返回对话不增加读取，全程不发送。协议脚本不操作原生或 Web 窗口，也不执行应用。

## 受管应用探针复测

从独立工作树根目录开始，使用专用测试账号、已有的 Python 3.12 或更高版本、Pillow 12.3.0 和 psutil 7.2.2。以下路径对应 `2ba9703b02` 的提供程序库测试二进制和 `f78f3901a1` 的监督脚本。命令中的 SHA-256 仅适用于现场留存的二进制。先核对来源、版本和路径，只允许固定的 `application::tests::managed_strategy::application_managed_strategy_probe`。缺少可信二进制或依赖就停止，不自动构建，不加载用户应用包。每次让脚本在仅测试账号可写的 `target/qa/m5` 下创建新目录，禁止复用、符号链接和重解析点。

**macOS Bash** 使用已有的本机 Chrome 和 Python 包目录。

```bash
(
  set -eu
  umask 077
  export PYTHONPATH="$PWD/target/qa/m0/python"
  export ALEPH_BROWSER_LIVE_CHROME_PATH='/Applications/Google Chrome.app/Contents/MacOS/Google Chrome'
  probe="$PWD/target/qa/m5/provider/debug/build/aleph-browser-provider/91b599f64a005e67/out/aleph_browser_provider-91b599f64a005e67"
  test -x "$probe"
  test -x "$ALEPH_BROWSER_LIVE_CHROME_PATH"
  echo "d69d56324e4b07960a6a6d9c5198e93644c757553baf7333b5cd4a9cc01b526c  $probe" | shasum -a 256 -c -
  export TMPDIR="$PWD/target/qa/m5"
  python3 -B -m unittest discover -s qa/workbench -p 'test_app_*.py'
  for run in 1 2; do
    out="target/qa/m5/mac-$(uuidgen)-$run"
    code=0
    python3 -B qa/workbench/app_runtime.py --host macos --probe "$probe" --out "$out" || code=$?
    echo "$out exit=$code"
  done
)
```

**64 位 Windows PowerShell** 在独立会话使用已有的 64 位 Python 环境和 Chromium。原生命令按退出码逐项判读。`app_windows_job.py` 必须传 `--probe`，可选 `--stop-after-frame`。先测无 Job，再测两次正常退出和三次首帧强停。

```powershell
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$env:PYTHONPATH = (Resolve-Path 'target/qa/m0/python').Path
$env:TEMP = $env:TMP = (Resolve-Path 'target/qa/m5').Path
$env:RUST_MIN_STACK = '33554432'
$env:ALEPH_BROWSER_LIVE_CHROME_PATH = (Resolve-Path 'target/qa/m0/browsers/chromium-1208/chrome-win64/chrome.exe').Path
$probe = (Resolve-Path 'target/qa/m5/aleph_browser_provider-302abc.exe').Path
if ((Get-FileHash $probe -Algorithm SHA256).Hash -ne '014DCBE8FA10E9C91E7A862BCB82B1CB1B795D6AFB558B60DDD3365CC69B0562') {
    throw '探针摘要不符'
}
```

离线套件要求测试账号能在 `target/qa/m5` 创建文件和目录符号链接。以下预检只在独立临时目录内创建链接，退出时自动清理。遇到 `WinError 1314` 记录权限阻塞，不改系统设置。预检失败也要运行完整套件，分别保留两次退出码和错误输出。套件会启动、采样和终止自有 Python 子进程，避免并发负载。仅 POSIX 僵尸进程用例按源码中的既有条件在 win32 上不适用。

```powershell
@'
from pathlib import Path
from tempfile import TemporaryDirectory
with TemporaryDirectory(dir='target/qa/m5') as temp:
    root = Path(temp).resolve()
    (root / 'file').touch()
    (root / 'dir').mkdir()
    (root / 'file-link').symlink_to(root / 'file')
    (root / 'dir-link').symlink_to(root / 'dir', target_is_directory=True)
'@ | python -B -
$linkExit = $LASTEXITCODE
python -B -m unittest discover -s qa/workbench -p 'test_app_*.py'
$offlineExit = $LASTEXITCODE
Write-Output "links=$linkExit offline=$offlineExit"
```

在同一会话单独执行下列实机实验。离线失败仍须记录和排查。若仅缺创建链接权限，固定探针实验可独立进行。若目录归属、探针可信性或进程回收安全无法确认，停止受影响的实验。

```powershell
foreach ($mode in 'sample','sample','sample','normal','normal','frame','frame','frame') {
    $out = "target/qa/m5/$mode-$([guid]::NewGuid())"
    switch ($mode) {
        'sample' { python -B qa/workbench/app_runtime.py --host windows --probe $probe --out $out }
        'normal' { python -B qa/workbench/app_windows_job.py --probe $probe --out $out }
        'frame'  { python -B qa/workbench/app_windows_job.py --probe $probe --out $out --stop-after-frame }
    }
    Write-Output "$out exit=$LASTEXITCODE"
}
```

**逐次判读** 有效运行中，监督脚本退出 1 表示失败或证据不完整，目录创建失败时可能没有报告。退出 2 须核对报告中 `observation=complete`、`errors=[]` 和 `qualification=unsupported`。普通监督脚本参数错误也可能退出 2。探针正常退出 0 只说明探针自身成功。

- 无 Job 时核对 `report.json`、`samples.jsonl` 和 `probe/events.jsonl`。分开记录首帧、曲线变化、暂停恢复、三秒卡顿信号至开始停止的时间、监督清理前后残留和内存缺样。采样仅给下界。
- Job 模式核对 `job.json` 与 `events.jsonl`。组外监督器先将等待进程加入 Job 再放行。正常运行要求 `natural_drain_on_time=true`，兜底终止不能抵消超时。强停要求同一次成员快照包含等待进程、探针和浏览器，保留 `before.png`，核对 `exit_after_stop=123`。两种模式都要检查 `after_stop` 的活动数、分配数与成员列表归零，`drained_on_time`、`drained`、`cleaned` 均为真，记录 `job_peak_bytes` 和 `cleanup_retries`。

按[运行资格和历史结果](../../docs/reference/INTELLIGENT_UI_APPLICATIONS.md#两秒卡顿与进程回收)分别判定。该探针没有启动正式应用能力。原始记录位于本地 `.superpowers/verification/intelligent-ui-macos/m5/`，对照 `deadline-302/summary.json`、`job-303/summary.json` 和 `决策记录.md`。
