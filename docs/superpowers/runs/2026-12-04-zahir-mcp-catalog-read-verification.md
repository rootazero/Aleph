# Zahir MCP 目录读取验收 / Zahir MCP catalog read verification

2026-12-04 · `refactor/zahir-second-pass`

## 对照方法 / Method

原始基线 `7baabe3d91c4a14220d8a3915fe797b59a22c665` 的 Core 测试因 `CdpOutcomeUnknown` 穷尽匹配缺失而无法编译。共同修复 `72877e480` 只修改 Browser 测试分类。对照 `72877e480` 与实现 `bb447399e` 使用同一探针、同一台 Mac mini M4（arm64，16 GiB）、Rust 1.99.1，采用未优化的 Cargo `test` profile（`CARGO_PROFILE_DEV_DEBUG=0`）。

The original Core baseline could not compile its tests because the exhaustive Browser classifier omitted `CdpOutcomeUnknown`. The shared repair changes only that test classifier. Both versions used the same probe on the same Apple Silicon Mac mini with Rust 1.99.1 and the unoptimized Cargo test profile with debuginfo disabled.

探针用 `ManagerFixture` 接纳进程内 ProviderSession，通过生产 `BindingCatalog::commit` 发布混合 Resource、Template、Prompt，使用已挂载的 `ZahirFacade` 调用 `describe`、`resolve`、`validate_lease`。发布计时覆盖全部连接并排除 fixture 输入构造。每项 16 组预热和 101 组采样。小目录的读取每组 16 次，其余每组一次。`p50/p95` 是各组单次平均耗时的分位数，读取的每次调用都会检查预期结果。两轮按基线 → 更新 → 更新 → 基线的顺序串行运行。

The in-process Manager fixture admits a ProviderSession, publishes mixed Resources, templates, and prompts through `BindingCatalog::commit`, and calls the mounted `ZahirFacade` for describe, resolve, and validation. The publish timing covers every connection and excludes construction of fixture inputs. Each operation has 16 warmup batches and 101 measured batches. Reads on catalogs below 100 entries use 16 operations per batch. The other measurements use one. The reported percentiles use mean operation time within each batch. Each timed read checks its expected result. The two trials run serially in baseline, updated, updated, baseline order.

内存列记录 macOS `malloc_zone_statistics` 返回的进程内活动分配字节，在首轮发布前后取差值。它包括快照、注册与新发布索引。代码行数使用共同基线与实现改动的 Git 内容，单独计算生产区与新增测试。

The memory columns show the difference in live allocator bytes before and after the first publication, as reported by macOS `malloc_zone_statistics`. This includes the snapshot, bindings and publication index. Production and test source lines are counted separately against the shared baseline.

```sh
CARGO_TARGET_DIR="$PWD/target" CARGO_PROFILE_DEV_DEBUG=0 RUST_MIN_STACK=8388608 \
  cargo test --locked --offline -p alephcore --lib zahir_mcp_catalog_paired_probe \
  -- --ignored --nocapture --test-threads=1
```

共同基线复现时，在 `72877e480` 的独立工作树复制相同的探针，并将实现提交 `bb447399e` 中的 `mod zahir_catalog_probe` 声明附在 `src/mcp/manager/test_support.rs` 末尾。然后在两个工作树分别执行上面的命令。[探针 / Probe](../../../qa/mcp_provider/zahir_catalog_probe.rs) · [设计 / Design](../specs/2026-12-04-zahir-mcp-catalog-read-design.md)

For the baseline, copy the same probe into a separate worktree at `72877e480` and append the `mod zahir_catalog_probe` declaration from `bb447399e` to `src/mcp/manager/test_support.rs`. Run the command above in each worktree.

## 测量 / Measurements

两组共四次运行全部通过逐次结果校验。1,000 条目时，单连接和四连接的 `describe` p50 加速 4.40–7.77 倍，命中解析加速 1,807–4,335 倍，有效 lease 校验加速 2,680–4,650 倍。发布 p50 增加约 5%–17%。首次发布 1,000 条目后，进程净活跃堆分配增加约 0.82–0.86 MiB。10 条目时命中解析 p50 加速约 22 倍，100 条目时约 223–237 倍。倍率来自进程内 Core 的同机同配置对照。

All four runs across the two pairs passed per-operation assertions. At 1,000 entries across the one- and four-connection cases, `describe` p50 was 4.40–7.77× faster, resolve hits were 1,807–4,335× faster, and live lease validation was 2,680–4,650× faster. Publish p50 increased by about 5%–17%. The first 1,000-entry publication added about 0.82–0.86 MiB of net live heap allocations. Resolve-hit p50 was about 22× faster at 10 entries and 223–237× at 100 entries. These ratios measure the in-process Core on the same machine and build profile.

### 实验 1 / Trial 1

| 连接 / Connections | 条目 / Entries | 操作 / Operation | 前 / Before p50 / p95 µs | 后 / After p50 / p95 µs | p50 加速 / Speedup | 操作数 / Operations per arm |
|---:|---:|---|---:|---:|---:|---:|
| 1 | 0 | `publish` | 1.125 / 1.125 | 1.167 / 1.291 | 0.96× | 101 |
| 1 | 0 | `describe` | 2.906 / 2.987 | 2.346 / 2.404 | 1.24× | 1,616 |
| 1 | 0 | `resolve-miss` | 1.250 / 1.271 | 0.596 / 0.617 | 2.10× | 1,616 |
| 1 | 10 | `publish` | 94.708 / 99.334 | 104.584 / 112.667 | 0.91× | 101 |
| 1 | 10 | `describe` | 64.438 / 67.115 | 17.651 / 18.581 | 3.65× | 1,616 |
| 1 | 10 | `resolve-miss` | 59.435 / 61.625 | 0.818 / 0.990 | 72.69× | 1,616 |
| 1 | 10 | `resolve-hit` | 59.138 / 61.685 | 2.638 / 2.700 | 22.42× | 1,616 |
| 1 | 10 | `validate-live` | 58.675 / 61.839 | 2.516 / 2.677 | 23.32× | 1,616 |
| 1 | 10 | `validate-stale` | 58.763 / 60.669 | 2.510 / 2.529 | 23.41× | 1,616 |
| 1 | 100 | `publish` | 907.458 / 932.500 | 1028.750 / 1129.416 | 0.88× | 101 |
| 1 | 100 | `describe` | 616.292 / 638.458 | 146.084 / 150.958 | 4.22× | 101 |
| 1 | 100 | `resolve-miss` | 605.583 / 625.041 | 0.833 / 1.042 | 726.99× | 101 |
| 1 | 100 | `resolve-hit` | 602.084 / 624.166 | 2.542 / 3.125 | 236.85× | 101 |
| 1 | 100 | `validate-live` | 599.375 / 621.042 | 2.500 / 3.125 | 239.75× | 101 |
| 1 | 100 | `validate-stale` | 604.041 / 625.667 | 2.458 / 3.125 | 245.74× | 101 |
| 1 | 1000 | `publish` | 9831.875 / 10189.166 | 10856.125 / 12514.334 | 0.91× | 101 |
| 1 | 1000 | `describe` | 10840.667 / 12082.917 | 1408.375 / 1475.667 | 7.70× | 101 |
| 1 | 1000 | `resolve-miss` | 10846.833 / 11758.583 | 0.792 / 0.833 | 13695.50× | 101 |
| 1 | 1000 | `resolve-hit` | 11019.959 / 12233.959 | 2.542 / 2.584 | 4335.15× | 101 |
| 1 | 1000 | `validate-live` | 11816.042 / 12144.458 | 2.541 / 2.583 | 4650.15× | 101 |
| 1 | 1000 | `validate-stale` | 11356.209 / 11801.708 | 2.417 / 2.541 | 4698.47× | 101 |
| 4 | 1000 | `publish` | 9610.791 / 9714.834 | 11274.875 / 12421.292 | 0.85× | 101 |
| 4 | 1000 | `describe` | 7200.167 / 7891.709 | 1637.875 / 1712.833 | 4.40× | 101 |
| 4 | 1000 | `resolve-miss` | 6938.459 / 7118.000 | 2.042 / 3.209 | 3397.87× | 101 |
| 4 | 1000 | `resolve-hit` | 6942.208 / 7703.375 | 3.083 / 5.166 | 2251.77× | 101 |
| 4 | 1000 | `validate-live` | 6811.541 / 7874.500 | 2.542 / 4.000 | 2679.60× | 101 |
| 4 | 1000 | `validate-stale` | 6764.792 / 6936.916 | 2.500 / 4.541 | 2705.92× | 101 |

| 连接 / Connections | 条目 / Entries | 前 / Before B | 后 / After B | 增量 / Delta B |
|---:|---:|---:|---:|---:|
| 1 | 0 | 944 | 944 | +0 |
| 1 | 10 | 16,032 | 26,016 | +9,984 |
| 1 | 100 | 139,312 | 227,808 | +88,496 |
| 1 | 1000 | 1,621,504 | 2,489,488 | +867,984 |
| 4 | 1000 | 1,626,256 | 2,524,576 | +898,320 |

### 实验 2 / Trial 2

| 连接 / Connections | 条目 / Entries | 操作 / Operation | 前 / Before p50 / p95 µs | 后 / After p50 / p95 µs | p50 加速 / Speedup | 操作数 / Operations per arm |
|---:|---:|---|---:|---:|---:|---:|
| 1 | 0 | `publish` | 1.000 / 1.125 | 1.167 / 1.458 | 0.86× | 101 |
| 1 | 0 | `describe` | 2.779 / 2.797 | 2.383 / 2.669 | 1.17× | 1,616 |
| 1 | 0 | `resolve-miss` | 1.190 / 1.219 | 0.599 / 0.734 | 1.99× | 1,616 |
| 1 | 10 | `publish` | 95.000 / 99.000 | 103.416 / 105.833 | 0.92× | 101 |
| 1 | 10 | `describe` | 62.820 / 65.625 | 17.242 / 18.081 | 3.64× | 1,616 |
| 1 | 10 | `resolve-miss` | 59.253 / 61.151 | 0.839 / 0.992 | 70.66× | 1,616 |
| 1 | 10 | `resolve-hit` | 58.747 / 61.797 | 2.643 / 3.052 | 22.23× | 1,616 |
| 1 | 10 | `validate-live` | 58.799 / 63.292 | 2.539 / 2.755 | 23.16× | 1,616 |
| 1 | 10 | `validate-stale` | 59.391 / 64.135 | 2.471 / 2.745 | 24.03× | 1,616 |
| 1 | 100 | `publish` | 901.500 / 942.625 | 993.958 / 1028.333 | 0.91× | 101 |
| 1 | 100 | `describe` | 617.958 / 648.750 | 138.416 / 154.166 | 4.46× | 101 |
| 1 | 100 | `resolve-miss` | 606.875 / 633.625 | 0.833 / 0.834 | 728.54× | 101 |
| 1 | 100 | `resolve-hit` | 604.084 / 690.375 | 2.708 / 3.292 | 223.07× | 101 |
| 1 | 100 | `validate-live` | 610.958 / 686.209 | 2.542 / 3.125 | 240.35× | 101 |
| 1 | 100 | `validate-stale` | 634.291 / 692.916 | 2.458 / 3.041 | 258.05× | 101 |
| 1 | 1000 | `publish` | 10143.375 / 11663.042 | 10677.084 / 11030.166 | 0.95× | 101 |
| 1 | 1000 | `describe` | 10640.125 / 10878.750 | 1369.375 / 1537.333 | 7.77× | 101 |
| 1 | 1000 | `resolve-miss` | 10721.583 / 11352.583 | 0.792 / 0.834 | 13537.35× | 101 |
| 1 | 1000 | `resolve-hit` | 10906.541 / 12378.209 | 2.583 / 3.167 | 4222.43× | 101 |
| 1 | 1000 | `validate-live` | 10544.209 / 10879.916 | 2.500 / 2.542 | 4217.68× | 101 |
| 1 | 1000 | `validate-stale` | 11932.291 / 12453.333 | 2.417 / 2.500 | 4936.82× | 101 |
| 4 | 1000 | `publish` | 9742.542 / 9924.167 | 11134.875 / 13106.125 | 0.87× | 101 |
| 4 | 1000 | `describe` | 6948.291 / 7412.750 | 1373.500 / 1421.334 | 5.06× | 101 |
| 4 | 1000 | `resolve-miss` | 7849.042 / 8095.833 | 1.916 / 1.958 | 4096.58× | 101 |
| 4 | 1000 | `resolve-hit` | 6924.333 / 7941.750 | 3.833 / 3.917 | 1806.50× | 101 |
| 4 | 1000 | `validate-live` | 6832.000 / 6986.708 | 2.500 / 3.125 | 2732.80× | 101 |
| 4 | 1000 | `validate-stale` | 6825.291 / 7099.000 | 2.417 / 2.459 | 2823.87× | 101 |

| 连接 / Connections | 条目 / Entries | 前 / Before B | 后 / After B | 增量 / Delta B |
|---:|---:|---:|---:|---:|
| 1 | 0 | 944 | 944 | +0 |
| 1 | 10 | 16,032 | 26,016 | +9,984 |
| 1 | 100 | 139,312 | 227,808 | +88,496 |
| 1 | 1000 | 1,621,456 | 2,485,264 | +863,808 |
| 4 | 1000 | 1,632,848 | 2,511,456 | +878,608 |

## 代码变化 / Source changes

| 统计范围 / Scope | 基线 / Before | 更新 / After | 变化 / Delta |
|---|---:|---:|---:|
| 5 个改动文件的生产区 / Production sections of the 5 changed files | 3,651 | 3,757 | +106 |
| 同文件的测试区、manager 测试夹具与探针 / Test sections, manager fixtures, and probe | 1,613 | 2,086 | +473 |

旧读取路径每次重建 descriptor 和 SHA-256，并按 descriptor 扫描注册令牌。现有发布路径承担 descriptor 和索引构建，列表逐项验证精确令牌，单项解析每个可见连接最多查一个完整 ID，校验直接进入发放连接。计数包含物理行和空行，比较基线与改动涉及的源文件。

The old reads rebuilt descriptors and SHA-256 fingerprints and scanned registration tokens for each descriptor. Catalog publication now builds the descriptors and index. Listing checks each exact token. Resolve tests at most one full-ID lookup per visible connection. Validation goes directly to the issuing connection. Counts include blank lines and cover the changed source files.

## 回归 / Regression tests

| 验证 / Check | 基线 / Before | 更新 / After |
|---|---:|---:|
| MCP 目录定向测试 / Focused catalog tests | 3 passed | 6 passed |
| MCP、Capability、Gateway Provider Core 单测 / Core test selection | 536 passed, 4 failed, 1 ignored | 539 passed, 4 failed, 2 ignored |
| MCP Provider 和 IPC crates / MCP Provider and IPC crates | — | 101 Provider + 55 IPC passed, 1 doctest ignored |
| Python QA runner 单测 / Python QA runner unit tests | 8 passed, 3 errors | 8 passed, 3 errors |

更新版 Core 的三项新增回归通过。宽口径的四项失败与共同基线一致 / The updated Core adds three passing regressions. The broader selection reproduced the same four baseline failures.

- `capability::census::tests::every_installed_global_is_a_capability_slot` — `src/skill/provider/mod.rs::INSTALLED (OnceLock)`.
- `capability::special_tests::mounted_facade_admits_and_invokes_only_current_special_capture` — `terminal execution journal failed`.
- `mcp::tool_bridge::tests::a_bound_capability_builtin_treats_an_invisible_server_as_absent` — `premise: every builtin is switched on`.
- `mcp::tool_bridge::tests::bridge_scope_shutdown_removes_server_and_capability_tools` — `assertion failed: resource_live && prompt_live && login_live`.

Browser 共同基线另有一条既存的恢复动词断言失败（8 passed, 1 failed）。macOS 上 Python runner 的三条错误涉及 `/proc` 进程与 PSS 观测和 Linux stager fixture。正式 Gateway/Provider 黑盒验收要求 Linux `procfs`、`pidfd`、`bwrap`，本次 macOS 调用在平台检查处退出。探针覆盖进程内 Core 调用链。[生产 QA / Production QA](../../../qa/mcp_provider/README.md)

The shared Browser baseline also has one pre-existing recovery-verb assertion failure (8 passed, 1 failed). On macOS, the three Python runner errors involve `/proc` process and PSS observation and the Linux stager fixture. The production Gateway/Provider black-box QA requires Linux `procfs`, `pidfd`, and `bwrap`. The macOS attempt stopped at its platform check. The probe exercises the in-process Core path. [Production QA](../../../qa/mcp_provider/README.md)
