# NSH Browser Viewer 迁移回执 / NSH Browser Viewer migration receipt

旧 `/viewer/browser` 在 NSH 可用的入口转到同源 NSH Viewer，使用现有 grant、nonce、HTTPS 交换和二进制 WebSocket。Viewer 清除地址栏的交接凭据，聚焦标题，仅呈现帧和连接状态。现有 Core Viewer 传输和独立客户端继续使用原协议。

At an NSH-enabled entry, `/viewer/browser` opens the same-origin NSH Viewer with the existing grant, nonce, HTTPS exchange and binary WebSocket. The Viewer scrubs the handoff credential, focuses its heading and presents frames and connection status. Independent clients continue to use the existing Core transport.

## 实测输入 / Inputs

| 输入 / Input | SHA-256 |
| --- | --- |
| macOS arm64 `aleph-server-slices`，本地候选 / Local Core candidate | `ecf74263c126ea28d9242a85c672ffee2cdffe167484770a2cf4811eddaf26bb` |
| NSH Web r4 `nsh.626dcca6bb.wasm`，NSH 0.7.2 / Web engine and Panel | `626dcca6bbf0a5d8b8bf7a98fc6cc8f276a7bc538647a8feaf5670cc12618b1c` |

浏览器用临时配置和隔离 profile，分别连接 Core 原生 HTTPS 与已受信的反向代理。真实 Gateway 处理真实 Chromium 浏览器资源。探针等待图片解码并核对大小、焦点、Web 引擎请求和旧资源请求。每个 Core 实例的子进程退出码为 `0`。

The browser used an isolated configuration and profile for each native HTTPS and trusted reverse-proxy run. The Gateway handled a real Chromium browser resource. The probes observed the decoded image, focus and asset requests. Every Core child exited with `0`.

| 实际效果 / Observed effect | 原生 TLS 回执 SHA-256 / Native TLS | 代理 TLS 回执 SHA-256 / Proxy TLS |
| --- | --- | --- |
| 真实帧、标题焦点、目标关闭、界面清空、零旧资源请求 / Live frame, heading focus, target closure, frame removal, zero legacy asset requests | `039b4ac3270ec8640e3f1367fcad90d9afa9f41f2ca4a965a06eeb0290012499` | `f609088ceba1d876630c27137b4e12173558bf661735d145cc391e78e00c25d7` |
| 实际撤回该 grant，已解码的画面消失 / Revoking the exact grant removes the decoded frame | `17900ea78dd9f56abbd381081919d15727d86b77d40e6bb513e61a34032e5daf` | `067bd93b70c2bf1593bb3eefb0981855b6c53a8c6c56dab5f8b971935656cdd0` |
| 第二个 operator 无法取得该资源的 grant，刷新及畸形 fragment 均无帧 / A separate operator cannot issue the grant, and reload or a malformed fragment produces no frame | `992fbe3dca2bbb71cd9d4bc81647855a4dee75ab8ee90d2b10a223883bf949b8` | `5b7746feb944a725287176f3ecf913babe46f8d02f39e0b73350456267f980c6` |

## 重跑 / Reproduction

使用现有 [Browser Live QA](../../../qa/browser_live/README.md) 的浏览器、provider 和配对夹具。将隔离 Chrome 启动器、已配对设备文件、Gateway WS 和浏览器夹具 URL 放入驱动声明的环境变量。为跨主体用例另提供 `ALEPH_BROWSER_LIVE_FOREIGN_AUTH_FILE`。在两条 TLS 路径分别运行下列命令。

Use the existing Browser Live browser, provider and pairing fixtures. Set the fixture Chrome launcher, paired device, Gateway WebSocket URL and fixture page in the variables declared by the driver. Supply a separate operator through `ALEPH_BROWSER_LIVE_FOREIGN_AUTH_FILE` for the cross-subject case. Run the commands against each TLS path.

```sh
ALEPH_BROWSER_LIVE_EXPECT_NSH=1 node qa/browser_live/lifecycle-driver.cjs target-destroy
ALEPH_BROWSER_LIVE_EXPECT_NSH=1 node qa/browser_live/lifecycle-driver.cjs revoke-live
ALEPH_BROWSER_LIVE_EXPECT_NSH=1 node qa/browser_live/lifecycle-driver.cjs grant-boundary
cargo test --locked -p shared-ui-logic --lib browser_viewer
node --test interfaces/panel/web/host.test.mjs
```

本回执来自本地 Core 候选和按同一工作树构建的独立 NSH Web 资产。最终整包中的嵌入资源需在发版验收阶段复验。 / This receipt uses a local Core candidate and separately built NSH Web assets from the same working tree. The final release gate exercises the assets embedded in the installed package.
