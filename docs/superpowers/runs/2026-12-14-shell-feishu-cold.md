# macOS 飞书冷预检 / macOS Feishu cold preflight

Apple Silicon，macOS 27.2.1。复用 `32662dc064` 工作树记录的 Core 测试程序、791 MiB 开发 Gateway 和 Feishu Provider。每个冷样本使用新安装，Core 用例执行真实发行清单与摘要检查。所有预检保持 5 秒 IPC 期限，无预启动或自动重试。 / Apple Silicon, macOS 27.2.1. The probes reused the recorded Core test program, the 791 MiB development Gateway and Feishu providers from the `32662dc064` worktree. Each cold sample used a fresh installation. The Core cases ran the real release manifest and digest checks. All preflights retained the five-second IPC deadline without prelaunch or automatic retry.

| 对照 / Control | 首次结果 / First invocation |
| --- | --- |
| 真实 Core，临时 `Test.app`，开发 Gateway，开发、发布、开发 Provider / Real Core, temporary app, development Gateway, development, release, then development provider | 0/3。用例总耗时 5.47、5.38、5.64 秒 / Test wall times of 5.47, 5.38 and 5.64 s |
| 真实 Core，发行 CLI 平铺布局，同一开发 Gateway 与发布 Provider / Real Core, flat installer layout, same development Gateway and release provider | 3/3。用例总耗时 0.52、0.13、0.13 秒 / Test wall times of 0.52, 0.13 and 0.13 s |
| 嵌套的签名 helper，实测可执行程序 IPC / Signed nested helper, direct executable IPC | 0/3。5 秒内未收到回复头 / No reply header within five seconds |
| 同一签名内束，使用真实 Core 检查内束 `Resources` 中的发行清单及可执行程序 / Same signed inner bundle, real Core checking the release manifest and executable in the inner bundle's `Resources` | 0/3。原样预检报错 / Original preflight error |

采样时，进程只有 `_dyld_start`，物理占用 96 KiB。直接 Python 和 Rust 探针绕开 Core 调用后，加入大型 Gateway 的 `.app` 仍产生约 4 秒至超时的首次 IPC 延迟。无 Gateway 的 `.app` 首次约 0.12 秒。临时补 `Info.plist`、对内外代码执行 `codesign --verify --deep --strict`，以及将 helper 放在 `Contents/Helpers/FeishuHelper.app`，均未取得稳定改善。 / The sampled process showed only `_dyld_start` and had a 96 KiB physical footprint. Direct Python and Rust probes reproduced the roughly four-second-to-timeout first IPC delay when the app contained the large Gateway. The app without the Gateway took about 0.12 s on first launch. Adding `Info.plist`, verifying the signed code with `codesign --verify --deep --strict`, and placing the helper inside `Contents/Helpers/FeishuHelper.app` did not produce a stable improvement.

[复跑脚本 / Rerun script](2026-12-14-shell-authority-live/macos_optional.sh) 在其余五个飞书用例之前单独执行首次安装的预检及回收用例。首次失败会立即退出。两组列表实测分别包含 1 和 5 项。每次独立调用创建并清理自己的安装。 / The rerun script runs the cold preflight and reaping case before the five other Feishu tests and exits on first-launch failure. The enumerated groups contain one and five tests. Each invocation creates and removes its own installation.

```bash
bash docs/superpowers/runs/2026-12-14-shell-authority-live/macos_optional.sh \
  "$CORE_TEST" "$GATEWAY" "$SANDBOX_PROVIDER" "$FEISHU_PROVIDER"
```

真实发布 Gateway 和完整发布 App 的冷启动尚未验证。以上回归使用近似安装布局，生产布局与预检实现未修改。正式归档的样本应在新目录展开，按发布流程核验签名，然后将 `ALEPH_FEISHU_7A_SERVER` 指向其 `Contents/MacOS/aleph-server`，仅执行下列首次用例。 / Cold launch of the actual release Gateway and full release app remains unverified. The regression uses a representative installation layout. Production layout and preflight code are unchanged. For each release archive sample, extract into a new directory, verify the release signatures, point `ALEPH_FEISHU_7A_SERVER` at its `Contents/MacOS/aleph-server`, and run the cold case below as the first invocation.

```bash
codesign --verify --deep --strict "$FRESH_APP"
HOME="$FRESH_HOME" TMPDIR="$FRESH_TMPDIR" \
  ALEPH_FEISHU_7A_SERVER="$FRESH_APP/Contents/MacOS/aleph-server" \
  "$CORE_TEST" --ignored --test-threads=1 \
  feishu_cold_prepared_child_reaps_and_abandoned_retirement_recovers
```
