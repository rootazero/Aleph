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
