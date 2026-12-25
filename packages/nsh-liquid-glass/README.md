# NSH Liquid Glass

用于 macOS 的三种 NSH 0.11.0 TSX 控件。复制本目录后可直接从 `index.tsx` 导入。演示和组件只依赖 NSH，无需 Aleph、React、npm 依赖或应用服务。

在本目录运行以下命令。

```sh
nsh check example
nsh test example
nsh build example -o example/out
nsh run example
```

- `GlassSurface` 承载输入框等内容。通过 `class` 或 `style` 设定大小与圆角，子控件保留自己的焦点。
- `GlassButton` 接受 NSH Button 的事件、引用、无障碍和状态属性。用于单独的操作。禁用时或系统减少动态效果时使用静态材质。
- `GlassGroup` 让普通按钮共用一块横向玻璃。组内使用 `nsh/base` 的 `Button`，避免叠加玻璃。

默认只在 macOS 启用。常规玻璃需要 macOS 26，互动效果需要 macOS 27，较旧系统由 NSH 回退到背景模糊。传入 `enabled={false}` 选择实色，`fallbackColor` 可指定适配当前前景的底色。示例中的 Glass / Solid 按钮可切换材质，滚动色块观察背景变化。
