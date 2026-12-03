# Leptos Panel 退役基线 / Leptos Panel retirement baseline

## 源码与工具链 / Source and toolchain

2026-12-01 从干净的本地 `main` `9eafe4f897e8ad96bede50cf94fc38e6e4bafd42` 建立隔离实施分支。S6 `3cf03069e`、桌面默认切换 `cf06637ec` 和 Web 默认切换 `3e4734f2e` 都是该提交的祖先。`git ls-tree HEAD plugins skills` 与实际子模块检出都匹配 S6。/ The isolated implementation branch starts from the clean local `main` above. The S6 and both cutover commits are ancestors. Both gitlinks and checked-out submodules match S6.

| 输入 / Input | 值 / Value |
| --- | --- |
| `plugins` | `b35ad47fe8eec3196b2dee70e51eadeacf3a620c` |
| `skills` | `6c90f1b707378788e62db94ee00732f7b7feaa37` |
| Rust / Cargo | `1.99.1` |
| NSH | `0.7.2` (`0c29b5e`) |
| wasm-bindgen | `0.2.129` |

## 运行对照 / Runtime comparison

使用 S6 开发信任配置、`nsh_updater::Config::check` 和 `Download::finish` 复验清单签名、三平台资产长度和 SHA-256，均通过。固定主机公钥连接 Debian-test 与 Windows-test，分别确认 x86_64 和 `zou` 的活动 Console Session 1。旧整包的真实 Windows Local WebView2、macOS/Linux 原生 Local 与 Remote 证据见 S6 回执。/ The S6 trust configuration and NSH updater verified the signature and the lengths and hashes of all three archives. Pinned SSH confirmed Debian x86_64 and the active Windows Console Session 1 for `zou`. The S6 receipt records the installed desktop comparisons. [S6 整包回执 / S6 package receipt](2026-12-01-nsh-s6-final-package-receipt.md)

从已验签的 S6 macOS 包隔离运行 Core（SHA-256 `4dcbfa415058eab911c9a012f29cfc4a8bf0b126c7296c00a4f7fa7597ed77f7`）。真实 Chromium 分别以 390 和 1100 px 经原生 TLS 和受信反代复跑书签及设备接续，八套均退出 0。明文 literal loopback 的 `/` 和 `/v1/panel/` 均通过旧 fallback 返回 200，`/aleph_panel_bg.wasm` 返回 200 `application/wasm`，Core 退出 0。/ The signed macOS comparator passed all eight Chromium bookmark and device-handoff runs. On plaintext literal loopback, both entry URLs fell through to the legacy panel, and the legacy Wasm returned 200. The Core exited 0.

`RUST_MIN_STACK=33554432 CARGO_PROFILE_TEST_DEBUG=0 cargo test --locked -p alephcore --lib gateway:: -- --test-threads=4` 的基线二进制复跑得到 **5208 通过、9 失败、8 忽略**。默认线程栈曾在 `terminal_registered_denial_and_unknown_ids_leave_cold_generation_unchanged` 中止。复跑日志 SHA-256 为 `0786f7bc92c5f8a6a1ff159dc714628f8e26dc16b9d0182d9359f883544f5e8f`。/ Rerunning the baseline binary with a 32 MiB test thread stack reached the complete result. The first run aborted on a Terminal test stack overflow.

| 分类 / Group | 失败 / Failed tests |
| --- | --- |
| S6 已记录 / Recorded in S6 | `production_events_reach_zahir_ws_and_same_sequence_audit`, `a_seeding_failure_cannot_return_without_announcing_itself`, `every_run_start_handler_stamps_the_slash_mode_before_the_busy_lane`, `the_command_model_is_pinned_before_the_run_is_admitted` |
| 当前 `main` 新对照 / Additional on current baseline | `test_bundled_web_entry_can_be_disabled_independently`, `a_failed_stale_tick_does_not_stop_the_replacement`, `every_registered_rpc_method_has_a_recorded_ruling`, `the_role_tables_have_no_ghost_entries`, `the_census_names_no_file_that_stopped_using_it` |

## 退役范围 / Retirement inventory

`cargo metadata --locked --format-version 1` 退出 0。`git ls-files -z` 和 `git ls-tree -rz HEAD` 分别生成路径和 Git 对象清单。入口台账记录各页面的挂载点、Core 效果与验收。/ Locked Cargo metadata succeeded. The tracked path and Git object censuses establish the archive inventory. The entry ledger records mounts, Core effects and acceptance for each surface. [生产入口台账 / Production entry ledger](../plans/2026-11-28-nsh-panel-production-entry-ledger.md)

| 类别 / Class | 源码落点与处置 / Source and disposition |
| --- | --- |
| 旧呈现 / Legacy presentation | `interfaces/webchat` 的 507 个跟踪路径含 9 个 `dist` 路径。目录内四个 Cargo 成员是 `aleph-panel`、`aleph-terminal-ui`、`panel-tab-terminal`、`panel-tab-terminal-pilot`。Cargo 解析图中 Leptos 的产品消费者都从这些成员进入。/ The directory contains 507 tracked paths, including nine `dist` paths. These four workspace members carry the product's Leptos dependency edges. |
| 构建与打包 / Build and packaging | 混合文件 `Cargo.toml`、`Cargo.lock`、`build.rs`、`justfile`、`.github/workflows/aleph-app-release.yml`、`.github/workflows/aleph-core-ci.yml` 界定旧构建、Trunk 回退和嵌入。`scripts/{check_panel_dist,precompress_dist,check_webview_baseline}.mjs` 校验或生成旧产物。/ These mixed files wire the legacy build, Trunk fallback and embedding. The three scripts check or produce its assets. |
| 原入口 / Existing entry points | `desktop/nsh-shell/src/app.rs` 按平台与 Local/Remote 选择宿主。`src/gateway/server/mod.rs` 挂载 `connection/web_v1.rs` 的 TLS/反代 NSH 与书签，同时保有 `control_plane/{server,assets}.rs` 的旧页面和静态资源。/ The host selects the desktop surface. Gateway mounts TLS/proxy NSH and bookmark redirects while the control plane serves the remaining legacy pages and assets. |
| 仍有消费者 / Live dependencies | `interfaces/panel`、`shared/ui_logic`、`crates/aleph-terminal-provider{,-ipc}`、NSH `nsh.wasm` 和独立 `/ws`、Desktop IPC、Viewer 传输继续供现行消费者使用。/ The active panel, shared logic, provider, NSH engine and independent wire contracts continue to serve clients. |
