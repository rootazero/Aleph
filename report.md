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
