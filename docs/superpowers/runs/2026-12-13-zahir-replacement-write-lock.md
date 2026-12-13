# Zahir 第四轮 · 同 ID 批量替换 / Same-ID replacement under contention

2026-12-13 · [任务 / Brief](../prompts/2026-12-12-zahir-replacement-write-lock.md) · [判据 / Design](../specs/2026-12-13-zahir-replacement-write-lock-design.md) · [计划 / Plan](../plans/2026-12-13-zahir-replacement-write-lock.md) · [上轮 / Round 3](2026-12-12-zahir-discovery-lock-contention.md)

## 决定 / Decision

**撤回两个性能候选，保留令牌隔离修复、回归测试和复测工具。** 借用键确实消除了每千行 2,000 次分配，但默认目录读取 p95 和 p99 未能逐对稳定改善。将旧数据析构移出锁还增加了每批 784,000 字节的分配，挂载目录复测的两项读取尾延迟全部变慢。没有证据支持 100 倍加速或代码减半。

**Discard both speed experiments. Keep the token isolation fix, regression tests and measurement tools.** Borrowing keys saved 2,000 allocations per thousand rows without dependable reductions in both default read tails. Retiring data outside the lock requested 784,000 extra bytes per batch and lost every mounted replication on both read tails. The measurements establish neither 100× speed nor a 50% code reduction.

| 版本 / Revision | 用途 / Role |
|---|---|
| `66ae72f3cfa6c699f7a8fafbc6730181abef08e8` | 原始本地 main，单独重建 / Rebuilt original main |
| `ef73209cd0` · `a94ab0554e` | 获批设计及计划 / Approved design and plan |
| `567aab256d` | 生产差异限于签发树身份 / Sole production change, issuer identity |
| `77e3036d7b` · `a9df15ade4` · `3c6af807dd` | 行为、诊断、版本核对。A 为同样带隔离修复的配对对照 / Behavior, tracing and revisions. Matched A includes isolation |
| `88cb38c7fb` | 修正诊断与报表，交付验证起点 / Corrected diagnostics and reporting, delivery checks |

## 基线与机制 / Baseline and mechanism

Darwin 27.2.0 arm64，14 核、36 GiB，rustc 1.99.1，锁定依赖。原版完整 release 单进程各 30 个样本，默认与挂载读取 p50/95/99 分别为 0.979/2.354/2.569 和 2.472/2.652/2.824 ms，替换为 1.627/1.853/1.898 和 1.476/1.635/1.804 ms。原版 test 读取 p95 为 11.132 和 11.072 ms。原补丁下 test 树提交占 46.85% 和 46.97%，但逐样本扣去树内检查和提交，余量仅占树阶段 0.0481% 和 0.0474%。原版优化诊断中，旧发布段 p50 为 658 和 771 µs，包含覆盖与空回调。完整基线、调度及限制见设计和本地 `target/evidence/base/`。

The host and compiler above were fixed. Each initial full release process yielded 30 samples. Read and replace triples above give median and nearest-rank p95/p99 in default then mounted order. Unoptimized tree totals include mutex acquisition. Per-sample residuals bound that cost to a small fraction of the tree span. Old optimized publication included overwrites and an empty callback. The design and baseline logs preserve each build separately.

1. **原版隔离缺陷。** 两棵新树首次同名同域注册生成相同编号，真实内部 API 接受外来令牌查询、准入、撤回、撤销和回滚。未发现外部用户可注入令牌的调用链。[OwnershipTree](../../../src/capability/ownership.rs) 用私有共享身份标识签发树，按指针相等性比较。保留原有绑定编号、代次、作用域及 claim 校验。令牌持有标识，不持有树本身。旧令牌仍存在时标识不会复用。独立成本对照各 20 对，默认读/写 p95 为 2.482→2.541 / 2.298→2.364 ms，胜 9/20、9/20。挂载为 2.912→3.060 / 1.781→1.892 ms，胜 12/20、13/20。范围重叠，无法断言零成本。见 `red-token.log`、`green-token.log` 和 `issuer-*.csv`。
2. **B，锁外同步析构。** 独立 `sample` 的四次栈快照中，435 个替换栈样本有 84 个处于旧项析构，70 个涉及 Provider 或广播。保留发送端关闭时机，仅将旧 descriptor 与 resource_binding 移入预分配数组，解锁并通知后、函数返回前清理。回调时有/无外部引用的旧值强引用数从 1/0 变为 2/1，返回均为 1/0，释放外部引用后均为零。回调内旧授权失效，新授权生效，通知尚未到达。默认通知结束至返回 p95 从 0.50 升到 61.50 µs。仅测覆盖路径。见 `symbol-{1..4}.txt`、`profile.py`、`mechanism-red.log`、`b.focused`。
3. **C，借用键。** 令牌内聚合已有 ID 与可见域，树内待撤回集合借用该键，保留全部提交边界检查。预检 4,002→2,002 次分配，默认 p95 从 419.17 降至 320.29 µs。实际写锁持有 p95 只赢 3/5 对。见 `key-{red,green}.log`。两个实验各自基于 A。没有提前准备、切换锁序、合并读取、修改协议或缓存授权。

1. **Isolation.** The first registrations on independent trees could match and authorize lookup, admission, withdrawal, revocation and rollback via internal APIs. No external injection path was demonstrated. A private shared identity pins the issuer without retaining the tree. Pointer equality adds to existing binding, generation, scope and claim checks. The independent 20-pair comparisons above have overlapping ranges and higher pooled p95 values. They cannot establish zero cost.
2. **B.** Independent sampling found entry destruction in 84 of 435 replacement stack observations, 70 involving provider or broadcast frames. Keep sender destruction in place and collect only overwritten descriptors and resource bindings. Clean up synchronously after notification, within the call. With/without an external reference, old strong counts at publication changed from 1/0 to 2/1 and returned to 1/0 by return. All dropped to zero after release. New authority was live and old authority invalid before notification. Some work moved into post-notification cleanup.
3. **C.** Embed the existing ID and scope as a key and borrow it in the retiring set under the tree mutex. This saved 2,000 allocations and reduced tree-check p95, yet default hold p95 won only three pairs. Neither arm moved preparation earlier. Reads, lock order, protocol and per-caller checks stayed intact. Each arm starts at A.

## 读尾为何跳变 / Why the tail moves

C 的默认主测中，A 读到新批的 30 次全部超过 2 ms，旧批 570 次中仅 1 次超过。候选读到新批的 5 次全部超过，旧批 595 次均未超过。600 次的最近秩 p95 是第 570 个值。超过 2 ms 的样本数从 31 到 5，恰好跨过该分位的门槛。只看旧批，p95 是 1.005→0.971 ms。复测候选 150 次全是旧批。这个分层仅解释样本构成，读取结果受调度和处理时长共同影响，不能把混合分位数的 2.23 倍比值归给某一段代码。挂载复测 B 的 p95 和 p99 均 0/5 胜且范围分离，主测未分离。两项实验均无同时满足主测和复测稳定退化定义的无插桩指标，仍不能推断等效。

In C’s default main run all 30 new-batch reads and one of 570 old reads exceeded 2 ms in A. All five new reads and zero of 595 old reads did so in C. Rank 570 of 600 crosses the threshold when 31 slow reads become five. Old-only p95 was 1.005→0.971 ms. C returned only old batches in replication. Revision is a post-race observation affected by both scheduling and duration. The pooled 2.23 ratio cannot identify a causal speedup. B lost both mounted tails with disjoint ranges in replication only. No plain metric regressed with strict separation in both series. Overlap cannot prove equivalence.

## 读表 / Reading the tables

D 默认，M 挂载 Voice、Graph、Browser、Sandbox。每格 A → 同行候选。先 C 后 B，各自重新采集 A。每轮独立进程交替 AX/XA，每项预热 5，记录 30。plain 优化无插桩 20 对，每端 600 次。repeat 新进程复测、test 未优化及 diag 单独优化插桩各 5 对，每端 150 次。三联值按合并 p50/95/99，胜+平按逐对同一分位，范围为逐轮分位极值，A/X 为合并值比率。判据要求默认读取 p95、p99 每对胜出且严格分离，复测一致并有持锁归因。每轮 p99 即最大值。读取计至响应构造，独列 JSON。读写并发窗口从最早开始到最晚完成，单窗各一读一写。双读单窗两读。速率按完成数除以窗口之和，只适用该负载。CPU、墙钟、峰值 RSS 取整进程中位数，含预热及夹具，默认组另含生命周期与 Channel。

D is default. M mounts Voice, Graph, Browser and Sandbox. Each arrow compares a fresh A to the named candidate. C ran before B. Processes alternate AX/XA with five warmups and 30 recorded observations per case. Plain has 20 optimized pairs. Replication, test and separately instrumented optimized diagnostics have five pairs each. Triples are pooled p50/p95/p99. W+T counts per-pair candidate wins and ties at each quantile. Ranges and median p95 use per-round values. Each round’s p99 is its maximum. Retention requires winning all default read p95 and p99 pairs with disjoint ranges, replication and explained hold reduction. Read construction excludes encoding. Each mixed window covers one read and one write from earliest start to latest completion. Dual windows cover two reads. Rates divide completions by accumulated windows. Median process CPU, wall time and peak RSS include setup, warmups and all cases, with lifecycle and Channel in default only.

### 并发读取 / Racing read

| 组 / Run | p50/95/99 ms | 轮中位 / Median p95 | p95 min–max | p99 min–max | A/X p95 | 胜+平 / W+T | >2 ms |
| --- | --- | --- | --- | --- | --- | --- | --- |
| B D plain | 0.938/1.022/2.228 → 0.931/1.003/1.099 | 0.996 → 0.984 | 0.959–3.189 → 0.955–2.590 | 0.976–3.376 → 0.969–2.868 | 1.01874 | 14+0 / 13+0 / 11+0 | 7 → 6 |
| B D repeat | 0.973/2.852/4.347 → 0.940/1.020/1.170 | 1.030 → 1.020 | 0.997–3.848 → 0.987–1.139 | 1.033–5.548 → 0.988–3.119 | 2.79516 | 5+0 / 3+0 / 2+0 | 11 → 1 |
| B D test | 10.528/11.377/11.932 → 10.561/11.766/12.381 | 11.476 → 11.683 | 10.674–11.602 → 11.110–12.170 | 10.864–12.192 → 11.567–12.820 | 0.96694 | 2+0 / 2+0 / 0+0 | 150 → 150 |
| B M plain | 2.405/2.712/3.327 → 2.447/2.954/3.367 | 2.644 → 2.688 | 2.487–3.446 → 2.498–4.411 | 2.508–3.475 → 2.562–4.742 | 0.91817 | 5+0 / 7+0 / 8+0 | 597 → 600 |
| B M repeat | 2.411/2.635/2.831 → 2.516/3.005/3.558 | 2.592 → 3.163 | 2.521–2.682 → 2.709–3.463 | 2.635–2.847 → 2.916–3.640 | 0.87688 | 0+0 / 0+0 / 0+0 | 150 → 150 |
| B M test | 10.761/11.523/11.784 → 10.748/11.970/12.386 | 11.523 → 11.605 | 11.310–11.776 → 11.337–12.374 | 11.389–11.860 → 11.387–12.696 | 0.96266 | 3+0 / 1+0 / 1+0 | 150 → 150 |
| C D plain | 0.936/2.179/3.031 → 0.920/0.978/1.310 | 0.986 → 0.962 | 0.956–3.943 → 0.934–2.197 | 0.965–4.097 → 0.944–2.343 | 2.22939 | 20+0 / 17+0 / 15+0 | 31 → 5 |
| C D repeat | 0.941/2.456/4.085 → 0.914/0.979/1.014 | 0.984 → 0.979 | 0.970–4.085 → 0.959–0.985 | 0.992–4.102 → 0.981–1.014 | 2.50933 | 5+0 / 5+0 / 4+0 | 10 → 0 |
| C D test | 10.137/10.737/12.005 → 10.041/10.824/11.909 | 10.493 → 10.938 | 10.364–12.005 → 10.441–10.970 | 10.737–12.359 → 10.442–12.469 | 0.99197 | 4+0 / 3+0 / 3+0 | 150 → 150 |
| C M plain | 2.276/2.721/3.219 → 2.193/2.543/2.973 | 2.467 → 2.394 | 2.361–3.360 → 2.277–3.207 | 2.422–3.947 → 2.384–4.252 | 1.06996 | 18+0 / 15+0 / 14+0 | 598 → 599 |
| C M repeat | 2.224/2.388/2.513 → 2.157/2.317/2.443 | 2.382 → 2.317 | 2.376–2.402 → 2.259–2.370 | 2.404–2.523 → 2.377–2.510 | 1.03055 | 5+0 / 5+0 / 4+0 | 150 → 150 |
| C M test | 10.377/10.918/11.912 → 10.236/10.723/11.199 | 10.898 → 10.664 | 10.790–11.635 → 10.577–11.198 | 10.898–12.451 → 10.627–12.385 | 1.01824 | 5+0 / 4+0 / 3+0 | 150 → 150 |

### 并发替换 / Racing replacement

| 组 / Run | p50/95/99 ms | 轮中位 / Median p95 | p95 min–max | p99 min–max | A/X p95 | 胜+平 / W+T | >2 ms |
| --- | --- | --- | --- | --- | --- | --- | --- |
| B D plain | 1.621/2.032/2.422 → 1.669/1.988/2.219 | 1.844 → 1.901 | 1.661–2.504 → 1.754–2.402 | 1.722–3.254 → 1.889–2.459 | 1.02226 | 4+0 / 9+0 / 10+0 | 35 → 26 |
| B D repeat | 1.684/2.475/3.093 → 1.685/2.157/2.370 | 1.956 → 2.159 | 1.822–2.887 → 1.967–2.314 | 1.966–4.893 → 2.036–2.412 | 1.14763 | 3+0 / 2+0 / 2+0 | 28 → 13 |
| B D test | 6.360/6.996/7.517 → 6.493/7.592/8.223 | 6.996 → 7.474 | 6.559–7.205 → 6.901–8.008 | 6.810–8.042 → 7.320–8.463 | 0.92142 | 1+0 / 1+0 / 0+0 | 150 → 150 |
| B M plain | 1.442/1.720/2.274 → 1.499/1.907/2.177 | 1.663 → 1.708 | 1.480–2.371 → 1.599–3.301 | 1.562–9.143 → 1.620–3.614 | 0.90211 | 3+0 / 7+0 / 7+0 | 12 → 18 |
| B M repeat | 1.439/1.634/1.820 → 1.561/1.985/2.376 | 1.634 → 2.018 | 1.582–1.727 → 1.658–2.172 | 1.648–1.863 → 1.903–2.588 | 0.82339 | 0+0 / 0+0 / 0+0 | 0 → 6 |
| B M test | 6.366/6.868/7.254 → 6.454/7.471/7.837 | 6.809 → 6.958 | 6.743–7.231 → 6.863–7.794 | 6.769–7.529 → 6.994–7.958 | 0.91924 | 1+0 / 2+0 / 0+0 | 150 → 150 |
| C D plain | 1.557/1.957/2.875 → 1.463/1.675/2.037 | 1.772 → 1.616 | 1.589–3.206 → 1.503–2.516 | 1.602–4.093 → 1.518–2.714 | 1.16817 | 19+0 / 19+0 / 17+0 | 29 → 7 |
| C D repeat | 1.591/2.096/3.693 → 1.484/1.784/1.922 | 1.767 → 1.780 | 1.745–3.693 → 1.597–1.804 | 1.950–4.181 → 1.809–2.032 | 1.17493 | 5+0 / 3+0 / 4+0 | 11 → 1 |
| C D test | 6.102/7.061/7.664 → 5.975/6.879/8.180 | 6.799 → 6.606 | 6.320–7.550 → 6.373–8.180 | 7.270–7.764 → 6.678–9.002 | 1.02636 | 5+0 / 4+0 / 4+0 | 150 → 150 |
| C M plain | 1.337/1.727/2.293 → 1.244/1.555/1.933 | 1.492 → 1.417 | 1.391–2.793 → 1.340–3.683 | 1.468–3.573 → 1.402–4.273 | 1.1109 | 18+0 / 16+0 / 14+0 | 12 → 6 |
| C M repeat | 1.303/1.430/1.568 → 1.218/1.361/1.484 | 1.430 → 1.361 | 1.412–1.449 → 1.342–1.417 | 1.457–1.585 → 1.381–1.550 | 1.05105 | 5+0 / 5+0 / 4+0 | 0 → 0 |
| C M test | 6.121/6.676/7.545 → 5.953/6.368/6.536 | 6.642 → 6.295 | 6.462–7.195 → 6.258–6.521 | 6.526–8.541 → 6.319–7.853 | 1.04845 | 5+0 / 4+0 / 3+0 | 150 → 150 |

### 调度与进程开销 / Scheduling and process costs

| 组 / Run | 旧批 / Old | 新批 / New | 读或写每秒 / Each role/s | 双读每秒 / Reads/s | CPU ms | Wall ms | RSS MiB |
| --- | --- | --- | --- | --- | --- | --- | --- |
| B D plain | 593 → 594 | 7 → 6 | 589.9 → 583.8 | 1110.8 → 1115.0 | 558.0 → 558.6 | 423.5 → 425.8 | 38.7 → 38.4 |
| B D repeat | 141 → 149 | 9 → 1 | 522.0 → 577.4 | 1104.8 → 1084.9 | 592.6 → 580.0 | 450.0 → 443.0 | 40.3 → 43.9 |
| B D test | 1 → 0 | 149 → 150 | 94.3 → 93.3 | 298.1 → 295.6 | 3605.9 → 3617.5 | 3018.2 → 3022.6 | 52.5 → 53.4 |
| B M plain | 4 → 1 | 596 → 599 | 405.5 → 398.9 | 1018.7 → 1053.1 | 398.0 → 396.9 | 307.9 → 306.3 | 39.2 → 39.2 |
| B M repeat | 0 → 0 | 150 → 150 | 413.2 → 388.0 | 1012.2 → 1031.7 | 402.8 → 406.4 | 310.6 → 312.8 | 39.8 → 41.0 |
| B M test | 0 → 0 | 150 → 150 | 92.2 → 92.1 | 286.6 → 285.3 | 2702.0 → 2710.3 | 2093.6 → 2099.3 | 47.7 → 54.1 |
| C D plain | 570 → 595 | 30 → 5 | 592.4 → 662.1 | 1101.1 → 1132.1 | 552.9 → 547.0 | 421.4 → 413.9 | 38.6 → 38.3 |
| C D repeat | 143 → 150 | 7 → 0 | 567.9 → 653.9 | 1106.9 → 1091.9 | 551.7 → 551.6 | 419.6 → 417.4 | 38.5 → 38.3 |
| C D test | 5 → 5 | 145 → 145 | 98.8 → 99.3 | 304.3 → 308.3 | 3501.7 → 3489.6 | 2927.2 → 2921.8 | 52.5 → 50.5 |
| C M plain | 4 → 2 | 596 → 598 | 426.0 → 444.0 | 1054.9 → 1053.7 | 383.2 → 387.5 | 295.1 → 294.5 | 39.2 → 39.3 |
| C M repeat | 0 → 0 | 150 → 150 | 446.2 → 460.4 | 1112.5 → 1114.2 | 371.1 → 377.6 | 287.4 → 288.7 | 39.2 → 39.2 |
| C M test | 1 → 0 | 149 → 150 | 95.7 → 97.2 | 295.1 → 295.8 | 2617.5 → 2612.7 | 2039.5 → 2020.6 | 47.7 → 50.9 |

### 诊断 / Diagnostics

| 组 / Run | p50/95/99 ms | 轮中位 / Median p95 | p95 min–max | p99 min–max | A/X p95 | 胜+平 / W+T | >2 ms |
| --- | --- | --- | --- | --- | --- | --- | --- |
| B D diag write_wait | 0.216/0.255/0.344 → 0.228/0.274/0.311 | 0.255 → 0.268 | 0.236–0.303 → 0.257–0.293 | 0.254–0.364 → 0.266–0.352 | 0.93115 | 0+0 / 2+0 / 3+0 | 0 → 0 |
| B D diag write_hold | 1.565/1.883/2.292 → 1.526/1.721/1.966 | 1.810 → 1.697 | 1.679–2.292 → 1.647–1.966 | 1.782–3.073 → 1.655–2.111 | 1.09412 | 2+0 / 3+0 / 3+0 | 4 → 1 |
| B D diag elapsed | 1.746/2.109/2.509 → 1.815/2.037/2.292 | 1.979 → 1.967 | 1.908–2.509 → 1.935–2.292 | 2.008–3.379 → 1.941–2.438 | 1.03505 | 1+0 / 3+0 / 3+0 | 12 → 10 |
| B M diag write_wait | 0.000042/0.000125/0.000167 → 0.000042/0.000084/0.000209 | 0.000125 → 0.000084 | 0.000084–0.000167 → 0.000084–0.000209 | 0.000084–0.000792 → 0.000084–0.000333 | 1.4881 | 2+1 / 2+2 / 4+1 | 0 → 0 |
| B M diag write_hold | 1.493/1.892/2.034 → 1.496/1.695/1.906 | 1.673 → 1.695 | 1.609–2.034 → 1.630–1.721 | 1.706–2.058 → 1.639–1.936 | 1.11633 | 2+0 / 1+0 / 3+0 | 3 → 0 |
| B M diag elapsed | 1.495/1.896/2.037 → 1.569/1.763/1.968 | 1.676 → 1.786 | 1.615–2.037 → 1.719–1.801 | 1.715–2.064 → 1.727–2.019 | 1.07566 | 1+0 / 1+0 / 1+0 | 4 → 1 |
| C D diag write_wait | 0.208/0.237/0.261 → 0.204/0.235/0.266 | 0.237 → 0.233 | 0.226–0.240 → 0.221–0.250 | 0.238–0.298 → 0.235–0.277 | 1.00781 | 5+0 / 3+0 / 2+0 | 0 → 0 |
| C D diag write_hold | 1.403/1.633/1.694 → 1.311/1.518/1.698 | 1.521 → 1.518 | 1.507–1.667 → 1.437–1.630 | 1.667–1.759 → 1.593–1.699 | 1.076 | 5+0 / 3+0 / 3+0 | 0 → 0 |
| C D diag elapsed | 1.613/1.861/1.957 → 1.515/1.738/1.961 | 1.756 → 1.738 | 1.715–1.894 → 1.666–1.877 | 1.893–1.982 → 1.825–1.981 | 1.07093 | 5+0 / 3+0 / 2+0 | 0 → 0 |
| C M diag write_wait | 0.000042/0.000125/0.000541 → 0.000042/0.000125/0.000458 | 0.000084 → 0.000084 | 0.000084–0.000292 → 0.000084–0.000458 | 0.000084–1.606 → 0.000084–0.004 | 1.0 | 2+3 / 1+2 / 3+1 | 0 → 0 |
| C M diag write_hold | 1.429/1.775/2.380 → 1.278/1.646/2.046 | 1.578 → 1.497 | 1.511–2.164 → 1.376–2.046 | 1.717–3.736 → 1.379–2.411 | 1.07825 | 4+0 / 4+0 / 4+0 | 3 → 2 |
| C M diag elapsed | 1.434/1.779/2.394 → 1.283/1.650/2.053 | 1.581 → 1.500 | 1.517–2.181 → 1.380–2.053 | 1.721–5.345 → 1.382–2.417 | 1.07817 | 4+0 / 4+0 / 4+0 | 3 → 2 |

| 组 / Run | 读先请求 / Read first | 旧批 / Old | 重叠 / Wait % | 覆盖 / Overwrite p95 µs | 树预检 / Tree check p95 µs | 通知后 / Cleanup p95 µs | 分配 / Alloc | 申请 / B | 释放 / Free | 释放 / B |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| B D diag | 122 → 140 | 120 → 138 | 99.60 → 99.36 | 865.92 → 818.79 | 464.50 → 443.71 | 0.50 → 61.50 | 14005.0 → 14006.0 | 3402420.0 → 4186420.0 | 20005.0 → 20006.0 | 5323320.0 → 6107320.0 |
| B M diag | 140 → 146 | 0 → 0 | 99.45 → 99.47 | 840.79 → 732.21 | 476.92 → 449.17 | 0.33 → 89.96 | 14005.0 → 14006.0 | 3402420.0 → 4186420.0 | 20005.0 → 20006.0 | 5323320.0 → 6107320.0 |
| C D diag | 144 → 145 | 144 → 144 | 99.14 → 99.17 | 716.92 → 714.04 | 419.17 → 320.29 | 0.29 → 0.25 | 14005.0 → 12005.0 | 3402420.0 → 2896384.0 | 20005.0 → 18005.0 | 5323320.0 → 4817284.0 |
| C M diag | 130 → 140 | 2 → 0 | 99.35 → 99.31 | 805.62 → 749.04 | 455.08 → 347.88 | 0.29 → 0.25 | 14005.0 → 12005.0 | 3402420.0 → 2896384.0 | 20005.0 → 18005.0 | 5323320.0 → 4817284.0 |

| A · 阶段 / Phase | D p50/95/99 µs | M p50/95/99 µs | D alloc/free | D alloc/free B | D/M 读等待交集 / Wait % |
| --- | --- | --- | --- | --- | --- |
| build | 274.85/307.21/341.75 | 277.35/317.50/330.25 | 10001/2000 | 2361500/65700 | –/– |
| call | 1745.85/2108.46/2508.92 | 1495.04/1896.17/2037.25 | 14005/20005 | 3402420/5323320 | –/– |
| prepare | 0.75/1.83/4.17 | 0.71/1.12/1.29 | 2/0 | 1626128/0 | –/– |
| write_wait | 216.02/254.71/344.33 | 0.04/0.12/0.17 | –/– | –/– | –/– |
| write_hold | 1564.92/1882.67/2291.79 | 1492.67/1892.50/2033.54 | –/– | –/– | –/– |
| matching | 111.60/145.88/175.46 | 115.62/159.17/195.96 | 2000/2000 | 30900/30900 | 8.006/6.342 |
| descriptors | 195.81/231.46/252.04 | 204.15/249.62/265.17 | 2000/1 | 30900/728000 | 12.631/13.534 |
| revision | 0.04/0.04/0.08 | 0.04/0.04/0.08 | 0/0 | 0/0 | 0.002/0.002 |
| tree_wait | 0.04/0.12/0.25 | 0.04/0.08/0.25 | 0/0 | 0/0 | 0.003/0.002 |
| tree_held | 547.75/604.75/681.75 | 532.71/619.21/668.42 | –/– | –/– | –/– |
| tree_check | 411.98/464.50/537.54 | 400.21/476.92/518.83 | 4002/2000 | 1212792/30900 | 26.495/26.878 |
| tree_commit | 133.77/154.46/191.42 | 131.88/151.75/162.00 | 2001/2002 | 374900/1181892 | 8.309/8.857 |
| tree_release | 0.04/0.08/0.21 | 0.04/0.04/0.12 | 0/0 | 0/0 | 0.002/0.002 |
| remove | 34.75/40.83/46.12 | 32.06/41.62/51.96 | 0/1 | 0/34824 | 2.145/2.242 |
| overwrite | 664.35/865.92/1220.17 | 606.60/840.79/896.04 | 4000/14000 | 126800/1725500 | 41.980/41.568 |
| publish | 0.04/0.04/0.08 | 0.04/0.04/0.12 | 0/0 | 0/0 | 0.002/0.002 |
| hold_other | 0.38/0.62/0.79 | 0.33/0.50/3.54 | –/– | –/– | 0.020/0.024 |
| release | 0.04/1.75/2.12 | 1.12/4.00/5.38 | –/– | –/– | 0.092/0.096 |
| notify | 0.21/0.42/0.46 | 0.21/0.58/2.62 | 0/0 | 0/0 | –/– |
| cleanup_return | 0.19/0.50/0.75 | 0.17/0.33/0.83 | –/– | –/– | –/– |
| call_other | 0.42/1.00/1.83 | 0.46/0.79/2.17 | –/– | –/– | –/– |
| tokens | 20.25/25.17/33.58 | 21.98/26.75/30.96 | 0/2001 | 0/374900 | –/– |

### 发现与独立生命周期对照 / Discovery and lifecycle controls

| 项 / Metric µs | A → B | A → C | B/C 胜 / p95 wins | B/C 比 / p95 ratios |
| --- | --- | --- | --- | --- |
| 1/install | 0.92/1.17/1.79 → 0.92/1.17/1.83 | 0.92/1.12/1.79 → 0.92/1.08/1.21 | 6/11 | 0.99914/1.03782 |
| 1/replace | 1.42/1.75/1.88 → 1.50/1.88/2.58 | 1.42/1.58/1.96 → 1.38/1.62/1.79 | 4/11 | 0.93333/0.97415 |
| 1/describe | 1.25/1.58/1.67 → 1.25/1.54/1.71 | 1.25/1.46/1.71 → 1.25/1.54/1.67 | 9/9 | 1.02659/0.94617 |
| 1/withdraw | 0.83/1.00/1.12 → 0.83/1.00/1.08 | 0.83/0.92/1.08 → 0.75/0.92/1.00 | 5/13 | 1.0/1.0 |
| 2/install | 1.62/2.04/2.29 → 1.58/2.04/2.42 | 1.58/2.00/2.17 → 1.58/2.04/2.58 | 8/5 | 1.0/0.97943 |
| 2/replace | 2.62/3.25/3.58 → 2.67/3.38/3.71 | 2.58/3.04/3.67 → 2.46/3.08/3.92 | 8/10 | 0.96296/0.9867 |
| 2/describe | 2.29/4.21/6.83 → 2.29/4.46/7.12 | 2.29/4.25/5.38 → 2.25/3.92/5.00 | 6/13 | 0.94393/1.08529 |
| 2/withdraw | 1.54/1.92/2.33 → 1.54/1.88/2.21 | 1.50/1.79/2.21 → 1.38/1.71/2.46 | 10/13 | 1.0224/1.04859 |
| 100/install | 64.62/73.58/76.75 → 64.10/72.00/83.33 | 64.75/74.50/78.38 → 64.58/71.96/77.92 | 10/13 | 1.022/1.03533 |
| 100/replace | 112.54/125.46/132.04 → 115.60/128.17/140.92 | 112.40/125.17/131.75 → 108.71/120.21/124.58 | 8/15 | 0.97886/1.04125 |
| 100/describe | 82.12/90.04/96.25 → 81.00/89.21/102.29 | 81.88/91.33/96.33 → 81.38/88.79/95.46 | 13/13 | 1.00935/1.02863 |
| 100/withdraw | 63.96/70.79/75.62 → 63.33/70.88/82.96 | 63.88/73.08/76.46 → 58.52/65.79/69.83 | 6/20 | 0.99883/1.11084 |
| 1000/install | 695.17/879.12/984.12 → 692.48/863.38/913.92 | 663.31/795.75/932.71 → 663.54/791.96/863.12 | 9/9 | 1.01824/1.00479 |
| 1000/replace | 1227.50/1570.00/1898.50 → 1305.44/1543.17/1790.83 | 1209.81/1393.17/1558.04 → 1153.71/1286.12/1452.50 | 8/18 | 1.01739/1.08323 |
| 1000/describe | 784.87/853.17/937.79 → 786.00/856.29/906.92 | 783.00/833.71/867.88 → 774.23/816.79/869.25 | 11/13 | 0.99635/1.02071 |
| 1000/withdraw | 690.10/898.04/1205.50 → 689.96/862.79/1033.67 | 678.94/792.12/861.08 → 630.65/708.71/777.62 | 12/18 | 1.04086/1.1177 |
| dense/describe | 753.58/821.12/904.71 → 749.50/809.33/851.21 | 752.33/809.33/840.38 → 749.60/790.42/819.08 | 14/16 | 1.01457/1.02393 |
| dense/serialize | 309.88/335.04/355.12 → 307.67/331.08/349.50 | 308.50/328.96/343.04 → 306.60/325.46/335.62 | 12/13 | 1.01195/1.01075 |
| sparse/describe | 13.46/16.96/18.08 → 13.50/17.04/18.96 | 13.50/17.12/20.00 → 13.58/16.38/17.71 | 8/14 | 0.99513/1.0458 |
| sparse/serialize | 3.50/4.46/4.71 → 3.54/4.50/4.62 | 3.54/4.46/4.67 → 3.50/4.04/4.58 | 10/15 | 0.99067/1.10292 |
| empty/describe | 6.08/6.54/7.92 → 6.12/6.92/7.96 | 6.12/6.42/7.79 → 6.12/7.67/8.12 | 8/6 | 0.94592/0.83696 |
| empty/serialize | 0.08/0.12/0.12 → 0.08/0.12/0.12 | 0.08/0.12/0.12 → 0.08/0.12/0.12 | 1/0 | 1.0/1.0 |
| reader/describe | 1769.90/2002.00/2121.54 → 1751.17/1986.88/2111.50 | 1753.23/2076.08/2431.62 → 1774.38/2010.21/2181.25 | 14/9 | 1.00761/1.03277 |
| reader/serialize | 324.21/381.58/412.62 → 327.40/378.54/435.62 | 324.12/376.96/433.04 → 321.75/365.67/422.96 | 13/13 | 1.00803/1.03088 |
| reader2/describe | 1771.27/2002.92/2133.42 → 1752.71/1996.79/2120.33 | 1755.69/2055.38/2302.46 → 1778.06/2016.96/2174.29 | 13/9 | 1.00307/1.01905 |
| reader2/serialize | 324.12/378.38/414.79 → 326.58/381.88/433.75 | 324.75/377.71/441.04 → 322.33/367.54/431.50 | 10/16 | 0.99083/1.02766 |
| channels/describe | 165.17/182.42/202.42 → 162.54/181.21/262.92 | 162.92/175.62/185.12 → 161.92/177.29/188.21 | 10/10 | 1.00667/0.9906 |
| channels/serialize | 57.50/66.83/72.83 → 57.50/66.17/75.00 | 57.58/64.88/72.25 → 57.25/64.62/69.38 | 10/8 | 1.01007/1.00387 |
| during_write/serialize | 323.79/351.04/374.83 → 325.79/349.62/365.62 | 321.25/345.17/370.12 → 317.42/335.71/350.33 | 9/12 | 1.00405/1.02817 |

| 目录 / Fixture | 行 / Rows | 字节 / Bytes | A → B µs | A → C µs |
| --- | --- | --- | --- | --- |
| default dense | 1000 | 428866 | 753.58/821.12/904.71 → 749.50/809.33/851.21 | 752.33/809.33/840.38 → 749.60/790.42/819.08 |
| default sparse | 10 | 4156 | 13.46/16.96/18.08 → 13.50/17.04/18.96 | 13.50/17.12/20.00 → 13.58/16.38/17.71 |
| default empty | 0 | 67 | 6.08/6.54/7.92 → 6.12/6.92/7.96 | 6.12/6.42/7.79 → 6.12/7.67/8.12 |
| default reader | 1000 | 428866 | 1769.90/2002.00/2121.54 → 1751.17/1986.88/2111.50 | 1753.23/2076.08/2431.62 → 1774.38/2010.21/2181.25 |
| default reader2 | 1000 | 428866 | 1771.27/2002.92/2133.42 → 1752.71/1996.79/2120.33 | 1755.69/2055.38/2302.46 → 1778.06/2016.96/2174.29 |
| default during_write | 1000 | 428866/429866 | 938.23/1021.54/2228.25 → 931.23/1002.75/1099.29 | 936.33/2179.42/3031.21 → 919.71/977.58/1309.83 |
| default channels | 128 | 81218 | 165.17/182.42/202.42 → 162.54/181.21/262.92 | 162.92/175.62/185.12 → 161.92/177.29/188.21 |
| mounted dense | 1004 | 436056 | 835.98/947.08/1041.88 → 830.15/924.42/1002.08 | 810.75/870.71/949.67 → 811.06/940.25/1051.00 |
| mounted sparse | 10 | 4156 | 27.33/34.58/35.83 → 27.21/33.75/35.33 | 27.12/30.71/33.96 → 27.08/32.04/35.62 |
| mounted empty | 0 | 67 | 19.52/24.58/25.75 → 19.52/24.29/25.42 | 19.42/23.08/25.38 → 19.33/23.71/25.21 |
| mounted reader | 1004 | 436056 | 1910.81/2240.96/2620.33 → 1863.62/2161.96/2389.92 | 1832.23/2130.00/2564.88 → 1880.65/2086.96/2262.29 |
| mounted reader2 | 1004 | 436056 | 1918.21/2234.71/2582.04 → 1868.71/2155.75/2385.29 | 1836.35/2127.54/2610.33 → 1886.15/2087.42/2262.71 |
| mounted during_write | 1004 | 437056 | 2404.90/2712.25/3327.42 → 2447.25/2953.96/3367.00 | 2276.46/2720.88/3218.75 → 2192.52/2542.96/2973.21 |

### 区间和释放 / Intervals and destruction

这里的 A 分段表取 A/B 对照的 A 端，各 150 次。分配与释放列为中位数。百分比是读等待与该段的逐样本交集之和除以累计读等待。写等待和持有通过 `LOCK` 求得，调用和阶段由 `SPAN` 测量。日志每个目录、进程独立成文件。按角色、样本号、访问序号匹配，单调时钟单位为 ns。保留纳秒原值和轮级统计在各组 CSV，极小值会因显示精度舍入。

The detailed A breakdown uses the A/B controls, 150 observations per fixture. Allocation and release counts and bytes are medians. Percentages divide accumulated per-sample intersections by total read wait. One file per fixture and process joins roles, samples and acquisition indices on a monotonic nanosecond clock. CSV files preserve precision and round summaries.

- `DISCOVERY` 记录场景、样本、行数、字节、构造和编码。 `WRITE` 为外层替换耗时。 `RACE` 记录实读版本、提交版本和并发窗口。验证 1,000 条受管行每增加一位版本号总长增 1,000 字节。默认 428,866 或 429,866，挂载竞争组 437,056。 `COST` 来自进程计时和 wait4。
- `LOCK` 含进程线程、访问序号与站点、开始、请求、取得、释放前后、版本、检查行数、提交、受阻证明、受控暂停和结束。确定持有从取得到释放前。释放前后夹住真实解锁，单列该不确定区间。读等待可以跨阶段，未覆盖的持锁时间逐样本扣除不相交子段得到。不能相加分位数。抢占时间也在内。
- `SPAN` 含阶段序号、名称、起止、分配次数和字节、释放次数和字节。build 与 tokens 分列在 call 外。call 包含锁外准备、等待、持锁、解锁、通知与返回前清理。call_other 包含 cleanup_return 与锁外未归属的间隙。持锁内依次匹配旧令牌、按输入做声明及重复预检、版本检查、树等待及预检和提交、树锁释放、移除、覆盖、回调。树持有从等待结束到释放开始。真正的删除在同 ID 夹具中为零，remove 仍遍历退役表。输入数组在声明预检内销毁，树临时键和旧绑定及 claims 在树内检查和提交中销毁，retiring 在 remove 结束时释放，旧目录值与重复键在 overwrite 中释放，pending 容量返回前释放。各段仅给出所含析构时间的上界。减少引用计数未必释放对象。
- 原分析器接受了 2 ns 持锁内的 999 ns 子段、11 ns 调用和错误的同版本字节数。新检查拒绝这些输入。计时起点改用 Option 保留首个零刻度。初版诊断中的旧令牌在闭包内已释放，外层空区间连续 30 次无释放。修正后在同一闭包 join 后包住实际释放，三端各 30 次均为 2,001 次、374,900 字节。正式配对全部使用修正版。旧格式回放显式缺少分段。诊断计数器会为每次分配和释放增加开销，不能把绝对差值套到正常路径。

- DISCOVERY separates construction and encoding. WRITE measures replacement. RACE records observed and committed revisions and the concurrent window. A decimal digit adds 1,000 bytes over 1,000 owned rows. Default lengths were 428,866 or 429,866 bytes, mounted races 437,056. COST records process resource use.
- LOCK records process/thread, ordinal, site, start, request, acquisition, release brackets, revision, inspected rows, commit, blocking proof, controlled pause and end. Confirmed hold stops before unlock. Disjoint child intervals account for intersections with wait and leave a per-sample residual. Scheduling pauses are included. Never sum quantiles.
- SPAN records ordinal, stage, bounds and allocated/freed calls and bytes. Build and old-token cleanup fall outside the call. The call contains preparation, wait, hold, unlock, notification and cleanup. The call_other residual includes cleanup_return and gaps outside the lock. Hold covers exact matching, ordered preflight, revision, mutex wait/check/commit/release, removal, overwrite and callback. Tree hold runs from the end of wait to the beginning of release. The input buffer dies during validation. Temporary keys, replaced bindings and claims fall inside the tree phases. Removal consumes the retiring map even with zero deletions. Overwrite includes old entries and duplicate keys. Pending capacity drops before return. Each interval only bounds included destruction. Decrementing a reference need not free the object.
- The old analyzer accepted a 999 ns child inside a 2 ns hold and 11 ns call, and a wrong response size at a given revision. Both now fail. An optional start records clock tick zero. The first cleanup probe missed actual destruction inside the closure in all 30 observations. The rebuilt probes bracket destruction after joining the reader. Each arm recorded 2,001 frees and 374,900 bytes in all 30 checks before formal pairs. Legacy replays flag missing spans. Allocation-dependent counter overhead limits cross-build inference.

### 原子性与授权 / Atomicity and authority

[受控实验](../../../scripts/resource_discovery_contention.rs)在默认和挂载目录分别强制写者先、扫描先、两次目录读取之间写入，核对真实阻塞和读到的完整版本。逐行验证 ID、顺序、版本、载荷、schema 指纹和 Special 游标，提交后再读新批。三端各跑六种交错和六条退出路径。移除 panic 唤醒的反例超时。空批仍回调，错误无回调或通知，版本耗尽只允许撤回授权，保留目录并按实际变化通知。跨域替换、重复和批末冲突、不同目录、旧 claim 和租约、重复撤回、关闭、过期与两种计数器耗尽覆盖在定向测试内。

千行压测使用空回调。[SearchHandle](../../../src/search/handle.rs) 真实发布是 1→1。原版 office→ddg 验证已准入请求完成。新增同名后端检查旧租约、旧路由和旧发布拒绝，新请求实际落到新后端。一次性副本跳过退役时失败。另测配置冲突回滚与耗尽清空路由。两套夹具不互相外推。

The controller forces writer-first, scan-first and between-read interleavings in both catalogs. Each arm exercises six schedules and six exit paths, checking contention, complete adjacent revisions, row identity/order, payloads, schema fingerprints, the Special cursor and post-commit reads. Disabling panic wakeup caused the negative test to time out. Empty batches publish. Errors do not publish or notify. At exhaustion withdrawal preserves the directory and notifies only on actual revocation. Focused tests cover scope changes, duplicates, late conflicts, foreign registries, stale claims and leases, repeated withdrawal, closure, expiry and both counters.

The thousand-row probe has an empty callback. Real Search publication was 1→1. The original office→ddg case lets admitted calls finish. Same-name counting backends check rejection of prior leases, routes and publications and actual calls to the new backend. Skipping retirement failed the negative test. Separate cases cover conflict rollback and route clearing at exhaustion. Neither fixture predicts the other’s cost.

### 单次退出检查 / Individual exits

下表每端每种情况只调用一次，只用于核验退出顺序和事件覆盖，零纳秒表示在同一时钟刻度内。三端共 18 次均记录了一次注册表解锁。树释放、回调和通知栏是每次调用的命中次数，三端一致。

One invocation per arm and case verifies event coverage and order. Each of the 18 calls recorded exactly one registry unlock. A zero bracket fits within one clock tick. The last three counts are per invocation and agree across arms. These durations are unsuitable for performance comparisons.

| 路径 / Exit | 取得至释放前 / Held ns A · B · C | 解锁括区 / Unlock ns A · B · C | 树释放 / Tree release | 回调 / Callback | 通知 / Notify |
|---|---:|---:|---:|---:|---:|
| duplicate | 147750 · 173459 · 134667 | 42 · 41 · 0 | 0 | 0 | 0 |
| empty | 18708 · 28917 · 18375 | 42 · 41 · 0 | 1 | 1 | 0 |
| tree_error | 20750 · 2291 · 37250 | 42 · 42 · 42 | 1 | 0 | 0 |
| exhausted | 10125 · 958 · 11833 | 42 · 42 · 42 | 0 | 0 | 0 |
| withdraw | 1458 · 10875 · 1208 | 42 · 41 · 42 | 1 | 0 | 1 |
| repeat | 791 · 833 · 667 | 42 · 42 · 0 | 1 | 0 | 0 |

## 验证与审阅 / Verification and review

原版和交付版各由 Cargo 编译一次完整 libtest，再用保存的程序逐条运行[任务过滤器](../prompts/2026-12-12-zahir-replacement-write-lock.md)，避免重复构建。定向通过数 295→299，各忽略 9。Memory 跨树及自定义作用域检查显式启用，均通过。投影示例各 8 项通过。两端各记录 120 行生命周期、210 + 180 行发现、30 + 30 行替换，交付版另有 60 + 60 行并发窗口。B 与 C 定向分别通过 300、299，B 多出一项临时析构检查。交付版补丁预检、Capability 接线审计、5 个控制器测试、13 个 Python 回放测试通过。三个图谱按 Capability、Gateway handlers、Search 分别刷新至 2,578、5,309、694 个节点。

Original and delivery used saved Cargo libtest binaries for the brief’s filters. Focused passes rose from 295 to 299 with nine ignored per side. The explicitly enabled Memory isolation test and all eight projection checks passed on each. Both yielded 120 lifecycle, 390 discovery and 60 replacement records. Delivery added 120 windows. B included one temporary lifetime test beyond C’s 299 focused passes. Patch application, wiring audit, five gate tests and 13 Python tests passed. Three scoped Graphify refreshes covered Capability, Gateway handlers and Search.

两名独立审阅者在原版分别核对计时覆盖和授权语义，发现旧分析器未验证阶段嵌套及跨树令牌碰撞。设计审阅将树阶段耗时归为互斥等待，逐样本残差和新计时均不支持这一判断。方法审阅指出混合吞吐、现代日志覆盖和分配计数开销。已分角色、补反例并分开计时。审阅时尚未开始正式配对，故当时缺少 CSV 及 C 的成功日志。后续所有 16 组均已独立回放并与原 CSV 逐字节相符，C 的预检计数来自同口径 4,002 减去 1,000 个 ID 各两次分配。另用乱序日志重现耗时与版本错配，按样本号对齐后原表不变。见 `78f6821d03`、`red-order.log` 和 `verify-pairs.log`。

Separate reviewers flagged analyzer nesting and cross-tree token collisions on the original. Review suggested mutex contention explained the entire tree stage, contradicted by residuals and direct timing. Method review identified mixed rates, incomplete coverage of modern traces and instrumentation overhead. Split rates, counterexamples and isolated timings address these concerns. The review preceded formal measurements. All 16 CSVs subsequently replayed byte for byte. C’s allocation threshold derives from the same baseline counter less two allocations for each of 1,000 IDs. A reordered log also exposed an incorrect join. Ordering metrics by sample fixed it without changing recorded results.

相对原版，生产 Rust 仅 [ownership.rs](../../../src/capability/ownership.rs) 增 26 行、删 7 行，净增 19。其余 Rust 测试与探针净增 182。五个脚本及诊断补丁合计增 679、删 269，净增 410。交付树与配对 A 的 src 无差异。脚本和文档的后续变更不改变服务器二进制的源码。全部操作留在本地分支 `codex/zahir-replacement-write-lock`，未合并或推送。

Against the starting SHA, production Rust added 26 lines and removed seven in ownership, net +19. Rust tests and probes added a net 182. Five script and diagnostic files added 679 and removed 269, net +410. Delivery and matched A have identical src trees. Later tooling and documentation changes leave server source intact. The branch remains local, unmerged and unpushed.

## 真实服务器 / Live servers

测试构建的原版与交付版服务器 SHA-256 前缀分别为 `cd0401a754de`、`7342df95ed96`。两版均通过授权轮换、设备降权与停用、端口冲突和网络重绑。重放引导凭据和过期票据均返回 401，关闭网络的两个连接均以 1001 关闭，在途 HTTP 均返回 200。私有临时目录中的服务器和飞书 Provider 验签成功，5 个真实子进程测试通过，包括过期就绪、禁用再启用、回退和回收。未更改卷权限，未向飞书公网发送消息。

Both test-profile servers passed authorization rotation, device demotion and deactivation, port conflict and network rebinding. Bootstrap replay and expired tickets returned 401. Disabling network closed both sockets with 1001 and allowed the pending HTTP call to return 200. Both signatures passed in private staging. Five Feishu subprocess cases covered stale readiness, disable/re-enable, fallback and cleanup without volume permission changes or public Feishu delivery.

[客户端](../../../qa/channels/measure_channel_discovery.py)使用本地 WebSocket。0、1、16、128 个禁用的 Webhook 实例分别测命名空间过滤、全量和列表。另用启用的伴随进程测试发送至签名回调到达。原版先单独测一轮，再配对 5 次，顺序为 AF/FA/AF/FA/AF，每项预热 20 次并采样 200 次，每端合计 1,000 个样本。五对内签名回调共 2,200 次，含预热。结果字节取解码结果紧凑 JSON 的中位长度。未同时在服务器中替换千行，因此下表只能用于兼容性和回归观察。A/F 是原版与交付版 p95 之比。

The local WebSocket client configured 0, 1, 16 and 128 inactive Webhook instances for namespace-filtered and full discovery and listing. A separate active companion measured send through signed callback receipt. After one original-only baseline, five alternating pairs used 20 warmups and 200 observations each, 1,000 measured per side and metric. The paired sessions received 2,200 signed callbacks including warmups. Bytes are median compact JSON result lengths. No thousand-row server replacement ran during RPCs. Interpret these as compatibility and regression controls. A/F divides original by delivery p95.

| RPC | 行 / Rows | 结果字节中位 / Bytes | 原版 / Original p50/95/99 µs | 交付 / Final p50/95/99 µs | p95 范围 / Range µs | 胜 / Wins | A/F | >2 ms |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 0/describe_filtered | 0 | 30 | 515.0/563.5/649.2 | 527.6/571.9/593.0 | 546.3–622.1 → 554.3–580.0 | 2 / 5 | 0.98521 | 0 → 0 |
| 0/describe_full | 10 | 16481 | 1531.0/1666.0/1883.8 | 1541.9/1689.3/1890.2 | 1581.6–1723.0 → 1638.2–1720.6 | 2 / 5 | 0.98621 | 7 → 6 |
| 0/channels_list | 0 | 248 | 185.2/214.2/244.3 | 188.6/215.9/263.5 | 209.3–216.5 → 211.9–218.3 | 1 / 5 | 0.99209 | 0 → 0 |
| 1/describe_filtered | 1 | 662 | 561.0/614.0/641.6 | 570.1/616.5/654.7 | 597.4–617.1 → 610.6–621.7 | 1 / 5 | 0.99601 | 0 → 0 |
| 1/describe_full | 11 | 17114 | 1586.2/1781.8/2266.7 | 1590.2/1757.2/1969.5 | 1678.5–1951.0 → 1729.0–1786.1 | 3 / 5 | 1.01399 | 15 → 9 |
| 1/channels_list | 1 | 592 | 206.1/236.8/263.5 | 208.5/239.1/268.1 | 224.4–238.2 → 230.1–245.3 | 2 / 5 | 0.99059 | 0 → 0 |
| 16/describe_filtered | 16 | 10163 | 1064.2/1132.3/1175.0 | 1075.5/1215.1/1450.8 | 1118.1–1143.7 → 1130.6–1404.8 | 0 / 5 | 0.93186 | 0 → 4 |
| 16/describe_full | 26 | 26615 | 2087.1/2308.8/2541.6 | 2114.2/2314.6/2504.5 | 2233.3–2384.5 → 2274.4–2370.8 | 3 / 5 | 0.9975 | 951 → 991 |
| 16/channels_list | 16 | 5775 | 515.4/558.5/585.0 | 512.1/554.0/591.1 | 545.3–567.5 → 546.9–579.7 | 3 / 5 | 1.00805 | 0 → 0 |
| 128/describe_filtered | 128 | 81199 | 4824.7/5208.1/5511.5 | 4849.2/5163.2/5558.4 | 5073.8–5341.4 → 5115.9–5228.0 | 4 / 5 | 1.0087 | 1000 → 1000 |
| 128/describe_full | 138 | 97651 | 6049.6/6576.0/7153.2 | 6020.8/6447.6/6764.5 | 6418.6–6718.7 → 6091.4–6700.3 | 4 / 5 | 1.01992 | 1000 → 1000 |
| 128/channels_list | 128 | 44557 | 2854.2/3038.5/3194.8 | 2843.3/3041.2/3224.0 | 2986.8–3071.0 → 2991.2–3101.2 | 2 / 5 | 0.99911 | 1000 → 1000 |
| send/webhook_send | – | – | 730.0/889.1/1080.8 | 722.9/885.6/1146.0 | 846.1–976.0 → 852.7–912.4 | 2 / 5 | 1.00395 | 4 → 5 |

16 实例过滤查询首轮交付 p95 五对全慢，四次超过 2 ms 的样本都在第 4 对。保留原始数据，待全库结束后仅复测这一规模，仍用相同的三种调用、预热和样本量，反转起始顺序 FA/AF/FA/AF/FA。交付 p95 赢 2/5 对，原版 1,118.3 µs（1,097.3–1,152.3）到交付 1,171.3 µs（1,100.0–1,294.0），p99 从 1,208.7 到 1,318.8 µs，超过 2 ms 从 0 到 5。两次合并结果均偏慢，但逐轮范围重叠，未能隔离来源。保留为风险。见 `rpc16.py`、`rpc16/` 和 `rpc16.csv`。

Filtered discovery at 16 instances lost all five p95 pairs, with four reads over 2 ms in pair four. After the library suite, an additional five pairs repeated the same three calls at 16 instances, reversing the initial order. Delivery won two p95 pairs. Pooled p95 moved from 1,118.3 to 1,171.3 µs, p99 from 1,208.7 to 1,318.8 µs and over-2-ms counts from zero to five. Both series show slower pooled results with overlapping ranges. Attribution remains open.

### 全库对照 / Full library comparison

| libtest · 8 threads · 128 MiB stack | 通过 / Pass | 失败 / Fail | 忽略 / Ignored | 退出 / Exit | 秒 / Seconds |
|---|---:|---:|---:|---:|---:|
| 66ae72f3cf | 21,719 | 73 | 42 | 101 | 774.73 |
| 88cb38c7fb | 21,724 | 72 | 42 | 101 | 786.49 |

`base/failed.txt` 与 `final/failed.txt` 按完整名称比较，新增 0，原有 72 项仍失败。唯一未再次失败的 `providers::model_catalog::discovery::tests::same_scope_failure_keeps_last_good_inventory` 和两版都失败的 `extension::watcher::tests::plugin_data_writes_are_runtime_data_and_manifests_are_not` 均在原版单跑通过。失败数差异不计作修复。测试程序 SHA-256 前缀为 04728457d5bd 和 4a36436b65fe。全库仍为红，验收脚本单独校验两组失败名和采集完整性。

Failure-name comparison found zero additions and 72 shared failures. The model catalog case passed on delivery. Both it and the shared watcher failure passed individually on the original binary. No fix is inferred. Both full suites exited 101. The evidence checks separately validate coverage and failure sets.

独立决策复核确认撤回依据，指出第 8–9、13–14、17–18 行需补成功日志，第 20–23 行需说明符号与版本构成。已在 `decisions.tsv` 追加对应证据。Claude 两条路由均因周额度限制返回 429，改由同厂商独立 GPT-6.3-Astra 会话核对，未完成跨厂商审计。

Independent decision review supported withdrawal, requested stronger success-log pointers and clearer arm labels and revision composition. The trail includes those additions. Both Claude routes returned 429 due to the weekly limit. A separate GPT-6.3-Astra session provided same-vendor review only.

## 复跑与证据 / Replay and evidence

所有相对证据路径以本工作树的 `target/evidence/` 为根。原始二进制、临时导出和未保留的差异只留在这里。原版构建和运行参数在 `base/{env,commands,release-a.command}`，候选导出在 `{a,b,c}-{test,plain,diag}/`，具体 rustc 参数见各目录 `args`。[上轮的轻量入口](2026-12-12-zahir-discovery-lock-contention.md)用 Cargo -vv 的依赖和参数，移除 libtest 驱动，以 cfg(test) 和单线程 Tokio 分别调用同一探针。各配对使用相同入口，优化组 opt-level=3、codegen-units=64，test 关闭调试信息。独立剖析另用未剥离符号的构建。正式计时前完成编译。首次完整 Cargo 程序与轻量入口不合并统计。本地测量清单用 SHA-256 核验，未在生产注册表增加诊断计时。

Evidence paths are relative to this worktree’s `target/evidence/`. The disposable exports, rejected diffs and original binaries remain local. The lightweight entry point reuses locked Cargo -vv dependencies and compiler arguments, invokes the same probes under cfg(test) on current-thread Tokio and replaces the full libtest driver on both sides. Optimized runs use opt-level 3 and 64 codegen units. Test debug info is off. Separate sampling retains symbols. Compilation finished before matched timing. Full Cargo and lightweight results stay separate. The production registry contains no instrumentation.

| 文件 / Paths | 内容 / Coverage |
|---|---|
| `base/`, `final/` | 原版与交付的命令、状态和日志，含全库失败名 / Original and delivery commands, exit codes, logs and failure names |
| `build.py`, `build-arm.command`, `borrow.py`, `retire.py`, `{b,c}.patch`, `drop-test.rs` | 轻量构建、淘汰方案与析构实验 / Local launcher, rejected changes and drop test |
| `{a,b,c}.green-controls`, `clock-green.log`, `red-cancel.log` | 修正后各端受控记录、Cargo 对照与取消反例 / Controlled traces, Cargo control and cancellation mutant |
| `{x}-{series}-{mode}/{i}-{a,b}.log` | x=b/c，series=plain/repeat/test/diag，mode=default/mounted，i 从 1 开始。a 为 A，b 为对应候选 / One-based round, a is control, b is the named candidate |
| `verify-pairs.command`, `decision-gates.log`, `strata.csv`, `tables.md` | 逐字节重放、判定、按版本拆分和报表 / Byte replay, gates, revision strata and tables |
| `regression.command`, `rpc.py`, `rpc-summary.py`, `final/rpc.csv` | 真实进程及逐请求记录。包装器仅给现有客户端的汇总附上原样本 / Live replay and requests. The wrapper adds samples to existing summaries |

已有日志可从本工作树根目录回放，核验脚本只更新自身退出状态。新检出按[任务命令](../prompts/2026-12-12-zahir-replacement-write-lock.md)和下方 Cargo 入口分别编译待比版本，保存各自 Cargo JSON 中的 executable。现有本地导出还可用 `b.patch` 和 `c.patch` 各自重建淘汰版本。诊断副本先应用诊断补丁，再对各自的独立副本运行本地 retire.py 或 borrow.py 并传入副本路径。不要把旧版没有 RACE 的探针用于新采集。

Replay existing logs from this worktree. For fresh runs follow the brief and use each Cargo JSON executable below. The optional archived patches reconstruct the two rejected experiments independently. For each diagnostic export apply the trace first and pass its directory to the corresponding local retire.py or borrow.py script. Use probes with RACE events for new measurements.

```bash
set -eo pipefail
E=$PWD/target/evidence
(cd "$E" && shasum -a 256 -c measurements.sha256 > /dev/null)
bash "$E/verify-pairs.command"
python3 "$E/gates.py" | cmp - "$E/decision-gates.log"
PYTHONPATH=scripts python3 "$E/rpc-summary.py" | cmp - "$E/final/rpc.csv"
```

```bash
export CARGO_PROFILE_TEST_DEBUG=0 RUST_MIN_STACK=33554432 CARGO_PROFILE_RELEASE_CODEGEN_UNITS=64
mkdir -p target
out=$(mktemp -d "$PWD/target/zahir-replay.XXXXXX")
export CARGO_TARGET_DIR="$out/build"
cargo test --locked -p alephcore --lib --no-run --message-format=json > "$out/test.jsonl"
cargo test --locked --release -p alephcore --lib --no-run --message-format=json > "$out/plain.jsonl"
mkdir "$out/diag"
git archive HEAD | tar xf - -C "$out/diag"
(
  cd "$out/diag" || exit 1
  export GIT_CEILING_DIRECTORIES="$out" CARGO_TARGET_DIR="$out/diag/target"
  git apply --check scripts/resource_discovery_trace.patch && git apply scripts/resource_discovery_trace.patch || exit 1
  cargo test --locked -p alephcore --lib -- controlled_discovery --ignored --nocapture --test-threads=1
  cargo test --locked --release -p alephcore --lib --no-run --message-format=json > "$out/diag.jsonl"
)
```

将两份程序分别设为 A 与 X，诊断程序设为 DA 与 DX，未优化程序设为 TA 与 TX。以下用 Bash，每次选择新的输出目录。 / Set A/X to the plain executables, DA/DX to their diagnostic counterparts and TA/TX to unoptimized binaries. Use Bash and a fresh output directory.

```bash
for mode in default mounted; do
  flags=()
  if [ "$mode" = mounted ]; then flags=(--mounted); fi
  for series in plain repeat test diag; do
    script=measure_resource_discovery
    left=$A; right=$X; pairs=5
    case "$series" in
      plain) pairs=20 ;;
      test) left=$TA; right=$TX ;;
      diag) script=analyze_resource_contention; left=$DA; right=$DX ;;
    esac
    root="$out/$series-$mode"
    python3 "scripts/$script.py" "$root" --pairs "$pairs" --binaries "$left" "$right" "${flags[@]}" > "$root.csv"
  done
done
```
