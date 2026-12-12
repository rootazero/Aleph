# Zahir 注册与发现实测 / Registration and discovery evidence

2026-12-12 · macOS 27.2.1 arm64 · rustc 1.99.1 · `1da04e12d6` → `00e558d41d` · [设计 / Design](../specs/2026-12-12-zahir-resource-registration-design.md) · [计划 / Plan](../plans/2026-12-12-zahir-resource-registration.md)

## 结果 / Results

Gateway 的网络和授权同批发布，Channel 服务和初始实例同批发布。后续 Channel 只替换变化的代次。Search 继续在提交时交换路由。移除了单项挂载补偿、重复的描述符构造和 RPC 中这组资源的手写清单。发现仅返回受众、作用域、绑定和实时实例代次都允许的行。未改动模式、路由选择器或 Harness。

Gateway publishes its pair as one batch. Channel does the same for its service and initial instances, then replaces changed generations only. Search swaps its route on commit. The old compensating mounts, duplicate descriptor constructors and RPC inventory for these resources are gone. Discovery checks audience, scope, binding and live instance generation. Modes, selectors and the Harness are unchanged.

| 检查 / Check | 观察 / Observation |
|---|---|
| 基线复现 / Baseline failures | 三个回归用例在旧代码失败，分别是 Gateway 挂载冲突仍产生发布、版本耗尽仍调用提交、额外声明发现为 0 行。首个冲突断言中止了旧版的 Channel 分支。 / Three red tests exposed a partial Gateway publication, commit at exhausted revision and a missing extra declaration. The first conflict assertion stopped the baseline before Channel. |
| 令牌归属 / Token ownership | 两个目录共享一棵树时，另一个目录提交的撤回可移除原绑定。独立复现用真实目录和树，替换未用的依赖类型。现在只撤回本目录匹配项。 / An isolated probe using the real registry and tree with stand-ins for unrelated types reproduced cross-registry retirement. The full regression `owned_batch_cannot_retire_another_registry_binding` passed. |
| 回归 / Regression | 355/355，包括按测试名复核的全部原始 222 项、默认跳过的 Memory 用例和 5 个飞书用例。示例 8/8。 / All 222 baseline names passed within 355 selected tests, including Memory. Five Feishu cases also passed in that selection. Example tests passed 8/8. |
| 连线 / Wiring | `python3 scripts/capability_wiring_audit.py` 仍有两个既有例外，无新增断线。 / Two existing exceptions, no new severed wires. |
| 变更量 / Changed lines | 生产 / production +382 −373 = +9 · 测试含探针 / tests including probes +606 −6 = +600 · 文档含本报告 / docs including this report +278 −3 = +275. 按相对基线的 Git 零上下文差异块分类，测试模块及其声明单列。 / Classified zero-context diff hunks by test modules and their declarations. |

未达到 100 倍提速或代码减半。16 个 Resource 场景的 p50 比值为 0.979–1.139。1,000 项的发现与撤回中位数略升，新旧范围重叠。不能据此断言稳定退化或提升。 / Neither target was met. Median p50 ratios span 0.979–1.139 across 16 cases. At 1,000 entries discovery and withdrawal medians rose slightly with overlapping ranges. These runs do not establish a durable change there.

## 复跑 / Reproduction

在独立工作树中执行。飞书用例要求 `ALEPH_FEISHU_7A_SERVER` 指向可丢弃的受信任安装。签名的服务器和 v4 伴随程序使用私有临时目录。工作盘上级目录有组写权限，导致同一制品被拒绝。未放宽校验。基线的租约撤回测试在 2 和 4 MiB 线程栈均溢出，本次沿用 32 MiB，未修复小栈问题。

Run in an isolated checkout. Set `ALEPH_FEISHU_7A_SERVER` to a disposable trusted server installation. The signed server and v4 companion passed from a private temporary installation. A group-writable ancestor on the workspace volume caused rejection there. Trust checks stayed intact. The baseline lease test overflowed 2 and 4 MiB stacks. The 32 MiB run leaves small stacks unresolved.

```bash
export CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=6 CARGO_PROFILE_TEST_DEBUG=0 RUST_MIN_STACK=33554432
cargo test --locked --offline -p alephcore --lib -- capability::provider_registry capability::projection_host capability::ownership capability::zahir_facade capability::versioned_registry search::handle tools::registry:: gateway::channel_registry gateway::handlers::capabilities --include-ignored --skip resource_timings --test-threads=1
cargo test --locked --offline -p alephcore --lib -- resource_timings --ignored --nocapture --test-threads=1
cargo test --locked --offline -p alephcore --example zahir_projection_probe
cargo build --locked --offline --profile test -p alephcore --bin aleph-server --example zahir_projection_probe
target/debug/examples/zahir_projection_probe
```

两个版本均为未优化 test profile，生产程序与示例在单独的 target 目录编译。旧版复跑可从 `ab2f3db2ca` 的 [resource_probe.rs](../../../src/gateway/handlers/capabilities/resource_probe.rs) 只取导入和 `resource_timings`（含属性），在 `1da04e12d6` 的 [capabilities.rs](../../../src/gateway/handlers/capabilities.rs) 加入 `#[cfg(test)] mod resource_probe;` 即可。新版使用签入的探针。

Both builds used the unoptimized test profile, with a separate target directory for the server and example. To instrument `1da04e12d6`, copy only the imports and attributed `resource_timings` function from the probe at `ab2f3db2ca` into its sibling test module and add `#[cfg(test)] mod resource_probe;` to the handler. Run the checked-in probe on the candidate.

## 真实进程 / Live processes

使用本次构建的服务器和本地 Webhook 伴随程序。仅测新版，Channel 按 `aleph/gateway/channels` 过滤。每个场景计时 200 次，220 次签名回调全部收到。 / Candidate only, with the built server and local Webhook companion. Filtered by `aleph/gateway/channels`, 200 timed requests per case and 220/220 callbacks received.

| 实例 / Instances | 行数 / Rows | p50 μs | p95 μs |
|---:|---:|---:|---:|
| 0 | 0 | 529.9 | 616.9 |
| 1 | 1 | 590.3 | 711.8 |
| 16 | 16 | 1366.4 | 1647.4 |
| 128 | 128 | 7007.1 | 7493.1 |

- [Channel](../../../qa/channels/measure_channel_discovery.py) 使用 `--server` 、`--namespace` 和 `--companion`。[授权 / Authorization](../../../qa/gateway_authorization.py) 使用 `--server`、`--evidence`，轮换、重放拒绝、角色降级通过。 / Channel took the server, namespace and companion arguments. Authorization took server and evidence paths and passed rotation, replay rejection and device demotion.
- [旧网络脚本 / Earlier network fixture](../../../qa/gateway_network_access.py) 在第 140 行要求 `restart_required`，实得 `applied` 和 `stopping`，该脚本后续步骤未运行。`9ce2d69312` 已引入实时切换。[实时脚本 / Live fixture](../../../qa/gateway_network_live.py) 使用 `--server`、`--evidence` 和 `--companion`，端口冲突恢复、远程关闭、HTTP 在途请求完成、重新绑定和关闭通过。 / The old restart assertion failed and stopped that script. Live switching predates this branch. The current fixture passed conflict recovery, remote disable, HTTP drain, rebind and shutdown. Both sockets closed with code 1001. The drained request returned 200.

## 资源批次 / Resource batches

新旧程序五轮交替 AB、BA、AB、BA、AB。每组预热 5 次，采样 30 次，10 次进程均成功。每轮核对数量、共有版本和 schema 指纹。测量包含描述结果构造，不含传输。安装和替换不含声明创建。Gateway 行测量两项声明在同一批量 API 的开销，旧版实际宿主分两次挂载。数字行按 Search 契约生成。表值为各轮最近秩分位数的中位数和范围，单位 ns。比值为旧 p50 除以新 p50。

Five alternating pairs, five warmups and 30 samples per case. All ten processes passed count, shared revision and schema fingerprint assertions. Discovery includes result construction and excludes transport. Installation and replacement exclude declaration creation. Gateway measures both declarations via the batch API even though the old host mounted separately. Numeric rows use generated Search entries. Both tables give median run percentiles and ranges in ns. Resource percentiles use nearest ranks. Ratios divide baseline p50 by candidate p50.

| 批次 / Batch | 操作 / Operation | 旧 / Old p50 | 旧 / Old p95 | 新 / New p50 | 新 / New p95 | 比值 / Ratio |
|---|---|---:|---:|---:|---:|---:|
| Gateway | install | 8958 [8792–9500] | 10709 [9458–16167] | 8625 [8500–8875] | 10708 [9167–14084] | 1.039× |
| Gateway | replace | 19541 [19292–20542] | 21709 [19709–26500] | 18709 [18541–19250] | 23583 [19625–24917] | 1.044× |
| Gateway | describe | 39875 [39542–43584] | 48667 [40958–54000] | 37458 [37083–38875] | 45083 [39292–46667] | 1.065× |
| Gateway | withdraw | 10041 [9875–10583] | 12375 [10250–13708] | 10125 [10042–10583] | 11667 [11541–12208] | 0.992× |
| 1 | install | 5917 [5792–6209] | 7459 [6000–7750] | 5416 [5375–5666] | 5625 [5459–6750] | 1.093× |
| 1 | replace | 11666 [11417–12250] | 12000 [11708–12750] | 10791 [10708–11167] | 11209 [10916–11459] | 1.081× |
| 1 | describe | 23500 [23000–24500] | 24750 [23500–28125] | 20625 [20542–21167] | 22042 [21833–22708] | 1.139× |
| 1 | withdraw | 6416 [6250–6750] | 7375 [6500–8292] | 6334 [6333–6625] | 6584 [6542–8250] | 1.013× |
| 100 | install | 367709 [363083–379375] | 452916 [388000–485666] | 348125 [343500–361541] | 381750 [367042–430792] | 1.056× |
| 100 | replace | 929875 [914208–962167] | 1082708 [949542–1236084] | 902042 [887834–922875] | 987416 [915750–1157292] | 1.031× |
| 100 | describe | 1408375 [1393834–1443667] | 1567292 [1443916–1674125] | 1404625 [1390083–1429083] | 1506500 [1443209–1563542] | 1.003× |
| 100 | withdraw | 419458 [409708–423625] | 473667 [437084–611292] | 411959 [406042–423250] | 470709 [437042–541125] | 1.018× |
| 1000 | install | 4387417 [4277750–4566167] | 5357042 [4528375–5549834] | 3992209 [3945917–4186416] | 4937833 [4832125–4993625] | 1.099× |
| 1000 | replace | 10703583 [10475875–11116791] | 13422292 [12536041–13660792] | 10423000 [10153708–10440333] | 12940792 [11286292–13399125] | 1.027× |
| 1000 | describe | 14060916 [13940375–14474166] | 14847666 [14243333–18781167] | 14151333 [13990292–14428167] | 14880959 [14604500–15315000] | 0.994× |
| 1000 | withdraw | 5010416 [4933875–5383625] | 6369625 [5587458–6609416] | 5119375 [4959334–5189250] | 6451292 [5625542–6559792] | 0.979× |

## Tool 回归对照 / Tool regression control

[原有探针](../../../examples/zahir_projection_probe.rs) 每版各跑五轮，先旧后新，未交替。每轮 30 组，每组预热 15 次、采样 75 次。 / The existing probe ran five times per build in separate blocks, baseline first. Each run contained 30 cases with 15 warmups and 75 samples each.

| 操作、数量、契约、范围、返回数 / Operation, count, schema, scope, rows | 旧 / Old p50 | 旧 / Old p95 | 新 / New p50 | 新 / New p95 | 比值 / Ratio |
|---|---:|---:|---:|---:|---:|
| publish / 1 / small / full / 1 | 11959 [11917–12375] | 15250 [14875–15583] | 12084 [11958–12583] | 15500 [14000–18125] | 0.990× |
| first_read / 1 / small / full / 1 | 4625 [4583–4667] | 5875 [5750–6042] | 4625 [4583–4708] | 5917 [4792–6209] | 1.000× |
| warm_lease / 1 / small / full / 1 | 5583 [5541–5667] | 7166 [6958–7167] | 5500 [5459–5584] | 6958 [6416–7167] | 1.015× |
| publish / 1 / nested / full / 1 | 43416 [43208–44125] | 50291 [48334–53041] | 43042 [42542–43500] | 51417 [46833–54416] | 1.009× |
| first_read / 1 / nested / full / 1 | 4542 [4542–4666] | 5833 [5500–5916] | 4542 [4500–4625] | 5708 [4625–7792] | 1.000× |
| warm_lease / 1 / nested / full / 1 | 5541 [5459–5625] | 7042 [6958–7208] | 5334 [5333–5417] | 6833 [5541–7041] | 1.039× |
| describe / 100 / small / full / 100 | 244208 [243083–247084] | 266459 [261542–283334] | 243334 [238916–245500] | 266208 [254166–271667] | 1.004× |
| attach / 100 / small / full / 100 | 299375 [295000–302333] | 325750 [323542–330083] | 298792 [292042–302167] | 330167 [308500–342250] | 1.002× |
| describe / 100 / small / sparse / 10 | 164667 [163750–167334] | 184417 [178792–187459] | 164750 [163458–170042] | 186375 [178792–191000] | 0.999× |
| attach / 100 / small / sparse / 10 | 172375 [170959–175000] | 193791 [187750–196125] | 172083 [171667–178125] | 195500 [184000–202000] | 1.002× |
| describe / 100 / small / empty / 0 | 154125 [153500–159833] | 171792 [169167–174042] | 155417 [154458–157959] | 174750 [167125–177917] | 0.992× |
| attach / 100 / small / empty / 0 | 153917 [153458–157417] | 176500 [168667–179708] | 155500 [154791–157625] | 172959 [166000–181459] | 0.990× |
| describe / 100 / nested / full / 100 | 244625 [242458–245917] | 269041 [268125–273542] | 243583 [238542–250792] | 270917 [254167–290083] | 1.004× |
| attach / 100 / nested / full / 100 | 299042 [296334–300334] | 321667 [317958–325791] | 299084 [291875–304958] | 323875 [314792–332208] | 1.000× |
| describe / 100 / nested / sparse / 10 | 165125 [163792–169416] | 185333 [181292–188416] | 165875 [163833–170292] | 186334 [176000–188708] | 0.995× |
| attach / 100 / nested / sparse / 10 | 173500 [171875–177459] | 192958 [191208–195209] | 174000 [171875–180000] | 196291 [187375–203583] | 0.997× |
| describe / 100 / nested / empty / 0 | 155042 [153208–159833] | 172750 [169917–177333] | 156500 [153916–156917] | 175375 [163959–177042] | 0.991× |
| attach / 100 / nested / empty / 0 | 154709 [153791–160708] | 176125 [174875–179583] | 155541 [154375–158625] | 175625 [164791–187375] | 0.995× |
| describe / 1000 / small / full / 1000 | 2553500 [2542000–2588042] | 2692791 [2619250–2886833] | 2564084 [2511625–2578875] | 2726375 [2648750–3242417] | 0.996× |
| attach / 1000 / small / full / 1000 | 3213958 [3195041–3277958] | 3319500 [3290875–3541125] | 3250709 [3158042–3266417] | 3593959 [3294667–3839042] | 0.989× |
| describe / 1000 / small / sparse / 100 | 1797916 [1777041–1839292] | 1903208 [1855208–2292791] | 1786167 [1752500–1800500] | 2019750 [1919750–2048166] | 1.007× |
| attach / 1000 / small / sparse / 100 | 1847500 [1837000–1914334] | 1986625 [1913584–2472208] | 1858291 [1813458–1882375] | 2021125 [1970833–2133917] | 0.994× |
| describe / 1000 / small / empty / 0 | 1707875 [1673500–1710292] | 1808750 [1744209–1877833] | 1698375 [1655500–1707583] | 1932542 [1755000–2005500] | 1.006× |
| attach / 1000 / small / empty / 0 | 1695333 [1655792–1700375] | 1789208 [1764042–1813292] | 1694250 [1647166–1699708] | 1831083 [1806416–1954667] | 1.001× |
| describe / 1000 / nested / full / 1000 | 2562375 [2542125–2648500] | 2663958 [2623584–3369917] | 2587083 [2511958–2618250] | 2831416 [2740000–3164667] | 0.990× |
| attach / 1000 / nested / full / 1000 | 3216458 [3182417–3287125] | 3339209 [3308083–3933459] | 3240791 [3160375–3273709] | 3437834 [3278583–3871166] | 0.992× |
| describe / 1000 / nested / sparse / 100 | 1771583 [1770917–1800209] | 1861666 [1842334–1905209] | 1800791 [1747458–1829042] | 1895542 [1877541–2036292] | 0.984× |
| attach / 1000 / nested / sparse / 100 | 1832416 [1828459–1852166] | 1903500 [1897250–1930834] | 1863958 [1816125–1904084] | 1953125 [1940042–2094000] | 0.983× |
| describe / 1000 / nested / empty / 0 | 1682208 [1667459–1693042] | 1750916 [1728333–1896041] | 1699375 [1654708–1733166] | 1788125 [1764042–1860167] | 0.990× |
| attach / 1000 / nested / empty / 0 | 1667208 [1665625–1690750] | 1756541 [1728209–1796750] | 1683459 [1644583–1725875] | 1778333 [1744666–2008750] | 0.990× |
