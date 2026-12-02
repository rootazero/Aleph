# NSH 扩展和插件设置回执 / NSH extensions and plugin settings receipt

隔离的原生 TLS Gateway 上，Chromium 打开旧 `/settings/plugins/` 书签，通过共享 NSH 设置添加本地市场、同步目录并搜索。取消安装时 Core 没有收到安装调用。确认后安装 `1.0.0`，再对同一个插件 selector 更新到 `2.0.0`。Core 确认实际结果，刷新后读回新版本。浏览器未请求旧 Panel 资产，两端进程退出码均为 0。

Chromium used the old `/settings/plugins/` bookmark on an isolated native TLS Gateway. The shared NSH settings added, synchronized and searched a local marketplace. Cancelling the review sent no install request. The accepted operation installed `1.0.0` and updated the same plugin selector to `2.0.0`. Core confirmed the outcome, and the new version was read back after reload. Chromium requested no legacy Panel assets. Chromium and Core both exited with status 0.

独立的 390 px 原生 TLS 夹具沿 `/extensions/` 打开扩展目录，使用隔离的 Owner 和 Member 配对状态，对照 Core 的管理权限。该夹具与插件更新测试使用不同的本地市场。

A separate 390 px native TLS fixture followed `/extensions/` into the extension catalog and used independently paired Owner and Member sessions to exercise Core authorization. That fixture used a separate marketplace from the plugin update test.

| 插件设置验证输入 / Plugin settings verification input | SHA-256 |
| --- | --- |
| Core | `a542202783953479f4fdc5dcb3e442a13731f83cac107c4b6ba1e222e87353ef` |
| NSH Web engine | `60ed2c8015bb586571173962b04330b0367700a6228af0482e4f77f11ee05c5f` |
| Chromium report | `493a1583ef7e77c78790d35971e45ed6d4cbc800ce121d4e705d4c31b65afccd` |

```sh
python3 qa/nsh_s2_shell/plugin_settings.py "$CORE" "$NSH_WEB_ROOT" "$FRESH_EVIDENCE_DIR"
```
