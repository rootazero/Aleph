# Leptos Panel 退役归档 / Leptos Panel retirement archive

本目录保存退役源文件和删除所涉及的混合文件原件。追踪进 Git 的 Leptos dist 属于构建产物，不再打包，只在清单中保留 Git 来源记录。表单中的 `revision` 是完整提交 ID。归档工具从该提交的树和 blob 取原始字节，保留仓库相对路径和 Git 文件模式。清单分别记录删除文件和修改前的副本。已签名的产品回退整包见 S6 回执，其安装和回退流程仍走发行契约。 [S6 最终整包回执](../../docs/superpowers/runs/2026-12-01-nsh-s6-final-package-receipt.md) · [Release](../../docs/reference/RELEASE.md)

This directory preserves the retired source and the original versions of mixed files touched by the removal. The Leptos dist files tracked by Git are build output and are no longer packed; the manifest keeps their Git provenance records. Each selection `revision` is a full commit ID. The archiver reads bytes from that commit's tree and blobs, retaining repository-relative paths and Git file modes. The manifest identifies deleted files and the preimages of modified files. The S6 receipt identifies the signed product rollback packages, which follow the release contract. [S6 final package receipt](../../docs/superpowers/runs/2026-12-01-nsh-s6-final-package-receipt.md) · [Release](../../docs/reference/RELEASE.md)

`migration-preimages/` 保存 Viewer、Canvas、Terminal、系统提醒、Browser 运行时依赖、Reranking 预设和 Channel 字段定义迁移前的 17 份原件，共 660,720 字节。`migration-preimages.json` 逐项固定保存原件的提交。两次独立生成的清单和压缩包逐字节一致，临时索引以本轮起始提交 `9eafe4f897e8ad96bede50cf94fc38e6e4bafd42` 为基线核对了 17 处修改。混合文件的最终删除前版本另见 `selection.json`。

`migration-preimages/` preserves 17 original files totaling 660,720 bytes from before the Viewer, Canvas, Terminal, system alerts, Browser runtime dependency, Reranking preset, and Channel field definition migrations. `migration-preimages.json` pins the commits containing the original files. Two independent runs produced identical manifests and tarballs. A temporary index verified all 17 modified preimages against the starting commit `9eafe4f897e8ad96bede50cf94fc38e6e4bafd42`. `selection.json` identifies the inputs to the final removal.

`baseline/` 保存本轮起始提交的完整 `interfaces/webchat` Git 树。`baseline.json` 固定来源和替代目录。两次独立生成的清单与归档逐字节一致，临时解包后对照 Git 对象均通过。共 507 个文件、85,321,969 字节，其中 9 个追踪的 dist 文件是构建产物，不再打包，只在清单中以 `source_commit`、`source_tree`、`git_blob` 和 `sha256` 记录 Git 来源，字节可从 Git 对象取回。各自的 SHA-256 见 `baseline/SHA256SUMS`。

`baseline/` preserves the complete `interfaces/webchat` Git tree from the starting commit. `baseline.json` pins the source and replacement directory. Two independent builds produced byte-identical manifests and archives, and both extracted copies matched the Git objects. The 507 files total 85,321,969 bytes. The nine tracked dist files are build output and are no longer packed; the manifest keeps their `source_commit`, `source_tree`, `git_blob` and `sha256` provenance, so the bytes remain recoverable from the Git objects. `baseline/SHA256SUMS` records the digests.

## 最终删除前原件 / Final pre-removal files

`selection.json` 固定最后一个活动源码提交 `66b31a85dc7669df86a7c8d919d83ad3629c83ec`。`final/` 包含对应的 556 个删除文件和 48 个混合文件原件，共 604 个文件、87,502,293 字节。整个 `interfaces/webchat` 树及旧构建、资源服务、测试和 QA 都包含在内。九个 Git 追踪的 dist 文件是构建产物，不再打包，只在清单中记录 Git 来源。两次独立生成逐字节一致，两次解包与 Git 对象核验均通过。校验器拒绝越界、重复及不存在的路径，并核对了删除预演暂存区中的全部 604 个路径、模式和 blob。

`selection.json` pins the last active source revision, `66b31a85dc7669df86a7c8d919d83ad3629c83ec`. `final/` contains 556 deleted files and 48 mixed-file preimages, totaling 604 files and 87,502,293 bytes. The selection covers the complete `interfaces/webchat` tree and the former build, serving, test and QA paths. The nine tracked dist files are build output and are no longer packed; the manifest keeps their Git provenance. Two independent runs produced byte-identical outputs and both extractions matched the Git objects. The verifier rejected escaping, duplicate and missing paths and checked all 604 staged paths, modes and blobs against the removal preview.

后续清查另外保留了 13 份原件。`retired-guides-preimages` 对应仍引用 Trunk 的三份指南，`retired-status-preimages` 对应四份旧桌面状态探针及接线，`voice-qa-preimages` 对应三份 Classic 浏览器探针文件，`fixture-preimages` 对应 Terminal 和 Memory 的三个探针调用方。每组以同名 `.json` 固定 Git 来源，均在对应变更前提交。

Four supplemental archives preserve another 13 originals. `retired-guides-preimages` covers three guides that still referenced Trunk, `retired-status-preimages` covers four files for the former desktop status probe, `voice-qa-preimages` covers three Classic browser probe files, and `fixture-preimages` covers three Terminal and Memory probe callers. Each group has a matching `.json` selection with pinned Git provenance and was committed before the corresponding change.

## 生成和校验 / Reproduce and verify

从仓库根目录运行，使用 Python 3.11 或更新版本。`$SELECTION` 指向固定选择清单，`$OUT` 为新输出目录。用同一环境重复生成并逐字节比较 `SHA256SUMS`。校验器在临时目录解包，逐项比对归档、清单和原始 Git 对象。

Run from the repository root with Python 3.11 or newer. Set `$SELECTION` to the pinned selection and `$OUT` to a fresh output directory. Reproduce the archive in the same environment and compare `SHA256SUMS` byte for byte. Verification extracts into a temporary directory and compares each member with the manifest and original Git object.

```sh
python3 archive/removed-leptos-panel/archive_leptos.py create "$SELECTION" "$OUT"
(cd "$OUT" && shasum -a 256 -c SHA256SUMS)
python3 archive/removed-leptos-panel/archive_leptos.py verify "$SELECTION" "$OUT"
```

删除切片进入暂存区后，用最后一个活动源码提交作为 `$BEFORE`，核对每项删除及修改的路径、模式和 Git blob。核验分批的迁移前原件时，可省略 `--require-all-preimages`。

Once the removal is staged, set `$BEFORE` to the last active source commit to check each deletion and modification against its previous path, mode, and Git blob. For archives that preserve only a slice of migration preimages, omit `--require-all-preimages`.

```sh
python3 archive/removed-leptos-panel/archive_leptos.py verify "$SELECTION" "$OUT" --against "$BEFORE" --require-all-preimages
```

恢复时先通过上述校验，再将需要的归档解到空目录。使用清单的 `source_commit` 与 `source_tree` 重建完整旧检出，或选取记录的仓库相对路径恢复个别文件。

To recover source, verify the archive and extract the required tarballs into an empty directory. Use `source_commit` and `source_tree` from the manifest to reconstruct a complete historical checkout, or restore individual files using their recorded repository-relative paths.
