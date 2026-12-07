# Task 2 · Generation directory / 生成目录

## Implementation / 实现

- `GatewayGeneration` now uses one `Page` discriminator for empty detail, preset picker, preset setup, custom setup, saved provider, and generated media. The existing `ModelSettingsLayout`, directory rows, add row, and section headings are reused. / 使用单一 `Page` 判别状态表达六个页面，复用现有设置布局与目录控件。
- Presets are filtered by the active modality and by configured providers **in that modality**. Setup displays preset notes, homepage, and signup link; links use NSH `openUrl` and report launch failure. Saved rows expose default, verified, and disabled status. / 预设按当前模态及该模态已配置项过滤，接入页展示说明与链接，链接打开失败可见；已配置行展示状态。
- Existing accessible names `Browse generation provider presets`, `Hide generation provider catalogue`, `Search generation presets`, `Add custom generation provider`, `Back to generation providers`, and `name · Default` are preserved. New labels: `name · Disabled` for disabled nondefault rows, `Open provider homepage`, `Open signup page`; verified status appears in the row subtitle without changing default-row accessible names. / 保留原有可访问名称；新增禁用行、主页与注册页名称，已验证状态置于副标题。

## Verification / 验证

- Added `generation directory routes presets and saved providers across modalities` to `interfaces/panel/App.test.tsx`: five category picker entries, shared preset across image/video, saved preset filtering, status rows, custom/media detail, and compact back navigation. / 新增覆盖五类入口、复模态预设、已配置过滤、行状态及窄屏返回的回归用例。
- `git diff --check` passed. `nsh test interfaces/panel --filter 'generation'` was attempted twice; `nsh check interfaces/panel` was attempted once. Neither reached test execution or a compiler diagnostic: descriptor Cargo build waited on the shared target lock from concurrent worktrees, and both `/tmp/nsh-generation-directory-test.log` and `/tmp/nsh-generation-directory-check.log` remained empty. The earlier red run `/tmp/nsh-generation-directory-red.log` likewise did not reach a missing-control assertion. Own background build was terminated after >200 seconds waiting, without touching other Cargo processes. / diff 检查通过；三次 NSH 命令均停在共享 Cargo 锁等待阶段，尚无编译或测试结论。

## Remaining / 待验

- Parent should rerun the focused NSH test and check once shared Cargo lock is available; no claim of runtime validation is made. / 待共享锁可用时复跑定向测试与检查，目前没有运行时通过结论。
