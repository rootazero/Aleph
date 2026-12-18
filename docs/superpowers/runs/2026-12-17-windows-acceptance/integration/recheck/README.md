# 12 月 18 日复验 / December 18 recheck

候选 `fe3c8347285e7e5c7a2b5288fe569e928d7f94a2`，Git 树 `73b855310fb11ff070034b472b077c4b0051c673`。以下结果覆盖恢复主线监听实现后的源码。This tree includes the restored production listeners.

## Debian-test

[回执](debian.json)和[逐项结果](debian.tsv.gz)来自同一份未分片 `alephcore --lib`。核对暂存树与工作区后按锁文件离线构建，单任务、无增量、无测试调试信息。直接列出全集和忽略集，均与 ci620 逐字节相同。串行执行 22,325 通过，46 忽略，无失败、无过滤，退出 0。`qa/sandbox/paired_panel_linux.sh` 正反各 33 项，固定消费者 3 项全部通过。24 GiB 临时交换文件已关闭并删除。

The single test executable matched the prior full and ignored inventories. All 22,325 runnable cases passed, with 46 ignored. Both Shell orders and three fixed consumer runs passed. The TSV contains the sorted name and outcome separated by a tab. Its uncompressed digest is in the receipt. Temporary swap was removed.

## Windows

在同一台本机 x64 MSVC 环境使用 `cargo test --offline --locked -p alephcore --lib --no-run`，单任务、前后端各一线程。首次采用仓库 `limit.rs` 的 512 个代码生成单元，再试 1024 个并加入 `-Zmir-strip-debuginfo=all-locals -Zhint-mostly-unused=yes -Ztime-passes`。分别无法分配 169869328 和 66576 字节，均退出 101。未生成独立清单，保留[原三分片结果](../README.md)。

[远端快照](rdp.json)使用 `qa/sandbox/windows_rdp_preflight.py` 并将机器专属的 `KNOWN_HOSTS` 指向本机原可信文件。Windows-test 的 SSH 正常，目标账户仅有活动 console 1，协议 0。未取得协议 2，未执行 RDP 前台验收。

Both unsharded MSVC attempts exhausted memory before a test binary was available. Only the prior three-shard evidence stands. Strict SSH succeeded, but WTS reported console protocol 0 throughout the sampled sessions. Interactive RDP remains unverified.

## 线上 / Live

[逐项结果](live.json)和[进程索引](live-index.jsonl)使用同一候选调试版 Gateway、同一 Pi CLI 和 `magpie/remote-magpie/codex/gpt-6.3-astra`，按 `mode_round2.live_pairs --live` 交替 16 对。A 为 `9b4680d629` 桥接，B 为候选桥接。06-A 握手超时，31/32 进程退出 0。A 原始标签 45/45 正确，最终 43/45 正确，2 次超时。B 原始标签 46/46 正确，最终 43/48 正确，6 次超时。6 次可见的首增量均已晚于 5 秒。04-B 的 Code、Work 在派发后 9.345、9.264 秒记录 `invalid_reply failure ValueError`，随后写回失败，未取得有效标签。未放宽期限，无法证明质量等价。

The original and candidate bridges shared the pinned server and CLI. One control handshake failed. Six of eight timeouts had a first delta past the deadline. Two candidate requests logged a ValueError before the write failed. Correct raw labels exclude those missing observations. Final selections were correct in 43/45 and 43/48 eligible requests. Equivalence remains unproven.

## 双会话 / Dual session

`9b4680d629` 对最终版的初次运行中，01-candidate 握手超时，含预热在内其余 16 对的 256 轮 schema 摘要均不同，原校验拒绝配对。改用集成基准 `83464d9b95`，两边均以 `cargo build --offline --locked --release -p alephcore --bin aleph-server` 串行构建，复制并校验程序。`python -B -m mode_round2.run CONTROL CANDIDATE OUT --sessions 2 --start 0 --pairs 17`，每个进程依次执行两个会话，各八轮。第一组预热。第二批第 4 组对照计时数异常，第 12 组双方握手超时，保留失败并用 `--start 17 --pairs 2` 补齐。仅统计首个会话第一轮，按进程对重采样一万次。

[样本及分层结果](dual.json)每个统计数组依次为对照与候选 p95、p50 差、p95 差、p95 差的 95% 区间上下界。时间单位毫秒，内存单位 MiB。第一批 8 AB、8 BA，p95 164.73 → 184.51，差 +19.78 [−18.13, 30.97]。第二批 9 AB、7 BA，158.08 → 153.47，差 −4.61 [−14.27, 1.95]。第二批策略到路由的 p95 增加 1.819 [0.845, 2.716]，第一批未复现。没有稳定改善证据。

The startup comparison failed schema matching. The two valid batches instead compare the integration base against the candidate. Each has 16 usable pairs after warmup and exclusions. Batch two retained two failed groups and added two pairs. Arrays give control and candidate p95, median and p95 differences, and the bounds of the paired bootstrap 95% interval for the p95 difference. Both primary intervals include zero. These sequential sessions do not measure simultaneous contention.
