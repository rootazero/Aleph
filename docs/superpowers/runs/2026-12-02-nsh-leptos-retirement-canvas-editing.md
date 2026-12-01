# NSH Canvas 编辑与版本冲突回执 / NSH Canvas editing and revision-conflict receipt

在隔离的明文回环 Gateway 上，Chromium 从 NSH Chat 打开 Canvas 库，创建并编辑画布。Core 接受矩形编辑、撤销和重做。第二个页面提交编辑后，第一个页面的旧版本写入触发 Core 版本冲突。第一个页面重新读取画布并重放编辑，刷新后读回三个图形。探针要求实际加载 NSH Wasm、零旧 Panel 资源请求及 Core 正常退出。

On an isolated literal-loopback Gateway, Chromium opened the Canvas library from NSH Chat and created a canvas. Core accepted a rectangle edit, undo and redo. A second page edited the same canvas, then Core rejected the first page's stale revision. The first page fetched the updated canvas and replayed its edit. A reload read back all three shapes. The probe requires NSH Wasm, zero legacy Panel asset requests and a clean Core exit.

| 验证项 / Check | 结果 / Result |
| --- | --- |
| Shared Rust Canvas reducer | 14 passed |
| NSH Canvas Rust binding | 1 passed |
| Chromium and Core process | Both exit 0 |
| Core SHA-256 | `180731e6bfe958346b86a65b9d9435d88fac29e35225bcf8c2533385991246a8` |
| NSH Web engine SHA-256 | `626dcca6bbf0a5d8b8bf7a98fc6cc8f276a7bc538647a8feaf5670cc12618b1c` |
| Chromium report SHA-256 | `26b75aa2172339afe7399a75fc9a0628a3fe75aa1ab31e230c5f8348170e2c06` |

```sh
cargo test --locked -p shared-ui-logic --lib canvas_ops
cargo test --locked -p aleph-panel-ui --lib canvas::tests::
python3 qa/nsh_s2_shell/canvas_loopback.py "$CORE" "$NSH_WEB_ROOT" "$FRESH_EVIDENCE_DIR"
```

本回执覆盖明文回环上的图形编辑与版本冲突。后续 Canvas 门禁还包括资产、旧 `/canvas` 入口、两个 TLS 路径和最终整包。 / This receipt covers shape editing and revision conflicts on plaintext loopback. The remaining Canvas gates include assets, the old `/canvas` entry, both TLS paths and the final packages.
