# Aleph 的 NSH Windows 补丁

本目录基于 crates.io 发布的 [`nsh-platform-windows` 0.11.0](https://github.com/longbridge/nsh/tree/02c8f4fbae450c705340178e1ce34e49a44961c8/crates/nsh-platform-windows)。发布包 SHA-256 为 `1aee8da78da814e4e4c302709c1fa8004aff486861c35dc3ef38de46c1298855`。保留发布包的两份 Cargo 清单、锁文件和构建脚本，排除 Cargo 缓存标记 `.cargo-ok`。

## 相对发布版的改动

- `src/native.rs` 在创建原生组件前记录父窗口句柄。桌面 Panel 通过 `ComponentContext::initial_parent_window()` 创建 Win32 子窗口，通过 `dispatch_to_ui()` 在所属 UI 线程更新字体缩放。
- `src/chrome.rs`、`src/window.rs` 让内嵌视图与同一 UI 线程的宿主共享隐藏标题栏的拖动区和窗口按钮命中测试。子窗口移动时复用上游的 `lparam_window_moved()` 判断，重新绘制受影响的按钮区域。
- `src/render.rs` 在全量和局部绘制时将宿主按钮画在内嵌内容上方，随后保留上游的帧率面板。`src/shell.rs` 在窗口边框或按钮属性变化时刷新按钮的新旧区域，并保留上游的窗口捕获设置。
- `src/text_input.rs` 为单行输入框上报无修饰键的 `ArrowDown`，输入法组字期间跳过此处理。
- 沿用本地 `LICENSE-APACHE`，并保留 `README.md` 对 Discord 链接及 Scoop、mise 安装说明的删减。

[NSH #3528](https://github.com/longbridge/nsh/pull/3528) 的内嵌根视图处理已由上游提供。`src/app.rs` 调用 `nsh_engine::desktop_context`，启用 JS 时由引擎为嵌入模式设置 `with_inline_root`。

## 升级时复核

用同版本发布包核对上述差异。Windows MSVC 构建通过 `build.rs` 编译 `src/cxx_guard.cpp`，需要可用的 C++ 工具链。移除根目录的 Cargo 覆盖前，在 Windows 上验证内嵌 Panel 只产生一个顶层窗口，检查字体缩放、标题栏拖动与按钮重绘，并分别验证单行输入及输入法候选选择。
