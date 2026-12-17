# 分阶段复测 / Staged trials

[Release 性能与原始样本 / Release benchmarks](release.md) · [Debian Rust 与缓存代价 / Debian Rust and cache costs](rust.md) · [Windows 全量记录 / Windows Core results](candidate/windows-full.json)

## Windows Core 全量分片 / All Windows Core shards

|版本 / Revision|去重 / Unique|通过 / Passed|失败 / Failed|忽略 / Ignored|
|---|---:|---:|---:|---:|
|`9b4680d629`|21,958|21,860|54|44|
|`72911502b6`|21,968|21,899|25|44|

本地 x64 MSVC，三个分片按名称去重。候选多 10 项，无缺失，忽略集一致。25 个失败都在启动版重现。历史 31 项已通过。全量输出中两项终端测试又打印了子进程的同名失败，按外层输出和汇总各计一次。首轮缺少默认 Wasmtime 缓存配置，插件发布屏障未到达，停止该次运行。Extism 1.41 使用空 `EXTISM_CACHE_CONFIG` 显式禁用测试缓存，两个用例通过后两版从头重跑。未修改产品配置。

Local x64 MSVC used three shards per version. The candidate added ten names, removed none and retained the ignored set. All 25 failures reproduced at startup. The historical 31 passed. Two child failures also appeared in parent diagnostics. Each counts once against the outer summary. An earlier run stalled before plugin publication when Wasmtime could not discover a cache configuration. Both fixtures passed with Extism 1.41 caching disabled for tests, then both versions ran from scratch.

[一线程和四线程复测](candidate/windows-full.json)使用单独临时目录，显式设置 Python、Git usr/bin 和工具链路径。`typed_calls_drive_one_receiver_until_eof` 和 `test_spawn_and_drop_kills_child` 均恢复。再加[临时 Git 标记](candidate/windows-control.json)未消除其余 23 项。7 项 Provider 安装测试涉及权限和可信祖先，私有叶目录仍被上级目录权限阻断。2 项终端配置未得到预期重载结果，1 项目录确认出现 Windows 共享冲突。剩余 13 项涉及项目根、目录切换、技能路径和工作树，含 `/B` 绝对路径假设。没有改共享权限、放宽检查或将上述失败计为通过。

[One- and four-thread reruns](candidate/windows-full.json) supplied isolated temporary paths, Python, Git usr/bin and toolchain paths. The dialogue and cat fixtures recovered. A [Git marker control](candidate/windows-control.json) left the other 23 failures. Seven provider tests exercise installation trust, with ancestor permissions still blocking a private leaf. Two terminal configuration cases failed reload expectations. Directory confirmation hit a sharing violation. The remaining 13 involve project roots, directory switches, skills and worktrees, including the `/B` absolute path assumption. Shared permissions and production checks were unchanged.

在两个独立且干净的 Windows 工作树依次运行，第二版 `run` 追加第一版输出目录。需安装 tree-sitter 0.25.2 和 tree-sitter-rust 0.24.2。使用当前 QA 脚本的绝对路径。 / Run sequentially in clean disposable worktrees with the parser versions above. Pass the first output directory as an additional `run` argument for the second checkout. Point `QA` at this revision’s absolute `qa/mode_round2` directory.

```bash
export CORE_SHARDS=3 CARGO_BUILD_JOBS=1 CARGO_INCREMENTAL=0 RUST_MIN_STACK=134217728
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
mkdir "$OUT"
rustc --edition=2021 "$QA/limit.rs" -o "$OUT/limit.exe"
export RUSTC_WRAPPER="$OUT/limit.exe" CARGO_TARGET_DIR="$TARGET"
python -B "$QA/core_shards.py" scan "$OUT/table.json"
python -B "$QA/core_shards.py" build "$OUT" "$OUT/table.json"
python -B "$QA/core_shards.py" run "$OUT" ${PREVIOUS:+"$PREVIOUS"}
```

[11 个历史节点](history.md) · [真实网络](live.md) · [Debian 传输与恢复](debian.md) · [双客户端、中断与定时任务](candidate/flows.json)

[Historical revisions](history.md) · [Online trials](live.md) · [Debian transport and recovery](debian.md) · [Concurrent clients, interrupts and cron](candidate/flows.json)

启动版与候选版在 Debian-test 各运行一次 Desktop + Web 和双 Web。每组有 3 对 Auto 与 4 对执行请求重叠，两版的上文和 10 项执行模式一致。两种连接上的取消均无执行，分类超时后各执行一次。定时任务首次外层 240 秒限制使两版都在第四次触发前后退出 124。去掉外层限制，保留每次 90 秒的原断言，均按 Chat、Work、Design、Chat 执行，分类调用为零。

Both binaries ran Desktop + Web and two Web clients on Debian-test. Each run overlapped three Auto pairs and four execution pairs. Previous user context and all ten execution modes matched. Cancellation triggered no execution and timeout triggered one on each transport. An external 240-second limit interrupted both cron runs after three observations. With the original 90-second assertion per firing and no outer cutoff, both returned Chat, Work, Design and Chat without classification.

```bash
python3 -B qa/auto_mode_dual.py "$SERVER" "$OUT/dual"
python3 -B qa/auto_mode_dual.py "$SERVER" "$OUT/web-dual" --web
python3 -B qa/auto_mode_gateway.py "$SERVER" "$OUT/interrupt" --interrupts
python3 -B qa/auto_mode_gateway.py "$SERVER" "$OUT/web-interrupt" --web --interrupts
python3 -B qa/mode_profiles_cron.py "$SERVER" "$OUT/cron"
```

固定启动版本 `9b4680d629501444657f6cbc3a170be1f0bda725`。[设计](../../specs/2026-12-16-mode-timeouts-and-recovery-design.md) · [线上记录](live.md) · [Auto 分段对照](startup/auto-gap.md) · [Shell 时序](startup/shell-gap.md) · [Windows 归因](startup/rust-gap.md) · [Debian 复现](startup/rust-startup.md)

The startup commit above is the control. The linked notes separate historical evidence, observations on that commit and subsequent experiments. Results below apply only to the binaries identified here.

## 快照复验与代码量 / Snapshot checks and size

插件清单复验对已读取的文件检查长度和 SHA-256，项目包仍受目录边界约束。`verification_reads` 单列复验读取。Linux 和 macOS 的 SSH 配置解析在固定文件时保留有界字节，并复验解析实际使用的目录项名称。两项修复都增加了读取成本。

Manifest verification checks length and SHA-256 for the files read, retaining project confinement. `verification_reads` counts rechecks separately. On Linux and macOS, SSH configuration resolution retains bounded bytes when pinning files and rechecks the directory names used for expansion. Both checks add reads.

[代码量](candidate/sizes20.json)采用相同的 tree-sitter 0.25.2 和 tree-sitter-rust 0.24.2。20 个内容变化文件中含测试文件，计数排除测试代码。三种口径均未减半。 / [Size measurements](candidate/sizes20.json) use the same parser versions. The 20 changed files include test files. The counts exclude test code. No set met the 50% reduction target.

|生产行 / Production lines|`9b4680d629`|`72911502b6`|变化 / Delta|
|---|---:|---:|---:|
|变化文件 / Changed files|9,384|9,665|+281|
|固定 57 文件 / Fixed 57 files|26,035|26,035|0|
|Core + protocol|574,131|574,412|+281|

```bash
python -B qa/mode_profiles_size.py 9b4680d629 72911502b6
PYTHONPATH=qa python3 -B -m mode_round2.manifest_pairs "$BEFORE_TEST" "$AFTER_TEST" "$FRESH_OUTPUT"
```

## Windows 历史对照 / Windows historical controls

使用[原始失败清单](startup/windows.inventory.json)固定 31 个名称。内存受限时只保留相关模块的测试，生产代码不变。逐项单独启动，复跑原两组，最后以一线程、四线程各跑全集。每份 JSONL 包含 35 次进程结果，检查实际选中名称、汇总及退出状态。此表不能推断整个工作区的通过率。

The same 31 names were selected from focused test binaries after the unfiltered compiler ran out of memory. Each file holds 31 fresh processes, two historical groups and two complete runs of this selection. Exact membership, totals and exits were checked. These are failure counts within that selection only.

|版本 / Revision|单例失败 / Single|串行失败 / Serial|并发失败 / Parallel|测试程序 SHA-256 / Test binary|
|---|---:|---:|---:|---|
|[dc13659a00](startup/windows-dc13659a00.jsonl)|31|31|31|`bed86d09ac8c758eba12eaf75cbd8397370a3d781310c6f39ff8aecb39f4e2e7`|
|[06640928c1](startup/windows-06640928c1.jsonl)|31|31|31|`8ef8f5d9907ad43cdf964452b79e03eae79b2228ba81ee8cf83f1b5d58db2125`|
|[9b4680d629](startup/windows-focus.jsonl)|29|29|29|`8c4dc04ba8d73a6023811613e551f3cb1f25e8d2ab74c78b976aac2e62fa8929`|
|[729e45659a](candidate/windows-focus.jsonl)|0|0|0|`582c0c8c26d9be82225b6ac9ca5336789264d8339f129e8b5ab16f0bcc84ab28`|

启动版本已通过无项目技能、仅全局技能两项。请勿将它们算作本轮修复。Windows Local 仍受平台准入限制。 / The two project skill tests already pass at startup, with no project skills and with only global skills. Neither counts as a candidate fix. Windows Local remains gated.

## 配对 Shell / Paired Shell

独立审查修复后的 Panel 测试程序 `d9add029787adb29dde3409c4d47995b230a4f06dda4ef30feeed43e1a16cec7` 复用启动版 Provider 时 66/66。另从候选构建清单选取非测试 Provider，验证安装文件 SHA-256 与启动版相同，使用候选服务器在独立安装目录[复跑 66/66](candidate/panel6.txt)。Provider 单测 108 通过，进程测试 11 通过、4 忽略。两组矩阵有时间重叠，不计作独立性能样本。

The reviewed Panel test binary passed all 66 cases with the startup provider. A separate installation selected the non-test provider from candidate build artifacts, verified the same SHA-256 and passed [66/66](candidate/panel6.txt) with the candidate server. Provider unit tests passed 108, process tests passed 11 with four ignored. The matrices overlapped in time and do not constitute independent performance samples.

[首轮数据](candidate/trial4a.jsonl)和[复测](candidate/trial4bc.jsonl)中的常规矩阵复用启动版 Provider `57d40c9df66d8c0f4854bd5d15c124cbdf554970a203fd86366f62d0ed91c482`。每个方向包含正常路径、16 种输入变更及其 EOF 变体。每次都验证被忽略测试的实际名称和通过数。 / These compatibility runs used the startup provider. Each order contains one normal run and 16 mutations with both write and EOF. Each run required the exact ignored test and one pass.

|构建 / Build|正序 / Forward|逆序 / Reverse|Panel 测试程序 SHA-256 / Panel test binary|
|---|---:|---:|---|
|retire4a|33/33|33/33|`d64c724026120c95a17c77dda5f1831b9f2440ae12aedfe755b8961d14724544`|
|retire4b|33/33|33/33|`a975c601a11c838ddec6cc1e9a6dc12a03e788f070d58084a66bed13eb2036ab`|
|retire4c|33/33|33/33|`e962b1ab8429aa18ee35bab4475cff2dd56f3ba621a4a96a9e0a935c722a49c1`|

4a 另跑带观察器的 33 项均通过，但独立脚本复跑仅 65/66。`forward-eof-stop` 观察到 `Busy`，期望 `Stale`。持锁重现后，已取消的写入在锁冲突时也返回 `Stale`。缺失 `InputClosed` 确认的三次故障注入均观察到拒绝、FIFO 挂断、子进程退出、等待超时及无进程残留。三次关闭失联 Provider 均报 `BrokenPipe`，进程退出 101，保留为失败。4b 与 4c 的完整 Core 测试编译均被 OOM 终止，未计为运行。

All 33 observer cases passed on 4a. A separate repetition exposed `Busy` instead of `Stale` during EOF stop. A held-lock test reproduced this and now checks cancellation precedence. Three missing-ack injections observed denial, FIFO hangup, process exit, an unknown outcome and an empty group. All three still failed teardown with `BrokenPipe` and exit 101. The 4b and 4c full Core builds were killed by the OOM killer before tests ran.

在 Debian 使用真实非特权 UID、委派的用户 cgroup 和可信的独立安装目录。两个输出目录均须不存在。 / Use the real non-root Debian account, delegated user cgroups, a private trusted installation and fresh output directories.

```bash
bash qa/sandbox/paired_panel_linux.sh --core "$STAGED_SERVER" "$CORE_TEST" "$NEW_CORE_OUT"
bash qa/sandbox/paired_panel_linux.sh "$STAGED_SERVER" "$PANEL_TEST" "$NEW_PANEL_OUT"
```
