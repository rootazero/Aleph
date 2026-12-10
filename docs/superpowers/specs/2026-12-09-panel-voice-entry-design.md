# 语音入口 / Voice entry

普通对话与团队房间继续在聊天输入区提供语音对话、语音消息和字幕。语音能力开关沿用「设置 → 执行」。主导航、标签页搜索和已有布局移除独立的内置「语音」页。

Chat and team-room composers retain voice conversations, dictated messages, and captions. The Voice capability toggle stays under Settings → Execution. Main navigation, tab search, and saved layouts retire the standalone built-in Voice tab.

按用户 2026-12-11 的决定，宽屏与紧凑输入区始终在发送按钮左侧显示彩色语音入口。若 `voice_available` 缺失或为 `false`，点击入口会显示「语音服务不可用」，并提示前往「设置 → 执行」开启语音。语音服务变为不可用时，正在进行的语音对话或长按录音会结束，弹出层继续显示说明。

Per the user’s decision on 2026-12-11, wide and compact composers always show the colored voice entry immediately to the left of Send. If `voice_available` is missing or `false`, opening the entry shows “Voice service is unavailable” with a hint to turn on Voice in Settings → Execution. Losing availability ends any live voice conversation or held recording and leaves the popover open with the explanation.

## 方案 / Approaches

采用 Core 的 Panel 快照布尔字段 `voice_available`。Core 沿用当前的事件协商、提供者启用状态及已注册方法检查。Panel 将可用状态传给普通对话与团队房间。旧布局按内置标签页标识清理，原有回退规则选择活动页。

Use the Core-owned Panel snapshot boolean `voice_available`. Core keeps the existing event negotiation, enabled-provider, and registered-method checks. Panel passes availability to chat and team rooms. Saved layouts discard the exact retired built-in key, and the existing selection fallback picks the active tab.

仅隐藏菜单项的方案仍需发布旧标签页来控制聊天按钮。通过现有快照直接发布可用状态，可同时移除旧声明和旧导航路径。

Hiding the menu item would retain the retired declaration as a dependency of the composer button. Publishing availability in the existing snapshot lets both the declaration and navigation path be removed.
