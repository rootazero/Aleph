# Computer Use 发布验证续跑 / Release verification continuation

2026-12-03

**验证状态 / Verification status.** 本回执记录 `025ef259ed1dff37000950170ea317cfde256a68` 的发布验证。每条结论按实际运行结果更新。 / This receipt records verification of the pinned Computer Use change. Each result reflects the process and artifact actually exercised.

## 源码与隔离 / Source and isolation

| 项目 / Item | 标识 / Identity |
|---|---|
| Computer Use 基准 / Candidate | `025ef259ed1dff37000950170ea317cfde256a68` |
| 候选树 / Candidate tree | `0d1b765f430cf69d9b0627f09bcfcc6a06dbfebe` |
| 对照提交 / Control | `1fd8246a1290d23e066c9bd9600e2f3a7788a2c3` |
| 对照树 / Control tree | `9dd059a99e4635e850da6d5da27e9fd0e615663c` |
| `plugins` gitlink | `b35ad47fe8eec3196b2dee70e51eadeacf3a620c` |
| `skills` gitlink | `6c90f1b707378788e62db94ee00732f7b7feaa37` |
| `source-repos.tar` SHA-256 | `6c080de4afdde51dc59f91c41826c4e27299d0f1549b346e13889226ef3434f6` |

使用独立 `feat/computer-use-capability-provider` worktree 和 detached 基线 worktree。本机验收目录用 `$QA_HOME` 表示，即 `~/.cache/aleph-cu-025ef259e.I557TIO1`。两个 PVE 主机使用 `Debian-test` 和 `Windows-test`，经上轮固定的主机公钥验证，启用 `StrictHostKeyChecking=yes` 和 `IdentitiesOnly=yes`。所有 Gateway 实例使用隔离状态目录和 literal loopback。 / The candidate and control ran in separate Git worktrees. `$QA_HOME` denotes the private local evidence directory. The two PVE aliases used previously pinned host keys and isolated Gateway profiles.

## Core 全量对照 / Full Core comparison

| 运行 / Run | 通过 / Passed | 失败 / Failed | 忽略 / Ignored | 耗时 / Time | 进程退出 / Exit |
|---|---:|---:|---:|---:|---:|
| 原候选 / Pinned candidate | 22,391 | 50 | 28 | 229.85s | 101 |
| 对照 / Control | 22,360 | 50 | 28 | 184.08s | 101 |
| 更新测试守卫后 / Updated guard | 22,392 | 49 | 28 | 177.78s | 101 |
| 修复截图 RPC 后 / Screenshot RPC fix | 22,392 | 49 | 28 | 186.91s | 101 |

两次全量运行各自结束，失败名称集合完全一致。对这 50 个名称再逐个限时启动独立进程，两边逐项出口相同，42 项失败、8 项通过、零超时。较早回执的 17 项来自较窄的复跑。 / Both complete runs produced the same set of failed names. All 50 names were rerun in individually bounded processes. Each name had the same exit result on both revisions, with 42 failures, eight passes and no timeouts. The earlier set of 17 came from a narrower rerun.

默认测试线程栈下，本轮先在 `mounted_facade_admits_and_invokes_only_current_special_capture` 遇到栈溢出和 `SIGABRT`。隔离 `HOME` 后一次复跑又在录制编码夹具启动 `rustup` 时等待。采样指向 `recording.rs` 的 `encoder_image` 初始化，其他录制测试在同一 `OnceLock` 后等待。复跑显式使用已安装工具链的 `rustc`、`RUST_MIN_STACK=268435456` 和六个线程，全量运行结束，包含扩展测试。 / The default-stack attempt aborted on the named test. A second attempt with an isolated home waited for `rustup` during recording fixture initialization. The successful comparison pinned the installed compiler executable, raised the test thread stack and used six test threads.

```bash
export RUSTC="$(rustup which rustc)"
export PATH="${RUSTC%/*}:$PATH"
export RUST_MIN_STACK=268435456
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
# Run from each exact checkout. Use separate target and runtime directories.
CARGO_TARGET_DIR="$TARGET" cargo test --locked -p alephcore --lib --no-run
mkdir -p "$RUN/home" "$RUN/tmp"
python3 "$QA_HOME/run.py" "$RUN/core.log" 5400 \
  env HOME="$RUN/home" TMPDIR="$RUN/tmp" ALEPH_HOME="$RUN/aleph" \
  "$CORE_TEST_EXECUTABLE" --test-threads=6
python3 "$QA_HOME/core-exact-rerun.py" "$CORE_TEST_EXECUTABLE" \
  "$CHECKOUT" "$QA_HOME/branch-50-failed.txt" "$RUN/exact"
```

测试守卫 `every_production_dispatch_into_the_scoped_gate_is_scoped_by_a_call_identity` 在两边都遗漏了现有的 Desktop Gateway 入口。独立守卫对照复现旧清单漏记 `(2,1)`，更新后直接检查观察调用的 `with_call_identity` 及动作调用的 `ExecutionJournal::scope`。通过仅清理本轮工作区本地 crates 的 Cargo 产物，消除了基线和分支共用 target 时的路径包缓存冲突。Cargo 精确测试通过 1 项，日志见 `core-census-clean-local.log`。修正后再次跑完 22,469 项，失败名单仅移除了这条守卫。 / The census guard omitted two existing Desktop Gateway ingress paths on both revisions. The corrected guard checks the identity and journal wrappers and passed the integrated exact test after rebuilding the workspace crates. The subsequent full run removed only this guard from the failed-name set.

见 / See `core.log`, `core-stack.sample.txt`, `core-full-256m.log`, `core-baseline-full.log`, `branch-exact-results.json`, `baseline-exact-results.json`, `core-census-clean-local.log`, `core-final-full.log` and corresponding `.exit` records.

## macOS arm64 临时签名 / Temporary signing

使用同一张 14 天自签名 RSA 3072 code-signing 证书、相同 bundle ID `ai.aleph.qa.cu.i557tio1` 和相同 designated requirement。签名器在本机隔离钥匙串中运行，两个包各自经过 `codesign --verify --deep --strict`。QA 版使用独立 app 路径和独立设备身份。 / Both archives use the same temporary signer, bundle identity and designated requirement. Each passes strict recursive verification. They use a QA installation path and device identity.

| 资产 / Asset | SHA-256 | App CDHash |
|---|---|---|
| `aleph-cu-tcc-v1.zip` | `8a6032546e7b1b5744d061103f6803a3e5169b558c2e680f46d0b61c456c7343` | `741f7dd19fde023580c88bc02a2c955abc2de180` |
| `aleph-cu-tcc-v2.zip` | `2068f7e648ad0718ac869e4d2d34e39eff8248749c828be3afe7ac065d948cab` | `3e4fd15236064e3783f562a847c9c2f16a658cb8` |

临时证书 SHA-256 为 `38238f961a5b9379bb4d07d8f4a21b09f4fef9df0bf76bcc370c8510f27d969c`。两个 QA 钥匙串和导出的私钥已移除，保留公开证书和已签名资产。 / The temporary certificate has SHA-256 `38238f961a5b9379bb4d07d8f4a21b09f4fef9df0bf76bcc370c8510f27d969c`. The two QA keychains and exported private key were removed. The public certificate and signed archives remain.

v1 由 LaunchServices 启动。真实 Gateway 返回冷态发现、未配对拒绝、已配对成员拒绝、管理员权限查询及 provider ready。辅助功能与屏幕录制均未获授权。通过原生菜单 **Quit Aleph and Stop Server** 退出，分别观察到宿主结束、监听释放和 Core 结束。初次启动出现 `could not signal companion process group`，第二次相同包启动完成。`mac-bundled-core-direct` 另保留了直接运行包内 Core 的对照。 / The native v1 launch and menu-owned shutdown completed, with both TCC permissions initially ungranted. The first launch left a companion-retirement residual. A later launch of the same archive completed. The direct bundled-Core run provides a separate diagnostic comparison.

辅助功能授权后，v1 经配对 Gateway 发现独立 AppKit 窗口并读取真实输入框和 AX 引用。用户随后授予屏幕录制。v1 和同路径替换后的 v2 均读取到 `accessibility=true`、`screen_recording=true`。两版均经配对管理员执行真实窗口截图，Core 返回 168 × 125 PNG 的尺寸及 14,544 字符的 Base64 占位文本。两版均通过原生菜单退出，宿主、监听与 Core 均结束。两版之间未再次申请授权。临时证书验证的是同一测试签名身份的 TCC 行为。Developer ID 分发与公证仍须单独验收。 / After the operator granted Screen Recording, both temporary-signed revisions reported Accessibility and Screen Recording granted. Each captured the owned AppKit window via the paired Gateway, with a 168 × 125 PNG and a placeholder reporting 14,544 Base64 characters. v2 kept both grants on replacement at the same path. Both shutdowns used the native menu and closed the host, listener and Core. Developer ID distribution and notarization remain separate release gates.

既有包中的 `ScopedToolService` 把图片移入模型侧元数据，配对 `capabilities.desktop.screenshot` 只序列化结构化值。修复在桌面截图 RPC 响应中放回图片字节。Gateway 精确测试解码了显示器与窗口截图的 PNG 并检查尺寸。MCP 图片元数据回归通过，Core 全量复跑的 49 个失败名称与修复前完全一致。 / The signed archives used the legacy Core, which returned an image placeholder to the paired RPC. The screenshot RPC now returns the encoded bytes. The Gateway regression decoded both PNG variants, the MCP metadata regression passed, and the full Core run retained the same 49 failing names.

另用源码重建的 Core、来自签名包的 provider 和独立监听端口，对实际 AppKit 窗口执行配对截图。客户端收到 168 × 109 PNG，解码后 SHA-256 为 `972839b8fd722de4097532c9efc186b8a5a2c7c05bff76f9856fb78932b6bd67`，Core 实际退出 0。本段验证了修复后的 RPC 字节交付。 / A separate source-built Core using the signed provider payload returned a decodable 168 × 109 PNG from an owned AppKit window. The paired client hashed the decoded bytes, and Core exited 0. The signed replacement test above provides the TCC evidence. See `mac-screen-rpc-validation.log`, `mac-screen-rpc-final/{gateway.json,server.exit}`, and `core-screen-rpc-final-comparison.json`.

```bash
python3 "$QA_HOME/mac-package-run.py" "$QA_HOME/mac-signed-final" baseline
# Grant Accessibility to Aleph CU TCC QA in System Settings.
python3 "$QA_HOME/mac-package-run.py" "$QA_HOME/mac-signed-final" granted --expect-accessibility
python3 "$QA_HOME/mac-package-run.py" "$QA_HOME/mac-signed-final" replacement --expect-accessibility
# For the two existing signed archives, validate the legacy RPC response and both TCC grants.
ALEPH_QA_EXPECT_LEGACY_IMAGE_MARKER=1 \
  python3 "$QA_HOME/mac-package-run.py" "$QA_HOME/mac-signed-final" restore --expect-tcc
ALEPH_QA_EXPECT_LEGACY_IMAGE_MARKER=1 \
  python3 "$QA_HOME/mac-package-run.py" "$QA_HOME/mac-signed-final" replacement --expect-tcc
# Run the repaired source-built Gateway with the signed provider payload.
python3 "$QA_HOME/mac-screen-fixed-core.py" "$NEW_RUN" "$BUILT_CORE"
bash "$QA_HOME/core-screen-rpc-final.sh" "$CHECKOUT"
```

见 / See `mac-sign-final.log`, `mac-signed-final/signatures.json`, `mac-tcc-run/baseline-1796268212010925000/{gateway.json,run.json}`, `mac-tcc-screen-continuity.log.exit`, `mac-tcc-run/{granted-1796280139212026000,replacement-1796280146802134000}/{gateway.json,run.json}`.

两版临时签名包另用同一路径、独立资料目录完成 v1 → v2 → v1，随后以 v1 启动停机快照的副本。四次启动都由同一个已配对管理员通过 `users.me` 和 `chat.history` 读回同一条消息，四次菜单退出后都在 SQLite 中只读查到该消息一次，并通过 `PRAGMA integrity_check`。停机快照中的 `sessions.db` SHA-256 为 `da63a52bdf62b3fc863995d79f497584be3ba97c1de4c55d1d301afbafab6cfc`。脚本真实退出 0，见 `mac-sqlite-swap-r2.log.exit` 和 `mac-sqlite-swap-1431ceb8-46b8-4ad6-a620-b1a8f770f235/receipt.json`。 / The same two signed archives ran at one installed path in a separate profile. All four launches, including rollback and stopped-snapshot restore, reopened one SQLite-backed conversation with the same paired administrator and read the message exactly once. All four stopped databases passed integrity checks.

```bash
python3 "$QA_HOME/mac-sqlite-swap.py" "$QA_HOME/mac-signed-final"
```

## PVE 整包 / PVE packages

Debian 13 x86_64 的构建容器固定为 Ubuntu 24.04 amd64 基础镜像 `sha256:562111b88caa79c71391c0c4d3c2114a7d5c35915c20561fd893cb1e07929e6b`，构建工具镜像 `sha256:bd3b1d444edb73ca9cd64dffff71a2c41337e9bda92826a4d0f3e0b02733b1f9`。在内核记录确认本次 rustc 被 OOM 回收后，加用了两块本次专属 ext4 swap。Rust release 完成后两块均已卸载并移除，复核主机 swap 为零。 / The Linux package uses the pinned Ubuntu amd64 build environment. Two run-owned swaps were created after a confirmed compiler OOM and both were removed after the Rust release build.

Windows x64 初次构建在 `src/gateway/pty/provider_install_windows.rs` 触发 `E0277`，`Trust` 持有 `LocalAllocation(*mut c_void)`，使共享 provider 状态缺少 `Sync`。基线在该文件内容相同。保留诊断后结束了单一所属 rustc，初次构建实际退出码为 1。修复 `6e2f78414472f723ce37507f1c93f074122531cf` 将 Windows SID 复制到有对齐保证的自有缓冲区。恢复构建独立记录，其产物归属修复提交。 / The pinned Windows build could not compile. The SID ownership fix was committed locally and transferred as a checked Git bundle. A successful recovery build would produce assets for the fix commit.

| Windows 恢复材料 / Recovery artifact | Identity |
|---|---|
| tree | `cd33014c2febc1896e6b9fa0c7c46715a1f2b0da` |
| `windows-sid-fix.bundle` SHA-256 | `3e378d3f8f1b3a03aaf71db60ff23f08d56e5d8c1cda95e8c17670b7b55c81f9` |

### Debian 实机 / Debian runtime

`Aleph-26.9.1-linux-x86_64.tar.gz` 由正式打包脚本生成，PVE 和本机校验的 SHA-256 均为 `44b2f62b043a1f7e12448aa74f70b394577680755d747aedee7b358b15b5520d`。主机原有监听保持运行，本轮使用独立网络命名空间，先启用 loopback，再以原 UID `zou` 运行独立 Xvfb、Openbox 和 D-Bus。已按窗口 PID 核对可见 NSH 与 GTK 夹具，IBus 以 `n i` 和空格经历预编辑并提交 `你`。 / The stock Linux archive matched at both ends. The run preserved the real user ID and used a private network and desktop session. The stock NSH window and GTK fixture were visible, and libpinyin committed `你` after preedit.

配对链路验证了冷态可发现、未配对拒绝、配对成员拒绝、未经 ScopedToolService 的原生写入拒绝、配对管理员启动及读取 AX 引用。X11 窗口 ID 限定快照返回 `window_scope_unsupported`，成功用独立 GTK 进程 PID 按应用范围定位唯一输入框。 / The packaged Gateway exercised discovery, the refusal cases, administrator activation and native AX references. The X11 window-bound snapshot returned `window_scope_unsupported`. The successful action used the verified PID and the fixture's unique field.

断连运行 `r.tgr64H` 在一次 `allow-once` 审批后，GTK 文本变更回调先记录已写入的唯一值，再校验 provider 路径、UID 和 Core 父进程，经 pidfd 终止且等到 provider 退出后才返回回调。Gateway 返回 `state=unknown` 和 `delivery_unknown`，同一请求返回同一回执，GTK 写入计数保持一。新的观察被拒，`unsettled_targets=1`，provider 退出后无从确认持有输入已清理。宿主的关窗没有停止进程，验证归属后向该宿主发 SIGTERM，实测退出码 0。向 Core 写入停机字节后监听关闭，随后 Core 实际退出 1 并记录上述残留。 / In the fault run, the GTK callback recorded exactly one native write before terminating the owned provider and waiting for its death. Gateway returned `delivery_unknown`, kept the same receipt on replay and fenced further observation. The host stayed alive on window close and exited 0 after a scoped SIGTERM. Core closed its listener and exited 1 with the observed retirement residual.

对照运行 `r.GaBHHt` 保留 provider，GTK 也只写入一次。Gateway 返回 `succeeded` 和 `effect=confirmed`，重放返回同一回执，后续读取返回实际写入值，`unsettled_targets=0`。宿主退出 0，Core 监听在 `03:58:09.074285294Z` 关闭，进程随后在 `03:58:09.075799457Z` 退出 0。两次准备运行遇到 GTK 宿主窗口未映射，Core 清理退出 0。 / The no-fault control confirmed one native write, an identical replay receipt and native readback, with no unsettled targets. The host and Core both exited 0. Two setup attempts stopped at the GTK host window check and shut down their Core normally.

```bash
# Run from the isolated source and fixture directories already verified on Debian.
bash linux-package-run.sh prepare native
bash linux-package-run.sh prepare loss
```

复跑 `r.R2Wsic` 先实际核对配对管理员身份，再把 IBus 提交的 `你` 通过同一整包 Gateway 的 `chat.send` 发送，取得会话和运行 ID。Core 停机后，用 SQLite 3.46.1 在 Core 锁定的 SQLite 3.53.2 所写事件库中只读查到这条消息一次。脚本、宿主、Core 实际退出均为 0。早先的 `r.TUbWqq` 验证了 literal loopback operator 的持久化路径。 / In `r.R2Wsic`, a verified paired administrator sent the native IBus commit through the packaged Gateway. After shutdown, SQLite 3.46.1 found one matching event in the database written by the Core's pinned SQLite 3.53.2. The runner, host and Core each exited 0. The earlier run exercised the loopback operator path.

见 / See `linux-asset/SHA256SUMS`, `linux-asset/{r.GaBHHt,r.tgr64H}/{gateway.json,native-effect.json,ibus-commit.json,listener-closed.txt,core-exited.txt,desktop.exit,core.exit,core.log}`, `linux-asset/r.tgr64H/native-delivered.json` and `linux-asset/r.R2Wsic/{ibus-gateway.json,ibus-sqlite.json,result.exit,desktop.exit,core.exit}`.

### Windows 实机 / Windows runtime

标准恢复构建越过原 `E0277` 并生成 Core 对象，归档 `libalephcore-24872b49c56b2e4b.rlib` 时遇 Windows `os error 112`（磁盘空间不足），实际退出 1。第二次使用同一源码、单构建作业，仅将 `alephcore` 的 release `opt-level` 降为 1。该构建生成了 16 个 Core 对象（554 MiB）及元数据（487 MiB），在归档 `libalephcore-ca6d417ecd93e2a0.rlib` 时再次遇 `os error 112`，实际退出 1。结束后 C: 仅余约 1.8 GiB，测试机唯一可写卷所在磁盘无未分配空间。这两轮均未产出 Windows ZIP 或 Setup。 / Both pre-cleanup recovery builds compiled past the original type error and generated Core objects. The stock recovery and the Core-only `opt-level=1` retry each exited 1 at library archiving with Windows disk error 112. Neither run produced a Windows ZIP or Setup.

见 / See `windows-recovery-assets/build-evidence/{build,stock-recovery-build,constrained-build}.{log,exit}`.

复测前清理了本次与前次 S6 的可再生成测试缓存。C: 可用量从 1,845 MiB 增至 59,579 MiB。保留安装、源码、工具与历史日志。之后在已登录 `zou` 的 `Interactive` / `Limited` 任务中，从空 Cargo 缓存重建 `6e2f78414` 的标准 x64 MSVC release，使用锁定依赖和正式打包脚本。 / The follow-up removed regenerated test caches for this run and S6, increasing free space on C: from 1,845 to 59,579 MiB. The installed app, sources, tools and historical logs were retained. The clean build uses stock x64 MSVC release settings and the stock package script under the logged-in `zou` account.

清理后，五个发行二进制在标准 release 配置下编译完成，Core 编译用时 108 分 52 秒。打包子进程实际退出 0。`Aleph-26.9.1-windows-x86_64.zip` 大小为 112,938,704 字节，本机与远端 SHA-256 均为 `c7b5f6a9df8b95a9ec52137ce031a0537dc9ed66721a74f55b94686481258d8f`。打包器生成 `Aleph.iss`，并报告测试机缺少 Inno Setup 6。 / After cleanup, all five release binaries built under the stock profile. The Core build took 108 min 52 s and the package command exited 0. The 112,938,704-byte ZIP matched the SHA-256 above on both hosts. The packager emitted `Aleph.iss` and reported that Inno Setup 6 was unavailable.

首次交互运行使用 `Aleph` 解包目录和同级 `aleph` 私有配置目录。Windows 默认按大小写不敏感解析，配置创建在启动任何子进程之前失败。复跑改用 `aleph-profile`，启动器分别收集 Python 标准输出、错误输出与实际退出码。后续两次夹具失败分别定位为 Python 普通字典中 `SystemRoot` 的大小写查找，以及批准凭据需同时校验 Windows 窗口 ID 和 PID。修正均在验收脚本中，所有复跑使用同一 ZIP。 / The first interactive run failed before launching a child because Windows treated its sibling `Aleph` package and `aleph` profile directories as the same path. The launcher now captures Python stdout, stderr and its actual exit code. Two subsequent fixture failures identified case-sensitive `SystemRoot` lookup in a plain Python dictionary and the need to match the exact Windows window ID alongside the PID in the approval. The fixture fixes used the same ZIP throughout.

`qa-20261203-clean-r4` 在 `zou` 的 Console Session 1（`Interactive` / `Limited`）通过。WebView2 宿主显示实际窗口。冷态发现、未配对和普通成员拒绝、直接写入拒绝、配对管理员启动第 1 代 provider 均经实际 Gateway 验证。一次审批绑定 WinForms 的 PID 和 HWND；UIA 只写入一次，回执 `succeeded`、`submitted`、`confirmed`，重放返回同一回执，随后重新读取实际值，未留下未决目标。Microsoft 拼音产生两次原生组合消息、预编辑 `ni`，提交 `你`；配对管理员发送后，Core 停机 SQLite 找到一条对应事件。验收、拼音夹具、WinForms、Core 实际退出均为 0。宿主响应窗口关闭后隐藏，夹具对所属 PID 执行显式终止并记录退出 1。监听关闭与 Core 退出分别记录为 `09:27:50.371863Z` 和 `09:27:50.371890Z`。 / The packaged WebView2 host displayed a real window in the unelevated console. The Gateway proved cold discovery, denials and paired startup of generation 1. One approval bound to the verified PID and HWND produced exactly one UIA write, a confirmed receipt, identical replay and a fresh read with zero unsettled targets. Microsoft Pinyin emitted two native composition messages, preedited `ni`, and committed `你`. A paired administrator sent it, and stopped SQLite contained one event. QA, the Pinyin child, the WinForms child and Core exited 0. Closing the host window hid it; explicit termination of the verified host PID yielded exit 1. Listener closure and Core exit were measured separately.

`qa-20261203-clean-r4-zip` 实际退出 0。先启动 S6 独立回退资产 `cda5c86359d014ddb00f0dbe8d9a3cd09da0152f`（ZIP SHA-256 `597e118b4ccc178080be8d5d5514bebc322e94147409d31ffadab72d748a6ce6`），再把当前 ZIP 替换到同一隔离安装路径，回退至旧 ZIP，最后以当前 ZIP 启动独立停机快照。四阶段的整包 Core 均退出 0、监听关闭、SQLite 完整性检查通过，并经实际配对身份读回同一条 `你`。停机快照 SHA-256 为 `da63a52bdf62b3fc863995d79f497584be3ba97c1de4c55d1d301afbafab6cfc`。 / The ZIP swap check exited 0. It booted the separate S6 rollback asset, replaced it with the current ZIP at the same isolated install path, rolled back, and booted the current ZIP against a separate stopped snapshot. In all four phases, the packaged Core exited 0, released its listener, passed SQLite integrity checking and returned the same message under the original paired identity.

见 / See `windows-recovery-assets/qa-20261203-clean-r4/{recovery-build.log,clean-test-caches.log,gateway.json,native-effect.json,pinyin-native.json,pinyin-gateway.json,run.json,qa-20261203-clean-r4.exit}` and `windows-recovery-assets/qa-20261203-clean-r4-zip/{receipt.json,qa-20261203-clean-r4-zip.exit}`.

恢复构建实际退出 0 后，可从本机核对 ZIP 和可用 Setup 的哈希，在 `zou` 的交互会话调度验收，再读取真实子进程结果。每次使用未用过的 `$RUN_ID`。 / Once a recovery build has exited 0, the asset launcher verifies both ends of the transfer and schedules QA in the logged-in `zou` session. Use a fresh `$RUN_ID` and collect the actual child results.

```bash
python3 "$QA_HOME/windows-recovery-asset-and-qa.py" "$WINDOWS_KNOWN_HOSTS" "$RUN_ID"
python3 "$QA_HOME/windows-collect-qa.py" "$WINDOWS_KNOWN_HOSTS" "$RUN_ID"
python3 "$QA_HOME/windows-queue-zip-swap.py" "$WINDOWS_KNOWN_HOSTS" "$RUN_ID" "$ZIP_SWAP_RUN_ID"
```

在整包启动前，`zou` 的非提权控制台通过了独立 WinForms 拼音预检。第一次中文布局仍处于英文输入模式；复跑在确认夹具仍独占焦点后切换输入模式，收到真实 `WM_IME_COMPOSITION` 的 `ni` 预编辑并由空格提交 `你`。真实退出码为 0，证据见 `windows-recovery-assets/pinyin-preflight-r2/`。 / The logged-in unelevated `zou` console passed the native Pinyin preflight in an independent WinForms fixture. After switching the input mode with verified fixture focus, it received the native `ni` composition and committed U+4F60 on space. The child exited 0. The packaged-application runtime is measured separately.

固定源码的会话文件入口是 **Download**（`interfaces/panel/modules/chat/ConversationFiles.tsx`）。S6 的原生 Save As 来自 `1cb2dcc14`。通过 `git show 3cf03069e:docs/superpowers/runs/2026-12-01-nsh-s6-final-package-receipt.md` 可读取 S6 整包的取消、字节校验与临时文件清理回执。 / The pinned panel exposes Download. The S6 package's native Save As implementation comes from `1cb2dcc14`. The Git command above retrieves the S6 receipt for cancellation, byte verification and temporary file cleanup on that package.

## Chromium TLS 与设备接续 / Chromium TLS and device continuity

用同一源码的 NSH Web Panel 产物配合已校验的 Debian 发行包 Core。`panel-web.tgz` 的本机和 PVE SHA-256 均为 `17c7efe277ae6d91888c015fe600c685881228061b836d3b13746dded31f3435`。Chromium 156.0.8078.114 在独立网络和浏览器资料目录中运行。开发 CA 只导入本轮 NSS 库，按证书 IP SAN 校验 `127.0.0.1`。受信代理使用 `qa/nsh_s2_shell/reverse_proxy.go`。 / Chromium used the stock Linux Core with the separately built, same-source NSH Web Panel. The fixture imported the development CA into its private NSS database and checked the certificate's IP SAN. The trusted proxy used the tracked S2 fixture.

在原生 TLS 和受信代理两条路径分别以 390 和 1100 像素宽度加载 `/v1/panel/`。四种组合均读到同源 `Secure`、`HttpOnly`、`SameSite=Strict` Cookie，页面 JavaScript 无法读到该 Cookie。经二进制帧 WSS 握手取得设备 `subject` 并查到 `health=healthy`，旧票据再用返回 401，重载后设备 `subject` 相同。四个 Chromium 与两个 Core 进程均退出 0。代理收到夹具发出的 SIGTERM 后的实际退出码为 143，整轮夹具退出 0。 / Both TLS paths passed at both viewports. Each confirmed the same-origin cookie attributes and JavaScript exclusion, a working framed WebSocket with a paired subject and healthy Gateway, a 401 response on ticket reuse and subject continuity on reload. All Chromium and Core children exited 0. The proxy exited 143 after the fixture's SIGTERM, and the fixture exited 0.

```bash
# Build the Web Panel from the pinned source, then archive Aleph Panel and write its SHA-256.
nsh check interfaces/panel
nsh package --target web -o "$QA_HOME/panel-web" interfaces/panel
CGO_ENABLED=0 GOOS=linux GOARCH=amd64 go build -o "$QA_HOME/reverse-proxy-linux" qa/nsh_s2_shell/reverse_proxy.go
# On Debian, stage the verified assets and certutil from libnss3-tools in browser-tools/.
bash linux-chromium-tls.sh prepare
```

见 / See `panel-web-build.log.exit` and `linux-asset/tls.kZt012/{result.exit,native/core.exit,proxy/core.exit,proxy/proxy.exit,{native,proxy}/{390,1100}/browser.json}`.

## 复跑脚本 / Reproduction scripts

`$QA_HOME/computer-use-release-repro.tar.gz` 只包含脚本，SHA-256 为 `f0854e11173338b2a5656218b280561e9bc157eb1ecfefda0642a4f42a459230`。源码对象包、Windows 恢复 bundle、签名资产和私有日志单独留存。可用 `ALEPH_QA_KNOWN_HOSTS_DIR` 指定上轮固定的公钥文件目录，设备凭证由每个私有 Gateway 运行目录现场生成。 / The script archive has the SHA-256 above. Source objects, the Windows recovery bundle, signed assets and private logs are stored separately. The SSH wrapper accepts the directory containing the established host keys, and the fixtures provision their own private device credentials.
