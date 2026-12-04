# Tauri 桌面宿主退役归档 / Tauri desktop shell retirement archive

此归档保存 Tauri 退役提交 `f84dffa264943dea37bed5b4a5e95a9795222b0e` 的父提交 `df07a51f158dd720a4c77a8be411c2c2e1c6559c` 中的完整 `desktop/shell` 和 `desktop/host`，以及当时的 workspace 清单、锁文件、桌面发布工作流和打包占位脚本。源提交的 Git 树为 `92de2f6d4de47fc35547fe63b220efb0f2f68c8c`。若需编译旧产品，从该提交恢复完整检出。

This archive preserves `desktop/shell` and `desktop/host` in full, along with the workspace manifest, lockfile, desktop release workflow, and packaging placeholder script. The source is `df07a51f158dd720a4c77a8be411c2c2e1c6559c`, the parent of Tauri retirement commit `f84dffa264943dea37bed5b4a5e95a9795222b0e`, with Git tree `92de2f6d4de47fc35547fe63b220efb0f2f68c8c`. A full checkout of the source commit is required to build the old product.

NSH 接替 Tauri 后，桌面 WebView 继续加载 Gateway 提供的 Leptos/WASM Panel。后续更换的是 Panel 渲染与交付链。旧界面的源码、样式和已追踪的构建产物见 [Leptos Panel 退役归档](../removed-leptos-panel/README.md)。迁移边界见 [NSH Panel 可行性报告](../../docs/research/2026-11-28-nsh-panel-wasm-replacement-feasibility.md) 和 [R7 切换回执](../../docs/superpowers/runs/2026-11-27-nsh-r7-cutover-receipt.md)。

After NSH replaced Tauri, the desktop WebView continued to load the Leptos/WASM Panel served by the Gateway. A later cutover replaced the Panel renderer and delivery chain. The [Leptos Panel retirement archive](../removed-leptos-panel/README.md) preserves the prior UI source, styles, and tracked build outputs. The [NSH Panel feasibility report](../../docs/research/2026-11-28-nsh-panel-wasm-replacement-feasibility.md) and [R7 cutover receipt](../../docs/superpowers/runs/2026-11-27-nsh-r7-cutover-receipt.md) document the two stages.

在仓库根目录重现并逐字节比较。/ Reproduce from the repository root and compare byte for byte.

```sh
revision=df07a51f158dd720a4c77a8be411c2c2e1c6559c
folder=archive/removed-tauri-shell

git archive --format=tar "$revision" -- \
  desktop/shell desktop/host Cargo.toml Cargo.lock \
  .github/workflows/aleph-app-release.yml scripts/stage_shell_placeholders.sh \
  | gzip -n -9 > /tmp/aleph-tauri-shell-reproduced.tar.gz
cmp /tmp/aleph-tauri-shell-reproduced.tar.gz "$folder/aleph-tauri-shell-pre-removal.tar.gz"
(cd "$folder" && shasum -a 256 -c SHA256SUMS)
```
