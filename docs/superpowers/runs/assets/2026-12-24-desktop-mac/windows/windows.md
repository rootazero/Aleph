# Windows-test 西湖会话补验（2026-12-24）

## 交互桌面

**现有桌面无法覆盖 1200 × 815。** SSH 在会话 0。使用同一登录用户的临时交互任务，在会话 1 运行 `pwsh.exe -NoProfile -File display.ps1`。Windows 10.0.28000.0、PowerShell 7.6.11、96 DPI，前台窗口句柄非空。仅有一块 1280 × 800 屏幕，工作区 1280 × 752。工作区本身比目标客户区少 63 像素，尚未计入窗口非客户区。未改分辨率、系统 DPI、任务栏、缩放或安全设置。[探针](display.ps1)只切换当前线程的坐标模式，见[会话原始记录](display.json)。

Windows-test 无 D 盘。交互会话和 SSH 会话均未找到 `D:/Workspace/Aleph/.superpowers/merge-p16/` 及其 `raw/`。本机安全工具阻止读取 SSH 配置枚举其他主机，未重试。无法据此判断另一台 Windows 主机上是否仍留存旧日志。没有读到合并测试的原始超时轨迹。

## 构建与探针

从 `git archive --format=tar.gz da1862e1cb3af067a6529384dc21da568b98d01d` 解包源码，另解入 Mac `just panel-tsx-bundle` 退出 0 的整个 `interfaces/panel/out-bundle/`。在独立临时根复制 VM 的离线 Cargo 索引和包缓存。Windows x86_64 MSVC，Rust 1.99.1（58cf8f9c3），Cargo 1.99.1（5f94df478），独立目标目录，按下列次序构建。

```powershell
$env:CARGO_NET_OFFLINE='true'
cargo build --locked --release -j 3 -p aleph-nsh-shell --features tsx-panel
cargo build --locked --release -j 3 --bin aleph-server
```

隔离虚拟环境使用 Python 3.14.7、pywinauto 0.6.9、pywin32 312、Pillow 13.0.0、NumPy 2.5.5、comtypes 1.5.1 和 FFmpeg 9.0.2。依赖安装初次在 Scoop 的 `current` 路径遇到 WinError 448，改用实际版本目录和临时进程 PATH 后成功。`qa/nsh_s3_chat` 中执行 `python -X utf8 -B -m unittest test_desktop_light_windows`。原始探针 9/9，退出 0，3.570 秒。独立副本覆盖 `c8ede1dea2` 的 `desktop_light_fixture.py`、`desktop_light_windows.py`、`desktop_light_linux.py`、`sidebar_reverse_linux.py` 后 9/9，退出 0，2.734 秒。两组仅验证回放逻辑。

三份归档传输前后的 SHA-256 均一致。宿主退出 0，Cargo 报告 17 分 41 秒。用 `Path.read_bytes()` 读取成品并以 `host.index(data)` 搜索整个文件，`bundle.js` 4,277,528 字节命中偏移 37,079,936，`capabilities.json` 1,067 字节命中偏移 41,357,464。完整哈希和字节数见[产物校验](artifacts.json)。

网关退出 0，Cargo 报告 116 分 29 秒。见[构建状态](targeted/build.txt)、[原版回放](targeted/unit.txt)和[更新后回放](targeted/unit-updated.txt)。

## Panel 定向复验

[预检](nsh.txt)仅找到 `nsh 0.7.2 (0c29b5e)`，离线包缓存只有 `nsh-dev 0.10.1` 和宿主库 `nsh-platform-windows 0.10.0`。虚拟机架构为 X64。另取 [NSH v0.10.0](https://api.github.com/repos/longbridge/nsh/releases/tags/v0.10.0) 的 `nsh-windows-x86_64.zip`，Mac 与 VM 两次校验均匹配发行 SHA-256 `2afa06c3d2514c062a7b02d7acec1a3ff6bdd8a3187b9dc40cc804e23681c8d2`。只在本轮临时目录解包，CLI `nsh 0.10.0 (138a434)`，`nsh.exe` SHA-256 `c2b29165b0c39e6d40ad044a70edb464923692a4c8e1aeaa0e12f1d13e549de3`。

`nsh-dev 0.10.0` 与 [crates.io 索引](https://index.crates.io/ns/h-/nsh-dev) SHA-256 `3928d00248499170333a52ca42b0376e0405dd6b9a3f8fd581dbf730803f058a` 一致。临时环境使用 MSVC 14.50.35717、Windows SDK 10.0.26100.0、独立 Cargo 测试目标目录，`CARGO_BUILD_JOBS=2`。首次 `stale` 筛选生成的 `.nsh/rust/Cargo.lock` 解析到 0.10.1，在编译 `describe` 期间按 P16 在该临时工程运行下列 `cargo update`，退出 0。未改项目依赖、用例或全局安装。

```powershell
cargo update --offline --manifest-path interfaces/panel/.nsh/rust/Cargo.toml -p nsh-dev --precise 0.10.0
nsh test interfaces/panel --filter 'thinking_picker stale read cannot overwrite'
nsh test interfaces/panel --filter 'first mode saved at completion'
```

[版本切换记录](targeted/pin.txt)和[逐次命令耗时及退出码](targeted/status.txt)保留了中断。第一次运行与网关编译重叠，系统可提交内存余量一度约 1 GiB，主动停止并发测试工程构建。[首条日志](targeted/first-stale.txt)确认 `nsh-dev v0.10.0`，执行 0 项，退出 1。第二条尚未输出即主动停止，退出 −1。见[停止记录](targeted/memory.txt)。两次均未进入 TSX 用例。

网关编译与实窗采集结束后，按顺序跑两轮。表中秒数为 NSH 报告的各用例用时，`first mode` 四项依次为 `light first`、`terminal first`、`missing`、`stale work`。

| 轮次 | `stale` | `first mode` | 两条退出码 |
|---|---|---|---|
| 首次完整运行 | [1/1，5.8 秒](targeted/second-stale.txt) | [4/4，7.4、3.6、3.6、3.6 秒](targeted/second-order.txt) | 0、0 |
| 复用已构建测试工程 | [1/1，5.6 秒](targeted/warm-stale.txt) | [4/4，6.5、3.6、3.6、3.6 秒](targeted/warm-order.txt) | 0、0 |

日志保留信号写入警告，统一换行并以 `<ROOT>` 替换临时目录。第一次完整执行 `stale` 命令共 612.354 秒，含重新编译测试工程。Windows-test 两次定向复验均未复现 30 秒超时。未在该 VM 跑 Panel 全量，不能据此排除原 Windows 合并环境中的间歇失败。

## Windows 实窗

每次采集前，探针检查活动控制台、网关命名管道对端与宿主文件身份。使用临时 `ALEPH_HOME`、西湖夹具、回环网关和独立主题，采集限定在 NSH 窗口内。六次运行记录的宿主、网关 SHA-256 均与[产物校验](artifacts.json)一致。交互计划任务返回 0，下表退出码来自[各 Python 进程](targeted/exit.txt)。

| 运行 | 实际客户区 | DWM 系统按钮区 | 退出码 | 结果 |
|---|---|---|---:|---|
| [原版浅色](original-light.json) | 40,1,1200,743 | 1095,0,146,30 | 1 | `open_chat` 等待超时，UIA 名称为“打开聊天 西湖清晨散步路线”，探针找的是 `Open chat ` 前缀 |
| [新版浅色](light.json) · [图](light.png) | 40,1,1200,743 | 1095,0,146,30 | 1 | 目标 1200 × 815 被裁，未评分 |
| [新版深色](dark.json) · [图](dark.png) | 40,1,1200,743 | 1095,0,146,30 | 1 | 同上 |
| [短窗浅色](short-light.json) · [图](short-light.png) | 40,92,1200,560 | 1095,91,146,30 | 1 | 34/36，两条纯色断言失败 |
| [短窗深色](short-dark.json) · [图](short-dark.png) | 40,92,1200,560 | 1095,91,146,30 | 1 | 34/36，两条纯色断言失败 |
| [独立浅色短窗上滚](scroll.json) · [前](scroll-before.png) · [后](scroll.png) | 40,92,1200,560 | 1095,91,146,30 | 0 | 一次上滚出现“跳到底部 Ctrl+End” |

客户区和系统按钮区均为屏幕坐标 `(x,y,宽,高)`。四次稳态采集中，客户区内通知为 `(998,6,28,28)`，工作区按钮为 `(1026,6,28,28)`，右缘 1054 距系统按钮左缘 1055 为 1 像素。每次都有 8 帧，光标均采到明暗相位。标准窗两色执行 `compare_scene` 报 `Expected a full window at the declared scale`，右下有 Windows 激活水印。短窗 34 项来自原有布局 29 项、场景 4 项和尺寸 1 项，未与标准窗基准图比较。

### 悬浮提问和回底键

- JSON 的 `bands` 依次记录帧名、客户区行号、相对 x=370 基色的偏色首尾横坐标、偏色数和最大单通道跨度。范围为 x∈[370,1060)。短窗双主题每帧的悬浮按钮均为 `(652,4,338,32)`，y=34 偏色 x=660…981，y=35 偏色 x=662…979，全部在按钮内。跨度浅色 28、28，深色 26、27，y=36 均为 0。原纯色判据保留失败。裁切的标准窗按钮为 `(688,4,302,32)`，两行偏色 x=696…981 和 698…979。
- 上滚前后，回复正文 UIA 顶缘从局部 y=13 到 61，悬浮按钮位置及内容保持不变。两帧逐像素相减，y=34、35 最大通道差都是 0，y=36 为 1，y=70 为 229。此次对照未观察到正文随滚动透到 y=34、35，不能排除按钮覆盖区在其他内容或滚动位置混入正文。
- 上滚前没有回底键，滚轮向上一个刻度后读取到 `Button`，名称为“跳到底部 Ctrl+End”，屏幕矩形 `(1020,495,125,28)`。未点击该按钮。

### 复现实窗

在已解锁的 Windows 测试桌面运行。以源归档根为当前目录，复现时使用 `79247d4325` 的产品源码，将 `22b94669cc`（采集时为 `c8ede1dea2`）上述四份探针覆盖到临时源码副本，`$evidence` 指向本目录，`$server`、`$shell`、`$run` 为绝对路径，输出目录须未占用。复现旧入口超时用覆盖前的原探针执行第一条浅色命令。

```powershell
$env:PYTHONPATH = "$PWD/qa/nsh_s3_chat"
foreach ($t in 'light','dark') {
    python -X utf8 -B qa/nsh_s3_chat/desktop_light.py --platform windows --server $server --shell $shell --theme $t --out "$run/$t"
    "$t $LASTEXITCODE"
    python -X utf8 -B "$evidence/short.py" $server $shell "$run/short-$t" $t
    "short-$t $LASTEXITCODE"
}
python -X utf8 -B "$evidence/scroll.py" $server $shell "$run/scroll"
"scroll $LASTEXITCODE"
```

收证后复查，Windows-test 上本轮临时根已删除，关联进程与计划任务均为 0。未改全局安装。
