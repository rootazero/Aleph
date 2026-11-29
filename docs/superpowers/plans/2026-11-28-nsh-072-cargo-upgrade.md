# NSH 0.7.2 Cargo Upgrade Implementation Plan

> 已完成的 Cargo 升级记录，提交 `d9ddd1a1e`。当前实施入口是 [S5 接续计划](2026-11-29-nsh-panel-s5-continuation.md)。 / Completed Cargo upgrade, commit `d9ddd1a1e`. Resume from the S5 continuation plan.

**Goal:** Resolve Aleph's NSH Cargo dependencies to version `0.7.2` for the first migration checkpoint.

**Architecture:** Keep the existing desktop host and TSX UI-set dependency boundaries. Update their exact Cargo requirements together and use Cargo to resolve the workspace lockfile without an unrelated workspace-wide refresh.

**Tech Stack:** Cargo, Rust, NSH `0.7.2`.

**Spec:** [Full NSH Panel migration design](../specs/2026-11-28-nsh-panel-full-migration-design.md). The first change covers Cargo version locks. The operator has already installed the matching CLI. CLI and release workflow alignment, runtime compatibility fixes, and all later migration work remain separate from this lockfile change.

## Global Constraints

- Pin directly declared NSH crates to `=0.7.2`. Retain the existing platform feature lists.
- Verify the workspace lock resolves with `--locked`. Keep unrelated versions unless required by the new NSH dependency graph.
- Preserve the existing production and opt-in Panel entry points. Use the local installation only for version verification.

## Review Focus

- A remaining `0.6.0` NSH manifest, or parallel versions in the lock, can make the installed CLI reject the workspace. Assert the manifest and lock versions together.
- Cargo resolution may require version changes outside the `nsh-*` family. Review every other lockfile movement against the resolved dependency graph.
- A successful resolution does not validate source compatibility or packaging. Record any build or release gate that remains at `0.6.0` before proceeding with the next migration package.

### Task 1: Update the Cargo version locks

**Files:** `desktop/nsh-shell/Cargo.toml`, `interfaces/panel/Cargo.toml`, `Cargo.lock`.

**Interfaces:** Consumes the shared workspace and exact NSH Cargo requirements. Produces a single `0.7.2` NSH family in the lock for both `aleph-nsh-shell` and `aleph-panel-ui`.

- [x] Inspect the NSH workspace resolution and run `nsh --version`. The baseline had `0.6.0` in the lock and `0.7.2` in the local CLI.
- [x] Update direct NSH requirements to `=0.7.2` and resolve the matching crate family with Cargo.
- [x] Inspect `Cargo.lock`. All 12 NSH packages resolve to `0.7.2`. The update also moved NSH's `taffy` dependency from `0.15.1` to `0.16.0`.
- [x] Verify locked metadata and run `cargo check --locked -p aleph-nsh-shell -p aleph-panel-ui`.
- [x] Commit the manifests and lockfile as `build(panel): pin NSH Cargo dependencies to 0.7.2`.

The remaining migration order and acceptance gates are defined in the [approved design](../specs/2026-11-28-nsh-panel-full-migration-design.md) and [existing roadmap](2026-11-22-nsh-panel-migration-roadmap.md).
