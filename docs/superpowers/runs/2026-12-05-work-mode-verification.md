# Work Mode 验证记录 / Work Mode verification

基线为 `605a0d10d`。候选位于 `codex/work-mode`。对照的是 OpenWork `8f914eee64` 和 Cowart `38bdafe` 的本地源码。/ The baseline is `605a0d10d`. The candidate is on `codex/work-mode`. The reference checkouts were OpenWork `8f914eee64` and Cowart `38bdafe`.

## 架构映射 / Architecture mapping

| 维度 / Area | 参考实现 / Reference | Aleph 原状 / Before | Aleph 候选 / After |
|---|---|---|---|
| 项目目录 / Project directory | OpenWork 的工作区登记和服务端路径校验 / Workspace registry and server-side path validation | Project 绑定和运行目录已有，聊天文件面板缺少项目连线 / Existing bindings and run resolution, with no project connection from conversation files | 复用可见性校验后的项目归属、目录绑定和文件读取 / Reuses authorized project association, directory bindings, and file reads |
| 模式入口 / Mode controls | Aleph 的 Core 模式目录作为契约 / The Aleph Core catalog defines this contract | Panel 仅宽屏有选择器，TUI `/mode` 依赖已有会话 / Wide Panel picker and TUI `/mode` for an existing session | 宽窄屏同一选择器，两个界面可在首轮前用命令选模，已有会话写入后读回 / Both Panel layouts share the picker. Both clients support draft commands and read back saved changes |
| 产物生命周期 / Deliverable lifecycle | Cowart 的保存和版本检查 / Cowart’s save and revision checks | 发布与会话存储已有，原生会话面板缺少可信 HTML 的打开操作 / Existing publishing and storage, with no open action for trusted HTML in native conversation files | 复用发布、可见性和存储。显式打开才请求受授权的 URL，原生保存和下载继续可用 / Reuses publication, visibility, and storage. Explicit open requests an authorized URL. Native save and download remain available |

## 实测 / Measurements

Apple M3 Max（arm64），macOS 27.2.1，NSH 0.8.0 (`9a8afff`)。两个工作树运行完全相同的 `desktop Chat persists session options and sends draft options on the first turn` 测试体。每侧预热一次，然后顺序交替运行五组，记录 NSH 报告的单项测试耗时，单位为毫秒。这个用例包含正常聊天发送和选择器写入，使用模拟 Gateway。/ Both worktrees ran the identical desktop session-options fixture on the same machine. Each side warmed up once, followed by five pairs with alternating order. The recorded values are NSH’s per-test durations in milliseconds. The fixture covers ordinary sends and picker writes against a mock Gateway.

| 指标 / Metric | 基线 / Baseline | 候选 / Candidate | 变化 / Change |
|---|---:|---:|---:|
| 五次耗时 / Five samples (ms) | 320, 326, 338, 333, 339 | 371, 378, 318, 360, 334 | — |
| 中位数 / Median (ms) | 333 | 360 | +27 ms (+8.1%) |
| 范围 / Range (ms) | 320–339 | 318–378 | — |
| 非文档代码变化 / Non-doc source delta | — | +967 / −172 | +795 lines (23 files) |

本用例未测到提速。行数来自 `git diff --numstat`，排除 `docs/` 并包含测试。两项结果均未达到百倍提速和减半的愿景。/ This fixture showed no speedup. The line count comes from `git diff --numstat`, excludes `docs/`, and includes tests. The measurements did not reach the 100× speed and 50% source reduction goals.

## 验证范围 / Verification scope

| 验证 / Check | 结果 / Result |
|---|---|
| Core 模式、团队固定模式、项目目录、产物隔离与 HTTP 路由 / Core mode, fixed team mode, project directories, artifact isolation, and HTTP route | 151 passed, 0 failed |
| `nsh check interfaces/panel` and `nsh test interfaces/panel` | 类型检查通过，246 项通过 / Type check passed, 246 passed |
| `cargo test --locked --offline -p aleph-tui --lib` | 618 passed, 0 failed, 2 pre-existing ignores |
| 项目交付回归 / Project deliverable regression | 基线缺少打开动作，候选通过 / Open action absent on baseline, candidate passed |
| 本地真实 Gateway 与受控模型端点 / Real local Gateway with deterministic provider | 验证项目绑定、文件读取、首轮 Work、模型调用 `artifact_publish`、摘要无下载凭据、受控 HTTP 打开、持久化切换和重置 / Verified binding and reads, first-turn Work, provider-issued publication, credential-free summary, authorized inline HTTP, persisted switch, and reset |
| 原生 TUI、真实伪终端和本地 Gateway / Native TUI, real PTY and local Gateway | 验证三个快捷命令、无效模式提示、选模零模型请求、首轮 Work、重开会话、持久化 Code、外部切换到 Chat 和清除覆盖 / Verified all three aliases, invalid-mode feedback, zero model calls while selecting, first-turn Work, reopening, persisted Code, an external switch to Chat, and reset |

复测性能可在各工作树运行 `nsh test interfaces/panel/App.test.tsx --filter 'desktop Chat persists session options and sends draft options on the first turn'`。项目交付烟测复用 `qa/nsh_panel_gateway.py` 和 `qa/nsh_panel_provider.py` 的隔离服务端和模型端点。终端烟测使用相同服务端，模型端点只返回固定文本，通过伪终端发送命令并用 Gateway 回读模式。/ To reproduce the timing, run the filtered NSH command in both worktrees. The deliverable smoke reuses the isolated Gateway and provider fixtures under `qa/`. The terminal smoke uses the same Gateway, a fixed text reply, real PTY input, and mode readback through the Gateway.

真实 Gateway 测试使用源码构建的服务端，早于最终可选 `fixed_mode` 快照字段。最终字段由候选 Core 与客户端测试验证。Panel 使用原生 NSH headless 测试。发行包、远程 Gateway 和各平台交互桌面另需验证。/ The real Gateway smoke used the source-built server from before the final optional `fixed_mode` snapshot field. Candidate Core and client tests cover that field. Panel tests ran under native NSH headless. Packaged builds, remote Gateway, and interactive desktops across platforms remain outside this run.

相关入口 / Related entry points · [Mode System](../../reference/MODE_SYSTEM.md) · [Feature Locator](../../reference/FEATURE_LOCATOR.md) · [Work Mode design](../specs/2026-12-05-work-mode-design.md)
