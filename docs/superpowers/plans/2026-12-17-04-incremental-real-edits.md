# 真实源码增量编译与 RPC 对照实施计划

> 执行者按 superpowers:executing-plans 或 superpowers:subagent-driven-development 逐项执行，用 `- [ ]` 跟踪进度。

**目标**　测出三类 Core 编辑的关键路径与 RPC 抽取的真实开发成本，给出一个可回退试点。

**架构**　Python 驱动器串行管理唯一源码路径和按目标、版本隔离的热缓存。编辑事务和证据解析分别做单元测试，汇总器只读已验证样本。

**技术栈**　Python 3 标准库、Git、Rust/Cargo 1.99.1、hyperfine 2.0.0。

**设计**　[已批准设计](../specs/2026-12-17-incremental-real-edits-design.md)与[任务书](../prompts/2026-12-17-incremental-real-edits.md)随本计划执行。

## 全局约束

- 基线 `be07c3a5549c55fdba25e1c2b68f7079ab6b63f0`，只写 `perf/incremental-real-edits` 独立工作树及本轮外置专用目录。保留原 target、服务、其他工作树与全局配置。
- macOS arm64，8 jobs、dev、incremental 开、禁用 wrapper、`--locked`。固定 Panel 和依赖，记录实际环境。每个配置独立缓存。
- 变体只编译。保持授权、协议、签名、功能和发布配置。代码注释英文，文档中文。只按路径提交，不合并、不推送。

## 重点检查

1. 写入后进程被杀，重启能识别已写入状态并恢复。
2. 外部写入使锚点仍唯一但原件哈希改变，立即停止并保留内容。
3. Cargo 返回成功但只有 fresh 产物，编辑样本作废。
4. 版本切换使调用端样本意外重编客户端，保留无效证据。
5. 续跑缺失配对的一侧，不能错配相邻轮次或覆盖可信样本。

## 任务一　建立编辑清单与恢复事务

创建 `qa/incremental_edits/edits.py`、`qa/incremental_edits/test_edits.py`。提供 `variants(source: bytes, spec: dict) -> tuple[bytes, bytes]`、`restore(root: Path, journal: Path) -> None`，清单与切换共用同一哈希校验路径。

- [ ] 写测试 `test_unique`、`test_interrupted`、`test_foreign`，在临时目录模拟重复锚点、进程退出和第三方改写。

```python
with self.assertRaises(ValueError): variants(b'xx', duplicate_spec)
restore(root, journal)
self.assertEqual(path.read_bytes(), original)
restore(root, journal)
with self.assertRaises(ValueError): variants(original + b'!', spec)
with self.assertRaises(ValueError): restore(foreign_root, foreign_journal)
self.assertEqual(foreign_path.read_bytes(), foreign_bytes)
```

- [ ] 运行 `python3 -B -m unittest discover -s qa/incremental_edits`，确认缺少 edits 模块导致失败。
- [ ] 审计设计表中八处函数的 cfg、调用方和文本用途。写入固定 SHA-256、唯一原串和两个等长变体。追踪 `PanelRefusal::stage`，影响外部行为时选同模块诊断。单独验证 `connection.rs` 两个 Git blob 和生产差异。
- [ ] 实现先写日志后原子替换，记录原件及允许的前后哈希，恢复前先校验所有路径。禁止越界和符号链接。用临时工作树夹具验证恢复两次幂等。
- [ ] 重跑上述测试至通过，逐文件审查后提交 `test: 覆盖真实编辑与中断恢复`。

## 任务二　验证样本并计算配对统计

创建 `qa/incremental_edits/evidence.py`、`qa/incremental_edits/test_evidence.py`。提供 `validate(lines: list[str], status: int, expected: set) -> set`、`stats(seconds: list[float]) -> dict`、`pairs(rows: list[dict]) -> list[float]`。

- [ ] 写 `test_fresh`、`test_propagation`、`test_pair_keys`、`test_outlier`。构造含成功结束事件的 Cargo JSON，覆盖重复产物、锁等待、失败和截断。

```python
self.assertEqual(validate(fresh, 0, set()), set())
with self.assertRaises(ValueError): validate(fresh, 0, caller)
with self.assertRaises(ValueError): validate(with_client, 0, caller)
with self.assertRaises(ValueError): validate(fresh, 1, set())
with self.assertRaises(ValueError): pairs(mismatched_rounds)
self.assertEqual(pairs(reversed_input), [0.25])  # 1.25 - 1.00
self.assertEqual(stats([1,2,3,4,5,6,20])['iqr'], 3)
self.assertEqual(stats([1,2,3,4,5,6,20])['median'], 4)
```

- [ ] 运行任务一测试命令，确认新增测试因缺少 evidence 失败。
- [ ] 解析成功结束事件，以包 ID、target、kind 去重并精确比对。配对键含目标、场景、顺序、轮号及编辑方向。按含端点四分位数计算 IQR，标记 1.5 IQR 之外的值并保留全部有效样本。
- [ ] 测试通过后提交 `test: 验证重编集合与配对统计`。

## 任务三　串行驱动预热、计时与续跑

创建 `qa/incremental_edits/run.py`、`qa/incremental_edits/test_run.py`、`qa/incremental_edits/README.md`。调用前两项接口，提供 `schedule() -> list[dict]`、`pending(schedule: list[dict], archive: Path) -> list[dict]`。命令入口 `python3 -B qa/incremental_edits/run.py run "$RUN"`，同路径续跑，`recover` 仅恢复，`summarize` 只读归档并输出 JSON。

- [ ] 先写 `test_resume`、`test_order`、`test_invalid_archive`，执行测试确认缺少 run 模块。

```python
self.assertEqual(pending([old,new], old_saved), [new])
self.assertEqual(pending([old,new], both_saved), [])
with self.assertRaises(ValueError): pending([old,new], changed_manifest)
self.assertEqual([r['version'] for r in reverse_pair], ['new','old'])
```

- [ ] 实现独占锁、目录归属和干净基线检查。用环境、源码、脚本和资源摘要绑定归档，校验原始文件及其摘要后跳过已完成样本。标记跨中断配对。失败尝试另存。
- [ ] 按设计表配置 2 个 Core 目标和 3 个 RPC 目标各两版，共 8 种配置。每种空跑 7 次，6 个 Core 编辑组和 1 个纯壳组各 7 次，6 个 RPC 场景各 2 种顺序 × 7 对 × 2 版，共 273 个正式样本。纯壳复用新版 NSH 配置。
- [ ] 在临时夹具用 `hyperfine --warmup 1 --runs 1 --prepare ... --conclude ... --export-json ...` 核实两个钩子各执行两次。奇数轮 A→B→A，偶数轮反向。版本切换后先构建至全 fresh。分离预热和正式 JSON，只计 Cargo 命令和重定向。
- [ ] 校验退出码、stderr、产物、变体哈希与样本次数。记录实际命令、绝对路径、时序和耗时。每组另存 timings、正反向依赖树。用夹具中断后续跑，检查已保存文件哈希不变。
- [ ] 跑全套工具自测至通过，记录环境准备、复现和恢复命令，提交 `perf: 添加真实源码增量编译驱动器`。

## 任务四　实测、恢复与决策

生成 `qa/incremental_edits/summary.json`，追加 `report.md`。消费任务三的归档，不提交原始大日志。

- [ ] 以 `RUN=$(mktemp -d ../aleph-real-edits.XXXXXXXX)` 创建专用目录并记录绝对路径。核对磁盘、子模块、OS、编译器、链接器、依赖、Panel 和 Git 元数据。按设计复制依赖种子及 Panel，设置隔离环境。
- [ ] 运行任务三命令。预实验用 dep-info、产物文本和实际目标确认编辑有效，保留首次与重复编辑结果。先核验空跑和单对样本，再完成矩阵。恢复后核对全部原件和 Git 差异。
- [ ] 汇总并核对 273 个有效样本和 84 个 RPC 对。按基线最近 200 个相关非合并提交统计文件、模块和共改频率，分母路径按设计。核实正反序各至少 6/7 同向及热空跑噪声条件，单独分析编辑组离散度。
- [ ] 按任务表输出中位数、差、百分比、倍数、目标、样本、IQR、异常和重测原因。用 timings 说明关键路径。保留前八节字节不变。只选一个试点，给出前后依赖图、接口、调用方、验证、回退和维持现状条件。
- [ ] 在恢复后的候选源码运行工具自测及以下命令，逐项记录退出状态，补齐路由要求的相关检查。

```bash
bash qa/nsh_s2_shell/test_nsh_dev_fast.sh
cargo test --locked -p aleph-framing -p aleph-protocol -p aleph-sandbox-provider-ipc -p aleph-client
cargo check --locked -p aleph-cli -p aleph-tui -p aleph-nsh-shell --features aleph-nsh-shell/tsx-panel
git diff --check
```

- [ ] 逐文件审阅 `git diff be07c3a554 --stat` 和待提交内容，仅按路径提交 `docs: 记录真实增量编译证据与试点建议`。核实工作树干净，交付分支、提交、证据路径、平台范围和限制。
