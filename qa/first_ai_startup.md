# Windows 已配置 Panel 首屏对比

在同一台机器、同一构建模式下比较两份真实 NSH Web 包。使用有窗口的 Edge，保持窗口在前台，默认聊天页且没有弹窗。基线和候选各用一份独立的已配置测试 Gateway，保持模型、对话状态、语言和网络条件相同。无需向模型发送消息。

## 构建

在工作区根目录的 x64 Native Tools Command Prompt 中执行。这里以基线为例。候选版本改用 `candidate`，保留两份包与各自提交号。已有两份打包好的 Gateway 可直接跳到测量。

```bat
call "C:\Program Files\Microsoft Visual Studio\18\Community\VC\Auxiliary\Build\vcvars64.bat"
set VARIANT=baseline
if not exist .superpowers mkdir .superpowers
git rev-parse HEAD > .superpowers\%VARIANT%-commit.txt
nsh --version
wasm-bindgen --version
rustup target list --installed
nsh package -v --target web -o .superpowers/%VARIANT% interfaces/panel
python scripts/patch_nsh_web_nonce.py ".superpowers/%VARIANT%/Aleph Panel"
```

需要 `wasm32-unknown-unknown`、NSH 0.10.0 和与 `Cargo.lock` 对齐的 wasm-bindgen-cli。若生成工作区解析到 `nsh-dev 0.10.1`，在第一次打包生成清单后执行以下命令，再重试打包和 nonce 修补。首次获取 Web 依赖需联网。

```bat
cargo update --manifest-path interfaces/panel/.nsh/rust-describe/Cargo.toml -p nsh-dev --precise 0.10.0
```

可复用已有的 `aleph-server.exe`。若需单独构建服务端，运行 `cargo build --locked -p alephcore --bin aleph-server`。在两份预先配置好的测试 `ALEPH_HOME` 的 `config.toml` 里分别把 `[gateway]` 的 `host` 设为 `127.0.0.1`，`port` 设为 18790 和 18791，`panel_web_dir` 设为各自 `Aleph Panel` 目录的绝对路径。各开一个终端启动，候选改为 `candidate` 和 `18791`。

```bat
set ALEPH_HOME=%CD%\.superpowers\baseline-home
target\debug\aleph-server.exe --port 18790 start
curl.exe --fail http://127.0.0.1:18790/v1/panel/ -o NUL
```

`start` 在前台运行，另开终端执行 `curl.exe`。确认两端均正常服务且包版本正确。

## 测量

```bat
set UV_CACHE_DIR=%CD%\.superpowers\uv-cache
uv pip install --target .superpowers/deps playwright==1.66.1
set PYTHONPATH=%CD%\.superpowers\deps
set ALEPH_BASELINE_URL=http://127.0.0.1:18790/v1/panel/
set ALEPH_CANDIDATE_URL=http://127.0.0.1:18791/v1/panel/
python -m unittest qa.test_first_ai_startup
python qa/first_ai_startup.py --variant baseline --mode warm --setup
python qa/first_ai_startup.py --variant baseline --mode warm
python qa/first_ai_startup.py --variant candidate --mode warm --setup
python qa/first_ai_startup.py --variant candidate --mode warm
python qa/first_ai_startup.py --mode warm --benchmark
python qa/first_ai_startup.py --mode warm --benchmark --reverse
```

`--setup` 用于在独立 Edge 配置中完成正常配对并切到聊天页，不采样。冷启动把以上命令的 `warm` 换成 `cold`，单独配对。每次启动新浏览器进程，冷启动在导航前清除浏览器 HTTP 缓存，保留已有配置与配对。未清除操作系统文件缓存。请勿上传 `.superpowers/first-ai` 下的浏览器配置。

每轮按固定顺序交替执行 20 对 Hyperfine 单次测量，热启动先预热 3 对。反序另跑一轮。每轮打印独立输出目录，`pair-*.json` 是进程总耗时，`warmups.jsonl` 和 `samples.jsonl` 分别是预热与实测。可用 `python qa/first_ai_startup.py --mode warm --report <samples.jsonl 路径>` 重算。单样本另存于 `.superpowers/first-ai/samples.jsonl`。

时间从页面导航起算。Edge 的 `first-contentful-paint` 表示首次内容绘制，`composer_ready_ms` 表示首次观测到消息输入框可见、可编辑且中心点可点击的时间。真实 Gateway 必须成功回应 `system.hello`。连接失败、配对页或找不到匹配的输入框时，该次失败，整轮不得用作性能结论。统计保留所有样本，用 1.5 倍四分位距标记异常值。使用 `qa/nsh_panel_parity.py` 的延迟比值上限，P50 为 1.10，P95 为 1.20。这里只覆盖浏览器已配置的聊天页，不代表 Windows 原生宿主或 Core 冷启动。
