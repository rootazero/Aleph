# Populated diagnostics QA / 有数据的诊断验收

`diagnostics.py` runs the actual TLS Gateway, production Web packages and an optional Linux NSH window. / `diagnostics.py` 启动真实 TLS Gateway、生产 Web 包，并可附加 Linux NSH 窗口。

The fixture writes 64 trace tasks with eight valid trace events each to the isolated Core SQLite database after Core initializes its schema. The model endpoint answers a natural release review request with two real sibling `subagent` delegations; operator and member each own a separate populated session. Tools execute through the installed, SHA-256-verified subagents companion. / Core 初始化表结构后，夹具向隔离 SQLite 写入 64 个任务、每任务八条合法追踪事件。本地模型以自然的发布审查请求触发两个真实兄弟 `subagent` 委派；操作员和成员分别拥有独立的有数据会话。工具通过已安装且校验 SHA-256 的子代理伴随进程执行。

The current child harness does not expose `subagent`. This fixture follows that authorization boundary and uses siblings; nested branches, depth and expansion are covered by deterministic product tests. / 当前子代理 Harness 不暴露 `subagent`。夹具遵守该授权边界，使用兄弟节点；多层分支、深度及展开由确定性产品测试覆盖。

```bash
/usr/bin/python3 qa/nsh_s2_shell/diagnostics.py \
  --server /absolute/path/to/aleph-server \
  --subagents-provider /absolute/path/to/aleph-subagents-provider \
  --baseline-web '/absolute/path/to/baseline/Aleph Panel' \
  --final-web '/absolute/path/to/final/Aleph Panel' \
  --node-modules /absolute/path/to/node_modules \
  --samples 6 \
  --out /absolute/path/to/evidence
```

Use `/usr/bin/python3` with `websockets` and, for native validation, `pyatspi`. Set `ALEPH_QA_CHROMIUM=/absolute/path/to/chrome-headless-shell` when the available Chromium differs from Playwright's bundled revision; the run records the selected executable and actual browser version. / 可用 Chromium 与 Playwright 所需版本不同时，设置 `ALEPH_QA_CHROMIUM=/absolute/path/to/chrome-headless-shell`，运行会记录所选可执行文件及真实浏览器版本。 `--node-modules` must provide Playwright with installed Chromium. Supply `--shell /absolute/path/to/aleph-nsh` for AT-SPI validation under the current sway or Hyprland session; the compositor must accept actual widths of 1100 and 390 pixels. Native Desktop IPC authenticates as the local operator; member denial is verified separately over the real cookie-authenticated TLS connection. / 使用具有 `websockets` 的 `/usr/bin/python3`；原生验证另需 `pyatspi`。`--node-modules` 需提供 Playwright 与 Chromium。当前 sway 或 Hyprland 会话可附加 `--shell /absolute/path/to/aleph-nsh` 执行 AT-SPI 验证；合成器须接受实际 1100 和 390 像素宽度。原生 Desktop IPC 使用本机操作员身份；成员拒绝另以真实 Cookie TLS 连接验证。

`--native-only --shell /absolute/path/to/aleph-nsh-shell --native-variant baseline` runs the embedded shell independently when Web packaging is still in progress; omit `--baseline-web` in that mode. It seeds two real operator-owned siblings over Desktop IPC, saves `native-seed.json`, and establishes no Web or member coverage. / Web 包仍编译时，可用 `--native-only --shell /absolute/path/to/aleph-nsh-shell --native-variant baseline` 独立运行嵌入式原生界面，此模式可省略 `--baseline-web`。它以真实 Desktop IPC 创建操作员拥有的两个兄弟任务，保存 `native-seed.json`，不构成 Web 或成员覆盖。

Add `--baseline-shell /absolute/path/to/baseline-shell --samples 2` in native-only mode to exercise baseline/final/final/baseline against one live Core and database. Each launch writes separate AX, screenshots, IPC frames and receipts. These AT-SPI runs establish functional continuity, without making UI latency claims. / 原生独立模式追加 `--baseline-shell /absolute/path/to/baseline-shell --samples 2`，即可在同一真实 Core 和数据库上按 baseline/final/final/baseline 顺序验证，每次启动分别保存 AX、截图、IPC 和凭据。这些 AT-SPI 运行证明功能连续性，不据此宣称 UI 延迟改善。

For the final Core, add `--audit-scoped-reads`. After all timing samples, the authenticated operator reads the actual member-created completed run through both `trace.list` and `trace.get`. Before stopping the Gateway, the runner reads its real `security.db` and requires both `scoped_content_read` events for that actor/session/run. `audit-reads.json` names the requested identifiers; `scoped-content-read.json` contains only method, actor and session/run IDs, without audit detail, transcript or credentials. / 最终 Core 追加 `--audit-scoped-reads`。计时全部结束后，由真实 operator 通过两种方法读取真实 member 创建的已完成 run；Gateway 停止前直接读取实际 `security.db`，要求对应 actor/session/run 的两类审计事件齐全。两个证据文件仅保存方法、actor 与 session/run ID，不包含审计详情、对话或凭据。

When a final package is supplied, this post-timing phase also verifies that `Clear live trace` preserves the selected history task, using a real additional chat run to populate live events and then replaying the retained task. / 提供最终包时，计时后的独立功能阶段还通过额外真实聊天运行填充实时事件，验证清空实时追踪后历史目录选择仍可回放。

If only baseline Core is available, `--skip-directory` explicitly runs partial Web UI AB/BA without directory requests. The omission is recorded in provenance/summary and cannot be combined with the audit flag. This run cannot accept final Core mounting, directory authorization or cross-user auditing. / 只有 baseline Core 时可显式使用 `--skip-directory` 做部分 Web UI 交错对照；省略项写入 provenance/summary，且禁止与审计标志混用。该运行不能验收最终 Core 挂载、目录授权或跨用户审计。

Both packages use one Core process, the same database and authenticated contexts. Rounds alternate AB and BA. Each measurement opens a fresh page; no warm-up is discarded. Run performance sampling after compilation finishes and record concurrent machine activity separately. A single package with `--samples 1` is a functional smoke run. `--trace-only` explicitly skips populated subagent coverage and cannot establish full acceptance. / 两包使用同一 Core 进程、数据库和认证上下文，轮次交替 AB 与 BA，每次测量打开新页面，不丢弃预热样本。性能采样应在编译结束后执行，并单独记录机器并发负载。仅指定一包并用 `--samples 1` 是功能冒烟；`--trace-only` 明确跳过有数据子代理覆盖，不构成完整验收。

Output includes package hashes and bytes, executable provenance, machine load/memory/build-process snapshots at start and end, raw timings, RPC parameters/responses/counts, cursor-page receipts, per-role sessions and sibling tree nodes, first-round accessibility trees and screenshots. `summary.json` gives min/median/p95/max by package, role, width and surface; medians average the two central values for even sample counts. Native runs add AX trees, screenshots, the Core preflight and forwarded Desktop IPC frames. / 输出包括包哈希与字节数、可执行文件来源、开始及结束时的机器负载/内存/构建进程快照、原始计时、RPC 参数/响应/次数、游标分页凭据、各身份会话与兄弟节点、首轮无障碍树及截图。`summary.json` 按包、身份、宽度和页面提供最小值/中位数/p95/最大值，偶数样本的中位数取中间两项均值。原生运行另附 AX 树、截图、Core 预检和转发的 Desktop IPC 帧。

The timing ends when the selected final trace detail's step field appears (`Step · 7` or `Step · 7 / 8`, saved verbatim in each sample); baseline detail is the inline replay text. Subagent detail ends only after the assistant transcript message is rendered. Samples record first-content and additional detail action counts: trace navigation/fill/load = 3, final row selection adds 1; subagents navigation = 1, baseline selection adds 1, final selection plus Open transcript adds 2. / 追踪计时以最终版本显式选行后的步骤详情字段显示为终点（`Step · 7` 或 `Step · 7 / 8`，样本记录实际文案）；基线终点是行内回放文本。子代理详情须等待 assistant 会话消息显示。样本分别记录首内容和额外详情动作：追踪导航/填写/加载共 3 次，最终版本另选行 1 次；子代理导航 1 次，基线选节点另 1 次，最终版本选节点并打开转录另 2 次。

The browser asserts one detail history request with limit 50 and validates member `trace.get`/`trace.list` denial without trace data. The centralized `diagnostics_selectors.cjs` maps baseline and final accessibility names. Product code and Gateway request handlers are never replaced by this harness. / 浏览器断言详情仅请求一次上限 50 条的历史，并校验成员 `trace.get`/`trace.list` 拒绝且不泄漏追踪数据。`diagnostics_selectors.cjs` 集中存放基线与最终版本的无障碍名称。验收脚本始终使用实际产品代码与 Gateway 处理器。

```bash
PYTHONPATH=qa/nsh_s2_shell /usr/bin/python3 -m unittest qa/nsh_s2_shell/test_diagnostics.py -v
node --check qa/nsh_s2_shell/diagnostics_web.cjs
```
