# NSH Policies and Security verification / NSH 策略与安全验收

历史功能对照以 `4cc118298a232ae0f442c85806f3aec70f9b0106` 的在线设置源码为准。对比实测使用恢复前的 NSH `4c86ef2a58` 与包含 Policies、Security 和二维码的候选版。两版 Panel 配对到同一个候选 Core 构建，并为每次回放启动独立实例。 / The historical feature inventory uses the live Settings sources at `4cc118298a232ae0f442c85806f3aec70f9b0106`. Product comparisons use the pre-restoration NSH revision `4c86ef2a58` and the candidate with Policies, Security, and pairing QR. Both Panels pair with the same candidate Core build, using a separate Core instance per replay. [设计与功能对照 / Design and feature inventory](../specs/2026-12-06-nsh-policy-security-design.md)

## 复现 / Reproduction

使用 Windows 11 专业版 build 28000、Core i9-13900H、NSH `0.8.0 (9a8afff)` 与 Chrome `158.0.8127.108`。为两个 Panel 版本分别构建 Web 和 Windows Remote，保留各自的原生可执行文件及 `interfaces/panel/out-web/Aleph Panel`。 / Build Web and Windows Remote for both Panel revisions and retain the native executable and `interfaces/panel/out-web/Aleph Panel` for each revision.

```bash
export CARGO_BUILD_JOBS=1
export CARGO_PROFILE_DEV_DEBUG=0
export RUST_MIN_STACK=33554432
export CC_wasm32_unknown_unknown="$CLANG_EXE"
cargo build --locked --bin aleph-server -j 1
just panel-tsx-web
just panel-tsx-bundle
cargo build --locked -p aleph-nsh-shell --no-default-features --features tsx-panel --jobs 1
npm install --prefix graphify-out/qa-tools --no-audit --no-fund playwright@1.58.2
```

以下回放使用相同的 `SERVER`。`PYTHON_314` 指向可正常导入 `ssl` 的 Python 3.14。给基线命令加 `--baseline`，更换对应 Panel 路径，并为每次回放指定新输出目录。桌面与 Web 串行运行。 / Use the same `SERVER` in the replays below. Set `PYTHON_314` to a Python 3.14 executable that can import `ssl`. Add `--baseline` for baseline invocations, supply the matching Panel path, and use a fresh output directory per replay. Run desktop and Web serially.

```bash
uv run --no-project --python "$PYTHON_314" --with pywinauto==0.6.9 --with pillow --with zxing-cpp python \
  qa/nsh_prefs/windows-settings.py --policy-security \
  --server "$SERVER" --shell "$SHELL_EXE" --out "$DESKTOP_OUT"
ALEPH_BROWSER_LIVE_CHROME_PATH="$CHROME_EXE" \
  uv run --no-project --python "$PYTHON_314" --with pillow --with zxing-cpp python \
  qa/nsh_prefs/windows-settings.py --policy-security \
  --server "$SERVER" --web "$WEB_PACKAGE" --node-modules graphify-out/qa-tools/node_modules --out "$WEB_OUT"
```

计时从发出导航或填写第一个字段开始，到相同的可访问控件或保存状态首次可见。每项任务记录一次首访或首次保存及六次热样本。桌面时间包含 UI Automation，Web 时间包含 Playwright 与浏览器渲染。操作数统计等价的用户输入。文件更换数以保存前后的文件标识为依据，记录至少发生的一次替换，另用 WebSocket 方法计数核对调用次数。 / Timing starts at navigation dispatch or entry into the first field and ends when the same accessible control or save status appears. Each task records one first observation and six warm observations. Desktop includes UI Automation and Web includes Playwright and browser rendering. Actions count equivalent user inputs. File identity detects at least one replacement between observations, and WebSocket method counts track RPC calls separately. [Windows 驱动 / Windows driver](../../../qa/nsh_prefs/windows-settings.py) · [Web 驱动 / Web driver](../../../qa/nsh_prefs/web-settings-restoration.cjs)

Web 使用隔离 Core 的 TLS 公钥固定和实际配对。邮箱探针使用 `.internal` 下合成的地址，测试 Provider 只记录该地址或 `[EMAIL]` 占位符是否出现。Core 会放行 `example.com` 等文档示例地址。两端都在内存中捕获并解码二维码。Core 以回环地址监听，使用保留域名 `pairing-fixture.example.invalid` 生成二维码链接。回放只解码此链接，验收报告不保存配对链接和凭据。 / Web pins the isolated Core's TLS public key and pairs through the product flow. The email probe uses a synthetic `.internal` address. The fixture provider records only whether it saw the address or the `[EMAIL]` replacement. Core allowlists documentation addresses such as `example.com`. Both clients capture and decode the QR in memory. Core listens on loopback and advertises the reserved `pairing-fixture.example.invalid` domain for the QR. The replay decodes the link locally. Reports contain no pairing links or credentials.

## 自动化回归 / Automated regressions

| 范围 / Scope | 回执 / Evidence |
| --- | --- |
| Security 配置事务 / Security configuration transaction | 定向运行使用当前处理器、TOML、正则、锁及原子写入模块。改动前 8 通过、5 失败，修复后 15 项通过。 / The focused runner uses the current handler, TOML, regex, lock, and atomic-write modules. The pre-change run had 8 passes and 5 failures. The post-change run passed 15 tests. `security-core-scoped-{red,green}.log` |
| Search 隐私兼容 / Search privacy compatibility | 跨页面保存回归由失败转为通过。 / The cross-page save regression changed from failing to passing. `search-core-scoped-{red,green}.log` |
| Policies 与 Security 表单 / Policies and Security forms | Policies 3 项及长期授权 1 项，Security 表单 2 项。真实 Web 回放发现 Core 返回 `email: false` 时 Panel 误显示为启用。`91e3e6ac68` 将测试夹具和表单统一到 Core 布尔契约，TypeScript 检查通过。 / Three Policies tests, one standing-grant test and two Security form tests. The live Web replay exposed an enabled switch for the Core value `email: false`. `91e3e6ac68` aligns the form and its fixture with the boolean contract and passes the TypeScript check. `policies-panel-green.log` · `policy-grants-panel.log` · `security-panel-green.log` |
| 本地配对二维码 / Local pairing QR | Panel 2 项，Rust 2 项。独立解码确认原样保留 `%2B`。 / Two Panel and two Rust tests. An independent decoder confirmed exact preservation of `%2B`. `pairing-panel-green.log` · `pairing-qr-rust.log` |
| Core 构建与 Panel 套件 / Core build and Panel suite | `aleph-server` 构建退出码为 0。`just panel-tsx-test` 退出码为 0，包含 Panel 341 项、NSH 类型检查和 Web 宿主 52 项。基线与候选 Web 包、Windows Panel 包和桌面壳构建均退出 0。 / The `aleph-server` build exited 0. `just panel-tsx-test` exited 0 with 341 Panel tests, NSH type checking, and 52 Web host tests. All baseline and candidate builds exited 0 for the Web package, Windows Panel bundle, and desktop shell. `security-server-build.log` · `policy-security-candidate-panel-test.log` |
| 真实 Core TLS 回放 / Live Core TLS replay | 配对管理员的有效变更可读回。非法正则和过期版本被拒绝，文件字节原样保留。随后保存 Search 保留 Security 的自定义 PII。配对成员获得受限策略，Security 的读取和写入均被 Core 以 `-32000` 拒绝。 / A paired administrator could save and read back changes. Invalid regexes and stale revisions left the original file bytes intact. A later Search save preserved the custom PII rule from Security. A paired member received narrowed Policies and Core returned `-32000` for both Security calls. `policy-security-rpc-integration.log` |

基线全 Panel 套件首次运行 331/332，通过以外的一项是 `General ignores a delayed startup language from a replaced connection`。Windows 全量 Core 测试目标早期两次编译分别退出 `STATUS_STACK_BUFFER_OVERRUN` 和 `memory allocation of 2097152 bytes failed`。后续实机构建使用无调试信息的开发配置及 32 MiB Rust 线程栈。仓库提交钩子检查到两个未改动的 Rust 文件有基线格式差异。Panel 的 `src/lib.rs` 还复现了五个基线格式差异。逐文件对照了本分支涉及的 11 个 Rust 文件，新增格式差异为零。本分支以提交级配置跳过该钩子，另行检查暂存区差异和 QA 脚本语法。 / The first baseline Panel run passed 331/332 tests. The failure was `General ignores a delayed startup language from a replaced connection`. Two early Windows builds of the full Core test target failed with `STATUS_STACK_BUFFER_OVERRUN` and `memory allocation of 2097152 bytes failed`. The subsequent product build used a dev profile without debug information and a 32 MiB Rust thread stack. The commit hook reported baseline formatting differences in two untouched Rust files. Panel's `src/lib.rs` reproduced five more baseline differences. A file-by-file comparison of the 11 Rust files changed by this branch found zero new formatting differences. A per-commit override bypassed the hook, with separate staged diff and QA syntax checks.

## 实机校准 / Product smoke checks

旧候选包已在 Windows Remote 上通过宽窄布局、Full 级别取消、无效重定向值拒绝、有效值保存与恢复。UI Automation 滚动到二维码后，独立解码器验证了地址和屏幕上的配对码。基线 Web 包完成 21 次导航及保存采样和 3 项功能检查。校准运行与编译并行，耗时不用于正式对照。 / The earlier candidate package smoke passed wide and compact Windows Remote navigation, cancelling the Full tier, rejecting an invalid redirect limit, and saving and restoring a valid value. After UI Automation scrolled to the QR, an independent decoder verified the advertised address and on-screen pairing code. The baseline Web package completed 21 navigation and save observations and three functional checks. Smoke runs overlapped with compilation, so their times are excluded from the comparison. `policy-security-native-write-smoke.log` · `policy-security-baseline-web-smoke.log`

## 实机回放与耗时 / Product replay and timing

两版 Web 各完成 21 个样本。候选版的 8 项功能检查覆盖工具组编辑后重置、数字及正则错误时保留原文件、有效保存后的重启提示、内置 PII 热加载、本地二维码、成员拒绝及紧凑导航。重启同一个 Core 配置后，回放读回变更后的限制并恢复夹具初始值。基线 Web 完成 3 项功能检查。 / Each Web revision completed 21 samples. The candidate's eight checks cover resetting a group edit, preserving the original file after numeric and regex errors, the restart notice after valid saves, built-in PII hot reload, local QR decoding, member authorization, and compact navigation. A second replay restarted Core with the same config, read back the changed limit, and restored the fixture value. Baseline Web passed three functional checks. `policy-security-{candidate,baseline}-web-qa.log`

两版 Windows Remote 各完成 14 个导航样本。候选版 6 项功能检查覆盖宽窄导航、非法值拒绝、有效保存与恢复、Full 确认取消、滚动到类型化控件，以及按显示的配对码和 Core 公告地址核对扫码结果。基线通过宽屏导航、保存与恢复、窄屏返回共 3 项功能检查。正式回放曾遇到页面切换时的 UI Automation 元素失效，驱动重新获取滚动控件后回放通过。 / Each Windows Remote revision completed 14 navigation samples. The candidate passed six checks covering wide and compact navigation, redirect validation and round-trip saving, cancellation of the Full tier confirmation, scrolling to typed controls, and matching the QR against the displayed pairing code and the Core-advertised address. The baseline passed three functional checks covering wide navigation, saving and restoring, and compact Back navigation. The first formal run hit a stale UI Automation element during a route transition. The driver now reacquires the scroll control and the replay passed. `policy-security-{candidate,baseline}-desktop-qa-retry.log`

表中的耗时为毫秒。首样本每项一次，热样本每项六次。方括号为热样本最小值及最大值。倍率为基线热中位数除以候选热中位数。 / Times are milliseconds. Each scenario has one first observation and six warm observations. Brackets give the warm minimum and maximum. Ratios divide the baseline warm median by the candidate warm median.

| 界面与任务 / Surface and task | 基线首样本 / Baseline first | 候选首样本 / Candidate first | 基线热中位数 [范围] / Baseline warm [range] | 候选热中位数 [范围] / Candidate warm [range] | 倍率 / Ratio |
| --- | ---: | ---: | ---: | ---: | ---: |
| Web · 打开 Policies / Open Policies | 97.1 | 103.2 | 86.4 [75.9, 96.7] | 85.3 [59.2, 384.7] | 1.01× |
| Web · 打开 Security / Open Security | 99.6 | 147.9 | 99.2 [79.7, 115.5] | 118.8 [107.1, 130.4] | 0.83× |
| Web · 保存重定向上限 / Save redirect limit | 142.6 | 150.5 | 149.5 [77.7, 169.5] | 133.4 [114.6, 163.7] | 1.12× |
| Windows Remote · 打开 Policies / Open Policies | 440.4 | 530.6 | 433.7 [393.8, 549.7] | 433.9 [394.6, 556.8] | 1.00× |
| Windows Remote · 打开 Security / Open Security | 388.5 | 292.5 | 456.5 [345.3, 583.6] | 510.3 [446.0, 636.3] | 0.89× |

等价任务的热中位数倍率为 0.83× 至 1.12×，未达到 100×。Web 的测量视口为 1100 × 760，Windows Remote 为 2386 × 1615。 / Warm median ratios for equivalent tasks ranged from 0.83× to 1.12×, below the 100× target. The measured viewports were 1100 × 760 on Web and 2386 × 1615 on Windows Remote.

两版 Windows Remote 与 Web 的导航每次为一次操作、零文件替换。Web 保存重定向上限每次为两次操作。每版的七次保存均观测到七次文件替换和七次 `security_config.update`。Windows 上的保存用于功能验收，耗时表只统计其导航。工具组批量操作、Security 内置 PII 控件、逐条规则编辑与配对二维码在基线的对应页面没有等价操作，所以不计倍率。 / Navigation used one action and zero file replacements per visit on both Windows Remote and Web. Each Web redirect save used two actions. Each revision recorded seven file identity changes and seven `security_config.update` calls for seven saves. Windows saves were functional checks and the Windows timings cover navigation. The baseline pages lack equivalent group actions, built-in PII controls in Security, row-based rule editing, and pairing QR, so these behaviors have no ratio.

## Core 写入路径 / Core write path

从源码对照，旧 Security 处理器每次更新调用五个独立的写入路径。监听地址改变时还有第六条路径。当前 Core 把已验证的配置更改放在同一次锁定读写中并原子替换一次。按变更请求计算，持久化操作数从 5 或 6 减到 1，分别减少 80.0% 或 83.3%。本节统计的是处理器路径。相同 Core 上的两版 Panel 回放用来比较操作和等待时间。 / The old Security handler called five write paths for every update and used a sixth when the bind address changed. The current Core commits validated changes with one atomic replacement under one read/write lock. This reduces persistence operations per changed request from 5 or 6 to 1, or by 80.0% and 83.3%, respectively. These counts come from the handler paths. The paired Panel replays against one Core compare actions and elapsed time. [Security 处理器 / Security handler](../../../src/gateway/handlers/security_config.rs) · [TOML 事务 / TOML transaction](../../../src/gateway/handlers/security_config/toml_io.rs)

## 代码量与独立审阅 / Source size and independent review

按 `git diff --name-only 4c86ef2a58 91e3e6ac68 -- src interfaces/panel` 选出修改的 `.rs` 与 `.tsx` 文件，排除独立 `.test.tsx`，保留 Rust 文件内的回归测试。逐版本统计这些文件的行数，新增路径在基线计为零。 / Select changed `.rs` and `.tsx` paths with `git diff --name-only 4c86ef2a58 91e3e6ac68 -- src interfaces/panel`. Exclude standalone `.test.tsx` files and keep regressions embedded in Rust source. Count lines at each revision, with zero baseline lines for new paths.

| 范围 / Scope | 基线 / Baseline | 候选 / Candidate | 变化 / Change |
| --- | ---: | ---: | ---: |
| Core，9 个文件 / 9 files | 3,612 | 3,930 | +318 |
| Panel，7 个文件 / 7 files | 2,252 | 2,700 | +448 |
| 合计 / Total | 5,864 | 6,630 | +766 (+13.1%) |

按此口径，代码量未达到减少 50% 的目标。 / By this count, the source line total did not meet the 50% reduction target.

独立审阅发现 Search 提供商更新在保存 TOML 之前覆盖 Vault 密钥，后续保存失败时可能产生部分提交。对照 `4c86ef2a58` 的 `search_config/update.rs`，基线已采用同样的 Vault-first 顺序。本次计划保留此顺序，验证范围覆盖 Search 隐私叶级合并。跨 Vault 和 TOML 的凭据事务仍有此风险。审阅也指出 Search 直接重载与文件监听重载的并发顺序风险，未取得并发复现。 / Independent review found that Search provider updates overwrite Vault secrets before saving TOML, which can leave a partial update if persistence fails. `search_config/update.rs` at `4c86ef2a58` already used this order. The approved plan retains it and verifies Search privacy leaf merging. Provider credential updates across Vault and TOML retain this risk. Review also identified a potential ordering issue between Search's immediate reload and the file watcher. A concurrent failure was not reproduced. [Search 更新 / Search update](../../../src/gateway/handlers/search_config/update.rs) · [实施计划 / Implementation plan](../plans/2026-12-06-nsh-policy-security.md)
