# Windows 验收与集成 / Windows acceptance and integration

[最终集成复验](integration/README.md)覆盖当前主线、Windows 正式管道、配对 Shell、在线模型、两端 Core 清单与计时。Windows `27876dc2f9` 三个分片分别通过 7,818、6,514、7,672 项，逐名去重合计 22,004 通过、44 忽略、0 失败。[核对表](windows-verified.json)的 `integration` 列出相对 21,969 项旧清单的 84 个新增和 5 个移除，包含主线变更与替换旧平台预期。执行器未传旧清单，原始输出为 `Unverified union`。另行按每片二进制 SHA-256、`--list`、`--ignored --list`、逐名结果及退出码核对，[最终逐名结果](windows-names.json.gz)覆盖 22,048 项。未独立编译未分片的同版 Windows 全集。重点 25 项单跑和两种并发度共 [75/75](integration/windows-focus.jsonl)。

[Final integration checks](integration/README.md) cover the enabled Windows pipe, Shell, live model, Core inventories and timing. Three Windows shards passed 7,818, 6,514 and 7,672 tests after deduplication, with 44 ignored and zero failures. The runner had no previous inventory argument. A separate check matched binary hashes, test lists, ignored sets, outcomes and exits for all 22,048 names. The inventory delta includes upstream changes and the replacement Windows expectation. No independent monolithic Windows inventory was built. All 75 focused checks passed.

## 首轮响应时间 / First content

[双会话复测](dual.md)有一批首轮 p95 增加 8.33 ms，95% 区间为 [0.47, 12.44] ms。以下[校准](calibration.json)用同一增量版本的普通 release 和计时版比较，不能证明产品提速。[36 条进程记录](calibration.jsonl.gz)保留第 0 组预热和第 3 组的握手超时。剔除这两组后，AB、BA 各 8 对。每组顺序运行两个会话，每会话八轮。按进程对重采样，首轮各有 16 对，最近秩 p95 即样本最大值。

[Dual-session trials](dual.md) included a batch with first-content p95 up 8.33 ms, 95% interval [0.47, 12.44] ms. The [calibration](calibration.json) compares an ordinary release with an instrumented build of the same incremental version. It establishes no product speedup. The [36 process records](calibration.jsonl.gz) retain handshake failures in warmup group 0 and group 3. Excluding both groups leaves eight AB and eight BA pairs. Each process ran two sequential sessions of eight turns. Bootstrap units were process pairs. With 16 first turns per arm, nearest-rank p95 is the maximum.

|会话 / Session|p50 A → B (ms)|p95 A → B (ms)|Δ p95 95% CI (ms)|AB / BA Δ p95 (ms)|
|---|---:|---:|---:|---:|
|1|136.45 → 124.10|158.54 → 151.41|[−16.72, 3.20]|+1.21 / −16.72|
|2|110.47 → 112.56|133.75 → 713.72|[−7.08, 590.75]|+1.42 / +585.00|

启动中位数 3427.89 → 3493.22 ms，进程峰值内存中位数 100.45 → 100.87 MiB。第二会话最慢样本有 516.501 ms 位于 `admit_run` 内。两个会话顺序执行，无法据此确认锁竞争。256 轮计时未记录 `manifest_parse` 或 `package_wait`。每轮三次定义读取跨越工具注册和可见性过滤，首会话首轮区间并集中位数 8.637 ms。没有证据支持复用同一输入或移动临界区，未引入对应优化。尾延迟仍有不确定性。

Median startup was 3427.89 → 3493.22 ms and median process peak memory was 100.45 → 100.87 MiB. The slowest second session spent 516.501 ms inside `admit_run`. Sequential sessions cannot establish lock contention. No `manifest_parse` or `package_wait` event appeared across 256 timed turns. Three definition reads per turn span registration and visibility filtering. Their median interval union for the first session's first turn was 8.637 ms. The evidence did not justify reuse or moving critical sections. Tail latency remains unresolved.

## 安装权限对照 / Installation permissions

本机 Windows x64 复用[三份固定程序](../2026-12-16-mode-recovery/candidate/windows-control.json)，保持生产信任检查、原断言和超时不变。以下均为首次运行结果。[逐项记录](focus.json)按 `names` 的零基下标对应 `sha256`。每组列出失败下标、断言位置和进程退出码，同一进程的成功用例不计入失败。每组 25 个名称逐一解析，拒绝遗漏、重复、忽略和空输出。

Local Windows x64 used the three pinned executables above with unchanged trust policy, assertions and deadlines. The receipt indexes names and binary hashes from zero. Each schedule lists failed indices, assertion locations and process exits. A failing group does not make its passing members failures. Each schedule checks all 25 names and rejects omissions, duplicates, ignores and empty output.

|环境 / Environment|单项 / Individual|串行 / Serial|四线程 / Four threads|
|---|---:|---:|---:|
|f1 仓库内，指定 Python 与 Git cat / In checkout with explicit tools|2/25|2/25|2/25|
|f2 仅替换叶目录权限 / Change leaf permissions only|2/25|2/25|2/25|
|f3 用户私有父目录，指定路径 / Explicit private parent|15/25|15/25|15/25|
|f4 用户私有父目录，默认路径 / Default private parent|15/25|15/25|15/25|

Python 3.14 在 Windows 以 `0700` 创建目录时加入 `OWNER RIGHTS` 完全控制。Core 逐级校验安装路径，f2 仍在上级 `tmp` 失败。在用户私有 `.worktrees` 下，用同长度的全新子目录和同一份分片 2 程序运行 `provider_install::tests:: terminal_idle_timeout_patches terminal_reload_releases --test-threads=1`。A 在任务目录加入可继承的 `*S-1-3-4:(OI)(CI)(F)`，B 继承私有父目录权限。ABBA 通过数依次为 0、9、9、0。两次 B 均覆盖无效元数据、暂存中断、非可信权限和目录联接拒绝。`abba` 保存每次 `icacls` 输出的 SHA-256 和通过数。未修改共享权限。

Python 3.14 on Windows gives OWNER RIGHTS full control for mode 0700. Core checks the ancestor chain and f2 still failed at the parent `tmp`. The same shard 2 ran the filters above in fresh, equal-length paths under a private `.worktrees` parent. A added the inheritable OWNER RIGHTS grant shown above only to its own directory. B inherited the private parent ACL. ABBA passed 0, 9, 9 and 0 cases. Both B runs covered bad metadata, interrupted staging, untrusted permissions and junction rejection. The receipt records each ACL listing digest and pass count. Shared permissions stayed unchanged.

在独立树根运行 `PYTHONPATH=qa python -B -m mode_round2.windows_focus "$PINNED" "$FRESH"`。默认在用户目录的 `.worktrees` 下新建临时目录。若指定 `ALEPH_QA_TMP_ROOT`，路径必须尚不存在，父级应为当前用户私有目录。

Run the command above from an isolated tree. The default temporary root is newly created under the user's `.worktrees` directory. An explicit `ALEPH_QA_TMP_ROOT` should be a fresh path under an operator-private directory.
