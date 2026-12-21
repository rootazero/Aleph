# 对话右栏工作台验证记录

## 任务一 · 基线

以 `dac5ae9c90707ab4e707da640d9a9a0949d17ebd` 为产品基线，`2f031dc72d` 为任务起点，`2bab428258` 为星图修复。验证环境为 macOS 27.2.1、NSH 0.10.0（138a434）、Rust 1.99.1、Python 3.14.2、websockets 16.0、Node 26.13.1。下列原始记录相对当前工作树，均保留在 `target/`。

[已批准的方案对照](../specs/2026-12-17-right-pane-workbench-design.md#参考项目与-aleph-的差距)使用 Orca `e1ff823e05`、deepseek-harness `d87fa15ef2` 和 OpenUI `760f25faba`。本轮只修复星图重试，并记录 Aleph 既有的工作区、焦点和连接行为。

| 检查 | 原基线 | 修复后 | 证据 |
| --- | --- | --- | --- |
| 星图重试 | 1280 × 900 按下 `Retry graph` 命中 `First note`，0/1 | 1/1，宽屏点击和回车、390 × 844 点击均重试，旧图与当前详情保留，迟到的旧详情被丢弃 | `workbench/red.log`、`workbench/before/archive-red.log`、`workbench/final.log` |
| Panel 全套 | 901/902，21 分 47 秒 | 902/902，21 分 33 秒，后续 Node 检查 57/57 | `right-pane-recon/panel-baseline.log`、`workbench/panel-suite.log` |
| 同一 Core 双端 | 工作树所在卷的祖先目录允许组写入，IPC 启动被拒 | 两个顺序均通过，关闭网络后 Web 断开，原 IPC 可读 | `workbench/untrusted-ipc.log`、`workbench/baseline/result.json` |
| Python 回归 | 16 项 | 17/17，覆盖 IPC、研究流程与双端负对照 | `workbench/compat-green.log` |

两个绝对定位区域原先占用同一位置。列表展开后，状态和重试按钮现在排在列表内容上方。刷新失败且旧图可见时，重试按钮获得键盘焦点。原失败单独复跑，扩展断言后先用原布局再次复现。

## 复测入口

```bash
nsh test interfaces/panel/App.test.tsx --filter 'Nebula keeps its graph' --trace
just panel-tsx-test
TMPDIR="$PWD/target" PYTHONPATH=qa python3 -m unittest test_auto_mode_ipc test_research_dual test_research_docs test_workbench_dual
cargo build --locked -p alephcore --bin aleph-server
python3 qa/workbench_dual.py target/debug/aleph-server target/workbench/baseline --case baseline
python3 qa/workbench/baseline.py --commit dac5ae9c90 --out target/workbench/before
```

双端负对照先因缺少驱动失败，再用两个同通道连接、缺端、重复连接标识、不同服务实例、不同主体以及任一端读失败检验拒绝路径。`workbench/python-red.log`、`workbench/probe-red.log` 和 `workbench/probe-green.log` 分别保留驱动缺失、缺少活性探测和通过记录。无服务程序时进程退出码为 1，`workbench/no-server-case/result.json` 记录 `FileNotFoundError`。

锁定依赖构建的调试服务见 `workbench/build.log`。双端夹具将套接字放在 `/tmp` 下自动清理的私有目录，保留 Core 的目录权限校验。实例 `61419` 的两轮测试共用原 IPC，每轮重新配对 Web。两端的 `system.hello` 返回不同连接标识和相同主体。第一轮 IPC 先发，第二轮 Web 先发，每次发送后两端都读取该会话并核对消息顺序。第二轮还回读第一轮会话，确认内容未变。关闭网络后检查监听端口消失、原 Web 连接关闭和原 IPC 历史读取成功。`result.json` 保留逐轮连接标识、会话键和断言。

## 发行版测量范围

在 `target/workbench/before/source` 解开 `git archive`。首次打包发现 `nsh check` 只生成 `rust-describe`，`nsh build` 也未生成 Web 打包所需的 `.nsh/rust`。在隔离副本运行聚焦 `nsh test` 后继续 `just nsh-package`。失败记录见 `workbench/before/package.log` 和 `package2.log`。第三次完成发行 Core、原生桥和 Panel bundle，最后 `nsh package` 因 `vendor/nsh-platform-linux` 未归属 NSH checkout 退出，见 `workbench/before/package3.log`。保留原锁文件和 vendored 依赖，直接用 `cargo build --locked --release -p aleph-nsh-shell --features packaged-tsx-panel` 构建同一归档中的宿主，见 `workbench/before/shell.log`。复测脚本使用 `scripts/nsh_web_package.sh --stage-core`、`scripts/build_release_binaries.sh` 和 `just panel-tsx-bundle` 分步构建。测量对象是两个发行二进制，未验证 `.app` 封装。

原版 `interfaces/panel/modules/Chat.tsx` 共 3055 行，2548 至 2559 行声明的顺序为文件、画布、研究、浏览器、设计预览、托盘、活动、审批。会话、连接能力和模式决定实际可见项。

窗口采集、辅助功能输入及文字识别复用 `qa/nsh_s3_chat/run.py`。在 800 × 160 的白底图中心绘制 `Conversation files`，识别结果为同一文本，中心归一化坐标为（0.5000，0.5076），见 `workbench/before/known.json`。屏幕采集与辅助功能权限预检均通过，见 `workbench/preflight.log`。

对同一张已知图片分别延迟 0、50、100 毫秒后写入并重新识别，均命中中心文本。以文件修改时间计算的耗时分别为 1.417、56.270、106.543 毫秒，单调时钟在写入返回时分别为 1.464、56.320、106.683 毫秒，见 `workbench/before/probe-time.json`。这些数值仅校验计时路径。

## 原版工作区实测

实测使用隔离的模拟会话，发送 `Workbench sample` 后选择 `/mode design`。重启桌面后默认进入新对话页，需从侧栏重开该会话，见 `workbench/before/reopen-red.log`。第四次重启时出现 `rate limit exceeded for rpc_default`，见 `workbench/before/rate-red.log`。沿用 `qa/nsh_s3_chat/run.py` 的恢复测试设置，仅将隔离配置的 `gateway.rate_limit.rpc_default.max_requests` 设为 1000。

冷样本为每次重启桌面、重新打开已保存会话后首次展开文件栏，暖样本为同一进程关闭后再次展开。Core 持续运行。计时从发起辅助功能按压开始，截止到第一张通过标题识别的窗口截图写入。包含辅助功能定位与截图开销，排除该张图的文字识别开销。该值是首次观测到正确画面的时间上界，无法确定两个采集点之间的首个显示刷新时刻。每轮展开后核对八项的实际顺序，关闭后等待 300 毫秒采集焦点。

校准轮识别到“会话文件”，归一化位置为（0.6853，0.0889），耗时 188.656 毫秒，未计入正式样本。10/10 次展开的顺序均为文件、画布、研究、浏览器、设计预览、托盘、活动、审批。10/10 次展开后焦点位于“关闭会话文件”，关闭后回到“打开会话文件”。

| 首张正确截图耗时（毫秒） | 第 1 轮 | 第 2 轮 | 第 3 轮 | 第 4 轮 | 第 5 轮 | 中位数 / p50 | 范围 | p95 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- | ---: |
| 冷 | 160.759 | 198.838 | 159.467 | 163.334 | 163.021 | 163.021 | 159.467–198.838 | 198.838 |
| 暖 | 181.551 | 166.404 | 157.429 | 197.680 | 164.914 | 166.404 | 157.429–197.680 | 197.680 |

每组 5 次完成，0 次未完成。按最近秩 `ceil(p × n)` 取分位数，五次样本的 p95 等于最大值。逐次截图、展开和关闭后的辅助功能树、原始结果 `result.json` 保存在 `target/workbench/before/`。两个发行产物均为 26.9.1，位于该目录的 `source/target/release/`，复测时复用同一提交的文件。

| 发行产物 | SHA-256 |
| --- | --- |
| `aleph-nsh-shell` | `1f416677c237e6b04f790f3caf7656b50b5edf3fd091c255a39c1ebbfdb6006a` |
| `aleph-server` | `9f8f3685295220c888be0a19d95ed6f27f7f7dae5be2468607dd9270d1f5a9af` |

## 任务一独立审阅修复 · 第一轮

基点 `f6c9d981e7`。原双端实测在每次发送后等待空闲，只覆盖串行互读。原实例 `61419` 的回执和日志已保留在 `target/workbench/review-1/previous/`。本次复用先前按锁文件构建的 `target/debug/aleph-server`，仅调整 QA 驱动及测试。

每轮另开一个隔离会话，模型夹具收到带唯一标记的第一条请求后用事件阻塞回复。另一端向同一会话发送第二条请求。`chat.send` 返回不同运行标识，双方都必须在 `chat.history` 中看到第一条处于 `active_run`，第二条是 `pending` 中唯一一项。随后由第二端按第一条运行标识和会话键调用 `chat.abort`。依据 `src/gateway/handlers/chat.rs` 的 `handle_abort` 和 `abort_receipt`，携带会话键的取消会先清空该会话的队列，再取消运行。这里验证的是忙时排队和跨端取消。

```bash
PYTHONPATH=qa python3 -m unittest test_workbench_dual
python3 qa/workbench_dual.py target/debug/aleph-server target/workbench/baseline --case baseline
```

新增测试先后因缺少 `queue_matches` 和 `require_abort` 失败，见 `target/workbench/review-1/{red,abort-red}.log`。负对照包括运行标识不符、空队列、错误或重复排队项、取消失败及清除数量错误。最终输出 `Ran 3 tests in 0.000s`、`OK`，见 `target/workbench/review-1/final-green.log`。双端命令退出码 0，`target/workbench/baseline/result.json` 记录 `passed=true`，实例 `82830`。

| 在途发送端 | 排队及取消端 | 运行与队列同时可见 | 取消回执 | 两端取消后状态 |
| --- | --- | --- | --- | --- |
| IPC | Web | 会话 s2，2/2 | `aborted=true, dropped=1` | `active_run=null, pending=[]` |
| Web | IPC | 会话 s4，2/2 | `aborted=true, dropped=1` | `active_run=null, pending=[]` |

两个方向都通过 `both_peers_observed_busy_queue`、`peer_aborted_and_dropped_queued_run`、`both_peers_idle_without_queued_execution`。原串行互读、异会话隔离、断网及原 IPC 存活检查继续通过。

首次探测误以为取消后历史只保留首条文本，持续轮询触发 `rpc_default` 限流，见 `target/workbench/review-1/probe.log`。实际两端仍能在历史中看到排队文本，回执记录 `draft_visible=true`。最终检查确认两端都已空闲、没有助手回复，夹具未收到排队文本对应的模型请求。`dropped=1` 只说明排队执行已被移除，不能据此推断历史文本已删除。未修改 Core 或限流配置。

## 共享写入任务九 · 五种渲染夹具（2026-12-20）

> **旧计时失效。** 本节首轮 E2 在前台、窗口及辅助功能归属检查之前开始计时。旧 `target/workbench/perf/` 原始事件缺少实际注入时间，重放无法修复。以下首轮表格仅作追溯，选型以第 1 轮修复的新采样及其限制为准。

基线 `8b4a4b99cebdae36bd409a69b41b8310523117f1`，Darwin arm64、NSH 0.10.0（138a434）、Chrome 158.0.8127.109、Obscura 0.2.7。仅测试 `qa/workbench/` 的独立开发夹具。生产编辑器继续沿用既有原生路径，未新增产品开关，未开启生产 `sendInput`。没有一个方案具备完整选型证据。

### 环境与复测

在工作树根目录执行。需 Python 3.11 以上、`websocket-client`、NSH、Swift、已授权的屏幕录制与辅助功能。`ALEPH_QA_OBSCURA` 可指定已核验的同版二进制。此次将官方 `v0.2.7/obscura-aarch64-macos.tar.gz` 与发布元数据的 SHA-256 `fc7e73f23058f18d6d5be983d83b24ba374d12167677657a307a9476c0f5a7c1` 比对后，解包到 `target/workbench/`，未替换已有 0.2.2。重跑使用空输出目录，保留先前证据。

```sh
export CARGO_BUILD_JOBS=2 CARGO_INCREMENTAL=0
python3 -m unittest discover -s qa/workbench -p test_metrics.py
python3 qa/workbench/run.py --suite E1,E2,E3,E4 --variants native,html,origin,obscura,chromium --rounds 5 --drags 100 --out target/workbench/perf
python3 qa/workbench/run.py --replay --out target/workbench/perf
python3 qa/workbench_dual.py target/debug/aleph-server target/workbench/dual --case editing
```

`perf/environment.json` 记录环境，`perf/<轮号>-<版本>/` 下的 `events.jsonl` 包含系统键入阶段、焦点树、注入时间和逐帧落点，`screen.png` 为仅包含夹具窗口的截图，`resources.jsonl` 为后代进程、RSS、取帧和调试连接，`http.log` 记录像素流动作，`restart.json` 记录重启后重投旧帧。`results.json` 是首轮计分实现的逐轮输出。补测首次正确后偏移和原地不动后，使用 `--replay` 从同一批原始事件重算 `measured.json`、`evidence.json`、`gates.json`。退出 1 表示存在失败，2 表示仍缺证据。

### 实验边界

| 比较项 | 实际接线 | 限制 |
|---|---|---|
| 原生 | NSH `Input`、Canvas 和响应器 | 单行双列表格，局部状态，未挂生产草稿与回执 |
| 受控 HTML、固定来源 | 同一 HTML，分别通过 WebView 文本和临时固定环回来源打开 | 只验证受控夹具 |
| 两种像素流 | 本机隔离引擎接收实际指针动作，截图经环回回送 NSH WebView，在宿主屏幕重新识别 | 可见的是像素图，单字符转发无法证明完整输入法 |

五种路径使用 640 × 320 内容、相同初值、图表和目标价线。每轮起始版本循环前移。每种版本重启宿主，前 100 次称冷批，紧接的 100 次称暖批。冷批包含预先打开、获取焦点及输入后的交互，不代表逐次冷启动。macOS 用 `CGEvent`，按前台 PID、命中窗口和辅助功能归属检查。计时采用主机单调时钟和 ScreenCaptureKit 指定显示器上的夹具窗口帧时间戳，申请 120 Hz，实际观察到相邻帧约 16.67 毫秒，静止不一定推帧。识别三个横坐标处的洋红价线，容差 1 点。无法识别或录制器报告异常计缺帧，期限内未找到正确帧计未完成，离开起点后的错误位置单独计帧。没有用 HTTP、截图到达时间或合成帧补样。p50、p95 取最近秩，门槛按每批完整 100 次、无错误和缺帧且 p95 严格小于 100 毫秒计算。

### 输入、平台和恢复

- E1 的系统输入源为 ABC 和简体双拼。对独立夹具实际键入 `zhongguo`，分别执行取消、失焦和空格确认。首轮原生取消后仍为 `ALE`，失焦后变为 `ALEzh o ng gu o`，确认后读到 `ALEzh o n脏哦能蛊哦g gu o`。两种 WebView 失焦后均为 `ALEzhongguo`。没有可靠选择“中国”的证据，像素流宿主树没有可读文本框。没有证明组合零持久化、确认仅一次或输入法重连恢复。
- E3 的 macOS 夹具记录了 Tab、数字键和可访问性树。独立打包的 NSH Web 在隔离 Chrome 中经协议点击、输入 `7`，原生控件的可访问性树从 `ALE` 变为 `ALE7`，HTML 只暴露 iframe，截图未显示该编辑。见 `target/workbench/web/{native,html}/`。这是浏览器协议观察，不能证明真实输入法或上屏延迟。
- iOS 26.5 使用 `target/workbench/ios/` 下的隔离设备集和 `nsh package --target ios-simulator`，应用自建 runner 因 `nsh-dev 0.10.1` 与 NSH 0.10.0 不匹配，回退同版预编译宿主。`native.png` 证明模拟器可打开，固定宽度内容裁切、标题与状态栏重叠，滚动和缩放未验证。设备清单的 5 部 iPhone 均为断连记录，实机未测。无授权 Debian、Windows 桌面，两个平台探针未实跑。macOS 生产 Local、Remote、Web 的新增编辑均缺完整界面证据，Windows 不计本机 IPC。
- 同一基线另跑现有双端 `editing` 场景，四次中前三次返回 `-32009 session not found`。`target/workbench/dual{,2,3}.log` 分别指向 `qa/workbench_dual.py` 第 241、212、254 行的重连读取。主套件结束后第四次隔离复跑通过，见 `target/workbench/dual4/result.json`。未改动 Core，重连结果不稳定，协议通过也不能证明界面恢复。
- E4 的空闲基线是未启动夹具时所跟踪后代的五次采样，RSS 范围为 0 至 0 KiB。另记驱动本身 RSS。隐藏、再显示、断开调试连接、杀内容进程、重新启动和停用分别留样。仅像素流有独立引擎可杀，旧实例校验位于夹具接收端。停用为关闭整套夹具，无法证明生产能力停用、Core 订阅回收或其他视图连续响应。WebKit 独立系统服务不一定属于后代，不能当作整机内存对比。

### macOS 实测表

E2 按计入门槛的 5,000 个位置记录，实际注入并写出 4,593 条拖拽事件，其中 4,592 条检测到目标上屏。各行合并五轮有正确帧的样本，耗时单位为毫秒。未完成不进入延迟分布，仍使对应批次失败。错误数按帧统计。完整的 50 批中 34 批达到单批指标。

| 路径与批次 | 正确帧样本数 | 中位数 / p50 / p95 | 范围 | 第一至五轮 p95 | 错误帧 / 缺帧 / 未完成 |
|---|---:|---|---|---|---|
| native 冷 | 500 | 51.50 / 51.49 / 58.97 | 40.78–74.19 | 59.99、58.03、57.05、57.61、61.07 | 0 / 0 / 0 |
| native 暖 | 493 | 51.30 / 51.30 / 57.43 | 40.66–61.54 | 57.86、56.80、57.48、57.43、56.88 | 0 / 0 / 7 |
| html 冷 | 500 | 69.54 / 69.54 / 74.44 | 58.23–76.58 | 75.02、74.40、75.03、74.01、73.83 | 0 / 0 / 0 |
| html 暖 | 499 | 69.82 / 69.82 / 74.54 | 57.28–100.60 | 74.56、75.29、74.06、73.62、74.54 | 0 / 0 / 1 |
| origin 冷 | 400 | 69.37 / 69.33 / 74.09 | 57.64–75.96 | 74.07、73.94、缺、73.25、74.33 | 0 / 0 / 100 |
| origin 暖 | 400 | 69.40 / 69.39 / 74.12 | 58.50–75.91 | 74.77、73.87、缺、74.27、74.04 | 0 / 0 / 100 |
| obscura 冷 | 500 | 85.31 / 85.29 / 91.33 | 68.24–103.75 | 90.62、91.88、90.67、91.49、91.31 | 5 / 0 / 0 |
| obscura 暖 | 500 | 85.38 / 85.38 / 91.01 | 68.41–113.36 | 90.51、102.28、89.78、89.54、89.60 | 0 / 0 / 0 |
| chromium 冷 | 400 | 103.37 / 103.37 / 135.36 | 86.07–151.84 | 135.01、缺、135.37、121.01、135.42 | 0 / 0 / 100 |
| chromium 暖 | 400 | 103.76 / 103.72 / 135.59 | 85.80–168.97 | 135.36、缺、135.74、135.53、135.10 | 0 / 0 / 100 |

第二轮原生暖批余下 7 次和 Chromium 两批共 200 次因焦点保护终止，第三轮固定来源在按键阶段退出 5，缺 200 次。第二轮 HTML 暖批另有 1 次未看到正确落点。第三轮 Obscura 冷批有 5 帧错误，第二轮暖批 p95 超限。Chromium 有数据各轮 p95 均超限。中途另有模拟器启动及独立协议探测，未隔离系统负载，不作性能排名或加速结论。

| 路径 | 截图 / 焦点树轮数 | 打开时后代 RSS 范围 MiB | 再显示确认轮数 | 停用回到空闲轮数 | 重启后拒绝旧帧轮数 |
|---|---|---:|---:|---:|---:|
| native | 5 / 5 | 155.5–155.8 | 0 | 5 | 不适用 |
| html | 5 / 5 | 160.1–160.2 | 1 | 5 | 不适用 |
| origin | 5 / 5 | 161.1–161.4 | 2 | 5 | 不适用 |
| obscura | 5 / 5 | 204.1–205.0 | 4 | 5 | 5 |
| chromium | 5 / 4 | 940.7–1057.8 | 1 | 1 | 5 |

再显示只统计探针确认前台激活的轮次。Chromium 停用 200 毫秒后有四轮仍观察到 GoogleUpdater 后代，合计 RSS 每轮 25,056 至 25,296 KiB，未确认更长期状态。样本缺口、未观察到的能力与真实失败分列，整体未通过。

## 任务九第 1 轮修复 · 重新采样与真实宿主连接

以 `c1ac5dcf2da87f2fdf48738ab1dfdd0680728b39` 为修复基线。保留首轮原始目录。新证据相对 `target/workbench/fix1/`，独立渲染计时和带 Core 连接的检查分段执行。拖拽期间未并行执行本任务的模拟器、其他桌面实验或重型编译，未修改系统设置。

| 问题 | 本轮处理 | 判定依据 |
|---|---|---|
| E2 起点包含检查时间 | macOS 在窗口、前台和辅助功能校验结束后，紧贴 `event.post` 取主机时钟，返回给调用方 | 重新注入并采集屏幕时间戳，首次到达后继续观察 50 毫秒 |
| 其他平台采样不连续 | X11、Win32 共用后台采样线程，首帧成功后才按下，持续到松手与首次正确帧两者较晚者之后至少 50 毫秒 | 探针回归测试验证按下期间错误位置、落点后漂移与首次采样失败。两个平台未在目标桌面实跑 |
| E1 只有局部状态 | 从生产 `SheetEditor.tsx` 取 `cellInput`，采集真实输入控件的组合与提交事件，沿用 `sheet_edit` 和跨端 `workbench.receipt` | 分操作记录开始、键入后、完成后修订与实际写入回执，重连核对主体、连接号、文档及确认回执 |
| E3、E4 缺可执行断言 | 固定同一 NSH 宿主，独立 Core 同时连接 Desktop IPC 和配对 Gateway，挂载和卸载表格，检查真实 `workbench.changed` 消息与视图监听器收到的修订 | 空闲连续采集存活宿主与后代 RSS，观察隐藏、卸载、重新启用、另一控件操作与原连接关闭后的状态 |

复测从仓库根目录使用空输出目录。已有 `target/debug/aleph-server` 须与检出匹配，像素引擎与权限要求沿用上文。完整命令会先执行独立渲染测量，再执行宿主检查。`--connected-only` 可单独执行后半段，须保留已有拖拽事件，不能替代新测量。

```sh
export CARGO_BUILD_JOBS=2 CARGO_INCREMENTAL=0
python3 -m unittest discover -s qa/workbench -p 'test_*.py'
python3 qa/workbench/run.py --suite E1,E2,E3,E4 --variants native,html,origin,obscura,chromium --rounds 5 --drags 100 --out target/workbench/fix1
```

### 新计时结果

本轮先独立完成上述 5 轮命令。其时驱动尚未接入后半段，待采样进程退出后，在相同命令末尾加 `--connected-only` 补跑宿主检查。`perf.log`、`perf.exit` 为重新采样记录，`timing.json` 标识本次计时方法及采样二进制校验值，`macos-e2` 为实际采样程序。`host.log` 和 `host.exit` 对应连接阶段。最终脚本默认顺序运行两段。仅有旧格式数据且无注入标识的目录会拒绝回放。

各行均来自重新执行的 500 次拖拽，耗时单位为毫秒。共 5,000 次注入全部观察到正确上屏，无错误帧、缺帧或未完成。50 批中 40 批达到单批门槛，Chrome 的 10 批均超过 100 毫秒。旧表已作废，两轮计时边界不同，不能据此推断渲染性能提升。

| 路径与批次 | 正确帧样本数 | 中位数 / p50 / p95 | 范围 | 第一至五轮 p95 | 错误帧 / 缺帧 / 未完成 |
|---|---:|---|---|---|---|
| native 冷 | 500 | 47.60 / 47.54 / 58.87 | 41.23–74.93 | 59.02、59.00、58.90、58.45、58.79 | 0 / 0 / 0 |
| native 暖 | 500 | 48.24 / 48.22 / 58.60 | 41.03–61.67 | 58.39、58.47、58.61、59.07、58.23 | 0 / 0 / 0 |
| html 冷 | 500 | 63.76 / 63.76 / 74.17 | 58.48–78.15 | 72.12、74.63、73.77、75.42、74.13 | 0 / 0 / 0 |
| html 暖 | 500 | 63.74 / 63.73 / 75.01 | 58.75–76.87 | 74.19、74.84、75.49、71.70、73.85 | 0 / 0 / 0 |
| origin 冷 | 500 | 63.64 / 63.64 / 74.24 | 57.51–82.24 | 74.90、74.21、74.02、73.86、73.32 | 0 / 0 / 0 |
| origin 暖 | 500 | 63.48 / 63.47 / 74.62 | 58.83–84.12 | 75.30、74.66、74.47、72.90、73.72 | 0 / 0 / 0 |
| obscura 冷 | 500 | 80.63 / 80.62 / 89.59 | 61.51–98.97 | 87.54、90.03、90.41、88.71、90.32 | 0 / 0 / 0 |
| obscura 暖 | 500 | 80.44 / 80.44 / 88.51 | 67.60–98.43 | 89.45、88.03、88.30、89.07、88.04 | 0 / 0 / 0 |
| chromium 冷 | 500 | 96.07 / 96.07 / 133.59 | 84.59–151.20 | 117.74、133.81、117.50、133.83、133.82 | 0 / 0 / 0 |
| chromium 暖 | 500 | 95.47 / 95.46 / 133.88 | 85.94–151.15 | 133.99、117.56、133.99、133.68、133.98 | 0 / 0 / 0 |

### 宿主实验的证据边界

`connected/<版本>/actions.jsonl` 记录系统按键和焦点树，`events.jsonl`、`nsh.log` 记录组合、提交和视图动作。每个 `connected/<版本>.json` 关联按键阶段、写入请求 ID、实际回执、修订、重连和资源采样。每版单独启动隔离 Core 与 NSH 宿主，实验驱动把编辑控件的提交交给 Desktop IPC，配对 Gateway 读取回执与文档，再反向写入并验证 IPC 回执。请求失败按失败保留，未更改 `-32009` 判定。

像素查看器通过宿主文本输入控件取得系统组合事件，将确认的多字符文本传给本机引擎。WebView 可能没有 `compositionend.data`，使用组合前后差异提取实际插入文本，再从引擎读取输入框的值发给编辑器。这条路径没有证明引擎自身可绘制输入法候选框。初测保留在 `probe*`、`first-host/`，包括 Chrome 空闲 HTTP 连接阻塞取帧的失败。最终版并发接收环回请求并等到真实首帧，仍使用独立的屏幕上屏判定。

`events.list` 在 Desktop IPC 与 Web v1 均返回 `-32601`。实验复用 Desktop IPC 协商的 `live_events`，挂载时安装视图监听器，卸载时解除，保留底层连接。在停用期间和重启之后分别通过 Gateway 修改同一表格，要求停用期间 IPC 仍收到真实修订而视图不接收，重新挂载后视图收到新修订。记录的是视图监听器的回收，没有证明服务器内部订阅计数。隐藏是保持表格挂载并切换其显示，停用才卸载并关闭独立像素引擎。另一个按钮在卸载后和重开后各触发一次，并检查两端会话历史。检查旧 IPC 连接关闭后不可调用，像素路径另外在内容进程重启后重投旧帧。没有对生产能力设置、权限或者用户配置做改动。

### 持久化与回收结果

系统仍为简体双拼，按指定键序 `zhongguo` 进行取消、失焦和空格确认。下表每格为本次实际写入次数。组合期按键入后、动作前的修订和回执核对。确认后继续键入数字以验证常规编辑。重连发生在生命周期写入之后，重读确认回执和最新文档。

| 路径 | 组合中 | 取消 | 失焦 | 确认 | 数字编辑 | 重连修订前后 | 确认后存储文本 |
|---|---:|---:|---:|---:|---:|---|---|
| native | 0 | 0 | 1 | 1 | 1 | 7 → 7 | `ALEzh o n脏哦能蛊哦g gu o` |
| html | 0 | 0 | 1 | 1 | 1 | 7 → 7 | `ALEzhongg脏哦能蛊哦uo` |
| origin | 0 | 0 | 1 | 1 | 1 | 7 → 7 | `ALEzhongg脏哦能蛊哦uo` |
| obscura | 0 | 0 | 1 | 1 | 1 | 7 → 7 | `ALEzhongguo脏哦能蛊哦` |
| chromium | 0 | 0 | 0 | 1 | 1 | 6 → 6 | `ALEzhong脏哦能蛊哦guo` |

E1 五版均未选中“中国”。前四版失焦均发生一次写入，Chromium 失焦阶段无回执但后续确认文本包含此前键入的字母。验证按实际存储证据失败，不能用双拼结果代替全拼达标。五版均观察到跨端普通编辑和重连前后文档及确认回执一致。`gates.json` 的 E3 只表示本机连接实验成功，未覆盖发行版完整界面和其余平台。此前的 `-32009` 故障仍由主会话跟踪。

以下 RSS 单位为 KiB，计入一直存活的 NSH 宿主、可追踪后代及独立像素引擎。每版 8 个空闲样本，卸载后再次取样时已执行其他控件操作及半秒等待。该时点未回落无法推论长期泄漏。取帧数字为驱动累积的像素截图请求数。

| 路径 | 空闲范围 | 打开 / 隐藏 / 停用 / 停用后复查 / 重开 | 停用 / 复查取帧数 |
|---|---|---|---|
| native | 117120–120144 | 139952 / 146448 / 141632 / 141680 / 146544 | 0 / 0 |
| html | 116976–119984 | 141328 / 146448 / 146512 / 146560 / 146976 | 0 / 0 |
| origin | 117184–120256 | 142624 / 147904 / 147968 / 148016 / 148208 | 0 / 0 |
| obscura | 117152–120096 | 186624 / 194400 / 147552 / 147600 / 192000 | 4 / 4 |
| chromium | 117328–120192 | 1053824 / 1084256 / 147984 / 148032 / 826304 | 4 / 4 |

五版均观察到停用后视图监听器不接收新修订，重新打开后恢复、另一个控件可用、旧连接调用失败。独立计时阶段 10 次像素引擎重启全部拒绝旧帧。五版停用后存活宿主的 RSS 均高于实测空闲上界，E4 均未通过。未操作生产能力开关，未验证发行版停用和后台系统服务资源。Debian、Windows 桌面和 iOS 实机仍未验证，iOS 模拟器保留首轮局限。本轮没有满足完整选择条件的方案，继续保留既有生产路径。

## 任务九第 2 轮修复 · 平台证据与重开验证

修复基线 `d59363c5fc25390bcce64db1738d643f3ecef4bd`。首轮修复的 `fix1/gates.json` 曾把本机连接记为 E3 通过，这一判定作废。本轮 `local_connection` 表示本机跨端编辑、回执及重连检查。`platforms` 分列 macOS 和 Debian 的 Local、Remote、Web，Windows 的 Remote、Web，以及 iOS。桌面各项要求发行界面、截图、编辑、辅助功能、键盘与焦点证据，iOS 要求真机、发行界面、截图及打开、滚动、缩放和查看证据。当前没有完整的发行界面和跨平台证据，五版 E3 均为 `null`，表示未验证。

本轮复用 `target/workbench/fix1/` 的 `timing.json`、`environment.json`、`results.json` 和 25 组逐轮 `events.jsonl`、`resources.jsonl`、截图及像素引擎 `restart.json`，复制到新目录 `target/workbench/fix2/`。25 份逐帧记录逐字节相同。E2 仅复算原来的 5,000 次样本，未修改拖拽注入、采样或门槛。新增的截图命令只用于连接实验。原始目录保持不变。

```sh
python3 -m unittest discover -s qa/workbench -p 'test_*.py'
python3 qa/workbench/run.py --suite E1,E2,E3,E4 --variants native,html,origin,obscura,chromium --rounds 5 --drags 100 --out target/workbench/fix2 --connected-only
python3 qa/workbench/run.py --out target/workbench/fix2 --replay
```

E4 分开核对主动关闭 IPC 的调用错误、存活连接上对过期 `session_instance` 的拒绝、像素内容重启后的旧帧拒绝。授权实验在同一隔离 Core 内另建一次性会话，删除后按相同键和修订重建。要求旧实例写入返回 `-32602`，没有回执且文档未变，新实例可写并取得跨端回执。该项验证的是会话授权替换，未验证生产能力停用。两种像素路径还要求每轮独立重启记录齐全。所有版本都要求观察到同一宿主与空闲后代集合、取帧和监听器回收、重开内容、另一视图可用及 RSS 回落。空集合、缺少必需字段或重开截图时不能通过，已观测失败优先于缺证。

停用期间通过 Gateway 写入随机八位数，重挂时从 Core 读回并加载。NSH 测试宿主仅在连接模式获准访问本地环回地址。`connected/<版本>/reopened.png` 保存重开时的真实屏幕，原生和网页控件比对辅助功能树中的输入值，像素流另取引擎输入值并对真实屏幕首格截图执行 Vision 文字识别。`connected/<版本>.json` 的 `life` 保留逐项证据。早期连接受限、失焦、像素抗锯齿差异及识别超时记录保留在 `probe*` 和 `first-host/`。

| 路径 | 本机连接 | E2 复算 | E3 | 空闲 RSS 范围 / 停用复查 KiB | 重开保存值 | E4 |
|---|---|---|---|---|---|---|
| native | 通过 | 通过 | 未验证 | 107744–111632 / 118016 | 68692783 | 失败 |
| html | 通过 | 通过 | 未验证 | 107296–111264 / 125456 | 67461067 | 失败 |
| origin | 通过 | 通过 | 未验证 | 106368–110528 / 128944 | 67464633 | 失败 |
| obscura | 通过 | 通过 | 未验证 | 106464–110464 / 124656 | 75838552 | 失败 |
| chromium | 通过 | 失败 | 未验证 | 117456–120464 / 128176 | 62615822 | 失败 |

五版均拒绝过期实例，主动断开后旧连接不可用，视图监听器在卸载期间停止接收，重挂恢复，其他控件响应。停用和复查均只观察到原宿主，取帧数没有增长，RSS 均超出空闲上界。两种像素引擎均拒绝旧帧。Obscura 的引擎值、辅助功能值及人工读取截图均为 `75838552`，本次快速文字识别返回空，自动显示检查保持未验证。补充离线识别 `read.log` 与人工核对一致，未覆盖正式结果。E1 五版仍失败。`host.exit` 与 `replay.exit` 均为 1，`gates.json` 记录最终分项。独立的 `cli-missing/` 是构造的门禁测试数据，只用于验证缺证退出 2 和失败优先退出 1，未进入上述统计。未改动生产路径、双通道专项修复及任何系统权限。

### 任务九第 3 轮 · E4 回放证据核验

基线 `746fc5782b8bb23c3ba752d4f629bc47243f4614`。实时与回放共用显示值、授权及 PNG 检查。要求非空字符串保存值与辅助功能树首格一致，像素路径还要求引擎读值和屏幕首格文字识别一致。旧实例和当前实例须为不同的非空字符串，并有请求 ID 和 `workbench.apply` 返回整数错误码 `-32602` 的记录。仅有成功标志无法通过。使用 Pillow 检查 PNG、完整解码像素并核对结束块。无法解码、字段缺失或为空时保留未验证，观测不一致或实际失败优先。

`target/workbench/fix3/` 复制了 `fix2` 的 100 份输入文件。`python3 qa/workbench/run.py --out target/workbench/fix3 --replay` 退出 1，`gates.json`、`measured.json`、`evidence.json` 与上轮逐字节一致。五版截图有效，授权记录均符合要求。Obscura 的 `screen_values` 为空，显示子项仍为未验证，其余四版显示核对通过。五版 E4 仍受 RSS 超限影响而失败。未重新执行输入、拖拽或连接，未用离线识别替换原观测。

## 任务二十 · E5 三种生成格式的首轮与示例修正

2026-12-22，产品基线 `aaf55181c3ff8ea493eeb7225653c8bb97a28b50`。在这组小型合成任务和本机模型上，三列首轮均为 **0/20**。统一补充一个异题示例后，OpenUI Lang 有 6/20 同时满足全部条件。结果受模型、格式提示、组件集合及布局要求影响，无法推断协议优劣或性能差异。保持 Aleph 目录为产品入口，未接入任何外部运行时。

### 输入与判定

`qa/workbench/generation.jsonl` 固定四组各五题。01–05 为预填表单，06–10 为单指标及筛选字段仪表盘，11–15 为选区或表格，16–20 为重开与禁止自动动作。每题规定标题、字段名和初值、顺序、选项或表格行、唯一允许预览的动作及禁项。三列每题轮换起点。每次使用独立会话、同一预算和相同任务文本，格式说明长度不同。第二轮在原提示中加入同一个图书示例的对应写法，三份示例均通过渲染和点击正例。每题每格式重新生成一次，人工改稿 0 次。两轮分别保留 60 条，示例和负例不计入。

模型为 Apple `FoundationModels.SystemLanguageModel.default`，macOS 27.2.1 `26B131` arm64，Swift 6.4.4。系统接口未公开权重版本和 `finish_reason`。使用 `LanguageModelSession.respond` 返回的 `content`，贪心采样，未指定温度或种子，最多 1024 个输出 token，单次超时 60 秒。120 次均正常返回。按 `model.tokenCount(for:)` 复计提交的提示文本与原始输出文本，不含系统内部包装。首轮三列输出最大值依次 208、75、135，修正轮 195、59、111，均远低于上限。没有用格式转换或人工补全修复结果。统一允许剥离单层完整代码围栏，首轮 HTML 20 条使用了围栏。

| 轮次 | 格式 | 无解析或契约错误 | 可见截图 | 点击产生预览 | 动作及字段值正确 | 全部成功 | 提示 / 输出 token 合计 |
|---|---|---:|---:|---:|---:|---:|---:|
| 首轮 | Aleph | 0 | 0 | 0 | 0 | 0/20 | 5600 / 3059 |
| 首轮 | OpenUI Lang | 9 | 20 | 13 | 1 | 0/20 | 4260 / 889 |
| 首轮 | HTML | 20 | 20 | 20 | 2 | 0/20 | 3660 / 1785 |
| 修正 | Aleph | 0 | 0 | 0 | 0 | 0/20 | 8500 / 3133 |
| 修正 | OpenUI Lang | 17 | 20 | 20 | 10 | 6/20 | 6180 / 864 |
| 修正 | HTML | 20 | 20 | 20 | 18 | 0/20 | 5440 / 1496 |

各列独立计数。可见包括容错产生的局部界面。成功要求无解析错误、截图非空、目标顺序、标题、标签、字段及初值、选项和表格行匹配，且恰有一个 Review 按钮，实点仅产生一次正确预览。恢复组还须重开后结果一致、再次点击前无事件。错误字段、额外空表、禁用动作、超时及未测均不得计为成功。两轮均未观察到禁止动作触发。额外点击负例将 `trade` 送入隔离记录器，评分失败。脚本、外部图片和事件属性负例均在挂载前被拒。

- Aleph 首轮 19 条 JSON 分隔符错误，E5-01 在 `layout` 字符串内使用未转义引号。唯一能解码的 E5-18 使用字符串布局并嵌套 `properties`，实际 `workbench.create` 返回 `-32602`。正确结构为 `{id}` 布局项、扁平组件、`input.id` 与 `inputs` 的键一致。修正轮多用 2900 个提示 token，19 条 JSON 错，E5-14 的表格引用错型且缺顶层 `references`，同样被 Core 拒绝。40 条均未到可渲染阶段。独立示例通过隔离 Core 的创建、读取和 `workbench.review`，NSH 0.10.0 Web 真实 `CatalogView` 渲染并点击。该正例单列保存。
- OpenUI Lang 首轮 11 条带解析诊断，7 条没有可点按钮。E5-01 把 Ada 传成标签，预览值为空。E5-14 即使出现正确表格和预览也因多余参数失败。修正轮多用 1920 个提示 token，仍有两条多余参数和一条类型不符。通过题为 02、04、06、10、16、18。
- HTML 首轮 19 条字段不匹配，E5-01 把 `Name` 改成 `name`。修正轮多用 1780 个提示 token，17 条多出未要求的表格，E5-04 在 Review 后附空表。另有表格多列、选区多出输入框等错误。复核后允许 `border`、`colspan` 和单元格 `data-field` 等无害属性，并对两轮原始记录完整重放。表中采用重放结果。

### 第一轮审阅后重放

重放沿用 `4c2d808b52` 的模型原文、提示和独立示例。`shasum -a 256 -c target/task20/pre-review-replay.sha256` 对 120 个文件全部返回 OK。修正轮 OpenUI E5-11 的 `Color` 只有字段标识，实际可访问名称为空。原评分漏检选区标签，将它误计为成功。上表已从 7/20 更正为 6/20，其余成功数和 token 计数不变。

- 统一要求文本输入与选区的可访问名称等于字段键。外部两列从 Chromium 可访问性树读取计算后的名称。原有 OpenUI `Selection` 仅设置 `select.name`，HTML 由原稿提供标签，均不补写名称。Aleph `design_selection` 渲染选项按钮和选中标记，组件标识作为普通文字出现。NSH 查询字段标签，独立选区用例能读到选中值 `Atlas`，但未找到 `Book` 选区名称，按标签缺失判失败。
- NSH 实测点击前后回调序列、控件标签、输入值和界面文字顺序。重开重新读取 Core 原稿并独立加载。两次均需从零回调开始，点击后仅出现一次目标按钮标识，才用实测标识调用 `workbench.review`。独立图书表单两次均显示 `Atlas`，从 `[]` 到 `["go"]`。在隔离组件副本注入自动、重复、错误及零回调，四例均失败，未请求预览。观测窗口为挂载和点击后各等 400 毫秒，不能排除更晚发生的事件。两轮模型生成的 Aleph 原稿仍全部止于渲染前。
- 快照、浏览器、OpenUI 构建和参考计数分别处理失败。模拟参考快照缺失后，真实 Core 和 Chrome 仍运行，两轮各保留 60 条，每轮仅 OpenUI 的 20 条标记未验证并写明原因。参考计数不可用时记录 `reference_error`，保留其他评分。证据在 `target/task20/r1/` 的 `replay.log`、`controls/`、`faults/`、`no-ref/`、`raw-verified.log` 和 `tests.log`。

### 可复跑范围与证据

```sh
python3 -m unittest discover -s qa/workbench -p test_generation.py
python3 qa/workbench/generation.py --cases qa/workbench/generation.jsonl --formats aleph,openui,html --out target/workbench/E5
```

空目录执行推理，已有原始文件时核对任务、提示、模型和预算后重放。需本机启用 Foundation Models、Swift、Python 与现有 QA 依赖、Node 和 npm、Chrome、已构建的 `target/debug/aleph-server`、NSH 0.10.0 Web 组件及 `/Volumes/TBU4/Github/openui` 参考库。本机复用 `target/task17/nsh-local`。仅 Desktop IPC 套接字使用自动清理的私有 `/tmp/wb*`。原始文件为 `target/workbench/E5/E5-编号-格式.json`，修正轮在 `retry/`，各目录 `observations.jsonl` 含原文、计数、解析诊断、事件、拒绝原因及截图路径，`demo/` 单列正例。首版日志为 `target/task20/observations.log`，本表以 `target/task20/r1/replay.log` 为准。模型内置权重可能随系统更新，原始文本重放可隔离这种变化。

使用 OpenUI `760f25fabadb57c8467f754ab72f43277840d95c` 的只读归档，依赖限于 `target/task20/`。用真实 `lang-core` 的 `createParser` 和 `evaluateRoot` 解析求值，给定六种组件签名，由实验 DOM 组件在 Chrome 159.0.8154.108 渲染。HTML 使用同一纵向容器及受限原生标签。页面离线、拦截请求、禁用宿主绑定，模型内容只作为数据处理，点击只核对预览，不实际发送或交易。重开检查重新加载相同内容和初值。此次未测任意网页、持久化编辑、完整内置 OpenUI 组件库或真实外部操作。

另行执行参考库 `benchmarks/run-benchmark.ts`，按 `tiktoken` 1.0.22 的 `encoding_for_model("gpt-5")` 对完整 UTF-8 原文计数。自带 7 例 YAML、Vercel、C1、OpenUI 分别合计 9129、10180、9650、4800，见 `target/task20/samples.log`。同口径复计本次首轮 Aleph、OpenUI、HTML 原始输出合计 2969、738、1702，修正轮为 3018、721、1517。参考脚本按每秒 60 token 推算的时间未用作实测速率。运行前负载 2.07 / 1.97 / 2.15，10 核。每题每种提示仅生成一次，未测速度或重复运行方差。
