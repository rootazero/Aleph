# LINUX_DESKTOP.md — Linux 桌面端能力矩阵与运维

> 本文回答三个问题：**这台机器上 Aleph 的桌面能力能到哪一步**、**缺了什么装什么**、**出问题先看哪里**。
> 架构分层见 [FEATURE_LOCATOR.md §7](FEATURE_LOCATOR.md)；Windows 侧的对位文档是 [WINDOWS_RUNTIME.md](WINDOWS_RUNTIME.md)。

---

## 1. 一句话架构

Linux 的桌面实现**跨两个 crate**，找错目录会以为功能不存在：

| 能力 | 实现位置 |
|---|---|
| 会话/合成器/可用工具探测（**单一真源**） | `desktop/shared/src/linux/session.rs` |
| 窗口管理 | `desktop/shared/src/action/window_linux/`（`x11.rs` 原生 EWMH · `sway.rs` · `hyprland.rs`） |
| 剪贴板 | `desktop/shared/src/linux/clipboard.rs` |
| 启动 / 退出应用、进程枚举 | `desktop/shared/src/linux/{app,proc}.rs` |
| 鼠标键盘输入 | `desktop/shared/src/action/input.rs`（X11 走 enigo/XTEST）+ `wayland_input.rs`（Wayland 走 ydotool） |
| 截图 / 录屏 / OCR | `desktop/shared/src/perception/`（xcap · ffmpeg x11grab · wf-recorder · tesseract） |
| shell-out 死线（同步侧） | `desktop/shared/src/script_exec.rs::output_capped_blocking` |
| **无障碍树 (AT-SPI2)** | `desktop/linux/src/ax/`（`cache.rs` 批量预取 · `budget.rs` 墙钟预算 · `bus.rs` 共享连接） |
| 系统 / 权限 / 媒体 / 自动化 / PIM | `desktop/linux/src/` |

依赖方向是 `desktop/linux → desktop/shared`，所以任何两边都要用的东西（会话类型、剪贴板、启动器）**必须落在 shared**。

---

## 2. 能力矩阵：X11 vs Wayland

| 能力 | X11 | Wayland | 说明 |
|---|---|---|---|
| 截图（全屏 / 区域） | ✅ | ✅ | `xcap`；Wayland 经 xdg-desktop-portal，首次会弹授权对话框 |
| 单窗口截图 `screenshot{window_id}` | ✅ | ❌ | `xcap::Window` 在 Wayland 无法枚举窗口，报"没有该 id 的窗口"而非误截全屏 |
| OCR | ✅ | ✅ | 需 `tesseract`；缺失时报错点名要装的包 |
| 录屏 | ✅ | sway ✅ · Hyprland ✅ 需 `wf-recorder` · GNOME ❌ · KDE ❌ | 后端**按会话类型选，不按 `DISPLAY` 在不在**——几乎每个 Wayland 会话都为 XWayland 导出 `DISPLAY`，照那个判就会用 x11grab 录下一个空的 XWayland 根窗口（黑屏视频，报成功） |
| 鼠标 / 键盘 / 滚轮 | ✅ | ⚠️ 需 ydotool | Wayland 合成器屏蔽 XTEST；`ydotool` + `ydotoold` 走内核 uinput 绕过。**没装 ydotool 时直接报错**，不再回落到必然无效的 XTEST 并报成功 |
| 读取指针位置 | ✅ | ❌ | Wayland 协议不向应用暴露全局指针；显式报 `NotImplemented` 并指路 SOM/gui_locate |
| 窗口枚举 / 聚焦 / 移动 / 缩放 / 关闭 | ✅ 原生 EWMH，**零外部依赖** | sway ✅ · Hyprland ✅ · GNOME ❌ · KDE ❌ | 见下节 |
| 剪贴板（文本 + 图片） | ✅ 需 `xclip`/`xsel` | ✅ 需 `wl-clipboard` | 候选顺序按会话类型定；**写失败一律报错，绝不静默成功** |
| 通知 | ✅ | ✅ | `notify-send` |
| 空闲时长 | ✅ 需 `xprintidle` | ⚠️ 仅 GNOME | Wayland 侧走 Mutter `IdleMonitor`（`gdbus`） |
| **无障碍树 / SOM / 密码框硬拒** | ✅ | ✅ | AT-SPI2 与显示服务器无关，取决于应用是否加载了 a11y 桥。**前台应用**在没有窗口管理 IPC 的会话（GNOME/KDE Wayland）由 AT-SPI 的 `State::Active` 顶层 frame 回答，不再依赖合成器 |
| 前台应用识别（密码管理器硬阻断的输入） | ✅ EWMH | sway/Hyprland ✅ · GNOME/KDE ✅ 经 AT-SPI | 见上一行；此前在 GNOME/KDE Wayland 恒 `false`，硬阻断等于没有 |
| 摄像头 / 录音 | ✅ | ✅ | `ffmpeg` + V4L2 / PulseAudio·PipeWire |
| 防休眠 | ✅ | ✅ | `systemd-inhibit` / `gnome-session-inhibit` |
| Escape 中止 | ⚠️ 文件哨兵 | ⚠️ 文件哨兵 | Linux 无可移植全局热键；`touch ~/.aleph/desktop-abort` 中止 |

### Wayland 窗口管理的真相

Wayland **刻意没有** X11 EWMH 那样的跨合成器窗口协议。所以：

- **sway / wlroots 系** → `swaymsg`（随 sway 安装）
- **Hyprland** → `hyprctl`（随 Hyprland 安装）
- **GNOME / KDE / 其他** → **不可用**，且这是诚实的答案：合成器根本不向普通客户端暴露窗口管理接口（GNOME 需要 shell 扩展）。此时报错会指出替代路径——截图 + `gui_locate` + AT-SPI 全都照常工作，只是拿不到窗口框。

> **为什么不接 KDE 的 `kdotool`**：它的窗口句柄是不透明 UUID 字符串，塞不进跨平台的 `WindowInfo.id: u64`，除非加一张有状态句柄表——那正是无障碍层设计上刻意避免的"跨调用句柄"。

---

## 3. 装什么

### 已安装的离线语音识别 / Installed offline speech recognition

仅服务管理员在 **停止服务后** 编辑本机 `config.toml`，填写安装好的 `whisper.cpp` CLI 与模型的绝对路径，然后重启。这不是 `[voice.local]`，不能通过 Panel 或配置补丁设置。/ With the server **stopped**, provision both absolute paths in the machine's `config.toml`, then restart. This is separate from `[voice.local]` and cannot be set through Panel or config patching.

```toml
[desktop.offline_stt]
executable = "/opt/whisper/bin/whisper-cli"
model = "/opt/whisper/models/ggml-base.bin"
```

[The adapter](../../desktop/linux/src/offline_stt.rs) expects the CLI behavior of `whisper.cpp` v1.8.3. It requires regular files and Linux effective-access checks (`faccessat2`, normally Linux 5.8+); missing, partial, or inaccessible configuration leaves the installed adapter unavailable. No `PATH` search, shell invocation, automatic model download, or implicit network fallback. / 适配器依赖 `whisper.cpp` v1.8.3 的 CLI 行为、普通文件和内核的有效权限检查。配置缺失、不完整或不可访问时不挂载离线适配器；不搜索 `PATH`、不经 shell、不下载模型、不隐式走网络。

Only live, same-user Desktop IPC can use installed STT, and only when no configured STT source is usable. Paired browsers do not inherit that eligibility. This does not enable the native Linux TSX mount. / 仅活跃同用户 Desktop IPC 且无可用配置 STT 时可用；浏览器配对不继承权限，也不借此启用 Linux 原生 TSX 挂载。

### NSH 桌面候选版：安装前检查 / NSH desktop candidate preflight

[西湖会话 X11 实测与回放](../superpowers/runs/assets/2026-12-24-desktop-mac/linux/linux.md)分别记录 AT-SPI 采样、GTK 命中和屏幕分界线。2× 时按实际边框换算注入点，空触发区间单列。悬浮提问子标签与正文相同时，用父按钮完整名称区分。

在 Linux 桌面上，从 Aleph 源码检出的根目录运行以下命令，补齐 NSH 桌面包的系统依赖。/ Run these commands from the Aleph checkout to install the system dependencies of the Linux desktop package.

```sh
bash scripts/install-desktop-deps.sh --check
# Only if libraries are missing / 仅在报缺库时：
bash scripts/install-desktop-deps.sh --install
```

`--check`（默认）通过系统链接器缓存检查当前架构的 GTK4 运行库。`--install` 需要交互终端，使用发行版包管理器（普通用户需要 `sudo`），并在安装后重新检查。 / `--check` (the default) checks the system linker cache for the native-architecture GTK4 runtime. `--install` runs the distro package manager in an interactive terminal and checks again after installation.

| 发行版 / Distribution | 运行时软件包 / Runtime package |
|---|---|
| Arch Linux | `gtk4` |
| Debian / Ubuntu | `libgtk-4-1` |
| Fedora | `gtk4` |

检查支持 `x86_64` 和 `aarch64` 上的 glibc 链接器缓存。请使用发行版官方源安装所需的软件包。 / The check supports the glibc linker cache on `x86_64` and `aarch64`. Use your distribution’s official repositories for the runtime package.

### 桌面应用凭证存储 / Desktop credential storage

原生桌面应用需要当前用户的 D-Bus 会话中有可用、已解锁的 Secret Service（`org.freedesktop.secrets`）。Arch 的精简桌面环境可能没有预装；Ubuntu/Debian 桌面若已有兼容提供者，沿用现有服务即可。以下是缺少提供者时的一种安装方式，**不要同时启动多个提供者**。

The native desktop app requires an available, unlocked Secret Service in the user's D-Bus session. Minimal Arch desktops may lack one; keep an existing compatible provider on Ubuntu/Debian. Install a provider only when missing, and run just one provider per session.

```sh
# Arch Linux
sudo pacman -S --needed gnome-keyring libsecret

# Ubuntu / Debian (only if a compatible provider is missing)
sudo apt install gnome-keyring libsecret-tools

# In the graphical user's session, if the desktop did not start it automatically
gnome-keyring-daemon --start --components=secrets

# Check that the session bus has a Secret Service owner
gdbus call --session --dest org.freedesktop.DBus \
  --object-path /org/freedesktop/DBus \
  --method org.freedesktop.DBus.NameHasOwner org.freedesktop.secrets
```

预期返回 `(true,)`；这只证明服务存在，尚需在桌面会话中解锁密钥环。服务不可访问时会显示安全凭证存储错误；可访问但没有此服务器的凭证时，允许免凭证访问的本机连接会进入欢迎引导，可继续使用或输入一次性配对码。两种情况不能混为一谈，不应删除凭证或使用明文存储绕过。

Expect `(true,)`; bus ownership alone does not prove that the keyring is unlocked. An inaccessible service is a storage error. An accessible store with no entry permits the welcome flow only after the local Gateway authorizes a credentialless connection. Pairing remains optional for that connection; no plaintext credential fallback is used.

### 系统托盘库弃用提示 / System tray library deprecation

Arch 的 `libayatana-appindicator 0.6.1` 可能在启动时输出 `libayatana-appindicator is deprecated. Please use libayatana-appindicator-glib in newly written code.`。这是系统托盘依赖的非致命弃用提示。当前 `tray-icon 0.23.1` 使用 `libappindicator-sys 0.9.0`，后者加载 `libayatana-appindicator3.so.1` 或 `libappindicator3.so.1`；它没有新 GLib 库的加载分支。迁移需要兼容的上游绑定与打包依赖，并验证 Ubuntu/Debian。不要通过替换系统库软链接或屏蔽全部 GTK 警告处理。

Arch's `libayatana-appindicator 0.6.1` may emit this nonfatal deprecation warning at startup. The current `tray-icon 0.23.1` uses `libappindicator-sys 0.9.0`, whose loader supports the existing Ayatana/AppIndicator 3 library names. Migrating requires compatible upstream bindings, packaging dependencies, and Ubuntu/Debian validation. Replacing system library symlinks or suppressing all GTK warnings does not resolve the dependency migration.

### 最小可用（X11）

```sh
sudo apt install xclip                    # 剪贴板
```

窗口管理**不需要装任何东西**（原生 EWMH）。

### 推荐完整（X11）

```sh
sudo apt install xclip tesseract-ocr tesseract-ocr-chi-sim \
                 ffmpeg libnotify-bin xprintidle at-spi2-core
```

### Wayland

```sh
sudo apt install wl-clipboard ydotool tesseract-ocr ffmpeg libnotify-bin at-spi2-core
sudo systemctl enable --now ydotoold      # 输入注入需要这个守护进程
sudo apt install wf-recorder             # 录屏（仅 sway / Hyprland 等 wlroots 系有效）
```

外加合成器自带的 `swaymsg` / `hyprctl`（若在 sway / Hyprland 下）。

> `wf-recorder` 走 wlroots 的 `wlr-screencopy` 协议，GNOME (Mutter) / KDE (KWin) **不实现**它——在那两个桌面上装了也没用，录屏会如实报不可用并指路"改用周期性截图"（截图走 portal，在那里是好的）。

### 无障碍层的开销（供容量判断）

AT-SPI 每次调用的成本由**往返次数**决定，不由 CPU 决定。本机 XFCE/X11 实测：

| | 之前 | 现在 |
|---|---|---|
| 连接（每次调用） | 424 ms（每次新建） | 付一次（次调 45 ms vs 首调 1.90 s） |
| ~70 节点窗口全深度快照 | 1.88 s | **0.32 s** |
| 边际成本 | ~27 ms/节点 | **~4.6 ms/节点** |

来源是三件事：`Cache.GetItems` 一次拿回整棵树（role/name/states/interfaces/parent）、剩余的几何与动作名并发发出（32 路）、总线连接共享。**墙钟预算 5s** (`desktop/linux/src/ax/budget.rs`) 仍在，用来对付「卡死的应用永远不回 D-Bus」——超时返回**已读到的部分**而不是报错。

不提供缓存的应用（老 Qt、桥只加载了一半）自动回落逐属性读：**慢，但不会空**。

### 原生 AT-SPI 引用 / Native AT-SPI references

`desktop_ax_snapshot` 按 PID 读取可操作的 AT-SPI 元素。即使控件没有屏幕坐标，也可用行上的 `token` 调用 `ax_action` 或 `set_value`。动作名逐字取自快照的 `actions`。Driver 通过签发时的总线连接定位原对象，复核进程、对象和当前支持的动作。Linux 当前对显式 `window_id` 返回 `window_scope_unsupported`。动作后 Agent 用原 PID 重新快照。 / Observe by PID and pass a row's `token` to the native action. The driver revalidates the original AT-SPI object on its owning bus connection. Geometry is optional, and an explicit `window_id` returns `window_scope_unsupported`.

### 配对桌面 CLI / Paired desktop CLI

`aleph desktop` 连接运行桌面能力的 Gateway。Linux 的 `snapshot --pid` 和 `verify --pid` 使用应用级 AT-SPI。显式 `--window-id` 的 AX 快照与验证，以及要求所有者验证的 CLI 窗口截图，会返回 `window_scope_unsupported`。显示器截图以指定的显示器 ID 请求捕获，ID 不可用时返回错误。带 PID 的 `desktop_gui_locate` 仅在有可信窗口像素时做 OCR，窗口不明确时不会改用整屏。命令与回执见[桌面 Bridge](DESKTOP_BRIDGE.md)。

The paired CLI runs against the Gateway's desktop. On Linux, PID-scoped snapshots and verification use application-level AT-SPI. Exact-window AX and owner-checked CLI window capture report `window_scope_unsupported`. Display capture uses the requested display ID. PID-scoped `desktop_gui_locate` requires verified window pixels for OCR. See the [desktop Bridge reference](DESKTOP_BRIDGE.md) for commands and receipts.

### 打开无障碍层（AT-SPI2）

无障碍树是 SOM 语义定位、`ax_*` 四工具、`set_value`/`ax_action`，以及 **`type_text` 密码框硬拒** 的共同基础。应用只有加载了工具包的 a11y 桥才会出现在 AT-SPI 总线上：

```sh
# GNOME / 大多数 GTK 桌面
gsettings set org.gnome.desktop.interface toolkit-accessibility true

# 通用（对单个应用或整个会话）
export GTK_MODULES=gail:atk-bridge      # GTK2/3
export QT_ACCESSIBILITY=1               # Qt5/6
export QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1
```

**改完必须重启目标应用**——桥是在进程启动时加载的。

---

### 本机 Shell 授权 / Local Shell consent

桌面可见不代表允许授权。Linux 端核对活动登录会话，并要求受信系统服务提供锁定状态、账户代次和受保护的密钥操作。SSH 和登录欢迎界面不能替代该会话。当前没有随包提供该服务，登记和原生授权保持关闭。 / A visible desktop alone cannot authorize an operation. Linux checks the active login and needs a trusted service for lock state, account incarnation and protected key operations. SSH and the login greeter do not qualify. The service is not bundled and native authorization remains disabled. [验证范围 / Evidence](../superpowers/runs/2026-12-14-shell-authority-live.md)

固定安装助手为 `aleph-release-info` 预留 `/usr/bin/pkexec` 和 Unix 对端校验。仅安装 polkit 或启用开发功能无法补齐可信服务与签名条件。Windows 的 GitHub 浏览器登录和固定目标 SSH 检查未在 Linux 发布。本次未实测 Linux 原生授权。

## 4. 诊断顺序

**"窗口操作报错"**
1. `echo $XDG_SESSION_TYPE` —— Wayland 且不是 sway/Hyprland ⇒ 预期不可用，走截图 + `gui_locate`。
2. X11 下报"Cannot reach an X server" ⇒ daemon 的环境里没有 `DISPLAY`。Aleph 作为 systemd 用户服务启动时尤其常见。
3. 报"No managed window with id …" ⇒ 窗口 id 过期，重新 `window_list`。

**"剪贴板没反应"**
- 读到空串：多半剪贴板真的是空的（所有已安装工具都非零退出时按空处理，见 `desktop/shared/src/linux/clipboard.rs` 模块文档）。
- **写报错并列出试过的工具**：装的工具和会话类型对不上（X11 机器上只装了 `wl-clipboard`，或反之）。装匹配的那个。
- 一个工具都没装 ⇒ 错误直接点名装什么。

**"AX / SOM 说不可用"**
1. `ls $XDG_RUNTIME_DIR/at-spi/` —— 没有 `bus*` 说明 a11y 总线没起，`ax()` 整体返回 `None`。
2. 总线在但某个应用查不到 ⇒ 那个应用没加载 a11y 桥（见上节），**重启它**。
3. 错误信息本身会说这两件事，不必猜。

**"Wayland 上点击/打字没反应"**
- 现在**不会**"没反应"了：Wayland 会话上没装 `ydotool` 时输入动作直接报错并给出装法。若拿到的是那条错误，照它做即可。
- 报错说 `ydotool exited with …` ⇒ 客户端在但 `ydotoold` 没跑，或用户不在 `input` 组、够不到 socket。
- 结果里的 `delivery` 字段说明实际走了哪条轨道，别信请求信结果。

**"某个桌面操作报 `exceeded Ns and was terminated`"**
- 所有桌面 shell-out 现在都带死线（查询类 5s、ydotool 10s、录屏 `duration + 30s`、录屏收尾 20s），超时**不是** Aleph 慢，而是它等的那个桌面服务卡住了——错误里点名了是哪一个。
- 最常见的三个：剪贴板读（`xclip -o` 要等**当前持有选区的那个应用**交出内容，卡死的 Electron 应用永远不交）、`notify-send`（等通知守护进程的 D-Bus 回复）、`swaymsg`（等合成器 socket）。
- 死线之前这些都会把整个 turn 挂到 harness 的 300s 上限并泄漏子进程。

**"退出应用没生效 / 找不到进程"**
- 匹配的是**可执行名**，精确匹配，永不匹配命令行（这是安全约束：`pkill -f` 曾能杀掉任何参数里提到该名字的进程，包括 agent 自己）。
- 用 `system` 工具的应用列表拿准确名字。

---

## 5. 验证状态（诚实标注）

| 部分 | 验证方式 |
|---|---|
| X11 窗口枚举 / 聚焦 / 几何 / 活动窗口 | ✅ 本机 XFCE/X11 端到端实测 |
| 单窗口截图 | ✅ 端到端实测 |
| AT-SPI 三查询 + 角色映射 + 动作名 | ✅ 端到端实测（20 应用、124 节点树） |
| 会话探测 / 剪贴板选序 / `.desktop` 解析 / `/proc` 匹配 / ydotool argv | ✅ 纯函数单测 |
| 输入轨道选择矩阵（X11 / Wayland±ydotool） | ✅ 纯函数单测 |
| 录屏后端选择矩阵 + `wf-recorder` argv | ✅ 纯函数单测 |
| 应用列表折叠（活动标记 / 代表 pid / 枚举序无关） | ✅ 纯函数单测 |
| shell-out 死线（超时杀进程 / 大输出不死锁 / stdin 投喂） | ✅ 单测（真起子进程） |
| AT-SPI 批量缓存 / 并发富化 / 共享连接 | ✅ 本机端到端实测（含缓存值与实时属性逐字段一致性断言、墙钟上限断言） |
| 密码词表启发式 / `set_value` 回读脱敏 / 拖拽插值 / `/dev/video` 择位 / inhibitor 存活判定 | ✅ 纯函数单测 |
| **sway / Hyprland 后端** | ⚠️ **仅单测覆盖 argv 与 JSON 解析**——开发机是 X11，没有端到端验证 |
| **AT-SPI `Value` 接口写路径（滑块/微调框）** | ⚠️ 无端到端验证——本机没有暴露该接口的应用在跑 |
| **GNOME/KDE Wayland 的 `State::Active` 前台回落** | ⚠️ 同上（开发机是 X11） |
| **摄像头（预热丢帧 / `/dev/video` 探测）** | ⚠️ 本机无摄像头，`/sys/class/video4linux` 不存在；选择逻辑有纯函数单测 |
| Wayland 输入 / 截图 / 剪贴板路径 | ⚠️ 同上 |
| **`wf-recorder` 录屏** | ⚠️ 同上（argv + 后端选择有单测，真实录制未验；SIGINT 收尾逻辑无端到端覆盖） |
