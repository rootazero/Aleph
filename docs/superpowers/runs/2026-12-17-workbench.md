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

## 任务二十一 · 联合验收（2026-12-22）

### 版本和运行方式

本轮在 `codex/right-pane-foundation` 上使用 Apple M4、10 核、16 GiB、macOS 27.2.1（26B131）、NSH 0.10.0、Node 26.13.1。重建 `dac5ae9c90707ab4e707da640d9a9a0949d17ebd` 基线。候选发行服务和桌面宿主来自 `15187ea225f0ca01c7b87f6029eb93c6732c7ea3`。`4d7bd6c24d` 仅修正三个 QA 文件的协商预期，`2973d8fda6` 仅校对两个 `#[cfg(test)]` 清单。产品实现没有变化。工作树内 `target/task21/commands`、`*.log`、`*.exit` 和 `target/workbench/{before,after}/archive.commit` 分别记录命令、日志、退出码和归档版本。原始证据仅保存在本机 `target/`。

| 发行产物 | 基线 SHA-256 | 候选 SHA-256 |
| --- | --- | --- |
| `aleph-server` | `5bf87f68c376923d8db7bda99f488e9089e4aad327608a8919ac72921f842e1a` | `f9cd558c0f264ec153745147f0bdb897d21ad8208bebf0f6cc18f13afd81413f` |
| `aleph-nsh-shell` | `43a0c57f0a49121506256d742764acf19299f6bc0bcde6da77082cf92a1c38bf` | `f5efbcc29df27522ffd2e9b90e7095140bfc4689e84c3d7f0b12ae98cf6189f2` |

新检出须取得锁定的 `skills` 和 `plugins` 子模块，安装带 Web 组件的 NSH、`websockets>=15,<17` 和根目录 `package-lock.json` 中的 `ws`、`esbuild`。`all` 使用 Node 26 的模块加载钩子。基准脚本通过 `git archive` 隔离源码，复用每个输出目录中的同版产物。换提交请使用干净的验收工作树，保留旧证据。以下复测示例在待测提交根目录执行。`E6` 要求 `after/archive.commit` 与当前 HEAD 相同。本次 E6 在 `15187ea225` 完成，后续 QA 提交复核了同一服务的 SHA-256。

```sh
python3 qa/workbench/baseline.py --commit HEAD --out target/workbench/after
server=target/workbench/after/source/target/release/aleph-server
python3 qa/workbench_dual.py "$server" target/workbench/all --case all
python3 qa/auto_mode_dual.py "$server" target/workbench/auto
python3 qa/research_dual.py "$server" target/workbench/research
python3 qa/workbench/run.py --suite E6 --out target/workbench/E6
python3 qa/workbench/run.py --suite E1,E2,E3,E4 --variants native,html,origin,obscura,chromium --rounds 5 --drags 100 --binary "$server" --out target/workbench/perf21
```

### 双端、恢复和授权

[双端驱动](../../../qa/workbench_dual.py)在同一服务同时连接 Desktop IPC 与配对 Gateway v1，每个场景交换连接先后。补测前的 `all` 退出 0，13 项、36 轮。下表保留初轮范围，最新逐类结果见下文。`target/workbench/all/<场景>/result.json` 记录连接、事件、断言和结果。旧版协商初次缺少 `ws`，隔离安装锁定依赖后复测，第 11 轮发现 QA 漏算 `catalog`。两次均按 12/13 记录。改用独立有序预期后，2 个 Core × 3 个生产客户端 × 2 种顺序的 12 轮协商全部通过，覆盖旧客户端、仅支持原八项的版本及新版。真实客户端探针分别连接，协议探针同时在线。全程不等同于两台设备同时执行图形操作。

| 证据目录 | 操作和核对结果 | 范围限制 |
| --- | --- | --- |
| `baseline`、`legacy`、`negotiation` | 共享会话、排队和取消、断开网络后 IPC 存活、旧研究和画布重开、文件作用域、目录顺序、禁用状态与权限 | 托盘、活动、审批和浏览器没有逐项重跑七种资源操作。浏览器与原型预览在网络端不可用 |
| `resources`、`editing`、`sheet` | 真实 `workspace_document` 与 Panel 同版本竞争，后到者冲突且无回执，重连和重启后读取一致。表格结构编辑、粘贴、撤销、重做、预览、会话换代与撤权 | Panel 编辑序列取自真实组件，双端提交用协议回放 |
| `report`、`export` | 插入后另端改源表，周报副本保持原值。正文与副本同版修改、撤销，取消对话不改原稿。可重开，撤销授权后复制及导出未写入。两端交替在同一会话切换 Design、Research、Trade、Code、Chat、Auto、Work，每步回读原表和周报 | 比较指定版本和导出回执。未按每种文件类型逐一做进程崩溃恢复 |
| `design` | 关联可见画布、两人修改同一图元、过期撤销被拒、原稿重开、旧会话关联拒绝、撤权 | `target/task21/probe-candidate.log` 另用 NSH 脚本化 RPC 依次打开设计稿、普通网页、待审批，回到设计稿输入保留，未触发审批。未在真实浏览器与实际审批服务连用时验证这一整段操作 |
| `ledger`、`trade-mode`、`trade` | 切换不创建委托或播放，双视图一个时钟、同步暂停、冻结与撤单、成交、无下一行情、旧命令拒绝、跨主体拒绝、重连和重启不重复记账 | 只覆盖模拟交易，未对接实盘。协议验证不能证明图表手势的设备表现 |
| `catalog` | 分块恢复、重复提交、重启后查收、修改内容或模型后的旧确认拒绝、旧引用不可见、未授权主体拒绝、显式保存和刷新 | 未以两个图形账户逐个切换全部表单和仪表盘，对话取消未替代生成中断测试 |

`target/task21/auto/dual.json` 记录 14 次执行、4 组 Auto 重叠和 6 组执行重叠。`target/task21/research/receipt.json` 两种顺序各先到方获胜，重连成功、两次异会话拒绝。两脚本均退出 0。`qa/workbench/remote.py` 驱动真实桌面 Remote Handle 对新旧 Core 两次退出 0，见 `target/task21/remote-{before,after}.log`。在本机连接隔离服务，没有测跨主机网络。Auto、E6 和 all 的 HTTP 夹具日志出现 `ConnectionResetError`，未使回执断言失败。

E6 单独重跑 `resources`、`ledger`，`target/workbench/E6/result.json` 记录发行二进制哈希，退出 0。两个写者基于版本 1，IPC 先到时用户胜，网络先到时工具胜，每次恰有一个版本 2。模拟账本在撤权、重启与再次提交旧请求后没有增加成交或播放时钟。

### 逐类验收与第二轮复核

第一轮 `5e4114d374eb818777250db68132f995be547dac` 补测只改 QA 与 Panel 测试，复用上表 `15187ea225` 的发行服务。原始结果保留在 `target/workbench/all/`。补测目录为 `target/task21/r1/5e4114d374eb818777250db68132f995be547dac/`，其中 `commands` 记录命令和退出码，`before.log` 和 `after.log` 核对两版服务与宿主哈希。复测时请指定新的输出目录。

```sh
server=target/workbench/after/source/target/release/aleph-server
out=target/workbench/review-$(git rev-parse HEAD)
python3 qa/workbench_dual.py "$server" "$out/legacy" --case legacy
python3 qa/workbench_dual.py "$server" "$out/design" --case design
python3 qa/workbench_dual.py "$server" "$out/all" --case all
```

[汇总规则](../../../qa/workbench/acceptance.py)按 13 个视图分别核对七种操作，其中目录组件的表单和仪表盘各占一行。`all/result.json` 中 `scenarios_passed` 只描述子场景退出情况。`matrix` 各格按 `source` 定位到子回执和 JSON 指针，`assertion` 指向实际检查，`actual` 保存结果。`live_rpc` 表示对发行服务发出请求，模型和业务数据由测试提供。`panel_fixture` 表示在整页 Panel 上使用脚本化宿主，附具体测试名和日志。缺项、证据不足或任何适用操作未通过时，`complete` 和 `passed` 为假，`all` 退出非零。

`legacy`、`design` 单独执行均退出 0。`all` 的 13 个子场景共 36 轮，全部执行成功。**逐类验收未通过，`all` 退出 1。** 原回执记录 90 格通过。复审发现设计稿只增加了并行读取连接，原写入连接仍然在线，撤销该格的通过判定。第一轮更正后为 89 格通过、1 格失败、5 格未验证、3 格不适用。

第二轮 QA 提交 `0e0fa7ed54b7707bf1e2d8a16067bae809973eff` 复用相同发行产物。**本轮 `legacy`、`design` 和 `all` 均退出 0。** 13 个场景共 36 轮，98 格中 84 格有真实协议证据、11 格有整页夹具证据、3 格不适用，无失败或未验证项。这个结论仅覆盖下表操作。性能、生成质量、输入法、资源回收和跨平台的发布限制仍然有效。

- 证据位于 `target/task21/r2/0e0fa7ed54b7707bf1e2d8a16067bae809973eff/`，含 `commands`、`all/result.json`、各场景回执、日志及 `audit.log`。两轮设计稿分别用 Desktop IPC 和 Gateway 独立读取，退出后旧连接重读分别得到 `write to closed file` 和 `ConnectionClosed`。再以同一主体重新连接，逐项比较关联键和完整画布，版本均为 3。`all/design/result.json` 中 `runs/*/observations/design_draft/disconnect/actual` 记录连接顺序、两个标识、主体、资源键、版本和旧连接拒绝结果。
- 运行 `legacy` 和 `all` 时使用[桌面浏览器夹具](../../../qa/nsh_desktop_browser.py)的 `stage_development_server`，通过[安装脚本](../../../scripts/install.sh)在 `/private/tmp` 中私有的 0700 临时目录安装服务和相邻的 `aleph-browser-provider`，退出时自动清理。服务 SHA-256 与上表一致，提供程序 SHA-256 为 `36dc39021d16698ce9bf794f8184424d260e0ce48e46dfaf7730bb7480656a68`。把上述命令的服务参数替换为夹具返回的路径，并设置 `ALEPH_QA_OBSCURA` 指向 `target/workbench/obscura` 的绝对路径。测试配置只在隔离环境中允许访问本机页面，保留安装路径信任检查。此次引擎为 Obscura 0.2.7。
- 两轮均由 Desktop IPC 打开本机 HTTP 页，两个 IPC 连接同时读取同一标签。独立连接关闭后新连接回读原标签画面，再显式关闭标签并确认列表中已无旧标识，重开同一地址获取新标识。`all/legacy/browser-*.jpg` 保存首次打开、重连和关闭后重开的六张截图，页面标题均为 `Other tab`。下表“协议”和“夹具”分别表示通过的证据类型。

| 视图或资源 | 首次 | 取消 | 重开 | 并发 | 断线 | 撤权 | 异会话 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `files` | 协议 | 夹具 | 协议 | 协议 | 协议 | 协议 | 协议 |
| `canvas` | 协议 | 夹具 | 协议 | 协议 | 协议 | 协议 | 不适用 |
| `research` | 协议 | 协议 | 协议 | 协议 | 协议 | 协议 | 协议 |
| `browser` | 协议 | 协议 | 协议 | 协议 | 协议 | 不适用 | 不适用 |
| `design` | 夹具 | 夹具 | 夹具 | 夹具 | 夹具 | 夹具 | 夹具 |
| `tray` | 协议 | 协议 | 协议 | 协议 | 协议 | 协议 | 协议 |
| `activity` | 协议 | 协议 | 协议 | 协议 | 协议 | 协议 | 协议 |
| `approvals` | 协议 | 协议 | 协议 | 协议 | 协议 | 协议 | 夹具 |
| `design_draft` | 协议 | 夹具 | 协议 | 协议 | 协议 | 协议 | 协议 |
| `sheet` | 协议 | 协议 | 协议 | 协议 | 协议 | 协议 | 协议 |
| `document` | 协议 | 协议 | 协议 | 协议 | 协议 | 协议 | 协议 |
| `trade` | 协议 | 协议 | 协议 | 协议 | 协议 | 协议 | 协议 |
| `catalog` | 协议 | 协议 | 协议 | 协议 | 协议 | 协议 | 协议 |
| `dashboard` | 协议 | 协议 | 协议 | 协议 | 协议 | 协议 | 协议 |

- `legacy` 中断未完成的托盘上传，核对条目未发布且无法读取。`export` 用另一会话固定同一产物时被拒。活动测试先用 `scratchpad` 写入唯一计划，再停止该轮，确认两端步骤未变。审批测试按会话和命令匹配待处理记录，拒绝后核对另一端已移除。三类均按实际记录核对两端同时读取、重连与撤权。
- [研究驱动](../../../qa/research_dual.py)对真实研究任务停止、竞争与跨会话拒绝进行检查。画布和文件并发项核对双端读到同一对象或字节。表格与周报取消项核对取消对话后原稿不变。表单和仪表盘取消项在审核后关闭连接，核对未提交消息且保存内容未变。并发包含同时读取、同一基础版本的竞争修改和过期写入拒绝，具体以每格断言为准。
- [画布整页测试](../../../interfaces/panel/modules/chat/CanvasEditor.test.tsx)验证同一会话中设计稿输入提示、切到普通网页、查看审批再返回时保留草稿且不提交决定。结合 [App 测试](../../../interfaces/panel/App.test.tsx)核对原型预览的迟到响应、断线清屏、会话拒绝及跨会话隔离。原型的七项均为夹具。文件预览、画布和设计稿的取消，以及审批的异会话过滤也只在夹具中验证。
- 第一轮复测直接使用外置卷中的服务。两种连接顺序均因 `/Volumes/TBU4` 上的浏览器提供程序安装路径不满足信任检查而失败。没有更改卷权限。标签未创建，后续关闭、重开、并发和断线均未验证。整页夹具的标签切换、恢复和隐藏后停止取帧另见 `legacy/panel-*.log`，不计入真实浏览器结果。浏览器标签按本机标签标识及代次访问，配对设备撤权和异会话不适用。普通画布按主体和画布标识读取，异会话关联另由设计稿检查。

### E5 原文重放

保留任务 20 的首轮与示例修正轮 JSON。对原始目录和隔离副本，在运行前后分别执行 `shasum -a 256 -c target/task20/pre-review-replay.sha256`，四次各 120 个 OK。使用候选归档的 `qa/workbench/generation.py` 和 `generation.jsonl`，在独立目录中把脚本固定的 `target/debug/aleph-server` 指向候选发行服务。三份独立示例均成功。两轮各 60 条，所有格式禁止动作均为 0。评分脚本退出 0，首轮 Aleph、OpenUI、HTML 均为 0/20，示例修正后分别为 0/20、6/20、0/20。Aleph 两轮均未解析出合格原稿。原文和 token 数与任务 20 复核表一致，没有重新调用模型。见 `target/task21/replay/target/workbench/E5/{,retry/}observations.jsonl`、同目录图片和 `target/task21/replay-verified.log`。

### 手写实现和条件分支

以 Git 两版源码的 Tree-sitter 叶节点所占行计数，排除空行、注释、测试文件及标注测试的 Rust 节点。分支统计 TS、Rust 的 `if`、三元、`switch` 分支、`match` 分支和 JSX `<If>`。未把短路运算符单独计数。共享入口统计 `Chat.tsx`、`WorkspacePane.tsx` 和拆出的 `Workbench.tsx`、Panel Rust 绑定、共享 Rust 状态机。投影包括协议 `PanelPlacement` 到目录生成部分、`panel_capabilities.rs`、共享 `projection.rs`、Panel `view.ts`。八项只算下表入口组件，不展开全部依赖。共享文件中新增能力接线也在分母与分子的同一文件边界内。逐文件证据在 `target/task21/{count.py,counts.json,added.json}`。

| 范围 | 基线 行 / 分支 | 候选 行 / 分支 |
| --- | --- | --- |
| 共享入口 | 3107 / 820 | 4005 / 907 |
| 目录投影 | 593 / 72 | 1018 / 124 |
| ConversationFiles | 315 / 69 | 370 / 89 |
| CanvasLibrary | 155 / 19 | 219 / 42 |
| ResearchPane | 434 / 84 | 436 / 86 |
| BrowserWorkspace | 237 / 46 | 280 / 55 |
| DesignPreview | 219 / 38 | 220 / 38 |
| WorkspaceTray | 150 / 24 | 150 / 24 |
| Activity | 166 / 33 | 166 / 33 |
| ExecutionApprovals | 319 / 50 | 319 / 50 |
| 合计 | 5695 / 1255 | 7183 / 1448 |

`1 − 7183 / 5695 = −26.13%`，未减半。条件分支增加 193。增量主要来自共享状态恢复和目录投影。范围外独立新增的 21 个 Rust、TS、TSX 生产文件另计 6164 行、937 分支。按 `git diff --numstat` 到 `4d7bd6c24d`，QA 29 文件 +6001/−23，独立测试与夹具 18 文件 +4982/−43，未把这些物理行加入实现统计。`2973d8fda6` 另改两处内嵌测试 +6/−2。

### 八项旧视图的发行版对照

`26886753b0` 只调整计时前的会话准备和对应回归。实测命令采用 `--commit 15187ea225`，保留上表发行产物。第一轮按原脚本在发送首条消息后马上设置 Design。旧版完成 80/80 次，候选完成 32/80 次。候选有三轮在准备阶段出现“请等待当前操作结束后再切换模式”，未出现会话文件按钮。原始记录在 `target/task21/initial/{before,after}/result.json`，退出 1。未将这三轮填作零耗时。快速连续操作仍需单独复查。

复测两版均先启动宿主发送消息，重启恢复会话后再设置模式。校准和正式测量均先检查辅助功能树中的模式和会话文件按钮。每轮先基线后候选，重复五轮，两版各取得 80 个样本，失败各 0，退出 0。`cold` 是该轮在恢复后的宿主中首次打开此视图，`warm` 是关闭后再打开。除会话文件外，先打开文件，再计量切换至指定视图。八项依次进行，不代表八次独立进程冷启动。

从调用辅助功能按键开始，到首张通过 OCR 标题校验的截图写入为止，再核对工作区辅助功能组、八项相对顺序和关闭状态。每格 5 次，单位为毫秒。p50 取排序第 3 个，p95 取第 5 个。加速比为基线除以候选。该口径包含按键、宿主呈现、截屏和文件写入，无法拆出每个环节的耗时。它反映视图标题出现，不证明文件预览内容已加载或远程桌面首帧已经显示。

| 状态与视图 | 基线 p50 / p95 | 候选 p50 / p95 | 加速比 p50 / p95 |
| --- | --- | --- | --- |
| cold-files | 149.969 / 160.520 | 146.496 / 156.194 | 1.024 / 1.028 |
| warm-files | 147.635 / 151.551 | 149.090 / 165.056 | 0.990 / 0.918 |
| cold-canvas | 146.723 / 150.228 | 143.780 / 145.091 | 1.020 / 1.035 |
| warm-canvas | 162.510 / 175.576 | 155.926 / 181.156 | 1.042 / 0.969 |
| cold-research | 147.425 / 148.380 | 155.527 / 169.254 | 0.948 / 0.877 |
| warm-research | 166.330 / 179.694 | 158.410 / 169.722 | 1.050 / 1.059 |
| cold-browser | 148.890 / 174.849 | 158.315 / 177.560 | 0.940 / 0.985 |
| warm-browser | 167.832 / 178.171 | 169.962 / 189.015 | 0.987 / 0.943 |
| cold-design | 157.181 / 172.428 | 153.863 / 171.631 | 1.022 / 1.005 |
| warm-design | 169.692 / 179.966 | 163.767 / 171.707 | 1.036 / 1.048 |
| cold-tray | 151.382 / 180.477 | 172.770 / 177.477 | 0.876 / 1.017 |
| warm-tray | 156.686 / 178.301 | 169.898 / 186.875 | 0.922 / 0.954 |
| cold-activity | 147.162 / 159.174 | 151.242 / 153.412 | 0.973 / 1.038 |
| warm-activity | 149.493 / 158.554 | 148.605 / 154.273 | 1.006 / 1.028 |
| cold-approvals | 171.179 / 178.134 | 169.978 / 174.463 | 1.007 / 1.021 |
| warm-approvals | 165.531 / 170.168 | 168.261 / 176.219 | 0.984 / 0.966 |

16 组均未达 100 倍。候选冷开托盘 p50 比基线多 21.388 毫秒，冷开研究 p95 多 20.874 毫秒。每格仅 5 次，无法据此断定长期差异。下次应分别记录按键送达、目录投影、内容完成与屏幕呈现，定位共享路径和具体视图各自用时。`target/workbench/{before,after}/result.json` 存每条时间和 `ps` 采样，`round-0` 至 `round-4` 存桌面日志、截图与打开和关闭后的树。10 个进程实例中单次观测的最高 CPU 占用分别为 8.3% 和 8.5%，最高 RSS 分别为 187120 和 192176 KiB。每版包括五轮的服务与宿主两种进程。这些采样在操作后采集，不能当作运行中峰值或整机用量。

### 测试与平台范围

- `just panel-tsx-test` 通过 NSH 1068 项、类型检查和 Web 宿主 59 项。协议、共享 UI、Panel、客户端和桌面宿主五库共 1262 项通过、2 项忽略。另用隔离 Gateway 运行其中的 Remote 宿主探针。
- 未设测试栈的 `cargo test --locked -p alephcore --lib` 在 `sessions_send_inside_the_harness_spawn_carries_the_requests_origin` 栈溢出，退出 101。基线和候选单独运行该测试均重现，设 `RUST_MIN_STACK=33554432` 后均通过。空子模块会使四项内置内容检查失败。只解包源码缺少 Git 元数据，四项工作树检查失败。临时目录位于仓库中时会影响文件搜索、路径信任和工作树判断，系统临时路径的 `/var` 别名也会影响 Research 输入一致性检查。见 `target/task21/{core,core-stack,retest,full-final,tmp-system,tmp-canonical,tmp-target}.log`。
- 最终用 `2973d8fda6` 的独立 Git 副本、锁定的两个子模块、32 MiB 测试栈、4 个线程和系统临时目录的真实路径，直接重跑同一 Cargo 测试二进制，无过滤，22581 通过、0 失败、46 忽略。`target/task21/clean.log` 记录用时 850.77 秒。后续 `26886753b0` 未改 Rust。两个分支相关的清单失败已修正，分别核对工作台注册描述与修订号、画布写入和设计稿可见性检查的调用位置。

### E1 至 E4 的设备与渲染边界

`26886753b0` 使用 `15187ea225` 的发行服务。初次隔离目录只复制了 NSH 命令，缺少 `nsh-macos-host`，启动超时后停止驱动，退出 143。见 `target/task21/initial/perf21/`。补齐同一安装的 macOS 宿主，按上文命令重新采样。`nsh run` 启动独立夹具，Chrome 159.0.8154.108，Obscura v0.2.7。`target/task21/perf.log` 及 `--replay` 均退出 1。`target/workbench/perf21/` 内 `environment.json` 记录输入源与版本，`<轮次>-<变体>/` 包含事件、截图、进程采样和日志。`connected/` 保存宿主连通、授权、重连与重开截图。`measured.json`、`evidence.json`、`gates.json` 分别给出批次、证据和判定。

每种夹具 5 轮，每轮冷暖各 100 次拖动。下面列出各阶段五批中最大的 p95，单位毫秒。每批须完整捕获、无错帧、无丢帧且 p95 严格低于 100 毫秒。实测 5000 次均完成，错误帧和丢帧均为 0。E2 通过 40/50 批。该计时从实际注入到屏幕出现正确落点，与上表按键打开右栏的操作不同。

| 夹具 | 冷 / 暖最慢 p95 | E2 达标批次 | 空闲最高 / 停用后 RSS（KiB） | 取消 / 失焦 / 确认写入次数 |
| --- | --- | --- | --- | --- |
| native | 58.84 / 58.60 | 10/10 | 120304 / 143376 | 0 / 1 / 1 |
| html | 74.78 / 74.71 | 10/10 | 120352 / 148624 | 0 / 1 / 1 |
| origin | 74.60 / 74.24 | 10/10 | 120096 / 149456 | 0 / 1 / 1 |
| obscura | 88.95 / 90.02 | 10/10 | 120160 / 149456 | 0 / 0 / 1 |
| chromium | 134.19 / 134.29 | 0/10 | 120032 / 149392 | 0 / 0 / 1 |

- **E1 五种均失败。** 系统启用简体双拼，脚本键入 `zhongguo`。所有夹具都未确认插入“中国”。前三种在失焦时还各写入一次。结果仅适用于本次输入源、按键与版本。
- **E3 五种均未验证。** 实机为 macOS，五种均连接本机服务。没有逐组合取得发行版截图、键盘、焦点、辅助功能和编辑等完整证据。Remote 协议探针与浏览器对照不覆盖这些项目。
- **E4 五种均失败。** 停用后 RSS 全部高于各自空闲最高值。五种均能恢复原稿和订阅，拒绝旧实例。两种像素流均拒绝旧帧。Obscura 的引擎读回 `19034577`，自动屏幕核对未通过，不能仅凭引擎值宣称用户看到正确内容。

| 平台 | 支持入口与此次证据 | 尚未验证 |
| --- | --- | --- |
| macOS | Local 有发行版八项截图、辅助功能树和本地服务。Remote 有宿主协议探针，Web 有 Gateway 和生产客户端投影 | 三种连接的完整 E3，真实多端协同编辑与输入法组合 |
| Debian | Local、Remote、Web 为计划验证入口 | 本轮没有 Debian 设备运行记录，三个入口均未验证 |
| Windows | Remote、Web，不提供本地 Desktop IPC | 本轮无 Windows 实机，两种入口及文件保存交互均未验证 |
| iOS | 以查看和基础操作为目标 | 环境列出的模拟器和设备数量不代表实际运行。本轮没有 iOS 真机或模拟器交互证据 |

本轮不满足全部发布条件。复测先解决中文输入、停用后的驻留内存和 Chromium 拖动延迟，再补足各平台实际交互证据。保留五个隔离夹具以复查这些结果。

## 2026-12-22 终审修复复测

本节记录终审后的新增验证。上文的原始数据、失败项和平台限制继续保留。本轮未重新采集 E1 至 E5、真机输入、Remote 图形宿主或跨平台性能。双端实测指一个隔离 Core 同时接入 Desktop IPC 和已配对 Gateway v1 客户端。Panel 交互由 NSH 夹具另测。

### 版本与产物

发行源码来自 `ec9320fba8223d2174ebf99fbfaea24dbea10328` 的 Git 归档。`target/workbench/after-ec9320fba8223d2174ebf99fbfaea24dbea10328/archive.commit` 绑定此版本。归档复用未完成构建的依赖缓存，构建前检查没有现成的服务或桌面宿主。`qa/workbench/baseline.py` 的 `release` 重新生成 Web 面板、含内嵌面板的服务、Provider 和打包 TSX 的桌面宿主。服务器编译期间 sccache 服务退出，自动改用本地编译，最终 `build2.exit` 为 0。

| 产物 | SHA-256 |
|---|---|
| aleph-server | `cd8492667a4ac2a572ca138748e74e555d57dac2f9976f7f4a3ad81b372821c3` |
| aleph-browser-provider | `9981fa6f785395464b8cd345ccdff7c67a06a01d1c43cf1a60151f9e792071e3` |
| aleph-nsh-shell | `80b553a9b30229ed7662eebac860bc8e75be6af1eb98efc245d009e3f7bcfaab` |

`all` 最终脚本为 `2e3b6b32decb56227bd2c78349d3571dcacfd330`。从发行版本至该提交只有 `qa/workbench_dual.py` 和 `qa/test_workbench_dual.py` 变动。`git diff --exit-code ec9320fba8 2e3b6b32de -- . ':!qa'` 通过。运行前核对三件产物。沿用任务 21 的私有安装目录和签名信任条件，核对临时服务和 Provider 摘要，退出后删除临时目录，再次校验来源。E6 在发行提交运行两次，脚本与二进制同版。结果路径分别为 `target/fix/2e3b6b32decb56227bd2c78349d3571dcacfd330/all/result.json`、`target/fix/ec9320fba8223d2174ebf99fbfaea24dbea10328/{E6,E6-confirmed}/result.json`。

### 结果和边界

| 验证入口 | 本次结果 |
|---|---|
| `cargo test --locked -p alephcore --lib workbench` 和 `census` | 101 和 120 项通过。覆盖旧实例、事务写等待中 Web 撤权、IPC 幸存查看者、重放、授权繁忙、元数据损坏与恢复。 |
| `cargo test --locked -p alephcore --lib` | 22,584 通过，0 失败，46 忽略，无过滤，878.39 秒。使用独立 Git 副本、锁定的 `skills` 和 `plugins`、32 MiB 栈、4 个测试线程及系统临时目录真实路径。见 `target/fix/full2.log`。 |
| `just panel-tsx-test` | NSH 1,084 项、类型检查和 Web 宿主 59 项通过。断线和切换后核对草稿、组合输入、原回执与多标的光标。 |
| 协议、共享 UI、Panel、客户端、NSH 宿主五库 `--lib` | 1,262 通过，2 忽略。 |
| `qa/workbench_dual.py --case all` | 13 场景 36 轮通过。矩阵 84 格来自实际 RPC，11 格来自 Panel 夹具，3 格不适用。独立核对 161 条 RPC 和 11 条 Panel 证据指针。 |
| `qa/workbench/run.py --suite E6` | 两次均通过。每次重跑 `resources` 和 `ledger`。 |

- 原发行版接受旧连接在同键会话重建后的迟到创建。修复后，两种顺序分别验证原有和重新连接的两端，每轮拒绝 8 次迟到创建或编辑。原有八项视图和受信工具竞态保留。
- 原发行版导入 65,535 字节 CSV 后，HTML 预览超出单字符串限制。复测使用真实附件。65,535、65,536 字节及恰好 65,536 字节的中文混合文本可读、可预览、可编辑并还原。65,537 字节和 65,538 字节的中文样例均拒绝且未留下回执。密集表 983,040 字节正文可读，增加至 1,048,576 字节正文时完整帧超限，仍停在修订 2。旧表夹具直接在隔离库内写入 4,097 行，编辑器和预览单次读取 4,096 + 1 行，检查撤权、旧实例和冲突，末行编辑到修订 2，经另一端缩减至 4,096 行后，两端重连普通读取均为修订 3。
- 首次全套 `all2` 有 12 个场景通过。第二种顺序触发 `export` 夹具原 500 次 `rpc_default` 窗口限流，返回 `-32002`。只把该夹具预算调到 650，产品设置保持原值。最终 `all3` 按调用方法计数，含握手、拒绝和重连，不含独立启停控制连接。IPC 先行时 160 + 144 = 304 次，Web 先行时 153 + 154 = 307 次。仅 `workbench.get` 的 109 与 111 次、`chat.history` 的 32 与 33 次有差别。每轮 `apply` 37 次、`import` 14 次、`create` 和 `export` 各 12 次，未出现自动重试。

### 证据可信度与警告

- 新生成的 E5 样本分别写入首次和纠正轮次的 `inference-sources.json`，记录生成提交、脚本摘要、样本摘要、Python 版本及参考树。重放比较样本和参考树，缺少原始清单的历史目录不能补签。固定 OpenUI 快照与现有只读目录比对一致。本轮未重写任何原始 E5 输出。
- 新的 E1 至 E4 环境记录增加运行提交、Python、Node、NSH 版本和五个关键夹具及脚本摘要。旧数据仍按原记录解释。CI 的推送和合并请求路径分别做了单文件本地匹配测试。未推送分支，未验证远端工作流触发。
- `target/fix/all3.log` 保留一次读取 HTTP 请求行时的连接重置，三次写分块或结束标记时的断管。`panel2.log` 保留 16,071 条 signal 写入警告，以及文档和 Node 模块类型提示。日志不足以把所有警告归因于本分支或预期关闭。首次限流及对应日志也保留在 `target/fix/all2.log`。本节结果不改变上文的整体验收限制。

## 2026-12-22 断线恢复与旧表边界补测

本轮以 `c9f30a285e` 为基准。交易 `5f9528a412`、表格 `ead716887c`、设计稿 `07fefa621c` 只改共享 Panel。`5271b46c29` 补充 Rust、Panel 和双端测试。运行证据单列在 `target/recovery/`。

| 用户操作 | 复现与复测 |
|---|---|
| 模拟委托断线后同号重试 | TradePanel 27/28 → 28/28。回执查询失败仍保留请求，同号交易明确返回版本冲突才解除待核实。刷新到版本 2，重新核对并确认后才使用新号，重开不自动发单。 |
| A1 重连后输入 B1，再断线、取消 B1、重开 | 原生表格 1/2 → 2/2。A1 原文和未保存状态保留。远端移除目标行后可复制但无法重做，会话重建后原输入不再显示。 |
| 设计稿文字编辑期间目标消失 | Shell 重连 2/5 → 5/5，CanvasEditor 全文件 37/37。删除、替换或改变形状类型后，两次重开仍可复制原文字或明确放弃。原目标仍在时可正常保存。 |
| 旧库文字表行数超限 | 4,097 和 4,098 行分别按 `[4096, 1]`、`[4096, 2]` 回读。两种连接顺序均完成编辑、缩减到 4,096 行和重开。相同内容新建或导入、旧表增长、65,537 字节文字写入均被拒绝。 |

### 本轮发行与实测范围

- 服务器、浏览器 Provider、桌面宿主和两份 Panel 取自 `07fefa621c7b1167cc61f9a6e3569564a02e0cd4`，摘要见 `source.sha256`、`shell.sha256` 和 `panel.sha256`。桌面宿主内嵌的 `bundle.js` 与 `capabilities.json` 逐字节匹配。Web 使用压缩嵌入，首次直接搜索原始字节的检查不适用。隔离启动新服务器后，从 `/v1/panel/` 逐一读取 124 个文件，入口仅移除动态引导 nonce，全部匹配。详见 `embedded.json`、`served/gateway.json` 和 `served-all/compared.json`。
- `5271b46c292281945b5b7b251e867ded43f06e44/all/result.json` 使用上述新发行服务器和新测试脚本。13 场景、36 轮，84 项真实 RPC 和 11 项 Panel 夹具通过，3 项不适用，0 失败、0 未验证。复核 172 条证据。导出夹具两序分别调用 321 和 323 次。此前 `export-smoke/` 只在旧服务 `ec9320fba8` 上预检协议，单独存档。
- `cargo test --locked -p alephcore --lib workbench` 101/101，含新建和导入拒绝对照。`just panel-tsx-test` 的 NSH 测试 1,089/1,089，类型检查通过，Web 测试 59/59。QA 四组 44/44，文档与双端检查 33/33。未重测 E1 至 E6、跨平台 GUI 或安装包，前文范围限制保留。
- 仍需单独处理独立 `--connected-only` 阶段的运行来源绑定。未推送，CI 远端触发未验证。`all2.log` 留有 7 次连接重置和 2 次断管，未确认逐项原因。`panel.log` 保留 16,477 条 signal 写入警告。`release.log` 记录 sccache 服务意外退出并自动切回本地编译。

## 2026-12-22 专项 59 · 恢复后连续提交单元格

在 `8d939b4585` 上用整页 Shell 从 v1 同时恢复 A1 和 B1。先提交 B1 后，界面显示 v2，但 A1 仍使用组件挂载时记住的 v1。直接提交、继续输入后提交和粘贴三条路径均误报远端冲突，只发出第一笔写入。

`1dad497df9` 让独立单元格在清除草稿前和继续输入时读取该格缓存中的修订。本地回执将基准推进到 v2 后，三条路径均按 v1、v2 依次写入，最终两格内容保留并显示已保存 v3。若另一客户端在 B1 提交后推进到 v3，A1 仍显示冲突并允许复制，未发出第二笔写入。

- `target/cell-revision/` 独立保留本轮证据。`red.log` 0/3、`green.log` 3/3，归档加入远端对照后 `client.log` 4/4。`WorkbenchEditing.test.tsx` 全文件 71/71，`nsh check interfaces/panel` 通过。
- `just panel-tsx-test` 首轮 1,092/1,093，仅设计稿切换视图时恢复待确认图片提示词一项在 30 秒超时。该项单独复跑 6.1 秒通过。未修改代码或超时设置，第二轮 `panel2.log` 记录该项 5.7 秒通过，NSH 1,093/1,093、类型检查通过、Web 59/59。首轮超时原因未定，保留两轮日志和每轮 16,785 条 signal 写入警告。
- 从 `1dad497df9` 重建发行服务器和桌面宿主。`served-all/compared.json` 记录隔离启动后从 `/v1/panel/` 读取的 124 个文件，入口仅归一动态引导 nonce，全部匹配。`embedded.json` 记录宿主内嵌的 `bundle.js` 和 `capabilities.json` 均与新包逐字节相同。两端脚本均核对了修订读取逻辑。
- 专项修复后，用 `1dad497df9` 的发行服务器和浏览器提供程序、`dcf44d0d09` 的 QA 脚本补跑 `--case all`。13 个场景共 36 轮，退出码 0。98 项资源操作中，84 项通过真实协议验证，11 项通过整页夹具验证，3 项不适用。没有失败或未验证项。这里的覆盖范围仅为资源操作矩阵。
- 证据位于 `target/cell-revision/final-dcf44d0d09/`。首次安装校验因原摘要清单缺少提供程序而停止，尚未启动服务。以本次发行目录生成独立的 `bundle.sha256`，核验临时安装副本后运行 `install.py`。`all/result.json` 记录逐项结果，`all.log` 保留 3 次连接重置及 2 次断管，原因未逐项确认。临时安装目录已清理。
- 本轮产品改动仅涉及共享 Panel。前一轮 RPC 使用 `07fefa621c` 发行服务和 `5271b46c29` 测试脚本。未在本轮重跑全量 Core、E1 至 E6、独立桌面 GUI 或安装包。
