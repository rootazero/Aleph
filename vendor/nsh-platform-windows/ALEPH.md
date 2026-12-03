# Aleph 的 NSH Windows 回补 / Aleph's NSH Windows backport

来源 / Source: `nsh-platform-windows` `0.8.0`, crates.io SHA-256 `59ff20e33641dd6af6b9f413d2f8a3e5bec670bcec61f9da3b9a51558be0fb81`, [`v0.8.0`](https://github.com/longbridge/nsh/tree/v0.8.0/crates/nsh-platform-windows).

- `src/app.rs` 将 [NSH #3528](https://github.com/longbridge/nsh/pull/3528) 的 inline root 修复应用于 Win32 内嵌 AppView。0.7.2 的相同夹具在 Session 0 中两次都调用 JS host callback，发布版产生两个顶层窗口，临时修复后一个。 / This applies the inline-root correction to the Win32 embed. On 0.7.2 the same JS host callback ran in both Session 0 probes, with two top-level windows before and one after the temporary patch.
- `src/native.rs` 暴露组件初始父 HWND 和原有 UI 线程调度。Aleph 用前者创建 Win32 子窗口，用后者更新字体缩放。 / The native component exposes its initial parent HWND and the existing UI dispatcher for child-window creation and font scaling.

正式版提供相同的嵌入和平台接口后，重验嵌入并移除该 Cargo patch。 / Remove this override after a release supplies these behaviors and passes the embedding check.
