# NSH 0.7.2 原生 Remote 回执 / Native Remote receipt

2026-11-28 · opt-in `tsx-panel` · Ubuntu 24.04.5 arm64 / GTK / Xvfb / Openbox

- 原生 Aleph 窗口在独立 D-Bus 会话中，用真实 Gateway、临时受信任的 TLS 证书和用户绑定的票据完成配对。退出后重新启动，经 GNOME Keyring 取回配对凭据并重新连接。 / The native window paired against the real Gateway with a user-bound ticket over verified TLS. A fresh shell process reconnected with the device credential saved in GNOME Keyring.
- 从 Chat 输入发送 `desktophello`，在测试 provider 关闭响应前看到流式内容，随后看到最终回复。校验 fixture 文件确实完成 Write/Edit。 / The runner checked the streamed response before the provider closed, the final reply, and the Write/Edit effect on disk.
- 通过原生托盘菜单打开连接页，验证取消返回 Remote、选择 Local 后清除保存的远程地址、重新连接 Remote 后保存地址。第三次启动省略 `--connect` 和 IPC override，仍连到保存的 Remote。 / The tray switched targets and the saved endpoint was reused on a no-argument relaunch.

运行入口见 [Linux GTK Remote Chat](../../../qa/nsh_s3_chat/README.md#linux-gtk-remote-chat--linux-gtk-远程会话)。Lima guest evidence directory `/tmp/aleph-linux-remote-dy16ay3o`. The macOS shell suite passed 105 tests, the shared TSX suite passed 116, and the browser host suite passed 44.

该回执覆盖 Linux Remote 原生交互；macOS 运行到配对界面，完整桌面交互验收仍待补齐。Remote 使用现有已认证 WebSocket，语音由宿主报告为不可用。 / Linux supplies the end-to-end interactive evidence. The macOS launch reached the pairing form. Remote uses the existing authenticated WebSocket and reports native voice unavailable.
