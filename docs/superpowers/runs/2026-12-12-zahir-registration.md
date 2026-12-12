# Zahir 注册与发现实测 / Registration and discovery evidence

2026-12-12 · macOS 27.2.1 arm64 · rustc 1.99.1 · `1da04e12d6` → `60f4220227` · [设计 / Design](../specs/2026-12-12-zahir-resource-registration-design.md) · [计划 / Plan](../plans/2026-12-12-zahir-resource-registration.md)

## 结果 / Results

Gateway 的网络和授权同批发布，Channel 服务和初始实例同批发布。后续 Channel 只替换变化的代次。Search 继续在提交时交换路由。移除了单项挂载补偿、重复的描述符构造和 RPC 中这组资源的手写清单。发现仅返回受众、作用域、绑定和实时实例代次都允许的行。未改动模式、路由选择器或 Harness。

Gateway publishes its pair as one batch. Channel does the same for its service and initial instances, then replaces changed generations only. Search swaps its route on commit. The old compensating mounts, duplicate descriptor constructors and RPC inventory for these resources are gone. Discovery checks audience, scope, binding and live instance generation. Modes, selectors and the Harness are unchanged.

| 检查 / Check | 观察 / Observation |
|---|---|
| 基线复现 / Baseline failures | 三个回归用例在旧代码失败，分别是 Gateway 挂载冲突仍产生发布、版本耗尽仍调用提交、额外声明发现为 0 行。首个冲突断言中止了旧版的 Channel 分支。 / Three red tests exposed a partial Gateway publication, commit at exhausted revision and a missing extra declaration. The first conflict assertion stopped the baseline before Channel. |
| 令牌归属 / Token ownership | 两个目录共享一棵树时，另一个目录提交的撤回可移除原绑定。独立复现用真实目录和树，替换未用的依赖类型。现在只撤回本目录匹配项。 / An isolated probe using the real registry and tree with stand-ins for unrelated types reproduced cross-registry retirement. The full regression `owned_batch_cannot_retire_another_registry_binding` passed. |
| 版本耗尽 / Exhaustion | 审阅发现纯撤回仍改写最后一版目录。隔离运行真实注册表和所有权树时触发了 `republished the final catalog`。修正后仅失效授权，不改写目录、不执行发布回调，重复撤回不通知。清空 Search 仍清除本地路由。 / The isolated registry and tree reproduced a final-revision publication on withdrawal. Withdrawal now invalidates authority without changing that catalog or invoking publication. Repeated removal stays silent. Empty Search configuration still clears routes. |
| 回归 / Regression | 356/356，连续两轮，包括按测试名复核的全部原始 222 项、默认跳过的 Memory 用例和 5 个飞书用例。示例 8/8。 / All 222 baseline names passed within both runs of 356 selected tests, including Memory. Five Feishu cases also passed in that selection. Example tests passed 8/8. |
| 连线 / Wiring | `python3 scripts/capability_wiring_audit.py` 仍有两个既有例外，无新增断线。 / Two existing exceptions, no new severed wires. |
| 变更量 / Changed lines | 生产 / production +398 −373 = +25 · 测试含探针 / tests including probes +653 −6 = +647 · 文档含本报告 / docs including this report +283 −3 = +280. 按相对基线的 Git 零上下文差异块分类，测试模块及其声明单列。 / Classified zero-context diff hunks by test modules and their declarations. |

未达到 100 倍提速或代码减半。16 个 Resource 场景的 p50 比值为 0.990–1.128。1,000 项安装的五轮 p50 范围分离，发现和撤回的范围重叠。替换 p50 下降，p95 略升。 / Neither target was met. Median p50 ratios span 0.990–1.128 across 16 Resource cases. At 1,000 entries the installation p50 ranges do not overlap. Discovery and withdrawal ranges overlap. Replacement p50 fell while p95 rose slightly.

全库补测使用隔离 HOME 和 6 个测试线程。32 MiB 栈在 `cron_manage_create_is_visible_to_rpc_with_its_creators_scope` 溢出，基线单跑复现。改用 128 MiB 后该项通过。完整库测试 21,664 通过、85 失败、40 跳过。两个程序分别按名称复跑这 85 项，同样的 10 项通过，其余 75 项的名称、报错文件和首行前 45 字符一致。包括诊断工具在 Tokio 运行时外挂载投影宿主。两个程序都在当前工作树读取源码，不能排除源码扫描受工作树影响。 / The unfiltered library run used an isolated HOME and six threads. A cron test overflowed 32 MiB on both builds and passed at 128 MiB on the candidate. The full candidate run passed 21,664, failed 85 and ignored 40. Exact-name replays on both binaries passed the same ten. The other 75 matched by name, panic file and first 45 message characters, including a diagnostics tool mounting a projection host outside Tokio. Source scans shared this checkout.

`RUST_MIN_STACK=134217728 cargo test --locked --offline -p alephcore --lib -- --test-threads=6`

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
| 0 | 0 | 575.9 | 791.2 |
| 1 | 1 | 580.0 | 654.2 |
| 16 | 16 | 1362.9 | 1624.1 |
| 128 | 128 | 7262.3 | 7827.6 |

- [Channel](../../../qa/channels/measure_channel_discovery.py) 使用 `--server` 、`--namespace` 和 `--companion`。[授权 / Authorization](../../../qa/gateway_authorization.py) 使用 `--server`、`--evidence`，轮换、重放拒绝、角色降级通过。 / Channel took the server, namespace and companion arguments. Authorization took server and evidence paths and passed rotation, replay rejection and device demotion.
- [旧网络脚本 / Earlier network fixture](../../../qa/gateway_network_access.py) 在第 140 行要求 `restart_required`，实得 `applied` 和 `stopping`，该脚本后续步骤未运行。`9ce2d69312` 已引入实时切换。[实时脚本 / Live fixture](../../../qa/gateway_network_live.py) 使用 `--server`、`--evidence` 和 `--companion`，端口冲突恢复、远程关闭、HTTP 在途请求完成、重新绑定和关闭通过。 / The old restart assertion failed and stopped that script. Live switching predates this branch. The current fixture passed conflict recovery, remote disable, HTTP drain, rebind and shutdown. Both sockets closed with code 1001. The drained request returned 200.

## 资源批次 / Resource batches

新旧程序五轮交替 AB、BA、AB、BA、AB。每组预热 5 次，采样 30 次，10 次进程均成功。每轮核对数量、共有版本和 schema 指纹。测量包含描述结果构造，不含传输。安装和替换不含声明创建。Gateway 行测量两项声明在同一批量 API 的开销，旧版实际宿主分两次挂载。数字行按 Search 契约生成。表值为各轮最近秩分位数的中位数和范围，单位 ns。比值为旧 p50 除以新 p50。

Five alternating pairs, five warmups and 30 samples per case. All ten processes passed count, shared revision and schema fingerprint assertions. Discovery includes result construction and excludes transport. Installation and replacement exclude declaration creation. Gateway measures both declarations via the batch API even though the old host mounted separately. Numeric rows use generated Search entries. Both tables give median run percentiles and ranges in ns. Resource percentiles use nearest ranks. Ratios divide baseline p50 by candidate p50.

| 批次 / Batch | 操作 / Operation | 旧 / Old p50 | 旧 / Old p95 | 新 / New p50 | 新 / New p95 | 比值 / Ratio |
|---|---|---:|---:|---:|---:|---:|
| Gateway | install | 9000 [8834–9542] | 11750 [10083–14250] | 8500 [8416–8792] | 10916 [9833–11000] | 1.059× |
| Gateway | replace | 19542 [19375–20375] | 25042 [21250–37875] | 18666 [18583–19375] | 23208 [20291–24958] | 1.047× |
| Gateway | describe | 40083 [40000–41875] | 51208 [45250–88209] | 37875 [37000–38584] | 45000 [41417–47584] | 1.058× |
| Gateway | withdraw | 10125 [9959–10459] | 12500 [10666–13583] | 10208 [10042–10583] | 13250 [12292–13875] | 0.992× |
| 1 | install | 5833 [5792–6167] | 7625 [6041–9750] | 5333 [5291–5542] | 6792 [5416–7125] | 1.094× |
| 1 | replace | 11584 [11541–12292] | 11959 [11834–15750] | 10833 [10667–11209] | 13500 [10917–14041] | 1.069× |
| 1 | describe | 23209 [23166–25625] | 27292 [23625–35167] | 20584 [20167–21250] | 25833 [21542–26625] | 1.128× |
| 1 | withdraw | 6375 [6250–6917] | 6833 [6542–10042] | 6334 [6250–6583] | 6709 [6417–8333] | 1.006× |
| 100 | install | 377875 [374416–406083] | 401625 [387625–536458] | 349833 [346500–353583] | 380666 [370792–382583] | 1.080× |
| 100 | replace | 936458 [935000–986500] | 1009042 [957292–1096791] | 921667 [916083–923375] | 967375 [949625–985584] | 1.016× |
| 100 | describe | 1450291 [1420416–1546792] | 1511083 [1474541–1673125] | 1424084 [1407917–1445458] | 1490000 [1457250–1500750] | 1.018× |
| 100 | withdraw | 424334 [419000–463625] | 453833 [445292–683584] | 428667 [420541–429500] | 455708 [445333–466083] | 0.990× |
| 1000 | install | 4453125 [4416750–4631750] | 5256292 [4602625–5990834] | 4015791 [3978542–4087000] | 4658583 [4192333–4773208] | 1.109× |
| 1000 | replace | 11072416 [10603541–11780833] | 11743667 [11102458–14103333] | 10375041 [10333583–10789125] | 11807500 [10796250–12690416] | 1.067× |
| 1000 | describe | 14346000 [14226958–14842166] | 14861834 [14502250–16805125] | 14278000 [14122167–14426625] | 14822375 [14413083–15121166] | 1.005× |
| 1000 | withdraw | 5192833 [5041708–5625958] | 6455042 [5403459–7908833] | 5099542 [5089375–5270000] | 5884250 [5257709–6175042] | 1.018× |

## Tool 回归对照 / Tool regression control

[原有探针](../../../examples/zahir_projection_probe.rs) 每版各跑五轮，先旧后新，未交替。每轮 30 组，每组预热 15 次、采样 75 次。 / The existing probe ran five times per build in separate blocks, baseline first. Each run contained 30 cases with 15 warmups and 75 samples each.

| 操作、数量、契约、范围、返回数 / Operation, count, schema, scope, rows | 旧 / Old p50 | 旧 / Old p95 | 新 / New p50 | 新 / New p95 | 比值 / Ratio |
|---|---:|---:|---:|---:|---:|
| publish / 1 / small / full / 1 | 11959 [11917–12375] | 15250 [14875–15583] | 12209 [11917–12542] | 15625 [15125–17417] | 0.980× |
| first_read / 1 / small / full / 1 | 4625 [4583–4667] | 5875 [5750–6042] | 4625 [4583–4667] | 5959 [4958–6625] | 1.000× |
| warm_lease / 1 / small / full / 1 | 5583 [5541–5667] | 7166 [6958–7167] | 5583 [5500–5666] | 7166 [6917–7416] | 1.000× |
| publish / 1 / nested / full / 1 | 43416 [43208–44125] | 50291 [48334–53041] | 43208 [43000–44666] | 50667 [49833–54875] | 1.005× |
| first_read / 1 / nested / full / 1 | 4542 [4542–4666] | 5833 [5500–5916] | 4542 [4541–4666] | 5750 [5708–6083] | 1.000× |
| warm_lease / 1 / nested / full / 1 | 5541 [5459–5625] | 7042 [6958–7208] | 5459 [5417–5583] | 7000 [6958–7250] | 1.015× |
| describe / 100 / small / full / 100 | 244208 [243083–247084] | 266459 [261542–283334] | 248250 [242500–250792] | 269792 [261500–275708] | 0.984× |
| attach / 100 / small / full / 100 | 299375 [295000–302333] | 325750 [323542–330083] | 302417 [293791–305292] | 326375 [323250–329500] | 0.990× |
| describe / 100 / small / sparse / 10 | 164667 [163750–167334] | 184417 [178792–187459] | 167125 [166125–168458] | 185750 [182917–193458] | 0.985× |
| attach / 100 / small / sparse / 10 | 172375 [170959–175000] | 193791 [187750–196125] | 176166 [175708–177375] | 192292 [189875–199500] | 0.978× |
| describe / 100 / small / empty / 0 | 154125 [153500–159833] | 171792 [169167–174042] | 157792 [154833–159250] | 174250 [172000–177042] | 0.977× |
| attach / 100 / small / empty / 0 | 153917 [153458–157417] | 176500 [168667–179708] | 157833 [153875–158125] | 177417 [173666–181041] | 0.975× |
| describe / 100 / nested / full / 100 | 244625 [242458–245917] | 269041 [268125–273542] | 244917 [243666–254333] | 270667 [263208–295375] | 0.999× |
| attach / 100 / nested / full / 100 | 299042 [296334–300334] | 321667 [317958–325791] | 303000 [292917–309042] | 334667 [327708–349292] | 0.987× |
| describe / 100 / nested / sparse / 10 | 165125 [163792–169416] | 185333 [181292–188416] | 168417 [163625–172875] | 185959 [182208–201000] | 0.980× |
| attach / 100 / nested / sparse / 10 | 173500 [171875–177459] | 192958 [191208–195209] | 176959 [170958–180333] | 196667 [192667–197542] | 0.980× |
| describe / 100 / nested / empty / 0 | 155042 [153208–159833] | 172750 [169917–177333] | 156583 [153959–161125] | 176042 [172125–195459] | 0.990× |
| attach / 100 / nested / empty / 0 | 154709 [153791–160708] | 176125 [174875–179583] | 156125 [154791–159958] | 176458 [173125–189167] | 0.991× |
| describe / 1000 / small / full / 1000 | 2553500 [2542000–2588042] | 2692791 [2619250–2886833] | 2585209 [2573000–2693209] | 2750083 [2664583–3117958] | 0.988× |
| attach / 1000 / small / full / 1000 | 3213958 [3195041–3277958] | 3319500 [3290875–3541125] | 3246834 [3235583–3415583] | 3379084 [3320834–3897667] | 0.990× |
| describe / 1000 / small / sparse / 100 | 1797916 [1777041–1839292] | 1903208 [1855208–2292791] | 1811917 [1793375–1873875] | 1991000 [1863625–2305625] | 0.992× |
| attach / 1000 / small / sparse / 100 | 1847500 [1837000–1914334] | 1986625 [1913584–2472208] | 1873375 [1849291–1941625] | 1961583 [1913917–2317000] | 0.986× |
| describe / 1000 / small / empty / 0 | 1707875 [1673500–1710292] | 1808750 [1744209–1877833] | 1709958 [1688750–1797625] | 1845541 [1758625–2748125] | 0.999× |
| attach / 1000 / small / empty / 0 | 1695333 [1655792–1700375] | 1789208 [1764042–1813292] | 1694166 [1671125–1756750] | 1815000 [1730541–2645417] | 1.001× |
| describe / 1000 / nested / full / 1000 | 2562375 [2542125–2648500] | 2663958 [2623584–3369917] | 2579416 [2563083–2597125] | 2716041 [2678250–2756291] | 0.993× |
| attach / 1000 / nested / full / 1000 | 3216458 [3182417–3287125] | 3339209 [3308083–3933459] | 3232333 [3208583–3255334] | 3396750 [3355208–3404416] | 0.995× |
| describe / 1000 / nested / sparse / 100 | 1771583 [1770917–1800209] | 1861666 [1842334–1905209] | 1784708 [1781208–1842209] | 1880125 [1851834–2269125] | 0.993× |
| attach / 1000 / nested / sparse / 100 | 1832416 [1828459–1852166] | 1903500 [1897250–1930834] | 1844000 [1840958–1933458] | 1946584 [1924875–2451917] | 0.994× |
| describe / 1000 / nested / empty / 0 | 1682208 [1667459–1693042] | 1750916 [1728333–1896041] | 1695917 [1693875–1726375] | 1791000 [1763541–1959584] | 0.992× |
| attach / 1000 / nested / empty / 0 | 1667208 [1665625–1690750] | 1756541 [1728209–1796750] | 1687917 [1681042–1718000] | 1788167 [1742625–1968709] | 0.988× |
