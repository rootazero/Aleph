# Development Guide

> 构建 / 验证 / 工具链 / 分发 / 进程 / 文件工具的工程层操作手册。**Tier 1 只放指针**；详情在这里。

---

## 构建命令

| Command | Description |
|---------|-------------|
| `cargo run --bin aleph-server` · `cargo check -p alephcore` | Start server (debug) · quick compile check（**只验证了仓库的一小半**，见下方验证集） |
| `just dev` · `just build` | Dev server（先重建 WASM）· Release build (WASM + server) |
| `just shell-dev` · `just shell-build` | NSH 开发入口 · 含 server 的桌面整包 / NSH development and package |
| `just test-all` · `just clippy` · `just wasm` | 全量测试（core + desktop + proptest + 共享 crate）· Lint · 唯一编译 Panel **出厂形态**的命令 |
| `just verify-build` · `just release YY.M.D` | CI 验证三产物三平台能否构建（不打 tag）· **发版**（需先写 changelog）→ [RELEASE.md](RELEASE.md) |

---

## 最小可信验证集 — 七条命令，不是一条

```
cargo test -p alephcore --lib --no-run
cargo test -p alephcore --bins            # alephcore 里唯一真跑而非 --no-run 的一条：--lib 带不到 src/bin/ 下那些测试
                                          # （含钉住 boot 无条件 install_policy/install_ledger 的 census）
cargo test -p alephcore --features test-helpers --test '*' --no-run   # --all-targets 只展开 target 不展开 feature
cargo test -p aleph-panel --lib --no-run  # check 看不见它的 #[cfg(test)]；曾整程编译不过
just test-shared                          # shared-ui-logic（两种 feature 形态）/ aleph-protocol / aleph-tui / aleph-cli 的测试：
                                          # -p alephcore 从不编译依赖的 #[cfg(test)]，共享核的 reducer / G2 只由它和 CI 的 Run shared crate tests 跑
cargo check -p aleph-desktop-{macos,windows,linux}   # 跨平台改动要 check 那个目标的限肢 crate
cargo clippy --workspace --all-targets    # 先 just _stage-shell-placeholders；--all-targets 展开 target、
                                          # --workspace 展开 package（无 default-members ⇒ 默认只 lint 根 crate）
```

- **`cargo check` 不编译 `#[cfg(test)]`**——删 `pub fn` / 字段的同一笔里必须跑 `cargo test --no-run`；改动 `interfaces/tui/` `interfaces/cli/` `shared/ui_logic/` `shared/protocol/` 的同一笔里跑 `just test-shared`（**上面那条 `--workspace` clippy 会 lint 它们，但 lint 不是测试**；CI 的路径过滤不含 `interfaces/tui/**` `interfaces/cli/**`，只改那两处的提交在 CI 上不触发它）。
- **`interfaces/webchat/` 有任何改动（哪怕不是你改的）就跑一次 `cargo test -p aleph-panel --lib`**——这个 crate 的**语义合并冲突是常态形状**（一侧的类型 + 另一侧的调用点，git 不报冲突、两边单独看都完整）。修完**先看警告再看错误**：`unused variable` 说明那半边根本没有调用者，正解是 CUT。只改 Panel 时用 `just wasm`——它是唯一编译**出厂形态**的命令。
- **NSH 玻璃组件**　在仓库根目录运行 `python3 scripts/check_nsh_glass.py`，隔离检查组件依赖、测试和示例构建。使用 `nsh run packages/nsh-liquid-glass/example` 查看[独立示例](../../packages/nsh-liquid-glass/README.md)。GTK 宿主使用进程环境 `GDK_DISABLE=vulkan`。在临时副本把 `example/Capture.fixture.tsx` 改名为 `example/Capture.test.tsx` 后按平台执行真实目标测试。用 [glass_platform.py](../../qa/nsh_s3_chat/glass_platform.py) 比较 16 组成对实拍。Windows 与 Linux 的产品复测用 [glass_desktop.py](../../qa/nsh_s3_chat/glass_desktop.py) 核对输入、弹窗、缩放和进程开销。每轮须保留草稿并取得 20 次按键、6 次滚动、3 次弹窗的有效响应。缺样时保留原始诊断，采集和 `--summary` 都会失败。顶层 P50/P95 包含首次操作。`first` 单列每轮前两键、首次滚动和首次弹窗，`repeat` 用于诊断后续操作。`probes` 记录注入、抓图、像素阈值与首次过阈时间，不能据此推算显示帧间隔或选项可操作时间。仅点击“选择对话模型”。Linux 和 Windows 可用 `--model-fixture` 启用隔离回环模型。普通采集结束后校验 Core 目录，按 `popup_outcome` 分开汇总可选、空列表和错误页。步骤见 [QA 说明](../../qa/nsh_s3_chat/README.md)。Android 采集前用 [glass_android.py](../../qa/nsh_s3_chat/glass_android.py) 核对隔离模拟器。Android 使用 `example/MobileCapture.fixture.tsx`，按档独立采集，再用 `--platform android --verify-geometry` 检查 16 对镜片与裸背景的轮廓。见[双驱动实测](../superpowers/runs/2026-12-28-nsh-liquid-glass-phase-6.md)。命令、环境与回退检查见[三期验证](../superpowers/runs/2026-12-25-nsh-liquid-glass-phase-3.md) · [四期系统侧栏、跨端计时和 Android 折射限制](../superpowers/runs/2026-12-26-nsh-liquid-glass-phase-4.md)。[聊天集成实测](../superpowers/runs/2026-12-25-nsh-liquid-glass.md)另需本机桌面、辅助功能与屏幕录制权限。
- **跳到底部**　使用 `glass_scenes.py --bottom` 和相同的服务、宿主及输出参数。离开末尾时核对 36 点单箭头按钮，点击后核对控件消失与内容复位。这些计数仅适用于 macOS，磨砂视图应为 11 → 12 → 11，实色保持 0。
- **语音与发送切换**　给 `qa/nsh_s3_chat/glass_scenes.py` 增加 `--action`，在二期宿主验证空框、输入和清空时只有一个 36 点操作，输入框位置和玻璃数量保持稳定。默认浅色磨砂场景还检查语音球和箭头的像素覆盖率。
- **选择器与导航回归**　运行 `python3 -B scripts/check_nsh_selectors.py --json` 确认每处调用的用途。新入口要在检查脚本中分类并补交互测试。运行 `python3 -B -m unittest discover -s qa/nsh_s3_chat -p 'test_glass_macos.py'` 验证证据判定。实机用 [glass_scenes.py](../../qa/nsh_s3_chat/glass_scenes.py) 检查开合与高亮，追加 `--stress` 复测大字号和长列表。首版九块玻璃用 `--v1`，早期零玻璃宿主才用 `glass_macos.py --baseline`。详见[二期操作和对照](../superpowers/runs/2026-12-25-nsh-liquid-glass-phase-2.md)。
- **桌面宿主检查 / Desktop host check**：`cargo check -p aleph-nsh-shell`。Linux 安装 [NSH 系统依赖](LINUX_DESKTOP.md) 后编译。
- 验证是怎么骗你的（数字 / 仪器 / 扫描边界 / 闸 / 命令陷阱）→ [FEATURE_LOCATOR 附录 C](FEATURE_LOCATOR.md) · 触发器 → 附录 E.10。

### Core 回归复验 / Core regression verification

新工作树在构建前运行 `git submodule update --init --recursive -- skills plugins`，核对 `git submodule status -- skills plugins`。Core 会把这些资源编入产物。若已有产物在空目录下构建，先在该工作树的独立目标目录运行 `cargo clean --locked -p alephcore`，再重建。将完整的库测试输出交给 [回归检查器](../../scripts/check_core_regressions.py)，用 [CI](../../.github/workflows/aleph-core-ci.yml) 同一平台参数核对结果。

Initialize both pinned submodules before building a new worktree. They supply embedded resources. If the worktree previously built with empty directories, clean the Core package in its isolated target directory and rebuild. Use the platform argument from CI to check the complete library test log.

### Gateway crash recovery QA / Gateway 崩溃恢复验收

`qa/resume_boundary/run.sh` runs the real Gateway against an isolated home and a mock provider. The `replay-original`, `replay-claim` and `replay-entry` stages build with `test-helpers` to pause at three durable replay boundaries. `replay-denied`, `replay-withheld` and `replay-identity` exercise the refusal paths. Run `denied`, `parked` and `attribute` for the existing repair behavior. Use `SKIP_BUILD=1 ALEPH_QA_SERVER_BIN=/path/to/aleph-server` to select a previously built executable.

`qa/resume_boundary/run.sh` 在独立主目录内运行真实 Gateway，并连接模拟模型服务。`replay-original`、`replay-claim` 与 `replay-entry` 使用 `test-helpers` 构建，在三个持久化边界暂停。`replay-denied`、`replay-withheld` 与 `replay-identity` 验证拒绝路径。运行 `denied`、`parked` 与 `attribute` 验证既有修复行为。可使用 `SKIP_BUILD=1 ALEPH_QA_SERVER_BIN=/path/to/aleph-server` 选择已构建的可执行文件。 [Evidence / 证据](../superpowers/runs/2026-12-04-zahir-production-replay.md)

---

## 工具链与版本

- 根目录的 `rust-toolchain.toml` 将本地和 CI 的构建工具链固定为 **Rust 1.101.0**，同时安装 `rustfmt`、`clippy` 和 `wasm32-unknown-unknown`。`Cargo.toml` 在 `[workspace.package]` 和 `[package]` 中声明最低支持的 Rust 版本（MSRV）为 `1.99`，Panel 继承工作区声明。变更构建版本时同步更新中英文 README。
  Local builds and CI use Rust 1.101.0 from `rust-toolchain.toml`, including rustfmt, Clippy, and the WASM target. The workspace and core declare Rust 1.99 as the minimum supported version. The Panel inherits this baseline. Keep both READMEs in sync with the build toolchain.
- **Protobuf 编译器**：通信库构建需要 `protoc`，应在 `PATH` 中可用或由 `PROTOC` 指定；先用 `protoc --version` 验证。Arch 安装 `protobuf`，Ubuntu/Debian 安装 `protobuf-compiler`，macOS 安装 Homebrew 的 `protobuf`，Windows 安装 `protoc`（与 CI 配置一致）。
  Channel-library builds require protoc on PATH or through the PROTOC environment variable. Use the distribution's protobuf compiler package; CI already installs it on all three platforms.
- **WASM 工具配套**：`wasm-bindgen-cli` 必须与 `Cargo.lock` 中的 `wasm-bindgen` 库版本一致；升级库时同步更新 CLI，再执行 `just wasm`。
  Match wasm-bindgen-cli to the resolved wasm-bindgen library version before building the production Panel assets.
- **CalVer `YY.M.D`**（两位年、月/日不补零，如 `26.5.21`；同时是合法 semver 并满足 Windows MSI 约束），每天最多一个版本。**VERSION 文件是唯一版本源**——`build.rs` 读取 → 注入 `ALEPH_VERSION` → 代码用 `env!("ALEPH_VERSION")`；**禁止**硬编码版本号，**禁止** `env!("CARGO_PKG_VERSION")`。Panel System Info、Gateway 版本、MCP/ACP 协议版本、CLI `--version`、release tag 全读它。发版走 `just release YY.M.D` → [RELEASE.md](RELEASE.md)；Windows 构建前置依赖 → [WINDOWS_RUNTIME.md](WINDOWS_RUNTIME.md)。

---

## 会话旋钮 (Session Knobs)

**正交**的会话旋钮：执行档位 / 会话模式 / 推理档 / 记忆模式 / 模型 pin / 繁忙输入。**别在这里维护一个数目**（上一版标题写着「三根」而表里早就不止三行）。除繁忙输入外共用一套机制（值住在 `SessionMetadata.identity_meta.custom[<key>]`，precedence **请求 > 会话 > 全局**，解析在 `src/gateway/execution_engine/turn_*.rs` 的孪生模块里）。表、每根的"谁在拨"、以及**加一根新旋钮要动的每一处**全在 [SESSION_KNOBS.md](SESSION_KNOBS.md)。

`[sandbox.command_policy]` 的硬底线**任何档位都压不下去**。

---

## 浏览器 Live Viewer 门禁 (Browser Live Viewer gates)
<!-- browser-live-docs:begin -->
- **内存门 / memory gate**：每次 cargo 调用前跑 `python qa/browser_live/check_memory.py`（可用内存 >= 4 GiB = 4294967296 字节才放行；10 GiB 是重链接的建议余量；exit 0 允许 / 1 阻止 / 2 探测错误，未知输入 fail closed）；自检 `python qa/browser_live/check_memory.py --self-test`（纯 fixture，不调 cargo）。
- **环境 gate**：hook / include_dir 的 `STATUS_DLL_INIT_FAILED` 未诊断前，视为 environment-blocked，不得记作 green。
- **文档入口检查 / docs gate**：`python qa/browser_live/check_docs.py --self-test` 然后 `python qa/browser_live/check_docs.py`（纯标准库，不联网、不调 cargo）。
- **真机 selectors**：十一个 selector（`stream`, `control-all-entries`, `standalone-same-target`, `binding-switch`, `managed-companion`, `grant-boundary`, `reap`, `revoke-live`, `navigate-fence`, `target-destroy`, `ttl-expiry`）由真实 Playwright runner `qa/browser_live/run.sh --case <selector>` 执行；命令要求 Gateway-issued viewer URL，缺少对应环境变量就 fail closed，没有任何 selector 的退出 0 结果前不得当作通过。`revoke-live` / `navigate-fence` / `target-destroy` / `ttl-expiry` 另需 `ALEPH_BROWSER_LIVE_SIGNAL_DIR`：viewer 测试出帧后写 `<case>.ready`，由**外部 driver** 执行真实 Gateway 侧动作（撤销 grant / owner 导航同一 target）；viewer 测试本身不持有长期凭据。真实运行（Windows，仅 LLM 为 mock；重建 server 后 2026-10-11 重跑，见 `docs/reports/verify-20261007/browser-live-final-run.md`）：8 个 exit 0，`managed-companion` exit 1 BLOCKED（无生产 producer）；仅为 Windows 单机证据。详见 `qa/README.md` 与 [BROWSER_LIVE_VIEWER.md](BROWSER_LIVE_VIEWER.md) §4.1/§5。
- **共同边界 / Shared boundary**：Gateway 持有资源和授权，Provider 执行 CDP。Panel/TUI 仅做 I/O。必须显式配置有效的 `[gateway] browser_viewer_origin`。资源初始为 `Pending`，用户经 `browser.viewer.resource.decide` 执行 revision CAS 才能标记 `Safe`。 / The provider owns CDP. Gateway owns the grants. Panel/TUI are I/O only. The default is deny-only. Routes validate the exact binding, owner, generation, and document epoch. [Browser Provider](BROWSER_PROVIDER.md)
<!-- browser-live-docs:end -->

---

## 分发形态与信任模型

- **三产物**（同一 tag）：完整桌面 App（内置 `aleph-server`，单机零配置）/ Aleph Panel 纯壳 App（连局域网 server）/ 独立 `aleph-server` 二进制 → [PRODUCT_TOPOLOGY.md](PRODUCT_TOPOLOGY.md)
- **信任模型 = 网络边界 + 登录墙**：默认只绑 `127.0.0.1`；`[gateway] host = "0.0.0.0"` 显式开放局域网。loopback 免凭据恒 operator；远程须在 `connect` 出示 device token / 一次性配对票 / 共享 token 之一，**过了就是 operator，与本地完全一致——单层，没有 Chat/Config 子层**。协议护栏是 WS Origin 校验 → [SECURITY.md#auth-ux](SECURITY.md#auth-ux)

---



## Gateway Stage B verification record / Gateway Stage B 验证记录

The source-owned Bound retirement slice is verified with the following focused gates: `cargo test -p alephcore --lib gateway::channel_registry::tests::`, `cargo test -p alephcore --lib gateway::channel_registry::binding::tests::`, `cargo test -p alephcore --lib gateway::interfaces::webhook::`, `cargo test -p alephcore --lib capability::`, `cargo check -p alephcore --tests`, `cargo clippy -p alephcore --tests -- -D warnings`, `cargo fmt --all --check`, and `git diff --check`. Run `python qa/browser_live/check_memory.py` before every cargo invocation. Exact counts, RED evidence, the known nonfatal macOS linker warning, review unavailability, skipped checks, and deferred scope are recorded in [`docs/superpowers/runs/2026-10-27-gateway-bound-retirement-run.md`](../superpowers/runs/2026-10-27-gateway-bound-retirement-run.md).

source-owned Bound retirement slice 已通过以下 focused gates：registry、binding、Webhook、capability 测试，`cargo check`、`cargo clippy`、`cargo fmt --check` 与 `git diff --check`。每次 cargo invocation 前运行 `python qa/browser_live/check_memory.py`。完整数量、RED 证据、已知非致命 macOS linker warning、review 不可用、跳过的检查与 deferred 范围记录于 [`docs/superpowers/runs/2026-10-27-gateway-bound-retirement-run.md`](../superpowers/runs/2026-10-27-gateway-bound-retirement-run.md)。

This record does not replace the broader workspace verification set. Stage C compatibility closure, Stage D resource matrices, production mount/ingress, and R1 GO assessment remain separate gates.

该记录不替代更广泛的 workspace verification set。Stage C compatibility closure、Stage D resource matrices、production mount/ingress 与 R1 GO assessment 仍是独立 gate。

- 所有生产功能始终编译，无需 feature flags。仅保留测试用：`loom`（并发）、`test-helpers`（集成测试工具）。
- English commit messages，格式 `<scope>: <description>`（例：`gateway: add WebSocket server foundation`）。**单分支开发**：所有工作直接在 main。`EnterWorktree` 会话内只合并不删除（同会话 `git worktree remove` 会损坏 Shell）→ [CODE_ORGANIZATION.md](CODE_ORGANIZATION.md)
- Singleton 由 OS 级 `flock`（`~/.aleph/data/aleph.lock`）强制；CLI 写子命令经 `with_policy` 走 IPC 或本地拿锁。`kill -9` 后可立即重启。doctor 的 `core/duplicate-instance` 是运行时哨兵——**多进程竞争同一 vault → HMAC 失败 → vault 数据丢失** → [PROCESS_MANAGEMENT.md](PROCESS_MANAGEMENT.md)

**Before restarting Aleph:**
```bash
pkill -f "target/release/aleph-server" 2>/dev/null
pkill -f "target/debug/aleph-server" 2>/dev/null
sleep 2
```

---

## 内置文件与 Shell 工具

**搜索走 `grep` / `find`，不走 bash**——`grep` 是内容搜索、`find` 是文件名发现，共用 `src/builtin_tools/file_search/walk.rs` 的 `.gitignore`-aware 走树 ＋ deny 闸。多个词写成**一次** alternation（`grep{pattern:"a|b|c"}`）；先 `files_only: true` 拿路径，再 `file_read{offset,limit}` 只读命中附近。非走 shell 不可时用 `rg` 而不是 `grep`。`file_ops(search)` 是**另一张脸**（文件管理：size/type/extension）。**长任务（>3 min build/install）必须 `background: true`**——`WAIT_MAX_TIMEOUT_SECS=170` 是 180s tool budget 的硬约束，**不要**尝试扩展（违 R10）。全部现状 → [FEATURE_LOCATOR §3.4](FEATURE_LOCATOR.md) · [TOOL_SYSTEM.md](TOOL_SYSTEM.md)
