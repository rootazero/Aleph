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
