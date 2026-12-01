# Leptos Panel 退役归档 / Leptos Panel retirement archive

本目录保存退役源文件、追踪进 Git 的 Leptos dist 和删除所涉及的混合文件原件。表单中的 `revision` 是完整提交 ID。归档工具从该提交的树和 blob 取原始字节，保留仓库相对路径和 Git 文件模式。清单分别记录删除文件和修改前的副本。已签名的产品回退整包见 S6 回执，其安装和回退流程仍走发行契约。 [S6 最终整包回执](../../docs/superpowers/runs/2026-12-01-nsh-s6-final-package-receipt.md) · [Release](../../docs/reference/RELEASE.md)

This directory preserves the retired source, the Leptos dist files tracked by Git, and the original versions of mixed files touched by the removal. Each selection `revision` is a full commit ID. The archiver reads bytes from that commit's tree and blobs, retaining repository-relative paths and Git file modes. The manifest identifies deleted files and the preimages of modified files. The S6 receipt identifies the signed product rollback packages, which follow the release contract. [S6 final package receipt](../../docs/superpowers/runs/2026-12-01-nsh-s6-final-package-receipt.md) · [Release](../../docs/reference/RELEASE.md)

归档输入在删除切片冻结时写入 `selection.json`，并随清单和归档包一起提交。 / The frozen removal inputs are recorded in `selection.json` alongside the manifest and tarballs.

## 生成和校验 / Reproduce and verify

从仓库根目录运行，使用 Python 3.11 或更新版本。`$SELECTION` 指向固定选择清单，`$OUT` 为新输出目录。用同一环境重复生成并逐字节比较 `SHA256SUMS`。校验器在临时目录解包，逐项比对归档、清单和原始 Git 对象。

Run from the repository root with Python 3.11 or newer. Set `$SELECTION` to the pinned selection and `$OUT` to a fresh output directory. Reproduce the archive in the same environment and compare `SHA256SUMS` byte for byte. Verification extracts into a temporary directory and compares each member with the manifest and original Git object.

```sh
python3 archive/removed-leptos-panel/archive_leptos.py create "$SELECTION" "$OUT"
(cd "$OUT" && shasum -a 256 -c SHA256SUMS)
python3 archive/removed-leptos-panel/archive_leptos.py verify "$SELECTION" "$OUT"
```

删除切片进入暂存区后，用最后一个活动源码提交作为 `$BEFORE`，核对所有删除项以及每份混合文件原件的路径、模式和 Git blob。

Once the removal is staged, set `$BEFORE` to the last active source commit to check all deleted paths and every mixed-file preimage against their previous modes and Git blobs.

```sh
python3 archive/removed-leptos-panel/archive_leptos.py verify "$SELECTION" "$OUT" --against "$BEFORE"
```

恢复时先通过上述校验，再将需要的归档解到空目录。使用清单的 `source_commit` 与 `source_tree` 重建完整旧检出，或选取记录的仓库相对路径恢复个别文件。

To recover source, verify the archive and extract the required tarballs into an empty directory. Use `source_commit` and `source_tree` from the manifest to reconstruct a complete historical checkout, or restore individual files using their recorded repository-relative paths.
