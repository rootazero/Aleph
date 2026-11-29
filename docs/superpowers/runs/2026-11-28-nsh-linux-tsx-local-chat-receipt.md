# NSH 0.7.2 Linux GTK Local Chat / Linux GTK 本地会话回执

Ubuntu 24.04.5 ARM64（Lima）运行 NSH 0.7.2 GTK 宿主和同一 TSX bundle。脚本在 Xvfb、Openbox 和独立 D-Bus 会话中启动真实 `aleph-server`，并通过私有 Unix socket 连接。 / An Ubuntu 24.04.5 ARM64 guest ran the NSH 0.7.2 GTK host and the shared TSX bundle against a real `aleph-server` over a private Unix socket, in an isolated Xvfb, Openbox, and D-Bus session. [Runner and commands](../../../qa/nsh_s3_chat/README.md#linux-gtk-local-chat--linux-gtk-本地会话)

| 验证项 / Check | 结果 / Result |
|---|---|
| 窗口与传输 / Window and transport | IPC `health` 返回 `healthy`，AT-SPI 显示 `Connection: Connected`，窗口管理器只列出一个标题为 `Aleph` 的宿主窗口。 / IPC health succeeded and the connected Panel appeared in one titled Aleph window. |
| Chat | 原生键盘输入 `desktophello` 并按 Return。循环内脚本模型保持响应开放时，AT-SPI 已读到 `S3 scripted response`。释放模型后，用户消息和回复仍可见。 / Native keystrokes submitted the message, and the reply was visible both before stream closure and afterward. |
| Core 效果 / Core effect | 隔离工作区中的 `s3-transcript-fixture.txt` 最终内容为 `s3 edited line\n`，来自真实 Write/Edit。 / The actual tools created and edited the fixture file. |
| 生命周期 / Lifecycle | 窗口管理器发送关闭请求后，窗口隐藏且 shell 进程仍运行。 / A window-manager close hid the window and the shell stayed resident. |
| 回归 / Regression | `cargo test --locked -p aleph-nsh-shell --features tsx-panel` 在 Ubuntu 通过 99 项，在 macOS 通过 105 项。 / The feature-enabled suite passed 99 tests on Ubuntu and 105 on macOS. |

Linux TSX 当前通过 `ALEPH_SHELL_PANEL=tsx` 与显式 `ALEPH_SHELL_PANEL_IPC` 路径启用，主机报告原生语音不可用。此回执的图形证据覆盖 GTK Local Chat 与 X11 窗口关闭。 / Linux TSX currently uses explicit opt-in and an explicit Local IPC path. It reports native voice unavailable. The visual evidence covers GTK Local Chat and X11 window close. [NSH upgrade receipt](2026-11-28-nsh-072-upgrade-receipt.md)
