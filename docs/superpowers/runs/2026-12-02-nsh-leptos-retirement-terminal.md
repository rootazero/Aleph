# NSH Terminal 迁移回执 / NSH Terminal migration receipt

`/terminal` 在启用书签时进入共享 NSH Terminal。Core 从真实注册的 PTY 方法投影入口，保留角色判定、会话授权、provider 与退出清理。共享 Rust 层承接屏幕、历史、键盘和恢复状态，Leptos 对照页在共存期复用同一逻辑。

With bookmarks enabled, `/terminal` opens the shared NSH Terminal. Core projects the entry from the registered PTY methods and retains authorization, provider ownership and cleanup. Both renderers use the shared Rust screen, history, key and recovery reducers during coexistence.

## 验收 / Verification

- 本机 Chromium 通过真实 provider 启动 PTY、写入命令、显示输出、调整尺寸、读取历史、刷新再附着和关闭。备用屏幕期间禁用历史。Chromium 合成输入的 `你` 恰好发送一次，预编辑 `ni` 未进入 PTY。所有探针观测 NSH Wasm、零旧 loader 请求和 Core 退出码 0。 / Chromium exercised the real provider, alternate-screen history fencing, composed input, resize, reload and reattach, close, the NSH runtime and Core exit 0.
- 受信代理和原生 TLS 的 390/1100 px 各验证独立 member 不显示 Terminal、直接调用 `pty.list` 被拒，随后从另一 Owner 设备实际撤销正在使用的浏览器设备，输入与屏幕内容随即消失。 / Each TLS case verifies direct member denial and revocation of the browser device from a distinct Owner connection while a terminal is active.
- 共享 Terminal reducer 51 项通过，Web host 50 项通过。TLS 代理夹具为 `127.0.0.1` 明确生成 IP SAN，Chromium 和 Node 各按隔离信任材料验证真实连接。 / The shared Terminal suite passed 51 tests and the Web host suite passed 50. The proxy fixture issues an IP SAN for both clients' isolated trust checks.

| 输入或报告 / Input or report | SHA-256 |
| --- | --- |
| Core | `9e742e4764e6c07d2b9ee588cbef4b75f23df81a962e06fbe80c89d512ec18bc` |
| NSH Web Wasm | `85bf3899e444899aaeee3d59e3b67080d87eef9d62f8ea1e8671c6438c339440` |
| macOS packaged Terminal provider | `e1348dda8acbaf33c7d28f4c511f4317a79092ae4cc28a11af517329ed7590bf` |
| Loopback 1100 px | `4e5d548893be450c12b30775de3210625082517be01328931a9e9eeb1fa2da7e` |
| Native TLS 390 px | `0b6d520ed376fc97f2122f60f3b2ed6b8260ff1399da5ee4f256690777c24fc9` |
| Native TLS 1100 px | `fcaba0abdc207012bfdc6be1585c4849809e749e872575bba405dc4387375836` |
| Trusted proxy TLS 390 px | `0b6d520ed376fc97f2122f60f3b2ed6b8260ff1399da5ee4f256690777c24fc9` |
| Trusted proxy TLS 1100 px | `0b6d520ed376fc97f2122f60f3b2ed6b8260ff1399da5ee4f256690777c24fc9` |

```sh
cargo test --locked -p shared-ui-logic --lib terminal
node --test interfaces/panel/web/host.test.mjs
python3 qa/terminal/nsh_terminal.py "$server" "$web" "$provider" "$fresh_report" \
  --bookmark --transport native --width 390
```

`--transport proxy` 和 `--width 1100` 复用同一探针，回环使用 `--transport loopback`。此回执记录 Chromium 合成输入和 macOS provider 的验证。三平台发布整包的再次验收属于最终回退门禁。 / The same driver covers the other widths, proxy and loopback. This receipt records Chromium composition and the macOS provider. The final installed-release gate covers the three shipped packages.
