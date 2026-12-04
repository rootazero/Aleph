# Computer Use Implementation Plan / 实施计划

> Follow the approved scope in [the design](../specs/2026-12-04-computer-use-batch-and-linux-role-design.md). Independent review uses a clean reviewer context. / 按设计范围实施，使用独立上下文审阅。

**Goal / 目标** — Report what a batch actually did and reduce the cost of Linux role queries. / 准确报告批处理执行结果，减少 Linux 角色查询开销。

**Architecture / 架构** — Keep admission, approval, and effect evidence in the Rust Core desktop Capability. Select and enrich AT-SPI nodes in the Linux limb. Desktop and Gateway Web continue to share NSH. / Rust Core 桌面 Capability 持有准入、授权和效果证据。Linux limb 负责 AT-SPI 节点选取和填充。桌面和 Gateway Web 共用 NSH。

## 1. 批处理回执 / Batch receipts

- [x] Extend the production `DesktopTool::call` fixture in `src/builtin_tools/desktop/tests.rs`. Verify that preceding reads count as zero deliveries, subsequent steps report `not_started`, and an unknown first native action retains its error code with one submission. / 在生产调用入口夹具中验证读取贡献零次交付、尾部未开始、首个原生动作结果未知且只提交一次。
- [x] Change `DesktopTool::execute_batch(&self, args: &DesktopArgs) -> DesktopOutput` in `src/builtin_tools/desktop/mod.rs` to accumulate success, delivery evidence, and stop state from each `DesktopOutput` before writing its row. Preserve index, success, data, message, and the Escape marker. Carry leaf errors as failed rows and preserve prior outcomes. / 从每个原有输出折叠成功、交付和停止状态，保留已有行字段及 Escape 标记，将子动作错误保存在对应行。
- [x] Cover a successful reference write with `observe` in the existing native-reference fixture. Check scoped `post_state`, verified grade, and no observation for uncertain delivery. / 用原有引用夹具验证目标限定的 `post_state` 与效果分级，并验证未知交付不触发观察。
- [x] Run `cargo test --locked -p alephcore --lib builtin_tools::desktop:: -- --test-threads=2` against the production entry points. / 通过 Core 单元测试验证生产入口。

## 2. Linux 角色查询 / Linux role queries

- [x] In `desktop/linux/src/ax/walk.rs`, extract the existing cached selection and budget charge for reuse by both `tree` and a flat role query. Reuse normalized role mapping and bounded `enrich`, traversing child indexes in document order. / 提取缓存选择与计数供树查询和角色查询复用，按文档顺序遍历，沿用角色映射与有界并发填充。
- [x] Wire `LinuxAccessibility::query_by_role` in `desktop/linux/src/ax/mod.rs` to the resulting `Walk::by_role` method. Preserve the serial fallback and remove the cloning `flatten` helper. / 接入新遍历入口，保留串行回退并清除克隆整棵子树的逻辑。
- [x] Test order across role matches at different depths and budget truncation. Run Linux limb and provider suites. Collect alternating, optimized before and after samples with the same GTK fixture, checking the result count, order, traversal count, PID and truncation on every run. Count native calls separately. / 验证跨深度顺序和预算截断，运行 Linux limb 与提供者测试，在同一 GTK 夹具采集交替的优化构建样本，并分别统计 native 调用。

## 3. 交付 / Delivery

- [x] Record pinned source comparisons, real timing and request counts, and a scoped source census. Update `docs/reference/FEATURE_LOCATOR.md` and `docs/reference/DESKTOP_SHELL.md` with current NSH and Computer Use entry points. / 记录固定版本的源码对比、实测数据和代码计数，补正当前 NSH 与 Computer Use 入口文档。
- [x] Review the Core and Linux diff and correct verification issues. The independent reviewer run aborted, and the implementing agent completed the source review. / 核对 Core 与 Linux 变更并修正验证问题。独立审阅运行中止，由实施者完成源码核对。
- [x] Commit the verified change on `refactor/computer-use`. / 在隔离分支提交已核验的变更。
