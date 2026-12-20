# Aleph 增量编译审计与渐进方案

2026-12-17 · `97fadd9a70` · macOS arm64 · Cargo 1.99.1 · hyperfine 2.0.0。第 1 至 5 节保留初始审计，当时未改源码、清单、锁文件或既有构建缓存，未在 Linux、Windows 实机测量。第 6 节起记录获批后的实施与复测。

**建议优先缩短日常开发命令，再用共享协议的两个小消费者验证拆分收益。** Core 的主要问题是单个库目标过大。桌面壳与 Core 已在进程层隔离。要让业务改动只重编实现和最终程序，必须让最终程序持有实现依赖。只把模块搬到 Core 的下游依赖库，仍会让 Cargo 重新检查或编译 Core。

## 1. 现状诊断

### 第一位　业务集中在一个库，库之后还有两个二进制目标

根 `Cargo.toml:4–55,155–181,428–446,733–751` 使用 resolver 2。`cargo metadata --no-deps --locked --format-version 1` 得到 44 个成员，默认成员只有根包 `alephcore`。它产出 rlib，无桌面 cdylib。普通依赖图里没有其他工作区包依赖 `alephcore`。裸 `cargo build` 还构建同包的 `aleph-server` 与 `aleph-migrate`。这两个目标依赖库，按 package 名计数会漏报。迁移程序也使用 MarkdownSessionStore、RawMemory 和 SQLite 等实现，不能只移走两个路径函数就断开依赖（`src/bin/aleph-migrate/import_raw.rs`）。

按各包 `src/**/*.rs` 的换行计数，包含测试、注释、二进制和条件模块。前五是 alephcore 1,545,211 行、aleph-browser-provider 69,558、aleph-tui 45,325、aleph-desktop 32,472、aleph-protocol 31,417。现存 `target/debug/deps/alephcore-6aab1c61788b544d.d` 首条依赖中匹配 2,554 个 `src/*.rs` 及子路径，共约 126 万行，仍包含文件内的条件代码。不能把总行数等同于 rustc 实际处理的语句数。

`src/lib.rs:57–131` 同时编进 Gateway（448,940 行）、内置工具（163,811）、记忆与存储（97,480）、扩展（66,750）、浏览器（60,724）、工具调度（55,799）、模型 Provider（53,790）、配置、Research、Harness 等。`src/harness/agent/prompt.rs:13–17,193–233` 同时读会话、模型消息与工具反馈。`src/builtin_tools/artifact_publish.rs:30–38` 同时依赖存储、导出、Gateway 和调用上下文。直接把整块移出会出现反向依赖。

历史 `target/cargo-timings/cargo-timing-20261217T073132138Z-551a845726d3858c.html` 记录 1,223 个单元，墙钟 513.8 秒。Core 库在 82.83 秒开始，耗时 418.03 秒，占总墙钟约 81.4%，随后 server 12.98 秒与 migrate 4.27 秒并行。Cargo 标注 frontend 385.50 秒、codegen 32.53 秒，阶段标签无法独立归因到某个宏或 LLVM 实例。第二份 `cargo-timing-20261217T075134340Z-551a845726d3858c.html` 只有 3 个单元，库 404.22 秒，server 13.15 秒，migrate 4.16 秒，总计 417.8 秒。仅跳过并行的 migrate 未必缩短关键路径。

同一份 1,223 单元记录中的重依赖包括 openssl-sys 构建脚本 49.03 秒、waproto 35.58 秒、serenity 23.56 秒、aleph-protocol 18.89 秒、objc2-app-kit 18.67 秒、wacore 17.49 秒、cranelift-codegen 15.89 秒、wasmtime-wasi 14.49 秒、azul-layout 14.45 秒。它们可并行且通常热缓存命中，不能相加预测一次改动的收益。历史构建未绑定当前提交与全部环境，当前 `profile.dev.incremental = true`，这些数字只用来定位结构。当前 Core 单行编辑耗时尚未测得。

### 第二位　共享协议扇出大，小消费者承担整包变更

按成员清单中的普通依赖去重，含可选与跨平台声明，`aleph-protocol` 有 23 个直接消费者，`aleph-slot-api` 有 7 个，`aleph-client` 和 `shared-ui-logic` 各有 5 个。实际重编范围取决于选中的目标、平台和特性，23 不是每次重编的数量。

- `shared/protocol/src/lib.rs:21,42,55` 把 browser_live、framing、panel_voice 放在同一库。`crates/aleph-sandbox-provider-ipc/src/framing.rs:3–7,68` 只取帧头、尺寸限制和错误。`crates/aleph-voice-provider-ipc/src/lib.rs:6` 和 `crates/aleph-voice-provider-ipc/src/stream.rs:1` 只取 `VoiceStreamCompletion`。浏览器协议失效也会波及二者，见下方测量。
- `crates/aleph-slot-api/src/browser/error.rs:5` 真实使用 `ViewerBinding`，还依赖 hook、Presentation 和短信编码。只抽 framing 不会让 slot-api 或 Core 脱离协议。协议变更还可经 client、desktop、shared-ui-logic 等多条路径到达 Core。
- 根包常规依赖 `shared-ui-logic` 时关闭默认特性，开发依赖打开 `panel`（`Cargo.toml:226,471`）。Core 用到 `transcript`、`channels`、`voice`，例如 `src/export/document.rs:22`、`src/gateway/handlers/voice_turn/capture.rs:10`。共享库中的非门控 UI 模块也能让 Core 失效。纯 NSH 源码变动没有这条边。

### 第三位　开发入口把独立构建绑在一起，重功能常驻默认图

`desktop/nsh-shell/Cargo.toml:11–39` 的 `embedded-core` 启用 `aleph-desktop-host`，`desktop/host/src/local_server.rs:56,83–85` 定位独立服务程序。壳不链接 `alephcore`。`justfile:71–81,95–101` 的 `nsh-dev` 却先走 `build-debug`，先暂存 Web Panel，再选中带 `bundled-web-panel` 的 server 和 9 个 Provider，最后运行 NSH。选中不代表全部重编。`build.rs:64–71,121` 监听 VERSION、skills、plugins、特性开启时的 `target/nsh-web-panel` 和相应平台资源。`src/gateway/server/connection/web_v1.rs:558–566` 内嵌 Web 资源。面板产物变化或重复写入可能使服务端失效，需用 `cargo -vv` 区分真实变化与重复暂存。

`cargo tree --locked -p <包> -e normal --prefix none` 按名称和版本去重，包含根。当前 macOS 上 Core 884 个包版本、147 条直接普通依赖，NSH 默认 335、关闭默认 334、开启 tsx-panel 364，slot-api 单独 76。`--no-default-features` 不能从 Core 去掉 Wasm 或通信栈，Core 默认特性本就为空。

## 2. 本轮基线

| 目标文件 | 重构前中位耗时 | 重构后中位耗时 | 耗时变化 | 重构前重编crate | 重构后重编crate |
|---|---:|---:|---:|---:|---:|
| 无改动，热缓存 | 0.204 s | 待测 | — | 0 | 待测 |
| `crates/aleph-slot-api/src/scope_id.rs` 所属库失效 | 0.835 s | 待测 | — | 1 | 待测 |
| `shared/protocol/src/browser_live.rs` 所属库失效 | 3.089 s | 待测 | — | 4 | 待测 |
| `src/harness/agent/prompt.rs` 真实编辑 | 未测 | 待测 | — | 未测 | 待测 |
| `src/tools/scoped/dispatch.rs` 真实编辑 | 未测 | 待测 | — | 未测 | 待测 |
| `desktop/nsh-shell/src/shell_operator.rs` 真实编辑 | 未测 | 待测 | — | 未测 | 待测 |

**实验范围**　临时 Cargo 目录复用本机 crates.io 缓存，绕开全局 rsproxy 离线索引缺包，独立 target，8 jobs，未套用全局 sccache。仅对临时 target 中目标库的 `dep-lib-*` 时间戳做回拨，保留 rustc 增量缓存。`cargo -v` 首报上表文件，源码字节和时间戳均未改动。回拨令整个库的输入显得较新，无法模拟语义变化引起的查询失效。测量仅覆盖以下命令，未包含 Core 或最终链接。

```sh
cargo build --offline --locked -p aleph-slot-api -p aleph-voice-provider-ipc -p aleph-sandbox-provider-ipc --message-format=json
```

预构建后各组 `hyperfine --shell=sh --warmup 1 --runs 7 --prepare ... --export-json ...`。无改动用 `true`，另外两组在专用临时目录依次用 `touch -t 202001010101 "$CARGO_TARGET_DIR"/debug/.fingerprint/aleph-slot-api-*/dep-lib-aleph_slot_api` 或对应的 `aleph-protocol-*/dep-lib-aleph_protocol`。只在隔离的单配置 target 使用。每轮 Cargo 标准输出覆盖保存，stderr 追加。按末轮 JSON 中 `compiler-artifact` 且 `fresh=false` 的库计数，并用 8 轮 Compiling 日志交叉核实。协议组每轮重编 protocol、slot-api、voice-provider-ipc、sandbox-provider-ipc。相对 slot-api 单独失效，协议组多 2.254 秒，+270.0%，耗时 3.70 倍。两组工作量不同，不能据此推算拆分加速比。

| 场景 | hyperfine 墙钟秒，按运行顺序 | 异常值复核 |
|---|---|---|
| 热缓存 | 0.2042 / 0.2045 / 0.2050 / 0.2024 / 0.2041 / 0.2030 / 0.2030 | 无 |
| slot-api | 0.8349 / 0.9207 / 0.8448 / 0.8366 / 0.8198 / 0.8241 / 0.8274 | 0.9207 |
| protocol | 3.2002 / 3.0996 / 3.0699 / 3.0893 / 3.0367 / 3.0785 / 3.0970 | 3.2002、3.0367 |

hyperfine 2.0.0 本次未输出异常告警。对其 JSON `measurements[].time_wall_clock.value` 自动计算中位数、百分比，并用 inclusive 四分位数的 1.5 IQR 规则复核。小样本保留所有观测。真正的 A/B 用 `后−前`、`100×(后/前−1)`、`前/后`，在同一行显示秒差、百分比与倍数。

## 3. 泛型、宏和特性

**优先验证客户端 RPC。** `shared/client/src/connection.rs:1066–1143` 的 `AlephClient::call<P,R> → call_with_timeout<P,R> → request<P,R>` 把参数转 Value 后仍让请求构造、序列化、挂起表、发送、超时等待和响应分支随 P/R 实例化。CLI、TUI、NSH 的 `.call` 与 `.call_with_timeout` 文本候选数分别为 133、37、6，含测试和其他接收者。具体例子见 `interfaces/cli/src/commands/run_follow.rs:54`、`interfaces/tui/src/capability_settings.rs:246`、`desktop/nsh-shell/src/ipc_status.rs:79`。可保留泛型签名，将中段放入接收 `Option<Value>`、返回 Value 的非泛型异步函数，参考 `shared/client/src/gateway_client.rs:80–98`。保留选 socket、握手标志、注册与取消清理顺序、错误映射、Send 和生命周期。参数转码与响应反序列化仍按类型生成。

**次选终端帧。** `crates/aleph-terminal-provider-ipc/src/framing.rs:36–61,134–179` 在 `src/gateway/pty/provider.rs:1175–1185,1395` 与 `crates/aleph-terminal-provider/src/runtime.rs:87,149` 使用。先核对读写器与帧类型组合数。仅在重复实例显著时，将分块 I/O 收入非泛型函数，外层保留类型解码。需要时使用带 `Send + Unpin` 的异步读写 trait 对象，确认现有调用者约束与吞吐。已有 `src/gateway/handlers/mod.rs:1331–1350` 将闭包包装为 Arc 和 boxed Future，`src/tools/handlers/builtin.rs:41` 已有 `Arc<dyn AlephToolDyn>`，不再逐层加 Box。Rust `dyn Trait` 是进程内分派，不提供跨版本稳定 ABI。以上是源码候选，未测单态化实例数。实施前用独立诊断环境的 `cargo llvm-lines` 或固定 nightly 的 mono-items 对照实例与 IR 行数，基准仍走原工具链。

**宏集中度。** 工作区无自定义 proc-macro 成员。对 src 下简单 derive 属性静态计数，Core 的 Serialize / Deserialize / JsonSchema 分别约 1,783 / 1,786 / 572，另有约 1,560 处 async_trait 属性，协议库为 758 / 770 / 318。包含测试和条件代码，可能漏掉 qualified 属性或宏生成代码。工具和配置分别占 Core 的 282 和 130 处 JsonSchema。历史构建中 serde_derive、schemars_derive、tracing-attributes、async-trait 自身编译各 1.72、1.17、0.86、0.63 秒，无法据此判断展开耗时。

在 `git log -200 --no-merges --name-only --format= -- src desktop/nsh-shell/src shared/protocol/src` 中，shell_operator.rs 出现 18 次，research/state.rs 13 次，tools/scoped/dispatch.rs 12 次。`shared/protocol/src/browser_live.rs` 约 204 个所扫属性项但零次改动，`src/research/state.rs` 约 25 项且改动频繁。近期热点不完全符合 Prompt 最常改的假设。先用 rustc self-profile 定位展开/类型检查开销。只在持久化或内部结构无 schema 消费者时移除多余派生，保留工具发现、配置导出和协议快照。把类型移到同 crate 的另一文件不会形成 Cargo 边界。

**特性来源。** 根 `Cargo.toml:66,70,208–211,246–250,290,344–350,376–393,477` 与 `cargo tree -e features,no-dev -i` 显示 Tokio 普通图没有 full，test-util 属于开发依赖。serde 的 derive 使用广泛。reqwest 0.13 直接关闭默认，启用 blocking、native-tls、HTTP/2、代理等，matrix-sdk 带入 gzip，jsonschema 带入 rustls-no-provider。0.12 别名是 teloxide 和 reqwest-eventsource 的类型兼容边界。不要盲删 TLS、系统代理或强行合版。

按 `cargo tree --prefix depth -e normal` 恢复边，单独删掉根指定边后重新算可达集，以下为消失的包版本数上界。未重新求解特性，未覆盖 build/dev 依赖，不能换算成热编译秒数。

| 根边 | 减少上界 | 决策 |
|---|---:|---|
| extism | 73 | 默认带 Wasmtime/WASI，`plugin-wasm=[]` 无法关闭它。`src/extension/runtime/wasm/mod.rs` 有真实调用，暂不动插件运行时。 |
| matrix-sdk | 58 | 先隔离通信适配器再考虑可选构建，保留 SQLite 与消息测试。 |
| whatsapp-rust、wacore、whatsapp-rust-tokio-transport | 36 | 三者共同计，需维持锁定版本与线协议。 |
| printpdf | 33 | 整条边上界。0.12.8 默认 html 拉入 azul-layout。`src/builtin_tools/pdf_generate/native_engine.rs:8,398` 走 Op 与 ParsedFont，先试关 html，检验字符、字体嵌入与换行。 |
| serenity / git2 | 7 / 4 | 数量少仍可能慢。git2 的 vendored-openssl 经 libgit2-sys 引入构建脚本，不能假定 Windows 或 Linux 已装系统 OpenSSL。 |

开发快路径先用目标选择，Core 逻辑 `cargo check --locked -p alephcore --lib`，服务 `cargo build --locked -p alephcore --bin aleph-server`，壳 `cargo check --locked -p aleph-nsh-shell --features tsx-panel`。check 跳过最终代码生成和链接，不能替代运行验收。若后续需要功能裁剪，使用默认开启的正向能力特性和显式精简命令，避免 `fast` 与 Cargo 特性并集冲突。先盘点所有现有 `--no-default-features` 调用。缺失能力须可见，禁止静默替换。不同特性组合各自预热，分别记录切换成本。

## 4. 目标拓扑

箭头指向依赖。以下只画相关边，`+` 表示并列。新名称均为建议。服务端组合入口起初仍可用同包 bin，若要让实现依赖真正只属于 bin，需独立装配包或复用现有独立 Provider 进程。Cargo 同包普通依赖不是按 bin 隔离的。

```text
aleph-nsh-shell → aleph-desktop-host + aleph-client + aleph-panel-ui + shared-ui-logic
aleph-desktop-host → aleph-client + aleph-protocol   (启用 admission 时)
aleph-panel-ui → shared-ui-logic + aleph-protocol
aleph-client + shared-ui-logic → aleph-protocol

服务端装配包（远期） → alephcore + aleph-prompt-render + aleph-tool-pdf
alephcore → aleph-slot-api + aleph-harness-runtime + aleph-client + aleph-protocol
alephcore → aleph-sandbox-provider-ipc + aleph-voice-provider-ipc
alephcore + aleph-prompt-render → aleph-prompt-api
aleph-tool-pdf → aleph-slot-api + printpdf
aleph-slot-api → aleph-protocol
aleph-protocol → aleph-framing + aleph-voice-types
aleph-sandbox-provider-ipc → aleph-framing
aleph-voice-provider-ipc → aleph-voice-types + aleph-generation-api
```

`aleph-framing` 只含 std、头部校验与 FrameError，`aleph-voice-types` 只含语音线类型及必要 serde。原协议路径 re-export 同一类型。`aleph-prompt-api` 仅在实现确实需要注入时引入，收窄为快照与渲染接口。保留已有 `aleph-slot-api`、`aleph-harness-runtime`、`aleph-protocol`，不创建全局杂项 types 库。Core 保留业务状态、授权、会话和能力注册权，宿主仅做 I/O，复杂 UI 继续共享 Panel。进程间维持原 IPC，不引入 Rust 动态库 ABI。

## 5. 按预期投入产出排序的独立提交

| 阶段 | 改动范围与可验证收益 | 风险和回滚 |
|---|---|---|
| 1　缩短壳开发入口 | 只在 justfile 增加复用已构建服务与 Provider 的壳入口，沿用原 PATH 和 nsh run。保留 nsh-dev 和构建、打包入口。纯壳编辑时跳过 Panel 暂存及 server + 9 个 Provider 的构建选择。若原来全命中，收益仅为调度和暂存时间。 | 服务缺失或版本不符时给出原入口提示。核验首次启动、已有服务、IPC 和 Panel。撤回新增配方即可。 |
| 2　先断开 sandbox 的小依赖 | 抽 `shared/protocol/src/framing.rs` 到 `aleph-framing`，协议兼容导出，sandbox IPC 直接依赖它。相同四库场景预计 4→3。若复测有效，按同一模式另选语音类型作后续扩展，预计再到 2。 | 核对 `cargo tree -i aleph-protocol` 无旁路、边界长度与错误完全一致。保留原路径，整笔回退。协议本身和 slot-api 仍会重编。 |
| 3　收窄客户端泛型 | 仅 `shared/client/src/connection.rs` 及相应测试。比较多种 P/R 的实例、IR 与 CLI/TUI/NSH 构建。预计减少每种组合的重复 Future 代码，crate 数可不变。 | 覆盖握手、超时取消、断线清理、反序列化错误和并发。没有可复现收益就撤回该提交。 |
| 4　裁剪 PDF 默认特性 | 仅试 `printpdf` 关闭默认 html，核查 `cargo tree -i azul-layout` 及锁文件。收益主要在首次构建与特性切换。若仍依赖布局或热编无收益，降低优先级。 | 测中英文、多页、内嵌字体及导出回读，三平台任一异常就恢复原特性。 |
| 5　用小型 Prompt 逻辑试拆 | 从 `src/thinker/prompt_sanitizer.rs` 开始，独立纯渲染库与本地测试，保留原导出。仅对该库运行测试可跳过 Core 和服务链接。先核实改动频率，低频则暂缓。 | 逐字节对比输出，保留 Unicode 与注入标记测试。若 Core 直接依赖它，完整服务构建仍会重编 Core。只验证局部开发价值，回退恢复模块。 |

**远期边界需单独决策。** 第 5 步不自动扩展成拆编排。若整机编辑仍是瓶颈，再将装配上移，Core 只收窄接口，具体 Prompt、PDF 工具由外部注册。当前 `src/executor/builtin_registry/registry/struct_def.rs:53` 持有具体 PdfGenerateTool，`src/executor/builtin_registry/builder/constructor/mod.rs:146–148` 和 `src/executor/builtin_registry/definitions.rs:1031` 直接构造它。必须一并处理 schema、注册、测试工厂和旧 `-p alephcore --bin aleph-server` 入口兼容。没有兼容方案前保留原入口，不宣称实现叶子化。改动公开契约仍会广泛传播。

### 批准后的测量与合入条件

单步独立 Git worktree，基线与候选使用同一机器、工具链、锁文件策略、目标、jobs、特性、链接器和缓存设置，分别预热独立 target。先测 no-op，再在各自临时工作树用同一脚本交替做两种等价规模的私有函数体修改、公开类型修改和 UI 桥接修改，每轮编译前确认内容确实变化。恢复只限实验文件。每个场景用 hyperfine 预热 1 次、正式至少 7 次、导出 JSON，记录中位数、离散度、异常值、每轮非 fresh 的 package/target/kind。另跑 `cargo build --timings` 检查关键路径，避免计时混入分析开销。冷构建单列。收益若落在波动范围内不扩大改动。

保持原 `cargo build --locked`、`cargo test -p alephcore --lib`、受影响包测试、`cargo test -p aleph-nsh-shell --features tsx-panel`、`just panel-tsx-test`、`just nsh-dev` 与原生打包验证。按 `docs/reference/SUBSYSTEM_ROUTING.md`、`REDLINES.md`、`DESKTOP_SHELL.md`、`WINDOWS_RUNTIME.md`、`LINUX_DESKTOP.md` 在对应系统验证服务发现、IPC、平台依赖与启动。当前仅有 macOS 分组基线，未作发布验收。

## 6. 第 1 步　纯壳开发入口

只改桌面壳且已有兼容服务或可用产物时，可用 `just nsh-dev-fast`。修改服务、协议、Provider 或内嵌资源后仍用 `just nsh-dev`。完整入口先完成 `build-debug`，快入口先提示完整命令，随后都调用私有配方 `_nsh-dev-run`。该配方通过 `cargo metadata` 找到目标目录，将 `debug` 放到 PATH 首位，在 `desktop/nsh-shell` 执行 `nsh run` 并保留退出码。服务发现仍由宿主负责。若需要拉起服务，宿主查找可执行文件同目录，单靠 PATH 不能保证找到服务。

### 调用 `nsh run` 前的准备耗时

| 目标文件 | 重构前中位耗时 | 重构后中位耗时 | 耗时变化 | 重构前重编crate | 重构后重编crate |
|---|---:|---:|---:|---:|---:|
| `justfile`，`nsh-dev` → `nsh-dev-fast` | 69.232215 s | 0.070955 s | −69.161260 s（−99.898%，975.72× 快） | 1 包，2 个目标 | 0 |

**此倍数仅适用于跳过前置工作的时间。** 两组均以同一个记录调用后立即退出的 `nsh run` 替身为终点。完整入口实际打包和暂存 Panel、选择服务与九个 Provider 构建并执行暂存。快入口只做提示、元数据查询和转交。未计入 NSH 编译壳、服务就绪或应用驻留，未编辑壳源码。第 2 节的真实编辑场景仍待测。

| 命令 | 7 次墙钟秒，按原顺序 | 样本标准差 | 异常值 |
|---|---|---:|---|
| `just nsh-dev` | 71.093057 / 71.248861 / 74.878786 / 69.232215 / 68.700019 / 66.499451 / 63.928928 | 3.539278 s | 无 |
| `just nsh-dev-fast` | 0.077540 / 0.071756 / 0.071561 / 0.070955 / 0.068918 / 0.067046 / 0.067808 | 0.003501 s | 第 1 次偏高 |

hyperfine 未告警。按第 2 节的 1.5 IQR 规则，快组首轮偏高。保留全部样本，用未舍入值计算。两组各预热 1 次、正式 7 次，14 次均退出 0。共享启动配方后只重测快入口，沿用原基线。两组分时测量，未交错，机器负载和缓存状态可能变化，无法单独量化抽取配方的开销。完整组后几轮逐渐变快。完整组预热另编了 8 个依赖，未计入中位数。

**重编范围**　表中仅统计 `build-debug` 的服务和 Provider 构建。完整组 7 次正式日志每次都只有 `Compiling alephcore`。另一次 `just panel-tsx-stage` 后对同一 Cargo 命令追加 `--timings --message-format=json`，得到 1117 个 fresh 和 2 个非 fresh 产物，后者为 `alephcore@26.9.1` 的 `alephcore`（rlib）和 `aleph-server`（bin）。该次 Cargo 耗时 52.07 s，单列诊断，未逐轮采集目标 JSON。快入口不调用这次构建。`scripts/nsh_web_package.sh:49–53` 每次替换 `target/nsh-web-panel`，而 `build.rs:70–71` 在 `bundled-web-panel` 下追踪该路径，这与未改源码也重编 Core 的现象一致。未单独隔离目录更新时间的影响。

### 复现与限制

- 在隔离目录分别解出 `c84c9e6310` 的两份 `git archive`，基线使用原 `justfile`，候选替换为修复后的 `justfile`（Git blob `d8cdee59c858cb91fdc9db54980133f9b52afcc6`）。逐一比对受跟踪文件，基线内容一致，候选仅该文件变化。`skills` 和 `plugins` 子模块均为空。macOS arm64，Rust/Cargo 1.99.1，Just 1.59.0，NSH 0.10.0，hyperfine 2.0.0。共用临时 `CARGO_HOME`，`CARGO_BUILD_JOBS=8`，各自设置 `CARGO_TARGET_DIR="$PWD/target"`。
- 本机 `nsh check` 生成 `.nsh/rust-describe`，原脚本复制锁文件到 `.nsh/rust` 时失败。仅在基线副本 `interfaces/panel/.nsh` 下建 `rust -> rust-describe` 软链，临时 PATH 使用匹配的 wasm-bindgen CLI 0.2.129，补齐生成工作区的缺包后离线测量。工作树未改这些配置。
- 在 PATH 前放置 `nsh` 包装脚本，只有 `run` 校验当前目录和 PATH、追加调用记录并返回 0，其他命令委托真实 NSH。先运行完整入口备齐服务和九个 Provider。正式对照设 `CARGO_NET_OFFLINE=true`，两组分别在各自副本中运行下列命令。基线的 `$d` 为本机 `/tmp/aleph-nsh-01.TP4QEQ`，使用 `bench.sh`、`real-base.{json,log}`、`invocations.log` 和 `timings.jsonl`。最终候选的 `$d` 为其 `fix1` 子目录，使用该目录的 `bench.sh`、`real-fast.{json,log}` 和 `invocations.log`。每组有 8 次转交。上层 `real-fast.{json,log}` 保留 `07ea7f04a1` 的初版数据，未纳入本表。

```sh
hyperfine --shell=sh --warmup 1 --runs 7 --export-json "$d/real-base.json" 'just nsh-dev >>"$d/real-base.log" 2>&1'
hyperfine --shell=sh --warmup 1 --runs 7 --export-json "$d/real-fast.json" 'just nsh-dev-fast >>"$d/real-fast.log" 2>&1'
```

**启动验证**　Bash 回归覆盖空格路径、无本地服务文件、先提示后转交、退出码 0 和 37，以及两入口的 `just --dry-run` 执行顺序和共享启动命令。以下宿主、平台和 NSH 验证沿用 `07ea7f04a1` 的记录，本次修复未重跑。宿主与壳库测试共 148 通过、4 忽略。原样 `nsh run` 受 NSH 对 `vendor/nsh-platform-linux` 路径补丁的检查阻断。仅在另一探测副本移除 Linux、Windows 路径补丁并记录 `publish_outcome`，真实 macOS NSH 在限制外连的环境中复用兼容回环夹具得到 `Ok(false)`，缺服务时提示完整入口并报找不到 `aleph-server`，同目录有夹具时得到 `Ok(true)`。未改动的宿主库探测结论一致。只核验到宿主准入，未验证完整 Core、Panel 交互或原样仓库端到端启动。跨目标 LLVM IR 确认 Windows 文件名为 `aleph-server.exe`、Linux 为 `aleph-server`，未在这两个系统运行或验收发布包。

**决定**　保留独立快入口。原构建、测试、网络策略和打包路径不变，遇到缺失或陈旧产物切回 `just nsh-dev`。本步可独立回退。上述 NSH 路径兼容问题仍需单独处理。

## 7. 第 2 步　隔离 Sandbox 帧协议

**协议库失效时，重编库从 4 个降至 3 个，Sandbox IPC 保持缓存命中。** 本轮墙钟中位数增加 0.092590 s，小于候选组的样本标准差 0.198044 s。两组分时测量且样本范围重叠，无法确认稳定加速或变慢。保留已验证的依赖隔离收益，不据此扩大拆分范围。

| 目标文件 | 重构前中位耗时 | 重构后中位耗时 | 耗时变化 | 重构前重编crate | 重构后重编crate |
|---|---:|---:|---:|---:|---:|
| 无改动，热缓存 | 0.204076 s | 0.204439 s | +0.000363 s（+0.178%，0.9982×） | 0 | 0 |
| `crates/aleph-slot-api/src/descriptor.rs` 所属库失效 | 0.883107 s | 0.845710 s | −0.037397 s（−4.235%，1.0442×） | 1 | 1 |
| `shared/protocol/src/commands.rs` 所属库失效 | 3.197306 s | 3.289896 s | +0.092590 s（+2.896%，0.9719×） | 4 | 3 |
| `crates/aleph-framing/src/lib.rs` 所属库失效 | 无独立库 | 3.270016 s | 无可比基线 | — | 5 |

倍数按前值除以后值计算。每组预热 1 次、正式 7 次，hyperfine 未告警。按第 2 节的 1.5 IQR 规则复核，保留全部正式样本，用未舍入值计算。

| 场景 | 墙钟秒，按正式运行顺序 | 样本标准差 | 异常值 |
|---|---|---:|---|
| 热缓存，前 | 0.204076 / 0.203785 / 0.201512 / 0.209763 / 0.201544 / 0.210271 / 0.204955 | 0.003578 s | 无 |
| 热缓存，后 | 0.204439 / 0.201395 / 0.209365 / 0.200596 / 0.205777 / 0.203277 / 0.218723 | 0.006234 s | 第 7 次偏高 |
| slot-api，前 | 0.895615 / 0.866119 / 0.856794 / 0.907979 / 0.883107 / 0.907588 / 0.878479 | 0.019787 s | 无 |
| slot-api，后 | 0.810246 / 0.937016 / 0.839312 / 0.835349 / 0.901537 / 0.891446 / 0.845710 | 0.044954 s | 无 |
| protocol，前 | 3.323911 / 3.302545 / 3.155755 / 3.316197 / 3.160403 / 3.197306 / 3.165889 | 0.078556 s | 无 |
| protocol，后 | 3.063990 / 3.212038 / 3.289896 / 3.284403 / 3.654551 / 3.377247 / 3.532387 | 0.198044 s | 无 |
| framing，后 | 3.233072 / 3.353499 / 3.303606 / 3.253007 / 3.184677 / 3.270016 / 3.272305 | 0.053203 s | 无 |

**重编范围**　各场景的 1 次预热、7 次正式及另跑的 `--timings -v` 均核对 Cargo JSON 中 `fresh=false` 的 `compiler-artifact`。每组 9 次的包、目标和类型一致。以下目标均为 `lib`，包名中的连字符换为下划线即目标名。`aleph-protocol` 版本为 0.1.0，其他包均为 26.9.1。

- 热缓存无重编，两侧 `slot-api` 失效均只重编 `aleph-slot-api`。
- 协议失效两侧都重编 `aleph-protocol`、`aleph-slot-api`、`aleph-voice-provider-ipc`。只有基线还重编 `aleph-sandbox-provider-ipc`。
- 新帧库失效会重编上述四库和 `aleph-framing`。直接改帧格式仍影响双方。

**单次 timings 观察**　协议库失效的基线中，Sandbox IPC 和 `aleph-slot-api` 同在第 2.39 s 开始编译，分别耗时 0.32 s 和 0.69 s。两侧最后完成的都是 `aleph-slot-api`。本次去掉的 Sandbox 工作可与其他库并行，不能将其编译时长直接计为墙钟节省。帧库失效时，第 0.26 s 协议与 Sandbox IPC 同时开始编译，验证了两者并列依赖新库。

**复现**　以 `fa6d17ab64` 和本步改动在同一隔离工作树先后测量。macOS arm64，Rust/Cargo 1.99.1，hyperfine 2.0.0，复用 `/tmp/aleph-audit.IaC5Qa/home` 的离线缓存，8 jobs，无 sccache，分别预构建独立 target。沿用第 2 节三包命令、默认特性与指纹时间戳回拨，未修改源码来计时。表内文件名来自 `cargo -v` 首报路径，计量单位为整个库。未测真实语义编辑、Core、最终链接和发布包。

本机记录在 `/tmp/aleph-framing-02.YzxMz8`，含 `env.sh`、`build.sh`、`bench.sh` 和 `analyze.py`。在各自版本下令 `d=/tmp/aleph-framing-02.YzxMz8`，`side=before` 或 `after`，先执行 `"$d/env.sh" "$side" "$d/build.sh"`，再执行 `"$d/env.sh" "$side" bash "$d/bench.sh" noop slot-api protocol`，候选另加 `framing`。复测应使用新输出目录，脚本按轮追加日志。每组保存 `bench.json`、`runs.jsonl`、`nonfresh.json`、`timings.jsonl` 和 `timings.html`。首次候选协议组第 3 次正式运行与 `cargo tree` 检查争用包缓存锁，整组保留在 `after/protocol-with-cache-lock`，中位 3.091664 s。表中采用无锁等待的整组复测。

**验证与回退**　旧路径兼容测试先因 `aleph_framing` 未解析而失败，迁移后通过。新库与旧帧模块逐字节一致。`cargo test --locked -p aleph-framing -p aleph-protocol -p aleph-sandbox-provider-ipc` 共 552 通过、0 失败，协议库已有 2 个文档测试忽略。`cargo tree --locked -p aleph-sandbox-provider-ipc -e normal` 在本机和 `--target all` 均已无协议库。仅在 macOS 运行测试，Windows、Linux 未执行。保留这次依赖隔离，若出现兼容问题可独立回退本步提交。Voice 依赖与各平台构建、测试和打包入口均未改动。

## 8. 第 3 步　共享客户端 RPC 异步请求流程

**CLI、TUI、NSH 三个库的 `request` 相关 LLVM IR 共从 73,329 行降至 27,910 行，减少 61.939%。** 下游仍有 63 组泛型实例。每组只负责分配 ID、转换参数、等待共享函数和解码响应。请求构造、序列化、脱敏日志、登记、发送、等待和 RPC 错误映射由 `aleph-client` 的私有 `request_value` 执行。原有 API、握手顺序、取消和断线策略不变。

### LLVM IR 与实例

| 单独构建的库 | `request` 异步实例，前 → 后 | `request_value` 异步实例，前 → 后 | 相关 IR 行，前 → 后 | 行数变化 |
|---|---:|---:|---:|---:|
| `aleph_cli` | 36 → 36 | 0 → 0 | 41,910 → 15,964 | −61.909% |
| `aleph_tui` | 20 → 20 | 0 → 0 | 23,272 → 8,850 | −61.971% |
| `aleph_nsh_shell` | 7 → 7 | 0 → 0 | 8,147 → 3,096 | −61.998% |
| `aleph_client` | 1 → 1 | 0 → 1 | 1,160 → 1,427 | +23.017% |

在相同工具链下分别运行 `cargo rustc --locked -p <包名> --lib -- --emit=llvm-ir,link`，NSH 在 `--lib` 后加 `--features tsx-panel`。只统计 `.ll` 中解码名以 `<aleph_client::connection::AlephClient>::request` 或 `::request_value` 开头的函数定义，从 `define` 到闭合 `}` 逐行计算，含构造函数、异步体及其内部闭包，排除 `declare` 和其他类型的辅助函数。实例按异步体 `::{closure#0}` 的定义计数。两版的泛型异步体名称逐项一致。候选的共享函数在三个调用方均只有声明，在客户端单独定义一次，共 986 行。四个库合计从 74,489 行降至 29,337 行（−60.616%）。这里的行数只衡量指定函数的 IR 规模，不能推算最终二进制大小或构建提速比例。

**代价**　另按 LLVM 符号独立核对定义行数，并比较 `request` 构造函数的 `sret` 返回槽。四个库共 64 个泛型异步实例的返回槽均增加 112 字节，例如 NSH 从 872–896 字节增至 984–1,008 字节。这反映本次 dev 构建中外层 Future 的布局变化。未增加装箱，未测发布版布局或运行时内存峰值。

### 增量构建与链接（首次分时测量）

分别运行 `cargo build --offline --locked -p <包名> --message-format=json`，保留默认特性，`aleph-nsh-shell` 另加 `--features tsx-panel`。每个包先预构建并确认热缓存，再分别使 `aleph-client` 库或调用方自身的库失效。计时包括最终二进制链接。沿用第 2 节的指纹回拨法，按当前构建 JSON 中 `.rmeta` 的哈希定位对应的 `dep-lib-*`，每轮准备时执行 `touch -t 202001010101`。表中路径为 `cargo -v` 首报的源文件，实际失效范围为整个库。未修改这些文件的内容，未测真实语义编辑和冷构建。

| 目标文件 | 重构前中位耗时 | 重构后中位耗时 | 耗时变化 | 重构前重编crate（包 / 目标） | 重构后重编crate（包 / 目标） |
|---|---:|---:|---:|---:|---:|
| CLI，`shared/client/src/config.rs` 所属库失效 | 2.104208 s | 2.149575 s | +0.045367 s（+2.156%，0.9789×） | 3 / 5 | 3 / 5 |
| CLI，`interfaces/cli/src/commands/gateway_cmd.rs` 所属库失效 | 1.421826 s | 1.454728 s | +0.032902 s（+2.314%，0.9774×） | 1 / 3 | 1 / 3 |
| TUI，`shared/client/src/config.rs` 所属库失效 | 1.600273 s | 1.542524 s | -0.057749 s（-3.609%，1.0374×） | 2 / 3 | 2 / 3 |
| TUI，`interfaces/tui/src/tui/mod.rs` 所属库失效 | 1.247816 s | 1.296626 s | +0.048811 s（+3.912%，0.9624×） | 1 / 2 | 1 / 2 |
| NSH，`shared/client/src/config.rs` 所属库失效 | 2.164785 s | 2.306819 s | +0.142035 s（+6.561%，0.9384×） | 3 / 4 | 3 / 4 |
| NSH，`desktop/nsh-shell/src/deep_link.rs` 所属库失效 | 1.841922 s | 1.925786 s | +0.083865 s（+4.553%，0.9565×） | 1 / 2 | 1 / 2 |

两版的非 fresh 包和目标逐轮一致。客户端失效时，CLI 重编 `aleph_client`、`aleph_tui`、`aleph_cli` 三个库及 `al`、`aleph` 两个二进制。TUI 重编 `aleph_client`、`aleph_tui` 两个库及 `aleph-tui`。NSH 重编 `aleph_client`、`aleph_desktop_host`、`aleph_nsh_shell` 三个库及 `aleph-nsh-shell`。仅调用方失效时，均只重编自身库及上述对应二进制。

### 分时与交替测量

首轮按版本分时测量，每组 `hyperfine --shell=sh --warmup 1 --runs 7 --prepare ... --export-json ...`，另在同一失效条件下运行 `cargo build --timings -v`。NSH 客户端失效组的样本区间不重叠。单次 timings 中 `aleph-client` 均耗时 0.34 s，NSH 库由 0.60 s 变为 0.66 s，NSH 二进制由 0.75 s 变为 0.82 s。单次记录不足以确定差异来源。

为检查分时负载的影响，另用 `--warmup 2 --runs 14` 在每组内逐轮交替版本，按顺序记录版本和 JSON，每版仍为一次预热和七次正式运行。仅在 `--prepare` 阶段切换同一路径的 `connection.rs`，核对源码并复用该版本的时间戳和独立 target。客户端失效组先基线，调用方失效组先候选。NSH 两组再交换先后顺序复测一次。逐轮检查 Cargo 的 `package_id`、`target.name`、`target.kind` 和退出码。所有样本均保留，按第 2 节的 inclusive 四分位数和 1.5 IQR 规则复核异常值。变化、百分比和倍数用未舍入值计算。

**交替复测**

| 目标文件 | 重构前中位耗时 | 重构后中位耗时 | 耗时变化 | 重构前重编crate（包 / 目标） | 重构后重编crate（包 / 目标） |
|---|---:|---:|---:|---:|---:|
| CLI，`shared/client/src/config.rs` 所属库失效 | 2.260825 s | 2.272546 s | +0.011721 s（+0.518%，0.9948×） | 3 / 5 | 3 / 5 |
| CLI，`interfaces/cli/src/commands/gateway_cmd.rs` 所属库失效 | 1.478772 s | 1.502795 s | +0.024024 s（+1.625%，0.9840×） | 1 / 3 | 1 / 3 |
| TUI，`shared/client/src/config.rs` 所属库失效 | 1.586775 s | 1.603042 s | +0.016268 s（+1.025%，0.9899×） | 2 / 3 | 2 / 3 |
| TUI，`interfaces/tui/src/tui/mod.rs` 所属库失效 | 1.318507 s | 1.328959 s | +0.010451 s（+0.793%，0.9921×） | 1 / 2 | 1 / 2 |
| NSH，`shared/client/src/config.rs` 所属库失效 | 2.203628 s | 2.303504 s | +0.099876 s（+4.532%，0.9566×） | 3 / 4 | 3 / 4 |
| NSH，`desktop/nsh-shell/src/deep_link.rs` 所属库失效 | 1.812185 s | 1.827219 s | +0.015034 s（+0.830%，0.9918×） | 1 / 2 | 1 / 2 |
| NSH 反序，`shared/client/src/config.rs` 所属库失效 | 2.351115 s | 2.369086 s | +0.017971 s（+0.764%，0.9924×） | 3 / 4 | 3 / 4 |
| NSH 反序，`desktop/nsh-shell/src/deep_link.rs` 所属库失效 | 1.898296 s | 1.902629 s | +0.004333 s（+0.228%，0.9977×） | 1 / 2 | 1 / 2 |

<details>
<summary>各组正式样本、标准差与异常值</summary>

| 场景 | 墙钟秒，按正式运行顺序 | 样本标准差 | 1.5 IQR 异常值（秒） |
|---|---|---:|---:|
| 分时 CLI 客户端，前 | 2.089719 / 2.092733 / 2.084379 / 2.140268 / 2.104208 / 2.160850 / 2.246321 | 0.058217 s | 2.246321 |
| 分时 CLI 客户端，后 | 2.116129 / 2.149575 / 2.190121 / 2.149429 / 2.107169 / 2.181469 / 2.214429 | 0.039259 s | 无 |
| 分时 CLI 调用方，前 | 1.413654 / 1.520448 / 1.421826 / 1.498548 / 1.460643 / 1.416840 / 1.402198 | 0.046362 s | 无 |
| 分时 CLI 调用方，后 | 1.401110 / 1.516456 / 1.473079 / 1.454728 / 1.495209 / 1.402577 / 1.450131 | 0.043564 s | 无 |
| 分时 TUI 客户端，前 | 1.602432 / 1.600273 / 1.612706 / 1.610209 / 1.593690 / 1.541230 / 1.590853 | 0.024192 s | 1.541230 |
| 分时 TUI 客户端，后 | 1.542524 / 1.566652 / 1.491078 / 1.557357 / 1.585895 / 1.530303 / 1.514195 | 0.032322 s | 无 |
| 分时 TUI 调用方，前 | 1.184424 / 1.202410 / 1.192793 / 1.261106 / 1.247816 / 1.290452 / 1.292156 | 0.045627 s | 无 |
| 分时 TUI 调用方，后 | 1.268118 / 1.257787 / 1.296626 / 1.334232 / 1.290898 / 1.307050 / 1.359653 | 0.035691 s | 无 |
| 分时 NSH 客户端，前 | 2.210324 / 2.129760 / 2.192696 / 2.164785 / 2.158337 / 2.158750 / 2.237327 | 0.036593 s | 无 |
| 分时 NSH 客户端，后 | 2.287197 / 2.277133 / 2.302722 / 2.355593 / 2.344423 / 2.321488 / 2.306819 | 0.028772 s | 无 |
| 分时 NSH 调用方，前 | 1.793839 / 1.841922 / 1.845702 / 1.886185 / 1.794901 / 1.918433 / 1.819518 | 0.046269 s | 无 |
| 分时 NSH 调用方，后 | 1.943408 / 2.011179 / 1.914809 / 1.941610 / 1.906920 / 1.875725 / 1.925786 | 0.042069 s | 2.011179 |
| 交替 CLI 客户端，前 | 2.316146 / 2.207840 / 2.220671 / 2.247956 / 2.260825 / 2.304405 / 2.312484 | 0.044591 s | 无 |
| 交替 CLI 客户端，后 | 2.288183 / 2.190140 / 2.241022 / 2.346000 / 2.250936 / 2.272546 / 2.308447 | 0.050273 s | 无 |
| 交替 CLI 调用方，前 | 1.470603 / 1.475242 / 1.466579 / 1.494364 / 1.480954 / 1.478772 / 1.483862 | 0.009142 s | 无 |
| 交替 CLI 调用方，后 | 1.472956 / 1.540518 / 1.502795 / 1.484272 / 1.506207 / 1.543126 / 1.489482 | 0.027129 s | 无 |
| 交替 TUI 客户端，前 | 1.545099 / 1.612677 / 1.578323 / 1.594114 / 1.586775 / 1.565450 / 1.624642 | 0.027147 s | 无 |
| 交替 TUI 客户端，后 | 1.587017 / 1.616825 / 1.593846 / 1.585188 / 1.612625 / 1.603042 / 1.709264 | 0.043119 s | 1.709264 |
| 交替 TUI 调用方，前 | 1.303768 / 1.334742 / 1.318507 / 1.303176 / 1.325806 / 1.303788 / 1.323743 | 0.012758 s | 无 |
| 交替 TUI 调用方，后 | 1.328959 / 1.310533 / 1.344387 / 1.304169 / 1.345776 / 1.317852 / 1.333227 | 0.016182 s | 无 |
| 交替 NSH 客户端，前 | 2.180609 / 2.239595 / 2.203628 / 2.162341 / 2.195239 / 2.218233 / 2.321194 | 0.052173 s | 2.321194 |
| 交替 NSH 客户端，后 | 2.360839 / 2.193816 / 2.215783 / 2.303504 / 2.330494 / 2.330644 / 2.189633 | 0.072734 s | 无 |
| 交替 NSH 调用方，前 | 1.774313 / 1.825591 / 1.925730 / 1.812185 / 1.836700 / 1.775895 / 1.780800 | 0.053398 s | 1.925730 |
| 交替 NSH 调用方，后 | 1.827219 / 1.904546 / 1.790996 / 1.904719 / 1.820152 / 1.864238 / 1.813337 | 0.045314 s | 无 |
| 反序 NSH 客户端，前 | 2.261673 / 2.435300 / 2.351115 / 2.305133 / 2.361848 / 2.417712 / 2.330535 | 0.060788 s | 无 |
| 反序 NSH 客户端，后 | 2.277153 / 2.516310 / 2.319723 / 2.378881 / 2.369086 / 2.399588 / 2.356855 | 0.074804 s | 2.516310 |
| 反序 NSH 调用方，前 | 1.876288 / 1.927869 / 1.869340 / 1.876265 / 1.901183 / 1.898296 / 1.919530 | 0.022689 s | 无 |
| 反序 NSH 调用方，后 | 1.994604 / 1.893500 / 1.877018 / 1.902629 / 1.918907 / 1.944426 / 1.878053 | 0.042108 s | 无 |

</details>

### 复现、验证与回退

基线 `59b61ff558`，候选 `shared/client/src/connection.rs` 的 Git blob 为 `96b194d42365d92218c7ed36d139c383406d35c0`。同一隔离工作树、macOS arm64、Rust/Cargo 1.99.1、LLVM 23.1.1、hyperfine 2.0.0。设置 `CARGO_HOME=/tmp/aleph-audit.IaC5Qa/home`、`CARGO_NET_OFFLINE=true`、`CARGO_BUILD_JOBS=8`、`RUSTC_WRAPPER=''`，使用默认 dev 配置与独立 `CARGO_TARGET_DIR`。先执行 `nsh check interfaces/panel` 和 `nsh build interfaces/panel -o interfaces/panel/out-bundle`，两版共用该资源。

本机数据位于 `/tmp/aleph-rpc-03.3w8FWv`。`ir.sh` 和 `ir.py` 对应两版的 `*-ir/*.ll`、按函数列出的 JSON 与 `summary.json`。`build.sh`、`bench.sh` 和 `analyze.py` 分别构建、计时、核验各组的 `bench.json`、`runs.jsonl`、`nonfresh.json` 和 `timings.jsonl`，每组另存 `timings.html`。`paired.py`、`counterbalanced.py` 与对应的 `*-analysis.py` 处理交替复测，`order` 记录每一轮的版本。初次基线 CLI、TUI 客户端两组误选其他特性组合的指纹，实际均未重编，原日志保留在 `invalid/`，改按 `.rmeta` 匹配后完整重测。各脚本使用本机路径，复测时需指定新的隔离目录与对应版本的源码。

`cargo test --locked -p aleph-client request_value` 先按预期报 E0599。实现后 `cargo test --locked -p aleph-client` 共 86 项通过，覆盖握手、关闭后不恢复、乱序响应、取消与超时、本地 IPC、参数和响应类型错误、RPC 错误字段以及发送后断线只收到一次请求。`cargo check --locked -p aleph-cli -p aleph-tui -p aleph-nsh-shell --features aleph-nsh-shell/tsx-panel` 通过。`desktop/nsh-shell/src/app.rs:36` 在两版均有 `std::cell::Cell` 未使用警告。仅验证 macOS 开发构建，未运行 Windows、Linux、桌面端到端测试和发布打包。未改构建、测试与发布入口。

**决定**　保留这次小范围改动，依据是三个调用方均能复核的 IR 缩减。没有观察到墙钟提速，重编包和目标数量不变。交替复测六组中位耗时均增加，其中五组增加 0.010–0.024 s。NSH 客户端失效组在分时、交替、反序三轮分别增加 6.561%、4.532%、0.764%，反序时仅相差 0.018 s。交替和反序两轮的样本区间均有重叠，未能稳定复现首轮的回归幅度，小幅变慢的风险仍在。不据此扩大改造，若实际编辑或发布版验证出现不可接受的开销，可独立回退本步。

## 9. 真实源码编辑实验（2026-12-17 至 18 日）

**结论**　构建 aleph-server 时，三种 Core 编辑主要在等 alephcore 库。服务热空跑中位数 0.535 秒，改 Prompt、调度、Gateway 分别要 53.45、67.62、65.40 秒。仅改壳展示文案需 3.33 秒，Core 未失效。RPC 抽取没有显示稳定的真实编译净收益。建议保留当前范围，暂停推广和回退。NSH 调用端有偏慢信号，详见第 10 节。

### 9.1 基线与复现

[工具和命令](../../qa/incremental_edits/README.md) · [机器摘要](../../qa/incremental_edits/summary.json) · [设计](../../docs/superpowers/specs/2026-12-17-incremental-real-edits-design.md)。原始目录 `/Volumes/TBU/Workspace/aleph-real-edits.AHMf0tcM`，保留逐轮 Cargo JSON、stderr、hyperfine JSON、timings HTML、切换日志、依赖树、历史和验收记录。本次约 60 GiB，含隔离缓存。复测另建目录，无需历史临时文件。

- 起点为干净 main 的 be07c3a5549c55fdba25e1c2b68f7079ab6b63f0，仅比 09ad673019 多任务书。原树只有一个检出。新建同卷独立工作树 perf/incremental-real-edits，测量工具提交 adf72d4afb。plugins 和 skills 未初始化。卷初始可用 237 GiB，复核阶段约 179 GiB。原树 Panel 五个文件约 17 MiB，复制后逐一比对 SHA-256。未改全局配置、原 target 或服务。
- 本机 macOS 27.2.1（26B131）arm64，rustc/Cargo 1.99.1，LLVM 23.1.1，Apple ld-27200，hyperfine 2.0.0。隔离 Cargo home 离线，锁文件哈希和环境见摘要，默认 dev、8 jobs、incremental 开、RUSTC_WRAPPER 为空。Core 默认特性，壳全程启用 tsx-panel。各组使用固定源码路径，8 个独立 target。两组 Core 冷预构建有重叠，server 14m57s、lib 14m09s 仅作准备记录。所有正式构建串行，包含 Cargo 启动、原生编译、目标需要的链接和 JSON 输出。未测应用启动、运行性能或发布配置。第 6 节启动准备和本轮验收 check 不进入比较。
- 服务组首轮准备又构建了 waproto、whatsapp-rust 等及 Core，约 91 秒，原因未定位。该阶段不计时。每次装入版本和起始态后重新构建至全 fresh，再开始实验。只将 shared/client/src/connection.rs 换为 59b61ff558 对应 blob 作为旧版。旧版与候选只差 RPC 抽取和测试。切换引起的额外编译全部留在计时外。每次只改一个函数体中的文本，校验 Git 原件、唯一锚点、变体哈希、dep-info 及库内字节。实际编译记录证实八个编辑点均启用。未运行任何变体。
- 273 个正式样本含 56 次空跑、49 次单边编辑和 84 对 RPC 样本。另以同一缓存追加 NSH 调用端 14 对，合计 301 次。每个正式样本由 hyperfine 自动预热一次，准备和收尾钩子分别负责写入及校验。奇数轮预热 A→B、正式 B→A，偶数轮相反。正序每轮旧→新，反序新→旧。首次和重复编辑均留下记录，但正式统计只描述已见过两种字面量的热增量，不外推至陌生代码。未发现正式阶段锁等待、失败或目标不符。预实验、准备与验证用时均不混入样本。

### 9.2 按命令与目标文件比较

统一前缀 `cargo build --locked --message-format=json`。命令和文件简称如下。无前版的场景仅列当前值，RPC 空跑为独立热对照。时间单位为秒，变化按后减前、相对前值百分比、前除以后倍数给出。重编列列出目标名，按 package ID、target、kind 去重。al 和 aleph 同属 aleph-cli，aleph-server 和 alephcore 同属 alephcore。完整三元组见摘要。

| 简称 | 构建参数或实际编辑文件 |
|---|---|
| server / lib | `-p alephcore --bin aleph-server` / `-p alephcore --lib` |
| cli / tui / nsh | `-p aleph-cli` / `-p aleph-tui` / `-p aleph-nsh-shell --features tsx-panel` |
| Prompt / 调度 / 授权 | src/harness/agent/prompt.rs / src/tools/scoped/dispatch.rs / src/gateway/execution_engine/shell_authority.rs |
| 纯壳 / 共享 | desktop/nsh-shell/src/shell_operator.rs / shared/client/src/config.rs |
| cli / tui / nsh 调用端 | interfaces/cli/src/commands/gateway_cmd.rs / interfaces/tui/src/tui/mod.rs / desktop/nsh-shell/src/autostart.rs |

| 目标文件与构建命令 | 重构前中位耗时 | 重构后中位耗时 | 耗时变化 | 重构前重编 crate | 重构后重编 crate |
|---|---:|---:|---:|---|---|
| server 热空跑 |  | 0.5350 |  |  | 无 |
| server Prompt |  | 53.4540 |  |  | aleph-server、alephcore |
| server 调度 |  | 67.6196 |  |  | aleph-server、alephcore |
| server 授权 |  | 65.4050 |  |  | aleph-server、alephcore |
| lib 热空跑 |  | 0.5137 |  |  | 无 |
| lib Prompt |  | 67.7820 |  |  | alephcore |
| lib 调度 |  | 71.0715 |  |  | alephcore |
| lib 授权 |  | 62.4757 |  |  | alephcore |
| cli 热空跑 | 0.3257 | 0.3028 | -0.0228（-7.01%，1.075×） | 无 | 无 |
| cli 共享 正序 | 3.4235 | 3.4082 | -0.0153（-0.45%，1.004×） | al、aleph、aleph_cli、aleph_tui、aleph_client | al、aleph、aleph_cli、aleph_tui、aleph_client |
| cli 共享 反序 | 3.4968 | 3.2540 | -0.2428（-6.94%，1.075×） | al、aleph、aleph_cli、aleph_tui、aleph_client | al、aleph、aleph_cli、aleph_tui、aleph_client |
| cli 调用端 正序 | 2.5172 | 1.7396 | -0.7776（-30.89%，1.447×） | al、aleph、aleph_cli | al、aleph、aleph_cli |
| cli 调用端 反序 | 2.5382 | 2.4231 | -0.1151（-4.53%，1.048×） | al、aleph、aleph_cli | al、aleph、aleph_cli |
| tui 热空跑 | 0.2924 | 0.2899 | -0.0025（-0.85%，1.009×） | 无 | 无 |
| tui 共享 正序 | 2.2045 | 2.0558 | -0.1487（-6.75%，1.072×） | aleph-tui、aleph_tui、aleph_client | aleph-tui、aleph_tui、aleph_client |
| tui 共享 反序 | 2.1780 | 2.1688 | -0.0092（-0.42%，1.004×） | aleph-tui、aleph_tui、aleph_client | aleph-tui、aleph_tui、aleph_client |
| tui 调用端 正序 | 2.0054 | 1.9367 | -0.0686（-3.42%，1.035×） | aleph-tui、aleph_tui | aleph-tui、aleph_tui |
| tui 调用端 反序 | 2.0505 | 2.0672 | +0.0167（+0.82%，0.992×） | aleph-tui、aleph_tui | aleph-tui、aleph_tui |
| nsh 热空跑 | 0.3557 | 0.3516 | -0.0041（-1.14%，1.012×） | 无 | 无 |
| nsh 纯壳 |  | 3.3339 |  |  | aleph-nsh-shell、aleph_nsh_shell |
| nsh 共享 正序 | 2.5404 | 3.5162 | +0.9758（+38.41%，0.722×） | aleph_desktop_host、aleph-nsh-shell、aleph_nsh_shell、aleph_client | aleph_desktop_host、aleph-nsh-shell、aleph_nsh_shell、aleph_client |
| nsh 共享 反序 | 3.3024 | 3.4976 | +0.1951（+5.91%，0.944×） | aleph_desktop_host、aleph-nsh-shell、aleph_nsh_shell、aleph_client | aleph_desktop_host、aleph-nsh-shell、aleph_nsh_shell、aleph_client |
| nsh 调用端 正序 | 3.2208 | 3.3796 | +0.1588（+4.93%，0.953×） | aleph-nsh-shell、aleph_nsh_shell | aleph-nsh-shell、aleph_nsh_shell |
| nsh 调用端 反序 | 3.2393 | 3.3264 | +0.0870（+2.69%，0.974×） | aleph-nsh-shell、aleph_nsh_shell | aleph-nsh-shell、aleph_nsh_shell |
| 复核 nsh 调用端 正序 | 3.9026 | 4.0986 | +0.1959（+5.02%，0.952×） | aleph-nsh-shell、aleph_nsh_shell | aleph-nsh-shell、aleph_nsh_shell |
| 复核 nsh 调用端 反序 | 3.8695 | 3.8261 | -0.0434（-1.12%，1.011×） | aleph-nsh-shell、aleph_nsh_shell | aleph-nsh-shell、aleph_nsh_shell |

### 9.3 同轮差值

正值表示新版更慢，按轮次记录。

| 场景 | 后减前（秒） | 配对差中位数 | IQR | 变慢对数 |
|---|---|---:|---:|---:|
| cli 共享 正序 | +1.3665 / -0.0206 / -0.7633 / +0.2016 / -0.3811 / +2.5588 / -0.3837 | -0.0206 | 1.1664 | 3/7 |
| cli 共享 反序 | -0.0127 / +1.4842 / +0.8675 / -0.0281 / -3.2977 / -0.2245 / -0.3544 | -0.0281 | 0.7168 | 2/7 |
| cli 调用端 正序 | -0.9843 / +0.0003 / -3.1977 / +0.4627 / +0.2339 / -2.8114 / -0.0046 | -0.0046 | 2.0150 | 3/7 |
| cli 调用端 反序 | -1.0306 / +1.9040 / +1.9959 / -0.0095 / -1.7436 / -0.4022 / +0.8847 | -0.0095 | 2.1108 | 3/7 |
| tui 共享 正序 | -2.2556 / +1.6806 / -1.5180 / -0.0396 / -0.0222 / +3.2111 / +1.8447 | -0.0222 | 2.5415 | 3/7 |
| tui 共享 反序 | -0.0602 / +0.0394 / +2.1153 / +1.4806 / +1.5916 / -0.0322 / -2.8228 | +0.0394 | 1.5822 | 4/7 |
| tui 调用端 正序 | -0.1775 / +0.2371 / -1.2247 / -0.6218 / -0.0320 / +2.2101 / -0.0763 | -0.0763 | 0.5022 | 2/7 |
| tui 调用端 反序 | -0.0117 / +1.1148 / -0.0376 / +0.0084 / -0.0103 / +1.5180 / -0.9135 | -0.0103 | 0.5862 | 3/7 |
| nsh 共享 正序 | +2.9943 / +0.0017 / -1.1587 / -0.0036 / -3.0839 / +0.9854 / -0.0325 | -0.0036 | 1.0892 | 3/7 |
| nsh 共享 反序 | +1.9152 / -0.0919 / +0.8595 / -2.5303 / -0.0420 / +0.8784 / -0.1081 | -0.0420 | 0.9689 | 3/7 |
| nsh 调用端 正序 | -1.1132 / -0.7807 / +2.4695 / +0.1512 / +1.5704 / +2.9764 / +0.5690 | +0.5690 | 2.3347 | 5/7 |
| nsh 调用端 反序 | +0.0771 / +2.3825 / +0.9357 / +0.0057 / +0.3227 / +0.6434 / +0.1516 | +0.3227 | 0.6752 | 7/7 |
| 复核 nsh 调用端 正序 | +0.1962 / +0.7852 / +0.7419 / +0.4888 / +0.9253 / -1.2143 / +0.1771 | +0.4888 | 0.5769 | 6/7 |
| 复核 nsh 调用端 反序 | +0.2805 / +2.3075 / -0.0231 / +0.1018 / +1.4218 / -0.3712 / -0.3823 | +0.1018 | 1.0483 | 4/7 |

### 9.4 正式样本与异常复核

星号标记超出含端点四分位距 1.5 倍围栏的样本，全部参与统计。每行按时间排列，单位为秒。

| 场景 | 7 次样本 | IQR |
|---|---|---:|
| server 热空跑 现状 | 0.5410 / 0.5524 / 0.5280 / 0.5249 / 0.5350 / 0.5397 / 0.5184 | 0.0139 |
| server Prompt 现状 | 45.3030 / 53.4540 / 60.0879 / 51.0996 / 55.5218 / 68.7799 / 49.4580 | 7.5261 |
| server 调度 现状 | 75.7283 / 66.2112 / 72.5497 / 80.1528 / 63.6477 / 57.6038 / 67.6196 | 9.2096 |
| server 授权 现状 | 65.4050 / 70.4984 / 61.0650 / 75.9704 / 50.9236 / 85.7832 / 56.5784 | 14.4127 |
| lib 热空跑 现状 | 0.5125 / 0.5135 / 0.5159 / 0.5137 / 0.5185 / 0.5113 / 0.5273* | 0.0042 |
| lib Prompt 现状 | 58.5476 / 67.6796 / 78.6105 / 72.4320 / 44.3580* / 67.7820 / 82.8212 | 12.4076 |
| lib 调度 现状 | 80.8507 / 78.6705 / 80.1252 / 70.6687 / 70.0254 / 67.7413 / 71.0715 | 9.0508 |
| lib 授权 现状 | 51.0416 / 53.3332 / 64.5384 / 66.2720 / 67.0383 / 61.1347 / 62.4757 | 8.1712 |
| cli 热空跑 前 | 0.3257 / 0.3443 / 0.3042 / 0.3017 / 0.3011 / 0.3322 / 0.3277 | 0.0270 |
| cli 热空跑 后 | 0.3030 / 0.3158 / 0.3028 / 0.3028 / 0.3208* / 0.3016 / 0.3010 | 0.0072 |
| cli 共享 正序 前 | 2.2852 / 3.4337 / 3.1161 / 2.2396 / 3.7893 / 3.4235 / 3.4952 | 0.7638 |
| cli 共享 正序 后 | 3.6517 / 3.4131 / 2.3529 / 2.4412 / 3.4082 / 5.9823* / 3.1115 | 0.7560 |
| cli 共享 反序 前 | 2.3107 / 6.0089 / 3.4968 / 2.3141 / 5.6207 / 3.4785 / 3.6127 | 1.7204 |
| cli 共享 反序 后 | 2.2980 / 7.4931* / 4.3642 / 2.2859 / 2.3230 / 3.2540 / 3.2582 | 1.5008 |
| cli 调用端 正序 前 | 2.5172 / 1.5209 / 5.6417 / 2.5471 / 2.2350 / 4.5510 / 1.5438 | 1.6597 |
| cli 调用端 正序 后 | 1.5329 / 1.5212 / 2.4440 / 3.0098 / 2.4689 / 1.7396 / 1.5392 | 0.9204 |
| cli 调用端 反序 前 | 3.6358 / 2.5382 / 1.5364 / 1.5505 / 4.1668 / 2.6357 / 1.5375 | 1.5917 |
| cli 调用端 反序 后 | 2.6052 / 4.4423* / 3.5323 / 1.5410 / 2.4231 / 2.2335 / 2.4222 | 0.7409 |
| tui 热空跑 前 | 0.2924 / 0.2897 / 0.2959 / 0.2950 / 0.2890 / 0.2943 / 0.2915 | 0.0040 |
| tui 热空跑 后 | 0.2899 / 0.2933 / 0.2977 / 0.2892 / 0.2887 / 0.2897 / 0.3158* | 0.0060 |
| tui 共享 正序 前 | 4.3114 / 2.2913 / 3.0776 / 1.5784 / 1.5667 / 1.5776 / 2.2045 | 1.1065 |
| tui 共享 正序 后 | 2.0558 / 3.9719 / 1.5596 / 1.5388 / 1.5445 / 4.7887 / 4.0492 | 2.4585 |
| tui 共享 反序 前 | 2.1780 / 2.1294 / 2.2076 / 2.1811 / 1.6442 / 1.6856 / 4.4573* | 0.2868 |
| tui 共享 反序 后 | 2.1178 / 2.1688 / 4.3229 / 3.6616 / 3.2358 / 1.6534 / 1.6345 | 1.5631 |
| tui 调用端 正序 前 | 2.0461 / 1.9530 / 3.1614* / 2.0054 / 1.4275 / 1.4282 / 2.0188 | 0.3419 |
| tui 调用端 正序 后 | 1.8686 / 2.1900 / 1.9367 / 1.3836 / 1.3956 / 3.6383* / 1.9424 | 0.4342 |
| tui 调用端 反序 前 | 2.0258 / 2.0505 / 2.1048 / 1.4415 / 1.4333 / 2.6785 / 3.0787 | 0.6580 |
| tui 调用端 反序 后 | 2.0142 / 3.1653 / 2.0672 / 1.4499 / 1.4230 / 4.1965* / 2.1652 | 0.9332 |
| nsh 热空跑 前 | 0.3557 / 0.3606 / 0.3505 / 0.3741 / 0.3614 / 0.3454 / 0.3416 | 0.0131 |
| nsh 热空跑 后 | 0.3526 / 0.3518 / 0.3492 / 0.3436 / 0.3516 / 0.3663* / 0.3441 | 0.0055 |
| nsh 纯壳 现状 | 2.0336 / 3.7012 / 3.5429 / 3.3715 / 2.2039 / 3.3339 / 3.2281 | 0.7412 |
| nsh 共享 正序 前 | 2.3493 / 3.5145 / 3.5206 / 2.2849 / 6.6149* / 2.5404 / 2.2769 | 1.2005 |
| nsh 共享 正序 后 | 5.3436* / 3.5162 / 2.3619 / 2.2813 / 3.5310 / 3.5259 / 2.2444 | 1.2068 |
| nsh 共享 反序 前 | 6.0644 / 3.3024 / 2.6901 / 4.8295 / 3.6132 / 2.6192 / 2.4183 | 1.5667 |
| nsh 共享 反序 后 | 7.9796* / 3.2106 / 3.5496 / 2.2992 / 3.5711 / 3.4976 / 2.3102 | 0.8000 |
| nsh 调用端 正序 前 | 3.4048 / 3.2208 / 2.1033 / 3.2284 / 2.7011 / 3.2492 / 2.1526 | 0.8119 |
| nsh 调用端 正序 后 | 2.2915 / 2.4401 / 4.5729 / 3.3796 / 4.2716 / 6.2256 / 2.7216 | 1.8414 |
| nsh 调用端 反序 前 | 3.2393 / 3.3379 / 2.3907 / 2.0839 / 6.4204* / 3.5197 / 2.0785 | 1.1915 |
| nsh 调用端 反序 后 | 3.3164 / 5.7205 / 3.3264 / 2.0897 / 6.7431 / 4.1631 / 2.2301 | 2.1685 |
| 复核 nsh 调用端 正序 前 | 9.1318* / 3.2509 / 3.9026 / 3.4116 / 3.2149 / 5.1665 / 3.9215 | 1.2127 |
| 复核 nsh 调用端 正序 后 | 9.3281* / 4.0362 / 4.6445 / 3.9004 / 4.1401 / 3.9522 / 4.0986 | 0.3981 |
| 复核 nsh 调用端 反序 前 | 3.9472 / 2.6068* / 3.8097 / 3.7243 / 4.4980 / 3.8695 / 4.1921 | 0.3026 |
| 复核 nsh 调用端 反序 后 | 4.2278 / 4.9143 / 3.7866 / 3.8261 / 5.9198* / 3.4983 / 3.8098 | 0.7728 |

## 10. 关键路径、噪声与 RPC 决策

每格取一次独立 Cargo timings 探测，单位为秒。服务组先构建库，再构建二进制。二进制阶段包括编译和链接，不能解释为纯链接时间。frontend 为 Cargo 标注，包含多个编译步骤。

| 编辑 | 服务组库 | 其中 frontend | 服务二进制 | 单独构建库 |
|---|---:|---:|---:|---:|
| Prompt | 37.14 | 31.04 | 6.78 | 45.24 |
| 调度 | 64.68 | 35.26 | 7.12 | 66.11 |
| 授权 | 40.93 | 33.79 | 10.54 | 76.53 |

三个服务探测中库占两段之和的 79.5%–90.1%。三类编辑均重编同一库和服务二进制。两组缓存独立且分时采集，库组部分中位数高于服务组，不能用两组总时长相减。调度和授权的正式样本区间重叠，不能可靠地把 2.21 秒的中位差归于业务模块。库组 Prompt 44.36 秒的低值和客户端的慢样本均复核了退出码、锁等待、源码与目标集合，未找到可归因的错误，保留原值。机器负载、文件系统与编译缓存各自贡献未知。

普通依赖与反向树均显示客户端直接传播到 TUI、CLI、桌面宿主和 NSH，CLI 还依赖 TUI，NSH 还依赖桌面宿主。三种客户端目标均无 Core 普通依赖。两版实际重编范围相同。调用端编辑时客户端始终 fresh。纯壳只重编壳库和二进制。Sandbox IPC 仍不通过普通依赖引入 aleph-protocol。

**RPC**　六类编辑均未在正反序同时达到每组至少 6/7 同向的设计门槛。CLI 调用端正序两版中位差看似减少 30.89%，同轮差中位数却只减少 0.0046 秒。NSH 共享编辑正序两版中位差增加 38.41%，同轮差中位数反而减少 0.0036 秒。小样本中慢轮次分布不均，两个中位数之差与逐轮差的中位数可能反向。不能按中位数百分比单独决策。

NSH 调用端首轮 12/14 对变慢，因此独立追加 14 对（原顺序与反序各 7 对，轮号 9–15，复用环境和探测，不覆盖首轮）。复核为 10/14 对变慢，其中反序仅 4/7，两版中位数之差为 −0.0434 秒。四组配对差中位数均为正，累计 22/28 对变慢，存在回归风险。样本离散度大，两个版本各自绑定 target，磁盘和缓存差异也可能影响结果。建议先保留 request_value，不扩展。若另一次独立缓存实验中同一场景两种顺序均至少 6/7 对变慢，配对差中位数同向且超过两版空跑 IQR 的较大值，再结合编辑组波动、调用频率与绝对损失提请回退。获批后只逆转生产抽取，保留行为测试并复跑握手、并发、取消、超时、错误映射、断线不重发与三端对照。

## 11. 唯一试点与维持现状条件

以基线为起点，取涉及 src、shared/client、interfaces/cli、interfaces/tui、desktop/nsh-shell 的最近 200 次非合并提交，按提交去重，路径可重叠。src 命中 166 次，客户端 5 次、CLI 0 次、TUI 17 次、壳 21 次。该窗口反映近期提交习惯，不能代表每次保存或长期工作量。

| 优先级 | 文件 / 目录命中 | 只有该文件改动的 src 提交 | 服务库阶段理论上限 | 风险与回滚 |
|---|---:|---:|---:|---|
| 1 授权 / execution_engine | 11 / 25 | 1 | 40.93 秒 | 授权主体风险高，只考虑能逐项穷举的原因映射，单提交可撤销 |
| 2 调度 / scoped | 12 / 17 | 0 | 64.68 秒 | 耦合 Capability、授权、会话和日志，独立修改证据弱 |
| 3 Prompt / agent | 0 / 3 | 0 | 37.14 秒 | 回放语义需回归，当前窗口无直接命中 |

调度与授权有 5 次共同修改。上限假定整段库构建都能消失，实际没有证据证明能节省这些秒数。唯一一次单改授权文件的 157c50cff7 同时改动策略锁、错误分类和测试。**目前维持现状**，没有一次可确认只改原因映射的提交，也没有数据支持把装配移出 Core。

若后续出现独立修改拒绝诊断的需求，唯一建议试点是隔离 PanelRefusal 及其静态 stage 映射。它在 157c50cff7、1ae239e9c2 有直接变更，边界只涉及静态枚举和字符串。试点用于验证能否缩短局部测试循环。当前实测改的是同文件 prepare_effect 内部断言，未单独测过映射抽取。

```text
当前  aleph-server → alephcore〔shell_authority → 本地 PanelRefusal::stage〕
试点  aleph-server → alephcore〔shell_authority〕 → aleph-shell-refusal → std
```

候选改动限根 Cargo.toml、Cargo.lock、crates/aleph-shell-refusal/{Cargo.toml,src/lib.rs} 和 src/gateway/execution_engine/shell_authority.rs。新库提供 PanelRefusal::{Busy, PolicyBusy, Changed(&'static str)} 与 stage(self) -> &'static str。pin、try_admit 仍在 Core 产生原因，check_panel_authority 和 admit 消费映射。锁、重试次数、权限判断、会话状态、政策检查和副作用提交全部留在 Core。保持 Capability、宿主 I/O 和共享 Panel 边界，无反向依赖。

逐项锁定 account busy、policy busy 和 Changed 原串透传，复跑 shell_policy_contention_only_rechecks_uncommitted_authority、shell_authority_denial_always_precedes_prompt、shell_authority_rechecks_only_before_effect_entry 及原开发、测试和打包命令。按同样协议配对测局部测试与完整服务构建。Core 直接依赖新库仍可能重编。若无独立编辑需求、仅局部测试缩短而日常服务构建无稳定收益，或授权行为变化，撤销该独立试点提交并复验锁文件和调用方。未实施该试点。

## 12. 恢复与验收

macOS arm64 原生完成，复核后再次确认 src、shared、interfaces、desktop 相对基线无差异。工具 6 项自测及 2 项复核脚本测试、bash qa/nsh_s2_shell/test_nsh_dev_fast.sh、四包 cargo test（638 通过、0 失败、2 忽略）、三端带 tsx-panel 的 cargo check、git diff --check 通过。保留既有编译警告，包括 NSH 未使用的 std::cell::Cell 导入。完整命令见[计划](../../docs/superpowers/plans/2026-12-17-04-incremental-real-edits.md)。仅增加 QA 工具、证据与文档。未运行变体、未做应用启动或打包验证，Linux、Windows 未测。

## 13. NSH 调用端 RPC 缓存交叉复核

基线 c3f9d9beb6392188d27cd3c02216b31d9ad57af4，批次 f2fc007b-c034-4507-bd64-0e6e562d812c-1667253b53c04d24c175216a3372c9925d3b4b89748545a340ef08c29bed5b3d。单位为秒。N 为调用端，C 为客户端配置。+ 为旧先，− 为新先。版本差恒为新减旧。阶段 1 为 X 旧 Y 新，阶段 2 交换，阶段内交错采样。每格 7 对，另有 28 次热对照。

|阶段与场景|旧中位数|新中位数|中位数差|变化 %|旧/新|配对差中位数|变慢|空跑阈值|
|---|---:|---:|---:|---:|---:|---:|---:|---:|
|1N+|2.1022|2.1080|+0.0058|+0.28|0.9972|-0.0140|1/7|0.0164|
|1N-|2.1364|2.0780|-0.0584|-2.73|1.0281|-0.0090|3/7|0.0164|
|1C+|2.4034|2.3575|-0.0459|-1.91|1.0195|-0.0620|2/7|0.0164|
|1C-|2.3485|2.3774|+0.0289|+1.23|0.9878|-0.0261|2/7|0.0164|
|2N+|2.2091|2.1352|-0.0739|-3.35|1.0346|-0.0145|3/7|0.0331|
|2N-|2.0908|2.1121|+0.0213|+1.02|0.9899|-0.0397|3/7|0.0331|
|2C+|2.4486|2.4009|-0.0478|-1.95|1.0199|-0.0335|3/7|0.0331|
|2C-|2.4012|2.4796|+0.0785|+3.27|0.9684|+0.0755|4/7|0.0331|

采用含端点四分位数，界外点按 1.5 IQR 标注并保留。每组 IQR 与界外点依次列旧、新、配对差。

- 1N+ 逐对差 -0.0044 / -0.0045 / -0.0140 / -0.0757 / -0.0477 / +0.1514 / -1.3854。IQR 0.1417（+3.5970），0.1395（无），0.0572（+0.1514 / -1.3854）。重编 aleph-nsh-shell、aleph_nsh_shell。
- 1N- 逐对差 +0.0179 / -0.0584 / -0.0620 / -0.1742 / +0.0265 / -0.0090 / +0.1356。IQR 0.0776（无），0.0755（+2.2829），0.0824（无）。重编 aleph-nsh-shell、aleph_nsh_shell。
- 1C+ 逐对差 -0.0919 / +0.0390 / -0.0185 / +0.1139 / -0.0620 / -4.3896 / -0.0978。IQR 0.1447（+8.4654），0.1205（+4.0758），0.1051（-4.3896）。重编 aleph_desktop_host、aleph-nsh-shell、aleph_nsh_shell、aleph_client。
- 1C- 逐对差 -0.1172 / -0.0376 / +0.1189 / +0.0289 / -0.0186 / -0.0565 / -0.0261。IQR 0.0659（+2.5220），0.1059（无），0.0522（+0.1189）。重编 aleph_desktop_host、aleph-nsh-shell、aleph_nsh_shell、aleph_client。
- 2N+ 逐对差 +0.1679 / +0.2470 / -0.1118 / -0.6935 / -0.0739 / +0.0684 / -0.0145。IQR 0.7916（无），0.5779（无），0.2110（-0.6935）。重编 aleph-nsh-shell、aleph_nsh_shell。
- 2N- 逐对差 -0.1327 / -0.0397 / -0.0482 / -0.1728 / +0.0213 / +0.0289 / +0.0541。IQR 0.0729（+2.3044），0.0625（无），0.1156（无）。重编 aleph-nsh-shell、aleph_nsh_shell。
- 2C+ 逐对差 +0.0256 / +0.0049 / +0.2225 / -0.0335 / -0.0834 / -0.0678 / -0.0881。IQR 0.0878（+2.2406 / +3.7609），0.1271（+3.7658），0.0908（+0.2225）。重编 aleph_desktop_host、aleph-nsh-shell、aleph_nsh_shell、aleph_client。
- 2C- 逐对差 +1.9967 / -1.4127 / -0.2201 / +0.1594 / +0.0877 / -0.1216 / +0.0755。IQR 0.7459（无），0.6182（+4.2958），0.2944（+1.9967 / -1.4127）。重编 aleph_desktop_host、aleph-nsh-shell、aleph_nsh_shell、aleph_client。

热对照无重编，分阶段列出中位数、IQR 与界外点。

- 阶段 1 old　0.3636，0.0144，无。
- 阶段 1 new　0.3542，0.0164，无。
- 阶段 2 old　0.3692，0.0331，无。
- 阶段 2 new　0.3674，0.0109，无。

分层配对差中位数及 IQR 如下。

- CY减X　-0.0221，IQR 0.1604。
- C后测减先测　-0.0237，IQR 0.1311。
- C新减旧　-0.0298，IQR 0.1371。
- C方向AB　-0.0477，IQR 0.0778。
- C方向BA　+0.0273，IQR 0.1613。
- NY减X　-0.0068，IQR 0.1140。
- N后测减先测　-0.0092，IQR 0.1129。
- N新减旧　-0.0142，IQR 0.1015。
- N方向AB　-0.0092，IQR 0.0867。
- N方向BA　-0.0314，IQR 0.0901。

调用端未满足四组同时达标的条件，保留现有 RPC 抽取。

### 13.1 判读与适用范围

**建议保留 `request_value`。** 调用端 28 对中新版较慢 10 对，四组配对差中位数均为负，绝对值为 9.0–39.7 毫秒。合并描述值为 −14.2 毫秒，配对差 IQR 为 101.5 毫秒。四组均未达到至少 6/7 对变慢的条件。即使中位数差为正的 1N+ 和 2N−，逐对差的中位数仍为负。阶段一正序有一对差 −1.3854 秒，原始记录通过校验，保留该极值。

交换前后均未重现上轮 22/28 对偏慢。按槽位计算 Y 减 X 为 −6.8 毫秒，后测减先测为 −9.2 毫秒，两个方向分别为 −9.2 和 −31.4 毫秒，均小于各自配对差的 IQR。共同逻辑的编辑方向分层符号不同，第二阶段反序也呈正差，不能据此断定存在统一版本效应。版本交换与阶段时间绑定，空跑每版每阶段仅 7 次，机器负载也有波动。本轮无法确定上轮信号来自哪一种因素，也没有充分证据宣称抽取带来稳定提速。

基线可达历史中，按当前路径统计非合并提交，2026-11-22 至 12-05 共 4 次修改 autostart.rs，各次涉及 8–24 个文件。用 git log -G 搜索该诊断字面量仅命中引入它的 b4d7bd0f03，未见独立修改。该代理场景不能代表所有桌面开发操作。若日后高频独立编辑出现可感知等待，再按相同口径复测。

### 13.2 环境、证据与验收

本机 macOS 27.2.1 arm64，14 核、36 GiB，Rust/Cargo 1.99.1、Apple ld 27200、hyperfine 2.0.0。dev、8 jobs、增量开启、关闭 wrapper，离线独立 Cargo home，固定 tsx-panel 资源与锁文件。正式记录的一分钟负载为 4.04–14.94，可用空间约 167–168 GiB。正式准备耗时中位数为 2.77 秒，包含切换和全 fresh 校验，未计入墙钟样本。基线 connection.rs 与 09ad673019 相同，只以 59b61ff558 的同路径原件构造旧版，测试模块差异不参与本次 build。两阶段均经依赖树、反向树、独立 timings、dep-info 和库内标记核验。调用端保持客户端 fresh，共同逻辑额外重编客户端和桌面宿主。

[复现与复算](../../qa/incremental_edits/crossover/README.md) · [编辑清单](../../qa/incremental_edits/crossover/manifest.json) · [独立摘要](../../qa/incremental_edits/crossover/summary.json)。原始证据位于 `/Volumes/TBU/Workspace/aleph-nsh-rpc-f2fc007b-c034-4507-bd64-0e6e562d812c`。140 次正式、140 次预热，无失败尝试。两次独立复算结果逐字节一致。已核对产品与旧摘要无差异。Python 主目录 22 项（含新增 16 项）、分析目录 2 项及 NSH 快路径脚本通过。四包 Cargo test 638 通过、2 忽略，三端带 tsx-panel 的 Cargo check 通过，保留 NSH 既有未使用导入警告。仅验证 macOS 原生构建，未运行编辑变体。

采样工具版本为 7970370c38。审阅后增加槽位目录描述符保护、已封存阶段只读校验和十进制阈值判断。原始批次的输入指纹保持不变，修订工具可离线复算该批次，重新采样应新建批次。修订后复算清单、摘要与第 13 节自动生成部分均与原输出逐字节一致。

## 14. 增量编辑优先级

**停止本轮计时选题。** 最近 200 个非合并提交只有 8 次全仓单文件生产编辑，分属 8 个文件。最多一次，连重复修改同一文件都没有，无法证明存在稳定的独立开发动作。没有启动新构建或计时。保留 09ad673019，暂缓装配上移和 PanelRefusal::stage 试拆，后者等到独立修改拒绝原因的实际需求出现再评估。

[固定口径与复算命令](../../qa/incremental_edits/priorities/README.md) · [完整排名和旧样本](../../qa/incremental_edits/priorities/summary.json) · [逐提交证据](../../qa/incremental_edits/priorities/commits.jsonl)

### 14.1 窗口与反例

以本地 main 56b2dd275dccc54cd690c48533ed55608ec6bbb3 为起点，非浅仓库，可达 22178 次提交。按拓扑序取所有可达非合并提交，不预筛路径。macOS 27.2.1 arm64，Git 2.54.0、Python 3.14.2、Cargo 和 rustc 1.99.1，可用空间约 165 GiB。plugins、skills 未初始化。锁定元数据含 45 个成员，比第 1 节多 aleph-framing。

|实际窗口|末项|跳过合并|候选文件|全仓单改|至少 20 文件的提交|调度 / 授权 / autostart 原始命中|
|---:|---|---:|---:|---:|---:|---|
|50|86a2f1a6e2|10|129|1|1|0 / 0 / 0|
|200|701bb54738|14|285|8|4|4 / 0 / 0|
|500|55e5ca635f|33|495|25|9|12 / 11 / 0|

按单文件、仅同包、总命中依次降序，平局按路径字节排序。下表计数依次为单文件、仅同包（含单文件）、跨包、伴随仓库杂项、总命中。名次横跨 50 / 200 / 500 次窗口，末列分别去掉主窗口所有批量提交和仅去掉最大提交。横线表示无生产命中。

|文件与唯一单改|计数|名次|去批量 / 去最大|
|---|---|---|---|
|src/tasks/coordination/store/launch.rs · 40816285e2|1 / 9 / 0 / 0 / 9|15 / 1 / 4|1 / 1|
|src/workflow/launch.rs · fe8d9ac147|1 / 7 / 0 / 1 / 8|7 / 2 / 6|2 / 2|
|src/gateway/handlers/chat.rs · cb3d4e9e49|1 / 5 / 0 / 0 / 5|— / 3 / 8|3 / 3|
|src/bin/aleph-server/commands/start/mod.rs · 0de1cf73ed|1 / 4 / 0 / 0 / 4|9 / 4 / 10|6 / 4|
|interfaces/panel/modules/Chat.tsx · d5331f6a68|1 / 3 / 1 / 0 / 4|1 / 5 / 11|4 / 5|

最大提交 c96420d0eb 一次调整 124 个文件，涉及 NSH 版本和平台补丁。剔除后前五不变。再剔除 ed8019e5de、f3647b7292 和 573da64212 后启动模块跌到第六，单改证据没有增强。500 次窗口中，Telegram 的 bot_instance.rs、NSH 的 local_service.rs、审批的 channel_bridge.rs 各有 3 次单改，最近一次分别在第 316、396、306 项。审批的 cc9a8f898d 与 351c18b5b5 经 git patch-id --stable 得到相同补丁 75db2c708b716c79c4c1b7fb68ad7fdc0952bafc。不同提交不能直接当作独立需求。压缩提交可能掩盖细粒度编辑，合并解决冲突也可能漏计。未检出路径改名，未分类项详见复算说明。

### 14.2 核查生产路径和等待证据

五个单改均核对实际差异。**五项的同场景热编辑秒数、四分位距和实际重编集合均未知**。以下列出命令与推断边界，不把其他文件的测量移植过来。

- 前三项由 src/lib.rs 的 tasks、workflow、gateway 模块引入。40816285e2 调整 commit 内写入与重放条件，风险在事务一致性。fe8d9ac147 除测试外还在规划后复查会话访问与实例，涉及授权。cb3d4e9e49 调整 history_outcome_without_reply 的历史回复匹配，可能关联错误消息。对应默认特性为空的 cargo build --locked -p alephcore --bin aleph-server，预计涉及 alephcore 与 aleph-server。第 9 节同命令的调度、授权确实重编这两个目标，中位数与四分位距分别为 67.6196 / 9.2096 秒、65.4050 / 14.4127 秒，仅作旧场景参照。
- 0de1cf73ed 在 commands::start 的 start_server_body 从应用快照取调度设置，风险是启动默认值变化。同一服务命令下预计仅需重编二进制，库可保持 fresh。不能套用库编辑时长。
- d5331f6a68 在 Shell.tsx 引用的 Chat 中传递强制插入参数，影响命令提交行为。just panel-tsx-web 经 scripts/nsh_web_package.sh 调用 nsh package --target web。若走 just panel-tsx-stage 和启用 bundled-web-panel 的服务构建，build.rs 追踪 target/nsh-web-panel。第 6 节曾观察到重新暂存后重编库和服务，未隔离单次 TSX 修改。just nsh-dev-fast 跳过服务准备，不能代替前端打包计时。
- 其他入口按第 9 节的 cargo build --locked 加 -p aleph-cli、-p aleph-tui 或 -p aleph-nsh-shell --features tsx-panel 区分。43e1a05247 修改 TUI 重试与测试，旧 TUI 调用端测的是另一文件，重编 aleph_tui 和 aleph-tui。旧共享客户端编辑还重编 aleph_client，CLI 组包括 al、aleph、aleph_cli 和 aleph_tui，NSH 组包括桌面宿主与壳库及二进制。local_service.rs 的重启及 PID 变更不能用 autostart.rs 诊断编辑代表。各入口实际使用频率未知。

### 14.3 旧分母和重开条件

首轮产品基线 be07c3a554，09ad673019 只是五路径筛选后的首条命中。旧摘要 200 个 ID 顺序及所有前缀计数一致，src、客户端、CLI、TUI、壳分别 166、5、0、17、21。src/tools/scoped/dispatch.rs 为 12 次，src/gateway/execution_engine/shell_authority.rs 为 11 次，共同 5 次，仅在 src 内单改为 0 和 1（157c50cff7）。新窗口包含文档和 QA 等提交，单改检查全仓。交叉基线 c3f9d9beb6 按当前路径查全部非合并历史，desktop/nsh-shell/src/autostart.rs 共 4 次，各涉及 8–24 个文件，诊断字面量仅 b4d7bd0f03 命中。当前基线加 --follow 仍是这四次。

重新考虑计时需要主窗口前五中出现至少两次可复现的同类独立单改，最近 50 次仍有一次，500 次排名前十，两个去批量检查仍在主窗口前五。届时先排除重复补丁，明确命令、特性、重编边界和等待证据，最多提请一个场景。提交记录无法推算保存、编译次数或每天损失。

RPC 还须有可感知等待新证据。若另获批准，完整沿用[交叉设计](../../docs/superpowers/specs/2026-12-18-nsh-rpc-cache-crossover-design.md)与[执行和验收命令](../../docs/superpowers/plans/2026-12-18-nsh-rpc-cache-crossover.md)，含原生 macOS arm64、隔离离线、锁与资产校验、固定路径、新缓存双阶段交换、同向编辑正反配对、独立预热和热对照、逐样本证据、保留异常、事务恢复和复算。仅原 RPC 比较要求四组各至少 6/7 变慢且各组配对差中位数均超过对应两版热对照四分位距较大值，再结合频率与绝对成本考虑提请回退。第 13 节的 10/28 不支持回退，也不足以断言提速或归因缓存。
