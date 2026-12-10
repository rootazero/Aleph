# 测量源码 / Measurement sources

`baseline` 和 `candidate` 保留运行记录所用的两个独立滚动应用及各自的控件包快照。两者都使用已归档的 `themes.ts`，主题生成代码在 `themedump`。/ `baseline` and `candidate` contain the two stand-alone scroll apps used for the run record and the UI kit snapshot each used. Both use their archived `themes.ts`. The generator is in `themedump`.

- Task 0 滚动程序 / Task 0 scroll app. [baseline/App.tsx](baseline/App.tsx)
- Task 7 包含有、无滚动薄纱两种采样的程序 / Task 7 scroll app with edge-on and edge-off samples. [candidate/App.tsx](candidate/App.tsx)
- 主题数据生成器 / Theme generator. [themedump/src/main.rs](themedump/src/main.rs)
- 首帧挂载探针 / First-frame mount probe. [firstframe.swift](firstframe.swift)

使用原记录的 NSH 版本（0.8.0），从本目录执行 `gtimeout --kill-after=5s 180s nsh run baseline --target macos --release --fps` 或将 `baseline` 换成 `candidate`。日志里的 `BENCH round=` 行记录每轮帧间隔。/ With the recorded NSH version (0.8.0), run `gtimeout --kill-after=5s 180s nsh run baseline --target macos --release --fps` from this directory or substitute `candidate`. The `BENCH round=` lines report the frame intervals for each round.

`swiftc firstframe.swift -o /tmp/aleph-firstframe` 编译探针。对已隔离、已配对、网关运行中的 debug 宿主，以 `gtimeout --kill-after=2s 25s /tmp/aleph-firstframe <shell-binary> '展开工作区'` 运行。探针轮询 AX 控件以测量挂载时间。/ Compile the probe with `swiftc firstframe.swift -o /tmp/aleph-firstframe`. For a paired debug Shell and a running isolated Gateway, use `gtimeout --kill-after=2s 25s /tmp/aleph-firstframe <shell-binary> '展开工作区'`. The probe polls an AX control as a proxy for mount time.
