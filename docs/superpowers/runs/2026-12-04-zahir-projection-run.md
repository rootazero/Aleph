# Zahir 投影收敛验证 / Zahir projection evidence

## 参考实现对照 / Reference comparison

下表依据固定提交的源码与测试用例审阅。参考实现的耗时没有纳入 Aleph 前后比较。

The comparison is based on source and test inspection at the pinned commits. The Aleph timing comparison uses Aleph on both sides.

| 参考实现 / Reference | 实现证据 / Implementation evidence | Aleph 对应 / Aleph mapping |
| --- | --- | --- |
| Pi Durable `8d91521bf` | `packages/durable/src/harness/tool.ts` records prepared input and replay policy before executing, checks saved and live policy on restart, and commits result and terminal outcome together. / 执行前持久化已准备输入和重放策略，重启时检查保存的和当前的策略，结果与结束状态一同提交。 | Aleph already commits admission and settlement as SQLite events. This phase checks recovery from the existing evidence. The coordinator still supplies `effective_input: None` to replay preparation. / Aleph 已以 SQLite 事件记录准入和结算。本期验证既有证据的恢复行为，协调器仍向重放准备传入 `effective_input: None`。 |
| Pi Chord and P2 `8d91521bf` | `packages/chord/src/store/apply-batch.ts` applies a batch in one transaction. `apps/p2/src/runtime/durable.ts` derives a tool view from the published extension composition. / Chord 同事务应用批次，P2 从已发布的扩展组合派生工具视图。 | Tool projection derives its entries and registry cursor from one captured publication. It observes visible ownership separately in one bulk read. / Tool 投影从捕获的同一 publication 派生条目与 registry cursor，另外批量读取可见所有权。 |
| DeepSeek Harness `841f76d3c5` and Cordis `6b5d9a2` | `packages/core/scope/src/index.ts` retains the active disposal promise. Cordis `packages/core/src/service.ts` expresses service dependency binding. / Scope 保留正在执行的 dispose promise，Cordis 通过 service 契约表达依赖绑定。 | Aleph's `RuntimeOwner` already closes admission and retains stop work. The projection regression observes the owner-generation change and refreshes membership using the existing notification path. / Aleph 的 `RuntimeOwner` 已先关闭准入并保留停止任务。投影回归通过现有通知路径观察 owner generation 变化与成员刷新。 |
| Cordis Rust `9722d68` | `crates/cordis-core/src/context.rs` derives lookup acceleration from authoritative fibers. `crates/cordis-core/src/fiber/mod.rs` owns disposal. / 查找加速来自 fiber 权威状态，清理由 fiber 持有。 | The Tool registry and `OwnershipTree` supply the projection directly. Tool facets are derived once in a shared function, and a host snapshot selects registry entries without converting their schemas. / 投影直接读取 Tool registry 与 `OwnershipTree`，facet 共用推导函数，宿主快照选取条目时跳过 schema 转换。 |

## 生产路径 / Production paths

- `ToolBackendAdapter::{snapshot_capabilities, enumerate}` and `ZahirFacade::describe` construct full Tool descriptors for the entries they return. / 上述三条发现路径只为返回的 Tool 构造完整描述符。
- `ProjectionHost::attach` builds a scoped initial snapshot from one Tool publication and the existing batch of visible owner generations. / `ProjectionHost::attach` 从一份 Tool publication 和既有批量可见 owner generation 读面构建初始快照。
- `src/capability/backend.rs` and `src/capability/zahir_facade.rs` are the production files in the measured diff. / 实测改动涉及这两份生产代码。

## 测量方法 / Method

The same Rust example is run from the `706e9f95c` checkout and the candidate checkout on an Intel Core i5-10400T with Rust `1.99.1`, Cargo's unoptimized `test` profile, `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_TEST_DEBUG=0`, and `--locked --offline`. The probe calls the public `ZahirFacade::describe` and `ProjectionHost::attach`. It times the synchronous construction call. `recv` and `close` run outside the timing interval. Every case checks output cardinality, snapshot entries, owner generations, and cursor before measuring. Every row contains 15 warmups and 75 samples. Result counts are the fixture size for full scope, 10% for `ExternalEffect`, and zero for `EventSource`.

同一 Rust example 分别在 `706e9f95c` 检出和候选检出测量。机器使用 Intel Core i5-10400T、Rust `1.99.1`、Cargo 未优化的 `test` profile、`CARGO_BUILD_JOBS=2`、`CARGO_PROFILE_TEST_DEBUG=0` 和 `--locked --offline`。探针调用公开入口 `ZahirFacade::describe` 与 `ProjectionHost::attach`，记录同步构造调用耗时，`recv` 与 `close` 在计时区间外。每组测量前校验结果数量、快照条目、owner generation 和 cursor。每行 15 次预热、75 次采样。全量作用域返回全部夹具，`ExternalEffect` 返回 10%，`EventSource` 返回 0 条。

两个检出的测量与回归夹具经 `cmp` 确认逐字节一致。`examples/zahir_projection_probe.rs` 的 Git blob 为 `069bd1c1dee234c701ce564e5de1211781e0377d`，`examples/zahir_projection_probe/checks.rs` 为 `05f8752afadfe850369319f629441c958c57d885`。 / Both checkouts used byte-identical measurement and regression fixtures with these Git blob IDs.

从基线提交创建独立检出，将候选分支的两份 example 夹具复制到相同相对路径，然后在两个检出分别运行以下命令。复测直接运行两份已编译的 example 可执行文件。 / Place both candidate fixtures at the same relative paths in a separate base checkout. Run these commands from each checkout. The repeat uses the two compiled example executables directly.

```sh
CARGO_BUILD_JOBS=2 CARGO_PROFILE_TEST_DEBUG=0 cargo run --locked --offline --profile test -p alephcore --example zahir_projection_probe
CARGO_BUILD_JOBS=2 CARGO_PROFILE_TEST_DEBUG=0 cargo test --locked --offline -p alephcore --example zahir_projection_probe
```

## 前后耗时 / Before and after

基线为 `706e9f95c`。候选生产改动的 Git diff blob 为 `2f2c4fed5465e7d4bd669d695b9c7dfb6dc0b4c3`。倍数为基线耗时除以候选耗时。 / Ratios divide base latency by candidate latency.

| 入口 / Entry | Tools | Schema | Scope | 结果 / Results | p50 µs 前 → 后 / Before → after | p95 µs 前 → 后 / Before → after | p50 倍数 / Ratio | p95 倍数 / Ratio |
| --- | ---: | --- | --- | ---: | ---: | ---: | ---: | ---: |
| `describe` | 100 | small | full | 100 | 2,032.10 → 1,950.25 | 2,616.25 → 2,800.35 | 1.04× | 0.93× |
| `attach` | 100 | small | full | 100 | 1,913.65 → 797.87 | 2,361.19 → 1,077.23 | 2.40× | 2.19× |
| `describe` | 100 | small | sparse | 10 | 1,609.70 → 587.50 | 2,491.66 → 905.98 | 2.74× | 2.75× |
| `attach` | 100 | small | sparse | 10 | 1,648.25 → 456.20 | 2,409.24 → 704.56 | 3.61× | 3.42× |
| `describe` | 100 | small | empty | 0 | 1,516.39 → 456.76 | 2,086.02 → 728.86 | 3.32× | 2.86× |
| `attach` | 100 | small | empty | 0 | 1,551.31 → 480.51 | 2,041.04 → 763.23 | 3.23× | 2.67× |
| `describe` | 100 | nested | full | 100 | 8,552.76 → 8,178.13 | 10,590.73 → 11,346.69 | 1.05× | 0.93× |
| `attach` | 100 | nested | full | 100 | 8,335.69 → 827.48 | 10,309.68 → 1,256.86 | 10.07× | 8.20× |
| `describe` | 100 | nested | sparse | 10 | 7,906.03 → 1,146.79 | 11,106.71 → 1,331.73 | 6.89× | 8.34× |
| `attach` | 100 | nested | sparse | 10 | 8,159.13 → 467.66 | 11,123.75 → 593.37 | 17.45× | 18.75× |
| `describe` | 100 | nested | empty | 0 | 7,529.72 → 385.52 | 9,767.16 → 491.12 | 19.53× | 19.89× |
| `attach` | 100 | nested | empty | 0 | 7,594.54 → 393.35 | 9,652.62 → 524.65 | 19.31× | 18.40× |
| `describe` | 1,000 | small | full | 1000 | 21,690.45 → 19,287.91 | 26,988.61 → 23,103.48 | 1.12× | 1.17× |
| `attach` | 1,000 | small | full | 1000 | 21,472.83 → 8,296.86 | 25,506.58 → 9,557.91 | 2.59× | 2.67× |
| `describe` | 1,000 | small | sparse | 100 | 15,506.15 → 6,653.63 | 18,316.28 → 8,680.71 | 2.33× | 2.11× |
| `attach` | 1,000 | small | sparse | 100 | 15,706.45 → 5,072.71 | 18,947.09 → 7,394.23 | 3.10× | 2.56× |
| `describe` | 1,000 | small | empty | 0 | 14,159.05 → 4,539.40 | 15,824.91 → 5,927.56 | 3.12× | 2.67× |
| `attach` | 1,000 | small | empty | 0 | 14,224.70 → 4,623.21 | 16,095.89 → 5,677.81 | 3.08× | 2.83× |
| `describe` | 1,000 | nested | full | 1000 | 79,399.43 → 79,385.17 | 87,535.93 → 89,630.04 | 1.00× | 0.98× |
| `attach` | 1,000 | nested | full | 1000 | 77,738.88 → 7,954.36 | 84,046.10 → 11,027.09 | 9.77× | 7.62× |
| `describe` | 1,000 | nested | sparse | 100 | 74,437.63 → 12,054.32 | 82,306.22 → 15,548.05 | 6.18× | 5.29× |
| `attach` | 1,000 | nested | sparse | 100 | 74,837.68 → 4,898.38 | 81,923.49 → 7,670.24 | 15.28× | 10.68× |
| `describe` | 1,000 | nested | empty | 0 | 75,534.13 → 5,240.05 | 80,393.41 → 7,454.01 | 14.41× | 10.79× |
| `attach` | 1,000 | nested | empty | 0 | 75,572.97 → 4,997.00 | 79,089.33 → 6,602.23 | 15.12× | 11.98× |

## 复测 / Repeat run

从独立保存的基线和候选可执行文件按原顺序再跑一轮。复测的 24 组结果数、预热次数与样本数均与首次一致。两轮中 12 组 `attach` 的 p50 分别提升 2.40–19.31× 和 2.36–17.81×。100 个嵌套 schema 的全量 `describe` 在复测中 p50 增加 6.4%，p95 增加 21.8%。该路径仍须为所有返回条目构建并计算描述符指纹。

A second run used separately saved copies of the same base and candidate executables in the original order. All 24 cases matched the first run's result counts, warmups, and sample counts. Across the 12 `attach` cases, the p50 speedups ranged from 2.40–19.31× and 2.36–17.81× in the two runs. For full `describe` with 100 nested schemas, the repeat p50 rose 6.4% and p95 rose 21.8%. Full discovery still builds and fingerprints every descriptor it returns.

| 入口 / Entry | Tools | Schema | Scope | p50 µs 前 → 后 / Before → after | p95 µs 前 → 后 / Before → after |
| --- | ---: | --- | --- | ---: | ---: |
| `describe` | 100 | nested | full | 7,535.31 → 8,015.54 | 8,667.02 → 10,553.29 |
| `describe` | 1,000 | nested | full | 80,614.10 → 78,196.76 | 90,660.06 → 87,428.65 |
| `describe` | 1,000 | nested | sparse | 75,442.22 → 12,318.32 | 81,939.41 → 14,706.89 |
| `attach` | 1,000 | nested | full | 79,082.06 → 8,347.14 | 87,016.03 → 9,583.06 |
| `attach` | 1,000 | nested | sparse | 75,087.71 → 4,882.18 | 82,047.80 → 6,771.81 |
| `attach` | 1,000 | nested | empty | 73,489.46 → 4,480.45 | 81,606.13 → 6,200.23 |

## 生产代码行数 / Production lines

统计两份生产文件，将 `#[cfg(test)] mod tests` 之后的测试代码排除。注释及空行计入。 / The counts include comments and blank lines and exclude the inline test modules.

| 文件 / File | 基线 / Base | 候选 / Candidate | 变化 / Delta |
| --- | ---: | ---: | ---: |
| `src/capability/backend.rs` | 189 | 184 | −5 |
| `src/capability/zahir_facade.rs` | 2,719 | 2,705 | −14 |
| 合计 / Total | 2,908 | 2,889 | −19 (−0.65%) |

## 验证范围 / Verification coverage

- The standalone regression target runs scoped discovery and snapshot parity, special precedence, subscriber replacement and owner revocation, and the four SQLite recovery outcomes. / 独立测试目标覆盖作用域发现与快照一致性、特殊条目优先级、订阅者收到替换与所有权撤销，以及 SQLite 的四种恢复结果。
- The base `alephcore --lib capability::` attempt ended with rustc `SIGKILL` before test execution. The standalone SQLite case exercises the event service, reducer, and repair APIs. Its coverage ends at those APIs. / 基线的 `alephcore --lib capability::` 在执行测试前因 rustc 收到 `SIGKILL` 而中止。独立 SQLite 用例验证事件服务、归约与修复入口，覆盖范围到这些入口为止。
- The independent source review checked the production diff against `706e9f95c` and reported no proven blocking finding. / 独立源码审阅对照 `706e9f95c` 核验生产改动，未发现有证据支持的阻断问题。

| 实际执行 / Run | 通过 / Pass | 失败 / Fail |
| --- | ---: | ---: |
| Base standalone regressions / 基线独立回归 | 4 | 0 |
| Candidate standalone regressions / 候选独立回归 | 4 | 0 |
| Candidate diagnostics for lease revocation and facet exit / 候选租约撤销和 facet 退出诊断 | 2 | 0 |

The lease diagnostic resolved a valid lease, revoked the owner, then observed both new resolution and old-lease validation return `Revoked` before the subscriber consumed the invalidation and empty replacement. / 租约诊断先获取有效租约，再撤销所有者。订阅者读取失效和空快照前，新解析和旧租约验证均已返回 `Revoked`。

The facet diagnostic replaced a built-in fixture with a `Safe` descriptor and an implementation contract at registry revision 2. The full-scope subscriber received `Replaced`, and a fresh `ExternalEffect` attachment got the empty revision-2 snapshot. An already attached `ExternalEffect` subscriber received zero events within 50 ms after the full-scope subscriber observed the change. `process_registry_publication` filters the cohort against the replacement descriptor, and the zero-change branch advances the cursor without enqueueing a snapshot. This result records a live notification gap outside the selection change. / Facet 诊断在 registry revision 2 将内置夹具换成携带 implementation contract 的 `Safe` 描述符。全量订阅收到 `Replaced`，新建的 `ExternalEffect` 订阅收到 revision 2 空快照。全量订阅收到变更后 50 ms 内，既有 `ExternalEffect` 订阅收到 0 条事件。`process_registry_publication` 按替换后的描述符筛选批次，零变更路径推进 cursor，队列没有新快照。这记录了选择逻辑以外的实时通知缺口。
