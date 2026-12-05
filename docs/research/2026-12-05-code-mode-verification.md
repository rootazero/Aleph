# Code Mode 验证记录 / Code Mode verification

比较基线为 `605a0d10d`，工作分支为 `refactor/code-mode-session`。参考仓库的对比来自源码走查。 / The branch starts at `605a0d10d`. Reference-project comparisons come from source inspection.

| 维度 / Area | Pi / Orca | Aleph 基线 / Baseline | 本分支 / This branch |
|---|---|---|---|
| 模式入口 / Entry points | Pi 提供脚本工具的按会话呈现设置。 / Pi configures script-tool exposure per session. | Panel 选择器，TUI `/mode`，Core 保存会话覆盖。 / Panel picker, TUI slash command and Core persistence. | 两端由 Core 目录驱动 `/mode`，支持首轮前选择。 / Both clients use the Core catalog, including pre-turn selection. |
| 编排 / Composition | Pi 使用 QuickJS 和原生工具分派，脚本可筛选返回结果。 / Pi uses QuickJS and native tool dispatch, with local result selection. | Code 主要调整工具呈现，`code_exec` 提供各语言运行。 / Code changes tool presentation. `code_exec` runs ordinary code. | QuickJS 通过当轮的受检工具能力编排，复用授权、执行身份及并发声明。 / QuickJS composes through the checked turn scope with existing authorization, execution identities and concurrency claims. |
| 隔离和集成 / Isolation and integration | Orca 将 agent 发射与 worktree 身份绑定，提供显式 Git 集成动作。 / Orca ties agent launch to worktree identities and offers explicit Git integration actions. | 原生隔离子代理和 ACP 已存在。 / Native worktree isolation and ACP delegation already exist. | 固定批次基线，分别发布候选 Diff，再按显式操作应用一个候选。 / Pin one base per batch, publish candidate diffs and apply a selected candidate explicitly. |

## 本地 A/B / Local A/B

Linux x86_64，Intel Core i5-10400T。`qa/code_mode_bench.py` 编译生产 `runtime.rs`，覆盖普通结果与脚本结果投影。两条路径按同样顺序列目录和读取 16 个 8 KiB ASCII 文件，执行 17 次实际宿主操作。每轮核对相同的逐文件摘要，七轮交替顺序。计时包含文件读取、JSON 编码和 VM 开销。此夹具的宿主适配器在本地顺序读取。 / The fixture compiles the production QuickJS adapter. Both paths list and read the same sixteen 8 KiB ASCII files, then assert the same file summary. The timed region includes file reads, JSON encoding and VM overhead. The fixture's local host reads sequentially. The seven paired trials alternate the starting path.

| 指标 / Metric | 独立原生工具结果 / Individual native results | 脚本聚合 / Composed result | 实测差异 / Difference |
|---|---:|---:|---:|
| 工具结果 JSON / Tool-result JSON | 132,240 B | 623 B | 212.26× 的字节缩减 / 212.26× smaller |
| 本地耗时中位数 / Median local time | 212 µs | 1,925 µs | 9.08× 本地耗时 / 9.08× local time |
| 本地耗时范围 / Range | 191–298 µs | 1,740–6,087 µs | 7 paired trials |
| 宿主实际调用 / Host calls | 17 | 17 | 0 |

计入 JSON 工具结果对象，不计 provider 请求封装、schema、提示词或网络时间。模型请求数、真实 provider 字节和端到端延迟尚无实测。 / The byte counts cover result objects. Provider request counts, complete provider payloads and end-to-end latency remain unmeasured.

| 轮 / Trial | 先跑 / First | 原生 / Native (µs) | 脚本 / Composed (µs) |
|---:|---|---:|---:|
| 1 | Native | 207 | 1,947 |
| 2 | Composed | 253 | 1,925 |
| 3 | Native | 191 | 2,062 |
| 4 | Composed | 212 | 1,907 |
| 5 | Native | 208 | 6,087 |
| 6 | Composed | 298 | 1,921 |
| 7 | Native | 220 | 1,740 |

运行 / Run `python3 qa/code_mode_bench.py`. 本次使用单 Cargo job、单链接线程、1.5 GiB 地址空间上限，在临时 Cargo 配置中使用官方 QuickJS 源码包。 / This run used a single Cargo job and linker thread, a 1.5 GiB address-space cap, and the official QuickJS crate sources through temporary Cargo configuration.

## 变更范围 / Code footprint

对 `605a0d10d..f775ea15a` 中已变更的 `src/` 和 `interfaces/` 下 Rust、TS、TSX 文件取固定集合。排除独立测试文件、`tests/` 和隔离测试 crate，保留源文件里的内联测试，新文件基线计 0 行。 / Count physical lines in the fixed set of changed Rust, TS and TSX files under `src/` and `interfaces/`. This excludes separate test files, `tests/` directories and isolated test crates. Inline tests count with their source files, and new files count as zero before the change.

| 指标 / Metric | 基线 / Baseline | 实现 / Implementation | 差异 / Change |
|---|---:|---:|---:|
| 存在的文件 / Files present | 25 | 35 | +10 |
| 物理行数 / Physical lines | 35,349 | 38,738 | +3,389 (+9.6%) |

## 验证范围 / Verification scope

| 验证 / Check | 结果 / Result |
|---|---|
| 实际 QuickJS、Git、回执和并发支持代码的隔离测试 / Isolated QuickJS, Git, receipt, and concurrency source tests | 63 passed. 使用真实叶子模块，Core 接线使用替身。 / Production leaf modules with stubs at the Core boundaries. |
| Panel `/mode` 解析与目录语义 / Panel parsing and catalog semantics | 直接 Bun 断言和 TSX 转译通过。用 `bun:test` 执行同一份纯逻辑测试，4 项通过、18 条断言。 / Direct Bun assertions and TSX transpilation passed. Running the pure test source with `bun:test` passed all four tests and 18 assertions. |
| TUI 基线 / TUI baseline | 20 slash + 62 command tests passed, 1 ignored. |
| 修改后的 TUI / Modified TUI | 直接编译真实解析器并通过 21 项测试。复用 Cargo 基线依赖产物，测试源码类型检查通过。完整 Cargo 检查在 `aleph-protocol` 触及 1.5 GiB 地址空间限制，复用产物后完整测试二进制也在代码生成时触及上限。 / All 21 tests passed when the production parser was compiled directly. Type checking the test crate passed against the original Cargo dependency artifacts. The full check hit the 1.5 GiB ceiling in `aleph-protocol`, and test binary code generation hit the same ceiling when reusing those artifacts. |
| 完整 Core、Panel NSH、ACP 端到端 / Full Core, Panel NSH, ACP end to end | 当前受内存约束未完成。 / Pending under the memory constraint. |

[模式参考 / Mode reference](../reference/MODE_SYSTEM.md) · [重构设计 / Design](../superpowers/specs/2026-12-05-code-mode-design.md)
