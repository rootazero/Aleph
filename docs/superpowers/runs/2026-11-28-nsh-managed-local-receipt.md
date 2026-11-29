# 随包 Local Panel 验证 / Bundled Local Panel verification

2026-11-28 · NSH 0.7.2 · `refactor/nsh-panel-full`

启用 `tsx-panel` 与 `embedded-core` 的 macOS/Linux shell 在 `ALEPH_SHELL_PANEL=tsx` 下支持随包 Local Gateway。Gateway 负责创建与清理私有 Unix socket。宿主通过同目录 `aleph-server status --json` 取得仍在线的发布记录，再用本地 HTTP health 的 `instance_id` 校验进程，最后由已有 IPC 客户端验证 socket 和对端账号。显式 `ALEPH_SHELL_PANEL_IPC` 继续选择调用方指定的 socket。

The opt-in shell reuses the bundled Gateway startup and shutdown flow. A restarted shell can attach to the same live managed Gateway. Its published socket is scoped to the Gateway instance.

- **Ubuntu 24.04.5 arm64，Xvfb + Openbox + AT-SPI。** 将真实 `aleph-server` 与启用 `tsx-panel` 的 Rust shell 并排放置，使用隔离的 `ALEPH_HOME` 和 S3 provider fixture，移除 `ALEPH_SHELL_PANEL_IPC`。系统只出现一个 Aleph 窗口，Panel 显示 Connected，真实 Gateway 收到 Chat 请求，provider 放行前可见流式回复，Write/Edit 修改写到磁盘。
- **Gateway 生命周期 / Gateway lifecycle.** `/health` 与 `status --json` 的 `instance_id` 一致，socket 父目录为 `0700`。关闭窗口后 shell 仍常驻，结束并重新启动 shell 后 PID 和 endpoint 与首次一致。`aleph-server stop` 后私有目录消失。
- **macOS 回归 / macOS regression.** `cargo test --locked -p aleph-desktop-host --features gateway-admission -p aleph-nsh-shell --features aleph-nsh-shell/tsx-panel` 共 114 项通过，3 项标记 ignored。默认 shell 与无 `embedded-core` 的显式 socket shell 编译通过。`cargo check --locked --tests --bin aleph-server` 通过。

本回执的随包启停与重接真机证据来自 Ubuntu。macOS 随包启停、Windows Named Pipe 原生入口与发版安装包采用各自的验收。
