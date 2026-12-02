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

## 图像读回 / Image readback

在独立回环夹具中，Core 持久化一个 51,293 字节的 PNG。Chromium 通过两次已授权的 `canvas.asset.read_chunk` 调用读取全部字节，并在 NSH 画布上验证实际像素。探针确认没有请求旧 Panel 资源，Core 和浏览器均以 0 退出。

In a separate loopback fixture, Core persisted a 51,293-byte PNG. Chromium read the full image through two authorized `canvas.asset.read_chunk` calls and checked the rendered NSH Canvas pixel. The probe observed zero legacy Panel asset requests. Core and Chromium both exited with status 0.

| 输入 / Input | SHA-256 |
| --- | --- |
| Core | `a542202783953479f4fdc5dcb3e442a13731f83cac107c4b6ba1e222e87353ef` |
| NSH Web engine | `e1b91193397789db2c2bee7333e95e5084457e8d361c2eb26c2961d2905d85c0` |

```sh
python3 qa/nsh_s2_shell/canvas_loopback.py "$CORE" "$NSH_WEB_ROOT" "$FRESH_EVIDENCE_DIR" --image
```

## 图像上传 / Image upload

在实际 NSH 图片选择器选择一个 51,293 字节的 PNG。Core 通过两次 `canvas.asset.put_chunk` 接收内容。第一块仅返回继续上传的偏移，完整文件通过现有素材库写入后才返回素材 ID。Chromium 将图片加入画布，刷新后重新加载并检查像素。旧 Core 对相同探针返回 `-32601`。候选 Core 和浏览器均以 0 退出，没有旧 Panel 资源请求。

The NSH picker selected a 51,293-byte PNG. Core accepted two `canvas.asset.put_chunk` calls. The first chunk returned the next offset, and Core issued an asset ID after committing the complete file through the existing store. Chromium inserted the image, reloaded the canvas and checked its pixels. The earlier Core returned `-32601` under the same probe. The candidate Core and browser both exited 0 and requested zero legacy Panel assets.

| 输入 / Input | SHA-256 |
| --- | --- |
| Core | `87a587814b72f4677bdcbf340867917a72f8bdc7dc935cc8c41d8aad4baf98a9` |
| NSH Web engine | `b94df8b9cc2e8512a7e86f98b7cc2446c041856f87214766e98a5b53994a68cb` |
| Chromium report | `51e9daa28acd91b97bfe68008f30529cf5934ee1026bb4908deba9ad6bb7f63c` |

```sh
python3 qa/nsh_s2_shell/canvas_loopback.py "$CORE" "$NSH_WEB_ROOT" "$FRESH_EVIDENCE_DIR" --image-upload
```

## HTML 隔离、协同更新与生成 / HTML isolation, live updates and generation

Chromium 从 Core 读取 HTML 素材，在独立沙箱运行脚本，验证父页 DOM 隔离和刷新后的可交互性。第二个真实浏览器标签页接收连续修订，期间零次全量读取。故意丢掉一次更新后，标签页通过一次 `canvas.get` 恢复完整状态。另一个探针保留写入冲突、重读和重放验证。生成探针使用本地确定性模型夹具，经真实 Chat、`canvas insert_image` 和已保存画布位置验证实际像素。

Chromium loaded the HTML asset from Core and ran its script in a sandbox. The probe checked parent DOM isolation and interaction after reload. A second tab applied consecutive revisions without a full read. After an intentionally dropped update, it recovered with one `canvas.get`. A separate probe exercised write conflicts, refresh and replay. The generation probe used a local deterministic model fixture and verified the resulting pixels and saved placement through real Chat and `canvas insert_image`.

| 输入 / Input | SHA-256 |
| --- | --- |
| Core | `385271c5e4b8720e551d481fc91290b954869e15536663af965658b145388227` |
| NSH HTML and image upload engine | `733c8abc23d4129863ef12f6257287fb1fa4ad46524853cd1255d1c75b6f0ece` |
| NSH live updates engine | `14dfe3aeab16af06638c4f0e645aea4d1b502a940cb2e11568d2cc54d0c87784` |
| NSH generation engine | `b1d0118fc33d73d50ba3ae259f58ff77c652a7c5a3503e7836d0345a873341d7` |

以独立输出目录分别运行 `qa/nsh_s2_shell/canvas_loopback.py` 的 `--html`、`--image-upload`、`--realtime`、`--generate` 和默认冲突场景。五组浏览器和 Core 退出码均为 0。

Run `qa/nsh_s2_shell/canvas_loopback.py` with fresh evidence directories for `--html`, `--image-upload`, `--realtime`, `--generate` and the default conflict case. The browser and Core exited 0 in all five cases.

## 区域标注 / Region annotation

同一探针的 `--annotate` 模式提交两张参考图，验证了截取区域的像素和新图的相邻放置。相邻结果刷新后仍可读取，旧资源请求计数为零，浏览器和 Core 均退出 0。请求解析器只在 `chat.send` 的 `params.attachments[].data` 接受受限的较长 Base64，其他字段仍受原有字符串上限约束。共享客户端六项解析测试通过。最终整包仍需复验。

The `--annotate` scenario sent two reference images, checked the rasterized region and verified adjacent placement through Core. The result survived reload, no legacy assets were requested and the browser and Core exited 0. The request parser permits bounded longer Base64 only in `chat.send` `params.attachments[].data`. Other fields retain the existing string limit. Six shared client parser tests passed. The final packages require another run.

| 输入或报告 / Input or report | SHA-256 |
| --- | --- |
| Core with attachment framing | `a39b3663199667a233e52391ebb2355c5e77c1aa62b8e6af42cefee921930f36` |
| NSH annotation engine | `f788cc0218bb417d8ee8a8c47c128cee57e87bbafe204547087353d130049587` |
| Annotation report | `997a95ac1744b4b2704713010adfc57755e648aad36d506ffac298ad85cc8108` |
