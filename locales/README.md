# 界面翻译与发布

`locales/` 是人工翻译的唯一来源。英语是基准语言，简体中文的规范标签为 `zh-Hans`，配置仍写入 `zh`。`null` 表示未指定界面语言。模型回复语言单独保存。TUI 固定使用英语。保留用户内容、历史记录、模型输出、协议标识和第三方诊断原文。

## 修改文案

1. 在 `en/<领域>.json` 定义键，并同步所有已发布语言的同名文件。文件名和嵌套字段共同构成键，例如 `chat.json` 的 `send` 对应 `chat.send`。使用命名参数，保持名称和类型一致。字面花括号写成 `{{`、`}}`。复数以 `$plural` 指定计数字段，保留 `other`，其他类别按对应 CLDR 规则选择。
2. 在展示端调用生成函数或实例翻译器。将参数作为数据传入，展示边界按目标格式转义。外部协议值通过明确映射转换，未知值保留原文。终止原因映射取自 `TerminateReason::as_static_str`。新增动态引用形式时，在 `tools/i18n/audit.mjs` 补充来源识别与测试。
3. 使用 Node.js 24 和 `npm ci --ignore-scripts` 安装锁定依赖，准备 Rust 工具链、Git 和 just。Windows 在 MSVC 开发环境运行，并确保 Git Bash 能找到同一个 `node.exe`。在仓库根目录执行以下命令。

```sh
node tools/i18n/generate.mjs
just i18n-check
git diff --check
```

复核差异，将源资源、对应调用和生成物一起提交。生成物包括 `tools/i18n/catalog.generated.json`、`shared/i18n/src/generated.rs`、`interfaces/panel/i18n/` 的生成 TS 和 `interfaces/panel/web/` 的生成 JS。纯 Cargo 构建直接读取已提交文件。打包入口只读检查同步状态，不自动改写产物。

## 增加语言

在 `manifest.json` 增加规范 `tag`、不冲突的 `aliases`、匹配标签或别名的 `configValue`、本地名称 `nativeName` 和 `tools/i18n/cldr/plurals.json` 中已有的 `pluralRule`。创建同名目录并按领域添加资源。先设 `published` 为 `false`，检查生成索引的 `missing`。缺键回退完整英文模板及英文复数规则。补齐后设为 `true` 并重复生成与检查。该标记控制完整性检查，测试语言必须留在临时镜像中。

`just i18n-check` 依次检查生成物、审计硬编码与孤立键、运行 Node 契约测试。第三语言测试在自动清理的临时目录运行，使用模拟的 Gateway 存储和独立的 Rust 回执探针。探针只需 serde 与 serde_json 依赖，首次运行可能需要下载。`node tools/i18n/audit.mjs --inventory` 可查看待迁移文案。审计仅豁免 TUI 上下文统计的两个固定英文标签。`chat.message_count` 专用于跨端复数契约。修改界面后另跑 `just panel-tsx-test`、`just panel-tsx-web` 和 `just panel-tsx-bundle`，复查语言切换、重启、离线和无障碍文本。

## 回滚

先撤回对应领域的新调用与入口，再回滚资源和清单，重新生成并核对产物，作为同一变更通过上述检查后发布。若只撤回译文，可先取消该语言的发布标记，再移除不完整译文并验证英文回退。保留已有配置值、别名、历史协议文本与队列快照的读取兼容，不重写用户配置和历史记录。
