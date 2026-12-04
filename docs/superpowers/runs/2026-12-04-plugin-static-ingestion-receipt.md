# 插件静态接入验收 / Static plugin ingestion receipt

基线为 `7baabe3d91c4a14220d8a3915fe797b59a22c665`，候选生产代码为 `58905dde2990aa53ac6e0c6f411ae3138f493509`。在同一台 Apple M3 Max（36 GiB，macOS 27.2.1，arm64）构建和测量。Rust 1.99.1，Cargo 使用 `--locked`、`CARGO_INCREMENTAL=0` 和 `CARGO_PROFILE_DEV_DEBUG=0`，测试探针另设 `CARGO_PROFILE_TEST_DEBUG=0`。基线和候选均使用独立构建的生产程序。基线测试探针仅叠加测试夹具和补齐浏览器错误分类的测试修复 `a358c79f8`。 / Baseline and candidate production binaries were built separately and measured on the same Apple M3 Max running macOS 27.2.1. Both used Rust 1.99.1 and the same locked build settings with debug symbols and incremental compilation disabled. The baseline test probe includes only the measurement fixture and the test-only browser error classification repair `a358c79f8`.

## 配对测量 / Paired measurements

[`qa/plugins/bench_ingestion.py`](../../../qa/plugins/bench_ingestion.py) 为八种布局各生成一个单包用例和 24 个混合用例条目，共 192 包。两版在相同夹具下交错运行，各九次，交替反转执行顺序。CLI 冷发现计入独立进程启动和挂载，安装每次克隆一个真实本地 Git 仓库并验证已加载。混合发现夹具的安装样本为排序后的第一包。探针以进程内空缓存为冷起点，暖读取复用同一缓存；修改后强制解析一个包并核对新声明。计时期间没有编译任务。 / The harness generates one single-package case and 24 mixed entries for each of eight layouts. It interleaves versions over nine trials apiece and reverses their order each round. CLI discovery includes fresh process startup and mounting. Each install clones a real local Git repository and verifies the package loads. The install associated with the mixed discovery fixture uses its first sorted package. The in-process probe separately times empty-cache discovery, warm reads, and a forced rescan of one edited package with assertion of the new declaration. Compilation was kept outside the measurement window.

单位为 ms，方括号为实测最小值、最大值。 / Times are milliseconds, with observed minimum and maximum in brackets.

| CLI 布局 / Layout | 冷发现基线 → 候选 / Discovery | 单包 Git 安装基线 → 候选 / Install |
| --- | ---: | ---: |
| Mixed (192) | 1138.80 [1081.81, 1340.28] → 1105.18 [1086.26, 1224.37] | 29.42 [28.42, 37.88] → 29.55 [28.33, 56.89] |
| Claude TOML | 34.42 [34.00, 38.26] → 36.67 [35.35, 39.38] | 28.73 [28.03, 31.47] → 29.66 [28.85, 32.79] |
| Claude JSON | 34.74 [33.87, 39.55] → 37.12 [36.13, 38.26] | 28.93 [27.84, 30.63] → 29.97 [28.54, 31.61] |
| Aleph TOML | 35.34 [34.49, 37.17] → 36.02 [35.36, 37.41] | 28.87 [28.28, 29.73] → 29.31 [28.25, 31.81] |
| Codex | 35.11 [34.02, 38.40] → 36.21 [35.26, 37.41] | 29.32 [28.41, 30.51] → 29.17 [28.75, 30.04] |
| Cursor | 35.21 [34.11, 38.86] → 35.88 [35.79, 36.33] | 29.01 [28.39, 33.57] → 29.58 [28.72, 32.55] |
| Conventional | 37.55 [35.85, 39.46] → 37.49 [35.95, 49.69] | 30.48 [29.55, 35.02] → 30.50 [28.50, 31.53] |
| Pi | 36.41 [34.93, 39.96] → 38.76 [36.74, 40.47] | 31.33 [29.85, 32.77] → 31.55 [29.77, 33.67] |
| DeepSeek Harness | 34.06 [33.70, 37.73] → 36.53 [35.37, 38.77] | 30.29 [27.67, 30.77] → 29.73 [28.29, 30.88] |

| 进程内探针 / In-process probe | 基线 → 候选 / Baseline → candidate | 元数据 / Metadata | 内容读取 / Content reads | 路径规范化 / Canonicalization | 读目录 / Directory reads |
| --- | ---: | ---: | ---: | ---: | ---: |
| 混合冷发现 / Mixed cold | 86.35 [79.45, 227.97] → 84.87 [82.55, 90.21] | 7824 → 5088 | 432 → 408 | 2328 → 2304 | 384 → 384 |
| 混合暖读取 / Mixed warm | 16.90 [16.52, 21.16] → 17.20 [16.65, 19.37] | 2496 → 2544 | 0 → 0 | 936 → 936 | 0 → 0 |
| 编辑后重读 / Edited rescan | 0.48 [0.43, 2.58] → 0.50 [0.45, 0.58] | 37 → 24 | 2 → 2 | 10 → 10 | 1 → 1 |
| Pi 冷发现 / Cold | 1.98 [1.86, 2.06] → 2.05 [1.96, 10.28] | 49 → 32 | 4 → 3 | 22 → 21 | 2 → 2 |
| DeepSeek Harness 冷发现 / Cold | 1.20 [1.15, 1.30] → 1.28 [1.24, 1.44] | 41 → 28 | 3 → 3 | 15 → 15 | 2 → 2 |

混合冷探针减少 35.0% 元数据操作。暖缓存针对 48 个 Claude 包各增加一次 `settings.json` 存在性检查，以便新增或删除文件能更新导入提示。混合 CLI 发现的中位数改善约 3.0%，范围重叠；七个单包布局的中位数增加约 0.7–2.5 ms。混合探针中位数改善约 1.7%，而暖读取和编辑后重读略慢。各用例的动作范围和观测点见脚本。 / Mixed cold parsing used 35.0% fewer metadata operations. Warm reads gained one `settings.json` existence check for each of 48 Claude packages so creation or deletion refreshes the import diagnostic. Median mixed CLI discovery improved by about 3.0%, with overlapping ranges. Seven single-package layouts had median increases of about 0.7–2.5 ms. Median mixed parsing improved by about 1.7%, while warm reads and edited rescans were modestly slower. The harness specifies the measured boundaries.

[`qa/plugins/drive_command.py`](../../../qa/plugins/drive_command.py) 通过实际 Gateway `plugin.reload` 和聊天流测量已安装 Pi Prompt 的调用。每版九次，通过 `stream.run_complete` 验证调用，按编辑和文件改名核对投影。调用时间包含本地模型替身和聊天调度。 / The command QA measures a mounted Pi Prompt through real Gateway reload and chat streaming. Nine successful runs per version verify stream completion and check projection after edits and a rename. Invocation timings include the local model stub and chat dispatch.

| Gateway 操作 / Operation | 基线 → 候选 / Baseline → candidate, ms |
| --- | ---: |
| 首次调用 / Original invocation | 1368.33 [1320.59, 1397.89] → 1336.06 [1318.32, 1360.66] |
| 编辑后重载 / Edited reload | 2.82 [2.55, 3.42] → 2.74 [2.62, 2.88] |
| 调用更新后的 Prompt / Updated invocation | 988.35 [944.03, 1005.31] → 979.79 [956.68, 995.99] |
| 改名后重载 / Renamed reload | 1.79 [1.57, 1.95] → 1.65 [1.54, 1.75] |

## 代码与验收 / Code and verification

只统计此次改动的 Rust 文件，按物理行比较，排除仅测试编译块、独立测试文件和测量探针。生产代码 11,711 → 11,575（新增 507、删除 643，净减 136 行，约 1.16%）。清单路径 4,907 → 4,891，其余插件路径 6,804 → 6,684。插件 Rust 测试行增加 183，单列的浏览器测试修复减少 5 行。QA 脚本和 Markdown 单独计入 Git diff。 / Counts cover changed Rust files and physical lines. Production excludes test-only blocks, test files, and the test probe. Production went from 11,711 to 11,575 lines, with 507 insertions and 643 deletions. Manifest code went from 4,907 to 4,891 lines and other plugin code from 6,804 to 6,684. Plugin Rust tests grew by 183 lines, and the separate browser test repair removed five. QA and Markdown changes are separate in the Git diff.

- Rust 清单 181、发现扫描 21、市场 60、现代 CLI 258 项通过。格式检查两版均报告 32 个既有文件中的 82 处差异，候选修改的 Rust 文件单独通过格式检查。 / Rust passed 181 manifest, 21 scanner, 60 marketplace, and 258 modern CLI tests. Workspace formatting listed 82 differences across the same 32 existing files in both trees. Candidate Rust edits passed a focused format check.
- Gateway/CLI 实际入口通过 `install`、`manifest`、`scaffold`、`trust`、`browse`、`marketplaces`、`scope`、`visibility`、`command`、`exit2`、`subagent`、`dsh`、`composition`、`cc-cache`。脚手架使用 `wasm32-wasip1`，MCP 用例通过正常的按需启动入口等待就绪。基线和候选的首个 Skills 请求均曾遇到并发目录代际更新，运行器通过正常 `skill_list` 建立验收前提。 / All fourteen scenarios passed through real Gateway or CLI entry points. Scaffold used `wasm32-wasip1`, and MCP cases requested readiness through the ordinary demand entry point. Both versions exhibited a catalog-generation race on the first Skills request. The runner uses the normal `skill_list` to establish readiness.
- Claude 的 Agent、获批 Hook、Skill 和 MCP，Pi 的 Prompt/Skill，以及 DSH 的静态 MCP 在运行中验证。DSH 的 HTTP 环回场景另核对 MCP 健康状态、无工具发布与零夹具流量。 / Live checks covered Claude Agent, approved Hook, Skill and MCP, Pi Prompt and Skill, and DSH static MCP. The DSH HTTP loopback case also checked MCP inventory health, absent tools, and zero fixture traffic.

混合夹具 SHA-256 `6c9595cb8b6e59a97cd067be19df62660ff48948fb2a8b184b93f6e235357f53`。本地原始试次保存在 `target/plugin-ingestion-evidence/{base,current}/a6-paired.json`，SHA-256 分别为 `5fbc62d88c8b67371311109c50c8ace0cdc8b4057c6cba587645a683bd7af344`、`626249565b22e7af2aeca63b4857393148d9eb33991d00fa22265711a3fe6627`。 / The mixed fixture hash and local raw-report hashes identify the exact paired samples.

[静态执行计划 / Static plan](../plans/2026-12-04-plugin-static-ingestion.md) · [支持矩阵 / Compatibility matrix](../../reference/PLUGIN_SYSTEM.md) · [真实 Gateway QA](../../../qa/plugins/run.sh)
