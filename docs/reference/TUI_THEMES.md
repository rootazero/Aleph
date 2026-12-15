# TUI theme plugin API / TUI 主题插件接口

Amber (琥珀) is the default. Tide (潮汐), Jade (竹影), Iris (鸢尾) and Paper (素笺) are also built in. Themes are local appearance preferences; they do not change Gateway or conversation state. / 默认使用琥珀，另有潮汐、竹影、鸢尾与素笺。主题属于本机外观偏好，不改变 Gateway 或会话状态。

## Use / 使用

- `/theme` or `/theme list`: open the local picker with the current name, available themes and diagnostics. Arrow keys select, Enter applies, and Esc closes; no picker feedback is written to chat history. / 打开本地选择器，显示当前名称、可用主题和诊断信息。方向键选择、Enter 应用、Esc 关闭；选择器反馈不会写入聊天记录。
- `/theme jade`: select and remember the choice through the same local picker. / 通过同一本地选择器选择并记忆主题。
- `/theme reload`: validate and reload the current file after editing. On failure, the active palette remains in use and the error stays in the picker. / 编辑后校验并重载当前文件；失败时保留现有配色，错误仅显示在选择器中。

Startup tries `ALEPH_TUI_THEME`, the theme in `<ALEPH_HOME>/appearance/tui.json`, then Amber. If no theme is saved, the TUI imports the old `<ALEPH_HOME>/tui-theme` file once. Invalid candidates produce a warning. A failed picker save leaves the selected theme active for this window. / 启动依次尝试环境变量、独立 TUI 记录中的主题、琥珀。没有已保存的主题时才导入旧文件。无效候选会显示警告。选择器保存失败时，当前窗口仍使用刚选的主题。

`ALEPH_TUI_THEME` only sets the startup choice. Explicit local selection or a changed saved theme can replace it. Editing fonts does not switch themes. / 环境变量只决定启动时的选择。此后本窗口主动选主题或已保存主题发生变化时，窗口随之切换。只改字体或字号会保留当前主题。

Legacy names `dark`, `light`, and `terminal` remain accepted. `dark` maps to Amber and `light` to Paper; `terminal` leaves colors to the terminal. / 保留旧名称兼容：深色映射琥珀、浅色映射素笺，terminal 交由终端配色。

## Interface boundary / 界面边界

`/theme` opens the TUI picker. `/config theme tui jade` sets Jade directly. Single-line `/config` input stays local, including errors and commands entered during a question or an active run. / `/theme` 打开 TUI 选择器，`/config theme tui jade` 直接选择竹影。单行 `/config` 在客户端处理，输错、问卷待答或回合进行中也不会把命令发到聊天。

See [Panel appearance](DESKTOP_SHELL.md#panel-appearance) for Desktop and Web controls, including same-machine access. Both interfaces share [SemanticColor](../../shared/ui_logic/src/transcript/theme_tokens.rs) roles and use labels or marks to convey changes. / Desktop、Web 和同机跨端操作见 [Panel 外观](DESKTOP_SHELL.md#panel-appearance)。两端共享差异与活动语义色，并用符号或文字标明变化。

<a id="terminal-font"></a>

## Standalone TUI font / 独立 TUI 字体

```text
/config font tui
/config font tui family "JetBrains Mono"
/config font tui size 16
/config font tui reopen
/config font tui reset
/config theme tui reset
```

未设置时，终端决定字体与字号。独立 TUI 字体只通过 `/config` 设置。用 `family system` 或 `size system` 单独恢复继承，字号范围为 6–72 整数点。字体重置清除两项，主题重置选择琥珀。 / The terminal supplies both defaults. Configure the standalone TUI font only with `/config`. Restore either field with `family system` or `size system`. Size accepts 6–72 whole points. Font reset clears both fields. Theme reset selects Amber.

单独输入 `/config` 打开本地选择器。方向键选择，回车确认，退格删除输入或返回上一级。跨端操作沿用直接命令的本机连接验证。 / Enter `/config` alone for the local picker. Use arrows to select, Enter to confirm and Backspace to edit or go back. Cross-client edits require the same verified local connection as direct commands.

Windows 经典控制台直接显示 TUI 时，Aleph 按窗口 DPI 将磅换算为字符格高度，并回读实际字体。重置或正常退出时，仅恢复仍由 Aleph 控制的改动。Windows Terminal 和 ConPTY 的字体由外层终端管理。 / On a directly attached classic Windows console, Aleph converts points to cell height using the window DPI and reads the font back. Reset and normal exit restore only changes still owned by Aleph. Windows Terminal and ConPTY leave fonts to the hosting terminal. [Console test](../../qa/nsh_prefs/console_font.py)

本机 Linux foot 需要两项均显式设置、字体可用且连接与会话可恢复。只能在 TUI 执行 `reopen`，使用单窗口参数打开同一会话并保留原窗口。启动成功只表示已请求新窗口。在 SSH、终端复用器、其他宿主或仅指定一项时，偏好仍可保存，提示会说明限制。 / Local Linux foot needs both fields, an available family and a resumable connection and session. Run `reopen` from the TUI to open the same session in a second window with per-window arguments. A successful spawn confirms the request only. SSH, multiplexers, other hosts and incomplete pairs retain the preferences and report the limitation. [Adapter](../../interfaces/tui/src/tui/terminal_font.rs)

## Install a community theme / 安装社区主题

Copy a UTF-8 JSON file into `<ALEPH_HOME>/themes/<name>.json`, then run `/theme <name>`. `ALEPH_HOME` defaults to the normal Aleph home directory (usually `~/.aleph`). No server restart or code execution is needed. / 将 UTF-8 JSON 文件复制到上述目录并执行切换命令；未设置时使用默认 Aleph 主目录（通常为 `~/.aleph`），无需重启服务或运行代码。

Names match `[a-z][a-z0-9-]{0,63}`. Built-in and legacy names are reserved and cannot be shadowed; command names `list` and `reload` are reserved too. The document name must match its filename. Each file is limited to 128 KiB. Invalid files are omitted from the list with diagnostics. / 名称遵循上述规则，内置名称和兼容别名不可覆盖，命令名称 `list` 和 `reload` 同样保留，文件名与文档名称须一致，单文件上限 128 KiB；无效文件会被跳过并提示原因。

```json
{
  "schemaVersion": 1,
  "name": "linen",
  "extends": "paper",
  "colors": {
    "accent": "#8b562c",
    "toolOk": "#34714d"
  },
  "chrome": {
    "userBg": "#e8e4d9",
    "borderFocused": "#8b562c"
  }
}
```

The [JSON Schema](../../interfaces/tui/themes/schema.json), [complete built-in files](../../interfaces/tui/themes/) and [community example](../../interfaces/tui/themes/example.json) are the public authoring contract. Themes are data-only plugins; distribute these files through your repository or package of choice. / JSON Schema、完整内置文件与社区示例共同构成公开创作接口；主题为纯数据插件，可通过自己的仓库或包发布。

## Schema version 1 / 版本 1

Required top-level fields are `schemaVersion: 1` and `name`. Optional fields are `extends`, `light`, `colors`, and `chrome`. Unknown fields, duplicate fields, null values, unsupported versions, and invalid colors are rejected. / 顶层必填版本与名称，其余字段可选；未知字段、重复字段、null、未知版本和无效颜色均拒绝加载。

`extends` selects one built-in palette and defaults to `amber`. Community-to-community inheritance is not supported. Omitted roles inherit the base theme. `light` optionally selects light/dark syntax highlighting; otherwise the loader derives it from the background or base theme. / extends 选择内置基底，默认琥珀，不支持社区主题相互继承；缺省角色继承基底，light 可指定语法高亮明暗，否则依据背景或基底推导。

Every color accepts `"#rrggbb"`, `"terminal"` (inherit terminal color), or an integer from 0 through 255 (ANSI index). / 颜色接受六位十六进制、继承终端或 0 至 255 的 ANSI 索引。

| Section / 部分 | Keys / 字段 |
| --- | --- |
| `colors` text / 正文 | `fg`, `dim`, `accent`, `prompt`, `userBar`, `link`, `spinner` |
| `colors` tools / 工具 | `toolPending`, `toolRunning`, `toolOk`, `toolErr`, `toolRail` |
| `colors` diff / 差异 | `diffAdd`, `diffDel`, `diffCtx`, `diffGutter`, `codeBorder` |
| `colors` notices / 提示 | `admonitionNote`, `admonitionTip`, `admonitionImportant`, `admonitionWarning`, `admonitionCaution` |
| `colors` status / 状态 | `contextOk`, `contextWarn`, `contextDanger`, `cost` |
| `chrome` / 界面 | `background`, `surface`, `selectionBg`, `userBg`, `border`, `borderFocused` |

Status foreground derives from `dim` and status background from `background`. Semantic roles are shared with the transcript model; terminal chrome is TUI-specific. Layout, event handlers, executable hooks, network resources, and font selection are outside this interface. / 状态栏前景来自 dim，背景来自 background；语义角色与正文模型共用，终端界面样式单列。布局、事件处理、可执行钩子、网络资源和字体不属于此接口。

## Terminal behavior / 终端行为

The four dark themes inherit the terminal background so transparency remains available. Paper paints an ivory background for readability on dark terminals. Tool and selection surfaces can paint solid cell colors. Per-cell opacity is not portable; use terminal settings for transparency. / 四套深色主题继承终端背景以保留透明度；素笺显式绘制象牙白以兼容深色终端。工具和选择区域可绘制实色，逐单元格透明度不可移植，透明度仍由终端设置。

Windows Terminal (`WT_SESSION`), `COLORTERM=truecolor/24bit` and known direct-color terminal types enable RGB. `ALEPH_TUI_COLOR=truecolor` forces RGB; `ansi` or `256` forces indexed fallback. Indexed fallback preserves distinct palette accents. / 识别 Windows Terminal、COLORTERM 和已知直彩终端；可通过环境变量强制 RGB 或索引降级，索引模式仍保留主题强调色区别。

The interactive TUI explicitly enables color output even when an inherited `NO_COLOR` variable would otherwise suppress crossterm ANSI styling. Color depth remains controlled by `ALEPH_TUI_COLOR`; the `terminal` theme is available for terminal-defined colors. / 交互式 TUI 会显式启用颜色输出，避免继承的 `NO_COLOR` 变量抑制 crossterm 的 ANSI 样式；色深仍由 `ALEPH_TUI_COLOR` 控制，`terminal` 主题可使用终端自身的配色。

A theme switch refreshes cached styled transcript lines while preserving conversation content, draft, cursor and viewport identity. The borderless transcript and compact sticky user prompt (maximum 48 columns, `[click to jump]`) retain their existing geometry. / 切换会刷新正文样式缓存，同时保留会话内容、草稿、光标及视口锚点；保持无边框正文和最多 48 列的紧凑吸顶提示及其跳转文字。
