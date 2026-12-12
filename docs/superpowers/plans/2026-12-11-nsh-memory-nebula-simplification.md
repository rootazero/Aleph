# NSH 记忆星云实施计划 / NSH Memory Nebula Implementation Plan

> **For agentic workers** Use superpowers:executing-plans to implement and verify each task. Track the steps with the checkboxes below.

**目标 / Goal** 让星云沿用共享 NSH Panel 的记忆读写路径，减少固定视角下的几何计算和画布调用。 / Keep the shared Panel’s memory workflows and reduce geometry work and Canvas commands at a fixed camera.

**架构 / Architecture** Core 保管授权、精确地址和写入。Rust 生成确定性场景，Panel 在视口状态变化时计算几何，动效只改变亮度。 / Core owns access, exact addresses, and writes. Rust builds the deterministic scene. The Panel derives geometry from viewport state and animates luminance.

**设计 / Spec** [NSH Memory Nebula simplification](../specs/2026-12-11-nsh-memory-nebula-simplification-design.md)

## 约束 / Constraints

- 在 `.worktrees/memory-nebula-nsh` 提交。只参考 graphify、CodeGraphyV3 和 JSON Canvas 1.0，沿用 NSH 与现有 Capability。 / Commit in the isolated worktree. Use the three reviewed references, existing NSH and the same Capability.
- 保留 100 点总览和 500 点精确一跳聚焦、3D 相机及现有动效暂停条件。 / Keep the 100-note overview, exact 500-note one-hop focus, 3D camera, and existing motion suspension rules.

## 复核重点 / Review focus

- 同路径、不同分区及过期的 detail/search 请求必须保留精确地址。 / Keep exact addresses through same-path notes and delayed detail or search responses.
- 关闭详情或切换分区后，旧聚焦请求不能重新应用。 / Discard a pending focus after dismissal or partition change.
- 目标端裁到视口之外时避免画出虚假的方向箭头。 / Suppress arrowheads clipped away from their destination.
- 离屏、减弱动效、交互中和卸载时暂停，固定相机的微光共享几何。 / Pause through lifecycle, reduced motion, interaction, and unmount. Reuse geometry in stationary shimmer frames.
- 稠密图保持关系预算、选中邻域和可拾取视口。 / Keep the edge budget, selected neighborhood and picking in dense scenes.

## 1. 验证连线并固化基线 / Verify wiring and capture the baseline

- [x] 保存未修改的 Web 包及 `nsh test interfaces/panel --filter Nebula` 日志。 / Preserve the original Web package and passing Panel Nebula log.
- [x] 用 `qa/nsh_s2_shell/run.py` 对同一 Core 收集基线。 / Replay the baseline with the same Core used for the candidate.
- [x] 给 `interfaces/panel/App.test.tsx` 的过期聚焦覆盖补上关闭详情断言。检查 `MemoryNebula.tsx` 的请求所有权和精确地址。 / Pin pending focus dismissal in the Panel tests and verify request ownership and exact addresses in `MemoryNebula.tsx`.

## 2. 收敛视口和绘制 / Simplify the viewport and painting

- [x] 在 `nebulaViewport.test.mjs` 固定几何缓存命中、选中有向关系、相似关系、裁掉目标和批量绘制。运行 `node --test interfaces/panel/modules/nebulaViewport.test.mjs` 观察新断言失败。 / Specify geometry cache reuse, selected direction, similarity, clipped destinations, and batched strokes. Observe the new assertions fail.
- [x] 在 `nebulaViewport.ts` 用 `createViewportFrame()` 提供当帧 `points`、可见节点序和按样式分组的 `edges`，以投影和视口输入为缓存键。在 `NebulaCanvas.tsx` 复用这份几何做拾取和绘制。删掉漂移、逐边独立描边和成组晕光。 / Add `createViewportFrame()` with projected points, visible draw order and styled edge groups. Reuse the frame for picking and painting. Remove positional drift, individual edge strokes, and halo passes.
- [x] 通过视口单测、`nsh check interfaces/panel` 和 Windows 独立画布测试。 / Pass viewport tests, the NSH check and the Windows Canvas fixture.

## 3. 回放、计量和提交 / Replay, measure and commit

- [x] 运行新版 NSH 星云测试和真实 Gateway normal/dense/off 回放，记录配对绘制、动效暂停、布局和视口 CPU。 / Run the candidate NSH tests and real Gateway scenarios. Collect paired drawing, motion, layout and viewport CPU data.
- [x] 分开统计产品、测试和文档的物理行。校正 `FEATURE_LOCATOR.md` 与 `MEMORY_SYSTEM.md`，保存可复跑的实测记录。 / Count product, test, and documentation lines separately. Refresh both references and record reproduction details.
- [x] 校验分支、范围、链接和 `git diff --check`，提交已验证的改动。 / Check the branch, scope, links and diff, then commit the verified change.
