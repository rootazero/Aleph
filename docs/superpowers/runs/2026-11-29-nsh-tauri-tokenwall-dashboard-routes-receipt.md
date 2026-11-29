# NSH Tauri TokenWall 与 Dashboard 路由回执 / NSH Tauri TokenWall and Dashboard Routes Receipt

**日期 / Date:** 2026-11-29

**范围 / Scope:** opt-in NSH Panel；不改变生产 Leptos 入口。/ Opt-in NSH Panel only; the production Leptos entry is unchanged.

## 契约 / Contract

- 桌面 Remote 复刻原 Tauri `token_wall.rs`：单输入框接受 pairing ticket、device token 或 legacy shared Gateway token，按钮为 **Authorize**，支持 Enter 和原拒绝文案。/ Desktop Remote replicates the original Tauri TokenWall, including its copy and one-field authorization flow.
- NSH Panel Storage 使用原键 `aleph_device_token` / `aleph_gateway_token`；ticket 不持久化，交换成功后保存 device token；device token 优先于 shared token。授权拒绝清理 token，网络失败保留。/ Only client tokens are cached in NSH Panel Storage, with the original precedence and cleanup rules.
- Local 使用既有同账户 Desktop IPC，不需要 token。显式连接 loopback URL 的 Remote 复用 Core 原有本机免 token handshake；非 loopback Remote 显示 TokenWall。两条路径都不使用 OS Keychain。Core 的 token 发行、验证、哈希和 SQLite 存储未改变。/ Local and direct loopback need no token; non-loopback Remote shows the TokenWall. Neither uses OS Keychain; Core token SQLite storage is unchanged.
- Web host 解析受限 Dashboard hash；空 hash 恢复已保存布局，未知非空 hash 回退 Overview，已知子路由支持刷新与前进后退。原生入口仍使用既有布局，不写浏览器历史。/ Empty hashes preserve layout, unknown nonempty hashes fall back to Overview, and known Dashboard routes support browser history.

原始界面来源 / Original UI source: `git show 91b1c368b^:interfaces/webchat/src/components/token_wall.rs`。原始 token 行为来源 / Original token behavior: `git show 91b1c368b^:interfaces/webchat/src/context.rs`。

## 自动验证 / Automated verification

- `just panel-tsx-test`：Rust model、158 个 JS 测试、`nsh check`、45 个 Web host 测试通过。/ All passed.
- `just panel-tsx-web`：opt-in Web bundle 构建通过。/ Passed.
- `cargo test -p aleph-client original_tauri`：shared token 与不带 device ID 的 device token 完成真实 WebSocket handshake，覆盖 wire 字段和服务端身份绑定。/ Passed.
- `cargo test -p aleph-nsh-shell --features tsx-panel`：97 个单元、8 个 Remote、2 个 CLI 测试通过，包含 localhost、IPv4 与 IPv6 loopback 判定。/ Passed, including loopback URL handling.
- `git diff --check`：通过。/ Passed.

## Linux 原生 GTK 实测 / Linux native GTK verification

专用 Lima `qa-min`（Ubuntu 24.04 ARM64）中的当前构建通过真实 X11/AT-SPI 验证：非 loopback LAN 地址显示原样 TokenWall，ticket 交换与 shared token 均可授权，重启后从 Panel Storage 自动复连；流式 Chat、Local/Remote 切换和保存目标均通过。空客户端存储的 `127.0.0.1` Remote 不显示 TokenWall 并直接连接。Core `security.db` 最终只有一个设备 token，哈希为 64 位小写十六进制，无明文 token。/ The dedicated Lima guest passed the native TokenWall, LAN token, storage reconnect, streaming Chat, target switching, credential-free loopback, and hashed SQLite token checks.

- Shell SHA-256：`5c00bceb66ec25881ce63858accbd8919293bce8bf2004f9f2d59e9847d5c47e`。
- Server SHA-256：`77cc5b184e7adcfd4bab2ad443dbf59b59aed340e11d693fe947aadab9a68d20`。
- 证据 / Evidence：`/tmp/aleph-s5-linux-tokenwall-final`；运行日志 `/tmp/aleph-s5-linux-tokenwall-final.log`。

## 390 px 浏览器实测 / 390 px browser verification

环境与构建 / Environment and build: macOS 27.2.1 arm64；Chrome 158.0.8127.88；NSH CLI 0.7.2；wasm-bindgen CLI 0.2.129。

Core SHA-256: `49a34407d885dec62365da69d751e2969be6d8f103ff66791c80bab832ffc1f2`。

Web index SHA-256: `e260e9d4104c83ac2443579b8f261eaf6e7dd17c1989f64818736f1eb617aaaf`。

- Gateway 直连 TLS：PASS。证据 / Evidence: `/tmp/aleph-s5-final-routes-direct`。
- 受信 TLS 终止反代：PASS。证据 / Evidence: `/tmp/aleph-s5-final-routes-proxy`。
- 两条路径均验证 Logs 冷启动/刷新/筛选/成员拒绝、Dashboard 已知子路由、前进后退、未知深链接、普通入口恢复 Capabilities、Cookie 丢失和不同主体。/ Both paths verified logs authorization, Dashboard routes/history, safe fallback, ordinary layout restore, cookie loss and identity switching.

复现 / Reproduce:

```sh
ALEPH_BROWSER_LIVE_CHROME_PATH='/Applications/Google Chrome.app/Contents/MacOS/Google Chrome' \
python3 qa/nsh_s2_shell/run.py \
  --server target/release/aleph-server \
  --web 'interfaces/panel/out-web/Aleph Panel' \
  --node-modules "$PWD/node_modules" \
  --web-only --gateway-logs --dashboard \
  --out /tmp/aleph-s5-final-routes-direct
```

第二条命令增加 `--reverse-proxy`，并使用独立输出目录。/ Add `--reverse-proxy` and use a separate output directory for the proxy run.

## Dashboard 路由校正 / Dashboard route correction

对照旧 `DashboardRouter` 后移除了两个错误别名：`/dashboard/tasks` 不再冒充 Subagents，`/dashboard/trace` 不再冒充 Usage；新增 `/dashboard/subagents` 到既有共享树模块。未实现的 Tasks/Trace 统一安全回退 Overview。主机路由测试先以实际 Overview、期望 Subagents 失败，修复后 45/45 通过；Panel 全套 158 项通过。/ Removed two incorrect aliases and added the real Subagents route. Unimplemented Tasks and Trace fall back safely; the host regression failed before the fix and all 45 host plus 158 Panel tests pass afterward.

390 px Chromium 直连与受信反代均通过冷启动、历史、刷新、Subagents 深链接、Tasks/Trace 回退和原有日志/布局验证：/ Both 390 px TLS paths passed:

- `/tmp/aleph-s5-subagent-routes-direct-retry`
- `/tmp/aleph-s5-subagent-routes-proxy-retry`
- Web `index.html` SHA-256: `80766cae0d535b2b1b6f36fd365cb1ff703cf5b707bfd3caaa294d9c7452e0db`

## 尚未完成 / Not completed

- macOS 原生 Remote TokenWall、Windows 标准账户交互和 Named Pipe 异账户门槛尚未完成。/ macOS native Remote TokenWall, the Windows standard-account interaction and cross-account Named Pipe gate remain open.
- `/dashboard/memory` 重定向、项目深链接、Phone More、Alerts 和未读仍属后续 S5 工作。/ Memory redirect, project deep links and phone surfaces remain open.
- S6 默认入口切换、签名发行与回退验收未执行。/ No S6 cutover, signed-release or rollback verification was performed.
